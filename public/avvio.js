/*
 * Lo script di avvio: se l'interfaccia dell'app non parte, mostra un messaggio invece di
 * una pagina bianca. Serve soprattutto sui webview Android vecchi (sotto la 94), dove il
 * JavaScript dell'app usa sintassi e funzioni che non ci sono.
 *
 * Per questo è JavaScript vecchio (ES5, niente funzioni recenti: lo controlla un test) e
 * Vite lo copia così com'è. `index.html` lo carica prima dell'app, come file e non in
 * linea: la CSP resta `script-src 'self'`.
 *
 * Si accorge di un'app che non parte da un errore di script, dal caricamento fallito di uno
 * script o di un foglio di stile, o dal silenzio oltre ATTESA_MS. L'app, montata, manda
 * l'evento «personal-avviata» (`src/main.tsx`): da lì lo script non fa più nulla, e se il
 * messaggio era già comparso lo toglie.
 */
(function () {
  "use strict";

  // La prima versione di Android System WebView con cui le skill si aprono
  // (`src-tauri/src/webview.rs`).
  var MINIMA = 101;
  // In un emulatore di telefono medio l'interfaccia arriva entro 0,6 s: 8 s lasciano
  // margine a un telefono vero più lento, e se l'app arriva dopo il messaggio sparisce.
  var ATTESA_MS = 8000;
  var ACCENTO = "21, 151, 168"; // il colore predefinito, #1597a8

  var avviata = false;
  var strato = null;

  // La versione del webview si legge solo dall'interfaccia del browser («Chrome/83.0…»), e
  // solo su Android: altrove il messaggio è quello generico.
  function versione() {
    var ua = navigator.userAgent || "";
    if (ua.indexOf("Android") < 0) return null;
    var trovata = /Chrome\/([0-9][0-9.]*)/.exec(ua);
    return trovata ? trovata[1] : null;
  }

  // Sotto la 101 il messaggio chiede di aggiornare il webview anche tra la 94 e la 100, dove
  // l'app di solito parte e il guasto potrebbe avere un'altra causa: aggiornarlo serve
  // comunque, perché sotto la 101 le skill non si aprono.
  function frase() {
    var v = versione();
    if (v && parseInt(v, 10) < MINIMA) {
      return "Personal non si apre su questo telefono: aggiorna Android System WebView (serve la " +
        MINIMA + "; qui c'è la " + v + ")";
    }
    return "Personal non si è avviato: chiudi e riapri l'app";
  }

  function luce(dove) {
    return "radial-gradient(ellipse 47% 47% at " + dove + ", rgba(" + ACCENTO + ", 0.62), rgba(" +
      ACCENTO + ", 0.26) 34%, rgba(" + ACCENTO + ", 0.07) 68%, rgba(" + ACCENTO + ", 0) 100%)";
  }

  // Come la Home: sfondo bianco con le quattro luci, e al centro l'anello, qui vuoto.
  function mostra() {
    if (avviata || strato) return;
    if (!document.body) {
      window.addEventListener("DOMContentLoaded", mostra);
      return;
    }
    strato = document.createElement("div");
    strato.setAttribute("role", "alert");
    strato.style.cssText =
      "position:fixed;top:0;right:0;bottom:0;left:0;z-index:2147483647;" +
      "display:-webkit-box;display:-webkit-flex;display:flex;" +
      "-webkit-flex-direction:column;flex-direction:column;" +
      "-webkit-align-items:center;align-items:center;-webkit-justify-content:center;justify-content:center;" +
      "padding:32px 28px;" +
      "padding:max(32px, env(safe-area-inset-top)) max(28px, env(safe-area-inset-right)) " +
      "max(32px, env(safe-area-inset-bottom)) max(28px, env(safe-area-inset-left));" +
      "box-sizing:border-box;background-color:#ffffff;" +
      "background-image:" + luce("0 0") + "," + luce("100% 0") + "," + luce("0 100%") + "," + luce("100% 100%") + ";" +
      "color:#14232b;font-family:system-ui,-apple-system,Roboto,'Segoe UI',sans-serif;text-align:center;";

    var anello = document.createElement("div");
    anello.setAttribute("aria-hidden", "true");
    anello.style.cssText =
      "width:132px;height:132px;border-radius:50%;box-sizing:border-box;" +
      "border:16px solid rgb(" + ACCENTO + ");background:#ffffff;" +
      "box-shadow:0 0 0 7px rgba(" + ACCENTO + ", 0.16);margin:0 0 36px;";

    var testo = document.createElement("p");
    testo.style.cssText = "margin:0;max-width:22em;font-size:18px;line-height:1.5;font-weight:500;text-wrap:balance;";
    testo.textContent = frase();

    strato.appendChild(anello);
    strato.appendChild(testo);
    document.body.appendChild(strato);
  }

  // Gli errori di script arrivano a `window`; il caricamento fallito di un file solo in
  // fase di cattura, con il suo elemento. Contano gli script e i fogli di stile dell'app,
  // non le immagini né l'icona.
  function errore(evento) {
    var chi = evento && evento.target;
    if (chi && chi !== window) {
      var foglio = chi.tagName === "LINK" && (chi.rel === "stylesheet" || chi.rel === "modulepreload");
      if (chi.tagName !== "SCRIPT" && !foglio) return;
    }
    mostra();
  }

  function partita() {
    avviata = true;
    clearTimeout(attesa);
    window.removeEventListener("error", errore, true);
    if (strato && strato.parentNode) strato.parentNode.removeChild(strato);
    strato = null;
  }

  window.addEventListener("error", errore, true);
  window.addEventListener("personal-avviata", partita);
  var attesa = setTimeout(mostra, ATTESA_MS);
})();
