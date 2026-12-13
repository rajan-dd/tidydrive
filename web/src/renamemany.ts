/** Rename many (11 section D): the new names of several things from one rule, as a preview.
 *  The rule only makes names. Whether a name is free, or allowed, is the engine's to say: each
 *  rename is its own Plan and its own History line, and a refusal shows in words beside the
 *  name (the page never decides anything about files). Pure, so that node can test it. */

export type ManyMode = "replace" | "number" | "case";
export type CaseTo = "lower" | "upper" | "title";

export interface ManyRule {
  mode: ManyMode;
  /** Replace: what to find, what to put, and whether capitals matter. */
  find: string;
  replace: string;
  matchCase: boolean;
  /** Number: the new name of the part before the extension: {name} is the old one, {n} the number. */
  template: string;
  start: number;
  digits: number;
  /** Case: how the name is written. */
  caseTo: CaseTo;
}

export const DEFAULT_RULE: ManyRule = { mode: "replace", find: "", replace: "", matchCase: false, template: "{name} {n}", start: 1, digits: 1, caseTo: "lower" };

/** The part before the extension, and the extension with its dot ("" when there is none). A
 *  name that only starts with a dot (".profile") has no extension. */
export function splitName(name: string): { stem: string; ext: string } {
  const dot = name.lastIndexOf(".");
  return dot > 0 ? { stem: name.slice(0, dot), ext: name.slice(dot) } : { stem: name, ext: "" };
}

function replaceAll(text: string, find: string, put: string, matchCase: boolean): string {
  if (!find) return text;
  if (matchCase) return text.split(find).join(put);
  const lower = text.toLowerCase();
  const key = find.toLowerCase();
  let out = "";
  let at = 0;
  for (let i = lower.indexOf(key); i >= 0; i = lower.indexOf(key, at)) {
    out += text.slice(at, i) + put;
    at = i + key.length;
  }
  return out + text.slice(at);
}

export function titled(text: string): string {
  return text.toLowerCase().replace(/(^|[\s_\-.(])(\p{L})/gu, (_m, before: string, letter: string) => before + letter.toUpperCase());
}

/** The new name of the thing at `index` (0 for the first). The extension is always kept. */
export function newName(rule: ManyRule, name: string, index: number): string {
  const { stem, ext } = splitName(name);
  switch (rule.mode) {
    case "replace":
      return replaceAll(name, rule.find, rule.replace, rule.matchCase);
    case "number": {
      const n = String(rule.start + index).padStart(Math.max(1, rule.digits), "0");
      return rule.template.replaceAll("{name}", stem).replaceAll("{n}", n) + ext;
    }
    case "case": {
      const f = rule.caseTo === "lower" ? stem.toLowerCase() : rule.caseTo === "upper" ? stem.toUpperCase() : titled(stem);
      return f + ext;
    }
  }
}

export interface Preview {
  /** Which of the things, in the order given. */
  i: number;
  from: string;
  to: string;
  /** change: will be renamed; same: the rule leaves it; empty: no name; dup: another thing of
   *  this batch gets the same new name. */
  state: "change" | "same" | "empty" | "dup";
}

export function previewOf(rule: ManyRule, names: string[]): Preview[] {
  const news = names.map((n, i) => newName(rule, n, i));
  const count = new Map<string, number>();
  for (const [i, to] of news.entries()) if (to !== names[i]) count.set(to, (count.get(to) ?? 0) + 1);
  return names.map((from, i) => {
    const to = news[i]!;
    const state = to === from ? "same" : to.trim() === "" ? "empty" : (count.get(to) ?? 0) > 1 ? "dup" : "change";
    return { i, from, to, state };
  });
}

/** The ones that will be asked of the engine, in order. */
export function toRename(p: Preview[]): Preview[] {
  return p.filter((x) => x.state === "change");
}

/** The sentence after it ran: how many were renamed and how many were not. */
export function doneWords(renamed: number, failed: number, same: number): string {
  const r = renamed === 1 ? "1 thing" : `${renamed} things`;
  const parts = [`Renamed ${r}.`];
  if (failed) parts.push(`${failed === 1 ? "1 was" : `${failed} were`} not renamed: the reasons are listed.`);
  if (same) parts.push(`${same === 1 ? "1 kept" : `${same} kept`} its name.`);
  return parts.join(" ");
}
