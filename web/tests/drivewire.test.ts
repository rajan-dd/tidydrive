// T8 (planning BT.1 4; brief 18 "What the person gets"): file actions on a drive. The route a
// Copy, a Move or a drop takes, the words of a greyed control, the hand-off to Copy to Archive,
// and that the pages' button, key and drag really go through them. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import {
  ALLOW_FIRST,
  CHOOSE_KEY,
  FORMAT_READ_ONLY,
  TWO_DRIVES_COPY,
  TWO_DRIVES_MOVE,
  folderRef,
  handToArchive,
  lockedWhy,
  routeOf,
  takeHanded,
} from "../src/drivewire.ts";

const src = (name: string) => readFileSync(new URL(`../src/${name}`, import.meta.url), "utf8");
const cam = "drive:7e57d71e";
const other = "drive:0bbe0bbe";

test("with Allow changes off every change on a drive is greyed with the words of 03 section 5", () => {
  assert.equal(lockedWhy("archive", undefined), "");
  assert.equal(lockedWhy(cam, { writable: true, open: true, canAllowChanges: false }), "");
  assert.equal(lockedWhy(cam, { writable: false, open: true, canAllowChanges: true }), ALLOW_FIRST);
  assert.equal(lockedWhy(cam, { writable: false, open: true, canAllowChanges: false }), FORMAT_READ_ONLY);
  assert.equal(lockedWhy(cam, undefined), ALLOW_FIRST);
  assert.equal(ALLOW_FIRST, "Allow changes on this drive first (More > Drives and shares).");
});

test("Copy from a drive into an Archive folder is Copy to Archive with that folder and the choice", () => {
  const r = routeOf("copy", cam, { things: [{ place: cam, rel: "6161" }, { place: cam, rel: "6262" }] }, { place: "archive", id: "d42" });
  assert.deepEqual(r, { kind: "to-archive", place: cam, pick: { include: ["6161", "6262"], exclude: [] }, into: 42 });
  // No folder named (Folders' Copy button): the dialog opens and the owner picks.
  const r2 = routeOf("copy", cam, { things: [{ place: cam, rel: "6161" }] }, null);
  assert.equal(r2.kind, "to-archive");
  assert.equal(r2.kind === "to-archive" && r2.into, null);
});

test("between two different drives: refused in words; inside one drive and the rest: the file actions", () => {
  assert.deepEqual(routeOf("copy", cam, { things: [] }, { place: other, rel: "" }), { kind: "refused", words: TWO_DRIVES_COPY });
  assert.deepEqual(routeOf("move", cam, { things: [] }, { place: other, rel: "" }), { kind: "refused", words: TWO_DRIVES_MOVE });
  assert.ok(TWO_DRIVES_COPY.endsWith("Nothing was changed."));
  assert.deepEqual(routeOf("copy", cam, { things: [] }, { place: cam, rel: "" }), { kind: "files" });
  assert.deepEqual(routeOf("move", cam, { things: [] }, { place: "archive", id: "d1" }), { kind: "files" });
  assert.deepEqual(routeOf("copy", "archive", { things: [] }, { place: cam, rel: "" }), { kind: "files" });
  assert.deepEqual(folderRef("archive", 7, ""), { place: "archive", id: "d7" });
  assert.deepEqual(folderRef(cam, 0, "4361"), { place: cam, rel: "4361" });
});

test("the hand-off reaches the Drives page once, with the drive, the choice and the folder", () => {
  const box = new Map<string, string>();
  const store = { setItem: (k: string, v: string) => void box.set(k, v), getItem: (k: string) => box.get(k) ?? null, removeItem: (k: string) => void box.delete(k) };
  const r = routeOf("copy", cam, { things: [{ place: cam, rel: "6161" }] }, { place: "archive", id: "d42" });
  assert.equal(r.kind, "to-archive");
  if (r.kind !== "to-archive") return;
  assert.equal(handToArchive(store, r, "Archive > Photos"), "#/drives");
  assert.ok(box.has(CHOOSE_KEY));
  assert.deepEqual(takeHanded(store), { place: cam, pick: { include: ["6161"], exclude: [] }, into: { dir: 42, shown: "Archive > Photos" } });
  assert.equal(takeHanded(store), null, "taken once");
  // An old hand-off (ticks only, before T8) still opens with everything picked as before.
  box.set(CHOOSE_KEY, JSON.stringify({ place: cam, pick: { include: ["61"], exclude: [] } }));
  assert.deepEqual(takeHanded(store), { place: cam, pick: { include: ["61"], exclude: [] }, into: null });
  // Without storage: the Drives page still opens.
  assert.equal(handToArchive(null, r), "#/drives");
});

