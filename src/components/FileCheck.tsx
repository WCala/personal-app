import { useEffect, useRef, useState } from "react";
import { describeChanges } from "../lib/permissions";
import type { Backend, Catalog, CatalogSkill, FileCheck as Check, Installed } from "../lib/types";
import SkillIcon from "./SkillIcon";

type Props = {
  backend: Backend;
  installed: Installed[];
  /** Opens the skill's card in the catalog, where an update or another repository is confirmed. */
  onOpenCatalog: (id: string) => void;
};

const KINDS = [
  ["changed", "File cambiati"],
  ["extra", "File in più"],
  ["missing", "File mancanti"],
] as const;

const count = (n: number, one: string, many: string) => (n === 1 ? `1 ${one}` : `${n} ${many}`);

/**
 * What can be done about a skill whose files differ. The same version again, from the same
 * repository, asking for nothing more: «Reinstalla» (the backend checks it again on what it
 * installs). Anything else goes through the catalog's card, which shows what changes.
 */
function remedy(current: Installed | undefined, entry: CatalogSkill | undefined): "reinstall" | "card" | "stuck" | "gone" {
  if (!entry || !current) return "gone";
  if (entry.originChanged || entry.version !== current.version) return "card";
  const same =
    describeChanges(current.manifest, entry).length === 0 &&
    [...entry.permissions].sort().join() === [...current.manifest.permissions].sort().join() &&
    entry.kind === current.manifest.kind;
  return same ? "reinstall" : "stuck";
}

/**
 * «File delle skill» in the Settings: checks the files of the installed skills against the
 * list made when each was installed, and offers to reinstall the ones that differ. The names
 * of the files come from the disk: they are shown as text, never as HTML.
 */
export default function FileCheck({ backend, installed, onOpenCatalog }: Props) {
  const [checks, setChecks] = useState<Check[] | null>(null);
  const [catalog, setCatalog] = useState<Catalog | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [progress, setProgress] = useState<{ id: string; done: number; total: number } | null>(null);
  const [failed, setFailed] = useState<{ id: string; message: string } | null>(null);
  const button = useRef<HTMLButtonElement>(null);
  // A button that is turned off while it works loses the focus: when a reinstall ends, the
  // focus goes back to that row's button, or to the check if the row no longer has one.
  const refocus = useRef<string | null>(null);
  useEffect(() => {
    if (progress || !refocus.current) return;
    (document.getElementById(`reinstall-${refocus.current}`) ?? button.current)?.focus();
    refocus.current = null;
  }, [progress]);

  const check = async () => {
    setBusy(true);
    setError("");
    setFailed(null);
    try {
      // The catalog only says whether a skill can be reinstalled: without it the check still counts.
      const [found, offered] = await Promise.all([backend.verifySkills(), backend.catalog().catch(() => null)]);
      setChecks(found);
      setCatalog(offered);
    } catch (e) {
      setError(`Il controllo non è riuscito. ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const reinstall = async (id: string) => {
    setFailed(null);
    setProgress({ id, done: 0, total: 1 });
    try {
      await backend.install(id, (done, total) => setProgress({ id, done, total }), false, false, true);
      setChecks(await backend.verifySkills());
    } catch (e) {
      setFailed({ id, message: e instanceof Error ? e.message : String(e) });
    } finally {
      refocus.current = id;
      setProgress(null);
    }
  };

  const summary = () => {
    if (!checks) return "";
    if (checks.length === 0) return "Nessuna skill installata.";
    const of = (state: Check["state"]) => checks.filter((c) => c.state === state).length;
    const parts = [
      of("ok") > 0 && `${of("ok")} a posto`,
      of("differs") > 0 && `${of("differs")} da guardare`,
      of("unknown") > 0 && count(of("unknown"), "non controllabile", "non controllabili"),
    ].filter(Boolean);
    return `${count(checks.length, "skill controllata", "skill controllate")}: ${parts.join(", ")}.`;
  };

  return (
    <section className="field" aria-labelledby="file-check">
      <h2 id="file-check">File delle skill</h2>
      <div className="row file-check-run">
        <button ref={button} type="button" className="btn" onClick={check} disabled={busy || progress !== null}>
          {busy ? "Controllo…" : "Controlla i file delle skill"}
        </button>
      </div>
      <p className="help file-check-help">
        I file scaricati sono già controllati a ogni installazione e aggiornamento. Questo controllo trova file rovinati o cambiati
        sul dispositivo dopo l'installazione; non protegge da un programma che può già scrivere nei dati dell'app.
      </p>
      {error && (
        <p className="notice is-error" role="alert">
          {error}
        </p>
      )}
      <p className="file-check-summary" role="status">
        {summary()}
      </p>
      {checks && checks.length > 0 && (
        <ul className="repos file-check" aria-labelledby="file-check">
          {checks.map((c) => {
            const current = installed.find((s) => s.id === c.id);
            const entry = catalog?.skills.find((s) => s.id === c.id);
            const what = c.state === "differs" ? (catalog ? remedy(current, entry) : "offline") : null;
            return (
              <li key={c.id}>
                <SkillIcon src={current?.icon} name={current?.name ?? c.id} size={28} />
                <div>
                  <strong>{current?.name ?? c.id}</strong>
                  {c.state === "ok" && <small>A posto</small>}
                  {c.state === "unknown" && <small>Non controllabile: installata con una versione precedente dell'app</small>}
                  {c.state === "differs" && (
                    <>
                      {KINDS.filter(([kind]) => c[kind].length > 0).map(([kind, label]) => (
                        <small key={kind}>
                          {label}: {c[kind].join(", ")}
                        </small>
                      ))}
                      {c.more > 0 && <small>e altri {c.more}</small>}
                      {what === "card" && entry && (
                        <small>
                          {entry.originChanged
                            ? `Nel catalogo arriva da un altro repository (${entry.source.label}): installarla da lì va confermato nella scheda.`
                            : `Nel catalogo c'è la versione ${entry.version}: installarla sostituisce i file.`}
                        </small>
                      )}
                      {what === "stuck" && (
                        <small>
                          Nel catalogo questa versione chiede cose diverse da quella installata: non si reinstalla da qui. Disinstalla la skill
                          tenendo i dati, poi installala di nuovo dal catalogo.
                        </small>
                      )}
                      {what === "gone" && <small>Non è più nel catalogo: non si può reinstallare da qui.</small>}
                      {what === "offline" && <small>Il catalogo non si carica: per reinstallare riprova più tardi.</small>}
                      {failed?.id === c.id && (
                        <small className="is-error" role="alert">
                          Reinstallazione non riuscita. {failed.message}
                        </small>
                      )}
                    </>
                  )}
                </div>
                {what === "reinstall" && (
                  <button type="button" id={`reinstall-${c.id}`} className="btn" onClick={() => reinstall(c.id)} disabled={busy || progress !== null} aria-label={progress?.id === c.id ? undefined : `Reinstalla ${current?.name ?? c.id}`}>
                    {progress?.id === c.id ? `Reinstallo… ${progress.done}/${progress.total}` : "Reinstalla"}
                  </button>
                )}
                {what === "card" && (
                  <button type="button" className="btn" onClick={() => onOpenCatalog(c.id)} aria-label={`Apri ${current?.name ?? c.id} nel catalogo`}>
                    Apri nel catalogo
                  </button>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
