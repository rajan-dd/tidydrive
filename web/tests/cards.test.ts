// A card with a heading of its own (class "card stack") has no padding: each part in it brings
// its own, so that what is in the card starts at the same left edge as its heading. A part put
// straight into the card without one touches the card's edge (seen on the Immich page).
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { test } from "node:test";
import { parse } from "svelte/compiler";

const css = readFileSync(new URL("../src/app.css", import.meta.url), "utf8");
const pages = new URL("../src/pages/", import.meta.url);

/** The side padding of the rule for `selector`: the second value of its `padding`. */
function side(text: string, selector: string): string {
  const rule = text.split("\n").find((l) => l.includes("padding:") && l.split("{")[0]!.split(",").some((s) => s.trim() === selector));
  const values = /padding:\s*([^;}]+)/.exec(rule ?? "")?.[1]?.trim().split(/\s+/) ?? [];
  return values[1] ?? values[0] ?? "";
}

// The parts app.css pads for every card ("scroll" is a list: its rows have the padding).
const PARTS = ["heading", "toolbar", "foot", "notice", "scroll"];

type Node = { type: string; name?: string; attributes?: { type: string; name: string; value: unknown }[]; [k: string]: unknown };

function classes(node: Node): string[] {
  const value = node.attributes?.find((a) => a.type === "Attribute" && a.name === "class")?.value;
  return (JSON.stringify(value ?? "").match(/"(?:data|value)":"([^"]*)"/g) ?? []).flatMap((m) => m.replace(/^"\w+":"|"$/g, "").split(/\s+/)).filter(Boolean);
}

/** Every element below `node`; with `near`, only the first ones, through {#if} and {#each}. */
function elements(node: unknown, near: boolean, out: Node[] = []): Node[] {
  if (Array.isArray(node)) for (const n of node) elements(n, near, out);
  else if (node && typeof node === "object") {
    const n = node as Node;
    if (n.type === "RegularElement") {
      out.push(n);
      if (near) return out;
    }
    if (n.type === "Component" && near) return out;
    for (const [k, v] of Object.entries(n)) if (k !== "attributes" && k !== "expression") elements(v, near, out);
  }
  return out;
}

test("what is in a card starts at the same left edge as the card's heading", () => {
  const edge = side(css, ".stack > h2");
  assert.ok(edge, "app.css pads the heading of a card");
  let cards = 0;
  const wrong: string[] = [];
  for (const file of readdirSync(pages).filter((f) => f.endsWith(".svelte"))) {
    const text = readFileSync(new URL(file, pages), "utf8");
    const ast = parse(text, { modern: true });
    for (const card of elements(ast.fragment, false)) {
      const own = classes(card);
      if (!own.includes("card") || !own.includes("stack")) continue;
      cards++;
      for (const part of elements(card.fragment, true)) {
        const c = classes(part);
        const good = part.name === "h2" || PARTS.some((p) => c.includes(p)) || c.some((k) => [side(text, `.${k}`), side(css, `.${k}`)].includes(edge));
        if (!good) wrong.push(`${file}: <${part.name} class="${c.join(" ")}">`);
      }
    }
  }
  assert.ok(cards > 15, `the cards were found (${cards})`);
  assert.deepEqual(wrong, []);
});
