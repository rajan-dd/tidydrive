/** The file-exists question of a copy (05 section 3, T1a route shapes 1): the choices the
 *  dialog offers and the words of each name that is taken. The engine decides what happens to
 *  every name; the page only asks the question and shows the engine's `clashes`. Pure. */
import type { Clash, FilesPlan, TakenChoice } from "./api";

export const DEFAULT_TAKEN: TakenChoice = { file: "number", folder: "number" };

export const FILE_CHOICES: { value: TakenChoice["file"]; label: string }[] = [
  { value: "number", label: "Keep both: the new one arrives as name (2)" },
  { value: "leave", label: "Leave out files whose name is taken" },
];

export const FOLDER_CHOICES: { value: TakenChoice["folder"]; label: string }[] = [
  { value: "number", label: "The folder arrives as name (2)" },
  { value: "inside", label: "Put it inside the folder that is there" },
];

/** The names taken there, files and folders apart (each has its own question). */
export function splitClashes(clashes: Clash[] | undefined): { files: Clash[]; folders: Clash[] } {
  const all = clashes ?? [];
  return { files: all.filter((c) => !c.folder), folders: all.filter((c) => c.folder) };
}

/** What happens to one name that is taken, in the engine's own result. */
export function clashWords(c: Clash): string {
  if (c.folder) return c.inside ? `'${c.name}' is a folder there: it goes inside it.` : c.as === null ? `'${c.name}' is a folder there: left out.` : `'${c.name}' is a folder there: it arrives as '${c.as}'.`;
  return c.as === null ? `'${c.name}' is taken there: left out.` : `'${c.name}' is taken there: it arrives as '${c.as}'.`;
}

/** Whether the dialog has a question to ask: some name is taken. */
export function asksTaken(plan: Pick<FilesPlan, "clashes"> | null): boolean {
  return !!plan && (plan.clashes?.length ?? 0) > 0;
}

/** The choice the Plan was made with, when the answer says so, else what was asked. */
export function chosenTaken(plan: Pick<FilesPlan, "taken"> | null, asked: TakenChoice): TakenChoice {
  return plan?.taken ?? asked;
}

/** "Free space there: 987 MB" / "…not enough": the figures are the engine's. */
export function spaceWords(plan: Pick<FilesPlan, "free" | "enough">, fmt: (n: number) => string): string {
  if (plan.free === undefined) return "";
  return plan.enough === false ? `Free space there: ${fmt(plan.free)}. That is not enough for this copy.` : `Free space there: ${fmt(plan.free)}.`;
}
