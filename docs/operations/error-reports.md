# Error reports

What a worker tells its makers when something breaks, and who decides about it.

- They go to [Reflex](https://github.com/webbertakken/reflex), at `reflex.webber.workers.dev`.
- [`src/error_reports.rs`](../../src/error_reports.rs) sends them, by the crate `reflex-telemetry`.

## Who decides

- The worker sends from its first start, until somebody turns it off.
- It says so, and how to turn it off, as long as nobody answered:
  - `studio-worker setup` prints it, which every installer runs last;
  - the tray UI has a notice above whatever page is open, with **OK** and **Turn it off**;
  - one desktop notification tells who has the window out of sight;
  - each process writes it in its log (`op="notice"`), for a worker without a window.
- **Config > When something breaks** changes it at any time (`report_errors` in `config.toml`).
- Whoever said no before stays at no. A `config.toml` that cannot be read counts as a no.
- The environment overrules both, for the daemon and the tray UI alike:

| Variable                 | What happens                                           |
| ------------------------ | ------------------------------------------------------ |
| `REFLEX_TELEMETRY=1`     | sent, without a notice: for a machine of the makers    |
| `REFLEX_TELEMETRY=0`     | never sent, without a notice                           |
| `DO_NOT_TRACK=1`         | the same                                               |
| `REFLEX_TELEMETRY=print` | written on the error output instead of sent            |

- What `cargo test` and `cargo run` start sends nothing. A command in a pipeline, such as `verify-release`, does.

## What is sent

This is all of it, for a model that could not be loaded:

```json
{
  "place": "machine",
  "version": "1.2.3",
  "by": "person",
  "runs": 1,
  "errors": [{ "step": "job image", "words": "loading onnx model", "on": { "linux": "6.8.0" } }]
}
```

- `step` is what the worker was doing: a kind of job, a part of the worker, or the source file of a panic.
- `words` is the fixed part of an error message, as it stands in the worker's source, with a blank such as `[model]`
  for each word that is filled in. An error without a known sentence is sent without `words`.
- `by` is `person`, or `agent` or `pipeline` when one of those started the worker.
- `runs` is 1 for an hour in which the worker did a job, or else 0. The same error is sent once an hour.
- Nothing else can be sent than the steps and the sentences of [the vocabulary](#the-vocabulary).

Never sent: prompts, pictures, sounds, texts, model names, file names, paths, addresses, the name of the computer or
of its user, the worker id, or anything else that is filled into a message.
Reflex drops the IP address before it writes anything down.

## Which errors

- Every `tracing::error!`, every panic, every failed job, every model that could not be loaded and every update
  that could not be installed.
- Not the lines that llama.cpp and ggml write in a [llama process](../engines/llama.md#llama-process): they are
  logged, and the job or the load they belong to is told when it fails.
- Of a lent test run only that it ran: what fails there is the test's.
- What the person or their computer brought about, such as a full disk, a network that is away or a cancelled job, is
  counted and makes no work for the makers (`"owner": "user"`).

## The vocabulary

- It lists every step and every sentence that can be sent.
- The build reads it out of the source, so a new `bail!`, `context`, `#[error]` or `error!` is known by itself
  ([`build/error_vocabulary.rs`](../../build/error_vocabulary.rs)). Nobody keeps a list.
- This prints it, without building the worker:

  ```bash
  rustc --edition 2021 -o print-vocabulary build/print_error_vocabulary.rs && ./print-vocabulary src
  ```

- Reflex has to have it before anybody runs the version that speaks it.
  Until then it leaves the new words out, and counts the error as unknown.
- [`publish-crate.yml`](../../.github/workflows/publish-crate.yml) hands it over with each release,
  in a job of its own, so that a Reflex that is away holds no release up.
