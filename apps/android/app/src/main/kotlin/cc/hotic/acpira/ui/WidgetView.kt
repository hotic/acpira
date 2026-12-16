package cc.hotic.acpira.ui

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Color as AndroidColor
import android.os.Handler
import android.os.Looper
import android.view.MotionEvent
import android.webkit.JavascriptInterface
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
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
import java.util.UUID
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

// An HTML widget an agent showed with `show_widget` (apps/ios Web/WidgetView.swift, AgentWidget.tsx): the page runs in a
// WebView of its own, with no network, no storage that outlives it and no way to navigate, sized to the height the page
// reports. A theme switch is applied by script, so the widget keeps its state.

/**
 * A show_widget widget's `acpira.sendPrompt` (WidgetPromptContext): sends as the next message in the main thread; null
 * in an inspector or a session that cannot take messages, where widgets stay one-way
 */
val LocalWidgetPrompt = compositionLocalOf<((String) -> Unit)?> { null }

/** Layout feedback reported by the widget's bootstrap (apps/ios Web/WidgetView.swift `WidgetFitState`) */
data class WidgetFitState(
  val wide: Boolean = false,
  val scaled: Boolean = false,
  val expandable: Boolean = false,
)

private data class CachedWidgetLayout(val height: Float, val fit: WidgetFitState)

private object WidgetLayoutMemory {
  private const val LAYOUT_CAP = 128
  private const val HTML_CAP = 24
  private val layouts = object : LinkedHashMap<String, CachedWidgetLayout>(32, 0.75f, true) {
    override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, CachedWidgetLayout>?) = size > LAYOUT_CAP
  }
  private val htmls = object : LinkedHashMap<String, String>(16, 0.75f, true) {
    override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, String>?) = size > HTML_CAP
  }

  @Synchronized fun layout(key: String?): CachedWidgetLayout? = if (key.isNullOrEmpty()) null else layouts[key]

  @Synchronized fun setLayout(key: String?, height: Float, fit: WidgetFitState) {
    if (!key.isNullOrEmpty() && height > 0f) layouts[key] = CachedWidgetLayout(height, fit)
  }

  @Synchronized fun html(key: String?): String? = if (key.isNullOrEmpty()) null else htmls[key]

  @Synchronized fun setHtml(key: String?, text: String) {
    if (!key.isNullOrEmpty()) htmls[key] = text
  }
}

