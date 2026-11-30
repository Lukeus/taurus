// The Search tab: the web search backend, and the code index behind `search_code`.

import { useEffect, useState } from "react";
import type {
  EmbeddingDownload,
  EmbeddingModels,
  IndexProgress,
  SearchBackend,
  SearchSettings,
} from "../../lib/api";
import { useStore } from "../../state/store";
import { Problem } from "../Problem";
import * as api from "../../lib/api";
import { ApiKeyField } from "./ApiKeyField";
import { Field, FromProject, blank } from "./Field";
import { useArmed } from "../../lib/armed";
import { Select } from "../Select";
import { Intro } from "../Drawer";

/**
 * The settings a save came back with, keeping anything typed since it was sent.
 *
 * Replaced whole, the reload after a save on blur overwrote whatever had been
 * typed during the round trip. A field that differs from what was sent was
 * edited since, and that edit is newer than the answer.
 */
export function keepEdits(
  fresh: SearchSettings,
  now: SearchSettings | null,
  sent: SearchBackend[],
): SearchSettings {
  if (!now) return fresh;
  return {
    ...fresh,
    backends: fresh.backends.map((backend) => {
      const mine = now.backends.find((b) => b.id === backend.id);
      const was = sent.find((b) => b.id === backend.id);
      if (!mine || !was) return backend;
      return {
        ...backend,
        base_url: mine.base_url !== was.base_url ? mine.base_url : backend.base_url,
        api_key_env:
          mine.api_key_env !== was.api_key_env ? mine.api_key_env : backend.api_key_env,
      };
    }),
  };
}

/**
 * Web search: which backend, and the key it needs.
 *
 * Everything behind this was built and shipped some time ago — the backends,
 * the key handling, the tools — and none of it was reachable without knowing
 * `~/.taurus/search.json` existed and writing its schema by hand.
 *
 * Off is the default and stays a first-class choice, not a disabled state:
 * searching means sending the user's prompt to a third party, and that is not
 * something to slide into because a screen made it the easy option.
 */
