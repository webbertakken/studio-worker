# Sound from words: the sa3 engine and the sound kind

The worker learns a new task kind, `sound`: words in, a sound effect out (a WAV). The model is
Stable Audio 3 Small SFX, run by [`sa3.cpp`](https://github.com/betweentwomidnights/sa3.cpp)'s
`sa3-generate` as a subprocess per job, on the machine's own GPU (Vulkan, Metal), the way `sd-cli`
makes pictures. The local API gets `POST /sound`. The studio learns nothing yet: the kind is local
until the studio knows it.

Asked by Webber for Vehicle TD's sounds (30 November 2026): "And can we add a generation of a local
audio model and elevenlabs sounds, starting with elevenlabs for all the vehicle sounds".

Design: [`docs/engines/sa3.md`](../docs/engines/sa3.md). Decision: `DECISIONS.md`, "Sound from words".

## Where things stand

- Branch `feat/sound-engine`, worktree `~/Repositories/studio-worker-sound`, from `origin/main` 3872a06.
- Facts found and written into `docs/engines/sa3.md` (licence, binaries, flags, output).
- **On hold until Webber says yes to the licence** (desk row "Local sound model, Stable Audio 3
  Small SFX"): no weights, no runs. A measuring run happened before that condition (21:42) and was
  disclosed to the desk; its outputs in `~/.cache/studio-worker-sound/measure` stay unused.
- The catalogue entry is seeded switched off (desk, 30 November).
- Next: the spec in `docs/engines/sa3.md` and `docs/local-api.md`, then the code test first.
- Scratch (not in the repository): `~/.cache/studio-worker-sound/` holds the unpacked sa3 v0.2.6
  (core + vulkan), the F16 weights in the worker's per-model layout, and the measuring scripts.

## Findings

- Verified (read, `LICENSE`): sa3.cpp's code is MIT; ggml MIT; its other bundled libraries MIT.
- Verified (`gh release view v0.2.6`): binaries are published, flat zips: Linux x64 and arm64
  `core` (tools, `libsa3.so`, ggml CPU variants) plus a backend zip (`vulkan`: only
  `libggml-vulkan.so`); macOS `universal` (Metal); Windows `core`, `vulkan`, `cuda` and a
  752 MB `standalone`. No Linux CUDA build: CUDA on Linux means building with the toolkit.
  `SHA256SUMS-<platform>` lists every zip's sha256.
- Verified (run, `sa3-generate --help`): unpacked core + vulkan run from their folder with no
  library path set.
- Verified (read, `tools/sa3-generate.cpp`): `--tok --t5 --cond --dit --same <file>` name each
  component (or `--model small-sfx` resolves them by name in a folder); `--prompt`, `--duration SEC`
  (padded to an even frame count itself), `--steps N` (default 8), `--seed S` (negative or absent:
  random), `--cfg-scale` (default 1.0), `--negative-prompt`, `--out file.wav`. No loop flag. It
  prints `wrote <out> (audio <s>s, elapsed <s>s, seed <n>)` and exits 0; on error `error: ...`
  and exit 1.
- Verified (HF API): `thepatch/stable-audio-3-small-sfx-GGUF` (revision fcbd756) and
  `thepatch/t5gemma-b-b-ul2-GGUF` (revision 26caadf) are ungated, every file with an LFS sha256;
  `stabilityai/stable-audio-3-small-sfx` itself is gated (terms on login).
- Verified (curl, 25 s): the F16 set is 1.71 GB: DiT 919 MB, SAME-S 217 MB, conditioner 0.8 MB,
  T5Gemma encoder 563 MB, vocabulary 14 MB.
- Verified (read): `0xShug0/audio.cpp` (Apache-2.0) also runs Stable Audio 3, from a model
  directory package, with a 110 MB Linux Vulkan bundle; weighed in `DECISIONS.md`.

## Phases

1. Facts and the design choice (done above; `DECISIONS.md`).
2. Spec: `docs/engines/sa3.md`, `docs/local-api.md` (`POST /sound`), `docs/runtime/model-source.md`
   (engine `sa3-cpp`, roles), overview, index.
3. Test first: the `sound` kind on the wire; the studio handshake never names it; the synthetic
   sound; the sa3 engine (arguments, output check, loop, provisioning) behind a runner seam; the
   catalogue entry; `POST /sound`; the Jobs page glyph.
4. Proof on this machine: an isolated daemon (own `HOME`, config, port) built from the branch,
   one five-second sound, the WAV read back, the time taken.
5. Pull request; checks and automated reviews; stop before merging.
