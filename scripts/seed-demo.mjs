#!/usr/bin/env node
// Fill a UsageTime server with believable demo data (three devices, 30 days)
// so the dashboards can be explored or developed without real tracking.
//
//   usagetime-server --db /tmp/demo.db --bind 127.0.0.1:7879 &
//   node scripts/seed-demo.mjs http://127.0.0.1:7879
//
// Do not point this at the server holding your real data.

const base = (process.argv[2] ?? "http://127.0.0.1:7879").replace(/\/$/, "");
const days = Number(process.argv[3] ?? 30);

let seed = 42;
const rnd = () => ((seed = (seed * 1664525 + 1013904223) >>> 0) / 2 ** 32);
const pick = (xs) => xs[Math.floor(rnd() * xs.length)];
const between = (a, b) => a + rnd() * (b - a);
const MIN = 60_000;

const work = [
  ["code", ["tracker.rs - usagetime - Visual Studio Code", "timeline.rs - usagetime - Visual Studio Code", "Day.tsx - usagetime - Visual Studio Code", "README.md - usagetime - Visual Studio Code"]],
  ["com.mitchellh.ghostty", ["cargo test", "nvim src/main.rs", "git log", "~/Projects/usagetime"]],
  ["google-chrome", ["Playtest session #41 - YouTube - Google Chrome", "We Playtest Games - Dashboard - Google Chrome", "Creator Studio - YouTube - Google Chrome", "Playtest feedback tracker - Google Sheets - Google Chrome"]],
  ["firefox", ["axum::Router - Rust — Mozilla Firefox", "wayland-protocols - crates.io — Mozilla Firefox", "Pull requests · usagetime — Mozilla Firefox", "MDN: ResizeObserver — Mozilla Firefox"]],
  ["blender", ["level_02.blend - Blender 4.5", "character_rig.blend - Blender 4.5"]],
];
const comms = [
  ["Slack", ["#dev - We Playtest Games - Slack", "#general - We Playtest Games - Slack"]],
  ["thunderbird", ["Inbox - Mozilla Thunderbird", "Re: Build 0.9 feedback - Mozilla Thunderbird"]],
];
const fun = [
  ["firefox", ["10 Hours of Speedruns - YouTube — Mozilla Firefox", "Lofi mix - YouTube — Mozilla Firefox", "Hacker News — Mozilla Firefox", "r/rust - Reddit — Mozilla Firefox", "Home / X — Mozilla Firefox"]],
  ["steam", ["Steam", "Balatro"]],
  ["discord", ["#off-topic | Friends - Discord"]],
];
const misc = [
  ["org.gnome.Nautilus", ["Downloads", "Projects"]],
  ["org.pulseaudio.pavucontrol", ["Volume Control"]],
];
const phone = [
  ["com.instagram.android", ["Instagram"], 0.35],
  ["org.telegram.messenger", ["Telegram"], 0.25],
  ["com.google.android.youtube", ["YouTube"], 0.2],
  ["com.duolingo", ["Duolingo"], 0.2],
];

/** Fill [from, to) on one device with spans drawn from weighted pools. */
function session(events, from, to, pools) {
  let t = from;
  while (t < to) {
    let r = rnd();
    const pool = pools.find(([w]) => (r -= w) < 0)?.[1] ?? pools[0][1];
    const [app, titles] = pick(pool);
    const end = Math.min(to, t + between(0.4, 14) * MIN);
    events.push({ start: Math.round(t), end: Math.round(end), kind: "active", app, title: pick(titles) });
    t = end;
    if (rnd() < 0.07 && t < to) {
      const afk = Math.min(to, t + between(4, 22) * MIN);
      events.push({ start: Math.round(t), end: Math.round(afk), kind: "afk", app: "", title: "" });
      t = afk;
    }
  }
}

