import { useEffect, useState } from "preact/hooks";
import { type Settings, TZ, api, getToken } from "../api";
import { Empty, useLoad } from "../components";

function ago(ms: number): string {
  const s = Math.max(0, (Date.now() - ms) / 1000);
  if (s < 90) return "just now";
  if (s < 3600) return `${Math.round(s / 60)} min ago`;
  if (s < 86400) return `${Math.round(s / 3600)} h ago`;
  return `${Math.round(s / 86400)} days ago`;
}

function Devices(props: { onLocked: () => void }) {
  const { data, reload } = useLoad(() => api.devices(), [], props.onLocked);
  return (
    <section class="card">
      <h2>Devices</h2>
      <p class="muted small">Every computer or phone running a client that reports here. They are merged into one timeline.</p>
      {data && data.length === 0 && <Empty>No device has reported yet. Start usagetime-client and it will show up here.</Empty>}
      <table class="rows">
        {data?.map((d) => (
          <tr>
            <td class="name wide">
              <input
                type="text"
                class="inline-edit"
                value={d.name}
                aria-label="Device name"
                onChange={async (e) => {
                  const name = e.currentTarget.value.trim();
                  if (name && name !== d.name) await api.renameDevice(d.id, name);
                  reload();
                }}
              />
              <div class="sub">{d.platform || "unknown platform"} · last seen {ago(d.last_seen)}</div>
            </td>
            <td class="act">
              <button
                type="button"
                class="ghost danger"
                onClick={async () => {
                  if (confirm(`Delete “${d.name}” and everything it has reported? This cannot be undone.`)) {
                    await api.deleteDevice(d.id);
                    reload();
                  }
                }}
              >
                Delete
              </button>
            </td>
          </tr>
        ))}
      </table>
    </section>
  );
}

function Ai(props: { settings: Settings; onSaved: (s: Settings) => void }) {
  const [ai, setAi] = useState(props.settings.ai);
  const [key, setKey] = useState("");
  const [note, setNote] = useState("");
  useEffect(() => setAi(props.settings.ai), [props.settings]);
  const local = ai.provider === "openai";
  const pinned = (field: Settings["ai"]["from_env"][number]) => ai.from_env.includes(field);
  const save = async (e: Event) => {
    e.preventDefault();
    try {
      // Fields set by the server's environment are not ours to save.
      const patch: Record<string, unknown> = { ...ai, api_key: key ? key : undefined, from_env: undefined, api_key_set: undefined };
      for (const field of ai.from_env) delete patch[field];
      const saved = await api.saveSettings({ ai: patch });
      setKey("");
      setNote("Saved.");
      props.onSaved(saved);
    } catch (err) {
      setNote(String((err as Error).message));
    }
  };
  return (
    <section class="card">
      <h2>Automatic classification</h2>
      <p class="muted small">
        Optional. A language model scores activity that none of your rules cover, using your rules as examples of what you consider productive. Your rules always win. Only app names and window titles are sent.
      </p>
      <form class="form" onSubmit={save}>
        <label class="check">
          <input type="checkbox" checked={ai.enabled} disabled={pinned("enabled")} onChange={(e) => setAi({ ...ai, enabled: e.currentTarget.checked })} /> Classify new activity automatically
        </label>
        <label class="field">
          <span>Provider</span>
          <select
            value={ai.provider}
            disabled={pinned("provider") || pinned("base_url")}
            onChange={(e) => {
              const provider = e.currentTarget.value as Settings["ai"]["provider"];
              setAi({ ...ai, provider, model: provider === "anthropic" ? "claude-haiku-5-5" : "gpt-5.4-nano", base_url: "" });
            }}
          >
            <option value="anthropic">Claude (Anthropic API)</option>
            <option value="openai">OpenAI or compatible (Ollama, LM Studio, …)</option>
          </select>
        </label>
        <label class="field">
          <span>Model</span>
          <input type="text" value={ai.model} onInput={(e) => setAi({ ...ai, model: e.currentTarget.value })} placeholder={local ? "whatever the endpoint has loaded" : "claude-haiku-5-5"} disabled={pinned("model")} required={!local} />
          <small class="muted">
            {local
              ? "The default is OpenAI's low-cost model. For a local model, set the API address below; if this name is empty or the endpoint no longer serves it, the model the endpoint has loaded is used."
              : "The default is the low-cost model, which is plenty for this job. claude-opus-5-5 is more accurate and costs more."}
          </small>
        </label>
        <label class="field">
          <span>API address (optional)</span>
          <input type="text" value={ai.base_url} onInput={(e) => setAi({ ...ai, base_url: e.currentTarget.value })} placeholder={local ? "https://api.openai.com/v1 — or http://127.0.0.1:11434/v1 for Ollama" : "https://api.anthropic.com"} disabled={pinned("base_url")} />
        </label>
        <label class="field">
          <span>API key {local ? "(if your endpoint needs one)" : ""}</span>
          <input type="password" value={key} onInput={(e) => setKey(e.currentTarget.value)} placeholder={pinned("api_key") ? "Set on the server (USAGETIME_AI_API_KEY)" : ai.api_key_set ? "•••••••• saved — type to replace" : "Not set"} disabled={pinned("api_key")} autocomplete="off" />
        </label>
        <label class="field">
          <span>About you</span>
          <textarea rows={3} value={ai.about_me} onInput={(e) => setAi({ ...ai, about_me: e.currentTarget.value })} placeholder="e.g. I'm a game developer. Unity, Blender and my code editor are core work. YouTube in Chrome is for work; anywhere else it is a distraction." />
        </label>
        {ai.from_env.length > 0 && <p class="muted small">Greyed-out fields are set by USAGETIME_AI_… environment variables on the server and can only be changed there.</p>}
        <div class="form-foot">
          <button type="submit" class="primary">Save</button>
          {note && <span class="muted small">{note}</span>}
        </div>
      </form>
    </section>
  );
}

