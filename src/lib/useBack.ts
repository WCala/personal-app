import { useEffect, useRef } from "react";
import { back } from "./back";

/** Finché `active` è vero, il tasto «Indietro» di Android chiama `onBack` (vedi `back.ts`). */
export function useBack(active: boolean, onBack: () => void): void {
  const handler = useRef(onBack);
  handler.current = onBack;
  useEffect(() => {
    if (!active) return;
    return back.open(() => handler.current());
  }, [active]);
}
