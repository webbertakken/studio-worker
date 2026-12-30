"""Qwen2.5-Omni-7B as a judge: its thinker alone, at 4 bits (docs/engines/judges.md, "The judges")."""

from . import counting, hearing, qwen_omni

MEASURE = hearing.MEASURE
NAME = "qwen25_omni_judge"


def prepare(request):
    counting.prepare()
    qwen_omni.snapshot(qwen_omni.BASE, qwen_omni.BASE_REVISION)


def run(request, stage):
    return hearing.run(NAME, request, stage, lambda _: hearing.Talking(qwen_omni.QwenOmniEars(
        qwen_omni.thinker_folder(request, "qwen25-omni-thinker", qwen_omni.BASE, qwen_omni.BASE_REVISION))))
