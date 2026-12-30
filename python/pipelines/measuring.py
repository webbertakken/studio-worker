"""What is measured of a take, on the file as it came (docs/engines/judges.md, "What is measured").  numpy
alone, so it is tested without a judge."""

import numpy as np

# What silence reads, in dB: JSON has no minus infinity.
FLOOR_DB = -120.0
FULL_SCALE = 0.9999
# Samples filtered at a time.
STRETCH = 2 ** 15
# ITU-R BS.1770-5: blocks of 400 ms, a new one every 100 ms, two gates.
BLOCK_SECONDS = 0.4
BLOCK_STEP = 0.1
ABSOLUTE_GATE = -70.0
RELATIVE_GATE = -10.0
LUFS_OFFSET = -0.691
# A song's loud and soft passages: windows of 3 s, a new one every second.
PASSAGE_SECONDS = 3.0
PASSAGE_STEP = 1.0
# The ends of a take, and its loudest moment.
EDGE_SECONDS = 0.05
STEP_SECONDS = 0.005
# A take sounds from its first step within this many dB of its loudest.
STARTS_WITHIN = 50.0
HIGH_HERTZ = 8_000
# Softer than this under the whole is nothing: what a resampler or 16 bits leave.
HIGH_NOTHING = 80.0
# The picture of a song: so many equal parts, the loudest of all being SHAPE_TOP.
SHAPE_PARTS = 200
SHAPE_TOP = 100
# Tempo and key are read at this rate, a frame every 10 ms.
MUSIC_RATE = 22_050
MUSIC_WINDOW = 2048
SLOWEST, FASTEST = 50.0, 200.0
# Where people tap: the prior's centre, and its width in octaves.
USUAL_BPM, USUAL_WIDTH = 115.0, 0.9

# Krumhansl and Kessler's profiles: how much each degree belongs to a major and a minor key.
MAJOR = np.array([6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88])
MINOR = np.array([6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17])
MAJOR_NAMES = ("C", "D♭", "D", "E♭", "E", "F", "F#", "G", "A♭", "A", "B♭", "B")
MINOR_NAMES = ("C", "C#", "D", "E♭", "E", "F", "F#", "G", "G#", "A", "B♭", "B")
# From this sureness on a tempo is named: how far what starts comes back a beat later, 1 for a metronome.
TEMPO_SURE = 0.25
# From this sureness on a key is named: how well its profile fits what sounds, 1 for a perfect fit.
KEY_SURE = 0.6


def _db(power):
    return np.maximum(10.0 * np.log10(np.maximum(power, 1e-30)), FLOOR_DB)


def _k_weighting(frequencies):
    """BS.1770's two filters as a gain in power: the head's shelf, and the low cut."""
    def section(numerator, denominator):
        z = np.exp(-2j * np.pi * frequencies / 48_000)
        top = numerator[0] + numerator[1] * z + numerator[2] * z ** 2
        return np.abs(top / (1 + denominator[0] * z + denominator[1] * z ** 2)) ** 2

    shelf = section((1.53512485958697, -2.69169618940638, 1.19839281085285),
                    (-1.69065929318241, 0.73248077421585))
    low_cut = section((1.0, -2.0, 1.0), (-1.99004745483398, 0.99007225036621))
    return shelf * low_cut


def _stretches(channel, lead):
    """A channel in stretches of STRETCH samples, each beginning `lead` samples before the one before it ended."""
    step = STRETCH - lead
    padded = np.concatenate([np.zeros(lead, np.float32), channel, np.zeros(STRETCH, np.float32)])
    return np.lib.stride_tricks.sliding_window_view(padded, STRETCH)[: len(channel) : step]


def _weighted_power(channels, rate):
    """The power of each sample as the ear weighs it, added over the channels."""
    # The filters ring out within a tenth of a second: so much of each stretch only leads into it.
    lead = int(0.1 * rate)
    # The standard gives its filters at 48 kHz; past 24 kHz nothing is heard.
    gain = np.sqrt(_k_weighting(np.minimum(np.fft.rfftfreq(STRETCH, 1 / rate), 23_999.0))).astype(np.float32)
    power = np.zeros(len(channels), np.float32)
    for channel in channels.T:
        weighted = np.fft.irfft(np.fft.rfft(_stretches(channel, lead)) * gain, STRETCH)[:, lead:]
        power += weighted.reshape(-1)[: len(channels)] ** 2
    return power


