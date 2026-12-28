// The drive pages while things change under them: an answer that comes when another drive is on
// show, a drive that is pulled, a change the server refuses. The pages' own scripts run here
// (pagescript.ts).
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test, type TestContext } from "node:test";
import { flush, page, server, store } from "./pagescript.ts";

const g = globalThis as Record<string, unknown>;
g.document = { hidden: true, activeElement: null, body: {}, querySelector: () => null };
g.window = { matchMedia: () => ({ matches: false }), dispatchEvent: () => true };

const owner = { role: "owner", owner: true, ownerName: "Sam" };
const part = (n: string, more: Record<string, unknown> = {}) => ({
  id: `sd${n}-${n}/sd${n}1`, key: `key-${n}`, label: `Drive ${n}`, fstype: "exfat", size: 8e9, free: 4e9, used: 4e9, state: "mounted-ro", message: "",
  path: `/usb/${n}`, can_allow_changes: true, scan: null, copy: null, ...more,
});
const drive = (n: string, more: Record<string, unknown> = {}) => ({ id: `sd${n}-${n}`, model: "Stick", vendor: "Acme", size: 8e9, health: null, can_eject: true, busy: [], parts: [part(n, more)] });
const share = (n: string, more: Record<string, unknown> = {}) => ({ key: n, id: `share:${n}`, name: `Share ${n}`, state: "connected", words: "Connected", copy: null, ...more });
const listed = (drives: unknown[], shares: unknown[] = []) => ({ ok: true, drives, shares, sharesReady: true, archiveFree: 0, keepFree: 0 });
const job = (id: number, state: string, more: Record<string, unknown> = {}) => ({ id, state, files: 3, haveFiles: 3, newFiles: 0, message: `Job ${id} is ${state}.`, by: { size: 0, quick: 0, full: 0 }, ...more });
const planOf = (id: number) => ({ id, target: "Drives/x", targetShown: "Archive > Drives", files: 0, names: false });

const SWITCH = /role="switch"[\s\S]*?onchange=\{(.*)\}\n/;
const SEE = ["row", "list", "said", "saidBad", "chosen", "chosenShare", "share", "adding", "plan", "looking", "inside", "insideProblem", "folder", "status", "startingHere", "pending", "gone", "unlocking"];
const DO = ["chooseDrive", "load", "startScan", "stopWork", "switchChanges", "eject", "look", "chooseShare", "shareAsk", "addShare", "stopShareCopy", "showNames", "pressed", "sharePressed"];

/** The Drives page with this list on show. `see(list)`: the next look at the drives gives it. */
async function drives(t: TestContext, first: unknown, more: Record<string, unknown> = {}) {
  const s = server();
  const p = await page("Drives.svelte", { given: { me: owner }, see: [...SEE, ...DO], handlers: { flip: SWITCH }, with: { ...s.with, ...more } });
  t.after(() => p.leave());
  await s.last("/api/drives").ok(first);
  return {
    p,
    s,
    see: async (l: unknown) => {
      void p.load();
      await s.last("/api/drives").ok(l);
    },
    /** A press on a drive's row, as the page draws it. */
    go: async (n: string) => {
      if (p.chooseDrive) p.chooseDrive(`key-${n}`);
      else {
        p.chosenShare = "";
        p.adding = false;
        p.chosen = `key-${n}`;
      }
      flush();
      await s.settle();
    },
  };
}

/** Copy to Archive for drive A. */
async function copier(t: TestContext, key = "key-A", more: Record<string, unknown> = {}) {
  const s = server();
  const said: string[] = [];
  const pressed: number[] = [];
  const p = await page("CopyToArchive.svelte", {
    given: { me: owner, part: { key }, label: "Drive A", copy: null, say: (w: string) => said.push(w), reload: async () => {}, pressed: (id: number) => pressed.push(id), ...more },
    see: ["makePlan", "copyNow", "plan", "planFor", "pending", "into", "pick", "picking", "choosing", "counted"],
    with: s.with,
  });
  t.after(() => p.leave());
  const go = (n: string) => {
    p.given.part = { key: n };
    p.given.label = `Drive ${n}`;
    flush();
  };
  return { p, s, said, pressed, go, shown: () => !!p.plan && p.planFor === p.given.part.key };
}

// ---- PAGES-2 ----

