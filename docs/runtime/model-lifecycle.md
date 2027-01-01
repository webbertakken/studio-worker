# Model lifecycle

The worker is a multi-purpose model host. Besides running one-off jobs for the studio and the
local API, it keeps chosen models **loaded** in memory so local clients get warm, low-latency
answers, and it can **unload** them on request to give the memory back.

## Terms

| Term | Meaning |
| --- | --- |
| catalogue model | an entry in the local catalogue (`models.json`): id, kind, `ModelSource`, `vram_gb_estimate` |
| loaded model | a catalogue model whose weights are in memory, owned by the worker, ready to serve; a chat model [holds its context](../engines/llama.md#context) too |
| resident | persisted wish that a model is loaded; restored when the daemon starts |
| transient job | a job whose model is loaded for that job only and released after it (studio offers, local API requests for a model that is not loaded) |
| lane | the serving path of one loaded model; requests to it queue on its lane |
| admission | the check that a load or transient job fits in free device memory |
| exclusive group | catalogue models of which at most one may be loaded at a time |
| warm model | an image model a transient job left loaded in an `sd-server` child, for its `keepWarmSeconds` |
| warm server | that `sd-server` child, listening on loopback; at most one per worker |
| warm key | what must be equal to reuse a warm server: the model id, its files and its load-time flags |
| eviction | stopping the warm server before its time, to give its memory to something else |

## States

Every catalogue model has exactly one state. Only the worker changes it.

```text
            load                ok
 unloaded ────────▶ loading ──────────▶ loaded
    ▲                  │                  │
    │                  │ error            │ unload
    │                  ▼                  ▼
    │               failed ◀──error── unloading
    │                  │                  │
    └───── load ───────┘                  │ done
    ▲                                     │
    └─────────────────────────────────────┘
```

| State | Meaning | Serves requests |
| --- | --- | --- |
| `unloaded` | not in memory | transient only |
| `loading` | weights being read and placed | no (callers wait or get `model_loading`) |
| `loaded` | resident on its lane | yes |
| `unloading` | draining in-flight requests, then freeing memory | no (new requests get `model_unloading`) |
| `failed` | the last load or unload failed; carries the reason | transient only |

### Transitions and guards

- `load` from `unloaded` or `failed`: admission first; on refusal the state is unchanged and the
  call is rejected with `insufficient_memory` (needed and free bytes attached). Otherwise the
  state becomes `loading`, then `loaded` or `failed`.
- `load` while `loading` or `loaded`: no-op, answers the current state.
- `load` of a model in an exclusive group first unloads the loaded member of that group.
- `unload` from `loaded`: `unloading`, drain in-flight requests (bounded wait), free, `unloaded`.
- `unload` while `unloaded`, `unloading` or `failed`: no-op, answers the current state (a `failed`
  model is moved to `unloaded`).
- `unload` while `loading`: the load completes first, then the unload runs.
- A load or unload never runs concurrently with another for the same model.

### Invariants

- A model is in exactly one state; `loaded` implies its weights are in memory, and a chat model's context with
  them.
- At most one member of an exclusive group is `loading` or `loaded`.
- Admission never lets the sum of loaded estimates plus a new load exceed free memory minus the
  safety margin.

## Residency

- `load` through the API sets `resident = true`; `unload` sets `resident = false`.
- Residency is stored per model in `<config dir>/residency.json`, separate from the catalogue, so
  a studio catalogue sync never changes it.
- When the daemon starts it loads every resident model, in catalogue order. A resident model that
  fails to load stays resident and shows `failed`; one that admission refuses stays resident and
  `unloaded`. Either is logged, and the next start tries again. A resident id missing from the
  catalogue is logged and skipped.
- Swapping within an exclusive group clears the outgoing model's residency; the incoming load
  waits for it to unload (bounded) and is admitted against the memory the swap frees.
- Deleting a catalogue model unloads it and drops its residency.

## Concurrency

- Transient jobs keep the existing one-at-a-time job gate: at most one transient job runs.
- Each loaded model serves on its own lane, alongside transient jobs and other lanes; admission,
  not the job gate, keeps them inside device memory.
- A lane serves one request at a time; a streaming session holds its lane until it closes.
- A transient job frees its model when it ends; nothing stays in memory that the host cannot
  see. Keeping a model warm is what residency is for.
- A loaded LLM serves from its own [llama process](../engines/llama.md#llama-process). When that
  process ends during a request (llama.cpp aborts on a GPU out-of-memory), the request fails, the
  model stays `loaded`, and its next request starts a new process.
- A transient job is admitted only if its model fits next to the loaded models; otherwise it is
  refused (`insufficient_memory`) and, for a studio offer, rejected so another worker takes it.
  - A studio offer is admitted against its `vramGbEstimate` before the job slot is reserved
    (`ModelHost::admit_transient`). A refusal is a `reject` with code `insufficient_memory` and the
    refusal as its reason; the studio requeues the job with no attempt counted.
  - A local API request for a model that is not loaded is admitted against the catalogue
    estimate; a refusal answers `409` with the refusal.
  - When device memory cannot be measured at all (no probe and no total, or no model host), the
    job is admitted unmeasured, with a warning: a worker without a readable device runs jobs as it
    did before admission.
  - Each decision logs `op="admit"`: "transient job admitted" (info) or "transient job refused"
    (warn).
  - PCWebber found the gap: two residents held 5.7 GB, and a Qwen3 32B clue job (21 GiB with its 8K
    context) loaded 16.1 GiB of weights into the 16.4 GiB left. Creating its llama context then
    failed, three attempts each.

## Admission

- Needed: the catalogue model's `vram_gb_estimate`.
- Free: the device's free memory as probed now (`admission.rs`), minus a safety margin of 1 GiB (`ADMISSION_MARGIN_GIB`).
- So a card never admits more than its size less that margin. The worker announces no larger `vramThresholdGb`
  (`vram_per_job_gb`), whatever its owner set, and says so in its log: a job that can never fit is not offered.
  Evidence: from 25 to 31 December 2026 an 11 and a 12 GB card, each set to its own size, refused 1,463 offers for
  memory. 1,454 of them were of jobs of 11 or 12 GB, which neither card can admit even when empty.
- A device that does not answer within 10 s (`PROBE_PATIENCE`) is refused everything, with `the GPU does
  not answer: nvidia-smi said nothing for 10 s` as the reason: its driver hangs, and so would the job.
  The studio gives the job to another worker, with no attempt counted.
- A transient job whose engine keeps its weights in host memory (`offloadToCpu` without `mmap`)
  must also fit in the host memory available: see
  [memory ceiling](memory-ceiling.md#admission-of-host-memory).
- A load that is refused changes nothing and says why; there is no silent fallback to CPU.

## Warm models

A transient image job whose model sets `keepWarmSeconds` (see
[model source](model-source.md#keep-warm)) leaves its model loaded in a warm server, so the next
job for the same model skips the load ([sd-cpp warm server](../engines/sdcpp.md#warm-server)). A
song does the same in the warm music service ([acemusic](../engines/acemusic.md#the-warm-service)),
and a hearing in the warm judge ([judges](../engines/judges.md#the-warm-judge)).  Every rule below
covers them alike, except that a failure there fails the song or the hearing: there is no per-job
fallback.

- A warm model is neither loaded (it has no lane and no lifecycle state) nor gone: it holds device
  memory until it expires, is replaced or is evicted.
- Admission: a transient job for the warm model is admitted without a memory check, because its
  memory is already in use for it. Any other transient job or load evicts the warm server first,
  then is admitted as below against the memory that frees. A transient job evicts it only when no
  job is using it (`evict_idle`), never waiting: a studio offer is answered at once, and a warm
  model busy with a picture or a song counts as memory in use. Which model is warm (`holds`) is
  answered without waiting as well. An offer once waited 88 s on a song, the worker heartbeating
  idle, and the studio gave the offer up meanwhile.
- Expiry: the warm server stops `keepWarmSeconds` after its last job (checked every 5 s).
- Eviction: also when the operator pauses the worker, when `onlyWhenIdle` is on and the person
  becomes active, and when the daemon stops. A warm server never outlives the daemon: on Linux the
  kernel stops it with the daemon (`PR_SET_PDEATHSIG`); elsewhere the daemon stops it on exit.
- A warm failure (start, ready, generate) logs a warning, evicts, and runs the job on `sd-cli`:
  a job never fails because of the warm path.

## Local API

All routes require the bearer token (see [local API](../local-api.md)).

| Method | Path | Answers |
| --- | --- | --- |
| `GET` | `/models` | the catalogue, each entry with `state`, `resident`, `since`, `loadable` and, when failed, `error` |
| `GET` | `/models/:id/state` | `{ id, state, resident, error?, since }` |
| `POST` | `/models/:id/load` | `202` loading / `200` already loaded / `409 insufficient_memory` / `404` unknown / `400` disabled |
| `POST` | `/models/:id/unload` | `202` unloading / `200` already unloaded / `404` unknown |

## Tray UI

The tray UI's Models page lists every catalogue model with its state, residency and since,
and offers Load / Unload per the guards above; Load only for `loadable` models (engines
with an in-process loader).  See [daemon and tray UI](daemon-and-tray.md).

## Observability

Every transition and every refusal logs one line under target `studio_worker::lifecycle` with
`op` (`load`, `unload`, `admit`, `restore`), `model`, `from`, `to`, and on failure `error`.
A load that fails is logged at error level, so [error reports](../operations/error-reports.md) tell it.
