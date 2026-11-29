import { useCallback, useEffect, useRef, useState } from "react";
import Confirm from "../components/Confirm";
import Icon from "../components/Icon";
import { syncCode, syncMessage, unisciRiporta, type SkillSync, type Sorgente, type SyncStatus } from "../lib/sync";
import type { Backend, Installed } from "../lib/types";

type Props = { backend: Backend; installed: Installed[]; onBack: () => void };

const when = (ms: number) => new Date(ms).toLocaleString("it-IT", { dateStyle: "short", timeStyle: "short" });

export default function SyncSkills({ backend, installed, onBack }: Props) {
  const [skills, setSkills] = useState<SkillSync[] | null>(null);
  const [names, setNames] = useState<Record<string, string>>({});
  const [error, setError] = useState("");
  // Riaccendendo una skill che ha dati su più dispositivi: da chi tenerli.
  const [choosing, setChoosing] = useState<{ skill: SkillSync; scelta: "qui" | "unisci" } | null>(null);
  // «Qui» su una skill che qui non ha dati: serve una conferma in più.
  const [empty, setEmpty] = useState<SkillSync | null>(null);
  const title = useRef<HTMLHeadingElement>(null);

  const refresh = useCallback(async () => {
    try {
      const [list, status] = await Promise.all([backend.syncCall<SkillSync[]>("sync_skills"), backend.syncCall<SyncStatus>("sync_status")]);
      setSkills(list);
      if (status.disponibile) setNames(Object.fromEntries(status.dispositivi.map((d) => [d.id, d.nome])));
    } catch (e) {
      setError(syncMessage(e));
    }
  }, [backend]);

  useEffect(() => {
    title.current?.focus();
    refresh();
    const stop = backend.onSyncEvent(() => refresh());
    const stopStore = backend.onStoreChanged((c) => {
      if (c.ns === "app" && c.collection === "sync_skill") refresh();
    });
    return () => {
      stop();
      stopStore();
    };
  }, [backend, refresh]);

  const set = async (skill: SkillSync, attiva: boolean, sorgente: Sorgente, conferma = false) => {
    setError("");
    try {
      await backend.syncCall("sync_skill_set", { skill: skill.id, attiva, sorgente, conferma });
    } catch (e) {
      if (syncCode(e) === "conferma") setEmpty(skill);
      else setError(syncMessage(e));
    }
    refresh();
  };

  const toggle = (s: SkillSync) => {
    if (s.attiva) return set(s, false, { tipo: "unisci" });
    // Con i dati anche altrove si sceglie che cosa tenere; da soli, si riaccende e basta.
    if (s.altri.length > 0) setChoosing({ skill: s, scelta: "qui" });
    else set(s, true, { tipo: "unisci" });
  };

  const nameOf = (id: string) => installed.find((i) => i.id === id)?.name ?? id;
  const device = (id: string) => names[id] ?? "un altro dispositivo";

  const note = (s: SkillSync): string | null => {
    switch (s.stato.tipo) {
      case "catalogo_locale":
        return "Catalogo locale: i dati restano su questo dispositivo.";
      case "conflitto":
        return "Scelte diverse fatte su due dispositivi: nulla passa finché non scegli di nuovo qui.";
      case "sorgente_persa":
        return "Il dispositivo scelto per i dati è stato rimosso, e nessun altro li ha per intero. Qui ci sono ancora i dati di prima: scegli di nuovo.";
      case "ricezione":
        return `Ricevo i dati da ${s.stato.dispositivo ? device(s.stato.dispositivo) : "un altro dispositivo"}${s.stato.ricevuti ? ` (${s.stato.ricevuti} finora)` : ""}: alla fine sostituiranno quelli di questo dispositivo.`;
      case "unione":
        return `Unisco i dati di tutti: mancano ancora quelli di ${s.stato.manca.map(device).join(", ")}.`;
      case "repository_diverso":
        return `Repository diverso su ${device(s.stato.dispositivo)}: i dati non passano.`;
      case "versioni_diverse":
        return `Versioni diverse: aggiorna ${nameOf(s.id)} su ${device(s.stato.dispositivo)} (lì c'è la ${s.stato.versione}).`;
      case "ok":
        return s.altri.length === 0 ? "Nessun dispositivo abbinato l'ha installata dallo stesso repository." : null;
    }
  };

  /** Ciò che è successo e va detto anche dopo: una scelta annullata, modifiche scartate, un errore. */
  const extra = (s: SkillSync): string[] => {
    const out: string[] = [];
    if (s.nota === "annullata") out.push("Il dispositivo scelto ha eliminato i dati che aveva deciso di tenere: la scelta è annullata, e si uniscono i dati di tutti.");
    const scartate = s.nota?.startsWith("scartate:") ? Number(s.nota.slice(9)) : 0;
    if (scartate > 0) out.push(`${scartate === 1 ? "Una modifica fatta" : `${scartate} modifiche fatte`} durante la ricezione non ${scartate === 1 ? "è entrata" : "sono entrate"}: riguardava${scartate === 1 ? "" : "no"} elementi che l'altro dispositivo aveva tolto.`);
    if (s.errore?.startsWith("backup:")) out.push("Il backup automatico non è riuscito: i dati di questo dispositivo non sono stati sostituiti. Si riprova alla prossima sincronizzazione.");
    if (s.errore === "backup_fermo")
      out.push("Il backup automatico non è riuscito tre volte di fila (spazio sul disco, o troppi backup nella cartella): la ricezione è ferma e i dati di questo dispositivo restano quelli di prima. Libera spazio, poi scegli di nuovo.");
    if (s.errore === "spazio") out.push("Lo spazio per ricevere i dati è finito (50 MB per skill, 100 MB in tutto): nulla è stato sostituito, e la ricezione ricomincia da capo alla prossima sincronizzazione.");
    return out;
  };

  // Accesa, ma i suoi dati non vanno da nessuna parte: lo si dice prima del motivo.
  const idle = (s: SkillSync) => s.attiva && s.stato.tipo !== "conflitto" && (s.stato.tipo === "catalogo_locale" || s.altri.length === 0);
  const quiet = ["ok", "catalogo_locale", "ricezione", "unione"];

  return (
    <section className="page settings sync-skills" aria-busy={skills === null}>
      <header className="settings-head">
        <button type="button" className="icon-btn" onClick={onBack} aria-label="Torna alle Impostazioni">
          <Icon name="back" />
        </button>
        <h1 ref={title} tabIndex={-1}>
          Sincronizzazioni
        </h1>
      </header>
      <p className="help">
        Per ogni skill installata: se i suoi dati passano agli altri dispositivi. Passano solo tra la stessa versione dallo stesso repository.
      </p>
      {error && (
        <p className="notice is-error" role="alert">
          {error}
        </p>
      )}
      {skills?.length === 0 && <p className="help">Nessuna skill installata.</p>}
      {skills?.map((s) => (
        <div key={s.id} className="field sync-skill">
          <label className="check">
            <input type="checkbox" id={`sync-${s.id}`} checked={s.attiva && s.stato.tipo !== "conflitto"} onChange={() => (s.stato.tipo === "conflitto" || s.stato.tipo === "sorgente_persa" ? setChoosing({ skill: s, scelta: "unisci" }) : toggle(s))} />
            {nameOf(s.id)}
          </label>
          {note(s) && (
            <p className={"help" + (quiet.includes(s.stato.tipo) ? "" : " is-warn")} id={`sync-note-${s.id}`}>
              {idle(s) && <strong>Accesa, ma nessun dispositivo la scambia. </strong>}
              {note(s)}
            </p>
          )}
          {extra(s).map((t) => (
            <p key={t} className={"help" + (s.errore ? " is-warn" : "")}>
              {t}
            </p>
          ))}
          {(s.stato.tipo === "conflitto" || s.stato.tipo === "sorgente_persa") && (
            <button type="button" className="btn" onClick={() => setChoosing({ skill: s, scelta: "unisci" })}>
              Scegli di nuovo
            </button>
          )}
          {s.backupPieno && (
            <p className="help is-warn">
              Ci sono già 10 backup automatici degli ultimi 7 giorni: una sostituzione dei dati non partirebbe. Togli dalla cartella dei backup quelli che non ti servono.
            </p>
          )}
          {s.backup && (
            <p className="help">
              Dati sostituiti il {when(s.backup.quando)}: quelli di prima sono nel backup <span className="path">{s.backup.file}</span>. Per riaverli, apri la skill e da «Altre azioni» scegli «Importa i dati».
            </p>
          )}
        </div>
      ))}

      {choosing && (
        <Confirm
          title={`Riaccendere ${nameOf(choosing.skill.id)}?`}
          confirmLabel="Riaccendi"
          onConfirm={() => {
            const c = choosing;
            setChoosing(null);
            set(c.skill, true, { tipo: c.scelta });
          }}
          onCancel={() => setChoosing(null)}
        >
          <p>I suoi dati ci sono anche su altri dispositivi. Quali tenere?</p>
          <fieldset className="choices-sync">
            {(
              [
                ["qui", "Quelli di questo dispositivo: gli altri li ricevono"],
                ["unisci", "Unisci: per ogni elemento vince l'ultima modifica"],
              ] as const
            ).map(([value, label]) => (
              <label key={value} className="check">
                <input type="radio" name="sorgente" value={value} checked={choosing.scelta === value} onChange={() => setChoosing({ ...choosing, scelta: value })} />
                {label}
              </label>
            ))}
          </fieldset>
          <p className="help">Per tenere quelli di un altro dispositivo, fai questa scelta su quel dispositivo.</p>
          {choosing.scelta === "unisci" && unisciRiporta(choosing.skill) && (
            <p className="help is-warn">
              Questo dispositivo stava ricevendo i dati scelti altrove: i suoi sono di prima di quella scelta. Unendo, tornano su tutti i dispositivi, anche gli
              elementi che nel frattempo erano stati tolti.
            </p>
          )}
          {choosing.scelta === "qui" && <p className="help">Gli altri dispositivi fanno prima un backup automatico dei loro dati, che si può reimportare.</p>}
        </Confirm>
      )}

      {empty && (
        <Confirm
          title="Qui non ci sono dati"
          confirmLabel="Tieni comunque questi"
          danger
          onConfirm={() => {
            const s = empty;
            setEmpty(null);
            set(s, true, { tipo: "qui" }, true);
          }}
          onCancel={() => setEmpty(null)}
        >
          <p>
            Gli altri dispositivi resteranno senza dati di {nameOf(empty.id)}; i loro dati di adesso vanno nel backup automatico.
          </p>
        </Confirm>
      )}
    </section>
  );
}
