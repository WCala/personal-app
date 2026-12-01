import { createBackAsk } from "./backAsk";
import { inkOn } from "./color";
import { createInflight, loadToken, MAX_IN_FLIGHT } from "./inflight";
import { allowedUrl } from "./permissions";
import type { AppInfo, Backend, Installed } from "./types";

const PROTOCOL = 1;
const REFUSAL_PAUSE_MS = 3000;
// Il backend accetta un'apertura al secondo per skill: inutile chiedere una conferma che poi rifiuterebbe.
const OPEN_PAUSE_MS = 1000;

export type BridgeHandle = {
  setAccent(accent: string): void;
  /** Asks the skill to go back (`backAsk.ts`): `null` while a request is still waiting. */
  askBack(): Promise<boolean> | null;
  dispose(): void;
};

/**
 * Collega il riquadro di una skill all'app. La skill invia richieste con
 * postMessage; qui si accettano solo quelle che arrivano proprio da quel riquadro,
 * e ogni richiesta viene inoltrata al backend a nome di quella skill: è il backend
 * a controllare i permessi sul manifest approvato all'installazione.
 */
export function attachBridge(
  iframe: HTMLIFrameElement,
  skill: Installed,
  info: AppInfo,
  backend: Backend,
  accent: string,
  confirmOpen: (url: string) => Promise<boolean>,
): BridgeHandle {
  let currentAccent = accent;
  const theme = () => ({ accent: currentAccent, accentInk: inkOn(currentAccent) });
  const send = (message: object) => iframe.contentWindow?.postMessage({ gp: PROTOCOL, ...message }, "*");

  // Aprire un link porta l'utente fuori dall'app, con la sua identità nel browser, e il sito
  // può reindirizzare altrove: serve ogni volta la sua conferma, chiesta qui e non dalla skill.
  // Una richiesta alla volta, e dopo un rifiuto qualche secondo di pausa: una skill non deve
  // poter riempire lo schermo di richieste.
  let asking = false;
  let quietUntil = 0;
  const openExternal = async (raw: unknown) => {
    const url = allowedUrl(skill.manifest, String(raw));
    if (!url) throw new Error("Permesso mancante: la skill può aprire solo pagine https dei siti che ha dichiarato");
    if (asking) throw new Error("C'è già una richiesta di apertura in attesa di risposta");
    if (Date.now() < quietUntil) throw new Error("Troppe richieste di apertura di seguito: riprova tra qualche secondo");
    asking = true;
    let confirmed = false;
    try {
      confirmed = await confirmOpen(url.href);
    } finally {
      asking = false;
    }
    if (!confirmed) {
      quietUntil = Date.now() + REFUSAL_PAUSE_MS;
      throw new Error("Apertura annullata");
    }
    quietUntil = Date.now() + OPEN_PAUSE_MS;
    // Al backend va l'indirizzo mostrato all'utente, non il testo arrivato dalla skill.
    return backend.skillCall(skill.id, "app.openExternal", { url: url.href });
  };

  // Le chiamate in corso di questo riquadro, con il tetto (`inflight.ts`). `msg.doc` dice
  // solo quale caricamento della pagina ha chiesto: la skill resta quella del riquadro.
  const inflight = createInflight(MAX_IN_FLIGHT);

  // «Back»: the app asks, the skill answers yes or no with the same ticket. Nothing reaches
  // the backend, and the answer carries nothing else.
  const back = createBackAsk((ticket) => send({ event: "back", data: { ticket } }));

  const onMessage = async (event: MessageEvent) => {
    if (event.source !== iframe.contentWindow) return;
    const msg = event.data;
    if (msg && msg.gp === PROTOCOL && typeof msg.back === "number" && msg.method === undefined) {
      back.answer(msg.back, msg.handled);
      return;
    }
    if (!msg || msg.gp !== PROTOCOL || typeof msg.id !== "number" || typeof msg.method !== "string") return;
    // Il segno del caricamento torna con la risposta: l'SDK scarta quelle di un altro
    // caricamento. Solo per questo; non identifica la skill.
    const doc = loadToken(msg.doc);
    if (msg.method === "app.ready") {
      // Risponde il ponte, senza il backend: non occupa posti.
      inflight.see(doc);
      const result = {
        sdk: PROTOCOL,
        skill: { id: skill.id, name: skill.name, version: skill.version },
        theme: theme(),
        platform: info.platform,
        locale: navigator.language,
        // L'SDK rispetta il tetto da sé, senza mandare le richieste in più.
        maxInFlight: MAX_IN_FLIGHT,
      };
      send({ id: msg.id, doc, ok: true, result });
      return;
    }
    const outcome = await inflight.run(doc, () =>
      msg.method === "app.openExternal"
        ? openExternal(msg.params?.url)
        : backend.skillCall(skill.id, msg.method, msg.params ?? {}),
    );
    if (!outcome.current) return;
    const reply = { id: msg.id, doc };
    if (outcome.ok) {
      send({ ...reply, ok: true, result: outcome.result });
    } else {
      // The code and the wait of a refusal of `net.*` go with the message (`backend-error.ts`).
      const { error, code, retryAfterMs } = outcome;
      send({ ...reply, ok: false, error, ...(code === undefined ? {} : { code }), ...(retryAfterMs === undefined ? {} : { retryAfterMs }) });
    }
  };
  window.addEventListener("message", onMessage);

  const ns = `skill:${skill.id}`;
  // Alla skill arrivano solo i cambiamenti del suo namespace, e solo il nome della raccolta
  // e l'id del documento: mai i dati. `id` è `null` quando nella raccolta sono cambiati più
  // documenti insieme (un'importazione): la skill rilegge la raccolta.
  const stop = backend.onStoreChanged((change) => {
    if (change.ns === ns) send({ event: "storage", data: { collection: change.collection, id: change.id ?? null } });
  });

  return {
    setAccent(next) {
      currentAccent = next;
      send({ event: "theme", data: theme() });
    },
    askBack: () => back.ask(),
    dispose() {
      back.close();
      inflight.close();
      window.removeEventListener("message", onMessage);
      stop();
    },
  };
}
