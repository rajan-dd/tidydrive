import type { BadgeWord, Copy, Finding, Label, LeaveRule, Mark, MarkKind, Progress, Stay } from "./api";
import type { IconName } from "./pages/Icon.svelte";

export function size(bytes: number): string {
  const units = ["bytes", "KB", "MB", "GB", "TB"];
  let n = bytes;
  let i = 0;
  while (n >= 1000 && i < units.length - 1) {
    n /= 1000;
    i += 1;
  }
  const digits = i === 0 || n >= 100 ? 0 : n >= 10 ? 1 : 2;
  return `${n.toFixed(digits)} ${units[i]}`;
}

export function count(n: number): string {
  return n.toLocaleString("en-IN");
}

export function plural(n: number, one: string, many: string): string {
  return `${count(n)} ${n === 1 ? one : many}`;
}

export function when(seconds: number | null): string {
  if (seconds === null) return "";
  return new Date(seconds * 1000).toLocaleString("en-GB", {
    day: "numeric",
    month: "short",
    year: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

/** What one copy is, in size. */
export function amount(f: Finding): string {
  return f.kind === "folder" ? `${plural(f.files, "file", "files")}, ${size(f.size)}` : size(f.size);
}

/** The words between the two paths of a finding. */
export function isCopyOf(f: Finding): string {
  // Keep and other are both there for every finding with a kept copy.
  const others = f.members - 2;
  const also = others > 0 ? ` and ${plural(others, "other place", "other places")}` : "";
  return `${also} ${others > 0 ? "are exact copies of" : "is an exact copy of"}`;
}

/** Why a copy stays, for its label. */
export function leaveWords(s: Stay): string {
  return s.inside ? `Leave: holds ${s.label}` : `Leave: ${s.label}`;
}

export function markWords(s: Stay): string {
  return s.inside ? `Holds ${s.label}` : `Protected: ${s.label}`;
}

export const GUARDS: Record<string, { icon: IconName; tone: string; text: string }> = {
  protected: { icon: "lock", tone: "protect", text: "All protected" },
  leave: { icon: "leave", tone: "leave", text: "Left alone" },
  check: { icon: "look", tone: "check", text: "Please check" },
  both: { icon: "both", tone: "both", text: "Both stay" },
};

/** A path as a person says it: Photos > 2019 > Goa. */
export function place(path: string): string {
  return path.split("/").join(" > ");
}

/** The folder a path is in. */
export function folderOf(path: string): string {
  const cut = path.lastIndexOf("/");
  return cut < 0 ? "the top folder" : path.slice(0, cut);
}

export const BADGES: Record<BadgeWord, { icon: IconName; text: string }> = {
  keep: { icon: "check", text: "KEEP" },
  extra: { icon: "copies", text: "EXTRA" },
  only: { icon: "one", text: "ONLY COPY" },
  check: { icon: "look", text: "PLEASE CHECK" },
  both: { icon: "both", text: "BOTH" },
};

export const LABELS: Record<Label, { icon: IconName; tone: string; name: string; help: string }> = {
  home: { icon: "home", tone: "home", name: "Home", help: "The folder where these files belong." },
  old: { icon: "clock", tone: "old", name: "Old copies", help: "Backups and dumps of files that belong elsewhere." },
  undecided: { icon: "look", tone: "", name: "Not decided yet", help: "The other rules decide." },
};

/** What a button that gives a label says; it names the folder. */
export function labelButton(label: Label, path: string): string {
  if (label === "home") return `Home is ${place(path)}`;
  if (label === "old") return `Old copies are in ${place(path)}`;
  return `Not decided yet: ${place(path)}`;
}

export const MARKS: Record<MarkKind, { name: string; help: string }> = {
  copy: { name: "This copy only", help: "Just this one file, at this place." },
  same: { name: "All copies of this file", help: "Every file with this content, also copies found later." },
  folder: {
    name: "Everything directly in this folder",
    help: "All files in the folder itself, also ones added later. Not its subfolders.",
  },
  tree: {
    name: "This folder and all subfolders",
    help: "Everything below it, also files added later.",
  },
};

/** How the thing behind a mark is now. */
export function markState(m: Mark): string {
  const files = `${plural(m.files, "file", "files")}, ${size(m.bytes)}`;
  const folder = m.kind === "folder" || m.kind === "tree";
  if (m.state === "gone") {
    if (m.kind === "same") return "The last scan found no file with this content any more. The mark stays.";
    return `The last scan did not find this ${folder ? "folder" : "file"} any more. The mark stays.`;
  }
  if (m.state === "changed") return `The file has changed since you protected it (${size(m.bytes)} now). The mark stays.`;
  if (folder) {
    const gone = m.gone ? ` ${plural(m.gone, "file has", "files have")} disappeared since.` : "";
    const newer = m.newer ? ` ${plural(m.newer, "file is", "files are")} new or changed since.` : "";
    return `${files}.${gone}${newer}`;
  }
  if (m.kind === "same") {
    const copies = plural(m.files, "copy", "copies");
    if (m.state === "fewer") return `${copies} now, ${m.filesThen} when you protected it: some changed or disappeared.`;
    return `${copies}, ${size(m.bytes)} together.`;
  }
  return `There and unchanged, ${size(m.bytes)}.`;
}

export function ruleWords(r: LeaveRule): string {
  return r.name ? `Anything named ${r.name}, and everything in it` : `${r.path} and everything below it`;
}

const STEPS: Record<string, string> = {
  walk: "Listing files and folders",
  "size-group": "Looking for files of the same size",
  partial: "Taking a first look inside files of the same size",
  full: "Comparing whole files",
  groups: "Grouping equal files",
  folders: "Comparing folders",
  "folder-groups": "Grouping equal folders",
};

/** What the scan is doing, in words. */
export function scanWords(p: Progress): string {
  if (p.state === "never") return "No scan has run yet.";
  if (p.state === "failed") return `The last scan stopped with a problem: ${p.message ?? "unknown"}.`;
  if (p.state === "done") return "No scan is running.";
  if (p.userPaused) return "The scan is paused by you.";
  if (p.pausedUntil) return `The scan is paused for the night until ${p.pausedUntil}.`;
  return `${STEPS[p.phase ?? ""] ?? "Working"}.`;
}

export const ROLES: Record<Copy["role"], string> = {
  keep: "Keep this one",
  extra: "Extra copy",
  link: "Shares the same physical file as the kept one, frees nothing",
  in_extra: "Already inside a folder listed as an extra copy",
  in_kept: "Inside a folder suggested to keep",
  protected: "Protected",
  leave: "Left alone",
  check: "Please check",
  both: "Stays too, it belongs to another set",
};

export const REASONS: Record<string, string> = {
  symlink: "Shortcut (symlink), not followed",
  special: "Not an ordinary file",
  left_out: "Left out on purpose (snapshots, safe bin)",
  other_file_system: "On another disk or file system",
  no_permission: "No permission to read",
  error: "Could not be read",
  changed: "Changed while being read, tried again next scan",
  fresh: "Changed minutes before the scan, checked next scan",
};

export const STATUS: Record<string, string> = {
  changed: "Changed during the scan",
  gone: "No longer there",
  fresh: "Just changed",
  no_permission: "Cannot be read now",
  error: "Cannot be read now",
};

/** "for 30 days", "until you delete it". */
export function keptFor(days: number): string {
  return days < 0 ? "until you delete it" : `for ${days} days`;
}

export function day(seconds: number | null): string {
  if (seconds === null) return "";
  return new Date(seconds * 1000).toLocaleDateString("en-GB", { day: "numeric", month: "short", year: "numeric" });
}
