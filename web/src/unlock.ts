/** What the Unlock dialog says of a recovery key while it is typed (no Svelte in here, so the
 *  web tests can see it). The helper on the server checks the same and more. */

/** A BitLocker recovery key as it is typed: how many of its 48 digits are there, whether it can
 *  be sent, and what is wrong with it. Spaces and dashes do not count. */
export function recoveryDigits(typed: string): { count: number; ready: boolean; wrong: string } {
  const plain = typed.replace(/[\s\u2010-\u2015\u2212-]/g, "");
  if (/[^0-9]/.test(plain)) return { count: 0, ready: false, wrong: "A BitLocker recovery key has digits only." };
  const count = plain.length;
  if (count > 48) return { count, ready: false, wrong: "These are more than 48 digits." };
  // Each group of six is a multiple of 11 below 720896, so a slip shows at once.
  for (let i = 0; i + 6 <= count; i += 6) {
    const n = Number(plain.slice(i, i + 6));
    if (n % 11 || n >= 720896) return { count, ready: false, wrong: `There is a typing mistake in group ${i / 6 + 1}.` };
  }
  return { count, ready: count === 48, wrong: "" };
}
