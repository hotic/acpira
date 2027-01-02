package cc.hotic.acpira.logic

import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.model.AgentInfo
import cc.hotic.acpira.model.RemoteFolder
import cc.hotic.acpira.model.RunDevice
import cc.hotic.acpira.model.SessionStatus
import cc.hotic.acpira.model.SessionView

// Where a session's Acpira engine runs as the phone sees it (apps/ios Logic/RunLocation.swift, packages/ui/chat/Header.tsx).
// A phone drives an engine on a paired computer, directly on this phone in local mode, or on a development engine; an SSH
// folder on that engine runs either locally there (tools on the SSH host) or remotely on the SSH host's own engine.

// Older engines identify a shared copy by the standby flag or the read-only notice alone.
val SessionView.isSharedCopy: Boolean
  get() = runDevice != null || standbyCopy == true || (status == SessionStatus.readonly && errorNote?.key == "host.sessionCopy")

/** Match the header for shared copies. An ordinary session lock belongs to the engine that holds it. */
fun SessionView.shouldTakeOverLocally(agents: List<AgentInfo>): Boolean =
  isSharedCopy && resolveRunLocation(cwd, remoteAuth != null, agent, agents, runDevice = runDevice)?.canTakeOverLocal == true

/** Agents an engine predating `AgentInfo.sshLocal` can run locally against an SSH folder (`SSH_LOCAL_AGENTS`) */
private val SSH_LOCAL_FALLBACK = setOf("acpira", "claude", "antigravity", "codex")

/** Whether [agent] on the directly connected engine can run there in an SSH folder (`remote.ts` `canRunHere`) */
fun canRunHere(agent: AgentInfo): Boolean = agent.sshLocal ?: (agent.id in SSH_LOCAL_FALLBACK)

sealed interface RunLocationKind {
  /** Engine and tools run on the directly connected device (paired computer or this phone in local mode) */
  data object Direct : RunLocationKind
  /** SSH folder whose engine runs on the directly connected device while tools run on [host] */
  data class SshLocal(val host: String) : RunLocationKind
  /** SSH folder whose engine and tools run on the SSH host [host] */
  data class SshRemote(val host: String) : RunLocationKind
  data class Shared(val host: String?, val state: String) : RunLocationKind
}

/** Where the open session's engine runs, plus the bridging device when an SSH host runs it */
data class RunLocation(
  val kind: RunLocationKind,
  /** Explicit host name running the engine; null falls back to `mobile.local` or `session.runLocation.local` */
  val engineName: String?,
  /** Lucide icon name for the engine host */
  val icon: String,
  /** Paired computer reached on the way to an SSH host; null when unpaired, local mode, or not an SSH remote-run */
  val via: String?,
  /** Lucide icon name for the takeover target */
  val viaIcon: String,
  /** True when the session runs on an SSH host and its agent can be taken over onto the connected device */
  val canTakeOverLocal: Boolean,
  /** True when the app is running the engine locally on this phone */
  val localPhone: Boolean,
) {
  /** Short label for the chat bar subtitle */
  fun engine(): String = engineName ?: t(if (localPhone) "mobile.local" else "session.runLocation.local")

  /** Sentence explaining where the engine (and tools, when split) run */
  fun summary(): String = when (kind) {
    RunLocationKind.Direct -> if (localPhone) t("session.runLocation.phoneHint") else t("session.runLocation.remoteHint", "host" to engine())
    is RunLocationKind.SshLocal -> when {
      localPhone -> t("session.runLocation.phoneLocalHint", "host" to kind.host)
      engineName != null -> t("session.runLocation.machineLocalHint", "machine" to engineName, "host" to kind.host)
      else -> t("session.runLocation.localHint", "host" to kind.host)
    }
    is RunLocationKind.SshRemote -> t("session.runLocation.remoteHint", "host" to kind.host)
    is RunLocationKind.Shared -> {
      val source = if (kind.host != null && (kind.state == "live" || kind.state == "control")) {
        t("session.runLocation.machineLocalHint", "machine" to engine(), "host" to kind.host)
      } else engine()
      source + t("common.metaSep") + t("session.follow.${kind.state}")
    }
  }

  /** Second line naming the paired computer (or this phone) bridging to an SSH host */
  fun viaLine(): String? = when {
    kind !is RunLocationKind.SshRemote && kind !is RunLocationKind.Shared -> null
    localPhone -> t("session.runLocation.viaPhone")
    via != null -> t("session.runLocation.via", "machine" to via)
    else -> null
  }

  /** Label for moving a host-run session onto the directly connected device */
  fun takeOverLabel(): String = when {
    localPhone -> t("session.takeOverPhone")
    via != null -> t("session.takeOverOn", "machine" to via)
    else -> t("session.takeOverLocal")
  }

  /** Accessibility summary combining engine and bridge */
  fun spoken(): String = viaLine()?.let { "${summary()}, $it" } ?: summary()
}

/**
 * Resolves the run location for a session view or summary. Returns null only for ordinary non-SSH sessions when neither
 * a paired computer nor local phone mode is active (demo or development engine).
 */
fun resolveRunLocation(
  cwd: String,
  remoteRun: Boolean,
  agent: String,
  agents: List<AgentInfo>,
  computerName: String? = null,
  computerIconName: String? = null,
  localPhone: Boolean = false,
  runDevice: RunDevice? = null,
): RunLocation? {
  val host = RemoteFolder.parse(cwd)?.alias
  val name = computerName?.takeIf { it.isNotEmpty() }
  val machineIcon = when {
    localPhone -> "smartphone"
    name != null -> computerIconName ?: "monitor"
    else -> "laptop"
  }
  if (runDevice != null) {
    return RunLocation(
      kind = RunLocationKind.Shared(host, runDevice.state),
      engineName = runDevice.name.ifBlank { t("host.sessionCopyAnother") },
      icon = "laptop",
      via = if (localPhone) null else name,
      viaIcon = machineIcon,
      canTakeOverLocal = remoteRun && host != null && runDevice.state != "disconnected" && agents.any { it.id == agent && canRunHere(it) },
      localPhone = localPhone,
    )
  }
  if (host != null) {
    if (remoteRun) {
      val canTakeOver = agents.any { it.id == agent && canRunHere(it) }
      return RunLocation(
        kind = RunLocationKind.SshRemote(host),
        engineName = host,
        icon = "server",
        via = if (localPhone) null else name,
        viaIcon = machineIcon,
        canTakeOverLocal = canTakeOver,
        localPhone = localPhone,
      )
    }
    return RunLocation(
      kind = RunLocationKind.SshLocal(host),
      engineName = if (localPhone) null else name,
      icon = machineIcon,
      via = null,
      viaIcon = machineIcon,
      canTakeOverLocal = false,
      localPhone = localPhone,
    )
  }
  if (!localPhone && name == null) return null
  return RunLocation(
    kind = RunLocationKind.Direct,
    engineName = if (localPhone) null else name,
    icon = machineIcon,
    via = null,
    viaIcon = machineIcon,
    canTakeOverLocal = false,
    localPhone = localPhone,
  )
}
