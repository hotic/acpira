package cc.hotic.acpira.store

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.widget.RemoteViews
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import cc.hotic.acpira.MainActivity
import cc.hotic.acpira.R
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.model.SessionState
import cc.hotic.acpira.model.SessionSummary

/**
 * Notifications from the computer the app follows, the Android side of the iOS app's PushCenter. iOS hears them from
 * the gateway through APNs while the app is suspended; Android has no such channel (no Firebase project, and phones
 * sold without Google services), so they come from the list the wire keeps: a session that turned to waiting, or whose
 * turn ended unread, posts the desktop's attention notice (`host.attention.*`). While a turn still runs as the app
 * leaves, [AttentionService] keeps the process and its wire up until nothing runs any more, and shows that turn.
 */
class Attention(private val context: Context) {
  /** What each session was in the list last seen; null until a model's first list, which is only recorded */
  private var seen: Map<String, Mark>? = null
  private var model: AppModel? = null

  /** [ask]: the waiting permission card (its block id), so a second card of one wait is news again */
  private data class Mark(val waiting: Boolean, val unread: Boolean, val ask: String?)

  private fun mark(s: SessionSummary) = Mark(
    waiting = s.state == SessionState.waiting,
    unread = s.unread == true || s.state == SessionState.unread,
    ask = s.live?.ask?.blockId.takeIf { s.state == SessionState.waiting },
  )

  /**
   * A new list from [model]. The first list of a model is the baseline: what changed while no wire listened is not
   * news the user can act on now. The chat on screen while the app is in front never notifies, a banner would only
   * repeat it (PushCenter `showing`)
   */
  fun update(model: AppModel, sessions: List<SessionSummary>, shown: String?) {
    val before = seen.takeIf { this.model === model }
    this.model = model
    seen = sessions.associate { it.id to mark(it) }
    if (before == null || !allowed(context)) return
    for (s in sessions) {
      val was = before[s.id] ?: continue
      val now = mark(s)
      if (s.id == shown) continue
      val agent = model.agent(s.agent).name
      when {
        now.waiting && (!was.waiting || now.ask != was.ask) -> post(s, model.computer, t("host.attention.waiting", "agent" to agent))
        now.unread && !was.unread -> post(s, model.computer, t("host.attention.done", "agent" to agent))
        // Answered somewhere else: the card in the shade would ask for an answer nobody waits for
        was.waiting && !now.waiting -> clear(s.id)
      }
    }
  }

  /** A notice gone stale: the session was opened, so its card in the shade says nothing new */
  fun clear(session: String) = NotificationManagerCompat.from(context).cancel(session, NOTICE)

  /** [computer]: the paired computer the session lives on, so a tap follows that computer first (null: a development engine) */
  private fun post(s: SessionSummary, computer: String?, text: String) {
    channels(context)
    val notice = NotificationCompat.Builder(context, CHANNEL_ATTENTION)
      .setSmallIcon(R.drawable.ic_notify)
      .setContentTitle(s.title)
      .setContentText(text)
      .setContentIntent(open(context, s.id, computer))
      .setAutoCancel(true)
      .setCategory(NotificationCompat.CATEGORY_MESSAGE)
      .setPriority(NotificationCompat.PRIORITY_HIGH)
    // A permission card with a plain yes and no is answered where it stands
    val ask = s.live?.ask?.takeIf { s.state == SessionState.waiting }
    val allow = ask?.allow
    val deny = ask?.deny
    if (ask != null && allow != null && deny != null) {
      val answer = { option: String -> AskReceiver.intent(context, computer, s.id, s.title, ask.blockId, option) }
      val card = RemoteViews(context.packageName, R.layout.notice_ask).apply {
        setTextViewText(R.id.notice_title, s.title)
        setTextViewText(R.id.notice_text, ask.text)
        setTextViewText(R.id.notice_deny, t("permission.reject"))
        setTextViewText(R.id.notice_allow, t("permission.once"))
        setOnClickPendingIntent(R.id.notice_deny, answer(deny))
        setOnClickPendingIntent(R.id.notice_allow, answer(allow))
      }
      notice
        .setContentText(ask.text)
        .setSubText(t("host.awaitingApproval"))
        .setStyle(NotificationCompat.DecoratedCustomViewStyle())
        // Folded it stays the system's two lines: the folded custom area is too short for the buttons
        .setCustomBigContentView(card)
        .setCustomHeadsUpContentView(card)
    }
    runCatching { NotificationManagerCompat.from(context).notify(s.id, NOTICE, notice.build()) }
  }

