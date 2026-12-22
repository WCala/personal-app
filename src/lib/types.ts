import type { Press } from "./gesture";

/** A page of a skill's settings: its entries name it with `page`. */
export type SettingsPage = { id: string; label: string };

/** Una voce di `settings` nel manifest: l'app la disegna e ne custodisce il valore. */
export type SettingSpec = {
  id: string;
  type: "boolean" | "number" | "text" | "choice" | "list" | "marks";
  label: string;
  /** Every type but `marks`, which starts without marks. */
  default?: unknown;
  min?: number;
  max?: number;
  options?: { value: string; label: string }[];
  /** Only for `marks`: the groups its elements are shown in, in this order. */
  groups?: MarkGroup[];
  /** The value stays on this device where `AppInfo.deviceSettings` is true; since 0.1.6. */
  scope?: "device";
  /** Only with `scope`: the default on that platform, in place of `default`. */
  platformDefault?: Partial<Record<"windows" | "linux" | "macos" | "android", unknown>>;
  /** The page of `settingsPages` the entry is shown in; none: the main page. */
  page?: string;
};

/** A group of a `marks` setting. `min`: how many of its elements must stay not marked "no". */
export type MarkGroup = { id: string; label: string; note?: string; min?: number };

/** An element of a `marks` setting, given by the skill while it runs. */
export type MarkOption = { id: string; label: string; group: string; readOnly?: boolean };

/** The value of a `marks` setting: an absent element has no mark. */
export type Marks = Record<string, "yes" | "no">;

export type SettingValues = Record<string, unknown>;

/** La raccolta, nel namespace di ogni skill, in cui l'app tiene i valori delle sue impostazioni. Lo stesso nome è in `crates/core/src/store.rs`. */
export const SKILL_SETTINGS_COLLECTION = "_impostazioni";

export type Manifest = {
  id: string;
  name: string;
  version: string;
  description: string;
  author?: string | null;
  kind: "skill" | "connector";
  entry: string;
  icon?: string | null;
  permissions: string[];
  net?: { allow: string[]; pace?: Record<string, number> };
  /** The sites the skill opens inside the app, and the pages whose address comes back to it. */
  site?: { hosts: string[]; picks: string[] };
  platforms: string[];
  requires?: string[];
  provides?: { id: string; description: string }[];
  settings?: SettingSpec[];
  /** Pages inside the skill's settings, in the order they are shown (1 to 6). */
  settingsPages?: SettingsPage[];
  /** The oldest app that can run this version of the skill. */
  minAppVersion?: string;
  /** Updating from a version below this one wipes the skill's data, after a confirmation. */
  resetDataBelow?: string;
};

/** Il repository da cui arriva una skill. `home` è la sua pagina web, se ne ha una. */
export type SourceRef = { label: string; home: string | null };

export type CatalogSkill = Manifest & {
  supported: boolean;
  size: number;
  source: SourceRef;
  /** Chi ha creato la skill: lo dichiara lei, altrimenti chi cura il repository. */
  creator: string | null;
  /** La skill ha già dei dati, salvati quando arrivava da quest'altro repository. */
  originChanged: string | null;
  /** Il repository da cui arriva su un altro dispositivo, se è diverso: solo un'indicazione. */
  originElsewhere?: string | null;
  /** For an installed skill: whether this version would update it by itself, or must ask. */
  updatePlan?: "none" | "auto" | "ask";
  /** For an installed skill: this is the installed version again, file for file, so «Reinstalla» is accepted. */
  reinstall?: boolean;
  /** The app version this skill asks for, when this app is older: it cannot be installed here. */
  needsApp?: string | null;
  /** Installing this version wipes the data this device holds for the skill: ask first. */
  resetsData?: boolean;
  /** The skill comes from a catalog with a valid signature; absent on Windows. */
  signed?: boolean;
  /** The entry's fingerprint as the card shows it; pass it back as it is to `install`. */
  fingerprint?: string;
};

/** The updates `skillsUpdate` left to the user (the others it installed by itself). */
export type SkillUpdates = { id: string; version: string }[];

/** Why a catalog is blocked: nothing is installed or updated from it (`signing.rs`). */
export type CatalogBlock = {
  reason: "missing" | "signature" | "otherKey" | "older";
  /** For `otherKey`: the key this device knows and the one the catalog is signed with (base64). */
  known?: string;
  offered?: string;
  /** The Settings may offer «Fidati della chiave nuova». */
  canTrust: boolean;
};

export type SourceStatus = SourceRef & {
  ok: boolean; error?: string; name?: string | null; count: number;
  // The next fields are absent where signed catalogs are not checked (Windows).
  /** A key is pinned on this device for the catalog. */
  pinned?: boolean;
  /** The default catalog, in any form. */
  isDefault?: boolean;
  signing?: "signed" | "unsigned" | "pending" | "blocked";
  /** For `pending`: the key to confirm. */
  offered?: string;
  blocked?: CatalogBlock;
};

export type Catalog = {
  skills: CatalogSkill[];
  /** Voci scartate, con il motivo. */
  notes: string[];
  sources: SourceStatus[];
  changed: boolean;
};

