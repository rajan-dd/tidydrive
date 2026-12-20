/** What the page on show puts in the top bar (ViewBar.svelte): Unselect all on a screen with
 *  ticks, the Hide Safe Bin folders toggle, and the switch for the panel on the right. */

import { barOwner, type PaneWhy } from "./topbar";

export interface HideCtl {
  readonly on: boolean;
  /** Why it cannot hide anything here ("" when it can). */
  readonly why: string;
  set(on: boolean): void;
  /** A press on the greyed toggle: the page says the reason in its status line. */
  explain(): void;
}

export interface PaneCtl {
  /** The person's setting. */
  readonly on: boolean;
  /** Why it shows although switched off ("" when it does not). */
  readonly why: PaneWhy;
  set(on: boolean): void;
}

class Bar {
  /** A screen with ticks is on show: Unselect all is in the bar. */
  ticks = $state(false);
  hide = $state.raw<HideCtl | null>(null);
  pane = $state.raw<PaneCtl | null>(null);
}

export const bar = new Bar();

/** Called from a page's effect: its controls are in the bar while it is on show; a page that
 *  came after this one keeps its own (topbar.ts `barOwner`, tested in node). */
export const useBar = barOwner<HideCtl, PaneCtl>(bar);
