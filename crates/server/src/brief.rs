//! Plain-language reports for agents (and humans who like Markdown).

use crate::timeline::{DayView, RangeView, Totals};
use chrono::TimeZone;
use chrono_tz::Tz;
use std::collections::HashMap;
use std::fmt::Write;

pub fn dur(secs: i64) -> String {
    let (h, m) = (secs / 3600, (secs % 3600) / 60);
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{secs}s")
    }
}

fn score_label(score: Option<i64>) -> &'static str {
    match score {
        Some(2) => "+2 very productive",
        Some(1) => "+1 productive",
        Some(0) => "0 neutral",
        Some(-1) => "-1 distracting",
        Some(-2) => "-2 very distracting",
        _ => "unscored",
    }
}

fn short_score(score: Option<i64>) -> String {
    match score {
        Some(s) if s > 0 => format!("+{s}"),
        Some(s) => s.to_string(),
        None => "?".into(),
    }
}

fn clock(tz: Tz, ms: i64) -> String {
    tz.timestamp_millis_opt(ms).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default()
}

fn totals(out: &mut String, t: &Totals) {
    let pulse = t.pulse.map_or("n/a".to_string(), |p| format!("{p:.0}/100"));
    let _ = writeln!(out, "- Active time: **{}** (away from keyboard: {})", dur(t.active_secs), dur(t.afk_secs));
    let _ = writeln!(out, "- Productivity pulse: **{pulse}** (100 = all very productive, 50 = neutral, 0 = all very distracting)");
    let _ = writeln!(
        out,
        "- Productive {} · neutral {} · distracting {} · unscored {}",
        dur(t.productive_secs),
        dur(t.neutral_secs),
        dur(t.distracting_secs),
        dur(t.unscored_secs)
    );
    let s = t.by_score;
    let _ = writeln!(
        out,
        "- By score: -2: {} · -1: {} · 0: {} · +1: {} · +2: {}",
        dur(s[0]),
        dur(s[1]),
        dur(s[2]),
        dur(s[3]),
        dur(s[4])
    );
}

struct Block {
    start: i64,
    end: i64,
    /// `None` = away from keyboard.
    app: Option<String>,
    titles: HashMap<i64, i64>,
}

/// Collapse the fine-grained timeline into readable sessions: consecutive time
/// in one app is a block, and visits elsewhere shorter than a minute are
/// treated as part of the surrounding block.
fn blocks(view: &DayView) -> Vec<Block> {
    let acts: HashMap<i64, &crate::db::Activity> = view.activities.iter().map(|a| (a.activity.id, &a.activity)).collect();
    let mut runs: Vec<Block> = Vec::new();
    for seg in &view.merged {
        let (s, e) = (seg.s.max(view.day.start), seg.e.min(view.day.end));
        if e <= s {
            continue;
        }
        let app = if seg.afk { None } else { Some(seg.aid.and_then(|id| acts.get(&id)).map_or("unknown", |a| a.app.as_str()).to_string()) };
        match runs.last_mut() {
            Some(last) if last.app == app && s - last.end < 60_000 => last.end = e,
            _ => runs.push(Block { start: s, end: e, app, titles: HashMap::new() }),
        }
        if let (Some(id), Some(last)) = (seg.aid, runs.last_mut()) {
            *last.titles.entry(id).or_default() += e - s;
        }
    }
    let mut out: Vec<Block> = Vec::new();
    for run in runs {
        let short = run.end - run.start < 60_000;
        match out.last_mut() {
            Some(last) if run.start - last.end < 60_000 && (last.app == run.app || short) => {
                last.end = run.end;
                if last.app == run.app {
                    for (id, ms) in run.titles {
                        *last.titles.entry(id).or_default() += ms;
                    }
                }
            }
            _ => out.push(run),
        }
    }
    out
}

