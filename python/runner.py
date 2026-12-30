"""studio-worker's torch runner: one pipeline, one job (docs/engines/torch.md, "Runner protocol").

    python -u runner.py <request.json>
    python -u runner.py --serve

With `--serve` it reads the path of a request from each line of its stdin and keeps what a pipeline loaded for
the next one; it ends when its stdin closes, or at a failure other than bad input.

stdout carries events only, one JSON object per line; everything else anything prints goes to
stderr. Exit codes: 0 done, 2 out of device memory within the budget, 3 bad input, 4 out of device
memory other programs hold, 1 anything else.
"""

import importlib
import json
import os
import sys
import threading
import time
import traceback

EXIT_DONE = 0
EXIT_INTERNAL = 1
EXIT_OUT_OF_MEMORY = 2
EXIT_BAD_INPUT = 3
EXIT_DEVICE_BUSY = 4
# How often the runner checks that the worker that started it still runs.
PARENT_WATCH_SECONDS = 2.0
GIB = 1024 ** 3


def take_stdout_for_events():
    """Keep the real stdout for events and send everything printed to stderr."""
    events = os.fdopen(os.dup(1), "w", buffering=1)
    os.dup2(2, 1)
    sys.stdout = sys.stderr
    return events


def ask_for_the_end_signal():
    """Have the kernel end this process with the thread of the worker that started it."""
    try:
        import ctypes
        import signal

        PR_SET_PDEATHSIG = 1
        ctypes.CDLL("libc.so.6", use_errno=True).prctl(PR_SET_PDEATHSIG, signal.SIGKILL)
    except Exception as error:  # not Linux, or no libc: the watch below still holds
        print(f"[runner] no parent-death signal ({error}); watching the parent", file=sys.stderr)


def die_with_parent():
    """End this process soon after the worker that started it ends, however it ends."""
    parent = os.getppid()

    def watch():
        while True:
            time.sleep(PARENT_WATCH_SECONDS)
            if os.getppid() != parent:
                os._exit(EXIT_INTERNAL)

    threading.Thread(target=watch, daemon=True, name="parent-watch").start()


def cap_device_memory(torch, budget_gib):
    """Cap this process's CUDA allocator at the budget, so it never takes another model's memory."""
    total = torch.cuda.get_device_properties(0).total_memory
    fraction = min(1.0, budget_gib * GIB / total)
    torch.cuda.set_per_process_memory_fraction(fraction, 0)
    print(f"[runner] device memory capped at {budget_gib} GiB ({fraction:.3f} of the card)",
          file=sys.stderr)


def peak_main_memory_gib():
    """The most main memory this process has held, mapped files included."""
    import resource

    return resource.getrusage(resource.RUSAGE_SELF).ru_maxrss / 1024 ** 2


def run_request(path, torch, emit):
    """One job.  Returns the exit code it ends with."""
    from pipelines.common import BadInput
    from pipelines.device_memory import out_of_memory_class

    started = time.monotonic()
    with open(path, encoding="utf-8") as file:
        request = json.load(file)
    try:
        cap_device_memory(torch, request["budgetGib"])
        torch.cuda.reset_peak_memory_stats()
        pipeline = importlib.import_module(f"pipelines.{request['pipeline']}")
        emit("stage", name="prepare")
        pipeline.prepare(request)
        measured = pipeline.run(request, lambda name: emit("stage", name=name))
        size = os.path.getsize(request["output"])
        print(f"[runner] at most {peak_main_memory_gib():.1f} GiB of main memory", file=sys.stderr)
        emit(
            "done",
            **{pipeline.MEASURE: int(measured)},
            bytes=size,
            vramPeakGib=round(torch.cuda.max_memory_allocated() / GIB, 2),
            seconds=round(time.monotonic() - started, 1),
        )
        return EXIT_DONE
    except BadInput as error:
        emit("failed", **{"class": "bad_input", "message": str(error)})
        return EXIT_BAD_INPUT
    except torch.cuda.OutOfMemoryError as error:
        traceback.print_exc()
        # torch's message runs on for lines about allocator settings: its first two sentences say it.
        text = str(error).splitlines()[0] if str(error) else "CUDA out of memory"
        held = torch.cuda.memory_reserved()
        failure = out_of_memory_class(text, held, request["budgetGib"])
        print(f"[runner] {failure}: held {held / GIB:.2f} GiB of the {request['budgetGib']} GiB budget",
              file=sys.stderr)
        emit("failed", **{"class": failure, "message": ". ".join(text.split(". ")[:2])})
        return EXIT_DEVICE_BUSY if failure == "device_busy" else EXIT_OUT_OF_MEMORY
    except Exception as error:
        traceback.print_exc()
        emit("failed", **{"class": "internal", "message": f"{type(error).__name__}: {error}"})
        return EXIT_INTERNAL


def serve(requests, run):
    """Run every request of `requests`, a path a line, until they end or one breaks the process."""
    for line in requests:
        if not line.strip():
            continue
        ended = run(line.strip())
        if ended not in (EXIT_DONE, EXIT_BAD_INPUT):
            return ended
    return EXIT_DONE


def main(argv):
    events = take_stdout_for_events()

    def emit(event, **fields):
        events.write(json.dumps({"event": event, **fields}) + "\n")

    serving = argv[1] == "--serve"
    die_with_parent()
    # A runner that serves outlives the thread that started it.
    if not serving:
        ask_for_the_end_signal()
    try:
        import torch
    except Exception as error:
        emit("failed", **{"class": "internal", "message": f"torch does not import: {error}"})
        return EXIT_INTERNAL
    if not torch.cuda.is_available():
        emit("failed", **{"class": "internal", "message": "CUDA is not available to torch"})
        return EXIT_INTERNAL
    if serving:
        return serve(sys.stdin, lambda path: run_request(path, torch, emit))
    return run_request(argv[1], torch, emit)


if __name__ == "__main__":
    sys.exit(main(sys.argv))
