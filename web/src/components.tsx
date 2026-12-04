import type { ComponentChildren } from "preact";
import { useCallback, useEffect, useRef, useState } from "preact/hooks";
import { type Activity, type ByScore, type Rule, Unauthorized, api } from "./api";
import { SCORES, SCORE_NAMES, appName, bucketColor, bucketName, dur, isBrowser, scoreColor, scoreText, suggestMatch, titleParts } from "./util";

/** Load data, re-load when `deps` change, and expose a manual reload. */
export function useLoad<T>(load: () => Promise<T>, deps: unknown[], onLocked: () => void) {
  const [data, setData] = useState<T | undefined>();
  const [error, setError] = useState<string | undefined>();
  const seq = useRef(0);
  const reload = useCallback(() => {
    const mine = ++seq.current;
    return load()
      .then((d) => {
        if (mine === seq.current) {
          setData(d);
          setError(undefined);
        }
      })
      .catch((e) => {
        if (e instanceof Unauthorized) onLocked();
        else if (mine === seq.current) setError(String(e.message ?? e));
      });
  }, deps);
  useEffect(() => {
    reload();
  }, [reload]);
  return { data, error, reload };
}

/**
 * Calls `onChange` the moment the server's data changes (a device reported, a
 * rule was saved, ...) by waiting on `/changes`. Paused while the tab is
 * hidden, then catches up. Returns whether the connection is up.
 */
export function useLive(active: boolean, onChange: () => void): boolean {
  const [live, setLive] = useState(false);
  const cb = useRef(onChange);
  cb.current = onChange;
  useEffect(() => {
    if (!active) return;
    const ctl = new AbortController();
    const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
    (async () => {
      let version: number | undefined;
      while (!ctl.signal.aborted) {
        if (document.visibilityState !== "visible") {
          await new Promise((r) => document.addEventListener("visibilitychange", r, { once: true }));
          version = undefined;
          cb.current();
          continue;
        }
        try {
          const next = await api.changes(version, ctl.signal);
          if (version != null && next !== version) cb.current();
          version = next;
          setLive(true);
        } catch (e) {
          if (ctl.signal.aborted || e instanceof Unauthorized) break;
          setLive(false);
          await sleep(5000);
        }
      }
    })();
    return () => {
      ctl.abort();
      setLive(false);
    };
  }, [active]);
  return live;
}

/** Floating tooltip that follows the pointer. */
export function useTip() {
  const [tip, setTip] = useState<{ x: number; y: number; body: ComponentChildren } | null>(null);
  const show = (e: MouseEvent, body: ComponentChildren) => setTip({ x: e.clientX, y: e.clientY, body });
  const hide = () => setTip(null);
  const flip = tip && tip.x > innerWidth - 340;
  const node = tip && (
    <div class="tip" style={{ left: flip ? undefined : tip.x + 14, right: flip ? innerWidth - tip.x + 14 : undefined, top: Math.min(tip.y + 14, innerHeight - 120) }}>
      {tip.body}
    </div>
  );
  return { show, hide, node };
}

export function ScoreChip(props: { score: number | null; source?: string | null; onClick?: () => void; title?: string }) {
  const label = SCORE_NAMES[String(props.score)];
  const via = props.source === "ai" ? " (suggested by AI)" : "";
  return (
    <button
      type="button"
      class={`chip ${props.score == null ? "none" : ""} ${props.source === "ai" ? "ai" : ""}`}
      style={{ "--c": scoreColor(props.score) }}
      title={props.title ?? `${label}${via}. Click to change.`}
      onClick={props.onClick}
      disabled={!props.onClick}
    >
      {scoreText(props.score)}
    </button>
  );
}

