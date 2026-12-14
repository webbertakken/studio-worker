"""Ideogram 4.6 dev (`ideogram-ai/Ideogram-4.6-dev-fp8`): words, and optionally a reference picture, in;
a picture out (docs/engines/torch.md, "The image kind").  Upstream's own inference code at a pinned
revision, with its local magic prompt (the LoRA on the pipeline's own text encoder).

The weights are gated: the worker's operator accepts Ideogram's licence on Hugging Face and keeps a
read token at `$HF_HOME/token`.

Upstream loads everything onto the GPU at once and builds every module in float32 on the CPU first.
Here each part is built on the meta device and loaded straight from its FP8 checkpoint, and only one
large part is on the GPU at a time: the text encoder (magic prompt, then encoding), then the
transformer.  The VAE stays throughout.
"""

import gc
import os
import types

from . import common
from .image_sizes import SizeRefused, aspect_ratio, generation_size
from .magic_prompt import RunsOn, expand_on_seeds

MEASURE = "pixels"
REPO = "ideogram-ai/Ideogram-4.6-dev-fp8"
REVISION = "ba43c51b4e8d93cf5f191205be0aa7b4a4dd4e72"
WEIGHTS = [
    "model_index.json",
    "text_encoder/*",
    "tokenizer/*",
    "transformer/*",
    "vae/*",
    "magic_prompt_lora/*",
]
# Upstream's one sampler preset, `V4_6_TURBO_12`, without its step count (the model's `steps`).
SCHEDULE = {"mu": 1.25, "std": 2.25, "alpha": 0.25}
# Encoder settings PIL takes per output format.
SAVE_OPTIONS = {"webp": {"quality": 95, "method": 6}, "jpg": {"quality": 95}, "png": {}}


def prepare(request):
    try:
        common.snapshot(REPO, REVISION, allow_patterns=WEIGHTS)
    except Exception as error:
        if "gated" in str(error).lower() or "401" in str(error) or "403" in str(error):
            raise RuntimeError(
                f"{REPO} is gated: accept its licence at https://huggingface.co/{REPO} and keep a read "
                f"token at {os.environ.get('HF_HOME', '$HF_HOME')}/token ({error})"
            ) from error
        raise


def _free(torch):
    gc.collect()
    torch.cuda.empty_cache()


def _text_encoder(weights, device, dtype):
    """Qwen3-VL in FP8, built on the meta device, its weights assigned from the checkpoint."""
    from accelerate import init_empty_weights
    from ideogram4.pipeline_ideogram4_6 import _load_subfolder_state_dict
    from ideogram4.quantized_loading import load_fp8_state_dict, swap_linears_to_fp8
    from transformers import AutoConfig, AutoModel, AutoTokenizer

    tokenizer = AutoTokenizer.from_pretrained(weights, subfolder="tokenizer")
    config = AutoConfig.from_pretrained(weights, subfolder="text_encoder", trust_remote_code=True)
    with init_empty_weights(include_buffers=False):
        model = AutoModel.from_config(config, trust_remote_code=True)
    state_dict = _load_subfolder_state_dict(weights, "text_encoder", "model")
    swap_linears_to_fp8(model, state_dict, compute_dtype=dtype)
    load_fp8_state_dict(model, state_dict, device=device, dtype=dtype, assign=True, strict=False)
    del state_dict
    _check_materialised(model, "the text encoder")
    return tokenizer, model.eval()


def _transformer(weights, device, dtype):
    """The diffusion transformer in FP8, built on the meta device (upstream's `_build_transformer`
    builds it in float32 first: 37 GB of RAM)."""
    from accelerate import init_empty_weights
    from ideogram4 import Ideogram4_6Config, Ideogram4_6Transformer
    from ideogram4.pipeline_ideogram4_6 import (
        _fuse_diffusers_attention_keys,
        _load_subfolder_state_dict,
    )
    from ideogram4.quantized_loading import load_fp8_state_dict, swap_linears_to_fp8

    with init_empty_weights(include_buffers=False):
        model = Ideogram4_6Transformer(Ideogram4_6Config())
    # Upstream keeps the rotary table in float32: image positions start at 65536.
    rotary_inv_freq = model.rotary_emb.inv_freq.clone()
    state_dict = _fuse_diffusers_attention_keys(
        _load_subfolder_state_dict(weights, "transformer", "diffusion_pytorch_model")
    )
    swap_linears_to_fp8(model, state_dict, compute_dtype=dtype)
    load_fp8_state_dict(model, state_dict, device=device, dtype=dtype, assign=True, strict=True)
    del state_dict
    model.rotary_emb.inv_freq = rotary_inv_freq.to(device)
    _check_materialised(model, "the transformer")
    return model.eval()


