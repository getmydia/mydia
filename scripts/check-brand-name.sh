#!/usr/bin/env bash
#
# Fail when the product name is written in lowercase in English prose.
#
# The rule (design/brand/README.md, "Name"): in text the name is "Mydia".
# Lowercase `mydia` belongs to the drawn wordmark and to identifiers: domains,
# packages, image names, database users, compose services, CLI commands, code.
#
# Usage: scripts/check-brand-name.sh [file...]
# With no arguments it scans the English user-facing text: the gettext
# template's msgids, the player's English ARB values, the site's pages and
# content, the docs and the README.
#
# What is not prose, and is skipped:
#   - fenced code blocks, and an .astro file's frontmatter, <script> and <style>
#   - inline code spans, URLs, and HTML attribute values other than alt/title
#   - `mydia` joined to a neighbour by . / - _ @ : = or a digit (mydia.dev,
#     getmydia/mydia, mydia-cli, mydia_web), and a `mydia:` YAML key
#   - gettext msgstr lines (translations) and ARB "@key" metadata
#   - any line carrying the marker `brand-check: ignore`
set -euo pipefail
export LC_ALL=C.UTF-8

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [[ $# -eq 0 ]]; then
  cd "$root"
  mapfile -t files < <(
    {
      echo priv/gettext/default.pot
      echo player/lib/l10n/app_en.arb
      echo README.md
      git ls-files -- 'site/src/*.astro' 'site/src/*.md' 'site/src/*.mdx' 'docs/*.md'
    } | sort -u
  )
else
  files=("$@")
fi

status=0
awk '
  # The run of fence characters a line starts with: sets fence_char and
  # fence_len, and returns what follows the run.
  function fence_run(line,    s) {
    s = line
    sub(/^[[:space:]]*/, "", s)
    fence_char = substr(s, 1, 1)
    fence_len = 0
    while (substr(s, fence_len + 1, 1) == fence_char) fence_len++
    return substr(s, fence_len + 1)
  }

  FNR == 1 {
    n = split(FILENAME, parts, ".")
    ext = parts[n]
    in_fence = 0; in_front = 0; in_block = 0; in_msgid = 0; depth = 0
  }

  # Fenced code blocks in Markdown and Astro. A fence closes only on a run of
  # the same character at least as long as the one that opened it, with
  # nothing after it, so a ``` example inside a ```` block stays inside.
  /^[[:space:]]*(```|~~~)/ {
    after = fence_run($0)
    if (!in_fence) { in_fence = 1; open_char = fence_char; open_len = fence_len; next }
    if (fence_char == open_char && fence_len >= open_len && after ~ /^[[:space:]]*$/) in_fence = 0
    next
  }
  in_fence { next }

  # Astro frontmatter, and <script>/<style> blocks.
  ext == "astro" && FNR == 1 && /^---[[:space:]]*$/ { in_front = 1; next }
  in_front { if (/^---[[:space:]]*$/) in_front = 0; next }
  ext == "astro" && /<(script|style)[ >]/ { in_block = 1 }
  in_block { if (/<\/(script|style)>/) in_block = 0; next }

  {
    text = $0
    if (ext == "pot" || ext == "po") {
      # Only msgid and msgid_plural carry the English source text; msgstr is
      # a translation.
      if (text ~ /^msgid(_plural)? /) { in_msgid = 1 }
      else if (text !~ /^[[:space:]]*"/) { in_msgid = 0 }
      if (!in_msgid) next
    } else if (ext == "arb") {
      # Only top-level "key": "value" messages, never "@key" metadata,
      # whether the metadata object sits on one line or spans several. Track
      # the brace depth with string contents removed.
      level = depth
      bare = text
      gsub(/"([^"\\]|\\.)*"/, "\"\"", bare)
      depth += gsub(/\{/, "{", bare) - gsub(/\}/, "}", bare)
      if (level != 1) next
      if (text !~ /^[[:space:]]*"[^@"][^"]*"[[:space:]]*:[[:space:]]*"/) next
      sub(/^[[:space:]]*"[^"]*"[[:space:]]*:/, "", text)
    }

    # Only after the msgid and brace-depth state above is updated, so an
    # ignored line never desynchronises the lines after it.
    if ($0 ~ /brand-check: ignore/) next

    # A YAML or compose key.
    if (text ~ /^[[:space:]]*mydia:/) next

    gsub(/`[^`]*`/, "", text)                                # inline code
    gsub(/[A-Za-z][A-Za-z0-9+.-]*:\/\/[^[:space:]]*/, "", text)  # URLs
    # Attribute values, except the human-readable alt and title. Plain POSIX
    # awk, no gensub: CI runs mawk and macOS runs BSD awk.
    rest = text; text = ""
    while (match(rest, /[A-Za-z:-]+=("[^"]*"|\047[^\047]*\047)/)) {
      attr = substr(rest, RSTART, RLENGTH)
      name = substr(attr, 1, index(attr, "=") - 1)
      kept = (name == "alt" || name == "title") ? substr(attr, length(name) + 2) : ""
      text = text substr(rest, 1, RSTART - 1) " " kept " "
      rest = substr(rest, RSTART + RLENGTH)
    }
    text = text rest

    # A standalone lowercase "mydia": not joined to an identifier neighbour.
    # A trailing "." counts as a joint only when a word character follows it,
    # so "Install mydia." is prose and "mydia.dev" is a domain.
    probe = " " text " "
    while (match(probe, /mydia/)) {
      before = substr(probe, RSTART - 1, 1)
      after = substr(probe, RSTART + RLENGTH, 1)
      after2 = substr(probe, RSTART + RLENGTH + 1, 1)
      joined = before ~ /[A-Za-z0-9._\/@:=-]/ ||
               after ~ /[A-Za-z0-9_\/@:=-]/ ||
               (after == "." && after2 ~ /[A-Za-z0-9]/)
      if (!joined) {
        printf "%s:%d: lowercase \"mydia\" in prose (write \"Mydia\")\n", FILENAME, FNR
        found = 1
        break
      }
      probe = substr(probe, RSTART + RLENGTH)
    }
  }

  END { exit found ? 1 : 0 }
' "${files[@]}" || status=$?

if [[ $status -ne 0 ]]; then
  echo >&2
  echo "The name is \"Mydia\" in text; lowercase is for the wordmark and identifiers." >&2
  echo "Put an identifier in backticks, or mark a real exception with brand-check: ignore." >&2
  echo "See design/brand/README.md, \"Name\"." >&2
fi
exit "$status"
