package cc.hotic.acpira.store

import cc.hotic.acpira.logic.watchDraft

import android.content.Context
import android.util.Log
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import cc.hotic.acpira.design.IconStore
import cc.hotic.acpira.i18n.L10n
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.logic.Outgoing
import cc.hotic.acpira.logic.captureTurnSettings
import cc.hotic.acpira.logic.isModelControl
import cc.hotic.acpira.logic.lastForkableTurn
import cc.hotic.acpira.logic.left
import cc.hotic.acpira.logic.replayPicks
import cc.hotic.acpira.logic.hasLiveBranchRoot
import cc.hotic.acpira.logic.shownAttachment
import cc.hotic.acpira.logic.stripForkPrefix
import cc.hotic.acpira.model.AgentInfo
import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.ClientInfo
import cc.hotic.acpira.model.ConfigControl
import cc.hotic.acpira.model.ModelShapes
import cc.hotic.acpira.model.SessionControls
import cc.hotic.acpira.model.Draft
import cc.hotic.acpira.model.Hello
import cc.hotic.acpira.model.HostMsg
import cc.hotic.acpira.model.PlatformRequest
import cc.hotic.acpira.model.SessionState
import cc.hotic.acpira.model.SessionSummary
import cc.hotic.acpira.model.SessionView
import cc.hotic.acpira.model.SettingsView
import cc.hotic.acpira.model.ShellEnv
import cc.hotic.acpira.model.SidecarProtocol
import cc.hotic.acpira.model.UsageView
import cc.hotic.acpira.model.UserTurn
import cc.hotic.acpira.model.WebviewMsg
import cc.hotic.acpira.logic.UsageStats
import cc.hotic.acpira.sync.EngineClient
import cc.hotic.acpira.sync.EngineEvent
import cc.hotic.acpira.sync.EngineTransport
import cc.hotic.acpira.sync.SessionFeed
import cc.hotic.acpira.sync.VIEW_CACHE_ENTRIES
import cc.hotic.acpira.sync.WebSocketTransport
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.JsonPrimitive
import java.time.Instant

/** One screen of the app's stack; the list is the root under every other */
sealed interface Screen {
  data class Chat(val id: String) : Screen
  /** A new session draft: the agent and folder it starts with (null: the defaults) */
  data class New(val agent: String? = null, val cwd: String? = null) : Screen
  data object Settings : Screen
  /** Level-2 settings pages matching the desktop rail's categories */
  data object GeneralSettings : Screen
  data object AppearanceSettings : Screen
  data object AgentsSettings : Screen
  data object ConnectionsSettings : Screen
  data object AboutSettings : Screen
  /** One paired computer's page, from the settings */
  data class Computer(val id: String) : Screen
  /** One agent's settings page, and its models page under it */
  data class AgentSettings(val id: String) : Screen
  data class ModelSettings(val id: String) : Screen
  /** Settings → Developer: the frame-rate and hitch overlay's switches */
  data object Developer : Screen
  /** Settings → Steps: the step kinds a turn's process lists */
  data object Steps : Screen
  /** Settings → Usage: usage across every session */
  data object Usage : Screen
  /** Edit a project's custom name, primary folder and extra folders */
  data class EditProject(val cwd: String) : Screen
  /** The built-in agent's model sources, a source's form (id null: a new one; error: why it opened) and its add-model page */
  data object Providers : Screen
  data class ProviderForm(val id: String?, val error: String? = null) : Screen
  data class AddModels(val id: String) : Screen
  /** A project file downloaded to the phone and opened there (ui/MediaDownload.kt) */
  data class Download(val sessionId: String, val path: String) : Screen
  /** The files a session changed, and one file of its project, read-only with its changes marked (ui/files) */
  data class Changes(val session: String) : Screen
  data class File(val session: String, val path: String, val line: Int? = null) : Screen
  /** A project's terminal on the engine's computer (ui/terminal) */
  data class Terminal(val cwd: String) : Screen
  /** One delegated child's transcript, read-only, and a session's subagents as a tree (ui/subagents) */
  data class Subagent(val session: String, val id: String) : Screen
  data class Subagents(val session: String) : Screen
}

/** The wire to the engine as the screens show it */
sealed interface Connection {
  /** No engine: the synthetic sessions */
  data object Demo : Connection
  data object Connecting : Connection
  data object Live : Connection
  data class Closed(val reason: String?) : Connection
}

/** What a model talks to */
sealed interface Wire {
  /** The synthetic sessions */
  data object Demo : Wire
  /** Nothing yet: a paired build waiting for a computer's wire (the connect page covers the list) */
  data object Blank : Wire
  /** The development engine (`acpira --ws` through adb reverse), or the engine running locally on this phone */
  data class Engine(val address: EngineAddress, val local: Boolean = false) : Wire
  /** A paired computer's engine over its link */
  class Paired(val computer: String, val transport: EngineTransport) : Wire
}

/**
 * The app's state: the engine's lists and views (or the demo's) and the actions the screens post. Mirrors what
 * packages/ui/App.tsx does with the same messages, as apps/ios Store/AppModel.swift does; Compose state, read on the
 * main thread
 */
