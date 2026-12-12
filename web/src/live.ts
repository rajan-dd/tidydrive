// What makes the pages answer: every press shows that it is working and how it ended, every
// message arrives with a movement, a number that changes lights up, and the pages know when
// the server is away. One place, so that every page behaves the same without saying so itself.

/** The button last pressed, so that the request it starts can be shown on it. */
let pressed: { button: HTMLButtonElement; at: number } | null = null;
/** Requests under way that a person is waiting for. */
let waiting = 0;
/** Texts that say something failed, so that their message is shown as a failure. */
const problems = new Set<string>();

export function noteProblem(text: string): string {
  problems.add(text);
  if (problems.size > 40) problems.delete(problems.values().next().value!);
  return text;
}

function bar(): void {
  document.documentElement.toggleAttribute("data-waiting", waiting > 0);
}

/** The button that started this, if it was pressed just now and is not working already. */
function starter(): HTMLButtonElement | null {
  const fresh = pressed && performance.now() - pressed.at < 400 ? pressed.button : null;
  return fresh && fresh.getAttribute("aria-busy") !== "true" ? fresh : null;
}

/** Shows the turning ring where the button's sign is, or over its word when it has none. */
function works(button: HTMLButtonElement | null): void {
  if (!button) return;
  const box = button.getBoundingClientRect();
  const sign = button.querySelector(":scope > svg")?.getBoundingClientRect();
  button.style.setProperty("--spin", getComputedStyle(button).color);
  if (sign && sign.width > 0) {
    button.style.setProperty("--spin-x", `${sign.left + sign.width / 2 - box.left}px`);
    button.style.setProperty("--spin-y", `${sign.top + sign.height / 2 - box.top}px`);
    button.dataset.spin = "sign";
  } else {
    button.style.removeProperty("--spin-x");
    button.style.removeProperty("--spin-y");
    button.dataset.spin = "word";
  }
  button.setAttribute("aria-busy", "true");
}

function ended(button: HTMLButtonElement | null, how: "ok" | "bad" | ""): void {
  if (!button) return;
  button.removeAttribute("aria-busy");
  if (how && button.isConnected) {
    button.dataset.did = how;
    setTimeout(() => delete button.dataset.did, 900);
  }
}

/** A request someone waits for: the line at the top runs, and the button that asked works, until it ends. */
export async function watched<T>(work: Promise<T>): Promise<T> {
  const button = starter();
  works(button);
  waiting += 1;
  bar();
  try {
    const out = await work;
    ended(button, "");
    return out;
  } catch (e) {
    ended(button, "bad");
    throw e;
  } finally {
    waiting -= 1;
    bar();
  }
}

/** A change sent to the server: the button that started it works, then says how it ended. */
export async function acted<T>(work: () => Promise<T>): Promise<T> {
  const button = starter();
  works(button);
  waiting += 1;
  bar();
  try {
    const out = await work();
    ended(button, "ok");
    window.dispatchEvent(new CustomEvent("td:changed"));
    return out;
  } catch (e) {
    ended(button, "bad");
    throw e;
  } finally {
    waiting -= 1;
    bar();
  }
}

/** Plays an element's "this just changed" movement again. */
function again(el: Element, name: string): void {
  el.classList.remove(name);
  // Reading the size makes the browser forget the old run.
  void (el as HTMLElement).offsetWidth;
  el.classList.add(name);
}

/** Plays a movement on everything that matches, to show that a press did something there. */
export function flash(find: string, name: string): void {
  // After the page has drawn what the press changed. A mark of its own, which the page does not rewrite.
  requestAnimationFrame(() =>
    document.querySelectorAll<HTMLElement>(find).forEach((el) => {
      delete el.dataset.flash;
      void el.offsetWidth;
      el.dataset.flash = name;
      setTimeout(() => el.dataset.flash === name && delete el.dataset.flash, 900);
    }),
  );
}

/** Lights up the row that an action was about, once it is on the page. */
export function light(find: string): void {
  let tries = 0;
  const look = () => {
    const el = document.querySelector(find);
    if (el) {
      again(el, "lit");
      el.scrollIntoView({ block: "nearest", behavior: "smooth" });
    } else if ((tries += 1) < 20) setTimeout(look, 100);
  };
  setTimeout(look, 50);
}

/** Numbers and short states that light up when they change. */
const LIVE =
  ".figures dd, .tile .value, .hero .big, .frees strong, .foot > span:first-child, header .safety span, .status-line p, .line-row .chip, .toolbar [role='status'], .copy .chips .chip, .act-count, .item .what > .muted, .line-row .name > .muted, .proof > span, .ask-bar [role='status']";

