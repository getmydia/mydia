#!/usr/bin/env bash
#
# Reject commits that stage planning docs.
#
# Specs, plans, brainstorms and research notes live in Linear (team MYD), not
# in the repo. design/ held them until they moved there, and anything under
# docs/ is published to docs.mydia.dev. mkdocs.yml exclude_docs is the
# matching backstop for local builds.
set -euo pipefail

repo_root="$(git rev-parse --show-toplevel 2>/dev/null)" || {
  echo "error: not inside a git repository" >&2
  exit 1
}

# Keep in sync with mkdocs.yml exclude_docs. design/brand/ is exempt: it holds
# the logo sources and rendered assets, not planning docs.
pattern='^(docs/(superpowers|plans|brainstorms|solutions|research)/|design/)'

offending="$(
  git -C "$repo_root" diff --cached --name-only --diff-filter=ACMR \
    | grep -E "$pattern" | grep -Ev '^design/brand/' || true
)"

if [ -z "$offending" ]; then
  exit 0
fi

echo "error: planning docs must not be committed." >&2
echo "       Specs and plans live in Linear (team MYD), attached to the feature's" >&2
echo "       issue. See \"Specs and plans\" in AGENTS.md." >&2
echo >&2
echo "$offending" | sed 's/^/  /' >&2
exit 1