  companion object {
    const val ACTION_OPEN = "cc.hotic.acpira.OPEN_SESSION"
    const val EXTRA_SESSION = "session"
    const val EXTRA_COMPUTER = "computer"
    private const val NOTICE = 1
    const val CHANNEL_ATTENTION = "attention"
    const val CHANNEL_LIVE = "live"
    /** The running-turn notice's first channel: minimum importance, which a Live Update may not have */
    private const val CHANNEL_LINK = "link"

    /**
     * Answers a permission card from its notification: set while an activity holds the followed wire. False when the
     * card's computer is not the one followed or its wire is down, and the notification then opens the chat instead
     */
    var answer: ((computer: String?, session: String, block: String, option: String) -> Boolean)? = null

    /** Opens [session] on [computer] (MainActivity `openNotice`) */
    fun open(context: Context, session: String, computer: String?): PendingIntent {
      val open = Intent(context, MainActivity::class.java)
        .setAction(ACTION_OPEN)
        .putExtra(EXTRA_SESSION, session)
        .putExtra(EXTRA_COMPUTER, computer)
        .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP)
      return PendingIntent.getActivity(context, "$computer/$session".hashCode(), open, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
    }

    /** A card answered from its notification, or one that could not be: the plain notice that opens the chat */
    fun settle(context: Context, session: String, computer: String?, title: String?, answered: Boolean) {
      val manager = NotificationManagerCompat.from(context)
      if (answered) return manager.cancel(session, NOTICE)
      val notice = NotificationCompat.Builder(context, CHANNEL_ATTENTION)
        .setSmallIcon(R.drawable.ic_notify)
        .setContentTitle(title)
        .setContentText(t("host.awaitingApproval"))
        .setContentIntent(open(context, session, computer))
        .setAutoCancel(true)
        .setOnlyAlertOnce(true)
        .build()
      runCatching { manager.notify(session, NOTICE, notice) }
    }

    /** Notifications may be posted: granted on Android 13+, on by default before it, and not switched off for the app */
    fun allowed(context: Context): Boolean {
      val granted = Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
        ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED
      return granted && NotificationManagerCompat.from(context).areNotificationsEnabled()
    }

    /** The two channels: the notices themselves, and the quiet one the running-turn service shows */
    fun channels(context: Context) {
      val manager = context.getSystemService(NotificationManager::class.java) ?: return
      manager.createNotificationChannel(
        NotificationChannel(CHANNEL_ATTENTION, t("settings.notifications.title"), NotificationManager.IMPORTANCE_HIGH),
      )
      manager.createNotificationChannel(
        NotificationChannel(CHANNEL_LIVE, t("mobile.state.background"), NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) },
      )
      manager.deleteNotificationChannel(CHANNEL_LINK)
    }
  }
}

/** Allow / Reject on a permission notification. The process is alive whenever the wire is: [AttentionService] holds both */
class AskReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    val session = intent.getStringExtra(Attention.EXTRA_SESSION) ?: return
    val computer = intent.getStringExtra(Attention.EXTRA_COMPUTER)
    val block = intent.getStringExtra(EXTRA_BLOCK) ?: return
    val option = intent.getStringExtra(EXTRA_OPTION) ?: return
    val answered = Attention.answer?.invoke(computer, session, block, option) == true
    Attention.settle(context, session, computer, intent.getStringExtra(EXTRA_TITLE), answered)
  }

  companion object {
    private const val EXTRA_BLOCK = "block"
    private const val EXTRA_OPTION = "option"
    private const val EXTRA_TITLE = "title"

    fun intent(context: Context, computer: String?, session: String, title: String, block: String, option: String): PendingIntent {
      val answer = Intent(context, AskReceiver::class.java)
        .putExtra(Attention.EXTRA_SESSION, session)
        .putExtra(Attention.EXTRA_COMPUTER, computer)
        .putExtra(EXTRA_TITLE, title)
        .putExtra(EXTRA_BLOCK, block)
        .putExtra(EXTRA_OPTION, option)
      // One pending intent per answer: extras alone do not tell two of them apart
      return PendingIntent.getBroadcast(context, "$computer/$session/$block/$option".hashCode(), answer, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
    }
  }
}
