# AGENTS.md — Tomo

Instructions for coding agents (Claude Code and others) working on this repository.

## 1. Product

**Tomo** (友, "friend") is a Pomodoro timer built around the user's agenda.

- **Platforms:** Linux (Ubuntu first), Windows, macOS, Android.
- **Sync:** calendars and tasks from CalDAV servers (Nextcloud, Radicale, any RFC 4791 server), Google (Calendar + Tasks APIs) and Microsoft (Outlook calendar + To Do through Microsoft Graph).
- **Screens:** an agenda that shows today by default, a timer driven by the agenda's focus blocks, and write-back of completed pomodoros.
- **Identity:** sumi-e ink yokai mascots, one per theme. The tanuki is the default, and each one is animated per timer state.

## 2. Working rules

- **Language and style:** write code comments, docs, commit messages and replies in **English**. Be concise and direct. Technical docs use IEEE/research style (numbered references, precise terms).
- **Language and toolkit:** Rust everywhere. The UI is **Slint** (`.slint` files), and all logic is in Rust. The app ships no HTML, CSS or JS.
- **Before writing code:** read the relevant design screen (§4) and the agenda format spec (§6).
- **Change size:** keep changes small, and test each one (§9).
- **Secrets:** never commit them. OAuth client secrets, tokens and app passwords live in the OS keyring (`keyring` crate) or local env files ignored by git.
- **Dependencies:** don't add a crate without saying why in the PR or commit message. Prefer well-maintained crates.
- **When unsure:** if behaviour isn't covered here or in the design, ask the user. Don't guess.

## 3. Architecture (target)

```
tomo/
├─ crates/
│  ├─ tomo-core/        # domain: Block, Task, Session, TimerMachine, AgendaDay (no I/O)
│  ├─ tomo-format/      # parser/serializer for the "tomo:" agenda format (§6)
│  ├─ tomo-store/       # SQLite (rusqlite), local cache + outbox for offline edits
│  ├─ tomo-sync/        # providers: caldav, google, microsoft; sync engine
│  └─ tomo-app/         # Slint UI, platform glue (notifications, alarms, keyring)
├─ ui/                  # .slint files, one per screen + shared components
├─ assets/mascots/      # yokai loops (see §5.4)
└─ design/              # read-only snapshot of the design canvas (§4)
```

- **Async and HTTP:** `tokio` + `reqwest` (rustls).
- **Calendar data:** parse iCalendar with `icalendar` or an equivalent RFC 5545-correct crate. Preserve every property you don't understand.
- **Core is pure:** `tomo-core` has no network or file I/O, and is unit-tested.
- **Offline first:** the UI reads only from `tomo-store`, and sync runs in the background.

## 4. Design source of truth

- **Live canvas:** <https://claude.ai/artifact/ETZg2t86wdwuPkTtkLzRZJ>. It is private to the owner, so an agent can't fetch it with plain HTTP.
  - If this session has the claude-artifacts tools, read the canvas directly: slug `6cfc46aa-39c4-48bd-b2a3-125e4027c669`, files under `project/`. List them with `list_files`, then read them with `read_file`.
  - Otherwise use the snapshot in `design/screens/`. Ask the user to refresh it when the canvas changes.
- **What the files are:** each `*.dc.html` is an HTML/CSS prototype of one 390×844 phone screen. **Translate it to Slint. Never embed or port the HTML.** Reproduce the layout, spacing, type and colours closely.

| Screen | File | Notes |
|---|---|---|
| Timer · Focus | `Main.dc.html` | Interactive. Its script holds the reference timer state machine (§7) |
| Agenda · Day (default tab) | `Tasks.dc.html` | Today in time order: focus blocks with their tasks inside, meetings, "Anytime today" |
| Agenda · Overview | `Calendar.dc.html` | Reached by the Day/Overview switch. Month grid (dot = blocks, ring = tasks due), selected day's blocks, tasks coming up after it |
| Long break | `Break.dc.html` | End of a cycle, logged to the Focus log |
| Settings | `Settings.dc.html` | Accounts, timer defaults, **agent instruction** with a Copy button (§6.4), "Flag items off format" |
| Settings › Accounts | `Sync.dc.html` | Providers, collections on/off, write-back options |

