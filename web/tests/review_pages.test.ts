// Faults a review of the pages found (PAGES-n and the word items), on the real pages.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { down, drives, folders, ME, node, noBrowser, noRows, open, part, roll, treeFile, up } from "./browser.ts";

before(up);
after(down);
const it = (name: string, run: () => Promise<void>) => test(name, { skip: noBrowser }, run);
const words = async (page: any, at: string) => (await page.locator(at).innerText()).replace(/\s+/g, " ");

const movePlan = (x = {}) => ({ id: "p1", expires: 9e9, text: "", files: 1, bytes: 13, folders: 1, groups: 1, retentionDays: 30, onlyCopy: false, needsDialog: true, button: "Move 'Old' to the Safe Bin", typed: false, leftOut: [], leftOutCount: 0, items: [], notes: [], ...x });
/** The Delete dialog for the folder Old, ticked on the Folders screen. */
async function deleteOld(more: (p: string) => unknown, asked: string[] = []) {
  const page = await open("#/folders", folders([node(2, "Old")], (p) => more(p)), asked);
  await page.getByLabel("Tick Old", { exact: true }).last().click();
  await page.getByRole("button", { name: "Delete…" }).first().click();
  const box = page.locator("dialog[open]");
  await box.locator(".lead").waitFor();
  return { page, box };
}

