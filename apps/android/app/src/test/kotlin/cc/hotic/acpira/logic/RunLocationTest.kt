package cc.hotic.acpira.logic

import cc.hotic.acpira.model.AgentInfo
import cc.hotic.acpira.model.RemoteAuth
import cc.hotic.acpira.model.RunDevice
import cc.hotic.acpira.model.SessionStatus
import cc.hotic.acpira.model.SessionView
import cc.hotic.acpira.model.ViewNote
import org.junit.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

class RunLocationTest {
  private val agents = listOf(
    AgentInfo(id = "claude", name = "Claude Code", available = true, sshLocal = true),
    AgentInfo(id = "kimi", name = "Kimi", available = true, sshLocal = false),
    AgentInfo(id = "codex", name = "Codex", available = true),
  )

  @Test fun pairedDirectSessionNamesComputer() {
    val loc = assertNotNull(
      resolveRunLocation(
        cwd = "/Users/dev/acpira", remoteRun = false, agent = "claude", agents = agents,
        computerName = "Mac mini", computerIconName = "macMini",
      ),
    )
    assertEquals(RunLocationKind.Direct, loc.kind)
    assertEquals("Mac mini", loc.engine())
    assertEquals("macMini", loc.icon)
    assertEquals("session.runLocation.remoteHint", loc.summary())
    assertNull(loc.viaLine())
    assertFalse(loc.canTakeOverLocal)
  }

  @Test fun pairedSshLocalRunNamesComputerAndToolHost() {
    val loc = assertNotNull(
      resolveRunLocation(
        cwd = "ssh://build-box/srv/app", remoteRun = false, agent = "claude", agents = agents,
        computerName = "Mac mini", computerIconName = "macMini",
      ),
    )
    assertEquals(RunLocationKind.SshLocal("build-box"), loc.kind)
    assertEquals("Mac mini", loc.engine())
    assertEquals("macMini", loc.icon)
    assertEquals("session.runLocation.machineLocalHint", loc.summary())
    assertNull(loc.viaLine())
    assertFalse(loc.canTakeOverLocal)
  }

  @Test fun pairedSshRemoteRunNamesHostViaComputerAndTakeover() {
    val loc = assertNotNull(
      resolveRunLocation(
        cwd = "ssh://build-box/srv/app", remoteRun = true, agent = "claude", agents = agents,
        computerName = "Mac mini", computerIconName = "macMini",
      ),
    )
    assertEquals(RunLocationKind.SshRemote("build-box"), loc.kind)
    assertEquals("build-box", loc.engine())
    assertEquals("server", loc.icon)
    assertEquals("session.runLocation.remoteHint", loc.summary())
    assertEquals("session.runLocation.via", loc.viaLine())
    assertEquals("session.takeOverOn", loc.takeOverLabel())
    assertEquals("macMini", loc.viaIcon)
    assertTrue(loc.canTakeOverLocal)
  }

  @Test fun sharedTakeoverUsesTheConnectedComputersAgentAndLeavesHostLocksAlone() {
    val local = AgentInfo(id = "antigravity", name = "Antigravity", sshLocal = true)
    val host = local.copy(sshLocal = false)
    val copy = SessionView(
      "s1", agent = local.id, cwd = "ssh://build-box/srv/app", remoteAuth = RemoteAuth(host),
      status = SessionStatus.ready, standbyCopy = true, runDevice = RunDevice("MacBook", "snapshot"),
    )
    assertTrue(assertNotNull(watchDraft(copy)).canTakeOver)
    assertTrue(copy.shouldTakeOverLocally(listOf(local)))
    assertFalse(copy.shouldTakeOverLocally(listOf(host)))
    assertFalse(copy.copy(remoteAuth = null).shouldTakeOverLocally(listOf(local)))
    val live = copy.copy(status = SessionStatus.readonly, standbyCopy = null, runDevice = RunDevice("MacBook", "live"), canTakeOver = true)
    assertTrue(live.shouldTakeOverLocally(listOf(local)))
    assertFalse(live.copy(runDevice = RunDevice("MacBook", "disconnected")).shouldTakeOverLocally(listOf(local)))
    val legacy = live.copy(runDevice = null, errorNote = ViewNote("host.sessionCopy"))
    assertTrue(legacy.shouldTakeOverLocally(listOf(local)))
    assertFalse(live.copy(status = SessionStatus.error, runDevice = null).shouldTakeOverLocally(listOf(local)))
  }

  @Test fun localPhoneModeHandlesDirectAndSsh() {
    val direct = assertNotNull(
      resolveRunLocation(
        cwd = "/data/user/0/app", remoteRun = false, agent = "claude", agents = agents, localPhone = true,
      ),
    )
    assertEquals(RunLocationKind.Direct, direct.kind)
    assertEquals("mobile.local", direct.engine())
    assertEquals("smartphone", direct.icon)
    assertEquals("session.runLocation.phoneHint", direct.summary())
    assertNull(direct.viaLine())

    val sshLocal = assertNotNull(
      resolveRunLocation(
        cwd = "ssh://build-box/srv/app", remoteRun = false, agent = "claude", agents = agents, localPhone = true,
      ),
    )
    assertEquals(RunLocationKind.SshLocal("build-box"), sshLocal.kind)
    assertEquals("smartphone", sshLocal.icon)
    assertEquals("session.runLocation.phoneLocalHint", sshLocal.summary())

    val sshRemote = assertNotNull(
      resolveRunLocation(
        cwd = "ssh://build-box/srv/app", remoteRun = true, agent = "codex", agents = agents, localPhone = true,
      ),
    )
    assertEquals(RunLocationKind.SshRemote("build-box"), sshRemote.kind)
    assertEquals("server", sshRemote.icon)
    assertEquals("session.runLocation.viaPhone", sshRemote.viaLine())
    assertEquals("session.takeOverPhone", sshRemote.takeOverLabel())
    assertEquals("smartphone", sshRemote.viaIcon)
    assertTrue(sshRemote.canTakeOverLocal)
  }

  @Test fun unpairedNonSshOmitsChipAndNonLocalCapableOmitsTakeover() {
    assertNull(resolveRunLocation(cwd = "/Users/dev/acpira", remoteRun = false, agent = "claude", agents = agents))

    val kimi = assertNotNull(
      resolveRunLocation(
        cwd = "ssh://build-box/srv/app", remoteRun = true, agent = "kimi", agents = agents,
        computerName = "Mac mini", computerIconName = "laptop",
      ),
    )
    assertFalse(kimi.canTakeOverLocal)
  }
}
