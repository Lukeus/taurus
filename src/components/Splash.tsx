import { useEffect, useState } from "react";

import { prefersReducedMotion } from "../lib/motion";
import { Logo } from "./icons";

/** A little past the end of the stylesheet's sequence. See `.splash`. */
const OVER = 1400;

/**
 * The mark, drawn once as the window opens.
 *
 * About a second, start to finish: the tile settles, the horns are drawn, then
 * the stem, and the whole thing fades to the app that has been mounting under
 * it. It covers the moment the window would otherwise spend as an empty frame
 * waiting on its first round trip to Rust — so it costs no time that was not
 * already being spent, and it never holds the app back: the layer takes no
 * pointer events, and nothing waits for it to finish.
 *
 * Not drawn at all for somebody who has asked for less motion. The alternative
 * — a still logo that appears and vanishes — is a flash, which is the thing
 * that preference is usually asking to be spared.
 *
 * Mounted by `main.tsx`, beside the app rather than inside it: it is about the
 * window opening, not about anything the app knows.
 */
export function Splash() {
  const [done, setDone] = useState(prefersReducedMotion);
  useEffect(() => {
    if (done) return;
    // The fade's own end is what normally takes this away. The timer is for a
    // webview that never reports it — a window opened in the background can
    // hold its animations — so the layer cannot outstay the launch.
    const late = window.setTimeout(() => setDone(true), OVER);
    return () => window.clearTimeout(late);
  }, [done]);
  if (done) return null;
  return (
    <div
      className="splash"
      aria-hidden="true"
      onAnimationEnd={(e) => {
        if (e.target === e.currentTarget) setDone(true);
      }}
    >
      <Logo size={64} />
    </div>
  );
}