Navigation is a bottom bar with three tabs: **Timer · Agenda · Settings**. There is no separate Tasks or Calendar tab.

## 5. Visual system

### 5.1 Colour

| Token | Hex | Use |
|---|---|---|
| ink | `#1A1A1A` | text, primary buttons, active state |
| bg | `#FFFFFF` | screen background |
| surface | `#F7F6F2` | grouped rows, meetings |
| track | `#F2F1EC` | segmented control track |
| text-2 | `#6B6B66` | secondary text, section labels |
| text-3 | `#8A8A85` | inactive tabs, done items |
| line | `#F0EFEA` | row separators |
| border | `#E4E3DE` | outlined buttons |
| accent-work | `#FFC83D` on `#FFF6DC` | "Work" project block |
| accent-thesis | `#8FA8FF` on `#EEF2FF` | second project |
| accent-home | `#7BC8A4` | third project |
| ok | `#3FA46A` / `#2F6B4C` | synced, logged |

- Project colours come from the calendar or list colour when the provider gives one.
- Every text colour must meet 4.5:1 contrast against its background.

### 5.2 Type

- **Typefaces:** Inter for the UI, JetBrains Mono for the agent-instruction block.
- **Scale:**
  - Timer digits: 104 px, weight 200, tabular figures.
  - Screen titles: 28 px, weight 600.
  - Body: 15 px. Meta text: 12 px.
  - Section labels: 12 px, weight 600, capitals, 1.5 px letter-spacing.

### 5.3 Shape and touch

- **Corners:** pills `999`; cards 18–24; small cards 16.
- **Touch targets:** at least 44 px.
- **Spacing:** screen side padding 20–24 px.
- **Decoration:** no gradients, no emoji, no left-border cards.

### 5.4 Mascots

- **Tanuki (default)**, in `assets/mascots/`: animated WebP, 600×400, 12 fps, looping. The paper is already lightened and the edges fade to white, so draw them on the white background with no frame.

| Timer state | Clip |
|---|---|
| Stopped / idle | `tanuki_idle.webp` |
| Focus running | `tanuki_focus.webp` |
| Short break | `tanuki_shortbreak.webp` |
| Long break | `tanuki_longbreak.webp` |
| Done | *(missing: show the idle clip until it exists)* |

