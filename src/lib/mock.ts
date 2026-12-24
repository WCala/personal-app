// Backend finto per l'anteprima nel browser (`npm run dev` senza Tauri).
// Legge il catalogo da /demo-registry (la prima cartella di PERSONAL_REGISTRY, oppure un
// catalogo vuoto: vedi vite.config.ts) e tiene i dati in localStorage. Serve a lavorare
// sull'interfaccia; i controlli veri (impronte dei file, permessi, isolamento) stanno nel
// backend Rust.

import { DEFAULT_REGISTRY, SKILL_SETTINGS_COLLECTION, type AppInfo, type AppUpdate, type Backend, type Catalog, type CatalogSkill, type FileCheck, type Installed, type LoggedUpdate, type MarkOption, type Marks, type SettingSpec, type SourceRef, type SourceStatus, type StoreChange } from "./types";
import { countryInUse, isCountryCode } from "./countries";
import { allowedUrl } from "./permissions";
import { backendError } from "./backend-error";
import { BLOCK_SHORT, changedNotice } from "./catalog-signing";

const REGISTRY = "/demo-registry";
const APP_VERSION = "0.1.7";
/** Whether version `a` is below `b`, compared as numbers, as the backend does (`update.rs`). */
function below(a: string, b: string): boolean {
  const [x, y] = [a, b].map((v) => v.split(".").map(Number));
  for (let i = 0; i < 4; i++) {
    const d = (x[i] ?? 0) - (y[i] ?? 0);
    if (d) return d < 0;
  }
  return false;
}
/** Whether installing `skill` wipes its data here: `resetDataBelow` above the installed version. */
const resets = (skill: CatalogSkill) => {
  const installed = read<Installed>("local", "installed", skill.id)?.version;
  return !!skill.resetDataBelow && !!installed && below(installed, skill.resetDataBelow);
};
const SOURCE: SourceRef = { label: "anteprima", home: null };
// Made-up keys for the preview: not the app's key and not a test key.
const MOCK_KEY = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
const MOCK_NEW_KEY = "RWSb2iJ0wXq8VnLd5c1T7pEaRgYhK3uZmN9oFsB4tC6vD2xQyW8eHj0k";
// The signature cases for the preview, to see every notice about a catalog's signature:
// `?firma=non-firmato,chiave` … One or more values, separated by commas; an unknown one is
// ignored; with no parameter everything is signed.
//   non-firmato            the example catalog is unsigned
//   da-confermare          the example catalog offers a key to confirm
//   mancante, mancante-fissato, firma, chiave, chiave-lasciata, vecchio
//                          an extra blocked catalog (`altro/skills`)
//   predefinito-mancante, predefinito-chiave
//                          the default catalog, blocked
//   readme                 every README differs from the signed one
//   cambiato               the first install fails with `catalogChanged`
const SIGN_CASES: string[] =
  typeof location === "undefined" ? [] : (new URLSearchParams(location.search).get("firma") ?? "").split(",").filter(Boolean);
const OTHER = { label: "altro/skills", home: "https://github.com/altro/skills" };
const DEFAULT = { label: DEFAULT_REGISTRY, home: `https://github.com/${DEFAULT_REGISTRY}` };
const BLOCKED: Record<string, { source: SourceRef; isDefault: boolean; pinned: boolean; blocked: NonNullable<SourceStatus["blocked"]> }> = {
  mancante: { source: OTHER, isDefault: false, pinned: false, blocked: { reason: "missing", canTrust: false } },
  "mancante-fissato": { source: OTHER, isDefault: false, pinned: true, blocked: { reason: "missing", canTrust: false } },
  firma: { source: OTHER, isDefault: false, pinned: true, blocked: { reason: "signature", canTrust: false } },
  chiave: { source: OTHER, isDefault: false, pinned: true, blocked: { reason: "otherKey", known: MOCK_KEY, offered: MOCK_NEW_KEY, canTrust: true } },
  "chiave-lasciata": { source: OTHER, isDefault: false, pinned: true, blocked: { reason: "otherKey", known: MOCK_KEY, offered: MOCK_NEW_KEY, canTrust: false } },
  vecchio: { source: OTHER, isDefault: false, pinned: true, blocked: { reason: "older", canTrust: false } },
  "predefinito-mancante": { source: DEFAULT, isDefault: true, pinned: false, blocked: { reason: "missing", canTrust: false } },
  "predefinito-chiave": {
    source: DEFAULT, isDefault: true, pinned: false,
    blocked: { reason: "otherKey", known: "RWR4BfTypiEQlIXBfJfA9xVsU57u7X/2YNY/i7xERC0/uHScSAT7lnxa", offered: MOCK_NEW_KEY, canTrust: false },
  },
};
// The labels whose offered key the user trusted in this page.
const trusted = new Set<string>();
// The first install after the page loads fails, for the `cambiato` case.
let changeOnInstall = SIGN_CASES.includes("cambiato");

