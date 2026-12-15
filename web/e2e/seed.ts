import { readFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { expect, test } from "@playwright/test";

// Project `seed` (after `setup`, before `app`): loads the library fixture into
// the e2e server's SQLite database with Node's built-in driver. The server
// keeps its own connection open, so wait out its locks rather than fail.
test("seed_library", () => {
  const path = process.env.MYDIA_E2E_DB;
  expect(path, "MYDIA_E2E_DB is set by playwright.config.ts").toBeTruthy();
  const db = new DatabaseSync(path!);
  try {
    db.exec("PRAGMA busy_timeout = 10000");
    db.exec("BEGIN IMMEDIATE");
    db.exec(readFileSync(new URL("./fixtures/library.sql", import.meta.url), "utf8"));
    db.exec("COMMIT");
    const row = db.prepare("SELECT COUNT(*) AS n FROM media_items").get() as { n: number };
    expect(row.n).toBe(5);
  } finally {
    db.close();
  }
});
