#!/usr/bin/env bash
# Runs ship-release.sh against a fake `gh`: what it tags, what it merges, and what it leaves alone.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"
cat >"$work/bin/gh" <<'FAKE'
#!/usr/bin/env bash
echo "$*" >>"$CALLS"
case "$*" in
  *"/pulls?state=closed"*) echo "[${MERGED:-}]" ;;
  *"/pulls?state=open"*) echo "[${OPEN:-}]" ;;
  "pr view"*) if grep -q update-branch "$CALLS"; then echo newsha; else echo headsha; fi ;;
  *"/compare/abc...main"*) printf '%s\n' ${AFTER_RELEASE:-} ;;
  *"/contents/.github?ref="*)
    [ -z "${WORKFLOWS_FAIL:-}" ] || exit 1
    call="$*"
    ref="${call##*ref=}"
    for commit in ${NEW_WORKFLOWS:-}; do [ "$commit" != "${ref%% *}" ] || { echo new; exit; }; done
    echo old
    ;;
  *"/compare/"*) if grep -q update-branch "$CALLS"; then echo 0; else echo "${BEHIND:-0}"; fi ;;
  *"commits/newsha/check-runs"*) printf '%b' "$CHECKS_AFTER" ;;
  *"git/ref/tags/"*) [ -n "${TAG_EXISTS:-}" ] ;;
  *"/check-runs"*)
    printf '%b' "$CHECKS"
    # Fails for the first ${CHECKS_FAIL} calls, after a part of the list.
    [ "$(grep -c '/check-runs' "$CALLS")" -gt "${CHECKS_FAIL:-0}" ]
    ;;
esac
FAKE
chmod +x "$work/bin/gh"
export PATH="$work/bin:$PATH" GITHUB_REPOSITORY=me/worker GH_TOKEN=x POLL_SECONDS=0 CALLS="$work/calls"

RELEASE='chore(main): release studio-worker 1.2.3'
pull() { # number, title, merged at (or null), label, repository of its branch
  jq -n --argjson number "$1" --arg title "$2" --argjson merged "$3" --arg label "${4:-autorelease: pending}" \
    --arg from "${5:-me/worker}" '{ number: $number, title: $title, merged_at: $merged, merge_commit_sha: "abc",
      labels: [{ name: $label }], head: { repo: { full_name: $from } } }'
}
MERGED_ONE="$(pull 7 "$RELEASE" '"2026-12-25"')" OPEN_ONE="$(pull 8 "$RELEASE" null)"
GREEN='Tests\tcompleted\tsuccess\nhost\tcompleted\tskipped\n'

expect() { # name, wanted exit code, command, pattern that must (or, with !, must not) be among the calls
  local name="$1" wanted="$2" command="$3" pattern="$4" code=0 found=1
  : >"$CALLS"
  timeout 2 "$here/ship-release.sh" "$command" >"$work/out" 2>&1 || code=$?
  grep -Eq -- "${pattern#!}" "$CALLS" || found=0
  if [ "$code" != "$wanted" ] || { [[ "$pattern" == !* ]] && [ "$found" = 1 ]; } ||
    { [[ "$pattern" != !* ]] && [ "$found" = 0 ]; }; then
    echo "FAILED: $name (exit $code, wanted $wanted)"
    cat "$work/out" "$CALLS"
    exit 1
  fi
  echo "ok: $name"
}

MERGED="$MERGED_ONE" expect 'tags a merged release' 0 tag 'git/refs -f ref=refs/tags/studio-worker-v1.2.3 -f sha=abc'
MERGED="$MERGED_ONE" AFTER_RELEASE='mid late last' NEW_WORKFLOWS='late last main' expect 'tags the first commit with the workflows of main' 0 tag 'git/refs -f ref=refs/tags/studio-worker-v1.2.3 -f sha=late'
MERGED="$MERGED_ONE" AFTER_RELEASE='mid late' expect 'tags the release itself while the workflows are the same' 0 tag 'git/refs -f .*sha=abc'
MERGED="$MERGED_ONE" AFTER_RELEASE='mid' NEW_WORKFLOWS='main' expect 'tags nothing GitHub would refuse' 1 tag '!git/refs -f'
MERGED="$MERGED_ONE" WORKFLOWS_FAIL=1 expect 'tags nothing while GitHub does not answer' 1 tag '!git/refs -f'
MERGED="$MERGED_ONE" expect 'relabels it' 0 tag 'issues/7/labels -f labels\[\]=autorelease: tagged'
MERGED="$MERGED_ONE" TAG_EXISTS=1 expect 'never tags twice' 0 tag '!git/refs -f'
MERGED="$(pull 7 'feat: not a release' '"2026-12-25"')" expect 'refuses another title' 1 tag '!git/refs -f'
MERGED="$(pull 7 "$RELEASE" null)" expect 'leaves one that was closed unmerged' 0 tag '!git/refs -f'
MERGED="$(pull 7 "$RELEASE" '"2026-12-25"' 'autorelease: tagged')" expect 'leaves one that is tagged' 0 tag '!git/refs -f'
expect 'has nothing to tag' 0 tag '!git/refs -f'
OPEN="$OPEN_ONE" CHECKS="$GREEN" expect 'merges a green release PR at the checked commit' 0 merge 'pr merge 8 .*--match-head-commit headsha'
OPEN="$OPEN_ONE" CHECKS="${GREEN}CUDA variant (x)\tcompleted\tskipped\n" expect 'merges without a CUDA build' 0 merge 'pr merge 8'
OPEN="$OPEN_ONE" CHECKS="${GREEN}Lint\tcompleted\tfailure\n" expect 'leaves a red one open' 1 merge '!pr merge'
RED="${GREEN}Lint\tcompleted\tfailure\n"
OPEN="$OPEN_ONE" CHECKS="$RED" BEHIND=2 CHECKS_AFTER="$GREEN" expect 'has a red one behind main checked anew' 0 merge 'pulls/8/update-branch .*expected_head_sha=headsha'
OPEN="$OPEN_ONE" CHECKS="$RED" BEHIND=2 CHECKS_AFTER="$GREEN" expect 'merges it once main made it green' 0 merge 'pr merge 8 .*--match-head-commit newsha'
OPEN="$OPEN_ONE" CHECKS="$RED" BEHIND=2 CHECKS_AFTER="$RED" expect 'leaves it open when it stays red' 1 merge '!pr merge'
OPEN="$OPEN_ONE" CHECKS="$GREEN" BEHIND=2 expect 'never checks a green one anew' 0 merge '!update-branch'
OPEN="$OPEN_ONE" CHECKS="${GREEN}Lint\tin_progress\t-\n" expect 'waits while a check runs' 124 merge '!pr merge'
OPEN="$OPEN_ONE" CHECKS='' expect 'waits while no check is there yet' 124 merge '!pr merge'
OPEN="$OPEN_ONE" CHECKS="$GREEN" CHECKS_FAIL=1 expect 'asks again when GitHub does not answer' 0 merge 'pr merge 8'
OPEN="$OPEN_ONE" CHECKS="$GREEN" CHECKS_FAIL=1000000 expect 'never merges on half a list of checks' 124 merge '!pr merge'
OPEN="$(pull 8 "$RELEASE" null 'autorelease: pending' else/worker)" CHECKS="$GREEN" expect "never merges a fork's" 0 merge '!pr merge'
expect 'has nothing to merge' 0 merge '!pr merge'
