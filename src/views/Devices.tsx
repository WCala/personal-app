import { useCallback, useEffect, useRef, useState } from "react";
import Confirm from "../components/Confirm";
import Icon from "../components/Icon";
import { minutes, syncMessage, type Device, type DeviceState, type PairOffer, type PairRequest, type Silent, type SyncNow, type SyncStatus } from "../lib/sync";
import type { Backend, Installed } from "../lib/types";

type Props = { backend: Backend; dev: boolean; installed: Installed[]; onBack: () => void };

const PLATFORM: Record<string, string> = { linux: "Linux", windows: "Windows", android: "Android" };

const when = (ms: number) => new Date(ms).toLocaleString("it-IT", { dateStyle: "short", timeStyle: "short" });

/** Lo stato di un dispositivo, con parole che dicono che cosa fare. */
function describe(s: DeviceState, nome: string, skillName: (id: string) => string): string {
  switch (s.tipo) {
    case "mai":
      return "Mai sincronizzato.";
    case "sincronizzato":
      return `Sincronizzato il ${when(s.quando)}.`;
    case "in_parte": {
      const why = [
        ...s.backup.map((id) => `il backup automatico di ${skillName(id)} non è riuscito, e i suoi dati qui restano com'erano (controlla lo spazio libero e la cartella dei backup automatici)`),
        ...(s.non_mandati > 0 ? [s.non_mandati === 1 ? "un documento troppo grande non è partito" : `${s.non_mandati} documenti troppo grandi non sono partiti`] : []),
      ];
      return `Sincronizzato in parte il ${when(s.quando)}: ${why.join("; ")}.`;
    }
    case "in_corso":
      return "Sincronizzazione in corso…";
    case "non_raggiungibile":
      return "Non raggiungibile.";
    case "rifiutato":
      return "Rifiutato: l'altro dispositivo non riconosce più questo.";
    case "orologio":
      return `L'orologio di ${nome} è diverso dal tuo di ${minutes(s.minuti)} (${s.avanti ? "avanti" : "indietro"}). Finché non torna a posto non si scambia nulla.`;
    case "rimosso":
      return "Sei stato rimosso da questo dispositivo.";
    case "sospeso":
      return `${s.da} chiede di rimuoverlo. Finché non scegli, la sincronizzazione con questo dispositivo è sospesa.`;
    case "versione":
      return `Versioni diverse di Personal: aggiornalo qui o su ${nome}.`;
    case "errore":
      return `Ultimo tentativo non riuscito (${s.codice}).`;
  }
}

/** Gli stati in cui l'ultimo tentativo non è riuscito. */
const FAILED = ["non_raggiungibile", "orologio", "rimosso", "rifiutato", "versione", "errore"];

const LOG: Record<string, string> = {
  abbinamento_accettato: "Abbinamento accettato",
  abbinamento_rifiutato: "Abbinamento rifiutato",
  revoca_data: "Rimosso da qui",
  revoca_ricevuta: "Un altro dispositivo chiede di rimuoverlo",
  revoca_confermata: "Rimozione confermata",
  revoca_rifiutata: "Rimozione rifiutata",
  sessione_rifiutata: "Sessione rifiutata",
  conflitto: "Scelte in conflitto",
  backup_non_riuscito: "Backup automatico non riuscito: dati non sostituiti",
  non_mandati: "Documenti troppo grandi, non mandati",
};

/** Perché qui non si ascolta, con che cosa fare. */
const SILENT: Record<Silent, string | null> = {
  nessun_abbinato: null,
  nessuna_rete: "Nessuna rete: collegati alla Wi-Fi di casa.",
  non_privato: "Questa rete non dà a Personal un indirizzo privato (come 192.168…): qui non ascolta. Succede con alcune reti pubbliche e con i collegamenti del telefono.",
  rete_diversa: "Su questa rete non sei in ascolto: non è quella in cui hai abbinato i dispositivi.",
  ascolto_fallito: "Su questa rete non riesco ad ascoltare: forse un altro programma usa la porta. Riprovo da solo fra poco.",
  ricerca_non_disponibile: "La ricerca in rete non parte (forse un altro programma usa la porta): se un dispositivo cambia indirizzo non lo ritrovo. Riprovo da solo fra poco.",
};

