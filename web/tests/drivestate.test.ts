// The drive formats update: every state and every format of the host's helper has its words in
// the app, read from the helper's own file, and the parts of a drive show in a calm way.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { useRunes } from "./runes.ts";

useRunes();
const { STATES, badgeOf, canUnlock, ejectWords, formatName, isOpen, lineOf, mayChange, newsLine, quietLine, rowAfter, shownParts, whyClosed } = await import("../src/drivestate.ts");
const { leftWords, stateWords } = await import("../src/places.svelte.ts");

const src = (name: string) => readFileSync(new URL(`../src/${name}`, import.meta.url), "utf8");
const HELPER = fileURLToPath(new URL("../../helper/tidydrive-drives.py", import.meta.url));
const ASK = `import importlib.util, json, sys
spec = importlib.util.spec_from_file_location("tdd", sys.argv[1])
m = importlib.util.module_from_spec(spec); spec.loader.exec_module(m)
print(json.dumps({"states": m.STATES, "mounted": m.MOUNTED, "types": [*m.FORMATS, *m.CONTAINERS, *m.UNREADABLE, *m.SERVER_TYPES]}))`;
const helper = JSON.parse(execFileSync("python3", ["-I", "-B", "-c", ASK, HELPER], { encoding: "utf8" })) as { states: string[]; mounted: string[]; types: string[] };

const part = (id: string, more: Record<string, unknown> = {}) => ({ id, state: "mounted-ro", fstype: "ext4", size: 8e9, format: "Linux (ext4)", inside: null as string | null, uuid: id, ...more });

test("every state of the helper has its line, and the app has none the helper does not know", () => {
  assert.ok(helper.states.length >= 15);
  assert.deepEqual(Object.keys(STATES).sort(), [...helper.states].sort());
  for (const s of helper.states) {
    const l = lineOf(s);
    assert.ok(l.text && l.text.length <= 16, `${s}: a short badge`);
    assert.match(l.say, /^[A-Z].*\.$/, s);
    if (l.todo) assert.match(l.todo, /^[A-Z].*\.$/, s);
    assert.equal(isOpen(s), helper.mounted.includes(s), s);
    // For people, not for engineers.
    assert.doesNotMatch(Object.values(l).join(" "), /mount|partition|volume|UUID|LUKS|LVM|RAID|ZFS|helper/i, s);
  }
  // Not a warning: how the drive simply is.
  for (const s of ["volumes", "no-files", "no-disc", "unsupported"]) assert.equal(lineOf(s).tone, "grey", s);
});

test("a state of a newer helper is said as not open, and claims nothing", () => {
  for (const s of ["something-new", "", "toString", "__proto__"]) assert.equal(lineOf(s).text, "Not open", s);
});

test("the owner reads the server's words; the others plain ones, and who can unlock", () => {
  const p = { state: "needs-password", message: "Locked with LUKS.", unlock: ["password"] };
  assert.equal(whyClosed(p, true, "Sam"), "Locked with LUKS.");
  assert.equal(whyClosed({ ...p, message: "" }, true, "Sam"), "This drive is locked, so its files do not show here. Unlock it with its password to look at it.");
  assert.equal(whyClosed(p, false, "Sam"), "This drive is locked, so its files do not show here. Only Sam can unlock it.");
  for (const s of helper.states) assert.ok(!whyClosed({ state: s, message: "Locked with LUKS." }, false, "Sam").includes("LUKS"), s);
  assert.equal(canUnlock(p, true), true);
  assert.equal(canUnlock(p, false), false);
  assert.equal(canUnlock({ ...p, unlock: [] }, true), false);
  assert.equal(canUnlock({ ...p, state: "locked" }, true), false);
});

