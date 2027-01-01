package cc.hotic.acpira.remote

import android.content.Context
import cc.hotic.acpira.store.OfflineVoice
import cc.hotic.acpira.sync.PairingService

/** A build without acpira-mobile (apps/android/scripts/build-net.sh not run): no paired remote access and no offline recognizer */
object Remote {
  fun service(@Suppress("UNUSED_PARAMETER") context: Context): PairingService? = null
  fun voice(@Suppress("UNUSED_PARAMETER") context: Context): OfflineVoice? = null
}
