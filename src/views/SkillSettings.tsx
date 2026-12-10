import { useCallback, useEffect, useRef, useState } from "react";
import Icon from "../components/Icon";
import SkillIcon from "../components/SkillIcon";
import { renderNotes } from "../lib/markdown";
import { entriesOn, pagesWith } from "../lib/settingsPages";
import { useBack } from "../lib/useBack";
import { SKILL_SETTINGS_COLLECTION, type Backend, type Installed, type LoggedUpdate, type MarkOption, type Marks, type SettingSpec, type SettingValues } from "../lib/types";

type Props = { skill: Installed; backend: Backend; deviceSettings: boolean; pages: boolean; onBack: () => void };

/** What is open inside the skill's settings when it has pages: one of its pages, or «Novità». */
type Open = { kind: "page"; id: string } | { kind: "news" };

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));
const asNumber = (text: string) => Number(text.trim().replace(",", "."));
/** The non-empty ids as one `aria-describedby` value, or none. */
const ids = (...list: (string | false | undefined)[]) => list.filter(Boolean).join(" ") || undefined;
const shown = (value: unknown) => (typeof value === "number" ? String(value).replace(".", ",") : typeof value === "string" ? value : "");

type DraftProps = {
  id: string;
  value: unknown;
  /** Cambia quando la pagina ha accolto ciò che è stato scritto in questo campo: la bozza torna al valore salvato. */
  revision: number;
  numeric: boolean;
  describedBy?: string;
  invalid: boolean;
  onSave: (text: string) => void;
};

/** Un campo che si salva quando lo si lascia o si preme Invio, non a ogni tasto. */
function Draft({ id, value, revision, numeric, describedBy, invalid, onSave }: DraftProps) {
  const [draft, setDraft] = useState(shown(value));
  // Vero da quando l'utente scrive a quando ciò che ha scritto parte per essere salvato.
  // Si salva solo ciò che ha scritto lui: Invio e poi l'uscita dal campo sono una scrittura
  // sola, e un campo mai toccato non riscrive nulla.
  const dirty = useRef(false);
  useEffect(() => {
    // Il campo segue il valore salvato, ma ciò che l'utente sta scrivendo non si sovrascrive.
    if (!dirty.current) setDraft(shown(value));
  }, [value, revision]);
  const commit = () => {
    if (!dirty.current) return;
    dirty.current = false;
    onSave(draft);
  };
  return (
    <input
      id={id}
      value={draft}
      inputMode={numeric ? "decimal" : undefined}
      maxLength={numeric ? 24 : 200}
      autoComplete="off"
      spellCheck={false}
      aria-describedby={describedBy}
      aria-invalid={invalid || undefined}
      onChange={(e) => {
        dirty.current = true;
        setDraft(e.target.value);
      }}
      onBlur={commit}
      onKeyDown={(e) => e.key === "Enter" && commit()}
    />
  );
}

