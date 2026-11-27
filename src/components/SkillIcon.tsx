type Props = { src: string | null | undefined; name: string; size?: number; filled?: boolean };

/** L'icona di una skill dentro un piccolo anello, parente di quello della Home. */
export default function SkillIcon({ src, name, size = 72, filled = false }: Props) {
  return (
    <span className={"skill-icon" + (filled ? " is-filled" : "")} style={{ width: size, height: size }}>
      {src ? <img src={src} alt="" draggable={false} /> : <span aria-hidden="true">{name.slice(0, 1).toUpperCase()}</span>}
    </span>
  );
}
