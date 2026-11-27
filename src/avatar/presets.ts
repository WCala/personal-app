import type { Accessory, AvatarConfig, HairStyle } from "../lib/types";

export const PRESETS: { name: string; config: AvatarConfig }[] = [
  { name: "Mora", config: { skin: "#f2c7a5", hair: "#8a5a3c", hairStyle: "caschetto", top: "#2f4a73", accessory: "nessuno" } },
  { name: "Leo", config: { skin: "#e0a77e", hair: "#2b2420", hairStyle: "corti", top: "#c9435f", accessory: "occhiali" } },
  { name: "Nina", config: { skin: "#8d5a3b", hair: "#1c1a1a", hairStyle: "chignon", top: "#e8a13d", accessory: "nessuno" } },
  { name: "Sam", config: { skin: "#f6d7c0", hair: "#d9a441", hairStyle: "ricci", top: "#2f9e5b", accessory: "cuffie" } },
  { name: "Ale", config: { skin: "#c98e63", hair: "#5b3a29", hairStyle: "corti", top: "#4a5a66", accessory: "cappellino" } },
];

export const DEFAULT_AVATAR: AvatarConfig = PRESETS[0].config;

export const SKIN_TONES = ["#f6d7c0", "#f2c7a5", "#e0a77e", "#c98e63", "#8d5a3b", "#5e3a26"];
export const HAIR_COLORS = ["#1c1a1a", "#2b2420", "#5b3a29", "#8a5a3c", "#d9a441", "#c9552e", "#9aa4ab", "#7a5ce0"];
export const TOP_COLORS = ["#2f4a73", "#4a5a66", "#c9435f", "#e8a13d", "#2f9e5b", "#7a5ce0", "#1597a8", "#f1ede4"];

export const HAIR_STYLES: { value: HairStyle; label: string }[] = [
  { value: "caschetto", label: "Caschetto" },
  { value: "corti", label: "Corti" },
  { value: "chignon", label: "Chignon" },
  { value: "ricci", label: "Ricci" },
  { value: "nessuno", label: "Nessuno" },
];

export const ACCESSORIES: { value: Accessory; label: string }[] = [
  { value: "nessuno", label: "Nessuno" },
  { value: "occhiali", label: "Occhiali" },
  { value: "cappellino", label: "Cappellino" },
  { value: "cuffie", label: "Cuffie" },
];

/**
 * Lo stesso avatar, voce per voce. L'ordine delle chiavi non conta: quello di un personaggio
 * pronto e quello di `normalizeAvatar` sono diversi.
 */
export function sameAvatar(a: AvatarConfig, b: AvatarConfig): boolean {
  const keys = Object.keys(a) as (keyof AvatarConfig)[];
  return keys.length === Object.keys(b).length && keys.every((k) => a[k] === b[k]);
}

const HEX = /^#[0-9a-f]{6}$/i;

/** Rende valido un profilo letto dall'archivio, qualunque cosa contenga. */
export function normalizeAvatar(raw: unknown): AvatarConfig {
  const r = (raw ?? {}) as Partial<AvatarConfig>;
  const color = (v: unknown, fallback: string) => (typeof v === "string" && HEX.test(v) ? v : fallback);
  return {
    skin: color(r.skin, DEFAULT_AVATAR.skin),
    hair: color(r.hair, DEFAULT_AVATAR.hair),
    top: color(r.top, DEFAULT_AVATAR.top),
    hairStyle: HAIR_STYLES.some((h) => h.value === r.hairStyle) ? r.hairStyle! : DEFAULT_AVATAR.hairStyle,
    accessory: ACCESSORIES.some((a) => a.value === r.accessory) ? r.accessory! : DEFAULT_AVATAR.accessory,
  };
}
