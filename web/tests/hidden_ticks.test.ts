// Hide Safe Bin folders and ticks, in real Chromium (P4 change list 1, items 1 and 2): no
// action ever acts on anything but what is ticked, also while the ticks are looked at, and
// family and viewers, who may not read /api/panel, keep their ticks.
import { useRunes } from "./runes.ts";
import { test, before, after } from "node:test";
import assert from "node:assert/strict";
import { ME, down, folders, noBrowser, node, noRows, open, treeFile, up } from "./browser.ts";

import { hiddenTickKeys } from "../src/hidebin.ts";
useRunes();
const { tickItems } = await import("../src/foldgates.ts");
const { selection } = await import("../src/selection.svelte.ts");
const { archiveTarget, dragOf, dropped, menuSpec } = await import("../src/fileacts.ts");
const { ops, fromTicks, namedTicks, untickLater } = await import("../src/ops.svelte.ts");
const it = (n: string, f: () => Promise<void>) => test(n, { skip: noBrowser }, f);
before(up);
after(down);

test("Tick all inside gives each file its folder, so a visible file is not taken for hidden", async () => {
  const folder: any = { ...node(4, "Asha"), mayInto: true, mayChange: false, inside: true };
  const items = tickItems(folder, [{ ...treeFile(41, "a.jpg"), kind: "file" } as any]);
  const gone = await hiddenTickKeys(items.map((i) => ({ on: true, ...i })) as any, [4], { above: async () => [1, 4], shows: async (d) => new Set(d === 1 ? ["d4"] : ["f41"]) });
  assert.deepEqual(gone, []);
});

test("while the ticks are looked at, the row menu, a drag, a drop and Rename many wait too", () => {
  selection.clear();
  selection.set("archive", "Old/a.jpg", { kind: "file", id: 41, dir: 4, name: "a.jpg" }, true);
  selection.set("archive", "Old/b.jpg", { kind: "file", id: 42, dir: 4, name: "b.jpg" }, true);
  const ctx: any = { me: ME, placeWhy: () => "", shown: () => null, after: () => {}, start: () => 0 };
  const row = archiveTarget("file", 41, "a.jpg");
  const before = menuSpec(ctx, row);
  const drag = dragOf(row)!;
  selection.looking = "Looking at what is ticked";
  assert.equal(fromTicks(), null);
  assert.equal(namedTicks(), null);
  assert.equal(dragOf(row), null, "a ticked row is not dragged");
  assert.ok(menuSpec(ctx, row).items.every((i) => i.why === "Looking at what is ticked"), "every entry is greyed with the words");
  // A menu opened and a drag started before the look do nothing during it.
  ops.want = null;
  ops.deleting = null;
  before.run("delete");
  dropped(ctx, drag, "copy", { place: "archive", id: "d5" });
  assert.equal(ops.deleting, null);
  assert.equal(ops.want, null);
  // A row that is not ticked is its own thing, as ever.
  assert.equal(dragOf(archiveTarget("file", 43, "c.jpg"))!.n, 1);
  selection.clear();
});

test("what ends later lets go of the ticks only when they were not changed meanwhile", () => {
  selection.set("archive", "Old/a.jpg", { kind: "file", id: 41, dir: 4, name: "a.jpg" }, true);
  const untick = untickLater();
  selection.set("archive", "Old/b.jpg", { kind: "file", id: 42, dir: 4, name: "b.jpg" }, true);
  untick();
  assert.equal(selection.count, 2);
  untickLater()();
  assert.equal(selection.count, 0);
});

const panelRow = (kind: string, id: number, name: string) => ({ kind, id, name, files: 0, size: 100, modified: 1700000000, badge: null, hollow: false, text: "", group: null, where: "", copies: 0, mark: "only" });
const fam = { ...ME, owner: false, role: "family", everything: false, name: "Asha", folders: ["Asha"] };
const own = { ...node(4, "Asha"), mayInto: true, mayChange: false, inside: true };
const shared = { ...node(5, "Shared"), inside: true, mayInto: false, mayChange: false };
/** As the server answers family: the Folders screen's answers, and no /api/panel. */
const family = (list: any[]) =>
  folders(list, (p) => {
    if (p === "/api/me") return fam;
    if (p === "/api/tree/4/rows") return { ...noRows, rows: [treeFile(41, "a.jpg"), treeFile(42, "b.jpg")], total: 2 };
    if (p === "/api/selection") return { files: 1, folders: 0, bytes: 100 };
    if (p.startsWith("/api/panel/")) return [403, { error: "Only the owner can do this." }];
  });
