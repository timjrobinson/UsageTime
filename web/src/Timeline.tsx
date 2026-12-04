import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import type { Activity, DayView, Seg } from "./api";
import { useTip } from "./components";
import { SCORE_NAMES, appName, clock, dur, scoreColor, scoreText } from "./util";

const MIN = 60_000;
const PAD = { left: 96, right: 12 };
const MAIN_H = 54;
const LANE_H = 18;
const GAP = 10;

interface Row {
  label: string;
  segs: Seg[];
  y: number;
  h: number;
}

/** Index of the segment containing `t`, or -1. Segments are sorted and disjoint. */
function find(segs: Seg[], t: number): number {
  let lo = 0;
  let hi = segs.length - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (segs[mid].e <= t) lo = mid + 1;
    else if (segs[mid].s > t) hi = mid - 1;
    else return mid;
  }
  return -1;
}

/**
 * The day at a glance: one combined lane coloured from red (distracting) to
 * green (productive), hatched where away, plus a thin lane per device.
 * Drag to zoom, double-click to reset, click a block to score it.
 */
export function Timeline(props: { view: DayView; onPick: (a: Activity) => void }) {
  const { view } = props;
  const wrap = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(900);
  // A fixed window, or "recent": the last hour, which keeps up with the clock.
  const [zoom, setZoom] = useState<[number, number] | "recent" | null>(null);
  const [drag, setDragState] = useState<{ x0: number; x1: number } | null>(null);
  // Mirrored in a ref so a quick press-and-release is seen before the next render.
  const dragRef = useRef<{ x0: number; x1: number } | null>(null);
  const setDrag = (d: { x0: number; x1: number } | null) => {
    dragRef.current = d;
    setDragState(d);
  };
  const [hover, setHover] = useState<{ row: number; seg: Seg } | null>(null);
  const tip = useTip();

  useEffect(() => {
    const el = wrap.current!;
    const ro = new ResizeObserver(() => setWidth(el.clientWidth));
    ro.observe(el);
    setWidth(el.clientWidth);
    return () => ro.disconnect();
  }, []);
  // A different day starts un-zoomed.
  useEffect(() => setZoom(null), [view.date]);

  const acts = useMemo(() => new Map(view.activities.map((a) => [a.id, a])), [view.activities]);

  /** Default window: the part of the day with anything in it, padded. */
  const fit = useMemo<[number, number]>(() => {
    if (view.merged.length === 0) return [view.start, view.end];
    const a = Math.max(view.start, view.merged[0].s - 20 * MIN);
    const b = Math.min(view.end, view.merged[view.merged.length - 1].e + 20 * MIN);
    const short = 3 * 60 * MIN - (b - a);
    return short > 0 ? [Math.max(view.start, a - short / 2), Math.min(view.end, b + short / 2)] : [a, b];
  }, [view.start, view.end, view.merged]);
  const isNow = view.now >= view.start && view.now < view.end;
  const recent: [number, number] = [Math.max(view.start, view.now - 60 * MIN), Math.min(view.end, view.now + 2 * MIN)];
  const [t0, t1] = zoom === "recent" ? (isNow ? recent : fit) : (zoom ?? fit);

  const rows: Row[] = [];
  let y = 18;
  rows.push({ label: view.lanes.length > 1 ? "All devices" : (view.devices[view.lanes[0]?.device]?.name ?? "Activity"), segs: view.merged, y, h: MAIN_H });
  y += MAIN_H + GAP;
  if (view.lanes.length > 1) {
    for (const lane of view.lanes) {
      rows.push({ label: view.devices[lane.device]?.name ?? "device", segs: lane.segments, y, h: LANE_H });
      y += LANE_H + 6;
    }
    y += GAP - 6;
  }
  const axisY = y;
  const height = axisY + 22;

  const plotW = Math.max(100, width - PAD.left - PAD.right);
  const x = (t: number) => PAD.left + ((t - t0) / (t1 - t0)) * plotW;
  const timeAt = (px: number) => t0 + ((px - PAD.left) / plotW) * (t1 - t0);

  const span = t1 - t0;
  const step = span <= 45 * MIN ? 5 * MIN : span <= 2 * 60 * MIN ? 15 * MIN : span <= 5 * 60 * MIN ? 30 * MIN : span <= 13 * 60 * MIN ? 60 * MIN : 120 * MIN;
  const ticks: number[] = [];
  for (let t = view.start + Math.ceil((t0 - view.start) / step) * step; t <= t1; t += step) ticks.push(t);

  const locate = (e: MouseEvent) => {
    const box = wrap.current!.getBoundingClientRect();
    const px = e.clientX - box.left;
    const py = e.clientY - box.top;
    const row = rows.findIndex((r) => py >= r.y - 2 && py <= r.y + r.h + 2);
    if (row < 0 || px < PAD.left) return { px, hit: null };
    const i = find(rows[row].segs, timeAt(px));
    return { px, hit: i < 0 ? null : { row, seg: rows[row].segs[i] } };
  };

  const onMove = (e: MouseEvent) => {
    const { px, hit } = locate(e);
    if (dragRef.current) {
      setDrag({ ...dragRef.current, x1: px });
      tip.hide();
      return;
    }
    setHover(hit);
    if (!hit) return tip.hide();
    const { seg } = hit;
    const a = seg.aid != null ? acts.get(seg.aid) : undefined;
    const device = view.devices[seg.dev]?.name;
    tip.show(
      e,
      <>
        <div class="tip-time">
          {clock(seg.s, view.tz)} – {clock(seg.e, view.tz)} · {dur((seg.e - seg.s) / 1000)}
        </div>
        {seg.afk ? (
          <b>Away from keyboard</b>
        ) : (
          <>
            <b>{a ? appName(a.app) : "Unknown"}</b>
            {a?.title && <div class="tip-title">{a.title}</div>}
            <div class="tip-score">
              <i style={{ background: scoreColor(a?.score) }} />
              {a?.score != null ? `${scoreText(a.score)} ${SCORE_NAMES[String(a.score)]}` : "Not scored — click to score"}
              {a?.source === "ai" && " (AI)"}
              {a?.category && ` · ${a.category}`}
            </div>
          </>
        )}
        {view.lanes.length > 1 && device && <div class="tip-dev">on {device}</div>}
      </>,
    );
  };

  const onUp = (e: MouseEvent) => {
    const d = dragRef.current;
    if (!d) return;
    const { hit } = locate(e);
    const [a, b] = [Math.min(d.x0, d.x1), Math.max(d.x0, d.x1)];
    setDrag(null);
    if (b - a > 6) {
      const from = Math.max(view.start, timeAt(a));
      const to = Math.min(view.end, timeAt(b));
      if (to - from >= MIN) setZoom([from, to]);
    } else if (hit && !hit.seg.afk && hit.seg.aid != null) {
      const act = acts.get(hit.seg.aid);
      if (act) props.onPick(act);
    }
  };

  const nowX = view.now > t0 && view.now < t1 && view.now < view.end ? x(view.now) : null;

  return (
    <div class="timeline">
      <div class="timeline-tools">
        <span class="muted small">Drag to zoom · click a block to score it</span>
        <span class="spacer" />
        <button type="button" class={`seg ${zoom == null ? "on" : ""}`} onClick={() => setZoom(null)}>
          Fit
        </button>
        {isNow && (
          <button type="button" class={`seg ${zoom === "recent" ? "on" : ""}`} onClick={() => setZoom("recent")}>
            Last hour
          </button>
        )}
        <button type="button" class={`seg ${zoom && zoom !== "recent" && zoom[0] === view.start && zoom[1] === view.end ? "on" : ""}`} onClick={() => setZoom([view.start, view.end])}>
          Full day
        </button>
      </div>
      <div
        ref={wrap}
        class="timeline-plot"
        onMouseMove={onMove}
        onMouseLeave={() => {
          tip.hide();
          setHover(null);
          setDrag(null);
        }}
        onMouseDown={(e) => {
          if (e.button !== 0) return;
          const { px } = locate(e);
          if (px >= PAD.left) setDrag({ x0: px, x1: px });
          e.preventDefault();
        }}
        onMouseUp={onUp}
        onDblClick={() => setZoom(null)}
      >
        <svg width={width} height={height} role="img" aria-label={`Timeline of activity on ${view.date}`}>
          <defs>
            <pattern id="afk" width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
              <rect width="6" height="6" fill="var(--afk-bg)" />
              <line x1="0" y1="0" x2="0" y2="6" stroke="var(--afk-line)" stroke-width="2.5" />
            </pattern>
            <clipPath id="plot">
              <rect x={PAD.left} y="0" width={plotW} height={height} />
            </clipPath>
          </defs>
          {ticks.map((t) => (
            <g>
              <line x1={x(t)} x2={x(t)} y1={10} y2={axisY} class="grid" />
              <text x={x(t)} y={axisY + 15} class="tick" text-anchor="middle">
                {clock(t, view.tz)}
              </text>
            </g>
          ))}
          {rows.map((r, ri) => (
            <g>
              <text x={PAD.left - 10} y={r.y + r.h / 2 + 4} class={`lane-label ${ri === 0 ? "main" : ""}`} text-anchor="end">
                {r.label.length > 13 ? `${r.label.slice(0, 12)}…` : r.label}
              </text>
              <rect x={PAD.left} y={r.y} width={plotW} height={r.h} rx="4" class="track" />
              <g clip-path="url(#plot)">
                {r.segs.map((s) => {
                  if (s.e <= t0 || s.s >= t1) return null;
                  const x0 = x(Math.max(s.s, t0));
                  const w = Math.max(0.6, x(Math.min(s.e, t1)) - x0);
                  const a = s.aid != null ? acts.get(s.aid) : undefined;
                  return <rect x={x0} y={r.y} width={w} height={r.h} fill={s.afk ? "url(#afk)" : scoreColor(a?.score)} />;
                })}
                {hover && hover.row === ri && (
                  <rect
                    x={x(Math.max(hover.seg.s, t0))}
                    y={r.y - 1.5}
                    width={Math.max(2, x(Math.min(hover.seg.e, t1)) - x(Math.max(hover.seg.s, t0)))}
                    height={r.h + 3}
                    class="hover-ring"
                  />
                )}
              </g>
            </g>
          ))}
          {nowX != null && (
            <g>
              <line x1={nowX} x2={nowX} y1={8} y2={axisY} class="now" />
              <text x={nowX} y={8} class="now-label" text-anchor="middle">
                now
              </text>
            </g>
          )}
          {drag && Math.abs(drag.x1 - drag.x0) > 3 && <rect x={Math.min(drag.x0, drag.x1)} y={10} width={Math.abs(drag.x1 - drag.x0)} height={axisY - 10} class="brush" />}
        </svg>
      </div>
      {tip.node}
    </div>
  );
}
