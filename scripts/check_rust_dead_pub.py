#!/usr/bin/env python3
"""Fail on a `pub` item in the server's crates that no Rust code names.

Usage: scripts/check_rust_dead_pub.py [repo_root]

rustc reports unused private items but takes every `pub` one for API. Nothing
outside this repository uses the server's crates, so an item whose name appears
only at its definition is dead. Delete it, or keep it with a comment above it:

    // unused-pub: <reason>

The check compares names, not paths: a dead item that shares its name with
anything else goes unnoticed. Comments and plain `pub use` re-exports are not
uses; tests and string literals (`#[serde(default = "name")]`) are. The crates
under crates/shared/ are API for the player and the plugins and are skipped.
"""
import collections
import pathlib
import re
import subprocess
import sys

# String and char literals come first, so that a `//` inside one is not a
# comment. Block comments nest, so only their start is matched here.
TOKEN = re.compile(
    r'(?P<raw>\bb?c?r(?P<h>#*)".*?"(?P=h))'
    r'|(?P<str>"(?:\\.|[^"\\])*")'
    r"|(?P<chr>'(?:\\[^\n]*?|[^\\'\n])')"
    r"|(?P<line>//[^\n]*)"
    r"|(?P<block>/\*)",
    re.S,
)
BLOCK_EDGE = re.compile(r"/\*|\*/")
WORD = re.compile(r"\w+")
REEXPORT = re.compile(r"\bpub use [^;]*;")
RENAMED = re.compile(r"\w+ as \w+")
ITEM = re.compile(
    r"^[ \t]*pub (?:(?:async|const|unsafe|extern \"\w+\") )*"
    r"(fn|struct|enum|union|trait|const|static|type) (?:mut )?(\w+)",
    re.M,
)
EXCUSE = re.compile(r"^\s*// unused-pub:(.*)$")
ATTACHED = re.compile(r"^\s*(//|#\[)")


def blank(text):
    return re.sub(r"[^\n]", " ", text)


def strip_comments(text):
    """`text` with comments blanked, keeping every offset."""
    out, pos = [], 0
    while m := TOKEN.search(text, pos):
        out.append(text[pos : m.start()])
        end = m.end()
        if m["block"]:
            depth = 1
            while depth and (edge := BLOCK_EDGE.search(text, end)):
                depth += 1 if edge[0] == "/*" else -1
                end = edge.end()
            if depth:
                end = len(text)
        comment = m["line"] or m["block"]
        out.append(blank(text[m.start() : end]) if comment else text[m.start() : end])
        pos = end
    out.append(text[pos:])
    return "".join(out)


def excuse_above(lines, line):
    """The `unused-pub` reason in the comments and attributes above `line`."""
    i = line - 2
    while i >= 0:
        if lines[i].strip() == ")]":  # a wrapped attribute: go to its first line
            while i > 0 and not lines[i].lstrip().startswith("#["):
                i -= 1
        if not ATTACHED.match(lines[i]):
            break
        if m := EXCUSE.match(lines[i]):
            return m[1].strip()
        i -= 1
    return None


def main():
    root = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else ".").resolve()
    files = subprocess.run(
        ["git", "-C", root, "ls-files", "-z", "--cached", "--others", "--exclude-standard", "*.rs"],
        check=True, capture_output=True, text=True,
    ).stdout.split("\0")

    uses, items = collections.Counter(), []
    for path in sorted(set(filter(None, files))):
        if not (root / path).is_file():
            continue  # deleted, not yet staged
        text = (root / path).read_text()
        code = strip_comments(text)
        uses.update(WORD.findall(REEXPORT.sub(lambda m: " ".join(RENAMED.findall(m[0])), code)))
        parts = path.split("/")
        if parts[0] != "crates" or parts[1] == "shared" or "src" not in parts:
            continue
        lines = text.split("\n")
        for m in ITEM.finditer(code):
            line = code.count("\n", 0, m.start(2)) + 1
            items.append((path, line, m[1], m[2], excuse_above(lines, line)))

    errors = []
    for path, line, kind, name, excuse in items:
        where = f"{path}:{line}: {kind} `{name}`"
        if uses[name] > 1:
            if excuse is not None:
                errors.append(f"{where} is used; remove its `unused-pub` comment")
        elif excuse is None:
            errors.append(f"{where} is used nowhere")
        elif not excuse:
            errors.append(f"{where}: `unused-pub` needs a reason")

    for e in errors:
        print(e)
    if errors:
        print(f"\n{len(errors)} problem(s). Delete the item, or put `// unused-pub: <reason>` above it.")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
