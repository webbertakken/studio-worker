#!/usr/bin/env bash
# Runs install-dist.sh with an installer that fails first: when it asks again, and when it gives up.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export HOME="$work/home" CALLS="$work/calls" PAUSE_SECONDS=0

# Installs a `dist` from the ${LOST}th download on; before that it behaves like GitHub on a bad day.
cat >"$work/installer" <<'FAKE'
#!/usr/bin/env bash
echo asked >>"$CALLS"
if [ "$(grep -c asked "$CALLS")" -le "$LOST" ]; then
  echo "We couldn't respond to your request in time." >&2
  exit "$LOST_EXIT"
fi
mkdir -p "$HOME/.cargo/bin"
printf '#!/bin/sh\necho cargo-dist 1.2.3\n' >"$HOME/.cargo/bin/dist"
chmod +x "$HOME/.cargo/bin/dist"
FAKE
chmod +x "$work/installer"

expect() { # name, wanted exit code, wanted number of downloads, command
  local name="$1" wanted="$2" downloads="$3" code=0 asked
  rm -rf "$HOME"
  mkdir "$HOME"
  : >"$CALLS"
  INSTALL_DIST="$4" "$here/install-dist.sh" sh >"$work/out" 2>&1 || code=$?
  asked="$(grep -c asked "$CALLS" || true)"
  if [ "$code" != "$wanted" ] || [ "$asked" != "$downloads" ]; then
    echo "FAILED: $name (exit $code, wanted $wanted; $asked downloads, wanted $downloads)"
    cat "$work/out"
    exit 1
  fi
  echo "ok: $name"
}

export LOST_EXIT=1
LOST=0 expect 'installs at the first download' 0 1 "$work/installer"
LOST=2 expect 'asks again after a lost download' 0 3 "$work/installer"
LOST=2 expect 'asks again when the lost download feeds a pipe' 0 3 "$work/installer | sh"
LOST=2 LOST_EXIT=0 expect 'asks again when no dist came, whatever the installer says' 0 3 "$work/installer"
LOST=99 expect 'gives up after five downloads' 1 5 "$work/installer"
grep -q '::error::' "$work/out" || { echo 'FAILED: giving up names no error'; exit 1; }
echo 'ok: says so when it gives up'
