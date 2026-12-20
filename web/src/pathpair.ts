// Two paths side by side: what they share (their parent folders), what differs, and where a long
// path may wrap (only after a "/", never inside a name). Pure text, no DOM.

/** The names of a path, each keeping the "/" that ends it. "a/b c/" -> ["a/", "b c/"]. */
export function pieces(path: string): string[] {
  return path.match(/[^/]*\/|[^/]+$/g) ?? [];
}

/**
 * The shared parent folders of two paths (whole names only, ending in "/") and what is left of each.
 * Each path always keeps its own last name in its tail, even when one path is inside the other.
 */
export function splitPair(a: string, b: string): { shared: string; a: string; b: string } {
  const pa = pieces(a);
  const pb = pieces(b);
  const most = Math.min(pa.length, pb.length) - 1;
  let n = 0;
  while (n < most && pa[n] === pb[n]) n++;
  const shared = pa.slice(0, n).join("");
  return { shared, a: a.slice(shared.length), b: b.slice(shared.length) };
}
