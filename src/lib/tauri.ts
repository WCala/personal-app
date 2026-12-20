import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { backendError } from "./backend-error";
import { paramsText } from "./params";
import type { AppInfo, Backend, Catalog, Installed, StoreChange } from "./types";

// La chiave di sessione viene consegnata una sola volta per caricamento della pagina,
// prima che esista qualsiasi riquadro di skill (vedi src-tauri/src/session.rs).
// Con l'aggiornamento a caldo di Vite il modulo può essere rieseguito: la conserviamo.
async function claim(): Promise<string> {
  const kept = import.meta.hot?.data.token as string | undefined;
  if (kept) return kept;
  let lastError: unknown;
  for (let attempt = 0; attempt < 6; attempt++) {
    try {
      const token = await invoke<string>("session_claim");
      if (import.meta.hot) import.meta.hot.data.token = token;
      return token;
    } catch (e) {
      lastError = e;
      await new Promise((r) => setTimeout(r, 150));
    }
  }
  throw lastError;
}

const session = claim();

async function call<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  try {
    return await invoke<T>(cmd, { token: await session, ...args });
  } catch (e) {
    throw backendError(e);
  }
}

export const backend: Backend = {
  info: () => call<AppInfo>("app_info"),
  getDoc: (scope, collection, id) => call("doc_get", { scope, collection, id }),
  putDoc: (scope, collection, id, data) => call("doc_put", { scope, collection, id, data }),
  settings: () => call("settings_read"),
  setSettings: (patch) => call("settings_write", { patch }),
  catalog: () => call<Catalog>("catalog_list"),
  catalogDetail: (id) => call("catalog_detail", { id }),
  catalogIcon: (id) => call("catalog_icon", { id }),
  catalogTrustKey: (label, publicKey) => call("catalog_trust_key", { label, publicKey }),
  installed: () => call<Installed[]>("installed_list"),

  async install(id, onProgress, allowOriginChange = false, withoutAsking = false, reinstall = false, allowReset, fingerprint) {
    const stop = await listen<{ id: string; done: number; total: number }>("install-progress", (e) => {
      if (e.payload.id === id) onProgress(e.payload.done, e.payload.total);
    });
    try {
      return await call<Installed>("skill_install", { id, allowOriginChange, withoutAsking, reinstall, allowReset, fingerprint });
    } finally {
      stop();
    }
  },

  uninstall: (id, deleteData) => call("skill_uninstall", { id, deleteData }),
  skillsUpdate: (refresh) => call("skills_update", { refresh }),
  skillUpdateNotice: (id) => call("skill_update_notice", { id }),
  skillUpdateLog: (id) => call("skill_update_log", { id }),
  skillSettingOptions: (id) => call("skill_setting_options", { id }),
  verifySkills: () => call("skill_verify"),
  appUpdateCheck: () => call("app_update_check"),
  appUpdateOpen: () => call("app_update_open"),
  // Lo scarto dal tempo universale, in minuti a est: il backend non conosce il fuso del dispositivo.
  exportSkill: (id) => call("skill_export", { id, utcOffsetMinutes: -new Date().getTimezoneOffset() }),
  importSkill: (id, mode, originTicket) => call("skill_import", { id, mode, originTicket: originTicket ?? null }),
  // The parameters travel as text, read by the backend with its own checks (the reserved key
  // of serde_json, the depth) rather than by Tauri. `paramsText` throws where `invoke` did when
  // it wrote the request: the same error, through `backendError`.
  async skillCall(skillId, method, params) {
    let text: string;
    try {
      text = paramsText(params);
    } catch (e) {
      throw backendError(e);
    }
    return call("skill_call", { skillId, method, params: text });
  },
  skillOpen: (id) => call<number>("skill_open", { id, ticket: null }),
  skillClose: (ticket) => call<null>("skill_open", { id: null, ticket }).then(() => undefined),
  skillUrl: (skill, info) => `${info.skillBase}${skill.id}/${skill.manifest.entry}`,
  openExternal: (url) => call("open_external", { url }),
  clearSiteData: () => call("site_data_clear"),
  lastPress: () => call("last_press"),

  syncCall: (cmd, args) => call(cmd, args ?? {}),
  onSyncEvent(cb) {
    const stops: (() => void)[] = [];
    let cancelled = false;
    for (const name of ["sync-status", "sync-pair-request"] as const) {
      listen<{ id?: number } | null>(name, (e) => cb(name, typeof e.payload?.id === "number" ? e.payload.id : null)).then((un) => {
        if (cancelled) un();
        else stops.push(un);
      });
    }
    return () => {
      cancelled = true;
      stops.forEach((s) => s());
    };
  },

  onStoreChanged(cb) {
    let stop: (() => void) | undefined;
    let cancelled = false;
    listen<StoreChange>("store-changed", (e) => cb(e.payload)).then((un) => {
      if (cancelled) un();
      else stop = un;
    });
    return () => {
      cancelled = true;
      stop?.();
    };
  },
};
