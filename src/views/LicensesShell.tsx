import { useEffect, useRef, type ReactNode } from "react";
import Icon from "../components/Icon";

// Header of the licenses page. It stays mounted while the page's code and data load, so the
// focus set on the title when the page opens is not lost when the content arrives.
export default function LicensesShell({ onBack, children }: { onBack: () => void; children: ReactNode }) {
  const title = useRef<HTMLHeadingElement>(null);
  useEffect(() => title.current?.focus(), []);
  return (
    <section className="page settings licenses">
      <header className="settings-head">
        <button type="button" className="icon-btn" onClick={onBack} aria-label="Torna alle Impostazioni">
          <Icon name="back" />
        </button>
        <h1 ref={title} id="licenses-title" tabIndex={-1}>
          Licenze
        </h1>
      </header>
      {children}
    </section>
  );
}
