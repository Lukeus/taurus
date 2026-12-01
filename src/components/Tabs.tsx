import { useLayoutEffect, useRef, type KeyboardEvent, type MouseEvent, type ReactNode, type Ref } from "react";

import { useGlide, useOverflowEdges } from "../lib/motion";
import { onTabKeys } from "../lib/tabs";

/*
 * The three ways this app asks somebody to pick one of several things, and the
 * only file allowed to spell `role="tab"` or `role="radio"`.
 *
 * They used to be seven. The centre column's views were folder tabs with the
 * accent on top; the open files, thirty pixels lower, were flat cells with it
 * on the bottom; the terminal's were small mono boxes with none; a dataset was
 * a chip filled solid with the accent, as loud as Approve; and Columns/Rows,
 * a chart's metric and a drawer's filter were three more looks for "pick one".
 * Each was reasonable on its own screen and the set read as seven products.
 *
 * So the grammar is three controls with one rule each:
 *
 *   Tabs        a place, with a pane under it that changes. The selected tab
 *               takes the pane's ground and carries the accent on its top edge.
 *   Segmented   two to four modes of the same thing — how to read a file,
 *               which turns to count. One sunken track, one raised thumb.
 *   Chips       a filter or a pick from a list that can grow — datasets, a
 *               drawer's "needs attention". Faint fill when on, never accent.
 *
 * A command is none of these. It is a `button` (`compact` where it sits in a
 * toolbar), and it never takes a pill's shape, because a pill is what a choice
 * looks like here. `styles.test.ts` holds the line on the roles.
 */

// ---------------------------------------------------------------------- tabs

/**
 * A row of tabs over a pane.
 *
 * Owns the three things every tab row was writing out on its own: the
 * `tablist` role, the arrow keys (see `onTabKeys`), and the one accent marker
 * that glides to the selected tab rather than each tab drawing its own.
 *
 * `layout` is anything that can move the selected tab without resizing the
 * row — which tab it is, and the names of the ones before it. See `useGlide`.
 *
 * `variant="nav"` is the same semantics as a vertical list — Settings' column
 * of sections — where there is no strip for a tab to sit in and a filled row
 * is what selected looks like.
 */
export function TabList({
  label,
  layout,
  className,
  variant = "strip",
  children,
}: {
  label: string;
  layout: string;
  className?: string;
  variant?: "strip" | "nav";
  children: ReactNode;
}) {
  const row = useRef<HTMLDivElement>(null);
  useGlide(row, layout, ".tab.on");
  // Which edges of a scrolled strip have tabs past them, so the strip can
  // fade there instead of cutting a name off as though it ended.
  useOverflowEdges(row, layout);
  useLayoutEffect(() => {
    // A tab selected off the end of a strip that scrolls — a file opened from
    // the transcript when six are already open — has to come into view.
    // Absent in jsdom.
    row.current
      ?.querySelector(".tab.on")
      ?.scrollIntoView?.({ inline: "nearest", block: "nearest" });
  }, [layout]);
  const base = variant === "nav" ? "nav-list" : "tabs";
  return (
    <div
      ref={row}
      className={className ? `${base} ${className}` : base}
      role="tablist"
      aria-label={label}
      aria-orientation={variant === "nav" ? "vertical" : undefined}
      onKeyDown={onTabKeys}
      // A mouse wheel only turns one way, and a strip only scrolls the other.
      // A trackpad already sends sideways deltas and is left to it.
      onWheel={
        variant === "strip"
          ? (e) => {
              const el = e.currentTarget;
              if (el.scrollWidth <= el.clientWidth) return;
              if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) el.scrollLeft += e.deltaY;
            }
          : undefined
      }
    >
      {children}
      {variant === "strip" && <span className="glide" aria-hidden="true" />}
    </div>
  );
}

/**
 * One tab.
 *
 * With `trailing` — a close button, a pulse laid over the tab — the tab is a
 * box holding two controls rather than one, because a button cannot contain
 * another button. The box wears the look and the selection; the inner button
 * is still the `tab`, so the arrow keys and a screen reader see the same row.
 */