- **Playback in Slint:** decode the frames once (the `image` crate's WebP animation decoder) into a `Vec<slint::Image>`. Swap frames with a `slint::Timer` at 83 ms. Pause playback when the window is hidden.
- **Planned yokai (clips pending):** Kitsune (amber `#F4B740`), Kappa (light blue `#8FD0F0`), Baku (lavender `#B8A6E8`), Moon rabbit (sakura `#F4A7B9`). The mascot code must be data-driven: theme → state → clip path.

## 6. Agenda format v1 (normative)

Tomo organises the agenda by reading one simple line on each event and task. The user's own AI agent writes items in this format, and Tomo must parse it **leniently** and write it back **exactly**.

### 6.1 Events = focus blocks

- **Title:** `<Project> · <Block name>`. The separator is ` · ` (U+00B7). ` - ` is also accepted.
- **First line of the description:** `tomo: work=<min> short=<min> long=<min> rounds=<n>`. Every key is optional; a missing key falls back to the user's timer defaults.
- **No `tomo:` line:** the event is a **meeting**. The timer pauses for its duration and the block shows "timer paused".

### 6.2 Tasks = to-dos

- **Title:** starts with a verb.
- **Due date (`DUE`):** the day the task appears in the agenda.
- **Project:** the list or collection name. On CalDAV, `CATEGORIES` overrides it.
- **First line of the notes / `DESCRIPTION`:** `tomo: est=<pomodoros> block="<Block name>"`.
  - `block` attaches the task to that day's block with the same block name, compared case-insensitively.
  - A task with no `block`, or with no matching block, shows under **Anytime today**.

### 6.3 Grammar

```
line   = "tomo:" *(SP pair)
pair   = key "=" value
key    = 1*(ALPHA / DIGIT / "_")
value  = 1*(VCHAR except DQUOTE / SP) / DQUOTE *(any char except DQUOTE) DQUOTE
```

- **Unknown keys:** keep them and round-trip them unchanged.
- **Malformed lines:** the item is flagged "off format" when that setting is on. Never drop data.

### 6.4 Agent instruction (copied from Settings)

The Copy button in Settings puts this exact text on the clipboard. Keep it in sync with the parser (one constant in `tomo-format`, used by both the UI and the tests):

```
You manage my agenda for the Tomo app.
Follow this format exactly.

EVENTS = focus blocks
- Title: "Project · Block name"
- Description, first line:
  tomo: work=50 short=10 long=20 rounds=4
- No tomo line = meeting (timer pauses).
- Never overlap two blocks.

TASKS = to-dos
- Title starts with a verb ("Write…").
- Due date = the day it must be done.
- List or category = the project.
- Notes, first line:
  tomo: est=2 block="Deep work"
- est = pomodoros; no block = anytime.
```

## 7. Timer behaviour

- **Phases:** `focus` → `short` → … → `long` after every `rounds` focus sessions, then back to `focus`. The defaults are 25 / 5 / 15 minutes and 4 rounds; a running block's `tomo:` values override them.
- **Controls:** start/pause toggle, reset (restarts the current phase), skip (moves to the next phase). The cycle-progress dots show completed / current / remaining focus sessions.
- **Agenda link:**
  - When a block starts, offer to start the timer on its first unfinished task.
  - When a block ends, stop after the current phase.
  - During a meeting, the timer is held.
- **Android:** the phase end must ring while the app is in the background. Use an exact alarm plus a notification, and keep doing so after a reboot.

## 8. Sync and write-back

- **CalDAV:**
  - Discover through `.well-known/caldav` (RFC 6764), then the principal, then the calendar home.
  - Read incremental changes with `sync-collection` (RFC 6578) and fall back to the ETag/ctag.
  - Write conditionally with `If-Match`. On `412`, refetch, merge (below), then retry.
- **Google:** Calendar API v3 plus Tasks API, with OAuth 2.0 PKCE on a loopback redirect (desktop) or a custom scheme (Android). Google Tasks has no categories, so the list is the project. Store the `tomo:` line as the first line of `notes`.
- **Microsoft:** Graph `/me/events` and `/me/todo/lists/{id}/tasks`. The `tomo:` line goes in the first line of `body.content`, in text format.
- **Write-back (each is a setting):**
  1. **Count pomodoros on tasks.** On CalDAV, use the `X-TOMO-POMO` property. On Google and Microsoft, use a `tomo:` key `done=<n>`.
  2. **Log sessions as events** in a "Focus log" calendar, marked free (`TRANSP:TRANSPARENT`).
- **Conflicts:** the server's text fields win. The pomodoro count is a per-device counter, merged by taking the maximum per device and then summing across devices, so no device loses counts. Show a one-line notice when a merge happened.
- **Rate limits:** back off on HTTP 429/503 and honour `Retry-After`.

## 9. Quality bar

- `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test --workspace` pass before every commit.
- `tomo-format` keeps golden tests for every example in §6, plus round-trip tests: parse → serialize gives the same text.
- Sync providers are tested against recorded fixtures. CalDAV also has an integration test against a local Radicale container.
- Each UI screen is checked against its design file at 390×844 before it's marked done.

## 10. Open items (ask before deciding)

- The **Done** state clip and the other yokai themes.
- Whether a task links to its block by block name (current) or by event UID.
- iOS support (not planned yet).
