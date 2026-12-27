// The Immich "To delete" page (T15, ROUTE-PLAN-IMMICH sections 2 and 5). Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { copiesLine, deleteWant, keyLine, tickedRefs, type ImmichList } from "../src/immich.ts";

const page = readFileSync(new URL("../src/pages/Immich.svelte", import.meta.url), "utf8");
const app = readFileSync(new URL("../src/App.svelte", import.meta.url), "utf8");

const list: ImmichList = {
  album: { items: 3, given: 3, readAt: 0 },
  ready: [
    { ref: "f12", path: "Photos/Trip 2019/a.jpg", immichName: "a.jpg", size: 10, copies: 1, motion: false, listed: { id: "f12", size: 10, mtime_ns: "1797783156000000001", ino: "5", hash: null } },
    { ref: "f13", path: "Photos/Trip 2019/0.jpg", immichName: "0.jpg", size: 10, copies: 0, motion: true, listed: { id: "f13", size: 10, mtime_ns: "1797783156000000002", ino: "6", hash: "ab" } },
  ],
  refused: [{ shown: "/mnt/archive/Owner/Private/notes.txt", why: "This is in a folder hidden from family." }],
  notGiven: 0,
  words: [],
};

test("the key field is a password field that is never filled from an answer", () => {
  const field = page.match(/<input type="password"[^>]*>/)?.[0] ?? "";
  assert.ok(field.includes('autocomplete="new-password"') && field.includes('spellcheck="false"'), field);
  assert.ok(field.includes("bind:value={newKey}"), field);
  // newKey is only ever set to "" by the page; nothing from the server goes into it.
  for (const m of page.matchAll(/newKey = ([^;]+);/g)) assert.ok(['""', '$state("")'].includes(m[1]!), m[0]);
  assert.ok(!/keyEnd\s*[^}]*newKey|newKey\s*=\s*s\./.test(page));
});

test("the page offers Delete only for ready items, through the normal Delete", () => {
  assert.deepEqual(tickedRefs(list, new Set(["f13", "f99"])), [{ place: "archive", id: "f13" }]);
  const want = deleteWant(list, new Set(["f12", "f13"]), () => {});
  assert.deepEqual(want?.things, [{ place: "archive", id: "f12" }, { place: "archive", id: "f13" }]);
  assert.equal(want?.words, "2 files from Immich's 'To delete' album");
  assert.equal(want?.why, "");
  assert.equal(deleteWant(list, new Set(), () => {}), null);
  // The refused list has no tick and no Delete.
  const refused = page.slice(page.indexOf("{#if list.refused.length}"), page.indexOf("</section>", page.indexOf("{#if list.refused.length}")));
  assert.ok(refused.includes("f.why"), refused);
  assert.ok(!refused.includes("checkbox") && !refused.includes("remove"));
  assert.ok(page.includes("ops.del(want)"));
});

test("the words of the key, copies and the motion video", () => {
  assert.equal(keyLine({ address: "", archiveFolder: "/mnt/archive", keySet: false, keyEnd: "" }), "Key: not set");
  assert.equal(keyLine({ address: "", archiveFolder: "/mnt/archive", keySet: true, keyEnd: "-key" }), "Key: set (ends …-key)");
  assert.equal(copiesLine(list.ready[0]!), "The last scan found another copy outside this list; the Delete Plan says which copy stays.");
  assert.ok(copiesLine(list.ready[1]!).endsWith("Its motion video is a separate file and stays in the Archive."));
  assert.ok(page.includes("{UNENCRYPTED}"), "the page says the key travels unencrypted (ruling 2)");
});

test("the page is the owner's only", () => {
  assert.ok(app.includes('parts[0] === "immich" && me?.owner'));
  assert.ok(!/FAMILY_PAGES = \[[^\]]*immich/.test(app));
});

import { afterWords, forgetEnabled } from "../src/immich.ts";
const dialog = readFileSync(new URL("../src/pages/DeleteDialog.svelte", import.meta.url), "utf8");

