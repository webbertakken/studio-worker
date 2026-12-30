"""The ears of MOSS-Audio and MOSS-Music, two models of one shape (docs/engines/judges.md, "The judges").
Both run on the model code MOSS-Music's repository carries under its Apache licence."""

import importlib
import os
import sys

from . import common
from .ears import Ears

CODE_REPO = "OpenMOSS-Team/MOSS-Music-8B-Instruct"
CODE_REVISION = "bf0bacb6ef934296b3cea5d0dd36b2dfbf719c3a"
CODE_FILES = ("configuration_moss_music.py", "modeling_moss_music.py", "processing_moss_music.py")
WEIGHTS = ["*.json", "*.txt", "*.jinja", "*.safetensors"]


def snapshot(repo, revision):
    return common.snapshot(repo, revision, WEIGHTS, needs=("model.safetensors.index.json",))


def _code(request):
    """The model code as a package of its own, for its files import one another."""
    source = common.snapshot(CODE_REPO, CODE_REVISION, list(CODE_FILES), needs=CODE_FILES)
    package = os.path.join(request["pipelinesDir"], "moss", f"moss_{CODE_REVISION[:12]}")
    os.makedirs(package, exist_ok=True)
    for name in CODE_FILES:
        link = os.path.join(package, name)
        if not os.path.lexists(link):
            os.symlink(os.path.join(source, name), link)
    if os.path.dirname(package) not in sys.path:
        sys.path.insert(0, os.path.dirname(package))
    name = os.path.basename(package)
    return [importlib.import_module(f"{name}.{file[:-3]}") for file in CODE_FILES]


def prepare(request, repo, revision):
    common.snapshot(CODE_REPO, CODE_REVISION, list(CODE_FILES), needs=CODE_FILES)
    snapshot(repo, revision)


class MossEars(Ears):
    GAP = "\n"

    def __init__(self, request, repo, revision):
        import torch
        from transformers import BitsAndBytesConfig, WhisperConfig

        self.torch = torch
        folder = snapshot(repo, revision)
        configuration, modeling, processing = _code(request)
        # MOSS-Audio's configuration names another type for the same shape.
        config = configuration.MossMusicConfig.from_pretrained(folder)
        # Its encoder is built of Whisper's layers, which read their settings as Whisper's.
        config.audio_config = WhisperConfig(**config.audio_config)
        self.model = modeling.MossMusicModel.from_pretrained(
            folder, config=config, dtype=torch.bfloat16, device_map={"": 0}, attn_implementation="sdpa",
            quantization_config=BitsAndBytesConfig(load_in_8bit=True, llm_int8_skip_modules=[
                "audio_encoder", "audio_adapter", "deepstack_audio_merger_list", "lm_head"]),
        ).eval()
        # A buffer the weights do not hold: worked out again, as loading leaves it empty.
        places = self.model.audio_encoder.embed_positions
        fresh = type(places)(config.audio_config.max_source_positions, config.audio_config.d_model)
        places.inv_timescales = fresh.inv_timescales.to(places.inv_timescales)
        # Without its time marks the model's hearing falls apart; upstream leaves them off by default.
        self.processor = processing.MossMusicProcessor.from_pretrained(folder, enable_time_marker=True)
        self._set_words(self.processor.tokenizer)

    def hear(self, wave):
        torch = self.torch
        text = (f"<|im_start|>system\n{self.SYSTEM}<|im_end|>\n<|im_start|>user\n"
                "<|audio_bos|><|AUDIO|><|audio_eos|>")
        fed = self.processor(text=text, audios=[wave], return_tensors="pt").to("cuda")
        with torch.inference_mode():
            heard = self.model(
                input_ids=fed["input_ids"], attention_mask=fed["attention_mask"], use_cache=True,
                audio_data=fed["audio_data"].to(torch.bfloat16), audio_data_seqlens=fed["audio_data_seqlens"],
                audio_input_mask=fed["input_ids"] == self.processor.audio_token_id)
        return heard.past_key_values

    def _follow(self, ids, memory):
        torch = self.torch
        with torch.inference_mode():
            return self.model(input_ids=torch.tensor([ids], device="cuda"), past_key_values=memory,
                              use_cache=True).logits[0, -1]
