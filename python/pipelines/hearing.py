"""One hearing, the same for every judge (docs/engines/judges.md, "The job"): the takes read and
levelled once, the counting models, the questions asked of each take and of silence, the notes.  A judge
is a pipeline that adds its ears."""

import json
import time

from . import asking, common, measuring, takes

MEASURE = "takes"
# What the talking judges hear.
EARS_RATE = 16_000
# A judge hears at most this much of a song.
MOST_SECONDS = 290
# How a very short sound is handed over (docs/engines/judges.md, "What a judge is handed").
SHORT_FORM = "plain"
# More threads only wait for one another where other programs keep the processor busy.
THREADS = 4


def _verdict(take_id, answers, counted, measured):
    return {"id": take_id, "answers": answers, **counted, "measured": measured, "heard": None, "change": None}


def _wave_for_ears(wave, rate):
    ear = takes.resampled(wave, rate, EARS_RATE)[: MOST_SECONDS * EARS_RATE]
    return takes.formed(ear, EARS_RATE, SHORT_FORM)


def _answers(ears, wave, questions):
    """The probability of yes to each question, and what the judge keeps of the take."""
    memory = ears.hear(wave)
    odds = ears.odds(memory, [q["ask"] for q in questions])
    return {q["id"]: odd for q, odd in zip(questions, odds)}, memory


def _write_notes(ears, verdict, wave, silence, task):
    memory = ears.hear(wave)
    describe = asking.DESCRIBE if task["subject"] == "sound" else asking.DESCRIBE_SONG
    heard = ears.say(memory, [describe])
    unmet = asking.worst(verdict["answers"], silence, task["questions"])
    asked = [describe, heard, asking.change_request(task["brief"], unmet, task["subject"])]
    direction = ears.choose(memory, asked, list(asking.DIRECTIONS))
    verdict["heard"] = asking.sentence(heard)
    verdict["change"] = asking.change(direction, ears.say(memory, asked, f"{direction}:"))


def hold(judge, task, counting, ears, stage):
    """The hearing's answer.  `task` names each take by its file, or says why it was not read."""
    started = time.monotonic()
    questions = task["questions"]
    verdicts, waves = [], {}

    stage("listen")
    silence, _ = _answers(ears, _wave_for_ears(takes.silence(EARS_RATE), EARS_RATE), questions)
    for take in task["takes"]:
        began = time.monotonic()
        try:
            if take.get("failed"):
                raise takes.Unreadable(take["failed"])
            channels, rate = takes.read(take["path"])
        except takes.Unreadable as error:
            common.log(f"take {take['id']!r}: {error}")
            verdicts.append({"id": take["id"], "failed": str(error)})
            continue
        wave = takes.prepared(channels, rate)
        ear = _wave_for_ears(wave, rate)
        read = time.monotonic()
        answers, _ = _answers(ears, ear, questions)
        answered = time.monotonic()
        counted = counting.count(wave, rate, task["captions"])
        ended = time.monotonic()
        verdict = _verdict(take["id"], answers, counted, measuring.measure(channels, rate, task["subject"]))
        common.log(f"take {take['id']!r}: {len(channels) / rate:.1f} s of sound; read {read - began:.2f} s, "
                   f"asked {answered - read:.2f}, counted {ended - answered:.2f}, "
                   f"measured {time.monotonic() - ended:.2f}")
        verdicts.append(verdict)
        waves[take["id"]] = ear

    heard = [v for v in verdicts if "failed" not in v]
    if not heard:
        raise common.BadInput(f"no take could be heard: {verdicts[0]['failed']}")
    if task["notes"] and ears.speaks:
        stage("notes")
        heard.sort(key=lambda v: -asking.fit(v["answers"], silence, questions))
        for verdict in heard[: task["notes"]]:
            _write_notes(ears, verdict, waves[verdict["id"]], silence, task)
    return {
        "judge": judge,
        "silence": silence,
        "takes": verdicts,
        "seconds": round(time.monotonic() - started, 2),
    }


def run(judge, request, stage, load_ears):
    """A judge's whole run: its models, the hearing, the answer written to the request's output."""
    import torch

    from . import counting

    torch.set_num_threads(THREADS)
    stage("load")
    ears = common.kept(judge, load_ears)
    counts = common.kept("counting", counting.Counting)
    common.offline()
    with open(request["hearing"], encoding="utf-8") as file:
        task = json.load(file)
    answer = hold(judge, task, counts, ears, stage)
    with open(request["output"], "w", encoding="utf-8") as file:
        json.dump(answer, file, allow_nan=False)
    return len(answer["takes"])
