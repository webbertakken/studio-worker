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
- Webber said yes to the licence (desk, 30 November): the files on disk may be run and measured.
- The catalogue entry is seeded switched off (desk, 30 November).
- Done (e5a9353): spec; `sound` kind on the wire, kept out of the studio handshake; synthetic
  sound; sa3 engine behind tool and runner seams; provisioning with pinned sha256; seed switched
  off; `POST /sound`; switched-off models never run; Jobs glyph. Headless tests green.
- Measured on the 4090 (by hand): 5 s sound in 2.0 s warm, 6.6 s cold; about 2 GB of device memory.
- Clippy clean (headless, default, all); default build made.
- Proved (isolated daemon, port 47871, fresh models root): refused while switched off; switched on
  with the documented one-liner; first 5 s sound 44.0 s with downloads and provisioning, then
  2.2 to 8.3 s; WAVs 16-bit stereo 44.1 kHz, exactly 5.000 s, peaks -0.3 and -1.6 dBFS; same seed,
  same bytes.
- PR #299 open (engine, route, seed switched off). Hiss at fractional seconds found and fixed
  (09e8747): the model is trained on whole `seconds_total`; the worker asks whole seconds and cuts.
  Proven on the 4090 (quietest tenth -48 to -90 dB, before -16 to -40).
- Stacked `feat/sound-studio`: `sound` announced behind the operator's switch, reject code
  `model_switched_off`, permanent failures `retryable: false`. Contract agreed with the minigames
  session; held until the studio is deployed.
- Proof worker kept up for Vehicle TD: PM2 `studio-worker-sound-proof-daemon`, loopback 47871.
- Next: test and push `feat/sound-studio`; wait for the studio deploy and Webber's merges.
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
