package cc.hotic.acpira.ui

import android.annotation.SuppressLint
import android.content.ClipData
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Color as AndroidColor
import android.graphics.pdf.PdfRenderer
import android.media.MediaPlayer
import android.net.Uri
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.provider.MediaStore
import android.util.LruCache
import android.view.Gravity
import android.view.ViewGroup
import android.webkit.MimeTypeMap
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import android.widget.MediaController
import android.widget.VideoView
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.FileProvider
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import cc.hotic.acpira.design.Lucide
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.WebType
import cc.hotic.acpira.design.readableWidth
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.store.DecodedImage
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.ByteArrayInputStream
import java.io.File
import java.net.URI
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock
import kotlin.math.max
import kotlin.math.roundToInt

// Inline viewers embedded directly inside FileScreen (mirroring apps/ios Files/InlineMediaPages.swift) so images,
// videos, audio and PDFs render in place without modal overlays or a placeholder page left underneath on back.

/** Formats a media duration in milliseconds as `m:ss` or `h:mm:ss` */
internal fun formatMediaTime(millis: Long): String {
  val total = (millis.coerceAtLeast(0L) / MILLIS_PER_SECOND)
  val h = total / SECONDS_PER_HOUR
  val m = (total % SECONDS_PER_HOUR) / SECONDS_PER_MINUTE
  val s = total % SECONDS_PER_MINUTE
  return if (h > 0) "%d:%02d:%02d".format(h, m, s) else "%d:%02d".format(m, s)
}

/** What an inline HTML preview loads: source text (within the text limit) or a downloaded local file */
sealed interface HtmlSource {
  data class Text(val html: String) : HtmlSource
  data class File(val file: java.io.File) : HtmlSource
}

/** How the inline HTML viewer handles a navigation request */
internal enum class HtmlNavDecision { ALLOW, OPEN_EXTERNAL, CANCEL }

internal const val HTML_LOCAL_HOST = "acpira-local.invalid"
internal const val HTML_LOCAL_BASE = "https://$HTML_LOCAL_HOST/"

/** Pure navigation policy matching iOS HtmlNavigationPolicy (unit-tested on JVM without Android framework classes) */
internal fun decideHtmlNavigation(
  url: String?,
  isMainFrame: Boolean,
  hasGesture: Boolean,
  allowedLocalPath: String?,
): HtmlNavDecision {
  if (url.isNullOrBlank()) return HtmlNavDecision.CANCEL
  val parsed = runCatching { URI(url) }.getOrNull() ?: return HtmlNavDecision.CANCEL
  val scheme = parsed.scheme?.lowercase().orEmpty()
  if (scheme == "acpira") return HtmlNavDecision.CANCEL
  val host = parsed.host?.lowercase()
  val isLocalHost = host == HTML_LOCAL_HOST
  val path = parsed.rawPath.orEmpty()
  val isSameDocument = if (allowedLocalPath != null) {
    isLocalHost && path == allowedLocalPath
  } else {
    (scheme == "about" && parsed.schemeSpecificPart == "blank") || (isLocalHost && (path.isEmpty() || path == "/"))
  }
  if (isMainFrame) {
    if (isSameDocument) return HtmlNavDecision.ALLOW
    if (hasGesture && !isLocalHost && (scheme == "http" || scheme == "https")) return HtmlNavDecision.OPEN_EXTERNAL
    return HtmlNavDecision.CANCEL
  }
  if (scheme == "file" || isLocalHost) return HtmlNavDecision.CANCEL
  return if (scheme in setOf("http", "https", "about", "data", "blob")) HtmlNavDecision.ALLOW else HtmlNavDecision.CANCEL
}

private class HtmlViewHolder {
  @Volatile var file: File? = null
  @Volatile var localPath: String? = null
}

/**
 * Renders an HTML page inline inside FileScreen. Downloaded files are served via a synthetic origin interceptor so
 * `allowFileAccess` stays disabled and no other app-sandbox files are exposed.
 */
