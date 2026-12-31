package cc.hotic.acpira.ui

import android.content.Context
import android.content.res.Configuration
import android.graphics.ImageDecoder
import android.net.Uri
import android.os.Build
import android.os.ext.SdkExtensions
import android.util.Size
import android.view.SurfaceView
import android.widget.photopicker.EmbeddedPhotoPickerClient
import android.widget.photopicker.EmbeddedPhotoPickerFeatureInfo
import android.widget.photopicker.EmbeddedPhotoPickerProviderFactory
import android.widget.photopicker.EmbeddedPhotoPickerSession
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.RequiresExtension
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CheckboxDefaults
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import androidx.core.view.WindowCompat
import cc.hotic.acpira.design.LocalDark
import cc.hotic.acpira.design.Lucide
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.Type
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.logic.photoSize
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private const val MAX_PHOTOS = 4

private class PhotoSelection(context: Context, val uris: List<Uri>) {
  // The picker can revoke a URI again before the provider answers.
  private val media = uris.partition {
    try { context.contentResolver.getType(it)?.startsWith("video/") == true }
    catch (_: SecurityException) { false }
  }
  val videos = media.first
  val images = media.second
}

/** The embedded system grid shares one confirmation with the quality option. With an external picker,
 * review the returned selection instead. Neither path reads the library or stages anything on cancel. */
@Composable
internal fun rememberPhotoPicker(onAdd: (videos: List<Uri>, images: List<Uri>, originals: Boolean) -> Unit): () -> Unit {
  val context = LocalContext.current
  var embedded by remember { mutableStateOf(false) }
  var picked by remember { mutableStateOf<PhotoSelection?>(null) }
  val picker = rememberLauncherForActivityResult(ActivityResultContracts.PickMultipleVisualMedia(MAX_PHOTOS)) { uris ->
    if (uris.isNotEmpty()) {
      val selection = PhotoSelection(context, uris)
      if (selection.images.isEmpty()) onAdd(uris, emptyList(), false) else picked = selection
    }
  }
  fun external() = picker.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageAndVideo))
  if (embedded || picked != null) {
    var originals by remember { mutableStateOf(false) }
    val commit by rememberUpdatedState(onAdd)
    fun close() {
      embedded = false
      picked = null
    }
    fun add() {
      // Done can arrive in the same frame as the last grant. Read both values at confirmation.
      picked?.let { commit(it.videos, it.images, originals) }
      close()
    }
    val selection = picked
    var preview by remember { mutableStateOf(false) }
    if (embedded && supportsEmbeddedPicker()) {
      val dark = LocalDark.current
      PhotoDialog(::close) {
        IconButton(onClick = ::close) { Lucide("x", Palette.fg1, size = Metrics.iconCtl, contentDescription = t("common.close")) }
        AndroidView(modifier = Modifier.fillMaxWidth().weight(1f), factory = { host ->
          PhotoGrid(host, dark, onSelection = { uris ->
            if (embedded) picked = if (uris.isEmpty()) null else PhotoSelection(context, uris)
          }, onDone = ::add, onError = { if (embedded) { close(); external() } })
        })
        // The expanded picker supplies its own Done button.
        PhotoBar(selection, originals, { originals = it }, onPreview = { preview = true })
      }
    }
    // Keep the embedded surface attached behind review: detaching it ends the system selection session.
    if (selection != null && (preview || !embedded)) {
      fun back() { if (embedded) preview = false else close() }
      PhotoDialog(::back) {
        PhotoPreviews(selection, ::back)
        PhotoBar(selection, originals, { originals = it }, onAdd = ::add)
      }
    }
  }
  return { if (supportsEmbeddedPicker()) embedded = true else external() }
}

private fun supportsEmbeddedPicker() = Build.VERSION.SDK_INT >= 34 && SdkExtensions.getExtensionVersion(34) >= 15

