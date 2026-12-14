# Publishing Tomo

How each channel is set up, and what only the owner can do (accounts, fees,
store forms). The plan and its reasoning are in
[distribution.md](distribution.md).

## 1. Identity

| Item | Value |
|---|---|
| Desktop app ID | `io.github.roo7690.Tomo` |
| Android application ID | `io.github.roo7690.tomo`. It can never change after the first Play upload. |
| Website | <https://roo7690.github.io/tomo/> (from `site/`) |
| Privacy policy | <https://roo7690.github.io/tomo/privacy.html> |
| Licence | GPL-3.0-or-later |

## 2. Releases (automatic)

Push a tag `vX.Y.Z` on `main`. The `Release` workflow then builds and
attaches these files to a GitHub Release:

| File | For |
|---|---|
| `tomo-linux-x86_64.deb`, `tomo-linux-x86_64.tar.gz` | Linux |
| `tomo-windows-x86_64.zip` | Windows |
| `tomo-android.apk` | Direct download (signed with the upload key) |
| `tomo-android.aab` | Google Play upload |
| `SHA256SUMS` | Checksums |

The website links to `releases/latest/download/<file>`, so do not rename
these files. The Android `versionCode` comes from the tag:
`X*10000 + Y*100 + Z`.

The workflow needs these repository secrets:
- `TOMO_GOOGLE_CLIENT_ID`, `TOMO_GOOGLE_CLIENT_SECRET`, and
  `TOMO_MICROSOFT_CLIENT_ID` when it exists.
- `ANDROID_KEYSTORE_BASE64`, `TOMO_KEYSTORE_PASSWORD`, `TOMO_KEY_ALIAS`,
  `TOMO_KEY_PASSWORD`.

The upload key lives only in `~/.config/tomo/tomo-upload.jks`, with its
passwords in `signing.env`. **Back up both files somewhere safe.** If you
lose the key, Google Play support must reset it. Play App Signing holds the
real app-signing key.

## 3. Google Play (owner)

1. Create a developer account at <https://play.google.com/console> (one-time
   fee). Personal accounts must verify their identity.
2. Create the app: name "Tomo", free, app (not game).
3. Store listing: copy the text and images from
   `fastlane/metadata/android/en-US/` (title, short and full description,
   icon, feature graphic, phone screenshots).
4. Policy forms:
   - Privacy policy URL: the link above.
   - **Data safety**: Tomo collects no data. Calendar data is processed on
     the device and sent only to the user's own calendar provider, at the
     user's request. There is no sharing, encryption in transit is yes
     (HTTPS), and data deletion is by removing the account in the app or
     uninstalling.
   - Ads: none. Content rating questionnaire: utility, no sensitive
     content. Target audience: 18+ (or 13+).
   - **Exact alarms** (`USE_EXACT_ALARM`): declare that the core function is
     a timer that must ring at the end of each pomodoro.
5. Testing: new personal accounts must run a **closed test with at least 12
   testers for 14 days** before production. Upload `tomo-android.aab` to the
   closed track and invite testers by email list.
6. Accept **Play App Signing** on the first upload.
7. After the 14 days, apply for production access and promote the release.

## 4. Microsoft Store (owner, then me)

1. Create a free individual developer account at
   <https://partner.microsoft.com/dashboard>.
2. Reserve the name "Tomo" (or a variant if it is taken).
3. In *Product identity*, copy the three values `Package/Identity/Name`,
   `Package/Identity/Publisher` and `Package/Properties/PublisherDisplayName`.
   Give them to me, and I will add an MSIX build to the Release workflow.
   The Store signs MSIX packages itself, which also removes the "unknown
   publisher" warning.
4. Store listing: reuse the Play text, use desktop screenshots, and link the
   privacy policy. Category: Productivity.
5. Submit the `.msix` from the release.

## 5. Google sign-in for everyone (owner)

While the OAuth consent screen is in **Testing**, only listed test users can
sign in with Google. To open it to everyone:

1. In Google Cloud › Google Auth Platform › Branding, set:
   - home page `https://roo7690.github.io/tomo/`
   - privacy policy `https://roo7690.github.io/tomo/privacy.html`
   - authorised domain `roo7690.github.io`
2. Prove you own the site in Google Search Console with a URL-prefix
   property for `https://roo7690.github.io/tomo/`. Use the HTML-file method:
   put the file in `site/` and push.
3. Publish the app. Calendar and Tasks are *sensitive* scopes, so Google
   reviews the app. Prepare a short video that shows the sign-in and how
   Tomo uses the calendar. A review takes a few days to a few weeks.

Microsoft sign-in needs the client ID described in the README (Microsoft
section) and no review for personal accounts.
