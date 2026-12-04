import { type RangeView, api } from "../api";
import { Empty, Legend, StackBar, useLoad, useTip } from "../components";
import { addDays, appName, bucketColor, bucketName, dur, niceDate, today } from "../util";

const RANGES = [7, 14, 30, 90];

/** One stacked column per day; click a day to open it. */
function Daily(props: { view: RangeView }) {
  const tip = useTip();
  const { days } = props.view;
  // Round the axis up to a whole number of evenly spaced hour lines.
  const hours = Math.max(1, ...days.map((d) => d.active_secs)) / 3600;
  const step = Math.max(1, Math.ceil(hours / 4));
  const top = Math.ceil(hours / step) * step;
  const lines = Array.from({ length: top / step }, (_, i) => (i + 1) * step);
  const every = Math.ceil(days.length / 10);
  return (
    <div class="daily">
      <div class="daily-plot">
        {lines.map((h) => (
          <div class="hours-grid" style={{ bottom: `${(h / top) * 100}%` }}>
            <span>{h}h</span>
          </div>
        ))}
        {days.map((d) => (
          <a
            class="daily-col"
            href={`#/day/${d.date}`}
            onMouseMove={(e) =>
              tip.show(
                e,
                <>
                  <div class="tip-time">{niceDate(d.date, { weekday: "short", day: "numeric", month: "short" })}</div>
                  <b>{dur(d.active_secs)} active</b>
                  {d.pulse != null && <div>Pulse {Math.round(d.pulse)}</div>}
                  {[4, 3, 2, 1, 0, 5].map((i) => d.by_score[i] > 0 && (
                    <div class="tip-score">
                      <i style={{ background: bucketColor(i) }} />
                      {bucketName(i)} <b>{dur(d.by_score[i])}</b>
                    </div>
                  ))}
                </>,
              )
            }
            onMouseLeave={tip.hide}
          >
            <div class="hours-bar" style={{ height: `${(d.active_secs / (top * 3600)) * 100}%` }}>
              {[5, 4, 3, 2, 1, 0].map((i) => (d.by_score[i] > 0 ? <span style={{ flex: d.by_score[i], background: bucketColor(i) }} /> : null))}
            </div>
          </a>
        ))}
      </div>
      <div class="daily-axis">
        {days.map((d, i) => (
          <span>{i % every === 0 ? niceDate(d.date, { day: "numeric", month: "short" }) : ""}</span>
        ))}
      </div>
      {tip.node}
    </div>
  );
}

/** Productivity pulse per day as a line; days without activity leave a gap. */
function Pulse(props: { view: RangeView }) {
  const tip = useTip();
  const { days } = props.view;
  const W = 1000;
  const H = 150;
  const x = (i: number) => (days.length === 1 ? W / 2 : (i / (days.length - 1)) * W);
  const y = (p: number) => H - (p / 100) * H;
  let path = "";
  let pen = false;
  days.forEach((d, i) => {
    if (d.pulse == null) return void (pen = false);
    path += `${pen ? "L" : "M"}${x(i).toFixed(1)},${y(d.pulse).toFixed(1)}`;
    pen = true;
  });
  return (
    <div class="pulse">
      <div class="pulse-y">
        <span>100</span>
        <span>50</span>
        <span>0</span>
      </div>
      <div class="pulse-plot">
        <svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" role="img" aria-label="Productivity pulse per day">
          {[0, 50, 100].map((p) => (
            <line x1="0" x2={W} y1={y(p)} y2={y(p)} class={p === 50 ? "mid" : "grid"} vector-effect="non-scaling-stroke" />
          ))}
          <path d={path} class="line" vector-effect="non-scaling-stroke" />
        </svg>
        {days.map((d, i) =>
          d.pulse == null ? null : (
            <a
              class="dot"
              href={`#/day/${d.date}`}
              style={{ left: `${(x(i) / W) * 100}%`, top: `${(y(d.pulse) / H) * 100}%` }}
              onMouseMove={(e) =>
                tip.show(
                  e,
                  <>
                    <div class="tip-time">{niceDate(d.date, { weekday: "short", day: "numeric", month: "short" })}</div>
                    <b>Pulse {Math.round(d.pulse!)}</b>
                    <div>{dur(d.active_secs)} active</div>
                  </>,
                )
              }
              onMouseLeave={tip.hide}
            />
          ),
        )}
      </div>
      {tip.node}
    </div>
  );
}

