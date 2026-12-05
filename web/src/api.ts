// Typed client for the UsageTime server API.

export interface Device {
  id: string;
  name: string;
  platform: string;
  last_seen: number;
}

export interface Activity {
  id: number;
  app: string;
  title: string;
  score: number | null;
  category: string | null;
  source: "rule" | "ai" | null;
  rule_id: number | null;
  secs: number;
}

export interface Seg {
  s: number;
  e: number;
  afk: boolean;
  aid?: number;
  dev: number;
}

/** Seconds per score: [-2, -1, 0, +1, +2, unscored]. */
export type ByScore = [number, number, number, number, number, number];

export interface Totals {
  active_secs: number;
  afk_secs: number;
  productive_secs: number;
  neutral_secs: number;
  distracting_secs: number;
  unscored_secs: number;
  by_score: ByScore;
  pulse: number | null;
}

export interface DayStat extends Totals {
  date: string;
  start: number;
  end: number;
  first_active: number | null;
  last_active: number | null;
  app_switches: number;
  hours: ByScore[];
}

export interface AppStat {
  app: string;
  secs: number;
  by_score: ByScore;
}

export interface CategoryStat {
  category: string;
  secs: number;
  by_score: ByScore;
}

export interface DayView extends DayStat {
  tz: string;
  now: number;
  devices: Device[];
  merged: Seg[];
  lanes: { device: number; segments: Seg[] }[];
  apps: AppStat[];
  categories: CategoryStat[];
  activities: Activity[];
}

export interface RangeView extends Totals {
  tz: string;
  from: string;
  to: string;
  days: DayStat[];
  apps: AppStat[];
  categories: CategoryStat[];
  activities: Activity[];
  heatmap: number[][];
  weekday_counts: number[];
}

export interface Rule {
  id: number;
  app: string | null;
  title: string | null;
  mode: "contains" | "exact";
  score: number;
  category: string | null;
  created_at: number;
  matches: number;
}

export interface Settings {
  timezone: string;
  server_timezone: string;
  ai: {
    enabled: boolean;
    provider: "anthropic" | "openai";
    base_url: string;
    model: string;
    api_key_set: boolean;
    about_me: string;
    /** Fields fixed by environment variables on the server; saving cannot change them. */
    from_env: ("enabled" | "provider" | "base_url" | "model" | "api_key")[];
  };
}

export class Unauthorized extends Error {}

const TOKEN_KEY = "usagetime-token";
export const getToken = () => localStorage.getItem(TOKEN_KEY) ?? "";
export const setToken = (t: string) => localStorage.setItem(TOKEN_KEY, t);

// A client's "Stats" menu item opens the dashboard at `/#token=<token>`: keep
// the token and take it out of the address bar and the history.
const handed = /^#token=(.*)$/.exec(location.hash);
if (handed) {
  try {
    setToken(decodeURIComponent(handed[1]));
  } catch {
    // Not valid percent-encoding: the token gate will ask for it instead.
  }
  history.replaceState(null, "", location.pathname + location.search);
}

/** The viewer's time zone: days are cut at their local midnight. */
export const TZ = Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";

async function call<T>(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<T> {
  const headers: Record<string, string> = {};
  const token = getToken();
  if (token) headers["Authorization"] = `Bearer ${token}`;
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const res = await fetch(`/api/v1${path}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body), signal });
  if (res.status === 401) throw new Unauthorized("token required");
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error ?? `Request failed (${res.status})`);
  return data as T;
}

const tz = `tz=${encodeURIComponent(TZ)}`;

export const api = {
  /** Resolves when the server's data is no longer at version `since` (or after ~25 s unchanged). */
  changes: (since: number | undefined, signal: AbortSignal) => call<{ version: number }>("GET", `/changes${since == null ? "" : `?since=${since}`}`, undefined, signal).then((r) => r.version),
  day: (date: string) => call<DayView>("GET", `/day?date=${date}&${tz}`),
  range: (from: string, to: string) => call<RangeView>("GET", `/range?from=${from}&to=${to}&${tz}`),
  rules: () => call<{ rules: Rule[] }>("GET", "/rules").then((r) => r.rules),
  saveRule: (rule: Partial<Rule>) => call<{ id: number }>("POST", "/rules", rule),
  updateRule: (id: number, rule: Partial<Rule>) => call<{ id: number }>("PUT", `/rules/${id}`, rule),
  deleteRule: (id: number) => call<unknown>("DELETE", `/rules/${id}`),
  categories: () => call<{ categories: string[] }>("GET", "/categories").then((r) => r.categories),
  unscored: () => call<{ activities: Activity[] }>("GET", "/activities?unscored=1&limit=300").then((r) => r.activities),
  devices: () => call<{ devices: Device[] }>("GET", "/devices").then((r) => r.devices),
  renameDevice: (id: string, name: string) => call<unknown>("PUT", `/devices/${encodeURIComponent(id)}`, { name }),
  deleteDevice: (id: string) => call<unknown>("DELETE", `/devices/${encodeURIComponent(id)}`),
  settings: () => call<Settings>("GET", "/settings"),
  saveSettings: (patch: unknown) => call<Settings>("PUT", "/settings", patch),
  aiRun: () => call<{ classified: number }>("POST", "/ai/run"),
};
