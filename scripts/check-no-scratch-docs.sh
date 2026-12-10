#!/usr/bin/env bash
#
# Reject commits that stage planning docs.
#
# Specs, plans, brainstorms and research notes live on Board (board.mydia.dev,
# project MYD), not in the repo. design/ held them until they moved out, and
# anything under docs/ is published to docs.mydia.dev. mkdocs.yml exclude_docs
# is the matching backstop for local builds.
set -euo pipefail

repo_root="$(git rev-parse --show-toplevel 2>/dev/null)" || {
  echo "error: not inside a git repository" >&2
  exit 1
}

# Keep in sync with mkdocs.yml exclude_docs.
pattern='^(docs/(superpowers|plans|brainstorms|solutions|research)/|design/)'
# The one exception: design/brand/ holds the logo files and the brand
# guideline, which ship with the code that uses them.
allowed='^design/brand/'

offending="$(
  git -C "$repo_root" diff --cached --name-only --diff-filter=ACMR \
    | grep -E "$pattern" | grep -Ev "$allowed" || true
)"

if [ -z "$offending" ]; then
  exit 0
fi

echo "error: planning docs must not be committed." >&2
echo "       Specs and plans live on Board (board.mydia.dev, project MYD), linked" >&2
echo "       from the feature's issue. See \"Specs and plans\" in AGENTS.md." >&2
echo >&2
echo "$offending" | sed 's/^/  /' >&2
exit 1
