import type { Installed } from "./types";

/** What the Home dock shows on a skill's icon: the dot, and the accessible name with it. */
export type DockMark = { dot: boolean; label: string | undefined };

export function dockMark(skill: Pick<Installed, "name" | "version" | "updatedByItself">, update: string | undefined): DockMark {
  if (update) return { dot: true, label: `${skill.name}, aggiornamento disponibile` };
  if (skill.updatedByItself === true) return { dot: true, label: `${skill.name}, aggiornata alla ${skill.version}` };
  return { dot: false, label: undefined };
}
