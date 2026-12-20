import { useState } from "react";
import type { Backend } from "../lib/types";
import Confirm from "./Confirm";

/**
 * «Siti aperti dalle skill» in the Settings: clears the cookies and data of the sites opened
 * inside the app. The backend refuses while a site is open; its message is shown as it is.
 */
export default function SiteData({ backend }: { backend: Backend }) {
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [done, setDone] = useState("");

  const clear = async () => {
    setAsking(false);
    setError("");
    setDone("");
    setBusy(true);
    try {
      await backend.clearSiteData();
      setDone("Dati dei siti cancellati.");
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="field">
      <h2>Siti aperti dalle skill</h2>
      <p className="help">
        Alcune skill aprono un sito dentro l'app. Cookie e accessi a quei siti restano su questo dispositivo, separati dai dati delle skill.
      </p>
      <div className="row file-check-run">
        {/* Not `disabled` while it works: the focus would be lost, and with it the place in the page. */}
        <button id="site-data-clear" type="button" className="btn" onClick={() => !busy && setAsking(true)} aria-disabled={busy || undefined}>
          Cancella i dati dei siti
        </button>
      </div>
      {error && (
        <p className="notice is-error" role="alert">
          {error}
        </p>
      )}
      {/* Always in the page, also while empty: a screen reader announces what arrives in it. */}
      <p className="file-check-summary" role="status">
        {done}
      </p>
      {asking && (
        <Confirm danger title="Cancellare i dati dei siti?" confirmLabel="Cancella i dati dei siti" onConfirm={clear} onCancel={() => setAsking(false)}>
          <p>Dovrai rifare l'accesso ai siti aperti dalle skill. I dati delle skill restano.</p>
        </Confirm>
      )}
    </div>
  );
}
