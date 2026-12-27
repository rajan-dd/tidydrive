// PAGES-17: the end of a job is told to the one who followed that job, and only then.
import assert from "node:assert/strict";
import { test } from "node:test";
import { useRunes } from "./runes.ts";

useRunes();
const g = globalThis as any;
g.window = new EventTarget();
g.document = { documentElement: { toggleAttribute() {} } };
const state: Record<string, Record<number, string>> = { files: { 1: "running", 2: "waiting" }, copy: { 1: "running", 2: "queued" } };
g.fetch = async (url: string, how?: { method?: string; body?: string }) => {
  const u = String(url);
  const kind = u.includes("/copy/") ? "copy" : "files";
  if (how?.method === "POST" && u.endsWith("/stop")) {
    state[kind]![JSON.parse(how.body!).id] = "stopped";
    return new Response(JSON.stringify({ ok: true, state: "stopped" }));
  }
  const job = (id: number) => ({ id, action: "copy", kind: "gather", state: state[kind]![id], message: "" });
  if (u.endsWith("/queue")) return new Response("[]");
  const one = u.match(/jobs\/(\d+)/);
  return new Response(JSON.stringify(one ? job(Number(one[1])) : { jobs: [job(2), job(1)] }));
};
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

for (const kind of ["files", "copy"]) {
  test(`PAGES-17: a second ${kind} job does not end the first one's dialog, and the first end is heard`, async () => {
    const store = await import(kind === "files" ? "../src/filejobs.svelte.ts" : "../src/copyjob.svelte.ts");
    const heard: number[] = [];
    store.follow(1, (j: { id: number }) => heard.push(j.id));
    await wait(100);
    state[kind]![2] = "stopped";
    store.follow(2);
    await wait(300);
    const early = [...heard];
    state[kind]![1] = "done";
    await wait(2500);
    assert.deepEqual({ early, end: heard }, { early: [], end: [1] });
  });
}
