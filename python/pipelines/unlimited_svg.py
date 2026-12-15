"""Unlimited-SVG (`baidu/Unlimited-SVG`): a picture in, a structured SVG out (docs/engines/torch.md,
"The svg kind").  Upstream's Transformers inference, greedy unless a temperature is asked; a draw with no
usable drawing is made again, sampled."""

import os
import secrets
import tempfile
from pathlib import Path

from PIL import Image, ImageOps

from . import common
from .svg_drawing import (
    PADDED_PX,
    NoDrawing,
    crop_to_picture,
    draw_until_usable,
    drawing_of,
    sanitise,
    serialise,
)

MEASURE = "tokens"
REPO = "baidu/Unlimited-SVG"
REVISION = "b639846504cd82058351bd2db65da17c4a848b6c"
# Upstream's limit on new tokens; a photo measured 17 900.
MAX_NEW_TOKENS = 30_000
# The padding around a picture that is not square (upstream's grey).
PAD_COLOUR = (127, 127, 127)
PROMPT = "<image> SVG:"


def prepare(request):
    common.snapshot(REPO, REVISION)


def _flatten_alpha(image):
    """Transparent pixels on white, so they do not turn black."""
    if image.mode not in ("RGBA", "LA", "PA") and "transparency" not in image.info:
        return image.convert("RGB")
    rgba = image.convert("RGBA")
    white = Image.new("RGB", rgba.size, (255, 255, 255))
    white.paste(rgba, mask=rgba.getchannel("A"))
    return white


def _picture(path):
    """The job's picture upright and opaque, with its size."""
    try:
        with Image.open(path) as opened:
            image = ImageOps.exif_transpose(opened)
            image.load()
    except Exception as error:
        raise common.BadInput(f"the picture cannot be decoded: {error}") from error
    if min(image.size) < common.MIN_PICTURE_PX:
        raise common.BadInput(f"the picture is {image.size[0]}x{image.size[1]}; at least "
                              f"{common.MIN_PICTURE_PX} pixels a side")
    return _flatten_alpha(image)


def _load(model_dir):
    import torch
    from safetensors import safe_open
    from safetensors.torch import load_file
    from transformers import AutoModel, AutoTokenizer

    tokenizer = AutoTokenizer.from_pretrained(model_dir, trust_remote_code=True)
    # Upstream's loading: a single shard without metadata (this revision's) is read whole, since
    # transformers' lazy loading needs the metadata.
    options = {"low_cpu_mem_usage": True}
    weights = list(Path(model_dir).glob("model*.safetensors"))
    if len(weights) == 1:
        with safe_open(weights[0], framework="pt", device="cpu") as shard:
            metadata = shard.metadata()
        if metadata is None:
            options = {"low_cpu_mem_usage": False, "state_dict": load_file(weights[0])}
    model = AutoModel.from_pretrained(
        model_dir, trust_remote_code=True, use_safetensors=True, torch_dtype=torch.bfloat16,
        attn_implementation="eager", **options,
    ).eval().cuda()
    return model, tokenizer


def _sampling(model):
    """Upstream's generation settings around the model's own `generate`: greedy at 0, else sampled.  The
    temperature is read on each call from the dict returned, so one loaded model draws at each attempt's."""
    original = model.generate
    settings = {"temperature": 0.0}

    def generate(*args, **kwargs):
        kwargs.pop("temperature", None)
        kwargs.update(max_new_tokens=MAX_NEW_TOKENS, no_repeat_ngram_size=0, repetition_penalty=1)
        if settings["temperature"] > 0:
            kwargs.update(do_sample=True, temperature=settings["temperature"])
        else:
            kwargs.update(do_sample=False)
        return original(*args, **kwargs)

    model.generate = generate
    return settings


def run(request, stage):
    import torch

    stage("load")
    model_dir = common.snapshot(REPO, REVISION)
    common.offline()
    model, tokenizer = _load(model_dir)
    temperature = float(request.get("temperature") or 0.0)
    settings = _sampling(model)

    stage("preprocess")
    picture = _picture(request["image"])
    width, height = picture.size
    with tempfile.TemporaryDirectory(dir=request["workDir"]) as scratch:
        padded = Path(scratch) / "padded.png"
        ImageOps.pad(picture, (PADDED_PX, PADDED_PX), method=Image.Resampling.BICUBIC,
                     color=PAD_COLOUR).save(padded)

        def draw(each):
            settings["temperature"] = each
            seed = secrets.randbits(31)
            torch.manual_seed(seed)
            common.log(f"drawing at temperature {each}, seed {seed}")
            with torch.inference_mode():
                raw = model.infer(
                    tokenizer, prompt=PROMPT, image_file=str(padded), output_path=scratch,
                    base_size=PADDED_PX, image_size=PADDED_PX, crop_mode=False, eval_mode=True,
                )
            tokens = len(tokenizer.encode(raw, add_special_tokens=False))
            try:
                svg = drawing_of(raw)
                crop_to_picture(svg, width, height)
            except NoDrawing:
                common.log(f"no drawing in {tokens} tokens; the output ends: {raw[-300:]!r}")
                raise
            return svg, tokens

        stage("generate")
        try:
            (svg, tokens), drawn_at = draw_until_usable(draw, temperature, common.log)
        except NoDrawing as error:
            raise common.BadInput(str(error)) from error

    stage("export")
    dropped = sanitise(svg)
    if dropped:
        common.log(f"dropped {dropped} active elements or attributes")
    with open(request["output"], "wb") as file:
        file.write(serialise(svg))
    common.log(f"{width}x{height} picture, temperature {drawn_at} (asked {temperature}), "
               f"{tokens} tokens, {os.path.getsize(request['output'])} bytes")
    return tokens
