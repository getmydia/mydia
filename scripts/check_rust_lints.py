#!/usr/bin/env python3
"""Fail when a first-party crate's lint table drifts from rust-lints.toml.

Usage: scripts/check_rust_lints.py [repo_root]
"""
import pathlib
import sys
import tomllib

# .devenv and .direnv hold the dev shell's profile, a symlink into the Nix store
# whose rust-src vendors third-party crates that carry their own clippy.toml.
SKIP_DIRS = {"target", ".git", "node_modules", "build", ".dart_tool", ".claude", "deps", "_build", ".devenv", ".direnv"}

# Lint roots: (manifest, table) where table is "lints" or "workspace.lints".
WORKSPACE = "Cargo.toml"
GLOBS = ["crates/shared/*/Cargo.toml", "player/rust/*/Cargo.toml", "plugins/*/Cargo.toml", "plugins-extra/*/Cargo.toml"]


def walk(root):
    stack = [root]
    while stack:
        d = stack.pop()
        for p in d.iterdir():
            if p.is_dir():
                if p.name not in SKIP_DIRS:
                    stack.append(p)
            else:
                yield p


def load(path):
    with open(path, "rb") as f:
        return tomllib.load(f)


def check_table(rel, table, canonical, errors):
    for tool, entries in canonical.items():
        have = table.get(tool, {})
        for name, want in entries.items():
            if name not in have:
                errors.append(f"{rel}: missing {tool}.{name}")
            elif have[name] != want:
                errors.append(f"{rel}: {tool}.{name} is {have[name]!r}, canonical is {want!r}")


def main():
    root = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else ".").resolve()
    canonical = load(root / "rust-lints.toml")["lints"]
    errors = []

    ws = load(root / WORKSPACE)
    check_table(WORKSPACE, ws.get("workspace", {}).get("lints", {}), canonical, errors)
    for name in ws.get("workspace", {}).get("members", []):
        member = root / name / "Cargo.toml"
        rel = member.relative_to(root).as_posix()
        # Copied from master with tables of their own; GLOBS covers those.
        if name.startswith("crates/shared/") and "workspace" not in load(member).get("lints", {}):
            continue
        if load(member).get("lints") != {"workspace": True}:
            errors.append(f"{rel}: needs `[lints]` with only `workspace = true`")

    for pattern in GLOBS:
        for manifest in sorted(root.glob(pattern)):
            rel = manifest.relative_to(root).as_posix()
            if load(manifest).get("lints") == {"workspace": True}:
                continue
            check_table(rel, load(manifest).get("lints", {}), canonical, errors)

    if not (root / "clippy.toml").is_file():
        errors.append("clippy.toml: the repo-root clippy.toml is missing")
    for p in sorted(walk(root)):
        rel = p.relative_to(root).as_posix()
        if p.name == ".clippy.toml":
            errors.append(f"{rel}: use clippy.toml (clippy reads .clippy.toml too, which can shadow it)")
        elif p.name == "clippy.toml" and p.parent != root:
            errors.append(f"{rel}: only the repo-root clippy.toml is allowed")

    for e in errors:
        print(e)
    if errors:
        print(f"\n{len(errors)} problem(s). Copy the tables from rust-lints.toml.")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
