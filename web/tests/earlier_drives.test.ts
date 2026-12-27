// Earlier copies on the Drives page: in the card of the drive or share they are of, and below the
// drives for those that are not plugged in. On the real page.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { down, drives, ME, noBrowser, open, part, up } from "./browser.ts";

before(up);
after(down);
const it = (name: string, run: () => Promise<void>) => test(name, { skip: noBrowser }, run);

const copy = (id: number, drive: string, label: string, newest = false) => ({ id, state: "done", created: 1_760_000_000, finished: 1_760_000_000, target: `Drives/${label}/${id}`, copied: 13569, linked: 12, message: "", drive, label, newest, leftOut: 9524, mayShow: true, lists: ["copied"], job: null });
const copies = [copy(5, "k1", "Cam", true), copy(4, "k1", "Cam"), copy(3, "share:ab", "Old PC", true), copy(2, "share:ab", "Old PC"), copy(1, "gone1", "Blue stick", true)];
const drive = { id: "sda", model: "Stick", vendor: "Acme", size: 1e9, health: null, can_eject: true, busy: [], parts: [part("k1", "Cam")] };
const share = { key: "ab", id: "share:ab", name: "Old PC", state: "connected", words: "Connected", copy: null };
const page = async (me: unknown, asked: string[] = []) => {
  const p = await open("#/drives", (path) => (path === "/api/me" ? me : path === "/api/drives" ? drives([drive], [share]) : path === "/api/drives/copy/earlier" ? { copies, more: false } : undefined), asked);
  await p.locator(".detail h2").waitFor();
  return p;
};

it("a drive's card and a share's card list their earlier copies, and the others are below the drives", async () => {
  const asked: string[] = [];
  const p = await page(ME, asked);
  const card = p.locator(".detail details.earlier");
  const away = p.locator(".list-pane details.earlier");
  await card.locator("summary").click();
  await away.locator("summary").click();
  assert.deepEqual(await card.locator(".path").allInnerTexts(), ["Drives › Cam › 4"]);
  assert.deepEqual(await away.locator(".path").allInnerTexts(), ["Drives › Blue stick › 1"]);
  assert.match(await away.innerText(), /^Copies from drives that are not plugged in/);
  // The page looks at the drives every two seconds; the same drives are no reason to read it again.
  const reads = () => asked.filter((a) => a.endsWith("/api/drives/copy/earlier")).length;
  const before = reads();
  await p.waitForTimeout(4500);
  assert.equal(reads(), before);
  if (process.env.TD_SHOT) await p.screenshot({ path: process.env.TD_SHOT });
  await p.getByRole("option", { name: /Old PC/ }).click();
  await card.locator("summary").click();
  assert.deepEqual(await card.locator(".path").allInnerTexts(), ["Drives › Old PC › 2"]);
});

it("a viewer is shown no earlier copies, and none are asked for", async () => {
  const asked: string[] = [];
  const p = await page({ ...ME, owner: false, role: "viewer", everything: true }, asked);
  await p.waitForTimeout(500);
  assert.equal(await p.locator("details.earlier").count(), 0);
  assert.ok(!asked.some((a) => a.includes("/api/drives/copy/earlier")));
});
