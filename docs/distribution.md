# Tomo — Distribution and promotion plan

Status: proposal, December 2026. Store rules change often: every fee, limit
and policy below must be re-checked against the cited source before
submission.

## 1. Current state

| Item | State |
|---|---|
| Linux desktop | Builds; `.desktop` file and icon set in `packaging/linux/` |
| Windows | Built by the Release workflow (`.zip`); not tested on Windows yet. macOS not built |
| Android | APK/AAB via `android/build.sh`; widget, phase-end alarm, Keystore secrets. Not tested on a device yet |
| Binary size | ~90 MB release, mostly the embedded mascot WebP clips |
| Licence | GPL-3.0-or-later (decided 2026-12-14) |
| App ID | `io.github.roo7690.Tomo`; Android `io.github.roo7690.tomo` (decided 2026-12-14) |
| Google OAuth | Client in *Testing* mode |

## 2. Decisions to take first

Items 1, 2 and 4 are done: see [publishing.md](publishing.md). Item 3 is
still open.

1. **Licence.** Open source (e.g. GPL-3.0 or MIT/Apache-2.0 for the code) opens
   F-Droid and Flathub's "verified" path and fits the privacy pitch. The
   mascot art can stay under a separate, non-commercial licence (e.g.
   CC BY-NC-ND 4.0) so forks cannot resell the yokai.
2. **App ID.** It must be a domain or code host you control, because Flathub
   verifies it [1] and Android package names are permanent [2]. Either buy
   the domain behind `app.tomo` or switch now to `io.github.roo7690.Tomo`.
   Use the same ID everywhere (desktop file, Flatpak, MSIX, Android package).
3. **Name check.** "Tomo" is short and likely already used in the stores;
   search the Play Store, Microsoft Store and Flathub, and consider a store
   name such as "Tomo — Pomodoro agenda" while keeping "Tomo" in the app.
4. **Home page and privacy policy.** Required by Google Play [3] and by Google
   OAuth verification [4]. A single static page on your domain is enough:
   what Tomo reads (calendars, tasks), where it is stored (device only, OS
   keyring), no analytics, no ads, how to delete data.

## 3. Release pipeline (all platforms)

- **Version.** SemVer tags `vX.Y.Z` on `main`; `CHANGELOG.md` per release.
- **CI.** GitHub Actions matrix (Linux, Windows, macOS, Android) runs §9 of
  AGENTS.md (`fmt`, `clippy -D warnings`, tests), then builds artefacts on
  tags and attaches them to a GitHub Release.
- **Secrets.** OAuth client IDs (and Google's non-confidential desktop
  secret) are injected at build time from CI secrets into `oauth.env`
  defaults, never committed. Signing keys live only in CI secrets.
- **Size.** Before the first public release, re-encode the mascot clips
  (lower quality WebP, or load them from files next to the binary instead of
  `include_bytes!`); target < 40 MB.

## 4. Desktop

### 4.1 Linux — Flathub first

| Channel | Why | Notes |
|---|---|---|
| **Flathub** | Main Linux app store, appears in GNOME Software / KDE Discover, sandboxed updates | Needs a manifest (`rust` SDK extension, `flatpak-cargo-generator` for offline crates), AppStream metainfo with screenshots, verified app ID [1]. Sandbox permissions: network, `org.freedesktop.secrets` (keyring), notifications |
| GitHub Releases | Direct download | `.AppImage` and `.deb` built with `cargo-packager` or `cargo-deb` |
| Snap Store | Ubuntu users | Optional, after Flathub |

### 4.2 Windows

| Channel | Why | Notes |
|---|---|---|
| **Microsoft Store (MSIX)** | Store signs the package: no SmartScreen warning, no code-signing certificate to buy | Partner Center account [5]; Rust app packaged as MSIX (e.g. `cargo-packager`). Check the current individual-developer fee [5] |
| winget | Power users | Manifest PR to `microsoft/winget-pkgs`, pointing at the signed installer |
| GitHub Releases | Direct download | Unsigned `.exe` triggers SmartScreen; sign with Azure Trusted Signing or an OV certificate if offered here |

### 4.3 macOS (later)

Apple Developer Program (yearly fee) is required for signing and
notarization; unsigned apps are blocked by Gatekeeper [6]. Ship a notarized
`.dmg` on GitHub Releases and a Homebrew cask; Mac App Store only if demand
appears. Lowest priority: AGENTS.md lists macOS, but Linux, Windows and
Android come first.

### 4.4 Desktop updates

Store channels update themselves. GitHub builds check the latest release
tag at most once a day and show a one-line "Update available" in Settings;
never auto-download.

## 5. Android

### 5.1 Work needed before any release

1. **Build.** Slint's Android backend (`android-activity`) packaged as an AAB;
   a small Gradle wrapper (cargo-ndk) is the most store-friendly route [7].
2. **Background ringing (AGENTS.md §7).** Exact alarm + notification channel,
   re-armed on `BOOT_COMPLETED`. Permissions: `POST_NOTIFICATIONS`,
   `SCHEDULE_EXACT_ALARM` (user-granted; denied by default on Android 14+),
   `RECEIVE_BOOT_COMPLETED`. `USE_EXACT_ALARM` is reserved for alarm-clock and
   calendar apps and needs a policy declaration [8]; prefer
   `SCHEDULE_EXACT_ALARM` with an in-app explanation.
