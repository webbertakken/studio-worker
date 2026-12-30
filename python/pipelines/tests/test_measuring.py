import unittest

import numpy as np

from pipelines import measuring

RATE = 48_000


def tone(seconds, hertz=1000.0, gain=1.0, rate=RATE):
    return gain * np.sin(2 * np.pi * hertz * np.arange(int(seconds * rate)) / rate)


def one(wave):
    return np.asarray(wave, dtype=np.float32)[:, None]


def silent(seconds, rate=RATE):
    return np.zeros(int(seconds * rate))


def measured(wave, subject="sound", rate=RATE):
    return measuring.measure(one(wave), rate, subject)


class Loudness(unittest.TestCase):
    def test_a_full_scale_tone_reads_as_the_standard_says(self):
        # ITU-R BS.1770: 997 Hz at full scale in one channel reads -3.01 LUFS.
        self.assertAlmostEqual(measured(tone(3, 997))["loudness"], -3.01, delta=0.1)

    def test_two_channels_add_up(self):
        wave = tone(3, 997).astype(np.float32)
        both = measuring.measure(np.stack([wave, wave], axis=1), RATE, "sound")
        self.assertAlmostEqual(both["loudness"], 0.0, delta=0.1)

    def test_holds_at_another_rate(self):
        self.assertAlmostEqual(measured(tone(3, 997, rate=44_100), rate=44_100)["loudness"], -3.01, delta=0.1)

    def test_bass_counts_less(self):
        self.assertLess(measured(tone(3, 40))["loudness"], -5)

    def test_a_pause_does_not_count(self):
        paused = np.concatenate([tone(4, gain=0.1), silent(8)])
        self.assertAlmostEqual(measured(paused)["loudness"], measured(tone(4, gain=0.1))["loudness"], delta=0.3)

    def test_a_sound_too_short_for_the_standard_is_measured_whole(self):
        self.assertAlmostEqual(measured(tone(0.1, gain=0.1))["loudness"], -23.0, delta=0.3)


class Facts(unittest.TestCase):
    def test_length_peak_and_clipping(self):
        said = measured(np.clip(tone(1, gain=2.0), -1, 1))
        self.assertEqual(said["seconds"], 1.0)
        self.assertAlmostEqual(said["peak"], 0.0, delta=0.01)
        self.assertGreater(said["clipped"], 0.5)
        clean = measured(tone(1, gain=0.5))
        self.assertAlmostEqual(clean["peak"], -6.02, delta=0.05)
        self.assertEqual(clean["clipped"], 0)
        self.assertIsNone(clean["music"])

    def test_when_it_starts(self):
        self.assertAlmostEqual(measured(np.concatenate([silent(0.25), tone(0.5)]))["startsAt"], 0.25, delta=0.006)
        self.assertEqual(measured(tone(0.5))["startsAt"], 0)

    def test_a_cut_tail_ends_near_its_loudest_and_a_faded_one_far_under(self):
        self.assertLess(measured(tone(0.5))["endsUnder"], 1)
        self.assertGreater(measured(tone(1) * np.exp(-8 * np.arange(RATE) / RATE))["endsUnder"], 50)

    def test_what_lies_above_8_khz(self):
        self.assertAlmostEqual(measured(tone(1, 1000) + tone(1, 12_000))["highUnder"], 3.01, delta=0.1)
        self.assertIsNone(measured(tone(1, 1000, rate=16_000), rate=16_000)["highUnder"])
        self.assertIsNone(measured(silent(1))["highUnder"])

    def test_silence_has_numbers_too(self):
        said = measured(silent(4), "music")
        self.assertEqual(said["loudness"], measuring.FLOOR_DB)
        self.assertEqual(said["peak"], measuring.FLOOR_DB)
        self.assertEqual(said["endsUnder"], 0)
        self.assertIsNone(said["music"]["bpm"])
        self.assertIsNone(said["music"]["key"])


def clicks(bpm, seconds):
    wave = np.random.default_rng(1).normal(0, 0.001, int(seconds * RATE))
    hit = tone(0.03, 200) * np.exp(-100 * np.arange(int(0.03 * RATE)) / RATE)
    for beat in np.arange(0, seconds - 0.1, 60 / bpm):
        start = int(beat * RATE)
        wave[start:start + len(hit)] += hit
    return wave


def chords(notes_of, seconds=2):
    return np.concatenate([sum(tone(seconds, 440 * 2 ** ((n - 69) / 12), 0.1) for n in notes) for notes in notes_of])


class Music(unittest.TestCase):
    def test_tempo(self):
        for bpm in (72, 96, 128, 140):
            self.assertAlmostEqual(measured(clicks(bpm, 30), "music")["music"]["bpm"], bpm, delta=1)

    def test_key(self):
        c_major = [(60, 64, 67), (65, 69, 72), (67, 71, 74), (60, 64, 67)]
        a_minor = [(57, 60, 64), (62, 65, 69), (64, 68, 71), (57, 60, 64)]
        b_flat = [tuple(n + 10 for n in chord) for chord in c_major]
        self.assertEqual(measured(chords(c_major), "music")["music"]["key"], "C major")
        self.assertEqual(measured(chords(a_minor), "music")["music"]["key"], "A minor")
        self.assertEqual(measured(chords(b_flat), "music")["music"]["key"], "B♭ major")

    def test_names_no_tempo_without_a_beat_and_no_key_in_noise(self):
        self.assertIsNone(measured(tone(20, 220), "music")["music"]["bpm"])
        noise = measured(np.random.default_rng(2).normal(0, 0.1, 20 * RATE), "music")["music"]
        self.assertEqual((noise["bpm"], noise["key"]), (None, None))

    def test_loud_and_soft_passages(self):
        said = measured(np.concatenate([tone(20, gain=0.01), tone(20, gain=0.1)]), "music")["music"]
        self.assertAlmostEqual(said["loudest"] - said["softest"], 20, delta=0.5)

    def test_the_shape_is_the_loudest_of_each_part(self):
        shape = measured(np.concatenate([tone(5, gain=0.25), tone(5, gain=0.5)]), "music")["music"]["shape"]
        self.assertEqual(len(shape), 200)
        self.assertEqual((shape[0], shape[99], shape[100], shape[199]), (50, 50, 100, 100))
        self.assertEqual(measured(silent(4), "music")["music"]["shape"], [0] * 200)
        self.assertEqual(len(measuring._shape(np.ones((7, 1)))), 200)

    def test_the_seam_of_a_loop(self):
        self.assertLess(measured(tone(5), "music")["music"]["seam"], 0.1)
        fading = tone(5) * np.linspace(1, 0.01, 5 * RATE)
        self.assertGreater(measured(fading, "music")["music"]["seam"], 25)


if __name__ == "__main__":
    unittest.main()