/** The widget of a completed show_widget row: its HTML read through [load] (the session's blob store) */
@Composable
fun WidgetBlock(title: String? = null, cacheKey: String? = null, load: suspend () -> String) {
  val dark = LocalDark.current
  val onPrompt = LocalWidgetPrompt.current
  val context = androidx.compose.ui.platform.LocalContext.current
  val token = remember { UUID.randomUUID().toString() }
  val rememberedLayout = remember(cacheKey) { WidgetLayoutMemory.layout(cacheKey) }
  /** The page as built, in the scheme it first loaded in */
  var page by remember(cacheKey) {
    val cachedHtml = WidgetLayoutMemory.html(cacheKey)
    val tw = tailwindSource
    mutableStateOf(if (cachedHtml != null && tw != null) WidgetDoc.build(cachedHtml, dark, tw, token) else null)
  }
  var failed by remember(cacheKey) { mutableStateOf(false) }
  /** The page's own height in CSS px (dp); the room held until it reports one, so the row does not open from nothing */
  var height by remember(cacheKey) { mutableStateOf(rememberedLayout?.height ?: Metrics.widgetPlaceholder.value) }
  var fit by remember(cacheKey) { mutableStateOf(rememberedLayout?.fit ?: WidgetFitState()) }
  var fitEnabled by remember { mutableStateOf(true) }
  var expanded by remember { mutableStateOf(false) }
  LaunchedEffect(cacheKey) {
    if (page != null) return@LaunchedEffect
    val cachedHtml = WidgetLayoutMemory.html(cacheKey)
    if (cachedHtml != null) {
      val tailwind = withContext(Dispatchers.IO) { tailwindRuntime(context) }
      page = WidgetDoc.build(cachedHtml, dark, tailwind, token)
      return@LaunchedEffect
    }
    // The blob is written while the row completes, so the first read can miss it (AgentWidget.tsx fetchText)
    for (attempt in 0 until LOAD_TRIES) {
      val text = runCatching { load() }.getOrNull()
      if (text != null) {
        WidgetLayoutMemory.setHtml(cacheKey, text)
        val tailwind = withContext(Dispatchers.IO) { tailwindRuntime(context) }
        page = WidgetDoc.build(text, dark, tailwind, token)
        return@LaunchedEffect
      }
      delay(LOAD_BACKOFF_MS * (attempt + 1))
    }
    failed = true
  }
  val shown = page
  when {
    shown != null -> {
      val showControls = fit.expandable || height > Metrics.widgetMax.value
      // Capped like the desktop's frame: a taller page scrolls inside itself
      val capped = minOf(height, Metrics.widgetMax.value)
      Column(
        modifier = Modifier.fillMaxWidth(),
        horizontalAlignment = Alignment.End,
        verticalArrangement = Arrangement.spacedBy(Metrics.s1),
      ) {
        if (showControls) {
          WidgetControls(fit = fit, onToggleFit = { fitEnabled = !fitEnabled }, onExpand = { expanded = true })
        }
        WidgetWebView(
          shown, dark, token, scrolls = height > Metrics.widgetMax.value,
          fit = fitEnabled, zoomable = false,
          onHeight = { height = it; WidgetLayoutMemory.setLayout(cacheKey, it, fit) },
          onFit = { fit = it; if (WidgetLayoutMemory.layout(cacheKey) != null) WidgetLayoutMemory.setLayout(cacheKey, height, it) },
          onPrompt = onPrompt,
          modifier = Modifier.fillMaxWidth().height(capped.dp).testTag("widget"),
        )
      }
      if (expanded) {
        WidgetFullscreenDialog(
          title = title,
          html = shown,
          dark = dark,
          token = token,
          initialFit = fitEnabled,
          onPrompt = onPrompt?.let { send -> { text -> send(text); expanded = false } },
          onClose = { expanded = false },
        )
      }
    }
    failed -> Text(t("widget.failed"), fontSize = Type.text2, color = Palette.fg3, modifier = Modifier.fillMaxWidth())
    else -> Box(Modifier.fillMaxWidth().height(height.dp).background(Palette.chip, RoundedCornerShape(Metrics.rMd)))
  }
}

/** Quiet inline controls shown only when a widget had to be scaled, scrolls wide, or exceeds the inline height cap */
@Composable
private fun WidgetControls(
  fit: WidgetFitState,
  onToggleFit: () -> Unit,
  onExpand: () -> Unit,
) {
  val pillShape = RoundedCornerShape(Metrics.rSm)
  Row(horizontalArrangement = Arrangement.spacedBy(Metrics.s1), verticalAlignment = Alignment.CenterVertically) {
    if (fit.wide) {
      Box(
        Modifier.clip(pillShape).background(Palette.chip).clickable(onClick = onToggleFit)
          .padding(horizontal = Metrics.s2, vertical = Metrics.s1).testTag("widget.fitToggle"),
        contentAlignment = Alignment.Center,
      ) {
        Text(
          if (fit.scaled) t("widget.actualSize") else t("widget.fit"),
          fontSize = Type.text3,
          color = Palette.fg2,
        )
      }
    }
    Box(
      Modifier.clip(pillShape).background(Palette.chip).clickable(onClick = onExpand)
        .padding(horizontal = Metrics.s1_5, vertical = Metrics.s1).testTag("widget.expand"),
      contentAlignment = Alignment.Center,
    ) {
      Lucide("maximize2", Palette.fg2, size = Metrics.chevron, contentDescription = t("widget.expand"))
    }
  }
}