it("PAGES-3: the Delete dialog names the only copies also when the list is cut at 100", async () => {
  const items = Array.from({ length: 100 }, (_, i) => ({ group: i + 1, kind: "file", path: `Photos copy/${i}.jpg`, files: 1, bytes: 1, confidence: "", keep: `Photos/${i}.jpg` }));
  const { box } = await deleteOld((p) => (p === "/api/cleanup/plan" ? movePlan({ items, itemsCount: 122, onlyCopies: { files: 1, bytes: 13 } }) : undefined));
  assert.match(await box.innerText(), /1 file has no other copy \(13 bytes|1 file has no other copy \(13/);
});

it("PAGES-6: a Delete whose answer was lost says that it is not known, not that nothing changed", async () => {
  const asked: string[] = [];
  const { page, box } = await deleteOld((p) => (p === "/api/cleanup/plan" ? movePlan() : p === "/api/cleanup/run" ? "lost" : undefined), asked);
  const before = asked.length;
  await box.getByRole("button", { name: /^Move .* to the Safe Bin/ }).click();
  const alert = await words(page, "dialog[open] [role=alert]");
  assert.match(alert, /not known whether/);
  assert.doesNotMatch(alert, /Nothing was changed/);
  assert.equal(await box.getByRole("button", { name: /^Move .* to the Safe Bin/ }).isDisabled(), true, "the old Plan is not pressed again");
  await page.waitForTimeout(1500);
  assert.ok(asked.slice(before).some((a) => a.startsWith("GET /api/tree/")), "the folders are read again");
});
it("PAGES-6: the Delete dialog follows its job on after one lost look", async () => {
  let looks = 0;
  const job = (state: string) => ({ id: 7, action: "delete", state, files: 3, doneFiles: state === "done" ? 3 : 1, skipped: 0, message: "Moved 3 files to the Safe Bin." });
  const { page, box } = await deleteOld((p) => {
    if (p === "/api/cleanup/plan") return movePlan();
    if (p === "/api/cleanup/run") return { job: 7, text: "Moving." };
    if (p === "/api/files/jobs/7") return ++looks === 1 ? "lost" : job("done");
  });
  await box.getByRole("button", { name: /^Move .* to the Safe Bin/ }).click();
  await box.getByText("Moved 3 files to the Safe Bin.").first().waitFor({ timeout: 6000 });
  assert.equal(await page.locator("dialog[open] [role=alert]").count(), 0);
});

it("PAGES-4: a folder chosen for a Viewer but not yet added is saved with them", async () => {
  let saved: any;
  const page = await open("#/people", folders([node(2, "Photos")], (p, _q, body) => {
    if (p === "/api/people") return { people: [], shared: [] };
    if (p === "/api/folders/0") return { id: 1, path: "", top: true, crumbs: [], label: null, own: null, leave: null, children: [{ id: 2, name: "Photos", only: false, more: false }] };
    if (p === "/api/people/save") return (saved = body), { ok: true, id: 5, text: "Neha was added." };
    if (p === "/api/people/invite") return { link: "/#/invite=x", until: 9e9, text: "" };
  }));
  await page.getByRole("button", { name: "Add a person" }).click();
  await page.getByPlaceholder("Asha").fill("Neha");
  await page.locator("input[value=viewer]").check();
  await page.locator(".pick").getByText("Photos").click();
  await page.getByRole("button", { name: "Add Photos" }).waitFor();
  await page.getByRole("button", { name: "Add Neha" }).click();
  await page.waitForTimeout(600);
  assert.deepEqual(saved?.folders, ["Photos"]);
});

it("PAGES-11: the Plan does not say every file is in the chosen Main folder when some are only in another", async () => {
  const page = await open("#/folders/2", folders([node(2, "Old")], (p) => {
    if (p === "/api/copy/mains") return [{ id: 4, path: "Photos", name: "Photos" }, { id: 3, path: "Keep", name: "Keep" }];
    if (p === "/api/copy/plan") return { id: 1, kind: "gather", source: "Old", target: "Photos", dest: "Photos/From Old", sourceName: "Old", targetName: "Photos", files: 3, bytes: 300, free: 1e12, already: 5, twins: 0, empty: 0, hidden: 0, renamed: [], recent: [], recentCount: 0, fresh: 0, sourceFiles: 8, targetFiles: 1, after: 4, newName: null, names: [], retention: 30, button: "Copy 3 files into Photos", typed: false, typedWhy: "", lines: ["5 files are in a Main folder already and are not copied again."], sample: [] };
  }));
  await page.getByRole("button", { name: /that are not in a Main folder/ }).first().click();
  const said = await words(page, ".after");
  assert.doesNotMatch(said, /every file is also in Photos/);
  assert.match(said, /every file that holds something is also in a Main folder \(Photos or another\)/);
});

/** Two whole copies; the proof of the second is as `second` says. */
async function twoCopies(second: () => unknown) {
  const whole = (m: string) => ({ mark: "whole", files: 3, only: 0, copies: 3, inMain: 3, wholeOf: m, chiefMain: m });
  const a = node(4, "Old", whole("Photos"));
  const b = node(5, "Spare", whole("Keep"));
  const page = await open("#/folders/4", folders([a, b], (p) => {
    if (p === "/api/tree/4/proof") return { id: 4, path: "Old", said: "Old", roll: a.roll, scanAt: 1, retention: 30, leave: null, protected: null, own: null, suggested: false, twin: null, counterpart: { id: 9, path: "Photos/Trip 2019", said: "Photos > Trip 2019", files: 3, bytes: 3, identical: 3, onlyThere: 0 }, canMove: false, words: "x" };
    if (p === "/api/tree/5/proof") return second();
  }));
  await page.getByRole("heading", { name: /also kept in Photos > Trip 2019/ }).waitFor();
  await page.evaluate(() => (location.hash = "#/folders/5"));
  await page.waitForTimeout(900);
  return page;
}
it("PAGES-13: a refused proof leaves no banner of the folder before, and is said", async () => {
  const page = await twoCopies(() => [500, { error: "The disk did not answer." }]);
  assert.ok(!(await page.locator(".ban h2").allInnerTexts()).join().includes("Trip 2019"));
  assert.match(await page.locator("main").innerText(), /The disk did not answer\./);
});
it("PAGES-13: the same while the proof is on its way", async () => {
  const page = await twoCopies(() => new Promise((r) => setTimeout(() => r([500, { error: "late" }]), 3000)));
  assert.ok(!(await page.locator(".ban h2").allInnerTexts()).join().includes("Trip 2019"));
});
async function twoLists(rows: (id: string, page: string | null) => unknown) {
  const page = await open("#/folders/4", folders([node(4, "Old"), node(5, "Spare")], (p, q) => (p.endsWith("/rows") ? rows(p.split("/")[3]!, q.get("page")) : undefined)));
  await page.getByText("a.jpg").first().waitFor();
  return page;
}
it("PAGES-13: a list that cannot be read does not leave the old folder's files under the new name", async () => {
  const page = await twoLists((id) => (id === "4" ? { ...noRows, rows: [treeFile(41, "a.jpg")], total: 1 } : [500, { error: "The disk did not answer." }]));
  await page.evaluate(() => (location.hash = "#/folders/5"));
  await page.waitForTimeout(900);
  assert.equal(await page.locator(".rows").getByText("a.jpg").count(), 0);
});
it("PAGES-13: a late Show more of the old folder is not put into the new one", async () => {
  const page = await twoLists((id, n) => {
    if (id === "5") return { ...noRows, rows: [treeFile(51, "n.jpg")], total: 1 };
    if (n === "1") return new Promise((r) => setTimeout(() => r({ ...noRows, rows: [treeFile(42, "0.jpg")], total: 2, page: 1, pages: 2 }), 1500));
    return { ...noRows, rows: [treeFile(41, "a.jpg")], total: 2, pages: 2 };
  });
  await page.locator("button.show-more").click();
  await page.evaluate(() => (location.hash = "#/folders/5"));
  await page.getByText("n.jpg").first().waitFor();
  await page.waitForTimeout(2000);
  assert.equal(await page.locator(".rows").getByText("0.jpg").count(), 0);
});

const notBack = { ok: true, text: "Put back 2 files.", back: ["a.jpg", "b.jpg"], not_back: ["Old/n.jpg was removed for good, so it did not come back."] };
it("PAGES-5: Put back in History says what did not come back", async () => {
  const line = { seq: 1, at: 1700000000, who: "Sam", kind: "moved", text: "Moved 3 files to the Safe Bin.", batch: "b1", open: true, undo: null, detail: null };
  const page = await open("#/history", (p) => (p === "/api/history" ? { lines: [line], problems: [] } : p === "/api/safebin/put-back" ? notBack : undefined));
  await page.getByRole("button", { name: /^Put back/ }).first().click();
  await page.waitForTimeout(500);
  assert.match(await words(page, "p.said"), /Put back 2 files\..*removed for good/);
});
it("PAGES-5: Put back in Folders says what did not come back", async () => {
  const n = node(2, "Old", { mark: "binned", files: 0, binned: 3, binnedBytes: 3 });
  const page = await open("#/folders/2", folders([n], (p) => {
    if (p === "/api/tree/2/proof") return { id: 2, path: "Old", said: "Old", roll: n.roll, scanAt: 1, retention: 30, counterpart: null, canMove: false, words: "Moved to the Safe Bin.", bin: [{ batch: "b1", files: 3, purgeAfter: null }] };
    if (p === "/api/safebin/put-back") return notBack;
  }));
  await page.getByRole("button", { name: /^Put back 3 files/ }).click();
  await page.waitForTimeout(600);
  assert.match((await page.locator("body").innerText()).replace(/\s+/g, " "), /Put back 2 files\. Old\/n\.jpg was removed for good/);
});

it("PAGES-8: a new folder on a drive shows in the list of Folders", async () => {
  let made = false;
  const row = (name: string) => ({ kind: "folder", rel: Buffer.from(name).toString("hex"), name, size: 0, modified: 1700000000 });
  const drive = { id: "drive:cam", name: "Cam", kind: "drive", state: "mounted-rw", open: true, writable: true };
  const page = await open("#/folders/drive:cam", folders([], (p) => {
    if (p === "/api/places") return { places: [{ id: "archive", name: "Archive", kind: "archive", state: "", open: true, writable: true }, drive], away: false };
    if (p === "/api/place/list") {
      const rows = made ? [row("Keep"), row("Spare")] : [row("Keep")];
      return { place: "drive:cam", rel: "", crumbs: [{ name: "Cam", rel: "" }], rows, total: rows.length, offset: 0, writable: true };
    }
    if (p === "/api/place/tree") return { children: [] };
    if (p === "/api/files/plan") return { id: 1, button: "Make the folder", lines: [], needsDialog: false, problem: "" };
    if (p === "/api/files/run") return (made = true), { ok: true, text: "Made the folder 'Spare'.", seq: 1 };
  }));
  await page.getByLabel("Tick Keep", { exact: true }).waitFor();
  await page.getByRole("button", { name: "New folder" }).click();
  await page.getByPlaceholder("A new name").fill("Spare");
  await page.keyboard.press("Enter");
  await page.getByLabel("Tick Spare", { exact: true }).waitFor({ timeout: 5000 });
});

it("PAGES-10: Two panels names the folder a move really goes to, also with Details on that side", async () => {
  const row = (kind: string, id: number, name: string) => ({ kind, id, name, files: 0, size: 100, modified: 1700000000, badge: null, hollow: false, text: "", group: null, where: "", copies: 0, mark: "only" });
  const page = await open("#/protected", (p) => {
    if (p === "/api/protected") return { rows: [] };
    if (p.startsWith("/api/panel/")) return { id: 1, path: "", top: true, crumbs: [{ id: 1, name: "Archive" }], label: null, own: null, leave: null, offset: 0, total: 1, rows: [row("folder", 2, "Old")] };
    if (p === "/api/tree/3") return { folder: node(3, "Photos"), top: false, root: "Archive", crumbs: [{ id: 1, name: "Archive" }, { id: 3, name: "Photos" }], children: [], topOfCopy: null, summary: null };
    if (p.startsWith("/api/folders/")) return { id: 3, path: "Photos", files: [], folders: [] };
    if (p === "/api/files/plan") return { id: 1, button: "Move 'Old' to Photos", lines: [], needsDialog: true, problem: "", instant: true };
  });
  await page.evaluate(() => {
    localStorage.setItem("tidydrive.panels", JSON.stringify({ sides: [{ dir: 0, mode: "list", only: false }, { dir: 3, mode: "details", only: false }], active: 0 }));
    location.hash = "#/panels";
  });
  await page.getByLabel("Tick Old", { exact: true }).click();
  await page.getByRole("button", { name: "Move…" }).first().click();
  const lead = page.locator("dialog[open] .lead-in");
  await lead.waitFor();
  await page.waitForTimeout(700);
  assert.match(await lead.innerText(), /Photos/);
});

it("PAGES-14: Tick all shown with a name filter ticks every row of the list", async () => {
  const file = (i: number) => ({ kind: "file", id: 1000 + i, name: `${i}.jpg`, files: 0, size: 100, modified: 1700000000, badge: null, hollow: false, text: "", group: null, where: "", copies: 0, mark: "only" });
  const page = await open("#/panels", (p, q) => {
    if (!p.startsWith("/api/panel/")) return undefined;
    const from = Number(q.get("offset"));
    const n = Math.max(0, Math.min(Number(q.get("limit")), 500 - from));
    return { id: 1, path: "", top: true, crumbs: [{ id: 1, name: "Archive" }], label: null, own: null, leave: null, offset: from, total: 500, rows: Array.from({ length: n }, (_, i) => file(from + i)) };
  });
  await page.getByText("0.jpg").first().click();
  await page.keyboard.type("jpg");
  await page.waitForTimeout(800);
  await page.locator("button:has-text('Tick all shown')").first().click();
  await page.waitForTimeout(1200);
  assert.match(await words(page, ".action-bar"), /\b500\b/);
});

const share = { id: "share:7e57d71e", name: "Cam", state: "connected", words: "Connected", copy: null, details: null, path: "/s/x", open: true };
const sharePlan = { id: 7, target: "Drives/Cam", targetShown: "Drives > Cam", scanned: false, files: 0, bytes: 0, have: 0, used: 1e6, free: 1e12, empty: 0, unread: 0, problem: "", partial: "", names: false, namesAllowed: false, picked: false };
async function shareCopy(asked: string[] = []) {
  const page = await open("#/drives", (p) => (p === "/api/drives" ? drives([], [share]) : p === "/api/drives/plan" ? sharePlan : p === "/api/place/list" ? [400, { error: "no such place" }] : undefined), asked);
  await page.getByRole("option", { name: /Cam/ }).click();
  await page.locator("button.act.pri").click();
  await page.locator(".box.plan").waitFor();
  return page;
}
it("PAGES-15: Choose… in the Plan of a share asks for the share's own folders", async () => {
  const asked: string[] = [];
  const page = await shareCopy(asked);
  await page.getByRole("button", { name: "Choose…" }).click();
  await page.waitForTimeout(600);
  const got = asked.filter((a) => a.includes("/api/place/list")).map((a) => new URL(a.slice(4), "http://x").searchParams.get("place"));
  assert.deepEqual([...new Set(got)], [share.id]);
});

const refuse = [409, { error: "The mark cannot be removed now." }];
async function refused(hash: string, list: string, rows: unknown, button: RegExp) {
  const page = await open(hash, (p) => (p === list ? rows : p.startsWith(`${list === "/api/protected" ? "/api/protect" : list}/`) ? refuse : undefined));
  await page.locator("main").getByRole("button", { name: button }).first().click();
  await page.locator("dialog[open]").getByRole("button", { name: button }).click();
  await page.waitForTimeout(700);
  assert.match(await page.locator("main").innerText(), /The mark cannot be removed now\./);
}
it("PAGES-16: a refused Remove the mark is said", async () => {
  const mark = { id: 3, kind: "tree", path: "Photos", state: "ok", files: 3, bytes: 3, filesThen: 3, gone: 0, newer: 0, setBy: "Sam", created: 1700000000 };
  await refused("#/protected", "/api/protected", { rows: [mark] }, /Remove/);
});
it("PAGES-16: a refused Stop leaving alone is said", async () => {
  const row = { id: 3, path: "Old", label: "program data", files: 3, bytes: 3, created: 1700000000, setBy: "Sam", state: "ok", rule: null, builtin: false };
  await refused("#/leave-alone", "/api/leave-alone", { rows: [row], rules: [], builtIn: [] }, /Stop|Remove/);
});

it("words 1: the Delete dialog's title follows the job", async () => {
  let state = "running";
  const job = () => ({ id: 7, action: "delete", state, files: 3, doneFiles: 1, skipped: 0, message: "Moved 3 files to the Safe Bin." });
  const { page, box } = await deleteOld((p) => (p === "/api/cleanup/plan" ? movePlan() : p === "/api/cleanup/run" ? { job: 7, text: "Moving." } : p === "/api/files/jobs/7" ? job() : undefined));
  assert.match(await words(page, "#del-title"), /nothing has moved yet/);
  await box.getByRole("button", { name: /^Move .* to the Safe Bin/ }).click();
  await page.locator("dialog[open] progress").waitFor();
  assert.equal((await words(page, "#del-title")).trim(), "Delete · moving to the Safe Bin");
  state = "done";
  await page.locator("dialog[open] progress").waitFor({ state: "detached" });
  assert.equal((await words(page, "#del-title")).trim(), "Delete · finished");
});

it("words 2: the Plan of a share does not speak of a drive", async () => {
  const page = await shareCopy();
  const said = await words(page, ".box.plan");
  assert.match(said, /Everything on the share/);
  assert.doesNotMatch(said, /on the drive|Nothing on the drive/);
});

it("words 5 and 6: a restore point is named by its time, and the picture is of the Archive", async () => {
  const points = [{ name: "tidydrive-2026-12-12-0410", created: 1797028800, kept: false, used: 1, ours: true }];
  const page = await open("#/restore-points", (p) => (p === "/api/restore-points" ? { on: true, keepDays: 14, points } : undefined));
  await page.getByRole("button", { name: /Remove/ }).first().click();
  const said = await words(page, "dialog[open] .proof");
  assert.match(said, /^ ?Removing the restore point of .*2026.* cannot be undone\./);
  assert.doesNotMatch(await words(page, "main"), /whole drive/);
});

it("words 13: with several deletes the date said is the first one to go", async () => {
  const n = node(2, "Old", { mark: "binned", files: 0, binned: 3, binnedBytes: 3 });
  const bin = [{ batch: "b2", files: 2, purgeAfter: 1800000000 }, { batch: "b1", files: 1, purgeAfter: 1750000000 }];
  const page = await open("#/folders/2", folders([n], (p) => (p === "/api/tree/2/proof" ? { id: 2, path: "Old", said: "Old", roll: n.roll, scanAt: 1, retention: 30, counterpart: null, canMove: false, words: "Moved to the Safe Bin.", bin } : undefined)));
  assert.match(await words(page, ".ban"), /The first of them goes after .*2025\./);
});

it("words 14: the note's button says Thanks, as it opens no folder", async () => {
  const page = await open("#/folders", folders([], (p) => (p === "/api/me" ? { ...ME, owner: false, role: "family" } : p === "/api/notes" ? [{ id: 1, path: "Old", other: "Keep", files: 3, bytes: 3, text: "A note." }] : undefined)));
  await page.getByRole("button", { name: "Thanks", exact: true }).waitFor({ timeout: 5000 });
});

it("words 15: a run that moved nothing does not wear the green shield", async () => {
  const copy = (item: number, path: string, role: string) => ({ item, leave: null, mark: null, path, fullPath: path, oddName: false, size: 3, modified: 1700000000, files: 1, status: "", role });
  const finding = { id: 5, kind: "file", members: 2, size: 3, files: 1, reclaimable: 3, reason: "x", guard: "", rule: "", confidence: "", waiting: 0, extra: 1, protected: 0, left: 0, list: [copy(1, "Keep/a.jpg", "keep"), copy(2, "Old/a.jpg", "extra")] };
  const page = await open("#/finding/5", (p) => {
    if (p === "/api/finding/5") return finding;
    if (p === "/api/cleanup/plan") return movePlan();
    if (p === "/api/cleanup/run") return { text: "Stopped early.", batch: "b1", moved_items: 0, moved_files: 0, skipped: [], stopped: "The disk is full." };
  });
  await page.getByRole("button", { name: "Move to Safe Bin" }).click();
  await page.locator("dialog[open]").getByRole("button", { name: /to the Safe Bin/ }).click();
  await page.getByText("Stopped early.").first().waitFor();
  const proof = page.locator("dialog[open] p.proof");
  assert.doesNotMatch((await proof.getAttribute("class"))!, /good/);
  assert.match(await proof.innerText(), /Nothing was moved\. Stopped early\./);
});

it("words 16: History says where a big Undo runs, and links it", async () => {
  const line = { seq: 1, at: 1700000000, who: "Sam", kind: "moved_to", text: "Moved 30 files to Keep.", batch: null, open: false, undo: { can: true, why: "", seq: 1 }, detail: null };
  const page = await open("#/history", (p) => (p === "/api/history" ? { lines: [line], problems: [] } : p === "/api/files/undo" ? { ok: true, text: "The Undo moves 30 files back as a job; History says when it is done.", job: 9 } : p === "/api/files/jobs/9" ? { id: 9, action: "move", state: "running", message: "" } : undefined));
  await page.getByRole("button", { name: "Undo" }).first().click();
  await page.locator("p.said").getByRole("link", { name: "Jobs" }).waitFor({ timeout: 5000 });
});
