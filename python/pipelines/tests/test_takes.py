import unittest

import numpy as np

from pipelines import takes

RATE = 16_000


def tone(seconds, gain=0.1):
    return (gain * np.sin(np.arange(int(seconds * RATE)) * 0.3)).astype(np.float32)


def quiet(seconds):
    return np.zeros(int(seconds * RATE), dtype=np.float32)


def level(wave):
    return 20 * np.log10(np.sqrt(np.mean(np.square(wave, dtype=np.float64))))


class Sounding(unittest.TestCase):
    def test_cuts_the_silence_around_a_take(self):
        wave = np.concatenate([quiet(1), tone(0.3), quiet(2)])
        self.assertAlmostEqual(len(takes.sounding(wave, RATE)) / RATE, 0.34, delta=0.03)

    def test_keeps_a_pause_inside_a_take(self):
        wave = np.concatenate([tone(0.3), quiet(1), tone(0.3)])
        self.assertEqual(len(takes.sounding(wave, RATE)), len(wave))

    def test_leaves_silence_whole(self):
        self.assertEqual(len(takes.sounding(quiet(1), RATE)), RATE)


class Levelled(unittest.TestCase):
    def test_hands_every_take_over_at_one_loudness(self):
        for gain in (0.001, 0.1, 0.9):
            self.assertAlmostEqual(level(takes.levelled(tone(1, gain), RATE)), takes.LEVEL_DB, delta=0.1)

    def test_never_clips_a_click(self):
        click = quiet(0.2)
        click[100] = 0.01
        self.assertAlmostEqual(np.abs(takes.levelled(click, RATE)).max(), takes.PEAK, places=5)

    def test_leaves_silence_silent(self):
        self.assertEqual(np.abs(takes.levelled(quiet(1), RATE)).max(), 0)

    def test_does_not_count_a_long_soft_tail(self):
        wave = np.concatenate([tone(0.5), tone(3, 0.001)])
        self.assertAlmostEqual(level(takes.levelled(wave, RATE)[: RATE // 2]), takes.LEVEL_DB, delta=0.5)


class Silence(unittest.TestCase):
    def test_is_a_faint_room_and_the_same_each_time(self):
        room = takes.silence(RATE)
        self.assertEqual(len(room), RATE)
        self.assertAlmostEqual(level(room), takes.ROOM_DB, delta=0.2)
        np.testing.assert_array_equal(room, takes.silence(RATE))


class Formed(unittest.TestCase):
    def test_a_short_take_takes_each_form(self):
        wave = tone(0.2)
        seconds = {form: len(takes.formed(wave, RATE, form)) / RATE for form in takes.FORMS}
        self.assertEqual(seconds, {"plain": 0.2, "tail": 1.2, "thrice": 1.6})

    def test_a_longer_take_stays_as_it_is(self):
        self.assertEqual(len(takes.formed(tone(1), RATE, "thrice")), RATE)

    def test_an_unknown_form_is_refused(self):
        with self.assertRaises(ValueError):
            takes.formed(tone(1), RATE, "backwards")


if __name__ == "__main__":
    unittest.main()
