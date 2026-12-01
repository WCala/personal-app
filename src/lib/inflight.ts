/**
 * Il tetto alle chiamate in corso di una skill, nel ponte (`bridge.ts`). Una skill che
 * chiama l'app in un ciclo senza aspettare le risposte riempirebbe il backend e il webview
 * di lavoro: oltre il tetto la chiamata è rifiutata subito, senza arrivare al backend.
 *
 * Il posto si libera solo quando il backend risponde o dà errore, mai perché la pagina
 * della skill si ricarica: le chiamate vecchie stanno ancora lavorando.
 *
 * Il caricamento della pagina si riconosce dal segno che l'SDK mette in ogni richiesta
 * (`doc`): una risposta va consegnata solo se nel frattempo non è arrivato un segno
 * nuovo, perché l'SDK di una pagina nuova riparte a numerare le richieste da 1. Il segno
 * serve solo a questo: non dice chi è la skill e non decide nessun permesso.
 */

/**
 * Il numero massimo di chiamate in corso per skill, scelto con delle misure in un emulatore
 * di telefono medio: la velocità migliore, l'interfaccia fluida, e nessuna risposta persa
 * da Tauri fino a 10 volte tanto.
 */
export const MAX_IN_FLIGHT = 128;

export const tooMany = (max: number) =>
  `Troppe richieste in corso (al massimo ${max}): aspetta le risposte prima di mandarne altre`;

/**
 * Il segno del caricamento come arriva dal riquadro: vale solo se è lungo da 1 a 64
 * caratteri ASCII stampabili (quello dell'SDK ne ha una ventina), altrimenti è assente.
 * Il ponte lo rimanda con ogni risposta: niente segni enormi o strani da ricopiare.
 */
export const loadToken = (raw: unknown): string | undefined =>
  typeof raw === "string" && /^[\x20-\x7e]{1,64}$/.test(raw) ? raw : undefined;

/** A refusal: the message, and for `net.*` the code and the wait (`backend-error.ts`). */
type Refusal = { ok: false; error: string; code?: string; retryAfterMs?: number };

/** Com'è andata una chiamata, e se la risposta va consegnata (`current`). */
export type Outcome = { current: boolean } & ({ ok: true; result: unknown } | Refusal);

function refusal(e: unknown): Refusal {
  if (!(e instanceof Error)) return { ok: false, error: String(e) };
  const { code, retryAfterMs } = e as Error & { code?: unknown; retryAfterMs?: unknown };
  return {
    ok: false,
    error: e.message,
    ...(typeof code === "string" ? { code } : {}),
    ...(typeof retryAfterMs === "number" ? { retryAfterMs } : {}),
  };
}

export function createInflight(max: number) {
  let busy = 0;
  let generation = 0;
  let doc: string | undefined;
  let closed = false;

  // Un segno nuovo vuol dire una pagina nuova; senza segno vale quella corrente.
  const see = (token: unknown) => {
    if (typeof token === "string" && token !== doc) {
      doc = token;
      generation++;
    }
  };

  return {
    get busy() {
      return busy;
    },
    see,
    /** Il riquadro è chiuso: da qui nessuna risposta va più consegnata. */
    close() {
      closed = true;
    },
    /** Fa la chiamata se c'è posto. */
    async run(token: unknown, call: () => unknown): Promise<Outcome> {
      see(token);
      const mine = generation;
      if (busy >= max) return { current: !closed, ok: false, error: tooMany(max) };
      busy++;
      let outcome: { ok: true; result: unknown } | Refusal;
      try {
        outcome = { ok: true, result: await call() };
      } catch (e) {
        outcome = refusal(e);
      } finally {
        busy--;
      }
      return { current: !closed && mine === generation, ...outcome };
    },
  };
}
