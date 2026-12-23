// The Copy to Archive result card (UI review round 3, R3-1; planning, 20 Dec 12:32, ruling 1):
// a copy that could not read or copy everything ends done, but the card is never the plain
// green "finished" look, and it always offers the list of files not copied that its own words
// point to. The card is drawn here as the server draws it (Svelte's server render, through
// Vite), with made-up job data. Run: npm run -s test
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { readFileSync } from "node:fs";
import { createServer, type ViteDevServer } from "vite";

const root = new URL("..", import.meta.url).pathname;
let vite: ViteDevServer;
let draw: (copy: Record<string, unknown>, role?: string) => string;

before(async () => {
  vite = await createServer({
    root,
    configFile: `${root}vite.config.ts`,
    logLevel: "error",
    appType: "custom",
    server: { middlewareMode: true, hmr: false, watch: null },
  });
  const { render } = await vite.ssrLoadModule("svelte/server");
  const Card = (await vite.ssrLoadModule("/src/pages/CopyToArchive.svelte")).default;
  draw = (copy, role = "owner") =>
    render(Card, {
      props: {
        me: { role, owner: role === "owner" },
        part: { key: "share:0123456789abcdef" },
        label: "Old PC dump",
        copy: { id: 41, target: "Photos", message: "made-up end words", picked: true, failed: 0, ...copy },
        say() {},
        reload: async () => {},
        pressed() {},
      },
    }).body;
});
after(async () => {
  await vite?.close();
});

// The Icon drawings, as Icon.svelte has them.
const CHECK = 'd="M5 12.5 10 17.5 19.5 7"';
const WARN = 'd="M12 4 21 19.500H3z"';
const card = (html: string) => {
  const m = html.match(/<div class="([^"]*\bended\b[^"]*)" role="status">([\s\S]*?)<\/div>/);
  assert.ok(m, `no result card in ${html}`);
  const h3 = m[2].match(/<h3[^>]*>([\s\S]*?)<\/h3>/)![1];
  return { classes: m[1].split(/\s+/), heading: h3.replace(/<[^>]*>/g, "").trim(), h3, body: m[2] };
};
const NOT_COPIED = 'href="/api/drives/copy/41/list/not-copied"';

test("a done share copy with unreadable folders: amber, a warn sign, a heading that says so, and the list", () => {
  for (const extra of [{ picked: true }, { picked: false, listsKept: true }]) {
    for (const role of ["owner", "family"]) {
      const c = card(draw({ state: "done", unread: 2, failed: 0, notCopied: true, ...extra }, role));
      assert.ok(!c.h3.includes(CHECK), `no tick: ${c.h3}`);
      assert.ok(c.h3.includes(WARN), `a warn sign: ${c.h3}`);
      assert.notEqual(c.heading, "Copy to Archive finished");
      assert.equal(c.heading, "Copy to Archive finished, but not everything was read");
      assert.ok(c.classes.includes("warn"), `not the plain look: ${c.classes}`);
      assert.ok(c.body.includes(NOT_COPIED), `the list its words point to: ${c.body}`);
    }
  }
});

test("an old job without the server's flag: unread alone still gives the amber card and the list", () => {
  const c = card(draw({ state: "done", unread: 2, failed: 0 }));
  assert.ok(c.classes.includes("warn"));
  assert.ok(c.body.includes(NOT_COPIED));
});

test("folders passed by (too deep, another disk) with nothing unread: not the plain look, and the list", () => {
  const c = card(draw({ state: "done", unread: 0, failed: 0, notCopied: true }));
  assert.ok(!c.h3.includes(CHECK), c.h3);
  assert.ok(c.h3.includes(WARN), c.h3);
  assert.equal(c.heading, "Copy to Archive finished, but not everything was copied");
  assert.ok(c.classes.includes("warn"));
  assert.ok(c.body.includes(NOT_COPIED));
});

test("a whole copy keeps the plain finished card, with no list of files not copied", () => {
  const c = card(draw({ state: "done", unread: 0, failed: 0, notCopied: false }));
  assert.ok(c.h3.includes(CHECK), c.h3);
  assert.equal(c.heading, "Copy to Archive finished");
  assert.ok(!c.classes.includes("warn"), String(c.classes));
  assert.ok(!c.body.includes(NOT_COPIED));
});

test("a copy that stopped or failed keeps its own words, and offers the list when there is one", () => {
  assert.equal(card(draw({ state: "stopped", unread: 0, failed: 0, notCopied: false })).heading, "Copy to Archive stopped");
  const f = card(draw({ state: "failed", unread: 0, failed: 3, notCopied: true }));
  assert.equal(f.heading, "Copy to Archive did not finish");
  assert.ok(f.classes.includes("failed"));
  assert.ok(f.body.includes(NOT_COPIED));
});

// UI review round 3, R3-2: "Stop counting" was asked for, so its end is not shown as bad, and a
// family member is not sent to the folder picker (which would start the count again).
test("a count the person stopped is not bad and never opens the folder picker", async () => {
  const { afterRefusedPlan } = await import("../src/sharecopy.ts");
  for (const family of [true, false]) {
    assert.deepEqual(afterRefusedPlan({ stopped: true, into: false, family }), { bad: false, pick: false });
  }
  // Any other refusal is as before: bad, and a family member with no folder yet picks one.
  assert.deepEqual(afterRefusedPlan({ stopped: false, into: false, family: true }), { bad: true, pick: true });
  assert.deepEqual(afterRefusedPlan({ stopped: false, into: true, family: true }), { bad: true, pick: false });
  assert.deepEqual(afterRefusedPlan({ stopped: false, into: false, family: false }), { bad: true, pick: false });
  // The page uses it: Stop sets the flag, the refused Plan's catch asks afterRefusedPlan.
  const page = readFileSync(new URL("../src/pages/CopyToArchive.svelte", import.meta.url), "utf8");
  const stop = page.slice(page.indexOf("async function stopCount"), page.indexOf("// A choice and a folder"));
  assert.match(stop, /stopped = true/);
  const refused = page.slice(page.indexOf("} catch (e) {\n      // A refused Plan"), page.indexOf("} finally {\n      unwatch();"));
  assert.match(refused, /afterRefusedPlan\(\{ stopped, into: !!into, family: me\.role === "family" \}\)/);
  assert.match(refused, /say\(problemText\(e\), then\.bad\);/);
  assert.match(refused, /if \(then\.pick\) picking = true;/);
  assert.ok(!refused.includes('me.role === "family") picking = true'), refused);
});
