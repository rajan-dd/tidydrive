// "Empty this drive's Safe Bin" and "Put back all of these" name what the page showed, so that a
// thing deleted after the page was loaded is never taken with them. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { allOfBatch, binHolds, deleteAsk, emptyAsk, emptyWords, notDrawn, removalProblem } from "../src/binshown.ts";
import { plural, size } from "../src/words.ts";
import type { DriveBinSection } from "../src/api.ts";

const src = (name: string) => readFileSync(new URL(`../src/${name}`, import.meta.url), "utf8");
const say = { plural, size };
const drive: DriveBinSection = {
  place: "bin:7e57d71e", key: "7e57d71e", name: "Test Drive", items: 700, bytes: 7000, rows: [], canAct: true, lockedWhy: "", mark: "{plug}",
  shown: [{ batch: "b2", items: [[0, 3], [5, 5]] }, { batch: "b1", items: [[0, 694]] }],
};

test("Empty sends the whole list the page counted, not only the place", () => {
  assert.deepEqual(emptyAsk(drive, "delete for good"), { place: "bin:7e57d71e", typed: "delete for good", shown: drive.shown, mark: "{plug}" });
  // The list holds as many things as the question before the button says.
  const counted = drive.shown.flatMap((s) => s.items).reduce((n, [a, z]) => n + z - a + 1, 0);
  assert.equal(counted, drive.items);
  const dialog = src("pages/EmptyDriveBin.svelte");
  assert.match(dialog, /"\/api\/safebin\/empty-shown", emptyAsk\(drive, typed\)\)/);
  assert.match(dialog, /\{emptyWords\(drive, \{ plural, size \}\)\}/);
  assert.match(emptyWords(drive, say), /^700 items \([^)]+\) in the Safe Bin of Test Drive will be removed from the drive for good\. This cannot be undone\./, "the full count and size are asked about");
});

test("items whose removal did not end are said apart from what waits", () => {
  const cut = { ...drive, items: 0, bytes: 0, unfinished: 1, rows: [{}] as DriveBinSection["rows"] };
  assert.equal(binHolds(cut, say), "1 item not finished");
  assert.equal(notDrawn(cut), 0);
  assert.match(emptyWords(cut, say), /^The removal of 1 item was begun before and did not end: it is finished first\. This cannot be undone\./);
  const both = { ...drive, items: 3, unfinished: 2, rows: [{}, {}, {}, {}] as DriveBinSection["rows"] };
  assert.match(binHolds(both, say), /^3 items, .+, and 2 items not finished$/);
  assert.equal(notDrawn(both), 1);
  assert.doesNotMatch(binHolds(drive, say), /not finished/);
  assert.match(src("pages/SafeBin.svelte"), /it\.state === "purging" \? "Its removal is not finished" : "Stays until you delete it"/);
});

test("Put back all of these sends the page's mark, and says the count when more waits on other pages", () => {
  assert.deepEqual(allOfBatch("b1", 3, { waiting: 3, upTo: 4 }), { ask: { batch: "b1", upTo: 4 }, words: "Put back all of these" });
  assert.deepEqual(allOfBatch("b1", 200, { waiting: 350, upTo: 349 }), { ask: { batch: "b1", upTo: 349 }, words: "Put back all 350, also those on other pages" });
  const page = src("pages/SafeBin.svelte");
  assert.match(page, /onclick=\{\(\) => putBack\(all\.ask\)\}/);
  assert.match(page, /data\.batches\?\.\[b\.id\]/);
  assert.match(src("safebin.ts"), /send<PutBackOutcome>\("\/api\/safebin\/put-back", it\)/, "the mark goes to the server as it is");
});

test("Delete now on a drive says which plug-in was shown, at an address an older program does not know", () => {
  assert.deepEqual(deleteAsk({ batch: "b1", n: 2, path: "Cam/a.jpg", place: "bin:7e57d71e", mark: "{plug}" }, "delete for good"), {
    to: "/api/safebin/delete-shown",
    ask: { batch: "b1", n: 2, typed: "delete for good", place: "bin:7e57d71e", mark: "{plug}" },
  });
  assert.deepEqual(deleteAsk({ batch: "b1", n: 2, path: "Photos/a.jpg" }, "delete for good"), { to: "/api/safebin/delete-now", ask: { batch: "b1", n: 2, typed: "delete for good" } });
  assert.match(src("pages/SafeBin.svelte"), /deleting = \{ [^}]*place: d\.place, mark: d\.mark \}/);
  // Which reason to stay the page showed goes with it, for one item and for all.
  assert.equal(deleteAsk({ batch: "b1", n: 2, path: "Cam/a.jpg", place: "bin:7e57d71e", mark: "{plug}", held: "h1" }, "delete for good").ask.held, "h1");
  assert.match(src("pages/SafeBin.svelte"), /deleting = \{ [^}]*held: it\.heldMark,/);
  const held: DriveBinSection["shown"] = [{ batch: "b1", items: [[0, 1]], held: [[1, "h1"]] }];
  assert.deepEqual(emptyAsk({ ...drive, shown: held }, "delete for good").shown, held);
});

test("a removal without a good answer never says that nothing was changed when it may go on", () => {
  assert.equal(removalProblem(new Error("The server did not answer. Nothing was changed."), "Emptying"), "The server did not answer. Emptying may still go on. Load the page again to see what is left.");
  assert.match(removalProblem(Object.assign(new Error("No such address."), { status: 404 }), "Emptying"), /Load the page again\. Nothing was removed\./);
  assert.equal(removalProblem(Object.assign(new Error("Sam removed 1 item."), { status: 409 }), "Emptying"), "Sam removed 1 item.");
});

test("both dialogs stay open and take no second press while they run, and hand every answer to the page", () => {
  for (const name of ["EmptyDriveBin", "DeleteNowDialog"]) {
    const dialog = src(`pages/${name}.svelte`);
    assert.match(dialog, /if \(busy\) return;\s*busy = true;/, name);
    assert.match(dialog, /oncancel=\{\(e\) => \{ if \(busy\) e\.preventDefault\(\); \}\} closedby=\{busy \? "none" : "any"\}/, name);
    assert.match(dialog, /class="quiet" disabled=\{busy\}/, name);
    assert.match(dialog, /text = noteProblem\(removalProblem\(e, "[^"]+"\)\);\s*\}\s*busy = false;\s*dialog\?\.close\(\);\s*done\(text\);/, name);
  }
});
