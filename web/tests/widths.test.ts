// The widths of the three sections of the Folders screen. Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { DEFAULT_WIDTHS, GAP, MIN_LIST, MIN_PANEL, MIN_TREE, STEP, clampWidth, fit, keyWidths, maxOf, readWidths, setWidth, widthNow, widthsKey, writeWidths } from "../src/widths.ts";

const mem = () => { const m = new Map<string, string>(); return { m, getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => { m.set(k, v); } }; };

test("a width is held to the minimum and to what leaves the others their minimum", () => {
  assert.equal(clampWidth("tree", 10, 1400, true), MIN_TREE);
  assert.equal(clampWidth("panel", 10, 1400, true), MIN_PANEL);
  assert.equal(clampWidth("tree", 5000, 1400, true), 1400 - 2 * GAP - MIN_LIST - MIN_PANEL);
  assert.equal(clampWidth("tree", 5000, 1400, false), 1400 - GAP - MIN_LIST);
  assert.equal(clampWidth("tree", 400, 1400, true), 400);
  assert.equal(clampWidth("tree", Number.NaN, 1400, true), MIN_TREE);
});

test("the other section's own width counts when it was widened", () => {
  assert.equal(clampWidth("tree", 5000, 1400, true, 500), 1400 - 2 * GAP - MIN_LIST - 500);
});

test("a stored width is made to fit a smaller window", () => {
  const w = fit({ tree: 700, panel: 600 }, 1280, true);
  assert.ok(w.tree! + w.panel! + MIN_LIST + 2 * GAP <= 1280);
  assert.deepEqual(fit(DEFAULT_WIDTHS, 1280, true), DEFAULT_WIDTHS);
  assert.equal(fit({ tree: 400, panel: 500 }, 1280, false).panel, 500);
});

test("arrows move the handle 16 px, the panel handle the other way, Home resets", () => {
  const w = { tree: 400, panel: 400 };
  assert.equal(keyWidths(w, "tree", "ArrowRight", 400, 1400, true, 400)!.tree, 400 + STEP);
  assert.equal(keyWidths(w, "tree", "ArrowLeft", 400, 1400, true, 400)!.tree, 400 - STEP);
  assert.equal(keyWidths(w, "panel", "ArrowLeft", 400, 1400, true, 400)!.panel, 400 + STEP);
  assert.equal(keyWidths(w, "panel", "ArrowRight", 400, 1400, true, 400)!.panel, 400 - STEP);
  assert.equal(keyWidths(w, "tree", "ArrowLeft", MIN_TREE, 1400, true, 400)!.tree, MIN_TREE);
  assert.deepEqual(keyWidths(w, "tree", "Home", 400, 1400, true, 400), { tree: null, panel: 400 });
  assert.equal(keyWidths(w, "tree", "a", 400, 1400, true, 400), null);
});

test("setWidth keeps the other one", () => {
  assert.deepEqual(setWidth({ tree: null, panel: 350 }, "tree", 450, 1400, true, 350), { tree: 450, panel: 350 });
});

test("widths are stored per person", () => {
  const s = mem();
  writeWidths({ name: "Sam" }, { tree: 420, panel: null }, s);
  assert.ok(s.m.has("tidydrive.folder-widths.Sam"));
  assert.equal(widthsKey({ name: "Ann" }), "tidydrive.folder-widths.Ann");
  assert.deepEqual(readWidths({ name: "Sam" }, s), { tree: 420, panel: null });
  assert.deepEqual(readWidths({ name: "Ann" }, s), DEFAULT_WIDTHS);
});

test("a storage that throws, or holds rubbish, gives the default", () => {
  const bad = { getItem: () => { throw new Error("no"); }, setItem: () => { throw new Error("no"); } };
  assert.deepEqual(readWidths({ name: "Sam" }, bad), DEFAULT_WIDTHS);
  assert.doesNotThrow(() => writeWidths({ name: "Sam" }, { tree: 1, panel: 1 }, bad));
  const s = mem(); s.m.set(widthsKey({ name: "Sam" }), "{nope");
  assert.deepEqual(readWidths({ name: "Sam" }, s), DEFAULT_WIDTHS);
  s.m.set(widthsKey({ name: "Sam" }), '{"tree":"x","panel":-3}');
  assert.deepEqual(readWidths({ name: "Sam" }, s), DEFAULT_WIDTHS);
  assert.deepEqual(readWidths({ name: "Sam" }, null), DEFAULT_WIDTHS);
});

test("a held key steps from the width set last, not from the late measured one (hotfix-ui3 3)", () => {
  assert.equal(widthNow({ tree: 400, panel: null }, "tree", 416), 400);
  assert.equal(widthNow({ tree: null, panel: null }, "tree", 416), 416);
});

test("End makes a section the widest (hotfix-ui3 7)", () => {
  const w = keyWidths(DEFAULT_WIDTHS, "tree", "End", 400, 1896, true, 500);
  assert.equal(w?.tree, maxOf("tree", 1896, true, 500));
});