const bar = (page: any) => page.locator(".action-bar").innerText();
const hideOn = async (page: any, who: string) => {
  await page.evaluate((w: string) => localStorage.setItem(`tidydrive.hide-bin.${w}`, "1"), who);
  await page.reload();
};
const go = (page: any, hash: string) => page.evaluate((h: string) => (location.hash = h), hash);

for (const [how, tick, said] of [
  ["Tick all in their own top", async (page: any) => page.keyboard.press("Alt+a"), /2 files ticked/],
  ["a ticked file", async (page: any) => page.getByLabel("Tick a.jpg", { exact: true }).first().click(), /1 file ticked/],
] as const) {
  it(`family, Hide on: ${how} stays when another folder is opened`, async () => {
    const asked: string[] = [];
    const page = await open("#/folders/4", family([own, shared]), asked);
    await hideOn(page, "Asha");
    await page.getByText("a.jpg").first().waitFor();
    await tick(page);
    await page.waitForTimeout(500);
    await go(page, "#/folders/5");
    await page.waitForTimeout(800);
    assert.match(await bar(page), said);
    assert.doesNotMatch(await page.locator("main").innerText(), /Ticks on hidden/);
    assert.ok(!asked.some((a) => a.includes("/api/panel")), asked.join("\n"));
  });
}

it("family, Hide on: leaving a folder in the Safe Bin lets go of its hidden tick, by lists family may read", async () => {
  const asked: string[] = [];
  const binned = { ...node(4, "Asha", { mark: "binned" }), mayInto: true, mayChange: false, inside: true };
  const page = await open("#/folders/4", family([binned, shared]), asked);
  await hideOn(page, "Asha");
  await page.getByLabel("Tick a.jpg", { exact: true }).first().click();
  await go(page, "#/folders/5");
  await page.getByText("Ticks on hidden rows were cleared").waitFor();
  assert.equal(await page.getByRole("region", { name: "Ticked" }).count(), 0);
  assert.ok(!asked.some((a) => a.includes("/api/panel")), asked.join("\n"));
});

/** The owner: Keep (6) and the binned Old (4) each with a file, and Spare (5). While `held` is
 *  on, the top's tree answer waits, or fails. */
function owner(held: { wait: boolean; fail: boolean; go: () => void; gate: Promise<void> }, plans: any[]) {
  const list = [node(4, "Old", { mark: "binned" }), node(5, "Spare"), node(6, "Keep")];
  const base = folders(list, (p, _q, body) => {
    if (p === "/api/tree/4/rows") return { ...noRows, rows: [treeFile(41, "a.jpg")], total: 1 };
    if (p === "/api/tree/6/rows") return { ...noRows, rows: [treeFile(61, "b.jpg")], total: 1 };
    if (/plan/.test(p) && body) {
      plans.push([p, body]);
      return undefined;
    }
  });
  return async (p: string, q: URLSearchParams, body: any) => {
    if (p === "/api/tree/1" && held.wait) {
      await held.gate;
      if (held.fail) return [500, { error: "The index is busy." }];
    }
    return base(p, q, body);
  };
}
const holder = () => {
  const held = { wait: false, fail: false, go: () => {}, gate: Promise.resolve() };
  held.gate = new Promise<void>((r) => (held.go = r));
  return held;
};
/** Ticks b.jpg in Keep and a.jpg in the binned Old, and then opens Spare. */
async function leaveBin(page: any, held: { wait: boolean }) {
  await hideOn(page, "Sam");
  await page.getByLabel("Tick b.jpg", { exact: true }).first().click();
  await go(page, "#/folders/4");
  await page.getByLabel("Tick a.jpg", { exact: true }).first().click();
  held.wait = true;
  await go(page, "#/folders/5");
  await page.getByText("Looking at what is ticked").first().waitFor();
}
/** Every way to act: the words or nothing, never a Plan. */
async function tryAll(page: any, plans: any[]) {
  for (const label of ["Copy…", "Move…", "Rename…"]) assert.equal(await page.getByRole("button", { name: label, exact: true }).isDisabled(), true, label);
  assert.equal(await page.getByRole("button", { name: "Download zip" }).isDisabled(), true);
  for (const k of ["F5", "F6", "F2", "Shift+F2"]) await page.keyboard.press(k);
  assert.equal(await page.locator("dialog[open]").count(), 0);
  await page.keyboard.press("Control+c");
  assert.equal(await page.getByText("cut or copied", { exact: false }).count(), 0);
  for (const open of ["F8", "button"]) {
    if (open === "F8") await page.keyboard.press("F8");
    else await page.getByRole("button", { name: "Delete…", exact: true }).click();
    assert.match(await page.locator("dialog[open]").innerText(), /Looking at what is ticked/);
    await page.keyboard.press("Escape");
  }
  await page.keyboard.press("Control+k");
  await page.keyboard.type("Delete what is ticked");
  await page.keyboard.press("Enter");
  assert.match(await page.locator("dialog[open]").innerText(), /Looking at what is ticked/);
  await page.keyboard.press("Escape");
  assert.deepEqual(plans, []);
}

