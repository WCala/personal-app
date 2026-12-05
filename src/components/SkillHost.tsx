import { useEffect, useRef, useState } from "react";
import type { SkillSync, SyncStatus } from "../lib/sync";
import { exportMessage, importMessage, originWarning } from "../lib/backup";
import { attachBridge, type BridgeHandle } from "../lib/bridge";
import type { AppInfo, Backend, ImportMode, Installed, OriginConfirm } from "../lib/types";
import { useBack } from "../lib/useBack";
import ActionsMenu from "./ActionsMenu";
import Confirm from "./Confirm";
import Icon from "./Icon";
import ImportDialog from "./ImportDialog";
import SkillIcon from "./SkillIcon";

type Props = {
  skill: Installed;
  info: AppInfo;
  backend: Backend;
  accent: string;
  onBack: () => void;
  onDownload: () => void;
  onUninstall: (deleteData: boolean) => Promise<void>;
  /** A newer version left to the user (`skillsUpdate`), and how to get it. */
  update?: string;
  onUpdate: () => void;
};

export default function SkillHost({ skill, info, backend, accent, onBack, onDownload, onUninstall, update, onUpdate }: Props) {
  // Con la sincronizzazione accesa, «Ripristina dal backup» sostituisce gli altri dispositivi.
  const [replaced, setReplaced] = useState<string[]>([]);
  const openImport = async () => {
    setReplaced([]);
    setDialog("import");
    if (!info.sync) return;
    try {
      const [skills, status] = await Promise.all([
        backend.syncCall<SkillSync[]>("sync_skills"),
        backend.syncCall<SyncStatus>("sync_status"),
      ]);
      const mine = skills.find((s) => s.id === skill.id);
      const names = status.disponibile ? Object.fromEntries(status.dispositivi.map((d) => [d.id, d.nome])) : {};
      if (mine?.attiva) setReplaced(mine.altri.map((d) => names[d] ?? d));
    } catch {
      // Senza lo stato della sincronizzazione la finestra resta quella di sempre.
    }
  };
  // In ricezione (ADR 0005): i dati scelti altrove arrivano a parte e, alla fine, sostituiscono
  // quelli che la skill vede adesso. Lo dice l'app, fuori dal riquadro della skill.
  const [receiving, setReceiving] = useState<{ from: string } | { lost: true } | null>(null);
  // «Elimina anche i dati» su questo dispositivo, che è quello da cui gli altri prendono i dati.
  const [onlySource, setOnlySource] = useState(false);
  useEffect(() => {
    if (!info.sync) return;
    let alive = true;
    const load = async () => {
      try {
        const [skills, status] = await Promise.all([backend.syncCall<SkillSync[]>("sync_skills"), backend.syncCall<SyncStatus>("sync_status")]);
        const mine = skills.find((s) => s.id === skill.id);
        const names: Record<string, string> = status.disponibile ? Object.fromEntries(status.dispositivi.map((d) => [d.id, d.nome])) : {};
        if (!alive) return;
        if (mine?.stato.tipo === "ricezione") {
          const from = mine.stato.dispositivo;
          setReceiving({ from: from ? (names[from] ?? "un altro dispositivo") : "un altro dispositivo" });
        } else if (mine?.stato.tipo === "sorgente_persa") {
          setReceiving({ lost: true });
        } else {
          setReceiving(null);
        }
      } catch {
        // Senza lo stato della sincronizzazione, nessuna scritta.
      }
    };
    load();
    const stop = backend.onSyncEvent(() => load());
    const stopStore = backend.onStoreChanged((c) => {
      if (c.ns === "app" && c.collection === "sync_skill") load();
    });
    return () => {
      alive = false;
      stop();
      stopStore();
    };
  }, [backend, info.sync, skill.id]);
  const frame = useRef<HTMLIFrameElement>(null);
  // The backend knows this skill is the one shown (`skillOpen` below): only then the frame.
  const [shown, setShown] = useState(() => !info.openSkillOnly);
  const bridge = useRef<BridgeHandle | null>(null);
  // «Back» (the arrow in the bar, the Android Back key): first the skill may go back to its
  // previous page (personal.app.onBack, `backAsk.ts`); if it does not, the app goes Home.
  // While an answer is awaited, another press is ignored. The Home button never asks.
  // After the skill is closed the answer never comes (`backAsk.close`); if the user opened
  // a dialog of the app meanwhile, a late «no» does not leave it.
  const overlayOpen = useRef(false);
  const goBack = () => {
    const asked = bridge.current?.askBack();
    if (asked === undefined) return onBack();
    asked?.then((handled) => {
      if (!handled && !overlayOpen.current) onBack();
    });
  };
  useBack(true, goBack);
  // La finestra dell'app aperta, se ce n'è una: una richiesta della skill aspetta che si chiuda.
  const [dialog, setDialog] = useState<"uninstall" | "export" | "import" | null>(null);
  const [deleteData, setDeleteData] = useState(false);
  useEffect(() => {
    if (!info.sync || !deleteData) return setOnlySource(false);
    backend.syncCall<boolean>("sync_skill_source", { skill: skill.id }).then(setOnlySource, () => setOnlySource(false));
  }, [backend, deleteData, info.sync, skill.id]);
  // Il backup scelto viene da un altro repository: non è entrato nulla, si aspetta la risposta.
  const [otherOrigin, setOtherOrigin] = useState<(OriginConfirm & { mode: ImportMode }) | null>(null);
  // Com'è andata l'ultima azione: l'esito di un'esportazione o di un'importazione, o un errore.
  // All'apertura, i siti che una versione più vecchia dell'app permetteva con un `*.` e che non
  // valgono più (ADR 0014), finché l'autore non pubblica una versione nuova.
  const [notice, setNotice] = useState<{ text: string; error: boolean } | null>(() =>
    skill.droppedHosts?.length
      ? {
          text: `Personal non permette più a «${skill.name}» di raggiungere ${skill.droppedHosts.map((h) => `«${h}»`).join(", ")}: i siti vanno nominati uno per uno. I dati restano. Se qualcosa non funziona, aggiornala quando l'autore pubblica una versione nuova, oppure disinstallala.`,
          error: false,
        }
      : null,
  );
  // La finestra dei file del sistema è aperta, o il file è in lavorazione. Su Linux quella
  // finestra non blocca l'app: intanto non si avviano altre azioni.
  const [busy, setBusy] = useState(false);
  const failed = (e: unknown) => setNotice({ text: e instanceof Error ? e.message : String(e), error: true });
  // The first opening after an automatic update says so, once.
  useEffect(() => {
    backend
      .skillUpdateNotice(skill.id)
      .then((version) => version && setNotice({ text: `${skill.name} aggiornata alla ${version}.`, error: false }))
      .catch(() => {});
  }, [backend, skill.id, skill.name]);
  // La skill ha chiesto di aprire un link: aspetta la risposta dell'utente.
  const [opening, setOpening] = useState<{ url: string; answer: (ok: boolean) => void } | null>(null);
  const answerOpening = (ok: boolean) => {
    opening?.answer(ok);
    setOpening(null);
  };

  // Something of the app is over the skill: one of its dialogs, or the system file picker
  // (`busy`). A skill's request to open a link waits for the other dialogs to close.
  const appDialog = Boolean(dialog || otherOrigin);
  const overlay = Boolean(opening || appDialog || busy);
  overlayOpen.current = overlay;

  // Workaround for Android WebView, to remove once the WebView fixes it: after something
  // of the app covered the skill, the frame does not scroll by touch until it is repainted
  // (seen on a phone and in the emulator, Android 17, WebView 145). A short opacity change
  // repaints it. Only on Android: WebKitGTK on Linux scrolls fine, Windows is not tested.
  useEffect(() => {
    const f = frame.current;
    if (overlay || info.platform !== "android" || !f) return;
    f.style.opacity = "0.99";
    let second = 0;
    const first = requestAnimationFrame(() => {
      second = requestAnimationFrame(() => (f.style.opacity = ""));
    });
    return () => {
      cancelAnimationFrame(first);
      cancelAnimationFrame(second);
      f.style.opacity = "";
    };
  }, [overlay, info.platform]);

  useEffect(() => {
    if (!frame.current) return;
    let pending: ((ok: boolean) => void) | null = null;
    const confirmOpen = (url: string) =>
      new Promise<boolean>((answer) => {
        pending = answer;
        setOpening({ url, answer });
      });
    const handle = attachBridge(frame.current, skill, info, backend, accent, confirmOpen);
    bridge.current = handle;
    return () => {
      bridge.current = null;
      handle.dispose();
      // Se si lascia la skill con una richiesta aperta, vale come «no».
      pending?.(false);
      setOpening(null);
    };
    // Il colore si aggiorna con setAccent, senza ricollegare il riquadro.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [skill.id, skill.version, skill.present, info, backend, shown]);

  // The backend serves skill:// files only for the skill shown here (`protocol.rs`): it
  // hears before the frame exists, and hears again after the bridge above is closed (on
  // unmount, effects are cleaned up in the order they are declared).
  useEffect(() => {
    // Only where skill:// serves just the open skill (Linux, Android; `app_info`). Elsewhere
    // (Windows, untested) the frame appears at once, as before (known issue 14).
    if (!info.openSkillOnly) return;
    let alive = true;
    let ticket: number | null = null;
    backend.skillOpen(skill.id).then(
      (t) => {
        ticket = t;
        if (alive) setShown(true);
        else backend.skillClose(t).catch(() => {});
      },
      (e) => alive && failed(e),
    );
    return () => {
      alive = false;
      setShown(false);
      if (ticket !== null) backend.skillClose(ticket).catch(() => {});
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [backend, info.openSkillOnly, skill.id]);

  useEffect(() => bridge.current?.setAccent(accent), [accent]);

  const uninstall = async () => {
    setDialog(null);
    try {
      await onUninstall(deleteData);
    } catch (e) {
      failed(e);
    }
  };

  /** Un'azione che passa dalla finestra dei file: `null` vuol dire che l'utente l'ha chiusa senza scegliere. */
  const withFile = async (action: () => Promise<string | null>) => {
    setDialog(null);
    setNotice(null);
    setBusy(true);
    try {
      const text = await action();
      if (text) setNotice({ text, error: false });
    } catch (e) {
      failed(e);
    } finally {
      setBusy(false);
    }
  };
  const exportData = () =>
    withFile(async () => {
      const outcome = await backend.exportSkill(skill.id);
      return outcome && exportMessage(outcome);
    });
  const importData = (mode: ImportMode, originTicket?: string) =>
    withFile(async () => {
      const result = await backend.importSkill(skill.id, mode, originTicket);
      if (result && "confirm" in result) {
        setOtherOrigin({ ...result.confirm, mode });
        return null;
      }
      return result && importMessage(mode, result);
    });
  const importAnyway = () => {
    if (!otherOrigin) return;
    setOtherOrigin(null);
    void importData(otherOrigin.mode, otherOrigin.ticket);
  };

  return (
    <section className="host">
      <header className="host-bar">
        <button type="button" className="icon-btn" onClick={goBack} aria-label="Indietro">
          <Icon name="back" />
        </button>
        <SkillIcon src={skill.icon} name={skill.name} size={36} />
        <h1>{skill.name}</h1>
        <ActionsMenu
          disabled={busy}
          actions={[
            { label: "Esporta i dati", onSelect: () => setDialog("export") },
            { label: "Importa i dati", onSelect: () => openImport() },
            { label: "Disinstalla", danger: true, onSelect: () => setDialog("uninstall") },
          ]}
        />
      </header>

      {receiving && (
        <p className="notice host-notice" role="status" id="sync-receiving">
          <span>
            {"from" in receiving
              ? `Ricevo i dati da ${receiving.from}: alla fine sostituiranno quelli di questo dispositivo.`
              : "I dati scelti non arriveranno: il dispositivo da cui venivano non c'è più. Qui restano quelli di prima; scegli di nuovo in Impostazioni, «Sincronizzazioni»."}
          </span>
        </p>
      )}

      {update && (
        <p className="notice host-notice" role="status">
          <span>È disponibile la versione {update}.</span>
          <button type="button" className="btn btn-quiet" onClick={onUpdate}>
            Aggiorna
          </button>
        </p>
      )}

      {notice && (
        <p className={"notice host-notice" + (notice.error ? " is-error" : "")} role={notice.error ? "alert" : "status"}>
          <span>{notice.text}</span>
          <button type="button" className="icon-btn" onClick={() => setNotice(null)} aria-label="Chiudi il messaggio">
            <Icon name="close" size={18} />
          </button>
        </p>
      )}

      {skill.present && !shown ? null : skill.present ? (
        // sandbox senza allow-same-origin: la skill ha un'origine tutta sua, non può
        // toccare la pagina dell'app né leggere i dati delle altre skill.
        <iframe
          // Se la skill cambia versione, o i suoi file tornano, mentre è aperta, la pagina si
          // ricarica: il ponte si ricollega, e quello vecchio (chiuso) non consegna più
          // risposte, che una pagina rimasta la stessa aspetterebbe per sempre.
          key={`${skill.version}:${skill.present}`}
          ref={frame}
          className="host-frame"
          title={skill.name}
          src={backend.skillUrl(skill, info)}
          sandbox="allow-scripts allow-forms"
          referrerPolicy="no-referrer"
          allow=""
        />
      ) : (
        <div className="empty">
          <h2>{skill.name} non è ancora su questo dispositivo</h2>
          <p>È nel tuo elenco, ma i suoi file vanno scaricati anche qui.</p>
          <button type="button" className="btn btn-primary" onClick={onDownload}>
            <Icon name="download" size={18} /> Scarica
          </button>
        </div>
      )}

      {/* Mai sopra un'altra finestra dell'app: la richiesta aspetta che quella si chiuda. */}
      {opening && !appDialog && (
        <Confirm
          title="Aprire questa pagina nel browser?"
          confirmLabel="Apri"
          confirmDelayMs={600}
          onConfirm={() => answerOpening(true)}
          onCancel={() => answerOpening(false)}
        >
          <p>{skill.name} vuole aprire:</p>
          <p className="confirm-url">{opening.url}</p>
          <p>Si apre nel browser del dispositivo, fuori dall'app. Il sito può portarti su un'altra pagina.</p>
        </Confirm>
      )}

      {dialog === "export" && (
        <Confirm
          title={`Esportare i dati di ${skill.name}?`}
          confirmLabel="Esporta"
          onConfirm={exportData}
          onCancel={() => setDialog(null)}
        >
          <p>Il file contiene i tuoi dati in chiaro: tienilo in un posto sicuro.</p>
          <p>Scegli tu dove salvarlo. Ci vanno i dati e le impostazioni di questa skill, nient'altro.</p>
        </Confirm>
      )}

      {dialog === "import" && <ImportDialog skillName={skill.name} replaced={replaced} onChoose={importData} onCancel={() => setDialog(null)} />}

      {otherOrigin && (
        <Confirm title="Importare lo stesso?" confirmLabel="Importa lo stesso" onConfirm={importAnyway} onCancel={() => setOtherOrigin(null)}>
          <p>{originWarning(otherOrigin)}</p>
          <p>
            Due repository possono avere skill diverse con lo stesso nome: controlla che il file sia quello giusto. Se annulli non
            cambia nulla.
          </p>
        </Confirm>
      )}

      {dialog === "uninstall" && (
        <Confirm
          title={`Disinstallare ${skill.name}?`}
          confirmLabel="Disinstalla"
          danger
          onConfirm={uninstall}
          onCancel={() => setDialog(null)}
        >
          <p>La skill viene tolta dall'app. Puoi riscaricarla quando vuoi.</p>
          <label className="check">
            <input type="checkbox" checked={deleteData} onChange={(e) => setDeleteData(e.target.checked)} />
            Elimina anche i dati che ha salvato
          </label>
          {deleteData && info.sync && <p className="help">Con i dati si cancellano anche i backup automatici fatti dalla sincronizzazione per questa skill.</p>}
          {deleteData && onlySource && (
            <p className="help is-warn">
              Questo dispositivo è quello da cui gli altri prendono i dati di {skill.name}, e nessun altro li ha ancora per intero: la scelta si
              annulla, e sugli altri dispositivi si uniscono i dati di ciascuno.
            </p>
          )}
        </Confirm>
      )}
    </section>
  );
}
