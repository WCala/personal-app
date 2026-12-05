import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { BackendError } from "../lib/backend-error";
import { blockNotice, changedNotice, README_UNVERIFIED, sourceSuffix, tileFrom, UNSIGNED_SKILL } from "../lib/catalog-signing";
import { renderReadme } from "../lib/markdown";
import { useBack } from "../lib/useBack";
import { describeChanges, describePermissions, describePlatforms, formatSize } from "../lib/permissions";
import type { Elsewhere } from "../lib/sync";
import { DEFAULT_REGISTRY, type Backend, type Catalog, type CatalogSkill, type Installed } from "../lib/types";
import Confirm from "./Confirm";
import Icon from "./Icon";
import SkillIcon from "./SkillIcon";

const REFRESH_MS = 30_000;

type Props = {
  backend: Backend;
  installed: Installed[];
  origin: { x: number; y: number };
  initialSkill?: string | null;
  onInstall: (
    id: string,
    onProgress: (done: number, total: number) => void,
    allowOriginChange?: boolean,
    withoutAsking?: boolean,
    allowReset?: string,
    fingerprint?: string,
  ) => Promise<void>;
  onOpenSkill: (id: string) => void;
  onOpenSettings: () => void;
  onClose: () => void;
  /** La sincronizzazione c'è: in cima le skill installate sugli altri dispositivi. */
  sync?: boolean;
};

