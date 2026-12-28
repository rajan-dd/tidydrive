import { acted, noteProblem, watched } from "./live";
/** What the findings rest on: the last whole scan, or a pass over changed folders after it. */
export interface RestsOn {
  at: number;
  by: "scan" | "pass";
}

export interface Quiet {
  from: string;
  to: string;
}

export interface Progress {
  state: "never" | "running" | "done" | "failed";
  phase: string | null;
  message: string | null;
  userPaused: boolean;
  pausedUntil: string | null;
  waiting: boolean;
  mbPerS: number;
  limitMbPerS: number;
  incomplete: boolean;
  /** The pass over the folders own actions changed runs now. */
  checking?: boolean;
  /** The marks do not show yet what the last actions did. */
  late?: boolean;
  /** The time of the nightly whole scan, "03:00"; null when it is off. */
  nightly?: string | null;
  /** The time it goes back to when it is switched on again. */
  nightlyKept?: string;
  /** From when to when no scan reads at night; null when that pause is off. */
  quiet?: Quiet | null;
  /** The times it goes back to when it is switched on again. */
  quietKept?: Quiet;
  from?: RestsOn | null;
  /** The scan lists some folders only (those of a merge); the counts are then not shown. */
  some?: boolean;
  files?: number;
  folders?: number;
  filesLeft?: number;
  bytesRead?: number;
  bytesTotal?: number;
}

export type Confidence = "sure" | "probably" | "check";
export type Label = "home" | "old" | "undecided";
export type BadgeWord = "keep" | "extra" | "only" | "check" | "both";

export interface Finding {
  id: number;
  kind: "file" | "folder";
  members: number;
  size: number;
  files: number;
  reclaimable: number;
  reason: string;
  /** "protected": every copy is. "leave": nothing can go because of leave-alone rules.
   *  "check": nothing is decided. "both": every copy stays, each in a set of its own. */
  guard: "" | "protected" | "leave" | "check" | "both";
  rule: string;
  confidence: Confidence | "";
  /** The space that a decision could free. */
  waiting: number;
  /** How many copies could go, are protected, and are left alone. */
  extra: number;
  protected: number;
  left: number;
  keep: string | null;
  other: string | null;
}

/** Why a copy stays. `inside`: a folder that only holds something that stays. */
export interface Stay {
  label: string;
  inside: boolean;
}

export interface Copy {
  item: number;
  leave: Stay | null;
  mark: Stay | null;
  path: string;
  fullPath: string;
  oddName: boolean;
  size: number;
  modified: number;
  files: number;
  status: string;
  role: "keep" | "extra" | "link" | "in_extra" | "in_kept" | "protected" | "leave" | "check" | "both";
  hash?: string | null;
  inode?: number;
  /** Set while the copy, or a folder above it, waits in the Safe Bin. */
  bin?: { batch: string; n: number; purgeAfter: number | null; onlyCopy: boolean };
}

export interface Home {
  /** Sure and probably together. */
  space: number;
  probably: number;
  waiting: number;
  /** Findings a person has to look at. */
  check: number;
  folders: number;
  files: number;
  hidden: number;
  marks: number;
  allProtected: number;
  leftAlone: number;
  seenFiles: number;
  seenBytes: number;
  top: Finding[];
  lastScan: number | null;
}

export interface FindingList {
  rows: Finding[];
  total: number;
  space: number;
  page: number;
  pages: number;
  leftAlone: number;
  noSuchFolder?: boolean;
}

export type MarkKind = "copy" | "same" | "folder" | "tree";

export interface Mark {
  id: number;
  kind: MarkKind;
  path: string;
  state: "ok" | "changed" | "fewer" | "gone";
  files: number;
  bytes: number;
  filesThen: number;
  gone: number;
  newer: number;
  setBy: string;
  created: number;
}

/** The marks on one file or folder, and (for a folder) those on a part of it; the narrowest first. */
export interface MarksOn<M = Mark> {
  rows: M[];
  inside: M[];
}
/** A mark without its figures, which take long to count. */
export type MarkId = Pick<Mark, "id" | "kind" | "path">;

export interface LeaveRule {
  name: string | null;
  path: string | null;
  label: string;
}

export interface LeftAlone {
  rows: {
    id: number;
    path: string;
    label: string;
    setBy: string;
    created: number;
    there: boolean;
    files: number;
    bytes: number;
  }[];
  rules: LeaveRule[];
}

