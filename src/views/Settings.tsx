import { Component, Fragment, lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import Confirm from "../components/Confirm";
import FileCheck from "../components/FileCheck";
import SiteData from "../components/SiteData";
import SkillIcon from "../components/SkillIcon";
import { ACCENTS } from "../lib/color";
import { describeSource, trustBox } from "../lib/catalog-signing";
import { COUNTRIES, countryInUse, countryName } from "../lib/countries";
import type { AppInfo, Backend, Installed, Settings as SettingsData, SourceStatus } from "../lib/types";
import Devices from "./Devices";
import SkillSettings from "./SkillSettings";
import SyncSkills from "./SyncSkills";
import { useBack } from "../lib/useBack";
import LicensesShell from "./LicensesShell";

// Loaded when opened: the page and its data stay out of the first chunk.
const Licenses = lazy(() => import("./Licenses"));

// A chunk that fails to load would unmount the whole app: the failure stays on this page.
class LicensesBoundary extends Component<{ children: React.ReactNode }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  render() {
    if (!this.state.failed) return this.props.children;
    return (
      <p className="notice is-error" role="alert">
        Non riesco ad aprire la pagina delle licenze. Chiudi l'app e riaprila, poi riprova.
      </p>
    );
  }
}

type Props = {
  settings: SettingsData;
  info: AppInfo;
  backend: Backend;
  installed: Installed[];
  onChange: (patch: Partial<SettingsData>) => Promise<void>;
  /** Opens a skill's card in the catalog. */
  onOpenCatalog: (id: string) => void;
};

const PLATFORMS: Record<string, string> = { windows: "Windows", linux: "Linux", macos: "macOS", android: "Android", browser: "Anteprima nel browser" };

