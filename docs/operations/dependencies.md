# Dependencies

How a crate version gets into `Cargo.lock`, and how old it must be.

## The age of a crate

- **No version younger than three days enters `Cargo.lock`**, direct or indirect, by Renovate or by hand.
- **A security fix does not wait.** Patching a known hole goes before the age, whoever or whatever brings the fix.
- Whoever takes over the account of any crate publishes code that runs in CI and on every machine that builds the
  worker. Such a release is usually found and yanked within hours, so it is gone before it is old enough.
- The shared Renovate preset (`webbertakken/.github`) holds the same age, and the reason for its length.
- **Cargo holds it.** `global-min-publish-age` in [`.cargo/config.toml`](../../.cargo/config.toml) counts for
  `cargo add`, `cargo update` and Renovate's lock file maintenance: each takes the newest version that is old enough.
  A version `Cargo.lock` holds already stays, except that a whole `cargo update` puts a young one back.
- **A pull request is judged as well.** Cargo before 1.100 only warns, and an environment variable turns the age off
  without a trace. [`scripts/crate-age.sh`](../../scripts/crate-age.sh) asks crates.io when each version came out that
  a pull request adds, and fails on a young one (`crate age` in `audit.yml`).

### A security fix

- **The check knows a fix by its advisory.** `crate-age.sh` lets in the exact version that an advisory against the base
  names as mended. A later version waits: whoever takes over an account cannot pass a release off as a fix.
- Take the lowest mended version: `CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE=allow cargo update -p name --precise 1.2.3`.
  This lifts the age for all crates, so put back every other crate that it moved.
- **What the fix needs goes in with it.** A young crate that the mended version asks for gets a line `name@1.2.3` in
  `.cargo/crate-age-exceptions`, at the lowest version that will do, with the advisory in a comment above it. Whoever
  makes the pull request adds it. The line goes once the version is old enough.
- Read what changed in the published code first: that takes the place of the wait.

### A crate of our own

- `reflex-telemetry` is made by the makers of this worker, and published by a workflow that crates.io trusts.
  A young version of it gets a line in `.cargo/crate-age-exceptions` as well. The line goes once it is old enough.

## Advisories

- **A pull request fails `cargo audit` for a finding it adds**, never for one `main` has already
  ([`scripts/audit-added.sh`](../../scripts/audit-added.sh)). It names those as warnings.
- An advisory comes out about code that `main` and the last release run already. Holding other changes or the next
  release back protects nobody. The fix goes in by a pull request of its own, at once.
- **`main` answers for everything:** its audit, at each change of a dependency and every Monday, is red until each
  finding is mended or accepted in `.cargo/audit.toml`. Renovate opens the pull request for a fix, and merges it at any
  age once its checks pass.

## Merging by itself

- **Renovate merges its own pull requests, once every check passed** (`platformAutomerge` is off in `renovate.json`).
  GitHub's auto-merge waits for the required checks alone, and `cargo audit`, `cargo deny` and `crate age` cannot be
  required: `audit.yml` runs only when a dependency file changes, and a required check that never runs blocks a merge.

## Actions

- An action is pinned to its commit, with its version beside it, never to a tool's own branch or tag where the action
  has versions: a commit that changes under the same name waits for a person, and such a branch moves every week.