test("PAGES-2 a Plan of drive A that comes late is never on show under drive B", async (t) => {
  const { p, s, said, go, shown } = await copier(t);
  void p.makePlan();
  go("key-B");
  const waits = p.pending;
  await s.last("/api/drives/plan").ok(planOf(1));
  assert.equal(shown(), false);
  assert.equal(waits, "", "drive B's own buttons are free meanwhile");
  assert.equal(p.plan, null);
  assert.deepEqual(said, []);
});

test("PAGES-2 nor its refusal, and no folder picker opens for it", async (t) => {
  const { p, s, said, go } = await copier(t, "key-A", { me: { role: "family", owner: false } });
  void p.makePlan();
  go("key-B");
  await s.last("/api/drives/plan").no("Pick one of your folders.");
  assert.deepEqual(said, []);
  assert.equal(p.picking, false);
});

test("PAGES-2 a late Plan neither shows after a way back to A, nor ends the wait for B's own", async (t) => {
  const { p, s, go, shown } = await copier(t);
  void p.makePlan({ include: ["61"], exclude: [] });
  const ofA = s.last("/api/drives/plan");
  go("key-B");
  void p.makePlan();
  const ofB = s.last("/api/drives/plan");
  assert.equal(ofB.body.part, "key-B");
  await ofA.ok(planOf(1));
  assert.equal(p.pending, "plan", "B's Plan is still being made");
  go("key-A");
  await ofB.ok(planOf(2));
  // Its choice is gone with the change of drive: "Everything on the drive" would stand over it.
  assert.equal(shown(), false);
  assert.equal(p.plan, null);
});

test("PAGES-2 the second ask of the first Plan is for the same drive, or not made", async (t) => {
  const { p, s, go } = await copier(t);
  void p.makePlan();
  go("key-B");
  await s.last("/api/drives/plan").ok({ ...planOf(1), namesAllowed: true, namesDefault: true });
  assert.equal(s.calls.filter((c) => c.path === "/api/drives/plan").length, 1);
});

test("PAGES-2 a count that comes after its Plan is not kept for the next one", async (t) => {
  t.mock.timers.enable({ apis: ["setInterval"] });
  const { p, s } = await copier(t, "share:a");
  void p.makePlan({ include: ["61"], exclude: [] });
  t.mock.timers.tick(1000);
  await s.last("/api/drives/plan").ok(planOf(1));
  await s.last("/api/drives").ok({ counting: [{ part: "share:a", folders: 1, files: 9 }] });
  assert.equal(p.counted, null);
});

test("PAGES-2 a choice being made for A is closed with it, and never used for B", async (t) => {
  const { p, go } = await copier(t);
  p.choosing = true;
  p.picking = true;
  go("key-B");
  assert.equal(p.choosing, false);
  assert.equal(p.picking, false);
});

test("PAGES-2 a copy of A that starts late is said of A, and B does not wait for its end", async (t) => {
  const { p, s, said, pressed, go } = await copier(t);
  void p.makePlan();
  await s.last("/api/drives/plan").ok(planOf(1));
  void p.copyNow();
  go("key-B");
  p.plan = null; // The page does this when another drive is chosen.
  await s.last("/api/drives/copy").ok({ ok: true });
  assert.equal(said.length, 1);
  assert.match(said[0]!, /Drive A/);
  assert.deepEqual(pressed, []);
  assert.equal(p.pending, "");
});

test("PAGES-2 a copy of A that is refused late names A", async (t) => {
  const { p, s, said, go } = await copier(t);
  void p.makePlan();
  await s.last("/api/drives/plan").ok(planOf(1));
  void p.copyNow();
  go("key-B");
  await s.last("/api/drives/copy").no("The Archive is full.");
  assert.deepEqual(said, ["Drive A: The Archive is full."]);
});

test("PAGES-2 what is inside A never shows as what is inside B", async (t) => {
  const { p, s, go } = await drives(t, listed([drive("A"), drive("B")]));
  void p.look("");
  const ofA = s.last("/api/drives/inside");
  await go("B");
  void p.look("");
  const ofB = s.last("/api/drives/inside");
  await ofB.ok({ folder: "", folders: [], files: [{ name: "b" }] });
  await ofA.ok({ folder: "", folders: [], files: [{ name: "a" }] });
  assert.equal(p.inside.files[0].name, "b");
  void p.look("x");
  await s.last("/api/drives/inside").no("It cannot be read.");
  assert.equal(p.inside, null, "the folder before it does not stand under the error");
});

