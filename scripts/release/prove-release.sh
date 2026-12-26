#!/usr/bin/env bash
# Refuse to publish what a worker would refuse to install (docs/runtime/release-origin.md).
#
#   prove-release.sh <folder> <tag> <signature>
#
# Puts <signature> among the files of <folder> under the name workers look for, then has the
# worker in <folder> judge every file there as a release of <tag>, and `gh` as well, which is what
# the README tells people to use.  Needs GITHUB_TOKEN.  x86_64 Linux only.
set -euo pipefail

usage='usage: prove-release.sh <folder> <tag> <signature>'
folder="${1:?$usage}" tag="${2:?$usage}" signature="${3:?$usage}"
repository=webbertakken/studio-worker

signed="$folder/studio-worker.sigstore.json"
cp "$signature" "$signed"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
tar -C "$work" -xf "$folder/studio-worker-x86_64-unknown-linux-gnu.tar.xz" --strip-components 1
"$work/studio-worker" verify-release "$tag" "$folder"

for file in "$folder"/*; do
  [ "$file" != "$signed" ] || continue
  GH_TOKEN="${GITHUB_TOKEN:-}" gh attestation verify "$file" --bundle "$signed" \
    --repo "$repository" --signer-workflow "$repository/.github/workflows/release.yml" \
    --source-ref "refs/tags/$tag" --deny-self-hosted-runners >/dev/null
  echo "gh finds ${file##*/} signed"
done
