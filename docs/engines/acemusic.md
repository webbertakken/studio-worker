# acemusic engine: songs from words

Implemented in [`src/engine/acemusic/`](../../src/engine/acemusic/). Music kind only. Runs
[ACE Music](https://acemusic.ai)'s own `acemusic` program as a warm service child: the first song
starts `acemusic serve`, every song after reuses it until it idles out or another job needs the
device memory. Songs are asked and followed over its loopback HTTP API, fetched, and handed back as
a `TaskResult::Music`. Modelled on the [sd-cpp warm server](sdcpp.md#warm-server) (the warm
child) and the [sa3 engine](sa3.md) (a published program, provisioned on the first job).

Music made with this engine comes from **ACE Music V1 Flash** by [ACE Music](https://acemusic.ai)
(code Apache 2.0, weights under the ACE Music v1 Flash Community License, below).

## Terms

| Term | Meaning |
| --- | --- |
| song | music made from a description (the caption) and optional lyrics: mp3, flac or wav, 48 kHz stereo |
| plan | what the model writes first: tempo, key, metre, length, language and its own description |
| score | the melody and chords in ABC notation; written before the music when asked (`abc`), or given to follow (`score`) |
| service | `acemusic serve`, ACE Music's HTTP service holding the models; at most one per worker |
| launch plan | how the service is started on the device memory free at that moment |

## The music kind

- A `music` task: `{ "kind": "music", "caption", "lyrics"?, "duration"?, "seed"?, "abc"?, "score"?,
  "bpm"?, "keyscale"?, "timesignature"?, "sampling"?, "sampler"?, "steps"?, "cfgScale"?, "loop"?,
  "ext"?, "options"? }`.
  - `caption`: how it should sound (genre, voice, instruments, mood); required, not blank.
  - `lyrics`: lines in sections tagged like `[Verse 1]` or `[Chorus - Full Band]`; empty for an
    instrumental. Description and lyrics together hold at most 4096 characters.
  - `duration`: seconds, above 0, at most the model's `maxSeconds` (600); the plan picks a length
    from the lyrics when absent.
  - `seed`: makes a song repeatable with the same weights and launch; the service draws one when
    absent, and the result reports it.
  - `abc: true` writes a score first; `score` follows a given one instead (a cover of the song that
    score came from).
  - `bpm`, `keyscale` (`"B♭ major"`), `timesignature` (beats per bar) replace the plan's.
  - `sampling`: `{ plan?, abc?, music? }`, each `{ temperature?, topK?, topP?, penalty?, window? }`;
    `sampler` (`ab3` or `euler16`), `steps`, `cfgScale`: the DiT's. Left out, the service's
    evaluated defaults apply.
  - `loop: true` makes a loop ([Loop](#loop)): it needs a `duration` of at most 120 seconds and
    `ext: "wav"`.
  - `ext`: `mp3` (the default), `flac` or `wav`.
  - `options`: [model options](#model-options), merged into the service's request over the
    fields above.
- The result is `TaskResult::Music { bytes, ext, meta }`. A studio job's upload carries `meta` as
  `generationMeta`: `{ "seed", "seconds", "plan": { "bpm", "keyscale", "timesignature",
  "duration", "language", "caption" }, "score" }` (`score` null unless one was written or given).
- **Behind the operator's switch**, like [sound](sa3.md#the-sound-kind): announced (`taskKinds`
  names `music`, `modelEngines` names `ace-music`) only while a music model is switched on in the
  local catalogue, and only where ACE Music runs ([platforms](#platforms)). An offer of a model
  not switched on here is rejected `model_switched_off`.
- **What can never be made fails for good**: a blank caption, text past 4096 characters, another
  format, a length past `maxSeconds`, a loop without a length, past 120 s or not as wav, a blank score, or a request the service answers `400` is a
  `music::Refusal`, so a studio job ends `retryable: false`. A song the service ends without music
  (failed, stopped, past 30 minutes) is not: another try may succeed.
- Order of releases: the studio learns `music`, `ace-music` and `generationMeta` on music jobs and
  is deployed first; then the worker release that announces `music`.

## Model options

A job's `options` map is merged untouched into the `POST /api/sessions` body, after the typed
fields, so a key there wins (`engine::options`). The service checks every value
(`acemusic.options.validate_options`); a value it refuses answers `400`, a `music::Refusal`.

| Key | The service takes |
| --- | --- |
| `abc` | `true` (its default) writes a score before the music; `false` skips it |
| `sampler` | `ab3` (default), `euler`, `euler16`, `euler50` |
| `steps` | DiT steps, 1 to 100; the sampler's own when absent |
| `cfg_scale` | DiT guidance, 1 to 20; 1 (no guidance) when absent |
| `sampling` | `{ plan?, abc?, music? }`, each `{ temperature 0.05..2, top_k 1..1000, top_p 0.01..1, penalty 1..2, window 0..100 }`, in the service's spelling |
| `redo` | 12, 16 (default) or 32 |
| `flash_precision` | `BF16`, `8-bit`, `4-bit`, `FP8`, `MXFP8` |
| `streaming` | `false` renders the song once after the last token; `true` (default) as it streams |
| `fixed_window` | `true` renders in fixed windows |
| `score_batch` | 4 (default) or 8 bars of score rendered at once |
| `max_duration` | a ceiling on the planned length, seconds, at least 0.08 |

Any other key is refused before the job runs (`OptionRefusal`, permanent), naming it: never a
path, a port or an output. `batch` is the engine's (one song); `music: false` (plan and score
only) and `concurrency` are left out, as the engine fetches one song made right away.

## ACE Music V1 Flash in the catalogue

- Seeded as `ace-music-v1-flash`, kind `music`, engine `ace-music`, **switched on**, no `files`:
  the program downloads its own weights. `cliDefaults`: `maxSeconds: 600`,
  `keepWarmSeconds: 600`, `maxVramGib: 12` ([memory](#memory)).
- Licence: the code is Apache 2.0; the weights are under the **ACE Music v1 Flash Community
  License**: commercial use is free under 500 000 USD of yearly revenue, and a product others use
  must show "ACE Music", linked to <https://acemusic.ai>, where its music is made or played (the
  studio's Music screen does). **The worker accepts it on the operator's behalf**, as for Stable
  Audio 3: `Catalog::ensure_seeds` records the id in `licencesAccepted` once; a later switch-off
  stays.
- Switch it off or on by posting its entry back with `"enabled"` set (`POST /models`), as for
  [sound](sa3.md#stable-audio-3-small-sfx-in-the-catalogue).

## Where everything lives

Under the worker's `models_root`:

| Path | What |
| --- | --- |
| `bin/acemusic/acemusic` | the program ([provisioning](#provisioning)) |
| `ace-music-v1-flash/` | the weights: `lm*/`, `dit/`, `decoder/`, as `acemusic download` lays them out |
| `acemusic/runtime/` | `ACEMUSIC_RUNTIME_DIR`: uv, Python 3.13, PyTorch and vLLM (`acemusic setup`) |
| `acemusic/config/`, `acemusic/data/` | `XDG_CONFIG_HOME`, `XDG_DATA_HOME`: its settings |
| `acemusic/songs/` | `--out`: its song library; each song is deleted once fetched; its `logs/` hold the model workers' logs |

Every `acemusic` command runs with those variables, without `VIRTUAL_ENV`, `CONDA_PREFIX` and
`ACEMUSIC_HOST`, in the temporary folder: the program takes a folder holding `acemusic/` above its
working folder for a source checkout of its own.

## Loop

ACE Music has no loop mode, so the engine makes one (`music::to_make`, `music::shape`), as
[sa3](sa3.md#loop) does for a sound:

- It asks for the length, the overlap (a quarter of the length, at most 1 s) and a 2 s margin, as
  WAV, with "seamless loop, steady groove, no intro, no outro, no fade" added to the caption.
- It cuts the loop to the whole bars nearest the asked length, at the plan's tempo and metre (4/4
  when the plan says none), fewer when those do not fit: a seam inside a bar shifts the beat on
  every pass. Without a tempo it keeps the asked length. `meta.seconds` is the loop's length.
- It crossfades the overlap that follows the loop into its start with equal-power curves and
  writes the loop as 16-bit WAV: two minutes at 48 kHz stereo are 23 MB, and game engines loop
  WAV natively. Mp3 is refused, because its encoder pads both ends and the seam would click.
- Measured on an RTX 4090 (83 bpm, 4/4, 20 s asked): 7 bars, 20.241 s, 3.9 MB. The seam's
  largest sample jump is 0.004, against 0.27 for a plain cut. The beat envelope across the seam
  matches the bar before it at a correlation of 0.67; inside the loop the median is 0.55. A
  20.000 s loop of the same song falls to 0.42 at its seam.

## Per-job flow

1. **Check** the task (above); refuse before anything runs.
2. **Platform**: a machine ACE Music does not run on fails the job (and never announced `music`).
3. **Program**: `acemusic`, resolved once per worker ([provisioning](#provisioning)).
4. **Service**: reuse the running one for the same model, else (cold) prepare and start one:
   1. `acemusic download --json --models <weights>`: the folders this machine's GPU loads (10.5 GB
      for a 24 GB card), sha256 checked, resumed, skipped when there. Offline with the weights
      already there, the song goes on with a warning.
      It hashes every byte each time, 14 to 16 s for files that are all there, so the worker asks once
      (`WeightsSeen`): a later start that finds the same files, sizes and times skips it. A changed
      file, a failed song, a check that could not be done and a restarted worker each bring it back.
   2. `acemusic setup --quiet`: the Python environment (about 72 s the first time, instant after).
   3. The [launch plan](#memory).
   4. `acemusic serve --port <free loopback port> --models <weights> --out <songs>` plus the plan;
      ready once `GET /api/info` says `readiness: ready` (first start 213 s while vLLM compiles,
      about 45 s after); `failed`, an exit or 15 minutes without readiness fails the job with the
      service's last output lines.
5. **Song**: `POST /api/sessions` with the options set (a loop's as [Loop](#loop) asks them) (one song, `batch: 1`); `GET
   /api/sessions/{id}/events?since=N` every 0.75 s (a full page of 256 is followed at once) into
   the seed, plan, score and length; the final status `complete` fetches `GET
   /api/sessions/{id}/{ext}`; any other (`failed` with its last `error`) fails the job. Either way
   the song is deleted from the service's library (`POST /api/library`, `delete_song`).
   The service writes a song's events file with its first event, and answers `400` 'No such file or
   directory (os error 2)' before that: read as a queued song without news, and asked again. After a
   first event the same answer means the song is lost, a failure another try may mend.
6. A failure of the service itself (it stops answering) stops it, so the next song starts afresh;
   a failed song or a refused request leaves it warm.

## The warm service

- At most one, process-wide (`service::warm_service`), like the warm image server, and seen by
  admission the same way ([warm models](../runtime/model-lifecycle.md#warm-models)): a music job
  while it is warm is admitted without a memory check; any other transient job or a load stops it
  first. A pause, the person coming back (only when idle) and the daemon stopping stop it too.
- Stopping, on Linux: the service and every process it started are killed at once
  (`process_tree::end`), and the stop waits until they are gone, 10 s at most, so admission measures
  the device memory they held as free. A stop has nothing to keep: it waits for the song, which is
  fetched and deleted by then. Asked to shut down, the service gives its language model twice 5 s
  before it kills it, and used both every time: 11.4 s, against 0.7 to 1.1 s on an RTX 4090. The next
  start is no slower: vLLM's compiled graphs are on disk.
- Stopping elsewhere: `POST /api/shutdown`, up to 45 s for it to end, then killed. On Windows the
  model processes share a Job Object that only the service holds.
- The whole tree, never the service alone: vLLM's `EngineCore` can outlive its parents and keep its
  device memory.
- It stops `keepWarmSeconds` (600) after its last song, checked every 5 s; never during a song.
- It never outlives the daemon: on Linux the child gets `PR_SET_PDEATHSIG`; its model processes
  watch their parent and end their process group when it goes (on Windows they share its Job
  Object).

## Memory

The service picks its configuration (language-model precision, streamed or staged, low-VRAM
switches, KV cache) from the GPU's memory. It assumes the card is its own; on a shared card that
fails (vLLM asked 0.6 of 24 GB with 7.3 GB free). So the engine plans every launch itself:

- The size planned for is the free memory less 1 GiB, at most the model's `maxVramGib` (12 for the
  seed), down to the tier below among ACE Music's own: 4, 6, 8, 10, 12, 16, 24 GiB
  (`ACEMUSIC_SIMULATE_VRAM_GIB`). A tier, not the exact figure: each configuration compiles
  vLLM's graphs once (about three minutes), and the same tier from one start to the next reuses
  them (a cold start then takes about 45 s, 95 s measured through the worker). Device memory
  unknown (Apple silicon): the service plans for itself.
- `acemusic hardware --json` for that size gives the share of the card vLLM gets on such a card;
  scaled to the real card it becomes `--gpu-memory-utilization` (0.4 of a 12 GiB card is 0.2 of a
  24 GiB one), so vLLM's start-up check asks no more than is free. vLLM's own use follows the
  tier's KV cache budget, not that share.
- The weights are those `acemusic download` chose for the whole card (BF16 on 24 GB); a tier whose
  precision is not installed loads them, as the service logs.

Measured on an RTX 4090 (the 12 GiB tier: BF16 language model, low VRAM, float16 decoder): 6.4
GiB held while warm, 9.5 to 10 GiB at the peak of a song. The 16 GiB tier, without the low-VRAM
switches, held 13.5 GiB warm: hence the seed's cap. The seed's `vramGbEstimate` is 11.

| Song | Time |
| --- | --- |
| first song on this machine: program provisioned, weights checked, service cold (a new tier) | 235 s |
| 60 s with lyrics, service cold (a known tier), weights checked | 95 s |
| 20 s instrumental, service cold (a known tier), weights unchanged since their check | 68 s |
| 30 s instrumental, score first, service warm | 14 to 16 s |
| 45 s instrumental as flac, service warm | 26 s |
| 60 s with lyrics, service warm | 26 s |

## Platforms

| Target | Archive (`acemusic` v0.1.1) |
| --- | --- |
| Linux x86_64 with an NVIDIA GPU | `acemusic-linux-x86_64.tar.gz` |
| Windows x64 with an NVIDIA GPU | `acemusic-windows-amd64.zip` |
| macOS on Apple silicon | `acemusic-darwin-arm64.tar.gz` |

An NVIDIA GPU is one `nvidia-smi` answers. Elsewhere the engine announces nothing.

## Provisioning

`acemusic` resolves in this order, once per worker:

1. `$STUDIO_WORKER_ACEMUSIC`: the operator's own build.
2. `<models_root>/bin/acemusic/acemusic`, when its `.acemusic-release` marker names the pinned
   archive.
3. **Provision**: download this platform's archive of the pinned release, check it against its
   sha256 pinned in the code, unpack it into `<models_root>/bin/acemusic/`; the marker is written
   last. `STUDIO_WORKER_ACEMUSIC_BASE_URL` points the download at a mirror (the pins still apply).

## Observability

Target `studio_worker::engine::acemusic`, field `op`:

| `op` | When |
| --- | --- |
| `platform` | whether music can be made here, once per process |
| `provision` | the program is resolved, provisioned, or provisioning failed |
| `download`, `setup` | the weights and the Python environment, with their time |
| `launch` | the plan: free and total memory, the simulated size, vLLM's share, the configuration |
| `start`, `reuse`, `expire`, `evict` | the service's life, with the reason it stopped |
| `service` | the service's output (`info` for its launch configuration and errors, else `debug`) |
| `song`, `generate` | a song asked, made (seed, seconds, bytes, time) or failed |

The model processes write their own logs to `<models_root>/acemusic/songs/logs/` (`lm.log`, `audio.log`).
vLLM says why it did not start there and nowhere else, so a start that fails quotes the first exception
that each log got since the start, ahead of the service's own last lines (`model_logs.rs`):
`the music service failed to load its models: lm: ValueError: Free memory on device ... | ...`.

## Failure modes

| Failure | Cause | Recovery |
| --- | --- | --- |
| `no model of kind music` (local API `400`) | the operator switched the seed off | switch it back on |
| `ACE Music needs an NVIDIA GPU here` | no NVIDIA driver | install it, or serve music from another machine |
| `downloading ACE Music's weights` | no network on the first song | the next song resumes the download |
| `the music service failed to load its models: ...` | out of device memory, a broken environment | free device memory; the error names the cause, the rest is in `songs/logs/lm.log` |
| `the song ended failed: ...` | the model failed on this song | try another seed; read the service's log |
