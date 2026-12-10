import type { SettingSpec, SettingsPage } from "./types";

/** The entries shown on a page: `page` null → the main page (entries without `page`). */
export function entriesOn(specs: SettingSpec[], page: string | null): SettingSpec[] {
  return specs.filter((s) => (s.page ?? null) === page);
}

/** The declared pages that have at least one entry, in their order. */
export function pagesWith(pages: SettingsPage[] | undefined, specs: SettingSpec[]): SettingsPage[] {
  return (pages ?? []).filter((p) => specs.some((s) => s.page === p.id));
}
