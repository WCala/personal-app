import { useCallback, useEffect, useState, type ReactNode } from "react";
import licensesUrl from "../licenses/third-party.json?url";
import { componentLabel, isLicenseData, licenseCount, countComponents, type License, type LicenseData } from "../lib/licenses";

type State = { kind: "idle" } | { kind: "loading" } | { kind: "error" } | { kind: "ready"; data: LicenseData };

// The content goes in the DOM only while the box is open: the whole list is about 540 KB.
function LazyDetails({ className, summary, children }: { className: string; summary: ReactNode; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <details className={className} onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary>{summary}</summary>
      {open && children}
    </details>
  );
}

function LicenseText({ label, text }: { label: string; text: string }) {
  return (
    <LazyDetails className="license-text" summary={label}>
      <pre>{text}</pre>
    </LazyDetails>
  );
}

function LicenseBox({ license }: { license: License }) {
  const n = licenseCount(license);
  return (
    <LazyDetails
      className="license"
      summary={
        <>
          <span className="license-name">{license.name}</span>
          <span className="license-count">{n === 1 ? "1 componente" : `${n} componenti`}</span>
        </>
      }
    >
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
    </LazyDetails>
  );
}

// The body of the page: the header, with the focus, is LicensesShell in Settings.
export default function Licenses() {
  // "idle" only for the first render: the status line is in the page before its text arrives,
  // so screen readers announce «Carico le licenze…».
  const [state, setState] = useState<State>({ kind: "idle" });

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
    load();
  }, [load]);

  // The button goes away while the list loads again: the focus goes back to the title first.
  const retry = () => {
    document.getElementById("licenses-title")?.focus();
    load();
  };

  const loading = state.kind === "idle" || state.kind === "loading";
  const data = state.kind === "ready" ? state.data : null;
  return (
    <>
      <p className={state.kind === "loading" ? "help" : "visually-hidden"} role="status">
        {state.kind === "loading" ? "Carico le licenze…" : ""}
      </p>
      <div className="licenses-body" aria-busy={loading}>
        {state.kind === "error" && (
          <>
            <p className="notice is-error" role="alert">
              Non riesco a leggere le licenze.
            </p>
            <button type="button" className="btn" onClick={retry}>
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
      </div>
    </>
  );
}
