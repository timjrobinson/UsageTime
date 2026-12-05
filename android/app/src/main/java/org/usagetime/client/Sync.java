package org.usagetime.client;

import android.app.AppOpsManager;
import android.app.usage.UsageEvents;
import android.app.usage.UsageStatsManager;
import android.content.Context;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageManager;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.os.PowerManager;
import android.os.Process;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * One round of work: turn new usage events into spans, then, if the phone is
 * on Wi-Fi and the server answers, send what is waiting.
 *
 * Android records which app is in the foreground by itself and keeps it for
 * several days, so nothing here runs in between: no service, no polling.
 */
final class Sync {
    /** How far back the first run looks; the system keeps about this much. */
    private static final long FIRST_RUN_MS = 7L * 24 * 3600 * 1000;
    private static final int BATCH = 500;
    private static final int TIMEOUT_MS = 8_000;

    private Sync() {}

    static boolean hasUsageAccess(Context context) {
        AppOpsManager ops = context.getSystemService(AppOpsManager.class);
        return ops.unsafeCheckOpNoThrow(AppOpsManager.OPSTR_GET_USAGE_STATS, Process.myUid(), context.getPackageName()) == AppOpsManager.MODE_ALLOWED;
    }

    /**
     * @param force send even when not on Wi-Fi (the "Sync now" button)
     * @return what happened, in words for the status line
     */
    static synchronized String run(Context context, boolean force) {
        Store store = new Store(context);
        TreeMap<Long, Timeline.Span> pending = store.pending();
        if (!hasUsageAccess(context)) {
            return finish(store, "Usage access is not allowed yet.", false);
        }
        collect(context, store, pending);

        String server = store.serverUrl();
        if (server.isEmpty()) {
            return finish(store, waiting(pending) + "No server address set.", false);
        }
        if (!force && !onWifi(context)) {
            return finish(store, waiting(pending) + "Not on Wi-Fi.", false);
        }
        if (pending.isEmpty()) {
            return finish(store, "Nothing new to send.", false);
        }
        try {
            int sent = send(context, store, pending);
            return finish(store, "Sent " + sent + (sent == 1 ? " span." : " spans."), true);
        } catch (IOException | JSONException | GeneralSecurityException e) {
            String why = e.getMessage() == null ? e.getClass().getSimpleName() : e.getMessage();
            return finish(store, waiting(pending) + "Server not reachable (" + why + ").", false);
        }
    }

    private static String finish(Store store, String status, boolean sent) {
        store.setStatus(status, sent);
        return status;
    }

    private static String waiting(TreeMap<Long, Timeline.Span> pending) {
        return pending.isEmpty() ? "" : pending.size() + " spans waiting. ";
    }

    /** Read usage events since the cursor into {@code pending}. */
    private static void collect(Context context, Store store, TreeMap<Long, Timeline.Span> pending) {
        long now = System.currentTimeMillis();
        long from = store.cursor();
        if (from <= 0 || from > now) {
            from = now - FIRST_RUN_MS;
        }
        UsageStatsManager usage = context.getSystemService(UsageStatsManager.class);
        UsageEvents events = usage.queryEvents(from, now);
        List<Timeline.Event> list = new ArrayList<>();
        UsageEvents.Event e = new UsageEvents.Event();
        while (events != null && events.getNextEvent(e)) {
            list.add(new Timeline.Event(e.getTimeStamp(), e.getEventType(), e.getPackageName()));
        }
        boolean interactive = context.getSystemService(PowerManager.class).isInteractive();
        Timeline.Result result = Timeline.build(list, now, interactive);
        for (Timeline.Span span : result.spans) {
            // The span that was still open last time comes back with the same start.
            pending.put(span.start, span);
        }
        store.setPending(pending);
        store.setCursor(result.cursor);
    }

