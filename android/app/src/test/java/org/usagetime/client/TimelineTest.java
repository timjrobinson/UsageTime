package org.usagetime.client;

import static org.junit.Assert.assertEquals;
import static org.usagetime.client.Timeline.ACTIVITY_PAUSED;
import static org.usagetime.client.Timeline.ACTIVITY_RESUMED;
import static org.usagetime.client.Timeline.DEVICE_STARTUP;
import static org.usagetime.client.Timeline.KEYGUARD_SHOWN;
import static org.usagetime.client.Timeline.SCREEN_INTERACTIVE;
import static org.usagetime.client.Timeline.SCREEN_NON_INTERACTIVE;

import java.util.ArrayList;
import java.util.List;
import org.junit.Test;

public class TimelineTest {
    private final List<Timeline.Event> events = new ArrayList<>();

    private void at(long seconds, int type, String pkg) {
        events.add(new Timeline.Event(seconds * 1000, type, pkg));
    }

    private static String show(Timeline.Result r) {
        StringBuilder s = new StringBuilder();
        for (Timeline.Span span : r.spans) {
            s.append(span.pkg).append(' ').append(span.start / 1000).append('-').append(span.end / 1000).append("; ");
        }
        return s.append("cursor ").append(r.cursor / 1000).toString();
    }

    @Test
    public void switchingAppsEndsOneSpanAndStartsTheNext() {
        at(10, ACTIVITY_RESUMED, "mail");
        at(40, ACTIVITY_PAUSED, "mail");
        at(40, ACTIVITY_RESUMED, "browser");
        // The browser is still open: its span runs to now, and the next query starts over from its beginning.
        assertEquals("mail 10-40; browser 40-100; cursor 40", show(Timeline.build(events, 100_000, true)));
    }

    @Test
    public void movingBetweenScreensOfOneAppIsOneSpan() {
        at(10, ACTIVITY_RESUMED, "mail");
        at(20, ACTIVITY_PAUSED, "mail");
        at(21, ACTIVITY_RESUMED, "mail");
        at(50, ACTIVITY_PAUSED, "mail");
        at(50, ACTIVITY_RESUMED, "launcher");
        at(60, SCREEN_NON_INTERACTIVE, null);
        assertEquals("mail 10-50; launcher 50-60; cursor 100", show(Timeline.build(events, 100_000, false)));
    }

    @Test
    public void screenOffAndLockEndTheSpan() {
        at(10, ACTIVITY_RESUMED, "video");
        at(70, SCREEN_NON_INTERACTIVE, null);
        at(70, ACTIVITY_PAUSED, "video");
        at(71, KEYGUARD_SHOWN, null);
        at(500, SCREEN_INTERACTIVE, null);
        at(505, ACTIVITY_RESUMED, "video");
        at(520, KEYGUARD_SHOWN, null);
        assertEquals("video 10-70; video 505-520; cursor 900", show(Timeline.build(events, 900_000, true)));
    }

    @Test
    public void anOpenSpanGrowsFromTheSameStartOnTheNextRun() {
        at(10, ACTIVITY_RESUMED, "reader");
        Timeline.Result first = Timeline.build(events, 60_000, true);
        assertEquals("reader 10-60; cursor 10", show(first));
        // The next run queries from the cursor, so it sees the same event again.
        at(90, ACTIVITY_PAUSED, "reader");
        at(90, ACTIVITY_RESUMED, "launcher");
        assertEquals("reader 10-90; launcher 90-120; cursor 90", show(Timeline.build(events, 120_000, true)));
    }

    @Test
    public void aSpanDoesNotRunAheadOfAScreenThatIsAlreadyOff() {
        at(10, ACTIVITY_RESUMED, "reader");
        at(30, ACTIVITY_PAUSED, "reader");
        // Screen off, but the event for it is not in yet: stop at the last thing known.
        assertEquals("reader 10-30; cursor 10", show(Timeline.build(events, 32_000, false)));
        // Paused long ago and nothing took its place.
        assertEquals("reader 10-30; cursor 600", show(Timeline.build(events, 600_000, false)));
    }

    @Test
    public void flickersAreDropped() {
        at(10, ACTIVITY_RESUMED, "launcher");
        at(10, ACTIVITY_PAUSED, "launcher");
        events.add(new Timeline.Event(10_400, ACTIVITY_RESUMED, "maps"));
        at(30, SCREEN_NON_INTERACTIVE, null);
        assertEquals("maps 10-30; cursor 40", show(Timeline.build(events, 40_000, false)));
    }

    @Test
    public void aCrashEndsTheSpanAtTheLastEventBeforeIt() {
        at(10, ACTIVITY_RESUMED, "game");
        at(25, ACTIVITY_RESUMED, "game");
        at(300, DEVICE_STARTUP, null);
        at(320, ACTIVITY_RESUMED, "launcher");
        assertEquals("game 10-25; launcher 320-330; cursor 320", show(Timeline.build(events, 330_000, true)));
    }

    @Test
    public void whatComesUpOverTheLockScreenCountsFromWhenTheScreenTurnsOn() {
        at(10, SCREEN_NON_INTERACTIVE, null);
        at(100, ACTIVITY_RESUMED, "alarm");
        at(101, SCREEN_INTERACTIVE, null);
        at(130, SCREEN_NON_INTERACTIVE, null);
        // Resumed with the screen off and gone again before it came on: never seen.
        at(200, ACTIVITY_RESUMED, "sync");
        at(201, ACTIVITY_PAUSED, "sync");
        at(300, SCREEN_INTERACTIVE, null);
        assertEquals("alarm 101-130; cursor 400", show(Timeline.build(events, 400_000, true)));
    }
}
