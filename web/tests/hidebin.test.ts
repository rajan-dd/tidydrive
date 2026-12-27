// Unselect all and Hide Safe Bin folders (the pure parts). Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { useRunes } from "./runes.ts";
import { readFileSync } from "node:fs";
import { CLEARED, LOOKING, UNREAD, clearsTicks, dropHiddenTicks, hiddenTickKeys, hiddenWords, serverListing, hideKey, hidesNode, hideWhy, noteKey, panelsHideWhy, readHide, splitRows, tickAllWay, unselectButton, writeHide, type BinRow, type Store } from "../src/hidebin.ts";
import { Rules } from "../src/ticks.ts";

const folder = (id: number, mark: string, name = `F${id}`): BinRow & { name: string } => ({ kind: "folder", id, roll: { mark }, name });
const file = (id: number, state: string, name = `f${id}.jpg`): BinRow & { name: string } => ({ kind: "file", id, state, name });

test("hide filter: folders and files in the Safe Bin are hidden only while the switch is on", () => {
  const rows = [folder(1, "whole"), folder(2, "binned"), file(3, "only"), file(4, "binned"), file(5, "copy"), folder(6, "binned")];
  const off = splitRows(rows, false, false);
  assert.deepEqual(off.shown.map((r) => r.id), [1, 2, 3, 4, 5, 6], "off: everything shows, as before");
  assert.equal(off.folders + off.files, 0);
  const on = splitRows(rows, true, false);
  assert.deepEqual(on.shown.map((r) => r.id), [1, 3, 5]);
  assert.deepEqual(on.hidden.map((r) => r.id), [2, 4, 6]);
  assert.equal(on.folders, 2);
  assert.equal(on.files, 1);
  assert.equal(hiddenWords(on.folders, on.files), "Hidden: 2 folders and 1 file that wait in the Safe Bin");
  assert.equal(hiddenWords(3, 0), "Hidden: 3 folders that wait in the Safe Bin");
  assert.equal(hiddenWords(0, 1), "Hidden: 1 file that waits in the Safe Bin");
  assert.equal(hiddenWords(1, 0), "Hidden: 1 folder that waits in the Safe Bin");
  assert.equal(hiddenWords(0, 0), "", "nothing hidden: no line");
});

test("hide filter: never inside a folder that is itself in the Safe Bin", () => {
  const rows = [folder(2, "binned"), file(4, "binned")];
  const inside = splitRows(rows, true, true);
  assert.deepEqual(inside.shown.map((r) => r.id), [2, 4]);
  assert.equal(hiddenWords(inside.folders, inside.files), "");
});

test("hide filter: the open folder and the folders above it are never hidden in the tree", () => {
  const open = folder(7, "binned");
  const above = folder(8, "binned");
  const other = folder(9, "binned");
  const keep = new Set([8, 7]);
  assert.equal(hidesNode(open, true, keep), false, "the folder the person is in stays");
  assert.equal(hidesNode(above, true, keep), false, "a folder above it stays, or the open one could not be reached");
  assert.equal(hidesNode(other, true, keep), true);
  assert.equal(hidesNode(other, false, keep), false, "off: shown");
  assert.equal(hidesNode(other, true, keep, true), false, "below a kept binned folder: shown, the inside of the Safe Bin");
  assert.equal(hidesNode(folder(10, "partly"), true, keep), false, "a folder with a live file is never hidden");
});

/** A browser's storage in memory. */
function memory(): Store & { map: Map<string, string> } {
  const map = new Map<string, string>();
  return { map, getItem: (k) => map.get(k) ?? null, setItem: (k, v) => void map.set(k, v) };
}

test("the switch is remembered per person", () => {
  const store = memory();
  const asha = { name: "Asha" };
  const ravi = { name: "Ravi" };
  assert.equal(readHide(asha, store), false, "off when nothing is kept");
  writeHide(asha, true, store);
  assert.equal(readHide(asha, store), true);
  assert.equal(readHide(ravi, store), false, "another person keeps their own");
  assert.notEqual(hideKey(asha), hideKey(ravi));
  assert.ok(hideKey(asha).includes("Asha"));
  writeHide(asha, false, store);
  assert.equal(readHide(asha, store), false);
});

