/** Who may use a row of the help ("Keys and mouse"), and which part a screen opens on. Only
 *  type imports, so that node can test it. */

import type { Me } from "./api";
import type { Part, Who } from "./keytable";

/** The screens a family member or a viewer cannot open: all of their rows are the owner's. */
export const OWNER_PARTS: readonly Part[] = ["panels", "plan", "more"];

/** Why a person may not use a row, in the words the help shows next to it; "" when they may. */
export function why(me: Pick<Me, "owner" | "role" | "everything"> | null, part: Part, who: Who | undefined): string {
  if (!me || me.owner) return "";
  if (OWNER_PARTS.includes(part) || who === "owner") return "owner only";
  if (who === "whole") return me.everything ? "" : "owner only";
  if ((who === "changes" || who === "own") && me.role === "viewer") return "owner and family only";
  if (who === "own") return "your own folders only";
  return "";
}

/** Which part of the help a screen opens on, from the address after "#/"; a dialog's own. */
export function partOf(page: string, dialog = false): Part {
  if (dialog) return "dialogs";
  if (page === "" || page === "folders") return "folders";
  if (page === "panels" || page === "by-folder") return "panels";
  if (page === "plan" || page === "safebin" || page === "drives" || page === "history") return page;
  return "more";
}
