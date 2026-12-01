import DOMPurify from "dompurify";
import { marked } from "marked";

/**
 * Il README arriva dal repository: è testo scritto da altri. Lo convertiamo in HTML
 * e lo ripuliamo; i percorsi relativi (immagini, link) vengono risolti sul repository.
 */
export function renderReadme(markdown: string, baseUrl: string | null): string {
  const html = marked.parse(markdown, { async: false, gfm: true }) as string;
  const clean = DOMPurify.sanitize(html, {
    USE_PROFILES: { html: true },
    FORBID_TAGS: ["style", "form", "input", "button", "iframe", "video", "audio"],
    FORBID_ATTR: ["style", "class", "id"],
  });
  const doc = new DOMParser().parseFromString(`<body>${clean}</body>`, "text/html");

  const resolve = (value: string | null) => {
    if (!value) return null;
    try {
      const url = baseUrl ? new URL(value, baseUrl) : new URL(value);
      return url.protocol === "https:" || url.protocol === "http:" ? url.href : null;
    } catch {
      return null;
    }
  };

  doc.querySelectorAll("img").forEach((img) => {
    const src = resolve(img.getAttribute("src"));
    if (src) {
      img.setAttribute("src", src);
      img.setAttribute("loading", "lazy");
    } else {
      img.remove();
    }
  });
  doc.querySelectorAll("a").forEach((a) => {
    const href = resolve(a.getAttribute("href"));
    if (href) a.setAttribute("href", href);
    else a.removeAttribute("href");
  });
  // Il primo titolo ripete il nome della skill, già mostrato in testa alla pagina.
  const first = doc.body.firstElementChild;
  if (first?.tagName === "H1") first.remove();
  wrapTables(doc);
  return doc.body.innerHTML;
}

/**
 * Puts every table in its own box that scrolls sideways, so a wide table never widens the
 * page. The box takes focus, so the keyboard can scroll it too; with more than one table
 * each box gets its own name. Runs after DOMPurify: the class and attributes are the app's,
 * the author's ones have already been removed.
 */
/**
 * What changed in a skill (its `NOVITA.md`): text written by others, shown in the app's own
 * Settings. Nothing in it may load or open anything: no images, no links (their text stays),
 * no media, no forms.
 */
export const NOTES_FORBIDDEN_TAGS = ["style", "form", "input", "button", "iframe", "video", "audio", "img", "picture", "source", "a", "svg", "math", "object", "embed"];

export function renderNotes(markdown: string): string {
  const html = marked.parse(markdown, { async: false, gfm: true }) as string;
  return DOMPurify.sanitize(html, {
    USE_PROFILES: { html: true },
    FORBID_TAGS: NOTES_FORBIDDEN_TAGS,
    FORBID_ATTR: ["style", "class", "id", "src", "srcset", "href"],
  });
}

export function wrapTables(doc: Document): void {
  const tables = doc.querySelectorAll("table");
  tables.forEach((table, i) => {
    const box = doc.createElement("div");
    box.className = "readme-table";
    box.setAttribute("role", "region");
    box.setAttribute("aria-label", tables.length > 1 ? `Tabella ${i + 1} di ${tables.length}` : "Tabella");
    box.setAttribute("tabindex", "0");
    table.before(box);
    box.append(table);
  });
}
