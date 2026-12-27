// The help ("Keys and mouse", 14-help-keys-and-mouse.md) and the one table of keys it is drawn
// from. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { FAMILY_MORE, OWNER_PARTS, partOf, why } from "../src/help.ts";
import { KEYS, PARTS, aria, key, keyWords, match, nth, tip, type KeyId, type KeyRow } from "../src/keytable.ts";
import { MOUSE } from "../src/mouse.ts";

const SRC = new URL("../src/", import.meta.url).pathname;
const TABLES = new Set(["keytable.ts", "mouse.ts"]);

function files(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) =>
    e.isDirectory() ? files(join(dir, e.name)) : /\.(ts|svelte)$/.test(e.name) ? [join(dir, e.name)] : [],
  );
}
/** Every page source but the two tables, without its comments. */
const sources = files(SRC)
  .filter((f) => !TABLES.has(f.slice(SRC.length)))
  .map((f) => ({
    name: f.slice(SRC.length),
    text: readFileSync(f, "utf8")
      .replace(/<!--[\s\S]*?-->/g, "")
      .replace(/\/\*[\s\S]*?\*\//g, "")
      .replace(/(^|[^:"'`])\/\/.*$/gm, "$1"),
  }));
const all = sources.map((s) => s.text).join("\n");
const rows = Object.entries(KEYS) as [KeyId, KeyRow][];

test("no page types a key name by hand: every key comes from the table", () => {
  const typed = /\b(?:Alt|Ctrl|Shift)\+(?:[A-Z0-9]\b|F[0-9])|["'`]F[0-9]{1,2}["'`]/g;
  for (const s of sources) assert.deepEqual(s.text.match(typed) ?? [], [], `${s.name} names a key itself; take it from keytable.ts`);
});

test("every bound key has a help row: each data-key on a button comes from the table", () => {
  let count = 0;
  for (const s of sources) {
    for (const m of s.text.matchAll(/data-key=(\{[^}]*\}|"[^"]*"|'[^']*')/g)) {
      count += 1;
      assert.match(m[1]!, /^\{.*\b(key|keyOf|nth)\(|^\{KEYS\[/, `${s.name}: ${m[0]} is not taken from keytable.ts`);
    }
  }
  assert.ok(count > 40, `only ${count} buttons with a key were found`);
  // Every id a page asks for is a row of the table (the type checker says so too).
  for (const m of all.matchAll(/\b(?:key|keyOf|nth|tip|keyWords|aria|match)\(\s*(?:e|event|[a-z.]+)?\s*,?\s*"([a-z0-9-]+)"/g)) {
    const id = m[1]!;
    const group = rows.some(([, r]) => r.group === id);
    assert.ok(id in KEYS || group, `"${id}" is neither a row nor a group of keytable.ts`);
  }
});

test("every help row has a binding", () => {
  for (const [id, r] of rows) {
    if (r.group) {
      assert.match(all, new RegExp(`match\\(\\s*\\w+,\\s*"${r.group}"\\s*\\)`), `nothing asks match(…, "${r.group}") for ${id}`);
      assert.ok(all.includes(`"${id}"`), `the "${r.group}" keys never act on ${id}`);
    } else if (id === "help") {
      assert.match(all, /KEYS\.help\.keys/, "keys.ts must answer the help keys");
      assert.ok(all.includes(`key("help")`), "the ? in the top bar carries the help keys");
    } else {
      // A button carries it: key("id"), keyOf("id"), nth("id", …), or a list of such ids.
      assert.ok(all.includes(`"${id}"`), `no button carries the key of ${id}`);
    }
  }
});

test("the keys a button carries are keys the page can hear", () => {
  // Delete alone is heard too (05 section 1: Delete goes to the Safe Bin).
  const heard = /^(Alt\+[A-Z]|Ctrl\+[A-Z]|(Shift\+)?F[0-9]{1,2}|[0-9]|\?|Delete)$/;
  for (const [id, r] of rows) {
    if (r.group) continue;
    for (const k of r.keys) {
      // Enter and Esc on a button in a form or a dialog are the browser's own: submit and close.
      if (k === "Enter" || k === "Esc") {
        assert.ok(r.parts.includes("dialogs") || r.parts.includes("more"), `${id}: ${k} works only in a form or a dialog`);
        continue;
      }
      assert.match(k, heard, `${id}: ${k} is not a name keyName() gives`);
    }
  }
});

test("the table's helpers write what the buttons print", () => {
  assert.equal(key("swap"), "Alt+S");
  assert.equal(key("help"), "F1 ?");
  assert.equal(keyWords("help"), "F1 or ?");
  assert.equal(tip("swap"), "Swap sides · Alt+S");
  assert.equal(tip("palette", "Commands and names"), "Commands and names · Ctrl+K");
  assert.equal(aria("palette"), "Control+K");
  assert.equal(nth("trust-pick", 0), "1");
  assert.equal(nth("trust-pick", 9), undefined);
  assert.equal(match({ key: "ArrowDown" }, "list"), "list-next");
  assert.equal(match({ key: " " }, "list"), "list-mark");
  assert.equal(match({ key: "a" }, "list"), "list-type");
  assert.equal(match({ key: "?" }, "list"), null, '"?" opens the help, also in a list');
  assert.equal(match({ key: "Escape" }, "folders"), "folders-stop");
  assert.equal(match({ key: "x" }, "tree"), null);
});

test("one key does one thing on one screen", () => {
  // Rows that share a key are on different screens, or are bound by different lists.
  const seen = new Map<string, KeyId>();
  for (const [id, r] of rows) {
    for (const p of r.parts) {
      for (const k of r.keys) {
        const at = `${p}|${r.page ?? ""}|${r.group ?? "button"}|${k}`;
        assert.ok(!seen.has(at), `${k} is both ${seen.get(at)} and ${id} on ${p}`);
        seen.set(at, id);
      }
    }
  }
});

test("only what exists: every row is on a part, in plain words, with nothing for later", () => {
  const parts = new Set<string>(PARTS.map((x) => x.part));
  const later = /later|soon|not yet built|coming/i;
  for (const [id, r] of rows) {
    assert.ok(r.parts.length > 0 && r.parts.every((p) => parts.has(p)), id);
    assert.ok(!later.test(r.what), `${id}: ${r.what}`);
    if (r.parts.includes("more")) assert.ok(r.page, `${id} is on More pages and must say which page`);
  }
  for (const r of MOUSE) {
    assert.ok(r.parts.length > 0 && r.parts.every((p) => parts.has(p)), r.what);
    assert.ok(!later.test(`${r.mouse} ${r.touch} ${r.what}`), r.what);
    assert.ok(r.mouse !== null || (r.touch ?? null) !== null, `${r.what}: neither mouse nor touch`);
    if (r.parts.includes("more")) assert.ok(r.page, `${r.what} is on More pages and must say which page`);
  }
  // Each part has something to show.
  for (const { part } of PARTS) {
    assert.ok(MOUSE.some((r) => r.parts.includes(part)) || rows.some(([, r]) => r.parts.includes(part)), part);
  }
});

test("every row-menu item has a Mouse row; the row menu is the one in RowMenu.svelte", () => {
  // A row menu is a right-click menu on a row. When one comes, each of its items is a Mouse row.
  const rightClick = sources.filter((s) => /oncontextmenu|contextmenu/.test(s.text)).map((s) => s.name);
  if (rightClick.length === 0) {
    assert.ok(!MOUSE.some((r) => /right-click|long press/i.test(`${r.mouse} ${r.touch}`)), "the help must not show a row menu that does not exist");
  } else {
    assert.ok(MOUSE.some((r) => /right-click/i.test(`${r.mouse}`)), `${rightClick.join(", ")} open a menu: add its Mouse rows`);
  }
  // The menus of this build are the "…" of a long path and the row menu (T4); each has its rows.
  const menus = sources.filter((s) => s.text.includes('role="menuitem"')).map((s) => s.name);
  assert.deepEqual(menus.sort(), ["pages/Crumbs.svelte", "pages/RowMenu.svelte"]);
  assert.ok(MOUSE.some((r) => r.mouse?.includes("…") && r.what.includes("folders in between")));
  assert.ok(KEYS["fold-step"] && KEYS["fold-ends"]);
});

test("the help opens on the screen's own part", () => {
  assert.equal(partOf(""), "folders");
  assert.equal(partOf("folders"), "folders");
  assert.equal(partOf("panels"), "panels");
  assert.equal(partOf("by-folder"), "panels");
  assert.equal(partOf("plan"), "plan");
  assert.equal(partOf("safebin"), "safebin");
  assert.equal(partOf("drives"), "drives");
  assert.equal(partOf("history"), "history");
  assert.equal(partOf("overview"), "more");
  assert.equal(partOf("panels", true), "dialogs");
});

test("role greying for owner, family and viewer", () => {
  const owner = { owner: true, role: "owner", everything: true } as const;
  const family = { owner: false, role: "family", everything: false } as const;
  const viewer = { owner: false, role: "viewer", everything: false } as const;
  const viewerAll = { owner: false, role: "viewer", everything: true } as const;
  // The owner may use every row.
  for (const [, r] of rows) for (const p of r.parts) assert.equal(why(owner, p, r.who), "");
  for (const r of MOUSE) for (const p of r.parts) assert.equal(why(owner, p, r.who), "");
  // Screens only the owner opens.
  for (const p of OWNER_PARTS) {
    assert.equal(why(family, p, undefined), "owner only");
    assert.equal(why(viewer, p, undefined), "owner only");
  }
  assert.equal(why(family, "folders", undefined), "");
  assert.equal(why(viewer, "folders", undefined), "");
  // Family: their own folders; a viewer: neither.
  assert.equal(why(family, "folders", KEYS["folders-stop"].who), "your own folders only");
  assert.equal(why(viewer, "folders", KEYS["folders-stop"].who), "owner and family only");
  assert.equal(why(family, "dialogs", KEYS["name-use"].who), "");
  assert.equal(why(viewer, "dialogs", KEYS["name-use"].who), "owner and family only");
  // The file actions in Folders: family's, in their own folders (T10); never a viewer's.
  for (const id of ["file-move", "file-rename", "file-rename-many", "new-folder", "new-file", "file-delete", "edit-cut", "edit-paste"] as const) {
    assert.equal(why(family, "folders", KEYS[id].who), "your own folders only", id);
    assert.equal(why(viewer, "folders", KEYS[id].who), "owner and family only", id);
    assert.equal(why(family, "panels", KEYS[id].who), "owner only", `${id}: Two panels is the owner's`);
  }
  // Copy takes what they see, and Undo is for their own last action: no folder to name.
  for (const id of ["edit-copy", "edit-undo"] as const) {
    assert.equal(why(family, "folders", KEYS[id].who), "", id);
    assert.equal(why(viewer, "folders", KEYS[id].who), "owner and family only", id);
  }
  const mouse = (start: string) => MOUSE.find((r) => r.mouse?.startsWith(start))!;
  for (const m of ["Click New folder or New file", "Click Rename… in", "Click Copy… in", "Click Move… in", "Click Delete… in", "Drag a row onto"]) assert.equal(why(family, "folders", mouse(m).who), "your own folders only", m);
  assert.equal(why(family, "history", mouse("Click Undo on a line").who), "");
  assert.equal(why(viewer, "history", mouse("Click Undo on a line").who), "owner and family only");
  // Changing a drive stays the owner's.
  assert.equal(why(family, "folders", mouse("Point at a greyed button on a drive").who), "owner only");
  // Jobs is the one page of More that family opens; a viewer opens none.
  assert.deepEqual([...FAMILY_MORE], ["Jobs"]);
  const jobs = MOUSE.filter((r) => r.page === "Jobs");
  assert.ok(jobs.length > 3);
  for (const r of jobs) {
    assert.equal(why(family, "more", r.who, r.page), "", r.what);
    assert.equal(why(viewer, "more", r.who, r.page), "owner only", r.what);
  }
  for (const r of MOUSE) if (r.parts.includes("more") && r.page !== "Jobs") assert.equal(why(family, "more", r.who, r.page), "owner only", r.what);
  // Deleting for good from the Safe Bin is the owner's.
  const del = MOUSE.find((r) => r.mouse?.startsWith("Click Delete now"))!;
  assert.equal(why(family, "safebin", del.who), "owner only");
  assert.equal(why(viewer, "safebin", del.who), "owner only");
  // F5 on a Windows share opens Copy to Archive for the owner and family (UI round 2 NIT):
  // its row is not greyed for family in Folders (Two panels is the owner's), only for a viewer.
  assert.equal(why(family, "folders", KEYS["file-copy"].who), "");
  assert.equal(why(viewer, "folders", KEYS["file-copy"].who), "owner and family only");
  // Finding by name in Folders is for whoever sees every folder.
  assert.equal(why(family, "folders", KEYS.find.who), "owner only");
  assert.equal(why(viewerAll, "folders", KEYS.find.who), "");
  // Each kind of reason is in use, so a family member sees what exists without being misled.
  const said = new Set(rows.flatMap(([, r]) => r.parts.flatMap((p) => [why(family, p, r.who), why(viewer, p, r.who)])));
  for (const w of ["owner only", "your own folders only", "owner and family only"]) assert.ok(said.has(w), w);
});
