import { useEffect, useMemo, useState } from "preact/hooks";
import { type Activity, type DayView, api } from "../api";
import { Empty, Legend, MixChip, ScoreChip, StackBar, useLive, usePicker, useLoad, useTip } from "../components";
import { Timeline } from "../Timeline";
import { addDays, appName, bucketColor, bucketName, clock, dur, niceDate, today } from "../util";

function Tile(props: { label: string; value: string; sub?: string; color?: string }) {
  return (
    <div class="tile">
      <div class="tile-label">
        {props.color && <i style={{ background: props.color }} />}
        {props.label}
      </div>
      <div class="tile-value">{props.value}</div>
      {props.sub && <div class="tile-sub">{props.sub}</div>}
    </div>
  );
}

/** Stacked columns: how each hour of the day was spent. */
function Hours(props: { view: DayView }) {
  const tip = useTip();
  const { hours } = props.view;
  const H = 150;
  return (
    <div class="hours">
      <div class="hours-plot" style={{ height: H }}>
        {[15, 30, 45, 60].map((m) => (
          <div class="hours-grid" style={{ bottom: `${(m / 60) * 100}%` }}>
            <span>{m}m</span>
          </div>
        ))}
        {hours.map((by, h) => {
          const total = by.reduce((a, b) => a + b, 0);
          return (
            <div
              class="hours-col"
              onMouseMove={(e) =>
                tip.show(
                  e,
                  <>
                    <div class="tip-time">
                      {String(h).padStart(2, "0")}:00 – {String(h + 1).padStart(2, "0")}:00 · {dur(total)} active
                    </div>
                    {[4, 3, 2, 1, 0, 5].map((i) => by[i] > 0 && (
                      <div class="tip-score">
                        <i style={{ background: bucketColor(i) }} />
                        {bucketName(i)} <b>{dur(by[i])}</b>
                      </div>
                    ))}
                  </>,
                )
              }
              onMouseLeave={tip.hide}
            >
              <div class="hours-bar" style={{ height: `${Math.min(100, (total / 3600) * 100)}%` }}>
                {[5, 4, 3, 2, 1, 0].map((i) => (by[i] > 0 ? <span style={{ flex: by[i], background: bucketColor(i) }} /> : null))}
              </div>
            </div>
          );
        })}
      </div>
      <div class="hours-axis">
        {hours.map((_, h) => (
          <span>{h % 3 === 0 ? String(h).padStart(2, "0") : ""}</span>
        ))}
      </div>
      {tip.node}
    </div>
  );
}

/** What you were doing in the last hour, newest first, ready to be scored. */
function Recent(props: { view: DayView; onPick: (a: Activity) => void }) {
  const { view } = props;
  const acts = new Map(view.activities.map((a) => [a.id, a]));
  const rows: { act: Activity; end: number; dev: number }[] = [];
  for (let i = view.merged.length - 1; i >= 0 && rows.length < 6; i--) {
    const seg = view.merged[i];
    if (seg.e < view.now - 3600_000) break;
    const act = seg.aid != null ? acts.get(seg.aid) : undefined;
    if (act && !rows.some((r) => r.act.id === act.id)) rows.push({ act, end: seg.e, dev: seg.dev });
  }
  if (rows.length === 0) return null;
  return (
    <section class="card">
      <h2>Just now</h2>
      <table class="rows">
        {rows.map(({ act, end, dev }) => {
          const mins = Math.round((view.now - end) / 60_000);
          return (
            <tr>
              <td class="name wide" title={act.title}>
                {act.title || <span class="muted">(no title)</span>}
                <div class="sub">
                  {appName(act.app)}
                  {view.devices.length > 1 && view.devices[dev] ? ` · ${view.devices[dev].name}` : ""}
                  {act.category ? ` · ${act.category}` : ""}
                </div>
              </td>
              <td class="num">{mins < 1 ? "now" : `${mins} min ago`}</td>
              <td class="act">
                <ScoreChip score={act.score} source={act.source} onClick={() => props.onPick(act)} />
              </td>
            </tr>
          );
        })}
      </table>
    </section>
  );
}

