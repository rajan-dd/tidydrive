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
}

export interface PanelSlice {
  id: number;
  rows: PanelRow[];
  offset: number;
  total: number;
  found?: number | null;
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
  message: string | null;
}

export interface Me {
  owner: boolean;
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
  state: "in_bin" | "put_back" | "purged";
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
}

export interface SafeBinPage {
  line: SafetyLine | null;
  items: SafeItem[];
  total: number;
  page: number;
  perPage: number;
}

/** What to ask the engine to plan. */
export type Ask =
  | { kind: "sure" }
  | { kind: "probably" }
  | { kind: "groups"; groups: number[] }
  | { kind: "members"; members: [number, number][] }
  | { kind: "only_copy"; item_kind: "file" | "folder"; item: number };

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
  leftOut: string[];
  leftOutCount: number;
  items: { group: number; kind: "file" | "folder"; path: string; files: number; bytes: number; confidence: string; keep: string | null }[];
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
  if (!response.ok) throw new Error(body?.error ?? "The server did not answer properly.");
  return body as T;
}

export async function get<T>(path: string): Promise<T> {
  return answer<T>(await fetch(path));
}

export async function send<T = { ok: boolean }>(path: string, body: unknown = {}): Promise<T> {
  return answer<T>(
    await fetch(path, {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-TidyDrive": "1" },
      body: JSON.stringify(body),
    }),
  );
}

export function problemText(e: unknown): string {
  return e instanceof Error ? e.message : "Something went wrong.";
}