/** The picker owns the surface and reports grants as selection changes. Only Done commits them to the draft. */
@RequiresExtension(extension = 34, version = 15)
private class PhotoGrid(
  context: Context, private val dark: Boolean, private val onSelection: (List<Uri>) -> Unit,
  private val onDone: () -> Unit, private val onError: () -> Unit,
) : SurfaceView(context), EmbeddedPhotoPickerClient {
  private var session: EmbeddedPhotoPickerSession? = null
  private val selected = linkedSetOf<Uri>()

  init { setZOrderOnTop(true) }

  @Suppress("DEPRECATION") // openSession takes the SurfaceView's binder token.
  override fun onAttachedToWindow() {
    super.onAttachedToWindow()
    post {
      if (!isAttachedToWindow) return@post
      try {
        val features = EmbeddedPhotoPickerFeatureInfo.Builder().setMaxSelectionLimit(MAX_PHOTOS)
          .setThemeNightMode(if (dark) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO).build()
        EmbeddedPhotoPickerProviderFactory.create(context).openSession(
          checkNotNull(hostToken), display.displayId, width, height, features, context.mainExecutor, this,
        )
      } catch (_: RuntimeException) { onError() }
    }
  }

  override fun onSessionOpened(session: EmbeddedPhotoPickerSession) {
    if (!isAttachedToWindow) { session.close(); return }
    this.session = session
    setChildSurfacePackage(session.surfacePackage)
    session.notifyPhotoPickerExpanded(true)
  }

  override fun onSessionError(cause: Throwable) { if (isAttachedToWindow) onError() }
  override fun onSelectionComplete() { if (isAttachedToWindow) onDone() }
  override fun onUriPermissionGranted(uris: List<Uri>) {
    if (isAttachedToWindow && selected.addAll(uris)) onSelection(selected.toList())
  }
  override fun onUriPermissionRevoked(uris: List<Uri>) {
    if (isAttachedToWindow && selected.removeAll(uris.toSet())) onSelection(selected.toList())
  }

  override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
    super.onSizeChanged(w, h, oldw, oldh)
    session?.notifyResized(w, h)
  }

  override fun onWindowVisibilityChanged(visibility: Int) {
    super.onWindowVisibilityChanged(visibility)
    session?.notifyVisibilityChanged(visibility == VISIBLE)
  }

  override fun onConfigurationChanged(newConfig: Configuration) {
    super.onConfigurationChanged(newConfig)
    session?.notifyConfigurationChanged(newConfig)
  }

  override fun onDetachedFromWindow() {
    session?.close()
    session = null
    super.onDetachedFromWindow()
  }
}

@Composable
private fun PhotoDialog(close: () -> Unit, content: @Composable ColumnScope.() -> Unit) {
  Dialog(onDismissRequest = close, properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false)) {
    val dark = LocalDark.current
    val view = LocalView.current
    val window = (view.parent as? DialogWindowProvider)?.window
    SideEffect {
      if (window != null) WindowCompat.getInsetsController(window, view).apply {
        isAppearanceLightStatusBars = !dark
        isAppearanceLightNavigationBars = !dark
      }
    }
    Column(Modifier.fillMaxSize().background(Palette.bg0).safeDrawingPadding().semantics { testTagsAsResourceId = true }, content = content)
  }
}

