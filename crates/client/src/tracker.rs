//! Platform independent span tracker.
//!
//! Platform backends feed it three facts — which window is focused, whether the
//! user is idle, whether tracking is paused — and it turns them into a compact
//! list of [`Span`]s ready to upload. It never polls: it only does work when one
//! of those facts changes or when the flush timer fires.

use usagetime_common::{Span, SpanKind};

const MAX_BUFFERED: usize = 50_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Focus {
    pub app: String,
    pub title: String,
}

struct Entry {
    span: Span,
    /// Changed since it was last acknowledged by the server.
    dirty: bool,
}

pub struct Tracker {
    min_span_ms: i64,
    focus: Option<Focus>,
    idle: bool,
    paused: bool,
    current: Option<Span>,
    done: Vec<Entry>,
    last_tick: i64,
}

#[derive(PartialEq, Eq)]
enum Want {
    Nothing,
    Afk,
    Active(String, String),
}

impl Tracker {
    pub fn new(now: i64, min_span_ms: i64) -> Self {
        Tracker {
            min_span_ms,
            focus: None,
            idle: false,
            paused: false,
            current: None,
            done: Vec::new(),
            last_tick: now,
        }
    }

    /// Re-queue spans that could not be delivered in a previous run.
    pub fn restore(&mut self, spans: Vec<Span>) {
        self.done.extend(spans.into_iter().map(|span| Entry { span, dirty: true }));
    }

