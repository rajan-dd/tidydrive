// Backlog 8: a Protect mark is removed where it shows, and the Protected page has a tree, a list
// and an icon view. Run: npm run -s test
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import type { Mark } from "../src/api.ts";
import { covers, named, readView, removedWords, treeLines, viewKey, writeView } from "../src/protect.ts";
import { down, folders, noBrowser, node, open } from "./browser.ts";

const mark = (id: number, kind: string, path: string, x = {}) => ({ id, kind, path, state: "ok", files: 3, bytes: 3000, filesThen: 3, gone: 0, newer: 0, setBy: "Sam", created: 1700000000, ...x }) as Mark;

test("the words after a mark is removed tell what still protects the thing", () => {
  assert.equal(covers(mark(1, "tree", "Photos")), "all of Photos");
  assert.equal(removedWords(true, [], true), "The mark is removed. It is not protected any more.");
  assert.equal(removedWords(true, [mark(1, "tree", "Photos"), mark(2, "folder", "Photos/Trip 2019")], true), "The mark is removed. It is still protected: all of Photos, files in Photos/Trip 2019.");
  assert.equal(removedWords(true, [], true, 1), "The mark is removed. It still holds 1 Protect mark.");
  assert.equal(removedWords(false), "The mark is removed. The suggestions and the sizes follow when the scan ends.");
});

test("the view is kept for each person; anything odd is the list", () => {
  const kept = new Map<string, string>();
  const store = { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v) };
  writeView("Sam", "tree", store);
  assert.equal(readView("Sam", store), "tree");
  assert.equal(readView("Asha", store), "list");
  kept.set(viewKey("Sam"), "wall");
  assert.equal(readView("Sam", store), "list");
  assert.equal(readView("Sam", { getItem: () => { throw new Error("no"); }, setItem() {} }), "list");
});

const MARKS = [
  mark(1, "copy", "Photos/2019/Trip 2019/a.jpg"),
  mark(2, "folder", "Photos/2019/Trip 2019"),
  mark(3, "tree", "Photos/2019/Trip 2019", { state: "fewer", gone: 1 }),
  mark(4, "tree", "Work"),
  mark(5, "same", "Old/notes.txt"),
  mark(6, "copy", "0.jpg", { state: "gone" }),
];