export interface FolderNode {
  id: number;
  name: string;
  files: number;
  bytes: number;
  label: Label | null;
  leave: string | null;
  /** Every file in it, however deep, is an only copy. */
  only: boolean;
  /** It has folders in it. */
  more: boolean;
}

export interface Folder {
  id: number;
  path: string;
  top: boolean;
  crumbs: { id: number; name: string }[];
  /** What counts here, from this folder or one above it. */
  label: Label | null;
  /** What was said about this very folder. */
  own: Label | null;
  leave: string | null;
  children: FolderNode[];
}

export interface FolderRow {
  kind: "file" | "folder";
  id: number;
  name: string;
  files: number;
  size: number;
  modified?: number;
  badge: BadgeWord | null;
  /** Probably, not sure. */
  hollow: boolean;
  text: string;
  group: number | null;
  /** A folder where every file, however deep, is an only copy. */
  only?: boolean;
}

export interface ByFolder extends Folder {
  rows: FolderRow[];
  total: number;
  page: number;
  pages: number;
}

export interface Totals {
  frees: number;
  sure: number;
  probably: number;
  waiting: number;
}

export interface HomesPage {
  rows: {
    path: string;
    dir: number | null;
    label: Label;
    setBy: string;
    created: number;
    there: boolean;
    files: number;
    bytes: number;
  }[];
  offers: {
    path: string;
    dir: number | null;
    label: Label;
    why: string;
    files: number;
    bytes: number;
    twin: string | null;
  }[];
  /** Pairs of Homes that are nearly the same. */
  same: [string, string][];
  totals: Totals;
}

export interface LabelPreview {
  path: string;
  before: Totals;
  after: Totals;
  ready: boolean;
  twin: string | null;
}

export interface PlanRow {
  kind: "folder" | "files";
  path: string;
  group: number;
  files: number;
  bytes: number;
  confidence: Confidence;
  reason: string;
  kept: string | null;
  names: string[];
  stay: number;
  stayNames: string[];
}

export interface Plan {
  scanned: boolean;
  files: number;
  /** Extra copies of this kind that wait in the Safe Bin already. */
  binned: number;
  /** How many Main folders are chosen. */
  mains: number;
  bytes: number;
  folders: number;
  more: { files: number; bytes: number } | null;
  skipped: { protected: number; left: number; check: number; both: number };
  /** Files that would go without a kept copy. Must be 0. */
  without: number;
  empty: number;
  neighbours: number;
  neighbourFolders: number;
  rows: PlanRow[];
  total: number;
  page: number;
  pages: number;
  probably: boolean;
}

export interface TrustRule {
  rule: string;
  name: string;
  confidence: "sure" | "probably";
  findings: number;
  enough: boolean;
  state: "none" | "running" | "trusted" | "locked" | "again";
  right: number;
  of: number;
  test: number | null;
  finished: number | null;
}

export interface Question {
  test: number;
  place: number;
  of: number;
  kind: "file" | "folder";
  copies: { item: number; path: string; size: number; files: number; modified: number }[];
}

export interface PickAnswer {
  right: boolean;
  state: "running" | "trusted" | "locked";
  place: number;
  of: number;
  keep?: string;
  reason?: string;
}

export type Where = "also opposite" | "elsewhere in Archive" | "only here" | "not checked yet" | "empty" | "";

export interface PanelRow extends FolderRow {
  where: Where;
  /** How many copies there are in all; 0 when it is nowhere else. */
  copies: number;
  /** Rows of a drive or the Safe Bin: the live row, and how to open or show it. */
  live?: PlaceRow;
  /** What to ask the view route for this row's bytes (files only). */
  view?: ViewRef;
}

export interface PanelSlice {
  id: number;
  rows: PanelRow[];
  offset: number;
  total: number;
  found?: number | null;
  /** Asked with hideBin=1 (Hide Safe Bin folders): how many rows of this folder were left out. */
  binHidden?: { folders: number; files: number };
  /** With hideBin=1: this folder is itself in the Safe Bin, so nothing in it is left out. */
  binnedHere?: boolean;
  // With the first slice only.
  path?: string;
  top?: boolean;
  crumbs?: { id: number; name: string }[];
  label?: Label | null;
  own?: Label | null;
  leave?: string | null;
}

export interface CopiesOf extends Finding {
  list: (Copy & { dir: number })[];
  places: { place: string; label: Label | null; count: number }[];
}