@SuppressLint("SetJavaScriptEnabled")
@Composable
internal fun InlineHtmlView(source: HtmlSource) {
  val context = LocalContext.current
  val holder = remember { HtmlViewHolder() }
  val localPath = remember(source) {
    (source as? HtmlSource.File)?.let { "/" + Uri.encode(it.file.name) }
  }
  holder.file = (source as? HtmlSource.File)?.file
  holder.localPath = localPath
  AndroidView(
    factory = { ctx ->
      WebView(ctx).apply {
        layoutParams = ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
        settings.javaScriptEnabled = true
        settings.domStorageEnabled = true
        settings.builtInZoomControls = true
        settings.displayZoomControls = false
        settings.useWideViewPort = true
        settings.loadWithOverviewMode = true
        settings.allowFileAccess = false
        settings.allowContentAccess = false
        webViewClient = object : WebViewClient() {
          override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? {
            val uri = request.url ?: return null
            if (!uri.host.equals(HTML_LOCAL_HOST, ignoreCase = true)) return null
            val target = holder.file
            val allowed = holder.localPath
            if (target != null && allowed != null && uri.encodedPath == allowed) {
              return runCatching { WebResourceResponse("text/html", "utf-8", target.inputStream()) }.getOrNull()
            }
            return WebResourceResponse("text/plain", "utf-8", 404, "Not Found", emptyMap(), ByteArrayInputStream(ByteArray(0)))
          }

          override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
            val url = request.url?.toString()
            return when (decideHtmlNavigation(url, request.isForMainFrame, request.hasGesture(), holder.localPath)) {
              HtmlNavDecision.ALLOW -> false
              HtmlNavDecision.OPEN_EXTERNAL -> {
                request.url?.let { uri ->
                  runCatching {
                    context.startActivity(Intent(Intent.ACTION_VIEW, uri).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                  }
                }
                true
              }
              HtmlNavDecision.CANCEL -> true
            }
          }
        }
      }
    },
    update = { web ->
      holder.file = (source as? HtmlSource.File)?.file
      holder.localPath = localPath
      if (web.tag != source) {
        web.tag = source
        when (source) {
          is HtmlSource.Text -> web.loadDataWithBaseURL(HTML_LOCAL_BASE, source.html, "text/html", "utf-8", null)
          is HtmlSource.File -> web.loadUrl("https://$HTML_LOCAL_HOST$localPath")
        }
      }
    },
    onRelease = { web ->
      web.stopLoading()
      web.loadUrl("about:blank")
      web.destroy()
    },
    modifier = Modifier.fillMaxSize().navigationBarsPadding().testTag("file.inline.html"),
  )
}

/** Zoomable, pannable image rendered inside the file page (reuses Lightbox's ZoomPage without pull-to-dismiss) */
@Composable
internal fun InlineImageView(image: DecodedImage, motion: Boolean) {
  Box(Modifier.fillMaxSize().testTag("file.inline.image")) {
    ZoomPage(
      image = image,
      framed = false,
      motion = motion,
      onZoom = {},
      onPull = {},
      onClose = {},
      onTap = {},
      dismissible = false,
    )
  }
}

/** Inline video player embedded directly inside the file page */
@Composable
internal fun InlineVideoView(file: File, onError: () -> Unit) {
  Box(Modifier.fillMaxSize().background(Color.Black).navigationBarsPadding().testTag("file.inline.video")) {
    VideoSurface(file, onError)
  }
}

/** Both previews can prepare again on foregrounding. Only the local controls may start playback. */
@Composable
internal fun VideoSurface(file: File, onError: (() -> Unit)? = null) = VideoSurface(Uri.fromFile(file), onError)

@Composable
internal fun VideoSurface(uri: Uri, onError: (() -> Unit)? = null) {
  val fail by rememberUpdatedState(onError)
  key(uri) {
    AndroidView(
      factory = { ctx ->
        FrameLayout(ctx).apply {
          val video = VideoView(ctx)
          addView(video, FrameLayout.LayoutParams(FrameLayout.LayoutParams.WRAP_CONTENT, FrameLayout.LayoutParams.WRAP_CONTENT, Gravity.CENTER))
          val controls = MediaController(ctx)
          controls.setAnchorView(video)
          video.setMediaController(controls)
          video.setOnPreparedListener {
            // Show the first frame and keep the play button visible while paused.
            video.seekTo(0)
            controls.show(0)
          }
          if (onError != null) video.setOnErrorListener { _, _, _ -> fail?.invoke(); true }
          video.setVideoURI(uri)
        }
      },
      onRelease = { frame -> (frame.getChildAt(0) as? VideoView)?.stopPlayback() },
      modifier = Modifier.fillMaxSize(),
    )
  }
}

