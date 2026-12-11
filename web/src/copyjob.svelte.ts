/** A copy or a merge that is going on: the dialog shows it, and so does the status line of the
 *  page after the dialog is closed. One job at a time, as the server allows. */
import { get, type CopyJob } from "./api";

export const copying = $state<{ job: CopyJob | null }>({ job: null });

let timer: ReturnType<typeof setTimeout> | null = null;
let following = 0;
const ends: ((job: CopyJob) => void)[] = [];

export function ended(job: CopyJob): boolean {
  return job.state === "done" || job.state === "failed";
}

/** Follows job `id` once a second until it ends; `then` hears the end once. */
export function follow(id: number, then?: (job: CopyJob) => void): void {
  if (then) ends.push(then);
  if (following === id && timer) return;
  following = id;
  if (timer) clearTimeout(timer);
  const look = async () => {
    timer = null;
    try {
      const j = await get<CopyJob>(`/api/copy/jobs/${id}`, true);
      if (following !== id) return;
      copying.job = j;
      if (ended(j)) {
        window.dispatchEvent(new CustomEvent("td:changed"));
        for (const f of ends.splice(0)) f(j);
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
    const all = await get<CopyJob[]>("/api/copy/jobs", true);
    const live = all.find((j) => j.state === "waiting" || j.state === "running");
    if (live) follow(live.id, then);
  } catch {
    // Not allowed or not there: nothing to show.
  }
}

export function forget(): void {
  copying.job = null;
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
    if (job.newName) s.push("rename");
  }
  return s;
}
