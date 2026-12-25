# Release origin

An update proves where it was built. The worker installs a release only when this repository's own
release workflow built it, from a commit on `main`, for that very version. Any other release is left
alone, and the worker goes on as it is.

## Terms

| Term | Meaning |
| --- | --- |
| signature | `studio-worker.sigstore.json` in a release: one Sigstore bundle over the build record |
| build record | what is signed: the name and sha256 of every file of the release (in-toto, SLSA provenance v1) |
| proven release | a release that passed every check below (`release_origin::ProvenRelease`) |
| pinned program | a program an engine downloads and runs, with the sha256 it must have |

## What a worker accepts

[`src/release_origin.rs`](../../src/release_origin.rs) asks, in this order:

1. The release has a signature.
2. The signature holds: Sigstore's certificate authority issued its certificate, and Sigstore's
   transparency log has it.
3. The certificate names `release.yml` of `webbertakken/studio-worker` at the tag of the release that
   is offered, GitHub's number for this repository, and a machine of GitHub's own.
4. No file GitHub holds in the release differs from the one that was signed.
5. The commit it was built from lies on `main`. The worker asks GitHub's API, without a token: where
   `main` stands, and then whether that commit and the signed one meet in the signed one.

The installers take a `ProvenRelease` and nothing else, and only `Prover::prove` makes one. They hold
every byte to it:

- **Linux and macOS**: the shell installer is the signed one, and it holds the archive it downloads
  to the sha256 it carries, with `sha256sum`, `shasum` or `openssl`. With none of these it installs
  nothing.
- **Windows**: the archive itself is the signed one.

That a tag and the version built under it agree is cargo-dist's check: it builds no release whose tag
names another version than `Cargo.toml`.

## When it cannot tell

Nothing is installed, no job waits, and the next check, 30 minutes later, looks again.

| What happens | What the worker does |
| --- | --- |
| the release is not signed, or by another build | leaves it, and takes the newest one before it that is proven, if that is newer than itself |
| GitHub does not answer | leaves it until GitHub does |
| Sigstore renews its keys | fetches the new ones over TUF, starting from the root this binary carries; each new root is signed by the one before |
| Sigstore does not answer | uses the keys this binary carries, which hold for what they signed; a signature they do not know waits until Sigstore answers |

- It says so in one sentence, on the Worker page and in the log: "<v> was not installed: it is not
  signed." The log has each such sentence once until the worker is up to date again, not at every check.
- `update` in the snapshot is `{ "phase": "unproven", "version", "reason" }`.

## How a release gets its signature

The `host` job of [`release.yml`](../../.github/workflows/release.yml) does this last, before it makes
the release:

1. `actions/attest` signs every file about to be published. GitHub keeps a copy, which
   `gh attestation verify` reads.
2. [`prove-release.sh`](../../scripts/release/prove-release.sh) puts the signature among the files and
   has the worker it just built judge them (`studio-worker verify-release <tag> <folder>`), then `gh`.
   A file without a signature, or a signature a worker would refuse, fails the job, so no release is made.

A worker judges the release after its own, so what this workflow signs and what the worker expects
change in two steps: first a release whose worker accepts both, then the change.

## Pinned programs

`sd-cli`, `llama-cli` and ONNX Runtime come from the releases of their own projects, and from this
repository's `sdcpp-prebuilt-*` releases.

- [`src/engine/pinned-programs.sha256`](../../src/engine/pinned-programs.sha256) holds the sha256 and the
  address of each, for every platform and variant. A download that differs is refused and removed.
- An install remembers its archive in a marker beside it (`.sd-cli-release`, `.llama-cli-release`,
  `.onnxruntime-release`). Another pin, or no marker, means it is downloaded again; when that fails,
  the program that is there goes on serving, with a warning.
- An address the operator names (`STUDIO_WORKER_SDCPP_URL`, `STUDIO_WORKER_SDCPP_RELEASE`,
  `STUDIO_WORKER_LLAMA_URL`, `STUDIO_WORKER_LLAMA_BUILD`) is the operator's to vouch for. It is held to a
  sha256 only when it is a pinned one.
- The *Pinned assets drift* workflow downloads them all every week and on every change, and compares.
- **To bump one**: change its version in the engine, replace its lines in the list, and run
  [`scripts/check-pinned-programs.sh`](../../scripts/check-pinned-programs.sh).

`acemusic`, `sa3` and the `torch` environments pin theirs in their own code.

## What the studio may hand a worker

Data, never a program: pictures, prompts, and model files (weights, vocabularies) by address and
sha256. The engines, their pipelines and the code of a model are this repository's choice, at pinned
revisions. A model's files lie in a folder of their own, which is never one the worker runs programs
from (`download::model_dir`).

## Observability

| `op` | Target | When |
| --- | --- | --- |
| `prove` | `studio_worker::release_origin` | a release was proven, or not, and why |
| `check` | `studio_worker::release_origin` | a downloaded file is the signed one |
| `keys` | `studio_worker::release_origin` | Sigstore's newest keys were out of reach |
| `get` | `studio_worker::release_origin` | GitHub gave no usable answer, with the cause |
| `trouble` | `studio_worker::updater` | the same trouble again (debug) |
