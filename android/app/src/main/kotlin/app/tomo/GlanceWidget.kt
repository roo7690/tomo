package app.tomo

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.graphics.Typeface
import android.os.SystemClock
import android.text.SpannableString
import android.text.style.StyleSpan
import android.view.View
import android.widget.RemoteViews
import androidx.core.widget.RemoteViewsCompat
import org.json.JSONObject
import java.io.File
import java.util.Calendar

/**
 * Home-screen widget: the timer and what is still ahead today.
 *
 * The Rust app writes `files/glance.json` (crates/tomo-app/src/app/glance.rs)
 * whenever what it shows changes; [TomoActivity] then calls [refresh]. While
 * a phase runs, a Chronometer counts down to `ends_at` on its own, so the
 * widget needs no update every second. Tapping it opens Tomo.
 */
class GlanceWidget : AppWidgetProvider() {

    override fun onUpdate(context: Context, manager: AppWidgetManager, ids: IntArray) {
        val glance = read(context)
        for (id in ids) manager.updateAppWidget(id, build(context, id, glance))
    }

    companion object {
        const val FILE = "glance.json"

        /** Redraws every Tomo widget from the file. */
        fun refresh(context: Context) {
            val manager = AppWidgetManager.getInstance(context)
            val ids = manager.getAppWidgetIds(ComponentName(context, GlanceWidget::class.java))
            if (ids.isEmpty()) return
            val glance = read(context)
            for (id in ids) manager.updateAppWidget(id, build(context, id, glance))
        }

        private fun read(context: Context): JSONObject? {
            val file = File(context.filesDir, FILE)
            if (!file.exists()) return null
            return runCatching { JSONObject(file.readText()) }.getOrNull()
        }

        private fun sameDay(a: Long, b: Long): Boolean {
            val x = Calendar.getInstance().apply { timeInMillis = a }
            val y = Calendar.getInstance().apply { timeInMillis = b }
            return x.get(Calendar.YEAR) == y.get(Calendar.YEAR) &&
                x.get(Calendar.DAY_OF_YEAR) == y.get(Calendar.DAY_OF_YEAR)
        }

        private fun openApp(context: Context): PendingIntent {
            val intent = Intent(context, TomoActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            return PendingIntent.getActivity(
                context, 0, intent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
        }

        private fun build(context: Context, widgetId: Int, g: JSONObject?): RemoteViews {
            val views = RemoteViews(context.packageName, R.layout.widget_glance)
            val open = openApp(context)
            views.setOnClickPendingIntent(R.id.root, open)
            views.setPendingIntentTemplate(R.id.list, open)

            val now = System.currentTimeMillis()
            if (g == null) {
                views.setTextViewText(R.id.phase, "TOMO")
                views.setTextViewText(R.id.context, context.getString(R.string.not_started))
                showList(context, views, widgetId, emptyList(), R.string.open_to_load)
                return views
            }

            var phase = g.optString("phase")
            views.setTextViewText(R.id.context, g.optString("context"))
            var endsAt = if (g.isNull("ends_at")) null else g.optLong("ends_at")
            // The phase ended while Tomo was closed: follow the predicted
            // phases (the same list the alarm rings from).
            if (g.optBoolean("running") && endsAt != null && endsAt <= now) {
                val alarms = g.optJSONArray("alarms")
                if (alarms != null) {
                    for (i in 0 until alarms.length()) {
                        val a = alarms.getJSONObject(i)
                        if (a.optLong("at") <= now) {
                            phase = a.optString("phase", phase)
                        } else {
                            endsAt = a.optLong("at")
                            break
                        }
                    }
                }
            }
            views.setTextViewText(R.id.phase, phase)
            val running = g.optBoolean("running") && endsAt != null && endsAt > now
            if (running) {
                // Chronometer time base is elapsedRealtime.
                val base = SystemClock.elapsedRealtime() + ((endsAt ?: now) - now)
                views.setChronometer(R.id.timer_running, base, null, true)
                views.setChronometerCountDown(R.id.timer_running, true)
                views.setViewVisibility(R.id.timer_running, View.VISIBLE)
                views.setViewVisibility(R.id.timer_static, View.GONE)
            } else {
                // Ended while Tomo was closed: say so rather than a stale time.
                val ended = g.optBoolean("running") && endsAt != null
                views.setTextViewText(R.id.timer_static, if (ended) "00:00" else g.optString("time"))
                if (ended) views.setTextViewText(R.id.context, context.getString(R.string.not_started))
                views.setChronometer(R.id.timer_running, SystemClock.elapsedRealtime(), null, false)
                views.setViewVisibility(R.id.timer_running, View.GONE)
                views.setViewVisibility(R.id.timer_static, View.VISIBLE)
            }

            // Yesterday's list is wrong today: ask to open the app instead.
            val fresh = sameDay(g.optLong("updated"), now)
            val items = g.optJSONArray("items")
            val rows = if (!fresh || items == null) emptyList() else
                (0 until items.length()).map { items.getJSONObject(it) }
            showList(
                context, views, widgetId, rows,
                if (fresh) R.string.nothing_today else R.string.open_to_load,
            )
            return views
        }

        private fun showList(
            context: Context,
            views: RemoteViews,
            widgetId: Int,
            rows: List<JSONObject>,
            emptyText: Int,
        ) {
            views.setTextViewText(R.id.empty, context.getString(emptyText))
            views.setViewVisibility(R.id.empty, if (rows.isEmpty()) View.VISIBLE else View.GONE)
            views.setViewVisibility(R.id.list, if (rows.isEmpty()) View.GONE else View.VISIBLE)
            val builder = RemoteViewsCompat.RemoteCollectionItems.Builder()
                .setHasStableIds(false)
                .setViewTypeCount(1)
            rows.forEachIndexed { i, it -> builder.addItem(i.toLong(), row(context, it)) }
            RemoteViewsCompat.setRemoteAdapter(context, views, widgetId, R.id.list, builder.build())
        }

        private fun row(context: Context, it: JSONObject): RemoteViews {
            val v = RemoteViews(context.packageName, R.layout.widget_item)
            val kind = it.optString("kind")
            val now = it.optBoolean("now")
            val title = SpannableString(it.optString("title"))
            if (now) title.setSpan(StyleSpan(Typeface.BOLD), 0, title.length, 0)
            v.setTextViewText(R.id.title, title)
            val time = it.optString("time")
            val detail = if (kind == "meeting") "Meeting" else it.optString("detail")
            v.setTextViewText(
                R.id.meta,
                listOf(time, detail).filter { s -> s.isNotEmpty() }.joinToString(" · "),
            )
            val color = runCatching { Color.parseColor(it.optString("color")) }
                .getOrDefault(Color.parseColor("#8A8A85"))
            v.setImageViewResource(R.id.dot, if (kind == "task") R.drawable.ring else R.drawable.dot)
            // Meetings are grey, as in the app.
            v.setInt(R.id.dot, "setColorFilter", if (kind == "meeting") Color.parseColor("#8A8A85") else color)
            v.setViewVisibility(R.id.now, if (now) View.VISIBLE else View.GONE)
            v.setInt(R.id.row, "setBackgroundResource", if (now) R.drawable.row_now else 0)
            v.setOnClickFillInIntent(R.id.row, Intent())
            return v
        }
    }
}
