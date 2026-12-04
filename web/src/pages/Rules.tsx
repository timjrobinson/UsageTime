import { useMemo, useState } from "preact/hooks";
import { type Activity, api } from "../api";
import { Empty, ScoreChip, usePicker, useLoad } from "../components";
import { appName, dur } from "../util";

/** Where scoring happens in bulk: what still needs a score, and the rules so far. */
export function Rules(props: { onLocked: () => void }) {
  const unscored = useLoad(() => api.unscored(), [], props.onLocked);
  const settings = useLoad(() => api.settings(), [], props.onLocked);
  const picker = usePicker(props.onLocked, () => unscored.reload());
  const [open, setOpen] = useState<string | null>(null);
  const [ai, setAi] = useState("");

  const groups = useMemo(() => {
    const by = new Map<string, { secs: number; items: Activity[] }>();
    for (const a of unscored.data ?? []) {
      const g = by.get(a.app) ?? { secs: 0, items: [] };
      g.secs += a.secs;
      g.items.push(a);
      by.set(a.app, g);
    }
    return [...by.entries()].sort((a, b) => b[1].secs - a[1].secs);
  }, [unscored.data]);

  const runAi = async () => {
    setAi("Classifying…");
    try {
      const r = await api.aiRun();
      setAi(r.classified ? `Classified ${r.classified} activities.` : "Nothing new to classify.");
      unscored.reload();
    } catch (e) {
      setAi(String((e as Error).message));
    }
  };

  const rules = picker.rules.data ?? [];
  return (
    <>
      <div class="page-head">
        <div>
          <h1>Classify</h1>
          <div class="muted">Score an app or window once; everything similar follows, past and future.</div>
        </div>
        {settings.data?.ai.enabled && (
          <div class="date-nav">
            {ai && <span class="muted small">{ai}</span>}
            <button type="button" class="btn" onClick={runAi}>
              Classify with AI now
            </button>
          </div>
        )}
      </div>

      <section class="card">
        <h2>Needs a score</h2>
        <p class="muted small">Activity from the last 30 days that no rule covers, most time first.</p>
        {unscored.error && <p class="error">{unscored.error}</p>}
        {unscored.data && groups.length === 0 && <Empty>Everything is scored.</Empty>}
        <table class="rows">
          {groups.slice(0, 40).map(([app, g]) => (
            <>
              <tr>
                <td class="name wide">
                  <button type="button" class="ghost disclose" onClick={() => setOpen(open === app ? null : app)} aria-expanded={open === app}>
                    {open === app ? "▾" : "▸"} {appName(app)}
                  </button>
                  <span class="sub inline">{g.items.length} window {g.items.length === 1 ? "title" : "titles"}</span>
                </td>
                <td class="num">{dur(g.secs)}</td>
                <td class="act">
                  <ScoreChip score={null} title="Score everything in this app" onClick={() => picker.open({ app, title: null })} />
                </td>
              </tr>
              {open === app &&
                g.items.slice(0, 30).map((a) => (
                  <tr class="child">
                    <td class="name wide" title={a.title}>
                      {a.title || <span class="muted">(no title)</span>}
                    </td>
                    <td class="num">{dur(a.secs)}</td>
                    <td class="act">
                      <ScoreChip score={a.score} source={a.source} onClick={() => picker.open({ app: a.app, title: a.title, activity: a })} />
                    </td>
                  </tr>
                ))}
            </>
          ))}
        </table>
      </section>

      <section class="card">
        <h2>Your rules</h2>
        <p class="muted small">The most specific matching rule wins: an exact title beats “title contains”, which beats a whole-app rule.</p>
        {rules.length === 0 && <Empty>No rules yet. Score something above, or click any block on the Day timeline.</Empty>}
        {rules.length > 0 && (
          <table class="rows rules">
            <thead>
              <tr>
                <th>App</th>
                <th>Window title</th>
                <th>Category</th>
                <th class="num">Matches</th>
                <th class="score">Score</th>
                <th />
              </tr>
            </thead>
            {rules.map((r) => (
              <tr>
                <td class="name" title={r.app ?? ""}>{r.app ? appName(r.app) : <span class="muted">any app</span>}</td>
                <td class="name wide">
                  {r.title == null ? <span class="muted">any title</span> : (
                    <>
                      <span class="muted">{r.mode === "exact" ? "is" : "contains"}</span> “{r.title}”
                    </>
                  )}
                </td>
                <td>{r.category ?? <span class="muted">–</span>}</td>
                <td class="num">{r.matches}</td>
                <td class="score">
                  <select
                    value={r.score}
                    aria-label="Score"
                    onChange={async (e) => {
                      await api.updateRule(r.id, { ...r, score: Number(e.currentTarget.value) });
                      picker.rules.reload();
                      unscored.reload();
                    }}
                  >
                    <option value="2">+2 Very productive</option>
                    <option value="1">+1 Productive</option>
                    <option value="0">0 Neutral</option>
                    <option value="-1">−1 Distracting</option>
                    <option value="-2">−2 Very distracting</option>
                  </select>
                </td>
                <td class="act">
                  <button
                    type="button"
                    class="ghost danger"
                    aria-label="Delete rule"
                    title="Delete rule"
                    onClick={async () => {
                      await api.deleteRule(r.id);
                      picker.rules.reload();
                      unscored.reload();
                    }}
                  >
                    ✕
                  </button>
                </td>
              </tr>
            ))}
          </table>
        )}
      </section>
      {picker.node}
    </>
  );
}
