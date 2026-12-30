#!/usr/bin/env bash
# Installs cargo-dist and asks again when GitHub does not answer: one lost download costs a whole release.
#   INSTALL_DIST=<cargo-dist's own install command> install-dist.sh sh|pwsh
# Only a `dist` that runs counts: `curl ... | sh` succeeds on an empty download.
set -euo pipefail

: "${INSTALL_DIST:?the command that installs cargo-dist}"
readonly ATTEMPTS=5 PAUSE_SECONDS="${PAUSE_SECONDS:-15}"

run_installer() {
  case "$1" in
    sh) bash -o pipefail -c "$INSTALL_DIST" ;;
    pwsh) pwsh -NoProfile -NonInteractive -Command "\$ErrorActionPreference = 'Stop'; $INSTALL_DIST" ;;
    *) echo "usage: $0 sh|pwsh" >&2; exit 2 ;;
  esac
}

for ((attempt = 1; attempt <= ATTEMPTS; attempt++)); do
  if run_installer "${1:-}" && "$HOME/.cargo/bin/dist" --version; then
    exit 0
  fi
  echo "::warning::cargo-dist was not installed (attempt $attempt of $ATTEMPTS)"
  [ "$attempt" = "$ATTEMPTS" ] || sleep "$((attempt * PAUSE_SECONDS))"
done
echo "::error::cargo-dist was not installed after $ATTEMPTS attempts"
exit 1