export type Installed = {
  id: string;
  name: string;
  version: string;
  description: string;
  kind: "skill" | "connector";
  icon: string | null;
  manifest: Manifest;
  installedAt: string;
  source?: SourceRef | null;
  creator?: string | null;
  /** I file sono su questo dispositivo: mancano se l'archivio c'è e la cartella delle skill no. */
  present: boolean;
  /** The `*.` of `net.allow` that an older version accepted and that no longer count (ADR 0014). */
  droppedHosts?: string[];
  /** The local names of `net.allow` that an older version accepted and that no longer count (ADR 0014). */
  droppedLocal?: string[];
  /** Updated by itself and not opened since (`skill_update_notice` takes it away): Home marks the icon. */
  updatedByItself?: boolean;
};

export type AppInfo = {
  platform: string;
  version: string;
  deviceId: string;
  /** Il paese ricavato dalla lingua del sistema, se la lingua lo dice. */
  deviceCountry: string | null;
  skillBase: string;
  /** Il repository è fissato dalla variabile PERSONAL_REGISTRY. */
  registryLocked: boolean;
  /** skill:// serves only the skill the app opened (`skillOpen`): Linux and Android. */
  openSkillOnly: boolean;
  /** The files of the installed skills can be checked here (`verifySkills`): Linux and Android. */
  fileCheck?: boolean;
  /** A setting with `scope: "device"` stays on this device here (Linux and Android). */
  deviceSettings?: boolean;
  /** A skill's settings can have pages, and every installed skill shows its «Novità» (Linux and Android). */
  settingsPages?: boolean;
  /** A skill can open a site inside the app here (`personal.site.pick`): Linux and Android. */
  site?: boolean;
  /** The app looks for its own updates here (`appUpdateCheck`): Linux and Android. */
  appUpdates?: boolean;
  /** The version in use is a trial one (`0.y.z`): it may be told about pre-releases too. */
  trial?: boolean;
  /**
   * Le pagine «Dispositivi» e «Sincronizzazioni» ci sono (solo in sviluppo, finché la
   * sincronizzazione non è provata su un telefono vero).
   */
  syncPages?: boolean;
  /** La sincronizzazione funziona qui (per ora: sviluppo su Linux). */
  sync?: boolean;
};

/** `country`: il paese scelto dall'utente; `null` = quello del dispositivo. */
export type Settings = {
  accent: string;
  registries: string[];
  country: string | null;
  autoUpdate: boolean;
  /** Look for newer versions of the app at start. */
  appUpdates: boolean;
  /** Tell about trial versions of the app too (only a trial version shows the choice). */
  appPrereleases: boolean;
};

/** Il catalogo proposto finché l'utente non sceglie i suoi repository. Lo stesso valore è in `src-tauri/src/state.rs`. */
export const DEFAULT_REGISTRY = "WCala/personal-skills";

export type HairStyle = "caschetto" | "corti" | "chignon" | "ricci" | "nessuno";
export type Accessory = "nessuno" | "occhiali" | "cappellino" | "cuffie";

export type AvatarConfig = {
  skin: string;
  hair: string;
  hairStyle: HairStyle;
  top: string;
  accessory: Accessory;
};

/**
 * Qualcosa è cambiato in una raccolta. `id` è il documento, oppure `null` quando ne sono
 * cambiati più d'uno insieme (un'importazione): chi ascolta rilegge la raccolta.
 * Un evento dice solo dove, mai che cosa: niente contenuti né segreti in un evento.
 */
export type StoreChange = { ns: string; collection: string; id: string | null };

/** Un'esportazione riuscita: il nome del file scelto (su Android non si conosce) e quanti documenti contiene. */
export type ExportOutcome = { file: string | null; documents: number };
/** `merge` unisce (resta la versione più recente); `restore` fa vincere il file su tutto. */
export type ImportMode = "merge" | "restore";
/**
 * Documenti scritti; lasciati perché più vecchi di quelli presenti; lasciati perché uguali;
 * lasciati perché qui sono stati cancellati dopo il backup.
 */
export type ImportOutcome = { imported: number; older: number; same: number; deleted: number };
/**
 * Il backup viene da un repository diverso da quello della skill installata (`null`: una
 * cartella di questo dispositivo). Non è entrato nulla: per importarlo lo stesso si richiama
 * `importSkill` con `ticket`, che il backend accetta una volta sola e per pochi minuti.
 */
export type OriginConfirm = { ticket: string; fileOrigin: string; skillOrigin: string | null };
export type ImportResult = ImportOutcome | { confirm: OriginConfirm };

/** Le impostazioni come le salva il backend: ciò che manca vale il predefinito. */
export interface StoredSettings {
  accent: string | null;
  country: string | null;
  registries: string[] | null;
  /** Update skills by themselves when nothing they may do changes; `null`: never chosen, on. */
  autoUpdate?: boolean | null;
  /** `null`: never chosen, on. */
  appUpdates?: boolean | null;
  appPrereleases?: boolean | null;
}

