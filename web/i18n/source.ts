/**
 * Finds the UI's texts in `web/src` with the TypeScript compiler: the ones
 * passed to the translation functions, and the ones nobody passed to them.
 */
import { relative, resolve } from "node:path";
import ts from "typescript";
import {
  ERROR_MESSAGES,
  SERVER_TEXTS,
  VALIDATION_MESSAGES,
} from "../src/i18n/serverMessageList.ts";
import { type Domain, messageKey, type TemplateEntry } from "./po.ts";

const REPO_DIR = resolve(import.meta.dirname, "../..");
const WEB_DIR = resolve(import.meta.dirname, "..");
const LIST = "web/src/i18n/serverMessageList.ts";

/** Where each function takes its texts; `useT()`'s results have the same names. */
const FUNCTIONS: Record<string, { context?: number; id: number; plural?: number }> = {
  t: { id: 0 },
  pt: { context: 0, id: 1 },
  nt: { id: 0, plural: 1 },
  npt: { context: 0, id: 1, plural: 2 },
  msgid: { id: 0, context: 1 },
};

/** The HTML attributes a user reads or hears. */
const ATTRIBUTES = new Set(["title", "placeholder", "aria-label", "aria-description", "alt"]);
/** Written the same in every language: product names, formats, units and codes. */
const UNTRANSLATED = new Set(
  (
    "Mydia Rust PostgreSQL SQLite FlareSolverr Prowlarr Jackett Newznab Cardigann Usenet Jellyfin " +
    "qbittorrent transmission rqbit rtorrent blackhole sabnzbd nzbget debrid " +
    "Real Debrid AllDebrid Premiumize TorBox TheTVDB TMDB TVDB IMDB iroh Tailscale OIDC " +
    "HDR Dolby Vision JSON YAML CSV URL ENV env DB CF 2FA GET MB ms"
  ).split(" "),
);

export type Scan = {
  templates: Record<Domain, TemplateEntry[]>;
  /** Calls whose text is only known at runtime, or contradicts another call's. */
  problems: string[];
  /** English shown without being translated, as `path:line: text`. */
  untranslated: string[];
};

type Source = { file: ts.SourceFile; path: string };

