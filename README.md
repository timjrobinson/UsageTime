# UsageTime

An open-source application tracking app that shows you where you spend your
time. It records which window you have focused and when you are away, and turns
that into a timeline of your day, totals per app, and a productivity score you
define yourself. It is self-hosted: your data stays in one SQLite file on a
machine you control, and AI agents can read your day as easily as you can.

It has two parts, both small Rust binaries:

- **`usagetime-client`** sits in the system tray, notices which window is
  focused and when you are away from the keyboard, and reports it.
- **`usagetime-server`** stores everything, merges all your devices into a
  single timeline, serves the web dashboard, and exposes a JSON / Markdown /
  MCP API.

Run both on one machine to keep everything local, or point several clients at
one server.

**Platform support:** the server runs anywhere Rust does. The client currently
runs on Linux only (most Wayland compositors, and X11); see
[Supported desktops](#supported-desktops).

## Quick start

You need a recent stable [Rust](https://rustup.rs) (`mise.toml` pins the
version used in development), Node.js with npm (only to build the web
dashboard, which is then embedded in the server binary) and `make`.

Clone this repository, then from its directory:

```sh
make install        # builds, installs to ~/.local/bin, adds systemd user units
systemctl --user daemon-reload
systemctl --user enable --now usagetime-server usagetime-client
```

Open <http://127.0.0.1:7878>. A tray icon appears, and the **Day** page starts
filling in within a few seconds of you switching windows. Both services start
again on every login. `make uninstall` removes them; your data is left alone.

To try it without installing anything, run the two binaries by hand:

```sh
make build
target/release/usagetime-server &
target/release/usagetime-client
```

To look around with sample data before tracking anything of your own, run
`make demo` and open <http://127.0.0.1:7879>. It starts a throwaway server that
does not touch your real data.

## The client

Click the tray icon for its menu:

- **Stats** opens the server's dashboard in your browser. If the server needs
  a token, the client hands its own to the page, so you are not asked for it.
  It first makes sure the server is yours (see [Several devices](#several-devices));
  if it is not, the page opens without the token.
- **Configure…** opens a settings page, served by the client to your browser
  only, with the server address (any URL), the token, and **Track private
  windows**. Saving takes effect at once.
- **Stop/Start tracking** and **Quit**.

The icon is green while tracking, amber while you are away, grey when stopped.
It shows up in trays that speak StatusNotifierItem (Waybar, KDE, GNOME with the
AppIndicator extension) and, on X11, in the older XEmbed trays (i3bar, polybar,
stalonetray, the Xfce panel). Without a tray (or with `--no-tray`) the client
still tracks; open the dashboard in a browser instead.

All settings live in `~/.config/usagetime/client.toml` (created on first run,
and re-read automatically when saved):

```toml
server_url = "http://127.0.0.1:7878"   # where to send data
token = ""                             # only if the server uses --token
device_name = "desktop"                # shown in the dashboard
idle_timeout_secs = 180                # no input for this long = away
flush_interval_secs = 30               # how often the open window is re-sent
track_incognito = false                # record private browser windows?
hide_titles_containing = []            # e.g. ["bank"]: title becomes "(hidden)"
ignore_apps = []                       # e.g. ["keepassxc"]
```

**Private windows are not recorded** unless you turn `track_incognito` on
(here or under **Configure…**): time in them is a gap in the timeline, exactly as
if tracking were stopped. Firefox and Edge label every private window, so they
are always recognised. Chrome and other Chromium browsers only say so on the
"New Incognito Tab" page; a window that has shown that page is treated as
private until it closes. One opened straight onto a page (*Open link in
incognito window*) is therefore not recognised until a new tab is opened in it,
nor is one that was already open when the client started. Only English browser
titles are recognised.

How it stays cheap: it never polls. The compositor pushes focus and idle
changes over Wayland (or X11), and the process sleeps until one arrives or a
flush timer fires — about 8 MB of memory and no measurable CPU while you work.
(On X11 it also checks for keyboard and mouse input every few seconds: the X
server's own idle time is reset by games and video players that keep the screen
on, so it cannot be trusted.) Each change is sent a few seconds after it
happens, so the dashboard is live. If the server is unreachable, activity is
buffered on disk and sent later, so a laptop that leaves the network the server
is on catches up when it returns. On someone else's network the same address
may be another machine; with a token set, it learns nothing (see
[Several devices](#several-devices)). Time while the machine is suspended is not
counted, and the idle timeout itself is back-dated so it counts as away rather
than as time in the last window.

### Supported desktops

- **Linux on Wayland**, with compositors that implement
  `wlr-foreign-toplevel-management` and `ext-idle-notify`: Hyprland, Sway,
  niri, river, labwc, Wayfire, COSMIC.
- **Linux on X11**, with any EWMH window manager: i3, Openbox, Xfce, and the
  X11 sessions of GNOME and KDE. The X11 backend is used automatically when
  `WAYLAND_DISPLAY` is not set.

- **macOS** 11 and newer: see [macOS](#macos).
- **Android** 10 and newer, with [its own app](#android).

GNOME and KDE on Wayland, Windows and iOS do not have a client yet. The
protocol one needs to speak is a single small JSON POST; see
[Writing a client](docs/API.md#writing-a-client).

### macOS

The same client, as a menu bar app. On the Mac, with
[Rust](https://rustup.rs) and the Xcode command line tools installed:

```sh
make install-macos    # builds, installs ~/Applications/UsageTime.app, starts it at login
```

A clock appears in the menu bar (filled while tracking, hollow while you are
away, a pause sign when stopped) with the same menu as on Linux. Then:

1. Allow **UsageTime** under *System Settings > Privacy & Security >
   Accessibility*; macOS asks on first start. That is how the client reads
   window titles. Until it is allowed only application names are recorded,
   and private browser windows cannot be recognised, so they are not left
   out.
2. Choose **Configure…** from the menu and enter the server's address as the
   Mac reaches it on your network, and its token.

Away from that network the client buffers on disk and catches up when it is
back, as described under [The client](#the-client). Settings are in
`~/.config/usagetime/client.toml`, as on Linux; messages go to
`~/Library/Logs/usagetime-client.log`. `make uninstall-macos` removes the app
and its login item.

Things to know: applications are reported by their name ("Safari", "Google
Chrome"), not by a window class as on Linux, so a whole-app rule made for one
does not cover the other. Private windows are recognised by the same titles as
on Linux, which covers Firefox, Edge and the Chromium browsers but **not
Safari**, whose private windows do not say so in their title: add Safari to
`ignore_apps` if that matters to you. Away time is taken from real keyboard
and mouse input, checked every few seconds. The app is signed ad hoc, so macOS
asks for the Accessibility permission again after each rebuild.

### Android

The phone app reports which app is on screen, and for how long. Android keeps
that record itself, so the app does not run in the background: every quarter
of an hour or so while the phone is on Wi-Fi, the system wakes it for a moment
to send what is new. Away from home the server does not answer and the time
simply waits (on the phone, for months if need be) until you are back.

```sh
make android        # needs a JDK and the Android SDK (JAVA_HOME, ANDROID_HOME)
adb install -r android/app/build/outputs/apk/debug/app-debug.apk
```

or copy the `.apk` to the phone and open it there. Then, in the app:

1. Tap **Allow usage access…** and switch it on for UsageTime. Without it
   Android does not tell the app anything.
2. Enter the **server address** as the phone reaches it on your network (for
   example `http://192.168.1.10:7878`), the **token** if the server has one,
   and tap **Save**. The server must listen on the network, not only on
   localhost: see [Several devices](#several-devices).
3. **Stats** opens the dashboard in the phone's browser, signed in with the
   token. **Sync now** sends at once instead of waiting for the next round.

What to expect: the app shows up in the dashboard as its own device, with the
package name as the app (`org.mozilla.firefox`) and the app's name as the
title; Android does not reveal page or window titles, nor whether a browser tab
is private. Time with the screen off or locked is not reported at all. The
first sync brings in up to a week of history. Because sending happens in
rounds, the phone's lane in the dashboard trails by up to a quarter of an hour.
"On Wi-Fi" means any unmetered network, not only yours: what keeps a
stranger's machine at the same address from learning anything is the token, as
described under [Several devices](#several-devices).

## Several devices

Start the server so other machines can reach it, with a token:

```sh
usagetime-server --bind 0.0.0.0:7878 --token "$(openssl rand -hex 16)"
```

On each device set `server_url` and `token` in the client settings. Every
device gets its own lane on the day timeline, and they are merged into one
combined lane: where devices overlap, being active anywhere beats being away
somewhere else, and the device whose window you focused most recently wins.

The token also protects a laptop or phone that leaves your network, where the
server's address may belong to somebody else's machine, perhaps one pretending
to be a UsageTime server. A client with a token never sends it. It encrypts
what it uploads with a key made from the token, so only your server can read
it, and it keeps the activity buffered until an answer comes back that is
encrypted the same way, which only a server that has the token can produce.
Use a long random token, as above: the protection is as strong as the token is
hard to guess. All clients and the server must be of a version that does this;
a client says so in its log (or, on Android, its status line) when the server
is too old.

What this does not cover: the dashboard and the rest of the API are plain
HTTP, so on your own network the token travels unencrypted whenever a browser
or script uses it, and someone who recorded an upload there could send it to
the server again (which can only put a span back to how it was then).
Without a token, uploads are not encrypted at all.

The server speaks plain HTTP. Across untrusted networks, put it behind a VPN
(WireGuard, Tailscale) or a TLS reverse proxy.

## Scoring productivity

Today's page is live: it redraws as soon as any device reports, usually within
a few seconds of you switching windows. **Just now** under the timeline lists
what you were doing most recently so you can score it on the spot, and **Last
hour** zooms the timeline to match.

Every activity has a score from **−2** (very distracting) to **+2** (very
productive). The day timeline is coloured red → green by score, with hatching
where you were away.

You never score single moments. Click a block on the timeline, or any score
chip in the tables, and choose what the score applies to:

- everything in that app,
- windows of that app whose title contains some text (the dialog suggests the
  site or project part of the title), or
- only that exact window title.

That becomes a rule, and it immediately re-scores all matching activity in the
past and applies to everything from then on. The most specific rule wins, which
is how the same site can count differently per browser:

| App | Title contains | Score |
|---|---|---|
| google-chrome | YouTube | +2 |
| firefox | YouTube | −2 |
| firefox | *(any)* | +1 |

The **Classify** page lists whatever still has no score, most time first.

### Automatic classification (optional)

In **Settings → Automatic classification** you can let a language model score
what your rules do not cover. It is given your rules as examples and a short
description of your work, and its suggestions are marked as such; your own
rules always override them. Use the Claude API, or any OpenAI-compatible
endpoint — including a local model through Ollama or LM Studio, in which case
nothing leaves your machine. Only app names and window titles are sent.

A custom endpoint that needs a key takes it in the same form. To keep the key
out of the database, set the connection in the server's environment instead; it
then takes precedence over the Settings page:

```sh
USAGETIME_AI_BASE_URL=http://10.0.0.2:4090/v1   # OpenAI-compatible API root
USAGETIME_AI_API_KEY=...                        # sent as "Authorization: Bearer"
USAGETIME_AI_MODEL=my-model
USAGETIME_AI_ENABLED=true
```

With an OpenAI-compatible endpoint the model name is a preference, not a
requirement: before classifying, the server asks the endpoint what it serves
(`GET <base>/models`). If the named model is not there, or no name is set, it
uses the one the endpoint has loaded, so swapping the model on a local server
does not stop classification. The server's log says when it does this.

The bundled systemd unit reads these from `~/.config/usagetime/server.env`.

## For agents

Point an agent at the MCP endpoint:

```sh
claude mcp add --transport http usagetime http://127.0.0.1:7878/mcp
```

or fetch a Markdown report written for a model's context:

```sh
curl "http://127.0.0.1:7878/api/v1/brief?date=yesterday"   # one day
curl "http://127.0.0.1:7878/api/v1/brief?days=7"           # a week
```

Everything the dashboard shows is also available as JSON. See
[docs/API.md](docs/API.md).

## Privacy

Window titles can be sensitive. Data goes only to the server you configure and
stays in `~/.local/share/usagetime/usagetime.db`. The client skips private
browser windows, and can hide titles by keyword and ignore apps entirely. If
you bind the server to anything other than `127.0.0.1`, set a token. With
automatic classification turned on, app names and window titles are also sent
to the model endpoint you chose.

## Limitations

- Browsers are told apart by app, and pages by window title. There is no URL
  capture, so two profiles of the *same* browser cannot be distinguished unless
  their titles differ. A browser extension client would fix this.
- The client only watches the focused window, so audio or video playing in the
  background is not attributed to anything.

## Development

```
crates/common   wire types shared by client and server
crates/client   tracker and privacy rules (platform independent) + Linux Wayland/X11 and macOS backends + tray
android/        the Android app
crates/server   SQLite storage, settings, rules, timeline merging, API, MCP, AI classifier
web/            dashboard (TypeScript + Preact + Vite), embedded into the server
docs/API.md     HTTP and MCP reference
```

```sh
make test                         # Rust tests + TypeScript type check
cd web && npm run dev             # UI with hot reload, proxies to :7878
node scripts/seed-demo.mjs URL    # fill a (throwaway) server with sample data
```

[CLAUDE.md](CLAUDE.md) has notes for AI coding agents working on this
repository.

A new platform client only needs to implement what `crates/client/src/linux`
does: describe the focused window to `privacy::apply` and pass the result, with
the idle state, to the `Tracker`, which handles span merging and buffering.

## License

[MIT](LICENSE)
