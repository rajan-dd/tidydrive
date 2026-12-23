// Item 16, part 1: the Folders status line says something or takes no room. Every message it
// showed before still shows; only the two idle hints are gone. Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { driveWords, panelsLine, statusIdle, statusSays, type StatusIn } from "../src/foldstatus.ts";

const quiet: StatusIn = { note: "", message: "", bad: false, drive: null, picking: null, wholeCopyAt: null, viewerOf: null };
const noButtons = { next: false, running: false, undo: false, putBack: false, target: false };

test("idle: nothing to say, no buttons: the line takes no room (the two hints are gone)", () => {
  const s = statusSays(quiet);
  assert.deepEqual(s, { kind: "none" });
  assert.equal(statusIdle(s, noButtons), true);
  assert.ok(!JSON.stringify(s).includes("The mark of each folder"));
  assert.ok(!JSON.stringify(s).includes("Press a folder to see why"));
});

test("an action's result or an error shows, red when it went wrong", () => {
  const done = statusSays({ ...quiet, message: "Photos is now a Main folder. Nothing has moved." });
  assert.deepEqual(done, { kind: "message", text: "Photos is now a Main folder. Nothing has moved.", bad: false });
  assert.equal(statusIdle(done, noButtons), false);
  const bad = statusSays({ ...quiet, message: "The server could not be reached.", bad: true });
  assert.deepEqual(bad, { kind: "message", text: "The server could not be reached.", bad: true });
  // A copy or merge that ended says its words through the same message.
  assert.equal(statusSays({ ...quiet, message: "The copy stopped. Nothing was removed.", bad: true }).kind, "message");
});

test("the drive note shows on a drive while nothing else is said", () => {
  assert.equal(driveWords("Holiday Stick", true, false), "Changes are allowed on Holiday Stick. Press a file to see it.");
  assert.equal(driveWords("Holiday Stick", false, false), "TidyDrive only reads Holiday Stick. Press a file to see it.");
  assert.equal(driveWords("", false, true), "TidyDrive only reads this drive.");
  assert.equal(driveWords("Holiday Stick", true, true), "Changes are allowed on Holiday Stick.");
  const s = statusSays({ ...quiet, drive: { name: "Holiday Stick", writable: false, fileShown: false } });
  assert.deepEqual(s, { kind: "drive", text: "TidyDrive only reads Holiday Stick. Press a file to see it." });
  assert.equal(statusIdle(s, noButtons), false);
  // A message on a drive (the drive was pulled out, a refusal) wins, as before.
  assert.equal(statusSays({ ...quiet, message: "Holiday Stick was pulled out.", bad: true, drive: { name: "Holiday Stick", writable: false, fileShown: false } }).kind, "message");
});

test("merge picking shows, before an older message", () => {
  const s = statusSays({ ...quiet, picking: "Trip 2019", message: "Taken back: Photos is as it was. Nothing has moved." });
  assert.deepEqual(s, { kind: "picking", name: "Trip 2019" });
  assert.equal(statusIdle(s, noButtons), false);
});

test("where the whole copy starts shows when nothing newer is said", () => {
  const s = statusSays({ ...quiet, wholeCopyAt: "Archive > Photos" });
  assert.deepEqual(s, { kind: "whole-copy", at: "Archive > Photos" });
  assert.equal(statusSays({ ...quiet, wholeCopyAt: "Archive > Photos", message: "Done." }).kind, "message");
});

test("the viewer note shows for a viewer when nothing else is said", () => {
  const s = statusSays({ ...quiet, viewerOf: "Sam" });
  assert.deepEqual(s, { kind: "viewer", text: "You can look; changes are for Sam." });
  assert.equal(statusSays({ ...quiet, viewerOf: "Sam", message: "Done." }).kind, "message");
});

test("a Hide Safe Bin folders note newer than the message shows (review round 1: the newest wins)", () => {
  // Changed in review round 1 (ruled, MUST 1): the note no longer wins over everything; it shows
  // only while it is the newest thing said.
  const s = statusSays({ ...quiet, note: "Ticks were cleared, so nothing hidden stays ticked.", noteAt: 2, message: "Done.", messageAt: 1 });
  assert.deepEqual(s, { kind: "note", text: "Ticks were cleared, so nothing hidden stays ticked." });
  const why = statusSays({ ...quiet, note: "This switch works in the Archive's lists only.", noteAt: 1, drive: { name: "Holiday Stick", writable: false, fileShown: false } });
  assert.deepEqual(why, { kind: "note", text: "This switch works in the Archive's lists only." });
});

test("a message said after the note shows", () => {
  const s = statusSays({ ...quiet, note: "Ticks were cleared, so nothing hidden stays ticked.", noteAt: 1, message: "Photos is now a Main folder. Nothing has moved.", messageAt: 2 });
  assert.deepEqual(s, { kind: "message", text: "Photos is now a Main folder. Nothing has moved.", bad: false });
  const err = statusSays({ ...quiet, note: "This switch works in the Archive's lists only.", noteAt: 3, message: "The server could not be reached.", bad: true, messageAt: 4, drive: { name: "Holiday Stick", writable: false, fileShown: false } });
  assert.deepEqual(err, { kind: "message", text: "The server could not be reached.", bad: true }, "an error after the note shows, red");
});

test("merge picking started after the note shows its instruction", () => {
  const s = statusSays({ ...quiet, note: "Ticks were cleared, so nothing hidden stays ticked.", noteAt: 1, picking: "Trip 2019", pickingAt: 2 });
  assert.deepEqual(s, { kind: "picking", name: "Trip 2019" });
  assert.equal(statusSays({ ...quiet, note: "Ticks were cleared, so nothing hidden stays ticked.", noteAt: 3, picking: "Trip 2019", pickingAt: 2 }).kind, "note");
});

test("Two panels: the note comes before the panels' sentence, never instead of it", () => {
  assert.equal(panelsLine("Ticks were cleared, so nothing hidden stays ticked.", "Everything in Archive > Photos is already in Archive > Old · 2 of 2"), "Ticks were cleared, so nothing hidden stays ticked. · Everything in Archive > Photos is already in Archive > Old · 2 of 2");
  assert.equal(panelsLine("", "Both sides show Archive."), "Both sides show Archive.");
  assert.equal(panelsLine("This switch works in the Archive's lists only.", ""), "This switch works in the Archive's lists only.");
});

test("each button alone keeps the line: Next, copy or merge progress, Undo, Put back, Move to the Safe Bin", () => {
  const none = statusSays(quiet);
  for (const k of Object.keys(noButtons) as (keyof typeof noButtons)[]) {
    assert.equal(statusIdle(none, { ...noButtons, [k]: true }), false, k);
  }
});
