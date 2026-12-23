// Unselect all and Hide Safe Bin folders (the pure parts). Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { CLEARED, clearsTicks, hiddenWords, hideKey, hidesNode, hideWhy, noteKey, panelsHideWhy, readHide, splitRows, tickAllWay, unselectButton, writeHide, type BinRow, type Store } from "../src/hidebin.ts";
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
  assert.equal(CLEARED, "Ticks were cleared, so nothing hidden stays ticked.");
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
