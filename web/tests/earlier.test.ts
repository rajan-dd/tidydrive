// Earlier copies (backlog 19 items 3 and 4): which copies a card shows, and how they are drawn.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { createServer, type ViteDevServer } from "vite";
import type { Earlier } from "../src/earlier.ts";

const copy = (over: Partial<Earlier>): Earlier => ({
  id: 1, state: "done", created: 1_760_000_000, finished: 1_760_000_000, target: "Drives/Cam/2025-10-09", copied: 13569,
  linked: 0, message: "made-up end words", drive: "7e57d71e", label: "Cam", newest: false, leftOut: 9524, mayShow: true, lists: [], job: null, ...over,
});
const all = [copy({ id: 4, drive: "aaaa", label: "Test Drive", newest: true }), copy({ id: 3, newest: true }), copy({ id: 2 }), copy({ id: 1 })];

test("a drive's card shows its copies but the newest, which it has already", () => {
  assert.deepEqual(groupsOf(all, "7e57d71e", []).map((g) => g.copies.map((c) => c.id)), [[2, 1]]);
  assert.deepEqual(groupsOf(all, "aaaa", []), []);
});
test("drives that are not plugged in show every copy, the newest too, by drive", () => {
  assert.deepEqual(groupsOf(all, undefined, ["aaaa"]).map((g) => [g.label, g.copies.map((c) => c.id)]), [["Cam", [3, 2, 1]]]);
  assert.deepEqual(groupsOf(all, undefined, ["aaaa", "7e57d71e"]), []);
});
test("the facts of a copy in one line", () => {
  assert.equal(factsOf(copy({ linked: 12, madeBy: "Asha" })), "13,569 files copied · 12 as second names · 9,524 left out · by Asha");
});

const root = new URL("..", import.meta.url).pathname;
let vite: ViteDevServer;
let factsOf: typeof import("../src/earlier.ts").factsOf;
let groupsOf: typeof import("../src/earlier.ts").groupsOf;
let draw: (props: Record<string, unknown>, role?: string) => string;
before(async () => {
  vite = await createServer({ root, configFile: `${root}vite.config.ts`, logLevel: "error", appType: "custom", server: { middlewareMode: true, hmr: false, watch: null } });
  ({ factsOf, groupsOf } = (await vite.ssrLoadModule("/src/earlier.ts")) as typeof import("../src/earlier.ts"));
  const { render } = await vite.ssrLoadModule("svelte/server");
  const Card = (await vite.ssrLoadModule("/src/pages/EarlierCopies.svelte")).default;
  draw = (props, role = "owner") => render(Card, { props: { me: { role, owner: role === "owner" }, say() {}, given: all, ...props } }).body;
});
after(async () => {
  await vite?.close();
});

test("an earlier copy has its folder, its lists and the button for its left-out files", () => {
  const html = draw({ drive: "7e57d71e", given: [copy({ id: 2, lists: ["copied"] })] });
  for (const words of ["Earlier copies", "Drives › Cam › 2025-10-09", "9,524 left out", "Show the left-out files as second names", "/api/drives/copy/2/list/copied"]) assert.ok(html.includes(words), words);
});
test("while its job runs the line says how far it is, and Stop is there instead", () => {
  const html = draw({ drive: "7e57d71e", given: [copy({ id: 2, job: { id: 9, state: "running", doneFiles: 1200, files: 9524 } })] });
  assert.ok(html.includes("1,200 of 9,524") && html.includes("Stop") && !html.includes("as second names</button>"));
});
test("a copy whose folder is gone, the newest too, says so; only the owner can say where it is", () => {
  const gone = [copy({ id: 3, newest: true, folderGone: true }), copy({ id: 2 })];
  assert.deepEqual(groupsOf(gone, "7e57d71e", [])[0].copies.map((c) => c.id), [3, 2]);
  const html = draw({ drive: "7e57d71e", given: [gone[0]] });
  assert.ok(html.includes("not at this place any more") && html.includes("Its folder is now here"));
  assert.ok(!html.includes("as second names</button>"));
  const hers = draw({ drive: "7e57d71e", given: [gone[0]] }, "family");
  assert.ok(hers.includes("The owner can say where it is now") && !hers.includes("Its folder is now here"));
});
test("a viewer, or a drive with one copy, gets nothing", () => {
  assert.ok(!draw({ drive: "7e57d71e" }, "viewer").includes("Earlier"));
  assert.ok(!draw({ drive: "aaaa" }).includes("Earlier"));
});