/** Compact inline audio player backed by MediaPlayer: play/pause, scrubbing slider, and elapsed/total time */
@Composable
internal fun InlineAudioView(file: File, onError: () -> Unit) {
  val fail by rememberUpdatedState(onError)
  var player by remember(file) { mutableStateOf<MediaPlayer?>(null) }
  var playing by remember(file) { mutableStateOf(false) }
  var duration by remember(file) { mutableLongStateOf(0L) }
  var position by remember(file) { mutableLongStateOf(0L) }
  var scrubbing by remember(file) { mutableStateOf(false) }

  DisposableEffect(file) {
    val mp = MediaPlayer()
    var disposed = false
    runCatching {
      mp.setDataSource(file.path)
      mp.setOnPreparedListener {
        if (disposed) return@setOnPreparedListener
        duration = it.duration.toLong().coerceAtLeast(0L)
        player = it
      }
      mp.setOnCompletionListener {
        if (disposed) return@setOnCompletionListener
        playing = false
        position = 0L
        runCatching { it.seekTo(0) }
      }
      mp.setOnErrorListener { _, _, _ ->
        if (!disposed) fail()
        true
      }
      mp.prepareAsync()
    }.onFailure {
      runCatching { mp.release() }
      fail()
    }
    onDispose {
      disposed = true
      player = null
      playing = false
      runCatching { if (mp.isPlaying) mp.stop() }
      runCatching { mp.release() }
    }
  }

  fun pause() {
    runCatching { player?.pause() }
    playing = false
  }

  LifecycleEventEffect(Lifecycle.Event.ON_STOP) {
    if (playing) pause()
  }

  LaunchedEffect(player, playing) {
    val mp = player ?: return@LaunchedEffect
    while (playing) {
      if (!scrubbing) position = runCatching { mp.currentPosition.toLong().coerceAtLeast(0L) }.getOrDefault(position)
      delay(AUDIO_POLL_MS)
    }
  }

  Column(
    Modifier.fillMaxSize().navigationBarsPadding().readableWidth().padding(Metrics.page).testTag("file.inline.audio"),
    horizontalAlignment = Alignment.CenterHorizontally,
    verticalArrangement = Arrangement.spacedBy(Metrics.page, Alignment.CenterVertically),
  ) {
    Lucide("fileMusic", Palette.fg3, size = Metrics.ctl)
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(Metrics.s1)) {
      val ceiling = max(duration, 1L).toFloat()
      Slider(
        value = if (duration > 0L) position.coerceIn(0L, duration).toFloat() else 0f,
        onValueChange = {
          scrubbing = true
          position = it.toLong()
        },
        onValueChangeFinished = {
          scrubbing = false
          runCatching { player?.seekTo(position.toInt()) }
        },
        valueRange = 0f..ceiling,
        enabled = duration > 0L,
        colors = SliderDefaults.colors(
          thumbColor = Palette.fg1,
          activeTrackColor = Palette.fg1,
          inactiveTrackColor = Palette.lineStrong,
        ),
        modifier = Modifier.fillMaxWidth(),
      )
      Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
        Text(formatMediaTime(position), style = WebType.text3.copy(fontFeatureSettings = TABULAR), color = Palette.fg3)
        Text(formatMediaTime(duration), style = WebType.text3.copy(fontFeatureSettings = TABULAR), color = Palette.fg3)
      }
    }
    Button(
      enabled = player != null,
      onClick = {
        val mp = player ?: return@Button
        if (playing) {
          pause()
        } else {
          runCatching { mp.start() }.onSuccess { playing = true }.onFailure { fail() }
        }
      },
      colors = ButtonDefaults.buttonColors(containerColor = Palette.btn1Bg, contentColor = Palette.btn1Fg),
      modifier = Modifier.testTag("file.inline.audio.toggle"),
    ) {
      Lucide(
        if (playing) "pause" else "play",
        Palette.btn1Fg,
        size = Metrics.iconCtl,
        contentDescription = t(if (playing) "common.stop" else "common.open"),
      )
    }
  }
}

