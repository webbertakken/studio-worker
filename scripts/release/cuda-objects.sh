#!/usr/bin/env bash
# Shares llama.cpp's CUDA files among machines (docs/operations/release.md#build). CMake starts this
# before nvcc for every file: cuda-objects.sh <nvcc> ... -c <file>.cu -o <object>
#
#   CUDA_OBJECTS=<dir> CUDA_SHARE=2/4   compile this machine's share, keep its objects in <dir>, leave the rest empty
#   CUDA_OBJECTS=<dir>                  take the objects from <dir>, and compile what is not there
set -euo pipefail

: "${CUDA_OBJECTS:?the folder of the objects}"

file='' object='' deps=''
arguments=("$@")
for ((i = 0; i < $#; i++)); do
  case "${arguments[i]}" in
    -c) file="${arguments[i + 1]}" ;;
    -o) object="${arguments[i + 1]}" ;;
    -MF) deps="${arguments[i + 1]}" ;;
  esac
done
sources="${file%/ggml-cuda/*}/ggml-cuda"
# CMake tries the compiler on files of its own.
if [ -z "$object" ] || [ ! -f "$file" ] || [ "$sources" = "$file/ggml-cuda" ]; then
  exec "$@"
fi

# The same code by the same command is the same object. Cargo names the build folder by a hash that
# differs between `check` and `build`.
key="$({ printf '%s\n' "$@" | sed -E 's/(llama-cpp-sys-2)-[0-9a-f]{16}/\1/g' && cat "$file"; } | sha256sum | cut -d' ' -f1)"
kept="$CUDA_OBJECTS/$key"
mkdir -p "$CUDA_OBJECTS"

note() { echo "$1 ${file#"$sources"/}" >>"$CUDA_OBJECTS/log"; }

is_ours() {
  local place
  # Neighbours in this list are alike, and so is their cost: each goes to another machine.
  place="$(cd "$sources" && find . -name '*.cu' | LC_ALL=C sort | grep -nxF "./${file#"$sources"/}" | cut -d: -f1)"
  [ $(((place - 1) % ${CUDA_SHARE#*/} + 1)) -eq "${CUDA_SHARE%/*}" ]
}

if [ -z "${CUDA_SHARE:-}" ]; then
  if [ -f "$kept.o" ]; then
    cp "$kept.o" "$object"
    [ -z "$deps" ] || cp "$kept.d" "$deps"
    note taken
  else
    note compiled
    exec "$@"
  fi
elif is_ours; then
  "$@"
  [ -z "$deps" ] || cp "$deps" "$kept.d"
  cp "$object" "$kept.o"
else
  : >"$object"
  [ -z "$deps" ] || : >"$deps"
fi
