import unittest
from unittest import mock

import numpy as np

from pipelines import common, hearing, takes

RATE = 16_000
TASK = {
    "subject": "sound",
    "brief": "A card on felt.",
    "questions": [{"id": "loud", "ask": "Is it loud?", "wants": "yes"}],
    "captions": [],
    "notes": 1,
    "takes": [{"id": "soft", "path": "0.1"}, {"id": "gone", "failed": "it could not be fetched"},
              {"id": "loud", "path": "0.9"}, {"id": "odd", "path": "text"}],
}


class Counting:
    def embedding(self, wave, rate):
        return np.zeros(4)

    def count(self, wave, rate, captions):
        return {"likeness": None, "production": 5.0, "enjoyment": 5.0, "print": ""}, len(wave)


class Judge:
    """It answers with the length of a take, which stands for what it is."""

    def answers(self, embedding, task):
        return {q["id"]: 0.5 if isinstance(embedding, np.ndarray) else embedding / RATE for q in task["questions"]}


def read(path):
    """A tone that lasts as many seconds as its path says."""
    if path == "text":
        raise takes.Unreadable("it cannot be decoded")
    return np.sin(np.arange(int(float(path) * RATE)) * 0.3).astype(np.float32)[:, None] * 0.1, RATE


def hold(task=TASK):
    with mock.patch.object(takes, "read", read):
        return hearing.hold("a_judge", task, Counting(), Judge(), lambda _: None)


class Hold(unittest.TestCase):
    def test_answers_every_take_in_order_and_a_failed_one_alone(self):
        said = hold()
        self.assertEqual([take["id"] for take in said["takes"]], ["soft", "gone", "loud", "odd"])
        self.assertEqual(said["takes"][1], {"id": "gone", "failed": "it could not be fetched"})
        self.assertEqual(said["takes"][3], {"id": "odd", "failed": "it cannot be decoded"})
        self.assertAlmostEqual(said["takes"][2]["answers"]["loud"], 0.9, delta=0.05)
        self.assertEqual(said["takes"][0]["measured"]["seconds"], 0.1)
        self.assertEqual(said["silence"], {"loud": 0.5})

    def test_writes_no_words_though_notes_are_asked(self):
        said = hold()["takes"][0]
        self.assertEqual((said["heard"], said["change"]), (None, None))

    def test_a_hearing_without_one_readable_take_is_bad_input(self):
        with self.assertRaises(common.BadInput):
            hold({**TASK, "takes": TASK["takes"][1:2]})


if __name__ == "__main__":
    unittest.main()