test("Forget can be pressed when the settings could not be read (UI M1)", () => {
  assert.equal(forgetEnabled(null, true, false), true);
  assert.equal(forgetEnabled(null, false, false), false);
  assert.equal(forgetEnabled({ address: "", archiveFolder: "/mnt/archive", keySet: false, keyEnd: "" }, false, false), false);
  assert.equal(forgetEnabled({ address: "http://127.0.0.1:2283", archiveFolder: "/mnt/archive", keySet: true, keyEnd: "-key" }, false, true), false);
  assert.ok(page.includes("disabled={!forgetEnabled(settings, unreadable, busy)}"));
  assert.match(page, /catch \(e\) \{\s*problem = problemText\(e\);\s*unreadable = true;/);
});

test("'take them out of the album' only after every chosen file moved (safety S2)", () => {
  assert.ok(afterWords({ whole: true, text: "Moved 2 files." }).startsWith("Immich will show these as offline"));
  const part = afterWords({ whole: false, text: "Stopped after 3 of 40 files." });
  assert.ok(part.startsWith("Stopped after 3 of 40 files.") && !part.includes("offline"), part);
  // The dialog says how the delete ended: a job only whole when done with nothing left.
  assert.ok(dialog.includes('want.after?.({ whole: job.state === "done" && !job.skipped && job.doneFiles >= job.files, text: job.message })'));
  assert.ok(dialog.includes("want.after?.({ whole: o.moved_items > 0 && !o.stopped && o.skipped.length === 0, text: o.text })"));
});

test("the delete carries what the list showed (safety MUST 7)", () => {
  const want = deleteWant(list, new Set(["f13"]), () => {});
  assert.deepEqual(want?.listed, [list.ready[1]!.listed]);
  assert.ok(dialog.includes("...(want.listed?.length ? { listed: want.listed } : {})"));
});

test("the Forget dialog is named, Keep comes first and has the focus (UI S5)", () => {
  const d = page.slice(page.indexOf("<dialog bind:this={forgetting}"));
  assert.ok(d.includes('aria-labelledby="forget-title"') && d.includes('id="forget-title"'), d);
  assert.ok(d.includes('<form method="dialog">'));
  const keep = d.indexOf(">Keep</button>");
  const forget = d.indexOf(">Forget</button>");
  assert.ok(keep > 0 && forget > keep, "Keep comes before Forget");
  const keepTag = d.slice(d.lastIndexOf("<button", keep), keep);
  assert.ok(keepTag.includes("autofocus") && keepTag.includes('value="keep"') && !keepTag.includes('type="button"'), keepTag);
});

import { albumWords, shownLabel, MAKE_A_KEY } from "../src/immich.ts";
const more = readFileSync(new URL("../src/pages/More.svelte", import.meta.url), "utf8");

test("the album line and the label of a refused item (T15 NIT 8)", () => {
  assert.equal(albumWords(list), "3 in the album: 2 ready to delete · 1 TidyDrive leaves alone (why below)");
  assert.equal(albumWords({ ...list, album: { items: 0, given: 0, readAt: 0 }, ready: [], refused: [] }), "The 'To delete' album is empty.");
  assert.equal(shownLabel("/mnt/archive/a.jpg"), "Immich path");
  assert.equal(shownLabel("a.jpg"), "Immich file name");
  assert.ok(MAKE_A_KEY.includes("album.read") && page.includes("{MAKE_A_KEY}"));
});

test("Test and Read show that they are asking (SHOULD 4)", () => {
  assert.ok(page.includes('aria-busy={asking === "test"}') && page.includes('aria-busy={asking === "read"}'));
});

test("the lists scroll in their own box, with tick all and none, and no solid red (SHOULD 6, 7)", () => {
  assert.equal(page.match(/class="plain long"/g)?.length, 2);
  assert.ok(page.includes("Tick all</button>") && page.includes("Tick none</button>"));
  assert.ok(page.includes('class="quiet danger" disabled={busy || ticked.size === 0}'));
});

test("the Immich tile has not the Safe Bin's icon (NIT 9)", () => {
  assert.ok(!more.includes('at: "immich", icon: "bin"'));
});