const post = async (path, body) => {
  const res = await fetch(base + path, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
  if (!res.ok) throw new Error(`${path}: ${res.status} ${await res.text()}`);
  return res.json();
};

const desktop = [];
const laptop = [];
const mobile = [];
const now = Date.now();
const midnight = new Date();
midnight.setHours(0, 0, 0, 0);

for (let d = days - 1; d >= 0; d--) {
  const day = midnight.getTime() - d * 86_400_000;
  const weekend = [0, 6].includes(new Date(day).getDay());
  const at = (h) => Math.min(day + h * 3_600_000, now);
  if (at(8) >= now) continue;
  const focus = between(0.5, 0.8); // how good a day this is
  const W = [[focus, work], [0.12, comms], [0.93 - focus - 0.12, fun], [0.07, misc]];
  const F = [[0.15, work], [0.1, comms], [0.65, fun], [0.1, misc]];
  if (!weekend) {
    session(desktop, at(between(8.6, 9.6)), at(between(12.2, 12.9)), W);
    events_afk(desktop, at(12.9), at(13.5));
    session(desktop, at(between(13.5, 14)), at(between(17.3, 18.4)), W);
    session(laptop, at(between(20, 20.8)), at(between(21.5, 22.6)), F);
  } else if (rnd() < 0.7) {
    session(laptop, at(between(10, 11.5)), at(between(12.5, 14)), F);
    if (rnd() < 0.5) session(desktop, at(between(15, 16)), at(between(17, 18.5)), W);
  }
  // Phone: short bursts through the day, some overlapping computer time.
  for (let i = 0; i < 9; i++) {
    const s = at(between(7.5, 23));
    if (s >= now) continue;
    let r = rnd();
    const [app, titles] = phone.find((p) => (r -= p[2]) < 0) ?? phone[0];
    mobile.push({ start: Math.round(s), end: Math.round(Math.min(now, s + between(1, 12) * MIN)), kind: "active", app, title: titles[0] });
  }
}

function events_afk(events, from, to) {
  if (to > from) events.push({ start: Math.round(from), end: Math.round(to), kind: "afk", app: "", title: "" });
}

// Each device must send non-overlapping spans with unique starts.
const tidy = (events) => {
  events.sort((a, b) => a.start - b.start);
  const out = [];
  for (const e of events) {
    const last = out[out.length - 1];
    if (last && e.start < last.end) e.start = last.end;
    if (e.end - e.start > 1000) out.push(e);
  }
  return out;
};

for (const [device, events] of [
  [{ id: "demo-desktop", name: "desktop", platform: "linux" }, desktop],
  [{ id: "demo-laptop", name: "laptop", platform: "linux" }, laptop],
  [{ id: "demo-phone", name: "phone", platform: "android" }, mobile],
]) {
  const clean = tidy(events);
  for (let i = 0; i < clean.length; i += 2000) await post("/api/v1/ingest", { device, events: clean.slice(i, i + 2000) });
  console.log(`${device.name}: ${clean.length} spans`);
}

// A starter rule set, including "YouTube is work in Chrome, a distraction in Firefox".
for (const rule of [
  { app: "code", score: 2, category: "Development" },
  { app: "com.mitchellh.ghostty", score: 2, category: "Development" },
  { app: "blender", score: 2, category: "Game art" },
  { app: "google-chrome", score: 1, category: "Playtesting" },
  { app: "google-chrome", title: "YouTube", score: 2, category: "Playtesting" },
  { app: "firefox", score: 1, category: "Research" },
  { app: "firefox", title: "YouTube", score: -2, category: "Entertainment" },
  { app: "firefox", title: "Reddit", score: -2, category: "Social" },
  { app: "firefox", title: "Hacker News", score: -1, category: "News" },
  { app: "Slack", score: 1, category: "Communication" },
  { app: "thunderbird", score: 1, category: "Communication" },
  { app: "steam", score: -2, category: "Games" },
  { app: "com.instagram.android", score: -2, category: "Social" },
  { app: "com.duolingo", score: 1, category: "Learning" },
  { app: "org.gnome.Nautilus", score: 0, category: "Utilities" },
]) {
  await post("/api/v1/rules", rule);
}
console.log(`done — open ${base}`);
