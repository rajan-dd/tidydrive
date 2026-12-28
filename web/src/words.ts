import type { BadgeWord, Copy, Finding, Label, LeaveRule, Mark, MarkKind, Progress, RestsOn, Stay } from "./api";
import type { IconName } from "./pages/Icon.svelte";
import type { MarkWord, TreeNode } from "./api";
import type { MarkName } from "./pages/Mark.svelte";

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

/** A path of the Archive in words; its top is said by the Archive's own name, as the dialogs and
 *  the panels say it. */
export function archivePlace(path: string, archive: string): string {
  return path ? place(path) : archive;
}

/** A folder of the Archive as dialogs and lines name it, from its crumbs; the first is the top,
 *  said by the Archive's own name. */
export function folderWords(crumbs: readonly { name: string }[], archive: string): string {
  return [archive, ...crumbs.slice(1).map((c) => c.name)].join(" > ");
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
  home: { icon: "crown", tone: "home", name: "Main folder", help: "The folder where these files belong." },
  old: { icon: "clock", tone: "old", name: "Old copies", help: "Backups and dumps of files that belong elsewhere." },
  undecided: { icon: "look", tone: "", name: "Not decided yet", help: "The other rules decide." },
};

/** What a button that gives a label says; it names the folder. */
export function labelButton(label: Label, path: string): string {
  if (label === "home") return `Main folder is ${place(path)}`;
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

/** A scan's phase in words, for the Merge box while "Scan again" runs. */
export function phaseWords(phase: string): string {
  return STEPS[phase] ?? "Working";
}

/** The head of a Copy's or a Merge's scan line: while the scan waits in the nightly pause it says
 *  until when (`pausedUntil` as /api/progress gives it, "HH:MM"); else the step it is on. */
export function scanHead(phase: string, pausedUntil: string | null | undefined): string {
  return pausedUntil ? `Paused for the night until ${pausedUntil}` : phaseWords(phase);
}

/** "From the scan of 23 Dec, 03:04." or "From the check of changed folders at …". */
export function fromWords(from: RestsOn | null | undefined): string {
  if (!from) return "";
  return from.by === "scan" ? `From the scan that ended ${when(from.at)}.` : `From the check of changed folders that ended ${when(from.at)}.`;
}

/** The line about the nightly pause. */
export function restWords(quiet: { from: string; to: string } | null | undefined): string {
  return quiet
    ? `A scan or export that runs at ${quiet.from} waits until ${quiet.to}. Copies and other things you start go on.`
    : "The nightly pause is off. Scans and exports also read at night.";
}

/** The line about the nightly whole scan. */
export function nightWords(at: string | null | undefined): string {
  return at
    ? `Every night at ${at} TidyDrive scans the whole Archive, to see what was changed outside TidyDrive.`
    : "The nightly scan is off. Changes made outside TidyDrive show only after Scan now. When TidyDrive itself is not sure of something, it still scans once by itself, mostly at 03:00.";
}

/** What the scan is doing, in words. */
export function scanWords(p: Progress): string {
  if (p.state === "done" && p.checking) return "Checking changed folders in the background.";
  if (p.state === "never") return "No scan has run yet.";
  if (p.state === "failed") return `The last scan stopped with a problem: ${(p.message ?? "unknown").replace(/[.?!]$/, "")}.`;
  if (p.state === "done") return "No scan is running.";
  if (p.userPaused) return "The scan is paused by you.";
  if (p.pausedUntil) return `The scan is paused for the night until ${p.pausedUntil}.`;
  return `${STEPS[p.phase ?? ""] ?? "Working"}.`;
}

export const ROLES: Record<Copy["role"], string> = {
  keep: "Keep this one",
  extra: "Extra copy",
  link: "Second name of the kept file: the same file, no extra space. Not a second copy",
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

// ---- Folder marks: one mark and a few words for every folder ----

export interface Said {
  mark: MarkName;
  /** Words in bold, then plain words. */
  bold: string;
  text: string;
  /** A sign at the end of the row: some files inside are only here. */
  some: boolean;
  /** To decide: offers the Decide button. */
  decide: boolean;
}

/** Files that exist only in this folder: also the ones that are copies of each other inside it. */
export function onlyHere(r: { only: number; twins?: number }): number {
  return r.only + (r.twins ?? 0);
}

/** Files with a copy that are kept outside this folder too. */
export function keptToo(r: { copies: number; twins?: number }): number {
  return r.copies - (r.twins ?? 0);
}

/** The mark and words for a folder; `would` is the mark it would have after a change being looked at. */
export function folderSaid(n: TreeNode, parentWhole = false, would?: MarkWord): Said {
  const r = n.roll;
  const mark = would ?? r.mark;
  const q = would !== undefined && would !== r.mark;
  const guard = n.leave ? " · left alone" : n.protected ? " · protected" : "";
  // The files of a whole copy by second names are in the Main folder too: the link says it.
  const some = onlyHere(r) > 0 && mark !== "whole_named" && mark !== "only" && mark !== "main" && mark !== "in_main";
  const out = (m: MarkName, bold: string, text: string, decide = false): Said => ({ mark: m, bold, text: text + guard, some, decide });
  // Joined to another folder by second names: to decide, as one joined by copies.
  const joined = (): Said => {
    const names = plural(r.names ?? 0, "second name", "second names");
    return { ...out("plain", "", n.twin ? `not decided · matches ${n.twin}` : `not decided · ${r.copies ? `${plural(r.copies, "copy", "copies")}, ` : ""}${names}`, true), some: false };
  };
  if (n.suggested && !q && mark !== "main") return out("main-q", "", "could be the main folder", true);
  switch (mark) {
    case "main":
      return out(q ? "main-q" : "main", "", q ? "would be the main folder" : "main · kept here");
    case "in_main":
      return out("plain", "", "in a Main folder · kept");
    case "holds_main":
      return out("plain", "", "holds a Main folder");
    case "whole":
      if (parentWhole && !q) return out("inside", "", "part of the copy above");
      if (q) return { ...out("whole-q", "", "would be a whole copy"), bold: "" };
      return r.wholeOf ? out("whole", "", `whole copy of ${said(r.wholeOf)}`) : out("whole", "", `whole copy · in ${r.mainsCount} Main folders`);
    case "whole_named":
      if (parentWhole && !q) return out("inside", "", "part of the copy above");
      if (q) return out("whole-named-q", "", "would be a whole copy, by second names");
      return out("whole-named", "", r.wholeOf ? `whole copy of ${said(r.wholeOf)}, by second names` : `whole copy, by second names · in ${r.mainsCount} Main folders`);
    case "partly":
      if (!q && r.undecided) return joined();
      return out(q ? "part-q" : "part", `${count(onlyHere(r))} only here`, ` · ${plural(keptToo(r), "copy", "copies")}`);
    case "only":
      if (!q && r.undecided) return joined();
      return out("only", "", !q && r.twins ? `only here · ${plural(r.twins, "file has a copy", "files have copies")} inside` : "only here");
    case "copies":
      return out("plain", "", n.twin ? `not decided · matches ${n.twin}` : `not decided · ${plural(r.copies, "copy", "copies")}`, true);
    case "unchecked":
      return out("unchecked", "", `not checked yet · ${plural(r.unchecked, "file", "files")}`);
    case "binned":
      return out("binned", "", "in the Safe Bin");
    default:
      return out("plain", "", "empty");
  }
}

/** Everything in the folder is in a Main folder too, as copies or as second names. */
export function isCopy(m: MarkWord): boolean {
  return m === "whole" || m === "whole_named";
}

/** What goes when a whole copy moves: the copies with their size, and the second names, which have
 *  none of their own. */
export function copyWords(t: { files: number; bytes: number; names?: number; copyBytes?: number }): string {
  if (!t.names) return `${plural(t.files, "file", "files")} · ${size(t.bytes)}`;
  const names = plural(t.names, "second name", "second names");
  const files = t.files - t.names;
  return files > 0 ? `${plural(files, "file", "files")} (${size(t.copyBytes ?? 0)}) and ${names}` : names;
}

/** The mark of a crumb or a small place, without words. */
export function markName(m: MarkWord): MarkName {
  switch (m) {
    case "main":
      return "main";
    case "whole":
      return "whole";
    case "whole_named":
      return "whole-named";
    case "partly":
      return "part";
    case "only":
      return "only";
    case "unchecked":
      return "unchecked";
    case "binned":
      return "binned";
    default:
      return "plain";
  }
}

/** A date for sentences: "9 Jan 2027". */
export function dateWords(seconds: number | null): string {
  if (seconds === null) return "";
  return new Date(seconds * 1000).toLocaleDateString("en-GB", { day: "numeric", month: "short", year: "numeric" });
}

/** A path as a person reads it: Photos › 2019 › Goa. */
export function said(path: string): string {
  return path.split("/").join(" › ");
}