/** The extra blocked sources of the cases chosen, the first one of each label; a trusted `chiave` is signed. */
function blockedSources(): SourceStatus[] {
  const out: SourceStatus[] = [];
  for (const c of SIGN_CASES) {
    const b = BLOCKED[c];
    if (!b || out.some((o) => o.label === b.source.label)) continue;
    if (c === "chiave" && trusted.has(b.source.label)) {
      out.push({ ...b.source, ok: true, name: "Altro catalogo", count: 0, signing: "signed", pinned: true, isDefault: false });
    } else {
      out.push({ ...b.source, ok: false, error: `Catalogo bloccato: ${BLOCK_SHORT[b.blocked.reason]}`, count: 0, signing: "blocked", pinned: b.pinned, isDefault: b.isDefault, blocked: b.blocked });
    }
  }
  return out;
}

/** How the example catalog stands now: signed, unsigned, or offering a key to confirm. */
function exampleSigning(): Pick<SourceStatus, "signing" | "pinned" | "offered"> {
  if (SIGN_CASES.includes("da-confermare") && !trusted.has(SOURCE.label)) return { signing: "pending", offered: MOCK_NEW_KEY, pinned: false };
  if (SIGN_CASES.includes("non-firmato")) return { signing: "unsigned", pinned: false };
  return { signing: "signed", pinned: true };
}
const key = (ns: string, collection: string, id: string) => `gp:${ns}/${collection}/${id}`;
const listeners = new Set<(c: StoreChange) => void>();
// When each skill last started a request to each host, as the backend does (`fetch_clock.rs`).
const lastFetch = new Map<string, number>();

/** Il paese scritto nella lingua del browser (`it-IT` → `IT`), come fa il backend con quella del sistema. */
function deviceCountry(): string | null {
  try {
    const region = new Intl.Locale(navigator.language).region;
    return isCountryCode(region) ? region : null;
  } catch {
    return null;
  }
}

function read<T>(ns: string, collection: string, id: string): T | null {
  const raw = localStorage.getItem(key(ns, collection, id));
  return raw ? (JSON.parse(raw) as { data: T }).data : null;
}

function write(ns: string, collection: string, id: string, data: unknown) {
  const updated = Date.now().toString(16).padStart(12, "0") + "-0000-browser";
  localStorage.setItem(key(ns, collection, id), JSON.stringify({ data, updated }));
  listeners.forEach((cb) => cb({ ns, collection, id }));
  return { id, data, updated };
}

function remove(ns: string, collection: string, id: string) {
  const k = key(ns, collection, id);
  const existed = localStorage.getItem(k) !== null;
  localStorage.removeItem(k);
  if (existed) listeners.forEach((cb) => cb({ ns, collection, id }));
  return existed;
}

function list(ns: string, collection: string, prefix = "") {
  const start = `gp:${ns}/${collection}/`;
  return Object.keys(localStorage)
    .filter((k) => k.startsWith(start + prefix))
    .sort()
    .map((k) => ({ id: k.slice(start.length), ...JSON.parse(localStorage.getItem(k)!) }));
}

let cached: { skills: (CatalogSkill & { files?: unknown[] })[] } | null = null;

