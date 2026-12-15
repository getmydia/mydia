#!/usr/bin/env node
// Usage: node scripts/import-gettext.mjs <mydia-repo> <commit>
// Imports priv/gettext/<locale>/LC_MESSAGES/{default,errors}.po (via `git show`)
// into web/src/i18n/locales/<locale>.json as { msgid: msgstr | [plural forms] }.
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const LOCALES = ["es", "pt_BR", "sr", "cnr"];
const DOMAINS = ["default", "errors"];

function unquote(s) {
  const body = s.trim().slice(1, -1);
  return body.replace(/\\(["\\nrt])/g, (_, c) => ({ n: "\n", r: "\r", t: "\t" })[c] ?? c);
}

export function parsePo(text) {
  const entries = [];
  let cur = null;
  let field = null;
  const flush = () => {
    if (cur) entries.push(cur);
    cur = null;
    field = null;
  };
  const fresh = () => ({ ctxt: null, msgid: "", plural: null, msgstr: {}, fuzzy: false, flags: "" });
  let pendingFlags = "";
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (line === "") {
      flush();
      pendingFlags = "";
    } else if (line.startsWith("#,")) {
      if (cur && field) flush();
      pendingFlags += line;
    } else if (line.startsWith("#")) {
      if (cur && field) flush();
    } else if (line.startsWith("msgid_plural")) {
      cur.plural = unquote(line.slice(12));
      field = "plural";
    } else if (line.startsWith("msgctxt")) {
      if (cur && field) flush();
      cur = fresh();
      cur.fuzzy = /\bfuzzy\b/.test(pendingFlags);
      pendingFlags = "";
      cur.ctxt = unquote(line.slice(7));
      field = "ctxt";
    } else if (line.startsWith("msgid ") || line.startsWith('msgid"')) {
      if (cur && field !== "ctxt") flush();
      if (!cur) {
        cur = fresh();
        cur.fuzzy = /\bfuzzy\b/.test(pendingFlags);
        pendingFlags = "";
      }
      cur.msgid = unquote(line.slice(5));
      field = "msgid";
    } else if (line.startsWith("msgstr")) {
      const m = /^msgstr(?:\[(\d+)\])?\s*(".*")$/.exec(line);
      const idx = m[1] === undefined ? 0 : Number(m[1]);
      cur.msgstr[idx] = unquote(m[2]);
      field = idx;
    } else if (line.startsWith('"')) {
      const v = unquote(line);
      if (field === "ctxt") cur.ctxt += v;
      else if (field === "msgid") cur.msgid += v;
      else if (field === "plural") cur.plural += v;
      else cur.msgstr[field] += v;
    }
  }
  flush();
  return entries;
}

export function toCatalog(entries) {
  const out = {};
  for (const e of entries) {
    if (e.msgid === "" || e.fuzzy) continue; // header / fuzzy
    const forms = Object.keys(e.msgstr)
      .map(Number)
      .sort((a, b) => a - b)
      .map((i) => e.msgstr[i]);
    if (forms.length === 0 || forms.some((f) => f === "")) continue; // untranslated
    const key = e.ctxt === null ? e.msgid : `${e.ctxt}\u0004${e.msgid}`;
    out[key] = e.plural === null ? forms[0] : forms;
  }
  return out;
}

function main() {
  const [repo, commit] = process.argv.slice(2);
  if (!repo || !commit) {
    console.error("usage: import-gettext.mjs <mydia-repo> <commit>");
    process.exit(2);
  }
  const outDir = join(dirname(fileURLToPath(import.meta.url)), "..", "web", "src", "i18n", "locales");
  mkdirSync(outDir, { recursive: true });
  for (const locale of LOCALES) {
    const catalog = {};
    for (const domain of DOMAINS) {
      const po = execFileSync(
        "git",
        ["-C", repo, "show", `${commit}:priv/gettext/${locale}/LC_MESSAGES/${domain}.po`],
        { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
      );
      for (const [k, v] of Object.entries(toCatalog(parsePo(po)))) {
        if (k in catalog) {
          if (JSON.stringify(catalog[k]) !== JSON.stringify(v)) {
            console.warn(`warning: ${locale}: ${domain}.po conflicts with default.po for ${JSON.stringify(k)}; keeping default.po`);
          }
          continue;
        }
        catalog[k] = v;
      }
    }
    const sorted = Object.fromEntries(Object.entries(catalog).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));
    writeFileSync(join(outDir, `${locale}.json`), JSON.stringify(sorted, null, 2) + "\n");
    console.log(`${locale}: ${Object.keys(sorted).length} entries`);
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) main();
