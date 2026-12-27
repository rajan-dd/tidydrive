// Linked folders, in the side panel of the Folders page: the wire of /api/folders/linked and the
// words of its lines (backlog 17, item 1a).
import type { TreeNode } from "./api";

/** Whether this person may do it, and else why not. */
export type May = { ok: boolean; why: string };

export type LinkedFolder = {
  /** The folder, as the tree gives it. */
  folder: TreeNode;
  /** Its path as a person reads it. */
  said: string;
  shared: number;
  /** Of these: the same file under another name, and copies. */
  names: number;
  copies: number;
  /** Null: not offered here. */
  merge: May | null;
  main: May | null;
};

export type LinkedAnswer = {
  id: number;
  /** Files with content in the folder asked about. */
  files: number;
  /** It stopped before the end: the counts are of what was read so far. */
  partial: boolean;
  folders: LinkedFolder[];
};

const num = (n: number) => n.toLocaleString("en-IN");

/** "Shares 9,524 of 13,000 files with", said before the other folder's name. */
export function sharesWords(shared: number, files: number): string {
  if (shared >= files) return files === 1 ? "Shares its only file with" : `Shares all ${num(files)} files with`;
  return `Shares ${num(shared)} of ${num(files)} files with`;
}

/** "9,400 as second names, 124 as copies", said after it. */
export function howWords(names: number, copies: number): string {
  const one = names + copies === 1;
  if (!copies) return one ? "as a second name" : "all as second names";
  if (!names) return one ? "as a copy" : "all as copies";
  return `${num(names)} as ${names === 1 ? "a second name" : "second names"}, ${num(copies)} as ${copies === 1 ? "a copy" : "copies"}`;
}

/** What the counts are of, when it stopped before the end; "" when they are whole. */
export function soFar(a: { partial: boolean; folders: unknown[] }): string {
  if (!a.partial) return "";
  return a.folders.length ? "Counted so far: this folder is very large, so there can be more." : "None found so far. This folder is very large, so not every file was compared.";
}