/**
 * What the check of an installed skill's files found (`crates/core/src/file_check.rs`).
 * `unknown`: no list for the installed version, so nothing to compare with. The names are
 * paths inside the skill's folder, at most 20 per kind; `more` counts the ones left out.
 */
export type FileCheck = {
  id: string;
  state: "ok" | "differs" | "unknown";
  changed: string[];
  extra: string[];
  missing: string[];
  more: number;
};

/** A newer version of the app. `download`: what «Scarica» opens, the package or the release's page. */
export type AppUpdate = { version: string; notes: string; download: "apk" | "page" };

export interface Backend {
  info(): Promise<AppInfo>;
  getDoc<T>(scope: "app" | "local", collection: string, id: string): Promise<T | null>;
  putDoc(scope: "app" | "local", collection: string, id: string, data: unknown): Promise<void>;
  /** Le impostazioni dell'app: il backend sa dove stanno (divise su Linux e Android). */
  settings(): Promise<StoredSettings>;
  /** Cambia solo i campi presenti; `null` toglie il valore (il paese torna quello del dispositivo). */
  setSettings(patch: Partial<StoredSettings>): Promise<void>;
  catalog(): Promise<Catalog>;
  catalogDetail(id: string): Promise<{ readme: string; readmeUnverified?: boolean; baseUrl: string | null }>;
  catalogIcon(id: string): Promise<string | null>;
  /** Trusts the key the catalog `label` offered (a key to confirm, or another key the Settings may offer). */
  catalogTrustKey(label: string, publicKey: string): Promise<void>;
  installed(): Promise<Installed[]>;
  install(
    id: string,
    onProgress: (done: number, total: number) => void,
    allowOriginChange?: boolean,
    /** The card did not ask for the permissions because the update was judged automatic. */
    withoutAsking?: boolean,
    /** The installed version again: the backend refuses if the catalog's may do anything more. */
    reinstall?: boolean,
    /** The version the user confirmed, knowing it wipes the skill's data; the backend refuses another. */
    allowReset?: string,
    /** The card's `fingerprint`: the backend installs only that entry, otherwise `catalogChanged`. */
    fingerprint?: string,
  ): Promise<Installed>;
  /** The lists of elements of a skill's `marks` settings, by setting id, as the skill last gave them. */
  skillSettingOptions(id: string): Promise<Record<string, MarkOption[]>>;
  /** Checks the files of every installed skill against the list made when it was installed. */
  verifySkills(): Promise<FileCheck[]>;
  /** Looks for a newer version of the app when it is due; the notice to show, if any. */
  appUpdateCheck(): Promise<AppUpdate | null>;
  /** Opens the download of the version in the notice in the system browser. */
  appUpdateOpen(): Promise<void>;
  uninstall(id: string, deleteData: boolean): Promise<void>;
  /** Updates the skills that may update by themselves; `refresh` reads the catalog again. */
  skillsUpdate(refresh: boolean): Promise<SkillUpdates>;
  /** The version a skill was updated to by itself, once (then it is gone). */
  skillUpdateNotice(id: string): Promise<string | null>;
  /** The automatic updates of a skill on this device, newest first. */
  skillUpdateLog(id: string): Promise<LoggedUpdate[]>;
  /** Il file lo sceglie l'utente nella finestra del sistema. `null` se annulla. */
  exportSkill(id: string): Promise<ExportOutcome | null>;
  importSkill(id: string, mode: ImportMode, originTicket?: string): Promise<ImportResult | null>;
  skillCall(skillId: string, method: string, params: unknown): Promise<unknown>;
  /** The skill about to be shown in the frame: only its files are served. Returns its ticket. */
  skillOpen(id: string): Promise<number>;
  /** The frame of that opening is gone (its bridge already closed). */
  skillClose(ticket: number): Promise<void>;
  skillUrl(skill: Installed, info: AppInfo): string;
  openExternal(url: string): Promise<void>;
  /** Cookies, storage and cache of the sites opened inside the app, for every skill. */
  clearSiteData(): Promise<void>;
  /** The last press of the app's window, as the system tells it (`gesture.ts`). */
  lastPress(): Promise<Press | null>;
  onStoreChanged(cb: (change: StoreChange) => void): () => void;
  /** Un comando della sincronizzazione (`sync_*`, vedi lib/sync.ts). */
  syncCall<T>(cmd: string, args?: Record<string, unknown>): Promise<T>;
  /** `sync-status` (rileggere lo stato) e `sync-pair-request` (solo l'id). */
  onSyncEvent(cb: (name: "sync-status" | "sync-pair-request", id: number | null) => void): () => void;
}

/** One automatic update of a skill (`local/aggiornamenti`, `crates/core/src/update.rs`). */
export type LoggedUpdate = {
  skill: string;
  /** The version before and after. */
  da: string;
  a: string;
  /** When, in milliseconds since 1970. */
  data: number;
  repository: string;
  /** The sha256 of the catalog's manifest.json that was installed. */
  impronta: string;
  /** What changed, from the skill's `NOVITA.md`: Markdown, maybe empty. */
  novita: string;
  /** This update wiped the skill's data. */
  azzerati?: boolean;
};
