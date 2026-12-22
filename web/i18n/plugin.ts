import type { Plugin } from "vite";
import {
  DOMAINS,
  locales,
  pluralExpression,
  poPath,
  potPath,
  readCatalog,
  templateKeys,
} from "./po.ts";

const INDEX = "virtual:i18n";
const PREFIX = `${INDEX}/`;

/**
 * Serves the gettext catalogs to the app: `virtual:i18n` lists the languages
 * with their completion, and `virtual:i18n/<locale>` is one language, loaded
 * when it is chosen. Built from the `.po` files each time, so no generated
 * file can be stale, and a translation pull request changes `.po` files only.
 */
export function i18nCatalogs(): Plugin {
  return {
    name: "mydia-i18n",
    resolveId: (id) => (id === INDEX || id.startsWith(PREFIX) ? `\0${id}` : undefined),
    load(resolved) {
      if (!resolved.startsWith(`\0${INDEX}`)) {
        return;
      }
      const id = resolved.slice(1);
      if (id === INDEX) {
        const template = templateKeys();
        const entries = locales().map((locale) => {
          const catalog = readCatalog(locale);
          const done = template.filter((key) => Object.hasOwn(catalog, key)).length;
          const completion = Math.round((done / template.length) * 100);
          return `${JSON.stringify(locale)}: { load: () => import(${JSON.stringify(PREFIX + locale)}), completion: ${completion} }`;
        });
        for (const domain of DOMAINS) {
          this.addWatchFile(potPath(domain));
        }
        return `export const catalogs = {\n${entries.join(",\n")}\n};`;
      }
      const locale = id.slice(PREFIX.length);
      for (const domain of DOMAINS) {
        this.addWatchFile(poPath(locale, domain));
      }
      return `export default {
  messages: JSON.parse(${JSON.stringify(JSON.stringify(readCatalog(locale)))}),
  plural: (n) => Number(${pluralExpression(locale)}),
};`;
    },
  };
}
