/** A copy or a merge that is going on: the dialog shows it, and so does the status line of the
 *  page after the dialog is closed. One job at a time goes, as the server allows; the others
 *  wait their turn in the queue, which is followed here too. */
import { get, notThere, send, type CopyJob } from "./api";
import { count } from "./words";
import { renameStep } from "./copywords";

export const copying = $state<{ job: CopyJob | null; line: CopyJob[] }>({ job: null, line: [] });

let timer: ReturnType<typeof setTimeout> | null = null;
let following = 0;
/** Who waits for the end of which job. */
const ends = new Map<number, ((job: CopyJob) => void)[]>();
const waiting = new Set<number>();

function tell(job: CopyJob): void {
  const list = ends.get(job.id) ?? [];
  ends.delete(job.id);
  for (const f of list) f(job);
}

/** A job someone waits for, no longer the one shown, is still looked at until it is over. */
async function awaitEnd(id: number): Promise<void> {
  if (waiting.has(id)) return;
  waiting.add(id);
  while (ends.has(id) && following !== id) {
    try {
      const j = await get<CopyJob>(`/api/copy/jobs/${id}`, true);
      if (ended(j)) {
        window.dispatchEvent(new CustomEvent("td:changed"));
        tell(j);
        break;
      }
    } catch (e) {
      if (notThere(e)) {
        ends.delete(id);
        break;
      }
    }
    await new Promise((r) => setTimeout(r, 1000));
  }
  waiting.delete(id);
}

export function ended(job: CopyJob): boolean {
  return job.state === "done" || job.state === "failed" || job.state === "skipped" || job.state === "stopped";
}

/** The queue, in its order: the one going on first. */
async function lookAtLine(): Promise<void> {
  try {
    copying.line = await get<CopyJob[]>("/api/copy/queue", true);
  } catch {
    copying.line = [];
  }
}

/** Stop for a copy or merge that waits its turn: nothing of it is done. */
export async function stopWaiting(id: number): Promise<string> {
  const r = await send<{ ok: boolean; text: string }>("/api/copy/stop", { id });
  await lookAtLine();
  return r.text;
}

/** A merge of a set says which set, and where in it (`jobs` of the server). */
export type SetJob = CopyJob & { inSet?: { id: number; nth: number; of: number } };

/** The bar's line while a set of merges goes on. */
export function setBarWords(job: SetJob): string {
  const s = job.inSet!;
  return `Merging folders into ${job.newName ?? job.targetName} · merge ${s.nth} of ${s.of}`;
}

/** "Stop the rest" of a set: every merge of it that still waits leaves the queue. */
export async function stopRest(set: number): Promise<string> {
  return stopWaiting(set);
}

/** Follows job `id` once a second until it ends; `then` hears the end once. */
export function follow(id: number, then?: (job: CopyJob) => void): void {
  if (then) ends.set(id, [...(ends.get(id) ?? []), then]);
  if (following === id && timer) return;
  const left = following;
  following = id;
  if (left !== id && ends.has(left)) void awaitEnd(left);
  if (timer) clearTimeout(timer);
  const look = async () => {
    timer = null;
    try {
      const j = await get<CopyJob>(`/api/copy/jobs/${id}`, true);
      if (following !== id) return;
      copying.job = j;
      await lookAtLine();
      if (ended(j)) {
        window.dispatchEvent(new CustomEvent("td:changed"));
        tell(j);
        // The next in the queue, if any, is followed from here on.
        setTimeout(() => {
          if (following === id) void pickUp();
        }, 0);
        return;
      }
    } catch {
      // The server may be busy for a moment; the next look tries again.
    }
    if (following === id) timer = setTimeout(look, 1000);
  };
  void look();
}

/** On a page that opens while a job runs (another tab, a reload): pick it up. */
export async function pickUp(then?: (job: CopyJob) => void): Promise<void> {
  if (copying.job && !ended(copying.job)) return;
  try {
    const line = await get<CopyJob[]>("/api/copy/queue", true);
    copying.line = line;
    // The one going on, else the first that waits for a shared scan, else the next in line.
    const live =
      line.find((j) => j.state === "waiting" || j.state === "running") ??
      line.find((j) => j.state === "parked") ??
      line[0];
    if (live) follow(live.id, then);
  } catch {
    // Not allowed or not there: nothing to show.
  }
}

export function forget(): void {
  copying.job = null;
}

/** The status line of a page: "Merging · Copy, and check each copy · 3 of 9". */
export function statusWords(job: CopyJob): string {
  const what = job.kind === "merge" ? "Merging" : "Copying";
  if (job.state === "queued" || job.state === "parked") return `${what} · ${lineWords(job)}`;
  const counts = job.step === "copy" ? ` · ${count(job.doneFiles)} of ${count(job.files)}` : "";
  return `${what} · ${STEP_WORDS[job.step]}${counts}`;
}

/** How a job stands in the queue, in a few words. */
export function lineWords(job: CopyJob): string {
  if (job.state === "queued") return job.place ? `Waits its turn · number ${job.place} in the queue` : "Waits its turn";
  if (job.state === "parked") return "Copies made · waits for the scan it shares with the next merge";
  if (job.state === "waiting") return "Starts next";
  return "Going on";
}

export const STEP_WORDS: Record<string, string> = {
  snapshot: "Restore point",
  copy: "Copy, and check each copy",
  check: "Check every copy again",
  scan: "Scan again",
  bin: "The other folder to the Safe Bin",
  tidy: "Tidy empty leftovers",
  rename: "Rename",
  end: "Done",
};

export function stepsOf(job: CopyJob): string[] {
  const s = ["snapshot", "copy", "check", "scan"];
  if (job.kind === "merge") {
    s.push("bin", "tidy");
    if (renameStep(job).show) s.push("rename");
  }
  return s;
}
