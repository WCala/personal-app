import { useCallback, useEffect, useRef, useState } from "react";
import Confirm from "../components/Confirm";
import Icon from "../components/Icon";
import { syncMessage, type SkillSync, type Sorgente, type SyncStatus } from "../lib/sync";
import type { Backend, Installed } from "../lib/types";

type Props = { backend: Backend; installed: Installed[]; onBack: () => void };

const when = (ms: number) => new Date(ms).toLocaleString("it-IT", { dateStyle: "short", timeStyle: "short" });

export default function SyncSkills({ backend, installed, onBack }: Props) {
  const [skills, setSkills] = useState<SkillSync[] | null>(null);
  const [names, setNames] = useState<Record<string, string>>({});
  const [error, setError] = useState("");
  // Riaccendendo una skill che ha dati su più dispositivi: da chi tenerli.
  const [choosing, setChoosing] = useState<{ skill: SkillSync; scelta: string } | null>(null);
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

  const set = async (skill: string, attiva: boolean, sorgente: Sorgente) => {
    setError("");
    try {
      await backend.syncCall("sync_skill_set", { skill, attiva, sorgente });
    } catch (e) {
      setError(syncMessage(e));
    }
    refresh();
  };

  const toggle = (s: SkillSync) => {
    if (s.attiva) return set(s.id, false, { tipo: "unisci" });
    // Con i dati anche altrove si sceglie che cosa tenere; da soli, si riaccende e basta.
    if (s.altri.length > 0) setChoosing({ skill: s, scelta: partial(s) ? "unisci" : "qui" });
    else set(s.id, true, { tipo: "unisci" });
  };

  const nameOf = (id: string) => installed.find((i) => i.id === id)?.name ?? id;
  const device = (id: string) => names[id] ?? "un altro dispositivo";

  const note = (s: SkillSync): string | null => {
    switch (s.stato.tipo) {
      case "catalogo_locale":
        return "Catalogo locale: i dati restano su questo dispositivo.";
      case "conflitto":
        return "Scelte diverse fatte su due dispositivi: nulla passa finché non scegli di nuovo qui.";
      case "in_attesa":
        return "In attesa dei dati dal dispositivo scelto.";
      case "sorgente_persa":
        return "Il dispositivo scelto per i dati è stato rimosso, e nessun altro li ha per intero: qui sono a metà. Scegli di nuovo da dove prenderli.";
      case "repository_diverso":
        return `Repository diverso su ${device(s.stato.dispositivo)}: i dati non passano.`;
      case "versioni_diverse":
        return `Versioni diverse: aggiorna ${nameOf(s.id)} su ${device(s.stato.dispositivo)} (lì c'è la ${s.stato.versione}).`;
      case "ok":
        return s.altri.length === 0 ? "Nessun dispositivo abbinato l'ha installata dallo stesso repository." : null;
    }
  };

  // Accesa, ma i suoi dati non vanno da nessuna parte: lo si dice prima del motivo.
  const idle = (s: SkillSync) => s.attiva && s.stato.tipo !== "conflitto" && (s.stato.tipo === "catalogo_locale" || s.stato.tipo === "in_attesa" || s.stato.tipo === "sorgente_persa" || s.altri.length === 0);
  // Qui i dati sono a metà: «quelli di questo dispositivo» non si può scegliere.
  const partial = (s: SkillSync) => s.stato.tipo === "in_attesa" || s.stato.tipo === "sorgente_persa";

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
            <input type="checkbox" id={`sync-${s.id}`} checked={s.attiva && s.stato.tipo !== "conflitto"} onChange={() => (s.stato.tipo === "conflitto" ? setChoosing({ skill: s, scelta: "unisci" }) : toggle(s))} />
            {nameOf(s.id)}
          </label>
          {note(s) && (
            <p className={"help" + (["ok", "in_attesa", "catalogo_locale"].includes(s.stato.tipo) ? "" : " is-warn")} id={`sync-note-${s.id}`}>
              {idle(s) && <strong>Accesa, ma nessun dispositivo la scambia. </strong>}
              {note(s)}
            </p>
          )}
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
            const sorgente: Sorgente = c.scelta === "qui" ? { tipo: "qui" } : c.scelta === "unisci" ? { tipo: "unisci" } : { tipo: "peer", id: c.scelta };
            set(c.skill.id, true, sorgente);
          }}
          onCancel={() => setChoosing(null)}
        >
          <p>I suoi dati ci sono anche su altri dispositivi. Quali tenere?</p>
          <fieldset className="choices-sync">
            {[
              ["qui", "Quelli di questo dispositivo"],
              ...choosing.skill.altri.map((d) => [d, `Quelli di ${device(d)}`]),
              ["unisci", "Unisci: per ogni elemento vince l'ultima modifica"],
            ].map(([value, label]) => {
              // Chi sta ancora ricevendo i dati in vigore non può fare da sorgente (qui compreso).
              const busy = choosing.skill.nonPronti.includes(value) || (value === "qui" && partial(choosing.skill));
              return (
                <label key={value} className="check">
                  <input type="radio" name="sorgente" value={value} disabled={busy} checked={choosing.scelta === value} onChange={() => setChoosing({ ...choosing, scelta: value })} />
                  {label}
                  {busy && <span className="help"> (sta ancora ricevendo i dati)</span>}
                </label>
              );
            })}
          </fieldset>
          {choosing.scelta !== "unisci" && <p className="help">Chi viene sostituito fa prima un backup automatico dei suoi dati, che si può reimportare.</p>}
        </Confirm>
      )}
    </section>
  );
}
