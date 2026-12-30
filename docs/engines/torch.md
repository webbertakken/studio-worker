# torch engine: PyTorch models in child processes

Implemented in [`src/engine/torch/`](../../src/engine/torch/) and [`python/`](../../python/).
The `torch` engine (`ModelEngine::Torch`) runs PyTorch models that need custom CUDA extensions,
which no native engine can: the image-to-3D models of the `mesh` kind, the image-to-SVG model of the
`svg` kind, the PyTorch-only image model of the `image` kind and the judges of the `audio_judge` kind, which have a
page of their own ([judges](judges.md)).

| Model | Pipeline | Environment | Licence |
| --- | --- | --- | --- |
| Unlimited-SVG (`baidu/Unlimited-SVG`) | `unlimited_svg` | `unlimited-svg` | MIT |
| Ideogram 4.6 dev (`ideogram-ai/Ideogram-4.6-dev-fp8`) | `ideogram46` | `ideogram46` | Ideogram 4.6 Non-Commercial; commercial under US$1M revenue; gated |
| Pixal3D (`TencentARC/Pixal3D`) | `pixal3d` | `trellis` | MIT; the card disallows the EU |
| TRELLIS.2 (`microsoft/TRELLIS.2-4B`) | `trellis2` | `trellis` | MIT |
| Hunyuan3D 2.1 (`tencent/Hunyuan3D-2.1`) | `hunyuan3d` | `hunyuan3d` | Tencent's; not in the EU, UK or South Korea; personal use only |
| TRELLIS.2 refined by UltraShape 1.0 (`infinith/UltraShape`) | `trellis2_ultrashape`, a [chain](#chains) | `trellis`, `ultrashape` | UltraShape: Tencent's, as Hunyuan3D 2.1 (its base); TRELLIS.2: MIT |

Decisions and licences: `DECISIONS.md`, "Image to 3D"; UltraShape's: [`plans/research/ultrashape.md`](../../plans/research/ultrashape.md).

## Terms

| Term | Meaning |
| --- | --- |
| pipeline | one model's adapter: how it is fetched, run and exported (`python/pipelines/<name>.py`) |
| environment | a Python virtual environment with torch and the CUDA extensions a pipeline needs |
| recipe | the data an environment is built from: Python, torch, packages, sources, extensions |
| provisioning | building what a job needs that is not there yet: `uv`, an environment, weights |
| runner | `python/runner.py`: runs one pipeline module once, in a child process |
| chain | a pipeline made of several runs, each a stage in its own environment |
| stage | a part of a chain a job is in: `shape`, `refine`, `texture` |
| model options | the settings a job carries for a chain's stages (`task.options`) |
| budget | the device memory a job may use (`maxVramGib`), enforced on the child's CUDA allocator |

## The mesh kind

- A `mesh` task is a picture in and a GLB out:
  `{ "kind": "mesh", "imageUrl", "seed"?, "ext": "glb", "options"? }`.
- `options` are a chain's [model options](#model-options); a pipeline that is one run takes none and
  refuses any for good, naming it.
- `imageUrl` is an address under the [job input rule](../runtime/job-inputs.md), or a
  `data:image/…;base64,` URL from the local API.
- The result is `TaskResult::Mesh { bytes, ext: "glb" }`, uploaded through the multipart
  `/complete` route as `model/gltf-binary`.
- A GLB is web-sized: at most `WEB_GLB_TRIANGLES` (40 000) triangles and textures of
  `WEB_GLB_TEXTURE_PX` (1024) pixels, about 3 to 8 MB (Webber, 2026-10-20), unless the model's
  `cliDefaults` say otherwise.
- The synthetic engine serves `synthetic-mesh`: a textured cube, so CI runs a mesh job end to end.

## Chains

A chain is one job made of several runs of the runner. Each run is a stage, in the environment its
module needs; the engine hands each stage the files the one before it wrote, in the job's temporary
directory, so nothing between the stages leaves the machine.

`trellis2_ultrashape` is the one chain:

| Stage | Module | Environment | Reads | Writes |
| --- | --- | --- | --- | --- |
| `shape` | `trellis2` (`shapeOnly`) | `trellis` | the job's picture | `shape.glb`: the untextured shape, 500 000 triangles at most; `cutout.png`: the picture with its background removed |
| `refine` | `ultrashape` | `ultrashape` | `cutout.png`, `shape.glb` | `refine.glb`: the refined shape, untextured |
| `texture` | `trellis2_texture` | `trellis` | `cutout.png`, the mesh of the stage before | the job's GLB: decimated, unwrapped, PBR textures baked |

- `refine` is on unless the job's options say `"refine": false`; without it `texture` takes
  `shape.glb`, and nothing of UltraShape is provisioned, downloaded or run.
- Every mesh between the stages faces +Z with Y up, as a GLB does; each stage scales what it reads
  into its own unit cube, so no stage depends on the scale of the one before.
- The background is removed once, by the `shape` stage (BiRefNet, or the picture's own
  transparency): the later stages read `cutout.png` and refuse a picture without transparency.
- The `texture` stage keeps the shape it is given: it simplifies to `triangles` and bakes from
  TRELLIS.2's voxel volume, without the remeshing the `trellis2` pipeline applies to its own shape.
- The job's budget (`maxVramGib`) caps each run; its report is the last stage's triangles and bytes,
  the highest peak of device memory and the time of all stages. Each run has its own `RUN_TIMEOUT`.
- A stage that fails ends the job with that stage's error; the stages before it are not kept.
- `refine` refuses a shape that is a sheet as bad input, before it loads a weight
  (`pipelines/shape_volume.py`: one side of its bounding box under `MIN_THICKNESS`, 1/64, of the
  longest). TRELLIS.2 reads some drawings as a flat card, and a card has no inside for a refiner
  to find a surface around.
- As each stage starts the engine says so (`op="stage"`), and the studio session tells the studio
  ([flows](../architecture/flows.md#stage-progress)).

### Model options

A job sets a chain's stages through `task.options`; a key it leaves out takes the default. A value
of the wrong type or outside its range is refused for good, naming the key (`OptionRefusal`).

| Key | Stage | Value | Default |
| --- | --- | --- | --- |
| `shape_steps` | shape | whole, 1 to 50 | `cliDefaults.steps` |
| `shape_guidance` | shape | 0 to 20 | `cliDefaults.cfgScale` |
| `shape_resolution` | shape | 512, 1024 or 1536 | `cliDefaults.resolution` |
| `refine` | refine | `true` or `false` | `true` |
| `refine_steps` | refine | whole, 1 to 100 | `REFINE_STEPS` (50) |
| `refine_guidance` | refine | 0 to 20 | `REFINE_GUIDANCE` (5) |
| `refine_resolution` | refine | whole, 256 to 1536: the marching-cubes grid | `REFINE_RESOLUTION` (1024) |
| `refine_latents` | refine | whole, 4096 to 32768: voxel tokens | `REFINE_LATENTS` (16384) |
| `texture_steps` | texture | whole, 1 to 50 | `cliDefaults.steps` |
| `texture_resolution` | texture | 512 or 1024: the grid the texture is sampled on | `TEXTURE_RESOLUTION` (512) |
| `texture_size` | texture | whole, 512 to 4096: texture pixels | `cliDefaults.textureSize` |
| `triangles` | texture | whole, 10 000 to 1 000 000 | `cliDefaults.decimationTarget` |

The engine's allowlist is `engine::options::TORCH_MESH_KEYS`; `engine::torch::chain` reads each key.

## The svg kind

- An `svg` task is a picture in and an SVG out: `{ "kind": "svg", "imageUrl", "temperature"?, "ext": "svg" }`.
- `temperature` is 0 (greedy) when absent, at most `MAX_SVG_TEMPERATURE` (1.0); upstream advises 0 to 0.3 for
  diagrams and flat art, 0.5 to 0.8 for photos.
- The pipeline pads the picture to 2048 x 2048 on grey (transparent pixels on white first), as upstream does, and
  generates at most `SVG_MAX_NEW_TOKENS` (30 000) tokens.
- The model draws in the padded square's coordinates (1024 units a side): the pipeline crops the `viewBox` back to
  the picture's own area and sets `width` and `height` to the picture's pixels.
- Greedy decoding falls into loops on texture-heavy pictures (a woodcut's specks counted out one by one, a path's
  numbers counted to 1024), and a sampled draw may trace every speck until the token limit, which is the model's own
  context (32 768): the output ends without an `</svg>`, or closes a group twice. A draw with no usable drawing is
  made again, up to `ATTEMPTS` (3) in all, sampled at least at the next of `RESCUE_TEMPERATURES`: 0.3 first (the top of
  upstream's band for flat art, the most faithful), then 0.5 (the bottom of its band against loops, which finishes more
  often); a draw starts only within `LAST_START_SECONDS` (18 min) of the first, so three that each run
  to the limit (about 9 min) end inside the 30-minute run. Measured on a woodcut seedling: at 0.3, 2 of 5 draws gave a
  drawing, each faithful; at 0.5, 3 of 3, but over live and measured takes 3 of 9 were unfaithful. Trying 0.3 first
  costs about 5 minutes more on average for a picture greedy decoding cannot draw, 9 at most.
- Each draw takes a random seed, logged with its temperature, so a take can be repeated by hand and a next take still
  differs; the log names each failed draw; when none draws, the job fails as bad input naming each ("no usable
  drawing in 3 attempts (...)").
- An SVG is active content, so the pipeline sanitises it: it drops `script` and `foreignObject` elements, every
  `on*` attribute and every `href` that is not a `#fragment`.
- The result is `TaskResult::Svg { bytes, ext: "svg" }`, at most `MAX_SVG_BYTES` (5 MiB), checked to start with
  an `<svg` root, uploaded through the multipart `/complete` route.
- The synthetic engine serves `synthetic-svg`: a square in the picture's average colour.

## The image kind

- An `image` task on the torch engine is words in, and optionally a reference picture, and a picture out:
  `{ "kind": "image", "prompt", "refImageUrl"?, "width", "height", "seed"?, "ext" }`.
- Without `refImageUrl` it draws the words; with it, it edits the reference by them (an instruction edit, no mask).
- It refuses for good, before provisioning: an empty prompt, a `maskUrl`, an `initImageUrl`, a reference that is
  not a PNG, JPEG or WebP picture, and a size the model cannot make.
- The model's own `steps` apply; it runs without guidance, so `cfgScale` is unused, as are `negativePrompt`,
  `samplingMethod` and `denoise`.
- The picture comes back at the task's `width` x `height`, as `ext` (`png`, `jpg`, else `webp` at quality 95),
  checked to decode at that size (`TorchError::InvalidImage` otherwise, retried).

### Ideogram 4.6 dev (`ideogram46`)

- Weights: `ideogram-ai/Ideogram-4.6-dev-fp8` at a pinned revision (21 GB: the FP8 transformer and text
  encoder, the VAE and the magic-prompt LoRA), through upstream's inference package `ideogram-4-6` at a pinned
  commit.
- The weights are gated: the worker's operator accepts Ideogram's licence on Hugging Face and keeps a read
  token at `<models_root>/hf-cache/token` (`HF_HOME`'s token file); without it the job fails, retried, naming
  both.
- Each side is floored to 16 pixels to generate (at least 256, at most 4096 x 4096 pixels, 6:1 at most), then
  resized to the task's size.
- An edit resizes the reference to the output size first, so upstream's snapback restores the pixels the edit
  left alone.
- Every prompt goes through the model's magic prompt first: the LoRA on its own text encoder turns the words
  into the structured caption the model is trained on (logged as `caption:`), seeded by the job's seed.
- The LoRA samples its caption, and on some prompts and seeds it falls into a loop, listing the same elements
  until upstream's 4096-token limit, which upstream refuses as cut off. A retry on the same seed loops the same
  way, so the pipeline draws again on the next seed (`pipelines/magic_prompt.py`: `ATTEMPTS`, 2 seeds in all,
  each logged). Measured: both bench prompts that looped on their own seed made a whole caption on the next. When
  every seed runs on, the job fails for good as bad input, naming the seeds.
- Upstream builds each part in float32 on the CPU (37 GB for the transformer) and keeps all of them on the GPU.
  The pipeline builds each part on the meta device and loads it straight from its FP8 checkpoint, and holds one
  large part on the GPU at a time: the text encoder (magic prompt, then encoding), then the transformer.
- Hive safety screening, upstream's optional prompt and picture moderation, is not run.
- Licence: Ideogram 4.6 Non-Commercial; commercial use is allowed while the user's annual revenue is under
  US$1M, and never as a hosted model service.

## Model source

```jsonc
{
  "engine": "torch",
  "files": [],                    // weights are the pipeline's own (below)
  "cliDefaults": {
    "pipeline": "pixal3d",        // pixal3d | trellis2 | hunyuan3d | trellis2_ultrashape | unlimited_svg | ideogram46 | a judge
    "maxVramGib": 15.0,           // the budget; required
    "steps": 12,                  // flow sampling steps per stage
    "cfgScale": 7.5,              // guidance of the shape stage
    "width": 1024, "height": 1024, // unused by mesh pipelines (the type requires them)
    "resolution": 1024,           // pipeline resolution (Pixal3D, TRELLIS.2 cascade)
    "lowVram": true,              // keep stages on the CPU until they run
    "decimationTarget": 40000,    // triangles in the GLB
    "textureSize": 1024           // texture pixels in the GLB
  }
}
```

## Platform

- The engine registers on every build. It advertises its kinds only on Linux x86_64 with an
  NVIDIA GPU of compute capability 8.0 or more (`nvidia-smi --query-gpu=compute_cap`), and logs
  `op="platform"` either way, with the reason when it does not.
- No system CUDA toolkit, no root: everything it builds and downloads lives under `models_root`.
- It needs `git`, `tar` with xz, and a C/C++ compiler on the `PATH`; provisioning checks them first
  and names the missing one.

## Layout

| Path | What |
| --- | --- |
| `<models_root>/bin/uv` | `uv` at `UV_VERSION`, sha256-checked |
| `<models_root>/torch/python/` | Python interpreters `uv` installs |
| `<models_root>/torch/uv-cache/` | `uv`'s package cache |
| `<models_root>/torch/archives/` | NVIDIA redist archives, sha256-checked |
| `<models_root>/torch/src/<name>-<rev>/` | sources at pinned revisions |
| `<models_root>/torch/envs/<environment>/` | an environment: `.venv/`, `cuda/` (its `CUDA_HOME`), `recipe.json` |
| `<models_root>/torch/models/<pipeline>/` | model folders that replace gated parts |
| `<models_root>/torch/cache/` | `XDG_CACHE_HOME`, extension autotune caches |
| `<models_root>/torch/provision.lock` | one provisioning at a time |
| `<models_root>/hf-cache/` | `HF_HOME`: every Hugging Face weight |
| `<models_root>/torch-hub/` | `TORCH_HOME`: `torch.hub` code and weights |

Nothing is written outside `models_root` except the job's temporary directory, which holds the
input picture and the GLB and is removed when the job ends, on every path.

## Provisioning

A job provisions what its pipeline lacks, in this order, logging each step (`op="provision"`,
`step`, elapsed time):

1. `uv`: `$STUDIO_WORKER_UV` when set, else `<models_root>/bin/uv`, downloaded from the `uv`
   GitHub release at `UV_VERSION` and checked against its sha256 when missing.
2. The environment, when its `recipe.json` is missing or holds another recipe hash:
   1. the Python the recipe names (`uv python install`), then a fresh `.venv`;
   2. torch and torchvision from the PyTorch index of the recipe's CUDA;
   3. `CUDA_HOME`: the NVIDIA redist archives of the recipe's CUDA (`nvcc`, `cudart`, `cccl`,
      `profiler_api`, `nvtx`), each checked against the manifest's sha256, merged with the
      cuBLAS, cuSPARSE, cuSOLVER, cuRAND, cuFFT and nvJitLink headers and libraries of the
      environment's torch wheels;
   4. the recipe's packages, then its no-dependency packages;
   5. the sources at their pinned revisions (`git clone`, submodules when asked);
   6. the extensions, built for this GPU (`TORCH_CUDA_ARCH_LIST` from its compute capability)
      with `--no-build-isolation`;
   7. an import check of every module the recipe lists;
   8. `recipe.json`, written last: an environment without it is never used.
3. The weights: the runner's `prepare` downloads the pipeline's Hugging Face snapshots at pinned
   revisions into `HF_HOME` (a no-op when present), and writes its model folder.

- A failed step stops the job with `TorchError::Provision { step, tail }` (the last 40 lines of
  its output) and leaves no marker, so the next job starts that step again.
- Builds and downloads run under `provision.lock`; a second job waits for it.
- First provisioning of `trellis` takes about 15 minutes on a 4090 box (NATTEN alone about 10).

### Environments

| Environment | Python | torch | CUDA | Extensions | Sources |
| --- | --- | --- | --- | --- | --- |
| `trellis` | 3.10 | 2.6.0 + cu124 | 12.4.1 | nvdiffrast, CuMesh, FlexGEMM, o-voxel, NATTEN; flash-attn (wheel) | TRELLIS.2, Pixal3D, NAF |
| `hunyuan3d` | 3.10 | 2.5.1 + cu124 | 12.4.1 | custom_rasterizer, mesh_inpaint_processor | Hunyuan3D-2.1 |
| `ultrashape` | 3.10 | 2.5.1 + cu124 | 12.4.1 | cubvh; flash-attn (wheel) | UltraShape, cubvh |
| `unlimited-svg` | 3.12 | 2.6.0 + cu124 | none | none | none (the model's own code, `trust_remote_code`) |
| `ideogram46` | 3.12 | 2.14.1 + cu126 | none | none | none (upstream's `ideogram-4-6` package, no-deps, at a pinned commit) |
| `listen` | 3.12 | 2.14.1 + cu126 | none | none | none (Audiobox's package, no-deps) |

Unlimited-SVG pins transformers 4.46.3 and tokenizers 0.20.3 (its remote code), which neither 3D environment
holds; it builds nothing, so its environment has no `CUDA_HOME`.
Every run sets `PYTORCH_CUDA_ALLOC_CONF=expandable_segments:True` (`runner::run_env`); Unlimited-SVG depends on
it: without it a 13 GiB cap runs out of memory on fragmentation (the encoder asks one 6 GiB block).

Hunyuan3D 2.1 pins numpy 1.24, transformers 4.46 and diffusers 0.30, which the `trellis`
environment (numpy 2, transformers 4.57, diffusers 0.37) cannot hold, hence two environments. Its
`bpy` (Blender) is not installed: the runner gives it a stub module and writes the GLB itself.

### Gated parts

- Pixal3D and TRELLIS.2 name `briaai/RMBG-2.0` (gated) to remove the background. The pipeline's
  model folder holds a `pipeline.json` that names `ZhengPeng7/BiRefNet` instead, with `ckpts`
  linked to the downloaded snapshot. Upstream code is never edited.
- TRELLIS.2 names `facebook/dinov3-vitl16-pretrain-lvd1689m` (gated); its folder names the mirror
  `camenduru/dinov3-vitl16-pretrain-lvd1689m`, as Pixal3D's code does.

## A job

1. **Platform**: no `mesh` support here fails with `UnsupportedTask` (never retried).
2. **Picture**: inline, 25 MiB at most ([job inputs](../runtime/job-inputs.md)), decoded to check
   it is a picture, written to the job's temporary directory.
3. **Admission** happened before the job started, as for every transient job
   ([model lifecycle](../runtime/model-lifecycle.md#concurrency)): the offer's `vramGbEstimate`
   (or the catalogue's) next to the loaded models; a studio offer that does not fit is rejected
   `insufficient_memory`. The estimate covers the budget plus the CUDA context (about 0.5 GiB).
   The engine never unloads a model; it only uses what is free.
4. **Provisioning** as above.
5. **Run**: `python runner.py <request.json>` in the environment, as a child process
   (`crate::process::command`): `request.json` names the pipeline, the picture, the GLB path,
   the seed, the budget and the `cliDefaults`. It runs until it exits or `RUN_TIMEOUT`
   (30 minutes) passes, when it is killed. A [chain](#chains) provisions and runs once per stage.
6. **Result**: the GLB is read back, its header checked (`glTF`, version 2, its length), and
   returned. The temporary directory is removed.

### Runner protocol

- The runner caps the process's CUDA allocator at the budget
  (`torch.cuda.set_per_process_memory_fraction(budget / total)`), so a job cannot take the memory
  of models the worker keeps loaded.
- Its stdout carries events only, one JSON object per line; everything libraries print goes to
  stderr (fd 1 is redirected to fd 2 before any import).

| Event | Fields |
| --- | --- |
| `stage` | `name` (`prepare`, `load`, `preprocess`, `prompt`, `encode`, `generate`, `export`) |
| `done` | `bytes`, `vramPeakGib`, `seconds`; `triangles` (mesh), `tokens` (svg), `pixels` (image) or `takes` (audio_judge) |
| `failed` | `class` (`out_of_memory`, `device_busy`, `bad_input`, `internal`), `message` |

- Exit codes: 0 done, 2 out of memory within the budget, 3 bad input, 4 out of device memory other
  programs hold, 1 anything else.
- Out of device memory, the runner compares what it held (`torch.cuda.memory_reserved`) plus the allocation
  torch tried with the budget (`pipelines/device_memory.py`): past the budget it is `out_of_memory`, the
  job's own; within it, `device_busy`: the card's free memory ran out first, since other programs on the
  machine (a browser, a media server) took it after the job was admitted.
- `TQDM_DISABLE=1` keeps progress bars out of the log; `PYTHONUNBUFFERED=1` keeps lines live.
- Both pipes stream into tracing (`op="runner"`), so the job log shows the run as it happens.
- The runner dies with the worker: `PR_SET_PDEATHSIG` and a parent watch.

### Errors

| Error | When | Retried by the studio |
| --- | --- | --- |
| `UnsupportedTask` | no mesh support on this machine | no |
| `TorchError::Provision` | a provisioning step failed | yes |
| `TorchError::BadInput` | the picture cannot be read, an image job asks what the model cannot do, or the pipeline refuses it | no |
| `TorchError::OutOfMemory` | the run passed its budget | no |
| `TorchError::DeviceBusy` | the card ran out of memory before the budget did: other programs hold it | yes |
| `TorchError::Runner` | the runner failed otherwise (exit code, last lines) | yes |
| `TorchError::Timeout` | `RUN_TIMEOUT` passed | yes |
| `TorchError::InvalidGlb` | the output is missing or not a GLB | yes |
| `TorchError::InvalidImage` | the output is not a picture of the size asked | yes |

## Budgets (measured on an RTX 4090)

| Pipeline | Budget | Settings | Measured |
| --- | --- | --- | --- |
| `pixal3d` | 15 GiB (estimate 15.5) | `lowVram`, 1024 cascade | 107 to 232 s a run; 14.2 GiB peak on every test picture; 2.0 to 2.4 MB |
| `trellis2` | 8 GiB (estimate 9) | `lowVram`, 512 | 100 to 154 s a run; 2.6 to 4.0 GiB peak; 2.0 to 2.3 MB |
| `hunyuan3d` | 14.5 GiB (estimate 15) | no offload, 6 views of 512 px | 74 to 186 s a run; 13.0 GiB peak; 3.8 to 4.2 MB |
| `ideogram46` | 12.5 GiB (estimate 13) | FP8, magic prompt on, 12 steps | 1024x768: 67 s an edit (warm disk), 366 s with the 21 GB download; 11.5 GiB peak (magic prompt and transformer); about 200 kB WebP |
| `trellis2_ultrashape` | 11 GiB (estimate 11.5) | `lowVram`, shape at 512, 16 384 latents, surface grid 1024 | shape 132 s, 3.1 GiB; refine 232 s, 9.8 GiB; texture 88 s, 2.7 GiB; 452 s a job; 1.6 MB |
| `unlimited_svg` | 13.5 GiB (estimate 14) | greedy, 2048 px, expandable segments | 29 s (icon) to 190 s (photo); 12.6 GiB peak on every picture; 6 to 40 kB |

- A run's first job also loads its weights from disk (about 50 to 90 s) and, for Pixal3D, autotunes
  FlexGEMM once (cached in `<torch>/cache`).
- TRELLIS.2 runs at 512: at 1024 its shape decoder needs more than 17 GiB on a detailed picture
  (the crab sample ran out of memory at 8, 12 and 17 GiB), which does not fit next to the shared
  models on a 24 GB card; at 512 it peaks at 4 GiB and, decimated to 40 000 triangles, keeps its
  detail. The registry can set `resolution: 1024` on a card with room.
- The budget is the measured peak plus about 0.8 GiB; the estimate is the budget plus 0.5 GiB for
  the CUDA context. Admission keeps another 1 GiB in reserve, so a run fits when `estimate + 1` GiB
  is free: Pixal3D needs 16.5 GiB, which a 24 GB card has next to the worker's shared models (about
  6 GiB). Measured: 16.5 to 16.8 GiB free there.
- The chain peaks in its refine stage, and its budget is that peak plus 1.2 GiB: one picture was
  measured. Beside the default: 32 768 latents ran out of device memory at 12.9 GiB held; a surface
  grid of 1536 ran out under 11 GiB; the shape at 1024 and 1536 peaked at 3.1 and 5.9 GiB (178 and
  190 s); the texture grid at 1024 peaked at 3.6 GiB (156 s). With refine off a job is 215 s.
- Through the engine (`real_torch_mesh`) the chain took 539 s the first time: 118 s of it built the
  `ultrashape` environment from a warm `uv` cache (cubvh compiles); its weights are 7.4 GB.
- The chain against `trellis2` alone (189 s) on the same picture and seed: the refined model keeps
  plates and scales the remeshed one smooths away, at 40 000 and at 400 000 triangles.
- The largest GLB the chain made, 400 000 triangles with 4096 px textures, is 14.9 MB (its texture
  stage 207 to 258 s): under the studio's 25 MiB upload cap.
- Hunyuan3D 2.1 paints without CPU offload: its custom paint pipeline breaks under both of
  diffusers' offloads (verified), and without it the paint pass peaks at 13.0 GiB.
- Facing: every GLB faces +Z, glTF's front. Pixal3D also keeps the picture's camera tilt: it
  reconstructs in the camera's frame and does not estimate the world's up, so seen from the front
  it reproduces the picture's own angle.

## Observability

All under target `studio_worker::engine::torch`.

| `op` | When |
| --- | --- |
| `platform` | at start: mesh and svg advertised or not, and why |
| `provision` | each provisioning step: started, done (seconds), failed (tail) |
| `runner` | each line the runner prints (stderr at info, events parsed) |
| `run` | the run started, finished (seconds, triangles or tokens, bytes, peak memory) or failed |
| `stage` | a chain's stage started (its step of how many) or finished (seconds, triangles, bytes, peak memory) |

## Constants

| Constant | Value | Provenance | Safe range |
| --- | --- | --- | --- |
| `WEB_GLB_TRIANGLES` | 40 000 | Webber, 2026-10-20: web-sized GLB, 3 to 8 MB | 10 000 to 1 000 000 |
| `WEB_GLB_TEXTURE_PX` | 1024 | Webber, 2026-10-20 | 512 to 4096 |
| `MAX_SVG_TEMPERATURE` | 1.0 | upstream advises at most 0.8 for photos | 0 to 2 |
| `SVG_MAX_NEW_TOKENS` | 30 000 | upstream's own limit; a photo measured 17 900 | 10 000 to 32 000 |
| `MAX_SVG_BYTES` | 5 MiB | a photo measured 40 kB; the studio's upload cap is 25 MiB | 1 to 25 MiB |
| `REFINE_STEPS` | 50 | UltraShape's default; it names 12 as its faster setting | 1 to 100 |
| `REFINE_GUIDANCE` | 5.0 | UltraShape's pipeline default | 0 to 20 |
| `REFINE_RESOLUTION` | 1024 | UltraShape's `--octree_res` default | 256 to 1536 |
| `REFINE_LATENTS` | 16 384 | half of UltraShape's `--num_latents` default: 32 768 ran out of device memory at 12.9 GiB held, 16 384 peaks at 9.8 GiB (measured) | 4096 to 32 768 |
| `TEXTURE_RESOLUTION` | 512 | TRELLIS.2 has a texture model for 512 and for 1024 | 512 or 1024 |
| `SHAPE_FACES` | 500 000 | a refiner reads the shape as points on a 128 grid | 100 000 to 2 000 000 |
| `MIN_THICKNESS` | 1/64 | two of the 128 voxels a refiner reads a shape on; a drawing TRELLIS.2 read as a card measured 0.0002 | 1/128 to 1/16 |
| `RUN_TIMEOUT` | 30 min | a Pixal3D run is about 3 min; Hunyuan with offload is slower | 10 to 55 min |
| `MIN_COMPUTE_CAPABILITY` | 8.0 | the extensions' kernels (bf16, NATTEN) | 8.0 and up |
| `UV_VERSION` | 0.13.3 | latest on 2026-10-20 | any release with `python install` |
| `CUDA_REDIST_VERSION` | 12.4.1 | the cu124 wheels both environments pin | must match torch's CUDA |
