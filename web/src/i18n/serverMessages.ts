import { nt, t, type Vars } from "./index";
import { ERROR_MESSAGES, SERVER_TEXTS, VALIDATION_MESSAGES } from "./serverMessageList";

type Matcher = (message: string) => string | null;

const NUMERIC = new Set(["count", "number", "min", "max", "limit", "status"]);
/** Values that can themselves be server messages: a cause, after the text that names the action. */
const NESTED = new Set(["reason"]);
/**
 * A longer message is another service's (an indexer's login page), not one of
 * ours. Matching takes time quadratic in the length, so it would freeze the page.
 */
const MAX_LENGTH = 1000;

/** Matches messages against `msgids` and translates the one found, its values filled in. */
function matcher(msgids: readonly string[]): Matcher {
  const fixed = new Set(msgids.filter((id) => !id.includes("%{")));
  // The most literal text first, so a specific message wins over a general one.
  const patterns = msgids
    .filter((id) => !fixed.has(id))
    .sort((a, b) => b.replace(/%\{\w+\}/g, "").length - a.replace(/%\{\w+\}/g, "").length)
    .map((id) => {
      const source = id
        .split(/%\{(\w+)\}/)
        .map((part, i) =>
          i % 2 === 0
            ? part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")
            : NUMERIC.has(part)
              ? `(?<${part}>-?\\d+(?:\\.\\d+)?)`
              : `(?<${part}>.+)`,
        )
        .join("");
      return { id, regex: new RegExp(`^${source}$`, "s") };
    });
  return (message) => {
    if (fixed.has(message)) {
      return t(message);
    }
    for (const { id, regex } of patterns) {
      const groups = regex.exec(message)?.groups;
      if (groups) {
        const vars: Vars = {};
        for (const [name, value] of Object.entries(groups)) {
          vars[name] = NESTED.has(name) ? serverText(value) : value;
        }
        // One text serves as singular and plural in English, as in Ecto's messages.
        return groups.count === undefined || groups.limit !== undefined
          ? t(id, vars)
          : nt(id, id, Number(groups.count), vars);
      }
    }
    return null;
  };
}

const validation = matcher(VALIDATION_MESSAGES);
const whole = matcher([...ERROR_MESSAGES, ...SERVER_TEXTS]);

function translate(message: string): string | null {
  const known = whole(message) ?? validation(message);
  if (known !== null) {
    return known;
  }
  const [, field, rest] = /^([a-z][\w.[\]]*:? )(.+)$/s.exec(message) ?? [];
  const translated = rest === undefined ? null : validation(rest);
  return translated === null ? null : `${field}${translated}`;
}

/**
 * A message the server sent, in the user's language: one of
 * `serverMessageList.ts`, a validation after its field's name (`host can't be
 * blank`), or several of those joined by `; `. Anything else, such as another
 * service's error, is shown as it came. Not a hook: call it while rendering or
 * in a handler, like `t`.
 */
export function serverText(message: string): string {
  if (message.length > MAX_LENGTH) {
    return message;
  }
  return (
    translate(message) ??
    message
      .split("; ")
      .map((part) => translate(part) ?? part)
      .join("; ")
  );
}