/** The notes of one update; with a single version, without its heading (the line above says it). */
const notesOf = (u: LoggedUpdate) => {
  const headings = u.novita.match(/^## .*$/gm) ?? [];
  return headings.length === 1 ? u.novita.replace(/^## .*$/m, "") : u.novita;
};

const when = (ms: number) => {
  const d = new Date(ms);
  const day = d.toLocaleDateString("it-IT", { day: "numeric", month: "long", year: "numeric" });
  const time = d.toLocaleTimeString("it-IT", { hour: "2-digit", minute: "2-digit" });
  return `${day}, ${time}`;
};

/** The id of the `h1` of the «Novità» page. */
const NEWS_TITLE = "settings-news-title";

/**
 * The updates recorded on this device (those the app made by itself, and those that wiped
 * the skill's data), newest first, with what changed
 * as the skill tells it (its `NOVITA.md`, without images or links: `renderNotes`).
 * `inPage`: it is the whole «Novità» page, so the page's `h1` (`NEWS_TITLE`) is its title.
 */
function UpdateLog({ skillId, backend, inPage }: { skillId: string; backend: Backend; inPage: boolean }) {
  const [log, setLog] = useState<LoggedUpdate[] | null>(null);
  useEffect(() => {
    let alive = true;
    backend
      .skillUpdateLog(skillId)
      .then((entries) => alive && setLog(entries))
      .catch(() => alive && setLog([]));
    return () => {
      alive = false;
    };
  }, [backend, skillId]);
  if (log === null) return null;
  const title = inPage ? NEWS_TITLE : "aggiornamenti";
  return (
    <section className="field setting" aria-labelledby={inPage ? undefined : title}>
      {!inPage && <h2 id={title}>Aggiornamenti</h2>}
      {log.length === 0 ? (
        <p className="help">{inPage ? "Ancora nessun aggiornamento su questo dispositivo." : "Nessun aggiornamento registrato su questo dispositivo."}</p>
      ) : (
        <ul className="repos update-log" aria-labelledby={title}>
          {log.map((u) => (
            <li key={`${u.data}:${u.a}`}>
              <div>
                <strong>
                  Dalla {u.da} alla {u.a}
                </strong>
                <small>{when(u.data)}</small>
                {u.azzerati && <small>Dati azzerati con questo aggiornamento.</small>}
                {u.novita && <div className="update-notes" dangerouslySetInnerHTML={{ __html: renderNotes(notesOf(u)) }} />}
              </div>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

/**
 * Le impostazioni che una skill ha dichiarato nel manifest. Qui non gira codice della
 * skill: le voci le disegna l'app, e ogni testo che arriva dalla skill (etichette, scelte,
 * elementi di un elenco) finisce in un nodo di testo, mai in HTML. I valori passano dal
 * backend, che li controlla sul manifest approvato all'installazione.
 */
export default function SkillSettings({ skill, backend, deviceSettings, pages, onBack }: Props) {
  const specs = skill.manifest.settings ?? [];
  const hasMarks = specs.some((s) => s.type === "marks");
  const [values, setValues] = useState<SettingValues | null>(null);
  // The elements of the `marks` settings, as the skill last gave them (by setting id), and for
  // each of those settings the element whose mark was last touched: a refusal shows under it.
  const [lists, setLists] = useState<Record<string, MarkOption[]>>({});
  const [touched, setTouched] = useState<Record<string, string>>({});
  const [loadError, setLoadError] = useState("");
  const [errors, setErrors] = useState<ReadonlyMap<string, string>>(new Map());
  // Per ogni voce, quante volte la pagina ha accolto ciò che vi è stato scritto (vedi `Draft`).
  const [revisions, setRevisions] = useState<ReadonlyMap<string, number>>(new Map());
  const [pending, setPending] = useState(0);
  const title = useRef<HTMLHeadingElement>(null);
  const [open, setOpen] = useState<Open | null>(null);
  const close = () => {
    // A field saves when it loses the focus (`Draft`). Android's Back key removes it with the
    // page, and a removed field does not always lose it: leave it first, as a tap would.
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    setOpen(null);
  };
  // «Indietro» of Android closes the page first (`useBack` is a stack), then leaves the skill.
  useBack(open !== null, close);
  // Opening a page moves the focus to its title; closing it, back to the row it was opened from.
  const lastRow = useRef<string | null>(null);
  useEffect(() => {
    if (open) {
      lastRow.current = open.kind === "page" ? `settings-page-${open.id}` : "settings-news";
      title.current?.focus();
    } else if (lastRow.current) document.getElementById(lastRow.current)?.focus();
  }, [open]);
  // Letture e scritture vanno al backend una alla volta, nell'ordine in cui sono nate: ogni
  // risposta porta tutti i valori, e così l'ultima applicata è sempre la più recente.
  const queue = useRef<Promise<void>>(Promise.resolve());
  const alive = useRef(true);
  const inOrder = useCallback((work: () => Promise<void>) => {
    setPending((n) => n + 1);
    queue.current = queue.current.then(work).finally(() => alive.current && setPending((n) => n - 1));
    return queue.current;
  }, []);

  const setError = (id: string, text: string) =>
    setErrors((prev) => {
      const next = new Map(prev);
      if (text) next.set(id, text);
      else next.delete(id);
      return next;
    });

  const load = useCallback(
    () =>
      inOrder(async () => {
        try {
          const all = (await backend.skillCall(skill.id, "settings.get", {})) as SettingValues;
          const given = hasMarks ? await backend.skillSettingOptions(skill.id) : {};
          if (!alive.current) return;
          setLists(given);
          setValues(all);
          setLoadError("");
        } catch (e) {
          if (alive.current) setLoadError(message(e));
        }
      }),
    [backend, skill.id, inOrder, hasMarks],
  );

  useEffect(() => {
    alive.current = true;
    load();
    title.current?.focus();
    // Una modifica fatta altrove (dalla skill, domani da un altro dispositivo) si rilegge.
    const stop = backend.onStoreChanged((c) => {
      if (c.ns === `skill:${skill.id}` && c.collection === SKILL_SETTINGS_COLLECTION) load();
    });
    return () => {
      // Le risposte che arrivano dopo l'uscita dalla pagina non toccano più lo stato.
      alive.current = false;
      stop();
    };
  }, [backend, skill.id, load]);

  /** La voce è a posto: via l'eventuale errore, e il suo campo torna a mostrare il valore salvato. */
  const settled = (id: string) => {
    setError(id, "");
    setRevisions((prev) => new Map(prev).set(id, (prev.get(id) ?? 0) + 1));
  };

  const save = (id: string, value: unknown) =>
    inOrder(async () => {
      try {
        const all = (await backend.skillCall(skill.id, "settings.set", { id, value })) as SettingValues;
        if (!alive.current) return;
        setValues(all);
        settled(id);
      } catch (e) {
        if (!alive.current) return;
        // Il backend nomina la voce con il suo id: qui il messaggio sta già sotto la voce.
        const text = message(e).replace(`Impostazione «${id}»: `, "");
        setError(id, text.charAt(0).toUpperCase() + text.slice(1));
      }
    });

  const saveNumber = (id: string, text: string) => {
    const n = asNumber(text);
    if (text.trim() === "" || !Number.isFinite(n)) setError(id, "Scrivi un numero, per esempio 5,99.");
    else save(id, n);
  };

  const range = (s: SettingSpec) =>
    s.min !== undefined && s.max !== undefined
      ? `Da ${shown(s.min)} a ${shown(s.max)}.`
      : s.min !== undefined
        ? `Almeno ${shown(s.min)}.`
        : s.max !== undefined
          ? `Al massimo ${shown(s.max)}.`
          : "";

  const control = (s: SettingSpec, value: unknown) => {
    const id = `setting-${s.id}`;
    const invalid = errors.has(s.id);
    const errorId = invalid ? `${id}-errore` : undefined;
    const noteId = s.scope === "device" && deviceSettings ? `${id}-dispositivo` : undefined;
    switch (s.type) {
      case "boolean":
        return (
          <label className="check">
            <input type="checkbox" checked={value === true} aria-describedby={ids(errorId, noteId)} onChange={(e) => save(s.id, e.target.checked)} />
            {s.label}
          </label>
        );
      case "number": {
        const help = range(s);
        const described = ids(help && `${id}-aiuto`, errorId, noteId);
        return (
          <>
            <label htmlFor={id}>{s.label}</label>
            {help && (
              <p className="help" id={`${id}-aiuto`}>
                {help}
              </p>
            )}
            <div className="row">
              <Draft id={id} value={value} revision={revisions.get(s.id) ?? 0} numeric describedBy={described} invalid={invalid} onSave={(text) => saveNumber(s.id, text)} />
            </div>
          </>
        );
      }
      case "text":
        return (
          <>
            <label htmlFor={id}>{s.label}</label>
            <div className="row">
              <Draft id={id} value={value} revision={revisions.get(s.id) ?? 0} numeric={false} describedBy={ids(errorId, noteId)} invalid={invalid} onSave={(text) => save(s.id, text)} />
            </div>
          </>
        );
      case "choice":
        return (
          <>
            <label htmlFor={id}>{s.label}</label>
            <select id={id} value={typeof value === "string" ? value : ""} aria-describedby={ids(errorId, noteId)} onChange={(e) => save(s.id, e.target.value)}>
              {(s.options ?? []).map((o) => (
                <option key={o.value} value={o.value}>
                  {o.label}
                </option>
              ))}
            </select>
          </>
        );
      case "list": {
        const items = Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : [];
        const remove = async (index: number) => {
          await save(
            s.id,
            items.filter((_, other) => other !== index),
          );
          // Il bottone premuto non c'è più: il fuoco va al titolo dell'elenco, non si perde.
          document.getElementById(id)?.focus();
        };
        return (
          <>
            <h2 id={id} tabIndex={-1}>
              {s.label}
            </h2>
            {items.length > 0 ? (
              <ul className="repos" aria-labelledby={id} aria-describedby={ids(errorId, noteId)}>
                {items.map((item, i) => (
                  <li key={`${i}:${item}`}>
                    <div>{item}</div>
                    {/* Si scrive l'elenco intero: finché un salvataggio è in corso non se ne avvia un altro. */}
                    <button type="button" className="btn btn-quiet" disabled={pending > 0} onClick={() => remove(i)} aria-label={`Togli ${item}`}>
                      Togli
                    </button>
                  </li>
                ))}
              </ul>
            ) : (
              <p className="help">Nessun elemento.</p>
            )}
          </>
        );
      }
      case "marks": {
        const marks: Marks = value && typeof value === "object" ? (value as Marks) : {};
        const list = Object.hasOwn(lists, s.id) ? lists[s.id] : [];
        // One tap puts the mark, a second tap on the same one takes it away. The whole map is
        // written, so while a save is under way another is not started (as for a list).
        const mark = (option: MarkOption, to: "yes" | "no") => {
          if (pending > 0) return;
          const { [option.id]: now, ...rest } = marks;
          // The refusal of an earlier tap does not move under this row while the save is on its way.
          setError(s.id, "");
          setTouched((prev) => ({ ...prev, [s.id]: option.id }));
          save(s.id, now === to ? rest : { ...rest, [option.id]: to });
        };
        const toggle = (option: MarkOption, to: "yes" | "no") => (
          <button
            type="button"
            className={`mark is-${to}`}
            aria-pressed={marks[option.id] === to}
            aria-disabled={pending > 0 || undefined}
            aria-describedby={invalid && touched[s.id] === option.id ? errorId : undefined}
            aria-label={`${option.label}: ${to === "yes" ? "sì" : "no"}`}
            onClick={() => mark(option, to)}
          >
            <Icon name={to === "yes" ? "check" : "close"} size={20} />
          </button>
        );
        return (
          <>
            <h2 id={id}>{s.label}</h2>
            {list.length === 0 && <p className="help">La skill non ha ancora fornito l'elenco: aprila una volta.</p>}
            {(s.groups ?? []).map((g) => {
              const members = list.filter((o) => o.group === g.id);
              if (members.length === 0) return null;
              const groupId = `${id}-${g.id}`;
              return (
                <section key={g.id} className="marks-group" aria-labelledby={groupId}>
                  <h3 id={groupId}>{g.label}</h3>
                  {g.note && (
                    <p className="help" id={`${groupId}-nota`}>
                      {g.note}
                    </p>
                  )}
                  <ul className="repos marks" aria-labelledby={groupId} aria-describedby={g.note ? `${groupId}-nota` : undefined}>
                    {members.map((o) => (
                      <li key={o.id}>
                        <div>{o.label}</div>
                        {!o.readOnly && (
                          <div className="mark-pair">
                            {toggle(o, "yes")}
                            {toggle(o, "no")}
                          </div>
                        )}
                        {invalid && touched[s.id] === o.id && (
                          <p className="notice is-error" role="alert" id={errorId}>
                            {errors.get(s.id)}
                          </p>
                        )}
                      </li>
                    ))}
                  </ul>
                </section>
              );
            })}
          </>
        );
      }
      default:
        // Un tipo che questa versione dell'app non conosce: lo dice, senza provare a disegnarlo.
        return <p className="help">{s.label}: questa voce richiede una versione più recente dell'app.</p>;
    }
  };

  /** One entry with its error and its device note: the same on the main page and on a page. */
  const entry = (s: SettingSpec) => (
    <div className="field setting" key={s.id}>
      {control(s, values?.[s.id])}
      {s.scope === "device" && deviceSettings && (
        <p className="help" id={`setting-${s.id}-dispositivo`}>
          Vale solo su questo dispositivo.
        </p>
      )}
      {/* A refused mark is said under its own row, not here at the end of a long list. */}
      {errors.has(s.id) && s.type !== "marks" && (
        <p className="notice is-error" role="alert" id={`setting-${s.id}-errore`}>
          {errors.get(s.id)}
        </p>
      )}
    </div>
  );

  if (pages) {
    const page = open?.kind === "page" ? (skill.manifest.settingsPages ?? []).find((p) => p.id === open.id) : undefined;
    const rows = pagesWith(skill.manifest.settingsPages, specs);
    const heading = open === null ? skill.name : open.kind === "news" ? "Novità" : (page?.label ?? "");
    return (
      <section className="page settings" aria-busy={values === null && !loadError}>
        <header className="settings-head">
          {open === null ? (
            <button type="button" className="icon-btn" onClick={onBack} aria-label="Torna alle Impostazioni">
              <Icon name="back" />
            </button>
          ) : (
            <button type="button" className="icon-btn" onClick={close} aria-label={`Torna a ${skill.name}`}>
              <Icon name="back" />
            </button>
          )}
          <SkillIcon src={skill.icon} name={skill.name} size={44} />
          <h1 ref={title} tabIndex={-1} id={open?.kind === "news" ? NEWS_TITLE : undefined}>
            {heading}
          </h1>
        </header>

        {open === null && (
          <>
            {specs.length > 0 && (
              <p className="help settings-origin">
                Queste voci le ha definite la skill, non l'app. Ciò che scrivi qui lo legge la skill: non metterci password.
                {skill.source?.label ? ` La skill arriva da ${skill.source.label}.` : ""}
              </p>
            )}
            {loadError && (
              <p className="notice is-error" role="alert">
                Le impostazioni non si leggono. {loadError}
              </p>
            )}
            {values && entriesOn(specs, null).map(entry)}
            <ul className="settings-pages">
              {rows.map((p) => (
                <li key={p.id}>
                  <button type="button" className="settings-page-row" id={`settings-page-${p.id}`} onClick={() => setOpen({ kind: "page", id: p.id })}>
                    <span>{p.label}</span>
                    <Icon name="forward" size={20} />
                  </button>
                </li>
              ))}
              <li>
                <button type="button" className="settings-page-row" id="settings-news" onClick={() => setOpen({ kind: "news" })}>
                  <span>Novità</span>
                  <Icon name="forward" size={20} />
                </button>
              </li>
            </ul>
          </>
        )}
        {open?.kind === "page" && values && entriesOn(specs, open.id).map(entry)}
        {open?.kind === "news" && <UpdateLog skillId={skill.id} backend={backend} inPage />}
      </section>
    );
  }

  return (
    <section className="page settings" aria-busy={values === null && !loadError}>
      <header className="settings-head">
        <button type="button" className="icon-btn" onClick={onBack} aria-label="Torna alle Impostazioni">
          <Icon name="back" />
        </button>
        <SkillIcon src={skill.icon} name={skill.name} size={44} />
        <h1 ref={title} tabIndex={-1}>
          {skill.name}
        </h1>
      </header>

      {/* Le voci qui sotto le ha scritte la skill: l'app dice di chi sono, con parole sue. */}
      <p className="help settings-origin">
        Queste voci le ha definite la skill, non l'app. Ciò che scrivi qui lo legge la skill: non metterci password.
        {skill.source?.label ? ` La skill arriva da ${skill.source.label}.` : ""}
      </p>

      {loadError && (
        <p className="notice is-error" role="alert">
          Le impostazioni non si leggono. {loadError}
        </p>
      )}

      {values && specs.map(entry)}

      <UpdateLog skillId={skill.id} backend={backend} inPage={false} />
    </section>
  );
}
