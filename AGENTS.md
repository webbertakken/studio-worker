# AGENTS.md

This file provides guidance to Claude Code (claude.ai/code) when working
with code in this repository.

## Overview

`studio-worker` is a pull-based generation worker for the minis.gg
studio.  It registers with the studio API, heartbeats, claims jobs that
fit its VRAM threshold, runs them locally (synthetic or a real
backend), and posts the results back.

One binary runs as two processes: the **daemon** (`studio-worker run`)
hosts everything (studio session, local API, model host, streaming speech
listener, auto-updater, every job); the **tray UI** (`studio-worker ui`) is
a client of the daemon over the local API and starts one when none runs.
Design: [`@docs/runtime/daemon-and-tray.md`](docs/runtime/daemon-and-tray.md).

The repo is public and CI runs on free-tier GitHub Actions, so all tests
must run without a GPU.

## Commands

| Task            | Command                                                                  |
| --------------- | ------------------------------------------------------------------------ |
| Run the daemon  | `cargo run -- run`                                                       |
| Run the tray UI | `cargo run -- ui` (starts a daemon when none runs)                       |
| Isolated run    | `cargo run -- --config <tmp>/config.toml ui` with `HOME=<tmp>`            |
| Build (release) | `cargo build --release`                                                  |
| Compile check   | `cargo check`                                                            |
| Lint            | `cargo clippy --tests -- -D warnings`                                    |
| Lint, headless  | `cargo clippy --tests --no-default-features -- -D warnings`              |
| Lint, all       | `cargo clippy --tests --features all -- -D warnings`                     |
| Format check    | `cargo fmt --check`                                                      |
| Format          | `cargo fmt`                                                              |
| Test            | `cargo test`                                                             |
| Single test     | `cargo test <test_name>`                                                 |
| Coverage gate   | `cargo +nightly llvm-cov --no-default-features --fail-under-lines 90` (plus the `--ignore-filename-regex` in `coverage.yml`) |

`ui` rewrites the login entry under `$HOME` to the running exe: give test runs their own `HOME`.
`STUDIO_WORKER_UI_PAGE=<page>` and `STUDIO_WORKER_UI_JOB=<id|latest>` pick the first page and job.

`./.cargo/config.toml` caps `cargo build` at 2 parallel jobs by default so
local builds don't saturate the dev box.  Override with `--jobs N` when on
CI.

## Tech stack

- **Rust 2021 edition** with Cargo (pinned via `rust-toolchain.toml`)
- **clap** — CLI parsing
- **tokio-tungstenite** (rustls-tls-webpki-roots) — WebSocket session to the
  studio `WorkerConnections` Durable Object; carries every worker-side
  frame except the multipart `complete` upload
- **reqwest** (blocking, rustls) — HTTP client for the surviving
  `/register` + multipart `/complete` routes and model downloads. rustls
  (not native-tls) so a source build needs no OpenSSL.
- **sentry** (rustls transport) — opt-in error reporting, also OpenSSL-free.
- **futures-util** — sink/stream combinators for the WS split
- **thiserror** — typed errors on the WS client surface
- **serde / serde_json / toml** — wire-format + config persistence
- **image** — encode synthetic WEBP/PNG output
- **wiremock** — test-only mock HTTP server for integration tests
- **tracing / tracing-subscriber** — structured logging
- **egui / eframe** (`ui` feature, **on by default**) — the tray UI: a
  navigation rail (Jobs, Models, Worker, Logs, Config), a pulse header
  (running job, daemon, studio, GPU memory, Pause), a status bar; dark and
  light palettes held to WCAG AA by tests; line icons painted from
  geometry. glow/dlopen GL so the build needs no pkg-config / GTK.
- **notify-rust** (`ui`) — OS-native desktop notifications (zbus on
  Linux, pure Rust; no libdbus).
- **System tray** (`ui`): **ksni** (pure-Rust StatusNotifierItem) on
  Linux — no GTK; **tray-icon** (native) on macOS / Windows. Abstracted
  by `src/ui/tray_host.rs`.
- **winreg** (Windows only) — real HKCU `…\Run` autostart entry.

## CI

- `.github/workflows/checks.yml` — fmt + clippy + cargo check + tests
  (frees ~25 GB of runner bloat first so the heavy candle/whisper legs
  + cache-save don't exhaust the disk).
- `.github/workflows/coverage.yml` — nightly `cargo llvm-cov`,
  `--fail-under-lines 90` (nightly so the `coverage(off)` exclusions apply).
- `.github/workflows/audit.yml` — `cargo audit` advisory gate on
  Cargo manifest changes + weekly cron; accepted informational
  advisories live in `.cargo/audit.toml`.
- `.github/workflows/build.yml` — matrix release build on every PR.
- `.github/workflows/build-cuda.yml` — the CUDA variant of the x86_64 Linux release binary
  (release tags, and PRs touching the build inputs).
- `.github/workflows/installer.yml` — the patched shell installer installs every variant.
- `.github/workflows/commit-lint.yml` — semantic PR title check.
- `.github/workflows/lint-workflows.yml` — actionlint on workflow files.
- `.github/workflows/release-please.yml` — bump version + changelog.
- `.github/workflows/release.yml` — cargo-dist build + publish on tag push.
- `.github/workflows/publish-crate.yml` — publish to crates.io on tag push.
- `.github/workflows/sdcpp-prebuilt.yml` — manual: build + host `sd-cli`
  for platforms upstream doesn't (Linux arm64). Re-run when the pinned
  sd.cpp ref (`DEFAULT_RELEASE_TAG`) changes.

Repo secrets required:

- `RELEASE_TOKEN` — a fine-grained PAT with `contents: write` + `pull_requests: write`,
  used by release-please to open its release PRs.  `GITHUB_TOKEN` alone
  cannot create PRs from a workflow.

## Releasing

- release-please runs with `skip-github-release: true`, so merging its
  release PR bumps the version + changelog but does **not** tag.
- A maintainer must then push the tag manually — that's what triggers
  `release.yml` (cargo-dist) + `publish-crate.yml`:
  `git tag -a studio-worker-v<X.Y.Z> -m "studio-worker <X.Y.Z>" <merge-sha> && git push origin studio-worker-v<X.Y.Z>`.
- After tagging, relabel the merged release PR `autorelease: tagged`
  (remove `autorelease: pending`) or the next release-please run aborts
  with "untagged, merged release PRs outstanding".
- Pre-1.0 a `feat` bumps the patch (`bump-patch-for-minor-pre-major`).

## Rules

- For this repo feel free to push, make PRs and merge them at will.
- Public repo — never commit secrets, internal URLs, or non-public
  customer identifiers.
- All tests must run in GitHub Actions free-tier — no GPU, no real
  studio.  Use wiremock for the studio API.
- Conventional-commit PR titles are enforced.  Keep first line ≤ 52
  characters.
- Don't add hard dependencies that pull in heavy native libs (CUDA,
  Torch, etc.) at the top level — they belong behind a feature flag if
  ever needed.
- `default` features ship the full turnkey engine set (`ui`, `llama`,
  `video`, `tts`, `image-onnx`) so `cargo install studio-worker` and the
  prebuilt installer both "just work" with no `--features`. Never shrink
  `default` to `ui`-only: a worker without `image-onnx` cannot run the
  LaMa removals Find-the-Differences needs (it fails with "no `onnx`
  engine compiled into this worker"). Only conflicting engines (`whisper`,
  `image-candle`) stay opt-in.
- The prebuilt installer script is the recommended end-user install (no
  toolchain needed). `cargo install` builds from source and needs a
  C/C++ toolchain (cmake/cc) for llama.cpp.
