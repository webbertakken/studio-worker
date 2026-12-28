#!/usr/bin/env bash
# Build, verify and package the CUDA variant of the release binary.
#
#   cuda-variant.sh toolkit          install the CUDA compiler + static libraries (Ubuntu 22.04, as on the runner)
#   cuda-variant.sh objects <n>/<of> compile this machine's share of llama.cpp's CUDA files into $CUDA_OBJECTS
#   cuda-variant.sh build            cargo build --profile dist with the release features + cuda, with the
#                                    objects in $CUDA_OBJECTS when it is set
#   cuda-variant.sh verify           check device code, linkage and that the binary starts
#   cuda-variant.sh package <dir>    write studio-worker-<target>-cuda.tar.xz (+ .sha256) to <dir>
#
# Docs: docs/operations/release.md#cuda-variant
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TARGET="${TARGET:-x86_64-unknown-linux-gnu}"
# CUDA 12 runs on every Linux driver >= 525.60.13 for the real device code
# built here; CUDA 13 would need driver >= 580 and drops Pascal and Volta.
CUDA_VERSION="${CUDA_VERSION:-12-9}"
# Real device code for every supported generation, PTX of compute 9.0 for GPUs newer than the list.
#   61 Pascal (GTX 10xx)   70 Volta (V100)        75 Turing (RTX 20xx, T4)   80 Ampere (A100)
#   86 Ampere (RTX 30xx)   89 Ada (RTX 40xx, L4)  90 Hopper (H100)           120a Blackwell (RTX 50xx)
CUDA_ARCHS="${CUDA_ARCHS:-61-real;70-real;75-real;80-real;86-real;89-real;90-real;90-virtual;120a-real}"
EXPECTED_SASS="${EXPECTED_SASS-sm_61 sm_70 sm_75 sm_80 sm_86 sm_89 sm_90 sm_120a}"
EXPECTED_PTX="${EXPECTED_PTX-sm_90}"
PROFILE=dist
BIN="target/${TARGET}/${PROFILE}/studio-worker"
ARCHIVE_STEM="studio-worker-${TARGET}-cuda"
CUOBJDUMP="${CUDA_HOME:-/usr/local/cuda}/bin/cuobjdump"

log() { printf '[cuda-variant] %s\n' "$*" >&2; }
die() { printf '[cuda-variant] ERROR: %s\n' "$*" >&2; exit 1; }

release_features() {
  cargo metadata --format-version 1 --no-deps --locked |
    jq -r '.metadata.dist.features | join(",")'
}

toolkit() {
  local cuda_home="/usr/local/cuda-${CUDA_VERSION/-/.}" keyring
  keyring="$(mktemp --suffix=.deb)"
  curl -fsSL -o "$keyring" \
    https://developer.download.nvidia.com/compute/cuda/repos/ubuntu2204/x86_64/cuda-keyring_1.1-1_all.deb
  sudo dpkg -i "$keyring"
  rm -f "$keyring"
  sudo apt-get update
  sudo apt-get install -y --no-install-recommends \
    "cuda-nvcc-${CUDA_VERSION}" \
    "cuda-cudart-dev-${CUDA_VERSION}" \
    "cuda-driver-dev-${CUDA_VERSION}" \
    "cuda-cccl-${CUDA_VERSION}" \
    "cuda-cuobjdump-${CUDA_VERSION}" \
    "libcublas-dev-${CUDA_VERSION}"
  if [ -n "${GITHUB_ENV:-}" ]; then
    {
      echo "CUDA_HOME=$cuda_home"
      echo "CUDA_PATH=$cuda_home"
      echo "CUDACXX=$cuda_home/bin/nvcc"
    } >>"$GITHUB_ENV"
    echo "$cuda_home/bin" >>"$GITHUB_PATH"
  fi
  "$cuda_home/bin/nvcc" --version
}

# `check` or `build`, with the release's features and every architecture.
run_cargo() {
  local features jobs started
  features="$(release_features),cuda"
  jobs="${JOBS:-$(nproc)}"
  # llama-cpp-sys-2 forwards CMAKE_* to CMake; CUDAARCHS is CMake's own default for the
  # same list.  Both only take effect on a fresh CMake build dir: `verify` checks the result.
  export CMAKE_CUDA_ARCHITECTURES="$CUDA_ARCHS" CUDAARCHS="$CUDA_ARCHS"
  log "target=${TARGET} features=${features} archs=${CUDA_ARCHS} jobs=${jobs}"
  started=$(date +%s)
  cargo "$1" --profile "$PROFILE" --locked --target "$TARGET" --features "$features" --jobs "$jobs"
  log "$1 took $(( $(date +%s) - started ))s"
}

share_objects() {
  : "${CUDA_OBJECTS:?the folder of the objects}"
  mkdir -p "$CUDA_OBJECTS"
  CUDA_OBJECTS="$(cd "$CUDA_OBJECTS" && pwd)"
  export CUDA_OBJECTS CMAKE_CUDA_COMPILER_LAUNCHER="$HERE/cuda-objects.sh"
}

