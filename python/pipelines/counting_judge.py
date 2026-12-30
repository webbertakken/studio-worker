"""The judge that counts and does not talk (docs/engines/judges.md, "The counting judge"): a question becomes the
statement a yes stands for, and its answer is how much better CLAP2 finds that it fits this take than public
recordings.  It writes no notes."""

import math

from . import asking, counting, hearing, public_sounds

MEASURE = hearing.MEASURE
NAME = "counting_judge"


def answer(fits, fits_the_public, spread):
    """The probability of yes: a half when the statement fits a take as well as it fits any."""
    return 1.0 / (1.0 + math.exp(-(fits - fits_the_public) / spread))


class Comparing:
    def __init__(self, counted):
        self.counted = counted

    def answers(self, embedding, task):
        """The probability of yes to each question, by its id."""
        public = public_sounds.mean(task["subject"])
        answers = {}
        for question in task["questions"]:
            sentence = self.counted.sentence(asking.statement(question["ask"]))
            answers[question["id"]] = round(
                answer(float(embedding @ sentence), float(public @ sentence), public_sounds.SPREAD[task["subject"]]), 5)
        return answers


def prepare(request):
    counting.prepare()


def run(request, stage):
    return hearing.run(NAME, request, stage, Comparing)
