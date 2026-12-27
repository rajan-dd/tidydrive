// P4 change list 1, items 3 and 5 to 7, on the real pages.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { down, folders, node, noBrowser, noRows, open, treeFile, up } from "./browser.ts";

before(up);
after(down);
const it = (name: string, run: () => Promise<void>) => test(name, { skip: noBrowser }, run);

const DRIVE = "drive:K";
/** The hex of "DCIM". */
const DCIM = "4443494d";
const places = (writable: boolean) => ({ places: [{ id: "archive", name: "Archive", kind: "archive", state: "", open: true, writable: true }, { id: DRIVE, name: "CAM", kind: "drive", state: "", open: true, writable, canAllowChanges: true }], away: false });
const row = (kind: string, id: number, name: string) => ({ kind, id, name, files: 0, size: 100, modified: 1700000000, badge: null, hollow: false, text: "", group: null, where: "", copies: 0, mark: "only" });
const pan = (rows: unknown[], x = {}) => ({ id: 1, path: "", top: true, crumbs: [{ id: 1, name: "Archive" }], label: null, own: null, leave: null, offset: 0, total: rows.length, rows, ...x });
const lead = async (page: any) => {
  const at = page.locator("dialog[open] .lead-in");
  await at.waitFor();
  return (await at.innerText()).replace(/\s+/g, " ");
};

it("item 3: Two panels, a drive's folder opposite that cannot be read is named by its own name", async () => {
  const page = await open("#/protected", (p) => {
    if (p === "/api/places") return places(true);
    if (p === "/api/protected") return { rows: [] };
    if (p.startsWith("/api/panel/")) return pan([row("file", 2, "a.jpg")]);
    if (p === "/api/place/list") return [500, { error: "The drive did not answer." }];
    if (p === "/api/files/plan") return { id: 1, button: "Copy", lines: [], needsDialog: true, problem: "", instant: false };
  });
  await page.evaluate(([d, rel]: string[]) => {
    localStorage.setItem("tidydrive.panels", JSON.stringify({ sides: [{ dir: 0, mode: "list", only: false }, { dir: 0, place: d, rel, mode: "list", only: false }], active: 0 }));
    location.hash = "#/panels";
  }, [DRIVE, DCIM]);
  await page.getByLabel("Tick a.jpg", { exact: true }).click();
  await page.waitForTimeout(400);
  await page.keyboard.press("F5");
  const t = await lead(page);
  assert.match(t, /DCIM/);
  assert.doesNotMatch(t, /CAM/);
});

it("item 3: Folders, the same for a drive's folder that cannot be read", async () => {
  const page = await open(`#/folders/${DRIVE}/${DCIM}`, folders([], (p) => {
    if (p === "/api/places") return places(true);
    if (p === "/api/place/list") return [500, { error: "The drive did not answer." }];
    if (p === "/api/place/tree") return { children: [] };
  }));
  await page.getByRole("button", { name: "New folder", exact: true }).click();
  const t = await page.locator("dialog[open]").innerText();
  assert.match(t, /DCIM/);
  assert.doesNotMatch(t, /CAM/);
  // And a tick on the whole of it is not named as the drive.
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Tick all" }).click();
  const move = await page.getByRole("button", { name: "Move…", exact: true }).getAttribute("title");
  assert.match(move!, /'DCIM'/);
});

it("item 5: on a locked drive Move from Ctrl+K says why; the greyed button's key does nothing", async () => {
  const asked: string[] = [];
  const page = await open(`#/folders/${DRIVE}/${DCIM}`, folders([], (p) => {
    if (p === "/api/places") return places(false);
    if (p === "/api/place/list") return { place: DRIVE, rel: DCIM, shown: "", crumbs: [{ rel: "", name: "CAM" }, { rel: DCIM, name: "DCIM" }], rows: [], total: 0, writable: false };
    if (p === "/api/place/tree") return { children: [] };
  }), asked);
  const why = page.getByText("Allow changes on this drive first", { exact: false });
  await page.getByRole("button", { name: "Move…", exact: true }).waitFor();
  await page.keyboard.press("F6");
  await page.waitForTimeout(300);
  assert.equal(await page.locator("dialog[open]").count(), 0);
  assert.equal(await why.filter({ visible: true }).count(), 0);
  await page.keyboard.press("Control+k");
  await page.keyboard.type("Move what is ticked");
  await page.keyboard.press("Enter");
  await why.filter({ visible: true }).first().waitFor();
  assert.equal(await page.locator("dialog[open]").count(), 0);
  assert.ok(!asked.some((a) => a.includes("/api/files/plan")));
});

