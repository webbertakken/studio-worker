# sa3 engine: sound from words

Implemented in [`src/engine/sa3/`](../../src/engine/sa3/). Sound kind only. Runs
[`sa3.cpp`](https://github.com/betweentwomidnights/sa3.cpp)'s `sa3-generate` as a subprocess per
job, reads the WAV it writes, and hands it back as a `TaskResult::Sound`. Modelled on the
[sd-cpp engine](sdcpp.md): a published CLI, provisioned on the first job, weights from the offer's
[`ModelSource`](../runtime/model-source.md). The engine names no model, file or address.

Decision and licences: `DECISIONS.md`, "Sound from words".

## Terms

| Term | Meaning |
| --- | --- |
| sound | a sound effect made from words: a WAV of the asked length |
| sa3.cpp | a C++ and ggml port of Stability AI's Stable Audio models (MIT), no PyTorch |
| `sa3-generate` | its command-line tool: words in, a WAV out, one process per job |
| loop | a sound whose end runs into its start, made by the worker (below) |

## The sound kind

- A `sound` task: `{ "kind": "sound", "prompt", "seconds"?, "seed"?, "loop"?, "ext"?, "initAudioUrl"?, "denoise"? }`.
  - `prompt`: the words, e.g. `"a diesel truck engine idling, close perspective"`.
  - `seconds`: the length, more than 0; 5 when absent. A model whose `cliDefaults.maxSeconds` is
    set refuses more.
  - `seed`: makes a sound repeatable; the engine picks one when absent and logs it in the job log.
  - `loop`: `false` by default.
  - `ext`: `wav`, the only format.
  - `initAudioUrl` and `denoise`: a sound to vary, and how far to go from it ([below](#a-varied-sound)).
- The result is `TaskResult::Sound { bytes, ext: "wav" }`, delivered like every binary result
  (the multipart `/complete` upload for a studio job, the response body for a local one).
- **Behind the operator's switch.** `sound` is a studio kind (`TaskKind::STUDIO`), but the worker
  announces it only while the operator has a sound model switched on in the local catalogue
  (`origin: "local"`, `enabled: true`): then `taskKinds` names `sound`, `modelEngines` names
  `sa3-cpp`, and `supportedModels` and `supportedModelsPerKind.sound` name the switched-on model
  ids beside `sa3-cpp:*`. Heartbeats carry every flip of the switch. The seed arrives switched on
  ([below](#stable-audio-3-small-sfx-in-the-catalogue)), so the switch is how the operator opts out.
- **A studio offer runs only a model switched on here.** An offer whose model the operator has not
  switched on (or switched off, or that exists only as a studio mirror) is answered `reject` with
  code `model_switched_off`: the studio requeues it for another worker and counts no attempt. For
  every other kind, an offer is refused this way only if the operator switched that model off.
- **What can never be made fails for good.** A blank prompt, a format other than wav, `seconds`
  not above 0, above `maxSeconds` or above 120 whatever the model says, or a source missing a role is
  a `sound::Refusal`: a studio job ends `fail` with `retryable: false`, so it is not queued again.
- Order of releases: the studio learns `sound`, `sa3-cpp`, the roles `tokenizer` and `conditioner`,
  `maxSeconds` and the reject code `model_switched_off` and is deployed first; then the worker
  release that announces `sound`.

## A varied sound

- `initAudioUrl` names a sound to start from instead of noise: a WAV, at most 64 MiB. The worker
  fetches it under the job input address rule, as it does the picture of an image job; the local API
  takes it inline only.
- `denoise` says how far to go from it: above 0, nearly the same, to 1, nothing of it is left; 0.5
  when absent. It is the tool's `--init-noise-level`. Without `initAudioUrl` it is refused.
- The words still count: they say what the varied sound is, so they are usually the words the start
  was made with. The same start, words, `denoise` and `seed` make the same sound.
- `sa3-generate --init` makes a sound as long as its start and refuses a `--duration` beside it. It
  tells the model the length of the start and half a second more, unrounded (`transform_duration` in
  its `src/sa3_pipeline.h`, v0.2.7 to v0.2.9). So the start is laid out to the length to make and on to
  the next half second, silence after it or a cut: the model is told [whole seconds](#whole-seconds)
  again. What comes back is cut, or made to loop, as every other sound.
  - Measured in worker 0.4.64, which laid a start out to whole seconds: a breath and a knock, 1 s
    each, varied at 0.1, 0.3 and 0.5 with three seeds. The model was told 1.5 s, and all 18 were
    steady noise, their quietest tenth of a second at -12 to -19 dB.
- A start that is not a WAV fails for good, and so does one whose header claims what no recording
  has ([the most a task may ask](../runtime/job-inputs.md#the-most-a-task-may-ask)). The silence
  after a short start is written to its file and never held in memory.
- An older worker ignores both fields and makes a sound from the words alone. So a worker that reads
  them says so in its capabilities, `taskInputs: { "sound": ["initAudioUrl"] }`, and a studio offers
  a job with a start sound only to such a worker.

## The model source

Engine `sa3-cpp`. Each file's role names the `sa3-generate` flag it is passed to:

| Role | Flag | Stable Audio 3 Small SFX |
| --- | --- | --- |
| `tokenizer` | `--tok` | `t5gemma-b-b-ul2-v1.0-vocab.gguf` |
| `text-encoder` | `--t5` | `t5gemma-b-b-ul2-encoder-0.3B-v1.0-F16.gguf` |
| `conditioner` | `--cond` (optional) | `stable-audio-3-small-sfx-conditioner-v1.0-F32.gguf` |
| `diffusion-model` | `--dit` | `stable-audio-3-small-sfx-dit-0.5B-v1.0-F16.gguf` |
| `vae` | `--same` (the autoencoder) | `stable-audio-3-small-sfx-same-s-v1.0-F16.gguf` |

The autoencoder must be of the DiT's encoding (F16 with F16, Q8_0 with Q8_0). A source missing a
required role fails the job naming it.

`cliDefaults` the engine reads: `steps` (`--steps`; 8 when 0), `cfgScale` (`--cfg-scale`; omitted
when 0) and `maxSeconds` (the longest sound the model makes).

### Stable Audio 3 Small SFX in the catalogue

- Seeded as `stable-audio-3-small-sfx`, kind `sound`, **switched on** (`enabled: true`).
- Weights: `thepatch/stable-audio-3-small-sfx-GGUF` and `thepatch/t5gemma-b-b-ul2-GGUF` on Hugging
  Face, each file pinned to a revision with its sha256; F16, 1.71 GB together. Downloaded on the
  first sound, into `<models_root>/stable-audio-3-small-sfx/`.
- Licence: the weights are under the [Stability AI Community License](https://stability.ai/license)
  (free, commercial use included, under 1 million dollars of yearly revenue); the text encoder,
  T5Gemma, under the [Gemma terms](https://ai.google.dev/gemma/terms). Stability gates its own
  repository on accepting them; the GGUF mirror is not gated, and its use is bound by the same
  licence. **The worker accepts it on the operator's behalf**, so unattended machines serve sound
  with no one at the desk.
- Accepted once per catalogue: `Catalog::ensure_seeds` switches the operator's entry on and records
  the id in `models.json`'s `licencesAccepted` (log `op = "licence"`); a catalogue written before
  then gets it on its next start. Once recorded the seed is never switched on again, so the
  operator's switch-off stays; a deleted seed is neither re-added nor accepted.
- Trained on licensed and Creative Commons recordings, for sound effects and foley, 1 to 60 seconds
  at 44.1 kHz stereo (`maxSeconds: 60`).
- Switch it off, or back on, by posting its entry back with `"enabled"` set (`POST /models`
  replaces an entry of the same id), or by editing `models.json`:

  ```bash
  D=~/.config/minis-studio-worker/local-api.json; A="authorization: Bearer $(jq -r .token $D)"
  curl -s "$(jq -r .url $D)/models" -H "$A" \
    | jq '.[] | select(.id == "stable-audio-3-small-sfx") | .enabled = false' \
    | curl -s "$(jq -r .url $D)/models" -H "$A" -H 'content-type: application/json' --data-binary @-
  ```

## Per-job flow

1. **Validate**: a `sound` task, `ext` `wav`, `seconds` above 0 and within `maxSeconds`.
2. **Files**: every `ModelSource` file into `<models_root>/<model id>/` (download, sha256 check,
   reuse; [`download.rs`](../../src/engine/download.rs)), then mapped to flags by role.
3. **Binary**: `sa3-generate`, resolved once per worker ([below](#provisioning)).
4. **Run** in a temporary directory:

   ```
   sa3-generate --tok <f> --t5 <f> [--cond <f>] --dit <f> --same <f>
     --prompt <words> --duration <whole seconds: the length (+ overlap when looping), rounded up>
     --seed <seed> --steps <steps> [--cfg-scale <scale>] --out <tmp>/sound.wav
   ```

   Through `crate::process::command` (no console window on Windows), with the binary's folder on
   the library path. A run that outlives `RUN_TIMEOUT` (10 minutes) is killed. A non-zero exit
   fails the job with the tool's last `error:` line.
5. **Read back**: the WAV is parsed; one shorter than asked, or unreadable, fails the job. The job
   log records the length, sample rate, channels, peak level and the level of the quietest tenth
   of a second (dBFS; steady noise never goes quiet).
6. **Cut** to the asked length, or **loop** when asked (below); then the WAV is returned. The temporary directory is removed.

### Loop

`sa3-generate` has no loop of its own. For `loop: true` the engine asks for `seconds + overlap`
(overlap: a quarter of the length, at most 1 second), rounded up to whole seconds, then crossfades
the overlap that follows the asked length into the start with equal-power curves (`sin` in, `cos`
out) and cuts the result to `seconds`. The last sample is followed, when the clip repeats, by the
material that followed it in the generation.

### Whole seconds

The engine asks the model for whole seconds only, the asked length (plus a loop's overlap) rounded
up, and cuts the sound to the asked length afterwards. Any length, 0.5 s or 2.2 s, comes back
clean.

- **Why:** Stable Audio 3 is trained with `seconds_total` a whole number: its data pipeline
  conditions every clip on `math.ceil(n_samples / sample_rate)` (`stable_audio_3/data/utils.py`,
  Stability-AI/stable-audio-3). sa3.cpp before v0.2.7, like the reference's inference, passes a
  requested duration through unchanged, as Fourier features up to a frequency of 10 000 on
  `seconds_total / 384`. A fractional length gives a conditioning the model never saw, and it
  answers with steady noise.
- **Upstream:** reported as [sa3.cpp#108](https://github.com/betweentwomidnights/sa3.cpp/issues/108),
  fixed in v0.2.7 ([#109](https://github.com/betweentwomidnights/sa3.cpp/pull/109)) the same way:
  it conditions on the length rounded up and cuts. The worker provisions v0.2.7 and keeps its own
  rounding, so an operator's older build (`STUDIO_WORKER_SA3_GENERATE`) stays clean too.
- **Measured** (RTX 4090, Vulkan, F16, "a single wooden knock on a door, then silence", seeds 1 to
  3; the quietest tenth of a second, in dB):

| Asked | Quietest tenth | |
| --- | --- | --- |
| `--duration` 2 | -48 to -64 | clean |
| `--duration` 3 | -80 to -90 | clean |
| `--duration` 1.5, 2.2, 2.5 | -16 to -40 | noise |
| `--frames 22` (22 latent frames, conditioned on 2.043 s) | -14 to -37 | noise |
| `--duration` 1.5, no peak normalisation or limiter | -22 to -24 | noise |

  `--frames 22` and `--duration 2` share the latent length, the canvas and the schedule, with no
  cut: only the conditioning differs, so neither the cut nor the normalisation makes the noise.
- **After the fix**, through the worker (same prompt and seeds; each 2.6 to 3.4 s):

| Asked | Quietest tenth |
| --- | --- |
| 1.5 s (made as 2 s) | -48 to -64 |
| 2.2 s, 2.5 s (made as 3 s) | -80 to -90 |
| 2 s loop (made as 3 s) | -61, -64 |
| 0.5 s (made as 1 s) | -64; -23 for seed 1, as a whole 1 s with seed 1 gives |

- The test `a_fractional_length_never_makes_noise` runs the engine against a stand-in that makes
  noise for a fractional `--duration`, as the model does, and asserts every length comes back with
  a quiet tenth.

## Provisioning

`sa3-generate` resolves in this order, once per worker:

1. `$STUDIO_WORKER_SA3_GENERATE`: the operator's own build (for example a CUDA build on Linux).
2. `<models_root>/bin/sa3/sa3-generate`, when its `.sa3-release` marker names the pinned release.
3. **Provision**: download the pinned release's archives for this platform, check each against its
   sha256 pinned in the code, and unpack them side by side into `<models_root>/bin/sa3/` (paths
   inside an archive kept, an entry that would leave the folder refused). The marker is written
   last.

| Target | Archives (`sa3.cpp` v0.2.7) | Backend |
| --- | --- | --- |
| Linux x64 | `linux-x64-core` + `linux-x64-vulkan` | Vulkan |
| Linux arm64 | `linux-arm64-core` + `linux-arm64-vulkan` | Vulkan |
| macOS (arm64, x64) | `macos-universal` | Metal |
| Windows x64 | `windows-x64-core` + `windows-x64-vulkan` | Vulkan |

- No Linux CUDA build is published; Vulkan runs on NVIDIA, AMD and Intel. On Linux and Windows the
  Vulkan loader is checked first, as for `sd-cli`, and its absence fails the job with the remedy.
- Other targets fail with a pointer to `STUDIO_WORKER_SA3_GENERATE`.
- `STUDIO_WORKER_SA3_BASE_URL` points the download at a mirror of the release (the same archives:
  the sha256 pins still apply).

## Measured

On an RTX 4090 (Linux, sa3.cpp v0.2.6 Vulkan, F16 weights, 8 steps), `sa3-generate` run by hand:

| Sound | Wall time | Note |
| --- | --- | --- |
| 5 s | 6.6 s | first run: weights read from disk |
| 5 s, same seed | 2.0 s | weights in the page cache |
| 12 s | 1.7 s | |

- Device memory: about 2.0 GB above what the card held before, at its peak (sampled every 0.1 s).
- Host memory: 0.66 GB resident.
- Output: 16-bit PCM WAV, stereo, 44 100 Hz, exactly the asked length.
- ggml picks the first Vulkan device (the RTX 4090 here, ahead of the integrated Intel GPU).

Through the worker (`POST /sound`, an isolated daemon, the same card shared with other work):

| Request | Time | Of which |
| --- | --- | --- |
| first 5 s sound on a fresh install | 44.0 s | weights 30.5 s (1.71 GB, sha256 checked), `sa3-generate` 2.8 s, generation 10.5 s |
| the next five, 5 s each | 2.2 to 8.3 s; four under 4 s | generation; same seed, same bytes |

The first generations of a fresh install are slower (10.5 s, then 8.1 s) before settling near 2 to
3 s; the card was also serving other work, so part of the spread is that.

## Memory

Admission uses the catalogue's `vramGbEstimate`, as for every transient job
([model lifecycle](../runtime/model-lifecycle.md#concurrency)). The seed's estimate is 3 GB:
the measured 2.0 GB peak plus room for longer sounds.

## Observability

Target `studio_worker::engine::sa3`, field `op`:

| `op` | When |
| --- | --- |
| `provision` | the binary is resolved, provisioned, or provisioning failed |
| `generate` | a run starts (seed, seconds, loop) and ends (exit, elapsed) |
| `sound` | the WAV read back: length, sample rate, channels, peak dBFS |

## Failure modes

| Failure | Cause | Recovery |
| --- | --- | --- |
| `no model of kind sound` (local API `400`) | the operator switched the seed off | switch it back on |
| `the source has no <role> file` | a hand-made source lacks a component | add the file with its role |
| `Vulkan loader not found` | no GPU driver's Vulkan loader | install the driver (`libvulkan1` on Linux) |
| `sa3-generate exited with ...: error: ...` | a component of another encoding, out of memory | match the DiT and autoencoder encodings; free device memory |
| `sound shorter than asked` | the tool wrote less than asked | a bug upstream; report it with the job log |
