---
name: lific-next-board
description: Pick the next workable priority item from the lific board (NEXT project by default) and carry it through investigation, implementation, verification, commit, and tracker closure. Use when the user asks to work the next lific item, the next priority from the board, "what's next on NEXT", or to pick up an issue from the lific tracker.
argument-hint: "[PROJECT] [ISSUE-ID]"
---

# Work the next lific board item

Run one board item end to end: fetch the briefing, choose the next workable
priority item, claim it, do the change with proof, commit, and close it.

The helper script calls any lific MCP tool:

```bash
LIFIC=".commandcode/skills/lific-next-board/scripts/lific_mcp.py"
python3 "$LIFIC" <tool> '<json-arguments>'
```

It resolves credentials from `LIFIC_TOKEN`, `LIFIC_MCP_TOKEN`,
`LIFIC_AUTHORIZATION`, or `mcpServers.lific` / `mcpServers.board` in
`~/.claude.json`. Never print or commit the token. If credentials are missing,
stop and tell the user what to configure.

## 1. Open with the briefing

Always call `get_briefing` first, with the default project `NEXT` unless the
user named another project (for example the first positional argument):

```bash
python3 "$LIFIC" get_briefing '{"project":"NEXT","since":"last"}'
```

Read the project conventions in the briefing and follow them. Use the returned
project identifier (for example `NEXT`) for the rest of the run.

## 2. Choose the item

If the user gave an issue identifier, use it directly.

Otherwise list workable issues ordered by priority, and read the briefing's
ordered list:

```bash
python3 "$LIFIC" list_issues '{"project":"NEXT","workable":true,"order_by":"priority","limit":100}'
```

Pick the first item that:

- follows the briefing's order (todo before backlog within a priority; high to
  low priority),
- is not assigned to another person (`["human"]` or a username) and is not
  claimed or actively owned by another worker,
- is not blocked on something only a person can do (credential, purchase,
  visual check, decision).

If an item is already `active` and held by this account, continue it instead
of taking a new one. If nothing is workable, say so and stop; do not invent
work.

Read the full issue and its comments before claiming it:

```bash
python3 "$LIFIC" get_issue '{"identifiers":["NEXT-5"]}'
python3 "$LIFIC" list_comments '{"identifier":"NEXT-5","order":"asc"}'
```

Note the `Done when`, `Proof`, module, any linked plan step, and any earlier
"partly done" comments. Search existing issues before filing follow-ups.

## 3. Claim and start

Set the issue active and claim it to avoid duplicate work:

```bash
python3 "$LIFIC" update_issue '{"identifier":"NEXT-5","status":"active","claim":true,"claim_minutes":120}'
```

Tell the user concisely which issue you are taking and what its completion
proof is. If the claim is near expiry and the work continues, claim again.

## 4. Do the change

- Read the repository `AGENTS.md` and the owning crate's `AGENTS.md` before
  editing.
- Investigate the actual code and call sites. For parity work, compare against
  the Elixir reference implementation when available.
- Keep the change scoped to the issue's `Done when` and `Proof`. Do not silently
  expand scope; file unrelated findings as new issues with `create_issue` (one
  issue, one change, in the owning module).
- Add or update tests that directly prove the issue's `Proof`.
- Remove stale `SIMPLIFIED` markers and update the slice `AGENTS.md` /
  `PARITY.toml` notes when this issue closes a declared gap.
- Follow the repo's code style and existing patterns; no unrequested comments.

## 5. Verify

Run the checks appropriate to the change, and fix every failure before closing:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run -p <affected-crates>
cargo run -p mydia-parity -- check
```

Run the focused new tests first, then the affected crate suites (or the
workspace suite for broad changes). For SPA changes, also run the checks from
root `AGENTS.md` (`pnpm -C web test`, `pnpm -C web build`, and `gen:api` when
the OpenAPI schema changed). Record exactly which checks ran and passed.

## 6. Commit

Commit only the files for this issue, using Conventional Commits and the
co-author trailer required by the active runtime:

```bash
git status --short
git diff --stat
git add <changed files>
git commit -F - <<'EOF'
feat(scope): summary of the change

Co-authored-by: <agent trailer required by the runtime>
EOF
```

Do not push, open a PR, or merge unless the user asks.

## 7. Close the issue

Close only when the change is committed and the proof holds. Pass the commit
hash, what changed, what was actually checked, and anything deliberately left
out in the evidence field:

```bash
python3 "$LIFIC" update_issue - <<'EOF'
{
  "identifier": "NEXT-5",
  "status": "done",
  "claim": false,
  "evidence": "Done in <sha>. Checked: <commands and counts>. Left out: <anything>."
}
EOF
```

If the work is blocked or unfinished, do not mark it done. Add a comment with
findings and what is left, then move it back to `todo` (releasing the claim):

```bash
python3 "$LIFIC" add_comment '{"identifier":"NEXT-5","content":"Blocked on ..."}'
python3 "$LIFIC" update_issue '{"identifier":"NEXT-5","status":"todo","claim":false}'
```

Finally, report to the user: the issue link, commit hash/branch, what changed,
which checks passed, and any follow-ups. Mention that nothing was pushed or
merged unless that was requested.

## Worked example (this repo)

A typical run on this board:

1. `get_briefing` shows `NEXT-5` as the first workable todo / high item, with a
   comment saying the parser half landed in `0f6c107`.
2. `get_issue` shows `Done when` asks for `ApiItem` to expose original and
   alternative titles and `ReleaseIdentityTarget::from_item` to include them.
3. Claim `NEXT-5` as active.
4. Patch the library `ApiItem` and indexers `release_identity`, add focused
   tests for original-title-only and alternative-title-only matches, update the
   indexers `AGENTS.md` and `PARITY.toml` notes, then run clippy, fmt, the
   indexers and library suites, and `parity check`.
5. Commit with `feat(indexers): ...`, then close `NEXT-5` with the commit hash
   and verification evidence.
