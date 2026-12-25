#!/usr/bin/env bash
# Ships a release without a person (docs/operations/release.md#pipeline):
#   ship-release.sh tag     tag each merged release PR that has no tag yet; the tag starts release.yml
#   ship-release.sh merge   wait for the open release PR's checks, then merge it
# `gh` acts with $GH_TOKEN, which must be the release token for a tag or a merge to start workflows.
# Checks are read with $CHECKS_TOKEN when it is set.
set -euo pipefail

: "${GITHUB_REPOSITORY:?owner/name of the repository}"
readonly TITLE='^chore\(main\): release studio-worker ([0-9]+\.[0-9]+\.[0-9]+)$'
readonly PENDING='autorelease: pending' TAGGED='autorelease: tagged'
readonly POLL_SECONDS="${POLL_SECONDS:-30}"
# The CUDA build takes 95 minutes, and release.yml builds it again before it publishes anything.
readonly NOT_AWAITED='^CUDA variant'

release_prs() { # state -> number<TAB>merge commit<TAB>title, of this repository's own release PRs
  gh pr list --repo "$GITHUB_REPOSITORY" --state "$1" --label "$PENDING" --base main \
    --json number,title,mergeCommit,isCrossRepository \
    --jq '.[] | select(.isCrossRepository | not) | [.number, .mergeCommit.oid // "-", .title] | @tsv'
}

tag_merged() {
  local number commit title tag merged
  merged="$(release_prs merged)"
  while IFS=$'\t' read -r number commit title; do
    [ -n "$number" ] || continue
    [[ "$title" =~ $TITLE ]] || { echo "PR $number is no release: $title" >&2; exit 1; }
    tag="studio-worker-v${BASH_REMATCH[1]}"
    if gh api "repos/$GITHUB_REPOSITORY/git/ref/tags/$tag" >/dev/null 2>&1; then
      echo "$tag exists already"
    else
      gh api "repos/$GITHUB_REPOSITORY/git/refs" -f "ref=refs/tags/$tag" -f "sha=$commit" >/dev/null
      echo "tagged $tag at $commit"
    fi
    gh api -X DELETE "repos/$GITHUB_REPOSITORY/issues/$number/labels/${PENDING// /%20}" >/dev/null
    gh api "repos/$GITHUB_REPOSITORY/issues/$number/labels" -f "labels[]=$TAGGED" >/dev/null
  done <<<"$merged"
}

awaited_checks() { # commit -> name<TAB>status<TAB>conclusion
  GH_TOKEN="${CHECKS_TOKEN:-$GH_TOKEN}" gh api --paginate \
    "repos/$GITHUB_REPOSITORY/commits/$1/check-runs?per_page=100" \
    --jq '.check_runs[] | [.name, .status, .conclusion // "-"] | @tsv' |
    grep -Ev "$NOT_AWAITED" || true
}

merge_open() {
  local number title head checks failed open
  open="$(release_prs open)"
  IFS=$'\t' read -r number _ title <<<"$open"
  [ -n "${number:-}" ] || { echo "no release PR is open"; return; }
  [[ "$title" =~ $TITLE ]] || { echo "PR $number is no release: $title" >&2; exit 1; }
  head="$(gh pr view "$number" --repo "$GITHUB_REPOSITORY" --json headRefOid --jq .headRefOid)"
  echo "waiting for the checks of PR $number ($title) at $head"
  while :; do
    # The pause comes first: checks take a moment to appear after a push.
    sleep "$POLL_SECONDS"
    checks="$(awaited_checks "$head")"
    failed="$(awk -F'\t' '$2 == "completed" && $3 !~ /^(success|skipped|neutral)$/' <<<"$checks")"
    [ -z "$failed" ] || { printf 'not merged, failed checks:\n%s\n' "$failed" >&2; exit 1; }
    if [ -n "$checks" ] && ! awk -F'\t' '$2 != "completed" { open = 1 } END { exit !open }' <<<"$checks"; then
      break
    fi
  done
  # Only the commit whose checks passed: a PR that moved on is left to the run of that push.
  gh pr merge "$number" --repo "$GITHUB_REPOSITORY" --squash --match-head-commit "$head"
  echo "merged PR $number"
}

case "${1:-}" in
  tag) tag_merged ;;
  merge) merge_open ;;
  *) echo "usage: $0 tag|merge" >&2; exit 2 ;;
esac
