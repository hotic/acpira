package cc.hotic.acpira.ui

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.core.content.FileProvider
import cc.hotic.acpira.design.Lucide
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.Type
import cc.hotic.acpira.design.WebType
import cc.hotic.acpira.design.readableWidth
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.model.ProjectError
import cc.hotic.acpira.store.AppModel
import cc.hotic.acpira.store.DecodedImage
import cc.hotic.acpira.store.MediaLoader
import cc.hotic.acpira.store.StagedFile
import cc.hotic.acpira.store.fileName
import cc.hotic.acpira.store.isHtmlPath
import cc.hotic.acpira.store.isVideoName
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File

// apps/ios Files/FileDownload.swift: a file the phone cannot show as text (a video, a picture, a sound, a PDF, a
// binary, or one over the text limit). The engine stages it into the session's blob store (`stageFile`), the phone
// downloads it with its progress (VideoCache, resumable over a paired link), and directly viewable types render inline
// inside the file page so back returns straight to the previous screen without an intermediate placeholder page.

/** The largest file the engine stages for the phone (limits.rs `MAX_STAGED_FILE_BYTES`, the link's blob limit), in MB */
const val STAGED_FILE_MAX_MB = 64

/** Directly viewable file categories rendered inline inside the file page */
enum class FileKind { IMAGE, VIDEO, AUDIO, PDF }

