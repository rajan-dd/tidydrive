/** The words of a copy from a drive into the Archive (planning, handover 16 part A): the
 *  direction is plain, from the drive into a folder, and the folder is named only when the
 *  reader may see it. The server sends "outside your folders" in its place otherwise (12
 *  section I, `drive_copy::shown_copy`); then the words say "into the Archive". */

/** What the server sends for a folder its reader may not see (`access::OUTSIDE`). */
export const OUTSIDE = "outside your folders";

function into(target: string): string {
  return !target || target === OUTSIDE ? "the Archive" : target.split("/").join(" > ");
}

/** "Copying from Cam into Drives > Cam > 2026-12-12". */
export function copyingInto(label: string, target: string): string {
  return `Copying from ${label} into ${into(target)}`;
}

/** "Copying 12 files from Cam into Drives > Cam > 2026-12-12." */
export function copyingFiles(files: number, label: string, target: string): string {
  return `Copying ${files.toLocaleString("en-US")} ${files === 1 ? "file" : "files"} from ${label} into ${into(target)}.`;
}

/** After the words of a copy that was started, when the folder named in the Plan was taken by
 *  then (two drives of one name) and the server gave the copy the next free one. */
export function otherFolderWords(otherFolder: boolean | undefined): string {
  return otherFolder ? " The folder named in the Plan was taken by then, so this copy gets a new folder of its own." : "";
}

/** The Copy dialog's words when the person may copy into no Main folder (planning BD; the
 *  roll-up's offer and /api/copy/mains give one answer). */
export function noMainWords(owner: string, isOwner: boolean): string {
  if (isOwner) return "There is no Main folder yet. Choose one in Folders first: press Decide beside the folder that holds what you keep.";
  return `There is no Main folder you can copy into. Ask ${owner}.`;
}

/** What the job card needs of a merge's rename step: shown when the merge renames or a rename
 *  was skipped, and said as skipped then (UI review of round 2, MUST 2; planning BH). */
export function renameStep(job: { kind: string; newName: string | null; renameSkipped?: boolean; renameSkippedTo?: string | null }): {
  show: boolean;
  label: string;
  skipped: boolean;
} {
  const skipped = job.kind === "merge" && !!job.renameSkipped && !!job.renameSkippedTo;
  if (skipped) return { show: true, label: `Rename to ${job.renameSkippedTo}: skipped`, skipped: true };
  if (job.kind === "merge" && job.newName) return { show: true, label: `Rename to ${job.newName}`, skipped: false };
  return { show: false, label: "", skipped: false };
}

/** The tone of a job's end note: green only for a job that did all it said; a merge whose
 *  rename was skipped is a warning, a job that stopped or failed is bad. */
export function endTone(job: { kind: string; state: string; renameSkipped?: boolean }): "ok" | "warn" | "bad" | "none" {
  if (job.state === "done") return job.kind === "merge" && job.renameSkipped ? "warn" : "ok";
  if (job.state === "failed" || job.state === "skipped" || job.state === "stopped") return "bad";
  return "none";
}

/** What a job card needs to know of a job, for its heading, status and steps. */
interface JobLike {
  kind: string;
  state: string;
  step: string;
  sourceName: string;
  targetName: string;
  newName: string | null;
  started: number | null;
  doneFiles: number;
}

/** A job "stopped" when TidyDrive took it up again had begun; one taken out of the queue had
 *  not (UI review of 848f94d, SHOULD; group 3 T7). */
function begun(job: JobLike): boolean {
  return job.started !== null || job.doneFiles > 0;
}

/** The waiting form: a job that has not begun, and will not now. */
function waitingForm(job: JobLike): boolean {
  return job.state === "queued" || job.state === "skipped" || (job.state === "stopped" && !begun(job));
}

/** "Merge b into a" before it begins, "Merging" while it runs or after it stopped, "Merged"
 *  once done (UI review of round 2, NIT 9; group 3 T7). The same for a copy. */
export function jobHeading(job: JobLike): string {
  const form = waitingForm(job) ? 0 : job.state === "done" ? 2 : 1;
  if (job.kind === "merge") return `${["Merge", "Merging", "Merged"][form]} ${job.sourceName} into ${job.newName ?? job.targetName}`;
  // A set of merges (group 3 T6): the record of one press; its merges have their own cards.
  if (job.kind === "merge_many") return `Merge ${job.sourceName} into ${job.newName ?? job.targetName}`;
  return `${["Copy", "Copying", "Copied"][form]} into ${job.targetName}`;
}

/** The words beside the heading. */
export function jobStatus(job: JobLike): string {
  if (job.state === "done") return "done";
  if (job.state === "failed") return "stopped";
  if (job.state === "skipped") return "skipped";
  if (job.state === "stopped") return begun(job) ? "stopped" : "taken out of the queue";
  if (job.state === "queued") return "waits its turn";
  return "you may close this; it goes on";
}

/** The step the card is at: all ticked once done, none for the waiting form, else the job's
 *  own step (the ones before it are done). */
export function stepAt(job: JobLike, steps: string[]): number {
  if (job.state === "done") return steps.length;
  if (waitingForm(job)) return -1;
  return steps.indexOf(job.step);
}

/** A Plan card's count while there is none: "Counting…" only while it is asked; "…" once the
 *  Plan was refused (UI review of round 2, NIT 7; group 3 T7). */
export function countingWords(problem: string): string {
  return problem ? "…" : "Counting…";
}
