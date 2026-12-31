# studio-worker wiki

Project-level documentation. Architecture deep-dives, concept
pages, operator playbooks, contributor reference.

For day-to-day install / register / first-run instructions, see the
top-level [`README.md`](../README.md).  For active plans, see
[`plans/`](../plans).

## Architecture

- [Overview](architecture/overview.md) — what the worker is, how it
  boots, the lifecycle of one job, every Rust module's role, the
  HTTP + WebSocket surfaces it speaks to the studio.
- [Flows](architecture/flows.md) — every flow end-to-end
  (registration, WS session, offer/dispatch, model provisioning,
  result delivery, failure/retry, pause, logs, update, UI), each
  cross-referenced to the studio-side implementation.

## Runtime

- [Daemon and tray UI](runtime/daemon-and-tray.md) — the headless daemon hosts every
  model and job; the always-on tray UI is its client over the local API: per-job logs,
  thumbnails, model lifecycle, display wait.
- [Model lifecycle](runtime/model-lifecycle.md) — loaded models, residency, admission, and warm image
  models (`keepWarmSeconds`): an `sd-server` kept between jobs, evicted for anything else.
- [Release origin](runtime/release-origin.md) — which releases a worker installs, how a release is
  signed, and the programs the engines pin by sha256.
- [Machine id](runtime/machine-id.md) — the hashed OS machine identifier that lets the studio
  recognise a reinstall and keep its contribution together.
- [Memory ceiling](runtime/memory-ceiling.md) — on Linux the worker runs in a capped systemd
  user scope; admission checks host memory for jobs that offload their weights.
- [Gpu slot](runtime/gpu-slot.md) — on a machine with Spinner, every job holds a ticket in its `gpu`
  pool: a studio offer is turned away while the pool is full, a local request waits in line.
- [Lend to Spinner](runtime/lend-to-spinner.md) — a Windows computer runs the test runs that wait in line on
  a Spinner on its network, in a Linux environment the worker makes and keeps.
- [Local API](local-api.md) — loopback HTTP API: generation, catalogue, lifecycle,
  daemon control.

- [Job inputs](runtime/job-inputs.md) — which addresses a job's pictures and audio may come from,
  and what the studio is told when one cannot be fetched.
- [ModelSource](runtime/model-source.md) — studio-driven download
  spec attached to every Offer.  The contract that lets the worker
  serve any model the studio adds without a rebuild.
- [Pause / Resume](runtime/pause-resume.md) — runtime-only operator
  toggle that replaces the legacy persisted `auto_enabled` field.
- [Error reports](operations/error-reports.md) — what a worker tells its makers when something breaks,
  who decides about it, and the list of all that can be sent.
- [No-fallback policy](operations/no-fallback.md) — every offer
  carries `task` + `modelSource`; the synthetic engine only serves
  models whose source engine is `synthetic`.

## Engines

- [sd-cpp engine](engines/sdcpp.md) — real image inference via
  `stable-diffusion.cpp` as a subprocess.  Auto-provisions `sd-cli`
  and downloads model weights on demand, cached in `cfg.models_root`; a warm server answers
  repeat pictures in about a second, and FLUX.1 brings its CLIP-L and T5-XXL encoders as file roles.
- [llama engine](engines/llama.md) — chat models (llama.cpp) in a llama process per model, so a
  llama.cpp abort ends one job, not the daemon; structured output and vision.
- [torch engine](engines/torch.md) — PyTorch models with custom CUDA extensions in a child process;
  chains of them as one job (TRELLIS.2 refined by UltraShape)
  per job: image to 3D (`mesh`) with Pixal3D, TRELLIS.2 and Hunyuan3D 2.1.
- [judges](engines/judges.md): `audio_judge`, models that hear takes of a sound or a song and say how well each fits,
  on the torch engine
- [sa3 engine](engines/sa3.md): `sound`, a sound effect made from words by Stable Audio 3 Small SFX
  through `sa3.cpp`'s `sa3-generate` per job; `POST /sound` on the local API, and studio jobs once the operator switches the model on.
- [acemusic engine](engines/acemusic.md): `music`, a song made from a description and lyrics by
  ACE Music V1 Flash through ACE Music's `acemusic` service, kept warm; `POST /music` on the local
  API, and studio jobs once the operator switches the model on.
- [convert engine](engines/convert.md): `model_convert`, a published classifier converted to ONNX
  with tf2onnx on the CPU and scored on a held-out gate set (Doodle Games' guesser).
- [vision engine](engines/vision.md): animal detection (MegaDetector, YOLO) and species
  classification on ONNX Runtime, CUDA when present; `/vision/*` on the local API.
- [Wake word training](engines/wake-word.md): train a microWakeWord model (ESPHome's format) for
  a phrase as a local job; `/wake-words` on the local API.

## Operations

- [Releases](operations/release.md) — the release pipeline and its assets; the CUDA variant of
  the x86_64 Linux build, how the installer picks it and how auto-update keeps it.
- [Dependencies](operations/dependencies.md) — how old a crate version must be to enter
  `Cargo.lock`, what holds it back, and how a security fix goes in at any age.
- [Installing sd-cli](operations/sd-cli-install.md) — the worker
  auto-provisions `sd-cli`; this is the override / manual-install
  playbook (CUDA build, air-gapped mirror, unsupported targets).
- [Dev loop (PM2 + cargo-watch)](operations/dev-loop.md) — the two
  flavours of dev process and when to use each.
- [Job-state recovery](operations/recovery.md) — D1 reset SQL for
  zombie / synthetic-bad / failed rows.
- [Provider keys](operations/provider-keys.md) — where the hosted providers' keys live (the
  studio Worker, never this worker) and how to prove a rotation.

## Screenshots

[Home](screenshots/home.png) ·
[Home (a new worker)](screenshots/home-new.png) ·
[Jobs](screenshots/jobs.png) ·
[Jobs (a failed job)](screenshots/jobs-failed.png) ·
[Models](screenshots/models.png) ·
[Worker](screenshots/worker.png) ·
[Worker (waiting for approval)](screenshots/worker-register.png) ·
[Logs](screenshots/logs.png) ·
[Config](screenshots/config.png) ·
[Lend to Spinner](screenshots/lend-to-spinner.png) ·
[Daemon not reachable](screenshots/daemon-unreachable.png)