test("PAGES-2 a scan and a stop of A are not said as of B", async (t) => {
  const { p, s, go } = await drives(t, listed([drive("A"), drive("B")]));
  void p.startScan();
  await go("B");
  await s.last("/api/drives/scan").ok({ ok: true });
  assert.match(p.said, /Drive A/);
  assert.doesNotMatch(p.said, /Drive B/);
  await go("A");
  void p.stopWork();
  await go("B");
  await s.last("/api/drives/stop").ok({ ok: true });
  assert.doesNotMatch(p.said, /Stopping/);
  await go("A");
  void p.stopWork();
  await go("B");
  await s.last("/api/drives/stop").no("Nothing runs.");
  assert.equal(p.said, "Drive A: Nothing runs.");
});

test("PAGES-2 an Eject of A that ends late leaves B on show", async (t) => {
  const { p, s, go } = await drives(t, listed([drive("C"), drive("A"), drive("B")]));
  await go("A");
  void p.eject();
  await go("B");
  await s.last("/api/drives/eject").ok({ ok: true, text: "Drive A was ejected. It is safe to unplug." });
  await s.last("/api/drives").ok(listed([drive("C"), drive("B")]));
  assert.equal(p.row.part.key, "key-B");
  assert.match(p.said, /Drive A was ejected/);
});

test("PAGES-2 a share that is forgotten or added late does not take the page away", async (t) => {
  const { p, s, go } = await drives(t, listed([drive("A")], [share("a"), share("b")]));
  p.chooseShare("share:a");
  flush();
  void p.shareAsk("forget");
  p.chooseShare("share:b");
  flush();
  await s.last("/api/shares/forget").ok({ ok: true, text: "The share a was forgotten." });
  assert.equal(p.chosenShare, "share:b");
  await s.last("/api/drives").ok(listed([drive("A")], [share("b")]));
  p.chosenShare = "";
  p.adding = true;
  void p.addShare({ preventDefault() {} });
  await go("A");
  await s.last("/api/shares/add").ok({ ok: true, text: "The share c was added.", id: "share:c" });
  await s.last("/api/drives").ok(listed([drive("A")], [share("b"), share("c")]));
  assert.equal(p.chosenShare, "");
});

test("PAGES-2 an older look at the drives never replaces a newer one", async (t) => {
  const { p, s } = await drives(t, listed([drive("A"), drive("B")]));
  void p.load();
  const older = s.last("/api/drives");
  void p.load();
  await s.last("/api/drives").ok(listed([drive("B")]));
  await older.ok(listed([drive("A"), drive("B")]));
  assert.equal(p.list.drives.length, 1);
});

// ---- PAGES-7 ----

test("PAGES-7 the switch of a drive shows what is, also after a refusal", async (t) => {
  const { p, s } = await drives(t, listed([drive("A"), drive("B")]));
  const box = { checked: true };
  void p.flip({ currentTarget: box });
  const early = box.checked;
  assert.equal(s.last("/api/drives/").path, "/api/drives/allow-changes");
  await s.last("/api/drives/allow-changes").no("The drive is busy.");
  assert.equal(box.checked, false, "refused, so still off");
  assert.equal(early, false, "not on before it is");
  await s.last("/api/drives").ok(listed([drive("A", { state: "mounted-rw" })]));
  // And back: a drive that stays open for changes never looks read-only.
  box.checked = false;
  void p.flip({ currentTarget: box });
  assert.equal(s.last("/api/drives/").path, "/api/drives/read-only");
  await s.last("/api/drives/read-only").no("The drive is busy.");
  assert.equal(box.checked, true);
});

test("PAGES-7 the switch of the nightly scan shows what is, also after a refusal", async (t) => {
  const s = server();
  const p = await page("Home.svelte", {
    given: { progress: { state: "idle", nightly: null, nightlyKept: "02:30" }, changed: async () => {} },
    see: [],
    handlers: { night: /type="checkbox"[\s\S]*?onchange=\{(.*)\}\n/ },
    with: s.with,
  });
  t.after(() => p.leave());
  const box = { checked: true };
  void p.night({ currentTarget: box });
  assert.deepEqual(s.last("/api/scan/nightly").body, { at: "02:30" });
  await s.last("/api/scan/nightly").no("It could not be saved.");
  assert.equal(box.checked, false);
  p.given.progress = { state: "idle", nightly: "02:30", nightlyKept: "02:30" };
  flush();
  box.checked = false;
  void p.night({ currentTarget: box });
  assert.deepEqual(s.last("/api/scan/nightly").body, { at: null });
  await s.last("/api/scan/nightly").no("It could not be saved.");
  assert.equal(box.checked, true);
});