export function SearchTab() {
  const [settings, setSettings] = useState<SearchSettings | null>(null);
  const [keychain, setKeychain] = useState(false);
  const [busy, setBusy] = useState(false);
  /** Why the last read or write did not work, when it did not. */
  const [error, setError] = useState<string | null>(null);

  // Said rather than swallowed: a read that failed in silence left the tab on
  // "Loading…" for good, which looks like a hang rather than a broken file.
  const load = () =>
    api
      .getSearchSettings()
      .then((fresh) => {
        setSettings(fresh);
        setError(null);
      })
      .catch((e) => setError(String(e)));

  useEffect(() => {
    load();
    api.keychainAvailable().then(setKeychain).catch(() => setKeychain(false));
  }, []);

  if (!settings) {
    return error ? <Problem>{error}</Problem> : <p className="drawer-intro">Loading…</p>;
  }

  const keys = new Map(settings.key_statuses);
  const selected = settings.backends.find((b) => b.id === settings.selected);

  const save = async (id: string | null, backends = settings.backends) => {
    setBusy(true);
    setError(null);
    try {
      await api.saveSearchSettings(id, backends);
      const fresh = await api.getSearchSettings();
      // Merged rather than replaced: see `keepEdits`.
      setSettings((now) => keepEdits(fresh, now, backends));
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const patch = (id: string, change: Partial<SearchBackend>) =>
    settings.backends.map((b) => (b.id === id ? { ...b, ...change } : b));

  return (
    <>
      <Intro>
        Lets Taurus look things up on the web. Your prompt goes to whichever
        service you pick, so it stays off until you choose one.
      </Intro>

      {error && <Problem>{error}</Problem>}

      {settings.problems.length > 0 && (
        <section className="section">
          <span className="micro">Could not load</span>
          {settings.problems.map((problem) => (
            <Problem key={problem.message}>{problem.message}</Problem>
          ))}
        </section>
      )}

      <Field label="Search with" hint={statusHint(settings)}>
        <Select
          value={settings.selected ?? ""}
          disabled={busy}
          onChange={(value) => save(value === "" ? null : value)}
        >
          <option value="">Off</option>
          {settings.backends.map((backend) => (
            <option key={backend.id} value={backend.id}>
              {backend.id}
            </option>
          ))}
        </Select>
      </Field>

      {selected && (
        <div className="card-list">
          <div className="card">
            <div className="card-body">
              <Field
                label="Address"
                hint={
                  selected.kind === "searxng"
                    ? "Your SearXNG instance. There is no default — no instance is the canonical one."
                    : "Override only if you route through a proxy."
                }
              >
                <input
                  value={selected.base_url}
                  disabled={busy}
                  spellCheck={false}
                  placeholder={
                    selected.kind === "searxng" ? "http://localhost:8888" : ""
                  }
                  onChange={(e) =>
                    setSettings({
                      ...settings,
                      backends: patch(selected.id, { base_url: e.target.value }),
                    })
                  }
                  onBlur={() => save(settings.selected)}
                />
              </Field>

              {selected.needs_key && (
                <>
                  <ApiKeyField
                    status={keys.get(selected.id)}
                    available={keychain}
                    onStore={(key) => api.setSearchKey(selected.id, key)}
                    onClear={() => api.clearSearchKey(selected.id)}
                    onChanged={load}
                    unsavedHint="Save this backend before storing a key for it."
                  />

                  <Field
                    label="API key variable"
                    hint="Optional. Names an environment variable that overrides the stored key — useful for CI, and the only option on machines with no keychain."
                  >
                    <input
                      value={selected.api_key_env ?? ""}
                      disabled={busy}
                      spellCheck={false}
                      placeholder="BRAVE_API_KEY"
                      onChange={(e) =>
                        setSettings({
                          ...settings,
                          backends: patch(selected.id, {
                            api_key_env: blank(e.target.value),
                          }),
                        })
                      }
                      onBlur={() => save(settings.selected)}
                    />
                  </Field>
                </>
              )}
            </div>
          </div>
        </div>
      )}
    </>
  );
}

/**
 * An index build started from the Search tab: how far it has got, what it said
 * when it finished, and how to start one.
 *
 * A hook for `Settings` rather than state in `CodeSearch`, which unmounts with
 * its tab. The build goes on in Rust either way, and a tab switch that dropped
 * this came back to a Build button beside a build still running, with no Stop.
 */
export function useIndexBuild() {
  const [progress, setProgress] = useState<IndexProgress | null>(null);
  const [outcome, setOutcome] = useState<string | null>(null);
  // Apart from `outcome`, because a refusal ("nomic-embed-text is not pulled
  // on ollama") is something to fix, and set as a muted hint it read like a
  // report. A build that was stopped ends normally and lands in `outcome`.
  const [failure, setFailure] = useState<string | null>(null);
  const build = async () => {
    // Seeded before the first report, so the button switches to Stop on the
    // click rather than whenever the first batch lands — which on a cold
    // Ollama is several seconds of a button that looks like it did nothing.
    setProgress({ done: 0, total: 0 });
    setOutcome(null);
    setFailure(null);
    try {
      setOutcome(await api.buildIndex(setProgress));
    } catch (e) {
      setFailure(`The index wasn't built: ${e}`);
    } finally {
      setProgress(null);
    }
  };
  return { progress, outcome, failure, onBuild: () => void build() };
}

/**
 * Semantic search over the workspace: which model embeds it, and a way to pay
 * the first index before a turn has to.
 *
 * The build button is the whole reason this section exists. Indexing this
 * repository takes the better part of a minute, and the only way to pay that
 * used to be to be halfway through a turn when the model first reached for
 * `search_code` — which then sat on a tool call that did not return, with no
 * way to start one earlier and no way to stop it that did not also stop the
 * conversation. The model field comes with it because a button that builds an
 * index needs somewhere to say what to build it with, and `embedding_model` was
 * reachable only by hand-editing `~/.taurus/settings.json`.
 */
export function CodeSearch({
  model,
  provider,
  rerankModel,
  rerankProvider,
  progress,
  outcome,
  failure = null,
  onBuild,
}: {
  model: string;
  provider: string;
  rerankModel: string;
  rerankProvider: string;
  /** A build in progress, held by `Settings` so a tab switch does not lose it. */
  progress: IndexProgress | null;
  outcome: string | null;
  /** Why the last build failed, as against how it went. */
  failure?: string | null;
  onBuild: () => void;
}) {
  const refresh = useStore((s) => s.refresh);
  const projectSearchField = useStore((s) =>
    ["embedding_model", "embedding_provider", "rerank_model", "rerank_provider"].find((f) =>
      s.status?.settings?.from_project?.includes(f),
    ),
  );
  const [draft, setDraft] = useState(model);
  const [embedProviderDraft, setEmbedProviderDraft] = useState(provider);
  const [rerankDraft, setRerankDraft] = useState(rerankModel);
  const [rerankProviderDraft, setRerankProviderDraft] = useState(rerankProvider);
  // The store is the authority, as in `IterationLimit`: a refresh from
  // anywhere else — another window, a hand-edited settings file — has to win
  // over a draft seeded when this tab was opened.
  useEffect(() => setDraft(model), [model]);
  useEffect(() => setEmbedProviderDraft(provider), [provider]);
  useEffect(() => setRerankDraft(rerankModel), [rerankModel]);
  useEffect(() => setRerankProviderDraft(rerankProvider), [rerankProvider]);
  const building = progress !== null;
  // A refused save used to be an unhandled rejection, with the field snapping
  // back on the next refresh as the only sign.
  const [error, setError] = useState<string | null>(null);

  // Which engine embeds: none, the models Taurus runs itself, or a model
  // server. Derived from what is saved, with a draft for "a model server",
  // which is chosen before there is a model name to save.
  const engine: Engine =
    provider.trim() === BUILTIN ? "builtin" : model.trim() ? "server" : "off";
  const [engineDraft, setEngineDraft] = useState<Engine>(engine);
  useEffect(() => setEngineDraft(engine), [engine]);

  // The built-in models, asked for only once that engine is chosen: nothing
  // else on this tab needs them, and the ask goes to disk.
  const [catalog, setCatalog] = useState<EmbeddingModels | null>(null);
  const [download, setDownload] = useState<EmbeddingDownload | null>(null);
  // Two presses: a deleted model is a download of hundreds of megabytes to
  // get back.
  const { armed: deleting, arm: armDelete, disarm: keepModel } = useArmed<string>();
  const loadCatalog = () =>
    api
      .embeddingModels()
      .then((fresh) => setCatalog(Array.isArray(fresh?.models) ? fresh : null))
      .catch((e) => setError(`The models on this computer couldn't be listed: ${e}`));
  useEffect(() => {
    if (engineDraft === "builtin") void loadCatalog();
  }, [engineDraft]);
  const chosen =
    engine === "builtin" ? catalog?.models.find((m) => m.id === model.trim()) : undefined;
  // Search is on only once its model is downloaded, so nothing below the
  // engine is offered before then — nor while another engine is being chosen,
  // when the build button would build with the one being left.
  const ready =
    engineDraft === engine &&
    model.trim() !== "" &&
    (engine !== "builtin" || chosen?.installed === true);

  // Model and provider save together, because the backend takes them together:
  // a model with no provider embeds on whichever backend the conversation is
  // using, and Anthropic has no embedding endpoint at all.
  const save = async (nextModel: string, nextProvider: string) => {
    if (
      nextModel.trim() === model.trim() &&
      nextProvider.trim() === provider.trim()
    ) {
      return true;
    }
    setError(null);
    try {
      await api.setEmbeddingModel(nextModel, nextProvider);
      await refresh();
      return true;
    } catch (e) {
      setDraft(model);
      setEmbedProviderDraft(provider);
      setError(`The embedding model wasn't saved: ${e}`);
      return false;
    }
  };

  // Both fields save together, because the backend takes them together: a
  // model with no provider reranks on whichever server the conversation is
  // using, and for the Ollama setup most people have that is a round trip that
  // fails on every search.
  const saveRerank = async (nextModel: string, nextProvider: string) => {
    if (
      nextModel.trim() === rerankModel.trim() &&
      nextProvider.trim() === rerankProvider.trim()
    ) {
      return;
    }
    setError(null);
    try {
      await api.setRerank(nextModel, nextProvider);
      await refresh();
    } catch (e) {
      setRerankDraft(rerankModel);
      setRerankProviderDraft(rerankProvider);
      setError(`The reranking model wasn't saved: ${e}`);
    }
  };

  // A refused save puts the picker back on what is saved, so it never shows
  // an engine that isn't the one search runs on.
  const choose = async (next: Engine) => {
    setEngineDraft(next);
    if (next === "off") {
      setDraft("");
      setEmbedProviderDraft("");
      if (!(await save("", ""))) setEngineDraft(engine);
    } else if (next === "builtin") {
      const saved = await save(engine === "builtin" ? model : DEFAULT_LOCAL_MODEL, BUILTIN);
      if (!saved) setEngineDraft(engine);
    } else {
      // Nothing to save until a model is named.
      setDraft(engine === "server" ? model : "");
      setEmbedProviderDraft(engine === "server" ? provider : "");
    }
  };

  const startDownload = async (id: string) => {
    setError(null);
    setDownload({ done: 0, total: 0 });
    try {
      await api.downloadEmbeddingModel(id, setDownload);
      await refresh();
    } catch (e) {
      if (!String(e).includes("canceled")) {
        setError(`${id} wasn't downloaded: ${e}`);
      }
    } finally {
      setDownload(null);
      await loadCatalog();
    }
  };

  const remove = async (id: string) => {
    setError(null);
    try {
      await api.deleteEmbeddingModel(id);
      await refresh();
    } catch (e) {
      setError(`${id} wasn't deleted: ${e}`);
    }
    await loadCatalog();
  };

  const downloadPct =
    download && download.total > 0
      ? Math.round((download.done / download.total) * 100)
      : 0;

  const pct =
    progress && progress.total > 0
      ? Math.round((progress.done / progress.total) * 100)
      : 0;

  return (
    <section className="section">
      <span className="micro">Search the codebase</span>
      {error && <Problem>{error}</Problem>}
      <Field label="Find code by meaning" hint={engineHint(engine)}>
        <Select
          value={engineDraft}
          disabled={building || download !== null}
          onChange={(value) => void choose(value as Engine)}
        >
          <option value="off">Off</option>
          <option value="builtin">On this computer</option>
          <option value="server">On a model server</option>
        </Select>
      </Field>
      {/* One note for the four: they save in pairs, and a project that sets
          any of them is what makes a change here not show. */}
      <FromProject field={projectSearchField ?? ""} />

      {engineDraft === "builtin" && catalog && (
        <>
          <Field
            label="Model"
            hint={chosen ? `${chosen.summary} ${chosen.license} license.` : undefined}
          >
            <Select
              value={model}
              disabled={building || download !== null}
              onChange={(value) => void save(value, BUILTIN)}
            >
              {catalog.models.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.installed ? m.id : `${m.id} (not downloaded)`}
                </option>
              ))}
            </Select>
          </Field>
          {chosen && !chosen.installed && (
            <>
              <div className="index-actions flex items-center gap-3">
                <button
                  onClick={
                    download ? api.stopEmbeddingDownload : () => void startDownload(chosen.id)
                  }
                >
                  {download ? "Stop" : `Download ${megabytes(chosen.bytes)}`}
                </button>
                {download && download.total > 0 && (
                  <span className="hint">
                    {megabytes(download.done)} of {megabytes(download.total)}
                  </span>
                )}
              </div>
              {download && (
                <div className="plan-bar index-bar w-full" aria-hidden="true">
                  <span className="plan-bar-fill" style={{ width: `${downloadPct}%` }} />
                </div>
              )}
              <p className="hint">
                Downloaded once from Hugging Face, to {catalog.folder}. Nothing
                leaves this computer after that. Indexing runs on the CPU, so a
                large repository's first index takes several minutes; after
                that only changed files are read again.
              </p>
            </>
          )}
          {chosen?.installed && (
            <div className="index-actions flex items-center gap-3">
              <span className="hint">Downloaded, in {catalog.folder}.</span>
              {deleting === chosen.id ? (
                <>
                  <button
                    className="danger"
                    disabled={building}
                    onClick={() => {
                      keepModel();
                      void remove(chosen.id);
                    }}
                  >
                    Delete the download
                  </button>
                  <button onClick={keepModel}>Keep it</button>
                </>
              ) : (
                <button disabled={building} onClick={() => armDelete(chosen.id)}>
                  Delete
                </button>
              )}
            </div>
          )}
        </>
      )}

      {engineDraft === "server" && (
        <>
          <Field
            label="Embedding model"
            hint={
              model.trim()
                ? "Runs on the same server as your chat model."
                : "Name a model your server has pulled — nomic-embed-text is the usual one."
            }
          >
            <input
              value={draft}
              spellCheck={false}
              placeholder="nomic-embed-text"
              disabled={building}
              onChange={(e) => setDraft(e.target.value)}
              onBlur={() => save(draft, embedProviderDraft)}
            />
          </Field>

          {draft.trim() && (
            <Field
              label="Embedding provider"
              hint="Which backend serves it. Leave empty to use the one this conversation is on — name another if that backend has no embedding endpoint, which is the case for Anthropic."
            >
              <input
                value={embedProviderDraft}
                spellCheck={false}
                placeholder="the one this conversation is on"
                disabled={building}
                onChange={(e) => setEmbedProviderDraft(e.target.value)}
                onBlur={() => save(draft, embedProviderDraft)}
              />
            </Field>
          )}
        </>
      )}

      {ready && (
        <>
          <div className="index-actions flex items-center gap-3">
            <button onClick={building ? api.stopIndexBuild : onBuild}>
              {building ? "Stop" : "Build index now"}
            </button>
            {building && (
              <span className="hint">
                {progress.total > 0
                  ? `${progress.done} of ${progress.total} passages`
                  : "reading the workspace…"}
              </span>
            )}
          </div>
          {building && (
            <div className="plan-bar index-bar w-full" aria-hidden="true">
              <span className="plan-bar-fill" style={{ width: `${pct}%` }} />
            </div>
          )}
          {outcome && !building && <p className="hint">{outcome}</p>}
          {failure && !building && <Problem>{failure}</Problem>}
          <p className="hint">
            A search builds this itself the first time, inside whichever turn
            reaches for it. Building it here pays the same cost where you can
            watch it and stop it.
          </p>

          <Field
            label="Reranking model"
            hint={
              rerankModel.trim()
                ? "Reads each result against your question and reorders the top thirty. Leave empty to rank by similarity alone."
                : "Optional. A reranking model reads the question and the passage together, which is more accurate than similarity — and needs a server that serves a /rerank route, which Ollama does not."
            }
          >
            <input
              value={rerankDraft}
              spellCheck={false}
              placeholder="bge-reranker-v2-m3"
              disabled={building}
              onChange={(e) => setRerankDraft(e.target.value)}
              onBlur={() => saveRerank(rerankDraft, rerankProviderDraft)}
            />
          </Field>

          {rerankDraft.trim() && (
            <Field
              label="Reranking provider"
              hint="Which backend serves it. Leave empty if the same server embeds and reranks — name one of your other providers if not."
            >
              <input
                value={rerankProviderDraft}
                spellCheck={false}
                placeholder={
                  engine === "builtin"
                    ? "one of your providers; this computer's models can't rerank"
                    : "the one that embeds"
                }
                disabled={building}
                onChange={(e) => setRerankProviderDraft(e.target.value)}
                onBlur={() => saveRerank(rerankDraft, rerankProviderDraft)}
              />
            </Field>
          )}
        </>
      )}
    </section>
  );
}

