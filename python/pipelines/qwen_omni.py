"""Qwen2.5-Omni's thinker as a judge's ears, for every model of its shape (docs/engines/judges.md, "The
judges").  Its speaking and seeing parts are never loaded onto the card."""

import json
import os

from . import common
from .ears import Ears
from .hearing import EARS_RATE

BASE = "Qwen/Qwen2.5-Omni-7B"
BASE_REVISION = "ae9e1690543ffd5c0221dc27f79834d0294cba00"
INDEX = "model.safetensors.index.json"


def snapshot(repo, revision):
    """The model without the shards that hold nothing of the thinker."""
    folder = common.snapshot(repo, revision, ["*.json", "*.txt", "*.jinja"], needs=(INDEX,))
    with open(os.path.join(folder, INDEX), encoding="utf-8") as file:
        index = json.load(file)
    shards = sorted({name for key, name in index["weight_map"].items() if key.startswith("thinker.")})
    return common.snapshot(repo, revision, ["*.json", "*.txt", "*.jinja", *shards], needs=(INDEX, *shards)), index


def thinker_folder(request, name, repo, revision):
    """`<pipelines>/<name>`: links to the snapshot's files beside an index of the thinker alone."""
    source, index = snapshot(repo, revision)
    folder = os.path.join(request["pipelinesDir"], f"{name}-{revision[:12]}")
    os.makedirs(folder, exist_ok=True)
    for file_name in os.listdir(source):
        link = os.path.join(folder, file_name)
        if file_name != INDEX and not os.path.lexists(link):
            os.symlink(os.path.join(source, file_name), link)
    index["weight_map"] = {key: shard for key, shard in index["weight_map"].items() if key.startswith("thinker.")}
    partial = os.path.join(folder, INDEX + ".partial")
    with open(partial, "w", encoding="utf-8") as file:
        json.dump(index, file)
    os.replace(partial, os.path.join(folder, INDEX))
    return folder


class QwenOmniEars(Ears):
    def __init__(self, folder):
        import torch
        from transformers import (AutoTokenizer, BitsAndBytesConfig, Qwen2_5OmniThinkerForConditionalGeneration,
                                  WhisperFeatureExtractor)

        self.torch = torch
        self.model = Qwen2_5OmniThinkerForConditionalGeneration.from_pretrained(
            folder, dtype=torch.bfloat16, device_map={"": 0}, attn_implementation="sdpa",
            quantization_config=BitsAndBytesConfig(
                load_in_8bit=True, llm_int8_skip_modules=["audio_tower", "visual", "lm_head"]),
        ).eval()
        del self.model.visual
        torch.cuda.empty_cache()
        self.mel = WhisperFeatureExtractor.from_pretrained(folder)
        self._set_words(AutoTokenizer.from_pretrained(folder))
        self.open, self.sound, self.close = (
            self._ids(token)[0] for token in ("<|audio_bos|>", "<|AUDIO|>", "<|audio_eos|>"))

    def hear(self, wave):
        torch = self.torch
        fed = self.mel(wave, sampling_rate=EARS_RATE, padding="longest", return_attention_mask=True,
                       return_tensors="pt")
        frames = fed["attention_mask"].sum(-1)
        # Two halvings: the convolution's and the pooling's.
        tokens = int(((frames - 1) // 2 + 1 - 2) // 2 + 1)
        ids = torch.tensor([[*self._opening(), self.open, *[self.sound] * tokens, self.close]]).cuda()
        with torch.inference_mode():
            heard = self.model(
                input_ids=ids, attention_mask=torch.ones_like(ids), use_cache=True,
                input_features=fed["input_features"].cuda().to(torch.bfloat16),
                feature_attention_mask=fed["attention_mask"].cuda())
        return heard.past_key_values

    def _follow(self, rows, memory):
        torch = self.torch
        start = memory.get_seq_length()
        # A sound's tokens count one place each, as words do, so places go on from the length.
        places = torch.arange(start, start + len(rows[0]), device="cuda")
        with torch.inference_mode():
            hidden = self.model.model(
                inputs_embeds=self.model.get_input_embeddings()(torch.tensor(rows, device="cuda")),
                position_ids=places.expand(3, len(rows), -1), past_key_values=memory, use_cache=True)[0]
            return self.model.lm_head(hidden)