pub fn day(view: &DayView, tz: Tz) -> String {
    let mut out = String::new();
    let d = &view.day;
    let _ = writeln!(out, "# Computer activity for {} ({})\n", d.date, view.tz);
    if d.totals.active_secs == 0 && d.totals.afk_secs == 0 {
        out.push_str("No activity was recorded on this day.\n");
        return out;
    }
    totals(&mut out, &d.totals);
    if let (Some(first), Some(last)) = (d.first_active, d.last_active) {
        let _ = writeln!(out, "- First activity {} · last activity {} · app switches: {}", clock(tz, first), clock(tz, last), d.app_switches);
    }
    if view.devices.len() > 1 {
        let names: Vec<&str> = view.lanes.iter().filter_map(|l| view.devices.get(l.device)).map(|d| d.name.as_str()).collect();
        let _ = writeln!(out, "- Devices used: {}", names.join(", "));
    }

    out.push_str("\n## Top apps\n\n| App | Time | Mostly scored |\n|---|---|---|\n");
    for app in view.apps.iter().take(15) {
        let top = (0..6).max_by_key(|&i| app.by_score[i]).unwrap_or(5);
        let score = if top == 5 { None } else { Some(top as i64 - 2) };
        let _ = writeln!(out, "| {} | {} | {} |", app.app, dur(app.secs), score_label(score));
    }

    if view.categories.len() > 1 {
        out.push_str("\n## Categories\n\n");
        for c in view.categories.iter().take(12) {
            let _ = writeln!(out, "- {}: {}", c.category, dur(c.secs));
        }
    }

    out.push_str("\n## Top activities (app — window title)\n\n");
    for a in view.activities.iter().take(25) {
        let _ = writeln!(out, "- {} · [{}] {} — {}", dur(a.secs), short_score(a.activity.score), a.activity.app, a.activity.title);
    }

    out.push_str("\n## Timeline\n\nSessions of a minute or more, in local time. `[score]` is -2..+2, `?` = unscored.\n\n");
    let acts: HashMap<i64, &crate::db::Activity> = view.activities.iter().map(|a| (a.activity.id, &a.activity)).collect();
    for b in blocks(view) {
        let secs = (b.end - b.start) / 1000;
        if secs < 60 {
            continue;
        }
        let span = format!("{}–{}", clock(tz, b.start), clock(tz, b.end));
        match &b.app {
            None => {
                if secs >= 300 {
                    let _ = writeln!(out, "- {span} ({}) away from keyboard", dur(secs));
                }
            }
            Some(app) => {
                let mut titles: Vec<(i64, i64)> = b.titles.into_iter().collect();
                titles.sort_by_key(|t| std::cmp::Reverse(t.1));
                let score = titles.first().and_then(|(id, _)| acts.get(id)).and_then(|a| a.score);
                let names: Vec<&str> = titles
                    .iter()
                    .take(3)
                    .filter_map(|(id, _)| acts.get(id))
                    .map(|a| a.title.as_str())
                    .filter(|t| !t.is_empty())
                    .collect();
                let detail = if names.is_empty() { String::new() } else { format!(" — {}", names.join("; ")) };
                let _ = writeln!(out, "- {span} ({}) [{}] {app}{detail}", dur(secs), short_score(score));
            }
        }
    }
    out
}

pub fn range(view: &RangeView) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Computer activity {} to {} ({})\n", view.from, view.to, view.tz);
    totals(&mut out, &view.totals);
    out.push_str("\n## Days\n\n| Date | Active | Pulse | Productive | Distracting | Unscored | First | Last |\n|---|---|---|---|---|---|---|---|\n");
    let tz: Tz = view.tz.parse().unwrap_or(chrono_tz::UTC);
    for d in &view.days {
        let t = &d.totals;
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} | {} | {} | {} |",
            d.date,
            dur(t.active_secs),
            t.pulse.map_or("–".into(), |p| format!("{p:.0}")),
            dur(t.productive_secs),
            dur(t.distracting_secs),
            dur(t.unscored_secs),
            d.first_active.map_or("–".into(), |m| clock(tz, m)),
            d.last_active.map_or("–".into(), |m| clock(tz, m)),
        );
    }
    out.push_str("\n## Top apps\n\n");
    for app in view.apps.iter().take(20) {
        let _ = writeln!(out, "- {}: {}", app.app, dur(app.secs));
    }
    out.push_str("\n## Top activities (app — window title)\n\n");
    for a in view.activities.iter().take(30) {
        let _ = writeln!(out, "- {} · [{}] {} — {}", dur(a.secs), short_score(a.activity.score), a.activity.app, a.activity.title);
    }
    out
}
