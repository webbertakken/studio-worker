import unittest

from pipelines import asking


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


if __name__ == "__main__":
    unittest.main()
