// Item 16 "More room for search": the wiring in the pages, read from their source (as
// unselect_words.test.ts does). Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const src = (f: string) => readFileSync(new URL(`../src/${f}`, import.meta.url), "utf8");

test("the ViewBar row is gone from Folders and Two panels: its controls are in the top bar", () => {
  for (const f of ["pages/Folders.svelte", "pages/TwoPanels.svelte"]) {
    assert.doesNotMatch(src(f), /<ViewBar/, `${f} still draws the ViewBar row`);
    assert.match(src(f), /useBar\(/, `${f} gives the top bar its controls`);
  }
  assert.match(src("App.svelte"), /<header>[\s\S]*<ViewBar \/>[\s\S]*<\/header>/, "the controls sit in the header");
  const vb = src("pages/ViewBar.svelte");
  assert.match(vb, /data-key=\{key\("clear-marks"\)\}/, "Alt+U stays on Unselect all");
  assert.match(vb, /aria-keyshortcuts=\{aria\("clear-marks"\)\}/);
  assert.match(vb, /disabled=\{u\.disabled\}/, "Unselect all greyed when nothing is ticked");
  assert.match(vb, /aria-pressed=\{h\.pressed\}/, "the hide switch is a toggle button");
  assert.match(vb, /aria-disabled=/, "greyed, and a press says why");
  assert.match(vb, /aria-describedby=/, "the reason is read out with it");
  assert.match(vb, /aria-pressed=\{pn\.pressed\}/, "the panel switch is a toggle button");
  assert.doesNotMatch(vb, /class="view-bar"/, "no row of its own");
});

test("the status line of Folders: no idle hints; the line takes no room when it has nothing to say", () => {
  const f = src("pages/Folders.svelte");
  assert.ok(!f.includes("The mark of each folder is explained on the right."));
  assert.ok(!f.includes("Press a folder to see why it has its mark."));
  assert.match(f, /statusSays\(/);
  assert.match(f, /statusIdle\(/);
  assert.match(f, /class=\{\["st", idle && "idle"\]\}/);
  assert.match(f, /\.st\.idle \{[^}]*position: absolute;[^}]*clip-path: inset\(50%\)/, "idle: no room and no border, still read out when it speaks");
  for (const kind of ["note", "drive", "picking", "message", "whole-copy", "viewer"]) {
    assert.match(f, new RegExp(`said\\.kind === "${kind}"`), `the status line draws ${kind}`);
  }
});

test("the ticks-cleared line and the switch's reason go to the status lines", () => {
  assert.match(src("pages/Folders.svelte"), /note: hideNote/);
  assert.match(src("pages/TwoPanels.svelte"), /<StatusLine \{p\} note=\{hideNote\}/);
  // Changed in review round 1 (ruled, MUST 1): the note precedes the sentence, never replaces it.
  assert.match(src("pages/StatusLine.svelte"), /panelsLine\(note, sentence\)/);
  assert.doesNotMatch(src("pages/StatusLine.svelte"), /note \|\| sentence/);
  const f = src("pages/Folders.svelte");
  assert.match(f, /function say\(text: string, bad = false\) \{[^}]*messageAt = \+\+saidSeq;/, "say() makes the message the newest");
});

test("the warning sign replaces the red line in the top bar, on a desktop and on a phone", () => {
  const a = src("App.svelte");
  assert.match(a, /warnChip\(line\)/);
  assert.match(a, /class="warn-chip"/);
  assert.match(a, /aria-label=\{warn\.label\}/);
  // Changed in review round 1 (ruled, S2): the dark tooltip of the bar, on hover and on focus.
  assert.match(a, /data-tip=\{warn\.words\}/);
  assert.match(src("app.css"), /\.warn-chip:hover::after, \.warn-chip:focus-visible::after \{ content: attr\(data-tip\)/);
  assert.match(a, /href=\{warn\.href\}/);
});

test("the panel on the right can be switched off; sections 1 and 2 widen", () => {
  const f = src("pages/Folders.svelte");
  // Changed in review round 1 (ruled, MUST 3): a file chosen brings the panel back too.
  assert.match(f, /paneShown\(paneOn, paneWhyNow !== ""\)/);
  assert.match(f, /paneWhy\(!!pair, !!file \|\| !!driveFile\)/);
  assert.match(f, /!paneVisible && "no-detail"/);
  assert.match(f, /\.fold-page\.no-detail \{ grid-template-columns: minmax\(20rem, var\(--w1, 1fr\)\) minmax\(22rem, 1\.6fr\); \}/);
  assert.match(f, /\.fold-page\.no-detail \.proof-pane \{ display: none; \}/);
  assert.match(f, /writePane\(me, on\)/);
});

test("palettes and help keep every control, and name the new ones", () => {
  const f = src("pages/Folders.svelte");
  const t = src("pages/TwoPanels.svelte");
  for (const s of [f, t]) {
    assert.match(s, /name: "Unselect all", key: keyWords\("clear-marks"\)/);
    assert.match(s, /hideBin \? "Show Safe Bin folders" : "Hide Safe Bin folders"/);
  }
  assert.match(f, /paneOn \? "Hide the panel on the right" : "Show the panel on the right"/);
  const m = src("mouse.ts");
  assert.match(m, /Click Hide Safe Bin folders \(the bin\) in the top bar/);
  assert.match(m, /Click Panel on the right \(the i\) in the top bar/);
  assert.match(m, /Click the warning sign in the top bar/);
  assert.match(m, /Click Unselect all/);
});

test("a phone's top bar fits with a drive connected: the brand keeps its logo, its word goes when the bar is full (review round 1, M1)", () => {
  assert.match(src("App.svelte"), /<span class="brand-word">TidyDrive<\/span>/);
  assert.match(src("app.css"), /header:has\(\.hide-bin, \.drives-chip, \.pill\) \.brand-word \{ position: absolute;[^}]*clip-path: inset\(50%\)/, "visually hidden, so the link keeps its name");
});

test("the green line shows its first words whole on a desktop; the tab icons give way first (review round 1, S3)", () => {
  const a = src("App.svelte");
  assert.match(a, /greenWords\(line\.text\)/);
  assert.match(a, /<span class="first">\{g\.first\}<\/span>/);
  const css = src("app.css");
  assert.match(css, /header \.safety \.first \{ flex: none; \}/);
  assert.match(css, /header:has\(\.drives-chip\) nav \.icon \{ display: none; \}/);
  assert.match(css, /@media \(max-width: 1250px\) and \(min-width: 941px\) \{ header \.safety \{ flex: none; \} \}/, "no empty wide pill where the words are left out");
  // The bar was wider than a window of about 1251 to 1490 px, and Help and Log out left it: the
  // line may shrink below its sentence, the end first (found by the random page test, 29 Dec).
  assert.match(css, /@media \(min-width: 1251px\) \{ header \.safety \{ flex: 0 1 auto; min-width: 2\.2rem; max-width: none; \} header \.safety \.rest \{ flex: 0 1000 auto; width: auto; \} header \.safety \.first \{ flex: 0 1 auto; min-width: 0; \} \}/);
});
