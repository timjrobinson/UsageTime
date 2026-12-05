package org.usagetime.client;

import android.content.Context;
import android.content.SharedPreferences;
import android.os.Build;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.Map;
import java.util.TreeMap;
import java.util.UUID;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/** Settings, and the spans that have not reached the server yet. */
final class Store {
    /** About as many spans as a phone produces in a few months. */
    private static final int MAX_PENDING = 20_000;

    private final SharedPreferences prefs;
    private final File pendingFile;

    Store(Context context) {
        prefs = context.getSharedPreferences("usagetime", Context.MODE_PRIVATE);
        pendingFile = new File(context.getFilesDir(), "pending.json");
    }

    String serverUrl() {
        return prefs.getString("server_url", "");
    }

    String token() {
        return prefs.getString("token", "");
    }

    String deviceName() {
        return prefs.getString("device_name", Build.MODEL == null ? "phone" : Build.MODEL);
    }

    void saveSettings(String serverUrl, String token, String deviceName) {
        prefs.edit().putString("server_url", serverUrl).putString("token", token).putString("device_name", deviceName).apply();
    }

    /** Stable per-install id, made up on first use. */
    String deviceId() {
        String id = prefs.getString("device_id", null);
        if (id == null) {
            id = UUID.randomUUID().toString().replace("-", "");
            prefs.edit().putString("device_id", id).apply();
        }
        return id;
    }

    /** Usage events before this have been turned into spans; 0 = never run. */
    long cursor() {
        return prefs.getLong("cursor", 0);
    }

    void setCursor(long cursor) {
        prefs.edit().putLong("cursor", cursor).apply();
    }

    String status() {
        return prefs.getString("status", "");
    }

    long lastSent() {
        return prefs.getLong("last_sent", 0);
    }

    void setStatus(String status, boolean sent) {
        SharedPreferences.Editor e = prefs.edit().putString("status", status);
        if (sent) {
            e.putLong("last_sent", System.currentTimeMillis());
        }
        e.apply();
    }

    /** Spans waiting to be sent, by start time. */
    TreeMap<Long, Timeline.Span> pending() {
        TreeMap<Long, Timeline.Span> out = new TreeMap<>();
        try {
            JSONArray a = new JSONArray(new String(Files.readAllBytes(pendingFile.toPath()), StandardCharsets.UTF_8));
            for (int i = 0; i < a.length(); i++) {
                JSONObject o = a.getJSONObject(i);
                out.put(o.getLong("s"), new Timeline.Span(o.getLong("s"), o.getLong("e"), o.getString("p")));
            }
        } catch (IOException | JSONException e) {
            // Missing or unreadable: nothing is waiting.
        }
        return out;
    }

    void setPending(TreeMap<Long, Timeline.Span> pending) {
        while (pending.size() > MAX_PENDING) {
            pending.pollFirstEntry();
        }
        JSONArray a = new JSONArray();
        try {
            for (Map.Entry<Long, Timeline.Span> e : pending.entrySet()) {
                a.put(new JSONObject().put("s", e.getValue().start).put("e", e.getValue().end).put("p", e.getValue().pkg));
            }
            File tmp = new File(pendingFile.getPath() + ".tmp");
            try (FileOutputStream f = new FileOutputStream(tmp)) {
                f.write(a.toString().getBytes(StandardCharsets.UTF_8));
            }
            if (!tmp.renameTo(pendingFile)) {
                throw new IOException("rename");
            }
        } catch (IOException | JSONException e) {
            // Kept in memory for this run; the next run rebuilds what it can.
        }
    }
}
