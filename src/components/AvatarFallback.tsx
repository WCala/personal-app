import type { AvatarConfig } from "../lib/types";

/** Versione piatta della mascotte: si vede mentre il 3D si carica, o se la grafica 3D non è disponibile. */
export default function AvatarFallback({ config, accent }: { config: AvatarConfig; accent: string }) {
  const hasHair = config.hairStyle !== "nessuno";
  return (
    <div className="avatar3d">
      <svg viewBox="0 0 200 200" aria-hidden="true">
        <ellipse cx="100" cy="183" rx="72" ry="9" fill={accent} opacity="0.3" />
        <path d="M36 184c0-42 22-66 64-66s64 24 64 66z" fill={config.top} />
        <rect x="90" y="100" width="20" height="24" rx="8" fill={config.skin} />
        {hasHair && config.hairStyle === "caschetto" && <rect x="56" y="48" width="88" height="78" rx="38" fill={config.hair} />}
        <ellipse cx="100" cy="78" rx="36" ry="38" fill={config.skin} />
        {hasHair && <path d="M63 76c-3-28 12-44 37-44s40 16 37 44c-10-16-22-24-37-24s-27 8-37 24z" fill={config.hair} />}
        {config.hairStyle === "chignon" && <circle cx="100" cy="30" r="13" fill={config.hair} />}
        <circle cx="87" cy="82" r="4" fill="#3a2a22" />
        <circle cx="113" cy="82" r="4" fill="#3a2a22" />
        <path d="M89 96q11 9 22 0" fill="none" stroke="#a8434f" strokeWidth="3" strokeLinecap="round" />
      </svg>
    </div>
  );
}
