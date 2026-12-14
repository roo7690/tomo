//! Platform glue: data paths, keyring, OAuth client configuration,
//! notifications, clipboard and opening URLs.

use std::path::PathBuf;

use tomo_sync::OAuthApps;
use tomo_sync::oauth::Client;

const KEYRING_SERVICE: &str = "tomo";

static DATA_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Sets the data directory (Android: the app's internal storage).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn set_data_dir(dir: PathBuf) {
    let _ = DATA_DIR.set(dir);
}

/// Directory for the database (created if missing).
pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("TOMO_DATA_DIR") {
        return PathBuf::from(dir);
    }
    if let Some(dir) = DATA_DIR.get() {
        return dir.clone();
    }
    #[cfg(not(target_os = "android"))]
    if let Some(d) = directories::ProjectDirs::from("app", "Tomo", "tomo") {
        return d.data_dir().to_path_buf();
    }
    PathBuf::from(".")
}

pub fn config_dir() -> PathBuf {
    if let Some(dir) = DATA_DIR.get() {
        return dir.clone();
    }
    #[cfg(not(target_os = "android"))]
    if let Some(d) = directories::ProjectDirs::from("app", "Tomo", "tomo") {
        return d.config_dir().to_path_buf();
    }
    PathBuf::from(".")
}

pub fn db_path() -> PathBuf {
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    dir.join("tomo.sqlite3")
}

/// An OAuth setting: the environment, then `<config dir>/oauth.env` (ignored
/// by git, never committed), then the value built into release builds.
fn setting(key: &str) -> Option<String> {
    let clean = |v: &str| Some(v.trim().trim_matches('"').to_owned()).filter(|v| !v.is_empty());
    if let Some(v) = std::env::var(key).ok().as_deref().and_then(clean) {
        return Some(v);
    }
    if let Ok(text) = std::fs::read_to_string(config_dir().join("oauth.env"))
        && let Some(v) = text
            .lines()
            .filter_map(|l| l.split_once('='))
            .find(|(k, _)| k.trim() == key)
            .and_then(|(_, v)| clean(v))
    {
        return Some(v);
    }
    // Release builds carry the project's client ids (CI secrets, or
    // oauth.env read by android/build.sh): people who download Tomo have no
    // oauth.env. For installed apps the "secret" is not confidential
    // (RFC 8252 §8.5); PKCE protects the exchange.
    let built = match key {
        "TOMO_GOOGLE_CLIENT_ID" => option_env!("TOMO_GOOGLE_CLIENT_ID"),
        "TOMO_GOOGLE_CLIENT_SECRET" => option_env!("TOMO_GOOGLE_CLIENT_SECRET"),
        "TOMO_MICROSOFT_CLIENT_ID" => option_env!("TOMO_MICROSOFT_CLIENT_ID"),
        _ => None,
    };
    built.and_then(clean)
}

/// OAuth clients from `TOMO_GOOGLE_CLIENT_ID`, `TOMO_GOOGLE_CLIENT_SECRET`
/// and `TOMO_MICROSOFT_CLIENT_ID`.
pub fn oauth_apps() -> OAuthApps {
    OAuthApps {
        google: setting("TOMO_GOOGLE_CLIENT_ID")
            .map(|id| Client::google(&id, setting("TOMO_GOOGLE_CLIENT_SECRET").as_deref())),
        microsoft: setting("TOMO_MICROSOFT_CLIENT_ID").map(|id| Client::microsoft(&id)),
    }
}

/// OS keyring (Secret Service, Keychain, Credential Manager).
pub struct Keyring;

#[cfg(not(target_os = "android"))]
impl tomo_sync::Secrets for Keyring {
    fn get(&self, key: &str) -> Option<String> {
        keyring::Entry::new(KEYRING_SERVICE, key)
            .ok()?
            .get_password()
            .ok()
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        keyring::Entry::new(KEYRING_SERVICE, key)
            .and_then(|e| e.set_password(value))
            .map_err(|e| format!("Keyring: {e}"))
    }

    fn delete(&self, key: &str) {
        if let Ok(e) = keyring::Entry::new(KEYRING_SERVICE, key) {
            let _ = e.delete_credential();
        }
    }
}

/// Registers the Android Keystore-backed store. Call once at startup, after
/// android-activity has set up the NDK context.
#[cfg(target_os = "android")]
pub fn init_android_keyring() -> Result<(), String> {
    let store = android_native_keyring_store::Store::new().map_err(|e| e.to_string())?;
    keyring_core::set_default_store(store);
    Ok(())
}

