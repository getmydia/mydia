#!/usr/bin/env bash
# SessionEnd hook (.claude/settings.json): when a Claude session in a
# .claude/worktrees/ checkout ends, stop the processes its `devenv up` started
# (Postgres, mydia serve, Vite), so agent worktrees do not leave servers
# running. The main checkout is left alone: a session ending there says nothing
# about whether you are done with it.
#
# SessionEnd hooks get a short timeout and `devenv processes down` evaluates the
# environment first, so it is detached rather than awaited. Never fails.
set -u

input="$(cat)"
cwd="$(jq -r '.cwd // empty' <<<"$input" 2>/dev/null)"
reason="$(jq -r '.reason // empty' <<<"$input" 2>/dev/null)"

# /clear ends the session but the work carries on in the same worktree.
[ "$reason" = "clear" ] && exit 0
[ -n "$cwd" ] && [ -d "$cwd" ] || exit 0

root="$(git -C "$cwd" rev-parse --show-toplevel 2>/dev/null)" || exit 0
case "$root" in
  */.claude/worktrees/*) ;;
  *) exit 0 ;;
esac
[ -d "$root/.devenv" ] || exit 0

cd "$root" && setsid -f devenv processes down >/dev/null 2>&1 </dev/null
exit 0
