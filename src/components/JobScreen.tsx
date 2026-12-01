import { useLayoutEffect, useRef } from "react";

import type { BackgroundJob } from "../lib/api";
import { mark, title, tone } from "../lib/jobs";
import { hostOf } from "../lib/preview";
import { Menu } from "./Menu";
import { Tab, TabList } from "./Tabs";

/**
 * The background commands, in the dock.
 *
 * `run_command` with `background: true` hands the model a number and goes on
 * printing into a buffer nobody is watching. The card for the call that started
 * it is closed by the time anything arrives, so a build the model can read was
 * a build the user could not see — which is the wrong way round for the one
 * process on the machine neither of them started deliberately.
 *
 * So each one gets a tab beside the shell. Read-only, because that is what it
 * is: there is no pty behind a background command and nothing to type into. See
 * `crates/taurus-tools/src/jobs.rs` for the buffer both readers share and the
 * cursors that keep them from emptying it for each other.
 *
 * Deliberately free of the emulator. `TerminalDock` carries the largest import
 * in the frontend and this is a block of text — keeping the two apart is what
 * lets this be mounted in a test and drawn in a screenshot.
 */
export function DockTabs({
  jobs,
  watching,
  onWatch,
}: {
  jobs: BackgroundJob[];
  /** The tab on screen. `null` is the shell, which is always the first one. */
  watching: number | null;
  onWatch: (id: number | null) => void;
}) {
  return (
    <TabList
      label="Terminal tabs"
      className="dock-tabs"
      layout={`${watching}|${jobs.map((job) => `${job.id}:${tone(job)}`).join("|")}`}
    >
      <Tab
        className="dock-tab"
        id={tabId(null)}
        controls={panelId(null)}
        selected={watching === null}
        onSelect={() => onWatch(null)}
      >
        Terminal
      </Tab>
      {jobs.map((job) => (
        <Tab
          key={job.id}
          className={`dock-tab ${tone(job)}`}
          id={tabId(job.id)}
          controls={panelId(job.id)}
          selected={watching === job.id}
          onSelect={() => onWatch(job.id)}
          /* The label is clipped to fit a strip; the tip is the command as it
             was actually run, which is the thing worth being able to check.
             Not `title` as well: that drew the OS tooltip over this one. */
          tip={job.command}
        >
          <span className="dock-tab-num">#{job.id}</span>
          {mark(job) && <span className="dock-tab-mark">{mark(job)}</span>}
          {/* Its own box, so it is the name that gives way when the strip is
              squeezed and the number — what tells two builds apart — stays. */}
          <span className="dock-tab-name">{title(job.command)}</span>
        </Tab>
      ))}
    </TabList>
  );
}

/**
 * Every tab, by its whole name.
 *
 * A strip squeezed to fit nine commands shows a number and three letters of
 * each, and one that still does not fit scrolls. Either way the full command
 * lines are somewhere a pointer has to hover to read, one tab at a time. This
 * is the same list, unclipped and all at once.
 *
 * Only offered from `CROWDED` commands up: under that the strip says it all.
 */
export function DockTabMenu({
  jobs,
  watching,
  onWatch,
}: {
  jobs: BackgroundJob[];
  watching: number | null;
  onWatch: (id: number | null) => void;
}) {
  if (jobs.length < CROWDED) return null;
  const here = (on: boolean) => (on ? "● " : "");
  return (
    <Menu
      label="All terminal tabs"
      tip="All tabs"
      items={[
        { label: `${here(watching === null)}Terminal`, onSelect: () => onWatch(null) },
        ...jobs.map((job) => ({
          label: `${here(watching === job.id)}#${job.id} ${mark(job)} ${flat(job.command)}`
            .replace(/\s+/g, " "),
          onSelect: () => onWatch(job.id),
        })),
      ]}
    />
  );
}

/** How many background commands it takes before the strip needs an index. */
const CROWDED = 3;

/** A command line on one line, long enough to tell apart and no longer. */
function flat(command: string): string {
  const line = command.trim().replace(/\s+/g, " ");
  return line.length > 60 ? `${line.slice(0, 59)}…` : line;
}

/**
 * One background command's output.
 *
 * Text rather than an emulator, and that follows from what is upstream: a
 * background command runs with pipes and no pseudo-terminal, so nothing
 * addresses a screen by coordinate and there is nothing for an emulator to do
 * that a scrolled block of text does not. Escape sequences from a command that
 * colours anyway are taken off in the host — see `Jobs::read`.
 */
export function JobScreen({
  job,
  text,
  problem,
  onStop,
  onPreview,
}: {
  job: BackgroundJob;
  /** Everything the pane has collected, gaps marked. See `extend` in `lib/jobs`. */
  text: string;
  problem: string | null;
  onStop: () => void;
  /** Opens what the command is serving as a canvas tab. */
  onPreview?: (url: string) => void;
}) {
  const view = useRef<HTMLPreElement>(null);
  /**
   * Whether to follow the output down.
   *
   * A build tails itself, which is what anybody wants until they scroll up to
   * read something — and a pane that yanks you back to the bottom every time a
   * line arrives is one you cannot read at all. So following is a state that
   * scrolling away turns off and scrolling back turns on, the way every log
   * viewer behaves.
   */
  const following = useRef(true);

  useLayoutEffect(() => {
    const element = view.current;
    if (!element || !following.current) return;
    element.scrollTop = element.scrollHeight;
  }, [text]);

  return (
    <div
      className="job-pane"
      role="tabpanel"
      id={panelId(job.id)}
      aria-labelledby={tabId(job.id)}
    >
      <div className="job-bar">
        <span className={`job-status ${tone(job)}`}>{job.status}</span>
        <div className="spacer" />
        {/* Only while it runs: a server that stopped serves nothing, and an
            address that opens onto "connection refused" is a button that lies. */}
        {job.running && job.url && onPreview && (
          <button className="compact" onClick={() => onPreview(job.url!)} data-tip={job.url}>
            Preview {hostOf(job.url)}
          </button>
        )}
        {job.running && (
          <button className="compact" onClick={onStop}>
            Stop
          </button>
        )}
      </div>
      {problem && <p className="dock-problem">{problem}</p>}
      <pre
        className="job-out"
        ref={view}
        tabIndex={0}
        aria-label={`Output of ${job.command}`}
        onScroll={() => {
          const element = view.current;
          if (!element) return;
          // A line of slack, so that a pane sitting at the bottom is not
          // knocked out of following by a rounding error in the scroll height.
          following.current =
            element.scrollHeight - element.scrollTop - element.clientHeight < 24;
        }}
      >
        {text ||
          (job.running
            ? "Nothing printed yet."
            : "This command printed nothing.")}
      </pre>
    </div>
  );
}

/**
 * The ids that tie a dock tab to what it shows, so a screen reader can say
 * which tab a pane belongs to. `null` is the shell.
 */
export const tabId = (job: number | null) => `dock-tab-${job ?? "shell"}`;
export const panelId = (job: number | null) => `dock-panel-${job ?? "shell"}`;
