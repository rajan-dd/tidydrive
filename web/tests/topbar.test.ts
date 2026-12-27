// Item 16, parts 2 to 4: the warning sign in the top bar, the Hide Safe Bin folders toggle,
// Unselect all, and the switch for the panel on the right. The pure parts. Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { unselectButton } from "../src/hidebin.ts";
import { barOwner, greenWords, hideButton, PANE_STORE, paneButton, paneKey, paneShown, paneWhy, readPane, unselectBar, warnChip, writePane, type Store } from "../src/topbar.ts";

const line = (o: Partial<{ text: string; keepers_missing: number; held: number }>) => ({ text: "Every file still has a verified copy · 3 only-copies in the Bin · nothing is due to go for good", keepers_missing: 0, held: 0, ...o });
const LOST = "2 items in the Safe Bin lost the copy that was kept · 3 only-copies in the Bin · nothing is due to go for good";

test("the red line becomes a warning sign with the count; its full words are its tooltip and its name", () => {
  const w = warnChip(line({ text: LOST, keepers_missing: 2 }));
  assert.ok(w);
  assert.equal(w.count, 2);
  assert.equal(w.words, LOST);
  assert.equal(w.label, `${LOST}. Open the Safe Bin.`);
  assert.equal(w.href, "#/safebin", "where the line went before");
});

test("held items make the sign too, and are said", () => {
  const w = warnChip(line({ held: 1 }));
  assert.ok(w);
  assert.equal(w.count, 1);
  assert.equal(w.words, `${line({}).text} · 1 item held to look at`);
  const both = warnChip(line({ text: LOST, keepers_missing: 2, held: 3 }));
  assert.equal(both?.count, 5, "the sign counts both: neither number hides the other");
  assert.equal(both?.words, `${LOST} · 3 items held to look at`);
});

test("all well: no sign; the green line stays as it was", () => {
  assert.equal(warnChip(line({})), null);
  assert.equal(warnChip(null), null);
});

test("Unselect all in the top bar: an icon with the count, greyed with its reason when nothing is ticked", () => {
  assert.deepEqual(unselectBar(0), { label: "Unselect all", count: "", disabled: true, tip: "Nothing is ticked." });
  assert.deepEqual(unselectBar(3), { label: "Unselect all (3)", count: "3", disabled: false, tip: "Untick everything that is ticked" });
});

test("Hide Safe Bin folders as a toggle: one name, pressed when on, greyed with its reason", () => {
  const off = hideButton(false, "");
  assert.equal(off.label, "Hide Safe Bin folders");
  assert.equal(off.pressed, false);
  assert.equal(off.disabled, false);
  assert.equal(off.tip, "Hide Safe Bin folders: off. Press to hide the folders and files that wait in the Safe Bin. Only this screen changes; nothing moves.");
  const on = hideButton(true, "");
  assert.equal(on.label, "Hide Safe Bin folders", "a toggle keeps its name; aria-pressed says the state");
  assert.equal(on.pressed, true);
  assert.equal(on.tip, "Hide Safe Bin folders: on. Press to show them again. Only this screen changes; nothing moves.");
  const grey = hideButton(false, "This switch works in the Archive's lists only.");
  assert.equal(grey.disabled, true);
  assert.equal(grey.tip, "Hide Safe Bin folders: This switch works in the Archive's lists only.");
});

test("the panel on the right: a toggle, on unless switched off", () => {
  assert.deepEqual(paneButton(true), { label: "Panel on the right", pressed: true, tip: "Panel on the right: on. Press to hide it, so the folders get its room." });
  assert.deepEqual(paneButton(false), { label: "Panel on the right", pressed: false, tip: "Panel on the right: off. Press to show it again: why a folder has its mark, and what you can do with it." });
  assert.equal(paneShown(true, false), true);
  assert.equal(paneShown(false, false), false);
  assert.equal(paneShown(false, true), true, "two folders chosen for a merge: the panel shows, or Merge could not be pressed");
});

