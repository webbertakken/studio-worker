"""The takes of a hearing, made ready for a judge: read, cut to where they sound, at one loudness, and
in the form a judge hears a very short sound best (docs/engines/judges.md, "What a judge is handed")."""

import numpy as np

# The loudness every take is handed over at: the level of its sounding part, in dB under full scale.
LEVEL_DB = -23.0
# No sample goes past this when a take is raised; a sharp click then stays softer than LEVEL_DB.
PEAK = 0.98
# One frame of the loudness and of the cut.
FRAME_SECONDS = 0.02
# A frame softer than the loudest by more than this is silence around the take, and is cut.
SILENCE_DB = 50.0
# A frame softer than the loudest by more than this does not count towards the loudness.
GATE_DB = 20.0
# Kept around the sounding part, so a cut never clips an attack or a tail.
MARGIN_SECONDS = 0.02
# Under this level the whole take is silence.
FLOOR_DB = -80.0
# The level of the faint room that stands for silence.
ROOM_DB = -60.0
# A take shorter than this is very short: a judge hears it in one of FORMS.
SHORT_SECONDS = 1.0
# As it is; with silence after it; three times with gaps.
FORMS = ("plain", "tail", "thrice")
TAIL_SECONDS = 1.0
GAP_SECONDS = 0.5


class Unreadable(Exception):
    """A take that cannot be heard: it fails alone."""


def read(path):
    """The take as it came: samples by channels, and its rate."""
    import soundfile

    try:
        samples, rate = soundfile.read(path, dtype="float32", always_2d=True)
    except Exception as error:
        raise Unreadable(f"it cannot be decoded: {error}") from error
    if samples.shape[0] == 0:
        raise Unreadable("it holds no sound")
    if not np.isfinite(samples).all():
        raise Unreadable("it holds samples that are no numbers")
    return samples, int(rate)


def _frame_levels(wave, rate):
    """The level of each frame in dB under full scale, and the frame's length in samples."""
    frame = max(1, int(rate * FRAME_SECONDS))
    count = -(-len(wave) // frame)
    padded = np.zeros(count * frame, dtype=np.float64)
    padded[: len(wave)] = wave
    power = (padded.reshape(count, frame) ** 2).mean(axis=1)
    return 10.0 * np.log10(power + 1e-12), frame


def sounding(wave, rate):
    """The take cut to where it sounds.  One that is silent all through stays whole."""
    levels, frame = _frame_levels(wave, rate)
    loudest = levels.max()
    if loudest < FLOOR_DB:
        return wave
    loud = np.flatnonzero(levels > loudest - SILENCE_DB)
    margin = int(rate * MARGIN_SECONDS)
    start = max(0, loud[0] * frame - margin)
    end = min(len(wave), (loud[-1] + 1) * frame + margin)
    return wave[start:end]


def levelled(wave, rate):
    """The take at LEVEL_DB, never past PEAK.  Silence stays silence."""
    levels, _ = _frame_levels(wave, rate)
    loudest = levels.max()
    if loudest < FLOOR_DB:
        return wave
    counted = levels[levels > loudest - GATE_DB]
    level = 10.0 * np.log10(np.mean(10.0 ** (counted / 10.0)))
    gain = 10.0 ** ((LEVEL_DB - level) / 20.0)
    return wave * min(gain, PEAK / np.abs(wave).max())


def resampled(wave, rate, to):
    if rate == to:
        return wave.astype(np.float32)
    import soxr

    return soxr.resample(wave.astype(np.float32), rate, to).astype(np.float32)


def formed(wave, rate, form):
    """A very short take in `form`; any other as it is."""
    if form not in FORMS:
        raise ValueError(f"no form {form!r}")
    if form == "plain" or len(wave) >= SHORT_SECONDS * rate:
        return wave
    if form == "tail":
        return np.concatenate([wave, np.zeros(int(TAIL_SECONDS * rate), dtype=wave.dtype)])
    gap = np.zeros(int(GAP_SECONDS * rate), dtype=wave.dtype)
    return np.concatenate([wave, gap, wave, gap, wave])


def prepared(channels, rate):
    """A take as one channel, cut to where it sounds and at one loudness, at its own rate."""
    return levelled(sounding(channels.mean(axis=1), rate), rate)


def silence(rate, seconds=1.0):
    """What a judge hears when nothing sounds: a faint room, the same each time.  Nothing but noughts is strange to a
    model, which answers it at random."""
    room = np.random.default_rng(0).normal(0.0, 10.0 ** (ROOM_DB / 20.0), int(rate * seconds))
    return room.astype(np.float32)