objects() {
  local made
  export CUDA_SHARE="${1:?usage: objects <n>/<of>}"
  share_objects
  # llama.cpp is compiled by a build script, which `check` runs too; nothing is linked, so the empty
  # objects of the other shares do no harm.
  run_cargo check
  made="$(find "$CUDA_OBJECTS" -name '*.o' | wc -l)"
  [ "$made" -gt 0 ] || die "share ${CUDA_SHARE} made no object: did cargo find llama.cpp built already?"
  log "share ${CUDA_SHARE}: ${made} objects, $(du -sh "$CUDA_OBJECTS" | cut -f1)"
}

build() {
  local taken compiled
  [ -z "${CUDA_OBJECTS:-}" ] || share_objects
  run_cargo build
  [ -n "${CUDA_OBJECTS:-}" ] || return 0
  taken="$(grep -c '^taken ' "$CUDA_OBJECTS/log" || true)"
  compiled="$(grep -c '^compiled ' "$CUDA_OBJECTS/log" || true)"
  log "CUDA files: ${taken} taken from the other machines, ${compiled} compiled here"
  # The result is the same, only later: say so instead of failing a release.
  [ "$compiled" = 0 ] ||
    echo "::warning::${compiled} CUDA files were compiled again: no machine left an object for the same command"
}

ggml_cuda_lib() {
  local lib
  lib="$(find "target/${TARGET}/${PROFILE}/build" -name 'libggml-cuda.a' -newer Cargo.lock -print -quit)"
  [ -n "$lib" ] || lib="$(find "target/${TARGET}/${PROFILE}/build" -name 'libggml-cuda.a' -print -quit)"
  [ -n "$lib" ] || die "libggml-cuda.a not found under target/${TARGET}/${PROFILE}/build"
  printf '%s\n' "$lib"
}

verify() {
  [ -x "$BIN" ] || die "$BIN is missing; run build first"
  local lib sass ptx arch linked stub_dir
  lib="$(ggml_cuda_lib)"

  # Device code: exactly the architectures asked for (a stale CMake cache keeps an old list).
  sass="$("$CUOBJDUMP" --list-elf "$lib" | grep -o 'sm_[0-9]*a\?' | sort -u | tr '\n' ' ')"
  ptx="$("$CUOBJDUMP" --list-ptx "$lib" | grep -o 'sm_[0-9]*a\?' | sort -u | tr '\n' ' ')"
  log "ggml-cuda device code: sass=[${sass% }] ptx=[${ptx% }]"
  for arch in $EXPECTED_SASS; do
    grep -qw "$arch" <<<"$sass" || die "no ${arch} device code in ${lib}"
  done
  for arch in $EXPECTED_PTX; do
    grep -qw "$arch" <<<"$ptx" || die "no ${arch} PTX in ${lib}"
  done
  [ "$(wc -w <<<"$sass")" -eq "$(wc -w <<<"$EXPECTED_SASS")" ] ||
    die "unexpected device code [${sass% }], expected [${EXPECTED_SASS}] (stale CMake cache?)"

  # Linkage: only the driver (libcuda.so.1) may be dynamic, so users need no CUDA toolkit.
  linked="$(readelf -d "$BIN" | sed -n 's/.*Shared library: \[\(.*\)\]/\1/p' | tr '\n' ' ')"
  log "dynamic libraries: ${linked% }"
  grep -qw 'libcuda.so.1' <<<"$linked" || die "binary does not link libcuda.so.1 (not a CUDA build?)"
  if grep -Eq 'libcudart|libcublas|libnvrtc' <<<"$linked"; then
    die "binary links CUDA toolkit libraries dynamically: ${linked}"
  fi

  # It starts: the driver stub stands in for libcuda.so.1 on a runner without a GPU.
  stub_dir="$(mktemp -d)"
  ln -s "${CUDA_HOME:-/usr/local/cuda}/lib64/stubs/libcuda.so" "$stub_dir/libcuda.so.1"
  LD_LIBRARY_PATH="$stub_dir" "$BIN" --version
  rm -rf "$stub_dir"
  log "binary size: $(stat -c %s "$BIN") bytes"
}

package() {
  local out="${1:?usage: package <dir>}" stage name started
  [ -x "$BIN" ] || die "$BIN is missing; run build first"
  mkdir -p "$out"
  stage="$(mktemp -d)"
  mkdir "$stage/$ARCHIVE_STEM"
  cp "$BIN" CHANGELOG.md LICENSE README.md "$stage/$ARCHIVE_STEM/"
  name="${ARCHIVE_STEM}.tar.xz"
  started=$(date +%s)
  # The layout cargo-dist uses: one top-level directory holding the binary and its docs.
  tar -C "$stage" -cf - "$ARCHIVE_STEM" | xz -T0 -6 >"$out/$name"
  rm -rf "$stage"
  (cd "$out" && sha256sum -b "$name" >"$name.sha256")
  log "packaged $out/$name: $(stat -c %s "$out/$name") bytes in $(( $(date +%s) - started ))s"
  cat "$out/$name.sha256"
}

case "${1:-}" in
  toolkit) toolkit ;;
  objects) shift; objects "$@" ;;
  build) build ;;
  verify) verify ;;
  package) shift; package "$@" ;;
  *) die "usage: $0 toolkit|objects <n>/<of>|build|verify|package <dir>" ;;
esac
