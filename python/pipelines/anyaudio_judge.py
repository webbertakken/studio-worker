"""AnyAudio-Judge-7B: Qwen2.5-Omni-7B trained to answer small questions about a sound, asked in the words
it was trained on (docs/engines/judges.md, "The judges")."""

from . import counting, hearing, qwen_omni

MEASURE = hearing.MEASURE
NAME = "anyaudio_judge"
REPO = "cucl2/AnyAudio-Judge-7B"
REVISION = "f939a6512a00cdd112162a045daf6eac697e338f"


class AnyAudioEars(qwen_omni.QwenOmniEars):
    # Upstream's own words for this way of answering (`anyaudio_judge/prompts.py`).
    SYSTEM = """你是一位专业的音频感知评估专家。你的任务是仔细聆听提供的音频片段，并对给出的判断题作答（yes 或 no）。

## 核心规则
1. 只听不推断：仅根据音频中实际可感知的内容作答，不依赖背景知识或常识推断
2. 方向已统一：所有题目已保证“yes = 该特征符合描述”，请直接按此方向作答
3. 模糊从严：如果该特征在音频中难以明确感知，回答 no

请只回答 yes 或 no。"""

    def question(self, ask):
        return f"请判断：{ask.strip()}"


def prepare(request):
    counting.prepare()
    qwen_omni.snapshot(REPO, REVISION)


def run(request, stage):
    return hearing.run(NAME, request, stage, lambda _: hearing.Talking(AnyAudioEars(
        qwen_omni.thinker_folder(request, "anyaudio-judge", REPO, REVISION))))