it("a tick left behind in the Safe Bin: the ticks stay and every action waits until the answer", async () => {
  const plans: any[] = [];
  const held = holder();
  const page = await open("#/folders/6", owner(held, plans));
  await leaveBin(page, held);
  assert.match(await bar(page), /2 files ticked/);
  await tryAll(page, plans);
  held.go();
  await page.getByText("Ticks on hidden rows were cleared").waitFor();
  assert.match(await bar(page), /1 file ticked/);
  await page.keyboard.press("F8");
  await page.waitForTimeout(400);
  assert.match(JSON.stringify(plans), /f61/);
  assert.doesNotMatch(JSON.stringify(plans), /f41|d5/);
});

it("a list that cannot be read: the ticks stay, the actions go on waiting, Unselect all lets go", async () => {
  const plans: any[] = [];
  const held = holder();
  const page = await open("#/folders/6", owner(held, plans));
  held.fail = true;
  await leaveBin(page, held);
  held.go();
  await page.getByText("a list could not be read").first().waitFor();
  assert.match(await bar(page), /2 files ticked/);
  await tryAll(page, plans);
  await page.getByRole("button", { name: "Unselect all" }).first().click();
  assert.equal(await page.locator(".waits").count(), 0, "nothing waits any more");
});

it("leaving a folder that is not in the Safe Bin looks at nothing: Delete at once is on the tick", async () => {
  const plans: any[] = [];
  const page = await open("#/folders/6", owner(holder(), plans));
  await hideOn(page, "Sam");
  await page.getByLabel("Tick b.jpg", { exact: true }).first().click();
  await go(page, "#/folders/5");
  await page.waitForTimeout(400);
  await page.keyboard.press("F8");
  await page.waitForTimeout(400);
  assert.match(JSON.stringify(plans), /f61/);
  assert.equal(await page.getByText("Looking at what is ticked").count(), 0);
});

it("Two panels: a panel leaves a folder in the Safe Bin, and every action waits until the answer", async () => {
  const plans: any[] = [];
  const held = holder();
  const top = [panelRow("folder", 4, "Old"), panelRow("folder", 5, "Spare")];
  const pan = (id: number, path: string, rows: unknown[], x = {}) => ({ id, path, top: id === 1, crumbs: id === 1 ? [{ id: 1, name: "Archive" }] : [{ id: 1, name: "Archive" }, { id, name: path }], label: null, own: null, leave: null, offset: 0, total: rows.length, rows, binHidden: { folders: 0, files: 0 }, ...x });
  const base = owner(held, plans);
  const page = await open("#/protected", (p, q, body) => {
    if (p === "/api/protected") return { rows: [] };
    if (p === "/api/panel/4") return pan(4, "Old", [panelRow("file", 41, "a.jpg")], { binnedHere: true });
    if (p.startsWith("/api/panel/")) return pan(1, "", top);
    return base(p, q, body);
  });
  await page.evaluate(() => {
    localStorage.setItem("tidydrive.hide-bin.Sam", "1");
    localStorage.setItem("tidydrive.panels", JSON.stringify({ sides: [{ dir: 4, mode: "list", only: false }, { dir: 0, mode: "list", only: false }], active: 0 }));
    location.hash = "#/panels";
  });
  await page.reload();
  await page.getByLabel("Tick a.jpg", { exact: true }).click();
  held.wait = true;
  await page.locator('[data-panel][data-side="0"] [role="option"]').first().click();
  await page.keyboard.press("Backspace");
  await page.getByText("Looking at what is ticked").first().waitFor();
  await tryAll(page, plans);
  held.go();
  await page.getByText("Ticks on hidden rows were cleared").waitFor();
});