    /** Wi-Fi or ethernet, and not a metered hotspot. */
    private static boolean onWifi(Context context) {
        ConnectivityManager cm = context.getSystemService(ConnectivityManager.class);
        Network network = cm.getActiveNetwork();
        NetworkCapabilities caps = network == null ? null : cm.getNetworkCapabilities(network);
        return caps != null
                && (caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) || caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET))
                && !cm.isActiveNetworkMetered();
    }

    /**
     * Without a token there is nothing a server can prove. Then it is at
     * least asked who it is before anything is sent.
     */
    private static void identify(String server) throws IOException, JSONException {
        HttpURLConnection c = open(server + "/api/v1/status");
        try {
            if (c.getResponseCode() != 200 || !"usagetime-server".equals(new JSONObject(new String(read(c.getInputStream()), StandardCharsets.UTF_8)).optString("name"))) {
                throw new IOException("not a UsageTime server");
            }
        } finally {
            c.disconnect();
        }
    }

    private static int send(Context context, Store store, TreeMap<Long, Timeline.Span> pending) throws IOException, JSONException, GeneralSecurityException {
        if (store.token().isEmpty()) {
            identify(store.serverUrl());
        }
        JSONObject device = new JSONObject().put("id", store.deviceId()).put("name", store.deviceName()).put("platform", "android");
        Map<String, String> labels = new HashMap<>();
        int sent = 0;
        while (!pending.isEmpty()) {
            List<Long> batch = new ArrayList<>();
            JSONArray events = new JSONArray();
            for (Timeline.Span span : pending.values()) {
                events.put(new JSONObject()
                        .put("start", span.start)
                        .put("end", span.end)
                        .put("kind", "active")
                        .put("app", span.pkg)
                        .put("title", label(context, labels, span.pkg)));
                batch.add(span.start);
                if (batch.size() == BATCH) {
                    break;
                }
            }
            post(store, new JSONObject().put("device", device).put("events", events));
            // Delivered: forget them. A span that is still open is built
            // again by the next run and sent again with a later end.
            for (Long start : batch) {
                pending.remove(start);
            }
            store.setPending(pending);
            sent += batch.size();
        }
        return sent;
    }

    /**
     * Whether the server has our token, found out by sending it an empty
     * sealed upload. Not for the main thread.
     */
    static boolean serverHasToken(Store store) {
        try {
            JSONObject device = new JSONObject().put("id", store.deviceId()).put("name", store.deviceName()).put("platform", "android");
            post(store, new JSONObject().put("device", device).put("events", new JSONArray()));
            return true;
        } catch (IOException | JSONException | GeneralSecurityException e) {
            return false;
        }
    }

    /**
     * Deliver one request, or throw. Away from home the address may be
     * somebody else's machine, so with a token neither it nor the request is
     * sent in the clear, and only an answer made with the token counts as
     * delivery: see Seal.
     */
    private static void post(Store store, JSONObject request) throws IOException, GeneralSecurityException {
        byte[] body = request.toString().getBytes(StandardCharsets.UTF_8);
        boolean sealed = !store.token().isEmpty();
        Seal seal = sealed ? new Seal(store.token()) : null;
        byte[] nonce = Seal.nonce();
        if (sealed) {
            body = seal.sealRequest(nonce, body);
        }
        HttpURLConnection c = open(store.serverUrl() + (sealed ? "/api/v1/ingest/sealed" : "/api/v1/ingest"));
        try {
            c.setRequestMethod("POST");
            c.setDoOutput(true);
            c.setFixedLengthStreamingMode(body.length);
            c.setRequestProperty("Content-Type", sealed ? "application/octet-stream" : "application/json");
            try (OutputStream out = c.getOutputStream()) {
                out.write(body);
            }
            int code = c.getResponseCode();
            if (code == 401) {
                throw new IOException("the server has a different token");
            }
            if (code == 404 && sealed) {
                throw new IOException("not a UsageTime server, or one that needs updating");
            }
            if (code < 200 || code >= 300) {
                throw new IOException("the server answered " + code);
            }
            if (sealed) {
                try {
                    seal.openResponse(nonce, read(c.getInputStream()));
                } catch (GeneralSecurityException e) {
                    throw new IOException("it did not prove that it has the token");
                }
            }
        } finally {
            c.disconnect();
        }
    }

    /** The app's name as the launcher shows it; the package name if it is gone. */
    private static String label(Context context, Map<String, String> cache, String pkg) {
        String label = cache.get(pkg);
        if (label == null) {
            PackageManager pm = context.getPackageManager();
            try {
                ApplicationInfo info = pm.getApplicationInfo(pkg, 0);
                label = pm.getApplicationLabel(info).toString();
            } catch (PackageManager.NameNotFoundException e) {
                label = pkg;
            }
            cache.put(pkg, label);
        }
        return label;
    }

    private static HttpURLConnection open(String url) throws IOException {
        HttpURLConnection c = (HttpURLConnection) new URL(url).openConnection();
        c.setConnectTimeout(TIMEOUT_MS);
        c.setReadTimeout(TIMEOUT_MS);
        c.setInstanceFollowRedirects(false);
        return c;
    }

    private static byte[] read(InputStream in) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buf = new byte[4096];
        int n;
        while ((n = in.read(buf)) > 0 && out.size() < 65536) {
            out.write(buf, 0, n);
        }
        return out.toByteArray();
    }
}
