# Job inputs

A job names its pictures and audio by address: `initImageUrl`, `refImageUrl` and `maskUrl` of an
image or video task, `images` of a chat, `imageUrl` of a mesh or a drawing, `inputUrl` of a
transcription, the `url` of each take of a hearing. Whoever queues the job writes those addresses, and the worker runs on somebody's own
computer, so they have a rule of their own, apart from the operator's downloads.

## The rule

A job's input is one of:

| Address | Condition |
| --- | --- |
| `https` | every address the host has is a public one |
| the worker's own studio | the origin (scheme, host and port) of `api_base_url` as configured, loopback `http` included, so a development studio works |
| `data:` | `data:image/...;base64,` or `data:audio/...;base64,` |

Nothing else is opened: no other `http`, no `file`, no other scheme.

- **Public** follows the IANA special-purpose registries (`src/job_input/public_address.rs`). Not
  public, in IPv4: loopback, private, link-local, carrier-grade NAT (`100.64.0.0/10`), multicast,
  documentation, benchmarking and reserved ranges. In IPv6 only `2000::/3` is public, less its
  protocol, documentation, Teredo and 6to4 ranges. An IPv4-mapped (`::ffff:0:0/96`) or NAT64
  (`64:ff9b::/96`) address is judged by the IPv4 address it carries.
- **The address checked is the address connected to.** A name is resolved once, refused when any of
  its addresses is not public, and the connection goes to those addresses. A public input never
  goes through a proxy, which would resolve the name again.
- **Every redirect is held to the rule again**, at most 5 of them.
- **The worker token** goes to the studio's origin only, decided per hop.
- Bounds: 25 MiB for a picture a model reads whole, 100 MiB for a picture an image or video job
  edits, 700 MiB for audio; 60 s to connect or for any one read.

## Where it holds

`job_input::bring_in` runs once per studio job, in the daemon, before any engine. It fetches every
input the task names and puts it in the task as a `data:` URL. An engine, and a
[llama process](../engines/llama.md#llama-process), only reads inline bytes, so a field that
`bring_in` does not know fails its job rather than being fetched. A chat whose model reads no
images is refused before anything is fetched.

A take of a hearing that cannot be had fails alone: it is marked with what the studio is told, and the hearing goes
on. A take is at most 16 MiB, or 64 MiB when it is a song.

The [local API](../local-api.md) takes inline inputs only.

## The most a task may ask

An engine reserves memory by the numbers of its task and by what a file says of itself, and an
allocation that fails ends the whole program, with every other job. So each is held to a most before
memory is reserved. What is refused is refused for good (`retryable: false`): no worker makes it.

| What | At most | Where |
| --- | --- | --- |
| A picture's or a video's side | 8,192 pixels | `task_limits.rs` |
| A side drawn by `stable-diffusion-v1-5` in this program | 768 pixels | `engine/candle_image.rs` |
| A video | 60 seconds | `task_limits.rs` |
| Text said in one speech task | 10,000 characters | `task_limits.rs` |
| A sound | 120 seconds, less when its model says so | `sound.rs` |
| A song | what its model says | `music.rs` |
| A hearing | 64 takes, 24 when they are songs; 16 questions; 24 notes | `audio_judge.rs` |
| Speech written down | 2 hours | `sound.rs` |
| A WAV's header | 8,000 to 192,000 samples a second, 8 channels, no more sound than the file holds | `sound.rs` |
| A picture as it unfolds | 512 MiB, and 1 GiB for all pictures of one chat | `vision.rs` |

`MultiEngine` asks `task_limits::check` before an engine sees a task, from the studio or the local
API, and logs a refusal as `op="refuse"` (warn) under `studio_worker::engine::multi`. A WAV is read in
one place, `Sound::read`, and a picture for a model in one place, `vision::decoder_within`.

## What the studio learns

| The studio is told | Retried | When |
| --- | --- | --- |
| `<input> has an address jobs may not use: …` | no | the address as written breaks the rule |
| `<input> could not be fetched` | yes | anything the network had a say in: the name's addresses, a refused redirect, a status, a size, a timeout |

Neither names the address, the status or the reason. The worker's own log does, under
`studio_worker::job_input`:

| `op` | Level | When |
| --- | --- | --- |
| `fetch` | info | an input was fetched (its address, size and time) |
| `fetch` | warn | an input was not fetched, and why |
| `write` | info | an input was written out for an engine |

## The operator's downloads

Model files, engine archives and installers follow `net::validate_download_url`: `https`, or `http`
on loopback for tests and mirrors. `net::http_client` holds their redirects to it: a redirect goes
to `https`. Plain `http` is followed only when no hop was `https` yet, within the origin the request
started at or from loopback to loopback. A refused redirect logs `op="redirect"` (warn) under
`studio_worker::net`.