private val IMAGE_EXTENSIONS = setOf("png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "ico", "tif", "tiff", "heic", "heif")
private val AUDIO_EXTENSIONS = setOf("mp3", "wav", "m4a", "aac", "flac", "ogg", "oga", "opus")

/** Categorizes a path into an inline-viewable [FileKind], or null for files that need text reading or external apps */
fun fileKind(path: String): FileKind? {
  val name = fileName(path)
  if (isVideoName(name)) return FileKind.VIDEO
  val ext = name.substringAfterLast('.', "").lowercase()
  return when {
    ext in IMAGE_EXTENSIONS -> FileKind.IMAGE
    ext in AUDIO_EXTENSIONS -> FileKind.AUDIO
    ext == "pdf" -> FileKind.PDF
    else -> null
  }
}

/** Opened by the page straight away, without first asking for the text */
fun opensDirectly(path: String): Boolean = fileKind(path) != null

private sealed interface InlineContent {
  data class Image(val image: DecodedImage) : InlineContent
  data class Video(val file: File) : InlineContent
  data class Audio(val file: File) : InlineContent
  data class Pdf(val file: File) : InlineContent
  data class Html(val file: File) : InlineContent
}

private sealed interface DownloadPhase {
  data object Idle : DownloadPhase
  data object Loading : DownloadPhase
  data class Ready(val file: File, val content: InlineContent) : DownloadPhase
  data class External(val file: File) : DownloadPhase
  data class Failed(val message: String, val stopped: Boolean) : DownloadPhase
}

/**
 * A project file's download page: the file's name on the bar and [FileDownload] under it. A file page that shows text
 * embeds [FileDownload] itself for what it cannot show
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun DownloadScreen(model: AppModel, sessionId: String, path: String) {
  val name = fileName(path)
  var readyFile by remember(sessionId, path) { mutableStateOf<File?>(null) }
  Scaffold(
    containerColor = Palette.bg0,
    topBar = {
      TopAppBar(
        title = {
          Text(name, maxLines = 1, overflow = TextOverflow.MiddleEllipsis, fontSize = Type.text1, fontWeight = FontWeight.SemiBold)
        },
        navigationIcon = { LeadButton("download.back") { model.pop() } },
        actions = { readyFile?.let { FileMediaActions(it, name, fileKind(path)) } },
        colors = TopAppBarDefaults.topAppBarColors(containerColor = Palette.bg0, scrolledContainerColor = Palette.bg0),
      )
    },
  ) { padding ->
    Box(Modifier.fillMaxSize().padding(padding)) {
      FileDownload(model, sessionId, path, reason = null, onReadyFile = { readyFile = it })
    }
  }
}

/**
 * Downloads and shows a non-text project file. Direct media/PDF files ([reason] == null) begin loading on the first
 * frame and transition straight into an inline viewer without flashing a placeholder page; non-direct files and errors
 * show the file glyph, explanation and action button.
 */
@Composable
fun FileDownload(
  model: AppModel,
  sessionId: String,
  path: String,
  reason: String?,
  onReadyFile: (File?) -> Unit = {},
) {
  val context = LocalContext.current
  val scope = rememberCoroutineScope()
  val name = fileName(path)
  val kind = remember(path) { fileKind(path) }
  /** The staged blob once the engine answered */
  var source by remember(path) { mutableStateOf<VideoSource?>(null) }
  /** The file on the phone once it came over: opening it again needs no download */
  var file by remember(path) { mutableStateOf<File?>(null) }
  var phase by remember(path, reason) { mutableStateOf<DownloadPhase>(if (reason == null) DownloadPhase.Loading else DownloadPhase.Idle) }
  var job by remember(path) { mutableStateOf<Job?>(null) }
  val transfer = source?.let { VideoCache.transfers[it] }
  val icon = when (kind) {
    FileKind.VIDEO -> "fileVideo"
    FileKind.IMAGE -> "image"
    FileKind.AUDIO -> "fileMusic"
    FileKind.PDF -> "fileText"
    null -> "file"
  }

  LaunchedEffect(phase) { onReadyFile((phase as? DownloadPhase.Ready)?.file) }

  suspend fun present(got: File) {
    val content: InlineContent? = when {
      isHtmlPath(path) -> InlineContent.Html(got)
      kind == FileKind.IMAGE -> withContext(Dispatchers.Default) { MediaLoader.decodeNow(got.readBytes()) }?.let { InlineContent.Image(it) }
      kind == FileKind.VIDEO -> InlineContent.Video(got)
      kind == FileKind.AUDIO -> InlineContent.Audio(got)
      kind == FileKind.PDF -> InlineContent.Pdf(got)
      else -> null
    }
    if (content != null) {
      phase = DownloadPhase.Ready(got, content)
    } else {
      phase = DownloadPhase.External(got)
      viewExternally(context, got, name, model)
    }
  }

  suspend fun load() {
    file?.let { present(it); return }
    phase = DownloadPhase.Loading
    // Staged again on every try: the file may have changed, and the engine answers an unchanged one from its index
    when (val staged = model.media.stageFile(sessionId, path)) {
      is StagedFile.Failed -> {
        phase = DownloadPhase.Failed(message(staged.error), stopped = false)
      }
      is StagedFile.Staged -> {
        val s = VideoSource.Blob(sessionId, staged.blob)
        source = s
        try {
          val got = named(context, VideoCache.file(context, s, model.media.loader), name)
          file = got
          present(got)
        } catch (e: Exception) {
          phase = DownloadPhase.Failed(VideoCache.message(context, e), stopped = e is VideoCache.Failure.Interrupted)
        }
      }
    }
  }

  fun start() {
    val current = phase
    if (current is DownloadPhase.External) {
      viewExternally(context, current.file, name, model)
      return
    }
    if (job?.isActive == true) return
    job = scope.launch { load() }
  }

  fun fallbackExternal(got: File) {
    phase = DownloadPhase.External(got)
    viewExternally(context, got, name, model)
  }

  LaunchedEffect(path, reason) { if (reason == null) load() }

  when (val current = phase) {
    is DownloadPhase.Ready -> when (val content = current.content) {
      is InlineContent.Image -> InlineImageView(content.image, model.motion)
      is InlineContent.Video -> InlineVideoView(content.file) { fallbackExternal(current.file) }
      is InlineContent.Audio -> InlineAudioView(content.file) { fallbackExternal(current.file) }
      is InlineContent.Pdf -> InlinePdfView(content.file) { fallbackExternal(current.file) }
      is InlineContent.Html -> InlineHtmlView(HtmlSource.File(content.file))
    }
    DownloadPhase.Loading -> Column(
      Modifier.fillMaxSize().navigationBarsPadding().readableWidth().padding(Metrics.pad).testTag("download"),
      horizontalAlignment = Alignment.CenterHorizontally,
      verticalArrangement = Arrangement.spacedBy(Metrics.gap, Alignment.CenterVertically),
    ) {
      DownloadRing(transfer?.fraction)
      Text(transfer?.let { downloadLine(context, it) } ?: " ", style = WebType.text3.copy(fontFeatureSettings = TABULAR), color = Palette.fg3)
    }
    DownloadPhase.Idle, is DownloadPhase.External, is DownloadPhase.Failed -> {
      val failed = current as? DownloadPhase.Failed
      Column(
        Modifier.fillMaxSize().navigationBarsPadding().readableWidth().padding(Metrics.pad).testTag("download"),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(Metrics.gap, Alignment.CenterVertically),
      ) {
        Lucide(icon, Palette.fg3, size = Metrics.iconCtl)
        (failed?.message ?: reason)?.let { Text(it, style = WebType.text3, color = Palette.fg3, textAlign = TextAlign.Center) }
        Button(
          onClick = ::start,
          colors = ButtonDefaults.buttonColors(containerColor = Palette.btn1Bg, contentColor = Palette.btn1Fg),
          modifier = Modifier.padding(top = Metrics.gapHalf).testTag("download.start"),
        ) {
          val label = when {
            current is DownloadPhase.External -> "common.open"
            failed?.stopped == true -> "mobile.download.resume"
            else -> "mobile.download.open"
          }
          Text(t(label), fontSize = Type.text3)
        }
      }
    }
  }
}

private fun message(error: ProjectError): String = when (error) {
  ProjectError.TooLarge -> t("mobile.download.tooLarge", "mb" to STAGED_FILE_MAX_MB)
  ProjectError.Missing, ProjectError.Outside, ProjectError.Exists, ProjectError.Binary -> t("mobile.download.unreadable")
  ProjectError.NoProject -> t("panel.error.other", "error" to "no project")
  is ProjectError.Message -> error.text
}

/**
 * The downloaded blob under the file's own name, which the opening app shows as its title: a hard link (a copy where
 * that fails) in a folder named by the blob, whose name is a hash of the bytes, so one link serves every later open
 */
private suspend fun named(context: Context, file: File, name: String): File = withContext(Dispatchers.IO) {
  val dir = File(File(context.cacheDir, "open"), file.nameWithoutExtension)
  val target = File(dir, name)
  if (target.exists()) return@withContext target
  runCatching {
    dir.mkdirs()
    runCatching { android.system.Os.link(file.path, target.path) }.getOrElse { file.copyTo(target, overwrite = true) }
    target
  }.getOrDefault(file)
}

/** Hands the file to the app the system picks for its type; a toast when there is none */
private fun viewExternally(context: Context, file: File, name: String, model: AppModel) {
  val mime = mimeOf(name)
  val uri = FileProvider.getUriForFile(context, "${context.packageName}.files", file)
  val view = Intent(Intent.ACTION_VIEW).setDataAndType(uri, mime).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
  try {
    context.startActivity(Intent.createChooser(view, name).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
  } catch (_: ActivityNotFoundException) {
    model.showToast(t("mobile.download.unreadable"))
  }
}