    pub fn is_idle(&self) -> bool {
        self.idle
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Returns whether the focus actually changed.
    pub fn set_focus(&mut self, now: i64, focus: Option<Focus>) -> bool {
        let changed = self.focus != focus;
        if changed {
            self.focus = focus;
            self.transition(now);
        }
        changed
    }

    /// The user went idle. `since` is when input actually stopped, so the idle
    /// timeout itself is counted as AFK rather than as time in the last window.
    pub fn set_idle(&mut self, since: i64) {
        if !self.idle {
            self.idle = true;
            let at = self.current.as_ref().map_or(since, |c| since.max(c.start));
            self.transition(at);
        }
    }

    pub fn set_resumed(&mut self, now: i64) {
        if self.idle {
            self.idle = false;
            self.transition(now);
        }
    }

    pub fn set_paused(&mut self, now: i64, paused: bool) {
        if self.paused != paused {
            self.paused = paused;
            self.transition(now);
        }
    }

    /// Called on every flush timer. If far more wall-clock time passed than the
    /// timer interval, the machine was suspended: end the open span at the last
    /// time we know we were running instead of stretching it across the sleep.
    pub fn tick(&mut self, now: i64, interval_ms: i64) {
        let gap = now - self.last_tick;
        if gap > interval_ms * 2 + 5_000 || gap < 0 {
            let at = if gap < 0 { now } else { self.last_tick };
            self.close(at);
            self.open(now);
        }
        self.last_tick = now;
    }

    /// Stop tracking (shutdown): close the open span.
    pub fn finish(&mut self, now: i64) {
        self.close(now);
    }

    /// Everything the server has not acknowledged yet, plus a snapshot of the
    /// open span so the dashboard stays live.
    pub fn pending(&self, now: i64) -> Vec<Span> {
        let mut out: Vec<Span> = self.done.iter().filter(|e| e.dirty).map(|e| e.span.clone()).collect();
        if let Some(cur) = &self.current {
            // A very short open span may still be folded into its predecessor,
            // so it is not sent until it has outlived `min_span_ms`.
            if cur.kind == SpanKind::Afk || now - cur.start >= self.min_span_ms {
                let mut snap = cur.clone();
                snap.end = now.max(snap.start);
                out.push(snap);
            }
        }
        out
    }

    /// The server accepted `sent`.
    pub fn ack(&mut self, sent: &[Span]) {
        for e in &mut self.done {
            if e.dirty && sent.iter().any(|s| s.start == e.span.start && s.end == e.span.end) {
                e.dirty = false;
            }
        }
        // Keep the newest closed span around: the next span may merge into it.
        let last = self.done.len().saturating_sub(1);
        let mut i = 0;
        self.done.retain(|e| {
            let keep = e.dirty || i == last;
            i += 1;
            keep
        });
    }

    fn want(&self) -> Want {
        if self.paused {
            Want::Nothing
        } else if self.idle {
            Want::Afk
        } else {
            match &self.focus {
                Some(f) => Want::Active(f.app.clone(), f.title.clone()),
                None => Want::Nothing,
            }
        }
    }

    fn transition(&mut self, at: i64) {
        let want = self.want();
        let unchanged = match (&self.current, &want) {
            (None, Want::Nothing) => true,
            (Some(c), Want::Afk) => c.kind == SpanKind::Afk,
            (Some(c), Want::Active(app, title)) => {
                c.kind == SpanKind::Active && &c.app == app && &c.title == title
            }
            _ => false,
        };
        if !unchanged {
            self.close(at);
            self.open(at);
        }
    }

    fn close(&mut self, at: i64) {
        let Some(mut span) = self.current.take() else { return };
        span.end = at.max(span.start);
        if span.end == span.start {
            return;
        }
        // Fold blips (alt-tabbing through windows, animated titles) into the
        // span right before them so they do not flood the timeline.
        if span.kind == SpanKind::Active
            && span.end - span.start < self.min_span_ms
            && let Some(prev) = self.done.last_mut()
            && prev.span.kind == SpanKind::Active
            && prev.span.end == span.start
        {
            prev.span.end = span.end;
            prev.dirty = true;
            return;
        }
        self.done.push(Entry { span, dirty: true });
        if self.done.len() > MAX_BUFFERED {
            self.done.drain(..self.done.len() - MAX_BUFFERED);
        }
    }

    fn open(&mut self, at: i64) {
        let (kind, app, title) = match self.want() {
            Want::Nothing => return,
            Want::Afk => (SpanKind::Afk, String::new(), String::new()),
            Want::Active(app, title) => (SpanKind::Active, app, title),
        };
        // Coming straight back to what we were just doing: continue that span.
        if let Some(prev) = self.done.last()
            && prev.span.end == at
            && prev.span.kind == kind
            && prev.span.app == app
            && prev.span.title == title
        {
            self.current = self.done.pop().map(|e| e.span);
            return;
        }
        self.current = Some(Span { start: at, end: at, kind, app, title });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(app: &str, title: &str) -> Option<Focus> {
        Some(Focus { app: app.into(), title: title.into() })
    }

    fn summary(spans: &[Span]) -> Vec<(i64, i64, String)> {
        spans
            .iter()
            .map(|s| {
                let label = if s.kind == SpanKind::Afk { "afk".to_string() } else { s.app.clone() };
                (s.start, s.end, label)
            })
            .collect()
    }

    #[test]
    fn records_window_switches() {
        let mut t = Tracker::new(0, 2_000);
        t.set_focus(0, f("editor", "main.rs"));
        t.set_focus(10_000, f("firefox", "docs"));
        let p = t.pending(15_000);
        assert_eq!(summary(&p), vec![(0, 10_000, "editor".into()), (10_000, 15_000, "firefox".into())]);
    }

    #[test]
    fn idle_is_backdated_to_last_input() {
        let mut t = Tracker::new(0, 2_000);
        t.set_focus(0, f("editor", "main.rs"));
        // Idle notification arrives at 200s for input that stopped at 20s.
        t.set_idle(20_000);
        t.set_resumed(300_000);
        let p = t.pending(310_000);
        assert_eq!(
            summary(&p),
            vec![(0, 20_000, "editor".into()), (20_000, 300_000, "afk".into()), (300_000, 310_000, "editor".into())]
        );
    }

    #[test]
    fn blips_fold_into_previous_span_and_resume_it() {
        let mut t = Tracker::new(0, 2_000);
        t.set_focus(0, f("editor", "main.rs"));
        t.set_focus(10_000, f("launcher", ""));
        t.set_focus(10_500, f("editor", "main.rs"));
        let p = t.pending(20_000);
        assert_eq!(summary(&p), vec![(0, 20_000, "editor".into())]);
    }

    #[test]
    fn animated_titles_do_not_lose_time() {
        let mut t = Tracker::new(0, 2_000);
        for i in 0..100 {
            t.set_focus(i * 100, f("term", &format!("frame {i}")));
        }
        t.set_focus(10_000, f("editor", "x"));
        let p = t.pending(20_000);
        assert_eq!(p.first().unwrap().start, 0);
        assert_eq!(p.iter().map(|s| s.end - s.start).sum::<i64>(), 20_000);
        assert!(p.len() <= 3, "{p:?}");
    }

    #[test]
    fn suspend_is_not_counted() {
        let mut t = Tracker::new(0, 2_000);
        t.set_focus(0, f("editor", "main.rs"));
        t.tick(30_000, 30_000);
        t.tick(3_630_000, 30_000); // woke up an hour later
        let p = t.pending(3_640_000);
        assert_eq!(summary(&p), vec![(0, 30_000, "editor".into()), (3_630_000, 3_640_000, "editor".into())]);
    }

    #[test]
    fn ack_keeps_only_unsent_work() {
        let mut t = Tracker::new(0, 2_000);
        t.set_focus(0, f("a", ""));
        t.set_focus(10_000, f("b", ""));
        t.set_focus(20_000, f("c", ""));
        let p = t.pending(30_000);
        assert_eq!(p.len(), 3);
        t.ack(&p);
        // Only the still-growing open span needs to go out again.
        assert_eq!(summary(&t.pending(40_000)), vec![(20_000, 40_000, "c".into())]);
    }

    #[test]
    fn pause_stops_recording() {
        let mut t = Tracker::new(0, 2_000);
        t.set_focus(0, f("a", ""));
        t.set_paused(10_000, true);
        t.set_focus(15_000, f("b", ""));
        t.set_paused(20_000, false);
        let p = t.pending(30_000);
        assert_eq!(summary(&p), vec![(0, 10_000, "a".into()), (20_000, 30_000, "b".into())]);
    }
}