/** A chip summarising an app whose windows may carry different scores. */
export function MixChip(props: { by: ByScore; onClick?: () => void }) {
  const used = props.by.map((v, i) => [v, i] as const).filter(([v]) => v > 0);
  if (used.length <= 1) {
    const i = used[0]?.[1] ?? 5;
    return <ScoreChip score={i === 5 ? null : i - 2} onClick={props.onClick} />;
  }
  return (
    <button type="button" class="chip mix" title="Windows of this app have different scores. Click to set one for the whole app." onClick={props.onClick}>
      mixed
    </button>
  );
}

/** Horizontal bar split by score, widths relative to `max`. */
export function StackBar(props: { by: ByScore; max?: number; height?: number }) {
  const total = props.by.reduce((a, b) => a + b, 0);
  const max = props.max ?? total;
  if (max <= 0) return <div class="stack" />;
  return (
    <div class="stack" style={{ height: props.height ?? 8 }}>
      {props.by.map((v, i) => (v > 0 ? <span style={{ width: `${(v / max) * 100}%`, background: bucketColor(i) }} title={`${bucketName(i)}: ${dur(v)}`} /> : null))}
    </div>
  );
}

export function Legend(props: { by?: ByScore }) {
  return (
    <div class="legend">
      {[4, 3, 2, 1, 0, 5].map((i) => (
        <span>
          <i style={{ background: bucketColor(i) }} />
          {i === 5 ? "Not scored" : `${scoreText(i - 2)} ${bucketName(i)}`}
          {props.by && <b>{dur(props.by[i])}</b>}
        </span>
      ))}
    </div>
  );
}

export function Empty(props: { children: ComponentChildren }) {
  return <div class="empty">{props.children}</div>;
}

export interface PickTarget {
  app: string;
  /** A specific window title, or null when scoring the app as a whole. */
  title: string | null;
  activity?: Activity;
}

type Scope = "app" | "contains" | "exact";

/**
 * The scoring dialog. Scoring never touches a single moment: it creates a rule,
 * so everything similar — past and future — is scored the same way.
 */
