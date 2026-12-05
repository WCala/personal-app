// The parameters a skill sends travel to the backend as text. They are written the way Tauri
// 2.12.7 wrote an IPC message (`scripts/process-ipc-message-fn.js`), so what a skill sees does
// not change: a Map becomes an object, a Uint8Array or an ArrayBuffer a list of numbers.
const TO_IPC_KEY = "__TAURI_TO_IPC_KEY__";

function asTauri(_key: string, value: unknown): unknown {
  if (value instanceof Map) return Object.fromEntries(value.entries());
  if (value instanceof Uint8Array) return Array.from(value);
  if (value instanceof ArrayBuffer) return Array.from(new Uint8Array(value));
  // Tauri called this key as a function. After a structured clone it never is one, so the
  // call throws, as it did in Tauri.
  if (typeof value === "object" && value !== null && TO_IPC_KEY in value) {
    return (value as Record<string, () => unknown>)[TO_IPC_KEY]();
  }
  return value;
}

/** Throws a TypeError on a BigInt or a cycle, as `invoke` did. */
export function paramsText(params: unknown): string {
  return JSON.stringify(params ?? null, asTauri);
}
