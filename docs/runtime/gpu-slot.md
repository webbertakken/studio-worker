# The gpu slot

On a machine where Spinner runs, agents and studio-worker share one GPU.
Spinner orders heavy work with **slots**: ticket files in `~/.spinner/slots/<pool>/`, one pool per
kind of work, a fixed number of jobs per pool.
studio-worker takes part in the `gpu` pool, so an agent's model run and a studio job never load the
GPU at the same time.
Spinner's spec of the pools and the ticket format is `docs/specs/016-fleet/slots.md` in Spinner.

Without Spinner on the machine (no `~/.spinner` folder), there is no pool and every job runs as before.

## Two clients, two answers

- A **studio offer** is accepted only when a `gpu` slot is free at that moment.
  Otherwise the worker rejects it as `busy`, and the studio gives it to another worker or offers it later.
  The worker log names the holders: `rejecting offer <id>: the gpu pool is full (Pixal3D 1024)`.
- A **local request** (`POST /image`, `/video`, `/mesh`, `/sound`, `/music`, `/tts`, `/stt` and a
  chat on a model that is not loaded) takes a ticket and waits in line, first come, first served, then runs.
  The request is answered when the job ends; while it waits, the worker log says so every 30 seconds.

Either way the job holds its ticket for as long as it runs, and gives it back when it ends, however it
ends.
A job that does not touch the GPU-heavy path (a chat on a model already loaded) takes no ticket.

The one-job gate ([`job_gate.rs`](../../src/job_gate.rs)) comes first: a second job inside this worker is
still turned away at once, as `busy` or a 503.
The gpu slot orders this worker against everything else on the machine.

## Saying so before an offer comes

The worker knows its answer to an offer before the studio asks, so it says it first.

- The `capabilities` of its `hello` and of every heartbeat carry `gpuHeldByOthers`: `true` while an offer would be
  turned away for the slot (`GpuPool::held_by_others`), `false` otherwise and on a machine without Spinner.
- The studio offers nothing while it is `true`, and offers again on the first heartbeat (5 s) that says `false`.
- An offer's ticket would be the last in line. So the gpu is held by others when their live tickets, waiting ones
  included, are as many as the slots, and in gaming mode.
- The tickets of this daemon's own jobs do not count: the slot frees as they end, and the studio offers the next job
  at that moment, going by the last heartbeat.
- A look writes no ticket. A pool that cannot be read is held by nobody, as an offer then runs without a ticket.
- The worker log says when it starts and when it ends: `asking for no jobs: the gpu pool is full (Pixal3D 1024)`,
  `asking for jobs again: the gpu pool has a free slot`. A change of holder in between adds no line.
- An offer sent before the studio heard of it is still rejected as `busy`.

## The ticket

The ticket is `~/.spinner/slots/gpu/<15-digit ms>-<daemon pid>-<random>.json`, written exclusively:

```json
{
  "pid": 4242,
  "pidNamespace": "4026531836",
  "pool": "gpu",
  "label": "qwen-image-2512 image",
  "holder": "studio-worker",
  "command": "studio-worker run",
  "cwd": "/home/webber",
  "takenAtMs": 0,
  "takerStart": "123456",
  "attached": false,
  "heldSinceMs": null
}
```

- `pid` and `takerStart` name the daemon (its start time on Linux, from `/proc/<pid>/stat`), so a daemon
  that crashed leaves a ticket Spinner removes, and a recycled pid never looks like the holder.
- `pidNamespace` is the PID namespace that `pid` belongs to (Linux, the inode of `/proc/self/ns/pid`; empty elsewhere).
  An agent's sandbox has a namespace of its own, where the daemon's pid is nobody's: without this field a Spinner
  reader in there takes the daemon for dead, ends its ticket, and starts another model beside the running job.
- `label` is the job's model and kind.
- `holder` is `studio-worker`: Spinner's gaming mode never freezes these jobs, it pauses the worker instead.
- `heldSinceMs` is written (a temporary file, then a rename) once the ticket holds a slot.

## Who holds the slots

The pool's slots are `pools.gpu.slots` in `~/.spinner/slots.json`, a whole number of at least 1;
without it, one per NVIDIA GPU the kernel lists (`/proc/driver/nvidia/gpus`), at least one.
While Spinner's gaming mode is on (`~/.spinner/local-llm-enabled.json` holds `"enabled": false`), the pool
has no free slots: an offer is rejected and a local request waits.

The live tickets, in name order, are the line.
A ticket that has started (`heldSinceMs` set) holds a slot whatever the count says now; the rest fill the
free slots in order.
A ticket is live while its taker runs with the same start time, or, unless it was attached, while any
process carries its mark (`SPINNER_SLOT_GPU=<ticket name>` in its environment).
A ticket that cannot be parsed is live while the pid in its name runs.
The taker of a ticket from another `pidNamespace` is found as Spinner finds it:

- On the host, whose namespace sees every process, by the host pid of the process that has the ticket's pid in the
  ticket's namespace (`/proc/<pid>/ns/pid`, and the last of `NSpid` in `/proc/<pid>/status`).
- A worker that itself runs in a sandbox cannot look into another one, so there the ticket is live.
- A ticket without a `pidNamespace` goes by its pid alone.

On macOS and Windows the worker cannot read another process's start time or environment, so every
ticket counts as live; Spinner's own readers remove the ones whose work has ended.

studio-worker never removes another program's ticket: Spinner's readers end those and log it.

## The slot log

studio-worker appends to Spinner's slot log (`~/.spinner/slots/log.jsonl`), one JSON line per event:

| Event    | When                                          | Fields beyond `atMs`, `event`               |
| -------- | --------------------------------------------- | ------------------------------------------- |
| `queued` | a local request takes a ticket                | `pool`, `label`, `pid`, `cwd`               |
| `start`  | a job's ticket holds a slot                   | the same, `waitedMs`, `waited`              |
| `end`    | a job ends and its ticket is removed          | `pool`, `label`, `pid`, `cwd`, `heldMs`, `exitCode` (null) |
| `ungated` | a waiting local request runs without its ticket | `pool`, `label`, `pid`, `cwd`, `reason` |

A rejected offer writes no line: its ticket was never in line.
A failure to append is ignored; the log is a record, never a reason to stop a job.

## Failures

When the pool folder cannot be made or a ticket cannot be written, the job runs without a ticket, and the
worker log says why (`gpu slot: running ungated: <reason>`).
A ticket that vanishes while a local request waits (removed by hand) also lets the job run ungated, logged
the same way.