export function ScorePicker(props: { target: PickTarget; rules: Rule[]; categories: string[]; onClose: (changed: boolean) => void }) {
  const { target } = props;
  const act = target.activity;
  const deciding = act?.rule_id != null ? props.rules.find((r) => r.id === act.rule_id) : undefined;
  const parts = target.title ? titleParts(target.title, target.app) : [];

  const [scope, setScope] = useState<Scope>(() => {
    if (target.title == null) return "app";
    if (deciding) return deciding.title == null ? "app" : deciding.mode === "exact" ? "exact" : "contains";
    return isBrowser(target.app) ? "contains" : "app";
  });
  const [needle, setNeedle] = useState(() => (deciding?.mode === "contains" && deciding.title) || (target.title ? suggestMatch(target.title, target.app) : ""));
  const [anyApp, setAnyApp] = useState(false);
  const [category, setCategory] = useState(deciding?.category ?? act?.category ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && props.onClose(false);
    addEventListener("keydown", onKey);
    return () => removeEventListener("keydown", onKey);
  }, []);

  const save = async (score: number) => {
    if (scope === "contains" && !needle.trim()) return setError("Enter the text the title should contain.");
    setBusy(true);
    try {
      await api.saveRule({
        app: scope === "contains" && anyApp ? null : target.app,
        title: scope === "app" ? null : scope === "exact" ? target.title : needle.trim(),
        mode: scope === "exact" ? "exact" : "contains",
        score,
        category: category.trim() || null,
      });
      props.onClose(true);
    } catch (e) {
      setError(String((e as Error).message));
      setBusy(false);
    }
  };

  const removeRule = async () => {
    if (!deciding) return;
    setBusy(true);
    await api.deleteRule(deciding.id).catch((e) => setError(String(e.message)));
    props.onClose(true);
  };

  const name = appName(target.app);
  return (
    <div class="overlay" onMouseDown={(e) => e.target === e.currentTarget && props.onClose(false)}>
      <div class="dialog" role="dialog" aria-modal="true" aria-label="Score activity">
        <div class="dialog-head">
          <div>
            <div class="eyebrow">{name}</div>
            <h3>{target.title ?? `Everything in ${name}`}</h3>
          </div>
          <button type="button" class="ghost" onClick={() => props.onClose(false)} aria-label="Close">
            ✕
          </button>
        </div>

        {act && (
          <p class="muted small">
            {act.source === "rule" && deciding && (
              <>
                Currently <b>{scoreText(act.score)}</b> from your rule “{describeRule(deciding)}”.
              </>
            )}
            {act.source === "ai" && (
              <>
                Currently <b>{scoreText(act.score)}</b>, suggested by AI. Your choice below overrides it.
              </>
            )}
            {act.score == null && "Not scored yet."}
          </p>
        )}

        {target.title != null && (
          <fieldset>
            <legend>Apply to</legend>
            <label class="radio">
              <input type="radio" checked={scope === "app"} onChange={() => setScope("app")} />
              <span>
                Everything in <b>{name}</b>
              </span>
            </label>
            <label class="radio">
              <input type="radio" checked={scope === "contains"} onChange={() => setScope("contains")} />
              <span>
                Windows {anyApp ? "in any app" : <>in <b>{name}</b></>} whose title contains
              </span>
            </label>
            {scope === "contains" && (
              <div class="indent">
                <input type="text" value={needle} onInput={(e) => setNeedle(e.currentTarget.value)} />
                {parts.length > 1 && (
                  <div class="parts">
                    {parts.map((p) => (
                      <button type="button" class={p === needle ? "on" : ""} onClick={() => setNeedle(p)}>
                        {p}
                      </button>
                    ))}
                  </div>
                )}
                <label class="check">
                  <input type="checkbox" checked={anyApp} onChange={(e) => setAnyApp(e.currentTarget.checked)} /> in any app, not just {name}
                </label>
              </div>
            )}
            <label class="radio">
              <input type="radio" checked={scope === "exact"} onChange={() => setScope("exact")} />
              <span>Only this exact window title</span>
            </label>
          </fieldset>
        )}

        <label class="field">
          <span>Category (optional)</span>
          <input type="text" list="categories" value={category} onInput={(e) => setCategory(e.currentTarget.value)} placeholder="e.g. Development, Entertainment" />
          <datalist id="categories">
            {props.categories.map((c) => (
              <option value={c} />
            ))}
          </datalist>
        </label>

        <div class="score-row">
          {SCORES.map((s) => (
            <button type="button" disabled={busy} class={act?.source === "rule" && act.score === s ? "current" : ""} style={{ "--c": scoreColor(s) }} onClick={() => save(s)}>
              <b>{scoreText(s)}</b>
              <span>{SCORE_NAMES[String(s)]}</span>
            </button>
          ))}
        </div>
        {error && <p class="error">{error}</p>}
        <div class="dialog-foot">
          <span class="muted small">Applies to matching activity in the past and from now on.</span>
          {deciding && (
            <button type="button" class="ghost danger" disabled={busy} onClick={removeRule}>
              Remove rule
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

export function describeRule(r: Rule): string {
  const app = r.app ? appName(r.app) : "any app";
  if (r.title == null) return `everything in ${app}`;
  return `${app} · title ${r.mode === "exact" ? "is" : "contains"} “${r.title}”`;
}

/** Shared scoring state for a page: which target is open, plus rule data. */
export function usePicker(onLocked: () => void, onChanged: () => void) {
  const [target, setTarget] = useState<PickTarget | null>(null);
  const rules = useLoad(() => api.rules(), [], onLocked);
  const cats = useLoad(() => api.categories(), [], onLocked);
  const node = target && (
    <ScorePicker
      target={target}
      rules={rules.data ?? []}
      categories={cats.data ?? []}
      onClose={(changed) => {
        setTarget(null);
        if (changed) {
          rules.reload();
          cats.reload();
          onChanged();
        }
      }}
    />
  );
  return { open: setTarget, node, rules };
}
