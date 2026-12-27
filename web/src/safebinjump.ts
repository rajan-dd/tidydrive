/** Jump by date in the Safe Bin (item 24). The server pages the Safe Bin newest clean-up first
 *  and already filters it to what the person may see, so the page that holds a date is found by
 *  halving over `?page=N`: about 7 reads for 100 pages. No import, so that node can test it. */

export interface BinPageLike {
  items: { batchCreated: number }[];
  total: number;
  perPage: number;
}

/** The last second of the day a date field gives ("2026-12-20"), in the browser's time, as the
 *  page's own dates are shown; null when it gives none. */
export function dayEnd(value: string): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  return m ? new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]) + 1).getTime() / 1000 - 1 : null;
}

/** The first page holding an entry cleaned up at `end` or before, and that clean-up's time;
 *  when nothing is that old, the last page and null. */
export async function findDate(read: (page: number) => Promise<BinPageLike>, end: number, total: number, perPage: number): Promise<{ page: number; at: number | null }> {
  let low = 0;
  let high = Math.max(0, Math.ceil(total / perPage) - 1);
  let at: number | null = null;
  let found: number | null = null;
  while (low <= high) {
    const mid = (low + high) >> 1;
    const got = await read(mid);
    const last = got.items.at(-1);
    // The bin may have changed since the total was read: never past its end.
    high = Math.min(high, Math.max(0, Math.ceil(got.total / got.perPage) - 1));
    if (!last) {
      high = mid - 1;
    } else if (last.batchCreated <= end) {
      found = mid;
      at = got.items.find((i) => i.batchCreated <= end)!.batchCreated;
      high = mid - 1;
    } else {
      low = mid + 1;
    }
  }
  if (found !== null) return { page: found, at };
  return { page: Math.max(0, low - 1, high), at: null };
}
