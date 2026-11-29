import { useEffect, useRef, useState } from "react";

import * as api from "../lib/api";
import type { AgentProposal } from "../lib/api";
import {
  clampIterations,
  DEFAULT_AGENT_ITERATIONS,
  DESCRIPTION_LIMIT,
  MAX_ITERATIONS_LIMIT,
} from "../lib/limits";
import { useStore } from "../state/store";
import { DrawerHead } from "./Drawer";
import { Modal } from "./Modal";
import { Problem } from "./Problem";
import { label, SaveTargetChoice, split, usePluginTargets, type SaveTo } from "./SaveTarget";

/** The fields this editor writes. `model:` and `provider:` are the file's. */
export type AgentDraft = Pick<
  AgentProposal,
  "name" | "description" | "prompt" | "tools" | "max_iterations"
>;

/**
 * Writing an agent without already knowing the frontmatter.
 *
 * The file stays the source of truth — this writes a `.md` through the same
 * validation and the same writer an approved proposal takes, so an agent
 * written here and one written in a text editor are the same thing. What this
 * adds is that the format is discoverable: every constraint the loader enforces
 * (kebab-case, the description limit, the iteration ceiling, tools that exist
 * here)
 * is visible in the form rather than found by having a save rejected.
 *
 * Generate is a starting point, not a result. It fills the same boxes the user
 * would have typed into, and every one stays editable — which is what keeps
 * this an editor with a draft button rather than a wizard.
 *
 * It makes new agents, and fills in a proposal someone wants to change before
 * approving it. An agent already on disk is changed by opening its file, which
 * keeps `model:`, `provider:` and anything another tool wrote there.
 */
