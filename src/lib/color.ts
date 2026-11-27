export const DEFAULT_ACCENT = "#1597a8";

export const ACCENTS = [
  { name: "Acqua", value: "#1597a8" },
  { name: "Cielo", value: "#2f7fe0" },
  { name: "Viola", value: "#7a5ce0" },
  { name: "Lampone", value: "#d6457f" },
  { name: "Corallo", value: "#e8623d" },
  { name: "Ambra", value: "#d99a14" },
  { name: "Prato", value: "#2f9e5b" },
  { name: "Grafite", value: "#4a5a66" },
];

export function isHexColor(v: unknown): v is string {
  return typeof v === "string" && /^#[0-9a-f]{6}$/i.test(v);
}

function luminance(hex: string) {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** Colore del testo leggibile sopra `hex`: bianco oppure inchiostro scuro. */
export function inkOn(hex: string) {
  return luminance(hex) > 0.42 ? "#14232b" : "#ffffff";
}

export function applyAccent(hex: string) {
  const root = document.documentElement;
  root.style.setProperty("--accent", hex);
  root.style.setProperty("--accent-ink", inkOn(hex));
}
