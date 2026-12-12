# Relocation

A studio can move to a new URL; its workers follow by a software update alone, with no one at their machines.

## Rules

- Every studio may announce `canonicalUrl` in its `welcome`: the URL it wants workers to use.
- A worker on another URL probes `GET <canonicalUrl>/graphics/api/workers/<id>/probe` with its own token.
- Only a `200` naming its own id moves it; a `4xx` (the new studio does not know it yet) leaves it where it is.
- A worker never moves while it runs a job, and only to `https` (or `http` on a loopback host).
- A move saves the config with the new `api_base_url` and the old one as `relocated_from`, then reconnects.
- The first welcome at the new URL confirms the move: `relocated_from` is cleared and saved.
- Any failure before that welcome (no connection, a refused token, a revoked registration) sends the worker back to
  `relocated_from`; it then leaves that URL alone for an hour (`RETRY_AFTER_FALLBACK`).
- A refusal at a new URL never ends the daemon and never clears the credentials.
- A studio URL the person sets in the config ends any unconfirmed move.

## Why

- Workers run on machines nobody but their owners can reach; the move must ride on the auto-update.
- The probe moves a worker only once its token exists at the new studio, so a release can ship before the data does.
- The worker wire is the same on every studio, and the old studio passes worker traffic on, so no job is lost.

## Code

- `src/relocation.rs`: the rules as pure functions (`read_announcement`, `move_to`, `confirm`, `fall_back`, `Cooldown`).
- `src/ws/relocate.rs`: the session's side (after a welcome, before a failed session is read).
- `src/http.rs`: `ApiClient::probe`.
- `tests/integration/ws_relocation.rs`: move and confirm, stay, fall back, against two fake studios.
