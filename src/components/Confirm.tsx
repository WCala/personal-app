import { useEffect, useRef, useState, type ReactNode } from "react";
import { useBack } from "../lib/useBack";

type Props = {
  title: string;
  confirmLabel: string;
  danger?: boolean;
  /**
   * Per le richieste che arrivano da una skill: il bottone di conferma si attiva dopo questo
   * tempo, così un tocco già in corso (magari suggerito dalla skill) non conferma al posto
   * dell'utente.
   */
  confirmDelayMs?: number;
  onConfirm: () => void;
  onCancel: () => void;
  children: ReactNode;
};

export default function Confirm({ title, confirmLabel, danger, confirmDelayMs = 0, onConfirm, onCancel, children }: Props) {
  const ref = useRef<HTMLDialogElement>(null);
  const [armed, setArmed] = useState(confirmDelayMs <= 0);
  // «Indietro» di Android vale «Annulla», mai la conferma.
  useBack(true, onCancel);
  useEffect(() => {
    if (confirmDelayMs <= 0) return;
    const timer = setTimeout(() => setArmed(true), confirmDelayMs);
    return () => clearTimeout(timer);
  }, [confirmDelayMs]);
  useEffect(() => {
    const d = ref.current!;
    if (!d.open) d.showModal();
    return () => d.close();
  }, []);
  // Il fuoco parte da «Annulla»: per confermare serve un gesto esplicito.
  return (
    <dialog
      ref={ref}
      className="confirm"
      aria-labelledby="confirm-title"
      onCancel={(e) => {
        e.preventDefault();
        onCancel();
      }}
    >
      <h2 id="confirm-title">{title}</h2>
      <div className="confirm-body">{children}</div>
      <div className="confirm-actions">
        <button type="button" className="btn" onClick={onCancel}>
          Annulla
        </button>
        <button type="button" className={"btn " + (danger ? "btn-danger" : "btn-primary")} onClick={onConfirm} disabled={!armed}>
          {confirmLabel}
        </button>
      </div>
    </dialog>
  );
}
