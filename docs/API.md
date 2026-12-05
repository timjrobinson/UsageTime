# UsageTime API

Everything the dashboard shows is available over HTTP, plus Markdown reports
written for language models and an MCP endpoint.

- Base URL: `http://<host>:7878`
- If the server was started with `--token`, send `Authorization: Bearer <token>`
  (or `?token=<token>`). `GET /api/v1/status` and `GET /api/v1/docs` are always open.
- The dashboard takes a token from its own address: opened at
  `http://<host>:7878/#token=<token>` (percent-encoded) it stores the token in
  the browser and removes it from the address bar. The clients' **Stats** menu
  item uses this. A fragment is not sent to the server, so it stays out of logs.
- Times are Unix milliseconds (UTC). Durations are seconds.
- Productivity scores: `-2` very distracting, `-1` distracting, `0` neutral,
  `1` productive, `2` very productive, `null` not scored yet.
- `by_score` arrays are seconds per bucket: `[-2, -1, 0, +1, +2, unscored]`.
- `pulse` is 0–100: 100 = all active time very productive, 50 = neutral,
  0 = all very distracting. Unscored time counts as neutral.

Common query parameters:

| Parameter | Meaning |
|---|---|
| `date` | `YYYY-MM-DD`, `today` or `yesterday` (default `today`) |
| `from`, `to` | First / last day of a range (`to` defaults to today) |
| `days` | Instead of `from`: the last N days ending at `to` (default 7) |
| `tz` | IANA time zone used to cut days, e.g. `Europe/London`. Defaults to the server setting, then the server's own zone |
| `format=md` | On `/day` and `/range`: return the Markdown report instead of JSON |

## For agents

### `GET /api/v1/brief`

A Markdown report meant to be dropped into a model's context. Without range
parameters it covers one day: totals, productivity pulse, top apps, top window
titles, and a timeline of sessions in local time. With `from`/`to`/`days` it
covers a range: one row per day plus top apps and activities.

```sh
curl "http://127.0.0.1:7878/api/v1/brief?date=yesterday"
curl "http://127.0.0.1:7878/api/v1/brief?days=7"
```

### MCP: `POST /mcp`

A stateless [Model Context Protocol](https://modelcontextprotocol.io) server
(Streamable HTTP). Tools:

| Tool | Purpose |
|---|---|
| `get_day` | The day report (`date`, `tz`) |
| `get_range` | Per-day totals and top apps for a range (`from`, `to`, `days`, `tz`) |
| `search_activities` | Time spent on apps/titles matching `query` (`days`, `unscored_only`, `limit`) |
| `list_rules` | The user's classification rules |
| `set_rule` | Create/update a rule (`app`, `title_contains`, `score`, `category`) |

```sh
claude mcp add --transport http usagetime http://127.0.0.1:7878/mcp
```

## Reading data

### `GET /api/v1/day`

One local day in full.

- `merged`: the single cross-device timeline, a list of `{s, e, afk, aid, dev}`
  segments. `aid` is an activity id (see `activities`), `dev` an index into
  `devices`. Where devices overlap, an active device beats an AFK one, and the
  device whose window was focused most recently wins.
- `lanes`: the same, per device, without merging.
- `activities`: every `(app, title)` seen that day with `secs`, `score`,
  `category`, `source` (`rule` or `ai`) and `rule_id`.
- `apps`, `categories`: totals with `by_score`.
- `hours`: 24 `by_score` arrays, one per hour of the day.
- Totals: `active_secs`, `afk_secs`, `productive_secs`, `neutral_secs`,
  `distracting_secs`, `unscored_secs`, `by_score`, `pulse`, `first_active`,
  `last_active`, `app_switches`.

### `GET /api/v1/changes?since=<version>`

Long poll for live views. Without `since` it returns `{"version": N}` at once.
With `since` it answers as soon as the data is no longer at that version (a
client reported, a rule changed, the classifier ran), or after 25 quiet seconds
with the version unchanged. Call it again with the version you got back.

### `GET /api/v1/range`

Totals for the whole range, `days` (one entry per day with the same totals and
`hours` as above), `apps`, `categories`, top `activities`, and `heatmap`
(active seconds by weekday `0 = Monday` and hour; divide by `weekday_counts`
for an average).

### `GET /api/v1/activities?q=&days=30&unscored=1&limit=100`

Search activities by app or window title, most time first.

### `GET /api/v1/devices`, `GET /api/v1/categories`

## Classification

A rule matches an `app` (window class, case-insensitive), a `title`
(`mode: "contains"` or `"exact"`, case-insensitive), or both, and assigns a
`score` and optional `category`. The most specific matching rule wins: exact
title > title contains > whole app; app-scoped beats any-app; longer text beats
shorter. Saving a rule re-scores all matching past activity immediately.

| Request | Purpose |
|---|---|
| `GET /api/v1/rules` | List rules with how many activities each decides |
| `POST /api/v1/rules` | Create, or update the rule with the same matcher |
| `PUT /api/v1/rules/{id}` | Replace a rule |
| `DELETE /api/v1/rules/{id}` | Delete a rule |
| `POST /api/v1/ai/run` | Ask the configured model to classify unscored activities now |

```sh
# YouTube is work in Chrome and a distraction in Firefox:
curl -X POST http://127.0.0.1:7878/api/v1/rules -H 'content-type: application/json' \
  -d '{"app":"google-chrome","title":"YouTube","score":2,"category":"Playtesting"}'
curl -X POST http://127.0.0.1:7878/api/v1/rules -H 'content-type: application/json' \
  -d '{"app":"firefox","title":"YouTube","score":-2,"category":"Entertainment"}'
```

## Writing a client

A client is anything that can POST JSON. Send spans whenever convenient;
re-sending a span with the same `start` and a later `end` extends it, so the
open span can be sent repeatedly to keep the dashboard live.

### `POST /api/v1/ingest`

```json
{
  "device": { "id": "a-stable-unique-id", "name": "pixel", "platform": "android" },
  "events": [
    { "start": 1796097621916, "end": 1796097686907, "kind": "active", "app": "org.mozilla.firefox", "title": "Rust docs" },
    { "start": 1796097686907, "end": 1796098286907, "kind": "afk" }
  ]
}
```

- `(device.id, start)` identifies a span; the request is idempotent.
- `kind` is `active` (with `app` and `title`) or `afk`.
- Spans from one device should not overlap each other. Spans from different
  devices may overlap freely; the server resolves that.
- A device that moves between networks should make sure it is talking to its
  server before sending the token: `GET /api/v1/status` needs none and answers
  `{"name": "usagetime-server", ...}`. The bundled clients do this whenever
  the server has not answered in the last minute or so.

## Settings

`GET /api/v1/settings`, `PUT /api/v1/settings` — default time zone and the
optional AI classifier (`ai.enabled`, `ai.provider` = `anthropic` | `openai`,
`ai.base_url`, `ai.model`, `ai.api_key`, `ai.about_me`). The API key is
write-only. Fields listed in `ai.from_env` are fixed by the server's
`USAGETIME_AI_*` environment variables (see `usagetime-server --help`) and
ignore what is saved here.
