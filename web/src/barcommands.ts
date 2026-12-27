/** The action bar's buttons that live in the bar alone, for the Ctrl+K palettes of Folders and
 *  Two panels (05 section 1: every action is in the palette). The palette presses the bar's own
 *  button, so what happens and what is said are the bar's. No Svelte, so node tests it. */

import type { Ticked } from "./mergeset";

export interface BarCommand {
  name: string;
  /** The words on the bar's button. */
  press: string;
}

/** The ones the bar shows now: by the person's role, the place of the ticks and the ticks. */
export function barCommands(role: string, place: string, ticks: Ticked[]): BarCommand[] {
  const out: BarCommand[] = [];
  if (!ticks.length || place === "bin") return out;
  const outside = place.startsWith("drive:") || place.startsWith("share:");
  if (!(outside && role === "viewer")) out.push({ name: "Download what is ticked as one zip file", press: "Download zip" });
  if (place === "archive" && role !== "viewer" && ticks.filter((t) => t.on && t.ref.kind === "folder" && t.ref.id !== undefined).length >= 2) out.push({ name: "Merge folders: the ticked folders into one", press: "Merge folders…" });
  return out;
}

export function pressBar(words: string): void {
  [...document.querySelectorAll<HTMLButtonElement>(".action-bar button")].find((b) => b.textContent?.trim() === words)?.click();
}
