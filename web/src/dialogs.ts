/** Two rules of the file dialogs, kept apart from the pages so they can be tested. */

/** What a dialog does with a Plan the engine made: say its problem, show its lines and wait for
 *  a press of its own button (`show`: the engine says it needs the dialog, for a hidden
 *  folder's line), or run it. */
export function afterPlan(plan: { problem: string; needsDialog: boolean }): "problem" | "show" | "run" {
  if (plan.problem) return "problem";
  return plan.needsDialog ? "show" : "run";
}

/** Where the focus is when a Plan arrives. */
export type FocusAt = "body" | "dialog" | "outside" | "chip" | "field";

/** Whether the dialog's main button takes the focus, so Enter presses it. */
export function goTakesFocus(at: FocusAt): boolean {
  // The Copy/Move chips are what showModal focuses first: Enter there would press the chip.
  return at !== "field";
}

/** A Svelte action for a dialog's refusal notice: brought into sight when it comes and when its
 *  words change, so on a phone it is not left below the fold of a scrolled dialog (UI review of
 *  the hotfix, NIT 4; planning BD). `role="alert"` alone reaches screen readers only. */
export function reveal(el: { scrollIntoView: (o: ScrollIntoViewOptions) => void }, _words: string) {
  const show = () => el.scrollIntoView({ block: "nearest" });
  show();
  return { update: (_next: string) => show() };
}