export interface FileFacts extends FolderRow {
  path: string;
  dir: number;
  changed: number;
  hash: string | null;
  links: number;
  label: Label | null;
  leave: string | null;
  mark: string | null;
}

export interface Compared {
  a: string;
  b: string;
  same: boolean;
  tooLarge?: boolean;
  aFiles?: number;
  bFiles?: number;
  shared?: number;
}

export interface Found {
  kind: "file" | "folder";
  id: number;
  dir: number;
  name: string;
  in: string;
}

export interface Selected {
  files: number;
  folders: number;
  frees: number;
  /** Protected or left alone: they would stay. */
  skipped: number;
  /** Files with no copy that stays. */
  without: number;
  going: number;
}

/** `settled` is false while a scan runs: the figures follow when it ends. */
export interface ProtectAnswer {
  ok: boolean;
  settled: boolean;
}

export interface SpotCheck {
  id: number;
  kind: "file" | "folder";
  mark: "ok" | "wrong" | null;
  hash: string;
  size?: number;
  files?: number;
  list?: Copy[];
  /** To check with; it only reads. None when a name has characters unsafe to paste. */
  command?: string | null;
}

export interface Run {
  id: number;
  started: number;
  finished: number | null;
  phase: string;
  state: string;
  message: string | null;
  bytes: number;
  files: number;
  dirs: number;
  /** It listed some folders only (those of a merge or copy). */
  some?: boolean;
}

export interface Skipped {
  counts: Record<string, number>;
  hidden: number;
  rows: { path: string; reason: string }[];
  page: number;
  pageSize: number;
}

export interface ExportJob {
  id: number;
  created: number;
  finished: number | null;
  state: "waiting" | "running" | "done" | "failed";
  done: number;
  total: number;
  dropped: number;
  groups: number;
  /** Something was protected after it was made, so it can no longer be downloaded. */
  outdated: boolean;
  from?: RestsOn | null;
  message: string | null;
}

export interface Me {
  owner: boolean;
  role: "owner" | "family" | "viewer";
  /** Sees the whole tree (the owner, or a viewer of everything). */
  everything: boolean;
  name: string;
  ownerName: string;
  folders: string[];
  snapshots: boolean;
  retention: number[];
  defaultRetention: number;
}

export interface SafetyLine {
  text: string;
  items: number;
  files: number;
  bytes: number;
  only_copies: number;
  held: number;
  keepers_missing: number;
  next_purge: number | null;
  on_disk_items: number;
  on_disk_files: number;
}

export interface SafeItem {
  batch: string;
  n: number;
  kind: "file" | "folder";
  path: string;
  size: number;
  modified: number;
  files: number;
  bytes: number;
  onlyCopy: boolean;
  retentionDays: number;
  /** "purging": its removal was begun and is not finished; it is looked at again later. */
  state: "in_bin" | "purging" | "put_back" | "purged";
  movedAt: number | null;
  purgeAfter: number | null;
  putBackAt: number | null;
  putBackTo: string | null;
  purgedAt: number | null;
  held: string | null;
  changedInBin: boolean;
  batchCreated: number;
  by: string;
  keeper: string | null;
  /** This person may put it back (and the owner delete it); otherwise it is only shown. */
  canAct: boolean;
}

export interface SafeBinPage {
  line: SafetyLine | null;
  items: SafeItem[];
  total: number;
  page: number;
  perPage: number;
  /** Of each batch on this page: how many wait that this person may put back, on all pages, and
   *  the mark "Put back all of these" sends back, so that nothing newer goes with them. */
  batches?: Record<string, { waiting: number; upTo: number }>;
  /** What could not be finished and is tried again later, in sentences (the owner only). */
  waits?: string[];
  /** One section per plugged-in drive whose own Safe Bin holds something (T8). */
  drives?: DriveBinSection[];
}

/** A drive's own Safe Bin, read live from the drive (T8, brief 18 q). */
export interface DriveBinSection {
  /** "bin:<key>" */
  place: string;
  key: string;
  name: string;
  items: number;
  bytes: number;
  /** Items beside `items` whose removal was begun and did not end: Empty finishes them first. */
  unfinished?: number;
  rows: { batch: string; n: number; kind: "file" | "folder"; path: string; size: number; files: number; bytes: number; movedAt: number | null; state?: string; held?: string | null; heldMark?: string | null; canAct: boolean; lockedWhy?: string }[];
  canAct: boolean;
  /** Why the owner cannot act on it now ("" when they can): the words of 03 section 5 when the
   *  drive is not writable. Its buttons then show greyed with these words. */
  lockedWhy?: string;
  /** Which plug-in of the drive this list is of: sent back with every press, so that a copy of the
   *  drive put in its place is left alone. */
  mark?: string | null;
  /** Everything `items` and `bytes` count (runs of item numbers): Empty sends it back as it is. */
  shown: { batch: string; items: [number, number][]; held?: [number, string][] }[];
}