async function fetchCatalog(): Promise<Catalog> {
  const res = await fetch(`${REGISTRY}/index.json`, { cache: "no-cache" });
  if (!res.ok) throw new Error("Non trovato: index.json nel repository");
  const index = await res.json();
  const before = JSON.stringify(cached?.skills ?? null);
  const example = exampleSigning();
  cached = {
    skills: index.skills.map((s: CatalogSkill & { files: { size: number }[] }) => ({
      ...s,
      permissions: s.permissions ?? [],
      platforms: s.platforms ?? [],
      supported: true,
      size: s.files.reduce((n, f) => n + f.size, 0),
      source: SOURCE,
      creator: s.author ?? index.maintainer ?? null,
      originChanged: null,
      // The preview has no files to compare: the installed version again counts as the same.
      reinstall: read<Installed>("local", "installed", s.id)?.version === s.version,
      needsApp: s.minAppVersion && below(APP_VERSION, s.minAppVersion) ? s.minAppVersion : null,
      resetsData: resets(s),
      signed: example.signing === "signed",
      fingerprint: `anteprima:${s.id}:${s.version}`,
    })),
  };
  return {
    skills: cached.skills,
    notes: [],
    sources: [{ ...SOURCE, ok: true, name: index.name ?? null, count: cached.skills.length, ...example, isDefault: false }, ...blockedSources()],
    changed: before !== JSON.stringify(cached.skills),
  };
}

const iconUrl = (s: { id: string; icon?: string | null }) => (s.icon ? `${REGISTRY}/skills/${s.id}/${s.icon}` : null);

