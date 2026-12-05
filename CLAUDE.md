# UsageTime

UsageTime is an open-source application tracking app that shows you where you
spend your time. A client records the focused window and away time; a
self-hosted server stores it, merges devices into one timeline, scores it with
user-defined rules, and serves a web dashboard plus a JSON / Markdown / MCP API.
MIT licensed.

`README.md` is the user guide and `docs/API.md` the HTTP and MCP reference.
Keep both in step with the code: any change to a setting, flag, endpoint, tray
menu item or supported desktop needs the matching doc change in the same
commit.

## Layout

```
crates/common   wire types shared by client and server (Span, IngestRequest), title normalisation,
                seal.rs: encryption of uploads with a key derived from the token
crates/client   usagetime-client
  src/tracker.rs    platform independent: focus/idle/pause facts -> spans to upload
  src/privacy.rs    platform independent: private windows, hidden titles, ignored apps
  src/config.rs     ~/.config/usagetime/client.toml
  src/session.rs    platform independent: what a backend's event loop drives (track, upload, tray actions, restart)
  src/net.rs        platform independent: upload (sealed when there is a token), stats URL
  src/configure.rs  platform independent: the "Configure…" page, served on loopback to the browser
  src/tray.rs       platform independent: what the tray menu offers, the icon's pixels
  src/linux/        event loop (mod.rs), Wayland and X11 backends, tray (sni.rs, and xembed.rs for i3bar and the like)
  src/macos/        AppKit run loop, menu bar item, Accessibility window watcher (objc2 crates, macOS only)
crates/server   usagetime-server
  src/db.rs         SQLite schema and all queries
  src/rules.rs      rule matching and specificity order
  src/timeline.rs   merging device lanes, day and range statistics
  src/api.rs        HTTP routes, auth, ingestion
  src/brief.rs      Markdown reports
  src/mcp.rs        MCP endpoint (stateless Streamable HTTP)
  src/ai.rs         optional model classification of unscored activities
  src/settings.rs   stored settings and USAGETIME_AI_* overrides
web/            dashboard: TypeScript + Preact + Vite, no other runtime dependencies
android/        phone app: Java, Gradle, no dependencies beyond the platform (junit for tests)
  app/src/main/java/org/usagetime/client/
    Timeline.java     pure Java: usage events -> spans (unit tested)
    Sync.java         one round: collect events, then send if on Wi-Fi and the server answers
    Seal.java         pure Java: the same sealing as crates/common/src/seal.rs (unit tested against its vectors)
    SyncJob.java      JobScheduler jobs that run Sync; Store.java settings and unsent spans
    MainActivity.java settings, status, Stats
scripts/seed-demo.mjs   fills a throwaway server with sample data
contrib/systemd/        user units installed by `make install`
contrib/macos/          app bundle Info.plist and LaunchAgent installed by `make install-macos`
```

## Commands

```sh
make test                  # cargo test --workspace, then tsc --noEmit in web/
make build                 # web UI (npm ci && npm run build), then cargo build --release
make demo                  # throwaway server on :7879 with sample data
cargo test -p usagetime-server timeline    # one crate / one module's tests
make android               # unit tests + debug APK; needs JAVA_HOME (a JDK) and ANDROID_HOME
make install-macos         # on a Mac: build the client, install it as a menu bar app started at login
cd web && npm run dev      # dashboard with hot reload, proxies /api and /mcp to :7878
```

Run `make test` before calling a change done. There is no linter configured
beyond `tsc`; match the formatting of the surrounding code.

The dashboard is embedded into the server binary from `web/dist` at compile
time (`rust-embed`). After changing anything under `web/`, run
`npm run build` there and rebuild the server, or the binary serves the old UI.
`crates/server/build.rs` writes a placeholder page when `web/dist` is missing
so that plain `cargo build` works.

## How it fits together

- **Wire protocol.** Clients POST spans to `/api/v1/ingest`. A span is
  identified by `(device id, start)`; re-sending it with a later `end` extends
  it. The client relies on this to keep the open span live, so ingestion must
  stay idempotent. Times are Unix milliseconds in UTC everywhere; days are cut
  in a time zone only at query time.