export function AgentEditor({
  initial,
  title = "New agent",
  offerPlugins = true,
  onSubmit,
  onClose,
  onSaved,
}: {
  /** Fields to start from — a proposal being changed before it's approved. */
  initial?: AgentDraft;
  title?: string;
  /** Whether plugins you made are offered as a place to save. */
  offerPlugins?: boolean;
  /** What Save does. Saves a new agent unless given. */
  onSubmit?: (draft: AgentDraft, target: "project" | "user", plugin?: string) => Promise<unknown>;
  onClose: () => void;
  onSaved: () => void | Promise<void>;
}) {
  const session = useStore((s) => s.session);

  const [ask, setAsk] = useState("");
  const [generating, setGenerating] = useState(false);

  const [name, setName] = useState(initial?.name ?? "");
  const [description, setDescription] = useState(initial?.description ?? "");
  const [prompt, setPrompt] = useState(initial?.prompt ?? "");
  // Kept as typed and clamped on blur, as the drawer's own field for the same
  // number does. Read straight into a number, a cleared box was 0 and a save
  // that the host refused.
  const [maxIterations, setMaxIterations] = useState(
    String(initial?.max_iterations ?? DEFAULT_AGENT_ITERATIONS),
  );
  /** `null` is inherit-the-caller's-tools, which is not the same as none. */
  const [tools, setTools] = useState<string[] | null>(initial?.tools ?? null);
  const [to, setTo] = useState<SaveTo>("project");
  const plugins = usePluginTargets(offerPlugins);

  const [available, setAvailable] = useState<string[]>([]);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    api.listTools().then(setAvailable).catch(() => setAvailable([]));
  }, []);

  const apply = (draft: AgentProposal) => {
    setName(draft.name);
    setDescription(draft.description);
    setPrompt(draft.prompt);
    setMaxIterations(String(draft.max_iterations));
    setTools(draft.tools);
  };

  /** Whether a draft is in flight, for the cleanup below to read. */
  const drafting = useRef(false);
  /** Set by Stop, so the error that ends a stopped draft is not shown. */
  const stopped = useRef(false);

  // Closing the editor ends a draft nobody is waiting for any more: on a
  // local model it is minutes of the machine's time.
  useEffect(
    () => () => {
      if (drafting.current) void api.stopAgentDraft().catch(() => {});
    },
    [],
  );

  const generate = async () => {
    if (!session) return setError("Start a conversation first — drafting needs a model.");
    setGenerating(true);
    drafting.current = true;
    stopped.current = false;
    setError(null);
    try {
      apply(await api.generateAgent(ask, session.provider_id, session.model));
    } catch (e) {
      if (!stopped.current) setError(String(e));
    } finally {
      drafting.current = false;
      setGenerating(false);
    }
  };

  const stopDraft = () => {
    stopped.current = true;
    api.stopAgentDraft().catch((e) => setError(String(e)));
  };

  const save = async () => {
    setSaving(true);
    setError(null);
    const draft = {
      name: name.trim(),
      description,
      prompt,
      tools,
      max_iterations: clampIterations(maxIterations, DEFAULT_AGENT_ITERATIONS),
    };
    const { target, plugin } = split(to);
    try {
      await (onSubmit
        ? onSubmit(draft, target, plugin)
        : api.saveAgent(draft, target, plugin));
      await onSaved();
    } catch (e) {
      setError(String(e));
      setSaving(false);
    }
  };

  const toggleTool = (tool: string) =>
    setTools((current) =>
      current === null
        ? [tool]
        : current.includes(tool)
          ? current.filter((t) => t !== tool)
          : [...current, tool],
    );

  const overLimit = description.length > DESCRIPTION_LIMIT;
  const complete = name.trim() && description.trim() && prompt.trim();

  return (
    <Modal onClose={onClose} className="scrim modal-scrim">
      <div className="modal agent-editor" onClick={(e) => e.stopPropagation()}>
        <DrawerHead title={title} onClose={onClose}>
          <span className={`tag ${to === "project" ? "project" : ""}`}>{label(to)}</span>
        </DrawerHead>

        {!initial && (
        <section className="agent-generate">
          <span className="micro">Describe what it should do</span>
          <textarea
            rows={2}
            value={ask}
            placeholder="e.g. reviews a diff for correctness bugs, read-only, use after a change is written"
            aria-label="Describe what it should do"
            onChange={(e) => setAsk(e.target.value)}
          />
          <div className="agent-generate-row">
            <span className="hint">
              Taurus drafts the name, description, tools and system prompt
              below — every field stays editable.
            </span>
            <button
              className="primary"
              disabled={generating || !ask.trim()}
              onClick={generate}
            >
              {generating ? "Drafting…" : "Generate"}
            </button>
            {generating && (
              <button className="quiet" onClick={stopDraft}>
                Stop drafting
              </button>
            )}
          </div>
        </section>
        )}

        <div className="agent-fields">
          <div className="field-row">
            <label className="field">
              <span className="micro">Name</span>
              <input
                className="font-mono"
                value={name}
                placeholder="code-reviewer"
                onChange={(e) => setName(e.target.value)}
              />
              <span className="hint font-mono">
                kebab-case · saved as {name.trim() || "name"}.md
              </span>
            </label>
            <label className="field narrow">
              <span className="micro">Max round trips</span>
              <input
                className="font-mono"
                inputMode="numeric"
                value={maxIterations}
                onChange={(e) => setMaxIterations(e.target.value)}
                onBlur={() =>
                  setMaxIterations(String(clampIterations(maxIterations, DEFAULT_AGENT_ITERATIONS)))
                }
              />
              <span className="hint font-mono">1–{MAX_ITERATIONS_LIMIT}</span>
            </label>
          </div>

          <label className="field">
            <span className="field-label">
              <span className="micro">Description</span>
              <span className={`hint font-mono${overLimit ? " over" : ""}`}>
                {description.length} / {DESCRIPTION_LIMIT}
              </span>
            </span>
            <textarea
              rows={2}
              value={description}
              onChange={(e) => setDescription(e.target.value)}
            />
            <span className="hint">
              The only text the parent model sees when deciding whether to
              delegate here — keep it specific.
            </span>
          </label>

          <div className="field">
            <span className="field-label">
              <span className="micro">Tools</span>
              <label className="inherit">
                <input
                  type="checkbox"
                  checked={tools === null}
                  onChange={(e) => setTools(e.target.checked ? null : [])}
                />
                Inherit caller's tools
              </label>
            </span>
            {/* Every tool this session has, not a compiled-in list: an agent
                scoped to something that is not here is refused on save, and
                finding that out from the picker beats finding it from an
                error. */}
            <div className="tool-chips">
              {available.map((tool) => (
                <button
                  key={tool}
                  className={`tool-chip pick${tools?.includes(tool) ? " on" : ""}`}
                  disabled={tools === null}
                  onClick={() => toggleTool(tool)}
                >
                  {tools?.includes(tool) ? "✓ " : ""}
                  {tool}
                </button>
              ))}
            </div>
          </div>

          <label className="field">
            <span className="field-label">
              <span className="micro">System prompt</span>
              <span className="hint font-mono">markdown · the .md body</span>
            </span>
            <textarea
              className="font-mono"
              rows={6}
              value={prompt}
              onChange={(e) => setPrompt(e.target.value)}
            />
          </label>

          {error && <Problem>{error}</Problem>}
        </div>

        <footer className="agent-editor-foot">
          <SaveTargetChoice value={to} onChange={setTo} plugins={plugins} />
          <div className="spacer" />
          <button className="quiet" onClick={onClose}>
            Cancel
          </button>
          <button
            className="primary"
            disabled={saving || !complete || overLimit}
            onClick={save}
          >
            {saving ? "Saving…" : "Save agent"}
          </button>
        </footer>
      </div>
    </Modal>
  );
}