test("a drive with one part with files looks as a simple drive does", () => {
  const simple = part("sdt1");
  assert.deepEqual(shownParts([simple]), { rows: [simple], quiet: [], under: false });
  const swap = part("sdt1", { state: "no-files", fstype: "swap", size: 2e9 });
  const kept = part("sdt2", { state: "unsupported", fstype: "", format: "", size: 16e6 });
  const box = part("sdt3", { state: "volumes", fstype: "LVM2_member" });
  const home = part("sdt3/home", { inside: "sdt3" });
  const s = shownParts([swap, kept, box, home]);
  assert.deepEqual([s.rows, s.under], [[home], false]);
  assert.equal(quietLine(s.quiet), "Also on this drive: 1 part without files (2.00 GB), 1 small part that is empty or not known (16.0 MB).");
  assert.equal(quietLine([box]), "", "its volumes are the rows");
  // Several: under the drive's name. Plain partitions stay as they were.
  assert.equal(shownParts([box, home, part("sdt3/root", { inside: "sdt3" })]).under, true);
  assert.equal(shownParts([part("sdt1"), part("sdt2")]).under, false);
  // A big part nobody knows is never hidden: something may be on it.
  assert.equal(shownParts([simple, part("sdt2", { state: "unsupported", fstype: "", size: 400e9 })]).rows.length, 2);
  // Known by the drive's list of partitions alone: it has a name, and a row.
  assert.equal(shownParts([simple, part("sdt2", { state: "unsupported", fstype: "", format: "Mac RAID", size: 16e6 })]).rows.length, 2);
  // No part with files, or no part at all: still one row.
  assert.deepEqual(shownParts([swap, box]), { rows: [box], quiet: [swap], under: false });
  assert.deepEqual(shownParts([]).rows, [null]);
});

test("what is locked, broken or not whole always has a row", () => {
  for (const s of helper.states.filter((s) => !["volumes", "no-files"].includes(s))) {
    assert.equal(shownParts([part("a"), part("b", { state: s })]).rows.length, 2, s);
  }
});

test("the format's name and Allow changes are the helper's alone", () => {
  assert.equal(formatName({ fstype: "udf", format: "DVD or Blu-ray" }), "DVD or Blu-ray");
  // A helper before this version, and a format nobody named.
  assert.equal(formatName({ fstype: "ntfs" }), "NTFS");
  assert.equal(formatName({ fstype: "", format: "" }), "Unknown format");
  assert.equal(mayChange({ state: "mounted-ro", can_allow_changes: false }), false);
  assert.equal(mayChange({ state: "mounted-ro", can_allow_changes: true }), true);
  assert.equal(mayChange({ state: "mounted-rw", can_allow_changes: false }), true);
  assert.ok(helper.types.length > 15);
  const files = readdirSync(new URL("../src", import.meta.url), { recursive: true, encoding: "utf8" }).filter((f) => /\.(ts|svelte)$/.test(f));
  // The Unlock dialog asks only for a key's digits as its lock writes them.
  for (const f of files.filter((f) => !f.endsWith("UnlockDrive.svelte"))) {
    for (const t of helper.types) assert.ok(!src(f).includes(`"${t}"`), `${f} decides by "${t}"`);
  }
});

// ---- lists as the helper of parts 1 and 4 really sends them ----

/** A part as `view()` sends it, with what the app adds. */
const sent = (id: string, fstype: string, state: string, more: Record<string, unknown> = {}) => ({
  id, uuid: "0be7ce11-0000-4000-8000-000000000001", label: "", fstype, size: 4e12, free: null, used: null, state, message: "", path: null,
  can_allow_changes: false, incomplete: false, format: fstype, inside: null as string | null, unlock: [] as string[], partuuid: "", ofSet: false, hiddenFiles: "", ...more,
});
/** `tidy_sets` and `open_set` of part 4: the volumes under the first drive, words on the others. */
const POOL = [
  [sent("sdt-S1/sdt1", "linux_raid_member", "volumes", { ofSet: true }), sent("sdt-S1/sdt1/photos", "ext4", "mounted-ro", { inside: "sdt-S1/sdt1" })],
  [sent("sdu-S2/sdu1", "", "unsupported", { size: 16e6 }), sent("sdu-S2/sdu2", "linux_raid_member", "volumes", { ofSet: true, message: "Part of a set with Acme One. The files are shown there." })],
];
/** `open_sets` of part 1: one Btrfs drive is open, the others hold no files. */
const BTRFS = [sent("sdu-S2/sdu1", "swap", "no-files", { size: 8e9, message: "Swap space" }), sent("sdu-S2/sdu2", "btrfs", "no-files", { ofSet: true, message: 'One of a set of 2 drives, shown as "Pool".' })];