/** Full-screen widget viewer: scrollable, pinch-zoomable, landscape-friendly, with the same 1:1 / Fit toggle */
@OptIn(ExperimentalComposeUiApi::class)
@Composable
private fun WidgetFullscreenDialog(
  title: String?,
  html: String,
  dark: Boolean,
  token: String,
  initialFit: Boolean,
  onPrompt: ((String) -> Unit)?,
  onClose: () -> Unit,
) {
  var fitEnabled by remember { mutableStateOf(initialFit) }
  var fit by remember { mutableStateOf(WidgetFitState()) }
  Dialog(onDismissRequest = onClose, properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false)) {
    val window = (LocalView.current.parent as? DialogWindowProvider)?.window
    val view = LocalView.current
    SideEffect {
      window?.let {
        WindowCompat.getInsetsController(it, view).apply {
          isAppearanceLightStatusBars = !dark
          isAppearanceLightNavigationBars = !dark
        }
      }
    }
    Column(
      Modifier.fillMaxSize().background(Palette.bg0).semantics { testTagsAsResourceId = true }
        .systemBarsPadding().testTag("widget.fullscreen"),
    ) {
      Row(
        Modifier.fillMaxWidth().height(Metrics.barCtl).padding(horizontal = Metrics.pad),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(Metrics.s2),
      ) {
        if (!title.isNullOrBlank()) {
          Text(
            title,
            fontSize = Type.text2,
            color = Palette.fg1,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
          )
        } else {
          Spacer(Modifier.weight(1f))
        }
        if (fit.wide) {
          val pillShape = RoundedCornerShape(Metrics.rSm)
          Box(
            Modifier.clip(pillShape).background(Palette.chip).clickable { fitEnabled = !fitEnabled }
              .padding(horizontal = Metrics.s2, vertical = Metrics.s1_5).testTag("widget.fullscreen.fitToggle"),
            contentAlignment = Alignment.Center,
          ) {
            Text(
              if (fit.scaled) t("widget.actualSize") else t("widget.fit"),
              fontSize = Type.text3,
              color = Palette.fg1,
            )
          }
        }
        Box(
          Modifier.size(Metrics.ctlSm).clip(CircleShape).clickable(onClick = onClose).testTag("widget.fullscreen.close"),
          contentAlignment = Alignment.Center,
        ) {
          Lucide("minimize2", Palette.fg1, size = Metrics.iconCtl, contentDescription = t("common.close"))
        }
      }
      HorizontalDivider(thickness = Metrics.hairline, color = Palette.line)
      WidgetWebView(
        html = html,
        dark = dark,
        token = token,
        scrolls = true,
        fit = fitEnabled,
        zoomable = true,
        onHeight = {},
        onFit = { fit = it },
        onPrompt = onPrompt,
        modifier = Modifier.fillMaxWidth().weight(1f).padding(horizontal = Metrics.s2, vertical = Metrics.s2),
      )
    }
  }
}

/** Tailwind's browser build, synced from the iOS app's runtimes into assets/web by the build; read once */
@Volatile private var tailwindSource: String? = null

private fun tailwindRuntime(context: Context): String? = tailwindSource ?: runCatching {
  context.assets.open("web/tailwind.js").bufferedReader().use { it.readText() }
}.getOrNull()?.also { tailwindSource = it }

/**
 * The WebView: scripts on, the network blocked, nothing stored, every navigation but the first load and in-page anchors
 * refused, the height and fit state through a JavaScript interface
 */
