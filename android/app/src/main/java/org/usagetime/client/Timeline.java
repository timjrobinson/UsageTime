package org.usagetime.client;

import java.util.ArrayList;
import java.util.List;

/**
 * Turns the system's usage events into spans of "this app was on screen".
 *
 * Plain Java with no Android types, so it can be unit tested. The event type
 * numbers are those of {@code android.app.usage.UsageEvents.Event}.
 */
final class Timeline {
    static final int ACTIVITY_RESUMED = 1;
    static final int ACTIVITY_PAUSED = 2;
    static final int SCREEN_INTERACTIVE = 15;
    static final int SCREEN_NON_INTERACTIVE = 16;
    static final int KEYGUARD_SHOWN = 17;
    static final int DEVICE_SHUTDOWN = 26;
    static final int DEVICE_STARTUP = 27;

    /** Moving between two screens of one app pauses one and resumes the next; a gap this short is not leaving it. */
    static final long SAME_APP_GAP_MS = 5_000;
    /** Shorter than this is a flicker (an app passed through on the way to another), not use. */
    static final long MIN_SPAN_MS = 1_000;

    static final class Event {
        final long time;
        final int type;
        final String pkg;

        Event(long time, int type, String pkg) {
            this.time = time;
            this.type = type;
            this.pkg = pkg;
        }
    }

    static final class Span {
        final long start;
        final long end;
        final String pkg;

        Span(long start, long end, String pkg) {
            this.start = start;
            this.end = end;
            this.pkg = pkg;
        }
    }

    static final class Result {
        final List<Span> spans = new ArrayList<>();
        /**
         * Where the next query should start. While an app is still on screen
         * this is the start of its span, so that the next run rebuilds the
         * same span (same start, later end) and the server extends it.
         */
        long cursor;
    }

    private Timeline() {}

    /**
     * @param events      in time order, from the previous cursor up to {@code now}
     * @param now         when the events were queried
     * @param interactive whether the screen is on right now
     */
    static Result build(List<Event> events, long now, boolean interactive) {
        Result out = new Result();
        String pkg = null;      // the app on screen
        long start = 0;
        long pausedAt = -1;     // it was paused and nothing has resumed since
        String waiting = null;  // resumed while the screen was off
        boolean screenOn = true;
        long last = 0;

        for (Event e : events) {
            switch (e.type) {
                case ACTIVITY_RESUMED:
                    if (!screenOn) {
                        waiting = e.pkg;
                        break;
                    }
                    if (pkg != null && pkg.equals(e.pkg) && (pausedAt < 0 || e.time - pausedAt <= SAME_APP_GAP_MS)) {
                        pausedAt = -1;
                        break;
                    }
                    if (pkg != null) {
                        add(out, start, pausedAt >= 0 ? pausedAt : e.time, pkg);
                    }
                    pkg = e.pkg;
                    start = e.time;
                    pausedAt = -1;
                    break;
                case ACTIVITY_PAUSED:
                    if (pkg != null && pkg.equals(e.pkg)) {
                        pausedAt = e.time;
                    }
                    if (e.pkg.equals(waiting)) {
                        waiting = null;
                    }
                    break;
                case SCREEN_NON_INTERACTIVE:
                    screenOn = false;
                    // fall through
                case KEYGUARD_SHOWN:
                case DEVICE_SHUTDOWN:
                    if (pkg != null) {
                        add(out, start, pausedAt >= 0 ? pausedAt : e.time, pkg);
                        pkg = null;
                    }
                    break;
                case SCREEN_INTERACTIVE:
                    screenOn = true;
                    // Something that came up over the lock screen: a call, an alarm.
                    if (waiting != null && pkg == null) {
                        pkg = waiting;
                        start = e.time;
                        pausedAt = -1;
                    }
                    waiting = null;
                    break;
                case DEVICE_STARTUP:
                    // The phone went down without saying so: all we know is
                    // that the app was there at the last event before it.
                    if (pkg != null) {
                        add(out, start, pausedAt >= 0 ? pausedAt : last, pkg);
                        pkg = null;
                    }
                    screenOn = true;
                    waiting = null;
                    break;
                default:
                    break;
            }
            last = e.time;
        }

        out.cursor = now;
        if (pkg != null) {
            if (pausedAt >= 0 && now - pausedAt > SAME_APP_GAP_MS) {
                add(out, start, pausedAt, pkg);
            } else {
                // Still on screen. If the screen is off the event saying so
                // has not been written yet; do not run ahead of it.
                long end = interactive && screenOn ? now : Math.max(last, start);
                if (end - start >= MIN_SPAN_MS) {
                    out.spans.add(new Span(start, end, pkg));
                }
                out.cursor = start;
            }
        }
        return out;
    }

    private static void add(Result out, long start, long end, String pkg) {
        if (end - start >= MIN_SPAN_MS) {
            out.spans.add(new Span(start, end, pkg));
        }
    }
}
