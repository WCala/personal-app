import { useEffect, useRef, useState } from "react";
import Icon from "./Icon";

export type Action = {
  label: string;
  /** Un'azione che toglie qualcosa: sta in fondo, staccata dalle altre. */
  danger?: boolean;
  onSelect: () => void;
};

/** Il bottone «Altre azioni» con il suo menu, che cresce dal bottone. */
export default function ActionsMenu({ actions, disabled }: { actions: Action[]; disabled?: boolean }) {
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const toggle = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!open) return;
    root.current?.querySelector<HTMLButtonElement>("[role=menuitem]")?.focus();
    const outside = (e: PointerEvent) => {
      if (!root.current?.contains(e.target as Node)) setOpen(false);
    };
    // Un tocco dentro il riquadro della skill non arriva a questa pagina: lo dice la perdita del fuoco.
    const blurred = () => setOpen(false);
    document.addEventListener("pointerdown", outside);
    window.addEventListener("blur", blurred);
    return () => {
      document.removeEventListener("pointerdown", outside);
      window.removeEventListener("blur", blurred);
    };
  }, [open]);

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "Escape" || e.key === "Tab") {
      if (e.key === "Escape") {
        // Chiude solo il menu, non ciò che sta sotto.
        e.stopPropagation();
        toggle.current?.focus();
      }
      setOpen(false);
      return;
    }
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const items = [...(root.current?.querySelectorAll<HTMLButtonElement>("[role=menuitem]") ?? [])];
    const at = items.indexOf(document.activeElement as HTMLButtonElement);
    const down = e.key === "ArrowDown";
    // Con il fuoco fuori dalle voci si parte dalla prima, o dall'ultima andando in su.
    const next = at < 0 ? (down ? 0 : items.length - 1) : (at + (down ? 1 : items.length - 1)) % items.length;
    items[next]?.focus();
  };

  return (
    <div className="actions" ref={root} onKeyDown={open ? onKeyDown : undefined}>
      <button
        ref={toggle}
        type="button"
        className="icon-btn"
        aria-label="Altre azioni"
        aria-haspopup="menu"
        aria-expanded={open}
        disabled={disabled}
        onClick={() => setOpen((v) => !v)}
      >
        <Icon name="more" />
      </button>
      {open && (
        <ul className="actions-list" role="menu" aria-label="Altre azioni">
          {actions.map((a) => (
            <li key={a.label} role="none" className={a.danger ? "is-apart" : undefined}>
              <button
                type="button"
                role="menuitem"
                className={"actions-item" + (a.danger ? " is-danger" : "")}
                onClick={() => {
                  // Il fuoco torna al bottone prima che la voce sparisca: la finestra che
                  // si apre ora lo ritroverà lì quando si chiude.
                  toggle.current?.focus();
                  setOpen(false);
                  a.onSelect();
                }}
              >
                {a.label}
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
