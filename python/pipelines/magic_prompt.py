"""Ideogram 4.6's magic prompt on more than one seed (docs/engines/torch.md, "The image kind").  The LoRA samples
its caption; on some prompts and seeds it falls into a loop, listing the same elements until its token limit,
and upstream refuses the cut-off caption.  The seed is the job's, so a retry loops the same way: the next seed
draws a different caption.  Standard library only, so its tests need no torch."""

# Seeds tried before the prompt is refused: the job's, then the next.  A looping caption takes about 8 minutes,
# so two stay well inside the 30-minute run limit; the next seed escaped the loop on both prompts measured.
ATTEMPTS = 2
# Upstream's words when a caption reaches the token limit (`Qwen3VlLoraMagicPrompt._generate`).
CUT_OFF = "the response is cut off"


class RunsOn(Exception):
    """Every seed's caption ran past the token limit: the prompt, not the machine (the job's bad input)."""


def expand_on_seeds(expand, seed, log):
    """The caption `expand(seed)` makes, drawn again on the next seed while it runs past the limit."""
    for attempt in range(ATTEMPTS):
        try:
            return expand(seed + attempt)
        except RuntimeError as error:
            if CUT_OFF not in str(error):
                raise
            log(f"the magic prompt ran on past its limit on seed {seed + attempt}: {error}")
    raise RunsOn(f"the magic prompt ran on past its token limit on {ATTEMPTS} seeds "
                   f"({seed} to {seed + ATTEMPTS - 1}); reword the prompt")
