// PAGES-1: an action works on the place its ticks came from, whatever place is on show. Two
// camera cards both have a DCIM, so a path of one card given with the other card's key copies
// the wrong files. The state files are run for real (runes.ts); the pages' own functions are
// taken from their source and run with the page's values given. Run: npm run -s test
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import { beforeEach, test } from "node:test";
import { useRunes } from "./runes.ts";

const { location, store } = useRunes();
const drivewire = await import("../src/drivewire.ts");
const route = await import("../src/route.ts");
const pickplaces = await import("../src/pickplaces.ts");
const opsAll = await import("../src/ops.svelte.ts");
const { ops, archiveRef } = opsAll;
const { selection, hexKey } = await import("../src/selection.svelte.ts");
const { clip, pasteInto } = await import("../src/clipboard.svelte.ts");
const acts = await import("../src/fileacts.ts");
const share = await import("../src/sharecopy.ts");
const { ON_A_SHARE } = await import("../src/rowmenu.ts");

const CARD_A = "drive:aaaa1111";
const CARD_B = "drive:bbbb2222";
const SHARE = "share:0123456789abcdef";
const DCIM = "4443494d";
const photos = { place: "archive", id: "d42" };
const owner = { owner: true, role: "owner", everything: true, name: "Sam", ownerName: "Sam", folders: [], snapshots: true, retention: [30], defaultRetention: 30 };
const src = (name: string) => readFileSync(new URL(`../src/${name}`, import.meta.url), "utf8");

/** Runs a piece of a page's script with these values for the names it uses. */
function run(code: string, page: Record<string, unknown>): any {
  const all: Record<string, unknown> = { ...drivewire, ...route, ...pickplaces, ...opsAll, ...acts, ...share, selection, clip, location, ON_A_SHARE, me: owner, places: { list: [] }, sessionOrNull: drivewire.sessionOrNull, ...page };
  return new Function(...Object.keys(all), `${stripTypeScriptTypes(`function piece() {${code}\n}`)}\nreturn piece();`)(...Object.values(all));
}
/** A function of a page. */
function pageFn(file: string, name: string, page: Record<string, unknown>): (...args: any[]) => any {
  const text = src(`pages/${file}`);
  const at = text.search(new RegExp(`  (async )?function ${name}\\(`));
  assert.ok(at > 0, `${file} has ${name}`);
  return run(`${text.slice(at, text.indexOf("\n  }\n", at) + 4)}\nreturn ${name};`, page);
}
/** What a page's bar and keys work on now. */
function chosenOn(file: string, page: Record<string, unknown>): any {
  const text = src(`pages/${file}`);
  const head = "const chosen = $derived.by(";
  const at = text.indexOf(head) + head.length;
  return run(`const f = ${text.slice(at, text.indexOf("\n  });\n", at) + 4)};\nreturn f();`, page);
}
const handed = () => JSON.parse(store.get(drivewire.CHOOSE_KEY) ?? "null");
const tick = (place: string, rel: string, name: string) => selection.toggle(place, hexKey(rel), { kind: "folder", rel, name });
const tickPhotos = () => selection.toggle("archive", "Photos", { kind: "folder", id: 7, name: "Photos" });
const folders = (placeId: string | null) => ({ placeId, rel: "", driveFile: null, driveList: null, file: null, current: null });
const panels = (place: string) => ({ side: { place, dir: 0, rel: "", current: null }, sideDrive: place.startsWith("drive:") });
const goodCtx = (over = {}) => ({ me: owner, placeWhy: () => "", shown: () => null, after: () => {}, start: () => 0, ...over }) as any;

beforeEach(() => {
  selection.clear();
  selection.place = "";
  clip.clear();
  ops.want = null;
  ops.deleting = null;
  ops.last = null;
  location.hash = "";
  store.clear();
});

test("Folders: Copy with ticks on card A while card B is on show hands over card A", () => {
  tick(CARD_A, DCIM, "DCIM");
  const page = folders(CARD_B);
  assert.equal(pageFn("Folders.svelte", "routed", { ...page, chosen: chosenOn("Folders.svelte", page) })("copy"), true);
  assert.deepEqual(handed(), { place: CARD_A, pick: { include: [DCIM], exclude: [] }, into: null });
});

test("Two panels: Copy with ticks on card A while card B is the active side hands over card A", () => {
  tick(CARD_A, DCIM, "DCIM");
  const page = panels(CARD_B);
  const routed = pageFn("TwoPanels.svelte", "routed", { ...page, chosen: chosenOn("TwoPanels.svelte", page), thereRef: photos, wordsOf: () => "", p: { active: 0, other: () => 1 } });
  assert.equal(routed("copy"), true);
  assert.deepEqual(handed(), { place: CARD_A, pick: { include: [DCIM], exclude: [] }, into: { dir: 42, shown: "" } });
});

