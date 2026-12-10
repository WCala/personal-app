import { lazy, Suspense, useMemo, useState } from "react";
import AvatarFallback from "../components/AvatarFallback";
import SetupRing from "../components/SetupRing";
import SkillIcon from "../components/SkillIcon";
import { dockMark } from "../lib/dock";
import { renderNotes } from "../lib/markdown";
import type { AppUpdate, AvatarConfig, Installed } from "../lib/types";

// Il motore 3D è il pezzo più pesante dell'app: lo carichiamo a parte, così
// l'interfaccia compare subito e la mascotte arriva un attimo dopo.
const Avatar3D = lazy(() => import("../components/Avatar3D"));

type Props = {
  avatar: AvatarConfig;
  accent: string;
  installed: Installed[];
  /** Updates left to the user: id → version. */
  updates: Record<string, string>;
  /** A newer version of the app to tell about, unless the user has put the notice away. */
  appUpdate: AppUpdate | null;
  onAppUpdateOpen: () => Promise<void>;
  onAppUpdateLater: () => void;
  ringRef: React.RefObject<HTMLButtonElement | null>;
  onOpenMenu: (origin: { x: number; y: number }) => void;
  onOpenSkill: (id: string) => void;
};

export default function Home({ avatar, accent, installed, updates, appUpdate, onAppUpdateOpen, onAppUpdateLater, ringRef, onOpenMenu, onOpenSkill }: Props) {
  const first = installed.length === 0;
  return (
    <section className={"home" + (first ? "" : " has-dock") + (appUpdate ? " has-update" : "")}>
      {/* Always there, so a screen reader hears the notice when it arrives; the focus stays where it is. */}
      <p className="visually-hidden" role="status">
        {appUpdate ? `È uscita la versione ${appUpdate.version} di Personal.` : ""}
      </p>
      {appUpdate && <UpdateBar update={appUpdate} onOpen={onAppUpdateOpen} onLater={onAppUpdateLater} />}

      {/* The space the ring fits in when the update bar takes some of the page (`.has-update`). */}
      <div className="ring-space">
        <SetupRing label={first ? "Iniziamo il Setup!" : "Aggiungi una skill"} onOpen={onOpenMenu} buttonRef={ringRef}>
          <Suspense fallback={<AvatarFallback config={avatar} accent={accent} />}>
            <Avatar3D config={avatar} accent={accent} />
          </Suspense>
        </SetupRing>
      </div>

      {!first && (
        <nav className="dock" aria-label="Le tue skill">
          {installed.map((s) => {
            const mark = dockMark(s, updates[s.id]);
            return (
              <button
                key={s.id}
                type="button"
                className="dock-item"
                onClick={() => onOpenSkill(s.id)}
                aria-label={mark.label}
              >
                <SkillIcon src={s.icon} name={s.name} size={56} filled />
                {mark.dot && <span className="dock-dot" aria-hidden="true" />}
                <span>{s.name}</span>
              </button>
            );
          })}
        </nav>
      )}
    </section>
  );
}

/**
 * A newer version of the app is out. The notes come from the release on GitHub: text written
 * elsewhere, shown with `renderNotes` (nothing in them loads or opens anything). «Scarica»
 * opens the system browser at an address the backend builds; the app installs nothing.
 */
function UpdateBar({ update, onOpen, onLater }: { update: AppUpdate; onOpen: () => Promise<void>; onLater: () => void }) {
  const [error, setError] = useState("");
  const notes = useMemo(() => (update.notes.trim() ? renderNotes(update.notes) : ""), [update.notes]);
  const open = async () => {
    setError("");
    try {
      await onOpen();
    } catch (e) {
      setError(`Il browser non si è aperto. ${e instanceof Error ? e.message : String(e)} Riprova.`);
    }
  };
  return (
    <section className="update-bar" aria-labelledby="update-title">
      <h2 id="update-title" className="update-title">
        <span className="update-dot" aria-hidden="true" />
        È uscita la versione {update.version}
      </h2>
      {notes && (
        <details>
          <summary>Che cosa cambia</summary>
          <div className="update-notes" tabIndex={0} role="group" aria-label="Che cosa cambia" dangerouslySetInnerHTML={{ __html: notes }} />
        </details>
      )}
      <div className="row">
        <button type="button" className="btn btn-primary" onClick={open}>
          Scarica
        </button>
        <button type="button" className="btn btn-quiet" onClick={onLater}>
          Non ora
        </button>
      </div>
      <p className="help">
        {update.download === "apk" ? "Lo scarica il browser: l'app non installa nulla." : "Si apre nel browser: l'app non installa nulla."}
      </p>
      {error && (
        <p className="notice is-error" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
