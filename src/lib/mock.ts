// Backend finto per l'anteprima nel browser (`npm run dev` senza Tauri).
// Legge il catalogo da /demo-registry (la prima cartella di PERSONAL_REGISTRY, oppure un
// catalogo vuoto: vedi vite.config.ts) e tiene i dati in localStorage. Serve a lavorare
// sull'interfaccia; i controlli veri (impronte dei file, permessi, isolamento) stanno nel
// backend Rust.

import { SKILL_SETTINGS_COLLECTION, type AppInfo, type AppUpdate, type Backend, type Catalog, type CatalogSkill, type FileCheck, type Installed, type LoggedUpdate, type MarkOption, type Marks, type SourceRef, type StoreChange } from "./types";
import { countryInUse, isCountryCode } from "./countries";
import { allowedUrl } from "./permissions";

const REGISTRY = "/demo-registry";
const APP_VERSION = "0.1.4";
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
    })),
  };
  return {
    skills: cached.skills,
    notes: [],
    sources: [{ ...SOURCE, ok: true, name: index.name ?? null, count: cached.skills.length }],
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
    return { readme: res.ok ? await res.text() : "", baseUrl: `${location.origin}${REGISTRY}/skills/${id}/` };
  },

  async catalogIcon(id) {
    const skill = (cached ?? (await fetchCatalog(), cached!)).skills.find((s) => s.id === id);
    return skill ? iconUrl(skill) : null;
  },

  installed: async () => list("local", "installed").map((d) => ({ ...(d.data as Installed), present: true })),

  async install(id, onProgress, _allowOriginChange, _withoutAsking, _reinstall, allowReset) {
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
  async skillUpdateNotice() {
    return null;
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
    const settingValues = () => ({
      ...Object.fromEntries((installed.manifest.settings ?? []).map((s) => [s.id, s.type === "marks" ? {} : s.default])),
      ...(read<Record<string, unknown>>(ns, SKILL_SETTINGS_COLLECTION, "main") ?? {}),
    });
    const lists = () => read<Record<string, MarkOption[]>>(ns, SKILL_SETTINGS_COLLECTION, "opzioni") ?? {};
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
        return write(ns, SKILL_SETTINGS_COLLECTION, "main", { ...settingValues(), [id]: value }).data;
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
      default:
        throw new Error(`Funzione sconosciuta: ${method}`);
    }
  },

  skillUrl: (skill, info) => `${info.skillBase}${skill.id}/${skill.manifest.entry}`,
  openExternal: async (url) => void window.open(url, "_blank", "noopener,noreferrer"),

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