/** What to ask the engine to plan. */
export type Ask =
  | { kind: "sure" }
  | { kind: "probably" }
  | { kind: "groups"; groups: number[] }
  | { kind: "members"; members: [number, number][] }
  | { kind: "only_copy"; item_kind: "file" | "folder"; item: number }
  | { kind: "folder"; dir: number };

export interface MovePlan {
  id: string;
  expires: number;
  text: string;
  files: number;
  bytes: number;
  folders: number;
  groups: number;
  retentionDays: number;
  onlyCopy: boolean;
  needsDialog: boolean;
  button: string;
  /** The word MOVE must be typed too. */
  typed?: boolean;
  /** Why MOVE must be typed, as the server's rule has it. */
  typedWhy?: string;
  keptIn?: string[];
  folder?: string | null;
  ask?: string;
  leftOut: string[];
  leftOutCount: number;
  items: { group: number; kind: "file" | "folder"; path: string; files: number; bytes: number; confidence: string; keep: string | null; role?: string }[];
  /** A whole folder: how many second names of files that stay go with it (they free no space). */
  secondNames?: number;
  /** A delete: lines the dialog shows as they are. */
  notes?: string[];
  /** A delete: what of it goes as an only copy. */
  onlyCopies?: { files: number; bytes: number } | null;
  /** A delete: how many things it moves in all (`items` lists at most the first 100). */
  itemsCount?: number;
  /** A take-out of second names (planning AM): how many go, and how many are not that file any
   *  more and stay. */
  count?: number;
  gone?: number;
}

/** The press of a big delete: it runs as a delete job (T1b-1). */
export interface DeleteJobStarted {
  job: number;
  text: string;
}

/** A file job as GET /api/files/jobs/{id} gives it (the part a delete job's dialog shows). */
export interface FileJobView {
  id: number;
  action: string;
  state: "waiting" | "running" | "stopping" | "done" | "stopped" | "failed";
  files: number;
  bytes: number;
  doneFiles: number;
  doneBytes: number;
  skipped: number;
  message: string;
  seq: number | null;
}

export interface MoveOutcome {
  batch: string | null;
  moved_items: number;
  moved_files: number;
  bytes: number;
  skipped: string[];
  stopped: string | null;
  restore_point: string | null;
  text: string;
}

export interface PutBackOutcome {
  back: { n: number; path: string; now_at: string | null; changed_in_bin: boolean }[];
  files: number;
  not_back: string[];
  text: string;
  batch_state: string;
}

export interface HistoryLine {
  seq: number;
  at: number;
  who: string;
  kind: string;
  batch: string;
  text: string;
  detail: unknown;
  /** The line's button (Put back, Undo merge) still has something to do. */
  open: boolean;
  /** A file action's line (new folder, new file, rename, move): whether Undo can be pressed
   *  now, and why not. */
  undo?: { seq: number; can: boolean; why: string };
}

// ---- The file actions (04 E): the engine makes a Plan, the page shows it and presses it ----

/** How the page names a thing to the server (03 section 3). */
export interface FileRef {
  place: string;
  id?: string;
  rel?: string;
}

/** What `/api/files/plan` is asked. */
export interface FilesAsk {
  action: "new_folder" | "new_file" | "rename" | "move" | "copy";
  things?: FileRef[];
  pick?: { base: FileRef; include: FileRef[]; exclude: FileRef[] };
  to?: FileRef;
  /** Hex of the name. */
  name?: string;
  /** Copy: what to do when a name is taken there (T1a route shapes, 1). */
  taken?: TakenChoice;
}

/** The two choices of the file-exists question: a file at a taken name, a folder at one. */
export interface TakenChoice {
  file: "number" | "leave";
  folder: "number" | "inside";
}

/** One name that is taken in the folder a copy goes into. `as` is what it arrives as; null when
 *  it is left out. `inside`: a folder that is put inside the existing one. */
export interface Clash {
  name: string;
  folder: boolean;
  as: string | null;
  inside?: boolean;
}

