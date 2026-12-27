/** The words and the lists of the file jobs (T1a route shapes, 3 and 4): what a job card says,
 *  how far it is, and the CSV of a result list, built here from the job's lists. Pure, so that
 *  node can test it. */
import type { FileJob, JobLists } from "./api";

/** "3 items": a count with its noun (the same words as words.ts; no import, so node can test this file). */
function plural(n: number, one: string, many: string): string {
  return `${n.toLocaleString("en-IN")} ${n === 1 ? one : many}`;
}
function size(bytes: number): string {
  const units = ["bytes", "KB", "MB", "GB", "TB"];
  let n = bytes;
  let i = 0;
  while (n >= 1000 && i < units.length - 1) {
    n /= 1000;
    i += 1;
  }
  return `${n.toFixed(i === 0 || n >= 100 ? 0 : n >= 10 ? 1 : 2)} ${units[i]}`;
}

/** Waiting, running, stopping or receiving (an upload): the job is not over. */
export function isLive(j: Pick<FileJob, "state">): boolean {
  return j.state === "waiting" || j.state === "running" || j.state === "stopping" || j.state === "receiving";
}

export const STATE_WORDS: Record<FileJob["state"], string> = {
  waiting: "Waiting",
  running: "Running",
  stopping: "Stopping",
  receiving: "Receiving files",
  done: "Done",
  failed: "Stopped with a problem",
  stopped: "Stopped",
};

/** The word on a job's chip, and how it looks: never a plain "Done" while a file of it may not be
 *  saved on the disk. */
export function chipOf(j: Pick<FileJob, "state" | "unsaved">): { text: string; look: string } {
  if (j.state === "done" && j.unsaved) return { text: `Done, but ${plural(j.unsaved, "file", "files")} may not be saved`, look: "extra" };
  return { text: STATE_WORDS[j.state], look: j.state === "done" ? "keep" : j.state === "failed" ? "extra" : "" };
}

export const STEP_WORDS: Record<string, string> = {
  count: "Counting what there is",
  snapshot: "Making a restore point",
  copy: "Copying, and checking each copy",
  check: "Checking every copy again",
  // A delete job (T1b-1): the clean-up run, thing by thing.
  bin: "Moving each thing to the Safe Bin",
  index: "Telling the index about the new files",
  end: "Finishing",
};

/** "Copy 12 files to Photos > 2024", "Move 201 files to the Safe Bin": what the job is. */
export function titleOf(j: Pick<FileJob, "action" | "from" | "to" | "files" | "undoOf" | "folders">): string {
  const verb = j.action === "copy" ? "Copy" : j.action === "upload" ? "Upload" : j.action === "move" || j.action === "delete" ? "Move" : j.action;
  const what = j.from.length === 1 ? `'${j.from[0]!.split(" > ").at(-1)}'` : j.files > 0 && !(j.action === "delete" && j.folders) ? plural(j.files, "file", "files") : plural(j.from.length, "thing", "things");
  // An Undo that runs as a job (UI review of group 2, SHOULD 5).
  if (j.undoOf != null && j.action === "move") return `Undo: move ${what} back to ${j.to}`;
  return `${verb} ${what} to ${j.action === "delete" ? "the Safe Bin" : j.to}`;
}

/** The bar's words for the job going on: what it does, and how far it is. */
export function liveWords(j: FileJob): string {
  if (j.state === "waiting") return progressWords(j);
  const doing = j.action === "delete" ? "Moving to the Safe Bin" : j.action === "move" ? "Moving" : j.action === "upload" ? "Receiving files" : "Copying";
  return `${doing} · ${progressWords(j)}`;
}

/** What Stop does to this job, for its button's title. */
export function stopTitle(j: Pick<FileJob, "action">): string {
  if (j.action === "delete") return "Stop after the thing it is on. What went stays in the Safe Bin, and Put back brings it back.";
  if (j.action === "move") return "Stop after the thing it is on. What moved stays moved, and Undo moves it back.";
  return "Stop after the file it is on. What was copied stays, and Undo takes it back.";
}