export function startLive(): void {
  document.addEventListener(
    "pointerdown",
    (event) => {
      const button = (event.target as Element | null)?.closest?.("button");
      if (button) pressed = { button: button as HTMLButtonElement, at: performance.now() };
    },
    true,
  );
  document.addEventListener(
    "keydown",
    (event) => {
      // Enter, Space and the letter keys press a button too.
      const button = document.activeElement?.closest?.("button");
      if (button && (event.key === "Enter" || event.key === " ")) pressed = { button: button as HTMLButtonElement, at: performance.now() };
    },
    true,
  );
  document.addEventListener(
    "click",
    (event) => {
      // A key of the page (Alt+S and the like) ends in a click made by the page.
      const button = (event.target as Element | null)?.closest?.("button");
      if (button && !event.isTrusted) pressed = { button: button as HTMLButtonElement, at: performance.now() };
    },
    true,
  );

  document.addEventListener(
    "submit",
    (event) => {
      // Enter in a field sends the form: its button is the one that works.
      const form = event.target as HTMLFormElement | null;
      const button = (event.submitter as HTMLButtonElement | null) ?? form?.querySelector<HTMLButtonElement>("button:not([type='button'])");
      if (button instanceof HTMLButtonElement) pressed = { button, at: performance.now() };
    },
    true,
  );

  const seen = new WeakMap<Element, string>();
  /** Lists and rows that were on the page a moment ago: what joins them later is new. */
  const old = new WeakSet<Element>();
  const ROWS = "li.line-row, li.copy, li.card, li.item, tbody > tr";
  const watch = new MutationObserver((changes) => {
    const touched = new Set<Element>();
    const joined = new Map<Element, Element[]>();
    for (const c of changes) {
      for (const node of c.addedNodes) {
        if (!(node instanceof HTMLElement)) continue;
        const parent = node.parentElement;
        if (!parent || !old.has(parent) || parent.hasAttribute("data-nolit")) continue;
        // A row that joins a list that was there, or a sign that joins a row that was there.
        if (node.matches(ROWS)) joined.set(parent, [...(joined.get(parent) ?? []), node]);
        else if (node.matches(".chip, .badge")) again(node, "changed");
      }
      const at = c.target.nodeType === Node.TEXT_NODE ? c.target.parentElement : (c.target as Element);
      if (!at) continue;
      const said = at.closest(".said");
      if (said) touched.add(said);
      const live = at.closest(LIVE);
      if (live) touched.add(live);
    }
    // One or two rows are news; a whole new page of rows is not.
    for (const rows of joined.values()) if (rows.length <= 2) rows.forEach((row) => again(row, "lit"));
    for (const el of touched) {
      const text = el.textContent?.trim() ?? "";
      const before = seen.get(el);
      seen.set(el, text);
      if (el.classList.contains("said")) {
        if (!text || text === before) continue;
        el.toggleAttribute("data-bad", problems.has(text));
        again(el, "pop");
      } else if (before !== undefined && before !== text && text) {
        // Only a change lights up, not the first time something is shown.
        again(el, "changed");
      }
    }
  });
  watch.observe(document.body, { subtree: true, childList: true, characterData: true });
  // What is on the page now is remembered, so that only later changes count.
  const remember = () => {
    document.querySelectorAll(LIVE).forEach((el) => seen.has(el) || seen.set(el, el.textContent?.trim() ?? ""));
    document.querySelectorAll(`.rows, .checks, .copies, .batch > ul, tbody, ${ROWS}, .chips, .row-facts, .name`).forEach((el) => old.add(el));
  };
  setInterval(remember, 700);
}

/** Lights the rows whose name is one of `names`, once they are on the page (05 section 0: every
 *  change flashes the rows it touched). */
export function lightNames(names: string[]): void {
  if (!names.length) return;
  const want = new Set(names);
  let tries = 0;
  const look = () => {
    // The rows of the lists, and those of Two panels (`.prow`, the name in `b.path`).
    const hits = [
      ...document.querySelectorAll<HTMLElement>("[data-row] .n, [data-row] .nm, [data-row] .name, .prow .pname b.path"),
    ].filter((el) => want.has((el.textContent ?? "").trim()));
    if (hits.length) {
      for (const el of hits) {
        const row = el.closest("[data-row], .prow");
        if (row) again(row, "lit");
      }
      hits[0]!.closest("[data-row], .prow")?.scrollIntoView({ block: "nearest" });
    } else if ((tries += 1) < 20) setTimeout(look, 100);
  };
  setTimeout(look, 150);
}