export interface FilesPlan {
  id: number;
  action: string;
  instant: boolean;
  needsDialog: boolean;
  typed: boolean;
  button: string;
  lines: string[];
  files: number;
  bytes: number;
  counting: boolean;
  /** Why the button is off; "" when it is on. */
  problem: string;
  leftOut: string[];
  expires: number;
  /** Copy only: free space there, and whether it is enough (plus 1 GiB). */
  free?: number;
  enough?: boolean;
  /** Copy only: the choice the Plan was made with, and every name that is taken. */
  taken?: TakenChoice;
  clashes?: Clash[];
}

export interface FilesDone {
  ok: boolean;
  text: string;
  seq: number | null;
  /** A job started (a copy): follow it at /api/files/jobs/{id}. */
  job?: number;
  /** An upload: the job now waits for its files (group 3 T5). */
  receiving?: boolean;
}

/** One file of an upload as the Plan is asked for it: hex of its name, its size, and hex of
 *  the folder it is in below the folder dropped (none for a file chosen on its own). */
export interface UploadFile {
  name: string;
  size: number;
  rel?: string;
}

/** What `POST /api/zip` answers (group 3 T5): the count, and the token of the one GET. */
export interface ZipAnswer {
  token: string;
  files: number;
  folders: number;
  bytes: number;
  left: number;
  words: string;
  name: string;
}

/** `receiving`: an upload waiting for the browser to send its files (group 3 T5). */
export type FileJobState = "waiting" | "running" | "stopping" | "receiving" | "done" | "failed" | "stopped";

/** A file job (T1a route shapes, 3): the list answer, and with `?lists=1` also `lists`. */
export interface FileJob {
  id: number;
  action: string;
  by: string;
  state: FileJobState;
  step: "count" | "snapshot" | "copy" | "check" | "bin" | "index" | "end" | "";
  from: string[];
  /** How many of the chosen things are folders. */
  folders?: number;
  to: string;
  files: number;
  bytes: number;
  doneFiles: number;
  doneBytes: number;
  skipped: number;
  /** Files that have their name but may not be saved on the disk (its folder gave an error). */
  unsaved?: number;
  message: string;
  waitingFor?: string;
  seq: number | null;
  canUndo: boolean;
  undoWhy: string;
  /** The History line this job undoes, when it is an Undo that runs as a job. */
  undoOf?: number | null;
  started: number | null;
  finished: number | null;
  lists?: JobLists;
}

export interface JobLists {
  copied: { from: string; to: string; size: number; hash: string }[];
  skipped: { from: string; to: string; size: number; result: "there" | "left" | "unsaved"; why: string }[];
  /** The page: where it starts, how many lines of each the server used (at most 5000), and the
   *  full lengths of both lists. */
  offset: number;
  limit: number;
  total: { copied: number; skipped: number };
}

export interface RestorePoint {
  name: string;
  created: number;
  used: number | null;
  kept: boolean;
  expires: number | null;
  batches: number;
  files: number;
  bytes: number;
  text: string;
}

export interface PointEntry {
  name: string;
  kind: string;
  size: number;
  modified: number;
}

/** Raw bytes of a path as hex, for paths in a restore point. */
export function hexOf(text: string): string {
  return Array.from(new TextEncoder().encode(text), (b) => b.toString(16).padStart(2, "0")).join("");
}

async function answer<T>(response: Response): Promise<T> {
  if (response.status === 401) {
    location.replace("/login");
    throw new Error("Please log in.");
  }
  const body = await response.json().catch(() => null);
  if (!response.ok) throw Object.assign(new Error(body?.error ?? "The server did not answer properly."), { status: response.status });
  return body as T;
}

/** `quiet`: asked by the page on its own (every few seconds), so nobody is waiting for it. */
export async function get<T>(path: string, quiet = false): Promise<T> {
  const work = reach(path).then((r) => answer<T>(r));
  return quiet ? work : watched(work);
}

/** `asks`: a question with a long body that changes nothing, so no button works and no figure is asked for again. */
export async function send<T = { ok: boolean }>(path: string, body: unknown = {}, asks = false): Promise<T> {
  const work = async () =>
    answer<T>(
      await reach(path, {
        method: "POST",
        headers: { "Content-Type": "application/json", "X-TidyDrive": "1" },
        body: JSON.stringify(body),
      }),
    );
  if (asks) return work();
  return acted(work).catch((e) => {
    if (!unanswered(e)) throw e;
    readAgainLater();
    throw Object.assign(new Error(NOT_KNOWN), { lost: true });
  });
}