/** Il QR, disegnato dalla matrice dei moduli su un canvas (mai come HTML). */
function QrCanvas({ qr }: { qr: PairOffer["qr"] }) {
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const c = ref.current!;
    const quiet = 4;
    const scale = 6;
    const size = (qr.lato + quiet * 2) * scale;
    c.width = size;
    c.height = size;
    const g = c.getContext("2d")!;
    g.fillStyle = "#ffffff";
    g.fillRect(0, 0, size, size);
    g.fillStyle = "#000000";
    for (let i = 0; i < qr.moduli.length; i++) {
      if (qr.moduli[i] !== "1") continue;
      g.fillRect((quiet + (i % qr.lato)) * scale, (quiet + Math.floor(i / qr.lato)) * scale, scale, scale);
    }
  }, [qr]);
  return <canvas ref={ref} className="pair-qr" role="img" aria-label="Codice QR per abbinare il telefono" />;
}

/** L'impronta: quattro gruppi di quattro cifre, la cosa da confrontare sui due schermi. */
function Fingerprint({ value }: { value: string }) {
  return (
    <p className="pair-fingerprint" aria-label={`Impronta ${value.split("").join(" ")}`}>
      {value.split(" ").map((g, i) => (
        <span key={i}>{g}</span>
      ))}
    </p>
  );
}

