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

# The pulls API, not `gh pr list --label`: that asks the search index, which does not know a PR that
# release-please labelled a second ago.
release_prs() { # open|merged -> number<TAB>merge commit<TAB>title, of this repository's own release PRs
  local state=open
  [ "$1" = open ] || state=closed
  gh api "repos/$GITHUB_REPOSITORY/pulls?state=$state&base=main&sort=updated&direction=desc&per_page=50" |
    jq -r --arg which "$1" --arg label "$PENDING" --arg repository "$GITHUB_REPOSITORY" '
      .[]
      | select(.head.repo.full_name == $repository)
      | select(any(.labels[]; .name == $label))
      | select($which == "open" or .merged_at != null)
      | [.number, (if .merged_at then .merge_commit_sha else "-" end), .title]
      | @tsv'
}

workflows_at() { # commit or branch -> the id of its workflow files
  gh api "repos/$GITHUB_REPOSITORY/contents/.github?ref=$1" --jq '.[] | select(.name == "workflows") | .sha'
}

# GitHub refuses a tag (403) at a commit with other workflow files than `main`, unless the token may write workflows.
# A workflow change merged right behind a release would so hold this release, and every one after it.
taggable() { # release commit -> itself, or the first commit after it that has the workflow files of `main`
  local wanted later candidate workflows
  wanted="$(workflows_at main)" || return 1
  later="$(gh api "repos/$GITHUB_REPOSITORY/compare/$1...main" --jq '.commits[].sha')" || return 1
  for candidate in "$1" $later; do
    workflows="$(workflows_at "$candidate")" || return 1
    [ "$workflows" != "$wanted" ] || { echo "$candidate"; return; }
  done
  echo "no commit since $1 has the workflow files of main" >&2
  return 1
}

tag_merged() {
  local number commit title tag merged tagged
  merged="$(release_prs merged)"
  while IFS=$'\t' read -r number commit title; do
    [ -n "$number" ] || continue
    [[ "$title" =~ $TITLE ]] || { echo "PR $number is no release: $title" >&2; exit 1; }
    tag="studio-worker-v${BASH_REMATCH[1]}"
    if gh api "repos/$GITHUB_REPOSITORY/git/ref/tags/$tag" >/dev/null 2>&1; then
      echo "$tag exists already"
    else
      tagged="$(taggable "$commit")"
      [ "$tagged" = "$commit" ] || echo "main has other workflow files than $commit, the merge of PR $number"
      gh api "repos/$GITHUB_REPOSITORY/git/refs" -f "ref=refs/tags/$tag" -f "sha=$tagged" >/dev/null
      echo "tagged $tag at $tagged"
    fi
    gh api -X DELETE "repos/$GITHUB_REPOSITORY/issues/$number/labels/${PENDING// /%20}" >/dev/null
    gh api "repos/$GITHUB_REPOSITORY/issues/$number/labels" -f "labels[]=$TAGGED" >/dev/null
  done <<<"$merged"
}

checks_of() { # commit -> name<TAB>status<TAB>conclusion
  GH_TOKEN="${CHECKS_TOKEN:-$GH_TOKEN}" gh api --paginate \
    "repos/$GITHUB_REPOSITORY/commits/$1/check-runs?per_page=100" \
    --jq '.check_runs[] | [.name, .status, .conclusion // "-"] | @tsv'
}

# A check judges the merge with `main` as it was. release-please leaves the PR alone when `main` gained nothing for the
# changelog, so what mended a check there would never reach it.
catch_up() { # number, commit -> the PR's new commit; fails when the PR has all of `main` already
  local behind head
  behind="$(gh api "repos/$GITHUB_REPOSITORY/compare/main...$2" --jq .behind_by)" || return 1
  [ "$behind" -gt 0 ] || return 1
  gh api -X PUT "repos/$GITHUB_REPOSITORY/pulls/$1/update-branch" -f "expected_head_sha=$2" >/dev/null || return 1
  for _ in 1 2 3 4 5; do
    sleep "$POLL_SECONDS"
    head="$(head_of "$1")" || continue
    [ "$head" = "$2" ] || { echo "$head"; return; }
  done
  return 1
}

head_of() { gh pr view "$1" --repo "$GITHUB_REPOSITORY" --json headRefOid --jq .headRefOid; }

merge_open() {
  local number title head checks failed open newer
  open="$(release_prs open)"
  IFS=$'\t' read -r number _ title <<<"$open"
  [ -n "${number:-}" ] || { echo "no release PR is open"; return; }
  [[ "$title" =~ $TITLE ]] || { echo "PR $number is no release: $title" >&2; exit 1; }
  head="$(head_of "$number")"
  echo "waiting for the checks of PR $number ($title) at $head"
  while :; do
    # The pause comes first: checks take a moment to appear after a push.
    sleep "$POLL_SECONDS"
    checks="$(checks_of "$head")" || { echo "GitHub did not list the checks; asking again" >&2; continue; }
    failed="$(awk -F'\t' '$2 == "completed" && $3 !~ /^(success|skipped|neutral)$/' <<<"$checks")"
    if [ -n "$failed" ]; then
      printf 'failed checks:\n%s\n' "$failed" >&2
      newer="$(catch_up "$number" "$head")" || { echo 'not merged' >&2; exit 1; }
      head="$newer"
      echo "main moved on since: waiting for the checks at $head"
      continue
    fi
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
