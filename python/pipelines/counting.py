"""What is counted of a take: CLAP2's likeness of it and the captions and its print, and Audiobox Aesthetics'
production and enjoyment (docs/engines/judges.md, "What is counted")."""

import base64
import hashlib

import numpy as np

from . import common, takes

CLAP_REPO = "laion/clap2-large-audioxl-s1B"
CLAP_REVISION = "38a427312cb449e7e07ded2f79c3ccbec3d5c727"
CLAP_FILES = ("open_clip_config.json", "open_clip_model.safetensors", "open_clip_tiktoken/r50k_base.json",
              "open_clip_tiktoken/r50k_base.tiktoken")
CLAP_RATE = 32_000
# CLAP2 was trained on at most this much audio; a longer take is heard in windows.
CLAP_WINDOW_SECONDS = 30
AESTHETICS_REPO = "facebook/audiobox-aesthetics"
AESTHETICS_REVISION = "9b1dd8e5df9af7216e836a98974fe3b82c56ded6"
AESTHETICS_FILES = ("config.json", "model.safetensors")
AESTHETICS_RATE = 16_000
AESTHETICS_WINDOW_SECONDS = 10
# Windows heard at once.
BATCH = 4
PRINT_BYTES = 512


def prepare():
    common.snapshot(CLAP_REPO, CLAP_REVISION, list(CLAP_FILES), needs=CLAP_FILES)
    common.snapshot(AESTHETICS_REPO, AESTHETICS_REVISION, list(AESTHETICS_FILES), needs=AESTHETICS_FILES)


def windows(wave, rate, seconds, least=1.0):
    """`wave` in windows of `seconds`; a last one shorter than `least` seconds is left out."""
    width = int(seconds * rate)
    parts = [wave[start:start + width] for start in range(0, len(wave), width)]
    if len(parts) > 1 and len(parts[-1]) < least * rate:
        parts.pop()
    return parts


def projection(dimensions):
    """The fixed matrix of signs that turns an embedding into PRINT_BYTES numbers and keeps its angles."""
    bits = hashlib.shake_256(b"studio-worker print").digest(dimensions * PRINT_BYTES // 8)
    signs = np.unpackbits(np.frombuffer(bits, dtype=np.uint8)).reshape(PRINT_BYTES, dimensions)
    return signs.astype(np.float32) * 2 - 1


def print_of(embedding):
    """An embedding as PRINT_BYTES signed bytes in base64: near sounds have near prints."""
    folded = projection(len(embedding)) @ embedding
    scaled = np.round(folded / max(np.abs(folded).max(), 1e-9) * 127).astype(np.int8)
    return base64.b64encode(scaled.tobytes()).decode("ascii")


class Counting:
    def __init__(self, device="cuda"):
        import open_clip
        import torch
        from audiobox_aesthetics.model.aes import AesMultiOutput

        self.torch = torch
        self.device = device
        folder = "local-dir:" + common.snapshot(CLAP_REPO, CLAP_REVISION, list(CLAP_FILES))
        clap, input_of = open_clip.create_model_from_pretrained(folder)
        self.clap = clap.to(self.device).eval()
        self.clap_input = input_of()
        self.tokenizer = open_clip.get_tokenizer(folder)
        self.aesthetics = AesMultiOutput.from_pretrained(
            common.snapshot(AESTHETICS_REPO, AESTHETICS_REVISION, list(AESTHETICS_FILES))).to(self.device).eval()
        self.sentences = {}

    def embedding(self, wave, rate):
        """CLAP2's unit vector of a take."""
        torch = self.torch
        wave = takes.resampled(wave, rate, CLAP_RATE)
        found = []
        with torch.inference_mode():
            for part in windows(wave, CLAP_RATE, CLAP_WINDOW_SECONDS):
                fed = self.clap_input((torch.from_numpy(part.copy())[None], CLAP_RATE))
                batch = {key: value[None].to(self.device) for key, value in fed.items()}
                found.append(self.clap.encode_audio(batch, normalize=True)[0].float().cpu().numpy())
        mean = np.mean(found, axis=0)
        return mean / np.linalg.norm(mean)

    def sentence(self, text):
        """CLAP2's unit vector of a sentence."""
        if text not in self.sentences:
            with self.torch.inference_mode():
                tokens = self.tokenizer([text]).to(self.device)
                self.sentences[text] = self.clap.encode_text(tokens, normalize=True)[0].float().cpu().numpy()
        return self.sentences[text]

    def aesthetic(self, wave, rate):
        """Audiobox's production quality and enjoyment: the mean over the windows, by their length."""
        torch = self.torch
        parts = windows(takes.resampled(wave, rate, AESTHETICS_RATE), AESTHETICS_RATE,
                        AESTHETICS_WINDOW_SECONDS)
        width = AESTHETICS_WINDOW_SECONDS * AESTHETICS_RATE
        marks = {"PQ": [], "CE": []}
        with torch.inference_mode():
            for start in range(0, len(parts), BATCH):
                some = parts[start:start + BATCH]
                wavs = torch.zeros(len(some), 1, width)
                masks = torch.zeros(len(some), 1, width, dtype=torch.bool)
                for index, part in enumerate(some):
                    wavs[index, 0, : len(part)] = torch.from_numpy(part.copy())
                    masks[index, 0, : len(part)] = True
                said = self.aesthetics({"wav": wavs.to(self.device), "mask": masks.to(self.device)})
                for axis, found in marks.items():
                    scale = self.aesthetics.target_transform[axis]
                    found += (said[axis].float() * scale["std"] + scale["mean"]).cpu().tolist()
        weights = [len(part) for part in parts]
        return {axis: float(np.average(found, weights=weights)) for axis, found in marks.items()}

    def count(self, wave, rate, captions):
        """What is counted of a take, and its embedding."""
        embedding = self.embedding(wave, rate)
        aesthetic = self.aesthetic(wave, rate)
        likeness = [float(embedding @ self.sentence(caption)) for caption in captions]
        counted = {
            "likeness": round(float(np.mean(likeness)), 4) if likeness else None,
            "production": round(aesthetic["PQ"], 3),
            "enjoyment": round(aesthetic["CE"], 3),
            "print": print_of(embedding),
        }
        return counted, embedding
