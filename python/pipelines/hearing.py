"""One hearing (docs/engines/judges.md, "The job"): the takes read and levelled, what is counted of each, and
the judge's answer to every question, of each take and of silence."""

import json
import time
from concurrent.futures import ThreadPoolExecutor

from . import common, measuring, takes

MEASURE = "takes"
# The rate of the faint room that stands for silence.
ROOM_RATE = 16_000
# More threads only wait for one another where other programs keep the processor busy.
THREADS = 4
# Takes read and measured at once.
READERS = 4


def _verdict(take_id, answers, counted, measured):
    """What is said of a take.  `heard` and `change` are for words, which this judge has none of."""
    return {"id": take_id, "answers": answers, **counted, "measured": measured, "heard": None, "change": None}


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
    verdicts = []

    stage("listen")
    room = takes.silence(ROOM_RATE)
    silence = judge.answers(counting.embedding(room, ROOM_RATE), task)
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
            answers = judge.answers(embedding, task)
            common.log(f"take {take['id']!r}: {measured['seconds']:.1f} s of sound; read and measured in {took:.2f} s, "
                       f"waited {waited - asked:.2f}, counted {ended - waited:.2f}, "
                       f"asked {time.monotonic() - ended:.2f}")
            verdicts.append(_verdict(take["id"], answers, counted, measured))

    if all("failed" in verdict for verdict in verdicts):
        raise common.BadInput(f"no take could be heard: {verdicts[0]['failed']}")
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
