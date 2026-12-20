import "@fontsource-variable/bricolage-grotesque";
import "@fontsource-variable/figtree";
import { StrictMode, useEffect } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import { gestures } from "./lib/gesture";
import "./styles/app.css";

// Dice allo script di avvio (public/avvio.js) che l'interfaccia è montata: da qui non
// mostra più il suo messaggio, e se lo stava mostrando lo toglie.
function Avviata() {
  useEffect(() => {
    window.dispatchEvent(new Event("personal-avviata"));
  }, []);
  return null;
}

gestures.watch(window);

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
    <Avviata />
  </StrictMode>,
);