/** The request itself. When the server cannot be reached at all, the whole page is told. */
async function reach(path: string, how?: RequestInit): Promise<Response> {
  try {
    const response = await fetch(path, how);
    window.dispatchEvent(new CustomEvent("td:reached", { detail: true }));
    return response;
  } catch {
    window.dispatchEvent(new CustomEvent("td:reached", { detail: false }));
    throw Object.assign(new Error("The server did not answer."), { lost: true });
  }
}

/** A locked part of a drive, as the Unlock dialog needs it: what opens it is in `unlock`. */
export interface LockedPart {
  id: string;
  fstype: string;
  unlock: ("password" | "recovery-key")[];
}

/** Opens a locked drive, read-only. A wrong password is an answer (`ok` false), not an error, so
 *  the dialog can ask again. The secret is sent once and kept nowhere. */
export function unlockDrive(part: string, kind: "password" | "recovery-key", secret: string): Promise<{ ok: boolean; text: string; error?: "wrong-password" | "too-many-tries" | "busy" }> {
  return send("/api/drives/unlock", { part, kind, secret }, true);
}

/** A change was asked for and no answer came: the server may have done it. */
export const NOT_KNOWN = "The server did not answer, so it is not known whether this was done. Look at History before you try again.";

export function unanswered(e: unknown): boolean {
  return e instanceof Error && (e as Error & { lost?: boolean }).lost === true;
}

/** After a lost answer the pages read what is there now, as soon as the server answers again. */
function readAgainLater(tries = 0) {
  setTimeout(() => {
    void fetch("/api/me").then(
      () => {
        for (const name of ["td:changed", "td:marks"]) window.dispatchEvent(new CustomEvent(name));
      },
      () => {
        if (tries < 20) readAgainLater(tries + 1);
      },
    );
  }, tries === 0 ? 1000 : 3000);
}

/** The server answered, and what was asked for is not there (any more). */
export function notThere(e: unknown): boolean {
  return e instanceof Error && (e as Error & { status?: number }).status === 404;
}

export function problemText(e: unknown): string {
  return noteProblem(e instanceof Error ? e.message : "Something went wrong.");
}

// ---- The Folders screen ----

export type MarkWord = "main" | "in_main" | "holds_main" | "whole" | "whole_named" | "partly" | "only" | "copies" | "unchecked" | "binned" | "empty";

export interface Roll {
  mark: MarkWord;
  files: number;
  bytes: number;
  size: number;
  only: number;
  onlyBytes: number;
  copies: number;
  copyBytes: number;
  inMain: number;
  inMainBytes: number;
  unchecked: number;
  /** Empty files, not counted in `files`. */
  empty: number;
  binned: number;
  binnedBytes: number;
  mainsCount: number;
  wholeOf: string | null;
  chiefMain: string | null;
  chiefMainDir: number | null;
  mainOf: string | null;
  partOfCopy: boolean;
  /** Files with no copy elsewhere but another name of themselves elsewhere (second names). */
  names?: number;
  namesBytes?: number;
  /** Files with no copy in a Main folder but another name of themselves in one. */
  namedMain?: number;
  namedMainBytes?: number;
  /** Files with a copy or a second name, but none outside this folder. */
  inside?: number;
  /** Of these, the ones with a real copy; they count in `copies` too. */
  twins?: number;
  twinBytes?: number;
  /** Every file is kept elsewhere too (copies or second names), not every one in a Main folder. */
  undecided?: boolean;
  /** Nothing is lost if this folder goes: every file has a copy, a second name, or both elsewhere. */
  noLoss?: "copies" | "names" | "both" | null;
}

export interface TreeNode {
  id: number;
  name: string;
  path: string;
  more: boolean;
  leave: string | null;
  protected: string | null;
  suggested: boolean;
  twin: string | null;
  own: string | null;
  person: string | null;
  shared: boolean;
  inside: boolean;
  /** The person may decide about it: the owner anywhere, family in their own folders. */
  mine: boolean;
  /** The person may rename, move or delete this folder itself. */
  mayChange?: boolean;
  /** The person may make, upload or put things in it, and change the things in it. */
  mayInto?: boolean;
  roll: Roll;
}

export interface TreeAnswer {
  folder: TreeNode;
  top: boolean;
  crumbs: { id: number; name: string; mark: MarkWord; undecided?: boolean }[];
  children: TreeNode[];
  topOfCopy: { id: number; path: string; name: string } | null;
  summary: { total: number; toDecide: number; done: number; next: { id: number; name: string; bytes: number } | null } | null;
  root: string;
}

