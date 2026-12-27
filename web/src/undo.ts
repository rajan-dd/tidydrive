/** Ctrl+Z (05 section 1, planning ruling on T4): it acts at once ONLY on the last action this
 *  person made from this page in this visit (the one the bar shows: Undo, or Put back after a
 *  delete). Pressed again, or after a reload, it never walks History silently: it asks, naming
 *  the next line that can be undone. Only the person's own lines, nothing older than a day;
 *  there is no redo, and the confirm says where a made thing goes. Pure. */
import type { HistoryLine } from "./api";

export type UndoStep = "undo" | "put-back" | "confirm" | "nothing";

/** What Ctrl+Z does now: `last` is the last action's History line and Safe Bin batch; `may`:
 *  the person has the file actions (may.ts: the owner and family, for their own lines). */
export function undoStep(last: { seq: number | null; batch?: string | null } | null, may: boolean): UndoStep {
  if (!may) return "nothing";
  if (last?.seq != null) return "undo";
  if (last?.batch) return "put-back";
  return "confirm";
}

/** Older than this, a line is for History's own Undo, not for the key. */
export const ONE_DAY = 24 * 60 * 60;

/** The next line (History is newest first) that this person made, that can still be undone
 *  and is not older than a day. */
export function nextUndoable(lines: HistoryLine[], who: string, now: number): HistoryLine | null {
  return lines.find((l) => l.who === who && l.undo?.can === true && now - l.at <= ONE_DAY) ?? null;
}

/** "5:12 PM", in the zone asked (the person's own when none). */
export function clockWords(at: number, zone?: string): string {
  return new Date(at * 1000).toLocaleTimeString("en-US", { hour: "numeric", minute: "2-digit", timeZone: zone });
}

/** The question: "Undo: moved 3 files to Photos, 5:12 PM?". */
export function confirmWords(line: Pick<HistoryLine, "text" | "at">, zone?: string): string {
  return `Undo: ${line.text.replace(/[.\s]+$/, "")}, ${clockWords(line.at, zone)}?`;
}

/** What the confirm says besides: no redo, and where a made thing goes. */
export function noRedoWords(line: Pick<HistoryLine, "kind">): string {
  const made = line.kind === "made" || line.kind === "copied_to" || line.kind === "uploaded";
  return made
    ? "There is no redo. What this made goes to the Safe Bin, where Put back can bring it back."
    : "There is no redo. Undo puts things back as they were before.";
}

/** The job an Undo answers with, to follow in the bar (a big move's Undo runs as a job, T1b-2;
 *  planning AT 1); null when the Undo was done at once. */
export function undoJob(out: { job?: number | null }): number | null {
  return typeof out.job === "number" ? out.job : null;
}

export const NOTHING_TO_UNDO = "Nothing of yours from the last day can be undone here. Older lines are in History, each with its own Undo. Things you deleted are in the Safe Bin: Put back brings them back.";
