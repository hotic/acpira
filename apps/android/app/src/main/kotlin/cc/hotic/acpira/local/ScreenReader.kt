package cc.hotic.acpira.local

import android.accessibilityservice.AccessibilityService
import android.content.Intent
import android.graphics.Rect
import android.os.Build
import android.os.SystemClock
import android.view.accessibility.AccessibilityNodeInfo
import android.view.accessibility.AccessibilityWindowInfo
import org.json.JSONArray
import org.json.JSONObject

/** A request the screen cannot carry out; its message is the reply's text, written for the agent to read */
internal class Refusal(message: String) : Exception(message)

/**
 * What is on screen, for the driver: the windows, the apps that can be opened, and a window's nodes. A node is known
 * to the driver by a number given here on first sight and kept for as long as the app keeps the view, so the
 * driver's refs survive a re-read (`AccessibilityNodeInfo.equals` compares the view, not the snapshot).
 */
internal class ScreenReader(private val service: AccessibilityService) {
  private val ids = HashMap<AccessibilityNodeInfo, Long>()
  private val nodes = HashMap<Long, AccessibilityNodeInfo>()
  private var next = 0L
  private var installed: JSONArray? = null
  private var installedAt = 0L
  /** An app's name by package: reading one loads the app's resources, far slower than everything else a listing does */
  private val labels = HashMap<String, String>()

  /** The node the driver calls [id], re-read; refused once the app has dropped the view */
  fun fresh(id: Long): AccessibilityNodeInfo =
    nodes[id]?.takeIf { it.refresh() } ?: throw Refusal("that element is gone from the screen: observe the app again")

  private fun idOf(node: AccessibilityNodeInfo): Long {
    val id = ids[node] ?: (++next).also { ids[node] = it }
    // The newest snapshot is the one acted on
    nodes[id] = node
    return id
  }

  private fun forget(keep: (Long, AccessibilityNodeInfo) -> Boolean) {
    val gone = nodes.filter { (id, node) -> !keep(id, node) }
    for ((id, node) in gone) {
      nodes.remove(id)
      ids.remove(node)
    }
  }

  private fun label(pkg: String): String? = labels[pkg] ?: runCatching {
    service.packageManager.getApplicationLabel(service.packageManager.getApplicationInfo(pkg, 0)).toString()
  }.getOrNull()?.also { labels[pkg] = it }

