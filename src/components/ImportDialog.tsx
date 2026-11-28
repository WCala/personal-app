import { useEffect, useRef } from "react";
import type { ImportMode } from "../lib/types";
import { useBack } from "../lib/useBack";

type Props = {
  skillName: string;
  /** Con la sincronizzazione accesa: i dispositivi che il ripristino sostituirà. */
  replaced?: string[];
  onChoose: (mode: ImportMode) => void;
  onCancel: () => void;
};

/** Come usare un file di backup: lo si decide prima di scegliere il file. */
export default function ImportDialog({ skillName, replaced = [], onChoose, onCancel }: Props) {
  const ref = useRef<HTMLDialogElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  useBack(true, onCancel);
  useEffect(() => {
    const d = ref.current!;
    if (!d.open) d.showModal();
    // Il fuoco parte da «Annulla»: per importare serve un gesto esplicito.
    cancel.current?.focus();
    return () => d.close();
  }, []);
  return (
    <dialog
      ref={ref}
      className="confirm"
      aria-labelledby="import-title"
      onCancel={(e) => {
        e.preventDefault();
        onCancel();
      }}
    >
      <h2 id="import-title">Importare i dati in {skillName}?</h2>
      <div className="confirm-body">
        <p>Prima scegli come usare il file, poi quale file.</p>
        <div className="import-options">
          <button type="button" className="import-option" onClick={() => onChoose("merge")}>
            <strong>Importa</strong>
            <span>Aggiunge ciò che manca. Dove hai già una versione più recente, resta la tua.</span>
          </button>
          <button type="button" className="import-option" onClick={() => onChoose("restore")}>
            <strong>Ripristina dal backup</strong>
            <span>
              I dati del file sostituiscono quelli presenti, anche se più recenti o cancellati. Ciò che hai aggiunto dopo il
              backup resta.
              {replaced.length > 0 &&
                ` Con la sincronizzazione accesa questo dispositivo diventa la fonte: ${replaced.join(", ")} ${replaced.length === 1 ? "verrà sostituito" : "verranno sostituiti"}, dopo un backup automatico.`}
            </span>
          </button>
        </div>
      </div>
      <div className="confirm-actions">
        <button ref={cancel} type="button" className="btn" onClick={onCancel}>
          Annulla
        </button>
      </div>
    </dialog>
  );
}