export interface TreeFile {
  kind: "file";
  id: number;
  name: string;
  size: number;
  modified: number;
  state: "only" | "main" | "copy" | "unchecked" | "empty" | "binned";
  where: string | null;
  whereDir: number | null;
  /** Another name of this very file (a second name), when there is one the person may see. */
  secondName?: string | null;
  secondNameDir?: number | null;
}

export type TreeRow = (TreeNode & { kind: "folder" }) | TreeFile;

export interface TreeRows {
  rows: TreeRow[];
  total: number;
  page: number;
  pages: number;
  onlyHere: number;
  copiesHere: number;
  /** The folder on the disk is not as the list has it ("differs"), or that is being checked. */
  check?: "" | "differs" | "checking";
  /** The folder waits for the background check. */
  waits?: boolean;
}

export interface Proof {
  id: number;
  path: string;
  said: string;
  roll: Roll;
  scanAt: number | null;
  retention: number;
  leave: string | null;
  protected: string | null;
  own: string | null;
  suggested: boolean;
  twin: string | null;
  why?: string | null;
  counterpart?: { id: number; path: string; said: string; files: number; bytes: number; identical: number; onlyThere: number };
  topOfCopy?: { id: number; said: string; files: number; bytes: number; /** Of its files: only a second name in a Main folder; and the bytes of the others. */ names?: number; copyBytes?: number };
  bin?: { batch: string; files: number; bytes: number; purgeAfter: number | null }[];
  canMove: boolean;
  words: string;
  /** A whole copy by second names: the space that removing it frees. */
  frees?: number;
}

export interface MainChange {
  id: number;
  said: string;
  name: string;
  before: MarkWord;
  after: MarkWord;
  inMainBefore: number;
  inMainAfter: number;
  namedBefore: number;
  namedAfter: number;
  files: number;
  bytes: number;
}

export interface MainPreview {
  id: number;
  path: string;
  changes: MainChange[];
  twin: string | null;
  files: number;
}

export interface MainSet {
  ok: boolean;
  id: number;
  name: string;
  was: string;
  changes: MainChange[];
  text: string;
  twin: string | null;
}

// ---- People ----

export interface Person {
  id: number;
  name: string;
  folders: string[];
  role: "family" | "viewer";
  hasPassword: boolean;
  /** A one-time link is open. */
  invite: boolean;
  created: number;
  lastSeen: number | null;
}

/** Two family members whose folders hold the same files. Only the owner sees these. */
export interface CrossPair {
  a: number;
  aName: string;
  b: number;
  bName: string;
  files: number;
  bytes: number;
  aFolder: string;
  bFolder: string;
}

export interface PeoplePage {
  people: Person[];
  shared: string[];
  pairs: CrossPair[];
}

export interface PersonNote {
  id: number;
  path: string;
  other: string;
  files: number;
  bytes: number;
  text: string;
}

// ---- Copy into a Main folder, and Merge ----
export interface CopyPlanAnswer {
  id: number;
  kind: "gather" | "merge";
  source: string;
  target: string;
  dest: string;
  sourceName: string;
  targetName: string;
  files: number;
  bytes: number;
  free: number;
  already: number;
  /** Of `already`, the files only twice in the folder that goes. */
  twins: number;
  empty: number;
  hidden: number;
  renamed: string[];
  recent: string[];
  recentCount: number;
  /** Merge: files of the folder that goes changed in the last day; the Safe Bin leaves them. */
  fresh: number;
  sourceFiles: number;
  targetFiles: number;
  after: number;
  newName: string | null;
  names: string[];
  retention: number;
  button: string;
  typed: boolean;
  /** Merge: why MOVE must be typed, as the server's rule has it. */
  typedWhy: string;
  lines: string[];
  sample: { from: string; to: string; size: number }[];
}

export type CopyStep = "snapshot" | "copy" | "check" | "scan" | "bin" | "tidy" | "rename" | "end";