function Agents() {
  const origin = location.origin;
  const token = getToken();
  const auth = token ? ` -H "Authorization: Bearer ${token}"` : "";
  return (
    <section class="card">
      <h2>Agent access</h2>
      <p class="muted small">Give an AI agent your activity so it can review your days and suggest how to structure them better.</p>
      <h3>MCP server</h3>
      <p class="muted small">Add this address as a remote (HTTP) MCP server in your agent. With Claude Code:</p>
      <pre>{`claude mcp add --transport http usagetime ${origin}/mcp${token ? ` --header "Authorization: Bearer ${token}"` : ""}`}</pre>
      <h3>HTTP</h3>
      <p class="muted small">Markdown reports written for language models, or full JSON:</p>
      <pre>{`curl${auth} "${origin}/api/v1/brief?date=today"          # one day, Markdown
curl${auth} "${origin}/api/v1/brief?days=7"              # last week, Markdown
curl${auth} "${origin}/api/v1/day?date=yesterday"        # full JSON incl. timeline
curl${auth} "${origin}/api/v1/range?days=30"             # per-day stats, JSON`}</pre>
      <p class="muted small">
        Full reference: <a href="/api/v1/docs" target="_blank" rel="noreferrer">/api/v1/docs</a>
      </p>
    </section>
  );
}

export function SettingsPage(props: { onLocked: () => void }) {
  const { data: settings, reload } = useLoad(() => api.settings(), [], props.onLocked);
  const [tz, setTz] = useState("");
  useEffect(() => setTz(settings?.timezone ?? ""), [settings]);
  return (
    <>
      <div class="page-head">
        <div>
          <h1>Settings</h1>
        </div>
      </div>
      <Devices onLocked={props.onLocked} />
      {settings && <Ai settings={settings} onSaved={() => reload()} />}
      <Agents />
      {settings && (
        <section class="card">
          <h2>Time zone for agents</h2>
          <p class="muted small">
            This dashboard always uses your browser's zone ({TZ}). Agents that do not name a zone get this one; leave it empty to use the server's ({settings.server_timezone}).
          </p>
          <form
            class="form row"
            onSubmit={async (e) => {
              e.preventDefault();
              await api.saveSettings({ timezone: tz }).then(reload, (err) => alert(err.message));
            }}
          >
            <input type="text" value={tz} onInput={(e) => setTz(e.currentTarget.value)} placeholder={settings.server_timezone} aria-label="Time zone" />
            <button type="submit" class="primary">Save</button>
          </form>
        </section>
      )}
    </>
  );
}