/**
 * Whether search is actually running, which is not the same as whether a
 * backend is picked — a selection with no key resolves to nothing and
 * registers no tools. Saying "on" then would be a lie the transcript
 * immediately contradicts.
 */
export function statusHint(settings: SearchSettings): string {
  if (settings.selected === null) return "Off. Taurus will not search the web.";
  if (settings.active) return `On, through ${settings.selected}.`;
  return `Selected, but not running yet — ${settings.selected} still needs something below.`;
}

/** Which engine embeds the workspace for `search_code`. */
type Engine = "off" | "builtin" | "server";

/**
 * The `embedding_provider` value for the models Taurus runs itself. The
 * backend's own constant (`taurus_embed::PROVIDER_ID`); `embedding_models`
 * returns it too, and a test holds the two together.
 */
export const BUILTIN = "builtin";

/** The model the built-in engine starts on: `taurus_embed::DEFAULT_MODEL`. */
export const DEFAULT_LOCAL_MODEL = "CodeRankEmbed";

export function engineHint(engine: Engine): string {
  switch (engine) {
    case "off":
      return "Off. Lets Taurus find code by what it does, not only by the words in it.";
    case "builtin":
      return "Runs here, with no model server. The model is downloaded once.";
    case "server":
      return "Embeds on Ollama or another server with an embedding endpoint.";
  }
}

/** Bytes as whole megabytes, the way a download size is read. */
export function megabytes(bytes: number): string {
  return `${Math.round(bytes / 1_000_000)} MB`;
}
