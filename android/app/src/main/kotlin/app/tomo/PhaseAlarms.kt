package app.tomo

import android.Manifest
import android.app.AlarmManager
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.RingtoneManager
import android.os.Build
import org.json.JSONObject
import java.io.File

/**
 * Phase-end alarms (AGENTS.md §7): an exact alarm and a notification, also
 * while Tomo is in the background or closed, and again after a reboot.
 *
 * The Rust app lists the coming phase ends in `files/glance.json`
 * (`alarms`: at, title, body). Only the next one is scheduled; when it
 * rings, the following one is scheduled from the same list.
 */
object PhaseAlarms {
    private const val CHANNEL = "phase_end"
    private const val NOTIFICATION_ID = 1

    /** The next alarm after `now`, or null. */
    fun next(glance: JSONObject?, now: Long): JSONObject? {
        val alarms = glance?.optJSONArray("alarms") ?: return null
        if (!glance.optBoolean("running")) return null
        for (i in 0 until alarms.length()) {
            val a = alarms.getJSONObject(i)
            if (a.optLong("at") > now) return a
        }
        return null
    }

    fun read(context: Context): JSONObject? {
        val file = File(context.filesDir, GlanceWidget.FILE)
        if (!file.exists()) return null
        return runCatching { JSONObject(file.readText()) }.getOrNull()
    }

    private fun pending(context: Context, a: JSONObject?): PendingIntent {
        val intent = Intent(context, AlarmReceiver::class.java)
        if (a != null) {
            intent.putExtra("title", a.optString("title"))
            intent.putExtra("body", a.optString("body"))
        }
        // One pending alarm: each call replaces the previous one.
        return PendingIntent.getBroadcast(
            context, 0, intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
    }

    /** Schedules the next phase end from the file, or cancels. */
    fun sync(context: Context) {
        val manager = context.getSystemService(AlarmManager::class.java) ?: return
        val a = next(read(context), System.currentTimeMillis())
        val pi = pending(context, a)
        if (a == null) {
            manager.cancel(pi)
            return
        }
        val at = a.optLong("at")
        val exact = Build.VERSION.SDK_INT < Build.VERSION_CODES.S || manager.canScheduleExactAlarms()
        if (exact) {
            manager.setExactAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, at, pi)
        } else {
            // Exact alarms not allowed: may ring a few minutes late.
            manager.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, at, pi)
        }
    }

    fun ensureChannel(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        val nm = context.getSystemService(NotificationManager::class.java) ?: return
        if (nm.getNotificationChannel(CHANNEL) != null) return
        val channel = NotificationChannel(CHANNEL, "Phase end", NotificationManager.IMPORTANCE_HIGH)
        channel.description = "Rings when a focus session or a break ends."
        channel.setSound(
            RingtoneManager.getDefaultUri(RingtoneManager.TYPE_NOTIFICATION),
            AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_ALARM)
                .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                .build(),
        )
        channel.enableVibration(true)
        nm.createNotificationChannel(channel)
    }

    fun ring(context: Context, title: String, body: String) {
        if (Build.VERSION.SDK_INT >= 33 &&
            context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) return
        ensureChannel(context)
        val open = PendingIntent.getActivity(
            context, 0,
            Intent(context, TomoActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        @Suppress("DEPRECATION")
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O)
            android.app.Notification.Builder(context, CHANNEL)
        else
            android.app.Notification.Builder(context)
                .setPriority(android.app.Notification.PRIORITY_HIGH)
                .setDefaults(android.app.Notification.DEFAULT_ALL)
        val n = builder
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(title)
            .setContentText(body)
            .setCategory(android.app.Notification.CATEGORY_ALARM)
            .setAutoCancel(true)
            .setContentIntent(open)
            .build()
        context.getSystemService(NotificationManager::class.java)?.notify(NOTIFICATION_ID, n)
    }
}

/** A phase ended: notify, schedule the next end, redraw the widget. */
class AlarmReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val title = intent.getStringExtra("title") ?: return
        PhaseAlarms.ring(context, title, intent.getStringExtra("body") ?: "")
        PhaseAlarms.sync(context)
        GlanceWidget.refresh(context)
    }
}

/** Alarms do not survive a reboot or an app update: schedule again. */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        PhaseAlarms.sync(context)
        GlanceWidget.refresh(context)
    }
}
