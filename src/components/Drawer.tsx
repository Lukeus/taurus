import { useLayoutEffect, useRef, useState, type ReactNode } from "react";

import { Modal } from "./Modal";

/**
 * The panel every list, report and editor in this app opens into.
 *
 * Ten components were writing this out: the same `Modal`, the same `<aside
 * className="drawer">`, the same header with the title on the left and the
 * dismiss on the right. Written ten times it drifted ten ways — three of them
 * spelled the close control as the word "Close" and seven as a ✕, which is one
 * control in one corner reading two different ways depending on which panel you
 * had open.
 *
 * What keeps a drawer open under somebody's cursor is `Modal`'s, not this: it
 * dismisses only on a press and a release that both land on the scrim, so a
 * click on a patch of drawer that is not itself a control, or a selection
 * dragged out past its edge, leaves it where it is. No panel has a line of its
 * own to remember.
 *
 * Not every panel fits, and the ones that do not are left alone rather than
 * given a flag each: the changes pane is docked rather than floating and has no
 * scrim to stop a click reaching, the delegate transcript lives in a resizable
 * dock, and the MCP drawer's `<aside>` wraps three alternatives of which only
 * one has a header. All four still share the header below, which is the half
 * they actually have in common.
 */
export function Drawer({
  title,
  onClose,
  panel,
  actions,
  overlay,
  docked,
  children,
}: {
  title: string;
  onClose: () => void;
  /** An extra class on the panel, for the three that size or colour their own. */
  panel?: string;
  /**
   * Controls between the title and the dismiss — a Rescan, a Reconnect.
   *
   * A slot rather than a prop per button, because what belongs in a drawer's
   * header is the one action that is about the whole drawer, and every panel
   * has a different one.
   */
  actions?: ReactNode;
  /**
   * A panel that opens on top of this one — an editor for the thing the drawer
   * lists.
   *
   * A slot rather than something the caller renders beside `Drawer`, because
   * where it goes in the DOM is load-bearing: `Modal` decides whether to take
   * Escape by asking whether a `.scrim` exists *inside* its own, so an editor
   * rendered outside this scrim would let Escape close the drawer out from
   * under the editor it opened. Inside the scrim and outside the panel is the
   * one position that works, and it is not a position anybody would guess.
   */
  overlay?: ReactNode;
  /**
   * Beside the conversation rather than over it: no scrim, nothing dimmed,
   * and the transcript still answers the pointer.
   *
   * For the reports a person wants open *while* a turn runs — what the
   * context holds, where the time went — which as modal drawers could only be
   * read by blocking the thing they were reporting on. The caller puts it in
   * the side slot the changes pane uses; this only drops the modal half.
   */
  docked?: boolean;
  children: ReactNode;
}) {
  if (docked) {
    return (
      <aside className={panel ? `drawer ${panel}` : "drawer"} aria-label={title}>
        <DrawerHead title={title} onClose={onClose}>
          {actions}
        </DrawerHead>
        {children}
        {overlay}
      </aside>
    );
  }
  return (
    <Modal onClose={onClose}>
      <aside
        className={panel ? `drawer ${panel}` : "drawer"}
        role="dialog"
        aria-modal="true"
        aria-label={title}
      >
        <DrawerHead title={title} onClose={onClose}>
          {actions}
        </DrawerHead>
        {children}
      </aside>
      {overlay}
    </Modal>
  );
}

/**
 * The title bar on its own.
 *
 * For the panels that cannot use `Drawer` but have the same head: the docked
 * changes pane, the delegate transcript, the MCP drawer, and the two editors
 * that layer over an already-open drawer as a `.modal` rather than a `.drawer`.
 * Those last two borrow the header the way they already borrowed its class,
 * which is why this is named after the class rather than after the drawer.
 *
 * The ✕ rather than the word: seven of the ten panels already spelled it this
 * way, it stays out of the way of the Rescan or Reconnect beside it, and the
 * `aria-label` is what a screen reader reads either way — so the word was
 * carrying nothing the label was not.
 */
export function DrawerHead({
  title,
  onClose,
  children,
}: {
  title: string;
  onClose: () => void;
  /** The actions, when there are any. */
  children?: ReactNode;
}) {
  return (
    <header className="drawer-head">
      <h2>{title}</h2>
      {children}
      <button className="drawer-close" onClick={onClose} aria-label="Close">
        ✕
      </button>
    </header>
  );
}

/**
 * What a panel is for, above what it holds — two lines of it, and the rest a
 * press away.
 *
 * Every panel opened on three to five lines of careful explanation before the
 * first number or the first row, and opened that way every time. It is the
 * right text for the first visit and the wrong height for the fortieth, so it
 * stays whole in the page (find, a screen reader and a test all still read
 * every word) and is drawn clamped. "More" appears only when there is more:
 * a one-line intro gets no control at all.
 */
export function Intro({ children }: { children: ReactNode }) {
  const [open, setOpen] = useState(false);
  const [clipped, setClipped] = useState(false);
  const text = useRef<HTMLParagraphElement>(null);
  useLayoutEffect(() => {
    const el = text.current;
    if (!el || open) return;
    const measure = () => setClipped(el.scrollHeight > el.clientHeight + 1);
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const watch = new ResizeObserver(measure);
    watch.observe(el);
    return () => watch.disconnect();
  }, [open]);
  return (
    <div className="drawer-intro-box">
      <p ref={text} className={open ? "drawer-intro" : "drawer-intro clamped"}>
        {children}
      </p>
      {(clipped || open) && (
        <button className="link drawer-intro-more" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? "Less" : "More"}
        </button>
      )}
    </div>
  );
}
