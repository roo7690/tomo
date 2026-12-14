# tomo

Tomo (友, "friend") is a Pomodoro timer built around your agenda. It reads focus
blocks and tasks from CalDAV, Google and Microsoft, and writes completed
pomodoros back. See `AGENTS.md` for the full specification.

## Build and run

```sh
cargo run --release -p tomo-app
```

- Rust (edition 2024) and a C compiler are needed. SQLite is bundled.
- On Linux, fontconfig is loaded at runtime (`dlopen`), so no `-dev` package is required.
- Data lives in the platform data directory (`~/.local/share/tomo` on Linux).
  Set `TOMO_DATA_DIR` to use another directory.

### Install on Linux (current user)

```sh
cargo build --release -p tomo-app
packaging/linux/install-user.sh   # binary, icon and desktop entry in ~/.local
```

The icon is generated: `scripts/make-icon.py` writes `assets/icon/tomo.svg`,
and `scripts/render-icon.sh` renders the PNG sizes and `tomo.ico`.

## Accounts

- **CalDAV** (Nextcloud, Radicale, …): server URL, user name and an app password.
  The password is stored in the OS keyring.
- **Google / Microsoft** need OAuth client IDs. Put them in the environment or in
  `<config dir>/oauth.env` (`~/.config/tomo/oauth.env` on Linux), which is never committed:

  ```
  TOMO_GOOGLE_CLIENT_ID=...
  TOMO_GOOGLE_CLIENT_SECRET=...   # Google "Desktop app" clients ship a non-confidential secret
  TOMO_MICROSOFT_CLIENT_ID=...
  ```

  Register the loopback redirect `http://127.0.0.1` for both providers.

## Planning with or without an agent

Tomo reads one agenda format (`AGENTS.md` §6). An AI agent can write it
(Settings › Copy instruction), or you can plan in the app:

- **Agenda › +** (Day: today; Overview: the selected day) adds a focus block
  or a task.
- The pencil on a block or task opens it for editing. On the Timer screen,
  tap the task or the block line to change it while you work.
- Timer values (focus, breaks, rounds) and the pomodoro estimate are optional.
  A block without its own values uses your timer defaults. Edits to the
  running block apply to the phases not started yet.
- Blocks may overlap other blocks and meetings; the editor lists what a block
  overlaps. When blocks overlap, the one that started last drives the timer.
- A meeting pauses the timer. Press play to run a pomodoro through it anyway;
  the meeting stays on the Timer screen until it ends.

Edits are saved on the device first and synced in the background. They are
written as a normal calendar event or task with a `tomo:` line, so your agent
sees them and you see what the agent writes. On a conflict, your edit is
applied on top of the server's latest copy, and properties Tomo does not edit
are kept. CalDAV repeating events are read-only in Tomo; edit those in your
calendar app.

## Mini timer, tray and widget

The timer and today's agenda are also shown outside the main window. All three
views below use the same data as the app (`tomo-core` glance).

- **Mini timer (desktop).** Press the picture-in-picture button in the title
  bar. A small window stays on top and shows the time left, play/pause, skip,
  and the rest of today. Double-click its bar, or press its arrow button, to
  go back to the full window.
- **Tray (desktop).** The tray icon has a menu: status, start or pause, skip,
  mini timer, open, quit. Clicking the icon opens the mini timer. On GNOME
  this needs the AppIndicator extension; Ubuntu enables it by default. On
  macOS the time also shows next to the icon.
- **Home-screen widget (Android).** It shows the timer and today's agenda in
  a list that scrolls. The countdown keeps running while Tomo is closed.
  Tapping the widget opens Tomo.

## Android

```sh
rustup target add aarch64-linux-android x86_64-linux-android
cargo install cargo-ndk
android/build.sh            # debug APK; `release` for a release build
```

This needs the Android SDK with NDK 28 (`ANDROID_HOME`, default
`~/Android/Sdk`) and Gradle 9 (`GRADLE`, default `gradle` on the `PATH`). The
Rust app runs as a NativeActivity. The widget is a small Kotlin provider in
`android/app/src/main/kotlin/`. It reads `glance.json`, which the app writes
to its private storage.

- **Accounts:** passwords and tokens are stored in the Android Keystore.
  `build.sh` builds the OAuth client IDs into the app from
  `~/.config/tomo/oauth.env` (or `TOMO_OAUTH_ENV`). Sign-in opens the browser
  and comes back to Tomo through the same loopback address as on desktop.
- **Phase-end alarm:** when a phase ends, an exact alarm posts a
  notification, even while Tomo is closed, and it is set again after a
  reboot. The app lists the next phase ends in `glance.json`, so alarms keep
  ringing for about three cycles without the app. Android 13 and later ask
  for permission to show notifications the first time Tomo opens.

## Companions (themes)

Settings › Companion picks the yokai: Tanuki, Kitsune, Kappa, Baku or Moon rabbit.
Each one has its own animations and accent colour. The clips are in
`assets/mascots/`. To regenerate them from the source videos, run
`scripts/convert-mascots.sh <yokai>…` (needs ffmpeg with libwebp).

## Tests

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace
```

The CalDAV integration test runs against a local Radicale server:

```sh
scripts/radicale.sh            # starts Radicale in docker on 127.0.0.1:5232
TOMO_RADICALE_URL=http://127.0.0.1:5232 cargo test -p tomo-sync --test radicale
```

## Screenshots

`tomo --screenshot <dir>` renders every screen offscreen at 390×844 with demo
data. Nothing goes to the network or the keyring. Use it to compare the screens
with `design/screens/`.
