package app.tomo

import android.Manifest
import android.app.NativeActivity
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.os.FileObserver

/**
 * The Rust app runs in NativeActivity (crates/tomo-app, `android_main`).
 * This subclass keeps Android in step with it: it watches the file the app
 * writes, then redraws the widget and reschedules the phase-end alarm.
 */
class TomoActivity : NativeActivity() {
    private var watcher: FileObserver? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        PhaseAlarms.ensureChannel(this)
        // Android 13+: notifications need the user's consent.
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        }
        // The app writes a temp file and renames it: MOVED_TO.
        @Suppress("DEPRECATION")
        watcher = object : FileObserver(filesDir.path, MOVED_TO or CLOSE_WRITE) {
            override fun onEvent(event: Int, path: String?) {
                if (path == GlanceWidget.FILE) {
                    PhaseAlarms.sync(applicationContext)
                    GlanceWidget.refresh(applicationContext)
                }
            }
        }.also { it.startWatching() }
    }

    override fun onStop() {
        super.onStop()
        PhaseAlarms.sync(applicationContext)
        GlanceWidget.refresh(applicationContext)
    }

    override fun onDestroy() {
        watcher?.stopWatching()
        watcher = null
        super.onDestroy()
    }
}
