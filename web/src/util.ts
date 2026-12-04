import { TZ } from "./api";

export const SCORES = [-2, -1, 0, 1, 2] as const;

export const SCORE_NAMES: Record<string, string> = {
  "-2": "Very distracting",
  "-1": "Distracting",
  "0": "Neutral",
  "1": "Productive",
  "2": "Very productive",
  null: "Not scored",
};

/** CSS colour for a score (null = not scored yet). */
export function scoreColor(score: number | null | undefined): string {
  if (score == null) return "var(--s-none)";
  return `var(--s${score < 0 ? "n" : "p"}${Math.abs(score)})`;
}

/** Colour for index 0..5 of a `by_score` array. */
export const bucketColor = (i: number) => scoreColor(i === 5 ? null : i - 2);
export const bucketName = (i: number) => SCORE_NAMES[i === 5 ? "null" : String(i - 2)];

export function scoreText(score: number | null | undefined): string {
  if (score == null) return "?";
  return score > 0 ? `+${score}` : score < 0 ? `−${-score}` : "0";
}

/** "1h 05m", "12m", "40s". */
export function dur(secs: number): string {
  secs = Math.round(secs);
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  if (h > 0) return `${h}h ${String(m).padStart(2, "0")}m`;
  if (m > 0) return `${m}m`;
  return `${secs}s`;
}

const clockFmt = new Map<string, Intl.DateTimeFormat>();
/** Wall-clock time of a unix-ms timestamp in the given zone. */
export function clock(ms: number, tz = TZ, seconds = false): string {
  const key = `${tz}|${seconds}`;
  let f = clockFmt.get(key);
  if (!f) {
    f = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit", second: seconds ? "2-digit" : undefined, hour12: false, timeZone: tz });
    clockFmt.set(key, f);
  }
  return f.format(ms);
}

/** Today's date (YYYY-MM-DD) in the viewer's zone. */
export function today(): string {
  return new Intl.DateTimeFormat("en-CA", { timeZone: TZ, year: "numeric", month: "2-digit", day: "2-digit" }).format(new Date());
}

export function addDays(date: string, n: number): string {
  const d = new Date(`${date}T00:00:00Z`);
  d.setUTCDate(d.getUTCDate() + n);
  return d.toISOString().slice(0, 10);
}

export function niceDate(date: string, opts: Intl.DateTimeFormatOptions = { weekday: "long", day: "numeric", month: "long" }): string {
  return new Intl.DateTimeFormat(undefined, { ...opts, timeZone: "UTC" }).format(new Date(`${date}T00:00:00Z`));
}

const BROWSERS = /firefox|chrome|chromium|brave|zen|edge|safari|vivaldi|opera|librewolf|floorp|browser/i;
export const isBrowser = (app: string) => BROWSERS.test(app);

/**
 * Parts of a window title worth matching on. Titles are usually
 * "document - site - application", so the pieces between separators are the
 * natural things to build a rule from.
 */
export function titleParts(title: string, app: string): string[] {
  const parts = title
    .split(/\s+[-–—|·•:]\s+|\s[-–—|]\s/)
    .map((p) => p.trim())
    .filter((p) => p.length > 1);
  const appWords = app.toLowerCase().split(/[^a-z0-9]+/).filter((w) => w.length > 2);
  // The trailing part is typically the application's own name: not useful.
  const useful = parts.filter((p, i) => !(i === parts.length - 1 && parts.length > 1 && appWords.some((w) => p.toLowerCase().includes(w))));
  return [...new Set(useful)].slice(0, 6);
}

/** Best guess at the "site / project" part of a title to match similar windows. */
export function suggestMatch(title: string, app: string): string {
  const parts = titleParts(title, app);
  if (parts.length === 0) return title;
  return parts.length > 1 ? parts[parts.length - 1] : parts[0];
}

/** Friendlier app label: "com.microsoft.VSCode" → "VSCode", "com.instagram.android" → "instagram". */
export function appName(app: string): string {
  if (/^(com|org|net|io|dev|app|me|co)(\.[A-Za-z0-9_-]+)+$/.test(app)) {
    const parts = app.split(".").slice(1);
    const generic = /^(android|app|desktop|client|mobile|main|messenger|katana)$/i;
    const useful = parts.filter((p) => !generic.test(p));
    return useful[useful.length - 1] ?? parts[parts.length - 1];
  }
  return app || "unknown";
}