/** Whether the job keeps lists of what it copied and left out (a copy does; a delete's History
 *  line and the Safe Bin say what went, and a move's History line what moved). */
export function hasLists(j: Pick<FileJob, "action">): boolean {
  return j.action === "copy";
}

/** How far it is, 0 to 100; null while the count step has not given the exact numbers. */
export function percent(j: Pick<FileJob, "files" | "bytes" | "doneFiles" | "doneBytes" | "step">): number | null {
  if (j.step === "count" || (j.files === 0 && j.bytes === 0)) return null;
  const share = j.bytes > 0 ? j.doneBytes / j.bytes : j.doneFiles / j.files;
  return Math.max(0, Math.min(100, Math.round(share * 100)));
}

/** "120 of 400 files · 1.2 of 3.4 GB"; "Waiting for the scan"; "Counting…". */
export function progressWords(j: FileJob): string {
  if (j.state === "waiting") return j.waitingFor ? `Waiting for ${j.waitingFor}` : "Waiting";
  if (j.step === "count" || (j.files === 0 && j.bytes === 0 && isLive(j))) return "Counting what there is…";
  const [d, t] = [size(j.doneBytes), size(j.bytes)];
  return `${j.doneFiles.toLocaleString("en-GB")} of ${plural(j.files, "file", "files")} · ${d} of ${t}`;
}

/** The one sentence of a job that ended or is going on, for the card and the status line. */
export function sentenceOf(j: FileJob): string {
  const unit = j.action === "copy" ? "file" : "thing";
  if (isLive(j) && j.state === "stopping") return `Stopping after this ${unit}…`;
  // A job waiting for its drive says what it waits for and how to end it (T8, BT.1 2).
  if (isLive(j) && j.state === "waiting" && j.message) return j.message;
  // The bar says "Counting what there is…" and "Waiting…" already: said once (SHOULD 8).
  if (isLive(j) && (j.step === "count" || j.state === "waiting")) return "";
  // A move job's step "copy" is its renames, one thing at a time (T1b-2).
  if (isLive(j) && j.action === "move" && j.step === "copy") return "Moving each thing, one at a time";
  if (isLive(j)) return STEP_WORDS[j.step] ?? STATE_WORDS[j.state];
  return j.message || STATE_WORDS[j.state];
}

// ---- CSV ----

/** One CSV cell. A file name is hostile text: a cell that a spreadsheet would read as a formula
 *  (= + - @, tab, return at the start) gets a quote mark first, so it opens as text. */
