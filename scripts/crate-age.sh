#!/usr/bin/env bash
# Refuses a crate version in Cargo.lock that is younger than the age .cargo/config.toml asks for
# (docs/operations/dependencies.md).  Cargo holds that age itself, but one before 1.100 only warns, and
# CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE=allow turns it off without a trace.  This reads what the lock file takes in
# beyond a base (origin/main unless named) and asks crates.io when each version came out.  A security fix does not wait:
# the exact version that an advisory against the base names as mended goes in at any age.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

base="${1:-origin/main}"
if ! git rev-parse -q --verify "$base:Cargo.lock" >/dev/null; then
  echo "$base holds no Cargo.lock to compare with" >&2
  exit 1
fi
index="${CRATES_INDEX:-https://index.crates.io}"
exceptions=.cargo/crate-age-exceptions

days="$(sed -nE 's/^global-min-publish-age = "([0-9]+) days"$/\1/p' .cargo/config.toml)"
if [ -z "$days" ]; then
  echo 'global-min-publish-age is not set in days in .cargo/config.toml' >&2
  exit 1
fi

versions() { # the crates.io versions of a lock file, as name@version
  awk -F'"' '/^name = /{ name = $2 } /^version = /{ version = $2 }
    /^source = "registry\+https:\/\/github.com\/rust-lang\/crates.io-index"/{ print name "@" version }' | sort -u
}

index_path() { # where the index keeps a crate: 1/a, 2/ab, 3/a/abc, ab/cd/abcdef
  local crate="${1,,}"
  case ${#crate} in
    1 | 2) echo "${#crate}/$crate" ;;
    3) echo "3/${crate:0:1}/$crate" ;;
    *) echo "${crate:0:2}/${crate:2:2}/$crate" ;;
  esac
}

mended() { # the versions that mend an advisory against the base, as name@version<TAB>advisory
  local before report
  before="$(mktemp -d)"
  git show "$base:Cargo.lock" >"$before/Cargo.lock"
  # It exits 1 for a finding and for a failure alike: only a report tells them apart.
  report="$(cd "$before" && cargo audit --json)" || true
  rm -r "$before"
  jq -er '
    [(.vulnerabilities.list[], .warnings[][]) | select(.advisory != null and .versions != null)
      | .package.name as $name | .advisory.id as $id
      | .versions.patched[] | scan("[0-9]+[.][0-9]+[.][0-9]+[-+.0-9A-Za-z]*") | "\($name)@\(.)\t\($id)"]
    | join("\n")' <<<"${report:-null}" || { echo "cargo audit gave no report for $base" >&2; return 1; }
}

new="$(comm -13 <(git show "$base:Cargo.lock" | versions) <(versions <Cargo.lock))"
if [ -z "$new" ]; then
  echo "no new crate version since $base"
  exit 0
fi

refused=0
fixes=
asked=0
while read -r entry; do
  if [ -f "$exceptions" ] && grep -Fxq -- "$entry" "$exceptions"; then
    echo "excepted $entry ($exceptions)"
    continue
  fi
  hours="$(curl -fsSL --retry 3 "$index/$(index_path "${entry%@*}")" |
    jq -r --arg version "${entry#*@}" \
      'select(.vers == $version and .pubtime != null) | (now - (.pubtime | fromdateiso8601)) / 3600 | floor')"
  if [ -z "$hours" ]; then
    echo "no publish time: $entry"
    refused=1
  elif [ "$hours" -ge $((days * 24)) ]; then
    echo "ok $entry"
  else
    if [ "$asked" = 0 ]; then
      fixes="$(mended)"
      asked=1
    fi
    advisories="$(awk -F'\t' -v entry="$entry" '$1 == entry { print $2 }' <<<"$fixes" | sort -u | paste -sd' ')"
    if [ -n "$advisories" ]; then
      echo "security fix: $entry, $hours hours old, mends $advisories"
    else
      echo "too young: $entry, $hours hours of $((days * 24))"
      refused=1
    fi
  fi
done <<<"$new"

if [ "$refused" = 1 ]; then
  echo "Take an older version, or wait. What a security fix needs does not wait: give it a line in $exceptions." >&2
fi
exit "$refused"
