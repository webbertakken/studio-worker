"""How a judge is asked: small questions answered by yes or no, read from the odds of the first word, and
notes written after a blind description (docs/engines/torch.md, "How a judge is asked")."""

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
# At most this many weak points are named to the judge that writes the notes.
WEAK_POINTS = 3
# An answer nearer to the wanted one than this is no weak point.
WEAK_UNDER = 0.6


def question(ask):
    return f"{ask.strip()} Answer yes or no."


def yes_probability(logits, yes_ids, no_ids):
    """The probability of yes among the words that answer, from the logits of the first word."""
    import math

    top = max(float(logits[i]) for i in (*yes_ids, *no_ids))
    yes = sum(math.exp(float(logits[i]) - top) for i in yes_ids)
    no = sum(math.exp(float(logits[i]) - top) for i in no_ids)
    return yes / (yes + no)


def answer_ids(encode, words):
    """The tokens of `words` that are one token each."""
    ids = sorted({ids[0] for ids in map(encode, words) if len(ids) == 1})
    if not ids:
        raise RuntimeError(f"no spelling of {words[0]!r} is one token")
    return ids


def wanted(probability, wants):
    return probability if wants == "yes" else 1.0 - probability


def fit(answers, silence, questions):
    """Which takes the notes are for, weighed as the studio weighs: what silence gave is taken off each yes, and a
    question the judge says yes to of silence counts for nothing."""
    met = [
        wanted(max(0.0, (answers[q["id"]] - silence[q["id"]]) / (1.0 - silence[q["id"]])), q["wants"])
        for q in questions if silence[q["id"]] < 0.5
    ]
    return sum(met) / len(met) if met else 0.0


def weak_points(answers, questions):
    """The questions a take answers worst, worst first."""
    scored = sorted((wanted(answers[q["id"]], q["wants"]), q["ask"].strip(), q["wants"])
                    for q in questions)
    return [(ask, wants) for score, ask, wants in scored if score < WEAK_UNDER][:WEAK_POINTS]


def change_request(brief, weak, subject):
    """The turn that asks for one change, after the judge has said what it heard."""
    what = "sound" if subject == "sound" else "music"
    lines = [f"This {what} is meant for the following.", brief.strip()]
    if weak:
        lines.append("It falls short here:")
        lines += [f"- {ask} It should be {wants}." for ask, wants in weak]
    lines.append(f"Name the one change to the {what} that would help it most, as an instruction of one short "
                 "sentence. Speak only of what can be heard.")
    return "\n".join(lines)


def sentence(text, most=2):
    """The first `most` sentences of what a model wrote, on one line; none when it wrote nothing."""
    text = re.sub(r"<think>.*?</think>", " ", text, flags=re.S)
    text = re.sub(r"\s+", " ", text).strip().strip('"').strip()
    parts = re.findall(r".+?[.!?](?=\s|$)|.+$", text)
    return " ".join(part.strip() for part in parts[:most]) or None
