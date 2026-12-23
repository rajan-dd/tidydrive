// A small stand-in for the Svelte compiler, so node can run the .svelte.ts state files of the
// file actions (fileacts.ts, clipboard.svelte.ts, ops.svelte.ts) and see what they really do:
// `$state(v)` is v, and an import without its extension is found as a .ts file. Pages that
// use it import the files with `await import()` after `useRunes()`.
import { register } from "node:module";

const HOOK = `
export async function resolve(spec, ctx, next) {
  try {
    return await next(spec, ctx);
  } catch (e) {
    if (spec.startsWith(".") && !spec.endsWith(".ts")) return next(spec + ".ts", ctx);
    throw e;
  }
}`;

export interface Stubs {
  location: { hash: string };
  store: Map<string, string>;
}

export function useRunes(): Stubs {
  register(`data:text/javascript,${encodeURIComponent(HOOK)}`);
  const g = globalThis as Record<string, unknown>;
  const state = (v?: unknown) => v;
  state.raw = (v?: unknown) => v;
  g.$state = state;
  const location = { hash: "" };
  g.location = location;
  const store = new Map<string, string>();
  g.sessionStorage = { setItem: (k: string, v: string) => void store.set(k, v), getItem: (k: string) => store.get(k) ?? null, removeItem: (k: string) => void store.delete(k) };
  return { location, store };
}
