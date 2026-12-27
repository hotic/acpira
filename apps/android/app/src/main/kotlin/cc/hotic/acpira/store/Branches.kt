package cc.hotic.acpira.store

import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.logic.SessionLinks
import cc.hotic.acpira.model.AgentTurn
import cc.hotic.acpira.model.Draft
import cc.hotic.acpira.model.RemoteFolder
import cc.hotic.acpira.model.SessionSummary
import cc.hotic.acpira.model.SessionView
import cc.hotic.acpira.model.TextContext
import cc.hotic.acpira.model.TurnStop
import cc.hotic.acpira.model.UserTurn
import cc.hotic.acpira.model.WebviewMsg
import cc.hotic.acpira.ui.Staged
import cc.hotic.acpira.ui.quoteStaged
import java.util.UUID
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

// apps/ios Store/AppModel+Branches.swift. An old window without its preceding round count cannot name a round.
internal fun SessionView.replyLink(index: Int): String {
  val round = rounds().getOrNull(index - turnsBefore)
  return SessionLinks.link(id, SessionLinks.Locator(turn = round))
}

// -1 asks for more history. The prompt or the beginning of the answer may precede the visible window.
internal fun SessionView.linkedIndex(round: Long): Int? {
  if (turnsBefore > 0 && round <= (earlier?.rounds?.toLong() ?: Long.MAX_VALUE)) return -1
  val numbers = rounds()
  if ((earlier?.blocks ?: 0) > 0 && numbers.firstOrNull() == round) return -1
  return numbers.indexOf(round).takeIf { it >= 0 }?.plus(turnsBefore)
}

private fun SessionView.rounds(): List<Long> {
  if (turnsBefore > 0 && earlier?.rounds == null) return emptyList()
  var n = earlier?.rounds ?: 0
  var afterUser = earlier?.afterUser == true
  return turns.map { turn ->
    if (turn is UserTurn) {
      if (turn.auto != true || n == 0) n++
      afterUser = true
    } else {
      if (!afterUser || n == 0) n++
      afterUser = false
    }
    n.toLong()
  }
}

internal fun SessionView.handoffParent(index: Int, summary: (String) -> SessionSummary?): String? {
  val item = summary(id) ?: return null
  val reply = turns.getOrNull(index - turnsBefore) as? AgentTurn ?: return null
  if ((running && index == turnsBefore + turns.lastIndex) || index <= (forkedFrom?.turnIndex ?: -1) ||
    reply.stop == null || reply.stop == TurnStop.error || reply.stop == TurnStop.cancelled) return null
  val direct = item.sideChatOf ?: item.branchOf?.let { forkedFrom?.sessionId }
  return listOfNotNull(direct, item.branchOf).firstOrNull { it != id && summary(it) != null }
}

/** Only the fork we requested can receive the selection. The engine has no request id on forkSession. */
internal fun SessionView.branchQuote(parent: String, index: Int?, text: String): Staged? {
  if (forkedFrom?.sessionId != parent || forkedFrom?.turnIndex != index || text.isBlank()) return null
  return quoteStaged(text.trim())
}

internal fun AppModel.openFork(id: String, fromList: Boolean, parent: String, index: Int?, excerpt: String?) {
  if (excerpt != null) {
    val quote = views[id]?.branchQuote(parent, index, excerpt) ?: return
    val draft = chat.draft(id)
    draft.staged = draft.staged + quote
  }
  if (fromList && listInSidebar) path.clear()
  path.add(Screen.Chat(id))
  showToast(t("mobile.forked"))
}

internal fun ChatDraft.stageHandoff(view: SessionView, index: Int, text: String, source: String) {
  val context = TextContext("acpira.sideChat", source, view.replyLink(index))
  if (staged.any {
      val d = it.draft as? Draft.Text
      d?.text == text && d.context?.sourceId == context.sourceId && d.context?.uri == context.uri
    }) return
  val name = view.title.trim().ifEmpty { source }
  staged = staged + Staged(Draft.Text(name, text, context), name)
}

internal fun AppModel.directHandoff(id: String, index: Int): Boolean {
  if (!live || !current || settings.sideHandoffMode != "send") return false
  val child = summary(id) ?: return false
  val view = views[id] ?: return false
  val parent = view.handoffParent(index, ::summary)?.let(::summary) ?: return false
  if (child.remoteRun != true) return parent.remoteRun != true && view.remoteAuth == null
  val alias = RemoteFolder.parse(child.cwd)?.alias ?: return false
  return parent.remoteRun == true && child.remoteSideChat == true && parent.remoteSideChat == true &&
    view.remoteAuth?.sideChat != false && alias == RemoteFolder.parse(parent.cwd)?.alias
}

internal fun AppModel.handoff(id: String, index: Int, text: String, direct: Boolean) {
  val view = views[id] ?: return
  val parent = view.handoffParent(index, ::summary) ?: return
  if (text.isBlank()) return
  if (direct && directHandoff(id, index)) {
    if (chat.pendingHandoff != null) return
    val request = WebviewMsg.SideChat(parent, UUID.randomUUID().toString(), id, index, text)
    chat.pendingHandoff = request
    post(request)
    scope.launch {
      delay(20_000L)
      handoffAnswered(request.requestId, t("panel.error.timeout"))
    }
    return
  }
  chat.draft(parent).stageHandoff(view, index, text, t("sideChat.from"))
  returnToParent(parent)
}

internal fun AppModel.handoffAnswered(request: String, error: String?) {
  val pending = chat.pendingHandoff?.takeIf { it.requestId == request } ?: return
  chat.pendingHandoff = null
  if (error != null) { showToast(error); return }
  if (path.lastOrNull() == Screen.Chat(pending.child)) returnToParent(pending.sessionId)
  showToast(t("sideChat.sent"))
}

private fun AppModel.returnToParent(parent: String) {
  val at = path.indexOfLast { it == Screen.Chat(parent) }
  if (at >= 0) path.subList(at, path.size).clear()
  push(Screen.Chat(parent))
}
