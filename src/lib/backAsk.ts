// «Back» asked to the open skill (arrow in its bar, Android Back key). The app sends a
// ticket and waits at most BACK_WAIT_MS; only the answer carrying the ticket of the latest
// request counts, once, and only `true` means «I went back myself». Without an answer the
// result is `false` and the app goes to its Home, as before. No DOM here, so the logic is
// tested with Node (personal-dev/app/test-interfaccia/back-ask.test.mjs).

export const BACK_WAIT_MS = 500;

export type BackAsk = {
  /** Asks the skill. `null` while a request is still waiting, or after `close`: the press is ignored. */
  ask(): Promise<boolean> | null;
  /** An answer from the skill frame: kept only with the current ticket, the first time. */
  answer(ticket: unknown, handled: unknown): void;
  /** The bridge is closed: the waiting request never resolves, and no new one starts. */
  close(): void;
};

// Tickets never repeat on the page, not even across bridges on the same frame: a late
// answer to an old bridge cannot settle a new one.
let lastTicket = 0;

export function createBackAsk(send: (ticket: number) => void, waitMs = BACK_WAIT_MS): BackAsk {
  let closed = false;
  let pending: { ticket: number; resolve: (handled: boolean) => void; timer: ReturnType<typeof setTimeout> } | null = null;

  const settle = (handled: boolean) => {
    if (!pending) return;
    clearTimeout(pending.timer);
    const { resolve } = pending;
    pending = null;
    resolve(handled);
  };

  return {
    ask() {
      if (closed || pending) return null;
      const ticket = ++lastTicket;
      return new Promise<boolean>((resolve) => {
        pending = { ticket, resolve, timer: setTimeout(() => settle(false), waitMs) };
        send(ticket);
      });
    },
    answer(ticket, handled) {
      if (pending && ticket === pending.ticket) settle(handled === true);
    },
    close() {
      closed = true;
      if (pending) clearTimeout(pending.timer);
      pending = null;
    },
  };
}
