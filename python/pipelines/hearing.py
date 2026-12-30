"""One hearing, the same for every judge (docs/engines/judges.md, "The job"): the takes read and
levelled once, the counting models, the questions asked of each take and of silence, the notes.  A judge
is a pipeline that adds its ears."""

import json
import time
from concurrent.futures import ThreadPoolExecutor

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
# Takes read and measured at once.
READERS = 4


def _verdict(take_id, answers, counted, measured):
    return {"id": take_id, "answers": answers, **counted, "measured": measured, "heard": None, "change": None}


def _wave_for_ears(wave, rate):
    ear = takes.resampled(wave, rate, EARS_RATE)[: MOST_SECONDS * EARS_RATE]
    return takes.formed(ear, EARS_RATE, SHORT_FORM)


class Talking:
    """A judge with ears: a chat model that hears a take, answers in the odds of a word, and writes."""

    def __init__(self, ears):
        self.ears = ears

    def answers(self, wave, rate, _embedding, task):
        """The probability of yes to each question, by its id."""
        memory = self.ears.hear(_wave_for_ears(wave, rate))
        odds = self.ears.odds(memory, [q["ask"] for q in task["questions"]])
        return {q["id"]: odd for q, odd in zip(task["questions"], odds)}

    def write_notes(self, verdict, wave, rate, task):
        ears = self.ears
        memory = ears.hear(_wave_for_ears(wave, rate))
        describe = asking.DESCRIBE if task["subject"] == "sound" else asking.DESCRIBE_SONG
        heard = ears.say(memory, [describe])
        unmet = asking.worst(verdict["answers"], task["questions"])
        asked = [describe, heard, asking.change_request(task["brief"], unmet, task["subject"])]
        direction = ears.choose(memory, asked, list(asking.DIRECTIONS))
        verdict["heard"] = asking.sentence(heard)
        verdict["change"] = asking.change(direction, ears.say(memory, asked, f"{direction}:"))


def _read(take, subject):
    """One take, read, made ready and measured: the work of a processor, done while the card hears another."""
    began = time.monotonic()
    if take.get("failed"):
        raise takes.Unreadable(take["failed"])
    channels, rate = takes.read(take["path"])
    wave, measured = takes.prepared(channels, rate), measuring.measure(channels, rate, subject)
    return wave, rate, measured, time.monotonic() - began


def hold(name, task, counting, judge, stage):
    """The hearing's answer.  `task` names each take by its file, or says why it was not read."""
    started = time.monotonic()
    questions = task["questions"]
    verdicts, waves = [], {}

    stage("listen")
    room = takes.silence(EARS_RATE)
    silence = judge.answers(room, EARS_RATE, counting.embedding(room, EARS_RATE), task)
    with ThreadPoolExecutor(READERS) as readers:
        for take, read in [(take, readers.submit(_read, take, task["subject"])) for take in task["takes"]]:
            asked = time.monotonic()
            try:
                wave, rate, measured, took = read.result()
            except takes.Unreadable as error:
                common.log(f"take {take['id']!r}: {error}")
                verdicts.append({"id": take["id"], "failed": str(error)})
                continue
            waited = time.monotonic()
            counted, embedding = counting.count(wave, rate, task["captions"])
            ended = time.monotonic()
            answers = judge.answers(wave, rate, embedding, task)
            common.log(f"take {take['id']!r}: {measured['seconds']:.1f} s of sound; read and measured in {took:.2f} s, "
                       f"waited {waited - asked:.2f}, counted {ended - waited:.2f}, "
                       f"asked {time.monotonic() - ended:.2f}")
            verdicts.append(_verdict(take["id"], answers, counted, measured))
            waves[take["id"]] = (wave, rate)

    heard = [v for v in verdicts if "failed" not in v]
    if not heard:
        raise common.BadInput(f"no take could be heard: {verdicts[0]['failed']}")
    if task["notes"] and hasattr(judge, "write_notes"):
        stage("notes")
        heard.sort(key=lambda v: -asking.fit(v["answers"], questions))
        for verdict in heard[: task["notes"]]:
            judge.write_notes(verdict, *waves[verdict["id"]], task)
    return {
        "judge": name,
        "silence": silence,
        "takes": verdicts,
        "seconds": round(time.monotonic() - started, 2),
    }


def run(name, request, stage, load_judge):
    """A judge's whole run: its models, the hearing, the answer written to the request's output."""
    import torch

    from . import counting

    torch.set_num_threads(THREADS)
    stage("load")
    counts = common.kept("counting", counting.Counting)
    judge = common.kept(name, lambda: load_judge(counts))
    common.offline()
    with open(request["hearing"], encoding="utf-8") as file:
        task = json.load(file)
    answer = hold(name, task, counts, judge, stage)
    with open(request["output"], "w", encoding="utf-8") as file:
        json.dump(answer, file, allow_nan=False)
    return len(answer["takes"])
