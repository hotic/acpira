package cc.hotic.acpira.ui.prose

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.BitmapFactory
import android.util.Base64
import android.view.View
import android.webkit.JavascriptInterface
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import cc.hotic.acpira.design.MermaidWebMetrics
import cc.hotic.acpira.store.DecodedImage
import cc.hotic.acpira.store.MediaLoader
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject

// Rasterizes SVG markup into a plain `DecodedImage` through one shared, unparented WebView (mirroring iOS
// `Web/SvgRenderer.swift` and Android `MermaidWeb.kt`) so Markdown document previews and remote SVG badges render in
// native `ImageSlot` / Lightbox without mounting a live WebView per image. Drawing via `<img src="data:image/svg+xml;…">`
// keeps SVG scripts and external fetches inert by browser specification.

object SvgRenderer {
  private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
  private val lock = Mutex()
  private var web: WebView? = null
  private var loaded: CompletableDeferred<Unit>? = null
  private val pending = ConcurrentHashMap<String, CompletableDeferred<String>>()
  private var serial = 0

  private const val PAGE = """<!doctype html><html><head><meta charset="utf-8"></head><body><script>
async function acpiraRasterizeSvg(svg, maxPixel) {
  const doc = new DOMParser().parseFromString(svg, 'image/svg+xml');
  const root = doc.documentElement;
  if (!root || root.localName.toLowerCase() !== 'svg' || doc.querySelector('parsererror')) {
    throw new Error('invalid svg');
  }
  const box = root.viewBox && root.viewBox.baseVal;
  const rawW = root.getAttribute('width') || '';
  const rawH = root.getAttribute('height') || '';
  let w = (/%/.test(rawW) ? 0 : parseFloat(rawW)) || (box && box.width) || 300;
  let h = (/%/.test(rawH) ? 0 : parseFloat(rawH)) || (box && box.height) || 150;
  if (!(w > 0) || !(h > 0)) { w = 300; h = 150; }
  root.setAttribute('width', w);
  root.setAttribute('height', h);
  const img = new Image();
  const serialized = new XMLSerializer().serializeToString(root);
  await new Promise((ok, fail) => {
    img.onload = ok;
    img.onerror = () => fail(new Error('svg image'));
    img.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(serialized);
  });
  const scale = Math.min(3, maxPixel / Math.max(w, h));
  const cw = Math.max(1, Math.ceil(w * scale));
  const ch = Math.max(1, Math.ceil(h * scale));
  const canvas = document.createElement('canvas');
  canvas.width = cw;
  canvas.height = ch;
  const ctx = canvas.getContext('2d');
  ctx.drawImage(img, 0, 0, cw, ch);
  return canvas.toDataURL('image/png').slice(22);
}
function acpiraRunSvg(id, svg, maxPixel) {
  acpiraRasterizeSvg(svg, maxPixel).then(
    (png) => AcpiraSvg.done(id, png),
    (e) => AcpiraSvg.fail(id, String((e && e.message) || e)));
}
</script></body></html>"""

  suspend fun rasterize(context: Context, svg: String, maxPixel: Int = MediaLoader.MAX_PIXEL): DecodedImage? {
    val job = scope.async {
      lock.withLock {
        runCatching { render(context.applicationContext, svg, maxPixel) }.getOrNull()
      }
    }
    return job.await()
  }

  private suspend fun render(context: Context, svg: String, maxPixel: Int): DecodedImage {
    serial += 1
    val id = "acpira-svg-$serial"
    val done = CompletableDeferred<String>()
    pending[id] = done
    val png = try {
      withTimeoutOrNull(MermaidWebMetrics.renderTimeoutMs) {
        ready(context).evaluateJavascript(
          "acpiraRunSvg(${JSONObject.quote(id)}, ${JSONObject.quote(svg)}, $maxPixel)", null,
        )
        done.await()
      } ?: error("svg: render timed out")
    } finally {
      pending.remove(id)
    }
    return withContext(Dispatchers.Default) {
      val bytes = Base64.decode(png, Base64.DEFAULT)
      val bitmap = BitmapFactory.decodeByteArray(bytes, 0, bytes.size) ?: error("svg: undecodable picture")
      DecodedImage(bitmap)
    }
  }

  private class Bridge {
    @JavascriptInterface
    fun done(id: String, png: String) {
      pending.remove(id)?.complete(png)
    }

    @JavascriptInterface
    fun fail(id: String, message: String) {
      pending.remove(id)?.completeExceptionally(IllegalStateException(message))
    }
  }

  @SuppressLint("SetJavaScriptEnabled")
  private suspend fun ready(context: Context): WebView {
    val existing = web
    val wait = loaded
    if (existing != null && wait != null) {
      wait.await()
      return existing
    }
    val signal = CompletableDeferred<Unit>()
    val view = WebView(context).apply {
      settings.javaScriptEnabled = true
      settings.blockNetworkLoads = true
      settings.allowFileAccess = false
      settings.allowContentAccess = false
      addJavascriptInterface(Bridge(), "AcpiraSvg")
      webViewClient = object : WebViewClient() {
        override fun onPageFinished(view: WebView, url: String?) {
          signal.complete(Unit)
        }

        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest) = true
      }
      val w = View.MeasureSpec.makeMeasureSpec(MermaidWebMetrics.viewportWidth, View.MeasureSpec.EXACTLY)
      val h = View.MeasureSpec.makeMeasureSpec(MermaidWebMetrics.viewportHeight, View.MeasureSpec.EXACTLY)
      measure(w, h)
      layout(0, 0, MermaidWebMetrics.viewportWidth, MermaidWebMetrics.viewportHeight)
    }
    web = view
    loaded = signal
    view.loadDataWithBaseURL(null, PAGE, "text/html", "utf-8", null)
    signal.await()
    return view
  }
}
