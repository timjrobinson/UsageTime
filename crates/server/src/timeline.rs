//! Turns raw per-device spans into one timeline and the statistics shown on
//! the dashboards and returned to agents.

use crate::db::{Activity, Device, Event, Loaded};
use chrono::{Datelike, Duration, LocalResult, NaiveDate, TimeZone};
use chrono_tz::Tz;
use serde::Serialize;
use std::collections::HashMap;

const HOUR: i64 = 3_600_000;
/// Index of the "not classified" bucket in `by_score`; 0..=4 are scores -2..=2.
pub const UNSCORED: usize = 5;

/// One stretch of the merged, cross-device timeline.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Seg {
    /// Start / end, unix ms.
    pub s: i64,
    pub e: i64,
    pub afk: bool,
    /// Activity id (key into `activities`); absent for AFK.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aid: Option<i64>,
    /// Index into `devices`.
    pub dev: usize,
}

/// Bake every device's spans into a single timeline.
///
/// When devices overlap, being active anywhere beats being AFK somewhere else,
/// and among several active devices the one whose window was focused most
/// recently wins — that is the one the person just turned to.
pub fn merge(events: &[Event]) -> Vec<Seg> {
    let mut bounds: Vec<i64> = events.iter().flat_map(|e| [e.start, e.end]).collect();
    bounds.sort_unstable();
    bounds.dedup();

    let mut out: Vec<Seg> = Vec::new();
    let mut live: Vec<&Event> = Vec::new();
    let mut next = 0;
    for w in bounds.windows(2) {
        let (a, b) = (w[0], w[1]);
        live.retain(|e| e.end > a);
        while next < events.len() && events[next].start <= a {
            if events[next].end > a {
                live.push(&events[next]);
            }
            next += 1;
        }
        let Some(best) = live.iter().max_by_key(|e| (!e.afk, e.start, e.dev)) else { continue };
        match out.last_mut() {
            Some(last) if last.e == a && last.afk == best.afk && last.aid == best.aid && last.dev == best.dev => last.e = b,
            _ => out.push(Seg { s: a, e: b, afk: best.afk, aid: best.aid, dev: best.dev }),
        }
    }
    out
}

/// One device's own spans, for its lane on the day timeline.
pub fn lane(events: &[Event], dev: usize) -> Vec<Seg> {
    let own: Vec<Event> = events.iter().filter(|e| e.dev == dev).cloned().collect();
    merge(&own)
}

fn bucket(score: Option<i64>) -> usize {
    match score {
        Some(s) => (s.clamp(-2, 2) + 2) as usize,
        None => UNSCORED,
    }
}

#[derive(Serialize, Default, Clone, Debug)]
pub struct Totals {
    /// Seconds at the keyboard.
    pub active_secs: i64,
    pub afk_secs: i64,
    /// Seconds scored +1 or +2.
    pub productive_secs: i64,
    /// Seconds scored 0.
    pub neutral_secs: i64,
    /// Seconds scored -1 or -2.
    pub distracting_secs: i64,
    pub unscored_secs: i64,
    /// Seconds per score: [-2, -1, 0, +1, +2, unscored].
    pub by_score: [i64; 6],
    /// 0–100: 100 = all active time very productive, 50 = neutral, 0 = all very
    /// distracting. Unscored time counts as neutral. `null` with no activity.
    pub pulse: Option<f64>,
}

