#!/usr/bin/env bash
# Verify that every upstream path touched by this branch is registered.
#
# The branch may add anything under venuos/, plus the entries listed in
# venuos/upstream-touched.txt (policy: venuos/DEVELOPMENT.md). Anything else
# fails, so stray edits to the imported tree are caught before a rebase or a
# review.
#
# Usage:
#   venuos/scripts/check-seams.sh                # compare against the upstream base
#   venuos/scripts/check-seams.sh --base <ref>   # compare against an explicit ref
#   venuos/scripts/check-seams.sh --list         # print the current diff and exit
#
# Base resolution:
#   1. --base <ref>
#   2. `git merge-base HEAD upstream/dev` when an `upstream` remote is fetched
#   3. the local fork-import commit, i.e. the root commit of this history; the
#      upstream SHA recorded in venuos/upstream-base.txt is printed for context
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
allowlist="$repo_root/venuos/upstream-touched.txt"
base_file="$repo_root/venuos/upstream-base.txt"

base=""
list_only=0

while [ $# -gt 0 ]; do
    case "$1" in
    --base) base=$2; shift 2 ;;
    --list) list_only=1; shift ;;
    -h | --help) sed -n '2,20p' "$0"; exit 0 ;;
    *) echo "check-seams: unknown option: $1" >&2; exit 2 ;;
    esac
done

cd "$repo_root"

recorded_upstream=$(grep -vE '^[[:space:]]*(#|$)' "$base_file" | head -n 1)

if [ -z "$base" ]; then
    if git rev-parse --verify --quiet upstream/dev >/dev/null; then
        base=$(git merge-base HEAD upstream/dev)
        echo "[check-seams] base: upstream/dev merge-base $base"
    else
        base=$(git rev-list --max-parents=0 HEAD | tail -n 1)
        [ -n "$base" ] || { echo "check-seams: cannot find the fork-import commit" >&2; exit 2; }
        echo "[check-seams] base: fork-import commit $base"
        if [ -n "$recorded_upstream" ]; then
            echo "[check-seams]       (imported from tgoskits $recorded_upstream)"
        fi
    fi
else
    echo "[check-seams] base: $base"
fi

git rev-parse --verify --quiet "$base^{commit}" >/dev/null ||
    { echo "check-seams: base '$base' is not a commit in this repository" >&2; exit 2; }

# Everything outside venuos/ that differs from the base, including uncommitted
# edits and untracked files: "STATUS<TAB>PATH[<TAB>PATH]".
changed=$(
    {
        git diff --name-status "$base" -- . ':!venuos'
        git ls-files --others --exclude-standard -- . ':!venuos' | sed 's/^/A\t/'
    } | sort -u
)

if [ "$list_only" = 1 ]; then
    printf '%s\n' "$changed"
    exit 0
fi

[ -n "$changed" ] || { echo "[check-seams] no upstream paths differ from the base"; exit 0; }

declare -A used=()
exact=()
prefix=()
while IFS= read -r line; do
    line=${line%$'\r'}
    case "$line" in '' | '#'*) continue ;; esac
    case "$line" in
    */) prefix+=("$line"); used["$line"]=0 ;;
    *) exact+=("$line"); used["$line"]=0 ;;
    esac
done <"$allowlist"

is_registered() {
    local path=$1 entry
    for entry in "${exact[@]+"${exact[@]}"}"; do
        if [ "$entry" = "$path" ]; then
            used["$entry"]=1
            return 0
        fi
    done
    for entry in "${prefix[@]+"${prefix[@]}"}"; do
        case "$path" in
        "$entry"*)
            used["$entry"]=1
            return 0
            ;;
        esac
    done
    return 1
}

unregistered=()
while IFS=$'\t' read -r status path extra; do
    [ -n "${path:-}" ] || continue
    is_registered "$path" || unregistered+=("$status $path")
    # Rename/copy entries carry a second path; both sides must be registered.
    if [ -n "${extra:-}" ] && ! is_registered "$extra"; then
        unregistered+=("$status $extra")
    fi
done <<<"$changed"

if [ "${#unregistered[@]}" -gt 0 ]; then
    echo "[check-seams] FAIL: unregistered changes outside venuos/" >&2
    printf '  %s\n' "${unregistered[@]}" >&2
    echo "[check-seams] register them in venuos/upstream-touched.txt and venuos/UPSTREAM.md," >&2
    echo "[check-seams] or move the work under venuos/ (see venuos/DEVELOPMENT.md)." >&2
    exit 1
fi

stale=()
for entry in "${!used[@]}"; do
    [ "${used[$entry]}" = 1 ] || stale+=("$entry")
done

if [ "${#stale[@]}" -gt 0 ]; then
    echo "[check-seams] note: registered but currently unchanged (drop when no longer needed):" >&2
    printf '  %s\n' $(printf '%s\n' "${stale[@]}" | sort) >&2
fi

printf '%s\n' "$changed"
echo "[check-seams] ok: every upstream path is registered"