export const backend: Backend = {
  info: async (): Promise<AppInfo> => ({
    platform: "browser",
    version: APP_VERSION,
    deviceId: "anteprima",
    deviceCountry: deviceCountry(),
    skillBase: `${REGISTRY}/skills/`,
    registryLocked: true,
    openSkillOnly: true,
    fileCheck: true,
    deviceSettings: true,
    settingsPages: true,
    site: true,
    appUpdates: true,
    trial: true,
  }),
  getDoc: async <T,>(scope: string, collection: string, id: string) => read<T>(scope, collection, id),
  putDoc: async (scope, collection, id, data) => void write(scope, collection, id, data),
  // Nel finto le impostazioni restano in un documento solo, come su Windows.
  settings: async () => {
    const m = read<{ accent?: string; country?: string; registries?: string[]; appUpdates?: boolean; appPrereleases?: boolean }>("app", "settings", "main") ?? {};
    return { accent: m.accent ?? null, country: m.country ?? null, registries: m.registries ?? null, appUpdates: m.appUpdates ?? null, appPrereleases: m.appPrereleases ?? null };
  },
  setSettings: async (patch) => {
    const next: Record<string, unknown> = { ...(read<Record<string, unknown>>("app", "settings", "main") ?? {}) };
    for (const [k, v] of Object.entries(patch)) {
      if (v === null) delete next[k];
      else if (v !== undefined) next[k] = v;
    }
    write("app", "settings", "main", next);
  },
  catalog: fetchCatalog,

  async catalogDetail(id) {
    const res = await fetch(`${REGISTRY}/skills/${id}/README.md`, { cache: "no-cache" });
    if (SIGN_CASES.includes("readme")) return { readme: "", readmeUnverified: true, baseUrl: `${location.origin}${REGISTRY}/skills/${id}/` };
    return { readme: res.ok ? await res.text() : "", baseUrl: `${location.origin}${REGISTRY}/skills/${id}/` };
  },

  async catalogIcon(id) {
    const skill = (cached ?? (await fetchCatalog(), cached!)).skills.find((s) => s.id === id);
    return skill ? iconUrl(skill) : null;
  },

  async catalogTrustKey(label, publicKey) {
    const offers = (label === SOURCE.label && exampleSigning().offered === publicKey)
      || (label === OTHER.label && SIGN_CASES.includes("chiave") && !trusted.has(label) && publicKey === MOCK_NEW_KEY);
    if (!offers) throw new Error("Il catalogo è cambiato: riapri le Impostazioni");
    trusted.add(label);
  },

  installed: async () => list("local", "installed").map((d) => ({ ...(d.data as Installed), present: true })),

  async install(id, onProgress, _allowOriginChange, _withoutAsking, _reinstall, allowReset, _fingerprint) {
    if (changeOnInstall) {
      changeOnInstall = false;
      throw backendError({ message: changedNotice("Scarica"), code: "catalog_changed" });
    }
    await fetchCatalog();
    const skill = cached!.skills.find((s) => s.id === id);
    if (!skill) throw new Error(`Non trovato: la skill «${id}» non è più nel catalogo`);
    if (skill.needsApp) throw new Error(`Serve Personal ${skill.needsApp}: aggiorna l'app`);
    const wipes = resets(skill);
    if (wipes && allowReset !== skill.version) throw new Error(`Permesso mancante: ${skill.name} ${skill.version} azzera i suoi dati: serve una conferma`);
    const from = read<Installed>("local", "installed", id)?.version ?? "";
    const total = skill.files?.length ?? 1;
    for (let done = 0; done <= total; done++) {
      onProgress(done, total);
      await new Promise((r) => setTimeout(r, 90));
    }
    const { files: _files, supported: _s, size: _z, source, creator, originChanged: _o, ...manifest } = skill;
    const record: Installed = {
      id,
      name: skill.name,
      version: skill.version,
      description: skill.description,
      kind: skill.kind ?? "skill",
      icon: iconUrl(skill),
      manifest,
      installedAt: String(Math.floor(Date.now() / 1000)),
      source,
      creator,
      present: true,
    };
    if (wipes) {
      Object.keys(localStorage)
        .filter((k) => k.startsWith(`gp:skill:${id}/`))
        .forEach((k) => localStorage.removeItem(k));
      const entry: LoggedUpdate = { skill: id, da: from, a: skill.version, data: Date.now(), repository: SOURCE.label, impronta: "", novita: "", azzerati: true };
      write("local", "aggiornamenti", `${id}:${Date.now().toString(16).padStart(16, "0")}`, entry);
    }
    write("local", "installed", id, record);
    return record;
  },

  // The preview has no files to check and asks nobody for updates: it shows what an earlier
  // page wrote in localStorage (`gp:local/anteprima/fileCheck` and `…/appUpdate`), so the
  // states of the interface can be looked at. Without them: every skill fine, no notice.
  async verifySkills() {
    const given = read<FileCheck[]>("local", "anteprima", "fileCheck") ?? [];
    return list("local", "installed").map((d) => given.find((c) => c.id === d.id) ?? { id: d.id, state: "ok", changed: [], extra: [], missing: [], more: 0 });
  },
  async appUpdateCheck() {
    const m = read<{ appUpdates?: boolean }>("app", "settings", "main");
    return m?.appUpdates === false ? null : read<AppUpdate>("local", "anteprima", "appUpdate");
  },
  async appUpdateOpen() {
    throw new Error("Disponibile solo nell'app");
  },

  // In the browser preview skills are not updated by themselves.
  async skillsUpdate() {
    return [];
  },
  // The preview never updates by itself: the log shows what an earlier page wrote in
  // localStorage (`gp:local/aggiornamenti/<skill>:…`), as the backend keeps it.
  async skillUpdateLog(id) {
    return list("local", "aggiornamenti", `${id}:`)
      .map((d) => d.data as LoggedUpdate)
      .sort((a, b) => b.data - a.data);
  },
  async skillUpdateNotice(id) {
    // Like the backend: take `updatedByItself` away (the write notifies listeners) and return the version.
    const doc = read<Installed>("local", "installed", id);
    if (!doc || doc.updatedByItself !== true) return null;
    const { updatedByItself: _, ...rest } = doc;
    write("local", "installed", id, rest);
    return doc.version;
  },
  async skillSettingOptions(id) {
    return read<Record<string, MarkOption[]>>(`skill:${id}`, SKILL_SETTINGS_COLLECTION, "opzioni") ?? {};
  },
  async uninstall(id, deleteData) {
    remove("local", "installed", id);
    if (deleteData) {
      Object.keys(localStorage)
        .filter((k) => k.startsWith(`gp:skill:${id}/`))
        .forEach((k) => localStorage.removeItem(k));
    }
  },

  // Nel browser non ci sono le finestre dei file del sistema.
  async exportSkill() {
    throw new Error("Disponibile solo nell'app");
  },
  async importSkill() {
    throw new Error("Disponibile solo nell'app");
  },

  // In the browser preview Vite serves the skills' files: there is nothing to restrict.
  async skillOpen() {
    return 1;
  },
  async skillClose() {},

  async skillCall(skillId, method, params) {
    const ns = `skill:${skillId}`;
    const p = params as { collection: string; id?: string; data?: unknown; prefix?: string; limit?: number };
    const installed = read<Installed>("local", "installed", skillId);
    if (!installed) throw new Error(`Non trovato: la skill «${skillId}» non è installata`);
    // I valori salvati sopra i predefiniti del manifest. I controlli veri (tipo, limiti)
    // li fa il backend Rust: nell'anteprima si salva ciò che arriva.
    const specs = installed.manifest.settings ?? [];
    // A device setting lives in `local` / `deviceSettings` / <skill id>, the others in the skill's own namespace.
    const deviceStored = () => read<Record<string, unknown>>("local", "deviceSettings", skillId) ?? {};
    const mainStored = () => read<Record<string, unknown>>(ns, SKILL_SETTINGS_COLLECTION, "main") ?? {};
    const settingValues = () => {
      const device = deviceStored();
      const main = mainStored();
      return Object.fromEntries(
        specs.map((s) => {
          // The preview's platform is "browser": no `platformDefault` names it, so `default` applies.
          const fallback = s.type === "marks" ? {} : s.default;
          const stored = s.scope === "device" ? device : main;
          const value = Object.hasOwn(stored, s.id) ? stored[s.id] : fallback;
          return [s.id, s.type === "marks" ? Object.fromEntries(savedMarks(s, true)) : value];
        }),
      );
    };
    const lists = () => read<Record<string, MarkOption[]>>(ns, SKILL_SETTINGS_COLLECTION, "opzioni") ?? {};
    // As in the backend, only the saved marks of the elements that can be marked now are read
    // (`shown`); a write leaves the others as they are.
    const savedMarks = (s: SettingSpec, shown: boolean) => {
      const list = Object.hasOwn(lists(), s.id) ? lists()[s.id] : [];
      const markable = new Set(list.filter((o) => !o.readOnly && s.groups?.some((g) => g.id === o.group)).map((o) => o.id));
      return Object.entries((mainStored()[s.id] ?? {}) as Marks).filter(([element]) => markable.has(element) === shown);
    };
    if ((method === "storage.put" || method === "storage.delete") && p.collection.startsWith("_")) {
      throw new Error("Permesso mancante: le raccolte che iniziano con «_» sono riservate all'app");
    }
    switch (method) {
      case "app.paese":
        return countryInUse(read<{ country?: string | null }>("app", "settings", "main")?.country, deviceCountry());
      case "settings.get":
        return settingValues();
      case "settings.set": {
        const { id, value } = params as { id: string; value: unknown };
        const setting = (installed.manifest.settings ?? []).find((s) => s.id === id);
        if (!setting) throw new Error(`La skill non ha dichiarato l'impostazione «${id}»`);
        // Of the backend's checks the preview keeps one, to show its refusal: a group's minimum.
        const under = setting.type === "marks" && (setting.groups ?? []).find((g) => {
          const members = (Object.hasOwn(lists(), id) ? lists()[id] : []).filter((o) => o.group === g.id);
          return g.min !== undefined && members.filter((o) => (value as Marks)[o.id] !== "no").length < Math.min(g.min, members.length);
        });
        if (under) throw new Error(`Impostazione «${id}»: in «${under.label}» deve restare almeno ${under.min} elemento non escluso`);
        if (setting.scope === "device") write("local", "deviceSettings", skillId, { ...deviceStored(), [id]: value });
        else {
          // At most 500 marks for an entry: over that the hidden ones go, the last by id.
          const hidden = setting.type === "marks" ? savedMarks(setting, false).sort().slice(0, 500 - Object.keys(value as Marks).length) : [];
          write(ns, SKILL_SETTINGS_COLLECTION, "main", { ...mainStored(), [id]: hidden.length ? { ...(value as Marks), ...Object.fromEntries(hidden) } : value });
        }
        return settingValues();
      }
      case "settings.setOptions": {
        const { id, options } = params as { id: string; options: MarkOption[] };
        if (!(installed.manifest.settings ?? []).some((s) => s.id === id && s.type === "marks")) throw new Error(`La skill non ha dichiarato un'impostazione a segni «${id}»`);
        if (JSON.stringify(lists()[id]) !== JSON.stringify(options)) write(ns, SKILL_SETTINGS_COLLECTION, "opzioni", { ...lists(), [id]: options });
        return settingValues();
      }
      case "storage.get": {
        const raw = localStorage.getItem(key(ns, p.collection, p.id!));
        return raw ? { id: p.id, ...JSON.parse(raw) } : null;
      }
      case "storage.put":
        return write(ns, p.collection, p.id!, p.data);
      case "storage.delete":
        return remove(ns, p.collection, p.id!);
      case "storage.list":
        return list(ns, p.collection, p.prefix).slice(0, p.limit ?? 5000);
      case "net.image": {
        const url = allowedUrl(installed.manifest, String((params as { url?: unknown }).url));
        if (!url) throw Object.assign(new Error("Permesso mancante: l'indirizzo non è tra quelli che la skill può raggiungere"), { code: "permission" });
        lastFetch.set(`${skillId}|${url.host}`, performance.now());
        const bytes = new Uint8Array(await (await fetch(url)).arrayBuffer());
        // The same rule as the backend (`net.rs`, `image_type`): the type from the first bytes.
        const starts = (...b: number[]) => b.every((v, i) => bytes[i] === v);
        const text = (from: number, to: number) => String.fromCharCode(...bytes.slice(from, to));
        const type = starts(0xff, 0xd8, 0xff)
          ? "image/jpeg"
          : starts(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a)
            ? "image/png"
            : text(0, 6) === "GIF87a" || text(0, 6) === "GIF89a"
              ? "image/gif"
              : text(0, 4) === "RIFF" && text(8, 12) === "WEBP"
                ? "image/webp"
                : null;
        if (bytes.length > 2 * 1024 * 1024) throw Object.assign(new Error("Errore di rete: immagine troppo grande (max 2 MB)"), { code: "too_large" });
        if (!type) throw Object.assign(new Error("Errore di rete: la risposta non è un'immagine JPEG, PNG, GIF o WebP"), { code: "not_image" });
        let binary = "";
        bytes.forEach((b) => (binary += String.fromCharCode(b)));
        return { dataUrl: `data:${type};base64,${btoa(binary)}`, type, bytes: bytes.length };
      }
      case "net.sinceLastFetch":
      case "net.fetch":
      case "app.openExternal": {
        const req = params as { url: string; method?: string; headers?: Record<string, string>; body?: string };
        const url = allowedUrl(installed.manifest, String(req.url));
        if (!url) throw new Error("Permesso mancante: l'indirizzo non è tra quelli che la skill può raggiungere");
        if (method === "net.sinceLastFetch") return Math.round(performance.now() - (lastFetch.get(`${skillId}|${url.host}`) ?? 0));
        if (method === "app.openExternal") {
          window.open(url, "_blank", "noopener,noreferrer");
          return null;
        }
        lastFetch.set(`${skillId}|${url.host}`, performance.now());
        // Nel browser vale il CORS del sito: nell'app la richiesta parte dal backend e non ha questo limite.
        const res = await fetch(url, { method: req.method, headers: req.headers, body: req.body });
        return { status: res.status, url: res.url, headers: {}, body: await res.text() };
      }
      // No view in the browser: as if the user had closed it at once.
      case "site.pick":
        return { outcome: "closed", reason: "button" };
      default:
        throw new Error(`Funzione sconosciuta: ${method}`);
    }
  },

  skillUrl: (skill, info) => `${info.skillBase}${skill.id}/${skill.manifest.entry}`,
  openExternal: async (url) => void window.open(url, "_blank", "noopener,noreferrer"),
  clearSiteData: async () => {},
  lastPress: async () => (navigator.userActivation?.isActive ? { ago: 0, x: null, y: null } : null),

  // Nel browser non c'è rete tra dispositivi.
  syncCall: async <T,>(cmd: string) => {
    if (cmd === "sync_status") return { disponibile: false } as T;
    throw new Error("non_disponibile: non nell'anteprima");
  },
  onSyncEvent: () => () => {},

  onStoreChanged(cb) {
    listeners.add(cb);
    return () => listeners.delete(cb);
  },
};