/** L'elenco delle skill del repository. Compare allargandosi dal centro dell'anello. */
export default function SkillMenu(props: Props) {
  const { backend, installed, origin, onClose } = props;
  const [catalog, setCatalog] = useState<Catalog | null>(null);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);
  const [query, setQuery] = useState("");
  const [detail, setDetail] = useState<string | null>(props.initialSkill ?? null);
  const [closing, setClosing] = useState(false);
  const [icons, setIcons] = useState<Record<string, string | null>>({});
  // Le skill installate sui tuoi altri dispositivi (solo dove la sincronizzazione c'è).
  const [elsewhere, setElsewhere] = useState<Elsewhere[]>([]);
  const [adding, setAdding] = useState<Elsewhere | null>(null);
  useEffect(() => {
    if (!props.sync) return;
    backend.syncCall<Elsewhere[]>("sync_elsewhere").then(setElsewhere, () => setElsewhere([]));
  }, [backend, props.sync]);
  const asked = useRef(new Set<string>());
  const panel = useRef<HTMLDivElement>(null);

  // `fresh`: take the new answer even if the catalog files did not change. After an
  // install, what the catalog says about this device (originChanged) did change. An answer
  // to an older load, arriving after a newer one, is dropped.
  const loads = useRef(0);
  const load = useCallback(
    async (quiet: boolean, fresh = false) => {
      const mine = ++loads.current;
      if (!quiet) setLoading(true);
      try {
        const next = await backend.catalog();
        if (mine !== loads.current) return;
        setCatalog((prev) => (prev && !next.changed && !fresh ? prev : next));
        setError("");
      } catch (e) {
        // Durante un aggiornamento in sottofondo teniamo l'elenco che c'è già.
        if (!quiet) setError(e instanceof Error ? e.message : String(e));
      } finally {
        setLoading(false);
      }
    },
    [backend],
  );

  // Il catalogo si ricarica da solo finché il menù è aperto.
  useEffect(() => {
    load(false);
    const timer = setInterval(() => {
      if (!document.hidden) load(true);
    }, REFRESH_MS);
    const onVisible = () => !document.hidden && load(true);
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [load]);

  useEffect(() => {
    for (const s of catalog?.skills ?? []) {
      const key = `${s.id}@${s.version}`;
      if (asked.current.has(key)) continue;
      asked.current.add(key);
      backend
        .catalogIcon(s.id)
        .then((src) => setIcons((m) => ({ ...m, [s.id]: src })))
        .catch(() => {});
    }
  }, [catalog, backend]);

  const close = useCallback(() => {
    setClosing(true);
    const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    setTimeout(onClose, reduce ? 0 : 300);
  }, [onClose]);

  // «Indietro» di Android fa ciò che fa Esc: dalla scheda torna all'elenco, dall'elenco chiude.
  // Due cose aperte, quindi due passi: prima il catalogo, sopra la scheda.
  useBack(!closing, close);
  useBack(detail !== null && !closing, () => setDetail(null));

  useEffect(() => {
    panel.current?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || document.querySelector("dialog[open]")) return;
      if (detail) setDetail(null);
      else close();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [detail, close]);

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    const all = catalog?.skills ?? [];
    return q ? all.filter((s) => (s.name + " " + s.description).toLowerCase().includes(q)) : all;
  }, [catalog, query]);

  const selected = detail ? catalog?.skills.find((s) => s.id === detail) : undefined;

  return (
    <div
      ref={panel}
      className={"menu" + (closing ? " is-closing" : "")}
      style={{ "--ox": `${origin.x}px`, "--oy": `${origin.y}px` } as React.CSSProperties}
      role="dialog"
      aria-modal="true"
      aria-label="Skill disponibili"
      tabIndex={-1}
    >
      <header className="menu-bar">
        {detail ? (
          <button type="button" className="icon-btn" onClick={() => setDetail(null)} aria-label="Torna all'elenco">
            <Icon name="back" />
          </button>
        ) : (
          <span className="menu-spacer" />
        )}
        <h1>{selected ? selected.name : "Skill disponibili"}</h1>
        <button type="button" className="icon-btn" onClick={close} aria-label="Chiudi">
          <Icon name="close" />
        </button>
      </header>

      {detail && selected ? (
        <SkillDetail
          key={selected.id}
          skill={selected}
          icon={icons[selected.id]}
          current={installed.find((i) => i.id === selected.id)}
          backend={backend}
          onInstall={async (...args) => {
            // Also after a refusal, the card shows the catalog as it is now (`catalogChanged`).
            try {
              await props.onInstall(...args);
            } finally {
              void load(true, true);
            }
          }}
          onOpenSkill={props.onOpenSkill}
        />
      ) : (
        <div className="menu-body">
          <div className="menu-tools">
            <label className="search">
              <Icon name="search" size={18} />
              <input
                type="search"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="Cerca una skill"
                aria-label="Cerca una skill"
              />
            </label>
            <button type="button" className="btn btn-quiet" onClick={() => load(false)} disabled={loading}>
              <Icon name="refresh" size={18} /> Aggiorna
            </button>
          </div>

          {error ? (
            <div className="empty">
              <h2>Il catalogo non si carica</h2>
              <p>{error}</p>
              <div className="row">
                <button type="button" className="btn btn-primary" onClick={() => load(false)}>
                  Riprova
                </button>
                <button type="button" className="btn" onClick={props.onOpenSettings}>
                  Apri le Impostazioni
                </button>
              </div>
            </div>
          ) : !catalog ? (
            <p className="hint" role="status">Carico le skill dal repository…</p>
          ) : visible.length === 0 ? (
            <div className="empty">
              <h2>{query ? "Nessuna skill con questo nome" : "Nessuna skill da mostrare"}</h2>
              <p>{query ? "Prova con un'altra parola." : "Quando un repository pubblica una skill, compare qui."}</p>
            </div>
          ) : (
            <>
            {elsewhere.filter((e) => !catalog.skills.some((s) => s.id === e.id)).map((e) => (
              <p key={e.id} className="notice elsewhere">
                «{e.id}» è installata su {e.dispositivo}
                {!e.repository
                  ? ", da un repository che non si può proporre."
                  : e.repositoryQui
                    ? `, dal repository ${e.repository}, che qui c'è ma non la pubblica.`
                    : `, dal repository ${e.repository}, che qui non c'è.`}{" "}
                {e.repository && !e.repositoryQui && (
                  <button type="button" className="btn btn-quiet" onClick={() => setAdding(e)}>
                    Aggiungi il repository
                  </button>
                )}
              </p>
            ))}
            <ul className="tiles">
              {[...visible].sort((a, b) => Number(elsewhere.some((e) => e.id === b.id)) - Number(elsewhere.some((e) => e.id === a.id))).map((s, i) => {
                const mine = installed.find((x) => x.id === s.id);
                return (
                  <li key={s.id} style={{ "--i": Math.min(i, 12) } as React.CSSProperties}>
                    <button type="button" className="tile" onClick={() => setDetail(s.id)}>
                      <SkillIcon src={icons[s.id]} name={s.name} filled={!!mine} />
                      <strong>{s.name}</strong>
                      <span className="tile-text">{s.description}</span>
                      <span className="tile-from">{tileFrom(s)}</span>
                      {s.originChanged ? (
                        <span className="tag">Da un altro repository</span>
                      ) : mine ? (
                        <span className="tag is-on">
                          <Icon name="check" size={14} />
                          {mine.version !== s.version ? "Aggiornamento disponibile" : "Installata"}
                        </span>
                      ) : !s.supported ? (
                        <span className="tag">Non disponibile qui</span>
                      ) : elsewhere.find((e) => e.id === s.id) ? (
                        <span className="tag">Installata su {elsewhere.find((e) => e.id === s.id)!.dispositivo}</span>
                      ) : null}
                    </button>
                  </li>
                );
              })}
            </ul>
            </>
          )}

          {catalog && (
            <div className="menu-source">
              <p>
                {catalog.sources.length === 1 ? "Dal repository " : "Dai repository "}
                {catalog.sources.filter((x) => x.ok).map((x) => x.label + sourceSuffix(x)).join(", ") || "(nessuno raggiungibile)"}
              </p>
              {catalog.sources.filter((x) => !x.ok).map((x) => {
                const b = blockNotice(x);
                return b ? (
                  <p key={x.label} className="notice is-error">
                    {b.text}
                    {b.openSettings && (
                      <>
                        {" "}
                        <button type="button" className="btn btn-quiet" onClick={props.onOpenSettings}>Apri le Impostazioni</button>
                      </>
                    )}
                  </p>
                ) : (
                  <p key={x.label} className="notice is-error">
                    {x.label} non si carica. {x.error}
                  </p>
                );
              })}
              {catalog.notes.length > 0 && (
                <details>
                  <summary>
                    {catalog.notes.length === 1 ? "1 skill ignorata" : `${catalog.notes.length} skill ignorate`}
                  </summary>
                  <ul>
                    {catalog.notes.map((n) => (
                      <li key={n}>{n}</li>
                    ))}
                  </ul>
                </details>
              )}
            </div>
          )}
        </div>
      )}
      {adding?.repository && (
        <Confirm
          title="Aggiungere questo repository?"
          confirmLabel="Aggiungi"
          onConfirm={async () => {
            const repo = adding.repository!;
            setAdding(null);
            try {
              const s = await backend.settings();
              // Mai toccato: l'elenco è quello predefinito, che resta.
              const list = s.registries ?? [DEFAULT_REGISTRY];
              if (!list.includes(repo)) await backend.setSettings({ registries: [...list, repo] });
              load(false);
            } catch (e) {
              setError(e instanceof Error ? e.message : String(e));
            }
          }}
          onCancel={() => setAdding(null)}
        >
          <p>Da qui arriva «{adding.id}», installata su {adding.dispositivo}:</p>
          <p className="path">{adding.repository}</p>
          <p className="help">Aggiungi un repository solo se ti fidi di chi lo pubblica: le sue skill compariranno nel catalogo.</p>
        </Confirm>
      )}
    </div>
  );
}

