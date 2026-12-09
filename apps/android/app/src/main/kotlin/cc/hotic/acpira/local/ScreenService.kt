package cc.hotic.acpira.local

import android.accessibilityservice.AccessibilityService
import android.content.Intent
import android.os.SystemClock
import android.view.accessibility.AccessibilityEvent
import java.util.concurrent.atomic.AtomicLong

/**
 * The accessibility service local mode drives other apps through (docs/dev/computer-use.md, "Android"). Android lets
 * only such a service read another app's screen and touch it, and only from inside the app's own process, so the
 * engine's driver (rust/crates/acpira-computer, `android/`) asks it over [ScreenLink]. The service itself only
 * counts the screen's changes, which is how a step knows the app has finished reacting.
 */
class ScreenService : AccessibilityService() {
  override fun onServiceConnected() {
    instance = this
  }

  override fun onAccessibilityEvent(event: AccessibilityEvent?) {
    lastChange = SystemClock.uptimeMillis()
    changes.incrementAndGet()
  }

  override fun onInterrupt() {}

  override fun onUnbind(intent: Intent?): Boolean {
    instance = null
    return super.onUnbind(intent)
  }

  override fun onDestroy() {
    instance = null
    super.onDestroy()
  }

  companion object {
    /** The service while the user has it switched on in the system's accessibility settings */
    @Volatile
    var instance: ScreenService? = null
      private set

    /** How many change events the screen has sent, and when the latest came (uptime, ms) */
    val changes = AtomicLong()

    @Volatile
    var lastChange = 0L
      private set
  }
}
