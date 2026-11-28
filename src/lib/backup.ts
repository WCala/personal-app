// I messaggi mostrati dopo un'esportazione o un'importazione dei dati di una skill.
// Solo testo, senza DOM né backend: così si provano con Node.
import type { ExportOutcome, ImportMode, ImportOutcome, OriginConfirm } from "./types";

const documents = (n: number) => (n === 1 ? "1 documento" : `${n} documenti`);

export function exportMessage({ file, documents: n }: ExportOutcome): string {
  // Su Android il sistema non dice come si chiama il file scelto.
  return `${n === 1 ? "Esportato" : "Esportati"} ${documents(n)}${file ? ` in ${file}` : ""}.`;
}

export function importMessage(mode: ImportMode, { imported, older, same, deleted }: ImportOutcome): string {
  if (mode === "restore") return `${imported === 1 ? "Ripristinato" : "Ripristinati"} ${documents(imported)}.`;
  const parts = [`${imported === 1 ? "Importato" : "Importati"} ${documents(imported)}`];
  if (older > 0) parts.push(older === 1 ? "1 era più vecchio di quello presente" : `${older} erano più vecchi di quelli presenti`);
  if (same > 0) parts.push(same === 1 ? "1 era già uguale" : `${same} erano già uguali`);
  // Per ultimi: «più vecchi di quelli presenti» non li descrive (presenti non sono), e la
  // frase finisce dicendo come riaverli.
  if (deleted > 0) {
    parts.push(
      deleted === 1
        ? "1 era stato cancellato dopo il backup: per riaverlo usa «Ripristina dal backup»"
        : `${deleted} erano stati cancellati dopo il backup: per riaverli usa «Ripristina dal backup»`,
    );
  }
  return parts.join("; ") + ".";
}

/** Il backup viene da un repository, la skill installata da un altro: lo si dice prima di chiedere. */
export function originWarning({ fileOrigin, skillOrigin }: Pick<OriginConfirm, "fileOrigin" | "skillOrigin">): string {
  // Tra virgolette: la provenienza del file è testo scritto da chi ha fatto il file, e non
  // deve potersi confondere con le parole dell'app.
  const skill = skillOrigin === null ? "una cartella di questo dispositivo" : `«${skillOrigin}»`;
  return `Questo backup viene da «${fileOrigin}», la skill installata da ${skill}.`;
}