export default function Devices({ backend, dev, installed, onBack }: Props) {
  const [status, setStatus] = useState<SyncStatus | null>(null);
  const [error, setError] = useState("");
  const [offer, setOffer] = useState<PairOffer | null>(null);
  const [request, setRequest] = useState<PairRequest | null>(null);
  const [renaming, setRenaming] = useState<{ id: string; nome: string } | null>(null);
  const [removing, setRemoving] = useState<Device | null>(null);
  const [paste, setPaste] = useState("");
  const title = useRef<HTMLHeadingElement>(null);
  // Le richieste a cui l'utente ha già risposto: restano nello stato finché l'abbinamento non
  // finisce, e non devono ricomparire.
  const answered = useRef(new Set<number>());

  const refresh = useCallback(async () => {
    try {
      const s = await backend.syncCall<SyncStatus>("sync_status");
      setStatus(s);
      // Una richiesta arrivata mentre la pagina era chiusa si mostra ora.
      if (s.disponibile && s.richiesta !== null && !answered.current.has(s.richiesta)) {
        const id = s.richiesta;
        setRequest((cur) => {
          if (cur?.id !== id) backend.syncCall<PairRequest>("sync_pair_request", { id }).then(setRequest, () => {});
          return cur;
        });
      }
    } catch (e) {
      setError(syncMessage(e));
    }
  }, [backend]);

  useEffect(() => {
    title.current?.focus();
    refresh();
    return backend.onSyncEvent(async (name, id) => {
      if (name === "sync-pair-request" && id !== null && !answered.current.has(id)) {
        try {
          setRequest(await backend.syncCall<PairRequest>("sync_pair_request", { id }));
        } catch (e) {
          setError(syncMessage(e));
        }
      }
      refresh();
    });
  }, [backend, refresh]);

  // Il codice vale 2 minuti: poi sparisce da qui.
  useEffect(() => {
    if (!offer) return;
    const t = setTimeout(() => setOffer(null), offer.scade * 1000);
    return () => clearTimeout(t);
  }, [offer]);

  const act = async (fn: () => Promise<unknown>) => {
    setError("");
    try {
      await fn();
    } catch (e) {
      setError(syncMessage(e));
    }
    refresh();
  };

  const startPair = () => act(async () => setOffer(await backend.syncCall<PairOffer>("sync_pair_start")));
  const cancelPair = () => act(async () => {
    setOffer(null);
    await backend.syncCall("sync_pair_cancel");
  });
  const answer = (si: boolean) => {
    const r = request!;
    answered.current.add(r.id);
    setRequest(null);
    if (si) setOffer(null);
    act(() => backend.syncCall("sync_pair_answer", { id: r.id, impronta: r.impronta, si }));
  };

  const head = (
    <header className="settings-head">
      <button type="button" className="icon-btn" onClick={onBack} aria-label="Torna alle Impostazioni">
        <Icon name="back" />
      </button>
      <h1 ref={title} tabIndex={-1}>
        Dispositivi
      </h1>
    </header>
  );

  if (status && !status.disponibile)
    return (
      <section className="page settings">
        {head}
        <p className="help">Non ancora disponibile su questo dispositivo.</p>
      </section>
    );

  const devices = status?.dispositivi ?? [];
  const names = Object.fromEntries(devices.map((d) => [d.id, d.nome]));
  const skillName = (id: string) => `«${installed.find((i) => i.id === id)?.name ?? id}»`;

  return (
    <section className="page settings devices" aria-busy={status === null}>
      {head}
      <p className="help">
        I dispositivi abbinati si scambiano i dati sulla stessa rete Wi-Fi, cifrati, senza passare da un server.
      </p>
      {status?.disponibile && status.silenzio && SILENT[status.silenzio] && (
        <p className="help is-warn" id="sync-silent">
          {SILENT[status.silenzio]}
        </p>
      )}
      {error && (
        <p className="notice is-error" role="alert">
          {error}
        </p>
      )}

      <div className="field">
        <h2>Abbinati</h2>
        {devices.length === 0 ? (
          <p className="help">Nessun dispositivo abbinato.</p>
        ) : (
          <ul className="device-list">
            {devices.map((d) => (
              <li key={d.id} className="device-row">
                <div className="device-main">
                  <strong>{d.nome}</strong>
                  {d.piattaforma && <span className="help">{PLATFORM[d.piattaforma] ?? d.piattaforma}</span>}
                  <span className={"help device-state" + ([...FAILED, "sospeso", "in_parte"].includes(d.stato.tipo) ? " is-warn" : "")}>{describe(d.stato, d.nome, skillName)}</span>
                  {FAILED.includes(d.stato.tipo) && d.ultimoOk && <span className="help">Ultima sincronizzazione riuscita il {when(d.ultimoOk)}.</span>}
                  {d.stato.tipo === "non_raggiungibile" && (
                    <span className="help">Controlla che tutti e due siano sulla stessa Wi-Fi, che il firewall lasci passare Personal e che non sia una rete per ospiti.</span>
                  )}
                </div>
                <div className="device-actions">
                  {d.stato.tipo === "sospeso" && (
                    <>
                      <button type="button" className="btn btn-danger" onClick={() => act(() => backend.syncCall("sync_revocation_answer", { id: d.id, si: true }))}>
                        Conferma la rimozione
                      </button>
                      <button type="button" className="btn" onClick={() => act(() => backend.syncCall("sync_revocation_answer", { id: d.id, si: false }))}>
                        Rifiuta
                      </button>
                    </>
                  )}
                  <button
                    type="button"
                    className="btn"
                    disabled={d.stato.tipo === "sospeso" || d.stato.tipo === "in_corso"}
                    onClick={() =>
                      act(async () => {
                        // Aspetta l'esito di questa sessione: se non riesce lo dice, anche se poco
                        // dopo ne riesce una automatica.
                        try {
                          await backend.syncCall<SyncNow>("sync_now", { id: d.id });
                        } catch (e) {
                          throw new Error(`Sincronizza ora con ${d.nome} non riuscito: ${syncMessage(e)}`);
                        }
                      })
                    }
                  >
                    {d.stato.tipo === "in_corso" ? "In corso…" : "Sincronizza ora"}
                  </button>
                  <button type="button" className="btn btn-quiet" onClick={() => setRenaming({ id: d.id, nome: d.nome })}>
                    Rinomina
                  </button>
                  <button type="button" className="btn btn-quiet" onClick={() => setRemoving(d)}>
                    Rimuovi
                  </button>
                </div>
              </li>
            ))}
          </ul>
        )}
      </div>

      <div className="field">
        <h2>Abbina un telefono</h2>
        {offer ? (
          <div className="pair-offer">
            <QrCanvas qr={offer.qr} />
            <div>
              <p className="help">Apri Personal sul telefono e inquadra il codice. Vale 2 minuti, per un abbinamento solo.</p>
              {dev && (
                <label className="help">
                  Codice da incollare (solo nella build di sviluppo)
                  <input id="pair-code" readOnly value={offer.codice} onFocus={(e) => e.currentTarget.select()} />
                </label>
              )}
              <button type="button" className="btn" onClick={cancelPair}>
                Annulla
              </button>
            </div>
          </div>
        ) : (
          <button type="button" id="pair-start" className="btn btn-primary" onClick={startPair}>
            Abbina un telefono
          </button>
        )}
      </div>

      {dev && (
        <form
          className="field"
          onSubmit={(e) => {
            e.preventDefault();
            // Il codice contiene il segreto dell'abbinamento: usato una volta, sparisce dal campo.
            const codice = paste.trim();
            setPaste("");
            act(() => backend.syncCall("sync_pair_join", { codice }));
          }}
        >
          <h2>Incolla il codice</h2>
          <p className="help">Solo nella build di sviluppo: per abbinare due PC durante le prove.</p>
          <input id="pair-paste" value={paste} onChange={(e) => setPaste(e.target.value)} autoComplete="off" spellCheck={false} />
          <button type="submit" className="btn" disabled={!paste.trim()}>
            Abbina
          </button>
          {status?.disponibile && status.unione && (
            <div className="pair-join" aria-live="polite">
              {/* L'impronta serve solo finché l'altro deve rispondere: dopo l'esito non resta a schermo. */}
              {status.unione.esito === "attesa" && (
                <>
                  <p className="help">Controlla che sull'altro schermo ci sia la stessa impronta:</p>
                  <Fingerprint value={status.unione.impronta} />
                </>
              )}
              <p className="help" id="pair-join-result">
                {status.unione.esito === "attesa"
                  ? "In attesa della risposta dell'altro dispositivo…"
                  : status.unione.esito === "accettato"
                    ? "Abbinato."
                    : `Non abbinato (${status.unione.esito.errore}).`}
              </p>
            </div>
          )}
        </form>
      )}

      {status?.disponibile && status.sospese > 0 && (
        <p className="help">
          {status.sospese === 1 ? "1 modifica arrivata" : `${status.sospese} modifiche arrivate`} con un orologio avanti: restano da parte finché quell'ora non arriva qui.
        </p>
      )}

      {status?.disponibile && status.registro.length > 0 && (
        <details className="field">
          <summary>Registro della sicurezza</summary>
          <ul className="sync-log">
            {status.registro.map((e, i) => (
              <li key={i}>
                {when(e.quando)}: {LOG[e.tipo] ?? e.tipo}
                {e.dispositivo ? `, ${names[e.dispositivo] ?? e.dispositivo}` : ""}
                {e.skill ? `, ${e.skill}` : ""}
                {e.via ? ` (da ${names[e.via] ?? e.via})` : ""}
                {e.volte > 1 ? ` (${e.volte} volte)` : ""}
              </li>
            ))}
          </ul>
        </details>
      )}

      {request && (
        <Confirm title="Abbinare questo dispositivo?" confirmLabel="Accetta" confirmDelayMs={800} onConfirm={() => answer(true)} onCancel={() => answer(false)}>
          <p>Controlla che sull'altro schermo ci sia la stessa impronta:</p>
          <Fingerprint value={request.impronta} />
          <p className="help pair-name">
            Si presenta come <span className="pair-name-text">{request.nome}</span>
          </p>
          <p>Accetti? Potrà leggere e cambiare i dati delle skill che sincronizzi.</p>
        </Confirm>
      )}

      {renaming && (
        <Confirm
          title="Rinomina"
          confirmLabel="Salva"
          onConfirm={() => {
            const r = renaming;
            setRenaming(null);
            act(() => backend.syncCall("sync_peer_rename", { id: r.id, nome: r.nome }));
          }}
          onCancel={() => setRenaming(null)}
        >
          <p className="help">Il nome cambia solo qui.</p>
          <input id="rename" value={renaming.nome} maxLength={40} onChange={(e) => setRenaming({ ...renaming, nome: e.target.value })} />
        </Confirm>
      )}

      {removing && (
        <Confirm
          title={`Rimuovere ${removing.nome}?`}
          confirmLabel="Rimuovi"
          danger
          onConfirm={() => {
            const d = removing;
            setRemoving(null);
            act(() => backend.syncCall("sync_peer_remove", { id: d.id }));
          }}
          onCancel={() => setRemoving(null)}
        >
          <p>Rimosso da qui; dagli altri dispositivi quando li raggiunge.</p>
          <p className="help">
            I dati che ha già ricevuto restano su di lui. Per riabbinarlo serve un abbinamento nuovo.
          </p>
        </Confirm>
      )}
    </section>
  );
}
