// Runs the script of a page in node, with Svelte's own reactivity and without a browser, so a
// test can choose another drive while an answer is still on its way and see what the page does.
// The script is taken from the .svelte file as it is; only what the page draws is left out, but a
// handler written in what it draws can be asked for (`handlers`).
import { readFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import { compileModule } from "svelte/compiler";
import { useRunes } from "./runes.ts";

const stubs = useRunes();
export const store = stubs.store;
const inside = import.meta.resolve("svelte/internal/client");
const { effect_root, flush, tick } = await import(inside);
export { flush, tick };

export interface Page {
  /** Everything named in `see` that the script has, read and written as the script sees it. */
  [name: string]: any;
  /** What the page is given: another value is what its parent would send. */
  given: Record<string, any>;
  /** The page is closed. */
  leave: () => void;
}

export async function page(
  file: string,
  o: { given?: Record<string, unknown>; see: string[]; handlers?: Record<string, RegExp>; with?: Record<string, unknown> },
): Promise<Page> {
  const text = readFileSync(new URL(`../src/pages/${file}`, import.meta.url), "utf8");
  const [, script, drawn] = /<script lang="ts">([\s\S]*?)<\/script>([\s\S]*)/.exec(text)!;
  const handlers = Object.entries(o.handlers ?? {}).map(([name, at]) => {
    const found = at.exec(drawn!);
    if (!found) throw new Error(`${file} draws no ${name}`);
    return `const ${name} = ${found[1]};`;
  });

  // The imports: components are only drawn; the rest is the real module, unless the test gives its own.
  const known: Record<string, unknown> = {};
  let body = stripTypeScriptTypes(`${script}\n${handlers.join("\n")}`).replace(/^\s*import\s[\s\S]*?from\s+"([^"]+)";/gm, (line, from: string) => {
    known[from] ??= null;
    return `/*${line.replaceAll("*/", "")}*/`;
  });
  for (const from of Object.keys(known)) {
    // (A component is "./Name.svelte"; "../ops.svelte" is a state file, ops.svelte.ts.)
    if (from.startsWith("./") && from.endsWith(".svelte")) continue;
    Object.assign(known, from === "svelte" ? { tick } : await import(new URL(`../src/pages/${from}.ts`, import.meta.url).href));
  }
  const gone: (() => void)[] = [];
  Object.assign(known, { onDestroy: (f: () => void) => gone.push(f), untrack: (await import(inside)).untrack }, o.with);

  // What it is given: read anew each time, as a component reads it; a two-way one is its own.
  body = body.replace(/let \{([\s\S]*?)\}\s*=\s*\$props\(\);/, (_, names: string) =>
    names
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .split(",")
      .map((n) => n.trim())
      .filter(Boolean)
      .map((n) => {
        const [name, first] = n.split("=").map((x) => x.trim());
        const own = /^\$bindable\((.*)\)$/.exec(first ?? "");
        return own ? `let ${name} = $state(${own[1]});` : `const ${name} = $derived(__given.${name}${first ? ` ?? ${first}` : ""});`;
      })
      .join(" "),
  );
  body = body.replace(/^\s*export (async function|function)/gm, "$1");
  const names = Object.keys(known).filter((n) => /^[A-Za-z_$][\w$]*$/.test(n) && n !== "default" && new RegExp(`\\b${n.replace("$", "\\$")}\\b`).test(body) && !new RegExp(`(const|let|function) ${n}\\b`).test(body));
  const may = (n: string) => new RegExp(`^\\s*let ${n}\\b`, "m").test(body) || new RegExp(` let ${n} = `).test(body);
  const has = (n: string) => new RegExp(`(const|let|function) ${n}\\b`).test(body);
  const see = [...o.see, ...Object.keys(o.handlers ?? {})].filter(has).map((n) => `get ${n}() { return ${n}; },${may(n) ? ` set ${n}(v) { ${n} = v; },` : ""}`);
  const code = compileModule(
    `export function run(__known, __first) {\nlet __given = $state(__first);\nconst { ${names.join(", ")} } = __known;\n${body}\nreturn { ${see.join(" ")} get given() { return __given; } };\n}`,
    { filename: `${file}.svelte.js`, generate: "client", dev: false },
  ).js.code.replaceAll(/(["'])svelte\/internal\/client\1/g, JSON.stringify(inside)).replace(/^import ["']svelte\/internal[^\n]*$/gm, "");
  const { run } = await import(`data:text/javascript,${encodeURIComponent(code)}`);
  let it!: Page;
  const stop = effect_root(() => {
    it = run(known, o.given ?? {});
  });
  flush();
  Object.defineProperty(it, "leave", { value: () => (gone.forEach((f) => f()), stop()) });
  return it;
}

/** The server, for a test: each call waits until the test answers it. */
export function server() {
  const calls: { path: string; body: any; ok: (a: unknown) => Promise<void>; no: (words: string) => Promise<void> }[] = [];
  const settle = async () => {
    for (let i = 0; i < 20; i += 1) await Promise.resolve();
    await tick();
    flush();
    for (let i = 0; i < 20; i += 1) await Promise.resolve();
  };
  const ask = (path: string, body?: unknown) =>
    new Promise((yes, not) => {
      calls.push({ path, body, ok: (a) => (yes(a), settle()), no: (w) => (not(new Error(w)), settle()) });
    });
  return {
    calls,
    settle,
    with: { get: (p: string) => ask(p), send: ask, problemText: (e: Error) => e.message },
    last: (path: string) => calls.findLast((c) => c.path.startsWith(path))!,
  };
}
