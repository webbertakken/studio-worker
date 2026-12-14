"""Why a run ran out of device memory (docs/engines/torch.md, "Runner protocol"): its own budget, or
the device's free memory, which other programs on the machine hold.  Standard library only, so its
tests need no torch."""

import re

GIB = 1024 ** 3
_UNITS = {"B": 1, "KiB": 1024, "MiB": 1024 ** 2, "GiB": GIB}
_TRIED = re.compile(r"Tried to allocate ([0-9.]+) (B|KiB|MiB|GiB)")


def requested_bytes(message):
    """The allocation torch's out-of-memory message says it tried, or None."""
    found = _TRIED.search(message)
    if found is None:
        return None
    return int(float(found.group(1)) * _UNITS[found.group(2)])


def out_of_memory_class(message, held_bytes, budget_gib):
    """`device_busy` when the allocation would have fitted the run's budget, so the device's memory
    ran out first: another program holds it, and a later run may fit.  `out_of_memory` when the run
    would have passed its budget, or the message names no allocation: the job needs more than it
    may take, on any worker."""
    requested = requested_bytes(message)
    if requested is not None and held_bytes + requested <= budget_gib * GIB:
        return "device_busy"
    return "out_of_memory"
