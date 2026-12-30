"""How the counting judge is asked: a question becomes the statement a yes stands for (docs/engines/judges.md, "How
it answers")."""

import re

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
