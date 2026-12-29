// What the random page test presses, and what must be true after every press (see README.md).
import { always, eventually, now } from "@antithesishq/bombadil";
import { actions, extract, registerCustomAction, weighted } from "@antithesishq/bombadil/browser";
import { isAction } from "@antithesishq/bombadil/actions";
import { back, clicks, hovers, inputs, reload, scroll } from "@antithesishq/bombadil/browser/defaults/actions";
export { noConsoleErrors, noHttpErrorCodes, noUncaughtExceptions, noUnhandledPromiseRejections } from "@antithesishq/bombadil/browser/defaults/properties";

// ---- What it may press: never Log out (it would sit on the login page), never the scan pause.
const SKIP = /^(Log out|Keys and mouse)/;
const useful = clicks.filter((a) => {
  if (!isAction(a, "Click")) return true;
  const f = a.Click.fingerprint;
  return !SKIP.test(f?.accessibleName ?? f?.textContent ?? "");
});
// Never DELETE: a file deleted for good would look like a lost one to run.py.
// Words the made-up files really hold, and the awkward ones people type.
const typing = extract((s) => {
  const e = s.document.activeElement as HTMLInputElement | null;
  return e?.tagName === "INPUT" && ["text", "search"].includes(e.type);
});
const words = actions(() => !typing.current ? [] :
  ["IMG", "Photos", "MOVE", "new name", "a%20b #1?", "résumé é", "..", "a/b", " ", "CON", "x".repeat(260)].map((text) => ({ TypeText: { text: { Regexp: text.replace(/[.*+?^${}()|[\]\\\/#]/g, "\\$&") } } })) as any);
const keys = actions(() => [13, 27, 9, 32, 40, 38].map((code) => ({ PressKey: { code } })) as any);

// ---- What must always be true
const page = extract((s) => {
  const d = s.document, w = s.window;
  const seen = (e: Element) => e.checkVisibility({ visibilityProperty: true, opacityProperty: true });
  const text = (d.querySelector("main") as HTMLElement | null)?.innerText ?? "";
  const dialogs = [...d.querySelectorAll("dialog[open]")];
  const said = text + dialogs.map((x) => (x as HTMLElement).innerText).join("\n");
  const bad = /\b(undefined|NaN|null|Infinity)\b|\[object |Invalid Date|-\d+ (files?|folders?)\b/.exec(said);
  const mute = [...d.querySelectorAll("button, a[href]")].filter((b) => seen(b) && !(b.textContent ?? "").trim() && !b.getAttribute("aria-label") && !b.getAttribute("title") && !b.getAttribute("aria-labelledby")).map((b) => b.outerHTML.slice(0, 160));
  const failed = (w.performance.getEntriesByType("resource") as any[]).filter((r) => r.responseStatus >= 500).map((r) => r.name + " " + r.responseStatus);
  const problems = [...d.querySelectorAll(".notice[role=alert], .proof.bad")].filter(seen).map((e) => (e as HTMLElement).innerText.slice(0, 300));
  return {
    hash: w.location.hash,
    title: d.title,
    wide: d.documentElement.scrollWidth - w.innerWidth,
    bad: bad ? said.slice(Math.max(0, bad.index - 80), bad.index + 60) : "",
    mute, failed, problems,
    dialogs: dialogs.length,
    empty: d.contentType === "text/html" && !!d.querySelector("main") && said.trim() === "",
    loading: /\b(Loading|Reading|Looking)\b[^\n]*(…|\.\.\.)/.exec(said)?.[0] ?? "",
    login: w.location.pathname === "/login",
  };
});
export const noServerFault = always(() => page.current.failed.length === 0);
export const noNonsenseWords = always(() => page.current.bad === "");
export const everyButtonHasAName = always(() => page.current.mute.length === 0);
export const noSidewaysScroll = always(now(() => page.current.wide > 1).implies(eventually(() => page.current.wide <= 1).within(1, "seconds")));
export const oneDialogAtMost = always(() => page.current.dialogs <= 1);
export const staysLoggedIn = always(() => !page.current.login);
// ---- What must happen soon
export const neverStaysBlank = always(now(() => page.current.empty).implies(eventually(() => !page.current.empty).within(5, "seconds")));
export const loadingEnds = always(now(() => page.current.loading !== "").implies(eventually(() => page.current.loading === "").within(10, "seconds")));
// ---- A rule of TidyDrive's own: Unselect all leaves nothing ticked.
// A press can miss: the bar moves for some 50 ms after a page change. A button still there, but
// not where the press was, was not pressed.
const justUnselected = extract((s) => {
  const a = s.lastAction;
  if (typeof a !== "object" || a === null || !("Click" in a)) return false;
  const { fingerprint: f, point } = a.Click;
  if (!(f?.accessibleName ?? f?.textContent ?? "").startsWith("Unselect all")) return false;
  const now = [...s.document.querySelectorAll("button:enabled")].filter((b) => (b.getAttribute("aria-label") ?? "").startsWith("Unselect all") && b.checkVisibility()).map((b) => b.getBoundingClientRect());
  return now.length === 0 || now.some((r) => point.x >= r.left && point.x <= r.right && point.y >= r.top && point.y <= r.bottom);
});
const ticks = extract((s) => s.document.querySelectorAll('input[type=checkbox][aria-label^="Tick"]:checked').length);
export const unselectAllUnticksEverything = always(() => !justUnselected.current || ticks.current === 0);

// ---- Steering: jump to any page now and then (the rare ones are three presses deep), and stay
// put while something is loading, or a stuck page is left before it can be noticed.
const PAGES = ["", "panels", "plan", "safebin", "more", "overview", "findings", "homes", "trust", "protected", "leave-alone", "history", "restore-points", "spot-check", "by-folder", "people", "drives", "jobs", "advanced", "folders/1", "folders/2", "folders/3", "folders/4"];
const jump = registerCustomAction("jump", async (_d: Document, w: Window, to: string) => { w.location.hash = "#/" + to; });
const jumps = actions(() => PAGES.map((x) => jump(x)));
const busy = extract((s) => /\b(Loading|Reading|Looking)\b[^\n]*(…|\.\.\.)/.test((s.document.querySelector("main") as HTMLElement | null)?.innerText ?? ""));
const wait = actions(() => (busy.current ? ["Wait"] : []));
export const doing = weighted([[60, useful], [8, words], [4, inputs], [8, keys], [4, scroll], [3, hovers], [3, back], [1, reload], [4, jumps], [900, wait]]);
