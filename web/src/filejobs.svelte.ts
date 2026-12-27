/** The file jobs the pages show (T1a route shapes, 3 and 4): the list the Jobs page draws, and
 *  the one job that is going on, which the dialog, the bar and the Jobs page all show. One
 *  poller, as copyjob.svelte.ts has for the old copies: once a second while a job is not over,
 *  never faster. */
import { get, notThere, send, problemText, type FileJob } from "./api";
import { isLive, mergeJobs } from "./jobwords";

export const fjobs = $state<{ live: FileJob | null; list: FileJob[]; problem: string; end: boolean }>({ live: null, list: [], problem: "", end: false });

let timer: ReturnType<typeof setTimeout> | null = null;
let following = 0;
/** Who waits for the end of which job. */
const ends = new Map<number, ((job: FileJob) => void)[]>();
const waiting = new Set<number>();

function tell(job: FileJob): void {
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
      const j = await get<FileJob>(`/api/files/jobs/${id}`, true);
      if (!isLive(j)) {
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

/** The last 20 started jobs, newest first. */
export async function loadJobs(): Promise<void> {
  try {
    const a = await get<{ jobs: FileJob[] }>("/api/files/jobs", true);
    // The newest page is read again; the older pages already read stay.
    fjobs.list = mergeJobs(fjobs.list, a.jobs);
    if (a.jobs.length < 20) fjobs.end = true;
    fjobs.problem = "";
    const live = a.jobs.find(isLive);
    if (live && (!fjobs.live || fjobs.live.id === live.id || !isLive(fjobs.live))) follow(live.id);
  } catch (e) {
    fjobs.problem = problemText(e);
  }
}

/** The next 20 older jobs; an empty answer is the end of the list. */
export async function older(): Promise<void> {
  const last = fjobs.list.at(-1);
  if (!last) return;
  try {
    const a = await get<{ jobs: FileJob[] }>(`/api/files/jobs?before=${last.id}`, true);
    fjobs.list = [...fjobs.list, ...a.jobs.filter((j) => !fjobs.list.some((x) => x.id === j.id))];
    if (a.jobs.length === 0) fjobs.end = true;
  } catch (e) {
    fjobs.problem = problemText(e);
  }
}

/** Follows job `id` once a second until it is over; `then` hears the end once. */
export function follow(id: number, then?: (job: FileJob) => void): void {
  if (then) ends.set(id, [...(ends.get(id) ?? []), then]);
  if (following === id && timer) return;
  const left = following;
  following = id;
  if (left !== id && ends.has(left)) void awaitEnd(left);
  if (timer) clearTimeout(timer);
  const look = async () => {
    timer = null;
    try {
      const j = await get<FileJob>(`/api/files/jobs/${id}`, true);
      if (following !== id) return;
      fjobs.live = j;
      const at = fjobs.list.findIndex((x) => x.id === id);
      if (at >= 0) fjobs.list[at] = j;
      if (!isLive(j)) {
        window.dispatchEvent(new CustomEvent("td:changed"));
        void loadJobs();
        tell(j);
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
export async function pickUp(then?: (job: FileJob) => void): Promise<void> {
  if (fjobs.live && isLive(fjobs.live)) return;
  try {
    const a = await get<{ jobs: FileJob[] }>("/api/files/jobs", true);
    const live = a.jobs.find(isLive);
    if (live) follow(live.id, then);
  } catch {
    // Not allowed or not there: nothing to show.
  }
}

/** Stop: a waiting job stops at once, a running one after the file it is on. */
export async function stop(id: number): Promise<string> {
  try {
    await send<{ ok: boolean; state: string }>("/api/files/jobs/stop", { id });
    follow(id);
    return "";
  } catch (e) {
    return problemText(e);
  }
}

export function forget(): void {
  fjobs.live = null;
}
