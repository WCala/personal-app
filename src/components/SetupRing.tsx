import { useRef, type ReactNode } from "react";

type Props = {
  label: string;
  onOpen: (origin: { x: number; y: number }) => void;
  children: ReactNode;
  buttonRef?: React.RefObject<HTMLButtonElement | null>;
};

/**
 * L'anello intorno alla mascotte. È un unico grande bottone: apre l'elenco delle
 * skill, che si allarga a partire dal centro dell'anello.
 */
export default function SetupRing({ label, onOpen, children, buttonRef }: Props) {
  const own = useRef<HTMLButtonElement>(null);
  const ref = buttonRef ?? own;
  const open = () => {
    const r = ref.current!.getBoundingClientRect();
    onOpen({ x: r.left + r.width / 2, y: r.top + r.height / 2 });
  };
  return (
    <div className="ring">
      <button ref={ref} type="button" className="ring-button" onClick={open} aria-label={label}>
        <svg viewBox="0 0 400 400" aria-hidden="true">
          <defs>
            <path id="ring-arc" d="M 50 200 A 150 150 0 0 1 350 200" />
          </defs>
          <circle className="ring-halo" cx="200" cy="200" r="191" />
          <circle className="ring-band" cx="200" cy="200" r="150" />
          <circle className="ring-edge" cx="200" cy="200" r="118" />
          <text className="ring-text">
            <textPath href="#ring-arc" startOffset="50%" textAnchor="middle" dominantBaseline="central">
              {label}
            </textPath>
          </text>
        </svg>
      </button>
      <div className="ring-avatar">{children}</div>
    </div>
  );
}
