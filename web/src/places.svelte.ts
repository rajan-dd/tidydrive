/** The places this person may open: the Archive, each plugged-in drive and the Safe Bin. One
 *  list for the whole page, asked again after every change and every two seconds while a drive
 *  is listed (a drive can be plugged in or pulled at any time). */
import { get, type PlaceInfo, type PlacesAnswer } from "./api";
import { isOpen, lineOf } from "./drivestate";

class Places {
  list = $state<PlaceInfo[]>([]);
  away = $state(false);
  loaded = $state(false);
  private users = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;

  private async ask() {
    try {
      const a = await get<PlacesAnswer>("/api/places", true);
      this.list = a.places;
      this.away = a.away;
      this.loaded = true;
    } catch {
      // The page says when the server is away; the last list stays meanwhile.
    }
    this.next();
  }

  private next() {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    if (this.users === 0) return;
    const drives = this.list.some((p) => p.kind === "drive" || p.kind === "share");
    this.timer = setTimeout(() => void this.ask(), drives ? 2000 : 15000);
  }

  private changed = () => void this.ask();

  /** A component that shows places; the list keeps itself current while one does. */
  use(): () => void {
    this.users += 1;
    if (this.users === 1) {
      // Nobody kept the list current meanwhile: a drive may have come or gone, so no page
      // acts on the old list (a drive just plugged in would read as pulled out).
      this.loaded = false;
      window.addEventListener("td:changed", this.changed);
      void this.ask();
    }
    return () => {
      this.users -= 1;
      if (this.users === 0) {
        window.removeEventListener("td:changed", this.changed);
        if (this.timer) clearTimeout(this.timer);
        this.timer = null;
      }
    };
  }

  find(id: string): PlaceInfo | undefined {
    return this.list.find((p) => p.id === id);
  }

  /** A person's word for a place. */
  name(id: string): string {
    return this.find(id)?.name ?? (id === "archive" ? "Archive" : id === "bin" ? "Safe Bin" : id.startsWith("share:") ? "The share" : "The drive");
  }
}

export const places = new Places();

/** The words for a drive that cannot be opened now: the server's own, else its state's. */
export function stateWords(p: PlaceInfo): string {
  if (p.open) return "";
  return p.message || (isOpen(p.state) ? "" : lineOf(p.state).text);
}

/** One sentence, with the drive's name, for a drive that a screen had to leave: the helper's own
 *  reason when it gives one, else what its state says. A drive gone from the list, or in a
 *  passing state on its way out, was unplugged. */
export function leftWords(p: PlaceInfo | undefined, name: string): string {
  // A connected share that this person may not open: the server says who may.
  if (p?.kind === "share" && p.state === "connected" && !p.open && p.message) return p.message;
  // A share: its state in plain words (MUST j), never the server's.
  if (p?.kind === "share") return p.state === "stopped" ? `${name} stopped answering. Nothing was changed there.` : `${name} is not connected now.`;
  // (A message of an open place is a note, and no reason.)
  if (p?.message && !p.open) return p.message;
  return `${name} ${(p && lineOf(p.state).left) || "was unplugged"}.`;
}