function sources(): { checker: ts.TypeChecker; files: Source[] } {
  const config = ts.getParsedCommandLineOfConfigFile(
    `${WEB_DIR}/tsconfig.json`,
    { noEmit: true },
    { ...ts.sys, onUnRecoverableConfigFileDiagnostic: () => {} },
  );
  const rootNames = (config?.fileNames ?? []).filter(
    (f) => f.startsWith(`${WEB_DIR}/src/`) && !/\.test\.tsx?$|\/src\/test/.test(f),
  );
  const program = ts.createProgram(rootNames, config?.options ?? {});
  const files = program
    .getSourceFiles()
    .filter((f) => rootNames.includes(f.fileName) && !f.isDeclarationFile)
    // The definitions themselves pass their parameters on.
    .filter((f) => !/\/src\/i18n\//.test(f.fileName))
    .map((file) => ({ file, path: relative(REPO_DIR, file.fileName) }));
  return { checker: program.getTypeChecker(), files };
}

const at = ({ file, path }: Source, node: ts.Node): string =>
  `${path}:${file.getLineAndCharacterOfPosition(node.getStart(file)).line + 1}`;

/** The name of the translation function `node` calls, if it calls one. */
function called(checker: ts.TypeChecker, node: ts.CallExpression): string | undefined {
  const callee = node.expression;
  const symbol = checker.getSymbolAtLocation(callee);
  if (symbol && symbol.flags & ts.SymbolFlags.Alias) {
    // Its own name, whatever the import renames it to.
    const original = checker.getAliasedSymbol(symbol).name;
    return Object.hasOwn(FUNCTIONS, original) ? original : undefined;
  }
  const name = ts.isIdentifier(callee)
    ? callee.text
    : ts.isPropertyAccessExpression(callee)
      ? callee.name.text
      : "";
  return Object.hasOwn(FUNCTIONS, name) ? name : undefined;
}

/**
 * Every text an argument can be: a literal, a conditional or a constant's
 * literal type gives them all. A `Msgid` gives none, its text being extracted
 * where `msgid()` marked it. `null` when only the running app knows.
 */
function texts(checker: ts.TypeChecker, argument: ts.Expression): string[] | null {
  const type = checker.getTypeAtLocation(argument);
  const found: string[] = [];
  for (const part of type.isUnion() ? type.types : [type]) {
    if (part.isStringLiteral()) {
      found.push(part.value);
    } else if (part.aliasSymbol?.name !== "Msgid") {
      return null;
    }
  }
  return found;
}

/** Collects each message once, with every file that uses it. */
class Messages {
  readonly entries = new Map<string, TemplateEntry>();
  readonly problems: string[] = [];

  add(entry: Omit<TemplateEntry, "references">, reference: string, where = reference): void {
    const key = messageKey(entry);
    const known = this.entries.get(key);
    if (!known) {
      this.entries.set(key, { ...entry, references: [reference] });
      return;
    }
    known.references.push(reference);
    // A PO file holds a msgid once, so `t` of a plural's singular shares its entry.
    if (known.plural !== null && entry.plural !== null && known.plural !== entry.plural) {
      this.problems.push(
        `${where}: ${JSON.stringify(entry.msgid)} has two plurals: ${JSON.stringify(known.plural)} and ${JSON.stringify(entry.plural)}`,
      );
    }
    known.plural ??= entry.plural;
  }
}

function extract(checker: ts.TypeChecker, source: Source, messages: Messages): void {
  const visit = (node: ts.Node): void => {
    ts.forEachChild(node, visit);
    const name = ts.isCallExpression(node) ? called(checker, node) : undefined;
    if (!ts.isCallExpression(node) || name === undefined) {
      return;
    }
    const where = at(source, node);
    const read = (index: number | undefined): string[] | null => {
      const argument = index === undefined ? undefined : node.arguments[index];
      return argument ? texts(checker, argument) : [];
    };
    const { context, id, plural } = FUNCTIONS[name] ?? { id: 0 };
    const contexts = read(context);
    const ids = read(id);
    const plurals = read(plural);
    // Two contexts or plurals cannot be told apart from here: which goes with which text?
    if (!contexts || !ids || !plurals || contexts.length > 1 || plurals.length > 1) {
      messages.problems.push(
        `${where}: ${name}() needs literal texts (or msgid() where they are written): ${node.getText(source.file).slice(0, 80)}`,
      );
      return;
    }
    for (const msgid of ids) {
      messages.add(
        // gettext reads an empty context as none, and so does `npt`.
        { context: contexts[0] || null, msgid, plural: plurals[0] ?? null },
        source.path,
        where,
      );
    }
  };
  visit(source.file);
}

export function scan(): Scan {
  const { checker, files } = sources();
  const messages = new Messages();
  for (const source of files) {
    extract(checker, source, messages);
  }
  const serverMessage = (msgid: string) => ({
    context: null,
    msgid,
    // Ecto words a count the same for one and for many.
    plural: msgid.includes("%{count}") && !msgid.includes("%{limit}") ? msgid : null,
  });
  for (const msgid of SERVER_TEXTS) {
    messages.add(serverMessage(msgid), LIST);
  }
  const errors = new Messages();
  for (const msgid of [...VALIDATION_MESSAGES, ...ERROR_MESSAGES]) {
    errors.add(serverMessage(msgid), LIST);
    // Used by `t` as well: translated once, in the `errors` domain.
    const shared = messages.entries.get(msgid);
    if (shared) {
      messages.entries.delete(msgid);
      errors.entries.get(msgid)?.references.push(...shared.references);
    }
  }
  return {
    templates: { default: [...messages.entries.values()], errors: [...errors.entries.values()] },
    problems: [...messages.problems, ...errors.problems],
    untranslated: files.flatMap((source) => untranslated(checker, source)),
  };
}
/** Whether `text` has a word that needs a translation. */
function needsTranslation(text: string): boolean {
  return (
    text
      .replace(/&\w+;/g, " ")
      .split(/\s+/)
      // Not a word: an address, a path, a file, an identifier, a prefix or a locale.
      .filter((token) => !/\w[/_.:@]+\w|^@?\/|-$|^[a-z]{2}-[A-Z]{2}$/.test(token))
      .flatMap((token) => token.split(/[^\p{L}\p{N}]+/u))
      .some((word) => /\p{L}{2}/u.test(word) && !UNTRANSLATED.has(word))
  );
}

/**
 * English in JSX: text, the attributes a user reads, and components' props.
 * A code sample goes in a constant declared a `string`, whose type does not
 * tell its text.
 */
function untranslated(checker: ts.TypeChecker, source: Source): string[] {
  const found: string[] = [];
  const check = (node: ts.Node, text: string, prop: boolean): void => {
    // Props also carry classes and codes, which start in lower case.
    if (needsTranslation(text) && (!prop || /^\p{Lu}/u.test(text))) {
      found.push(`${at(source, node)}: ${JSON.stringify(text.trim())}`);
    }
  };
  const shown = (e: ts.Node | undefined, prop = false): void => {
    if (!e) {
      return;
    }
    if (ts.isJsxExpression(e) || ts.isParenthesizedExpression(e)) {
      shown(e.expression, prop);
    } else if (ts.isConditionalExpression(e)) {
      shown(e.whenTrue, prop);
      shown(e.whenFalse, prop);
    } else if (ts.isBinaryExpression(e)) {
      const operator = e.operatorToken.kind;
      if (operator !== ts.SyntaxKind.AmpersandAmpersandToken) {
        shown(e.left, prop);
      }
      shown(e.right, prop);
    } else if (ts.isStringLiteral(e)) {
      check(e, e.text, prop);
    } else if (ts.isTemplateExpression(e)) {
      check(e, [e.head.text, ...e.templateSpans.map((span) => span.literal.text)].join(" "), prop);
    } else if (!ts.isJsxElement(e) && !ts.isJsxSelfClosingElement(e) && !ts.isJsxFragment(e)) {
      const type = checker.getTypeAtLocation(e);
      for (const part of type.isUnion() ? type.types : [type]) {
        if (part.isStringLiteral()) {
          check(e, part.value, prop);
        } else if (part.aliasSymbol?.name === "Msgid" && !prop) {
          found.push(`${at(source, e)}: a msgid shown without t(): ${e.getText(source.file)}`);
        }
      }
    }
  };
  const visit = (node: ts.Node): void => {
    if (ts.isJsxText(node)) {
      check(node, node.text, false);
    } else if (ts.isJsxExpression(node) && !ts.isJsxAttribute(node.parent)) {
      shown(node);
    } else if (ts.isJsxAttribute(node)) {
      const name = node.name.getText(source.file);
      const component = /^[A-Z]/.test(node.parent.parent.tagName.getText(source.file));
      if (component || ATTRIBUTES.has(name)) {
        shown(node.initializer, !ATTRIBUTES.has(name));
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(source.file);
  return found;
}
