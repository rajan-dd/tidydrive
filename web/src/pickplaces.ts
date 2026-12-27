/** The places the folder picker of Copy and Move offers beside the Archive (05 section 4): each
 *  drive whose changes are allowed, as a top node. Only for who may change drives (the owner).
 *  A drive that can only be read is never offered. No Svelte in here, so node can test it. */
import type { FileRef, Me, PlaceInfo } from "./api";

/** The place what is acted on is in. */
export function fromPlace(want: { things?: FileRef[]; pick?: { base: FileRef } }): string {
  return want.things?.[0]?.place ?? want.pick?.base.place ?? "archive";
}

/** The drives the picker offers for things in `from`: from the Archive every drive that may be
 *  changed; from a drive that drive only (between two drives the route says no). */
export function pickDrives(me: Pick<Me, "owner">, from: string, places: readonly PlaceInfo[]): PlaceInfo[] {
  if (!me.owner) return [];
  if (from !== "archive" && !from.startsWith("drive:")) return [];
  return places.filter((p) => p.kind === "drive" && p.open && p.writable && (from === "archive" || p.id === from));
}

/** Whether Copy in the Folders page asks for the folder first: on a drive that may be changed
 *  there is a choice (inside it, or the Archive); else it goes straight to Copy to Archive. */
export function copyAsksFirst(me: Pick<Me, "owner">, from: string | null, places: readonly PlaceInfo[]): boolean {
  return !!from && from.startsWith("drive:") && pickDrives(me, from, places).length > 0;
}

/** The first words under the picker's title. */
export function pickerLead(owner: boolean, drives: readonly PlaceInfo[]): string {
  if (!owner) return "One of your own folders.";
  if (!drives.length) return "Any folder of the Archive.";
  return drives.length === 1 ? `Any folder of the Archive or of ${drives[0]!.name}.` : "Any folder of the Archive or of a drive below.";
}

/** A picker's drive that is not offered any more (pulled out, or changes switched off). */
export function driveGone(place: string, drives: readonly PlaceInfo[], loaded: boolean): boolean {
  return loaded && place !== "archive" && !drives.some((d) => d.id === place);
}

export const DRIVE_GONE = "That drive cannot be chosen now, so the Archive is shown.";

/** Where the picker of Copy and Move opens: on the folder already chosen (`to`), else where the
 *  things are. `start` is the Archive folder, `onDrive` the drive. */
export function pickerStart(to: FileRef | undefined, from: string, start: number): { start: number; onDrive: string | undefined } {
  const chosen = to?.place === "archive" && to.id && /^d\d+$/.test(to.id) ? Number(to.id.slice(1)) : start;
  const place = to ? to.place : from;
  return { start: chosen, onDrive: place.startsWith("drive:") ? place : undefined };
}