test("a browser that keeps nothing: off, and no error", () => {
  const throws: Store = {
    getItem: () => {
      throw new Error("SecurityError");
    },
    setItem: () => {
      throw new Error("QuotaExceededError");
    },
  };
  assert.doesNotThrow(() => writeHide({ name: "Asha" }, true, throws));
  assert.equal(readHide({ name: "Asha" }, throws), false);
  assert.equal(readHide({ name: "Asha" }, null), false, "no storage at all");
  assert.doesNotThrow(() => writeHide({ name: "Asha" }, true, null));
});

test("Unselect all: disabled with nothing ticked, the count when there is", () => {
  assert.deepEqual(unselectButton(0), { words: "Unselect all", disabled: true, why: "Nothing is ticked." });
  assert.deepEqual(unselectButton(3), { words: "Unselect all (3)", disabled: false, why: "" });
  assert.equal(unselectButton(1).words, "Unselect all (1)");
});

test("Tick all with the switch on ticks the open folder as one rule, with no unticks (review round 1)", () => {
  // Hidden rows on pages not loaded yet, or loaded: Tick all is the same as with the switch off.
  assert.equal(tickAllWay(false, false), "folder");
  const r = new Rules();
  if (tickAllWay(false, false) === "folder") r.set("Photos", true);
  assert.deepEqual([...r.include], ["Photos"]);
  assert.deepEqual([...r.exclude], [], "nothing hidden is unticked one by one");
  assert.equal(r.state("Photos/Old", true), "all", "a hidden binned folder is inside the tick; the server never takes Safe Bin items");
  // The name filter and the Safe Bin's own list keep ticking each row shown, as before.
  assert.equal(tickAllWay(true, false), "each");
  assert.equal(tickAllWay(false, true), "each");
});

test("turning the switch on clears ticks in the Archive, and says so", () => {
  assert.equal(clearsTicks(true, "archive", 2), true);
  assert.equal(clearsTicks(true, "archive", 0), false, "nothing ticked: nothing to clear");
  assert.equal(clearsTicks(false, "archive", 2), false, "turning it off never clears");
  assert.equal(clearsTicks(true, "drive:7E57D71E", 2), false, "ticks on a drive stay");
  assert.equal(clearsTicks(true, "bin", 1), false, "ticks in the Safe Bin stay");
  assert.equal(CLEARED, "Ticks on hidden rows were cleared, so nothing hidden stays ticked.");
});

test("the switch says why where it cannot hide anything", () => {
  assert.equal(hideWhy("archive", false), "");
  assert.equal(hideWhy("drive:7E57D71E", false), "This switch works in the Archive's lists only.");
  assert.equal(hideWhy("bin", false), "This switch works in the Archive's lists only.");
  assert.equal(hideWhy("archive", true), "The tree shows every folder. Switch to the list to hide what waits in the Safe Bin.");
});

test("a live row is never hidden, whatever its name (the server says which rows wait in the Safe Bin)", () => {
  const rows = [file(1, "only", "a.jpg"), folder(2, "only", "Spare"), file(3, "binned", "a.jpg")];
  assert.deepEqual(splitRows(rows, true, false).shown.map((r) => r.id), [1, 2]);
});

test("Two panels: the switch works while any panel on screen is an Archive list (review round 2)", () => {
  const archiveList = { place: "archive", mode: "list" };
  const drive = { place: "drive:7E57D71E", mode: "list" };
  const tree = { place: "archive", mode: "tree" };
  const bin = { place: "bin", mode: "list" };
  // Desktop: both panels are on screen; the active one does not decide alone.
  assert.equal(panelsHideWhy([drive, archiveList], 0, false), "", "the other panel still hides rows: the switch stays usable");
  assert.equal(panelsHideWhy([archiveList, tree], 1, false), "");
  assert.equal(panelsHideWhy([drive, bin], 0, false), "This switch works in the Archive's lists only.");
  assert.equal(panelsHideWhy([tree, drive], 1, false), "The tree shows every folder. Switch to the list to hide what waits in the Safe Bin.");
  // A phone shows one panel at a time: only the one shown counts.
  assert.equal(panelsHideWhy([drive, archiveList], 0, true), "This switch works in the Archive's lists only.");
  assert.equal(panelsHideWhy([drive, archiveList], 1, true), "");
});

test("the 'ticks were cleared' line goes at the next tick, folder change or mode change", () => {
  const at = noteKey(4, "folders/12|list");
  assert.equal(noteKey(4, "folders/12|list"), at, "nothing changed: it stays");
  assert.notEqual(noteKey(5, "folders/12|list"), at, "a new tick");
  assert.notEqual(noteKey(4, "folders/13|list"), at, "another folder");
  assert.notEqual(noteKey(4, "folders/12|tree"), at, "another mode");
});