@Composable
private fun PhotoBar(
  selection: PhotoSelection?, originals: Boolean, onOriginals: (Boolean) -> Unit,
  onPreview: (() -> Unit)? = null, onAdd: (() -> Unit)? = null,
) {
  Row(Modifier.fillMaxWidth().padding(horizontal = Metrics.s1), verticalAlignment = Alignment.CenterVertically) {
    Box(Modifier.weight(1f), contentAlignment = Alignment.CenterStart) {
      if (onPreview != null) {
        TextButton(onClick = onPreview, enabled = selection != null, modifier = Modifier.testTag("photos.preview")) {
          Text(t("mobile.attach.preview"), color = if (selection != null) Palette.fg1 else Palette.fg3)
        }
      }
    }
    val enabled = selection?.images?.isNotEmpty() ?: true
    Row(
      Modifier.heightIn(min = Metrics.barCtl).toggleable(originals, enabled, Role.Checkbox, onValueChange = onOriginals)
        .padding(horizontal = Metrics.s3).testTag("photos.originals"),
      horizontalArrangement = Arrangement.spacedBy(Metrics.s2),
      verticalAlignment = Alignment.CenterVertically,
    ) {
      Checkbox(originals, onCheckedChange = null, enabled = enabled,
        colors = CheckboxDefaults.colors(checkedColor = Palette.btn1Bg, checkmarkColor = Palette.btn1Fg, uncheckedColor = Palette.fg2))
      Text(t("mobile.attach.originals"), color = if (enabled) Palette.fg1 else Palette.fg3, fontSize = Type.text1)
    }
    Box(Modifier.weight(1f), contentAlignment = Alignment.CenterEnd) {
      if (onAdd != null && selection != null) {
        TextButton(onClick = onAdd, modifier = Modifier.testTag("photos.add")) {
          Text("${t("mobile.add")} (${selection.uris.size})", color = Palette.fgStrong)
        }
      }
    }
  }
}

@Composable
private fun ColumnScope.PhotoPreviews(selection: PhotoSelection, back: () -> Unit) {
  val uris = selection.uris
  val pager = rememberPagerState { uris.size }
  val scope = rememberCoroutineScope()
  val resolver = LocalContext.current.contentResolver
  val side = with(LocalDensity.current) { Metrics.thumb.roundToPx() }
  Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
    IconButton(onClick = back, modifier = Modifier.align(Alignment.CenterStart)) {
      Lucide("chevronLeft", Palette.fg1, size = Metrics.iconCtl, contentDescription = t("common.back"))
    }
    Text("${pager.currentPage + 1} / ${uris.size}", color = Palette.fg1)
  }
  HorizontalPager(pager, Modifier.fillMaxWidth().weight(1f)) { page ->
    val uri = uris[page]
    if (uri in selection.videos) {
      if (page == pager.currentPage) VideoSurface(uri)
    } else {
      val image by produceState<ImageBitmap?>(null, uri) {
        value = withContext(Dispatchers.IO) {
          runCatching {
            ImageDecoder.decodeBitmap(ImageDecoder.createSource(resolver, uri)) { decoder, info, _ ->
              val (w, h) = photoSize(info.size.width, info.size.height, preview = true)
              decoder.setTargetSize(w, h)
            }.asImageBitmap()
          }.getOrNull()
        }
      }
      Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        image?.let { Image(it, null, Modifier.fillMaxSize(), contentScale = ContentScale.Fit) }
          ?: Lucide("image", Palette.fg2, size = Metrics.iconCtl)
      }
    }
  }
  Row(Modifier.padding(horizontal = Metrics.pad, vertical = Metrics.s2), horizontalArrangement = Arrangement.spacedBy(Metrics.s2)) {
    uris.forEachIndexed { index, uri ->
      val thumbnail by produceState<ImageBitmap?>(null, uri, side) {
        value = withContext(Dispatchers.IO) { runCatching { resolver.loadThumbnail(uri, Size(side, side), null).asImageBitmap() }.getOrNull() }
      }
      val shape = RoundedCornerShape(Metrics.rLg)
      val outline = if (index == pager.currentPage) Modifier.border(Metrics.s0_5, Palette.fg1, shape) else Modifier
      Box(
        Modifier.size(Metrics.thumb).then(outline).clip(shape).background(Palette.chip)
          .clickable { scope.launch { pager.scrollToPage(index) } },
        contentAlignment = Alignment.Center,
      ) {
        val label = t("common.previewImage", "name" to index + 1)
        thumbnail?.let { Image(it, label, Modifier.fillMaxSize(), contentScale = ContentScale.Crop) }
          ?: Lucide("image", Palette.fg2, size = Metrics.iconCtl, contentDescription = label)
      }
    }
  }
}