export default function Settings({ settings, info, backend, installed, onChange, onOpenCatalog }: Props) {
  // La skill di cui si stanno guardando le impostazioni, se una è aperta.
  const [openSkill, setOpenSkill] = useState<string | null>(null);
  // «Dispositivi» o «Sincronizzazioni», se una delle due è aperta.
  const [openSync, setOpenSync] = useState<"devices" | "skills" | null>(null);
  useBack(openSync !== null, () => setOpenSync(null));
  const [openLicenses, setOpenLicenses] = useState(false);
  const closeLicenses = () => setOpenLicenses(false);
  useBack(openLicenses, closeLicenses);
  // Back from the licenses page the focus returns to its button.
  const wasLicenses = useRef(false);
  useEffect(() => {
    if (openLicenses) wasLicenses.current = true;
    else if (wasLicenses.current) document.getElementById("open-licenses")?.focus();
  }, [openLicenses]);
  const [countryError, setCountryError] = useState("");
  const [updatesError, setUpdatesError] = useState("");
  // One of the two choices about the app's own updates: if it is not saved, the box goes
  // back by itself, and the reason is said.
  const chooseUpdates = async (patch: Partial<SettingsData>) => {
    setUpdatesError("");
    try {
      await onChange(patch);
    } catch (err) {
      setUpdatesError(`L'impostazione non è stata salvata. ${err instanceof Error ? err.message : String(err)} Riprova.`);
    }
  };
  // Dalle impostazioni di una skill «Indietro» di Android riporta alle Impostazioni.
  useBack(openSkill !== null, () => setOpenSkill(null));
  // Tornando dalle impostazioni di una skill il fuoco riprende dal suo bottone.
  const lastSkill = useRef<string | null>(null);
  useEffect(() => {
    if (openSkill) lastSkill.current = openSkill;
    else if (lastSkill.current) document.getElementById(`skill-link-${lastSkill.current}`)?.focus();
  }, [openSkill]);

  const chooseCountry = async (country: string | null) => {
    setCountryError("");
    try {
      await onChange({ country });
    } catch (err) {
      setCountryError(`Il paese non è stato salvato. ${err instanceof Error ? err.message : String(err)}`);
    }
  };
  const [draft, setDraft] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [status, setStatus] = useState<SourceStatus[] | null>(null);
  const [trusting, setTrusting] = useState<{ label: string; key: string; title: string } | null>(null);
  const [trustError, setTrustError] = useState("");
  // After «Fidati» the box and its button are gone: the focus goes back to the list.
  const repoList = useRef<HTMLUListElement>(null);

  // Lo stato di ogni repository: quante skill pubblica, o perché non si carica.
  const check = useCallback(async () => {
    try {
      setStatus((await backend.catalog()).sources);
    } catch {
      setStatus([]);
    }
  }, [backend]);

  useEffect(() => {
    check();
  }, [check, settings.registries]);

  const add = async (e: React.FormEvent) => {
    e.preventDefault();
    const value = draft.trim();
    if (!value) return;
    if (settings.registries.includes(value)) {
      setError("Questo repository è già nell'elenco.");
      return;
    }
    setBusy(true);
    setError("");
    try {
      await onChange({ registries: [...settings.registries, value] });
      setDraft("");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const remove = (value: string) => onChange({ registries: settings.registries.filter((r) => r !== value) });

  // Con PERSONAL_REGISTRY (o nell'anteprima) l'elenco non viene dalle Impostazioni: mostriamo quello in uso.
  const rows = info.registryLocked
    ? (status ?? []).map((s) => ({ value: s.label, status: s as SourceStatus | undefined }))
    : settings.registries.map((value, i) => ({ value, status: status?.[i] }));

  // Solo le skill che dichiarano impostazioni e hanno i file qui: i controlli si fanno sul manifest installato.
  const withSettings = installed.filter((s) => s.present && (info.settingsPages === true || (s.manifest.settings?.length ?? 0) > 0));
  const skill = withSettings.find((s) => s.id === openSkill);
  if (skill) return <SkillSettings key={skill.id} skill={skill} backend={backend} deviceSettings={info.deviceSettings === true} pages={info.settingsPages === true} onBack={() => setOpenSkill(null)} />;
  if (openSync === "devices") return <Devices backend={backend} dev={import.meta.env.DEV} installed={installed} onBack={() => setOpenSync(null)} />;
  if (openSync === "skills") return <SyncSkills backend={backend} installed={installed} onBack={() => setOpenSync(null)} />;

  if (openLicenses)
    return (
      <LicensesShell onBack={closeLicenses}>
        <LicensesBoundary>
          <Suspense
            fallback={
              <p className="help">Carico le licenze…</p>
            }
          >
            <Licenses />
          </Suspense>
        </LicensesBoundary>
      </LicensesShell>
    );

  return (
    <section className="page settings">
      <h1>Impostazioni</h1>

      <fieldset className="field">
        <legend>Colore delle luci</legend>
        <p className="help">Vale per le luci agli angoli, l'anello e i bottoni, anche dentro le skill.</p>
        <div className="swatches">
          {ACCENTS.map((a) => (
            <button
              key={a.value}
              type="button"
              className="swatch is-large"
              style={{ background: a.value }}
              aria-label={a.name}
              title={a.name}
              aria-pressed={settings.accent.toLowerCase() === a.value}
              onClick={() => onChange({ accent: a.value })}
            />
          ))}
          <label className="swatch is-large is-custom" title="Un altro colore">
            <input type="color" value={settings.accent} onChange={(e) => onChange({ accent: e.target.value })} aria-label="Un altro colore" />
          </label>
        </div>
      </fieldset>

      <div className="field">
        <label htmlFor="country">Paese</label>
        <p className="help">
          Le skill che installi possono leggerlo, per mostrarti ciò che vale dove vivi. L'app non usa la tua posizione:
          parte dalla lingua del dispositivo, e puoi cambiarlo qui.
        </p>
        <select id="country" value={settings.country ?? ""} onChange={(e) => chooseCountry(e.target.value || null)}>
          <option value="">Quello del dispositivo ({countryName(countryInUse(null, info.deviceCountry))})</option>
          {settings.country && !COUNTRIES.some((c) => c.code === settings.country) && (
            <option value={settings.country}>{countryName(settings.country)}</option>
          )}
          {COUNTRIES.map((c) => (
            <option key={c.code} value={c.code}>
              {c.name}
            </option>
          ))}
        </select>
        {countryError && (
          <p className="notice is-error" role="alert">
            {countryError}
          </p>
        )}
      </div>

      <form className="field" onSubmit={add}>
        <label htmlFor="registry">Repository delle skill</label>
        <p className="help">
          L'app somma le skill di tutti i repository in elenco. Scrivi un repository GitHub come{" "}
          <code>proprietario/repo</code> (per un ramo diverso da main, <code>proprietario/repo@ramo</code>). Aggiungi solo
          repository di cui ti fidi: decidono quali skill ti vengono proposte.
        </p>

        {rows.length > 0 ? (
          <>
          <ul className="repos" ref={repoList} tabIndex={-1}>
            {rows.map(({ value, status: s }) => {
              const box = s ? trustBox(s) : null;
              return (
                <li key={value}>
                  <div>
                    {value}
                    {s && <small className={s.ok ? "" : "is-error"}>{describeSource(s)}</small>}
                    {box && (
                      <div className="notice">
                        <p><strong>{box.title}</strong></p>
                        <p>{box.text}</p>
                        {box.keys.map((k) => (
                          <Fragment key={k.label}>
                            <p className="help">{k.label}</p>
                            <p className="catalog-key">{k.key}</p>
                          </Fragment>
                        ))}
                        <button type="button" className="btn" onClick={() => setTrusting({ label: s!.label, key: box.key, title: box.confirmTitle })}>{box.button}</button>
                      </div>
                    )}
                  </div>
                  {!info.registryLocked && (
                    <button type="button" className="btn btn-quiet" onClick={() => remove(value)} aria-label={`Togli ${value}`}>
                      Togli
                    </button>
                  )}
                </li>
              );
            })}
          </ul>
          {trustError && <p className="notice is-error" role="alert">{trustError}</p>}
          </>
        ) : (
          <p className="notice">Nessun repository: aggiungine uno per vedere le skill.</p>
        )}

        {info.registryLocked ? (
          <p className="help">
            {info.platform === "browser"
              ? "Nell'anteprima nel browser il catalogo è la prima cartella indicata in PERSONAL_REGISTRY, oppure un catalogo vuoto."
              : "L'elenco è fissato dalla variabile PERSONAL_REGISTRY con cui hai avviato l'app."}
          </p>
        ) : (
          <div className="row">
            <input
              id="registry"
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              placeholder="proprietario/repo"
              spellCheck={false}
              autoCapitalize="off"
            />
            <button type="submit" className="btn btn-primary" disabled={busy || !draft.trim()}>
              Aggiungi
            </button>
          </div>
        )}
        {error && (
          <p className="notice is-error" role="alert">
            {error}
          </p>
        )}
      </form>

      {/* Only where the app knows which skill is open, so it never updates that one. */}
      {info.openSkillOnly && (
        <div className="field">
          <h2>Aggiornamenti delle skill</h2>
          <label className="check">
            <input type="checkbox" checked={settings.autoUpdate} onChange={(e) => onChange({ autoUpdate: e.target.checked })} />
            Aggiorna le skill da sole
          </label>
          <p className="help">
            Solo quando la versione nuova arriva dallo stesso repository e non chiede permessi nuovi, e mai mentre la skill è aperta.
            Altrimenti trovi «Aggiorna» nella skill e nel catalogo.
          </p>
        </div>
      )}

      {/* Only where it can be tried (Linux and Android). */}
      {info.appUpdates && (
        <div className="field">
          <h2>Aggiornamenti dell'app</h2>
          <label className="check">
            <input
              type="checkbox"
              checked={settings.appUpdates}
              aria-describedby="app-updates-help"
              onChange={(e) => chooseUpdates({ appUpdates: e.target.checked })}
            />
            Controlla gli aggiornamenti dell'app
          </label>
          <p className="help" id="app-updates-help">
            All'avvio, al massimo una volta al giorno. GitHub riceve l'indirizzo IP del dispositivo e la versione dell'app.
          </p>
          {/* A stable version is never told about trial ones: the choice exists only on a trial version. */}
          {info.trial && (
            <>
              <label className="check">
                <input
                  type="checkbox"
                  checked={settings.appPrereleases}
                  disabled={!settings.appUpdates}
                  aria-describedby="app-prereleases-help"
                  onChange={(e) => chooseUpdates({ appPrereleases: e.target.checked })}
                />
                Avvisa anche delle versioni di prova
              </label>
              <p className="help" id="app-prereleases-help">
                La {info.version} è una versione di prova. Se la togli, l'app ti avvisa solo delle versioni stabili.
                {!settings.appUpdates && " Vale solo con il controllo degli aggiornamenti acceso."}
              </p>
            </>
          )}
          {updatesError && (
            <p className="notice is-error" role="alert">
              {updatesError}
            </p>
          )}
        </div>
      )}

      {withSettings.length > 0 && (
        <div className="field">
          <h2>Impostazioni delle skill</h2>
          <p className="help">Ogni skill può avere le sue. Le tiene l'app: qui non gira codice delle skill.</p>
          <div className="skill-links">
            {withSettings.map((s) => (
              <button key={s.id} id={`skill-link-${s.id}`} type="button" className="btn" onClick={() => setOpenSkill(s.id)}>
                <SkillIcon src={s.icon} name={s.name} size={28} />
                {s.name}
              </button>
            ))}
          </div>
        </div>
      )}

      {info.fileCheck && <FileCheck backend={backend} installed={installed} onOpenCatalog={onOpenCatalog} />}
      {info.site && <SiteData backend={backend} />}

      <div className="field">
        <h2>Sincronizzazione tra dispositivi</h2>
        {info.syncPages ? (
          <>
            <p className="help">Telefono e PC sulla stessa Wi-Fi si scambiano i dati, cifrati, senza un server.</p>
            <div className="skill-links">
              <button type="button" id="open-devices" className="btn" onClick={() => setOpenSync("devices")}>
                Dispositivi
              </button>
              <button type="button" id="open-sync-skills" className="btn" onClick={() => setOpenSync("skills")} disabled={!info.sync}>
                Sincronizzazioni
              </button>
            </div>
          </>
        ) : (
          <p className="help">
            Non ancora attiva in questa versione. I dati sono già salvati in un formato pronto per essere sincronizzati.
          </p>
        )}
      </div>

      <div className="field">
        <h2>Questo dispositivo</h2>
        <dl className="facts-list">
          <dt>Sistema</dt>
          <dd>{PLATFORMS[info.platform] ?? info.platform}</dd>
          <dt>Versione dell'app</dt>
          <dd>{info.version}</dd>
          <dt>Codice del dispositivo</dt>
          <dd>{info.deviceId}</dd>
          <dt>Caratteri</dt>
          <dd>Bricolage Grotesque e Figtree, SIL Open Font License 1.1</dd>
          <dt>Licenze</dt>
          <dd>
            Personal e i componenti che contiene
            <div className="open-licenses-row">
              <button type="button" id="open-licenses" className="btn" onClick={() => setOpenLicenses(true)}>
                Apri
              </button>
            </div>
          </dd>
        </dl>
      </div>
      {trusting && (
        <Confirm
          title={trusting.title}
          confirmLabel="Fidati"
          onConfirm={async () => {
            const t = trusting;
            setTrusting(null);
            setTrustError("");
            try {
              await backend.catalogTrustKey(t.label, t.key);
            } catch (err) {
              setTrustError(err instanceof Error ? err.message : String(err));
            }
            await check();
            repoList.current?.focus();
          }}
          onCancel={() => setTrusting(null)}
        >
          <p className="catalog-key">{trusting.key}</p>
        </Confirm>
      )}
    </section>
  );
}
