// One name for one button (review round 1, UI SHOULD 1): "Unselect all" everywhere. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const src = (f: string) => readFileSync(new URL(`../src/${f}`, import.meta.url), "utf8");

test("the action bar, Help, the mouse list and both palettes say Unselect all, never Clear ticks", () => {
  for (const f of ["pages/ActionBar.svelte", "keytable.ts", "mouse.ts", "pages/Folders.svelte", "pages/TwoPanels.svelte", "pages/ViewBar.svelte"]) {
    assert.ok(!src(f).includes("Clear ticks"), `${f} still says Clear ticks`);
  }
  assert.match(src("keytable.ts"), /"clear-marks": \{ keys: \["Alt\+U"\], what: "Unselect all/);
  assert.match(src("pages/ActionBar.svelte"), /<Icon name="close" \/><span class="word">Unselect all<\/span><\/button>/);
  assert.match(src("pages/Folders.svelte"), /name: "Unselect all", key: keyWords\("clear-marks"\)/);
  assert.match(src("pages/TwoPanels.svelte"), /name: "Unselect all", key: keyWords\("clear-marks"\)/);
});

test("Tick all keeps one name: no 'Tick all shown' for hidden Safe Bin rows", () => {
  assert.ok(!src("pages/Folders.svelte").includes("Tick all shown"));
  assert.doesNotMatch(src("pages/Panel.svelte"), /binWords\)/, "the hidden rows are not a filter for Tick all");
});