test("Two panels: ticks in the Archive with a card as the active side never become a copy of the whole card", () => {
  const page = panels(CARD_B);
  const routed = () => pageFn("TwoPanels.svelte", "routed", { ...page, chosen: chosenOn("TwoPanels.svelte", page), thereRef: photos, wordsOf: () => "", p: { active: 0, other: () => 1 } })("copy");
  tickPhotos();
  assert.equal(routed(), false, "the file actions' own dialog");
  // Also with a part left out: the choice is then a pick, not a list of things.
  selection.toggle("archive", "Photos/Trip 2019", { kind: "folder", id: 8, name: "Trip 2019" });
  assert.equal(routed(), false);
  assert.equal(handed(), null);
});

test("Two panels: from card A to card B, with card B active, is refused, not taken for a copy inside card B", () => {
  tick(CARD_A, DCIM, "DCIM");
  const page = panels(CARD_B);
  const routed = pageFn("TwoPanels.svelte", "routed", { ...page, chosen: chosenOn("TwoPanels.svelte", page), thereRef: { place: CARD_B, rel: "" }, wordsOf: () => "", p: { active: 0, other: () => 1 } });
  assert.equal(routed("move"), true);
  assert.equal(ops.last?.text, drivewire.TWO_DRIVES_MOVE);
});

test("Folders: with ticks in the Archive, a card on show does not put its own folder in their place", () => {
  tickPhotos();
  const page = { ...folders(CARD_B), rel: DCIM, driveList: { crumbs: [{ name: "CARD B" }, { name: "DCIM" }] } };
  assert.equal(chosenOn("Folders.svelte", page), null);
  selection.clear();
  assert.deepEqual(chosenOn("Folders.svelte", page).things, [{ place: CARD_B, rel: DCIM }], "nothing ticked: the folder shown");
});

test("Folders: a drag of card B's DCIM is card B's, also while card A's DCIM is ticked", () => {
  tick(CARD_A, DCIM, "DCIM");
  tick(CARD_A, "4d495343", "MISC");
  const drag = (placeId: string) => pageFn("Folders.svelte", "driveDrag", { placeId, dragShare: null })({ kind: "folder", rel: DCIM, name: "DCIM" });
  assert.deepEqual(drag(CARD_B).things, [{ place: CARD_B, rel: DCIM }]);
  assert.equal(drag(CARD_A).things.length, 2, "on its own card: every tick");
});

test("the row menu, Paste and a drop take the place from the things", () => {
  tick(CARD_A, DCIM, "DCIM");
  const row = (place: string) => ({ kind: "folder" as const, name: "DCIM", ref: { place, rel: DCIM } });
  acts.menuSpec(goodCtx({ other: () => ({ ref: photos, words: "" }) }), row(CARD_B)).run("copy-to");
  assert.equal(handed().place, CARD_B, "the row under the menu is not card A's tick");
  acts.dropped(goodCtx(), acts.dragOf(row(CARD_A)), "copy", photos);
  assert.equal(handed().place, CARD_A);
  store.clear();
  clip.set("copy", chosenOn("Folders.svelte", folders(CARD_B)));
  pasteInto({ ref: photos, words: "" }, goodCtx());
  assert.equal(handed().place, CARD_A);
});

test("the row menu of an Archive folder in the tree, while a share is on show, copies that folder", () => {
  const ctx = goodCtx({ placeWhy: () => ON_A_SHARE });
  acts.menuSpec(ctx, acts.archiveTarget("folder", 7, "Photos")).run("copy-to");
  assert.equal(handed(), null, "nothing goes to the Drives and shares page");
  assert.deepEqual(ops.want?.things, [archiveRef("folder", 7)]);
});

test("the row menu of a share copies the row it names; a ticked row stands for every tick, and says so", () => {
  tick(SHARE, "50686f746f73", "Photos");
  const menu = (name: string) => acts.menuSpec(goodCtx({ placeWhy: () => ON_A_SHARE }), { kind: "folder", name, ref: { place: SHARE, rel: Buffer.from(name).toString("hex") } });
  const copied = (name: string) => {
    store.clear();
    menu(name).run("copy-to");
    return handed().pick;
  };
  assert.equal(menu("Documents").words, "'Documents'");
  assert.deepEqual(copied("Documents"), { include: ["446f63756d656e7473"], exclude: [] });
  tick(SHARE, "576f726b", "Work");
  assert.equal(menu("Photos").words, "2 ticked things");
  assert.deepEqual(copied("Photos"), { include: ["50686f746f73", "576f726b"], exclude: [] });
  assert.equal(menu("Documents").words, "'Documents'");
  acts.menuSpec(goodCtx({ placeWhy: () => ON_A_SHARE }), { kind: "folder", name: "PC", ref: { place: SHARE, rel: "" } }).run("copy-to");
  assert.equal(handed().pick, null, "the share's own row is the whole share");
});

test("Two panels: Alt+A while an Archive folder loads ticks nothing", () => {
  const key = src("pages/Panel.svelte").match(/const folderKey = \$derived\((.*)\);/)![1];
  const page = (head: unknown) => {
    const at = { hexKey, me: { place: "archive", dir: 42, rel: "", name: "" }, archive: true, head, filtered: false, rows: {}, tickAllWay: () => "one", tickOf: () => null, flash: () => {}, places: { name: () => "Archive" } };
    return { ...at, folderKey: run(`return ${key};`, at) };
  };
  pageFn("Panel.svelte", "tickAll", page(null))();
  assert.deepEqual(selection.list(), []);
  pageFn("Panel.svelte", "tickAll", page({ id: 42, path: "Photos", top: false }))();
  assert.deepEqual(selection.list().map((x) => [x.key, x.ref.id]), [["Photos", 42]]);
});