test("the second drive of a set shows the line that says where its files are", () => {
  assert.equal(shownParts(POOL[1]!).rows[0]!.id, "sdu-S2/sdu2");
  assert.equal(shownParts(BTRFS).rows[0]!.id, "sdu-S2/sdu2");
  for (const p of [POOL[1]![1]!, BTRFS[1]!]) {
    assert.equal(whyClosed(p, true, "Sam"), p.message);
    assert.equal(whyClosed({ ...p, message: "" }, false, "Sam"), "The files of this drive show under another drive of its set.");
  }
  // Beside a part with files of its own, it is not called a part without files.
  const s = shownParts([sent("sdu-S2/sdu1", "exfat", "mounted-ro"), BTRFS[1]!]);
  assert.equal(quietLine(s.quiet), "Also on this drive: 1 part of a set, whose files show under another drive (4.00 TB).");
  assert.equal(quietLine([POOL[1]![1]!]), "Also on this drive: 1 part of a set, whose files show under another drive (4.00 TB).");
  assert.equal(quietLine(shownParts(POOL[0]!).quiet, POOL[0]), "", "its volume is the row");
});

test("files that do not show are said on every open row of the drive, and never as all well", () => {
  const p = sent("sdt-S1/sdt1/photos", "ext4", "mounted-ro", { hiddenFiles: "Not shown until the others are plugged in: photos." });
  assert.deepEqual([badgeOf(p).text, badgeOf(p).tone], ["Files may not show", "warn"]);
  assert.equal(badgeOf({ ...p, hiddenFiles: "" }).text, "Read-only");
  assert.equal(badgeOf({ ...p, hiddenFiles: "", mayMiss: "Not closed properly." }).text, "Files may not show");
  assert.equal(badgeOf({ ...p, twin: "They cannot be told apart." }).text, "Cannot be told apart");
  // What is not open keeps its own badge.
  assert.equal(badgeOf({ ...p, state: "unsupported", twin: "They cannot be told apart." }).text, "Can't open");
  assert.equal(badgeOf(null).text, "No files");
  const page = src("pages/Drives.svelte");
  assert.match(page, /\{#if part\?\.hiddenFiles\}/);
  assert.match(page, /\{#if part\.message\?\.trim\(\)\}/, "a note of an open drive");
  const plan = src("pages/CopyToArchive.svelte");
  assert.ok(plan.includes("{#if part.message}") && plan.includes("{#if plan.mayMiss}"), "the Plan says both before the start");
  // No green word of a scan while they do not.
  assert.match(page, /mayMiss: s\.mayMiss \|\| part\?\.hiddenFiles/);
});

test("a drive of a set whose own files are not the ones shown is a warning, and never quiet", () => {
  const old = sent("sdu-S2/sdu2", "linux_raid_member", "volumes", { ofSet: true, unused: "older", message: "It holds an older state of the set." });
  const s = shownParts([sent("sdu-S2/sdu1", "exfat", "mounted-ro"), old]);
  assert.equal(s.rows.length, 2);
  assert.equal(quietLine(s.quiet), "");
  assert.deepEqual([badgeOf(old).text, badgeOf(old).tone], ["Older copy", "warn"]);
  assert.equal(whyClosed(old, true, "Sam"), old.message);
  const said = whyClosed(old, false, "Sam");
  assert.match(said, /older files/);
  assert.doesNotMatch(said, /show under another drive/);
  const copy = { ...old, state: "error", unused: "copy", message: "" };
  assert.deepEqual([badgeOf(copy).text, badgeOf(copy).tone], ["Exact copy", "warn"]);
  assert.match(whyClosed(copy, false, "Sam"), /exact copy of another drive/);
  // A word of a newer helper: a warning all the same.
  assert.equal(badgeOf({ ...old, unused: "something" }).tone, "warn");
});

test("news of a set is one quiet line, and no warning", () => {
  const news = "1 of its 2 drives is here.";
  const [box, vol] = [sent("sdt-S1/sdt1", "linux_raid_member", "volumes", { message: news }), sent("sdt-S1/sdt1/a", "ext4", "mounted-ro", { inside: "sdt-S1/sdt1" })];
  assert.equal(newsLine([box, vol]), news);
  assert.equal(badgeOf(vol).text, "Read-only");
  // Said as the warning already: not twice.
  assert.equal(newsLine([{ ...box, hiddenFiles: news }, { ...vol, hiddenFiles: news }]), "");
  // The helper's message holds the words of the warning too.
  const hides = "Not shown until the others are plugged in: photos.";
  assert.equal(newsLine([{ ...box, message: `${news} ${hides}`, hides, hiddenFiles: hides }, { ...vol, hiddenFiles: hides }]), news);
  assert.equal(newsLine([{ ...box, message: hides, hides, hiddenFiles: hides }, vol]), "");
  // The set's other drive says it in its own row.
  assert.equal(newsLine(POOL[1]!), "");
});

test("the page stays on the drive that was chosen when its rows change", () => {
  const row = (drive: string, id: string, key = id) => ({ drive: { id: drive }, part: { id, key, twin: "" } });
  const first = row("sda-A", "sda-A/sda1");
  const boot = row("sdl-L", "sdl-L/sdl1");
  const inner = row("sdl-L", "sdl-L/sdl2/open", "k9");
  const was = { drive: "sdl-L", part: "sdl-L/sdl2" };
  // After Unlock: what is inside it, then the same drive, then the first one.
  assert.equal(rowAfter([first, boot, inner], "gone", was), inner);
  assert.equal(rowAfter([first, boot], "gone", was), boot);
  // Its drive is gone: none, never another one in its place (changed with PAGES-18).
  assert.equal(rowAfter([first], "gone", was), null);
  assert.equal(rowAfter([first, boot, inner], "k9", was), inner);
  assert.equal(rowAfter([first, boot], "", null), first);
  assert.equal(rowAfter([], "x", was), null);
  // The same part with another key (it was new, or a copy of it came).
  assert.equal(rowAfter([first, row("sdl-L", "sdl-L/sdl2", "k2")], "k1", was)!.part.key, "k2");
  // But one that was open: another key in its place is another drive, and none is shown.
  const open = { ...was, key: "k1", open: true };
  assert.equal(rowAfter([first, row("sdl-L", "sdl-L/sdl2", "k2")], "k1", open), null);
  assert.equal(rowAfter([first, boot], "k1", open), null);
  // "sdl1" does not hold "sdl10".
  const ten = row("sdm-M", "sdl-L/sdl20/x");
  assert.equal(rowAfter([first, ten], "gone", was), null);
});

test("Eject names the whole drive when the row is one of its volumes", () => {
  assert.equal(ejectWords("Cam card", "Acme Portable SSD", { rows: [1], under: false }), "Cam card");
  assert.equal(ejectWords("Home of Sam", "Acme Portable SSD", { rows: [1, 2, 3, 4], under: true }), "Acme Portable SSD (4 parts)");
});

test("the Unlock dialog keeps the drive it was opened for", () => {
  const page = src("pages/Drives.svelte");
  assert.match(page, /unlocking = \{ id: part\.id, fstype: part\.fstype, unlock: part\.unlock \?\? \[\], name: name\(drive, part\) \}/);
  assert.match(page, /<UnlockDrive\s+part=\{unlocking\}\s+name=\{unlocking\.name\}/);
});

test("family is told what to do about a drive with a problem", () => {
  assert.match(whyClosed({ state: "error" }, false, "Sam"), /ask Sam/);
  assert.match(whyClosed({ state: "needs-repair" }, false, "Sam"), /Ask Sam/);
});

test("Folders and Two panels take their words from the same table", () => {
  const place = (state: string, message = "") => ({ id: "drive:k", name: "Cam", kind: "drive" as const, state, message, open: false, writable: false });
  for (const s of helper.states) {
    assert.equal(stateWords(place(s)), isOpen(s) ? "" : lineOf(s).text, s);
    assert.match(leftWords(place(s), "Cam"), /^Cam .+\.$/, s);
  }
  assert.equal(stateWords(place("locked", "Locked with BitLocker.")), "Locked with BitLocker.");
  assert.equal(leftWords(place("needs-password"), "Cam"), "Cam is locked.");
  assert.equal(leftWords(undefined, "Cam"), "Cam was unplugged.");
  // A note of an open drive is no reason why it could not be opened.
  assert.equal(stateWords({ ...place("mounted-ro", "Dates may be wrong."), open: true }), "");
  assert.equal(leftWords({ ...place("mounted-ro", "Dates may be wrong."), open: true }, "Cam"), "Cam cannot be opened now.");
  assert.match(src("App.svelte"), /drives = d\.drives\?\.length \?\? 0/, "the chip counts drives, not their parts");
});
