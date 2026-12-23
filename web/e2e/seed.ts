import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { expect, test } from "@playwright/test";

// The Matrix's file (`e401` in library.sql) is the one real file: a 6 s H.264
// and AAC mp4 synthesized into a temp library path, so the player has
// something to direct play.
const MATRIX_FILE = "00000000-0000-4000-8000-00000000e401";
const SEEDED_DEVICE = "00000000-0000-4000-8000-00000000d101";
const MATRIX_LIBRARY = "00000000-0000-4000-8000-00000000e601";

/** Writes `matrix.mp4` (testsrc video, sine audio) into a new temp directory and returns the directory. */
function synthesizeMatrix(): string {
  const dir = mkdtempSync(join(tmpdir(), "mydia-e2e-media-"));
  execFileSync(
    "ffmpeg",
    [
      ...["-v", "error", "-y"],
      ...["-f", "lavfi", "-i", "testsrc=size=320x180:rate=24"],
      ...["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000"],
      ...["-t", "6", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"],
      ...["-movflags", "+faststart", join(dir, "matrix.mp4")],
    ],
    { stdio: "inherit" },
  );
  return dir;
}

// Project `seed` (after `setup`, before `app`): loads the library fixture into
// the e2e server's SQLite database with Node's built-in driver. The server
// keeps its own connection open, so wait out its locks rather than fail.
test("seed_library", () => {
  const path = process.env.MYDIA_E2E_DB;
  expect(path, "MYDIA_E2E_DB is set by playwright.config.ts").toBeTruthy();
  const dir = synthesizeMatrix();
  const db = new DatabaseSync(path!);
  try {
    db.exec("PRAGMA busy_timeout = 10000");
    db.exec("BEGIN IMMEDIATE");
    db.exec(readFileSync(new URL("./fixtures/library.sql", import.meta.url), "utf8"));
    db.prepare(
      "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) VALUES (?, ?, 'mixed', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')",
    ).run(MATRIX_LIBRARY, dir);
    db.prepare(
      `UPDATE media_files SET library_path_id = ?, relative_path = 'matrix.mp4', codec = 'H.264 (High)',
         audio_codec = 'AAC', metadata = '{"container":"mp4","duration":6.0}' WHERE id = ?`,
    ).run(MATRIX_LIBRARY, MATRIX_FILE);
    // A paired player owned by the admin that `setup` created, for the devices
    // page to revoke (the hash is a stand-in: no token for it is ever issued).
    const admin = db.prepare("SELECT id FROM users ORDER BY inserted_at LIMIT 1").get() as
      | { id: string }
      | undefined;
    expect(admin, "setup created the admin").toBeTruthy();
    db.prepare(
      `INSERT INTO remote_devices (id, device_name, platform, token_hash, last_seen_at, user_id, client_device_id, inserted_at, updated_at)
       VALUES (?, 'Seeded Phone', 'android', 'e2e-seeded-token-hash', '2026-08-18T21:01:36Z', ?, 'e2e-seeded-device', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')`,
    ).run(SEEDED_DEVICE, admin!.id);
    db.exec("COMMIT");
    const row = db.prepare("SELECT COUNT(*) AS n FROM media_items").get() as { n: number };
    expect(row.n).toBe(5);
  } finally {
    db.close();
  }
});
