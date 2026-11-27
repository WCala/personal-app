import type { Backend } from "./types";

export const isTauri = "__TAURI_INTERNALS__" in window;

/** Il backend vero dentro l'app, quello finto nel browser. */
export const backendReady: Promise<Backend> = (isTauri ? import("./tauri") : import("./mock")).then((m) => m.backend);