@SuppressLint("SetJavaScriptEnabled", "ClickableViewAccessibility")
@Composable
private fun WidgetWebView(
  html: String,
  dark: Boolean,
  token: String,
  scrolls: Boolean,
  fit: Boolean,
  zoomable: Boolean,
  onHeight: (Float) -> Unit,
  onFit: (WidgetFitState) -> Unit,
  onPrompt: ((String) -> Unit)?,
  modifier: Modifier,
) {
  val holder = remember { WidgetState() }
  holder.token = token
  holder.onHeight = onHeight
  holder.onFit = onFit
  holder.onPrompt = onPrompt
  holder.dark = dark
  holder.fit = fit
  AndroidView(
    factory = { ctx ->
      WebView(ctx).apply {
        setBackgroundColor(AndroidColor.TRANSPARENT)
        settings.javaScriptEnabled = true
        settings.blockNetworkLoads = true
        settings.allowFileAccess = false
        settings.allowContentAccess = false
        settings.domStorageEnabled = false
        settings.cacheMode = WebSettings.LOAD_NO_CACHE
        settings.textZoom = TEXT_ZOOM
        settings.setSupportZoom(zoomable)
        settings.builtInZoomControls = zoomable
        settings.displayZoomControls = false
        isVerticalScrollBarEnabled = zoomable
        isHorizontalScrollBarEnabled = zoomable
        addJavascriptInterface(holder.bridge, WidgetDoc.BRIDGE)
        webViewClient = object : WebViewClient() {
          // Links, forms and scripts stay on the page; an in-page anchor moves within it (WidgetView.swift)
          override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean =
            !request.url.toString().startsWith(IN_PAGE)
          override fun onPageFinished(view: WebView, url: String?) {
            // The theme and fit preference the page should show, in case a switch came first
            view.evaluateJavascript(WidgetDoc.theme(holder.dark), null)
            if (!holder.fit) view.evaluateJavascript(WidgetDoc.fit(false), null)
          }
        }
        // The transcript scrolls; a page within its cap is as tall as itself and hands drags to the thread
        setOnTouchListener { v, event ->
          if ((holder.scrolls || zoomable) && event.action == MotionEvent.ACTION_DOWN) v.parent?.requestDisallowInterceptTouchEvent(true)
          false
        }
        holder.loaded = html
        holder.applied = dark
        holder.appliedFit = fit
        loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
      }
    },
    update = { web ->
      holder.scrolls = scrolls
      if (holder.applied != dark) {
        holder.applied = dark
        web.evaluateJavascript(WidgetDoc.theme(dark), null)
      }
      if (holder.appliedFit != fit) {
        holder.appliedFit = fit
        web.evaluateJavascript(WidgetDoc.fit(fit), null)
      }
      if (holder.loaded != html) {
        holder.loaded = html
        web.loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
      }
    },
    onRelease = { web ->
      web.removeJavascriptInterface(WidgetDoc.BRIDGE)
      web.destroy()
    },
    modifier = modifier,
  )
}

/** What the WebView's callbacks read: the latest height, fit and prompt handlers, the theme, whether the page scrolls itself */
private class WidgetState {
  @Volatile var token = ""
  var onHeight: (Float) -> Unit = {}
  var onFit: (WidgetFitState) -> Unit = {}
  var onPrompt: ((String) -> Unit)? = null
  @Volatile var dark = false
  @Volatile var fit = true
  var applied = false
  var appliedFit = true
  var loaded: String? = null
  var scrolls = false
  private val main = Handler(Looper.getMainLooper())
  private val gate = WidgetPromptGate()

  /** Called by the page's bootstrap on the WebView's own thread */
  val bridge = object {
    @JavascriptInterface
    fun height(t: String, h: Double) {
      if (t == token && h > 0) main.post { onHeight(h.toFloat()) }
    }

    @JavascriptInterface
    fun fit(t: String, wide: Boolean, scaled: Boolean, expandable: Boolean) {
      if (t != token) return
      main.post { onFit(WidgetFitState(wide = wide, scaled = scaled, expandable = expandable)) }
    }

    @JavascriptInterface
    fun prompt(t: String, raw: String) {
      if (t != token) return
      main.post {
        val send = onPrompt ?: return@post
        val text = gate.accept(raw) ?: return@post
        send(text)
      }
    }
  }
}

/** The page loads from a string with no base URL, so an `#anchor` link resolves against about:blank */
private const val IN_PAGE = "about:blank#"
private const val LOAD_TRIES = 5
private const val LOAD_BACKOFF_MS = 250L
/** CSS px stay dp whatever the system font scale (the page reads the app's own type size) */
private const val TEXT_ZOOM = 100
