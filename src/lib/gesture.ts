/**
 * The touch `personal.site.pick` needs (`bridge.ts`). The browser only tells that the user
 * touched the page in the last 5 seconds or so, in the app or in the skill's frame alike. So
 * the app notes its own touches, and the last site it opened, and while one of those may still
 * be what the browser is telling about, it waits: what is left after that comes from the skill.
 */

/** Longer than the browser's own time for a touch (5 seconds). */
export const ACTIVATION_MS = 5500;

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
    /** Whether the user touched the skill: at once, unless the app was touched just before. */
    async touchedInSkill(): Promise<boolean> {
      while (active()) {
        const left = last + ACTIVATION_MS - now();
        if (left <= 0) return true;
        await wait(left);
      }
      return false;
    },
    /** Notes the touches and the keys of the app's page; those in a skill's frame never get here. */
    watch(page: Window) {
      for (const type of ["pointerdown", "pointerup", "touchend", "keydown", "click"]) {
        page.addEventListener(type, mark, { capture: true, passive: true });
      }
    },
  };
}

export const gestures = createGestures();