test("the switch and the times of the nightly pause show what is, also after a refusal", async (t) => {
  const s = server();
  const kept = { from: "00:15", to: "07:00" };
  const p = await page("Home.svelte", {
    given: { progress: { state: "idle", quiet: null, quietKept: kept }, changed: async () => {} },
    see: ["rest", "restAt"],
    // (The box calls `rest` with itself.)
    with: s.with,
  });
  t.after(() => p.leave());
  const box = { checked: true };
  void p.rest(box);
  assert.deepEqual(s.last("/api/scan/quiet").body, kept);
  await s.last("/api/scan/quiet").no("It could not be saved.");
  assert.equal(box.checked, false);
  p.given.progress = { state: "idle", quiet: kept, quietKept: kept };
  flush();
  box.checked = false;
  void p.rest(box);
  assert.deepEqual(s.last("/api/scan/quiet").body, {});
  await s.last("/api/scan/quiet").no("It could not be saved.");
  assert.equal(box.checked, true);
  void p.restAt({ value: "06:00" }, "to");
  assert.deepEqual(s.last("/api/scan/quiet").body, { from: "00:15", to: "06:00" });
  await s.last("/api/scan/quiet").ok({ ok: true });
  // An emptied field goes back to what is kept, and nothing is sent.
  const empty = { value: "" };
  void p.restAt(empty, "from");
  assert.equal(empty.value, "00:15");
  assert.deepEqual(s.last("/api/scan/quiet").body, { from: "00:15", to: "06:00" });
});

// ---- PAGES-12 ----

test("PAGES-12 an old scan or copy of another drive is not said as just finished", async (t) => {
  const { p, see, go } = await drives(t, listed([drive("A", { scan: job(1, "running"), copy: job(5, "running") }), drive("B", { scan: job(2, "done"), copy: job(6, "done") })]));
  await go("B");
  assert.equal(p.said, "");
  // The end of the one on show is said.
  await go("A");
  await see(listed([drive("A", { copy: job(5, "done") }), drive("B")]));
  assert.equal(p.said, "Job 5 is done.");
});

test("PAGES-12 nor an old copy of another share", async (t) => {
  const { p, s, see } = await drives(t, listed([], [share("a", { copy: job(7, "running") }), share("b", { copy: job(8, "done") })]));
  p.chooseShare("share:a");
  flush();
  await s.settle();
  p.chooseShare("share:b");
  flush();
  await s.settle();
  assert.equal(p.said, "");
  await see(listed([], [share("a"), share("b", { copy: job(9, "running") })]));
  await see(listed([], [share("a"), share("b", { copy: job(9, "failed") })]));
  assert.equal(p.said, "Job 9 is failed.");
});

test("PAGES-12 a copy pressed on A does not keep the end of B's unsaid", async (t) => {
  const { p, see, go } = await drives(t, listed([drive("A"), drive("B", { copy: job(6, "running") })]));
  p.pressed(5);
  await go("B");
  await see(listed([drive("A"), drive("B", { copy: job(6, "done") })]));
  assert.equal(p.said, "Job 6 is done.");
});

test("PAGES-12 what was said of A goes when B is chosen; that A was ejected stays until then", async (t) => {
  const { p, s, go } = await drives(t, listed([drive("A"), drive("B")]));
  void p.stopWork();
  await s.last("/api/drives/stop").ok({ ok: true });
  assert.match(p.said, /Stopping/);
  await go("B");
  assert.equal(p.said, "");
  void p.eject();
  await s.last("/api/drives/eject").ok({ ok: true, text: "Drive B was ejected. It is safe to unplug." });
  await s.last("/api/drives").ok(listed([drive("A")]));
  assert.match(p.said, /Drive B was ejected/);
});

test("PAGES-12 what is said stays when the part on show only changes its key", async (t) => {
  const locked = drive("A", { state: "locked", path: null, key: "locked-key" });
  const { p, see } = await drives(t, listed([locked]));
  p.said = "Drive A was unlocked, read-only.";
  await see(listed([drive("A")]));
  assert.equal(p.chosen, "key-A");
  assert.equal(p.said, "Drive A was unlocked, read-only.");
});