// A made-up tree: 1 (the top) > 2 "Photos" > 3 "Old" (everything in it waits in the Safe Bin).
// File 10 in Photos waits there too; file 11 does not; file 30 is inside Old.
const chains: Record<number, number[]> = { 1: [1], 2: [1, 2], 3: [1, 2, 3] };
const listing = {
  above: async (dir: number) => chains[dir]!,
  // What the list of `dir` shows with the switch on; inside a binned folder nothing is left out.
  shows: async (dir: number) => new Set({ 1: ["d2"], 2: ["f11"], 3: ["f30"] }[dir]),
};
const tick = (key: string, kind: "file" | "folder", id: number, dir?: number, on = true) => ({ on, key, ref: { kind, id, dir, name: key } });

test("turning the switch on lets go of the ticks on hidden rows only", async () => {
  const ticks = [tick("Photos/a.jpg", "file", 10, 2), tick("Photos/b.jpg", "file", 11, 2), tick("Photos/Old", "folder", 3), tick("Photos", "folder", 2)];
  assert.deepEqual(await hiddenTickKeys(ticks, [2], listing), ["Photos/a.jpg", "Photos/Old"]);
});

test("a tick inside a binned folder goes, unless that folder is on show", async () => {
  const ticks = [tick("Photos/Old/c.jpg", "file", 30, 3)];
  assert.deepEqual(await hiddenTickKeys(ticks, [2], listing), ["Photos/Old/c.jpg"]);
  assert.deepEqual(await hiddenTickKeys(ticks, [3], listing), [], "its row is still there");
});

test("unticks are left alone, and a file tick with no known folder goes (the safe side)", async () => {
  const ticks = [tick("Photos/a.jpg", "file", 10, 2, false), tick("x.jpg", "file", 99)];
  assert.deepEqual(await hiddenTickKeys(ticks, [1], listing), ["x.jpg"]);
});

test("the lists come from the Folders screen's answers, which everyone who sees the folder may read", async () => {
  const asked: string[] = [];
  const row = (kind: "file" | "folder", id: number, binned = false) => (kind === "file" ? { kind, id, state: binned ? "binned" : "only" } : { kind, id, roll: { mark: binned ? "binned" : "only" } });
  const get = async <T>(url: string): Promise<T> => {
    asked.push(url);
    const page = Number(new URL(url, "http://x").searchParams.get("page"));
    if (url.includes("/rows")) return { pages: 2, rows: page ? [row("file", 8), row("file", 9, true)] : [row("folder", 7)] } as T;
    const binned = url.endsWith("/3");
    return { folder: row("folder", 2, binned), crumbs: [{ id: 1 }, { id: 2 }], children: [row("folder", 7), row("folder", 6, true)] } as T;
  };
  const listing = serverListing(get);
  assert.deepEqual(await listing.above(2), [1, 2]);
  assert.deepEqual([...(await listing.shows(2))], ["d7"]);
  assert.deepEqual(asked, ["/api/tree/2"], "no rows are read for a folder tick");
  assert.deepEqual([...(await listing.shows(2, true))], ["d7", "f8"]);
  assert.deepEqual(asked.slice(1), ["/api/tree/2/rows?page=0", "/api/tree/2/rows?page=1"]);
  assert.deepEqual([...(await listing.shows(3, true))], ["d7", "d6", "f8", "f9"], "inside a binned folder everything shows");
});

useRunes();
const { selection } = await import("../src/selection.svelte.ts");

/** The page's own selection with these ticks. */
function sel(ticks: ReturnType<typeof tick>[]) {
  selection.clear();
  for (const t of ticks) selection.set("archive", t.key, t.ref, t.on);
  return selection;
}
const keys = () => selection.list().filter((t) => t.on).map((t) => t.key);

const never = () => new Promise<never>(() => {});

test("the hidden ticks are dropped, and only those; a switch turned back drops none", async () => {
  const two = [tick("Photos/a.jpg", "file", 10, 2), tick("Photos/b.jpg", "file", 11, 2)];
  assert.equal(await dropHiddenTicks(sel(two), () => [2], listing, () => true), CLEARED);
  assert.deepEqual(keys(), ["Photos/b.jpg"]);
  assert.equal(await dropHiddenTicks(sel(two), () => [2], listing, () => false), "");
  assert.deepEqual(keys(), ["Photos/a.jpg", "Photos/b.jpg"]);
  assert.equal(await dropHiddenTicks(sel([two[1]!]), () => [2], listing, () => true), "", "nothing hidden: nothing said");
  assert.equal(selection.waiting, "");
});

