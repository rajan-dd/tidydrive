// The real pages (Vite) in real Chromium, with made-up server answers. Playwright is not a
// dependency: it is taken from TD_PLAYWRIGHT or from the machine, and without it the tests
// that need a browser are skipped.
import { existsSync } from "node:fs";
import { createRequire } from "node:module";

const root = new URL("..", import.meta.url).pathname;
const found = [process.env.TD_PLAYWRIGHT, "/opt/node22/lib/node_modules/playwright", "/opt/node-tools/node_modules/playwright"].find((p) => p && existsSync(p));
/** For a test's `skip`. */
export const noBrowser = found ? false : "no Playwright on this machine";

export const ME = { owner: true, role: "owner", everything: true, name: "Sam", ownerName: "Sam", folders: [], snapshots: false, retention: [7, 30, -1], defaultRetention: 30 };
/** An answer: a value, [status, value], "lost" (the connection is cut), or a promise of one.
 *  `undefined` is the usual answer of a quiet server. */
export type Answers = (path: string, q: URLSearchParams, body: any) => unknown;

const USUAL: Record<string, unknown> = { "/api/me": ME, "/api/progress": { state: "done", files: 1 }, "/api/places": { places: [{ id: "archive", name: "Archive", kind: "archive", state: "", open: true, writable: true }], away: false }, "/api/drives": { ok: true, drives: [], shares: [] }, "/api/files/jobs": { jobs: [] }, "/api/copy/queue": [], "/api/safety-line": { items: 0, text: "", held: 0, keepers_missing: 0 } };

let vite: any;
let browser: any;
let base = "";
export async function up() {
  if (noBrowser) return;
  const { createServer } = await import("vite");
  vite = await createServer({ root, configFile: `${root}vite.config.ts`, logLevel: "error", server: { port: 0, host: "127.0.0.1", hmr: false, watch: null } });
  await vite.listen();
  base = `http://127.0.0.1:${vite.httpServer.address().port}`;
  browser = await createRequire(import.meta.url)(found!).chromium.launch();
}
export async function down() {
  await browser?.close();
  await vite?.close();
}
/** Opens the page at `hash`. `asked` gets every request the page makes. */
export async function open(hash: string, answers: Answers, asked: string[] = []) {
  const page = await browser.newPage({ viewport: { width: 1500, height: 900 } });
  page.setDefaultTimeout(15_000);
  if (process.env.TD_SAY) page.on("pageerror", (e: Error) => console.log("page error:", e.message));
  await page.route("**/api/**", async (route: any) => {
    const u = new URL(route.request().url());
    const body = route.request().postDataJSON?.() ?? null;
    asked.push(`${route.request().method()} ${u.pathname}${u.search}`);
    const a = (await answers(u.pathname, u.searchParams, body)) ?? USUAL[u.pathname] ?? [404, { error: "not in this test" }];
    if (a === "lost") return route.abort("connectionreset");
    const [status, json] = Array.isArray(a) && typeof a[0] === "number" ? a : [200, a];
    await route.fulfill({ status, json });
  });
  await page.goto(`${base}/${hash}`);
  return page;
}

// ---- Made-up answers that more than one test needs ----

export const roll = (x = {}) => ({ mark: "partly", files: 8, bytes: 800, size: 800, only: 3, onlyBytes: 300, copies: 5, copyBytes: 500, inMain: 5, inMainBytes: 500, unchecked: 0, empty: 0, binned: 0, binnedBytes: 0, mainsCount: 1, wholeOf: null, chiefMain: "Keep", chiefMainDir: 3, mainOf: null, partOfCopy: false, ...x });
export const node = (id: number, path: string, r = {}) => ({ id, name: path.split("/").at(-1) || "Archive", path, more: false, leave: null, protected: null, suggested: false, twin: null, own: null, person: null, shared: false, inside: false, mine: true, roll: roll(r) });
export const noRows = { rows: [], total: 0, page: 0, pages: 1, onlyHere: 0, copiesHere: 0 };
export const treeFile = (id: number, name: string) => ({ kind: "file", id, name, path: name, size: 100, bytes: 100, files: 0, modified: 1700000000, mark: "only", state: "only", roll: roll({ mark: "only" }), copies: 0, text: "", where: "", item: id });
/** The Folders screen: `folders` below the top, their rows (empty unless `more` says). */
export function folders(list: ReturnType<typeof node>[], more: Answers = () => undefined): Answers {
  const top = node(1, "");
  const tree = (n: ReturnType<typeof node>) => ({ folder: n, top: n.id === 1, crumbs: n.id === 1 ? [{ id: 1, name: "Archive", mark: "partly" }] : [{ id: 1, name: "Archive", mark: "partly" }, { id: n.id, name: n.name, mark: n.roll.mark }], children: n.id === 1 ? list : [], topOfCopy: null, summary: null, root: "Archive" });
  return async (p, q, body) => {
    const own = await more(p, q, body);
    if (own !== undefined) return own;
    const n = p === "/api/tree/0" || p === "/api/tree/1" ? top : list.find((x) => p === `/api/tree/${x.id}`);
    if (n) return tree(n);
    return p.endsWith("/rows") ? noRows : undefined;
  };
}
export const part = (key: string, label: string, x = {}) => ({ id: key, key, uuid: "7E57D71E", label, fstype: "exfat", size: 1e9, used: 5e8, free: 5e8, state: "mounted-ro", path: `/d/${key}`, scan: null, copy: null, can_allow_changes: true, ...x });
export const drives = (list: unknown[], shares: unknown[] = []) => ({ ok: true, drives: list, shares, sharesReady: true, archiveFree: 1e12, keepFree: 0 });
