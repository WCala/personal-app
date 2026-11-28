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

/** Il numero massimo di chiamate in corso per skill. Provvisorio: si sceglie con le misure nell'emulatore. */
export const MAX_IN_FLIGHT = 128;

export const tooMany = (max: number) =>
  `Troppe richieste in corso (al massimo ${max}): aspetta le risposte prima di mandarne altre`;

/** Com'è andata una chiamata, e se la risposta va consegnata (`current`). */
export type Outcome = { current: boolean } & ({ ok: true; result: unknown } | { ok: false; error: string });

export function createInflight(max: number) {
  let busy = 0;
  let generation = 0;
  let doc: string | undefined;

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
    /** Fa la chiamata se c'è posto. */
    async run(token: unknown, call: () => unknown): Promise<Outcome> {
      see(token);
      const mine = generation;
      if (busy >= max) return { current: true, ok: false, error: tooMany(max) };
      busy++;
      let outcome: { ok: true; result: unknown } | { ok: false; error: string };
      try {
        outcome = { ok: true, result: await call() };
      } catch (e) {
        outcome = { ok: false, error: e instanceof Error ? e.message : String(e) };
      } finally {
        busy--;
      }
      return { current: mine === generation, ...outcome };
    },
  };
}