export interface CopyJob {
  id: number;
  kind: "gather" | "merge" | "merge_many";
  by: string;
  /** "queued": waits its turn. "parked": its copies are made; it waits for a scan it shares
   *  with the merge after it. "skipped": its folders changed before its turn. "stopped": taken
   *  out of the queue before it began, or stopped when TidyDrive took it up again after it had
   *  begun (then `started` is set; planning BH). */
  state: "planned" | "waiting" | "running" | "queued" | "parked" | "done" | "failed" | "skipped" | "stopped";
  step: CopyStep;
  source: string;
  target: string;
  dest: string;
  sourceName: string;
  targetName: string;
  newName: string | null;
  renameSkipped?: boolean;
  renameSkippedTo?: string | null;
  files: number;
  bytes: number;
  doneFiles: number;
  doneBytes: number;
  clonedBytes: number;
  created: number;
  started: number | null;
  finished: number | null;
  message: string;
  batch: string | null;
  undone: boolean;
  renamed: string | null;
  /** Its place in the queue while it is not over: 1 is the one going on (the owner only). */
  place?: number;
  /** Not over: going on, or waiting its turn. */
  live?: boolean;
  /** The scan, while its step "Scan again" runs. */
  scan?: CopyScan | null;
}

export interface CopyScan {
  phase: string;
  /** It lists some folders only (those being merged); the counts are then not shown. */
  some?: boolean;
  folders: number;
  files: number;
  filesLeft: number;
  bytesRead: number;
  bytesTotal: number;
  started: number;
}

export interface MainChoice {
  id: number;
  path: string;
  name: string;
}

// ---- Places: the Archive, each drive, the Safe Bin ----

export interface PlaceInfo {
  /** "archive", "drive:<key>", "share:<key>", "bin". */
  id: string;
  name: string;
  /** A Windows share (group 4 T9) is a place to look at and copy from, never to change. */
  kind: "archive" | "drive" | "bin" | "drivebin" | "share";
  /** The helper's state for a drive: "mounted-ro", "mounted-rw", "locked"… */
  state: string;
  message?: string;
  /** This person may open it now. */
  open: boolean;
  writable: boolean;
  free?: number;
  size?: number;
  fstype?: string;
  /** What people call the format. */
  format?: string;
  canAllowChanges?: boolean;
  /** Why files on this drive may not show, in words; "" when none are held back. */
  mayMiss?: string;
  items?: number;
  binBytes?: number;
}

export interface PlacesAnswer {
  places: PlaceInfo[];
  /** The drive helper could not be reached. */
  away: boolean;
}

/** Inside a Safe Bin: which item. */
export interface BinItem {
  batch: string;
  n: number;
}

export interface PlaceRow {
  kind: "file" | "folder" | "link" | "other";
  name: string;
  /** Hex of the path below the place's top (or below a Safe Bin item). */
  rel: string;
  size: number;
  modified: number;
  /** On a drive, after a scan: "in the Archive" or "new". */
  note?: string;
  /** Where in the Archive the copy is, when the person may see that folder. */
  where?: string;
  /** When the scan that says so ended, in seconds. */
  checked?: number;
  binned?: BinItem & { daysLeft?: number | null; onlyCopy?: boolean; files?: number; canAct?: boolean };
}

export interface PlaceList {
  place: string;
  rel: string;
  batch?: string;
  n?: number;
  shown: string;
  crumbs: { rel: string; name: string; batch?: string; n?: number }[];
  rows: PlaceRow[];
  total: number;
  offset: number;
  writable: boolean;
  readOnly: boolean;
}

export interface PlaceTree {
  children: { name: string; rel: string; more: boolean }[];
}

/** A file to show or download: an Archive file by id, or a place and a path, or a Safe Bin item. */
export interface ViewRef {
  place: string;
  id?: string;
  rel?: string;
  bin?: BinItem | null;
}

export interface ViewWhat {
  kind: "image" | "pdf" | "video" | "audio" | "text" | null;
  type: string | null;
  name: string;
  size: number;
  modified: number;
  /** A word of caution beside the preview (a file of a share that may be there only in part). */
  note?: string | null;
}

/** The query that names a thing in a place. */
export function placeQuery(place: string, rel: string, bin?: BinItem | null): URLSearchParams {
  const q = new URLSearchParams({ place, rel });
  if (bin) {
    q.set("batch", bin.batch);
    q.set("n", String(bin.n));
  }
  return q;
}

/** The address of a file's bytes; `download` sends it as an attachment, `what` only says what it is. */
export function viewUrl(ref: ViewRef, how: "" | "download" | "what" = ""): string {
  const q = ref.id ? new URLSearchParams({ place: ref.place, id: ref.id }) : placeQuery(ref.place, ref.rel ?? "", ref.bin);
  if (how) q.set(how, "1");
  return `/api/view?${q}`;
}
