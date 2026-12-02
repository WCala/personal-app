import { useEffect, useRef, useState } from "react";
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
const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/**
 * What can be done about a skill whose files differ. Another version or another repository
 * goes through the catalog's card, which shows what changes. The same version: «Reinstalla»
 * if the backend says the catalog offers the installed one again, file for file
 * (`reinstall`, which `skill_install` checks again); otherwise nothing from here.
 */
function remedy(current: Installed | undefined, entry: CatalogSkill | undefined): "reinstall" | "card" | "stuck" | "gone" {
  if (!entry || !current) return "gone";
  if (entry.originChanged || entry.version !== current.version) return "card";
  return entry.reinstall ? "reinstall" : "stuck";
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
  const working = busy || progress !== null;
  const name = (id: string) => installed.find((s) => s.id === id)?.name ?? id;

  // A button that is turned off while it works loses the focus. When a reinstall ends and
  // the focus is nowhere, it goes back to that row's button, or to the check if the row no
  // longer has one. (The check's own button is never turned off: see below.)
  const refocus = useRef<string | null>(null);
  useEffect(() => {
    if (progress || !refocus.current) return;
    if (document.activeElement === document.body) (document.getElementById(`reinstall-${refocus.current}`) ?? button.current)?.focus();
    refocus.current = null;
  }, [progress]);

  // A skill installed, updated or removed elsewhere (the catalog's card, opened from here):
  // what the rows say is no longer true, so the check is done again.
  // (Not for a reinstall from here, which checks again by itself.)
  const stamp = installed.map((s) => `${s.id}@${s.version}@${s.installedAt}`).join();
  const stale = useRef(false);
  stale.current = checks !== null && progress === null;
  useEffect(() => {
    if (!stale.current) return;
    let alive = true;
    backend
      .verifySkills()
      .then((found) => alive && setChecks(found))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [backend, stamp]);

  const check = async () => {
    if (working) return;
    setBusy(true);
    setError("");
    setFailed(null);
    try {
      const found = await backend.verifySkills();
      // The catalog only says how a skill that differs can be put right: asked only then,
      // and without it the check still counts.
      const offered = found.some((c) => c.state === "differs") ? await backend.catalog().catch(() => null) : null;
      setChecks(found);
      setCatalog(offered);
    } catch (e) {
      setError(`Il controllo non è riuscito. ${message(e)} Riprova.`);
    } finally {
      setBusy(false);
    }
  };

  const reinstall = async (id: string) => {
    setFailed(null);
    setError("");
    setProgress({ id, done: 0, total: 1 });
    try {
      await backend.install(id, (done, total) => setProgress({ id, done, total }), false, false, true);
      // Reinstalled: a check that then fails is not a reinstall that failed.
      await backend
        .verifySkills()
        .then(setChecks)
        .catch((e) => setError(`La skill è stata reinstallata, ma il controllo non è riuscito. ${message(e)} Riprova.`));
    } catch (e) {
      setFailed({ id, message: message(e) });
    } finally {
      refocus.current = id;
      setProgress(null);
    }
  };

  const summary = () => {
    if (progress) return `Reinstallo ${name(progress.id)}…`;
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
    <div className="field">
      <h2>File delle skill</h2>
      <div className="row file-check-run">
        {/* Not `disabled` while it works: the focus would be lost, and with it the place in the page. */}
        <button ref={button} id="file-check-button" type="button" className="btn" onClick={check} aria-disabled={working || undefined}>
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
      {/* Always in the page, also while empty: a screen reader announces what arrives in it. */}
      <p className="file-check-summary" role="status">
        {summary()}
      </p>
      {checks && checks.length > 0 && (
        <ul className="repos file-check" role="list">
          {checks.map((c) => {
            const current = installed.find((s) => s.id === c.id);
            const entry = catalog?.skills.find((s) => s.id === c.id);
            const what = c.state === "differs" ? (catalog ? remedy(current, entry) : "offline") : null;
            const label = name(c.id);
            return (
              <li key={c.id}>
                <SkillIcon src={current?.icon} name={label} size={28} />
                <div>
                  <strong>{label}</strong>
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
                          Nel catalogo questa versione non è più quella installata (chiede altro, o ha altri file): non si reinstalla da qui.
                          Disinstalla la skill tenendo i dati, poi installala di nuovo dal catalogo.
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
                  <button
                    type="button"
                    id={`reinstall-${c.id}`}
                    className="btn"
                    onClick={() => reinstall(c.id)}
                    disabled={working}
                    aria-label={progress?.id === c.id ? undefined : `Reinstalla ${label}`}
                  >
                    {progress?.id === c.id ? `Reinstallo… ${progress.done}/${progress.total}` : "Reinstalla"}
                  </button>
                )}
                {what === "card" && (
                  <button type="button" className="btn" onClick={() => onOpenCatalog(c.id)} disabled={working} aria-label={`Apri nel catalogo: ${label}`}>
                    Apri nel catalogo
                  </button>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
