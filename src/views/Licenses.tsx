import { useCallback, useEffect, useRef, useState } from "react";
import Icon from "../components/Icon";
import licensesUrl from "../licenses/third-party.json?url";
import { componentLabel, isLicenseData, licenseCount, countComponents, type License, type LicenseData } from "../lib/licenses";

type State = { kind: "loading" } | { kind: "error" } | { kind: "ready"; data: LicenseData };

// The text goes in the DOM only while the box is open: the whole list is about 540 KB.
function LicenseText({ label, text }: { label: string; text: string }) {
  const [open, setOpen] = useState(false);
  return (
    <details className="license-text" onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary>{label}</summary>
      {open && <pre>{text}</pre>}
    </details>
  );
}

function LicenseBox({ license }: { license: License }) {
  const [open, setOpen] = useState(false);
  const n = licenseCount(license);
  return (
    <details className="license" onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary>
        <span className="license-name">{license.name}</span>
        <span className="license-count">{n === 1 ? "1 componente" : `${n} componenti`}</span>
      </summary>
      {open && (
        <>
          {license.weakCopyleft && (
            <p className="help">Copyleft debole: il codice sorgente di questi componenti si scarica dall'indirizzo scritto accanto a ciascuno.</p>
          )}
          {license.texts.map((t, i) => (
            <div key={i}>
              <ul className="license-components">
                {t.components.map((c) => (
                  <li key={`${c.kind}/${c.name}/${c.version}/${c.in ?? ""}`}>
                    {componentLabel(c)}
                    {c.source && ` — sorgente: ${c.source}`}
                  </li>
                ))}
              </ul>
              <LicenseText label="Leggi il testo" text={t.text} />
            </div>
          ))}
        </>
      )}
    </details>
  );
}

export default function Licenses({ onBack }: { onBack: () => void }) {
  const [state, setState] = useState<State>({ kind: "loading" });
  const title = useRef<HTMLHeadingElement>(null);

  const load = useCallback(async () => {
    setState({ kind: "loading" });
    try {
      const response = await fetch(licensesUrl);
      if (!response.ok) throw new Error(String(response.status));
      const data: unknown = await response.json();
      if (!isLicenseData(data)) throw new Error("shape");
      setState({ kind: "ready", data });
    } catch {
      setState({ kind: "error" });
    }
  }, []);

  useEffect(() => {
    title.current?.focus();
    load();
  }, [load]);

  const data = state.kind === "ready" ? state.data : null;
  return (
    <section className="page settings licenses" aria-busy={state.kind === "loading"}>
      <header className="settings-head">
        <button type="button" className="icon-btn" onClick={onBack} aria-label="Torna alle Impostazioni">
          <Icon name="back" />
        </button>
        <h1 ref={title} tabIndex={-1}>
          Licenze
        </h1>
      </header>

      {state.kind === "loading" && <p className="help">Carico le licenze…</p>}
      {state.kind === "error" && (
        <>
          <p className="notice is-error" role="alert">
            Non riesco a leggere le licenze.
          </p>
          <button type="button" className="btn" onClick={load}>
            Riprova
          </button>
        </>
      )}
      {data && (
        <>
          <div className="licenses-own">
            <h2>Personal</h2>
            <p>{data.personal.license === "Apache-2.0" ? "Apache License 2.0" : data.personal.license}, © WCala</p>
            <LicenseText label="Leggi la licenza" text={data.personal.text} />
          </div>

          <h2>Componenti di terzi</h2>
          <p className="help">
            {countComponents(data)} componenti, {data.licenses.length} licenze. Su questo dispositivo ne usa una parte: l'elenco vale per Linux e Android.
          </p>
          {data.licenses.map((license) => (
            <LicenseBox key={license.id} license={license} />
          ))}

          {data.notices.length > 0 && (
            <>
              <h2>Avvisi</h2>
              <p className="help">Testi che alcuni componenti chiedono di riportare.</p>
              {data.notices.map((notice, i) => (
                <LicenseText key={`${notice.component}/${notice.file}/${i}`} label={notice.component} text={notice.text} />
              ))}
            </>
          )}
        </>
      )}
    </section>
  );
}
