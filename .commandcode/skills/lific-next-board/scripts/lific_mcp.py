#!/usr/bin/env python3
"""Call a lific MCP tool over HTTP.

Usage:
  lific_mcp.py <tool> [json-arguments | -]
  lific_mcp.py --help

Arguments default to `{}`; pass `-` to read the JSON object from stdin.

Credentials resolve in this order:
  1. `LIFIC_AUTHORIZATION` (full Authorization header value)
  2. `LIFIC_TOKEN` or `LIFIC_MCP_TOKEN` (bearer token)
  3. `mcpServers.lific` or `mcpServers.board` in `~/.claude.json`

The endpoint can be overridden with `LIFIC_MCP_URL`; it defaults to the URL in
that config, then `https://board.mydia.dev/mcp`.
"""
from __future__ import annotations

import json
import os
import sys
import urllib.error
import urllib.request

DEFAULT_URL = "https://board.mydia.dev/mcp"


def claude_config() -> dict:
    path = os.path.expanduser("~/.claude.json")
    try:
        with open(path, encoding="utf-8") as handle:
            data = json.load(handle)
    except (OSError, ValueError):
        return {}
    servers = data.get("mcpServers")
    if not isinstance(servers, dict):
        return {}
    for name in ("lific", "board"):
        cfg = servers.get(name)
        if isinstance(cfg, dict) and cfg.get("url"):
            return cfg
    return {}


def resolve() -> tuple[str, str]:
    cfg = claude_config()
    url = os.environ.get("LIFIC_MCP_URL") or cfg.get("url") or DEFAULT_URL
    auth = (
        os.environ.get("LIFIC_AUTHORIZATION")
        or os.environ.get("LIFIC_TOKEN")
        or os.environ.get("LIFIC_MCP_TOKEN")
    )
    if not auth:
        headers = cfg.get("headers")
        if isinstance(headers, dict):
            auth = headers.get("Authorization")
    if not auth:
        sys.exit(
            "lific MCP credentials not found: set LIFIC_TOKEN or configure "
            "mcpServers.lific in ~/.claude.json"
        )
    if not auth.lower().startswith("bearer "):
        auth = f"Bearer {auth}"
    return url, auth


def call(tool: str, arguments: dict) -> None:
    url, auth = resolve()
    payload = json.dumps(
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": tool, "arguments": arguments},
        }
    ).encode()
    request = urllib.request.Request(
        url,
        data=payload,
        headers={
            "Authorization": auth,
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
            "User-Agent": "curl/8.5.0",
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=60) as response:
            raw = response.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as error:
        body = error.read().decode("utf-8", errors="replace")[:500]
        sys.exit(f"lific HTTP {error.code}: {body}")
    except urllib.error.URLError as error:
        sys.exit(f"lific request failed: {error}")
    try:
        data = json.loads(raw)
    except ValueError:
        sys.exit(f"lific returned non-JSON: {raw[:500]}")
    if "error" in data:
        sys.exit(f"lific JSON-RPC error: {data['error']}")
    result = data.get("result", {})
    texts = [
        block.get("text", "")
        for block in result.get("content", [])
        if isinstance(block, dict) and block.get("type") == "text"
    ]
    if texts:
        print("\n".join(texts))
    elif result.get("structuredContent") is not None:
        print(json.dumps(result["structuredContent"], ensure_ascii=False, indent=2))
    if result.get("isError"):
        sys.exit(1)


def main() -> None:
    if len(sys.argv) < 2 or sys.argv[1] in ("-h", "--help"):
        print(__doc__.strip())
        return
    tool = sys.argv[1]
    if len(sys.argv) > 2 and sys.argv[2] != "-":
        try:
            arguments = json.loads(sys.argv[2])
        except ValueError as error:
            sys.exit(f"arguments must be JSON: {error}")
    elif len(sys.argv) > 2:
        try:
            arguments = json.load(sys.stdin)
        except ValueError as error:
            sys.exit(f"stdin must contain a JSON object: {error}")
    else:
        arguments = {}
    if not isinstance(arguments, dict):
        sys.exit("arguments must be a JSON object")
    call(tool, arguments)


if __name__ == "__main__":
    main()