// ---- PAGES-15 ----

test("PAGES-15 Choose… asks for the folders of the place on show, a drive or a share", async (t) => {
  for (const [key, place] of [["0f", "drive:0f"], ["share:0123456789abcdef", "share:0123456789abcdef"]] as const) {
    const s = server();
    const p = await page("CopyToArchive.svelte", { given: { me: owner, part: { key }, label: "X", say() {} }, see: [], handlers: { place: /<ChooseTicks place=\{(.*?)\} name=/ }, with: s.with });
    t.after(() => p.leave());
    assert.equal(p.place, place);
  }
});

// ---- PAGES-18 ----

test("PAGES-18 a drive on show that is pulled leaves none on show, and the page says so", async (t) => {
  const { p, see, go } = await drives(t, listed([drive("A"), drive("B"), drive("C")]));
  await go("B");
  await see(listed([drive("A"), drive("C")]));
  assert.equal(p.row, null, "never the first one: its buttons would act on it");
  assert.equal(p.said, "Drive B was unplugged.");
  // It comes back: it is on show again, and that it is unplugged is no longer said.
  await see(listed([drive("A"), drive("B"), drive("C")]));
  assert.equal(p.row.part.key, "key-B");
  assert.equal(p.said, "");
});

test("PAGES-18 a helper that does not answer is not a pulled drive", async (t) => {
  const { p, see, go } = await drives(t, listed([drive("A"), drive("B")]));
  await go("B");
  p.unlocking = { id: "sdB-B/sdB1", fstype: "", unlock: [], name: "Drive B" };
  // As the server says it (src/drives/helper.rs): the list is ok, and the helper is away.
  await see({ ok: true, away: true, drives: [], sharesReady: false });
  assert.equal(p.status, "Drive support is not running on the server.");
  assert.ok(p.unlocking, "nor does the Unlock dialog close");
  assert.equal(p.said, "");
  await see(listed([drive("A"), drive("B")]));
  assert.equal(p.row.part.key, "key-B");
});

test("PAGES-18 after Eject no other drive takes the place of the one that went", async (t) => {
  const { p, s, go, see } = await drives(t, listed([drive("A"), drive("B")]));
  await go("B");
  void p.eject();
  // The list is read before Eject has answered.
  await see(listed([drive("A")]));
  assert.doesNotMatch(p.said, /unplugged/);
  await s.last("/api/drives/eject").ok({ ok: true, text: "Drive B was ejected. It is safe to unplug." });
  await s.last("/api/drives").ok(listed([drive("A")]));
  assert.equal(p.row, null);
  assert.match(p.said, /Drive B was ejected/);
});

test("PAGES-18 with nothing left, the next drive plugged in is on show as at the start", async (t) => {
  const { p, see } = await drives(t, listed([drive("A")]));
  await see(listed([]));
  assert.equal(p.said, "Drive A was unplugged.");
  await see(listed([drive("B")]));
  assert.equal(p.row.part.key, "key-B");
  assert.equal(p.said, "");
});

test("PAGES-18 what was open for the pulled drive is closed", async (t) => {
  const { p, s, see, go } = await drives(t, listed([drive("A"), drive("B")]));
  await go("B");
  void p.look("");
  await s.last("/api/drives/inside").ok({ folder: "", folders: [], files: [] });
  p.plan = planOf(3);
  await see(listed([drive("A")]));
  assert.equal(p.looking, false);
  assert.equal(p.inside, null);
  assert.equal(p.plan, null);
});

test("PAGES-18 a choice handed over is used on its own drive, not on the one shown first", async (t) => {
  store.set("tidydrive.choose", JSON.stringify({ place: "drive:key-B", pick: { include: ["61"], exclude: [] }, into: null }));
  const s = server();
  const p = await page("Drives.svelte", { given: { me: owner }, see: ["row", "said", "copier"], with: s.with });
  t.after(() => p.leave());
  const plans: unknown[] = [];
  p.copier = { makePlan: (pick: unknown) => plans.push([p.row.part.key, pick]) };
  await s.last("/api/drives").ok(listed([drive("A"), drive("B")]));
  await s.settle();
  assert.deepEqual(plans, [["key-B", { include: ["61"], exclude: [] }]]);
  assert.equal(p.said, "");
});