/** Native continuous vertical PDF viewer backed by Android's PdfRenderer; falls back via [onError] on encrypted/bad PDFs */
@Composable
internal fun InlinePdfView(file: File, onError: () -> Unit) {
  val fail by rememberUpdatedState(onError)
  var holder by remember(file) { mutableStateOf<PdfHolder?>(null) }

  LaunchedEffect(file) {
    val opened = PdfHolder.open(file)
    if (opened == null || opened.pageCount == 0) {
      opened?.closeAsync()
      fail()
    } else {
      holder = opened
    }
  }

  DisposableEffect(holder) {
    val current = holder
    onDispose { current?.closeAsync() }
  }

  val pdf = holder
  if (pdf == null) {
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
      CircularProgressIndicator(Modifier.size(Metrics.icon), color = Palette.fg2, strokeWidth = Metrics.s0_5)
    }
    return
  }

  val navBottom = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
  LazyColumn(
    Modifier.fillMaxSize().testTag("file.inline.pdf"),
    contentPadding = PaddingValues(start = Metrics.pad, top = Metrics.pad, end = Metrics.pad, bottom = Metrics.pad + navBottom),
    verticalArrangement = Arrangement.spacedBy(Metrics.gap),
  ) {
    items(pdf.pageCount, key = { it }) { index ->
      PdfPageTile(pdf, index)
    }
  }
}

@Composable
private fun PdfPageTile(pdf: PdfHolder, index: Int) {
  val ratio = pdf.aspectRatio(index)
  BoxWithConstraints(
    Modifier.fillMaxWidth().aspectRatio(ratio).clip(RoundedCornerShape(Metrics.rSm)).background(Color.White),
    contentAlignment = Alignment.Center,
  ) {
    val targetWidth = constraints.maxWidth
    var bitmap by remember(pdf, index, targetWidth) { mutableStateOf(pdf.cached(index, targetWidth)) }
    LaunchedEffect(pdf, index, targetWidth) {
      if (bitmap == null && targetWidth > 0) bitmap = pdf.render(index, targetWidth)
    }
    val shown = bitmap
    if (shown != null) {
      Image(shown, contentDescription = null, contentScale = ContentScale.FillWidth, modifier = Modifier.fillMaxSize())
    } else {
      CircularProgressIndicator(Modifier.size(Metrics.icon), color = Palette.fg3, strokeWidth = Metrics.s0_5)
    }
  }
}

/** Thread-safe wrapper around PdfRenderer: serializes page open/render/close behind a lock to prevent native races */
private class PdfHolder private constructor(
  private val pfd: ParcelFileDescriptor,
  private val renderer: PdfRenderer,
  private val ratios: FloatArray,
) {
  private val lock = ReentrantLock()
  private var closed = false
  private val cache = LruCache<Long, ImageBitmap>(PDF_CACHE_PAGES)

  val pageCount: Int get() = ratios.size

  fun aspectRatio(index: Int): Float = ratios.getOrElse(index) { DEFAULT_PDF_RATIO }

  fun cached(index: Int, widthPx: Int): ImageBitmap? = lock.withLock {
    cache.get(cacheKey(index, widthPx))
  }

  suspend fun render(index: Int, widthPx: Int): ImageBitmap? = withContext(Dispatchers.IO) {
    val key = cacheKey(index, widthPx)
    lock.withLock {
      if (closed) return@withContext null
      cache.get(key)?.let { return@withContext it }
      runCatching {
        renderer.openPage(index).use { page ->
          val w = widthPx.coerceIn(1, MAX_PDF_PAGE_PX)
          val h = (w.toFloat() * page.height / max(1, page.width)).roundToInt().coerceIn(1, MAX_PDF_PAGE_PX)
          val bitmap = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
          // PDF pages have transparent backgrounds: paint white first so dark ink stays readable in dark theme
          bitmap.eraseColor(AndroidColor.WHITE)
          page.render(bitmap, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
          bitmap.asImageBitmap().also { cache.put(key, it) }
        }
      }.getOrNull()
    }
  }

  fun closeAsync() {
    CoroutineScope(Dispatchers.IO).launch {
      lock.withLock {
        if (closed) return@withLock
        closed = true
        cache.evictAll()
        runCatching { renderer.close() }
        runCatching { pfd.close() }
      }
    }
  }

  private fun cacheKey(index: Int, widthPx: Int): Long = (index.toLong() shl 32) or (widthPx.toLong() and 0xffffffffL)

  companion object {
    suspend fun open(file: File): PdfHolder? = withContext(Dispatchers.IO) {
      val pfd = runCatching { ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY) }.getOrNull() ?: return@withContext null
      val renderer = runCatching { PdfRenderer(pfd) }.getOrNull()
      if (renderer == null) {
        runCatching { pfd.close() }
        return@withContext null
      }
      val ratios = FloatArray(renderer.pageCount) { i ->
        runCatching {
          renderer.openPage(i).use { page ->
            if (page.height > 0) (page.width.toFloat() / page.height.toFloat()).coerceIn(MIN_PDF_RATIO, MAX_PDF_RATIO)
            else DEFAULT_PDF_RATIO
          }
        }.getOrDefault(DEFAULT_PDF_RATIO)
      }
      PdfHolder(pfd, renderer, ratios)
    }
  }
}

