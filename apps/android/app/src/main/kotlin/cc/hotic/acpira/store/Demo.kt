package cc.hotic.acpira.store

import android.content.Context
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.model.AgentInfo
import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.QueuedPrompt
import cc.hotic.acpira.model.SessionState
import cc.hotic.acpira.model.SessionSummary
import cc.hotic.acpira.model.SessionView
import cc.hotic.acpira.model.TextBlock
import cc.hotic.acpira.model.ThoughtBlock
import cc.hotic.acpira.model.ToolCallBlock
import cc.hotic.acpira.model.ToolKind
import cc.hotic.acpira.model.ToolStatus
import cc.hotic.acpira.model.TurnStop
import cc.hotic.acpira.model.UserTurn
import cc.hotic.acpira.model.WireJson
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import java.time.Instant

/**
 * The synthetic sessions the iOS app's demo shows (apps/ios AcpiraFixtures/synthetic, synced into assets/fixtures by
 * the build): the same files, so a screenshot of a fixture on either phone compares like for like
 */
object Fixtures {
  /** Fixture names that hold a SessionView (AcpiraFixtures Fixtures.sessionNames) */
  val sessionNames = listOf(
    "showcase", "running", "streaming", "question", "queued", "stopped", "empty", "diagrams", "media", "plan", "notices",
    "records", "context", "failure", "login", "readonly", "closed", "error", "connecting", "goal", "subagents",
    "builtin", "fusion", "sidekicks",
  )

  private fun read(context: Context, name: String): String? =
    runCatching { context.assets.open("fixtures/$name.json").bufferedReader().use { it.readText() } }.getOrNull()

  fun session(context: Context, name: String): SessionView? =
    read(context, name)?.let { runCatching { WireJson.decodeFromString(SessionView.serializer(), it) }.getOrNull() }

  fun agents(context: Context): List<AgentInfo> =
    read(context, "agents")?.let { WireJson.decodeFromString(ListSerializer(AgentInfo.serializer()), it) }.orEmpty()

  fun sessions(context: Context): List<SessionSummary> =
    read(context, "sessions")?.let { WireJson.decodeFromString(ListSerializer(SessionSummary.serializer()), it) }.orEmpty()

  /** The fixtures' "now": timestamps are written relative to it */
  fun now(context: Context): Instant = read(context, "clock")
    ?.let { runCatching { Instant.parse(WireJson.parseToJsonElement(it).jsonObject["now"]!!.jsonPrimitive.content) }.getOrNull() }
    ?: Instant.now()
}

/**
 * The reply a prompt gets while no engine is connected (apps/ios Logic/DemoReply.swift): a short thought, one read in
 * the project, and a paragraph saying where the reply comes from and echoing the prompt
 */
object DemoReply {
  fun turn(prompt: String, cwd: String, startedMs: Double): AgentTurn {
    val quoted = prompt.lines().joinToString("\n") { "> $it" }
    val project = cwd.split('/').lastOrNull { it.isNotEmpty() } ?: cwd
    return AgentTurn(
      blocks = listOf(
        ThoughtBlock(text = t("mobile.demo.thought"), startedAt = startedMs, durationSec = 2.0),
        ToolCallBlock(id = "demo-read-${startedMs.toLong()}", kind = ToolKind.read, verb = t("verb.read"), target = "README.md", targetMono = true, status = ToolStatus.completed),
        TextBlock(markdown = t("mobile.demo.reply", "project" to project) + if (quoted.isBlank()) "" else "\n\n$quoted"),
      ),
      startedAt = startedMs,
      endedAt = startedMs + 3000,
      stop = TurnStop.end_turn,
    )
  }
}

private const val DEMO_STEP_MS = 700L
private const val DEMO_WORD_MS = 60L