export function csvCell(value: string | number): string {
  let t = String(value);
  if (/^[=+\-@\t\r]/.test(t)) t = `'${t}`;
  return /[",\r\n]/.test(t) ? `"${t.replaceAll('"', '""')}"` : t;
}

export function csvOf(head: string[], rows: (string | number)[][]): string {
  return [head, ...rows].map((r) => r.map(csvCell).join(",")).join("\r\n") + "\r\n";
}

export const COPIED_HEAD = ["From", "To", "Size in bytes", "Hash (BLAKE3)"];
export const SKIPPED_HEAD = ["From", "To", "Size in bytes", "Result", "Why"];

/** "List of copied files". */
export function copiedCsv(lists: JobLists): string {
  return csvOf(COPIED_HEAD, lists.copied.map((c) => [c.from, c.to, c.size, c.hash]));
}

/** "List of files left out": left out by your choice, or already there with the same content. */
export function skippedCsv(lists: JobLists): string {
  return csvOf(SKIPPED_HEAD, lists.skipped.map((c) => [c.from, c.to, c.size, c.result === "there" ? "already there" : c.result === "unsaved" ? "may not be saved" : "left out", c.why]));
}

/** The file name of a downloaded list: "copied-job-41.csv". */
export function csvName(kind: "copied" | "left-out", id: number): string {
  return `${kind}-job-${id}.csv`;
}

// ---- Paging of the lists (T1a route shapes, 3) ----

/** The most the server gives in one page; the page asks for it when it reads everything for a CSV. */
export const BIG_PAGE = 5000;

/** Where the next page starts, or null when both lists are read to their end. The two lists
 *  are paged together by the same offset, each on its own count. */
export function nextOffset(page: Pick<JobLists, "offset" | "limit" | "total">): number | null {
  const next = page.offset + page.limit;
  return next < Math.max(page.total.copied, page.total.skipped) ? next : null;
}

/** Pages joined into one list; the page keeps the first page's figures. */
export function joinPages(pages: JobLists[]): JobLists {
  const first = pages[0]!;
  return {
    copied: pages.flatMap((p) => p.copied),
    skipped: pages.flatMap((p) => p.skipped),
    offset: 0,
    limit: first.limit,
    total: first.total,
  };
}

/** Older jobs joined to the ones shown: the first page is replaced as it is read again, and
 *  the older ones already read stay (job ids grow with time; the list is newest first). */
export function mergeJobs<J extends { id: number }>(shown: J[], first: J[]): J[] {
  const last = first.at(-1)?.id;
  return last === undefined ? first : [...first, ...shown.filter((j) => j.id < last)];
}

// ---- The group 2 round (UI review of group 2, SHOULD 3, 5 and 8) ----

/** The words on a running job's Stop button. */
export function stopLabel(j: Pick<FileJob, "action">): string {
  return j.action === "copy" ? "Stop after this file" : "Stop after this thing";
}

/** The files left out or there already. One that may not be saved was copied, and the job's own
 *  sentence says so. */
export function leftOut(j: Pick<FileJob, "skipped" | "unsaved">): number {
  return Math.max(0, j.skipped - (j.unsaved ?? 0));
}

/** What the dialog says under a job that ended: how many stayed or were left out, and whether
 *  the Jobs page has lists of it. */
export function stayedWords(n: number): string {
  return `${plural(n, "thing", "things")} stayed where ${n === 1 ? "it was" : "they were"}`;
}

export function endLine(j: Pick<FileJob, "action" | "skipped" | "unsaved">): { text: string; lists: boolean } {
  const left = leftOut(j);
  if (hasLists(j)) return { text: left ? `${left.toLocaleString("en-GB")} left out or already there. ` : "", lists: true };
  if (!j.skipped) return { text: "", lists: false };
  return { text: `${stayedWords(j.skipped)}.`, lists: false };
}

/** Whether the original's Undo may be pressed now: the server says it can, and no Undo job of
 *  it waits or runs (the server's cheap answer for a big move does not look at jobs; UI
 *  review of round 2, SHOULD 3; planning BH). */
export function canUndoNow(j: Pick<FileJob, "seq" | "canUndo">, jobs: Pick<FileJob, "state" | "undoOf">[]): boolean {
  if (!j.canUndo) return false;
  return !(j.seq !== null && jobs.some((o) => o.undoOf === j.seq && isLive(o)));
}

/** The reason under a job's greyed Undo, while another job undoes it. */
export function undoWhyOf(j: Pick<FileJob, "seq" | "undoWhy">, jobs: Pick<FileJob, "state" | "undoOf">[]): string {
  if (j.seq !== null && jobs.some((o) => o.undoOf === j.seq && isLive(o))) return "Being undone: see the job above.";
  return j.undoWhy;
}

/** The status line names an Undo job (`job`): once that job is listed as ended, the line is
 *  stale and goes (UI review of round 2, NIT 9; group 3 T7). */
export function saidIsStale(job: number | null, jobs: Pick<FileJob, "id" | "state">[]): boolean {
  if (job === null) return false;
  const j = jobs.find((o) => o.id === job);
  return !!j && !isLive(j);
}
