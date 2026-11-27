import { lazy, Suspense } from "react";
import { ACCESSORIES, HAIR_COLORS, HAIR_STYLES, PRESETS, SKIN_TONES, TOP_COLORS } from "../avatar/presets";
import AvatarFallback from "../components/AvatarFallback";
import type { AvatarConfig } from "../lib/types";

const Avatar3D = lazy(() => import("../components/Avatar3D"));

type Props = { avatar: AvatarConfig; accent: string; onChange: (next: AvatarConfig) => void };

function Swatches({ label, colors, value, onPick }: { label: string; colors: string[]; value: string; onPick: (c: string) => void }) {
  return (
    <fieldset className="field">
      <legend>{label}</legend>
      <div className="swatches">
        {colors.map((c) => (
          <button
            key={c}
            type="button"
            className="swatch"
            style={{ background: c }}
            aria-label={`${label} ${c}`}
            aria-pressed={value.toLowerCase() === c}
            onClick={() => onPick(c)}
          />
        ))}
      </div>
    </fieldset>
  );
}

function Choices<T extends string>({ label, options, value, onPick }: { label: string; options: { value: T; label: string }[]; value: T; onPick: (v: T) => void }) {
  return (
    <fieldset className="field">
      <legend>{label}</legend>
      <div className="choices">
        {options.map((o) => (
          <button key={o.value} type="button" className="choice" aria-pressed={value === o.value} onClick={() => onPick(o.value)}>
            {o.label}
          </button>
        ))}
      </div>
    </fieldset>
  );
}

export default function Profile({ avatar, accent, onChange }: Props) {
  const set = (patch: Partial<AvatarConfig>) => onChange({ ...avatar, ...patch });
  const same = (a: AvatarConfig) => JSON.stringify(a) === JSON.stringify(avatar);
  return (
    <section className="page profile">
      <div className="profile-stage">
        <Suspense fallback={<AvatarFallback config={avatar} accent={accent} />}>
          <Avatar3D config={avatar} accent={accent} />
        </Suspense>
      </div>
      <div className="profile-form">
        <h1>Il tuo avatar</h1>
        <p className="lede">Parti da un personaggio pronto, poi cambialo come vuoi. Si salva da solo.</p>

        <fieldset className="field">
          <legend>Personaggi pronti</legend>
          <div className="choices">
            {PRESETS.map((p) => (
              <button key={p.name} type="button" className="choice preset" aria-pressed={same(p.config)} onClick={() => onChange(p.config)}>
                <i style={{ background: p.config.skin }} />
                <i style={{ background: p.config.hair }} />
                <i style={{ background: p.config.top }} />
                {p.name}
              </button>
            ))}
          </div>
        </fieldset>

        <Swatches label="Pelle" colors={SKIN_TONES} value={avatar.skin} onPick={(skin) => set({ skin })} />
        <Choices label="Capelli" options={HAIR_STYLES} value={avatar.hairStyle} onPick={(hairStyle) => set({ hairStyle })} />
        {avatar.hairStyle !== "nessuno" && (
          <Swatches label="Colore dei capelli" colors={HAIR_COLORS} value={avatar.hair} onPick={(hair) => set({ hair })} />
        )}
        <Swatches label="Felpa" colors={TOP_COLORS} value={avatar.top} onPick={(top) => set({ top })} />
        <Choices label="Accessorio" options={ACCESSORIES} value={avatar.accessory} onPick={(accessory) => set({ accessory })} />
      </div>
    </section>
  );
}