test("a share's Copy does not take the share on show when the ticks are in another place", () => {
  tick(CARD_A, DCIM, "DCIM");
  pageFn("Folders.svelte", "shareCopy", folders(SHARE))();
  pageFn("TwoPanels.svelte", "shareCopyIt", { ...panels(SHARE), there: { place: "archive", dir: 42 } })();
  assert.equal(handed(), null);
  assert.equal(ops.last?.text, opsAll.TICKED_ELSEWHERE);
  selection.clear();
  pageFn("Folders.svelte", "shareCopy", folders(SHARE))();
  assert.equal(handed().place, SHARE, "nothing ticked: the share shown, as before");
});

test("the Drives page: when the ticked card is taken out meanwhile, the card that shows instead does not get its choice", async () => {
  const text = src("pages/Drives.svelte");
  const at = text.indexOf("const wanted = takeHanded(store);");
  const code = text.slice(at, text.indexOf("\n    });\n", at) + 8);
  const plans: unknown[] = [];
  const said: string[] = [];
  for (const key of ["bbbb2222", "aaaa1111"]) {
    store.set(drivewire.CHOOSE_KEY, JSON.stringify({ place: CARD_A, pick: { include: [DCIM], exclude: [] }, into: null }));
    run(code, { store: (globalThis as any).sessionStorage, chooseDrive: () => {}, was: null, list: { drives: [{ parts: [{ key }] }] }, looking: true, notice: true, tick: () => Promise.resolve(), part: { key }, copier: { makePlan: () => plans.push(key) }, say: (t: string) => said.push(t) });
    await Promise.resolve();
  }
  assert.deepEqual(plans, ["aaaa1111"]);
  assert.deepEqual(said, [opsAll.DRIVE_GONE]);
});

test("the Drives page: a choice from a share that was removed meanwhile ends with words", async () => {
  const text = src("pages/Drives.svelte");
  const at = text.indexOf("const fromShare = takeShareHanded(store);");
  const code = text.slice(at, text.indexOf("\n    }\n", at) + 6);
  const plans: unknown[] = [];
  const said: string[] = [];
  for (const shares of [[], [{ id: SHARE, state: "connected" }]]) {
    share.copyFromShare({ place: SHARE, pick: { include: [DCIM], exclude: [] } });
    run(code, { store: (globalThis as any).sessionStorage, shares, share: shares[0], chooseShare: () => {}, tick: () => Promise.resolve(), shareCopier: { makePlan: (pick: unknown) => plans.push(pick) }, say: (t: string) => said.push(t) });
    await Promise.resolve();
  }
  assert.deepEqual(said, [opsAll.SHARE_GONE]);
  assert.deepEqual(plans, [{ include: [DCIM], exclude: [] }]);
});

test("a choice from two places is refused in words", () => {
  const r = route.chosenRoute("copy", { things: [{ place: CARD_A, rel: DCIM }, { place: CARD_B, rel: DCIM }] }, photos);
  assert.deepEqual(r, { kind: "refused", words: route.MORE_PLACES });
});

test("no page asks for a route with a place of its own: only chosenRoute does", () => {
  const files = (readdirSync(new URL("../src", import.meta.url), { recursive: true }) as string[]).filter((f) => /\.(ts|svelte)$/.test(f));
  assert.deepEqual(files.filter((f) => /\brouteOf\(/.test(src(f))).sort(), ["drivewire.ts", "pages/OpsDialog.svelte", "route.ts"]);
});

test("Tick all of a tree ticks in the place it read, though the other panel moved on meanwhile", () => {
  const text = src("pages/Panel.svelte");
  const at = text.indexOf("async function tickTree()");
  const body = text.slice(at, text.indexOf("\n  }\n", at));
  assert.match(body, /const \{ place, dir, rel \} = o;/);
  assert.match(body, /selection\.set\(place, key, ref, true\)/);
});

test("Folders: a drag of a ticked row of a share says how much goes, a row that is not ticked goes alone", () => {
  for (const [rel, name] of [["50686f746f73", "Photos"], ["576f726b", "Work"]]) tick(SHARE, rel!, name!);
  const line = src("pages/Folders.svelte").match(/const dragShare = [\s\S]*?: null;/)![0];
  const drag = run(`${line}\nreturn dragShare;`, { placeId: SHARE });
  const d = drag({ kind: "folder", rel: "50686f746f73", name: "Photos" });
  acts.dropped(goodCtx(), d, "copy", photos);
  assert.equal(handed().pick.include.length, 2);
  assert.equal(d.n, 2);
  assert.equal(drag({ kind: "folder", rel: "446f63", name: "Doc" }).n, 1);
});
