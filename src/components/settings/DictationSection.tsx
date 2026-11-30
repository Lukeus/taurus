// Settings › Voice: where dictation is transcribed, on this computer or on a
// service shaped like OpenAI's /v1/audio/transcriptions.

import { useCallback, useEffect, useState } from "react";

import * as api from "../../lib/api";
import type { DictationEngine, DictationSettings, DictationStatus } from "../../lib/api";
import { useVoice } from "../../state/voice";
import { Problem } from "../Problem";
import { Select } from "../Select";
import { ApiKeyField } from "./ApiKeyField";
import { Field, blank } from "./Field";

export function DictationSection({ keychain }: { keychain: boolean }) {
  const [status, setStatus] = useState<DictationStatus | null>(null);
  /** What's on screen, which can be ahead of what's saved while typing. */
  const [draft, setDraft] = useState<DictationSettings | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const refreshVoice = useVoice((s) => s.refresh);

  const load = useCallback(async () => {
    try {
      const fresh = await api.dictationStatus();
      setStatus(fresh);
      setError(null);
      return fresh;
    } catch (e) {
      setError(String(e));
      return null;
    }
  }, []);

  useEffect(() => {
    void load().then((fresh) => fresh && setDraft(fresh.settings));
  }, [load]);

  const save = async (next: DictationSettings) => {
    setDraft(next);
    setBusy(true);
    setError(null);
    try {
      await api.saveDictationSettings(next);
      const fresh = await load();
      // Kept if typed into since, as reading aloud's form does.
      if (fresh) {
        setDraft((now) =>
          JSON.stringify(now) === JSON.stringify(next) ? fresh.settings : now,
        );
      }
      // The mic reads the engine from its own status, to know whether to
      // offer a model download on the next press.
      void refreshVoice();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  if (!draft || !status) {
    return (
      <section className="section">
        <span className="micro">Transcribed by</span>
        {error ? <Problem>{error}</Problem> : <p className="hint">Loading…</p>}
      </section>
    );
  }

  const openai = draft.openai;
  const patch = (change: Partial<DictationSettings["openai"]>) =>
    setDraft({ ...draft, openai: { ...openai, ...change } });

  return (
    <section className="section dictation-settings">
      <Field
        label="Transcribed by"
        hint={
          draft.engine === "local"
            ? "whisper.cpp, with the speech model below. The audio never leaves this computer."
            : "Each recording is sent to this service, with the workspace's folder name and the names at its top level to help it spell them. Nothing else from the conversation is."
        }
      >
        <Select
          value={draft.engine}
          disabled={busy}
          onChange={(value) => void save({ ...draft, engine: value as DictationEngine })}
        >
          <option value="local">This computer</option>
          <option value="openai">OpenAI or a compatible server</option>
        </Select>
      </Field>

      {draft.engine === "openai" && (
        <div className="card-list">
          <div className="card">
            <div className="card-body">
              <Field
                label="Address"
                hint="Up to and including /v1. A local server such as Speaches or LocalAI works too, and so does an Azure deployment with its ?api-version= on the end."
              >
                <input
                  value={openai.base_url}
                  disabled={busy}
                  spellCheck={false}
                  placeholder="https://api.openai.com/v1"
                  onChange={(e) => patch({ base_url: e.target.value })}
                  onBlur={() => void save(draft)}
                />
              </Field>
              <Field
                label="Model"
                hint="whisper-1 on OpenAI, which also has gpt-4o-transcribe and gpt-4o-mini-transcribe. Another server's are whatever it calls them."
              >
                <input
                  value={openai.model}
                  disabled={busy}
                  spellCheck={false}
                  placeholder="whisper-1"
                  onChange={(e) => patch({ model: e.target.value })}
                  onBlur={() => void save(draft)}
                />
              </Field>
              <ApiKeyField
                status={status.key_status}
                available={keychain}
                onStore={(key) => api.setDictationKey(key)}
                onClear={() => api.clearDictationKey()}
                onChanged={() => void load()}
                unsavedHint="Choose this service above before storing a key for it."
              />
              <p className="hint m-0">
                Kept apart from the key for reading aloud, so each service is
                only ever sent its own.
              </p>
              <Field
                label="API key variable"
                hint="Optional, and not OPENAI_API_KEY unless you mean it: whatever this names is sent to the address above."
              >
                <input
                  value={openai.api_key_env ?? ""}
                  disabled={busy}
                  spellCheck={false}
                  placeholder="none"
                  onChange={(e) => patch({ api_key_env: blank(e.target.value) ?? undefined })}
                  onBlur={() => void save(draft)}
                />
              </Field>
              <Field
                label="API key header"
                hint="Empty sends the key as a bearer token. An Azure APIM gateway wants Ocp-Apim-Subscription-Key, Azure OpenAI wants api-key."
              >
                <input
                  value={openai.api_key_header ?? ""}
                  disabled={busy}
                  spellCheck={false}
                  placeholder="Authorization: Bearer"
                  onChange={(e) => patch({ api_key_header: blank(e.target.value) ?? undefined })}
                  onBlur={() => void save(draft)}
                />
              </Field>
            </div>
          </div>
        </div>
      )}

      {error && <Problem>{error}</Problem>}
    </section>
  );
}
