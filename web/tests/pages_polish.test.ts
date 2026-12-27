// Small page fixes: the way in to shares, the palette on a share, the viewer's words, help rows,
// the Delete title, the Copy to Archive boxes. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { MOUSE } from "../src/mouse.ts";
import { buildMenu, ON_A_SHARE } from "../src/rowmenu.ts";
import { driveChip } from "../src/topbar.ts";
import { useRunes } from "./runes.ts";

useRunes();
const { leftWords } = await import("../src/places.svelte.ts");
const src = (f: string) => readFileSync(new URL(`../src/${f}`, import.meta.url), "utf8");

test("family with shares and no drive have a way in from the top bar", () => {
  assert.equal(driveChip(2, 1, false)?.text, "Drives · 2");
  assert.equal(driveChip(0, 3, false)?.text, "Shares · 3");
  assert.equal(driveChip(0, 3, true), null, "the owner has More");
  assert.equal(driveChip(0, 0, false), null);
  assert.ok(src("App.svelte").includes("driveChip(drives, shares"));
});

test("the palettes offer no Delete on a share, and the row menu shows no key there", () => {
  assert.ok(src("pages/Folders.svelte").includes('(me.owner && !onShare(placeId)) || mayChange ? [{ name: "Delete what is ticked'));
  assert.ok(src("pages/TwoPanels.svelte").includes('me?.owner && !onShare(p.sides[p.active].place) ? [{ name: "Delete what is ticked'));
  const me = { owner: true, role: "owner", ownerName: "Sam" } as const;
  const menu = (placeWhy: string) => buildMenu({ me, n: 1, words: "'a.jpg'", placeWhy, folderWords: "", clip: null }).find((x) => x.id === "delete")!;
  assert.equal(menu(ON_A_SHARE).key, undefined);
  assert.equal(menu("").key, "file-delete");
});

test("a viewer who opens a link to a connected share is told why, not that it is not connected", () => {
  const share = { id: "share:x", name: "Old PC dump", kind: "share" as const, state: "connected", open: false, writable: false, message: "Only the owner and family can open shares. You can see their names." };
  assert.equal(leftWords(share, share.name), share.message);
  assert.equal(leftWords({ ...share, state: "disconnected", message: "Disconnected." }, share.name), "Old PC dump is not connected now.");
});

test("the help has rows for the Immich page", () => {
  const rows = MOUSE.filter((r) => r.page === "Immich");
  assert.ok(rows.length >= 3 && rows.every((r) => r.parts.includes("more") && r.who === "owner"), String(rows.length));
});

test("the Delete dialog's title is not cut on a narrow screen", () => {
  const css = src("pages/DeleteDialog.svelte");
  assert.ok(!/\.top h1 \{[^}]*nowrap/.test(css) && /\.top \{[^}]*flex-wrap: wrap/.test(css));
});

test("the counting box speaks once, takes and gives back the focus; a stopped copy is not green (R3-3, R3b-1)", () => {
  const page = src("pages/CopyToArchive.svelte");
  assert.ok(!page.includes('class="box counting" role="status"'));
  assert.ok(page.includes("stopButton?.focus()") && page.includes("back?.focus()"));
  assert.ok(page.includes('ended.state === "stopped"') && /class=\{\["box", "ended"[^\]]*"stopped"/.test(page));
});

test("what a drive's Safe Bin is, is said behind the ? too, as a phone has no tooltip (T8 R2-3)", () => {
  const page = src("pages/SafeBin.svelte");
  const lead = page.slice(page.indexOf('<p class="lead">'), page.indexOf("</p>", page.indexOf('<p class="lead">')));
  assert.ok(lead.includes("a drive has no restore points"), lead);
});
