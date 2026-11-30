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

export interface Finding {
  id: number;
  kind: "file" | "folder";
  members: number;
  size: number;
  files: number;
  reclaimable: number;
  reason: string;
  /** "protected": every copy is. "leave": nothing can go because of leave-alone rules. */
  guard: "" | "protected" | "leave";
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
  role: "keep" | "extra" | "link" | "in_extra" | "in_kept" | "protected" | "leave";
  hash?: string | null;
  inode?: number;
}

export interface Home {
  space: number;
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