test("the wiring: Two panels' Copy button and F5, its Move, and every drop go through the route", () => {
  const panels = src("pages/TwoPanels.svelte");
  assert.match(panels, /function copyIt\(\) \{\s*if \(!chosen \|\| routed\("copy"\)\) return;/);
  assert.match(panels, /function moveIt\(\) \{\s*if \(!chosen\) return;[\s\S]{0,140}?return;\s*\}\s*if \(routed\("move"\)\) return;/);
  assert.match(panels, /chosenRoute\(action, chosen, thereRef\)/);
  assert.match(panels, /location\.hash = handToArchive\(sessionOrNull\(\), r, words\)/);
  assert.match(panels, /key: keyWords\("file-copy"\), run: copyIt/, "F5 runs copyIt");
  assert.match(panels, /copy=\{copyIt\}/, "the Copy button runs copyIt");
  assert.match(panels, /\{locked\}/, "the tools get the greyed words");
  const acts = src("fileacts.ts");
  const drop = acts.slice(acts.indexOf("export function dropped"));
  assert.match(drop, /chosenRoute\(action, d, to\)/, "a drop is routed");
  assert.match(drop, /location\.hash = handToArchive\(sessionOrNull\(\), r\)/);
  assert.ok(drop.indexOf("handToArchive") < drop.indexOf("ops.ask("), "Copy to Archive before the file actions' dialog");
});

test("the wiring: Folders' Copy button, a drive row's drag and the tree's drop on an Archive folder", () => {
  const folders = src("pages/Folders.svelte");
  assert.match(folders, /function copyIt\(\) \{\s*if \(!chosen \|\| gate\.copy \|\| \(!current && !placeId\) \|\| routed\("copy"\)\) return;/);
  assert.match(folders, /chosenRoute\(action, chosen, null\)/);
  assert.match(folders, /dragFrom\(\(\) => driveDrag\(r\)\)/, "drive rows can be dragged");
  assert.match(folders, /const dropRef = \(n: TreeNode \| null \| undefined\) =>\s*n && !whyMay\(me, "into", folderFacts\(n\)\) \? archiveRef\("folder", n\.id\) : null/, "Archive folders take a drop from a drive");
  assert.match(folders, /if \(mayAct\(me\)\) dropped\(ctx, d, action, to\)/);
  assert.match(folders, /\{locked\}/, "the tools get the greyed words");
});

test("the wiring: the Drives page opens Copy to Archive with the handed folder and choice", () => {
  const drives = src("pages/Drives.svelte");
  assert.match(drives, /const wanted = takeHanded\(store\)/);
  assert.match(drives, /copier\?\.makePlan\(handed, wanted\.into\)/);
  const dialog = src("pages/CopyToArchive.svelte");
  assert.match(dialog, /export async function makePlan\(handed\?: Choice, handedInto\?/);
  assert.match(dialog, /into = handedInto \? \{ dir: handedInto\.dir/);
  assert.match(dialog, /Files the Archive already holds are not copied again/, "one plain line on files the Archive holds");
});

test("FileTools greys every change with the words, and keeps Copy (from a drive) and Delete", () => {
  const tools = src("pages/FileTools.svelte");
  for (const label of ["Move…", "Rename…", "New folder", "New file", "Upload…"]) {
    const at = tools.indexOf(`aria-label="${label}"`);
    const button = tools.slice(tools.lastIndexOf("<button", at), at);
    assert.ok(/disabled=\{!!(why\.(move|rename)|intoWhy)\}/.test(button), `${label} is greyed when locked: ${button}`);
  }
  // The place's words first, then the person's (may.ts); a locked drive greys all of them.
  assert.match(tools, /const why = \$derived\(\{ move: locked \|\| noChange \|\| asked\.move, rename: locked \|\| noRename \|\| asked\.rename \}\)/);
  assert.match(tools, /const intoWhy = \$derived\(locked \|\| noInto\)/);
});