3. **Google sign-in on Android.** Google restricts custom URI schemes and
   loopback redirects for Android OAuth clients [9]; verify the allowed
   flow (Android client with package name + SHA-1, or the Authorization API)
   before building it, as this may change AGENTS.md §8's "custom scheme".
4. **Keyring.** Android Keystore-backed storage for tokens.

### 5.2 Channels

| Channel | Notes |
|---|---|
| **Google Play** | One-time developer registration fee. New personal accounts must run a **closed test with a minimum number of testers for 14 days** before production access [3]; recruit them early (friends, r/androidapps beta threads). Upload AAB, Play App Signing, Data safety form (calendar data, on-device, no sharing), target the required API level |
| **F-Droid** | Only if the code is open source and builds from source with no proprietary dependencies; good fit for the privacy audience |
| GitHub Releases | Signed APK for sideloading and Obtainium users |

## 6. Account providers (blocking for public use)

- **Google.** Calendar and Tasks scopes are *sensitive*. In *Testing* mode
  only listed test users can sign in and refresh tokens expire after 7 days
  [4]. Before launch: OAuth consent screen in production, verified domain,
  home page, privacy policy, and a demo video of the sign-in and of each
  scope in use; verification takes days to weeks. Start it during the
  Android closed test.
- **Microsoft.** Register a multi-tenant + personal-accounts app; add
  publisher verification (needs a Microsoft Partner ID) to remove the
  "unverified" label [10].
- **CalDAV.** No approval needed: it is the zero-friction path to mention
  first for self-hosters (Nextcloud, Radicale).

## 7. Promotion

### 7.1 Positioning

One sentence: **"A Pomodoro timer that runs your calendar — plan with your
AI agent or by hand, focus with a yokai companion."** Three proof points:
agenda-driven timer, agent-ready format (copy the instruction), private
(no account, no ads, no tracking, CalDAV-friendly).

### 7.2 Assets (reuse what exists)

- Store screenshots from `tomo --screenshot` (390×844 phone frames already
  match store ratios); add captions on top.
- A 20–30 s screen recording: agent writes the plan → Tomo shows the day →
  block starts → tanuki focuses → long break.
- The yokai art as the brand: one image per companion for social posts.
- Landing page: hero clip, the three proof points, download badges, the
  agent instruction with a copy button, privacy statement, support link.

### 7.3 Launch sequence

| When | Action |
|---|---|
| Closed test (≥ 14 days) | Testers from your circle and r/androidapps; fix crashes; collect 3–5 quotes |
| Launch week | Flathub + Microsoft Store + Play production on the same day; post "Show HN: Tomo — a Pomodoro timer your AI agent can plan"; Reddit: r/pomodoro, r/productivity, r/selfhosted (CalDAV angle), r/rust (Rust + Slint UI) — follow each sub's self-promotion rules |
| Following weeks | Product Hunt launch; listing on AlternativeTo (as an alternative to Forest, Focus To-Do, Pomofocus); submit to Slint's showcase and *This Week in Rust*; Nextcloud forum post for the CalDAV integration |
| Ongoing | Short devlog posts per companion release (kitsune, kappa, baku, moon rabbit); French localisation as a second launch moment for francophone communities |

### 7.4 Measurement without tracking

No in-app analytics (it would break the privacy promise). Measure with store
consoles (installs, ratings, crashes), GitHub release download counts,
landing-page server logs, and Buy Me a Coffee supporters.

## 8. Suggested order

1. Licence, app ID, name check, home page + privacy policy (§2).
2. CI release pipeline and size reduction (§3).
3. Flathub + GitHub Releases (Linux), then Microsoft Store (Windows).
4. Android build and alarms (§5.1), start Google OAuth verification (§6).
5. Play closed test → production; F-Droid if open source.
6. Coordinated launch (§7.3); macOS afterwards.

## References

[1] Flathub, "Requirements" and "Verification," docs.flathub.org.
[2] Android Developers, "Configure the app module — Set the application ID," developer.android.com.
[3] Google Play Console Help, "App testing requirements for new personal developer accounts" and "Prepare your app for review," support.google.com/googleplay/android-developer.
[4] Google for Developers, "OAuth App Verification Help Center" and "Using OAuth 2.0 to Access Google APIs — Refresh token expiration," developers.google.com/identity.
[5] Microsoft Learn, "Open a developer account in Partner Center" and "Publish MSIX apps," learn.microsoft.com/windows/apps/publish.
[6] Apple Developer, "Notarizing macOS software before distribution," developer.apple.com.
[7] Slint, "Android platform guide," docs.slint.dev.
[8] Google Play Console Help, "Use of exact alarm permissions," support.google.com/googleplay/android-developer.
[9] Google for Developers, "OAuth 2.0 for Mobile & Desktop Apps — Redirect methods," developers.google.com/identity/protocols/oauth2/native-app.
[10] Microsoft Learn, "Publisher verification," learn.microsoft.com/entra/identity-platform.
