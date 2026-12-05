import type { CatalogSkill, SourceStatus } from "./types";

export const BLOCK_SHORT = { missing: "firma mancante", signature: "firma non valida", otherKey: "chiave diversa", older: "indice più vecchio" } as const;
export const UNSIGNED_SKILL = "Arriva da un catalogo non firmato: l'app non può controllare che sia quella pubblicata da chi lo cura, e non la aggiorna da sola.";
export const README_UNVERIFIED = "La descrizione di questa skill non corrisponde a quella firmata nel catalogo: non la mostro.";
const KEEP = "da qui non installo e non aggiorno nulla. Le skill che hai già si aprono.";
const RETRY = " Riprovo alla prossima apertura.";

/** The catalog's name inside a sentence: as subject, with «di» and with «da». */
function names(s: SourceStatus): { subject: string; of: string; from: string } {
  if (s.isDefault) {
    const n = `catalogo predefinito (${s.label})`;
    return { subject: `Il ${n}`, of: `del ${n}`, from: `dal ${n}` };
  }
  return { subject: s.label, of: `di ${s.label}`, from: `da ${s.label}` };
}

/** The notice for a blocked catalog, and whether it should offer the Settings; null if not blocked. */
export function blockNotice(s: SourceStatus): { text: string; openSettings: boolean } | null {
  if (!s.blocked) return null;
  const { subject, of, from } = names(s);
  switch (s.blocked.reason) {
    case "missing":
      return { text: s.pinned === true ? `${subject} non è più firmato: ${KEEP}` : `${subject} non è firmato: ${KEEP}`, openSettings: false };
    case "signature":
      return { text: `La firma ${of} non è valida: ${KEEP}${RETRY}`, openSettings: false };
    case "otherKey": {
      let text = `${subject} è firmato con una chiave diversa da quella che conosco: ${KEEP}`;
      if (s.isDefault) text += " Se resta così, cerca una versione nuova dell'app.";
      else if (s.blocked.canTrust) text += " Controlla la chiave nelle Impostazioni.";
      return { text, openSettings: !s.isDefault && s.blocked.canTrust };
    }
    case "older":
      return { text: `Ho ricevuto ${from} un indice più vecchio di uno che ho già visto: per ora ${KEEP}${RETRY}`, openSettings: false };
  }
}

/** The mark after a catalog's name in the list of repositories. */
export function sourceSuffix(s: SourceStatus): string {
  if (s.signing === "unsigned") return " (non firmato)";
  if (s.signing === "pending") return " (firma da confermare nelle Impostazioni)";
  return "";
}

/** The line under a repository's name in the Settings. */
export function describeSource(s: SourceStatus): string {
  if (s.blocked) return `Bloccato: ${BLOCK_SHORT[s.blocked.reason]}`;
  if (s.ok) {
    const head = `${s.name ? s.name + ". " : ""}${s.count === 1 ? "1 skill" : `${s.count} skill`}`;
    const tail = s.signing === "signed" ? ", firmato" : s.signing === "unsigned" ? ", non firmato" : s.signing === "pending" ? ", firma da confermare" : "";
    return head + tail;
  }
  return `Non si carica. ${s.error ?? ""}`;
}

/** The «from» line of a skill's tile: its creator or catalog, plus a mark if unsigned. */
export function tileFrom(s: CatalogSkill): string {
  return (s.creator ? `di ${s.creator}` : s.source.label) + (s.signed === false ? ", non firmata" : "");
}

/** The notice shown when the catalog changed under an open card. */
export function changedNotice(action: string): string {
  return `Il catalogo è cambiato mentre guardavi questa scheda: controlla di nuovo che cosa chiede la skill, poi tocca «${action}».`;
}

/** The box in the Settings to trust a catalog's key, or null when there is nothing to confirm. */
export function trustBox(s: SourceStatus): {
  title: string; text: string; keys: { label: string; key: string }[]; button: string; confirmTitle: string; key: string;
} | null {
  const b = s.blocked;
  if (b?.reason === "otherKey" && b.canTrust && !s.isDefault && b.known && b.offered) {
    return {
      title: `Chiave nuova per ${s.label}`,
      text: "Il catalogo è firmato con una chiave diversa e non dice di averla cambiata. Può averla cambiata chi lo cura, o può aver preso il repository qualcun altro. Fidati solo se chi lo cura ti ha confermato la chiave nuova da un'altra parte, non da questo repository.",
      keys: [{ label: "Chiave che conoscevo", key: b.known }, { label: "Chiave nuova", key: b.offered }],
      button: "Fidati della chiave nuova",
      confirmTitle: `Fidarti della chiave nuova di ${s.label}?`,
      key: b.offered,
    };
  }
  if (s.signing === "pending" && s.offered && !s.isDefault) {
    return {
      title: `Firma nuova per ${s.label}`,
      text: "Questo catalogo ha cominciato a firmare le sue skill. Da qui hai già installato delle skill: finché non confermi la chiave, i loro aggiornamenti ti chiedono il permesso. Conferma solo se chi lo cura ti ha detto, da un'altra parte, che questa è la sua chiave.",
      keys: [{ label: "Chiave", key: s.offered }],
      button: "Fidati di questa chiave",
      confirmTitle: `Fidarti di questa chiave per ${s.label}?`,
      key: s.offered,
    };
  }
  return null;
}
