// Copy from a Windows share (group 4 T9, ruling BT.2.1): the Copy button, its key and a drop
// hand the choice to Copy to Archive, never a file job. Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { copyFromShare, countingWords, onShare } from "../src/sharecopy.ts";

test("only a share place is a share", () => {
  assert.ok(onShare("share:0123456789abcdef"));
  for (const p of ["archive", "bin", "drive:7e57d71e", "bin:7e57d71e", "", undefined]) assert.ok(!onShare(p), String(p));
});

test("the choice and the folder go to the Drives and shares page", () => {
  const kept = new Map<string, string>();
  const g = globalThis as unknown as { sessionStorage: unknown; location: { hash: string } };
  g.sessionStorage = { setItem: (k: string, v: string) => kept.set(k, v) };
  g.location = { hash: "#/panels" };
  copyFromShare({ place: "share:0123456789abcdef", pick: { include: ["50686f746f73"], exclude: [] }, into: { dir: 12, shown: "" } });
  assert.equal(g.location.hash, "#/drives");
  const handed = JSON.parse(kept.get("tidydrive.choose")!);
  assert.equal(handed.place, "share:0123456789abcdef");
  assert.deepEqual(handed.pick.include, ["50686f746f73"]);
  assert.equal(handed.into.dir, 12);
});

test("without session storage it still opens the page", () => {
  const g = globalThis as unknown as { sessionStorage: unknown; location: { hash: string } };
  g.sessionStorage = {
    setItem: () => {
      throw new Error("blocked");
    },
  };
  g.location = { hash: "" };
  copyFromShare({ place: "share:0123456789abcdef", pick: { include: [], exclude: [] } });
  assert.equal(g.location.hash, "#/drives");
});

import { dropChoice, intoOf, shareChoice } from "../src/sharecopy.ts";
import { buildMenu, ON_A_SHARE, FROM_A_SHARE } from "../src/rowmenu.ts";
import { whyMay, whyNever, type Person } from "../src/may.ts";

const S = "share:0123456789abcdef";
const ticks = (place: string, include: string[]) => ({ place, count: include.length, drivePick: () => ({ include, exclude: [] }) });

test("a drag of one ticked row of a share hands every tick (code round 1, MUST 2)", () => {
  const three = ticks(S, ["50686f746f73", "54726970", "6e6f746573"]);
  assert.deepEqual(dropChoice(S, three, ["6e6f746573"]).include, ["50686f746f73", "54726970", "6e6f746573"]);
  // A row that is not ticked goes alone; ticks of another place are not this drag's.
  assert.deepEqual(dropChoice(S, three, ["6f74686572"]).include, ["6f74686572"]);
  assert.deepEqual(dropChoice(S, ticks("archive", ["x"]), ["6e6f746573"]).include, ["6e6f746573"]);
});

test("F5 and the Copy button take the ticks, else the row, else the whole share", () => {
  assert.deepEqual(shareChoice(S, ticks(S, ["61"]), "62")!.include, ["61"]);
  assert.deepEqual(shareChoice(S, ticks("archive", []), "62")!.include, ["62"]);
  assert.equal(shareChoice(S, ticks("archive", []), null), null);
});

test("only an Archive folder is a place a copy from a share goes into", () => {
  assert.deepEqual(intoOf({ place: "archive", id: "d12" }), { dir: 12, shown: "" });
  for (const r of [{ place: "archive", id: "f12" }, { place: S, rel: "61" }, null, undefined]) assert.equal(intoOf(r as never), undefined);
});

test("the row menu's Copy on a share opens Copy to Archive, not greyed (UI round 1, MUST 1)", () => {
  // As fileacts.ts gives them (may.ts): on a share family may change and put nothing.
  const may = (me: Person) => ({ never: whyNever(me), noChange: whyMay(me, "change", { place: "share:ab" }), noInto: whyMay(me, "into", { place: "share:ab" }), noTake: whyMay(me, "take", { place: "share:ab" }) });
  const me: Person = { owner: true, role: "owner", ownerName: "Sam" };
  const items = buildMenu({ ...may(me), n: 1, words: "'a.jpg'", placeWhy: ON_A_SHARE, folderWords: "", clip: null, main: null } as never);
  const copy = items.find((i) => i.id === "copy-to")!;
  assert.equal(copy.label, "Copy to Archive…");
  assert.equal(copy.why, "");
  assert.equal(items.find((i) => i.id === "clip-copy")!.why, FROM_A_SHARE);
  assert.equal(items.find((i) => i.id === "rename")!.why, ON_A_SHARE);
  const family = { owner: false, role: "family", ownerName: "Sam" } as const;
  assert.equal(buildMenu({ ...may(family), n: 1, words: "", placeWhy: ON_A_SHARE, folderWords: "", clip: null, main: null } as never).find((i) => i.id === "copy-to")!.why, "");
  const viewer = { owner: false, role: "viewer", ownerName: "Sam" } as const;
  assert.notEqual(buildMenu({ ...may(viewer), n: 1, words: "", placeWhy: ON_A_SHARE, folderWords: "", clip: null, main: null } as never).find((i) => i.id === "copy-to")!.why, "");
});

test("the Plan's count on a share says how far it got (planning, round 1 question 1)", () => {
  assert.equal(countingWords({ folders: 1, files: 0 }), "Counting what you chose on the share: 1 folder and 0 files looked at so far.");
  assert.equal(countingWords({ folders: 12, files: 1 }), "Counting what you chose on the share: 12 folders and 1 file looked at so far.");
  assert.equal(countingWords({ folders: 20000, files: 1234 }), "Counting what you chose on the share: 20,000 folders and 1,234 files looked at so far.");
});

test("a done share copy that could not read everything never has the plain look", async () => {
  const { shareCopyTone } = await import("../src/sharecopy.ts");
  assert.equal(shareCopyTone({ state: "done", unread: 0 }), "ok");
  assert.equal(shareCopyTone({ state: "done" }), "ok");
  assert.equal(shareCopyTone({ state: "done", unread: 2 }), "warn");
  for (const state of ["stopped", "failed"]) assert.equal(shareCopyTone({ state, unread: 0 }), "bad");
});
