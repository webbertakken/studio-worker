#!/usr/bin/env bash
# Download every program the worker pins (src/engine/pinned-programs.sha256) and hold it to its
# sha256: a file that is gone or was replaced shows here before it shows on somebody's machine.
#
#   check-pinned-programs.sh [list]
set -euo pipefail

list="${1:-$(dirname "$0")/../src/engine/pinned-programs.sha256}"
checked=0 failed=0
while read -r want url; do
  [ -n "$want" ] || continue
  checked=$((checked + 1))
  if ! got="$(curl -fsSL --retry 3 "$url" | sha256sum | cut -d' ' -f1)"; then
    echo "::error::cannot be downloaded: $url"
  elif [ "$got" != "$want" ]; then
    echo "::error::not the pinned file (want $want, got $got): $url"
  else
    echo "ok   $url"
    continue
  fi
  failed=$((failed + 1))
done <"$list"
[ "$checked" -gt 0 ] || { echo "::error::$list pins nothing" >&2; exit 1; }
echo "$checked checked, $failed failed"
[ "$failed" = 0 ]