- **Sealed uploads.** A client with a token never sends it, nor activity in
  the clear: it posts to `/api/v1/ingest/sealed` and only drops what it sent
  when the sealed answer opens (`usagetime_common::seal`). This is what keeps
  a roaming device from handing data to another machine at the server's
  address, so do not add a fallback to the plain endpoint, and do not put the
  token in a URL or header before the server has answered a sealed request.
  The format exists twice, in `seal.rs` and the Android app's `Seal.java`;
  both test the same vectors, so change them together.
- **Activities.** The server stores one `activities` row per distinct
  `(app, title)` and events point at it. Scores live on the activity, which is
  why saving a rule re-scores all past time at once (`db::reclassify`).
- **Rules.** The most specific rule wins: exact title, then title contains,
  then whole app; app-scoped beats any-app; longer text beats shorter. The
  order is defined in `rules::Matcher::new`.
- **AI classification** only fills in activities no rule covers. A user's rule
  always overrides it, and it must never overwrite a hand-given score.
- **Merged timeline.** Where devices overlap, an active device beats an away
  one, and the device whose window was focused most recently wins
  (`timeline::merge`).
- **Live dashboard.** Every write calls `AppState::changed()`, which wakes the
  `/api/v1/changes` long poll. A new write path that skips it leaves open
  dashboards stale.

## Things to preserve

- **The client never polls.** It sleeps in one `calloop` event loop until the
  display server reports a change or a timer fires. The exceptions are the
  input sampling timers: on X11, because the X server's idle counter is reset
  by games and video players; on macOS, because nothing announces that the
  time since the last input crossed the timeout. Do not add periodic work.
- **Away detection uses real keyboard and mouse input**, not screen saver idle
  state, on both backends, so that idle inhibitors do not count as presence.
- **Privacy defaults.** Private browser windows are not recorded unless
  `track_incognito` is on, and every focused window goes through
  `privacy::apply` before the tracker sees it. A new backend must do the same.
- **No telemetry and no network calls** other than client to its configured
  server, and server to the model endpoint the user configured.
- **Small dependency footprint.** Both binaries are meant to stay small; the
  server uses bundled SQLite and needs no external services. Ask before adding
  a dependency.
- **Schema changes** have no migration framework: `db::SCHEMA` is
  `CREATE TABLE IF NOT EXISTS`, so a new column needs an explicit, idempotent
  `ALTER TABLE` for existing databases.

## The Android app

It does not use `Tracker`: Android records foreground events itself
(`UsageStatsManager`) and keeps them for days, so the app only reads them back
in rounds scheduled by `JobScheduler`. Keep it that way: no foreground service,
no polling, no third-party libraries. A span that is still open is rebuilt from
the same first event on every round, which is what makes re-sending it extend
the stored span (`Timeline.Result.cursor`).

## Adding a platform client

Inside this crate, a backend does what `crates/client/src/linux` and
`crates/client/src/macos` do: own the event loop, and hand the focused window
and the idle state to `Session`, which applies `privacy::apply`, drives
`Tracker` (span merging, back-dating of idle time, buffering), uploads, and
acts on the tray menu. A client written elsewhere only needs the ingest request described
in `docs/API.md`.

## Testing

Unit tests sit next to the code in `#[cfg(test)]` modules and cover the logic
that is easy to get subtly wrong: the tracker, rule specificity, timeline
merging, settings overrides. Add a test there when changing that behaviour.
The Wayland and X11 backends and the tray have no automated tests; say so
rather than claiming they were verified if you could not run them in a
session. The macOS backend cannot be built on Linux; it can only be
type-checked there with `cargo check --target aarch64-apple-darwin` (the
`ring` build script then needs a stand-in C compiler: point
`CC_aarch64_apple_darwin` at a script that writes an empty output file), which
says nothing about whether it runs. The same goes for the Android app beyond `Timeline`: its unit tests
run on the JVM (`make android`), everything else needs a phone or emulator.

Never point `scripts/seed-demo.mjs` or experiments at the real database
(`~/.local/share/usagetime/usagetime.db`, port 7878). Use `--db` with a
temporary file and another port, as `make demo` does.
