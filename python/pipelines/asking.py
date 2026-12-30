"""How a judge is asked: small questions answered by yes or no, read from the odds of the first word, and
notes written after a blind description (docs/engines/judges.md, "How a talking judge is asked")."""

import re

# The words that count as an answer; each spelling that is one token counts.
YES = ("Yes", "yes", " Yes", " yes", "YES")
NO = ("No", "no", " No", " no", "NO")

DESCRIBE = ("Describe what you hear in one short sentence: what makes the sound, how it begins and how it "
            "ends. Say only what is there.")
DESCRIBE_SONG = ("Describe this music in one or two short sentences: its instruments, its mood, its pace and how "
                 "it develops. Say only what is there.")
# A note is one sentence; this many tokens hold it.
NOTE_TOKENS = 90
# What a change may be about.  Never loudness: every take is handed over at one.
DIRECTIONS = {
    "length": "how long it lasts",
    "attack": "how it begins",
    "tail": "how it ends and rings out",
    "matter": "what it is made of, or what plays",
    "room": "the space around it",
    "pitch": "how high or low it is",
    "brightness": "how bright or dull it is",
    "density": "how much happens in it",
    "nothing": "it needs no change",
}
NOTHING = "nothing"
_LOUDNESS = re.compile(r"\b(loud\w*|quiet\w*|soft(er|en)\w*|volume|gain|level)\b", re.I)


def question(ask):
    return f"{ask.strip()} Answer yes or no."


_STATEMENTS = (
    (r"^Is there (.*)", r"There is \1."),
    (r"^Are there (.*)", r"There are \1."),
    (r"^Is it (.*)", r"It is \1."),
    (r"^Does it (sound|feel) (.*)", r"It \1s \2."),
    (r"^Is the (\w+) (.*)", r"The \1 is \2."),
    (r"^Can (.*?) be heard(.*)", r"\1 can be heard\2."),
    (r"^(?:Does|Do) (.*)", r"\1."),
)


def statement(ask):
    """A question as the sentence a yes stands for: what a model that compares sounds with sentences is given."""
    asked = ask.strip().rstrip("?").strip()
    for pattern, sentence in _STATEMENTS:
        said = re.sub(pattern, sentence, asked)
        if said != asked:
            return said[0].upper() + said[1:]
    return f"{asked}."


def yes_probability(logits, yes_ids, no_ids):
    """The probability of yes among the words that answer, from the logits of the first word."""
    import math

    top = max(float(logits[i]) for i in (*yes_ids, *no_ids))
    yes = sum(math.exp(float(logits[i]) - top) for i in yes_ids)
    no = sum(math.exp(float(logits[i]) - top) for i in no_ids)
    return yes / (yes + no)


def batches(tails, before, most):
    """`tails` in groups of which all copies of what stands `before`, with the tails, hold at most `most` tokens; one
    at least."""
    longest = max(map(len, tails))
    size = max(1, most // (before + longest))
    return [tails[start:start + size] for start in range(0, len(tails), size)]


def answer_ids(encode, words):
    """The tokens of `words` that are one token each."""
    ids = sorted({ids[0] for ids in map(encode, words) if len(ids) == 1})
    if not ids:
        raise RuntimeError(f"no spelling of {words[0]!r} is one token")
    return ids


def wanted(probability, wants):
    return probability if wants == "yes" else 1.0 - probability


def fit(answers, questions):
    """How far the questions are met, each counting alike: which takes the notes are for."""
    return sum(wanted(answers[q["id"]], q["wants"]) for q in questions) / len(questions)


def worst(answers, questions):
    """The question a take meets worst."""
    return min(questions, key=lambda q: wanted(answers[q["id"]], q["wants"]))


def change_request(brief, unmet, subject):
    """The turn that asks for one change, after the judge has said what it heard.  It answers with a word of
    DIRECTIONS, then a sentence."""
    what = "sound" if subject == "sound" else "music"
    lines = [f"This {what} is meant for the following.", brief.strip()]
    falls = "This is not heard clearly enough" if unmet["wants"] == "yes" else "This should not be heard"
    lines.append(f"{falls}: {unmet['ask'].strip()}")
    lines.append("Loudness is set afterwards by a machine, so it is never the answer.")
    lines.append(f"Choose the one thing to change in the {what}:")
    lines += [f"- {word}: {means}" for word, means in DIRECTIONS.items()]
    lines.append("Answer with that word, a colon, and one short instruction to whoever makes it.")
    return "\n".join(lines)


def change(direction, text):
    """A direction and its instruction as one line; the direction alone when the words add nothing of use."""
    said = sentence(text, 1)
    if direction == NOTHING or said is None or _LOUDNESS.search(said):
        return direction
    return f"{direction}: {said}"


def sentence(text, most=2):
    """The first `most` sentences of what a model wrote, on one line; none when it wrote nothing."""
    text = re.sub(r"<think>.*?</think>", " ", text, flags=re.S)
    text = re.sub(r"\s+", " ", text).strip().strip('"').strip()
    parts = re.findall(r".+?[.!?](?=\s|$)|.+$", text)
    return " ".join(part.strip() for part in parts[:most]) or None