export function Day(props: { date: string; onLocked: () => void }) {
  const { date } = props;
  const isToday = date === today();
  const { data: view, error, reload } = useLoad(() => api.day(date), [date], props.onLocked);
  const picker = usePicker(props.onLocked, () => reload());
  const [query, setQuery] = useState("");
  const [showAll, setShowAll] = useState(false);

  // Today redraws the moment any device reports; the timer only moves the "now" line when none does.
  const live = useLive(isToday, reload);
  useEffect(() => {
    if (!isToday) return;
    const id = setInterval(() => document.visibilityState === "visible" && reload(), 60_000);
    return () => clearInterval(id);
  }, [isToday, reload]);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.target as HTMLElement).closest("input, textarea, .dialog")) return;
      if (e.key === "ArrowLeft") location.hash = `#/day/${addDays(date, -1)}`;
      if (e.key === "ArrowRight" && !isToday) location.hash = `#/day/${addDays(date, 1)}`;
    };
    addEventListener("keydown", onKey);
    return () => removeEventListener("keydown", onKey);
  }, [date, isToday]);

  const shown = useMemo(() => {
    if (!view) return [];
    const q = query.trim().toLowerCase();
    return q ? view.activities.filter((a) => a.title.toLowerCase().includes(q) || a.app.toLowerCase().includes(q)) : view.activities;
  }, [view, query]);

  const fresh = view && view.date === date ? view : undefined;
  const maxApp = fresh?.apps[0]?.secs ?? 0;
  const maxCat = fresh?.categories[0]?.secs ?? 0;

  return (
    <>
      <div class="page-head">
        <div>
          <h1>{isToday ? "Today" : niceDate(date)}</h1>
          <div class="muted">
            {isToday ? niceDate(date) : niceDate(date, { year: "numeric" })}
            {live && (
              <span class="live" title="Updates as soon as your devices report">
                Live
              </span>
            )}
          </div>
        </div>
        <div class="date-nav">
          <a class="btn" href={`#/day/${addDays(date, -1)}`} aria-label="Previous day">
            ‹
          </a>
          <input type="date" value={date} max={today()} onChange={(e) => e.currentTarget.value && (location.hash = `#/day/${e.currentTarget.value}`)} />
          <a class={`btn ${isToday ? "off" : ""}`} href={isToday ? undefined : `#/day/${addDays(date, 1)}`} aria-label="Next day">
            ›
          </a>
          {!isToday && (
            <a class="btn" href="#/day">
              Today
            </a>
          )}
        </div>
      </div>

      {error && <p class="error">{error}</p>}
      {!fresh && !error && <Empty>Loading…</Empty>}
      {fresh && fresh.active_secs === 0 && fresh.afk_secs === 0 && (
        <Empty>
          Nothing was recorded on this day.
          {isToday && " Start usagetime-client on this computer and activity will appear here within a few seconds."}
        </Empty>
      )}

      {fresh && (fresh.active_secs > 0 || fresh.afk_secs > 0) && (
        <>
          <div class="tiles">
            <Tile label="Active time" value={dur(fresh.active_secs)} sub={fresh.first_active && fresh.last_active ? `${clock(fresh.first_active, fresh.tz)} – ${clock(fresh.last_active, fresh.tz)}` : undefined} />
            <Tile label="Productivity pulse" value={fresh.pulse == null ? "–" : String(Math.round(fresh.pulse))} sub="0 distracting · 100 productive" />
            <Tile label="Productive" value={dur(fresh.productive_secs)} color="var(--sp2)" sub={pct(fresh.productive_secs, fresh.active_secs)} />
            <Tile label="Distracting" value={dur(fresh.distracting_secs)} color="var(--sn2)" sub={pct(fresh.distracting_secs, fresh.active_secs)} />
            <Tile label="Not scored" value={dur(fresh.unscored_secs)} color="var(--s-none)" sub={pct(fresh.unscored_secs, fresh.active_secs)} />
            <Tile label="Away" value={dur(fresh.afk_secs)} sub={`${fresh.app_switches} app switches`} />
          </div>

          <section class="card">
            <h2>Timeline</h2>
            <Timeline view={fresh} onPick={(a) => picker.open({ app: a.app, title: a.title, activity: a })} />
            <Legend by={fresh.by_score} />
          </section>

          {isToday && <Recent view={fresh} onPick={(a) => picker.open({ app: a.app, title: a.title, activity: a })} />}

          <div class="grid2">
            <section class="card">
              <h2>By hour</h2>
              <p class="muted small">Minutes at the keyboard in each hour, split by score.</p>
              <Hours view={fresh} />
            </section>
            <section class="card">
              <h2>Categories</h2>
              {fresh.categories.length === 0 && <p class="muted">No activity.</p>}
              <table class="rows">
                {fresh.categories.slice(0, 9).map((c) => (
                  <tr>
                    <td class="name">{c.category}</td>
                    <td class="bar">
                      <StackBar by={c.by_score} max={maxCat} />
                    </td>
                    <td class="num">{dur(c.secs)}</td>
                  </tr>
                ))}
              </table>
            </section>
          </div>

          <div class="grid2">
            <section class="card">
              <h2>Apps</h2>
              <table class="rows">
                {fresh.apps.slice(0, 14).map((a) => (
                  <tr>
                    <td class="name" title={a.app}>
                      {appName(a.app)}
                    </td>
                    <td class="bar">
                      <StackBar by={a.by_score} max={maxApp} />
                    </td>
                    <td class="num">{dur(a.secs)}</td>
                    <td class="act">
                      <MixChip by={a.by_score} onClick={() => picker.open({ app: a.app, title: null })} />
                    </td>
                  </tr>
                ))}
              </table>
            </section>
            <section class="card">
              <div class="card-head">
                <h2>Windows</h2>
                <input type="search" placeholder="Filter…" value={query} onInput={(e) => setQuery(e.currentTarget.value)} />
              </div>
              <table class="rows">
                {shown.slice(0, showAll ? 500 : 14).map((a) => (
                  <tr>
                    <td class="name wide" title={a.title}>
                      {a.title || <span class="muted">(no title)</span>}
                      <div class="sub">{appName(a.app)}{a.category ? ` · ${a.category}` : ""}</div>
                    </td>
                    <td class="num">{dur(a.secs)}</td>
                    <td class="act">
                      <ScoreChip score={a.score} source={a.source} onClick={() => picker.open({ app: a.app, title: a.title, activity: a })} />
                    </td>
                  </tr>
                ))}
              </table>
              {shown.length > 14 && (
                <button type="button" class="ghost more" onClick={() => setShowAll(!showAll)}>
                  {showAll ? "Show fewer" : `Show all ${shown.length}`}
                </button>
              )}
            </section>
          </div>
        </>
      )}
      {picker.node}
    </>
  );
}

function pct(part: number, whole: number): string {
  return whole > 0 ? `${Math.round((part / whole) * 100)}% of active time` : "";
}
