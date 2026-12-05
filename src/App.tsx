import { useCallback, useEffect, useRef, useState } from "react";
import { DEFAULT_AVATAR, normalizeAvatar } from "./avatar/presets";
import AmbientLights from "./components/AmbientLights";
import Sidebar, { type Section } from "./components/Sidebar";
import SkillHost from "./components/SkillHost";
import SkillMenu from "./components/SkillMenu";
import { enableBack } from "./lib/back";
import { useBack } from "./lib/useBack";
import { backendReady } from "./lib/backend";
import { applyAccent, DEFAULT_ACCENT, isHexColor } from "./lib/color";
import { countryInUse, isCountryCode } from "./lib/countries";
import { DEFAULT_REGISTRY, type AppInfo, type AppUpdate, type AvatarConfig, type Backend, type Installed, type Settings as SettingsData, type StoredSettings } from "./lib/types";
import Home from "./views/Home";
import Profile from "./views/Profile";
import Settings from "./views/Settings";

type View = { name: Section } | { name: "skill"; id: string };
type MenuState = { origin: { x: number; y: number }; skill?: string } | null;
type Loaded = { backend: Backend; info: AppInfo };

const normalizeSettings = (raw: unknown): SettingsData => {
  const r = (raw ?? {}) as Partial<SettingsData> & { registry?: unknown };
  // Le prime versioni salvavano un solo repository, nel campo `registry`. Elenco mai
  // toccato: il catalogo predefinito (stessa regola di `registries_from` nel backend).
  const list = Array.isArray(r.registries)
    ? r.registries
    : typeof r.registry === "string"
      ? [r.registry]
      : [DEFAULT_REGISTRY];
  const registries = [...new Set(list.filter((x): x is string => typeof x === "string").map((x) => x.trim()).filter(Boolean))];
  // Il paese salvato può arrivare da un altro dispositivo: vale solo se è un codice di due lettere.
  return {
    accent: isHexColor(r.accent) ? r.accent : DEFAULT_ACCENT,
    registries,
    country: isCountryCode(r.country) ? r.country : null,
    autoUpdate: r.autoUpdate !== false,
    appUpdates: r.appUpdates !== false,
    appPrereleases: r.appPrereleases !== false,
  };
};

