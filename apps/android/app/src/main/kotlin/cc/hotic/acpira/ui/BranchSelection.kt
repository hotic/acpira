package cc.hotic.acpira.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.store.directHandoff
import cc.hotic.acpira.store.handoff
import cc.hotic.acpira.store.handoffParent
import cc.hotic.acpira.ui.prose.BranchSelection

/** The turn owns the picker so closing a block's native selection cannot discard the excerpt. */
@Composable
internal fun branchSelection(index: Int, unavailable: Boolean): BranchSelection? {
  if (unavailable) return null
  val media = LocalMedia.current
  val model = media.model ?: return null
  val id = media.session ?: return null
  val view = model.views[id] ?: return null
  val direct = model.directHandoff(id, index)
  val canHandOff = view.handoffParent(index, model::summary) != null && (!direct || model.chat.pendingHandoff == null)
  val session = model.summary(id)
  val canFork = model.supportsForkBranch && session?.sideChatOf?.let(model::summary) == null && session?.branchOf?.let(model::summary) == null
  val agents = remember(model, model.agents, view.agent, canFork) {
    if (canFork) model.forkTargets(view.agent).filter { it.available != false } else emptyList()
  }
  var excerpt by remember(id, index) { mutableStateOf<String?>(null) }
  excerpt?.let { text ->
    AppMenu(expanded = true, onDismiss = { excerpt = null }) {
      AppMenuCaption(t("sideChat.choose"))
      agents.forEach { agent ->
        AppMenuItem(agent.name, {
          excerpt = null
          model.fork(id, index, agent.id, branch = true, excerpt = text)
        }, Modifier.testTag("branch.agent." + agent.id))
      }
    }
  }
  return remember(model, id, index, agents, direct, canHandOff) {
    BranchSelection(
      fork = if (agents.isEmpty()) null else { text ->
        if (agents.size == 1) model.fork(id, index, agents.first().id, branch = true, excerpt = text)
        else excerpt = text
      },
      handoff = if (canHandOff) ({ text -> model.handoff(id, index, text, direct) }) else null,
      direct = direct,
    )
  }
}
