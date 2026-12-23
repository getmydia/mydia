#!/usr/bin/env python3
"""Fail when a crate has more, or fewer, oversized functions than its budget.

Usage: scripts/check_rust_size_budget.py [--update] [repo_root]

clippy refuses a function of more than 100 lines or 7 arguments unless it
carries `#[expect(clippy::too_many_lines, ...)]` or
`#[expect(clippy::too_many_arguments, ...)]`. rust-size-budget.toml records how
many of each a crate has, and the counts only go down:

- more than the budget: split the function, or raise the number by hand, which
  shows the exception in the diff;
- fewer: run with --update, which lowers numbers and never raises one.

Only production code counts: not tests/, benches/ and examples/, nor items under
`#[cfg(test)]`. An exception there that is not on a function of its own (an inner
`#![allow(...)]`, or an attribute on a module or an impl) is refused, because it
hides how many functions it covers.
"""
import collections
import pathlib
import re
import subprocess
import sys
import tomllib

sys.dont_write_bytecode = True  # no __pycache__ in scripts/
from check_rust_dead_pub import TOKEN, blank, strip_comments

BUDGET = "rust-size-budget.toml"
LINTS = ("too_many_lines", "too_many_arguments")
HEADER = """\
# Functions over clippy's size limits (100 lines, 7 arguments), per crate, tests
# excluded. The numbers only go down: scripts/check_rust_size_budget.py fails on
# a crate with more, and on one with fewer until `--update` lowers its number.
"""
NOT_PRODUCTION = {"tests", "benches", "examples"}
GENERATED = {"frb_generated.rs"}
CFG_TEST = re.compile(r"#\[cfg\(test\)\]")
BRACKET = re.compile(r"[\[\]]")
BRACE = re.compile(r"[{}]")
ATTRIBUTE = re.compile(r"#(!?)\[")
NEXT_ATTRIBUTE = re.compile(r"\s*#(?=\[)")
FUNCTION = re.compile(
    r"\s*(?:pub\b\s*(?:\([^)]*\)\s*)?)?(?:(?:default|const|async|unsafe|extern)\s+)*fn\b"
)
LINT = re.compile(rf"\bclippy::({'|'.join(LINTS)})\b")


def closing(pattern, text, start):
    """The offset after the bracket that closes the one at `start`."""
    depth = 0
    for m in pattern.finditer(text, start):
        depth += 1 if m[0] in "[{" else -1
        if depth == 0:
            return m.end()
    return len(text)


def after_attributes(code, pos):
    """The offset of the item whose attributes continue at `pos`."""
    while m := NEXT_ATTRIBUTE.match(code, pos):
        pos = closing(BRACKET, code, m.end())
    return pos


def production(text):
    """`text` with comments, literals and `#[cfg(test)]` items blanked."""
    code = TOKEN.sub(lambda m: blank(m[0]), strip_comments(text))
    pos = 0
    while m := CFG_TEST.search(code, pos):
        pos = after_attributes(code, m.end())
        body = re.compile(r"[{;]").search(code, pos)
        if body is None:
            break
        pos = body.end() if body[0] == ";" else closing(BRACE, code, body.start())
        code = code[: m.start()] + blank(code[m.start() : pos]) + code[pos:]
    return code


def crate_of(root, path):
    parents = pathlib.PurePosixPath(path).parents
    return next((str(p) for p in parents if (root / p / "Cargo.toml").is_file()), ".")


def count(root):
    """`({lint: {crate: functions}}, [errors])`."""
    files = subprocess.run(
        ["git", "-C", root, "ls-files", "-z", "--cached", "--others", "--exclude-standard", "*.rs"],
        check=True, capture_output=True, text=True,
    ).stdout.split("\0")
    counts, errors = {lint: collections.Counter() for lint in LINTS}, []
    for path in sorted(set(filter(None, files))):
        parts = path.split("/")
        if NOT_PRODUCTION & set(parts[:-1]) or parts[-1] in GENERATED:
            continue
        if not (root / path).is_file():
            continue  # deleted, not yet staged
        text = (root / path).read_text()
        if not LINT.search(text):
            continue
        code = production(text)
        crate = crate_of(root, path)
        for m in ATTRIBUTE.finditer(code):
            end = closing(BRACKET, code, m.end() - 1)
            for lint in LINT.findall(code[m.start() : end]):
                if not m[1] and FUNCTION.match(code, after_attributes(code, end)):
                    counts[lint][crate] += 1
                else:
                    line = code.count("\n", 0, m.start()) + 1
                    errors.append(f"{path}:{line}: this exception from {lint} covers any number "
                                  "of functions; put an #[expect] on each instead")
    return counts, errors


def write(path, budget):
    out = HEADER
    for lint in LINTS:
        out += f"\n[{lint}]\n"
        out += "".join(f'"{c}" = {n}\n' for c, n in sorted(budget[lint].items()) if n)
    path.write_text(out)


def main():
    args = sys.argv[1:]
    update = "--update" in args
    args = [a for a in args if a != "--update"]
    root = pathlib.Path(args[0] if args else ".").resolve()
    recorded = tomllib.loads((root / BUDGET).read_text())
    budget = {lint: dict(recorded.pop(lint, {})) for lint in LINTS}
    counts, errors = count(root)
    errors += [f"{BUDGET}: unknown table [{table}]" for table in recorded]

    lowered = False
    for lint in LINTS:
        for crate in sorted(budget[lint].keys() | counts[lint].keys()):
            have, allowed = counts[lint][crate], budget[lint].get(crate, 0)
            if have > allowed:
                errors.append(f"{crate}: {lint} on {have} function(s), budget {allowed}; "
                              f"split the new one, or raise the number in {BUDGET}")
            elif have < allowed and update:
                budget[lint][crate], lowered = have, True
            elif have < allowed:
                errors.append(f"{crate}: {lint} on {have} function(s), budget still {allowed}; "
                              "run scripts/check_rust_size_budget.py --update")
    if lowered:
        write(root / BUDGET, budget)

    for e in errors:
        print(e)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