class AppModel(
  internal val context: Context,
  val options: LaunchOptions,
  internal val scope: CoroutineScope,
  wire: Wire = options.engine?.let(EngineAddress::parse)?.let { Wire.Engine(it) } ?: Wire.Demo,
) {
  private var agentList by mutableStateOf<List<AgentInfo>>(emptyList())
  /** Every agent the engine lists; their own marks (plugin and agents.json agents) go to the icon store as they come */
  var agents: List<AgentInfo>
    get() = agentList
    set(value) {
      IconStore.adopt(value.mapNotNull { a -> a.mark?.takeIf { it.isNotEmpty() }?.let { a.id to it } }.toMap())
      agentList = value
    }
  var summaries by mutableStateOf<List<SessionSummary>>(emptyList())
  /**
   * The list exactly as the engine last sent it, the base its next `sessionsPatch` applies to ([summaries] carries
   * local feedback on top), and its revision: 0 for a whole list, null after a patch that did not fit until the whole
   * list asked for lands, so the patches in flight meanwhile neither apply nor ask again (apps/ios engineSummaries)
   */
  internal var engineSummaries: List<SessionSummary> = emptyList()
  private var engineListRev: Int? = 0
  var settings by mutableStateOf(SettingsView())
  /** The views the screens show, by session id */
  val views = mutableStateMapOf<String, SessionView>()
  /**
   * Why a session picked on this wire never showed, by session: the engine's sentence (`sessionUnavailable`), or the
   * app's own when the view arrived but did not decode. The chat's wait page shows it; a retry or the view clears it
   */
  val unavailable = mutableStateMapOf<String, String>()
  /** Prompts sent while the engine has not shown their copy yet (logic/Outgoing.kt): drawn at once, gone once it has */
  val outgoing = mutableStateMapOf<String, List<Outgoing>>()
  /** Drafts, prompt edits and accounts (store/ChatState.kt) */
  val chat = ChatState(context, wire is Wire.Demo)
  /** Where chats' folders live (InitState.chats): a session directly inside is a chat, not a project */
  var chatRoot by mutableStateOf<String?>(null)
  var home by mutableStateOf("")
  var projectOrder by mutableStateOf<List<String>>(emptyList())
  /** Folders added by hand, the latest first: ahead of every other folder in the folder menus */
  var addedProjects by mutableStateOf<List<String>>(emptyList())
  /** What the computer's engine offers beyond the protocol (helloOk.features): empty for the demo and older engines */
  var engineFeatures by mutableStateOf<List<String>>(emptyList())
    private set
  /** The computer's folders, for the add-project picker */
  val folders = LocalFolders(::post)
  /** The built-in agent's model sources; a saved change asks for fresh controls so the composer's model menu has it */
  val sources = ModelSources(::post) { post(WebviewMsg.Controls(BUILTIN_AGENT, fresh = true)) }
  /** Usage across every session as the engine last sent it (Settings → Usage), null until asked */
  var usageView by mutableStateOf<UsageView?>(null)
    private set
  /** The rename dialog's wand for a session; null where the engine does not answer `suggestSessionTitle` */
  fun titleWand(id: String): (suspend () -> SuggestedTitle)? =
    if (!live || "suggestTitle" in engineFeatures) ({ lists.suggestTitle(id) }) else null
  // Engine capability flags from helloOk.features (all enabled in offline demo mode)
  val supportsUsage: Boolean get() = !live || "usage" in engineFeatures
  val supportsForkLatest: Boolean get() = !live || "forkLatest" in engineFeatures
  val supportsForkBranch: Boolean get() = !live || "forkBranch" in engineFeatures
  val supportsDetachBranch: Boolean get() = !live || "detachBranch" in engineFeatures
  /** Whether a session row's menu can offer Fork (any session on a current engine / demo, else cached view with a forkable turn) */
  fun canForkSession(id: String): Boolean = supportsForkLatest || views[id]?.let(::lastForkableTurn) != null

  /** Asks the engine for a fresh usage view, or populates the deterministic demo year when offline */
  fun loadUsage() {
    if (live) {
      if (supportsUsage) post(WebviewMsg.Usage)
    } else if (usageView == null) {
      usageView = UsageStats.sampleView(now().toEpochMilli(), chatRoot)
    }
  }
  /** The chats' images, videos and downloads over this wire (store/MediaLink.kt) */
  val media = MediaLink(context, wire, ::post) { session, path -> files.text(session, path) }
  var connection by mutableStateOf<Connection>(Connection.Demo)
  /** The latest toast, until it times out */
  var toast by mutableStateOf<String?>(null)
  /** The screens over the list, bottom first */
  val path = mutableStateListOf<Screen>()
  /** The session list's state and the session actions (store/SessionLists.kt) */
  val lists = SessionLists(this, context, scope)
  /** The observed subagents' transcripts and the one the phone follows (store/Subagents.kt) */
  val subagents = SubagentStore(this, context, scope)
  /** The project reads the file pages await (store/Files.kt) */
  val files = FileReads(this)
  /** The engine's terminals the phone opened, one per project (store/Terminals.kt) */
  val terminals = TerminalHub(::post)
  /** The demo's clock: the fixtures' now, running from launch */
  val now: () -> Instant
  /** The paired computer this model's wire leads to (null: the development engine, local mode or the demo) */
  val computer: String? = (wire as? Wire.Paired)?.computer
  /** True when the engine runs locally on this phone (local/LocalEngine.kt) */
  val localEngine: Boolean = (wire as? Wire.Engine)?.local == true
  /** The engine's init has landed on this wire */
  var synced by mutableStateOf(false)
    private set
  /** Took over the screens of the model before it (a new wire to the same computer) */
  var resumed by mutableStateOf(false)
    private set
  /**
   * The moment the screens stopped following the engine live: the app went to the background or the wire ended. The
   * running turn's clock stands at it until the engine's view of the chat on screen comes again, so it never runs on
   * through the absence and then jumps back to the engine's time (apps/ios AppModel `clockHeld`)
   */
  var clockHeld by mutableStateOf<Instant?>(null)
    private set
  /** The app is in the background (`setAway`) */
  private var away = false
  /** The wire ended (its failure, null when closed from this side); the pairing model takes it from here */
  var onClosed: ((String?) -> Unit)? = null
  /** Session actions the wire before may not have delivered, sent once this wire's init is in */
  private var replay: List<WebviewMsg> = emptyList()

  private var client: EngineClient? = null
  private val feed = SessionFeed()
  /**
   * Views carried over from the wire before (`resume`) that this wire has not shown yet, least recently shown first.
   * They stay beside the feed's own until the cache bound needs their room, so a chat opened after a reconnect shows
   * its last copy at once instead of waiting for the whole transcript (apps/ios AppModel `carried`)
   */
  private var carried: List<String> = emptyList()
  /**
   * The on-screen chat whose view stayed visible across a foreground return or reconnect until the engine's catch-up
   * reply lands (`syncing` stays true meanwhile instead of blanking to a spinner)
   */
  var returningSession by mutableStateOf<String?>(null)
    private set
  /**
   * Incremented when a catch-up reply changes a preserved on-screen view, so the thread can transition smoothly
   * instead of snapping in one frame
   */
  val catchUpTicks = mutableStateMapOf<String, Long>()
  /** After newSession / forkSession: the next session the engine shows outside [known] is the one it made */
  private var awaiting: Pair<Set<String>, (String) -> Unit>? = null
  /**
   * Sessions whose earlier part was asked for and not answered yet (`loadEarlier`), each with the wait that gives up on
   * the answer. One request a session at a time: the engine cuts each chunk for the window it sent last
   */
  private val earlierAsked = mutableStateMapOf<String, Job>()
  /** Waiters for an explicit pull-to-refresh `ResyncSessions` to land */
  private val resyncWaiters = ArrayList<CompletableDeferred<Boolean>>()
  internal var demoSeq = 0

  val live: Boolean get() = client != null

  // The phone's own look (apps/ios Prefs): theme system | light | dark, language auto | a table id, motion. A launch
  // extra wins for that run and is not stored
  private val prefs = context.getSharedPreferences("appearance", Context.MODE_PRIVATE)
  var theme by mutableStateOf(options.theme ?: prefs.getString("theme", null) ?: "system")
    private set
  var language by mutableStateOf(options.locale ?: prefs.getString("locale", null) ?: "auto")
    private set
  var textSize by mutableStateOf(
    cc.hotic.acpira.design.TextSize.fromKey(options.textSize ?: prefs.getString("textSize", null)).key,
  )
    private set
  var imageRendering by mutableStateOf(prefs.getString("imageRendering", null) ?: "linear")
    private set
  var motion by mutableStateOf(options.motion && prefs.getBoolean("motion", true))
    private set
  /** Local voice dictation switch and spoken language on this device (store/AndroidDictation.kt) */
  val voice = VoicePrefs(context)
  // A scripted take can finish with Send. Keep it on the synthetic wire even with mixed launch extras.
  val voicePopup = options.popup?.takeIf { wire === Wire.Demo && it.startsWith("voice") }

  fun pickTheme(id: String) {
    theme = id
    prefs.edit().putString("theme", id).apply()
  }

  /** Switches the table first, so the screens rebuilt under the new [language] read it */
  fun pickLanguage(id: String) {
    L10n.setup(context, id.takeUnless { it == "auto" })
    language = id
    prefs.edit().putString("locale", id).apply()
  }

  fun pickTextSize(id: String) {
    val picked = cc.hotic.acpira.design.TextSize.fromKey(id).key
    textSize = picked
    prefs.edit().putString("textSize", picked).apply()
  }

  fun pickImageRendering(id: String) {
    imageRendering = id
    prefs.edit().putString("imageRendering", id).apply()
  }

  fun pickMotion(on: Boolean) {
    motion = on
    prefs.edit().putBoolean("motion", on).apply()
  }

  /** How a turn's process reads (the settings' process group), stored with the rest of the look */
  var process by mutableStateOf(
    cc.hotic.acpira.logic.ProcessPrefs(
      hidden = cc.hotic.acpira.logic.ProcessPrefs.hidden(prefs.getString("process.hidden", null).orEmpty()),
      stepIcons = prefs.getBoolean("process.stepIcons", true),
      keepProcess = prefs.getBoolean("process.keepOpen", false),
      toolInput = prefs.getBoolean("process.toolInput", false),
    ),
  )
    private set

  fun pickProcess(next: cc.hotic.acpira.logic.ProcessPrefs) {
    process = next
    prefs.edit()
      .putString("process.hidden", cc.hotic.acpira.logic.ProcessPrefs.stored(next.hidden))
      .putBoolean("process.stepIcons", next.stepIcons)
      .putBoolean("process.keepOpen", next.keepProcess)
      .putBoolean("process.toolInput", next.toolInput)
      .apply()
  }

  /** An engine setting shared with the computer: applied here at once, the engine's `settings` push confirms it */
  fun setDefaultAgent(id: String) {
    settings = settings.copy(defaultAgent = id)
    post(WebviewMsg.SetSetting("defaultAgent", JsonPrimitive(id)))
  }

  init {
    L10n.setup(context, language.takeUnless { it == "auto" })
    if (wire is Wire.Demo) {
      val fixturesNow = Fixtures.now(context)
      val launched = Instant.now()
      now = { fixturesNow.plusMillis(Instant.now().toEpochMilli() - launched.toEpochMilli()) }
      loadDemo()
    } else {
      now = { Instant.now() }
      when (wire) {
        is Wire.Engine -> connect(WebSocketTransport(wire.address.port, wire.address.token), "http://127.0.0.1:${wire.address.port}/blobs")
        // A paired wire's blobs come over its link; the computer's HTTP route is loopback only
        is Wire.Paired -> connect(wire.transport, null)
        else -> connection = Connection.Connecting
      }
    }
  }

  private val agentById by derivedStateOf { agentList.associateBy { it.id } }
  private val summaryById by derivedStateOf { summaries.associateBy { it.id } }

  /** O(1) lookup of a session summary by id */
  fun summary(id: String): SessionSummary? = summaryById[id]

  /** Cached unread check across all summaries */
  val hasUnread by derivedStateOf { summaries.any { it.unread == true || it.state == SessionState.unread } }

  /** Summaries sorted once by recency (newest first), cached until [summaries] changes */
  val sortedSummaries by derivedStateOf { summaries.sortedByDescending { it.updatedAt } }

  fun agent(id: String): AgentInfo = agentById[id] ?: AgentInfo(id, id)

  /**
   * The agents a new session can start on, in the user's order (agentOrder.ts launchable): switched on and installed on
   * that computer. One whose CLI is missing reads as off and comes back once it is found
   */
  val launchable: List<AgentInfo>
    get() {
      val order = settings.agentOrder
      return agents.filter { it.disabled != true && it.id !in settings.disabledAgents && it.available != false }
        .sortedBy { a -> order.indexOf(a.id).let { if (it < 0) Int.MAX_VALUE else it } }
    }

  /** Fork targets mirror the desktop menu: the current agent first, then enabled and installed agents. */
  fun forkTargets(current: String): List<AgentInfo> {
    val open = launchable
    val own = open.firstOrNull { it.id == current } ?: agents.firstOrNull { it.id == current }
    return if (own == null) open else listOf(own) + open.filter { it.id != current }
  }

  /** A chat's folder: directly inside [chatRoot], in either separator (sessionTree.ts isChatFolder) */
  fun isChat(cwd: String): Boolean {
    val root = chatRoot?.takeIf { it.isNotEmpty() } ?: return false
    val cut = cwd.indexOfLast { it == '/' || it == '\\' }
    return cut > 0 && cut < cwd.length - 1 && cwd.substring(0, cut) == root
  }

  /**
   * A new session in [cwd] starts as a chat: no folder picked (null), or one picked from a chat (Shell.tsx `newIn`).
   * Only where the engine says where chats live (apps/ios AppModel `startsChat`)
   */
  fun startsChat(cwd: String?): Boolean = chatRoot != null && (cwd.isNullOrEmpty() || isChat(cwd))

  fun placeName(cwd: String): String {
    if (isChat(cwd)) return t("session.group.chats")
    return lists.projectTitle(cwd)
  }

  // Navigation

  fun push(screen: Screen) {
    if (path.lastOrNull() == screen || (screen is Screen.New && path.lastOrNull() is Screen.New)) return
    path.add(screen)
    if (screen is Screen.Chat) select(screen.id)
  }

  /**
   * The session list stands in a sidebar beside the detail column (a wide window, ui/Root.kt): a pick there replaces
   * the page beside it instead of pushing over the list (apps/ios RootView `listInSidebar`)
   */
  var listInSidebar by mutableStateOf(false)

  /** A pick from the list: pushed over it on a phone, the detail column's new root beside the sidebar */
  fun open(screen: Screen) {
    if (!listInSidebar) return push(screen)
    val left = path.lastOrNull { it is Screen.Chat } as Screen.Chat?
    path.clear()
    if (left != null && left != screen) unwatch(left.id)
    push(screen)
  }

  /** The top screen goes; a chat left for the list stops counting as watched */
  fun pop() {
    val top = path.removeLastOrNull() ?: return
    if (top is Screen.Chat && path.none { it is Screen.Chat }) unwatch(top.id)
    path.lastOrNull()?.let { if (it is Screen.Chat) select(it.id) }
  }

  /** The clocks' time: the held moment while what the screens show may be stale, else now */
  fun clockNow(): Instant = clockHeld ?: now()

  /**
   * The app went to the background (true) or came back. Back on a wire that stayed up, the chat on screen is selected
   * again so the engine answers with its view as it is now; a new wire reopens it after its init (`reopen`)
   */
  fun setAway(background: Boolean) {
    if (background == away) return
    away = background
    // In the background the chat on screen is no longer watched, so a turn ending there gets its unread mark (and
    // its notice); back in front it is selected again (apps/ios AppModel `setAway` / `syncWatching`)
    if (background) {
      holdClock()
      if (connection == Connection.Live) onScreenChat()?.let(::unwatch)
    } else if (connection == Connection.Live) onScreenChat()?.let {
      select(it, preserveView = true)
      // The engine drops the observed child with its session: the inspector on screen follows it again
      subagents.renew(it)
    }
  }

  private fun holdClock() {
    if (live && clockHeld == null) clockHeld = now()
  }

  private fun onScreenChat(): String? = (path.lastOrNull { it is Screen.Chat } as Screen.Chat?)?.id

  /**
   * The session's view came on this wire and is no longer waiting on a foreground catch-up reply: a view carried over
   * from the wire before or preserved across a foreground return waits for the engine to show it again
   * (an observe sent before that is never answered)
   */
  fun shown(id: String): Boolean = views[id] != null && returningSession != id && (!live || id in feed.views.kept)

  /**
   * What the screens show follows this wire: the demo, or a wire still up that is not waiting on its init after taking
   * over the screens of the one before (apps/ios AppModel `current`)
   */
  val current: Boolean get() = !live || (connection !is Connection.Closed && (!resumed || synced))

  /** The chat's view may be stale: the wire is not current, or it has not shown this session again yet (`\.syncing`) */
  fun syncing(id: String): Boolean = !current || !shown(id)

  /** The auto-compact threshold the context ring marks (App.tsx compactAt); 0 follows the model's window, no mark */
  val compactAt: Int? get() = settings.compactAtTokens.takeIf { settings.autoCompact && it > 0 }

  /** The wait page's retry: the session is picked again */
  fun retryOpen(id: String) = select(id)

  /** The part ahead of the chat's view is on its way (the thread's lead spinner) */
  fun loadingEarlier(id: String): Boolean = id in earlierAsked

  /**
   * Asks for the part of the session right ahead of what the view holds (a windowed view, `SessionView.earlier`). The
   * engine answers with one `sessionEarlier`, or with the whole `session` again when it no longer knows what the phone
   * holds; one that takes the view for whole, or lost the session, answers nothing. So the wait also ends by itself,
   * and the reader's next reach for the start asks again
   */
  fun loadEarlier(id: String) {
    if (!live || !current || id in earlierAsked || views[id]?.windowed != true) return
    post(WebviewMsg.LoadEarlier(id))
    earlierAsked[id] = scope.launch(Dispatchers.Main) {
      delay(EARLIER_WAIT_MS)
      earlierAsked.remove(id)
    }
  }

  private fun earlierAnswered(id: String) {
    earlierAsked.remove(id)?.cancel()
  }

  private fun select(id: String, preserveView: Boolean = false) {
    if (!live) return
    awaiting = null
    // A new pick is a new try
    unavailable.remove(id)
    if (returningSession != id) returningSession = null
    val preview = feed.select(id, summary(id))
    // Keep views already visible across a foreground return or reconnect in syncing state instead of blanking.
    if (preview == null) {
      if (preserveView || returningSession == id || !synced || id in carried) {
        if (views[id] != null) returningSession = id
      } else {
        views.remove(id)
      }
    } else {
      views[id] = preview
      if (preserveView) returningSession = id
    }
    post(WebviewMsg.SelectSession(id))
  }

  private fun unwatch(id: String) {
    if (returningSession == id) returningSession = null
    feed.leave()
    post(WebviewMsg.DeselectSession(id))
  }

  // Actions

  fun post(message: WebviewMsg): Boolean {
    val c = client ?: return false
    c.post(message)
    return true
  }

  /**
   * Asks the engine for a fresh session list (pull-to-refresh on the home screen) and waits briefly for the response
   * so the spinner settles once fresh data arrives without ever hanging offline
   */
  suspend fun resyncSessions(withinMs: Long = RESYNC_WAIT_MS): Boolean {
    if (!live) return false
    val waiter = CompletableDeferred<Boolean>()
    resyncWaiters += waiter
    if (!post(WebviewMsg.ResyncSessions)) {
      resyncWaiters.remove(waiter)
      return false
    }
    return try {
      withTimeoutOrNull(withinMs) { waiter.await() } ?: false
    } finally {
      resyncWaiters.remove(waiter)
    }
  }

  private fun settleResync(ok: Boolean) {
    if (resyncWaiters.isEmpty()) return
    val pending = resyncWaiters.toList()
    resyncWaiters.clear()
    pending.forEach { it.complete(ok) }
  }

  fun send(sessionId: String, text: String, attachments: List<Draft> = emptyList()) {
    val view = views[sessionId]
    if (view?.let(::watchDraft) != null) return
    val body = text.trim()
    if (body.isEmpty() && attachments.isEmpty()) return
    // While a plan waits on its card, the words revise it (store/ChatActions.kt)
    if (revisePlan(sessionId, body)) return
    // With steering on, a send into a running turn joins it (Outgoing.steer); queued behind a turn without it, the
    // engine's queue row already says where it is
    val steer = steering(sessionId)
    if (view != null && (!view.running || steer)) {
      outgoing[sessionId] = outgoing[sessionId].orEmpty() + Outgoing.after(view, body, attachments.map(::shownAttachment), steer)
    }
    if (live && view != null && !view.running) lists.sending(view, body)
    if (live) media.adopt(sessionId, attachments)
    if (post(WebviewMsg.Send(sessionId, body, attachments.takeIf { it.isNotEmpty() }, steer = if (steer) true else null))) return
    demoSend(sessionId, body)
  }

  /** The composer's mode pick (Goo.swift onSetMode); the demo changes its own view */
  fun setMode(sessionId: String, id: String) {
    if (post(WebviewMsg.SetMode(sessionId, id))) return
    update(sessionId) { v -> v.copy(controls = v.controls.copy(modeId = id)) }
  }

  /** The composer's pick of a config option (model, effort, Fast, working mode, approval) */
  fun setConfig(sessionId: String, configId: String, value: String) {
    if (post(WebviewMsg.SetConfig(sessionId, configId, value))) return
    update(sessionId) { v ->
      v.copy(controls = v.controls.copy(options = v.controls.options.map { if (it.id == configId) it.copy(value = value) else it }))
    }
  }

  fun stop(sessionId: String) {
    if (!post(WebviewMsg.Stop(sessionId))) views[sessionId]?.let { views[sessionId] = it.copy(running = false) }
  }

  fun permission(sessionId: String, blockId: String, optionId: String) {
    if (post(WebviewMsg.Permission(sessionId, blockId, optionId))) return
    // A child's card leaves the child; the parent's turn runs on
    if (subagents.settleChildCard(sessionId, blockId)) return
    // The demo answers by dropping the card and finishing the turn
    val view = views[sessionId] ?: return
    views[sessionId] = view.copy(running = false, turns = view.turns.map { turn ->
      if (turn is AgentTurn) turn.copy(blocks = turn.blocks.filterNot { it is cc.hotic.acpira.model.PermissionBlock && it.id == blockId }) else turn
    })
  }

  /** Retry: the failed turn goes, its prompt runs again (`retryTurn`; `retry` restarts the session) */
  fun retryTurn(sessionId: String) {
    if (post(WebviewMsg.RetryTurn(sessionId))) return
    // The demo drops the failed turn and its prompt, then sends the prompt again
    val view = views[sessionId] ?: return
    if (view.turns.lastOrNull() !is AgentTurn) return
    val prompt = view.turns.getOrNull(view.turns.size - 2) as? UserTurn ?: return
    views[sessionId] = view.copy(turns = view.turns.dropLast(2))
    send(sessionId, prompt.text)
  }

  /**
   * Fork from a turn (or the session's last forkable reply when [turnIndex] is null): a new session holding the
   * transcript through that turn (apps/ios AppModel `fork` / `engineFork`). [turnIndex] counts from the session's first
   * turn (`turnsBefore` in for a windowed view). [agent] is explicit when the fork picker was used.
   */
  fun fork(sessionId: String, turnIndex: Int? = null, agent: String? = null, branch: Boolean = false, fromList: Boolean = false, excerpt: String? = null) {
    val opened: (String) -> Unit = { id -> openFork(id, fromList, sessionId, turnIndex, excerpt) }
    if (live) {
      if (branch && !supportsForkBranch) {
        showToast(t("host.forkBranchUnsupported", "host" to (computer ?: t("host.sessionCopyAnother"))))
        return
      }
      val wireTurn = when {
        turnIndex != null -> {
          val source = views[sessionId] ?: return
          if (turnIndex - source.turnsBefore !in source.turns.indices) return
          turnIndex
        }
        supportsForkLatest -> null
        else -> {
          val source = views[sessionId] ?: run { showToast(t("host.forkEmpty")); return }
          lastForkableTurn(source) ?: run { showToast(t(if (source.running) "host.forkRunning" else "host.forkEmpty")); return }
        }
      }
      awaiting = (feed.views.kept + listOfNotNull(feed.views.current?.id, sessionId)).toSet() to opened
      post(WebviewMsg.ForkSession(sessionId, wireTurn, agent, if (branch) true else null))
      return
    }
    val source = views[sessionId] ?: run { showToast(t("host.forkEmpty")); return }
    val resolved = turnIndex ?: lastForkableTurn(source) ?: run { showToast(t(if (source.running) "host.forkRunning" else "host.forkEmpty")); return }
    val at = resolved - source.turnsBefore
    if (at !in source.turns.indices) return
    val sourceSummary = summaries.firstOrNull { it.id == sessionId }
    val liveRoot = hasLiveBranchRoot(sourceSummary, summaries, lists::projectOf)
    val branchOf = if (branch) (if (liveRoot) sourceSummary?.branchOf else null) ?: sessionId else null
    val localizedPrefix = t("session.forkTitle", "title" to "")
    val keepTitle = (branch && liveRoot) || stripForkPrefix(source.title, localizedPrefix) != source.title.trim()
    val (forkView, summary) = demoFork(source, at, "demo-${++demoSeq}", now().toString(), agent, branchOf, keepTitle)
    views[forkView.id] = forkView
    summaries = listOf(summary) + summaries
    opened(forkView.id)
  }

  /**
   * Starts a session of [agent] in [cwd] (a chat when null) and sends [text] once the engine has opened it. [picked] are
   * the new-session page's controls, replayed over what the engine started it with before the first prompt goes
   * (logic/DraftPicks.kt, apps/ios AppModel+Engine.swift `apply`)
   */
  fun start(agent: String?, cwd: String?, text: String, attachments: List<Draft> = emptyList(), picked: SessionControls? = null) {
    val body = text.trim()
    val replace: (String) -> Unit = { id ->
      val at = path.indexOfLast { it is Screen.New }
      if (at >= 0) path[at] = Screen.Chat(id) else path.add(Screen.Chat(id))
      val made = views[id]?.controls
      if (picked != null && made != null) {
        val replay = replayPicks(picked, made)
        replay.mode?.let { setMode(id, it) }
        for ((option, value) in replay.config) setConfig(id, option, value)
      }
      if (body.isNotEmpty() || attachments.isNotEmpty()) send(id, body, attachments)
    }
    if (live) {
      awaiting = (feed.views.kept + listOfNotNull(feed.views.current?.id)).toSet() to replace
      // A chat gets a fresh folder of its own from the engine; an engine that is no project shell ignores the flag
      val chat = startsChat(cwd)
      post(WebviewMsg.NewSession(agent = agent, cwd = if (chat) null else cwd, chat = if (chat) true else null, settings = picked?.let(::captureTurnSettings)))
      return
    }
    val id = "demo-${++demoSeq}"
    val stamp = now().toString()
    val chosen = agent ?: settings.defaultAgent
    val folder = cwd ?: "${chatRoot ?: "/"}/chat-$demoSeq"
    views[id] = SessionView(id = id, agent = chosen, title = body.take(40).ifEmpty { t("session.new") }, cwd = folder, createdAt = stamp, updatedAt = stamp)
    summaries = listOf(SessionSummary(id = id, title = views[id]!!.title, agent = chosen, cwd = folder, updatedAt = stamp)) + summaries
    replace(id)
  }

  /** New-session controls by agent (HostMsg.Controls): the new session page's model chip before a session exists */
  val agentControls = mutableStateMapOf<String, List<ConfigControl>>()
  private val draftModeStates = mutableStateMapOf<String, SessionControls>()

  /**
   * The engine's new-session controls for a folder on an SSH host, by [hostControlsKey]: there the agent may start in the
   * host's engine, with the host CLI's own config and models, so the agent-wide lists above do not fit
   */
  val hostControls = mutableStateMapOf<String, List<ConfigControl>>()

  /** The slash commands the same answers carry (by agent, or by [hostControlsKey]): a new session's `/` list */
  val agentCommands = mutableStateMapOf<String, List<cc.hotic.acpira.model.SlashCommand>>()

  /** Agents (or [hostControlsKey]s) given their one fresh probe on this wire (store/Composing.kt `probeUnknownControls`) */
  internal val probedControls = HashSet<String>()

  /** The composer's `@` file search, answered by the engine's `files` (store/FileSearch.kt) */
  val fileSearch = FileSearch { query, seq -> post(WebviewMsg.SearchFiles(query, seq)) }

  /**
   * The same answers' remembered per-model controls (by agent, or by [hostControlsKey]): a new session's sidekick pick,
   * which no session answers, takes its level select from them (TurnEdit.kt `seatSidekickEffort`)
   */
  val agentShapes = mutableStateMapOf<String, cc.hotic.acpira.model.ModelShapes>()

  /** What a new session of [agent] in [cwd] offers before it runs: a host folder's own answer, else the agent's */
  fun newSessionControls(agent: String, cwd: String?): List<ConfigControl> =
    hostControlsKey(agent, cwd)?.let { hostControls[it].orEmpty() } ?: agentControls[agent].orEmpty()

  /**
   * The controls a new session of [agent] in [cwd] starts with (apps/ios AppModel `controls(for:)`): those of its latest
   * session while a view of it is kept on older engines; newer engines send mode state with their answer
   * ([loadControls]), else in the demo a fixture of the agent's or the showcase's. A host folder reads a kept session
   * there or that folder's answer, never another machine's list
   */
  fun controlsFor(agent: String, cwd: String?): SessionControls {
    draftModeStates[hostControlsKey(agent, cwd) ?: agent]?.let { return it.copy(options = knownControls(agent, cwd).orEmpty()) }
    hostControlsKey(agent, cwd)?.let { key ->
      val kept = summaries.filter { it.agent == agent && it.cwd == cwd }.maxByOrNull { it.updatedAt }?.let { views[it.id]?.controls }
      if (kept != null && kept.options.isNotEmpty()) return kept
      return SessionControls(options = hostControls[key].orEmpty())
    }
    val latest = summaries.filter { it.agent == agent }.maxByOrNull { it.updatedAt }?.let { views[it.id]?.controls }
    if (latest != null && latest.options.isNotEmpty()) return latest
    agentControls[agent]?.takeIf { it.isNotEmpty() }?.let { return SessionControls(options = it) }
    val fallback = if (live) null else {
      views.values.filter { it.agent == agent && it.id.startsWith("fx-") && it.controls.options.isNotEmpty() }.minByOrNull { it.id }?.controls
        ?: demoShowcase
    }
    return latest ?: fallback ?: SessionControls()
  }

  /** The demo's showcase fixture's controls, the new session page's last resort without an engine */
  private val demoShowcase: SessionControls? by lazy { Fixtures.session(context, "showcase")?.controls }

  /**
   * The per-model parameters a model pick on the new session page reshapes with (apps/ios `shapes(for:)`): the engine's
   * answer, else those a kept view of the agent carries
   */
  fun newSessionShapes(agent: String, cwd: String?): ModelShapes? {
    hostControlsKey(agent, cwd)?.let { return agentShapes[it] }
    return agentShapes[agent] ?: views.values.firstOrNull { it.agent == agent && it.modelShapes != null }?.modelShapes
  }

  /** The engine's last answer for a new session of [agent] in [cwd], null before one came */
  fun knownControls(agent: String, cwd: String?): List<ConfigControl>? {
    val key = hostControlsKey(agent, cwd) ?: return agentControls[agent]
    return hostControls[key]
  }

  /**
   * The built-in agent with no model source yet, as the engine's answer shows it (an approval select, no model): its
   * first prompt can only fail, so a new session starts on it only when picked or when nothing else can start
   * (apps/ios AppModel `lacksModel`)
   */
  fun lacksModel(agent: String, cwd: String?): Boolean =
    agent == BUILTIN_AGENT && knownControls(agent, cwd)?.let { it.isNotEmpty() && it.none(::isModelControl) } == true

  /**
   * Asks for every agent not answered yet, so a switch on the new session page finds the agent's models at once instead
   * of dropping the model chip for the round trip (apps/ios `prefetchControls`)
   */
  fun prefetchControls(agents: List<String>, cwd: String?) {
    for (agent in agents) if (knownControls(agent, cwd) == null) loadControls(agent, cwd)
  }

  /**
   * An agent the engine knows no models for yet (never run on that computer, no probe) gets one fresh probe on this wire:
   * the phone only starts its CLI with the first prompt (apps/ios `probeUnknownControls`)
   */
  fun probeUnknownControls(agent: String, cwd: String?) {
    val key = hostControlsKey(agent, cwd) ?: agent
    if (!live || knownControls(agent, cwd)?.isEmpty() != true || key in probedControls) return
    probedControls += key
    loadControls(agent, cwd, fresh = true)
  }

  /**
   * Asks the engine for an agent's new-session controls, for [cwd] when it is on an SSH host; the demo reads them off one
   * of the agent's views
   */
  fun loadControls(agent: String, cwd: String? = null, fresh: Boolean = false) {
    if (post(WebviewMsg.Controls(agent, fresh = if (fresh) true else null, cwd = cwd?.takeIf { hostControlsKey(agent, it) != null }))) return
    if (agentControls[agent] == null) {
      agentControls[agent] = views.values.firstOrNull { it.agent == agent && it.controls.options.isNotEmpty() }?.controls?.options.orEmpty()
    }
  }

  /**
   * A folder picked by hand (apps/ios AppModel `addProject`): first in the folder menus, and registered with the engine,
   * which puts it at the end of the user's order (back on the list if it was taken off)
   */
  fun addProject(path: String) {
    val folder = path.trim()
    if (folder.isEmpty() || lists.projectOf(folder) != folder) return
    addedProjects = listOf(folder) + addedProjects.filter { it != folder }
    if (!post(WebviewMsg.AddProject(folder)) && folder !in projectOrder) projectOrder = projectOrder + folder
  }

  fun togglePin(id: String) {
    val s = summaries.firstOrNull { it.id == id } ?: return
    val pinned = s.pinned != true
    if (!post(WebviewMsg.PinSession(id, pinned))) summaries = summaries.map { if (it.id == id) it.copy(pinned = pinned) else it }
  }

  fun delete(id: String) {
    if (!post(WebviewMsg.DeleteSession(id))) summaries = summaries.filter { it.id != id }
  }

  fun showToast(text: String) {
    toast = text
    scope.launch {
      delay(TOAST_MS)
      if (toast == text) toast = null
    }
  }

  internal fun update(id: String, change: (SessionView) -> SessionView) {
    views[id]?.let { views[id] = change(it) }
  }

  // The engine

  private fun connect(transport: EngineTransport, blobBase: String?) {
    connection = Connection.Connecting
    val language = cc.hotic.acpira.i18n.L10n.locale
    val hello = Hello(
      requestId = "hello-1",
      client = ClientInfo("acpira-android", appVersion(), EngineClient.capabilities),
      // projects: the app lists sessions by folder, so the engine never starts a session without one
      env = ShellEnv(hostLanguage = language, blobBase = blobBase, projects = true),
    )
    val c = EngineClient(transport, hello)
    client = c
    // listPatches: the whole list is hundreds of KB and changes whenever any session starts, waits or ends. window: a
    // long session's whole view is tens of MB, more than a paired link's send queue holds, so views open on their tail
    c.post(WebviewMsg.Ready(patches = true, listPatches = true, window = true, textAppends = true, subagentPatches = true))
    scope.launch(Dispatchers.Main) { c.events.collect { receive(it) } }
    // The wire is read and decoded off the main thread (a long session's init is megabytes); pushes land on it
    c.start(CoroutineScope(scope.coroutineContext + Dispatchers.Default))
  }

  private fun appVersion(): String = runCatching {
    context.packageManager.getPackageInfo(context.packageName, 0).versionName
  }.getOrNull() ?: "0"

  private fun receive(event: EngineEvent) {
    when (event) {
      is EngineEvent.Connected -> {
        engineFeatures = event.ok.features.orEmpty()
        connection = Connection.Live
      }
      is EngineEvent.Host -> receive(event.message)
      is EngineEvent.Platform -> when (val r = event.request) {
        is PlatformRequest.Toast -> showToast(r.text)
        else -> {}
      }
      is EngineEvent.Dropped -> {
        Log.w(TAG, "dropped ${event.reason}")
        showToast(t("mobile.engine.dropped"))
        // Most likely the view the chat on screen waits for: the toast goes, so its wait page keeps the sentence
        onScreenChat()?.let { if (views[it] == null) unavailable[it] = t("mobile.engine.dropped") }
      }
      is EngineEvent.Incompatible -> showToast(t(if (event.engineVersion < SidecarProtocol.VERSION) "mobile.engine.updateComputer" else "mobile.engine.updateApp"))
      is EngineEvent.Closed -> {
        Log.i(TAG, "closed ${event.reason}")
        connection = Connection.Closed(event.reason)
        holdClock()
        settleResync(false)
        // A paired computer's wire has its own screens for an ended connection; the development engine gets a toast
        val ended = onClosed
        if (ended != null) ended(event.reason) else showToast(t("mobile.engine.disconnected"))
      }
    }
  }

  private fun receive(message: HostMsg) {
    when (message) {
      is HostMsg.Init -> {
        // The engine starts its record of what the page holds over: nothing asked before is answered any more
        earlierAsked.values.forEach { it.cancel() }
        earlierAsked.clear()
        val s = message.state
        agents = s.agents
        settings = s.settings
        engineSummaries = s.sessions
        engineListRev = 0
        summaries = lists.shown(s.sessions, fresh = resumed)
        lists.init(s)
        chatRoot = s.chats
        home = s.home
        s.categories?.projects?.let { projectOrder = it }
        media.init(s)
        present(message)
        synced = true
        settleResync(true)
        if (resumed) reopen() else if (!away) onScreenChat()?.takeIf { feed.views.current?.id != it }?.let(::select)
        // The launch asks: a session to open, or one to start
        options.session?.let {
          if (path.none { p -> p is Screen.Chat }) {
            push(Screen.Chat(it))
            subagentRoute()?.let { route -> path.add(route) }
          }
        }
        options.terminal?.let { if (path.none { p -> p is Screen.Terminal }) openTerminal(it) }
        if (options.start && path.none { it is Screen.Chat }) start(options.agent, null, options.prompt.orEmpty())
      }
      is HostMsg.Agents -> agents = message.agents
      is HostMsg.Sessions -> {
        engineSummaries = message.sessions
        engineListRev = 0
        summaries = lists.shown(message.sessions)
        settleResync(true)
      }
      is HostMsg.ListPatch -> engineListRev?.let { rev ->
        // A patch that does not fit the held list (one before it failed to decode) asks for the whole list, once
        val list = message.patch.apply(engineSummaries, rev)
        if (list == null) {
          engineListRev = null
          post(WebviewMsg.ResyncSessions)
        } else {
          engineSummaries = list
          engineListRev = message.patch.rev
          summaries = lists.shown(list)
        }
      }
      is HostMsg.Categories -> { message.categories.projects?.let { projectOrder = it }; lists.follow(message.categories) }
      is HostMsg.Settings -> settings = message.settings
      is HostMsg.Controls -> {
        val key = hostControlsKey(message.agent, message.cwd)
        if (key != null) {
          if (message.controls.isNotEmpty() || hostControls[key].isNullOrEmpty()) hostControls[key] = message.controls
        } else if (message.controls.isNotEmpty() || agentControls[message.agent].isNullOrEmpty()) {
          agentControls[message.agent] = message.controls
        }
        val target = key ?: message.agent
        val modes = message.modeState
        if (modes != null) draftModeStates[target] = modes
        else if (message.controls.isNotEmpty()) draftModeStates.remove(target)
        if (message.commands.isNotEmpty() || agentCommands[target].isNullOrEmpty()) agentCommands[target] = message.commands
        message.shapes?.let { agentShapes[target] = it }
      }
      is HostMsg.Files -> fileSearch.receive(message.seq, message.files)
      is HostMsg.Session -> {
        // A whole view is also the answer to a loadEarlier the engine could not cut a chunk for
        earlierAnswered(message.session.id)
        present(message)
      }
      is HostMsg.Earlier -> {
        earlierAnswered(message.chunk.id)
        // Nothing in the session changed, so nothing else follows it: the view on screen only starts earlier. A view
        // kept off screen grows in the feed, which `select` reads
        (feed.receive(message) as? SessionFeed.Outcome.Show)?.view?.let { views[it.id] = it }
      }
      is HostMsg.MalformedSessionUpdate -> {
        message.id?.let(::earlierAnswered)
        present(message)
      }
      is HostMsg.Patch, HostMsg.NoSession -> present(message)
      is HostMsg.SideChat -> handoffAnswered(message.requestId, message.error)
      is HostMsg.SessionUnavailable -> {
        if (returningSession == message.id) returningSession = null
        if (views[message.id] == null) unavailable[message.id] = message.reason
      }
      is HostMsg.LocalDir -> folders.receive(message)
      is HostMsg.Providers -> sources.receive(message)
      is HostMsg.ProviderProbed -> sources.receive(message)
      is HostMsg.Usage -> usageView = message.view
      is HostMsg.Accounts -> chat.accounts = message.accounts
      is HostMsg.EditTurnResult -> editAnswered(message.requestId, message.error)
      is HostMsg.ImageBlob, is HostMsg.StagedFile -> media.receive(message)
      is HostMsg.Subagent -> subagents.receive(message)
      is HostMsg.SubagentPatch -> subagents.receivePatch(message)
      is HostMsg.MalformedSubagentPatch -> subagents.receiveMalformedPatch(message)
      is HostMsg.ProjectFile, is HostMsg.SessionChanges, is HostMsg.DiffSource -> files.receive(message)
      is HostMsg.TerminalOutput, is HostMsg.TerminalState -> terminals.receive(message)
      else -> lists.receive(message)
    }
  }

  private fun present(message: HostMsg) {
    when (val outcome = feed.receive(message)) {
      is SessionFeed.Outcome.Show -> {
        val view = outcome.view ?: run {
          returningSession = null
          return
        }
        val wasReturning = returningSession == view.id
        val wasCarried = view.id in carried
        val previous = views[view.id]
        if (wasReturning) returningSession = null
        if ((wasReturning || wasCarried) && previous != null && previous != view) {
          catchUpTicks[view.id] = (catchUpTicks[view.id] ?: 0L) + 1L
        }
        // Only the views the feed keeps stay, so a long transcript is not held past its cache bound
        val kept = feed.views.kept.toSet()
        // Views carried over from the wire before stay too, while the bound leaves them room; one this wire shows
        // becomes the feed's own
        if (carried.isNotEmpty()) {
          val left = carried.filter { it !in kept }
          carried = left.takeLast(maxOf(0, VIEW_CACHE_ENTRIES - kept.size))
        }
        val keep = if (carried.isEmpty()) kept else kept + carried
        views.keys.filter { it !in keep }.forEach { views.remove(it) }
        views[view.id] = view
        unavailable.remove(view.id)
        // The engine's view of the chat on screen, back in the foreground: the clock runs on the engine's times again
        if (clockHeld != null && !away && view.id == onScreenChat()) clockHeld = null
        // A prompt still on its way gives up its place once the session shows the engine's copy
        outgoing[view.id]?.let { sent ->
          val left = sent.left(view)
          if (left.isEmpty()) outgoing.remove(view.id) else outgoing[view.id] = left
        }
        lists.settle(view)
        awaiting?.let { (known, then) ->
          if (view.id !in known) {
            awaiting = null
            then(view.id)
          }
        }
      }
      SessionFeed.Outcome.Unchanged -> {}
      SessionFeed.Outcome.Resync -> client?.post(WebviewMsg.Resync)
    }
  }

  fun close() {
    settleResync(false)
    client?.stop()
  }

  /**
   * Takes over the screens of the model before this one, a lost wire to the same computer (apps/ios AppModel+Engine
   * `resume`): the lists, the views and the stack stay as they were while this wire syncs, and what the old wire may
   * not have delivered goes out again once this one's init is in
   */
  fun resume(from: AppModel) {
    agents = from.agents
    settings = from.settings
    draftModeStates.putAll(from.draftModeStates)
    agentControls.putAll(from.agentControls); hostControls.putAll(from.hostControls); agentShapes.putAll(from.agentShapes); agentCommands.putAll(from.agentCommands)
    summaries = from.summaries
    from.views.forEach { (id, v) -> views[id] = v }
    // Least recently shown first: what the wire before still carried itself, then its own feed's order
    carried = (from.carried + from.feed.views.kept).distinct().filter { it in views }
    from.outgoing.forEach { (id, o) -> outgoing[id] = o }
    chat.adopt(from.chat)
    chatRoot = from.chatRoot
    usageView = from.usageView
    home = from.home
    projectOrder = from.projectOrder
    addedProjects = from.addedProjects
    lists.resume(from.lists)
    path.addAll(from.path)
    replay = from.replay + (from.client?.unsent() ?: emptyList())
    clockHeld = from.clockHeld
    away = from.away
    resumed = true
  }

  /**
   * After a resumed wire's init: its view starts on no session, so the chat on screen is opened again, then the held
   * actions go out in order. The engine refuses an action for a session its view does not show, so one for another
   * session switches the view to it first and back after
   */
  private fun reopen() {
    val onScreen = path.lastOrNull { it is Screen.Chat }?.let { (it as Screen.Chat).id }
    onScreen?.let { select(it, preserveView = true) }
    val held = replay
    replay = emptyList()
    var shown = onScreen
    for (action in held) {
      val target = sessionOf(action)
      if (target != null && target != shown) {
        post(WebviewMsg.SelectSession(target))
        shown = target
      }
      post(action)
    }
    if (shown != onScreen && onScreen != null) post(WebviewMsg.SelectSession(onScreen))
  }

  companion object {
    /** The built-in agent's id (providers.ts BUILTIN_AGENT_ID): the one with model sources */
    const val BUILTIN_AGENT = "acpira"
    private const val TAG = "acpira"
    private const val TOAST_MS = 3200L
    /** How long a loadEarlier waits for its answer before the reader may ask again */
    private const val EARLIER_WAIT_MS = 15_000L
    /** Upper bound on waiting for a pull-to-refresh ResyncSessions answer */
    private const val RESYNC_WAIT_MS = 2_000L
  }
}