type DetailProps = {
  skill: CatalogSkill;
  icon: string | null | undefined;
  current: Installed | undefined;
  backend: Backend;
  onInstall: Props["onInstall"];
  onOpenSkill: (id: string) => void;
};

function SkillDetail({ skill, icon, current, backend, onInstall, onOpenSkill }: DetailProps) {
  const [readme, setReadme] = useState<string | null>(null);
  const [progress, setProgress] = useState<{ done: number; total: number } | null>(null);
  const [error, setError] = useState("");
  // The catalog changed under this card: the install was refused (`catalogChanged`).
  const [changed, setChanged] = useState(false);
  // The catalog signs this skill's description and it does not match: it is not shown.
  const [unverified, setUnverified] = useState(false);
  const action = useRef<HTMLButtonElement>(null);
  // A README link the app did not open, and why (`open_external`).
  const [linkError, setLinkError] = useState("");
  const [asking, setAsking] = useState(false);
  const asks = describePermissions(skill);
  // The catalog reloads by itself: if this skill changes while the question is open (another
  // version, or one that wipes the data), the question closes instead of changing under the
  // finger. The backend checks again what it installs.
  const asked = useRef("");
  const shown = `${skill.version}|${skill.resetsData}|${asks.join("|")}|${skill.originChanged}`;
  useEffect(() => {
    if (asking && asked.current !== shown) setAsking(false);
  }, [asking, shown]);
  const ask = () => {
    asked.current = shown;
    setAsking(true);
  };

  useEffect(() => {
    let alive = true;
    // A new version is checked again: the notice of the one before does not stay.
    setUnverified(false);
    backend
      .catalogDetail(skill.id)
      .then((d) => {
        if (!alive) return;
        setUnverified(!!d.readmeUnverified);
        setReadme(d.readme ? renderReadme(d.readme, d.baseUrl) : "");
      })
      .catch(() => alive && setReadme(""));
    return () => {
      alive = false;
    };
  }, [backend, skill.id, skill.version]);

  // The focus stays on the button the user touched.
  useEffect(() => {
    if (changed) action.current?.focus();
  }, [changed]);

  // Una skill con lo stesso id ma di un altro repository non è un aggiornamento di quella installata.
  const ready = current?.present && current.version === skill.version && !skill.originChanged;
  const isUpdate = !!current?.present && current.version !== skill.version && !skill.originChanged;
  // The label of the download button, when it is there: the notice of a changed catalog names it.
  const downloadLabel = !progress && !ready && skill.supported && !skill.needsApp ? (isUpdate ? `Aggiorna alla ${skill.version}` : "Scarica") : null;
  // What the new version may do that the installed one could not (a looser pace too).
  const changes = isUpdate && current ? describeChanges(current.manifest, skill) : [];

  const install = async (withoutAsking = false) => {
    setAsking(false);
    setError("");
    setChanged(false);
    setProgress({ done: 0, total: 1 });
    try {
      // La conferma mostrata prima del download copre anche il cambio di repository.
      // It also covers the wipe of the skill's data, for the version it named (`resetsData`).
      await onInstall(skill.id, (done, total) => setProgress({ done, total }), !!skill.originChanged, withoutAsking, skill.resetsData ? skill.version : undefined, skill.fingerprint);
    } catch (e) {
      if ((e as BackendError).catalogChanged) setChanged(true);
      else setError(e instanceof Error ? e.message : String(e));
    } finally {
      setProgress(null);
    }
  };

  // I link del README si aprono nel browser di sistema, mai dentro l'app.
  const onReadmeClick = (e: React.MouseEvent) => {
    const a = (e.target as HTMLElement).closest("a");
    if (!a) return;
    e.preventDefault();
    const href = a.getAttribute("href");
    if (href)
      backend.openExternal(href).then(
        () => setLinkError(""),
        (e) => setLinkError(e instanceof Error ? e.message : String(e)),
      );
  };

  return (
    <div className="menu-body detail">
      <div className="detail-head">
        <SkillIcon src={icon} name={skill.name} size={96} filled={!!ready} />
        <div className="detail-title">
          <h2>{skill.name}</h2>
          <p>{skill.description}</p>
          <p className="meta">
            {skill.creator ? `Di ${skill.creator}. ` : ""}Versione {skill.version}, {formatSize(skill.size)}
            {skill.kind === "connector" && ", connettore"}
          </p>
          {skill.signed === false && <p className="notice">{UNSIGNED_SKILL}</p>}
        </div>
        <div className="detail-action">
          {progress ? (
            <button type="button" className="btn btn-primary" disabled>
              Scarico… {progress.done}/{progress.total}
            </button>
          ) : ready ? (
            <button type="button" className="btn btn-primary" onClick={() => onOpenSkill(skill.id)}>
              Apri
            </button>
          ) : !skill.supported ? (
            <button type="button" className="btn" disabled>
              Non disponibile su questo dispositivo
            </button>
          ) : skill.needsApp ? (
            <p className="notice">Serve Personal {skill.needsApp}: aggiorna l'app</p>
          ) : (
            <button
              ref={action}
              type="button"
              className="btn btn-primary"
              // An update that may do nothing more than the installed version asks nothing.
              // The backend checks it again on the version it installs (`withoutAsking`).
              onClick={() => ((asks.length && skill.updatePlan !== "auto") || skill.originChanged || skill.resetsData ? ask() : install(asks.length > 0))}
            >
              <Icon name="download" size={18} /> {downloadLabel}
            </button>
          )}
          {progress && (
            <progress value={progress.done} max={progress.total} aria-label="Avanzamento del download" />
          )}
        </div>
      </div>

      {changed && downloadLabel && <p className="notice" role="status">{changedNotice(downloadLabel)}</p>}
      {error && <p className="notice is-error" role="alert">Download non riuscito. {error}</p>}
      {linkError && <p className="notice is-error" role="alert">{linkError}</p>}

      <div className="detail-cols">
        <article className="prose" onClick={onReadmeClick}>
          {unverified ? (
            <p className="notice">{README_UNVERIFIED}</p>
          ) : readme === null ? (
            <p className="hint">Carico la descrizione…</p>
          ) : readme ? (
            <div dangerouslySetInnerHTML={{ __html: readme }} />
          ) : (
            <p className="hint">Questa skill non ha ancora una descrizione.</p>
          )}
        </article>
        <aside className="facts">
          <h3>Cosa può fare</h3>
          <ul>
            <li>Salvare i propri dati nell'app</li>
            {asks.map((a) => (
              <li key={a}>{a}</li>
            ))}
          </ul>
          <h3>Dove funziona</h3>
          <p>{describePlatforms(skill)}</p>
          <h3>Creata da</h3>
          <p>{skill.creator ?? "Non indicato"}</p>
          <h3>Provenienza</h3>
          <p>
            {skill.source.home ? (
              <a href={skill.source.home} onClick={onReadmeClick}>
                {skill.source.label}
              </a>
            ) : (
              skill.source.label
            )}
          </p>
          {skill.originElsewhere && (
            <p className="help" id="origin-elsewhere">
              Su un altro dispositivo arriva da {skill.originElsewhere}: è solo un'indicazione, qui si installa da {skill.source.label}. I dati passano tra i due solo se il repository è lo stesso.
            </p>
          )}
        </aside>
      </div>

      {asking && (
        <Confirm
          title={skill.resetsData ? `${skill.name} ${skill.version} azzera i suoi dati` : asks.length ? `${skill.name} chiede di:` : `Scaricare ${skill.name} da un altro repository?`}
          confirmLabel={skill.resetsData ? (current ? "Aggiorna e azzera" : "Scarica e azzera") : asks.length ? "Consenti e scarica" : "Scarica"}
          danger={!!skill.resetsData}
          onConfirm={() => install()}
          onCancel={() => setAsking(false)}
        >
          {skill.resetsData && (
            <>
              <p>Impostazioni e contenuti salvati verranno cancellati da questo dispositivo. Non si può annullare.</p>
              <p className="help">
                {current
                  ? "Per tenerne una copia: annulla, poi «Esporta i dati» dal menu della skill."
                  : "Sono i dati che avevi tenuto quando hai disinstallato la skill."}
              </p>
              {asks.length > 0 && <p>{skill.name} chiede di:</p>}
            </>
          )}
          {changes.length > 0 && (
            <>
              <p>Rispetto alla versione installata, la {skill.version} chiede anche di:</p>
              <ul className="asks">
                {changes.map((c) => (
                  <li key={c}>{c}</li>
                ))}
              </ul>
              <p>In tutto:</p>
            </>
          )}
          {asks.length > 0 && (
            <>
              <ul className="asks">
                {asks.map((a) => (
                  <li key={a}>{a}</li>
                ))}
              </ul>
              <p>L'app blocca tutto ciò che non è in questo elenco.</p>
            </>
          )}
          {skill.originChanged && (
            <p className="notice">
              Avevi già usato una skill con questo nome interno, arrivata da {skill.originChanged}. Questa arriva da{" "}
              {skill.source.label} e potrà leggere i dati salvati dall'altra. Continua solo se ti fidi di questo repository.
            </p>
          )}
        </Confirm>
      )}
    </div>
  );
}
