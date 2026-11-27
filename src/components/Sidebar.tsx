import Icon from "./Icon";

export type Section = "home" | "profile" | "settings";

const ITEMS: { id: Section; label: string; icon: string }[] = [
  { id: "home", label: "Home", icon: "home" },
  { id: "profile", label: "Profilo", icon: "user" },
  { id: "settings", label: "Impostazioni", icon: "gear" },
];

export default function Sidebar({ current, onSelect }: { current: Section | null; onSelect: (s: Section) => void }) {
  return (
    <nav className="sidebar" aria-label="Sezioni">
      {ITEMS.map((item) => (
        <button
          key={item.id}
          type="button"
          className={"side-item" + (item.id === "settings" ? " is-last" : "")}
          aria-current={current === item.id ? "page" : undefined}
          onClick={() => onSelect(item.id)}
        >
          <Icon name={item.icon} size={24} />
          <span>{item.label}</span>
        </button>
      ))}
    </nav>
  );
}
