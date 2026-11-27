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
  return doc.body.innerHTML;
}
