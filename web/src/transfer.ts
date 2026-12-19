/** Upload and zip download (group 3 T5): the pure parts, so that node can test them. The page
 *  never names a path for an upload's bytes: it asks for a Plan with the names and sizes of the
 *  files, and then sends file n of that list as request n (the server takes the name and the
 *  folder from its stored Plan). */

/** Hex of a text's UTF-8 bytes (the same as api.ts `hexOf`; no import, so node can test this). */
function hex(text: string): string {
  return Array.from(new TextEncoder().encode(text), (b) => b.toString(16).padStart(2, "0")).join("");
}

/** One file the person chose or dropped: its name, its size, and the path of folders it is in
 *  below what was dropped ("" for a file chosen on its own; "Trip/Day 1" for a file of a
 *  dropped folder "Trip"). */
export interface Chosen {
  name: string;
  size: number;
  folders: string;
}

/** The files of an upload as the Plan is asked for them, in the order they are sent. */
export function uploadList(files: Chosen[]): { name: string; size: number; rel?: string }[] {
  return files.map((f) => {
    const folders = f.folders.split("/").filter((p) => p !== "").join("/");
    return folders ? { name: hex(f.name), size: f.size, rel: hex(folders) } : { name: hex(f.name), size: f.size };
  });
}

/** The folders of a file picked with a folder picker (`webkitRelativePath` "Trip/Day 1/a.jpg"):
 *  "Trip/Day 1". */
export function foldersOf(relativePath: string): string {
  const parts = relativePath.split("/");
  return parts.slice(0, -1).join("/");
}

/** One ticked thing, as the tick list holds it. */
export interface Ticked {
  on: boolean;
  ref: { kind: "file" | "folder"; id?: number; rel?: string; batch?: string };
}

/** Said when a zip cannot be made of what is ticked. */
export const ZIP_PART = "A zip takes whole files and folders: untick the folder, or tick again what was left out inside it.";
export const ZIP_BIN = "The Safe Bin is not downloaded as a zip. Put things back first.";
export const ZIP_NONE = "Tick what to download.";

/** The things of a zip of what is ticked in `place`, or why there are none. */
export function zipRefs(place: string, list: Ticked[]): { things: { place: string; id?: string; rel?: string }[]; why: "" } | { things: null; why: string } {
  if (place === "bin" || place.startsWith("bin:")) return { things: null, why: ZIP_BIN };
  if (list.some((x) => !x.on)) return { things: null, why: ZIP_PART };
  const things: { place: string; id?: string; rel?: string }[] = [];
  for (const x of list) {
    if (place === "archive") {
      if (x.ref.id !== undefined) things.push({ place, id: `${x.ref.kind === "file" ? "f" : "d"}${x.ref.id}` });
    } else if (x.ref.rel !== undefined) things.push({ place, rel: x.ref.rel });
  }
  return things.length ? { things, why: "" } : { things: null, why: ZIP_NONE };
}

/** "Sending 3 of 12 files (1.20 MB of 40.0 MB)". */
export function sendingWords(done: number, total: number, bytes: number, all: number, size: (n: number) => string): string {
  return `Sending ${done.toLocaleString("en-IN")} of ${total.toLocaleString("en-IN")} ${total === 1 ? "file" : "files"} (${size(bytes)} of ${size(all)})`;
}

/** How long to wait before a file is sent again after "too many at once" (429): a little
 *  longer each time, at most 5 seconds. */
export function retryAfter(tries: number): number {
  return Math.min(5000, 500 * 2 ** Math.min(tries, 4));
}
