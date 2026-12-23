/**
 * `pnpm -C web i18n:extract`: rewrites `web/i18n/{default,errors}.pot` from the
 * source. Run it after changing UI text and commit the result; CI fails on a
 * stale template.
 */
import { writeFileSync } from "node:fs";
import { DOMAINS, formatPot, potPath } from "./po.ts";
import { scan } from "./source.ts";

const { templates, problems } = scan();
if (problems.length > 0) {
  process.stderr.write(`${problems.join("\n")}\n`);
  process.exit(1);
}
for (const domain of DOMAINS) {
  writeFileSync(potPath(domain), formatPot(templates[domain]));
  process.stdout.write(`${domain}.pot: ${templates[domain].length} messages\n`);
}