test("PAGES-18 a choice handed over for a drive that is gone is not used on another", async (t) => {
  store.set("tidydrive.choose", JSON.stringify({ place: "drive:key-B", pick: { include: ["61"], exclude: [] }, into: null }));
  const plans: unknown[] = [];
  const s = server();
  const p = await page("Drives.svelte", { given: { me: owner }, see: ["row", "said", "copier"], with: s.with });
  t.after(() => p.leave());
  p.copier = { makePlan: (pick: unknown) => plans.push(pick) };
  await s.last("/api/drives").ok(listed([drive("A")]));
  await s.settle();
  assert.deepEqual(plans, []);
  assert.equal(p.row, null);
  assert.equal(p.said, "The drive with what you ticked is not connected any more. Nothing was copied.");
});

test("PAGES-18 a choice handed over for a drive that is here but not open is refused in words", async (t) => {
  for (const [more, copier] of [[{ state: "locked", path: null }, false], [{ twin: "They cannot be told apart." }, true]] as const) {
    store.set("tidydrive.choose", JSON.stringify({ place: "drive:key-B", pick: { include: ["61"], exclude: [] }, into: null }));
    const plans: unknown[] = [];
    const s = server();
    const p = await page("Drives.svelte", { given: { me: owner }, see: ["said", "copier"], with: s.with });
    t.after(() => p.leave());
    if (copier) p.copier = { makePlan: (pick: unknown) => plans.push(pick) };
    await s.last("/api/drives").ok(listed([drive("A"), drive("B", more)]));
    await s.settle();
    assert.deepEqual(plans, []);
    assert.equal(p.said, "The drive you chose from is not open here now. Nothing was copied.");
  }
});

test("PAGES-18 another stick in the place of an open one is not taken for it, also without a serial number", async (t) => {
  const bare = (n: string, more = {}) => ({ ...drive(n), id: "sdi", parts: [part(n, { id: "sdi/sdi1", ...more })] });
  const { p, see } = await drives(t, listed([bare("A")]));
  await see(listed([bare("B")]));
  assert.equal(p.row, null);
  assert.equal(p.said, "Drive A was unplugged.");
  // The same drive, that a copy of it has joined: still on show.
  await see(listed([bare("A")]));
  await see(listed([bare("A", { twin: "They cannot be told apart." }), drive("C", { key: "key-A", twin: "They cannot be told apart." })]));
  assert.equal(p.row.part.id, "sdi/sdi1");
  assert.equal(p.said, "");
});

