#!/usr/bin/env python3
"""Builds the official plugin index for the plugins under plugins-extra/.

  scripts/build_plugin_index.py --wasm-dir build/wasm --out build/site

For every <crates-dir>/<crate>/manifest.json it expects a built
<wasm-dir>/<crate>.wasm, copies it to <out>/packages/<slug>/<version>.wasm and
lists it in <out>/index.json, in the catalog format the plugins slice reads
(crates/features/plugins/src/index.rs). The bare base64 key is embedded in the
catalog. It does not sign: plugins-publish.yml signs the output as
index.json.minisig.
"""

import argparse
import hashlib
import json
import pathlib
import sys


def fail(message):
    sys.exit(f"build_plugin_index: {message}")


def read(path, mode="bytes"):
    try:
        return path.read_bytes() if mode == "bytes" else path.read_text(encoding="utf-8")
    except OSError as error:
        fail(f"cannot read {path}: {error.strerror}")


def read_public_key(path):
    """The key line of a minisign .pub file, trimmed so a CRLF checkout cannot
    embed a carriage return the server would then fail to match."""
    lines = [line.strip() for line in read(path, "text").split("\n")]
    keys = [line for line in lines if line and not line.startswith("untrusted comment:")]
    if not keys:
        fail(f"{path} has no public key line")
    if not keys[0].startswith("RW"):
        fail(f"{path} is not a minisign public key")
    return keys[0]


def required(manifest, key, path):
    value = manifest.get(key)
    if not isinstance(value, str) or not value:
        fail(f'{path} is missing "{key}"')
    return value


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--wasm-dir", type=pathlib.Path, required=True)
    parser.add_argument("--out", type=pathlib.Path, required=True)
    parser.add_argument("--base-url", default="https://plugins.mydia.dev")
    parser.add_argument("--crates-dir", type=pathlib.Path, default=pathlib.Path("plugins-extra"))
    parser.add_argument("--public-key", type=pathlib.Path, default=pathlib.Path("plugins-extra/official.pub"))
    parser.add_argument("--name", default="Mydia", help="catalog name")
    args = parser.parse_args()

    public_key = read_public_key(args.public_key)
    base_url = args.base_url.rstrip("/")
    entries, seen = [], {}
    for path in sorted(args.crates_dir.glob("*/manifest.json")):
        manifest = json.loads(read(path, "text"))
        slug, name, version = (required(manifest, key, path) for key in ("slug", "name", "version"))
        # Two crates with one slug would write the same package path, the
        # second silently replacing the first while both entries survive.
        if slug in seen:
            fail(f'duplicate slug "{slug}" in {seen[slug]} and {path}')
        seen[slug] = path

        package = read(args.wasm_dir / f"{path.parent.name}.wasm")
        relative = f"packages/{slug}/{version}.wasm"
        destination = args.out / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_bytes(package)
        entries.append(
            {
                "slug": slug,
                "name": name,
                "version": version,
                "description": manifest.get("description"),
                "author": manifest.get("author"),
                "package_url": f"{base_url}/{relative}",
                "integrity": f"sha256:{hashlib.sha256(package).hexdigest()}",
                "manifest": manifest,
            }
        )

    args.out.mkdir(parents=True, exist_ok=True)
    index = args.out / "index.json"
    catalog = {"version": 2, "name": args.name, "public_key": public_key, "plugins": entries}
    index.write_text(json.dumps(catalog, ensure_ascii=False, separators=(",", ":")), encoding="utf-8")
    print(f"wrote {len(entries)} plugin(s) to {index}")


if __name__ == "__main__":
    main()
