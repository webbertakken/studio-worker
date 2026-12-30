"""Writes python/pipelines/public_sounds.py: what public recordings are to CLAP2 on average, which the counting judge
holds a take against (docs/engines/judges.md, "The counting judge").  Run by hand, when CLAP2's pin changes:

    python scripts/public-sounds.py <human_eval of PAM> [<file that names clips to leave out>]

PAM's clips and ratings: Deshmukh and others, 2024, https://zenodo.org/records/10737388, CC BY 4.0."""

import base64
import glob
import os
import sys
import textwrap

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
TARGET = os.path.join(HERE, "..", "python", "pipelines", "public_sounds.py")
sys.path.insert(0, os.path.join(HERE, "..", "python"))

# At most so many clips of each kind; a caption's five versions stay together or leave together.
MOST = 400
# What people say of sounds, to measure how far a statement's likeness wanders from clip to clip.
STATEMENTS = ("It is a thud.", "It is a voice.", "It sounds heavy.", "It is soft and dry.", "There is an engine.",
              "It is a bell that rings.", "Something breaks.", "It is calm.", "There is a steady beat.",
              "It is an animal.", "The sound is clear and clean.", "There is hiss, hum or crackle.")


def clips(folder, left_out):
    names = sorted({os.path.basename(path) for path in glob.glob(os.path.join(folder, "*", "*.wav"))} - left_out)
    versions = sorted(entry.name for entry in os.scandir(folder) if entry.is_dir())
    step = max(1, len(names) * len(versions) // MOST)
    return [os.path.join(folder, version, name) for name in names[::step] for version in versions]


def main(root, left_out_file=None):
    from pipelines import counting, takes

    left_out = set()
    if left_out_file is not None:
        with open(left_out_file, encoding="utf-8") as file:
            left_out = {line.strip() for line in file if line.strip()}
    counted = counting.Counting(os.environ.get("DEVICE", "cuda"))
    lines, spreads = [], []
    for subject, folder in (("sound", "audio"), ("music", "music")):
        found = []
        for path in clips(os.path.join(root, folder), left_out):
            channels, rate = takes.read(path)
            found.append(counted.embedding(takes.prepared(channels, rate), rate))
        found = np.stack(found)
        spread = float(np.mean([(found @ counted.sentence(said)).std() for said in STATEMENTS]))
        text = base64.b64encode(found.mean(axis=0).astype("<f2").tobytes()).decode("ascii")
        rows = "\n".join(f'        "{row}"' for row in textwrap.wrap(text, 104))
        lines.append(f'    "{subject}": (\n{rows}\n    ),\n')
        spreads.append(f'"{subject}": {spread:.4f}')
        print(f"{subject}: {len(found)} clips, spread {spread:.4f}")
    with open(TARGET, "w", encoding="utf-8") as file:
        file.write(HEAD + f"SPREAD = {{{', '.join(spreads)}}}\n\n_MEANS = {{\n{''.join(lines)}}}\n" + TAIL)


HEAD = '''"""What public recordings are to CLAP2 on average: numbers alone, no recording (docs/engines/judges.md, "The counting
judge").  Written by scripts/public-sounds.py from PAM's clips (Deshmukh and others, 2024, CC BY 4.0,
https://zenodo.org/records/10737388) with the CLAP2 that counting.py pins."""

import base64

import numpy as np

# How far a statement's likeness wanders from one public recording to the next.
'''
TAIL = '''

def mean(subject):
    """The mean embedding of public recordings of a sound or of music."""
    return np.frombuffer(base64.b64decode(_MEANS[subject]), dtype="<f2").astype(np.float32)
'''

if __name__ == "__main__":
    main(*sys.argv[1:])