/** Save and share buttons placed in the file page's top bar once an inline file is ready */
@Composable
fun FileMediaActions(file: File, name: String, kind: FileKind?) {
  val context = LocalContext.current
  val scope = rememberCoroutineScope()
  var saved by remember(file) { mutableStateOf(false) }
  LaunchedEffect(saved) { if (saved) { delay(SAVED_MS); saved = false } }
  IconButton(
    onClick = { scope.launch { if (saveDownloadedFile(context, file, name, kind)) saved = true } },
    modifier = Modifier.testTag("file.save"),
  ) {
    Lucide(if (saved) "check" else "download", Palette.fg1, size = Metrics.iconCtl, contentDescription = t("mobile.save"))
  }
  IconButton(
    onClick = { shareDownloadedFile(context, file, name) },
    modifier = Modifier.testTag("file.share"),
  ) {
    Icon(shareGlyph, t("mobile.share"), Modifier.padding(Metrics.s0_5), tint = Palette.fg1)
  }
}

/** Saves the downloaded file into the matching public MediaStore collection (no storage permission on API 29+) */
private suspend fun saveDownloadedFile(context: Context, file: File, name: String, kind: FileKind?): Boolean = withContext(Dispatchers.IO) {
  runCatching {
    val mime = mimeOf(name)
    val safeName = name.replace(Regex("[/\\\\:]"), "_").ifBlank { file.name }
    val (collection, relative) = when (kind) {
      FileKind.IMAGE -> MediaStore.Images.Media.EXTERNAL_CONTENT_URI to "${Environment.DIRECTORY_PICTURES}/Acpira"
      FileKind.VIDEO -> MediaStore.Video.Media.EXTERNAL_CONTENT_URI to "${Environment.DIRECTORY_MOVIES}/Acpira"
      FileKind.AUDIO -> MediaStore.Audio.Media.EXTERNAL_CONTENT_URI to "${Environment.DIRECTORY_MUSIC}/Acpira"
      FileKind.PDF, null -> MediaStore.Downloads.EXTERNAL_CONTENT_URI to "${Environment.DIRECTORY_DOWNLOADS}/Acpira"
    }
    val resolver = context.contentResolver
    val values = ContentValues().apply {
      put(MediaStore.MediaColumns.DISPLAY_NAME, safeName)
      put(MediaStore.MediaColumns.MIME_TYPE, mime)
      put(MediaStore.MediaColumns.RELATIVE_PATH, relative)
      put(MediaStore.MediaColumns.IS_PENDING, 1)
    }
    val uri = resolver.insert(collection, values) ?: return@runCatching false
    resolver.openOutputStream(uri)?.use { out -> file.inputStream().use { it.copyTo(out) } }
    resolver.update(uri, ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }, null, null)
    true
  }.getOrDefault(false)
}

/** Opens the system share sheet for a downloaded file */
private fun shareDownloadedFile(context: Context, file: File, name: String) {
  val uri = runCatching { FileProvider.getUriForFile(context, "${context.packageName}.files", file) }.getOrNull() ?: return
  val mime = mimeOf(name)
  val send = Intent(Intent.ACTION_SEND).setType(mime).putExtra(Intent.EXTRA_STREAM, uri).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
  send.clipData = ClipData.newUri(context.contentResolver, name, uri)
  context.startActivity(Intent.createChooser(send, name).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
}

internal fun mimeOf(name: String): String {
  val ext = name.substringAfterLast('.', "").lowercase()
  return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "application/octet-stream"
}

private const val AUDIO_POLL_MS = 250L
private const val SAVED_MS = 1_500L
private const val MILLIS_PER_SECOND = 1_000L
private const val SECONDS_PER_MINUTE = 60L
private const val SECONDS_PER_HOUR = 3_600L
private const val PDF_CACHE_PAGES = 8
private const val MAX_PDF_PAGE_PX = 2400
private const val DEFAULT_PDF_RATIO = 0.707f
private const val MIN_PDF_RATIO = 0.2f
private const val MAX_PDF_RATIO = 5f