test("the tree: folders before files, the way to a mark on one line, a line for every mark", () => {
  const say = (closed?: Set<string>) => treeLines(MARKS, closed).map((l) => `${"  ".repeat(l.depth)}${l.name}${l.mark ? ` #${l.mark.id}` : ""}${l.more ? (l.open ? " -" : ` + ${l.below}`) : ""}`);
  assert.deepEqual(say(), ["Old -", "  notes.txt #5", "Photos > 2019 -", "  Trip 2019 #2 -", "  Trip 2019 #3", "    a.jpg #1", "Work #4", "0.jpg #6"]);
  assert.deepEqual(say(new Set(["Photos/2019"])), ["Old -", "  notes.txt #5", "Photos > 2019 + 3", "Work #4", "0.jpg #6"]);
  assert.deepEqual(say(new Set(["Photos/2019/Trip 2019"])).slice(2, 5), ["Photos > 2019 -", "  Trip 2019 #2 + 1", "  Trip 2019 #3"]);
  // Every mark has one line, and no two lines share a key.
  const lines = treeLines(MARKS);
  assert.deepEqual(lines.flatMap((l) => (l.mark ? [l.mark.id] : [])).sort(), [1, 2, 3, 4, 5, 6]);
  assert.equal(new Set(lines.map((l) => l.key)).size, lines.length);
});

test("a mark on the top folder holds the others below it", () => {
  const lines = treeLines([mark(1, "tree", "the top folder"), mark(2, "tree", "Work")]);
  assert.deepEqual(lines.map((l) => [l.name, l.depth]), [["the top folder", 0], ["Work", 1]]);
  assert.deepEqual(named(mark(2, "copy", "Work/a.jpg")), { name: "a.jpg", above: "Work" });
  assert.deepEqual(treeLines([]), []);
});

// ---- In the browser ----

const { up } = await import("./browser.ts");
before(up);
after(down);
const it = (name: string, run: () => Promise<void>) => test(name, { skip: noBrowser }, run);

const copy = (item: number, path: string, m: unknown, role = "extra") => ({ item, dir: 9, path, fullPath: `/a/${path}`, oddName: false, size: 100, modified: 1700000000, files: 1, status: "ok", role, leave: null, mark: m });
const finding = (list: unknown[], x = {}) => ({ id: 7, kind: "file", members: list.length, size: 100, files: 1, reclaimable: 100, reason: "", guard: "", rule: "", confidence: "sure", waiting: 0, extra: 1, protected: 0, left: 0, names: 2, keptNames: 0, keep: "Photos/a.jpg", other: "Old/a.jpg", list, ...x });

it("a finding: the button of a protected copy removes the mark, in place", async () => {
  let on = [mark(3, "copy", "Old/a.jpg"), mark(4, "tree", "Old")];
  const asked: string[] = [];
  const page = await open("#/finding/7", (p, _q, body) => {
    if (p === "/api/finding/7") return finding([copy(1, "Photos/a.jpg", null, "keep"), copy(2, "Old/a.jpg", on.length ? { label: on.length > 1 ? "this copy" : "all of Old", inside: false } : null, on.length ? "protected" : "extra")]);
    if (p === "/api/protect/on/file/2") return { rows: on, inside: [] };
    const id = Number(/^\/api\/protect\/(\d+)\/remove$/.exec(p)?.[1]);
    if (id) {
      assert.deepEqual(body, { confirm: true });
      on = on.filter((m) => m.id !== id);
      return { ok: true, settled: true };
    }
  }, asked);
  const button = page.getByRole("button", { name: "Remove protect…" });
  await button.click();
  const box = page.locator("dialog[open]");
  await box.getByText("This folder and all subfolders").waitFor();
  assert.equal(asked.filter((a) => a.startsWith("POST /api/protect")).length, 0, "nothing goes before the box is confirmed");
  await box.getByRole("button", { name: "Remove the mark" }).click();
  await page.getByText("It is still protected: all of Old.").waitFor();
  assert.ok(asked.includes("POST /api/protect/3/remove"));
  await button.click();
  await box.getByText("Remove this Protect mark?").waitFor();
  await box.getByText("3 files, 3.00 KB").waitFor();
  await page.keyboard.press("Alt+Y");
  await page.getByText("It is not protected any more.").waitFor();
  assert.equal(await button.count(), 0);
  assert.equal(await page.getByRole("button", { name: "Protect", exact: true }).count(), 2);
  // The focus is still on that copy's button.
  assert.match(await page.evaluate(() => document.activeElement?.closest(".copy")?.textContent ?? ""), /Old/);
});

it("a finding: Protect more… opens the Protect box, for a copy that is protected already", async () => {
  const answers = (p: string) => (p === "/api/finding/7" ? finding([copy(2, "Old/a.jpg", { label: "this copy", inside: false }, "protected")]) : p === "/api/protect/on/file/2" ? { rows: [mark(3, "copy", "Old/a.jpg")], inside: [] } : p.startsWith("/api/protect/folders/") ? { folders: [{ up: 0, path: "Old" }] } : undefined);
  const page = await open("#/finding/7", answers);
  await page.getByRole("button", { name: "Remove protect…" }).click();
  await page.getByRole("button", { name: "Protect more…" }).click();
  await page.locator("dialog[open]").getByText("Everything directly in this folder").waitFor();
});

it("a mark that went meanwhile is said, and Enter never removes one", async () => {
  const page = await open("#/finding/7", (p) => (p === "/api/finding/7" ? finding([copy(2, "Old/a.jpg", { label: "this copy", inside: false }, "protected")]) : p === "/api/protect/on/file/2" ? { rows: [], inside: [] } : undefined));
  await page.getByRole("button", { name: "Remove protect…" }).click();
  await page.getByText("No Protect mark covers it any more.").waitFor();
  assert.ok(await page.getByRole("button", { name: "Remove the mark" }).isDisabled());
  const asked: string[] = [];
  const list = await open("#/protected", (p) => (p === "/api/protected" ? { rows: MARKS } : undefined), asked);
  await list.locator("main").getByRole("button", { name: "Remove" }).first().click();
  await list.locator("dialog[open]").waitFor();
  await list.keyboard.press("Enter");
  await list.locator("dialog[open]").waitFor({ state: "detached" });
  assert.ok(!asked.some((a) => a.startsWith("POST /api/protect")), asked.join());
});

it("Folders: what protects the folder shown is said, and is removed there", async () => {
  let on = [mark(4, "tree", "Old")];
  const page = await open("#/folders/3", folders([node(3, "Old")], (p) => {
    if (p === "/api/tree/3/proof") return { ...node(3, "Old"), said: "Old", scanAt: null, retention: 30, canMove: false, words: "" };
    if (p === "/api/protect/on/folder/3") return { rows: on, inside: [] };
    if (p === "/api/protect/4/remove") return (on = []), { ok: true, settled: true };
  }));
  await page.getByText("Protected: all of Old").waitFor();
  await page.getByRole("button", { name: "Remove protect…" }).click();
  await page.locator("dialog[open]").getByRole("button", { name: "Remove the mark" }).click();
  await page.getByText("It is not protected any more.").waitFor();
  await page.getByText("Protected: all of Old").waitFor({ state: "detached" });
  await page.waitForFunction(() => document.activeElement !== document.body);
});

it("Two panels: Details removes the mark of the row opposite, and the panels are read again", async () => {
  let on = [mark(4, "tree", "Old")];
  const asked: string[] = [];
  const row = { kind: "folder", id: 2, name: "Old", files: 3, size: 100, modified: 1700000000, badge: "keep", hollow: false, text: "", group: null, where: "", copies: 0 };
  const page = await open("#/protected", (p) => {
    if (p === "/api/protected") return { rows: [] };
    if (p.startsWith("/api/panel/")) return { id: 1, path: "", top: true, crumbs: [{ id: 1, name: "Archive" }], label: null, own: null, leave: null, offset: 0, total: 1, rows: [row] };
    if (p === "/api/protect/on/folder/2") return { rows: on, inside: [] };
    if (p === "/api/protect/4/remove") return (on = []), { ok: true, settled: true };
  }, asked);
  await page.evaluate(() => {
    localStorage.setItem("tidydrive.panels", JSON.stringify({ sides: [{ dir: 0, mode: "list", only: false }, { dir: 0, mode: "details", only: false }], active: 0 }));
    location.hash = "#/panels";
  });
  await page.getByText("Protected: all of Old").waitFor();
  const before = asked.filter((a) => a.includes("/api/panel/")).length;
  await page.getByRole("button", { name: "Remove protect…" }).click();
  await page.locator("dialog[open]").getByRole("button", { name: "Remove the mark" }).click();
  await page.getByText("It is not protected any more.").waitFor();
  await page.waitForTimeout(500);
  assert.ok(await page.getByText("It is not protected any more.").isVisible(), "still said after the panels are read again");
  assert.ok(asked.filter((a) => a.includes("/api/panel/")).length > before);
});

it("Folders: marks that cannot be read do not hide that the folder is protected; of several inside none is chosen", async () => {
  let answer: unknown = [500, { error: "no" }];
  const page = await open("#/folders/3", folders([node(3, "Old")], (p) => {
    if (p === "/api/tree/3/proof") return { ...node(3, "Old"), protected: "all of Old", said: "Old", scanAt: null, retention: 30, canMove: false, words: "" };
    if (p === "/api/protect/on/folder/3") return answer;
  }));
  await page.getByText("cannot be read now").waitFor();
  assert.ok(await page.getByText("Protected: all of Old").isVisible());
  answer = { rows: [], inside: [mark(1, "copy", "Old/a.jpg"), mark(2, "copy", "Old/b.jpg")] };
  await page.reload();
  await page.getByText("Holds 2 Protect marks").waitFor();
  await page.getByRole("button", { name: "Remove protect…" }).click();
  await page.getByText("These protect only a part of this folder").waitFor();
  assert.ok(await page.getByRole("button", { name: "Remove the mark" }).isDisabled());
  await page.getByText("Old/b.jpg").click();
  assert.ok(await page.getByRole("button", { name: "Remove the mark" }).isEnabled());
});

it("Protected: a slow answer after a removal does not take the focus from the path field", async () => {
  let go = () => {};
  let slow = false;
  const page = await open("#/protected", (p) => {
    if (p === "/api/protected") return slow ? new Promise((ok) => (go = () => ok({ rows: MARKS.slice(1) }))) : { rows: MARKS };
    if (p === "/api/protect/1/remove") return (slow = true), { ok: true, settled: true };
  });
  await page.locator("main").getByRole("button", { name: "Remove" }).first().click();
  await page.locator("dialog[open]").getByRole("button", { name: "Remove the mark" }).click();
  await page.locator("dialog[open]").waitFor({ state: "detached" });
  await page.locator("#protect-path").click();
  await page.keyboard.type("Photos");
  go();
  await page.waitForFunction(() => document.querySelectorAll("main [data-mark]").length === 5);
  await page.keyboard.type("/2019");
  assert.equal(await page.locator("#protect-path").inputValue(), "Photos/2019");
});

it("Protected: tree, list and icons, kept for the next time; Remove works in each", async () => {
  let rows = MARKS;
  const page = await open("#/protected", (p) => {
    if (p === "/api/protected") return { rows };
    const id = Number(/^\/api\/protect\/(\d+)\/remove$/.exec(p)?.[1]);
    if (id) return (rows = rows.filter((m) => m.id !== id)), { ok: true, settled: true };
  });
  const names = () => page.locator("main [data-row] b.path").allInnerTexts();
  const shows = (view: string) => page.locator(`main .modes [aria-pressed="true"][aria-label="${view}"]`).waitFor();
  const remove = async (n: number) => {
    await page.locator("main").getByRole("button", { name: "Remove" }).nth(n).click();
    await page.locator("dialog[open]").getByRole("button", { name: "Remove the mark" }).click();
    await page.locator("dialog[open]").waitFor({ state: "detached" });
    await page.waitForFunction((want: number) => document.querySelectorAll("main [data-mark]").length === want, rows.length);
  };
  await page.locator("main [data-row]").first().waitFor();
  await shows("List");
  assert.equal((await names())[0], "Photos/2019/Trip 2019/a.jpg");
  await page.keyboard.press("Alt+T");
  await shows("Tree");
  assert.deepEqual(await names(), ["Old", "notes.txt", "Photos > 2019", "Trip 2019", "Trip 2019", "a.jpg", "Work", "0.jpg"]);
  await page.getByRole("button", { name: "Marks in Photos > 2019" }).click();
  assert.deepEqual(await names(), ["Old", "notes.txt", "Photos > 2019", "Work", "0.jpg"]);
  await page.getByText("3 marks", { exact: true }).waitFor();
  await page.reload();
  await page.locator("main [data-row]").first().waitFor();
  await shows("Tree");
  await remove(0);
  // The row that took its place has the focus.
  await page.waitForFunction(() => document.activeElement?.matches("[data-row]"));
  await page.keyboard.press("Alt+I");
  await shows("Icons");
  assert.equal(await page.locator("main .mark-tile").count(), 5);
  await page.getByText("Not found any more").waitFor();
  await remove(0);
  await page.keyboard.press("Alt+L");
  await shows("List");
  assert.equal((await names()).length, 4);
});