impl Totals {
    fn from_ms(by_score_ms: [i64; 6], afk_ms: i64) -> Totals {
        let s = by_score_ms.map(|ms| (ms + 500) / 1000);
        let active_ms: i64 = by_score_ms.iter().sum();
        let weighted: f64 = [0.0, 0.25, 0.5, 0.75, 1.0, 0.5].iter().zip(by_score_ms).map(|(w, ms)| w * ms as f64).sum();
        Totals {
            active_secs: (active_ms + 500) / 1000,
            afk_secs: (afk_ms + 500) / 1000,
            productive_secs: s[3] + s[4],
            neutral_secs: s[2],
            distracting_secs: s[0] + s[1],
            unscored_secs: s[5],
            by_score: s,
            pulse: (active_ms > 0).then(|| (weighted / active_ms as f64 * 1000.0).round() / 10.0),
        }
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct AppStat {
    pub app: String,
    pub secs: i64,
    pub by_score: [i64; 6],
}

#[derive(Serialize, Clone, Debug)]
pub struct CategoryStat {
    pub category: String,
    pub secs: i64,
    pub by_score: [i64; 6],
}

#[derive(Serialize, Clone, Debug)]
pub struct ActivityStat {
    #[serde(flatten)]
    pub activity: Activity,
    pub secs: i64,
}

#[derive(Serialize, Clone, Debug)]
pub struct DayStat {
    pub date: String,
    /// Day bounds in unix ms (local midnight to local midnight).
    pub start: i64,
    pub end: i64,
    #[serde(flatten)]
    pub totals: Totals,
    /// First and last moment at the keyboard, unix ms.
    pub first_active: Option<i64>,
    pub last_active: Option<i64>,
    /// How many times the focused app changed.
    pub app_switches: i64,
    /// Per hour of the day: seconds per score bucket.
    pub hours: Vec<[i64; 6]>,
}

#[derive(Serialize)]
pub struct Lane {
    pub device: usize,
    pub segments: Vec<Seg>,
}

#[derive(Serialize)]
pub struct DayView {
    pub tz: String,
    pub now: i64,
    #[serde(flatten)]
    pub day: DayStat,
    pub devices: Vec<Device>,
    /// The single cross-device timeline.
    pub merged: Vec<Seg>,
    /// Each device on its own.
    pub lanes: Vec<Lane>,
    pub apps: Vec<AppStat>,
    pub categories: Vec<CategoryStat>,
    /// Every activity seen that day, most time first.
    pub activities: Vec<ActivityStat>,
}

#[derive(Serialize)]
pub struct RangeView {
    pub tz: String,
    pub from: String,
    pub to: String,
    #[serde(flatten)]
    pub totals: Totals,
    pub days: Vec<DayStat>,
    pub apps: Vec<AppStat>,
    pub categories: Vec<CategoryStat>,
    pub activities: Vec<ActivityStat>,
    /// Active seconds by weekday (0 = Monday) and hour of day.
    pub heatmap: Vec<Vec<i64>>,
    /// How many of each weekday the range contains, for averaging the heatmap.
    pub weekday_counts: [i64; 7],
}

/// Local midnight of `date` in `tz`, as unix ms.
pub fn day_start(tz: Tz, date: NaiveDate) -> i64 {
    let midnight = date.and_hms_opt(0, 0, 0).unwrap();
    match tz.from_local_datetime(&midnight) {
        LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => t.timestamp_millis(),
        // Midnight skipped by a DST jump: the day starts when the clock resumes.
        LocalResult::None => tz.from_utc_datetime(&midnight).timestamp_millis(),
    }
}

pub fn today(tz: Tz, now: i64) -> NaiveDate {
    tz.timestamp_millis_opt(now).single().map(|t| t.date_naive()).unwrap_or_default()
}

/// Accumulates statistics over merged segments.
struct Agg<'a> {
    acts: &'a HashMap<i64, Activity>,
    by_act: HashMap<i64, i64>,
    by_score: [i64; 6],
    afk: i64,
}

impl<'a> Agg<'a> {
    fn new(acts: &'a HashMap<i64, Activity>) -> Self {
        Agg { acts, by_act: HashMap::new(), by_score: [0; 6], afk: 0 }
    }

    fn score_of(&self, aid: Option<i64>) -> usize {
        bucket(aid.and_then(|id| self.acts.get(&id)).and_then(|a| a.score))
    }

    fn add(&mut self, seg: &Seg, ms: i64) {
        if seg.afk {
            self.afk += ms;
        } else {
            self.by_score[self.score_of(seg.aid)] += ms;
            if let Some(id) = seg.aid {
                *self.by_act.entry(id).or_default() += ms;
            }
        }
    }

