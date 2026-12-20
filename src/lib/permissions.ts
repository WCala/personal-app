import type { Manifest } from "./types";

const READ_NOTIFICATIONS = "Leggere le notifiche delle app che sceglierai";

const PLATFORM_NAMES: Record<string, string> = { windows: "Windows", linux: "Linux", macos: "macOS", android: "Android" };

/** I permessi di una skill, detti in parole semplici. Vuoto = non chiede nulla di particolare. */
export function describePermissions(m: Manifest): string[] {
  const out: string[] = [];
  if (m.permissions.includes("net")) {
    const hosts = m.net?.allow ?? [];
    out.push(
      hosts.length
        ? `Collegarsi a ${hosts.join(", ")} e proporti di aprirne le pagine nel browser (ogni volta chiede conferma)`
        : "Usare la rete (nessun sito dichiarato: non potrà collegarsi a nulla)",
    );
  }
  if (m.permissions.includes("notifications")) {
    out.push(READ_NOTIFICATIONS);
  }
  if (m.site) out.push(describeSite(m.site));
  return out;
}

/** `https://a.example/x-*` as the user reads it: `a.example/x-…`. */
const pages = (picks: string[]) => picks.map((p) => p.replace(/^https:\/\//, "").replaceAll("*", "…")).join(", ");

const describeSite = ({ hosts, picks }: NonNullable<Manifest["site"]>) =>
  `Aprire nell'app ${hosts.length === 1 ? "il sito" : "i siti"} ${hosts.join(", ")}: navighi tu, e la skill riceve solo ` +
  `l'indirizzo della prima pagina che apri tra queste: ${pages(picks)}`;

/**
 * What an update would let the skill do that the installed version could not, in plain words:
 * new sites, new permissions, a pace (`net.pace`) that is looser, more sites or pages opened
 * inside the app (`site`). Only these: the other
 * changes that make `same_or_fewer_permissions` (`crates/core/src/update.rs`) ask (`kind`,
 * `requires`, `provides`) are not described, and the dialog shows only the full list.
 * Empty when nothing of these widens.
 */
export function describeChanges(installed: Manifest, next: Manifest): string[] {
  const out: string[] = [];
  const oldHosts = new Set((installed.permissions.includes("net") ? installed.net?.allow ?? [] : []).map((h) => h.toLowerCase()));
  const added = next.permissions.includes("net") ? (next.net?.allow ?? []).filter((h) => !oldHosts.has(h.toLowerCase())) : [];
  if (added.length) out.push(`Collegarsi anche a ${added.join(", ")}`);
  const seconds = (n: number) => `${n} ${n === 1 ? "secondo" : "secondi"}`;
  const newPace = next.net?.pace ?? {};
  for (const [domain, before] of Object.entries(installed.net?.pace ?? {})) {
    const after = newPace[domain];
    if (after === undefined) out.push(`Chiedere a ${domain} senza più aspettare ${seconds(before)} tra una richiesta e l'altra`);
    else if (after < before) out.push(`Chiedere a ${domain} ogni ${seconds(after)} invece di ${before}`);
  }
  if (next.permissions.includes("notifications") && !installed.permissions.includes("notifications")) {
    out.push(READ_NOTIFICATIONS);
  }
  if (next.site && !installed.site) out.push(describeSite(next.site));
  if (next.site && installed.site) {
    const { hosts, picks } = installed.site;
    const newHosts = next.site.hosts.filter((h) => !hosts.includes(h));
    const newPicks = next.site.picks.filter((p) => !picks.includes(p));
    if (newHosts.length) out.push(`Aprire nell'app anche ${newHosts.length === 1 ? "il sito" : "i siti"} ${newHosts.join(", ")}`);
    if (newPicks.length) out.push(`Ricevere anche l'indirizzo di queste pagine, quando le apri: ${pages(newPicks)}`);
  }
  return out;
}

/**
 * L'indirizzo, se la skill può raggiungerlo: anticipa i controlli di `net::check_url` nel
 * backend (https, nessuna credenziale o porta, host tra quelli del manifest). Serve
 * all'interfaccia per non mostrare richieste destinate a essere rifiutate: a decidere resta
 * il backend, e se le due regole divergono vale la sua.
 */
export function allowedUrl(m: Manifest, raw: string): URL | null {
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return null;
  }
  if (!m.permissions.includes("net") || url.protocol !== "https:" || url.username || url.password || url.port) return null;
  const host = url.hostname.toLowerCase();
  // A name, as in the backend (`net::check_form`): never an IP address (`URL` writes IPv4 as four
  // numbers, IPv6 in brackets), nor a name of this machine or of the home network.
  if (/^[\d.]+$|^\[/.test(host) || /(^|\.)(localhost|local|lan|internal|home\.arpa)\.?$/.test(host)) return null;
  // Each host written in full, as in the backend (`net::host_allowed`): a `*.` opens nothing
  // (ADR 0014).
  const allowed = (m.net?.allow ?? []).some((h) => !h.includes("*") && host === h.toLowerCase());
  return allowed ? url : null;
}

/** The notice when a skill opens whose approved manifest lost hosts an older version accepted
 * (ADR 0014): one reason for the `*.` patterns, one for the local names, both if needed. */
export function droppedNotice(name: string, wildcards: string[] = [], local: string[] = []): string | null {
  const reach = (hosts: string[], why: string) =>
    `Personal non permette più a «${name}» di raggiungere ${hosts.map((h) => `«${h}»`).join(", ")}: ${why}.`;
  const reasons = [
    ...(wildcards.length ? [reach(wildcards, "i siti vanno nominati uno per uno")] : []),
    ...(local.length ? [reach(local, "i nomi della rete di casa non sono ammessi")] : []),
  ];
  if (!reasons.length) return null;
  return `${reasons.join(" ")} I dati restano. Se qualcosa non funziona, aggiornala quando l'autore pubblica una versione nuova, oppure disinstallala.`;
}

export function describePlatforms(m: Manifest): string {
  if (!m.platforms.length) return "Tutti i dispositivi";
  return m.platforms.map((p) => PLATFORM_NAMES[p] ?? p).join(", ");
}

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1).replace(".", ",")} MB`;
}
