/*!
 * SDK delle skill — Personal
 *
 * Una skill è una pagina web che gira in un riquadro isolato dentro l'app.
 * Non ha accesso diretto a rete, file o memoria del browser: chiede tutto
 * all'app attraverso `window.personal`, e l'app controlla i permessi
 * dichiarati nel manifest.
 *
 *   <script src="/__sdk__/sdk.js"></script>
 *   <script>
 *     const ctx = await personal.ready();
 *     const note = personal.storage.collection("note");
 *     await note.add({ testo: "ciao" });
 *   </script>
 */
(function () {
  "use strict";
  if (window.personal) return;

  var PROTOCOL = 1;
  // Un segno diverso a ogni caricamento della pagina: l'app consegna solo le risposte
  // chieste da questo caricamento (i numeri delle richieste ripartono da 1). Non è un
  // segreto né una prova d'identità.
  var DOC = Math.random().toString(36).slice(2) + Date.now().toString(36);
  var nextId = 1;
  var pending = new Map();
  // Il tetto alle richieste in corso, dal ponte con app.ready. Oltre, l'SDK rifiuta da sé
  // senza mandare nulla: mille rifiuti dal ponte costerebbero mille messaggi. Il tetto
  // vero resta nel ponte.
  var maxInFlight = 0;
  var listeners = { theme: new Set(), storage: new Set() };
  var context = null;
  // The skill's «Back» handler (personal.app.onBack): one at a time.
  var backHandler = null;

  function post(message) {
    // Il riquadro ha un'origine opaca e l'app cambia origine da una piattaforma
    // all'altra: "*" è l'unico destinatario possibile. Chi riceve verifica la sorgente.
    window.parent.postMessage(message, "*");
  }

  function tooMany(max) {
    return "Troppe richieste in corso (al massimo " + max + "): aspetta le risposte prima di mandarne altre";
  }

  function call(method, params) {
    if (maxInFlight > 0 && pending.size >= maxInFlight) {
      return Promise.reject(new Error(tooMany(maxInFlight)));
    }
    return new Promise(function (resolve, reject) {
      var id = nextId++;
      pending.set(id, { resolve: resolve, reject: reject });
      post({ gp: PROTOCOL, id: id, doc: DOC, method: method, params: params || {} });
    });
  }

  // A refusal of the app: the message, and for `net.*` and `site.pick` the code and the wait in ms.
  function refusal(msg) {
    var error = new Error(msg.error || "Richiesta non riuscita");
    if (typeof msg.code === "string") error.code = msg.code;
    if (typeof msg.retryAfterMs === "number") error.retryAfterMs = msg.retryAfterMs;
    return error;
  }

  function applyTheme(theme) {
    if (!theme) return;
    var root = document.documentElement;
    root.style.setProperty("--gp-accent", theme.accent);
    root.style.setProperty("--gp-accent-ink", theme.accentInk);
  }

  window.addEventListener("message", function (event) {
    if (event.source !== window.parent) return;
    var msg = event.data;
    if (!msg || msg.gp !== PROTOCOL) return;

    if (typeof msg.id === "number") {
      // Le risposte di un altro caricamento di questa pagina non sono per noi.
      if (msg.doc !== DOC) return;
      var entry = pending.get(msg.id);
      if (!entry) return;
      pending.delete(msg.id);
      if (msg.ok) entry.resolve(msg.result);
      else entry.reject(refusal(msg));
      return;
    }
    if (msg.event === "theme") {
      if (context) context.theme = msg.data;
      applyTheme(msg.data);
      listeners.theme.forEach(function (cb) { cb(msg.data); });
    } else if (msg.event === "storage") {
      listeners.storage.forEach(function (cb) { cb(msg.data); });
    } else if (msg.event === "back") {
      answerBack(msg.data && msg.data.ticket);
    }
  });

  // The app asks whether the skill went back by itself; the answer carries the same ticket.
  // Anything but `true`, an error included, means «no»: the app then goes to its Home.
  function answerBack(ticket) {
    if (typeof ticket !== "number") return;
    var handler = backHandler;
    Promise.resolve()
      .then(function () { return handler ? handler() : false; })
      .then(function (handled) { return handled === true; }, function () { return false; })
      .then(function (handled) { post({ gp: PROTOCOL, back: ticket, handled: handled }); });
  }

  function subscribe(set, cb) {
    set.add(cb);
    return function () { set.delete(cb); };
  }

  // Id ordinabili nel tempo: elencando una raccolta i documenti escono in ordine di creazione.
  function newId() {
    var time = Date.now().toString(36).padStart(9, "0");
    var rand = Array.from(crypto.getRandomValues(new Uint8Array(6)), function (b) {
      return (b % 36).toString(36);
    }).join("");
    return time + "-" + rand;
  }

  var ready = null;

  window.personal = {
    /** Da chiamare una volta all'avvio. Restituisce { skill, theme, platform, locale }. */
    ready: function () {
      if (!ready) {
        ready = call("app.ready").then(function (ctx) {
          if (ctx && typeof ctx.maxInFlight === "number" && ctx.maxInFlight > 0) maxInFlight = ctx.maxInFlight;
          context = ctx;
          applyTheme(ctx.theme);
          return ctx;
        });
      }
      return ready;
    },

    get context() { return context; },

    /**
     * Whether this app, on this device, has a capability: "site" for `personal.site`. After
     * `ready()`; false for a name the app does not know. An app older than 0.1.7 has no
     * `supports` at all.
     */
    supports: function (name) {
      return Boolean(context && Array.isArray(context.supports) && context.supports.indexOf(name) >= 0);
    },

    /** Archivio privato della skill. I documenti si sincronizzano tra i dispositivi dell'utente. */
    storage: {
      collection: function (name) {
        return {
          get: function (id) {
            return call("storage.get", { collection: name, id: id });
          },
          put: function (id, data) {
            return call("storage.put", { collection: name, id: id, data: data });
          },
          add: function (data) {
            return call("storage.put", { collection: name, id: newId(), data: data });
          },
          delete: function (id) {
            return call("storage.delete", { collection: name, id: id });
          },
          /** options: { prefix, limit }. Restituisce [{ id, data, updated }] in ordine di id. */
          list: function (options) {
            var o = options || {};
            return call("storage.list", { collection: name, prefix: o.prefix, limit: o.limit });
          },
          /**
           * Avvisa quando la raccolta cambia, anche da un altro dispositivo: `cb({ collection, id })`.
           * `id` è il documento cambiato, oppure `null` quando ne sono cambiati più d'uno insieme
           * (l'utente ha importato un backup): in quel caso rileggi la raccolta con `list()`.
           */
          onChange: function (cb) {
            return subscribe(listeners.storage, function (change) {
              if (change.collection === name) cb(change);
            });
          },
        };
      },
    },

    /** Rete: solo https e solo verso gli host elencati in `net.allow` nel manifest. */
    net: {
      fetch: function (url, options) {
        var o = options || {};
        return call("net.fetch", { url: String(url), method: o.method, headers: o.headers, body: o.body })
          .then(function (r) {
            return {
              status: r.status,
              ok: r.status >= 200 && r.status < 300,
              url: r.url,
              headers: r.headers,
              text: function () { return Promise.resolve(r.body); },
              json: function () { return Promise.resolve().then(function () { return JSON.parse(r.body); }); },
            };
          });
      },
      /**
       * Milliseconds since this skill last started a request to the host of `url`, on this
       * device; since the app started if it has not made one. For a site's rule such as
       * "5 seconds between two requests", across page reloads. The same permission and
       * hosts as `fetch`.
       */
      sinceLastFetch: function (url) { return call("net.sinceLastFetch", { url: String(url) }); },
      // An image from a host in `net.allow`, as `{ dataUrl, type, bytes }`; the app checks it.
      image: function (url) { return call("net.image", { url: String(url) }); },
    },

    site: {
      /**
       * Opens a site of `site.hosts` inside the app, in response to a touch in the skill, and
       * waits: the user browses, the skill sees nothing of it. Resolves with
       * `{ outcome: "picked", url }`, the first page the user opened among `site.picks`, or
       * `{ outcome: "closed", reason }`: "button", "back", "left" (the site went elsewhere) or
       * "failed". Rejects with `error.code`: "permission", "address", "gesture" (no touch),
       * "busy" (a site is already open) or "unavailable". Check `url` as any outside input.
       */
      pick: function (url) { return call("site.pick", { url: String(url) }); },
    },

    app: {
      /** Il colore scelto dall'utente è disponibile anche in CSS come var(--gp-accent). */
      onThemeChange: function (cb) { return subscribe(listeners.theme, cb); },
      /**
       * Apre un indirizzo nel browser del dispositivo. Serve il permesso `net`, e valgono
       * le stesse regole di `net.fetch`: solo https, solo verso gli host in `net.allow`.
       */
      openExternal: function (url) { return call("app.openExternal", { url: String(url) }); },
      /**
       * Il paese dell'utente, come codice di due lettere ("IT"): quello scelto nelle
       * Impostazioni dell'app, altrimenti quello del dispositivo. Non serve nessun permesso.
       * Se cambia mentre la skill è aperta, l'app ricarica la skill.
       */
      paese: function () { return call("app.paese"); },
      /**
       * «Back» (the arrow in the skill's bar, the Android Back key). `handler` returns true
       * (or a promise of true) if the skill went back to its previous page by itself;
       * false or nothing if it is already on its first page, and the app goes to its Home.
       * The app waits about half a second. One handler at a time: a new one replaces the
       * old. Returns a function that removes it. The app's Home button never asks.
       */
      onBack: function (handler) {
        if (typeof handler !== "function") throw new TypeError("personal.app.onBack wants a function");
        backHandler = handler;
        return function () { if (backHandler === handler) backHandler = null; };
      },
    },

    /**
     * Le impostazioni dichiarate nel manifest (`settings`). L'utente le vede e le cambia
     * nelle Impostazioni dell'app; la skill le legge e, se serve, le cambia da qui.
     */
    settings: {
      /** Tutti i valori: { id: valore }. Per le voci mai toccate vale il predefinito del manifest. */
      get: function () { return call("settings.get"); },
      /** Cambia una voce. L'app rifiuta le voci non dichiarate e i valori fuori dai limiti. */
      set: function (id, value) { return call("settings.set", { id: String(id), value: value }); },
      /**
       * The elements of a `marks` setting: `[{ id, label, group, readOnly? }]`, the whole list.
       * The app checks it, keeps it and shows it in its Settings, where the user marks each
       * element "yes" or "no"; a list equal to the saved one changes nothing. Returns all the
       * values, as `set`.
       */
      setOptions: function (id, options) { return call("settings.setOptions", { id: String(id), options: options }); },
    },
  };
})();
