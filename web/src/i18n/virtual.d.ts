/** Built from `web/i18n/<locale>/LC_MESSAGES/*.po` by `web/i18n/plugin.ts`. */
declare module "virtual:i18n" {
  export type Catalog = {
    /** A msgid (after `<msgctxt>\u0004` when it has one) to its translation, or its plural forms. */
    messages: Record<string, string | string[]>;
    /** The `Plural-Forms` header: which form `n` takes. */
    plural: (n: number) => number;
  };
  export const catalogs: Record<
    string,
    { load: () => Promise<{ default: Catalog }>; completion: number }
  >;
}
