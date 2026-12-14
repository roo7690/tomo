# Where users keep their calendar — coverage plan

Status: December 2026. Reliable per-country market shares for calendar apps
are not published; the conclusions below combine phone OS share, platform
defaults and provider documentation. Entries marked *unverified* come from
third-party guides only and must be tested with a real account.

## 1. Findings

1. **The phone decides the calendar.** Most people use the calendar that
   ships with their phone: Google Calendar on Android, Apple Calendar backed
   by iCloud on iPhone. Google Calendar is the largest service worldwide [1].
2. **iPhone-heavy markets need iCloud.** In Japan iOS holds roughly 60 % of
   mobile use in 2026 [2]; it is also strong in North America, Western Europe
   and Australia [1]. iCloud calendars speak CalDAV with an app-specific
   password [3], [4], so Tomo supports them through its CalDAV provider.
   Limit: Reminders lists live in a separate Apple service and are not
   reachable through CalDAV [3], so iPhone users need another task list.
3. **Outlook.com is a minority consumer calendar.** Microsoft is strong at
   work, but work tenants often block third-party calendar apps through admin
   consent. Registering an app for personal accounts is possible on the free
   Entra tier [5]. Keep Microsoft, but do not prioritise it.
4. **Korea:** Naver Calendar is widely used and offers CalDAV at
   `caldav.calendar.naver.com` with an application password after 2-step
   verification [6] (*unverified*, blog source). TimeTree (Japan, Korea,
   Taiwan; tens of millions of users [1], [7]) closed its public API in
   December 2023 [8] (*secondhand*), so it cannot be synced.
5. **China:** Google is unavailable. Users rely on phone-vendor calendars
   (Huawei, Xiaomi, OPPO, vivo — no public API), WeChat/QQ, and work suites.
   Reported CalDAV endpoints: QQ Mail `dav.qq.com` with an authorization code,
   Feishu `caldav.feishu.cn` (possibly read-only; its server omits
   `calendar-data` in REPORT answers), DingTalk `calendar.dingtalk.com` [9],
   [10] (*all unverified*). DingTalk is not offered until confirmed.
6. **Self-hosters and privacy users:** Nextcloud, Radicale, Fastmail,
   mailbox.org, Posteo, Yandex — all CalDAV.

## 2. What Tomo does now

| User | Path in Tomo |
|---|---|
| Android, Gmail | Google (OAuth) |
| iPhone, Mac | iCloud preset (CalDAV, app-specific password); tasks in Google, CalDAV or in-app |
| Outlook.com, Microsoft 365 | Microsoft (OAuth), when the organisation allows it |
| Korea | Naver Calendar preset |
| China | QQ Mail and Feishu presets (Feishu may be read-only: meetings shown, blocks saved elsewhere) |
| Russia, CIS | Yandex preset |
| Self-hosted, privacy | Nextcloud preset, Fastmail preset, any CalDAV server |

Code: `crates/tomo-sync/src/presets.rs` (one table; the account sheet and
account names read it). The CalDAV client falls back to one `GET` per item
when a server leaves `calendar-data` out of `calendar-multiget` answers.

## 3. Next steps (proposed)

1. **"On this device" calendar.** A local account with no server, so people
   with no supported calendar (TimeTree, vendor calendars, locked-down work
   accounts) can still plan in the app. Agents cannot reach it.
2. **Read-only calendar subscription (`.ics` URL).** Nearly every service
   publishes one (Outlook, Google secret address, school and team
   calendars). Shows meetings so the timer pauses; Tomo never writes to it.
3. **Test each preset with a real account** and turn *unverified* entries
   into verified ones; drop any that fail.
4. **Android:** the system calendar provider (`CalendarContract`) exposes
   every calendar synced on the phone (Samsung, Huawei, Xiaomi, TimeTree's
   device sync if enabled), which would cover vendor calendars in China.

## References

[1] Dataintelo, "Calendar Applications Market Report 2025–2034," https://dataintelo.com/report/calendar-applications-market (market estimates; methodology not public).
[2] StatCounter, "Mobile Operating System Market Share Japan," https://gs.statcounter.com/os-market-share/mobile/japan.
[3] 2Do, "Sync with iCloud CalDAV," https://www.2doapp.com/docs/ios/sync-with-icloud-caldav.
[4] DAVx⁵, "Tested with iCloud," https://davx5.com/tested-with/icloud.
[5] Microsoft Learn, "Register an application with the Microsoft identity platform," https://learn.microsoft.com/en-us/graph/auth-register-app-v2.
[6] Extreme Manual, "Connecting Naver Calendar to the iPhone calendar" (in Korean), https://extrememanual.net/41175.
[7] Wikipedia, "TimeTree," https://en.wikipedia.org/wiki/TimeTree.
[8] TimeTree MCP (third-party, unofficial), https://lobehub.com/mcp/ap311036-timetree-mcp.
[9] YYNote, "How to sync calendars: WeCom, DingTalk, Feishu," https://www.yynote.net/en/news/010-how-to-sync-calendar/.
[10] noctalia issue #5680, "CalDAV sync returns 0 events on servers that omit calendar-data (Feishu/Lark)," https://github.com/noctalia-dev/noctalia/issues/5680.
