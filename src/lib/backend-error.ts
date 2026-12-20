/**
 * The error of a backend command as the interface sees it. The backend sends text; a refusal
 * of `net.*` or `site.pick` arrives as `{ message, code, retryAfterMs? }` (`crates/core/src/error.rs`). The
 * message is the same text either way: the code is only added, and only the codes
 * listed here get through to a skill (`gesture` is the bridge's own, `bridge.ts`). `catalog_changed` (problema noto 1, the catalog changed
 * between the card and the install) is read apart, as `catalogChanged`, and never reaches a skill.
 */
export const NET_CODES = ["permission", "address", "network", "too_large", "rate", "not_image", "gesture", "busy", "unavailable"] as const;

export type NetCode = (typeof NET_CODES)[number];

export type BackendError = Error & { code?: NetCode; retryAfterMs?: number; catalogChanged?: true };

export function backendError(e: unknown): BackendError {
  if (typeof e === "string") return new Error(e);
  if (e instanceof Error) return e;
  const raw = e as { message?: unknown; code?: unknown; retryAfterMs?: unknown } | null | undefined;
  const error: BackendError = new Error(typeof raw?.message === "string" ? raw.message : "Operazione non riuscita");
  if (typeof raw?.code === "string" && (NET_CODES as readonly string[]).includes(raw.code)) {
    error.code = raw.code as NetCode;
  }
  if (raw?.code === "catalog_changed") error.catalogChanged = true;
  const wait = raw?.retryAfterMs;
  if (typeof wait === "number" && Number.isFinite(wait) && wait >= 0) error.retryAfterMs = wait;
  return error;
}