private fun sessionOf(action: WebviewMsg): String? = when (action) {
  is WebviewMsg.Send -> action.sessionId
  is WebviewMsg.Stop -> action.sessionId
  is WebviewMsg.Permission -> action.sessionId
  is WebviewMsg.Answer -> action.sessionId
  is WebviewMsg.SendQueued -> action.sessionId
  is WebviewMsg.SetMode -> action.sessionId
  is WebviewMsg.SetConfig -> action.sessionId
  is WebviewMsg.BuildPlan -> action.sessionId
  is WebviewMsg.SteerQueued -> action.sessionId
  is WebviewMsg.Dequeue -> action.sessionId
  is WebviewMsg.Goal -> action.sessionId
  is WebviewMsg.EditTurn -> action.edit.sessionId
  else -> null
}

/** Where [AppModel.hostControls] keeps an agent's answer for a folder on an SSH host (`ssh://<alias>/<path>`); null otherwise */
fun hostControlsKey(agent: String, cwd: String?): String? = cwd?.takeIf { it.startsWith("ssh://") }?.let { "$it\n$agent" }

private fun demoFork(source: SessionView, at: Int, id: String, stamp: String, agent: String?, branchOf: String?, keepTitle: Boolean): Pair<SessionView, SessionSummary> {
  val target = agent ?: source.agent
  val title = if (keepTitle) source.title else t("session.forkTitle", "title" to source.title)
  val view = source.copy(
    forkedFrom = cc.hotic.acpira.model.ForkOrigin(source.id, source.turnsBefore + at),
    id = id, agent = target, title = title, turns = source.turns.take(at + 1), running = false, queued = null, createdAt = stamp, updatedAt = stamp,
  )
  val summary = SessionSummary(id = id, title = title, agent = target, cwd = source.cwd, updatedAt = stamp, accountId = source.accountId, branchOf = branchOf)
  return view to summary
}
