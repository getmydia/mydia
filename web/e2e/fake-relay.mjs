// A fake metadata relay for e2e: `GET /a/b?page=N` answers the recorded
// fixture crates/features/metadata/tests/fixtures/relay/a/b.json
// (`a/b@pageN.json` for N > 1), else 404. The server under test points
// METADATA_RELAY_URL here, so no e2e run reaches the real relay.
// Usage: node e2e/fake-relay.mjs <port>
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { join, normalize } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(
  new URL("../../crates/features/metadata/tests/fixtures/relay/", import.meta.url),
);
const port = Number(process.argv[2]);

createServer(async (req, res) => {
  const url = new URL(req.url ?? "/", "http://relay");
  const page = Number(url.searchParams.get("page") ?? "1");
  const name = `${url.pathname.replace(/^\/+/, "")}${page > 1 ? `@page${page}` : ""}.json`;
  const file = normalize(join(root, name));
  try {
    if (!file.startsWith(root)) {
      throw new Error("outside fixtures");
    }
    const body = await readFile(file);
    res.writeHead(200, { "content-type": "application/json" }).end(body);
  } catch {
    res
      .writeHead(404, { "content-type": "application/json" })
      .end('{"status_message":"not found"}');
  }
}).listen(port, "127.0.0.1");
