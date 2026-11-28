// Il tasto «Indietro» di Android. Lo riceve il lato nativo (MainActivity.kt), che chiede
// alla pagina principale `window.__personalBack()`: si chiude ciò che è aperto più in alto
// (una finestra di conferma, la skill, la scheda, il catalogo, una pagina) e si risponde
// `true`; se non c'era nulla, `false`, e l'app si chiude.
//
// Niente cronologia della pagina: è comune a tutta la finestra, e una skill vi aggiunge voci
// con le sue navigazioni (un cambio di `location.hash`), che il tasto avrebbe consumato al
// posto dell'app. La funzione sta sulla pagina principale, che un riquadro isolato non
// raggiunge; nessun comando e nessun permesso in più. Niente DOM né React qui, così la
// logica si prova con Node.

export type Back = {
  /** Qualcosa si è aperto: `onBack` lo chiude. Restituisce la funzione da chiamare quando si chiude, per qualunque motivo. */
  open(onBack: () => void): () => void;
};

export type BackStack = Back & {
  /** «Indietro»: chiude ciò che sta più in alto. `false` se non c'era nulla da chiudere. */
  press(): boolean;
};

export function createBack(): BackStack {
  let layers: Array<() => void> = [];
  return {
    open(onBack) {
      layers.push(onBack);
      return () => {
        layers = layers.filter((layer) => layer !== onBack);
      };
    },
    press() {
      const top = layers[layers.length - 1];
      if (!top) return false;
      top();
      return true;
    },
  };
}

const noop: Back = { open: () => () => {} };
let current: Back = noop;

/** Lo strato «Indietro» in uso: finché non lo si accende (`enableBack`) non fa nulla. */
export const back: Back = { open: (onBack) => current.open(onBack) };

/** Accende la gestione di «Indietro». Solo dove serve ed è stata provata (Android). */
export function enableBack(): void {
  if (current !== noop) return;
  const stack = createBack();
  current = stack;
  // Lo chiama solo il lato nativo, nella pagina principale (MainActivity.kt).
  Object.defineProperty(window, "__personalBack", { value: () => stack.press() });
}
