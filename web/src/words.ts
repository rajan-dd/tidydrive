import type { Copy, Finding, Progress } from "./api";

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

/** One plain sentence for one finding. */
export function sentence(f: Finding): string {
  const amount =
    f.kind === "folder" ? `${plural(f.files, "file", "files")}, ${size(f.size)}` : size(f.size);
  // Keep and other are both there for every finding with a kept copy.
  const others = f.members - 2;
  const also = others > 0 ? ` and ${plural(others, "other place", "other places")}` : "";
  const verb = others > 0 ? "are exact copies of" : "is an exact copy of";
  return `${f.other ?? "Another place"}${also} ${verb} ${f.keep ?? "a kept place"}: ${amount}`;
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
  keep: "Suggested to keep",
  extra: "Extra copy",
  link: "Shares the same physical file as the kept one, frees nothing",
  in_extra: "Already inside a folder listed as an extra copy",
  in_kept: "Inside a folder suggested to keep",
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
