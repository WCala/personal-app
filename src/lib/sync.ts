// Il contratto della sincronizzazione con il backend (SPEC-sincronizzazione.md, «Fase 3 —
// Contratto»). Fino alla fase 4 i comandi esistono solo nella build di sviluppo su Linux.

/** I codici d'errore: un elenco chiuso, lo stesso di `sync::code` in Rust. */
export const SYNC_CODES = [
  "non_disponibile", "non_raggiungibile", "rifiutato", "orologio", "rimosso", "versione", "occupato",
  "codice_scaduto", "codice_usato", "codice_non_valido", "troppi_tentativi", "troppi_dispositivi",
  "gia_abbinato", "identita", "non_trovato", "conflitto", "skill_non_condivisa", "backup", "in_attesa", "sospeso", "protocollo", "archivio",
] as const;
export type SyncCode = (typeof SYNC_CODES)[number];

export type DeviceState =
  | { tipo: "mai" }
  | { tipo: "sincronizzato"; quando: number }
  /** Finita, ma non tutto è passato: backup automatici non riusciti, documenti troppo grandi. */
  | { tipo: "in_parte"; quando: number; backup: string[]; non_mandati: number }
  | { tipo: "in_corso" }
  | { tipo: "non_raggiungibile" }
  | { tipo: "rifiutato" }
  | { tipo: "orologio"; minuti: number; avanti: boolean }
  | { tipo: "rimosso" }
  | { tipo: "sospeso"; da: string }
  | { tipo: "versione" }
  | { tipo: "errore"; codice: SyncCode };

/** `ultimoOk`: l'ultima sessione riuscita, anche se l'ultimo tentativo è fallito. */
export type Device = { id: string; nome: string; piattaforma: string | null; stato: DeviceState; ultimoOk: number | null };
export type Sorgente = { tipo: "qui" } | { tipo: "peer"; id: string } | { tipo: "unisci" };

export type SkillSync = {
  id: string;
  attiva: boolean;
  stato:
    | { tipo: "ok" }
    | { tipo: "catalogo_locale" }
    | { tipo: "conflitto" }
    | { tipo: "sorgente_persa" }
    | { tipo: "in_attesa" }
    | { tipo: "repository_diverso"; dispositivo: string }
    | { tipo: "versioni_diverse"; dispositivo: string; versione: string };
  /** Gli abbinati che hanno la stessa skill (per le scelte). */
  altri: string[];
  /** Tra gli `altri`, quelli che non hanno ancora per intero i dati in vigore: non si possono scegliere. */
  nonPronti: string[];
  backup: { file: string; quando: number } | null;
  /** Già 10 backup automatici recenti: una sostituzione non partirebbe. */
  backupPieno: boolean;
};

/** Perché qui non si ascolta. */
export type Silent = "nessuna_rete" | "non_privato" | "rete_diversa" | "nessun_abbinato" | "ascolto_fallito" | "ricerca_non_disponibile";

/** L'esito di «Sincronizza ora» con un dispositivo (un errore arriva come eccezione). */
export type SyncNow = { esito: "ok" | "in_corso" | "avviata" };

export type LogEntry = { quando: number; tipo: string; dispositivo: string | null; skill: string | null; volte: number; via: string | null };

export type SyncStatus =
  | { disponibile: false }
  | {
      disponibile: true;
      ascolto: { indirizzo: string; porta: number } | null;
      silenzio: Silent | null;
      dispositivi: Device[];
      richiesta: number | null;
      unione: { impronta: string; esito: "attesa" | "accettato" | { errore: SyncCode } } | null;
      sospese: number;
      registro: LogEntry[];
    };

/** Una skill installata su un altro dispositivo e non qui (per il catalogo). */
export type Elsewhere = { id: string; versione: string; repository: string | null; dispositivo: string; repositoryQui: boolean };

export type PairOffer = { codice: string; qr: { lato: number; moduli: string }; scade: number };
export type PairRequest = { id: number; impronta: string; nome: string };

/** Il codice di un errore del backend («codice: testo»), se è nell'elenco. */
export function syncCode(e: unknown): SyncCode | null {
  const msg = e instanceof Error ? e.message : String(e);
  const code = msg.split(":")[0].trim();
  return (SYNC_CODES as readonly string[]).includes(code) ? (code as SyncCode) : null;
}

/** Il testo per l'utente di un errore, senza il codice davanti. */
export function syncMessage(e: unknown): string {
  const msg = e instanceof Error ? e.message : String(e);
  return syncCode(e) ? msg.slice(msg.indexOf(":") + 1).trim() : msg;
}

export function minutes(n: number) {
  return n === 1 ? "1 minuto" : `${n} minuti`;
}