    fn breakdowns(&self) -> (Vec<AppStat>, Vec<CategoryStat>, Vec<ActivityStat>) {
        let mut apps: HashMap<&str, [i64; 6]> = HashMap::new();
        let mut cats: HashMap<&str, [i64; 6]> = HashMap::new();
        let mut activities = Vec::with_capacity(self.by_act.len());
        for (id, &ms) in &self.by_act {
            let Some(a) = self.acts.get(id) else { continue };
            let b = bucket(a.score);
            apps.entry(a.app.as_str()).or_default()[b] += ms;
            cats.entry(a.category.as_deref().filter(|c| !c.is_empty()).unwrap_or("Uncategorized")).or_default()[b] += ms;
            activities.push(ActivityStat { activity: a.clone(), secs: (ms + 500) / 1000 });
        }
        let secs = |ms: [i64; 6]| ms.map(|v| (v + 500) / 1000);
        let mut apps: Vec<AppStat> = apps
            .into_iter()
            .map(|(app, ms)| AppStat { app: app.to_string(), secs: (ms.iter().sum::<i64>() + 500) / 1000, by_score: secs(ms) })
            .collect();
        let mut cats: Vec<CategoryStat> = cats
            .into_iter()
            .map(|(c, ms)| CategoryStat { category: c.to_string(), secs: (ms.iter().sum::<i64>() + 500) / 1000, by_score: secs(ms) })
            .collect();
        apps.sort_by(|a, b| b.secs.cmp(&a.secs).then_with(|| a.app.cmp(&b.app)));
        cats.sort_by(|a, b| b.secs.cmp(&a.secs).then_with(|| a.category.cmp(&b.category)));
        activities.sort_by(|a, b| b.secs.cmp(&a.secs).then_with(|| a.activity.id.cmp(&b.activity.id)));
        (apps, cats, activities)
    }
}

/// Statistics for one local day out of an already merged timeline.
fn day_stat(merged: &[Seg], acts: &HashMap<i64, Activity>, date: NaiveDate, start: i64, end: i64, agg: &mut Agg) -> DayStat {
    let mut by_score = [0i64; 6];
    let mut afk = 0;
    let mut hours = vec![[0i64; 6]; 24];
    let (mut first, mut last) = (None, None);
    let mut switches = 0;
    let mut prev_app: Option<&str> = None;
    // `merged` is sorted, so skip straight to the first segment touching the day.
    let from = merged.partition_point(|s| s.e <= start);
    for seg in merged[from..].iter().take_while(|s| s.s < end) {
        let (s, e) = (seg.s.max(start), seg.e.min(end));
        if e <= s {
            continue;
        }
        agg.add(seg, e - s);
        if seg.afk {
            afk += e - s;
            continue;
        }
        let b = agg.score_of(seg.aid);
        by_score[b] += e - s;
        first.get_or_insert(s);
        last = Some(e);
        let app = seg.aid.and_then(|id| acts.get(&id)).map(|a| a.app.as_str());
        if prev_app.is_some() && app != prev_app {
            switches += 1;
        }
        prev_app = app;
        // Spread the segment over the hours it covers.
        let mut t = s;
        while t < e {
            let h = ((t - start) / HOUR).clamp(0, 23);
            let hour_end = if h == 23 { end } else { start + (h + 1) * HOUR };
            let piece = e.min(hour_end.max(t + 1)) - t;
            hours[h as usize][b] += piece;
            t += piece;
        }
    }
    DayStat {
        date: date.to_string(),
        start,
        end,
        totals: Totals::from_ms(by_score, afk),
        first_active: first,
        last_active: last,
        app_switches: switches,
        hours: hours.into_iter().map(|h| h.map(|ms| (ms + 500) / 1000)).collect(),
    }
}

pub fn day_view(loaded: Loaded, tz: Tz, date: NaiveDate, now: i64) -> DayView {
    let (start, end) = (day_start(tz, date), day_start(tz, date + Duration::days(1)));
    let merged = merge(&loaded.events);
    let mut agg = Agg::new(&loaded.acts);
    let day = day_stat(&merged, &loaded.acts, date, start, end, &mut agg);
    let (apps, categories, activities) = agg.breakdowns();
    let lanes = (0..loaded.devices.len())
        .map(|device| Lane { device, segments: lane(&loaded.events, device) })
        .filter(|l| !l.segments.is_empty())
        .collect();
    DayView { tz: tz.name().to_string(), now, day, devices: loaded.devices, merged, lanes, apps, categories, activities }
}

pub fn range_view(loaded: Loaded, tz: Tz, from: NaiveDate, to: NaiveDate) -> RangeView {
    let merged = merge(&loaded.events);
    let mut agg = Agg::new(&loaded.acts);
    let mut days = Vec::new();
    let mut heatmap = vec![vec![0i64; 24]; 7];
    let mut weekday_counts = [0i64; 7];
    let mut date = from;
    while date <= to {
        let (start, end) = (day_start(tz, date), day_start(tz, date + Duration::days(1)));
        let stat = day_stat(&merged, &loaded.acts, date, start, end, &mut agg);
        let wd = date.weekday().num_days_from_monday() as usize;
        weekday_counts[wd] += 1;
        for (h, buckets) in stat.hours.iter().enumerate() {
            heatmap[wd][h] += buckets.iter().sum::<i64>();
        }
        days.push(stat);
        date += Duration::days(1);
    }
    let (apps, categories, mut activities) = agg.breakdowns();
    activities.truncate(200);
    RangeView {
        tz: tz.name().to_string(),
        from: from.to_string(),
        to: to.to_string(),
        totals: Totals::from_ms(agg.by_score, agg.afk),
        days,
        apps,
        categories,
        activities,
        heatmap,
        weekday_counts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(dev: usize, start: i64, end: i64, aid: Option<i64>) -> Event {
        Event { dev, start, end, afk: aid.is_none(), aid }
    }

    fn brief(segs: &[Seg]) -> Vec<(i64, i64, Option<i64>, usize)> {
        segs.iter().map(|s| (s.s, s.e, s.aid, s.dev)).collect()
    }

    #[test]
    fn active_device_beats_afk_device() {
        // Laptop goes AFK while the desktop is in use.
        let events = vec![ev(0, 0, 100, Some(1)), ev(1, 50, 200, None), ev(0, 100, 150, Some(2))];
        let m = merge(&events);
        assert_eq!(brief(&m), vec![(0, 100, Some(1), 0), (100, 150, Some(2), 0), (150, 200, None, 1)]);
    }

    #[test]
    fn most_recently_focused_device_wins_overlap() {
        // Desktop still "active" on app 1 while the phone opens app 2 at t=60.
        let events = vec![ev(0, 0, 100, Some(1)), ev(1, 60, 90, Some(2))];
        let m = merge(&events);
        assert_eq!(brief(&m), vec![(0, 60, Some(1), 0), (60, 90, Some(2), 1), (90, 100, Some(1), 0)]);
    }

    #[test]
    fn gaps_stay_gaps_and_neighbours_coalesce() {
        let events = vec![ev(0, 0, 10, Some(1)), ev(0, 10, 20, Some(1)), ev(0, 50, 60, Some(1))];
        let m = merge(&events);
        assert_eq!(brief(&m), vec![(0, 20, Some(1), 0), (50, 60, Some(1), 0)]);
    }

    #[test]
    fn day_totals_and_pulse() {
        let tz: Tz = "UTC".parse().unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
        let start = day_start(tz, date);
        let acts: HashMap<i64, Activity> = [(1, Some(2)), (2, Some(-2)), (3, None)]
            .into_iter()
            .map(|(id, score)| (id, Activity { id, app: format!("app{id}"), title: String::new(), score, category: None, source: None, rule_id: None }))
            .collect();
        let events = vec![
            ev(0, start + 9 * HOUR, start + 10 * HOUR + HOUR / 2, Some(1)), // 1.5h very productive
            ev(0, start + 10 * HOUR + HOUR / 2, start + 11 * HOUR, Some(2)), // 0.5h very distracting
            ev(0, start + 11 * HOUR, start + 12 * HOUR, None),              // 1h afk
        ];
        let view = day_view(Loaded { devices: vec![Device { id: "d".into(), name: "d".into(), platform: String::new(), last_seen: 0 }], events, acts }, tz, date, 0);
        assert_eq!(view.day.totals.active_secs, 7200);
        assert_eq!(view.day.totals.afk_secs, 3600);
        assert_eq!(view.day.totals.productive_secs, 5400);
        assert_eq!(view.day.totals.distracting_secs, 1800);
        assert_eq!(view.day.totals.pulse, Some(75.0));
        assert_eq!(view.day.hours[9][4], 3600);
        assert_eq!(view.day.hours[10][4], 1800);
        assert_eq!(view.day.hours[10][0], 1800);
        assert_eq!(view.day.app_switches, 1);
        assert_eq!(view.apps[0].app, "app1");
    }
}
