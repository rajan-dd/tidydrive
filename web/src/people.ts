// What the People page sends when a person is saved.

export interface PersonForm {
  id: number | null;
  name: string;
  role: "family" | "viewer";
  folders: string[];
  /** A viewer sees everything: ticked by the owner, never taken from an empty list. */
  everything: boolean;
}

/** The form as it is sent: with no folder added, one chosen in the open tree counts as added. With
 *  a folder in the list a person never sees everything. */
export function toSave(form: PersonForm, picked: string): PersonForm {
  const all = form.role === "viewer" && form.everything;
  const folders = all ? [] : picked && !form.folders.length ? [picked] : form.folders;
  return { ...form, folders, everything: all };
}

/** Whether a folder chosen in the open tree is not added beside the others: the owner may only have
 *  looked at it, so they say which it is before anything is given. */
export function notAdded(form: PersonForm, picked: string): boolean {
  const all = form.role === "viewer" && form.everything;
  return !all && !!picked && form.folders.length > 0 && !form.folders.includes(picked);
}

/** Why it cannot be saved yet, in words; "" when it can. */
export function notYet(form: PersonForm): string {
  if (form.folders.length || form.everything) return "";
  return form.role === "family"
    ? "Choose at least one folder of their own."
    : "Choose at least one folder, or tick that they may see everything.";
}
