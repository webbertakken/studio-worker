#!/usr/bin/env bash
# Runs audit-added.sh in a throwaway repository with a stand-in for `cargo audit`: which findings stop a pull request.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# Its lock file is a list of findings, "<kind> <advisory> <crate> <version>"; it leaves out what .cargo/audit.toml names,
# and fails as the real one does when it finds something.
mkdir -p "$work/bin"
cat >"$work/bin/cargo" <<'FAKE'
#!/usr/bin/env bash
[ "$*" = "audit --json" ] || { echo "unexpected: cargo $*" >&2; exit 2; }
if grep -q broken Cargo.lock; then echo "error: couldn't fetch advisory database" >&2; exit 1; fi
jq -Rn --rawfile accepted .cargo/audit.toml '
  [inputs | select(length > 0) | split(" ") | { kind: .[0], id: .[1], name: .[2], version: .[3] }
    | select("\"\(.id)\"" as $id | $accepted | contains($id) | not)
    | { kind, advisory: (if .id == "-" then null else { id, title: "a title" } end), package: { name, version } }]
  | { vulnerabilities: { list: map(select(.kind == "vulnerability") | del(.kind)) },
      warnings: (map(select(.kind != "vulnerability")) | group_by(.kind) | map({ key: .[0].kind, value: . }) | from_entries) }
' Cargo.lock
[ ! -s Cargo.lock ]
FAKE
chmod +x "$work/bin/cargo"
export PATH="$work/bin:$PATH"

mkdir -p "$work/repo/.cargo"
cd "$work/repo"
git init -q -b main
git config user.email t@example.com
git config user.name t
echo 'ignore = ["RUSTSEC-3"]' >.cargo/audit.toml
known='vulnerability RUSTSEC-1 zbus 6.8.0'
accepted='unmaintained RUSTSEC-3 gtk 0.18.0'
printf '%s\n' "$known" "$accepted" >Cargo.lock
git add -A
git commit -qm base

failed=0
expect() { # name, wanted exit code, pattern its output must hold; the lock file on stdin
  local name="$1" wanted="$2" pattern="$3" code=0
  cat >Cargo.lock
  "$here/audit-added.sh" main >"$work/out" 2>&1 || code=$?
  if [ "$code" != "$wanted" ] || ! grep -Eq -- "$pattern" "$work/out"; then
    echo "FAILED: $name (exit $code, wanted $wanted)"
    cat "$work/out"
    failed=1
  fi
}

expect 'nothing found' 0 '^adds no finding' </dev/null
expect 'a finding main has, told all the same' 0 '^::warning::on main already: RUSTSEC-1 zbus' <<<"$known"
expect 'a finding main has, in another version' 0 '^adds no finding' <<<'vulnerability RUSTSEC-1 zbus 6.8.1'
expect 'a new vulnerability' 1 '^::error::added: RUSTSEC-2 tiny 0.1.0' <<<"$known"$'\n''vulnerability RUSTSEC-2 tiny 0.1.0'
expect 'a known advisory in another crate' 1 '^::error::added: RUSTSEC-1 zbus_names' <<<'vulnerability RUSTSEC-1 zbus_names 1.0.0'
expect 'a new unsound crate' 1 '^::error::added: RUSTSEC-4 memoffset 0.5.6 \(unsound\)' <<<'unsound RUSTSEC-4 memoffset 0.5.6'
expect 'a yanked version' 1 '^::error::added: yanked field-offset 0.3.7' <<<'yanked - field-offset 0.3.7'
expect 'an audit that did not run' 1 'cargo audit gave no report' <<<'broken'
echo 'ignore = []' >.cargo/audit.toml
expect 'an acceptance dropped too soon' 1 '^::error::added: RUSTSEC-3 gtk' <<<"$accepted"

if "$here/audit-added.sh" nowhere >"$work/out" 2>&1 || ! grep -q 'nowhere holds no Cargo.lock' "$work/out"; then
  echo 'FAILED: a base that is not there is refused'
  failed=1
fi
[ "$failed" = 0 ] && echo 'audit-added.sh: all cases pass'
exit "$failed"