  /** The apps a launcher would show, by name; this app is left out, since an agent must not drive its own cards */
  private fun installed(): JSONArray {
    val now = SystemClock.uptimeMillis()
    installed?.takeIf { now - installedAt < INSTALLED_FOR }?.let { return it }
    val pm = service.packageManager
    val apps = pm.queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER), 0)
      .map { it.activityInfo.packageName }
      .filter { it != service.packageName }
      .distinct()
      .map { pkg -> pkg to (label(pkg) ?: pkg) }
      .sortedBy { it.second.lowercase() }
    return JSONArray().also { list ->
      for ((pkg, name) in apps) list.put(JSONObject().put("package", pkg).put("name", name))
      installed = list
      installedAt = now
    }
  }

  /** The screen's windows front to back, and with [apps] what can be opened */
  fun screen(apps: Boolean): JSONObject {
    val shown = service.windows.sortedByDescending { it.layer }
    val alive = shown.map { it.id }.toSet()
    forget { _, node -> node.windowId in alive }
    val windows = JSONArray()
    for (window in shown) {
      val type = when (window.type) {
        AccessibilityWindowInfo.TYPE_APPLICATION -> "app"
        AccessibilityWindowInfo.TYPE_INPUT_METHOD -> "keyboard"
        AccessibilityWindowInfo.TYPE_SYSTEM -> "system"
        // Overlays and the split-screen divider are nobody's screen
        else -> continue
      }
      val pkg = window.root?.packageName?.toString() ?: continue
      // This app's own windows are listed so the driver knows when they are what the screen shows, never read
      val kind = if (pkg == service.packageName) "self" else type
      val bounds = Rect().also(window::getBoundsInScreen)
      val name = label(pkg)
      windows.put(
        JSONObject()
          .put("id", window.id)
          .put("package", pkg)
          .put("name", name ?: "")
          .put("title", window.title?.toString()?.takeIf { it.isNotBlank() } ?: name ?: pkg)
          .put("frame", JSONArray().put(bounds.left).put(bounds.top).put(bounds.width()).put(bounds.height()))
          .put("type", kind)
          .put("focused", window.isFocused),
      )
    }
    return JSONObject().put("ok", true).put("windows", windows).apply { if (apps) put("apps", installed()) }
  }

  /** Whether [pkg] has a window of its own on screen */
  fun shows(pkg: String): Boolean =
    service.windows.any { it.type == AccessibilityWindowInfo.TYPE_APPLICATION && it.root?.packageName?.toString() == pkg }

  /**
   * Every node under a window or under one node, as far as [within] ms and [MAX_NODES] reach (`cut` says it stopped
   * short). What the app reports as not visible is only counted, on its parent
   */
  fun read(window: Int?, node: Long?, within: Long): JSONObject {
    val root = when {
      window != null -> service.windows.firstOrNull { it.id == window }?.root ?: throw Refusal("that window is gone from the screen: observe the app again")
      node != null -> fresh(node)
      else -> throw Refusal("read needs a window or a node")
    }
    if (root.packageName?.toString() == service.packageName) throw Refusal("Acpira's own screens are not an agent's to read")
    val deadline = SystemClock.uptimeMillis() + within
    val out = JSONArray()
    val seen = HashSet<Long>()
    var cut = false
    val stack = ArrayDeque<AccessibilityNodeInfo>().apply { add(root) }
    while (stack.isNotEmpty()) {
      if (seen.size >= MAX_NODES || SystemClock.uptimeMillis() > deadline) {
        cut = true
        break
      }
      val at = stack.removeLast()
      val id = idOf(at)
      if (!seen.add(id)) continue
      val children = JSONArray()
      var hidden = 0
      for (index in 0 until at.childCount) {
        val child = at.getChild(index) ?: continue
        if (!child.isVisibleToUser) {
          hidden++
          continue
        }
        children.put(idOf(child))
        stack.add(child)
      }
      out.put(describe(at, id, children, hidden))
    }
    // A whole read of a window is also the moment to drop the numbers of views it no longer has
    if (window != null && !cut) forget { id, known -> known.windowId != window || id in seen }
    return JSONObject().put("ok", true).put("root", idOf(root)).put("nodes", out).put("cut", cut)
  }

  /** One node in the short keys the driver reads (`node_of` in android/driver.rs) */
  private fun describe(node: AccessibilityNodeInfo, id: Long, children: JSONArray, hidden: Int): JSONObject {
    val bounds = Rect().also(node::getBoundsInScreen)
    val hinting = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && node.isShowingHintText
    var flags = 0
    fun flag(on: Boolean, bit: Int) {
      if (on) flags = flags or bit
    }
    flag(node.isClickable, CLICKABLE)
    flag(node.isEditable, EDITABLE)
    flag(node.isCheckable, CHECKABLE)
    @Suppress("DEPRECATION")
    flag(node.isChecked, CHECKED)
    flag(node.isFocused, FOCUSED)
    flag(node.isSelected, SELECTED)
    flag(node.isEnabled, ENABLED)
    flag(node.isScrollable, SCROLLABLE)
    // Only what is open offers to close
    flag(node.actionList.any { it.id == AccessibilityNodeInfo.ACTION_COLLAPSE }, EXPANDED)
    flag(hinting, HINTING)
    fun clipped(text: CharSequence?) = text?.toString()?.takeIf { it.isNotEmpty() }?.take(MAX_TEXT)
    return JSONObject().apply {
      put("i", id)
      put("c", node.className?.toString() ?: "")
      // What a password field holds stays in it
      if (!node.isPassword) clipped(node.text)?.let { put("t", it) }
      clipped(node.contentDescription)?.let { put("d", it) }
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) clipped(node.hintText)?.let { put("h", it) }
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) clipped(node.stateDescription)?.let { put("s", it) }
      node.rangeInfo?.let { put("r", it.current.toDouble()) }
      put("f", flags)
      put("b", JSONArray().put(bounds.left).put(bounds.top).put(bounds.width()).put(bounds.height()))
      put("k", children)
      if (hidden > 0) put("o", hidden)
    }
  }

  private companion object {
    /** One read's most nodes: a web page can publish tens of thousands */
    const val MAX_NODES = 4000
    /** The driver clips what it shows far shorter; this only bounds the answer */
    const val MAX_TEXT = 300
    /** How long the list of installed apps is kept, ms */
    const val INSTALLED_FOR = 30_000L

    // A node's `f`, as android/driver.rs reads it
    const val CLICKABLE = 1
    const val EDITABLE = 1 shl 2
    const val CHECKABLE = 1 shl 3
    const val CHECKED = 1 shl 4
    const val FOCUSED = 1 shl 5
    const val SELECTED = 1 shl 6
    const val ENABLED = 1 shl 7
    const val SCROLLABLE = 1 shl 8
    const val EXPANDED = 1 shl 9
    const val HINTING = 1 shl 10
  }
}