def _check_materialised(model, what):
    """Every tensor was loaded: one left on the meta device would fail mid-run."""
    empty = [name for name, tensor in [*model.named_parameters(), *model.named_buffers()]
             if tensor.device.type == "meta"]
    if empty:
        raise RuntimeError(f"{what} has {len(empty)} tensors the checkpoint did not fill: {empty[:5]}")


def _reference(request, size):
    """The job's reference picture at the output size, so the edit lines up with it and upstream's
    snapback restores what the edit left alone."""
    from PIL import Image

    if not request.get("image"):
        return None
    picture = common.load_picture(request["image"]).convert("RGB")
    if picture.size != size:
        picture = picture.resize(size, Image.Resampling.LANCZOS)
    return picture


def _expand(text_encoder, weights, prompt, size, reference, seed):
    """The magic prompt: the words as a structured caption, by the LoRA on the text encoder."""
    from ideogram4 import Qwen3VlLoraMagicPrompt, resolve_lora_dir

    magic = Qwen3VlLoraMagicPrompt(text_encoder, resolve_lora_dir(weights), seed=seed)

    def expand(on_seed):
        magic.seed = on_seed
        return magic.expand(
            prompt,
            aspect_ratio=aspect_ratio(*size),
            reference_images=[reference] if reference is not None else None,
        )

    try:
        caption = expand_on_seeds(expand, seed, common.log)
    except RunsOn as error:
        raise common.BadInput(str(error)) from error
    finally:
        # The adapter and the language-model head (3 GB) leave the GPU with it.
        if magic._hooked_lora is not None:
            for handle in magic._hooked_lora.handles:
                handle.remove()
        del magic
    return caption


def run(request, stage):
    import torch
    from ideogram4 import Ideogram4_6Config, Ideogram4_6Pipeline, Ideogram4_6PipelineConfig
    from ideogram4.pipeline_ideogram4_6 import _load_autoencoder
    from PIL import Image

    width, height = int(request["width"]), int(request["height"])
    try:
        size = generation_size(width, height)
    except SizeRefused as error:
        raise common.BadInput(str(error)) from error
    prompt = (request.get("prompt") or "").strip()
    if not prompt:
        raise common.BadInput("the prompt is empty")
    seed = int(request["seed"])
    device, dtype = torch.device("cuda"), torch.bfloat16

    stage("preprocess")
    reference = _reference(request, size)

    stage("load")
    weights = common.snapshot(REPO, REVISION, allow_patterns=WEIGHTS)
    common.offline()
    tokenizer, text_encoder = _text_encoder(weights, device, dtype)
    autoencoder = _load_autoencoder(
        os.path.join(weights, "vae", "diffusion_pytorch_model.safetensors"), device, dtype
    )

    stage("prompt")
    caption = _expand(text_encoder, weights, prompt, size, reference, seed)
    _free(torch)
    common.log(f"caption: {caption}")

    config = Ideogram4_6PipelineConfig(weights_repo=weights)
    # The transformer is loaded once the text is encoded; until then the pipeline reads only its
    # config.
    pipe = Ideogram4_6Pipeline(
        conditional_transformer=types.SimpleNamespace(config=Ideogram4_6Config()),
        text_encoder=text_encoder,
        text_tokenizer=tokenizer,
        autoencoder=autoencoder,
        config=config,
        device=device,
        dtype=dtype,
    )
    del text_encoder
    encode_text = pipe._encode_text

    def encode_then_swap(*args, **kwargs):
        features = encode_text(*args, **kwargs)
        pipe.text_encoder = None
        _free(torch)
        stage("generate")
        pipe.conditional_transformer = _transformer(weights, device, dtype)
        return features

    pipe._encode_text = encode_then_swap

    stage("encode")
    image = pipe(
        caption,
        reference_images=[[reference] if reference is not None else []],
        height=size[1],
        width=size[0],
        num_steps=int(request["steps"]),
        seed=seed,
        snapback=reference is not None,
        raise_on_caption_issues=False,
        **SCHEDULE,
    )[0]

    stage("export")
    if image.size != (width, height):
        image = image.resize((width, height), Image.Resampling.LANCZOS)
    extension = os.path.splitext(request["output"])[1].lstrip(".").lower()
    image.convert("RGB").save(request["output"], **SAVE_OPTIONS.get(extension, {}))
    common.log(f"{width}x{height} ({size[0]}x{size[1]} generated), seed {seed}, "
               f"{'edit' if reference is not None else 'text to image'}, "
               f"{os.path.getsize(request['output'])} bytes")
    return width * height
