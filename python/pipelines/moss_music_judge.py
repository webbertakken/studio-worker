"""MOSS-Music-8B-Instruct as a judge of songs, at 4 bits (docs/engines/judges.md, "The judges")."""

from . import counting, hearing, moss_ears

MEASURE = hearing.MEASURE
NAME = "moss_music_judge"
REPO = "OpenMOSS-Team/MOSS-Music-8B-Instruct"
REVISION = "bf0bacb6ef934296b3cea5d0dd36b2dfbf719c3a"


def prepare(request):
    counting.prepare()
    moss_ears.prepare(request, REPO, REVISION)


def run(request, stage):
    return hearing.run(NAME, request, stage, lambda _: hearing.Talking(moss_ears.MossEars(request, REPO, REVISION)))