function memory(): Store & { map: Map<string, string> } {
  const map = new Map<string, string>();
  return { map, getItem: (k) => map.get(k) ?? null, setItem: (k, v) => void map.set(k, v) };
}

test("the panel switch is remembered per person in this browser; on by default", () => {
  const store = memory();
  const asha = { name: "Asha" };
  const ravi = { name: "Ravi" };
  assert.equal(readPane(asha, store), true, "on when nothing is kept");
  writePane(asha, false, store);
  assert.equal(readPane(asha, store), false);
  assert.equal(readPane(ravi, store), true, "another person keeps their own");
  assert.equal(paneKey(asha), `${PANE_STORE}.Asha`);
  writePane(asha, true, store);
  assert.equal(readPane(asha, store), true);
});

test("a browser that keeps nothing: the panel shows, and no error", () => {
  const throws: Store = {
    getItem: () => {
      throw new Error("SecurityError");
    },
    setItem: () => {
      throw new Error("QuotaExceededError");
    },
  };
  assert.doesNotThrow(() => writePane({ name: "Asha" }, false, throws));
  assert.equal(readPane({ name: "Asha" }, throws), true);
  assert.equal(readPane({ name: "Asha" }, null), true);
  assert.doesNotThrow(() => writePane({ name: "Asha" }, false, null));
});

test("a file chosen brings the panel back, as two folders for a merge do (review round 1, MUST 3)", () => {
  assert.equal(paneWhy(false, false), "");
  assert.equal(paneWhy(false, true), "file");
  assert.equal(paneWhy(true, true), "merge", "a merge pair first: its Merge button is there");
  assert.equal(paneShown(false, paneWhy(false, true) !== ""), true);
});

test("the switch is pressed only while the setting is on; shown for a while, its tooltip says why", () => {
  assert.deepEqual(paneButton(false, "file"), { label: "Panel on the right (shown for the file)", pressed: false, tip: "Panel on the right: off, shown now for the file you pressed. It hides again when you close the file. Press to keep it on." });
  assert.deepEqual(paneButton(false, "merge"), { label: "Panel on the right (shown for the merge)", pressed: false, tip: "Panel on the right: off, shown now for the two folders to merge. It hides again when they are no longer chosen. Press to keep it on." });
  assert.deepEqual(paneButton(true, "file"), paneButton(true), "switched on: as always");
});

test("the top bar's controls belong to the page shown last (review round 1, code S4)", () => {
  const bar = { ticks: false, hide: null as unknown, pane: null as unknown };
  const use = barOwner(bar);
  const a = { on: false };
  const b = { on: true };
  const leaveA = use({ hide: a as never });
  assert.equal(bar.ticks, true);
  assert.equal(bar.hide, a);
  const leaveB = use({ hide: b as never, pane: b as never });
  leaveA();
  assert.equal(bar.hide, b, "the page that came after keeps its controls when the earlier one goes");
  assert.equal(bar.pane, b);
  assert.equal(bar.ticks, true);
  leaveB();
  assert.deepEqual(bar, { ticks: false, hide: null, pane: null }, "no page: an empty bar");
});

test("Unselect all in the top bar says what the row's button said (hidebin unselectButton)", () => {
  for (const n of [0, 1, 2, 17]) {
    const a = unselectBar(n);
    const b = unselectButton(n);
    assert.equal(a.label, b.words);
    assert.equal(a.disabled, b.disabled);
    if (b.disabled) assert.equal(a.tip, b.why);
  }
});

test("the green line keeps its first words: they show whole, the rest after them (review round 1, S3)", () => {
  assert.deepEqual(greenWords("Every file still has a verified copy · 3 only-copies in the Bin · nothing goes for good before 19 Jan 2027"), { first: "Every file still has a verified copy", rest: " · 3 only-copies in the Bin · nothing goes for good before 19 Jan 2027" });
  assert.deepEqual(greenWords("Every file still has a verified copy"), { first: "Every file still has a verified copy", rest: "" });
});
