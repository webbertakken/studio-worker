import unittest

from pipelines import asking

QUESTIONS = [
    {"id": "dry", "ask": "Is it dry?", "wants": "yes"},
    {"id": "voice", "ask": "Is there a voice?", "wants": "no"},
]


class Statement(unittest.TestCase):
    def test_is_what_a_yes_stands_for(self):
        for ask, said in (
            ("Is it a thud?", "It is a thud."),
            ("Is there a voice?", "There is a voice."),
            ("Are there quick soft clicks?", "There are quick soft clicks."),
            ("Does it sound heavy?", "It sounds heavy."),
            ("Is the sound deep?", "The sound is deep."),
            ("Can the ground be heard?", "The ground can be heard."),
            ("Do stones fall?", "Stones fall."),
            ("A dry knock", "A dry knock."),
        ):
            self.assertEqual(asking.statement(ask), said)


class YesProbability(unittest.TestCase):
    def test_is_the_share_of_yes_among_the_answers(self):
        logits = [0.0, 5.0, 5.0, 40.0]
        self.assertAlmostEqual(asking.yes_probability(logits, [1], [2]), 0.5)

    def test_adds_the_spellings(self):
        self.assertAlmostEqual(asking.yes_probability([1.0, 1.0, 1.0], [0, 1], [2]), 2 / 3)

    def test_holds_for_large_logits(self):
        self.assertAlmostEqual(asking.yes_probability([900.0, -900.0], [0], [1]), 1.0)


class Batches(unittest.TestCase):
    TAILS = [[1] * 40, [2] * 30, [3] * 20]

    def test_a_short_take_is_asked_everything_at_once(self):
        self.assertEqual(asking.batches(self.TAILS, 60, 1_000), [self.TAILS])

    def test_a_long_one_in_groups_and_never_in_none(self):
        self.assertEqual([len(some) for some in asking.batches(self.TAILS, 400, 1_000)], [2, 1])
        self.assertEqual([len(some) for some in asking.batches(self.TAILS, 4_000, 1_000)], [1, 1, 1])


class AnswerIds(unittest.TestCase):
    def test_keeps_the_spellings_that_are_one_token(self):
        encode = {"Yes": [7], "yes": [3], " Yes": [1, 7]}.get
        self.assertEqual(asking.answer_ids(encode, ("Yes", "yes", " Yes")), [3, 7])

    def test_refuses_a_tokenizer_without_the_word(self):
        with self.assertRaises(RuntimeError):
            asking.answer_ids(lambda _: [1, 2], asking.YES)


class Fit(unittest.TestCase):
    def test_every_question_counts_alike(self):
        self.assertAlmostEqual(asking.fit({"dry": 0.7, "voice": 0.1}, QUESTIONS), 0.8)


class Notes(unittest.TestCase):
    def test_names_the_question_met_worst(self):
        self.assertEqual(asking.worst({"dry": 0.5, "voice": 0.9}, QUESTIONS)["id"], "voice")
        self.assertEqual(asking.worst({"dry": 0.5, "voice": 0.1}, QUESTIONS)["id"], "dry")

    def test_the_request_holds_the_brief_the_question_and_the_directions(self):
        text = asking.change_request("A card on felt.", QUESTIONS[1], "sound")
        self.assertIn("A card on felt.", text)
        self.assertIn("This should not be heard: Is there a voice?", text)
        self.assertIn("- tail:", text)
        self.assertIn("not heard clearly enough: Is it dry?", asking.change_request("A card.", QUESTIONS[0], "sound"))

    def test_a_change_is_a_direction_and_an_instruction_and_never_loudness(self):
        self.assertEqual(asking.change("tail", " Let it ring shorter. And more."), "tail: Let it ring shorter.")
        self.assertEqual(asking.change("attack", "Make it louder."), "attack")
        self.assertEqual(asking.change("nothing", "It is fine."), "nothing")
        self.assertEqual(asking.change("room", ""), "room")

    def test_keeps_the_first_sentences(self):
        self.assertEqual(asking.sentence('"A knock.\n It ends. Then more."'), "A knock. It ends.")
        self.assertEqual(asking.sentence("<think>hm</think> Make it 0.5 s shorter", 1),
                         "Make it 0.5 s shorter")
        self.assertIsNone(asking.sentence("  "))


if __name__ == "__main__":
    unittest.main()
