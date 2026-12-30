# Judges: models that hear takes and say how well each fits

A **judge** hears takes of a sound or a song and says how well each fits what it is for. The kind is `audio_judge`,
the engine `torch` ([torch](torch.md)), one pipeline a judge. The studio weighs what a judge says; the worker only
answers. The contract is the studio's `docs/specs/009-generation/audio-judges.md`.

Implemented in [`src/audio_judge.rs`](../../src/audio_judge.rs), [`src/engine/torch/`](../../src/engine/torch/) and
[`python/pipelines/`](../../python/pipelines/) (`hearing.py`, `asking.py`, `ears.py`, `takes.py`, `counting.py`,
`measuring.py`, and one file a judge).

## The judges

| Judge | Pipeline | For | Weights | Licence |
| --- | --- | --- | --- | --- |
| Counting judge, the default for both | `counting_judge` | sounds, songs | none beside what every hearing counts with | Apache-2.0 (CLAP2), CC BY 4.0 (Audiobox Aesthetics, PAM's numbers) |
| Qwen2.5-Omni 7B, its thinker alone | `qwen25_omni_judge` | sounds, songs | 19.9 GB | Apache-2.0 |
| AnyAudio-Judge 7B | `anyaudio_judge` | sounds | 17.9 GB | Apache-2.0 |
| MOSS-Audio 8B Instruct | `moss_audio_judge` | sounds | 18.1 GB | Apache-2.0 |
| MOSS-Music 8B Instruct | `moss_music_judge` | songs | 18.1 GB | Apache-2.0 |

- Every hearing downloads CLAP2 L and Audiobox Aesthetics once, about 1.8 GB. A talking judge downloads its weights on
  top, on the first hearing that asks for it.
- MOSS-Audio's own repository holds no model code, and its code on GitHub names no licence. It has the shape of
  MOSS-Music, so both run on the code MOSS-Music's repository carries under Apache-2.0.
- No weights with a non-commercial licence are used: Music Flamingo, Audio Flamingo, SongEval, MuQ, MERT, CMI-RM and
  TuneJury's main head are out.

`counting-judge` is seeded in the local catalogue, switched on. Switched off there (`"enabled": false`, by `POST /models`
or in `models.json`), this machine takes no hearing for it, from the studio either.

## Terms

| Term | Meaning |
| --- | --- |
| hearing | one `audio_judge` job: a brief, its questions, up to 64 takes (24 songs) |
| question | something to listen for that yes or no answers; it `wants` one of them |
| answer | the probability of "yes", 0 to 1 |
| silence | what the judge answers when nothing sounds, asked of a second of a faint room (-60 dBFS). It is sent for whoever reads the answers and taken off nothing |
| talking judge | a chat model with ears: it answers in the odds of a word, and writes notes |
| counting judge | CLAP2 alone: it answers by comparing, and writes nothing |
| ears | the part of a talking judge that belongs to one model; everything else is shared |
| print | a take's embedding as 512 signed bytes: near sounds have near prints |
| notes | what the judge heard of a take, and the one change it proposes |

## The job

- The task is `{ "kind": "audio_judge", "subject", "brief", "questions", "captions"?, "takes", "notes"? }`; its limits
  are `audio_judge::check`'s, checked before an input is fetched.
- Every take's `url` is brought in under the [job input rule](../runtime/job-inputs.md): at most 16 MiB a sound and
  64 MiB a song. WAV, FLAC, MP3 and OGG are read, known by their bytes.
- A take that cannot be fetched or decoded answers `{ "id", "failed" }` and never fails the others. A hearing in which
  no take can be heard is refused for good.
- The result is JSON, sent as a transcript is. The engine checks it before it leaves: every take once and in order,
  every question answered with a probability, every print whole (`audio_judge::check_hearing`).
- The synthetic engine answers a hearing from the takes' bytes (`synthetic-judge`), so CI runs one without a GPU.
- `POST /judge` holds a hearing without the studio ([local API](../local-api.md#judge)).

## What a judge is handed

- One channel, cut to where it sounds: what lies 50 dB under its loudest 20 ms at either end goes, 20 ms stay.
- One loudness: its sounding part at -23 dB under full scale, and no sample past 0.98. A sharp click stays softer.
- 16 kHz, and at most 290 seconds of a song.

## The counting judge

`counting_judge` holds no language model. A question becomes the statement a yes stands for (`asking.statement`: "Is it a
thud?" is "It is a thud."), and its answer is how much better CLAP2 finds that the statement fits this take than public
recordings on average, over how far that wanders from one recording to the next, through a logistic curve. A half means
that it fits the take as well as it fits any.

- The worker carries the public recordings as numbers alone: one mean embedding for sounds and one for music, and a
  spread each (`pipelines/public_sounds.py`, about 6 KB). Nothing of them is downloaded.
- They were counted from about 400 clips of sounds and 400 of music of PAM (Deshmukh and others, 2024,
  [Zenodo 10737388](https://zenodo.org/records/10737388), CC BY 4.0) by `scripts/public-sounds.py`, without the clips of
  the studio's benchmark. Another CLAP2 needs them counted again.
- `heard` and `change` are always null.

## How a talking judge is asked

- Each take is heard once and kept in the model's cache. Each question is a short tail after it, cut off again, so no
  question sees another and a long song is not heard twelve times.
- An answer is read from the odds of the first word: every spelling of "yes" against every spelling of "no".
- The judge never sees the brief while it answers. It is not told what a take was made from, nor a take's id.

## Notes

- A talking judge alone writes them, for the takes that meet their questions best, as many as the job asks.
- The judge first describes what it hears, before it is shown the brief.
- It is then given the brief and the question the take meets worst, and picks one of nine directions: length, attack,
  tail, matter, room, pitch, brightness, density, nothing. The pick is read from the odds; one instruction follows.
- `change` is `<direction>: <instruction>`, or the direction alone. Loudness is no direction, as every take is handed
  over at one, and an instruction that speaks of it is dropped.

## What is counted

In every hearing, whichever judge holds it, two models count:

- **CLAP2** (`laion/clap2-large-audioxl-s1B`): `likeness` is the mean cosine of the take and the captions; `print` is
  its embedding of 960 numbers folded into 512 by a fixed matrix of signs, which keeps likenesses within about 0.01.
  A song is heard in windows of 30 seconds.
- **Audiobox Aesthetics** (`facebook/audiobox-aesthetics`): `production` and `enjoyment`, 1 to 10, over windows of 10
  seconds weighed by their length.

## What is measured

`measured` is worked out on the file as it came, before it is cut, levelled or resampled:

| Field | What it is |
| --- | --- |
| `seconds` | its length |
| `loudness` | LUFS over the whole, ITU-R BS.1770: blocks of 0.4 s, both gates. A sound shorter than a block is one block: K-weighted over what there is, without a gate |
| `peak` | dBFS, of the samples |
| `clipped` | the share of samples at 0.9999 of full scale or past it |
| `startsAt` | seconds until its first 5 ms within 50 dB of its loudest 5 ms |
| `endsUnder` | how many dB its last 50 ms lie under its loudest 50 ms |
| `highUnder` | how many dB what lies above 8 kHz is under the whole; null when that is more than 80, or the file has no such range |
| `music` | of songs alone, null for sounds |
| `music.bpm` | the tempo, from what starts and comes back a beat later; null under a sureness of 0.25, 1 being a metronome |
| `music.key` | the key whose profile (Krumhansl and Kessler) correlates best with what sounds; null under 0.6 |
| `music.loudest`, `music.softest` | LUFS of its loud and soft passages: the 95th and the 10th place of windows of 3 s |
| `music.shape` | 200 whole numbers of 0 to 100: the loudest sample in each of 200 equal parts, against the loudest of all |
| `music.seam` | how many dB its last and its first 50 ms differ |

- Silence reads -120 dB: JSON has no minus infinity.
- The two lines of sureness were set on 160 songs whose words say whether they have a beat: drones and beatless pieces
  lie mostly under 0.25. A tempo may still be half or double what a person taps.

## Four bits

The language model of a talking judge is loaded at 4 bits (`common.four_bits`: NF4, computed in BF16); its ears stay as
they are. On 224 hearings of Qwen2.5-Omni the answers of 4 and 8 bits correlated at 0.98 and ranked the takes as well,
at 8.1 GiB instead of 10.8 and in less than half the time.

## Measured

On an RTX 4090 shared with other programs, on a busy machine, through `POST /judge`:

| | Counting judge | Qwen2.5-Omni |
| --- | --- | --- |
| Peak of its own device memory | 2.3 GiB | 9.1 GiB |
| Of the card in all, with its CUDA context | about 4.2 GiB | |
| Budget (`maxVramGib`: peak plus 0.8) | 3.1 | 9.9 |
| Start, until the first sound is heard | 13 to 32 s | about 60 s |
| 24 sounds, warm | 2.4 s | |
| 64 sounds, warm | 5.7 s | |
| 20 songs of 3 minutes, warm | 25 s | |
| Main memory | 5.2 GiB | up to 26 GiB while a talking judge loads |

- Takes are read, levelled and measured four at a time beside the hearing: a song's `measured` takes a core about 2.7 s.
- Admission asks for the main memory too (`torch::judge_host_gib`), so a judge is refused where it would push the
  machine into swap.
- On a processor with four threads a sound takes the counting judge about 1.1 s, most of it Audiobox, and a song of
  three minutes 44 s. The engine runs on an NVIDIA card alone.
- Very short sounds are handed over as they are. With a second of silence after them, or three times with gaps,
  Qwen2.5-Omni ranked them worse (on the cases the benchmark keeps aside for such choices).

## The warm judge

Loading a judge takes longer than hearing a few takes. A model that sets `keepWarmSeconds` stays loaded that long after
a hearing ([warm models](../runtime/model-lifecycle.md#warm-models)):

- The runner is started as `runner.py --serve` and reads the path of a request from each line of its stdin.
- One at most; another judge replaces it. It gives way at once to any other job that needs the memory, unless it is
  hearing at that moment.
- Bad input fails the job and keeps it. After any other failure it is stopped; one that was warm and turns out broken
  is replaced once, so a crash between two jobs costs no job.
- It ends when its stdin closes or the worker is gone.
- Target `studio_worker::engine::torch::warm`: `op` = `start`, `restart`, `ask`, `evict` (with `reason` and `held_s`).
