package org.usagetime.client;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.provider.Settings;
import android.text.format.DateUtils;
import android.view.View;
import android.widget.EditText;
import android.widget.TextView;
import android.widget.Toast;

/** The whole interface: where to send, a look at how it is going, and a way to the dashboard. */
public class MainActivity extends Activity {
    private Store store;
    private EditText serverUrl;
    private EditText token;
    private EditText deviceName;
    private TextView status;
    private boolean syncing;

    @Override
    protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        setContentView(R.layout.main);
        store = new Store(this);
        serverUrl = findViewById(R.id.server_url);
        token = findViewById(R.id.token);
        deviceName = findViewById(R.id.device_name);
        status = findViewById(R.id.status);
        if (saved == null) {
            serverUrl.setText(store.serverUrl());
            token.setText(store.token());
            deviceName.setText(store.deviceName());
        }
        findViewById(R.id.save).setOnClickListener(v -> {
            if (save()) {
                sync();
            }
        });
        findViewById(R.id.sync).setOnClickListener(v -> sync());
        findViewById(R.id.stats).setOnClickListener(v -> openStats());
        findViewById(R.id.grant).setOnClickListener(v -> openUsageAccess());
        SyncJob.schedule(this);
    }

    @Override
    protected void onResume() {
        super.onResume();
        boolean allowed = Sync.hasUsageAccess(this);
        findViewById(R.id.need_access).setVisibility(allowed ? View.GONE : View.VISIBLE);
        findViewById(R.id.grant).setVisibility(allowed ? View.GONE : View.VISIBLE);
        showStatus();
    }

    /** The address as typed, as a URL: the scheme is optional, a trailing slash is dropped. */
    static String normalizeServerUrl(String input) {
        String s = input.trim();
        String scheme = "http://";
        for (String p : new String[] {"http://", "https://"}) {
            if (s.startsWith(p)) {
                scheme = p;
                s = s.substring(p.length());
                break;
            }
        }
        while (s.endsWith("/")) {
            s = s.substring(0, s.length() - 1);
        }
        return s.isEmpty() || s.startsWith("/") || s.matches(".*\\s.*") ? null : scheme + s;
    }

    private boolean save() {
        String url = normalizeServerUrl(serverUrl.getText().toString());
        if (url == null) {
            serverUrl.setError("Something like http://192.168.1.10:7878");
            return false;
        }
        String name = deviceName.getText().toString().trim();
        serverUrl.setText(url);
        store.saveSettings(url, token.getText().toString().trim(), name.isEmpty() ? store.deviceName() : name);
        return true;
    }

    private void sync() {
        if (syncing) {
            return;
        }
        syncing = true;
        status.setText("Syncing…");
        new Thread(() -> {
            Sync.run(getApplicationContext(), true);
            runOnUiThread(() -> {
                syncing = false;
                showStatus();
            });
        }, "sync").start();
    }

    private void showStatus() {
        StringBuilder s = new StringBuilder(store.status());
        long last = store.lastSent();
        if (last > 0) {
            s.append(s.length() > 0 ? "\n" : "").append("Last sent ").append(DateUtils.getRelativeTimeSpanString(last, System.currentTimeMillis(), DateUtils.MINUTE_IN_MILLIS)).append('.');
        }
        status.setText(s);
    }

    /**
     * The dashboard, with the token in the fragment so the browser does not
     * ask for it. The page that is served can read it there, so it is only
     * passed along once the server has proved that it has the token already.
     */
    private void openStats() {
        String url = store.serverUrl();
        if (url.isEmpty()) {
            serverUrl.setError("Save a server address first");
            return;
        }
        if (store.token().isEmpty()) {
            view(url);
            return;
        }
        new Thread(() -> {
            boolean ours = Sync.serverHasToken(store);
            runOnUiThread(() -> {
                if (ours) {
                    view(url + "/#token=" + Uri.encode(store.token()));
                } else {
                    Toast.makeText(this, "Your server is not answering at " + url, Toast.LENGTH_LONG).show();
                }
            });
        }).start();
    }

    private void view(String url) {
        try {
            startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)));
        } catch (ActivityNotFoundException e) {
            Toast.makeText(this, "No browser to open " + store.serverUrl(), Toast.LENGTH_LONG).show();
        }
    }

    private void openUsageAccess() {
        try {
            startActivity(new Intent(Settings.ACTION_USAGE_ACCESS_SETTINGS, Uri.fromParts("package", getPackageName(), null)));
        } catch (ActivityNotFoundException e) {
            // Some phones only have the list of all apps.
            startActivity(new Intent(Settings.ACTION_USAGE_ACCESS_SETTINGS));
        }
    }
}
