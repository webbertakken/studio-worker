"""MOSS-Audio-8B-Instruct as a judge of sounds, at 4 bits (docs/engines/judges.md, "The judges")."""

from . import counting, hearing, moss_ears

MEASURE = hearing.MEASURE
NAME = "moss_audio_judge"
REPO = "OpenMOSS-Team/MOSS-Audio-8B-Instruct"
REVISION = "d4dc5a6d8cd79b43dcd82884c75e303b1ecd016d"


def prepare(request):
    counting.prepare()
    moss_ears.prepare(request, REPO, REVISION)


def run(request, stage):
    return hearing.run(NAME, request, stage, lambda _: hearing.Talking(moss_ears.MossEars(request, REPO, REVISION)))