export function Tab({
  selected,
  onSelect,
  children,
  className,
  labelClassName,
  id,
  controls,
  tip,
  title,
  disabled,
  trailing,
  onAuxClick,
  onKeyDown,
}: {
  selected: boolean;
  onSelect: () => void;
  children: ReactNode;
  /** Extra classes on the tab's box: an identity a test finds it by, a tone. */
  className?: string;
  /** Extra classes on the button itself, when the tab is a box (`trailing`). */
  labelClassName?: string;
  id?: string;
  /** The `id` of the tabpanel this tab shows. */
  controls?: string;
  tip?: string;
  title?: string;
  disabled?: boolean;
  trailing?: ReactNode;
  onAuxClick?: (e: MouseEvent<HTMLElement>) => void;
  onKeyDown?: (e: KeyboardEvent<HTMLButtonElement>) => void;
}) {
  const look = ["tab", className, selected ? "on" : null].filter(Boolean).join(" ");
  const button = (classes: string | undefined) => (
    <button
      role="tab"
      id={id}
      aria-controls={controls}
      aria-selected={selected}
      tabIndex={selected ? 0 : -1}
      className={classes}
      disabled={disabled}
      data-tip={tip}
      title={title}
      onClick={onSelect}
      onKeyDown={onKeyDown}
      onAuxClick={trailing ? undefined : onAuxClick}
    >
      {children}
    </button>
  );
  if (!trailing) return button(look);
  return (
    <div className={look} onAuxClick={onAuxClick}>
      {button(labelClassName ? `tab-label ${labelClassName}` : "tab-label")}
      {trailing}
    </div>
  );
}

/** The count beside a tab's or a choice's name: "Notes 5". */
export function Count({ children }: { children: ReactNode }) {
  return <span className="count">{children}</span>;
}

// ------------------------------------------------------------------- choices

export type Choice<T extends string | number> = {
  value: T;
  label: ReactNode;
  /** Drawn after the label in the count's weight: "Needs attention 0". */
  count?: number;
  tip?: string;
  disabled?: boolean;
  /** What the option is called when its label is only an icon. */
  name?: string;
};

type ChoiceProps<T extends string | number> = {
  /** Names the group for a screen reader: "How to read it". */
  label: string;
  value: T | null;
  options: readonly Choice<T>[];
  onChange: (value: T) => void;
  className?: string;
  /**
   * Whether picking one swaps the panel under the group — Columns and Rows,
   * Write and Read — rather than setting a value while the page stays put: a
   * theme, a filter, where a file is saved.
   *
   * Only what assistive technology is told changes (`tablist` and `tab`
   * instead of `radiogroup` and `radio`). The look is about how many things
   * there are and how they relate, not about this.
   */
  tabs?: boolean;
  /** With `tabs`, the `id` of the panel the group swaps. */
  controls?: string;
};

/**
 * Two to four modes of one thing, in a sunken track with a raised thumb that
 * slides to the one chosen.
 */
export function Segmented<T extends string | number>(props: ChoiceProps<T>) {
  const track = useRef<HTMLDivElement>(null);
  const layout = `${props.value}|${props.options.map((o) => o.value).join("|")}`;
  useGlide(track, layout, ".seg.on");
  return (
    <Group {...props} kind="segmented" item="seg" ref={track}>
      <span className="glide" aria-hidden="true" />
    </Group>
  );
}

/**
 * A filter, or a pick from a list that grows. Separate buttons that wrap,
 * rather than a track, because there can be any number of them.
 */
export function Chips<T extends string | number>(props: ChoiceProps<T>) {
  return <Group {...props} kind="chips" item="chip-option" />;
}

function Group<T extends string | number>({
  label,
  value,
  options,
  onChange,
  className,
  tabs = false,
  controls,
  kind,
  item,
  ref,
  children,
}: ChoiceProps<T> & {
  kind: string;
  item: string;
  ref?: Ref<HTMLDivElement>;
  children?: ReactNode;
}) {
  return (
    <div
      ref={ref}
      className={className ? `${kind} ${className}` : kind}
      role={tabs ? "tablist" : "radiogroup"}
      aria-label={label}
      onKeyDown={onTabKeys}
    >
      {options.map((o) => {
        const on = o.value === value;
        return (
          <button
            key={String(o.value)}
            role={tabs ? "tab" : "radio"}
            aria-selected={tabs ? on : undefined}
            aria-checked={tabs ? undefined : on}
            aria-controls={tabs ? controls : undefined}
            // Roving: Tab reaches the group once and the arrows do the rest.
            // With nothing chosen yet, the first is where Tab lands.
            tabIndex={on || (value === null && o === options[0]) ? 0 : -1}
            className={on ? `${item} on` : item}
            disabled={o.disabled}
            aria-label={o.name}
            data-tip={o.tip}
            onClick={() => onChange(o.value)}
          >
            {o.label}
            {o.count !== undefined && <span className="count">{o.count}</span>}
          </button>
        );
      })}
      {children}
    </div>
  );
}