test("a list that cannot be read keeps every tick and the actions waiting, and is tried again", async () => {
  const two = [tick("Photos/a.jpg", "file", 10, 2), tick("Photos/b.jpg", "file", 11, 2)];
  let fails = 2;
  const off = { above: listing.above, shows: (d: number) => (fails > 0 ? Promise.reject(new Error("off")) : listing.shows(d)) };
  const seen: string[] = [];
  const asked = dropHiddenTicks(sel(two), () => [2], off, () => true, () => true, async () => {
    seen.push(selection.waiting);
    assert.deepEqual(keys(), ["Photos/a.jpg", "Photos/b.jpg"]);
    fails = 0;
  });
  assert.equal(await asked, CLEARED);
  assert.ok(seen.length && seen.every((w) => w === UNREAD));
  assert.deepEqual(keys(), ["Photos/b.jpg"]);
  assert.equal(selection.waiting, "");
});

test("while the lists are read the ticks stay and the actions wait; a tick set meanwhile is kept", async () => {
  const two = [tick("Photos/a.jpg", "file", 10, 2), tick("Photos/b.jpg", "file", 11, 2)];
  const asked = dropHiddenTicks(sel(two), () => [2], listing, () => true);
  assert.deepEqual(keys(), ["Photos/a.jpg", "Photos/b.jpg"]);
  assert.equal(selection.waiting, LOOKING);
  selection.set("archive", "Photos/c.jpg", { kind: "file", id: 12, dir: 2, name: "c" }, true);
  const shown = { ...listing, shows: listing.shows };
  void shown;
  await asked;
  assert.equal(selection.waiting, "");
  assert.ok(!keys().includes("Photos/a.jpg"), "the hidden one went");
  assert.ok(keys().includes("Photos/b.jpg"));
});

test("Unselect all ends the waiting, and the answer that comes late changes nothing", async () => {
  let answer = () => {};
  const gate = new Promise<void>((r) => (answer = r));
  const slow = { above: listing.above, shows: async (d: number) => (await gate, listing.shows(d)) };
  const asked = dropHiddenTicks(sel([tick("Photos/a.jpg", "file", 10, 2)]), () => [2], slow, () => true);
  selection.clear();
  assert.equal(selection.waiting, "");
  selection.set("archive", "Photos/b.jpg", { kind: "file", id: 11, dir: 2, name: "b" }, true);
  assert.equal(selection.waiting, "", "a new tick after Unselect all waits for nothing");
  answer();
  assert.equal(await asked, "");
  assert.deepEqual(keys(), ["Photos/b.jpg"]);
});

test("a page that is left stops looking, and the actions wait for the next page's look", async () => {
  let stays = true;
  const asked = dropHiddenTicks(sel([tick("Photos/a.jpg", "file", 10, 2)]), () => [2], { above: listing.above, shows: never as never }, () => true, () => stays);
  void asked;
  stays = false;
  assert.equal(selection.waiting, LOOKING);
  assert.equal(await dropHiddenTicks(selection, () => [2], listing, () => true), CLEARED);
  assert.equal(selection.waiting, "");
});

test("another folder shown while the lists are read: judged by the folder now shown", async () => {
  let shown = [3];
  const asked = dropHiddenTicks(sel([tick("Photos/Old/c.jpg", "file", 30, 3)]), () => shown, listing, () => true);
  shown = [2];
  assert.equal(await asked, CLEARED);
  assert.deepEqual(keys(), []);
});

test("what was unticked inside a ticked folder stays unticked when the ticks come back", async () => {
  const ticks = [tick("Photos", "folder", 2), tick("Photos/b.jpg", "file", 11, 2, false)];
  await dropHiddenTicks(sel(ticks), () => [1], listing, () => true);
  assert.equal(selection.state("archive", "Photos", true), "some");
  assert.equal(selection.state("archive", "Photos/b.jpg", false), "none");
});

test("Folders and Two panels look at the ticks again when a folder in the Safe Bin is left", () => {
  for (const name of ["Folders", "TwoPanels"]) {
    const page = readFileSync(new URL(`../src/pages/${name}.svelte`, import.meta.url), "utf8");
    assert.match(page, /if \(clearsTicks\(hideBin, selection\.place, selection\.count\) && \(left \|\| selection\.looking\)\) void dropHidden\(\);/, name);
  }
});
