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