export default function App() {
  const [app, setApp] = useState<Loaded | null>(null);
  const [bootError, setBootError] = useState("");
  const [settings, setSettings] = useState<SettingsData>(normalizeSettings(null));
  const [avatar, setAvatar] = useState<AvatarConfig>(DEFAULT_AVATAR);
  const [installed, setInstalled] = useState<Installed[]>([]);
  const [view, setView] = useState<View>({ name: "home" });
  const [menu, setMenu] = useState<MenuState>(null);
  // The updates left to the user (a new permission, or automatic updates off): id → version.
  const [updates, setUpdates] = useState<Record<string, string>>({});
  // A newer version of the app, and whether «Non ora» has put the notice away until the next start.
  const [appUpdate, setAppUpdate] = useState<AppUpdate | null>(null);
  const [updateLater, setUpdateLater] = useState(false);
  const ring = useRef<HTMLButtonElement>(null);
  // What had the focus when the catalog was opened from the Settings: it takes it back
  // (`closeMenu`). From anywhere else there is none, and the ring takes it as always.
  const menuOpener = useRef<HTMLElement | null>(null);
  const saveTimer = useRef<number>(0);

  const boot = useCallback(async () => {
    setBootError("");
    try {
      const backend = await backendReady;
      const [info, s, p, list] = await Promise.all([
        backend.info(),
        backend.settings(),
        backend.getDoc("app", "profile", "main"),
        backend.installed(),
      ]);
      const loaded = normalizeSettings(s);
      applyAccent(loaded.accent);
      setSettings(loaded);
      setAvatar(normalizeAvatar((p as { avatar?: unknown } | null)?.avatar));
      setInstalled(list);
      // «Indietro» di Android: solo lì, dove senza questo chiuderebbe sempre l'app.
      if (info.platform === "android") enableBack();
      setApp({ backend, info });
    } catch (e) {
      setBootError(e instanceof Error ? e.message : String(e));
    }
  }, []);

  useEffect(() => {
    boot();
  }, [boot]);

  // Skill updates, in the background: at start with the catalog read again (one request per
  // repository), and with the catalog already read whenever a skill closes, because an open
  // skill is never updated. Nothing waits for it.
  const checkUpdates = useCallback(
    (refresh: boolean) => {
      app?.backend
        .skillsUpdate(refresh)
        .then((r) => setUpdates(Object.fromEntries(r.map((u) => [u.id, u.version]))))
        .catch(() => {});
    },
    [app],
  );
  useEffect(() => checkUpdates(true), [checkUpdates]);
  const wasSkill = useRef(false);
  useEffect(() => {
    if (wasSkill.current && view.name !== "skill") checkUpdates(false);
    wasSkill.current = view.name === "skill";
  }, [view.name, checkUpdates]);

  // The app's own updates, in the background: at start (the backend asks GitHub at most once
  // a day and once per run), and again from what it has saved when one of the two choices
  // changes. Nothing waits for it, and an error shows nothing.
  useEffect(() => {
    app?.backend
      .appUpdateCheck()
      .then(setAppUpdate)
      .catch(() => {});
  }, [app, settings.appUpdates, settings.appPrereleases]);

  // Quando l'archivio cambia (oggi da qui, domani anche da un altro dispositivo)
  // l'interfaccia rilegge ciò che mostra.
  useEffect(() => {
    if (!app) return;
    return app.backend.onStoreChanged(async (c) => {
      // Le skill installate sono di questo dispositivo: stanno in `local`, non in `app`.
      if (c.ns === "local" && c.collection === "installed") setInstalled(await app.backend.installed());
      // Colore e paese in `app`, i repository in `local`: le legge il backend.
      if (c.collection === "settings" && (c.ns === "app" || c.ns === "local")) {
        const next = normalizeSettings(await app.backend.settings());
        setSettings((prev) => (JSON.stringify(prev) === JSON.stringify(next) ? prev : (applyAccent(next.accent), next)));
      }
      if (c.ns !== "app") return;
      if (c.collection === "profile") {
        const doc = await app.backend.getDoc<{ avatar?: unknown }>("app", "profile", "main");
        const next = normalizeAvatar(doc?.avatar);
        setAvatar((prev) => (JSON.stringify(prev) === JSON.stringify(next) ? prev : next));
      }
    });
  }, [app]);

  const changeSettings = useCallback(
    async (patch: Partial<SettingsData>) => {
      const next = { ...settings, ...patch };
      setSettings(next);
      applyAccent(next.accent);
      // Senza una scelta il paese non si salva (null lo toglie): ogni dispositivo usa il suo.
      try {
        // Solo i campi cambiati: gli altri documenti (colore, paese) non si riscrivono, così
        // non coprono una scelta fatta su un altro dispositivo.
        const changed: Partial<StoredSettings> = {};
        if ("accent" in patch) changed.accent = next.accent;
        if ("registries" in patch) changed.registries = next.registries;
        if ("country" in patch) changed.country = next.country ?? null;
        if ("autoUpdate" in patch) changed.autoUpdate = next.autoUpdate;
        if ("appUpdates" in patch) changed.appUpdates = next.appUpdates;
        if ("appPrereleases" in patch) changed.appPrereleases = next.appPrereleases;
        await app!.backend.setSettings(changed);
      } catch (e) {
        // Non salvato: l'interfaccia torna a ciò che c'è nell'archivio, che è ciò che vedono le skill.
        const saved = normalizeSettings(await app!.backend.settings().catch(() => null));
        setSettings(saved);
        applyAccent(saved.accent);
        throw e;
      }
    },
    [app, settings],
  );

  const changeAvatar = useCallback(
    (next: AvatarConfig) => {
      setAvatar(next);
      window.clearTimeout(saveTimer.current);
      saveTimer.current = window.setTimeout(() => app!.backend.putDoc("app", "profile", "main", { avatar: next }), 250);
    },
    [app],
  );

  const install = useCallback(
    async (id: string, onProgress: (done: number, total: number) => void, allowOriginChange = false, withoutAsking = false, allowReset?: string, fingerprint?: string) => {
      await app!.backend.install(id, onProgress, allowOriginChange, withoutAsking, false, allowReset, fingerprint);
      setUpdates(({ [id]: _done, ...rest }) => rest);
      setInstalled(await app!.backend.installed());
    },
    [app],
  );

  const closeMenu = useCallback(() => {
    setMenu(null);
    // The row's button may be gone with the problem it was there for: then the check's own.
    const opener = menuOpener.current?.isConnected ? menuOpener.current : document.getElementById("file-check-button");
    (opener ?? ring.current)?.focus();
    menuOpener.current = null;
  }, []);

  // Da Profilo e Impostazioni «Indietro» riporta alla Home; dalla Home chiude l'app.
  useBack(view.name === "profile" || view.name === "settings", () => setView({ name: "home" }));

  if (bootError) {
    return (
      <main className="boot">
        <h1>L'app non si è avviata</h1>
        <p>{bootError}</p>
        <button type="button" className="btn btn-primary" onClick={boot}>
          Riprova
        </button>
      </main>
    );
  }
  if (!app) return <main className="boot" aria-busy="true" />;

  const { backend, info } = app;
  const skill = view.name === "skill" ? installed.find((s) => s.id === view.id) : undefined;
  const centre = () => ({ x: window.innerWidth / 2, y: window.innerHeight / 2 });

  return (
    <div className="app">
      <Sidebar current={view.name === "skill" ? null : view.name} onSelect={(name) => setView({ name })} />
      <main className={"main" + (skill ? " is-skill" : "")}>
        {!skill && <AmbientLights />}
        {skill ? (
          <SkillHost
            // Il paese entra nella chiave: se cambia mentre la skill è aperta, il riquadro riparte.
            key={`${skill.id}:${countryInUse(settings.country, info.deviceCountry)}`}
            skill={skill}
            info={info}
            backend={backend}
            accent={settings.accent}
            onBack={() => setView({ name: "home" })}
            onDownload={() => setMenu({ origin: centre(), skill: skill.id })}
            update={updates[skill.id]}
            onUpdate={() => {
              // Never while it is open: back Home, then its card in the catalog.
              setView({ name: "home" });
              setMenu({ origin: centre(), skill: skill.id });
            }}
            onUninstall={async (deleteData) => {
              await backend.uninstall(skill.id, deleteData);
              setInstalled(await backend.installed());
              setView({ name: "home" });
            }}
          />
        ) : view.name === "profile" ? (
          <Profile avatar={avatar} accent={settings.accent} onChange={changeAvatar} />
        ) : view.name === "settings" ? (
          <Settings
            settings={settings}
            info={info}
            backend={backend}
            installed={installed}
            onChange={changeSettings}
            onOpenCatalog={(id) => {
              menuOpener.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
              setMenu({ origin: centre(), skill: id });
            }}
          />
        ) : (
          <Home
            avatar={avatar}
            accent={settings.accent}
            installed={installed}
            updates={updates}
            appUpdate={updateLater ? null : appUpdate}
            onAppUpdateOpen={() => backend.appUpdateOpen()}
            onAppUpdateLater={() => {
              setUpdateLater(true);
              ring.current?.focus();
            }}
            ringRef={ring}
            onOpenMenu={(origin) => setMenu({ origin })}
            onOpenSkill={(id) => setView({ name: "skill", id })}
          />
        )}
      </main>

      {menu && (
        <SkillMenu
          backend={backend}
          installed={installed}
          origin={menu.origin}
          initialSkill={menu.skill}
          onInstall={install}
          sync={app.info.sync}
          onOpenSkill={(id) => {
            setMenu(null);
            setView({ name: "skill", id });
          }}
          onOpenSettings={() => {
            setMenu(null);
            setView({ name: "settings" });
          }}
          onClose={closeMenu}
        />
      )}
    </div>
  );
}