/** 500 files with a name filter's Tick all, `renewals` times read again while a later slice is
 *  on its way. */
async function renewed(renewals: number) {
  const file = (i: number) => row("file", 1000 + i, `${i}.jpg`);
  let left = 0;
  let page: any;
  page = await open("#/panels", async (p, q) => {
    if (!p.startsWith("/api/panel/")) return undefined;
    const from = Number(q.get("offset"));
    const n = Math.max(0, Math.min(Number(q.get("limit")), 500 - from));
    if (from === 420 && left > 0) {
      left -= 1;
      // The marks changed: the list is read again, and takes the place of the one on show.
      await page.evaluate(() => window.dispatchEvent(new CustomEvent("td:marks")));
      await page.waitForTimeout(700);
    }
    return pan(Array.from({ length: n }, (_, i) => file(from + i)), { offset: from, total: 500 });
  });
  await page.getByText("0.jpg").first().click();
  await page.keyboard.type("jpg");
  await page.waitForTimeout(800);
  left = renewals;
  await page.locator("[data-panel][data-side='0'] button:has-text('Tick all shown')").first().click();
  await page.waitForTimeout(1000 + renewals * 1500);
  assert.equal(left, 0, "the list was read again while Tick all went on");
  return page;
}

it("item 6: Tick all tries once more when the list was read again meanwhile", async () => {
  const page = await renewed(1);
  assert.match((await page.locator(".action-bar").innerText()).replace(/\s+/g, " "), /\b500 files ticked/);
});

it("item 6: and says so when it was read again twice", async () => {
  const page = await renewed(2);
  await page.getByText("The list changed while it was read: nothing was ticked.").waitFor({ timeout: 3000 });
  assert.equal(await page.getByRole("region", { name: "Ticked" }).count(), 0);
});

it("item 7: a Merge whose answer was lost is done with the ticks, as a pressed one is", async () => {
  const page = await open("#/folders", folders([node(2, "Old"), node(3, "Spare")], (p) => {
    if (p === "/api/copy/plan") return { id: 9, button: "Merge 2 folders", typed: false, typedWhy: "", lines: [], files: 0, pairs: [] };
    if (p === "/api/copy/run") return "lost";
    if (p === "/api/selection") return { files: 2, folders: 2, bytes: 200, frees: 0, without: 0, skipped: 0 };
  }));
  await page.getByLabel("Tick Old", { exact: true }).last().click();
  await page.getByLabel("Tick Spare", { exact: true }).last().click();
  await page.getByRole("button", { name: "Merge folders…" }).click();
  const box = page.locator("dialog[open]");
  await box.getByRole("button", { name: "Merge 2 folders" }).click();
  await page.waitForTimeout(800);
  await page.keyboard.press("Escape");
  await page.waitForTimeout(300);
  assert.equal(await page.getByRole("region", { name: "Ticked" }).count(), 0);
});

it("on a drive with ticks in the Archive, the actions take neither them nor the drive's folder", async () => {
  const asked: string[] = [];
  const page = await open("#/folders", folders([node(2, "Old")], (p) => {
    if (p === "/api/places") return places(true);
    if (p === "/api/place/list") return { place: DRIVE, rel: DCIM, shown: "", crumbs: [{ rel: "", name: "CAM" }, { rel: DCIM, name: "DCIM" }], rows: [], total: 0, writable: true };
    if (p === "/api/place/tree") return { children: [] };
    if (p === "/api/selection") return { files: 1, folders: 1, bytes: 100, frees: 0, without: 0, skipped: 0 };
  }), asked);
  await page.getByLabel("Tick Old", { exact: true }).last().click();
  await page.evaluate((at: string) => (location.hash = at), `#/folders/${DRIVE}/${DCIM}`);
  await page.getByText("DCIM").first().waitFor();
  for (const name of ["Move…", "Copy…", "Rename…"]) {
    const button = page.getByRole("button", { name, exact: true });
    assert.equal(await button.isDisabled(), true, name);
    assert.match((await button.getAttribute("title"))!, /The ticks are in Archive\. Open it/, name);
  }
  for (const k of ["F5", "F6", "F2"]) await page.keyboard.press(k);
  await page.waitForTimeout(300);
  assert.equal(await page.locator("dialog[open]").count(), 0);
  assert.ok(!asked.some((a) => a.includes("/api/files/plan")));
  // Nothing ticked any more: the folder shown is taken again.
  await page.getByRole("button", { name: "Unselect all", exact: true }).click();
  assert.match((await page.getByRole("button", { name: "Move…", exact: true }).getAttribute("title"))!, /'DCIM'/);
});
