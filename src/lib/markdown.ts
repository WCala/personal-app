import DOMPurify from "dompurify";
import { marked } from "marked";

/**
 * Il README arriva dal repository: è testo scritto da altri. Lo convertiamo in HTML
 * e lo ripuliamo; i percorsi relativi (immagini, link) vengono risolti sul repository.
 */
export function renderReadme(markdown: string, baseUrl: string | null): string {
  const html = marked.parse(cutReadme(markdown), { async: false, gfm: true }) as string;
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

/** The line that ends what the catalog card shows of a README: below it is for developers. */
export const README_END = "<!-- personal:end -->";

/**
 * The README up to the first line that is exactly `README_END` (spaces at the sides aside),
 * outside fenced code blocks (``` and ~~~); all of it when there is no such line. Works on
 * the raw Markdown, before `marked`: DOMPurify removes comments.
 */
export function cutReadme(markdown: string): string {
  let fence: { char: string; length: number } | null = null;
  let offset = 0;
  for (const line of markdown.split("\n")) {
    const run = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(line.trimEnd());
    if (fence) {
      // Closed only by the same character, at least as many times, and nothing else.
      if (run && run[1][0] === fence.char && run[1].length >= fence.length && !run[2].trim()) fence = null;
    } else if (run && !(run[1][0] === "`" && run[2].includes("`"))) {
      fence = { char: run[1][0], length: run[1].length };
    } else if (line.trim() === README_END) {
      return markdown.slice(0, offset);
    }
    offset += line.length + 1;
  }
  return markdown;
}

/**
 * What changed in a skill (its `NOVITA.md`): text written by others, shown in the app's own
 * Settings. Nothing in it may load or open anything: only a short list of text tags, with no
 * attributes at all (no `src`, `href`, `background`, `style`…); links and images keep only
 * their text.
 */
export const NOTES_TAGS = ["p", "br", "ul", "ol", "li", "strong", "em", "b", "i", "code", "pre", "h1", "h2", "h3", "h4", "h5", "h6", "blockquote", "hr"];

/** More than 32 quote or list markers at the start of one line: nesting nobody writes by hand. */
const TOO_DEEP = /^(?:[ \t]*(?:>|[-*+]|\d{1,9}[.)])){33}/m;

export function renderNotes(markdown: string): string {
  try {
    if (TOO_DEEP.test(markdown)) throw new Error("too deep");
    const html = marked.parse(markdown, { async: false, gfm: true }) as string;
    // `data-*` and `aria-*` pass DOMPurify's attribute list unless they are turned off too.
    return DOMPurify.sanitize(html, { ALLOWED_TAGS: NOTES_TAGS, ALLOWED_ATTR: [], ALLOW_DATA_ATTR: false, ALLOW_ARIA_ATTR: false });
  } catch {
    // This runs while React draws the app's page, on text the app has saved: an exception
    // here would leave the page blank at every start. On text nested thousands of times
    // (`>` or `- ` repeated) `marked` throws where the stack is small, and elsewhere makes
    // thousands of elements one inside the other: then the notes are shown as plain text.
    const text = markdown.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
    return `<pre>${text}</pre>`;
  }
}

/**
 * Puts every table in its own box that scrolls sideways, so a wide table never widens the
 * page. The box takes focus, so the keyboard can scroll it too; with more than one table
 * each box gets its own name. Runs after DOMPurify: the class and attributes are the app's,
 * the author's ones have already been removed.
 */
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
