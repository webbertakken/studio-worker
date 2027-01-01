# sd-cpp engine: real image inference

Implemented in [`src/engine/sdcpp.rs`](../../src/engine/sdcpp.rs).
Image-kind only.  Runs the [`stable-diffusion.cpp`](https://github.com/leejet/stable-diffusion.cpp)
CLI binary as a subprocess per job, parses the resulting WEBP off
disk, hands it back as a `TaskResult::Image`.

Used in conjunction with the studio's [`ModelSource`](../runtime/model-source.md)
contract: the engine doesn't hardcode any model names, paths, or
URLs.  It reads the file roster off every offer.

## Why a subprocess instead of FFI

The Rust ecosystem doesn't have a mature crate that wraps
stable-diffusion.cpp.  Writing one ourselves means dragging in CUDA /
Vulkan / Metal headers, dealing with `ggml` symbol clashes against
`llama-cpp-2` (both statically link `ggml.cpp`), and re-doing the
matrix of pre-built binaries upstream already publishes.

A subprocess gets us:

- Zero build-system pain on the Rust side; `cargo build --features
  ui` doesn't need CUDA.
- The upstream pre-built binaries we use — the Vulkan Linux build
  works on NVIDIA, AMD, Intel.
- Process isolation: a buggy sd-cli OOM kills the subprocess, not
  the worker.

The trade-off is per-job startup overhead: each `sd-cli` invocation
spawns fresh and reloads the weights rather than keeping them
resident across jobs, so every job pays the model-load cost.  In
practice on a 4090 running the Vulkan build that load is ~1s (see
[Performance](#performance) below, which also covers the `sd-server`
amortisation we haven't done yet).

## Engine registration

`SdCppEngine::new(&cfg.models_root)` runs on every `engine::build()`
and **always registers** - it touches no filesystem and never fails.
Capabilities advertise the image kind with a single sentinel model
name `"sd-cpp:*"` for informational purposes; selection on the studio
side is kind-based, not model-based.

`sd-cli` is resolved lazily on the **first image job** (cached for the
worker's lifetime) via `ensure_sd_cli`:

1. A path cached from a previous job (if still a file).
2. `$STUDIO_WORKER_SD_CLI` - the operator's explicit override (a warning is logged when its
   `--version` commit is not the pinned one).
3. `<models_root>/bin/sd-cli` - the provisioner's own slot, re-provisioned
   first when its release marker no longer matches the pinned release.
4. `~/.local/bin/sd-cli` -> `$PATH` - an implicit operator install, used only when its
   `sd-cli --version` reports the pinned commit (so a CUDA build at the pin is kept); an
   older one is passed over for the pinned build (and still used, with a warning, if
   provisioning fails offline).
5. **Auto-provision**: if nothing resolves, download the platform's
   prebuilt stable-diffusion.cpp Vulkan build and extract it into
   `<models_root>/bin/` (see [auto-provisioning](#auto-provisioning)).

So a fresh worker - including a Windows prod install - serves real
image jobs out of the box: the binary and the model weights both
download on demand.

## Auto-provisioning

Implemented in [`src/engine/sd_provision.rs`](../../src/engine/sd_provision.rs).
On the first image job with no resolvable `sd-cli`, the engine:

1. Downloads the pinned prebuilt zip for this platform (see the matrix
   below), routed to upstream or our own release via `AssetSource`, and
   refuses one that is not the [pinned file](../runtime/release-origin.md#pinned-programs).
2. Extracts `sd-cli`(`.exe`) + the shared library
   (`stable-diffusion.dll` / `libstable-diffusion.so` / `.dylib`)
   flat into `<models_root>/bin/` (the path-free slot the resolver
   prefers).  Flattening to bare file names also defuses zip-slip.
3. Writes `<models_root>/bin/.sd-cli-release` with the sha256 and the
   URL of the zip it installed.  A later job whose pinned (or overridden) release differs
   from the marker - or finds a binary with no marker - re-provisions,
   so bumping `DEFAULT_RELEASE_TAG` reaches workers that provisioned an
   older build.  If the refresh fails (offline) the installed binary
   keeps serving and the failure is logged.
4. On Linux / macOS the per-job `Command` gets `LD_LIBRARY_PATH` /
   `DYLD_LIBRARY_PATH` pointed at that dir so the loader finds the
   sibling library; Windows resolves sibling DLLs automatically.

### Platform matrix

Every release target can auto-provision out of the box:

| Target | Backend | Asset source |
|---|---|---|
| Windows x64 | Vulkan | upstream `win-vulkan-x64` |
| Linux x64 | Vulkan | upstream `Linux-Ubuntu-24.04-x86_64-vulkan` |
| macOS arm64 | Metal | upstream `Darwin-macOS-26.6.2-arm64` |
| macOS x64 (Intel) | Metal | upstream `Darwin-…-arm64` — it's a **universal2** binary |
| Linux arm64 | Vulkan | **our** `sdcpp-prebuilt-<ref>` release (see below) |

Upstream ships no aarch64-Linux build, so
[`.github/workflows/sdcpp-prebuilt.yml`](../../.github/workflows/sdcpp-prebuilt.yml)
builds `sd-cli` (Vulkan, shared lib) on a native `ubuntu-24.04-arm`
runner at the same pinned sd.cpp commit, smoke-tests it, and publishes a
`sdcpp-prebuilt-<ref>` release the provisioner downloads from.  Re-run
it (manual dispatch) whenever `DEFAULT_RELEASE_TAG` is bumped.

### GPU runtime requirement (Vulkan)

The Vulkan builds need the Vulkan **loader** on the box:
`libvulkan.so.1` (Linux) or `vulkan-1.dll` (Windows).  Windows GPU
drivers ship it; on Linux install `libvulkan1` + a GPU driver.  We can't
auto-provision it (it comes with the driver / a system package), so the
engine **preflights** the loader (via `dlopen`/`LoadLibrary`) before
spawning sd-cli and, when it's missing, fails the job with the exact
remedy instead of a cryptic sd-cli crash.  macOS uses Metal, so no
Vulkan loader is involved there.

Overrides:

| Env | Effect |
|---|---|
| `STUDIO_WORKER_SD_CLI` | Absolute path to an existing binary; skips provisioning |
| `STUDIO_WORKER_SDCPP_RELEASE` | A `master-<n>-<sha>` tag to fetch instead of the pinned default |
| `STUDIO_WORKER_SDCPP_URL` | A full zip URL (air-gapped mirror / tests); skips tag + asset resolution |

When `STUDIO_WORKER_SDCPP_RELEASE` / `STUDIO_WORKER_SDCPP_URL` are in
effect the worker logs an `info` breadcrumb at
`studio_worker::engine::sd_provision` naming the env var that won, so a
typo'd override that's silently ignored is easy to spot in the logs.  A
`STUDIO_WORKER_SDCPP_URL` that's set but **empty** (e.g. a blank
`Environment="STUDIO_WORKER_SDCPP_URL="` unit-file line) is dropped in
favour of the default release URL and logged as a `warn` on the same
target, so a blank override can't quietly fall back without a trace.

Targets with no prebuilt at all (e.g. Windows arm64) error with a
pointer to the manual [install playbook](../operations/sd-cli-install.md).

There is **no** pre-staged model registry on the worker any more.
The legacy `with_builtin(models_root)` returned a hardcoded
`z-image-turbo` entry; that's gone.

## Per-job flow

`dispatch_with_source(model, task, Some(&source))`:

1. **`ensure_files(&source)`** — for every `ModelFile` in
   `source.files`, check `cfg.models_root / file.filename`.  If
   missing, stream-download from `file.url` (atomic via `.part` +
   rename).  Cached after first download.
2. **Resolve roles**: pick out the diffusion-model + vae +
   text-encoder paths (FLUX.1 brings its two encoders as `text-encoder-clip-l`
   and `text-encoder-t5xxl`).  A `model` role is also accepted as the
   diffusion file (single-file packagings like Flux).
3. **Build `sd-cli` argv**:

   ```
   sd-cli
     --diffusion-model <local diffusion file>
     --vae             <local vae file>          # if present
     --llm             <local text encoder>      # if present
     --llm_vision      <local vision tower>      # text-encoder-vision role, if present
     --clip_l          <local CLIP-L encoder>    # text-encoder-clip-l role (FLUX.1), if present
     --t5xxl           <local T5-XXL encoder>    # text-encoder-t5xxl role (FLUX.1), if present
     -p                <prompt from the task>
     -r                <reference image>         # instruction edits (refImageUrl)
     --mask            <mask>                    # if the task carries one
     --cfg-scale       <cli_defaults.cfgScale>
     --steps           <cli_defaults.steps or task.steps if explicit>
     -W                <cli_defaults.width or task.width>
     -H                <cli_defaults.height or task.height>
     -o                /tmp/studio-worker-sdcpp/out-<pid>-<nanos>.webp
     --sampling-method <cli_defaults.samplingMethod>  # if present
     --flow-shift      <cli_defaults.flowShift>        # if present
     --model-args      qwen_image_zero_cond_t=true     # if cli_defaults.zeroCondT
     --offload-to-cpu                                 # if cli_defaults.offloadToCpu
     --mmap                                           # if cli_defaults.mmap
     --max-vram        <cli_defaults.maxVramGib>      # if present
     --diffusion-fa                                   # always
     --seed            <task.seed>                    # if explicit
   ```

   `offloadToCpu` + `mmap` + `maxVramGib` together let a large model
   (Qwen-Image-2.1 at ~23 GB unmanaged) share a card with other
   tenants: weights stay memory-mapped in RAM and stream into a fixed
   device budget. sd.cpp master-9xx replaced `--qwen-image-zero-cond-t`
   with the `qwen_image_zero_cond_t` model argument.

   The CLI defaults from the studio's source win over the task's
   when the task is at its parameter-default value (e.g. `steps=20`
   is the studio's default; we override to the model's 8-step
   schedule).  When the task explicitly overrides we honour it.

4. **Run it**, 60 minutes at most (`RUN_TIMEOUT`); a hung GPU never
   ends it, and its job holds the worker's slot.  Its output is traced
   at `debug`.  When it fails or is killed, warn-log its last lines and
   fail the job (retryable) with how it ended and its last error line:
   `sd-cli failed (exit 1): <line>`.

5. **Read `out_path`** — the WEBP bytes from `sd-cli`.  Delete the
   file (best-effort; ignored on failure).
6. **Return `TaskResult::Image { bytes, ext: "webp" }`** — the WS
   session uploads it via the multipart `/complete` route.

## Models root

`cfg.models_root` defaults to `~/models`.  Each file from a
`ModelSource.files` lands under a **per-model subdirectory**
`<models_root>/<sanitised-model-id>/<filename>` (`download::ensure_file_for_model`),
so two models that name the same `filename` no longer collide.  A file
already present in the legacy flat `<models_root>/<filename>` (from a
worker that predates this layout) is reused in place, so upgrading
never re-downloads a multi-GiB weight that's already on disk.  The
model id is sanitised to a single safe path segment (`org/model` →
`org_model`, leading dots neutralised) so it can't escape the root.

sha256 verification already happens on every download
(`ModelFile.sha256`).  A per-model manifest file is a future
enhancement tracked in [`plans/real-models-on-demand.md`](../../plans/real-models-on-demand.md).

## Performance

For Z-Image-Turbo Q4_K (4GB diffusion) + Qwen3-4B Q4_K_M (2.5GB) +
Flux VAE (335MB) on an RTX 4090 via the Vulkan build:

- Model load (cold): ~1s
- 8-step generation at 1024×1024: ~5-9s
- 8-step generation at 768×768: ~5s
- Multipart upload to R2: 2-3s
- **End-to-end per job: ~10-15s steady-state**

Each `sd-cli` invocation pays the model-load cost; a model that sets `keepWarmSeconds` pays it
once per warm server instead (below).

FLUX.2 klein 4B (Q8_0, Qwen3-4B Q8_0 encoder) at 512×512, 4 steps, RTX 4090, Vulkan build, six
pictures with six different prompts through the local API (wall time per request), measured on
15 November 2026:

| Path | First picture | Next five |
| --- | --- | --- |
| `sd-cli` per job | 15.1 s | 6.7 to 7.5 s |
| warm server | 19.7 s | 1.12 to 1.19 s |

- A warm picture is about 1 s inside `sd-server`: text encoding 0.06 s, sampling 0.71 s, decoding
  0.20 s; the rest is the WebP, base64 and HTTP round trip.
- The first warm picture pays the lazy weight load (Qwen3-4B 4.2 s, FLUX 2.6 s) and the first-use
  GPU pipeline build (sampling 5.5 s, decoding 5.8 s instead of 0.7 s and 0.2 s).
- The warm server holds about 7.4 GB of device memory between pictures.
- A prompt the server has just encoded is cached: repeating one is not a fair measure.

In production (0.4.38, the same card, 37 studio pictures on 15 November 2026): the server is ready
in 0.8 s, its first picture takes 10.8 s, every next one 0.92 to 1.35 s (median 0.99 s). The
binary upload after each picture then takes about 1.2 s, more than the picture itself.

Edits with the same model at about 1024×1024, 4 steps, one reference picture of that size, the same
card shared with other programs, measured on 30 December 2026 in one evening's work:

| Path | Pictures | Median | Fastest tenth |
| --- | --- | --- | --- |
| `sd-cli` per job | 123 | 18.1 s | 15.3 s |
| warm server | 298 | 8.1 s | 5.5 s |

- Sampling is most of what is left: the reference doubles what the model reads.
- `sd-server` decides once, as it starts, whether its weights lie on the card or in RAM. Started with
  6 GB free it kept them in RAM and gained nothing over `sd-cli`; admission (the model's
  `vramGbEstimate` plus the margin) keeps it from starting so.

## Model options

A job's `options` map (`engine::options`) becomes `sd-cli` flags. The worker checks each
value's shape; `sd-cli` checks its range. A key off this list, or a value of the wrong shape, is
refused before anything is provisioned (`OptionRefusal`, permanent), naming it.

| Key | Flag | Value |
| --- | --- | --- |
| `steps` | `--steps` | whole number from 1; overrides the job's `steps` and the model's default |
| `cfg_scale` | `--cfg-scale` | number; overrides the job's `cfgScale` and the model's default |
| `sampling_method` | `--sampling-method` | word; overrides the job's `samplingMethod` and the model's default |
| `scheduler` | `--scheduler` | word (`discrete`, `karras`, `exponential`, `ays`, `simple`, ...) |
| `clip_skip` | `--clip-skip` | whole number |
| `guidance` | `--guidance` | number (distilled guidance, Flux) |
| `img_cfg_scale` | `--img-cfg-scale` | number |
| `eta` | `--eta` | number |
| `slg_scale`, `skip_layer_start`, `skip_layer_end` | `--slg-scale`, `--skip-layer-start`, `--skip-layer-end` | number |
| `rng`, `sampler_rng` | `--rng`, `--sampler-rng` | word (`std_default`, `cuda`, `cpu`) |
| `timestep_shift` | `--timestep-shift` | whole number |

A word is letters, digits and `_ + . -`, never starting with `-`. Paths, ports, outputs and
load-time flags are never options.

## Warm server

A warm-eligible job runs on the warm server; any other runs `sd-cli`. A job is warm-eligible when its
model's `keepWarmSeconds` is above 0, `sd-server` stands beside the resolved `sd-cli` (the pinned
release ships both) and nothing below holds:

| Not eligible | Why |
| --- | --- |
| the model has a LoRA | `sd-cli` applies it by a prompt tag, which `sd-server` does not read |
| an option besides `steps`, `cfg_scale` and `sampling_method` | the worker passes the others as `sd-cli` flags, and does not translate them into request fields |
| a format besides PNG, JPEG and WebP | `sd-server` encodes no other |

A reference image, an init image and a mask are eligible, used as `sd-cli` uses them: a reference goes
before an init image, `denoise` counts for an init image only (0.75 when absent), and a mask without
either is left out. The same job with the same seed gives the same pixels on both.

- Start: `sd-server --listen-ip 127.0.0.1 --listen-port <port>` with the load-time arguments
  `sd-cli` would get (model files, `--diffusion-fa`, `--mmap`, `--offload-to-cpu`, `--max-vram`,
  `--model-args`, `--flow-shift`) and the model's defaults (`--cfg-scale`, `--steps`, `-W`, `-H`,
  `--sampling-method`). The port is a free loopback port; a failed start retries once on another.
- `--lora-model-dir` is empty: `sd-server` searches that folder, with everything under it, for every picture, and
  without the flag it is the folder the daemon was started in. From a home folder that took over 300 s.
- Ready: `GET /v1/models` every 250 ms until `200`; the child exiting (its last stderr lines are
  the error) or 180 s passing fails the start.
- Generate: `POST /sdcpp/v1/img_gen` with the prompt, size, seed, negative prompt, steps, sampler and
  `txt_cfg`, resolved exactly as for `sd-cli`, and the pictures as base64: `ref_images`, or `init_image`
  with `strength`, and `mask_image`. It answers a job id; `GET /sdcpp/v1/jobs/<id>` every 50 ms until
  `completed`, whose `result.images[0].b64_json` is the picture. 300 s at most.
- Not the other routes: `/v1/images/edits` uses the first reference as the init image as well, and
  `/v1/images/generations` and `/sdapi/v1/*` read the sampler from a tag in the prompt and leave the
  space before it in the prompt, which changes the picture.
- One warm server at most; a job with another warm key (model, files, load flags) replaces it.
- Admission, expiry and eviction: [warm models](../runtime/model-lifecycle.md#warm-models).
- Logs: target `studio_worker::engine::sd_server`, `op` = `start` (model, port, elapsed_ms),
  `reuse`, `generate` (elapsed_ms, bytes), `evict` (reason, held_s), `expire` (idle_s),
  `fallback` (error); the server's own stderr lines at `debug`.

## Failure modes specific to this engine

| Failure | Cause | Recovery |
|---|---|---|
| `requires a ModelSource on the offer` | Legacy queued row without `modelSource` (pre-migration-0015) | Re-promote via the studio; the registry attaches the source |
| Download `GET <url> -> 404` | Bad URL in the registry, or HF moved the file | Operator fixes the registry entry |
| Download `GET <url> -> 401` | HF gated repo without auth | Operator finds a public mirror (see Z-Image-Turbo's VAE — BFL's repo is gated, Comfy-Org's mirror isn't) |
| `sd-cli failed (exit 1): error: invalid parameter for argument` | sd-cli flag drift between releases | Pin the sd-cli version in the install playbook |
| `sd-cli failed (killed by signal 9)`, or `it said nothing` | OOM or driver crash | Lower `cli_defaults.width`/`height`; check `nvidia-smi` |
| `sd-cli failed (no picture after 60 min, killed)` | The GPU's driver hangs | Restart the machine; the studio gives the job to another worker |

## Install playbook

See [`docs/operations/sd-cli-install.md`](../operations/sd-cli-install.md).

## Where this came from

Shipped in PR #17 (`feat: real image inference via stable-diffusion.cpp`)
after the synthetic engine spent ~3 hours uploading placeholder
bytes for real-model jobs.  The first iteration had a hardcoded
`z-image-turbo` registry on the worker side; the [ModelSource](../runtime/model-source.md)
re-architecture moved that knowledge to the studio.