/// Android: SharedPreferences encrypted with a Keystore key.
#[cfg(target_os = "android")]
impl tomo_sync::Secrets for Keyring {
    fn get(&self, key: &str) -> Option<String> {
        keyring_core::Entry::new(KEYRING_SERVICE, key)
            .ok()?
            .get_password()
            .ok()
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        keyring_core::Entry::new(KEYRING_SERVICE, key)
            .and_then(|e| e.set_password(value))
            .map_err(|e| format!("Keystore: {e}"))
    }

    fn delete(&self, key: &str) {
        if let Ok(e) = keyring_core::Entry::new(KEYRING_SERVICE, key) {
            let _ = e.delete_credential();
        }
    }
}

static QUIET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Suppresses notifications (screenshot mode).
pub fn set_quiet(q: bool) {
    QUIET.store(q, std::sync::atomic::Ordering::Relaxed);
}

/// Shows a desktop notification without blocking the UI thread.
pub fn notify(summary: &str, body: &str) {
    if QUIET.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    #[cfg(not(target_os = "android"))]
    {
        let (s, b) = (summary.to_owned(), body.to_owned());
        std::thread::spawn(move || {
            let mut n = notify_rust::Notification::new();
            n.appname("Tomo").summary(&s).body(&b);
            #[cfg(all(unix, not(target_os = "macos")))]
            n.sound_name("complete")
                .urgency(notify_rust::Urgency::Critical);
            let _ = n.show();
        });
    }
    #[cfg(target_os = "android")]
    let _ = (summary, body);
}

/// The "Support Tomo" page (Buy Me a Coffee). Empty hides the Settings
/// row; set it to `https://buymeacoffee.com/<your page>`.
pub const SUPPORT_URL: &str = "https://buymeacoffee.com/roo7";

pub fn open_url(url: &str) {
    #[cfg(target_os = "linux")]
    let cmd = ("xdg-open", vec![url]);
    #[cfg(target_os = "macos")]
    let cmd = ("open", vec![url]);
    #[cfg(target_os = "windows")]
    let cmd = ("cmd", vec!["/C", "start", "", url]);
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        let _ = std::process::Command::new(cmd.0).args(cmd.1).spawn();
    }
    #[cfg(target_os = "android")]
    if android_open_url(url).is_err() {
        notify("Could not open the browser", url);
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "windows",
        target_os = "android"
    )))]
    let _ = url;
}

/// `context.startActivity(new Intent(ACTION_VIEW, Uri.parse(url)))`.
#[cfg(target_os = "android")]
fn android_open_url(url: &str) -> jni::errors::Result<()> {
    use jni::objects::{JObject, JValue};
    let ctx = ndk_context::android_context();
    // SAFETY: android-activity sets a valid VM and activity for the process.
    let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }?;
    let mut env = vm.attach_current_thread()?;
    let context = unsafe { JObject::from_raw(ctx.context().cast()) };
    let result = (|| {
        let jurl = env.new_string(url)?;
        let uri = env
            .call_static_method(
                "android/net/Uri",
                "parse",
                "(Ljava/lang/String;)Landroid/net/Uri;",
                &[JValue::Object(&jurl)],
            )?
            .l()?;
        let action = env.new_string("android.intent.action.VIEW")?;
        let intent = env.new_object(
            "android/content/Intent",
            "(Ljava/lang/String;Landroid/net/Uri;)V",
            &[JValue::Object(&action), JValue::Object(&uri)],
        )?;
        // FLAG_ACTIVITY_NEW_TASK
        env.call_method(
            &intent,
            "addFlags",
            "(I)Landroid/content/Intent;",
            &[JValue::Int(0x1000_0000)],
        )?;
        env.call_method(
            &context,
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[JValue::Object(&intent)],
        )?;
        Ok(())
    })();
    // No browser: ActivityNotFoundException is pending; clear it.
    if result.is_err() && env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    result
}

/// Clipboard. The handle is kept alive: on X11 the content is served by the
/// owning process.
pub struct Clipboard {
    #[cfg(not(target_os = "android"))]
    inner: Option<arboard::Clipboard>,
}

impl Clipboard {
    pub fn new() -> Self {
        Self {
            #[cfg(not(target_os = "android"))]
            inner: arboard::Clipboard::new().ok(),
        }
    }

    pub fn set(&mut self, text: &str) -> bool {
        #[cfg(not(target_os = "android"))]
        {
            self.inner
                .as_mut()
                .is_some_and(|c| c.set_text(text.to_owned()).is_ok())
        }
        #[cfg(target_os = "android")]
        {
            let _ = text;
            false
        }
    }
}
