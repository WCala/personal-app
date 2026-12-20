/**
 * The touch `personal.site.pick` needs (`bridge.ts`). The window of the system tells when and
 * where the user last pressed it (`press.rs`, `MainActivity.kt`): the skill's frame must be
 * there, and the app's page must not have got that press. Both, because each alone can be
 * wrong: the page may get a press late (a finger only when it lifts, and the frame can keep the
 * thread busy), and a press on the app may have just put the frame there. Neither a skill nor
 * an event of the app can make one up, as they can with the focus (`focus()` from the frame)
 * and, on Linux, with `navigator.userActivation` (WebKitGTK runs the app's own scripts as if
 * the user had asked for them: each one turns it on, then off).
 */

/** For how long a press counts, as in the browsers. */
const PRESS_MS = 5000;
/** The clocks of the page and of the window are rounded, and read one after the other. */
const MARGIN_MS = 20;
/** Longer than the browser's own time for a touch (5 seconds). */
export const ACTIVATION_MS = 5500;

/** How many times a key is asked about again: each answer comes after one more key of the queue. */
const KEY_TRIPS = 5;

/** The last press of the window: how long ago, and where in the page. A key has no place. */
export type Press = { ago: number; x: number | null; y: number | null };

type Clock = { now(): number; active(): boolean; wait(ms: number): Promise<void> };

const browser: Clock = {
  now: () => performance.now(),
  active: () => navigator.userActivation?.isActive ?? false,
  wait: (ms) => new Promise((done) => setTimeout(done, ms)),
};

export function createGestures({ now, active, wait }: Clock = browser) {
  let last = -Infinity;
  const mark = () => {
    last = now();
  };
  return {
    /** A touch of the app's own page, or one already used: it opens no site. */
    mark,
    /**
     * Whether the user touched the skill. `inFrame`: whether a press was on the skill's frame.
     * `assisted`: where a screen reader activates a button without a press (Android), the
     * browser's word counts too, once no touch of the app can be behind it.
     */
    async touchedInSkill(lastPress: () => Promise<Press | null>, inFrame: (press: Press) => boolean, assisted: boolean): Promise<boolean> {
      // Read before asking: the press then seems older than it was, never newer.
      const asked = now();
      const press = await lastPress().catch(() => null);
      if (press && press.ago < PRESS_MS) {
        const unseen = () => last < asked - press.ago - MARGIN_MS && inFrame(press);
        // The keys reach the page one at a time, and one before this may still move the focus.
        for (let trip = 0; press.x === null && trip < KEY_TRIPS && unseen(); trip++) await lastPress().catch(() => null);
        if (unseen()) return true;
      }
      while (assisted && active()) {
        const left = last + ACTIVATION_MS - now();
        if (left <= 0) return true;
        await wait(left);
      }
      return false;
    },
    /** Notes the presses and the keys of the app's page; those in a skill's frame never get here. */
    watch(page: Window) {
      for (const type of ["pointerdown", "mousedown", "pointerup", "touchend", "keydown", "click"]) {
        page.addEventListener(type, mark, { capture: true, passive: true });
      }
    },
  };
}

/** Whether a press was on `frame`: the place it was at, or for a key the focus. */
export function onFrame(frame: HTMLIFrameElement, { x, y }: Press): boolean {
  const page = frame.ownerDocument;
  if (x === null || y === null) return page.activeElement === frame;
  // The window's place to the page's: they differ when the user has zoomed with two fingers. Not
  // `offsetLeft`: WebKitGTK scrolls the page itself then, and counts the same shift there too.
  const { scale, pageLeft, pageTop } = window.visualViewport ?? { scale: 1, pageLeft: 0, pageTop: 0 };
  return page.elementFromPoint(x / scale + pageLeft - window.scrollX, y / scale + pageTop - window.scrollY) === frame;
}

export const gestures = createGestures();
