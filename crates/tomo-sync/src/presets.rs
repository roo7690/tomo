//! CalDAV services that need no setup beyond an app password, so users of
//! iCloud and of regional calendars (Korea, China, Russia) can connect
//! without knowing their server address. See `docs/calendar-coverage.md`
//! for the sources and the confidence of each entry.

/// One CalDAV service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalDavPreset {
    pub id: &'static str,
    /// Account name shown in Settings.
    pub name: &'static str,
    /// Who uses it (shown in the picker).
    pub audience: &'static str,
    /// Server URL; empty when each user has their own server.
    pub url: &'static str,
    pub user_hint: &'static str,
    pub password_hint: &'static str,
    /// One or two sentences on getting the password, and known limits.
    pub help: &'static str,
    /// Host fragment that identifies the service in a URL.
    pub host: &'static str,
}

pub const PRESETS: &[CalDavPreset] = &[
    CalDavPreset {
        id: "icloud",
        name: "iCloud",
        audience: "iPhone, iPad and Mac calendars",
        url: "https://caldav.icloud.com",
        user_hint: "Apple Account email",
        password_hint: "App-specific password",
        help: "Create an app-specific password at account.apple.com › Sign-In and Security. \
               Your regular password will not work. Reminders lists are not reachable by \
               CalDAV: use a Google, CalDAV or in-app list for tasks.",
        host: "icloud.com",
    },
    CalDavPreset {
        id: "nextcloud",
        name: "Nextcloud",
        audience: "Your own or your host's Nextcloud",
        url: "",
        user_hint: "Username",
        password_hint: "App password",
        help: "Enter your Nextcloud address. Create an app password in \
               Personal settings › Security › Devices & sessions.",
        host: "remote.php",
    },
    CalDavPreset {
        id: "fastmail",
        name: "Fastmail",
        audience: "Fastmail accounts",
        url: "https://caldav.fastmail.com",
        user_hint: "Fastmail email",
        password_hint: "App password",
        help: "Create an app password with calendar access in Settings › Privacy & Security.",
        host: "fastmail.com",
    },
    CalDavPreset {
        id: "naver",
        name: "Naver Calendar",
        audience: "Korea · 네이버 캘린더",
        url: "https://caldav.calendar.naver.com",
        user_hint: "Naver ID",
        password_hint: "Application password",
        help: "Turn on 2-step verification in your Naver account, then create an \
               application password. Your regular password will not work.",
        host: "naver.com",
    },
    CalDavPreset {
        id: "qq",
        name: "QQ Mail Calendar",
        audience: "China · QQ 邮箱日历",
        url: "https://dav.qq.com",
        user_hint: "QQ email address",
        password_hint: "Authorization code",
        help: "In QQ Mail settings, turn on CalDAV and generate an authorization code \
               (授权码). Use it as the password.",
        host: "dav.qq.com",
    },
    CalDavPreset {
        id: "feishu",
        name: "Feishu Calendar",
        audience: "China · 飞书日历 (may be read-only)",
        url: "https://caldav.feishu.cn",
        user_hint: "CalDAV username from Feishu",
        password_hint: "CalDAV password from Feishu",
        help: "In Feishu Calendar settings, open CalDAV sync to get a username and \
               password. Feishu may only allow reading: Tomo then shows your meetings \
               but saves blocks to another calendar.",
        host: "feishu.cn",
    },
    CalDavPreset {
        id: "yandex",
        name: "Yandex Calendar",
        audience: "Russia and CIS",
        url: "https://caldav.yandex.ru",
        user_hint: "Yandex login",
        password_hint: "App password",
        help: "Create an app password for calendars (CalDAV) in your Yandex ID security settings.",
        host: "yandex.ru",
    },
    CalDavPreset {
        id: "other",
        name: "Other CalDAV server",
        audience: "Radicale, Baïkal, Zimbra, mailbox.org, Posteo…",
        url: "",
        user_hint: "Username",
        password_hint: "Password or app password",
        help: "Enter the server address. Tomo finds your calendars through \
               .well-known/caldav.",
        host: "",
    },
];

pub fn preset(id: &str) -> Option<&'static CalDavPreset> {
    PRESETS.iter().find(|p| p.id == id)
}

/// The preset a server URL belongs to, by host.
pub fn preset_for_url(url: &str) -> Option<&'static CalDavPreset> {
    let lower = url.to_lowercase();
    PRESETS
        .iter()
        .find(|p| !p.host.is_empty() && lower.contains(p.host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_consistent() {
        for p in PRESETS {
            assert!(
                p.url.is_empty() || p.url.starts_with("https://"),
                "{}",
                p.id
            );
            if !p.url.is_empty() {
                assert_eq!(preset_for_url(p.url).map(|f| f.id), Some(p.id));
            }
            assert_eq!(preset(p.id), Some(p));
        }
        assert_eq!(
            preset_for_url("https://p42-caldav.icloud.com/123/calendars/").map(|p| p.id),
            Some("icloud")
        );
        assert_eq!(
            preset_for_url("https://cloud.example.com/remote.php/dav").map(|p| p.id),
            Some("nextcloud")
        );
        assert!(preset_for_url("http://127.0.0.1:5232").is_none());
    }
}