test("PAGES-18 a share on show that goes leaves none on show, and the page says so", async (t) => {
  const { p, s, see } = await drives(t, listed([drive("A")], [share("a"), share("b")]));
  p.chooseShare("share:a");
  flush();
  // A helper that is away has no shares to tell of.
  await see({ ok: true, away: true, drives: [], sharesReady: false });
  assert.equal(p.said, "");
  await see(listed([drive("A")], [share("b")]));
  assert.equal(p.said, "Share a is not connected any more.");
  p.said = "";
  assert.equal(p.status, "Choose a drive or a share to see it.", "never drive A in its place");
  p.said = "Share a is not connected any more.";
  await see(listed([drive("A")], [share("a"), share("b")]));
  assert.equal(p.share.id, "share:a");
  assert.equal(p.said, "");
  // Forgotten here: its own sentence, and no drive in its place either.
  void p.shareAsk("forget");
  await see(listed([drive("A")], [share("b")]));
  assert.equal(p.said, "");
  await s.last("/api/shares/forget").ok({ ok: true, text: "The share a was forgotten." });
  await s.last("/api/drives").ok(listed([drive("A")], [share("b")]));
  assert.equal(p.said, "The share a was forgotten.");
  p.said = "";
  assert.equal(p.status, "Choose a drive or a share to see it.");
  // What is drawn goes by the same word.
  const drawn = readFileSync(new URL("../src/pages/Drives.svelte", import.meta.url), "utf8");
  assert.match(drawn, /\{:else if drive && !chosenShare\}/);
  assert.match(drawn, /\{#if drive && !viewer && !chosenShare && !adding\}/);
  assert.match(drawn, /const on = r === row && !chosenShare && !adding/);
});

test("PAGES-18 a choice handed over from a share that is gone or not connected is refused in words", async (t) => {
  for (const now of [[], [share("a", { state: "not-reachable" })], [share("a")]]) {
    store.set("tidydrive.choose", JSON.stringify({ place: "share:a", pick: null }));
    const s = server();
    const p = await page("Drives.svelte", { given: { me: owner }, see: ["said", "status", "shareCopier"], with: s.with });
    t.after(() => p.leave());
    const plans: unknown[] = [];
    p.shareCopier = { makePlan: (x: unknown) => plans.push(x) };
    await s.last("/api/drives").ok(listed([drive("A")], now));
    await s.settle();
    const open = now[0]?.state === "connected";
    assert.equal(plans.length, open ? 1 : 0);
    const gone = "The Windows share you chose from is not in TidyDrive any more. Nothing was copied.";
    assert.equal(p.said, open ? "" : now.length ? "The share you chose from is not open here now. Nothing was copied." : gone);
  }
});

// ---- Review 2 of the joined app, NITs ----

test("N1 what was said of the Add form does not stay under what is shown next", async (t) => {
  const { p, s } = await drives(t, listed([drive("A")], [share("a")]));
  p.adding = true;
  void p.addShare({ preventDefault() {} });
  await s.last("/api/shares/add").no("The password is wrong.");
  assert.equal(p.said, "The password is wrong.");
  p.chooseShare("share:a");
  assert.equal(p.said, "");
  p.adding = true;
  void p.addShare({ preventDefault() {} });
  await s.last("/api/shares/add").ok({ ok: true, text: "The share b was added.", id: "share:b" });
  await s.last("/api/drives").ok(listed([drive("A")], [share("a"), share("b")]));
  assert.equal(p.chosenShare, "share:b");
  assert.equal(p.said, "The share b was added.");
});

test("N2 Starting… and Making the Plan… stand only where they were pressed", async (t) => {
  const { p, s, go } = await drives(t, listed([drive("A"), drive("B")], [share("a")]));
  void p.startScan();
  assert.equal(p.startingHere, true);
  await go("B");
  assert.equal(p.startingHere, false);
  await s.last("/api/drives/scan").ok({ ok: true });
  await s.last("/api/drives").ok(listed([drive("A"), drive("B")], [share("a")]));
  p.chooseShare("share:a");
  flush();
  void p.shareAsk("disconnect");
  assert.notEqual(p.pending, "plan", "no Plan is made");
});

// ---- "Connect again": an ejected drive that is still in its USB port ----

test("an ejected drive still in its port is connected again, and one press at a time", async (t) => {
  const s = server();
  const p = await page("Drives.svelte", { given: { me: owner }, see: ["said", "gone", "goneNow", "out", "joining", "connectAgain"], with: s.with });
  t.after(() => p.leave());
  const outA = { id: "2-1/0:0:0", disk: "disk-A", name: "Drive A" };
  await s.last("/api/drives").ok({ ...listed([]), ejected: [outA] });
  p.gone = [{ id: "disk-A", name: "Drive A", at: Date.now() }, { id: "disk-B", name: "Drive B", at: Date.now() }];
  flush();
  assert.deepEqual(p.goneNow.map((g: { id: string }) => g.id), ["disk-B"], "A has its own row, with the button");
  void p.connectAgain(outA);
  void p.connectAgain(outA);
  assert.equal(s.calls.filter((c) => c.path === "/api/drives/reconnect").length, 1);
  assert.deepEqual(s.last("/api/drives/reconnect").body, { id: "2-1/0:0:0" });
  await s.last("/api/drives/reconnect").ok({ ok: true, text: "Drive A is connected again." });
  assert.equal(p.said, "Drive A is connected again.");
  await s.last("/api/drives").ok(listed([drive("A")]));
  await s.settle();
  assert.deepEqual([p.out, p.joining, p.goneNow.map((g: { id: string }) => g.id)], [[], [], ["disk-B"]]);
});

test("one that switched itself off keeps its button, and the page says what to do", async (t) => {
  const s = server();
  const p = await page("Drives.svelte", { given: { me: owner }, see: ["said", "out", "joining", "connectAgain"], with: s.with });
  t.after(() => p.leave());
  const outA = { id: "2-1/0:0:0", disk: "disk-A", name: "Drive A" };
  const now = { ...listed([]), ejected: [outA] };
  await s.last("/api/drives").ok(now);
  void p.connectAgain(outA);
  await s.last("/api/drives/reconnect").no("The drive does not answer: it switched itself off. Unplug it and plug it in again.");
  await s.last("/api/drives").ok(now);
  await s.settle();
  assert.match(p.said, /Unplug it and plug it in again/);
  assert.deepEqual([p.out.length, p.joining], [1, []]);
});
