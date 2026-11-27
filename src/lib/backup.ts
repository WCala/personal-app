// I messaggi mostrati dopo un'esportazione o un'importazione dei dati di una skill.
// Solo testo, senza DOM né backend: così si provano con Node.
import type { ExportOutcome, ImportMode, ImportOutcome } from "./types";

const documents = (n: number) => (n === 1 ? "1 documento" : `${n} documenti`);

export function exportMessage({ file, documents: n }: ExportOutcome): string {
  return `${n === 1 ? "Esportato" : "Esportati"} ${documents(n)} in ${file}.`;
}

export function importMessage(mode: ImportMode, { imported, older, same }: ImportOutcome): string {
  if (mode === "restore") return `${imported === 1 ? "Ripristinato" : "Ripristinati"} ${documents(imported)}.`;
  const parts = [`${imported === 1 ? "Importato" : "Importati"} ${documents(imported)}`];
  if (older > 0) parts.push(older === 1 ? "1 era più vecchio di quello presente" : `${older} erano più vecchi di quelli presenti`);
  if (same > 0) parts.push(same === 1 ? "1 era già uguale" : `${same} erano già uguali`);
  return parts.join("; ") + ".";
}
