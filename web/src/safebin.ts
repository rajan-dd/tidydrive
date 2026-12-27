/** Put back from the Safe Bin, in one way for the Safe Bin page and the Safe Bin place in Two
 *  panels (ruling J, design review 2b #8): the engine's own sentence, then what stayed and why.
 *  A line saying an item was put back already is not a problem and is left out. */
import { problemText, send, type PutBackOutcome } from "./api";
import type { BackAsk } from "./binshown";

const HARMLESS = " already; nothing to do.";

/** One Put back in words: what came back, then what stayed and why. */
export function putBackSaid(out: PutBackOutcome): string {
  const stayed = out.not_back.filter((line) => !line.endsWith(HARMLESS));
  const words = [out.back.length ? out.text : "", ...stayed.slice(0, 3)].filter(Boolean);
  if (stayed.length > 3) words.push(`And ${stayed.length - 3} more stayed in the Safe Bin.`);
  return words.join(" ") || out.text;
}

export async function putBackItems(items: BackAsk[]): Promise<string> {
  const texts: string[] = [];
  const problems: string[] = [];
  let back = 0;
  for (const it of items) {
    try {
      const out = await send<PutBackOutcome>("/api/safebin/put-back", it);
      back += out.back.length;
      if (out.back.length) texts.push(out.text);
      problems.push(...out.not_back.filter((line) => !line.endsWith(HARMLESS)));
    } catch (e) {
      problems.push(problemText(e));
    }
  }
  // One answer: the engine's words. Several: one count, as each answer counts only its own.
  const lead = texts.length === 1 ? texts[0] : back > 0 ? `Put back ${back} ${back === 1 ? "item" : "items"}.` : "";
  const words = [lead, ...problems.slice(0, 3)].filter(Boolean);
  if (problems.length > 3) words.push(`And ${problems.length - 3} more stayed in the Safe Bin.`);
  return words.length ? words.join(" ") : "Nothing needed putting back.";
}
