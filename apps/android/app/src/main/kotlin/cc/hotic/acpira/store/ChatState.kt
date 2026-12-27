package cc.hotic.acpira.store

import android.content.Context
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import cc.hotic.acpira.logic.ComposerControls
import cc.hotic.acpira.logic.TurnEdit
import cc.hotic.acpira.logic.controlsForTurn
import cc.hotic.acpira.logic.editTurnConfig
import cc.hotic.acpira.logic.isModelControl
import cc.hotic.acpira.logic.openTurnControls
import cc.hotic.acpira.logic.SessionLinks
import cc.hotic.acpira.model.ModelShapes
import cc.hotic.acpira.model.TurnSettings
import cc.hotic.acpira.model.AccountInfo
import cc.hotic.acpira.model.ConfigControl
import cc.hotic.acpira.model.SessionControls
import cc.hotic.acpira.model.WireJson
import cc.hotic.acpira.model.WebviewMsg
import cc.hotic.acpira.ui.Staged
import kotlinx.coroutines.MainScope
import kotlinx.serialization.builtins.ListSerializer

/**
 * The chat's own state beside the engine's views (apps/ios AppModel's `drafts`, `accounts`): each session's unsent
 * draft and the prompt being rewritten in it, the stored logins with their quotas, the account sheet on screen. Held by
 * the app model ([AppModel.chat]) and carried to the model of a new wire to the same computer
 */
class ChatState(context: Context, demo: Boolean) {
  private val drafts = HashMap<String, ChatDraft>()
  internal var linkedTurn by mutableStateOf<SessionLinks.Parsed?>(null)
  internal var pendingHandoff by mutableStateOf<WebviewMsg.SideChat?>(null)
  // Before the first send there is no session id. The entry's agent and folder identify its draft.
  private val newDrafts = HashMap<Screen.New, NewSessionDraft>()

  fun newDraft(screen: Screen.New): NewSessionDraft = newDrafts.getOrPut(screen) { NewSessionDraft() }

  fun parkNewDraft(screen: Screen.New, draft: NewSessionDraft) {
    if (draft.composer.text.isEmpty() && draft.composer.staged.isEmpty()) newDrafts.remove(screen, draft)
  }

  /** The unsent prompt and attachments of one session: leaving the chat and coming back keeps them */
  fun draft(id: String): ChatDraft = drafts.getOrPut(id) { ChatDraft() }

  /** Drafts waiting on the engine's answer to an edit, by the edit's request id */
  internal fun draftAwaiting(request: String): Pair<String, ChatDraft>? =
    drafts.entries.firstOrNull { it.value.pending?.request == request }?.let { it.key to it.value }

  /** Every stored login the engine lists (HostMsg.Accounts); the demo's fixture accounts without one */
  var accounts by mutableStateOf(if (demo) demoAccounts(context) else emptyList())

  /** The session whose account sheet is up (NativeAccountSheet), null while none is */
  var accountSheet by mutableStateOf<String?>(null)

  /** The demo's own timers (a build going on after its plan card) */
  internal val scope = MainScope()

  /** A new wire to the same computer keeps the drafts and the logins the screens showed */
  fun adopt(from: ChatState) {
    drafts.putAll(from.drafts)
    linkedTurn = from.linkedTurn
    newDrafts.putAll(from.newDrafts)
    accounts = from.accounts
  }

  private fun demoAccounts(context: Context): List<AccountInfo> = runCatching {
    val text = context.assets.open("fixtures/accounts.json").bufferedReader().use { it.readText() }
    WireJson.decodeFromString(ListSerializer(AccountInfo.serializer()), text)
  }.getOrDefault(emptyList())
}

/** Keep the destination and its controls with the unsent first prompt when the page is reopened. */
class NewSessionDraft {
  val composer = ChatDraft()
  var pickedAgent by mutableStateOf<String?>(null)
  /** Null follows the entry's default folder, an empty string selects a chat. */
  var pickedCwd by mutableStateOf<String?>(null)
  private val picks = mutableStateMapOf<String, TurnSettings>()

  fun pickMode(key: String, value: String) {
    picks[key] = (picks[key] ?: TurnSettings()).copy(modeId = value)
  }

  fun pickConfig(key: String, shown: SessionControls, id: String, value: String) {
    val control = shown.options.firstOrNull { it.id == id } ?: return
    val pick = picks[key] ?: TurnSettings()
    val config = pick.config.toMutableMap()
    if (isModelControl(control) && control.value != value) {
      shown.options.filter { ComposerControls.isReasoning(it) || it.category in listOf("model_config", "speed") }.forEach { config.remove(it.id) }
    }
    config[id] = value
    picks[key] = pick.copy(config = config)
  }

  fun controls(key: String, base: SessionControls, catalog: List<ConfigControl>?, shapes: ModelShapes?): SessionControls {
    val live = if (catalog.isNullOrEmpty()) base else base.copy(options = catalog)
    val pick = picks[key] ?: return live
    var next = openTurnControls(live, pick, shapes)
    val side = next.options.firstOrNull { it.category == ComposerControls.sidekickCategory }
    if (side != null) pick.config[side.id]?.takeIf { v -> side.options.any { it.id == v } }?.let {
      next = controlsForTurn(editTurnConfig(next, next, side.id, it, shapes), pick)
    }
    val approval = controlsForTurn(live, pick).options.firstOrNull { it.id == "approval" } ?: return next
    if (next.options.none { it.id == approval.id }) return next.copy(options = listOf(approval) + next.options)
    return next.copy(options = next.options.map { if (it.id == approval.id) approval else it })
  }

  /** A preview can be stale. Only explicit, still-offered picks may override the engine. */
  fun startControls(key: String, shown: SessionControls): SessionControls {
    val pick = picks[key]
    return shown.copy(modeId = shown.modeId?.takeIf { it == pick?.modeId },
      options = shown.options.filter { it.value != null && it.value == pick?.config?.get(it.id) })
  }
}

/** One session's composer contents (apps/ios ComposerDraft) */
@Stable
class ChatDraft {
  var text by mutableStateOf("")
  var staged by mutableStateOf<List<Staged>>(emptyList())
  /** A sent prompt being rewritten in the composer (PromptEdit.swift); null while the composer writes a new one */
  var edit by mutableStateOf<TurnEdit<Staged>?>(null)
  /** An edit sent and not answered yet: a refusal puts it back */
  internal var pending: PendingEdit? = null
  /** The `draft` launch extra went in once */
  internal var seeded = false
}

/** An edit on its way: the request, the edit and what the composer held when it was sent */
internal data class PendingEdit(val request: String, val edit: TurnEdit<Staged>, val text: String, val staged: List<Staged>)
