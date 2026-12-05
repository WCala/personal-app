import type { ReactNode, RefObject } from "react";
import Icon from "../components/Icon";

// Header of the licenses page, shared by the page and by Settings while the page loads or
// fails: it stays outside the chunk loaded on demand.
export default function LicensesShell({
  onBack,
  busy,
  titleRef,
  children,
}: {
  onBack: () => void;
  busy?: boolean;
  titleRef?: RefObject<HTMLHeadingElement | null>;
  children: ReactNode;
}) {
  return (
    <section className="page settings licenses" aria-busy={busy}>
      <header className="settings-head">
        <button type="button" className="icon-btn" onClick={onBack} aria-label="Torna alle Impostazioni">
          <Icon name="back" />
        </button>
        <h1 ref={titleRef} tabIndex={titleRef ? -1 : undefined}>
          Licenze
        </h1>
      </header>
      {children}
    </section>
  );
}
