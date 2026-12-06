# Image to SVG: the svg kind on the torch engine

The worker learns a new task kind, `svg`: a picture in, a structured SVG out, made by Baidu's
Unlimited-SVG (`baidu/Unlimited-SVG`) on the torch engine.
The studio queues it (minigames worktree `~/Repositories/minigames-svg`, branch `feat/studio-svg-kind`),
its CLI makes one (`yarn studio svg`), and software-factory wraps that CLI as a tool (`tools/image-to-svg`).

Asked by Webber (6 December 2026): "create a wrapper tool in software factory that would call minis studio to run
https://unlimited-svg.github.io/ when we want to make svg shapes from images"; route chosen: the studio queue.

## Findings

- Verified (HF API): MIT, not gated, revision `b639846504cd82058351bd2db65da17c4a848b6c`, one 6.67 GB safetensors.
- Verified (run, 4090, spike `~/models/spikes/unlimited-svg`): torch 2.6.0 cu124, transformers 4.46.3, Python 3.12.
- Verified (run): peak 12.58 GiB allocated on every picture (encoder attention), loads in 4 s to 6.2 GiB.
- Verified (run): a 13 GiB cap fails on fragmentation; `PYTORCH_CUDA_ALLOC_CONF=expandable_segments:True` fixes it.
- Verified (run): icon 29 s / 3.6k tokens, OG card 45 s / 5.3k, photo 190 s / 17.9k; all valid SVG.
- Verified (read): the SVG's coordinates are the padded 2048 square's, in 1024 units; crop the viewBox back.
- Verified (read): the torch runner's `done` event carries mesh-only `triangles`; `RunRequest` is mesh-shaped.
- Verified (read): studio `/complete` allowlists extensions and leaves SVG out on purpose (stored XSS).
- Verified (read): studio public asset routes serve the stored content type, no `nosniff`.
- Verified (read): the playground's run-input route serves any job's picture while it is queued or claimed.
- Verified (read): the playground's 3D runs (`meshes.ts`, `meshRepository.ts`, migration 0075) are the pattern.
- Verified (read): studio kinds touch `WORKER_TASK_KINDS`, payload, capabilities, decoders, `TORCH_PIPELINES`,
  `queueJobStore`, `buildVerificationTask`, `/complete`, the CLI and the e2e synthetic worker.

## Where things stand

- Worker: worktree `~/Repositories/studio-worker-svg`, branch `feat/svg-kind` (not pushed), 5 commits on origin/main.
- Worker proved (run, 4090): `real_torch_svg` through the engine: provisioning, 3 pictures, 12.58 GiB peak in a
  13.5 GiB budget, 46 s / 48 s / 183 s, cropped `viewBox` right (yacht `0 243 1024 537.5`, 1200 x 630).
- Studio: worktree `~/Repositories/minigames-svg`, branch `feat/studio-svg-kind` (not pushed), 6 commits.
- Cargo: use `PATH=~/.cargo/bin:$PATH` (the mise shim has no default Rust).
- Pipeline name is `unlimited_svg` (the runner imports `pipelines.<name>`); environment `unlimited-svg`.
- Order: the studio must be deployed (migration 0089 applied) before a worker announcing `svg` is released.

## Design

- Kind `svg`; task `{ kind: "svg", imageUrl, temperature?, ext: "svg" }`; result the SVG bytes, `ext: svg`.
- Model `unlimited-svg`: engine `torch`, pipeline `unlimited-svg`, `maxVramGib` 13.5, `vramGbEstimate` 14.
- Worker: environment `unlimited-svg` (Python 3.12, torch 2.6.0 cu124, no toolkit, no builds).
- Worker pipeline: pad, infer, extract the `<svg>`, crop the viewBox to the picture, sanitise, write.
- Sanitise: drop `script`, `foreignObject`, `on*` attributes, any href that is not `#fragment`; refuse if none left.
- Studio stores the SVG as `application/octet-stream` (never rendered from the asset domain), after its own check.
- Studio: playground SVG runs, owner-only (`studioPlaygroundSvgs`), routes `/playground/api/svgs`.
- CLI: `yarn studio svg make <picture> [--temperature t] [--wait [s]] [--out file]`, `svg get <id> [--out]`.
- Tool: `software-factory/tools/image-to-svg <picture> [--out] [--temperature]` calls the CLI and waits.

## Phase 1: worker spec

- [x] `docs/engines/torch.md`: the svg kind, `unlimited-svg` pipeline and environment, budgets, done event.
- [x] `docs/runtime/model-source.md`, `docs/architecture/overview.md`, README tasks table: the svg kind.
- [x] `DECISIONS.md`: "Image to SVG" (model, licence, pins, sanitising, crop).

## Phase 2: worker build (TDD)

- [x] `TaskKind::Svg`, `SvgParams`, `TaskResult::Svg`; wire tests against the TS contract.
- [x] Synthetic engine serves `synthetic-svg`: a small SVG in the picture's colour.
- [x] Runner: `done` reports what the pipeline measured (`triangles` or `tokens`); `temperature` in the request.
- [x] Recipe `UNLIMITED_SVG`; `Pipeline::UnlimitedSvg` (every run already sets expandable segments).
- [x] `python/pipelines/unlimited_svg.py` (+ pure crop and sanitise helpers with Python tests if the repo has them).
- [x] Torch engine `svg` job: result checked (an `<svg>` root, size cap), logged like a mesh job.
- [x] `/complete` delivery `ext: svg` (`mime_for_ext`); Jobs page glyph `Curve`; contribution label. Local API `POST /svg`: not built (the route chosen is the studio queue).
- [x] fmt, clippy (headless, default, `--features all`), tests (1338 + 293 headless).

## Phase 3: studio (minigames worktree)

- [x] Spec: playground.md "SVG", models-and-profiles.md svg model, generation-queue.md results, agent-access CLI.
- [x] Types, capabilities, decoders, `TORCH_PIPELINES`, queue store, verification task.
- [x] `/complete`: `svg` stored as `application/octet-stream` after the active-content check.
- [x] Migration: `studioPlaygroundSvgs` and the `unlimited-svg` model seed.
- [x] Playground SVG routes, repository, dependencies (3D and SVG share `pictureRuns.ts`); telemetry.
- [x] CLI `playground svg make|get|list` (help budget +90 tokens, the test's own rule).
- [x] e2e synthetic worker answers an SVG (`tools/scripts/dev/studio-worker-e2e.ts`, as sound and model_convert do).
- [x] Release note `docs/operations/release-notes/2026-12-06-studio-svg-runs.md`.
- [x] `yarn format:check`, `yarn lint`, `yarn typecheck`, related tests (12 files, 290); `/feature-completion-checks`.

## Phase 4: prove and ship

- [x] Real run: isolated worker daemon against a local studio (`wrangler dev`): icon 31 s, OG card; CLI saved both.
- [ ] Studio PR merged and deployed first; then the worker PR merged and released.
- [ ] `software-factory/tools/image-to-svg` and its README line; prove it against production.
- [ ] Fold-back: docs match what shipped; the spike folder removed; worktrees removed.
