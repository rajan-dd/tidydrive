// Ticks are kept across places. A dragged row never carries the ticks of another place, and where
// the file actions do not take the ticks, the page says where those are.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { down, folders, node, noBrowser, open, treeFile, up } from "./browser.ts";

before(up);
after(down);
const it = (name: string, run: () => Promise<void>) => test(name, { skip: noBrowser }, run);

const A = "drive:A";
const B = "drive:B";
const S = "share:S";
const hex = (s: string) => Buffer.from(s).toString("hex");
const TICKED = hex("ticked.jpg");

const places = {
  places: [
    { id: "archive", name: "Archive", kind: "archive", state: "", open: true, writable: true },
    { id: A, name: "CAM", kind: "drive", state: "", open: true, writable: true, canAllowChanges: true },
    { id: B, name: "USB", kind: "drive", state: "", open: true, writable: true, canAllowChanges: true },
    { id: S, name: "OLDPC", kind: "share", state: "connected", open: true, writable: false },
    { id: "bin", name: "Safe Bin", kind: "bin", state: "", open: true, writable: false },
  ],
  away: false,
};
const live = (name: string, rel: string, x = {}) => ({ kind: "file", name, rel, size: 100, modified: 1700000000, ...x });
/** A place's list: its top holds ticked.jpg, its folder DCIM holds shown.jpg. */
function list(q: URLSearchParams) {
  const [place, rel] = [q.get("place")!, q.get("rel") ?? ""];
  const rows =
    place === "bin"
      ? [live("ticked.jpg", TICKED, { binned: { batch: "b1", n: 1, days: 5, path: "ticked.jpg", canAct: true } })]
      : rel
        ? [live("shown.jpg", hex("DCIM/shown.jpg"))]
        : [live("ticked.jpg", TICKED)];
  const crumbs = [{ rel: "", name: place }, ...(rel ? [{ rel, name: "DCIM" }] : [])];
  return { place, rel, shown: "", crumbs, rows, total: rows.length, writable: true };
}

const top = node(1, "");
const shownFolder = node(2, "Shownfolder");
const prow = (kind: string, id: number, name: string) => ({ kind, id, name, files: 0, size: 100, modified: 1700000000, badge: null, hollow: false, text: "", group: null, where: "", copies: 0, mark: "only" });
const panel = (rows: unknown[]) => ({ id: 1, path: "", top: true, crumbs: [{ id: 1, name: "Archive" }], label: null, own: null, leave: null, offset: 0, total: rows.length, rows });

/** Every body the page sent. */
let sent: { path: string; body: any }[] = [];
const answers = folders([shownFolder], (p, q, body) => {
  if (body) sent.push({ path: p, body });
  if (p === "/api/places") return places;
  if (p === "/api/place/list") return list(q);
  if (p === "/api/place/tree") return { children: [] };
  if (p === "/api/tree/0/rows" || p === "/api/tree/1/rows") return { rows: [treeFile(9, "ticked.jpg")], total: 1, page: 0, pages: 1, onlyHere: 1, copiesHere: 0 };
  if (p.startsWith("/api/panel/")) return panel([prow("file", p.endsWith("/2") ? 7 : 9, p.endsWith("/2") ? "shown.jpg" : "ticked.jpg")]);
  if (p === "/api/files/plan") return { id: 1, button: "Go", lines: [], needsDialog: true, problem: "", instant: false };
});

const goto = async (page: any, hash: string) => {
  await page.evaluate((h: string) => (location.hash = h), hash);
  await page.waitForTimeout(250);
};
const tickIt = async (page: any) => {
  const box = page.getByLabel("Tick ticked.jpg", { exact: true }).first();
  await box.click();
  await page.locator(".act-count").waitFor();
  // The Drives page takes a hand-off out again at once, so what is handed over is noted here.
  await page.evaluate(() => {
    const set = Storage.prototype.setItem;
    Storage.prototype.setItem = function (k: string, v: string) {
      if (k === "tidydrive.choose") (window as any).handed = v;
      set.call(this, k, v);
    };
  });
};
const chosen = (page: any) => page.evaluate(() => JSON.parse((window as any).handed ?? "null"));
const forget = (page: any) => page.evaluate(() => ((window as any).handed = undefined));
/** The words on the page outside the bar's ticked line. */
const said = async (page: any) => (await page.locator("body").innerText()).replace(/\s+/g, " ");

it("Folders: a row of another drive with a ticked row's path is dragged by itself", async () => {
  const page = await open(`#/folders/${A}`, answers);
  await tickIt(page);
  await goto(page, `#/folders/${B}`);
  await page.locator(".row", { hasText: "ticked.jpg" }).first().dragTo(page.locator(".tree-scroll .place-row").first());
  await page.waitForTimeout(300);
  assert.equal((await chosen(page))?.place, B);
});

/** Two panels, with the left side at `left` and the right one at `right`. */
async function panels(ticks: string, right: { place?: string; rel?: string; dir?: number }) {
  const page = await open("#/protected", answers);
  const left = ticks === "archive" ? { dir: 0 } : { dir: 0, place: ticks, rel: "" };
  await page.evaluate(
    (sides: unknown[]) => {
      localStorage.setItem("tidydrive.panels", JSON.stringify({ sides, active: 0 }));
      location.hash = "#/panels";
    },
    [left, { dir: 0, ...right }].map((s) => ({ mode: "list", only: false, ...s })),
  );
  await tickIt(page);
  // The other side is the one worked on, with the cursor on its row.
  await page.locator('[data-panel][data-side="1"] .prow').first().click();
  await page.waitForTimeout(200);
  sent = [];
  return page;
}


for (const [ticks, name] of [[S, "OLDPC"], ["bin", "Safe Bin"]] as const) {
  it(`Two panels: ticks on ${name}, on a side of the Archive: the greyed actions and Copy say where the ticks are`, async () => {
    const page = await panels(ticks, { dir: 2 });
    const words = `The ticks are in ${name}. Open it to work on them, or press Unselect all.`;
    for (const label of ["Move…", "Rename…"]) {
      const b = page.locator(`.action-bar button[aria-label="${label}"]`).first();
      assert.equal(await b.isDisabled(), true, label);
      assert.equal(await b.getAttribute("title"), words, label);
    }
    await page.keyboard.press("Control+c");
    await page.waitForTimeout(150);
    assert.equal(await page.locator(".clip-chip").count(), 0);
    assert.ok((await said(page)).includes(words));
    assert.equal(sent.length, 0);
  });
}
