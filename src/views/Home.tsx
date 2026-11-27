import { lazy, Suspense } from "react";
import AvatarFallback from "../components/AvatarFallback";
import SetupRing from "../components/SetupRing";
import SkillIcon from "../components/SkillIcon";
import type { AvatarConfig, Installed } from "../lib/types";

// Il motore 3D è il pezzo più pesante dell'app: lo carichiamo a parte, così
// l'interfaccia compare subito e la mascotte arriva un attimo dopo.
const Avatar3D = lazy(() => import("../components/Avatar3D"));

type Props = {
  avatar: AvatarConfig;
  accent: string;
  installed: Installed[];
  ringRef: React.RefObject<HTMLButtonElement | null>;
  onOpenMenu: (origin: { x: number; y: number }) => void;
  onOpenSkill: (id: string) => void;
};

export default function Home({ avatar, accent, installed, ringRef, onOpenMenu, onOpenSkill }: Props) {
  const first = installed.length === 0;
  return (
    <section className={"home" + (first ? "" : " has-dock")}>
      <SetupRing label={first ? "Iniziamo il Setup!" : "Aggiungi una skill"} onOpen={onOpenMenu} buttonRef={ringRef}>
        <Suspense fallback={<AvatarFallback config={avatar} accent={accent} />}>
          <Avatar3D config={avatar} accent={accent} />
        </Suspense>
      </SetupRing>

      {!first && (
        <nav className="dock" aria-label="Le tue skill">
          {installed.map((s) => (
            <button key={s.id} type="button" className="dock-item" onClick={() => onOpenSkill(s.id)}>
              <SkillIcon src={s.icon} name={s.name} size={56} filled />
              <span>{s.name}</span>
            </button>
          ))}
        </nav>
      )}
    </section>
  );
}