internal fun AppModel.loadDemo() {
  val fixtures = Fixtures.sessionNames.mapNotNull { name -> Fixtures.session(context, name)?.let { name to it } }
  val showcase = fixtures.firstOrNull { it.first == "showcase" }?.second
  val list = Fixtures.sessions(context).toMutableList()
  // A listed session opens the fixture with its title, or the showcase dressed as that session
  for (s in list) {
    val base = fixtures.firstOrNull { it.second.title == s.title }?.second ?: showcase ?: continue
    views[s.id] = base.copy(id = s.id, title = s.title, agent = s.agent, cwd = s.cwd)
  }
  // Fixtures no listed session points at stay reachable by name
  for ((name, view) in fixtures) if (list.none { it.title == view.title }) views["fx-$name"] = view.copy(id = "fx-$name")
  // One session with background work, so the list shows every state mark
  list.indexOfFirst { it.title == "上下文压缩" }.takeIf { it >= 0 }?.let { list[it] = list[it].copy(state = SessionState.background) }
  summaries = list
  agents = Fixtures.agents(context)
  chatRoot = "/Users/dev/.acpira/chats"
  when (options.screen) {
    "chat" -> path.add(Screen.Chat(fixtureId(options.fixture)))
    // The review pages over the fixture's chat; `file` opens its first changed file
    "changes", "file" -> {
      val id = fixtureId(options.fixture)
      path.add(Screen.Chat(id))
      path.add(Screen.Changes(id))
      if (options.screen == "file") FileReads.demoChanges(views[id]).firstOrNull()?.let { path.add(Screen.File(id, it.path)) }
    }
    "new" -> path.add(Screen.New())
    "settings" -> path.add(Screen.Settings)
    "general" -> { path.add(Screen.Settings); path.add(Screen.GeneralSettings) }
    "appearance" -> { path.add(Screen.Settings); path.add(Screen.AppearanceSettings) }
    "agents" -> { path.add(Screen.Settings); path.add(Screen.AgentsSettings) }
    "connections" -> { path.add(Screen.Settings); path.add(Screen.ConnectionsSettings) }
    "about" -> { path.add(Screen.Settings); path.add(Screen.AboutSettings) }
    "usage" -> {
      path.add(Screen.Settings)
      path.add(Screen.Usage)
    }
  }
  subagentRoute()?.let { path.add(it) }
}

/** The session a fixture name opens */
private fun AppModel.fixtureId(name: String): String {
  val title = Fixtures.session(context, name)?.title ?: return summaries.firstOrNull()?.id.orEmpty()
  return summaries.firstOrNull { it.title == title }?.id ?: "fx-$name"
}

internal fun AppModel.demoSend(sessionId: String, text: String) {
  val view = views[sessionId] ?: return
  // Behind a running turn the prompt queues; the turn's end sends it
  if (view.running) {
    views[sessionId] = view.copy(queued = view.queued.orEmpty() + QueuedPrompt("q-${++demoSeq}", text))
    return
  }
  val started = now().toEpochMilli().toDouble()
  val reply = DemoReply.turn(text, view.cwd, started)
  views[sessionId] = view.copy(turns = view.turns + UserTurn(text = text), running = true)
  outgoing.remove(sessionId)
  // The reply streams in: the thought, the read, then the paragraph a few words at a time
  scope.launch {
    val blocks = reply.blocks
    for (n in 1 until blocks.size) {
      delay(DEMO_STEP_MS)
      update(sessionId) { v -> v.copy(turns = v.turns.dropLastWhile { it is AgentTurn && it.endedAt == null } + reply.copy(blocks = blocks.take(n), endedAt = null, stop = null)) }
    }
    val replyText = (blocks.last() as TextBlock).markdown
    val words = replyText.split(" ")
    for (n in 1..words.size step 3) {
      delay(DEMO_WORD_MS)
      val partial = TextBlock(markdown = words.take(n).joinToString(" "), streaming = true)
      update(sessionId) { v -> v.copy(turns = v.turns.dropLastWhile { it is AgentTurn && it.endedAt == null } + reply.copy(blocks = blocks.dropLast(1) + partial, endedAt = null, stop = null)) }
    }
    update(sessionId) { v -> v.copy(running = false, turns = v.turns.dropLastWhile { it is AgentTurn && it.endedAt == null } + reply.copy(endedAt = now().toEpochMilli().toDouble())) }
    views[sessionId]?.queued?.firstOrNull()?.let { next ->
      update(sessionId) { v -> v.copy(queued = v.queued?.drop(1)?.takeIf { it.isNotEmpty() }) }
      demoSend(sessionId, next.text)
    }
  }
}
