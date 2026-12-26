#!/usr/bin/env bash
# Runs crate-age.sh in a throwaway repository against a fake crates.io index: what it lets into Cargo.lock.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export CRATES_INDEX="file://$work/index"

published() { # crate, version, hours ago
  local folder="$work/index/${1:0:2}/${1:2:2}"
  mkdir -p "$folder"
  jq -nc --arg version "$2" --argjson hours "$3" \
    '{ vers: $version, pubtime: (now - $hours * 3600 | floor | todateiso8601) }' >>"$folder/$1"
}
published serde 1.0.0 9000
published serde 1.0.1 71
published serde 1.0.2 73
published tokio 1.5.0 1

crate() { # crate, version, source
  printf '[[package]]\nname = "%s"\nversion = "%s"\n%s\n' "$1" "$2" "${3-source = \"registry+https://github.com/rust-lang/crates.io-index\"
}"
}

mkdir -p "$work/repo/.cargo"
cd "$work/repo"
git init -q -b main
git config user.email t@example.com
git config user.name t
cp "$here/../.cargo/config.toml" .cargo/config.toml
{ crate serde 1.0.0; crate worker 0.1.0 ''; } >Cargo.lock
git add -A
git commit -qm base

failed=0
expect() { # name, wanted exit code, pattern its output must hold; the lock file on stdin
  local name="$1" wanted="$2" pattern="$3" code=0
  cat >Cargo.lock
  "$here/crate-age.sh" main >"$work/out" 2>&1 || code=$?
  if [ "$code" != "$wanted" ] || ! grep -Eq -- "$pattern" "$work/out"; then
    echo "FAILED: $name (exit $code, wanted $wanted)"
    cat "$work/out"
    failed=1
  fi
}

expect 'an unchanged lock file' 0 'no new crate version' < <(crate serde 1.0.0)
expect 'a version of our own' 0 'no new crate version' < <(crate serde 1.0.0; crate worker 0.2.0 '')
expect 'a version old enough' 0 '^ok serde@1.0.2' < <(crate serde 1.0.2)
expect 'a version younger than the age' 1 '^too young: serde@1.0.1, 71 hours' < <(crate serde 1.0.1)
expect 'a young one among old ones' 1 '^too young: tokio@1.5.0, 1 hours' < <(crate serde 1.0.2; crate tokio 1.5.0)
expect 'a version the index does not know' 1 '^no publish time: serde@1.0.3' < <(crate serde 1.0.3)
printf '# RUSTSEC-2026-0001\nserde@1.0.1\n' >.cargo/crate-age-exceptions
expect 'an exception by its exact version' 0 '^excepted serde@1.0.1' < <(crate serde 1.0.1)
expect 'an exception for another crate' 1 '^too young: tokio@1.5.0' < <(crate serde 1.0.1; crate tokio 1.5.0)
rm .cargo/crate-age-exceptions
sed -i '/global-min-publish-age/d' .cargo/config.toml
expect 'a repository that sets no age' 1 'global-min-publish-age' < <(crate serde 1.0.2)

cp "$here/../.cargo/config.toml" .cargo/config.toml
if "$here/crate-age.sh" nowhere >"$work/out" 2>&1 || ! grep -q 'nowhere holds no Cargo.lock' "$work/out"; then
  echo 'FAILED: a base that is not there is refused'
  failed=1
fi

if [ "$(sed -n 's/^global-min-publish-age = //p' "$here/../.cargo/config.toml")" != '"3 days"' ]; then
  echo 'FAILED: cargo itself holds back a version younger than three days (.cargo/config.toml)'
  failed=1
fi
[ "$failed" = 0 ] && echo 'crate-age.sh: all cases pass'
exit "$failed"
