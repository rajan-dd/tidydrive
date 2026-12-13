// The file dialogs (UI review of group 2, MUST 1 and MUST 2; planning BA). Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { afterPlan, goTakesFocus } from "../src/dialogs.ts";

test("MUST 1: a Plan that needs its dialog is shown first, never run at once", () => {
  assert.equal(afterPlan({ problem: "", needsDialog: true }), "show");
  assert.equal(afterPlan({ problem: "", needsDialog: false }), "run");
  assert.equal(afterPlan({ problem: "A ring of names", needsDialog: true }), "problem");
});

test("MUST 2: Enter presses the main button, also when the focus is on a Copy/Move chip", () => {
  assert.equal(goTakesFocus("chip"), true);
  assert.equal(goTakesFocus("body"), true);
  assert.equal(goTakesFocus("dialog"), true);
  // Never while a name is typed or a choice is made with the keys.
  assert.equal(goTakesFocus("field"), false);
});

test("UI NIT 4 of the hotfix: a refusal is scrolled into sight when it comes and when its words change", async () => {
  const { reveal } = await import("../src/dialogs.ts");
  const asked: unknown[] = [];
  const el = { scrollIntoView: (o: unknown) => asked.push(o) };
  const act = reveal(el, "Only Sam can change that folder.");
  assert.equal(asked.length, 1);
  assert.deepEqual(asked[0], { block: "nearest" });
  act.update("That Plan was used already. Make a new one.");
  assert.equal(asked.length, 2);
});