const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/** Average minutes active for each weekday and hour. */
function Heatmap(props: { view: RangeView }) {
  const tip = useTip();
  const { heatmap, weekday_counts } = props.view;
  const avg = heatmap.map((row, wd) => row.map((secs) => (weekday_counts[wd] ? secs / weekday_counts[wd] : 0)));
  const max = Math.max(1, ...avg.flat());
  return (
    <div class="heat">
      {avg.map((row, wd) => (
        <div class="heat-row">
          <span class="heat-label">{WEEKDAYS[wd]}</span>
          {row.map((secs, h) => (
            <i
              style={{ background: secs > 0 ? `color-mix(in oklab, var(--accent) ${Math.round(12 + (secs / max) * 88)}%, var(--track))` : "var(--track)" }}
              onMouseMove={(e) =>
                tip.show(
                  e,
                  <>
                    <div class="tip-time">
                      {WEEKDAYS[wd]} {String(h).padStart(2, "0")}:00 – {String(h + 1).padStart(2, "0")}:00
                    </div>
                    <b>{dur(secs)} active on average</b>
                  </>,
                )
              }
              onMouseLeave={tip.hide}
            />
          ))}
        </div>
      ))}
      <div class="heat-row axis">
        <span class="heat-label" />
        {Array.from({ length: 24 }, (_, h) => (
          <span>{h % 3 === 0 ? String(h).padStart(2, "0") : ""}</span>
        ))}
      </div>
      {tip.node}
    </div>
  );
}

export function Trends(props: { days: number; onLocked: () => void }) {
  const to = today();
  const from = addDays(to, -(props.days - 1));
  const { data: view, error } = useLoad(() => api.range(from, to), [from, to], props.onLocked);
  const tracked = view?.days.filter((d) => d.active_secs > 0).length ?? 0;
  const maxApp = view?.apps[0]?.secs ?? 0;
  const maxCat = view?.categories[0]?.secs ?? 0;
  return (
    <>
      <div class="page-head">
        <div>
          <h1>Trends</h1>
          <div class="muted">
            {niceDate(from, { day: "numeric", month: "short" })} – {niceDate(to, { day: "numeric", month: "short", year: "numeric" })}
          </div>
        </div>
        <div class="date-nav">
          {RANGES.map((n) => (
            <a class={`btn seg ${props.days === n ? "on" : ""}`} href={`#/trends/${n}`}>
              {n} days
            </a>
          ))}
        </div>
      </div>
      {error && <p class="error">{error}</p>}
      {!view && !error && <Empty>Loading…</Empty>}
      {view && tracked === 0 && <Empty>No activity recorded in this period yet.</Empty>}
      {view && tracked > 0 && (
        <>
          <div class="tiles">
            <div class="tile">
              <div class="tile-label">Active per tracked day</div>
              <div class="tile-value">{dur(view.active_secs / tracked)}</div>
              <div class="tile-sub">{tracked} of {view.days.length} days tracked</div>
            </div>
            <div class="tile">
              <div class="tile-label">Productivity pulse</div>
              <div class="tile-value">{view.pulse == null ? "–" : Math.round(view.pulse)}</div>
              <div class="tile-sub">0 distracting · 100 productive</div>
            </div>
            <div class="tile">
              <div class="tile-label"><i style={{ background: "var(--sp2)" }} />Productive</div>
              <div class="tile-value">{dur(view.productive_secs)}</div>
              <div class="tile-sub">{dur(view.productive_secs / tracked)} per day</div>
            </div>
            <div class="tile">
              <div class="tile-label"><i style={{ background: "var(--sn2)" }} />Distracting</div>
              <div class="tile-value">{dur(view.distracting_secs)}</div>
              <div class="tile-sub">{dur(view.distracting_secs / tracked)} per day</div>
            </div>
            <div class="tile">
              <div class="tile-label">Total active</div>
              <div class="tile-value">{dur(view.active_secs)}</div>
              <div class="tile-sub">{dur(view.unscored_secs)} not scored</div>
            </div>
          </div>

          <section class="card">
            <h2>Active time per day</h2>
            <Daily view={view} />
            <Legend by={view.by_score} />
          </section>

          <div class="grid2">
            <section class="card">
              <h2>Productivity pulse per day</h2>
              <p class="muted small">50 is neutral. Not-scored time counts as neutral.</p>
              <Pulse view={view} />
            </section>
            <section class="card">
              <h2>When you are at the keyboard</h2>
              <p class="muted small">Average active time by weekday and hour. Stronger colour is more.</p>
              <Heatmap view={view} />
            </section>
          </div>

          <div class="grid2">
            <section class="card">
              <h2>Apps</h2>
              <table class="rows">
                {view.apps.slice(0, 15).map((a) => (
                  <tr>
                    <td class="name" title={a.app}>{appName(a.app)}</td>
                    <td class="bar"><StackBar by={a.by_score} max={maxApp} /></td>
                    <td class="num">{dur(a.secs)}</td>
                  </tr>
                ))}
              </table>
            </section>
            <section class="card">
              <h2>Categories</h2>
              <table class="rows">
                {view.categories.slice(0, 15).map((c) => (
                  <tr>
                    <td class="name">{c.category}</td>
                    <td class="bar"><StackBar by={c.by_score} max={maxCat} /></td>
                    <td class="num">{dur(c.secs)}</td>
                  </tr>
                ))}
              </table>
            </section>
          </div>
        </>
      )}
    </>
  );
}
