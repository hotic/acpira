package cc.hotic.acpira.store

import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import cc.hotic.acpira.R
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.model.SessionState
import cc.hotic.acpira.model.SessionSummary

/**
 * Holds the app in the foreground while a turn it follows still runs after the app left the screen, so the wire stays
 * up and [Attention] can say when the turn needs the user or ends; it goes as soon as nothing runs (MainActivity). The
 * process does nothing else meanwhile: the wire and the list live in the app model as when the app is in front.
 *
 * Its notice is the turn itself, as an Android 16 Live Update where the system has them (a chip in the status bar,
 * the top of the shade and the lock screen) and a plain ongoing notice before that. A Live Update takes the system's
 * templates only, so it carries no buttons of its own: a waiting card's answers are [Attention]'s notification.
 */
class AttentionService : Service() {
  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    Attention.channels(this)
    val session = intent?.getStringExtra(EXTRA_SESSION)
    val since = intent?.getLongExtra(EXTRA_SINCE, 0) ?: 0
    val notice = NotificationCompat.Builder(this, Attention.CHANNEL_LIVE)
      .setSmallIcon(R.drawable.ic_notify)
      .setContentTitle(intent?.getStringExtra(EXTRA_TITLE) ?: getString(R.string.app_name))
      .setContentText(intent?.getStringExtra(EXTRA_TEXT))
      .setSubText(intent?.getStringExtra(EXTRA_SUB))
      .setShortCriticalText(intent?.getStringExtra(EXTRA_CHIP))
      .setCategory(NotificationCompat.CATEGORY_PROGRESS)
      .setOngoing(true)
      .setSilent(true)
      .setOnlyAlertOnce(true)
      .setRequestPromotedOngoing(true)
      // Shown with the service's start: by default the system holds a service's notice back for ten seconds
      .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
    // The turn's clock, counting up from its start
    if (since > 0) notice.setWhen(since).setUsesChronometer(true).setShowWhen(true) else notice.setShowWhen(false)
    if (session != null) notice.setContentIntent(Attention.open(this, session, intent.getStringExtra(EXTRA_COMPUTER)))
    // A start the system refuses (background start limits) leaves the app as before: the wire closes after its grace
    runCatching {
      ServiceCompat.startForeground(this, NOTICE, notice.build(), ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING)
    }.onFailure { stopSelf() }
    return START_NOT_STICKY
  }

  /**
   * What the notice shows: one session, and how many run beside it.
   * [text]: the to-do under way with the list's count, as the app's own to-do card reads; a session without a list
   * names its agent. [sub]: the header's second word. [chip]: the status bar chip, a few characters
   */
  data class Live(val session: String, val computer: String?, val title: String, val text: String, val sub: String?, val chip: String, val since: Long)

  companion object {
    private const val NOTICE = 2
    private const val EXTRA_SESSION = "session"
    private const val EXTRA_COMPUTER = "computer"
    private const val EXTRA_TITLE = "title"
    private const val EXTRA_TEXT = "text"
    private const val EXTRA_SUB = "sub"
    private const val EXTRA_CHIP = "chip"
    private const val EXTRA_SINCE = "since"

    /** A session the service holds the wire for: its turn runs, or waits on a card its notification can answer */
    private fun held(s: SessionSummary) = s.state == SessionState.working || (s.state == SessionState.waiting && s.live?.ask != null)

    /**
     * The notice for [app]'s list, null when nothing holds the wire. It shows the turn started last (the one the user
     * most likely just sent), a waiting one only when nothing runs: that one has its own notification
     */
    fun live(app: AppModel, computerName: String?): Live? {
      val held = app.summaries.filter(::held)
      val lead = held.filter { it.state == SessionState.working }.maxByOrNull { it.live?.since ?: 0.0 } ?: held.firstOrNull() ?: return null
      val waiting = lead.state == SessionState.waiting
      val todo = lead.live?.todo
      val text = when {
        waiting -> t("host.awaitingApproval")
        todo?.current != null -> t("mobile.live.todo", "title" to todo.current!!, "done" to todo.done, "total" to todo.total)
        todo != null -> t("mobile.live.todoCount", "done" to todo.done, "total" to todo.total)
        else -> app.agent(lead.agent).name
      }
      return Live(
        session = lead.id,
        computer = app.computer,
        title = lead.title,
        text = text,
        sub = if (held.size > 1) t("subagents.running", "n" to held.size) else computerName,
        chip = if (waiting) t("host.awaitingApproval") else t("session.state.working"),
        since = lead.live?.since?.toLong() ?: 0,
      )
    }

    /** Shows or updates the service's notice */
    fun start(context: Context, live: Live): Boolean = runCatching {
      context.startForegroundService(
        Intent(context, AttentionService::class.java)
          .putExtra(EXTRA_SESSION, live.session)
          .putExtra(EXTRA_COMPUTER, live.computer)
          .putExtra(EXTRA_TITLE, live.title)
          .putExtra(EXTRA_TEXT, live.text)
          .putExtra(EXTRA_SUB, live.sub)
          .putExtra(EXTRA_CHIP, live.chip)
          .putExtra(EXTRA_SINCE, live.since),
      )
    }.onFailure { android.util.Log.w("acpira", "running-turn service refused: $it") }.isSuccess

    fun stop(context: Context) {
      context.stopService(Intent(context, AttentionService::class.java))
    }
  }
}