def _means(power, rate, seconds, step):
    """The mean power of each window; of the whole when it is shorter than one."""
    width = int(round(seconds * rate))
    if len(power) <= width:
        return np.array([power.mean()])
    total = np.concatenate([[0.0], np.cumsum(power, dtype=np.float64)])
    starts = np.arange(0, len(power) - width + 1, max(1, int(round(step * rate))))
    return np.maximum(total[starts + width] - total[starts], 0) / width


def _lufs(power):
    return np.maximum(LUFS_OFFSET + 10.0 * np.log10(np.maximum(power, 1e-30)), FLOOR_DB)


def _integrated(blocks):
    """The loudness of the whole: the blocks that pass both gates.  All, when none does."""
    loud = blocks[_lufs(blocks) > ABSOLUTE_GATE]
    if len(loud) == 0:
        return float(_lufs(blocks.mean()))
    kept = loud[_lufs(loud) > _lufs(loud.mean()) + RELATIVE_GATE]
    return float(_lufs(kept.mean()))


def _high_under(channels, rate):
    if rate / 2 <= HIGH_HERTZ:
        return None
    whole = high = 0.0
    above = np.fft.rfftfreq(STRETCH, 1 / rate) >= HIGH_HERTZ
    window = np.hanning(STRETCH).astype(np.float32)
    for channel in channels.T:
        power = (np.abs(np.fft.rfft(_stretches(channel, STRETCH // 2) * window)) ** 2).sum(axis=0, dtype=np.float64)
        whole += power.sum()
        high += power[above].sum()
    under = 10.0 * np.log10(whole / high) if high > 0 else np.inf
    return round(float(under), 2) if under < HIGH_NOTHING else None


def _spectra(mono, rate):
    """Magnitudes of a frame every 10 ms, and their frequencies, at about MUSIC_RATE."""
    skip = max(1, int(rate // MUSIC_RATE))
    if skip > 1:
        # A mean over the skipped samples is filter enough for what is read here.
        mono = mono[: len(mono) // skip * skip].reshape(-1, skip).mean(axis=1)
    rate = rate / skip
    hop = int(round(rate / 100))
    window = np.hanning(MUSIC_WINDOW)
    padded = np.pad(mono, (MUSIC_WINDOW // 2, MUSIC_WINDOW))
    starts = np.arange(0, max(len(mono), 1), hop)
    rows = []
    for some in np.array_split(starts, max(1, len(starts) // 2000)):
        frames = padded[some[:, None] + np.arange(MUSIC_WINDOW)] * window
        rows.append(np.abs(np.fft.rfft(frames, axis=1)).astype(np.float32))
    return np.concatenate(rows), np.fft.rfftfreq(MUSIC_WINDOW, 1 / rate), rate / hop


def _tempo(spectra, frame_rate):
    """Beats a minute, how often what starts comes back, near where people tap; and how sure that is."""
    onsets = np.maximum(np.diff(np.log1p(100 * spectra), axis=0), 0).mean(axis=1)
    if len(onsets) < 4 * frame_rate or onsets.max() < 1e-6:
        return 0.0, 0.0
    onsets = onsets - onsets.mean()
    size = 2 ** int(np.ceil(np.log2(2 * len(onsets))))
    back = np.fft.irfft(np.abs(np.fft.rfft(onsets, size)) ** 2)[: len(onsets)]
    back = back / np.arange(len(onsets), 0, -1)
    bpms = np.arange(SLOWEST, FASTEST, 0.25)
    periods = 60 * frame_rate / bpms
    at = np.arange(len(back))
    # A beat comes back after one, two, three and four of itself.
    score = sum(np.interp(periods * times, at, back) for times in (1, 2, 3, 4))
    prior = np.exp(-0.5 * (np.log2(bpms / USUAL_BPM) / USUAL_WIDTH) ** 2)
    best = bpms[np.argmax(np.where(score > 0, score, 0) * prior)]
    # Many beats on, a small error in the tempo is a large one in time.
    near = best * np.linspace(0.99, 1.01, 81)
    many = np.arange(1, max(2, int(min(len(back) / 2, 30 * frame_rate) / (60 * frame_rate / best))))
    fine = [np.interp(60 * frame_rate / bpm * many, at, back).sum() for bpm in near]
    tempo = float(near[int(np.argmax(fine))])
    beats = np.interp(60 * frame_rate / tempo * np.arange(1, 5), at, back)
    return round(tempo, 1), float(beats.mean() / back[0])


def _key(spectra, frequencies):
    """The key whose profile fits what sounds best, and how well it fits."""
    heard = (frequencies > 60) & (frequencies < 2_000)
    pitches = np.round(69 + 12 * np.log2(frequencies[heard] / 440)).astype(int) % 12
    power = (spectra[:, heard].astype(np.float64) ** 2).sum(axis=0)
    chroma = np.sqrt(np.bincount(pitches, weights=power, minlength=12))
    if chroma.std() < 1e-9:
        return None, 0.0
    fits = [(np.corrcoef(np.roll(profile, tonic), chroma)[0, 1], f"{names[tonic]} {mode}")
            for profile, names, mode in ((MAJOR, MAJOR_NAMES, "major"), (MINOR, MINOR_NAMES, "minor"))
            for tonic in range(12)]
    sure, key = max(fits)
    return key, float(sure)


def _shape(size):
    """The loudest sample in each of SHAPE_PARTS equal parts, against the loudest of all."""
    loudest = size.max(axis=1)
    edges = np.linspace(0, len(loudest), SHAPE_PARTS + 1).astype(int)
    # A song shorter than its parts lends a part the sample it falls on.
    peaks = np.array([loudest[min(start, len(loudest) - 1):max(end, start + 1)].max()
                      for start, end in zip(edges[:-1], edges[1:])])
    top = peaks.max()
    return [0] * SHAPE_PARTS if top == 0 else np.round(peaks / top * SHAPE_TOP).astype(int).tolist()


def measure(channels, rate, subject):
    """`channels` is samples by channels, as the file holds them."""
    channels = np.ascontiguousarray(channels, dtype=np.float32)
    size = np.abs(channels)
    peak = float(size.max())
    weighted = _weighted_power(channels, rate)
    power = np.square(channels).mean(axis=1)
    moments = _db(_means(power, rate, EDGE_SECONDS, STEP_SECONDS))
    steps = _db(_means(power, rate, STEP_SECONDS, STEP_SECONDS))
    edge = max(1, int(EDGE_SECONDS * rate))
    first, last = float(_db(power[:edge].mean())), float(_db(power[-edge:].mean()))
    loudest = max(float(moments.max()), first, last)
    begins = int(np.argmax(steps > steps.max() - STARTS_WITHIN)) if peak > 0 else 0
    music = None
    if subject == "music":
        passages = _lufs(_means(weighted, rate, PASSAGE_SECONDS, PASSAGE_STEP))
        spectra, frequencies, frame_rate = _spectra(channels.mean(axis=1), rate)
        tempo, tempo_sure = _tempo(spectra, frame_rate)
        key, key_sure = _key(spectra, frequencies)
        music = {
            "bpm": tempo if tempo_sure >= TEMPO_SURE else None,
            "key": key if key_sure >= KEY_SURE else None,
            "loudest": round(float(np.percentile(passages, 95)), 2),
            "softest": round(float(np.percentile(passages, 10)), 2),
            "seam": round(abs(last - first), 2),
            "shape": _shape(size),
        }
    return {
        "seconds": round(len(channels) / rate, 3),
        "loudness": round(_integrated(_means(weighted, rate, BLOCK_SECONDS, BLOCK_STEP)), 2),
        "peak": round(float(_db(peak ** 2)), 2),
        "clipped": round(float((size >= FULL_SCALE).mean()), 6),
        "startsAt": round(begins * STEP_SECONDS, 3),
        "endsUnder": round(loudest - last, 2),
        "highUnder": _high_under(channels, rate),
        "music": music,
    }
