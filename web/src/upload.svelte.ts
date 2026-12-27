/** Upload (group 3 T5): what is asked now, for the one dialog (UploadDialog.svelte), the files
 *  from a drop (folders too), and the sending of one file per request. The page never names a
 *  path for the bytes: file n of the Plan's list is sent as request n, and the server takes its
 *  name and folder from the stored Plan. */
import type { FileRef } from "./api";
import { foldersOf, retryAfter, type Chosen } from "./transfer";

/** A file of the upload, with the browser's own File to send. */
export interface Picked extends Chosen {
  file: File;
}

export interface UploadWant {
  /** The Archive folder the files go into. */
  to: FileRef;
  /** Its words ("Archive > Photos"); "" when the page does not know them. */
  toWords: string;
  /** Files dropped on the page: the dialog opens with them. */
  files?: Picked[];
  /** After it ended: the page reads what changed. */
  after?: () => void;
}

class Uploads {
  want = $state<UploadWant | null>(null);

  ask(want: UploadWant) {
    this.want = want;
  }

  /** Files dropped on the page: they are read first, which takes a while for a big folder. They
   *  go where `want` says, the folder shown at the drop, also when another is opened meanwhile. */
  async drop(want: Omit<UploadWant, "files">, data: DataTransfer) {
    this.ask({ ...want, files: await fromDrop(data) });
  }
}

export const uploads = new Uploads();

/** The files of a file input: one by one, or a folder with what is inside it. */
export function fromInput(list: FileList | null): Picked[] {
  return Array.from(list ?? [], (file) => ({ name: file.name, size: file.size, folders: foldersOf(file.webkitRelativePath || file.name), file }));
}

/** Whether a drag brings files from outside the browser (not rows of the page). */
export function bringsFiles(e: DragEvent): boolean {
  return Array.from(e.dataTransfer?.types ?? []).includes("Files");
}

/** The files of a drop, folders walked (`webkitGetAsEntry`): every file with its folders below
 *  what was dropped. A folder with nothing in it brings nothing. */
export async function fromDrop(data: DataTransfer): Promise<Picked[]> {
  const entries = Array.from(data.items)
    .filter((i) => i.kind === "file")
    .map((i) => i.webkitGetAsEntry?.() ?? null);
  if (entries.some((e) => e === null)) return fromInput(data.files);
  const out: Picked[] = [];
  const walk = async (entry: FileSystemEntry, folders: string): Promise<void> => {
    if (entry.isFile) {
      const file = await new Promise<File>((ok, no) => (entry as FileSystemFileEntry).file(ok, no));
      out.push({ name: file.name, size: file.size, folders, file });
      return;
    }
    const reader = (entry as FileSystemDirectoryEntry).createReader();
    const inside = folders ? `${folders}/${entry.name}` : entry.name;
    // readEntries gives a part at a time, until an empty part.
    for (;;) {
      const part = await new Promise<FileSystemEntry[]>((ok, no) => reader.readEntries(ok, no));
      if (part.length === 0) break;
      for (const e of part) await walk(e, inside);
    }
  };
  for (const e of entries) await walk(e!, "");
  return out;
}

/** How one file's sending ended: its new name, or the server's words. */
export type Sent = { ok: true; ended: boolean } | { ok: false; why: string; status: number };

/** One request with a file as its body. XMLHttpRequest, because `fetch` cannot say how much of
 *  the body has gone out. Status 0: no answer (the network, or Stop). */
function post(url: string, body: File, cut: AbortSignal, out: (bytes: number) => void): Promise<{ status: number; text: string }> {
  if (cut.aborted) return Promise.resolve({ status: 0, text: "" });
  return new Promise((done) => {
    const x = new XMLHttpRequest();
    const stopIt = () => x.abort();
    const end = (status: number, text: string) => {
      cut.removeEventListener("abort", stopIt);
      done({ status, text });
    };
    x.open("POST", url);
    x.setRequestHeader("X-TidyDrive", "1");
    x.setRequestHeader("Content-Type", "application/octet-stream");
    x.upload.onprogress = (e) => out(e.loaded);
    x.onload = () => end(x.status, x.responseText);
    x.onerror = x.onabort = () => end(0, "");
    cut.addEventListener("abort", stopIt);
    x.send(body);
  });
}

/** Sends file `n` of job `job`, again after a short wait while the server has too many streams
 *  open (429); `shown` is told how many bytes of it have gone out (as far as the browser says),
 *  from 0 at each try. */
export async function sendOne(job: number, n: number, p: Picked, cut: AbortSignal, shown: (bytes: number) => void = () => {}): Promise<Sent> {
  const mtime = p.file.lastModified ? `&mtime=${p.file.lastModified}` : "";
  for (let tries = 0; ; tries++) {
    shown(0);
    const r = await post(`/api/files/upload?job=${job}&n=${n}&size=${p.size}${mtime}`, p.file, cut, (bytes) => shown(Math.min(bytes, p.size)));
    if (r.status === 0) return { ok: false, status: 0, why: cut.aborted ? "Stopped." : "The server did not answer while the file was sent." };
    if (r.status === 429 && !cut.aborted) {
      await new Promise((ok) => setTimeout(ok, retryAfter(tries)));
      continue;
    }
    if (r.status === 401) {
      location.replace("/login");
      return { ok: false, status: 401, why: "Please log in." };
    }
    let body: { error?: string; ended?: boolean } | null = null;
    try {
      body = JSON.parse(r.text);
    } catch {
      // Not the server's own answer.
    }
    if (r.status < 200 || r.status > 299) return { ok: false, status: r.status, why: body?.error ?? "The server did not answer properly." };
    return { ok: true, ended: !!body?.ended };
  }
}
