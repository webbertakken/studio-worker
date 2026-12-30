"""How a judge is asked: small questions answered by yes or no, read from the odds of the first word, and
notes written after a blind description (docs/engines/judges.md, "How a judge is asked")."""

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


def met(answers, silence, questions):
    """How far each question that counts is met, by its id, as the studio reads it: what silence gave is taken off
    each yes, and a question the judge says yes to of silence counts for nothing."""
    return {
        q["id"]: wanted(max(0.0, (answers[q["id"]] - silence[q["id"]]) / (1.0 - silence[q["id"]])), q["wants"])
        for q in questions if silence[q["id"]] < 0.5
    }


def fit(answers, silence, questions):
    """Which takes the notes are for."""
    each = met(answers, silence, questions).values()
    return sum(each) / len(each) if each else 0.0


def worst(answers, silence, questions):
    """The question a take meets worst; none when no question counts."""
    each = met(answers, silence, questions)
    return min((q for q in questions if q["id"] in each), key=lambda q: each[q["id"]], default=None)


def change_request(brief, unmet, subject):
    """The turn that asks for one change, after the judge has said what it heard.  It answers with a word of
    DIRECTIONS, then a sentence."""
    what = "sound" if subject == "sound" else "music"
    lines = [f"This {what} is meant for the following.", brief.strip()]
    if unmet is not None:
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
