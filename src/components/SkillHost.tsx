import { useEffect, useRef, useState } from "react";
import { attachBridge, type BridgeHandle } from "../lib/bridge";
import type { AppInfo, Backend, Installed } from "../lib/types";
import ActionsMenu from "./ActionsMenu";
import Confirm from "./Confirm";
import Icon from "./Icon";
import SkillIcon from "./SkillIcon";

type Props = {
  skill: Installed;
  info: AppInfo;
  backend: Backend;
  accent: string;
  onBack: () => void;
  onDownload: () => void;
  onUninstall: (deleteData: boolean) => Promise<void>;
};

export default function SkillHost({ skill, info, backend, accent, onBack, onDownload, onUninstall }: Props) {
  const frame = useRef<HTMLIFrameElement>(null);
  const bridge = useRef<BridgeHandle | null>(null);
  const [asking, setAsking] = useState(false);
  const [deleteData, setDeleteData] = useState(false);
  const [error, setError] = useState("");
  // La skill ha chiesto di aprire un link: aspetta la risposta dell'utente.
  const [opening, setOpening] = useState<{ url: string; answer: (ok: boolean) => void } | null>(null);
  const answerOpening = (ok: boolean) => {
    opening?.answer(ok);
    setOpening(null);
  };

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
  }, [skill.id, skill.version, skill.present, info, backend]);

  useEffect(() => bridge.current?.setAccent(accent), [accent]);

  const uninstall = async () => {
    setAsking(false);
    try {
      await onUninstall(deleteData);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };

  return (
    <section className="host">
      <header className="host-bar">
        <button type="button" className="icon-btn" onClick={onBack} aria-label="Torna alla Home">
          <Icon name="back" />
        </button>
        <SkillIcon src={skill.icon} name={skill.name} size={36} />
        <h1>{skill.name}</h1>
        <ActionsMenu actions={[{ label: "Disinstalla", danger: true, onSelect: () => setAsking(true) }]} />
      </header>

      {error && <p className="notice is-error" role="alert">{error}</p>}

      {skill.present ? (
        // sandbox senza allow-same-origin: la skill ha un'origine tutta sua, non può
        // toccare la pagina dell'app né leggere i dati delle altre skill.
        <iframe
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

      {/* Mai sopra la conferma di disinstallazione: la richiesta aspetta che quella si chiuda. */}
      {opening && !asking && (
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

      {asking && (
        <Confirm
          title={`Disinstallare ${skill.name}?`}
          confirmLabel="Disinstalla"
          danger
          onConfirm={uninstall}
          onCancel={() => setAsking(false)}
        >
          <p>La skill viene tolta dall'app. Puoi riscaricarla quando vuoi.</p>
          <label className="check">
            <input type="checkbox" checked={deleteData} onChange={(e) => setDeleteData(e.target.checked)} />
            Elimina anche i dati che ha salvato
          </label>
        </Confirm>
      )}
    </section>
  );
}
