#!/usr/bin/env bash
# Runs cuda-objects.sh with a fake `nvcc`: which files each machine compiles, and what the last one takes over.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export CALLS="$work/calls"

# The fake notes the file it compiles; its object says which machine made it.
cat >"$work/nvcc" <<'FAKE'
#!/usr/bin/env bash
[ -z "${NVCC_FAILS:-}" ] || exit 2
while [ $# -gt 0 ]; do
  case "$1" in
    -c) shift; source="$1" ;;
    -o) shift; object="$1" ;;
    -MF) shift; echo "deps of $source" >"$1" ;;
  esac
  shift
done
echo "${source##*/ggml-cuda/}" >>"$CALLS"
echo "$MACHINE: $(cat "$source")" >"$object"
FAKE
chmod +x "$work/nvcc"

FILES=(acc.cu mmq.cu mmvq.cu rope.cu template-instances/fattn-1.cu template-instances/fattn-2.cu template-instances/mmq-1.cu)
SOURCES="$work/registry/llama.cpp/ggml/src/ggml-cuda"
mkdir -p "$SOURCES/template-instances"
for file in "${FILES[@]}"; do echo "code of $file" >"$SOURCES/$file"; done

compile() { # machine, build dir, file, [more flags]
  local out="$work/target/build/llama-cpp-sys-2-$2/out"
  mkdir -p "$out/template-instances"
  MACHINE="$1" "$here/cuda-objects.sh" "$work/nvcc" -O3 "${@:4}" "-I$out/include" \
    -x cu -c "$SOURCES/$3" -o "$out/$3.o" -MD -MF "$out/$3.o.d"
}
object() { cat "$work/target/build/llama-cpp-sys-2-$1/out/$2.o"; } # build dir, file

check() { # what, expected, actual
  [ "$2" = "$3" ] || { printf 'FAILED %s\n  expected: %s\n  actual:   %s\n' "$1" "$2" "$3" >&2; exit 1; }
  echo "ok $1"
}

share() { # machine, share
  for file in "${FILES[@]}"; do
    CUDA_OBJECTS="$work/objects" CUDA_SHARE="$2" compile "$1" 0123456789abcdef "$file"
  done
}

: >"$CALLS"
share one 1/3
check 'a machine compiles every third file, neighbours apart' \
  'acc.cu rope.cu template-instances/mmq-1.cu' "$(xargs <"$CALLS")"
check 'a file of another machine is left empty' '' "$(object 0123456789abcdef mmq.cu)"

share two 2/3
share three 3/3
check 'all machines together compile every file once' \
  "$(printf '%s\n' "${FILES[@]}" | sort | xargs)" "$(sort "$CALLS" | xargs)"

: >"$CALLS"
for file in "${FILES[@]}"; do CUDA_OBJECTS="$work/objects" compile last fedcba9876543210 "$file"; done
check 'the last machine compiles nothing again, whatever its build folder is called' '' "$(cat "$CALLS")"
check 'it takes the object its maker left' 'two: code of mmq.cu' "$(object fedcba9876543210 mmq.cu)"
check 'and notes each file it took' "${#FILES[@]}" "$(grep -c '^taken ' "$work/objects/log")"

: >"$CALLS"
CUDA_OBJECTS="$work/objects" compile last fedcba9876543210 mmq.cu --other-flag
check 'other flags are another object: it is compiled here' 'mmq.cu' "$(cat "$CALLS")"
check 'and noted' '1' "$(grep -c '^compiled ' "$work/objects/log")"

: >"$CALLS"
echo 'changed code' >"$SOURCES/acc.cu"
CUDA_OBJECTS="$work/objects" compile last fedcba9876543210 acc.cu
check 'changed code is compiled here' 'last: changed code' "$(object fedcba9876543210 acc.cu)"

mkdir -p "$work/elsewhere"
echo probe >"$work/elsewhere/probe.cu"
(cd "$work" && MACHINE=one CUDA_OBJECTS="$work/objects" CUDA_SHARE=2/3 \
  "$here/cuda-objects.sh" "$work/nvcc" -c "$work/elsewhere/probe.cu" -o "$work/probe.o")
check 'a file of CMake itself is always compiled' 'one: probe' "$(cat "$work/probe.o")"

failed=0
NVCC_FAILS=1 CUDA_OBJECTS="$work/fresh" CUDA_SHARE=1/3 compile one 0123456789abcdef acc.cu || failed=$?
check 'a failed compile fails the build' 2 "$failed"
check 'and leaves no object behind' '' "$(find "$work/fresh" -name '*.o' 2>/dev/null)"
