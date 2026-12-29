#!/usr/bin/env bash
# Refuses a pull request that adds a finding of `cargo audit` to its base (origin/main unless named), and tells the
# findings the base has already (docs/operations/dependencies.md).  Each side is judged with its own .cargo/audit.toml.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

base="${1:-origin/main}"
if ! git rev-parse -q --verify "$base:Cargo.lock" >/dev/null; then
  echo "$base holds no Cargo.lock to compare with" >&2
  exit 1
fi
before="$(mktemp -d)"
trap 'rm -rf "$before"' EXIT
mkdir "$before/.cargo"
git show "$base:Cargo.lock" >"$before/Cargo.lock"
git show "$base:.cargo/audit.toml" >"$before/.cargo/audit.toml"

findings() { # folder -> advisory and crate<TAB>version<TAB>kind and title, a line each
  local report
  # It exits 1 for a finding and for a failure alike: only a report tells them apart.
  report="$(cd "$1" && cargo audit --json)" || true
  jq -er '
    [(.vulnerabilities.list[] | . + { kind: "vulnerability" }), (.warnings[][])]
    | map("\(.advisory.id // .kind) \(.package.name)\t\(.package.version)\t(\(.kind)) \(.advisory.title // "")")
    | join("\n")' <<<"${report:-null}" || { echo "cargo audit gave no report for $1" >&2; return 1; }
}

known="$(findings "$before")"
found="$(findings .)"
added=0
while IFS=$'\t' read -r finding version about; do
  [ -n "$finding" ] || continue
  if cut -f1 <<<"$known" | grep -Fxq -- "$finding"; then
    echo "::warning::on main already: $finding $version $about"
  else
    echo "::error::added: $finding $version $about"
    added=1
  fi
done <<<"$found"

[ "$added" = 1 ] || echo "adds no finding to $base"
exit "$added"
