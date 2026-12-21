import AcpiraDesign
import Foundation

// The document an HTML widget (Acpira's `show_widget`) runs as on the phone: widgetDoc.ts's head, for a WKWebView of its
// own instead of a srcdoc frame. The frame there inherits the page's CSP and so needs nonces and a handler rebinding
// bootstrap; a web view has no page above it, so ours allows inline scripts outright and still leaves the widget no
// network (fetch, images, fonts from anywhere but data:). Tailwind's browser build and the bootstrap arrive as user
// scripts (WidgetView), which no page CSP blocks; a theme switch reaches the page as a script too (`theme`), so the
// widget keeps its state as the desktop's does. Pure string work, tested on macOS.

enum WidgetDoc {
  /// widgetDoc.ts WIDGET_VARS: the variable names models already write (shadcn-style), over the phone's tokens
  static func vars(dark: Bool) -> [(String, String)] {
    func css(_ s: Swatch) -> String {
      let c = dark ? s.dark : s.light
      return "rgba(\(Int((c.r * 255).rounded())), \(Int((c.g * 255).rounded())), \(Int((c.b * 255).rounded())), \(c.a))"
    }
    let colors: [(String, Swatch)] = [
      ("background", Swatches.bg0), ("foreground", Swatches.fg1), ("card", Swatches.bg1), ("card-foreground", Swatches.fg1),
      ("popover", Swatches.bg1), ("popover-foreground", Swatches.fg1), ("muted", Swatches.chip), ("muted-foreground", Swatches.fg2),
      ("secondary", Swatches.chip), ("secondary-foreground", Swatches.fg1), ("accent", Swatches.chipHover),
      ("accent-foreground", Swatches.fg1), ("primary", Swatches.btn1Bg), ("primary-foreground", Swatches.btn1Fg),
      ("border", Swatches.line), ("input", Swatches.lineStrong), ("ring", Swatches.focus), ("success", Swatches.ok),
      ("warning", Swatches.warn), ("danger", Swatches.danger), ("destructive", Swatches.danger),
    ]
    return colors.map { ($0.0, css($0.1)) } + [
      ("font-sans", "-apple-system, system-ui, sans-serif"), ("font-mono", "ui-monospace, Menlo, monospace"),
      ("font-size", "\(Int(TypeScale.body.size))px"), ("radius", "\(Int(Metrics.rMd))px"),
    ]
  }

  /// widgetDoc.ts TAILWIND_THEME: colour utilities for each colour name, `dark:` following the app's theme
  static var tailwindTheme: String {
    let names = vars(dark: false).map(\.0).filter { !$0.hasPrefix("font-") && $0 != "radius" }
    return "@custom-variant dark (&:where(.dark, .dark *));\n@theme inline {\n"
      + names.map { "  --color-\($0): var(--\($0));" }.joined(separator: "\n") + "\n}"
  }

  /// widgetDoc.ts WIDGET_PROMPT_MAX: the longest text `acpira.sendPrompt` accepts; longer throws in JS and drops here
  static let promptMax = 20_000
  /// AgentWidget.tsx PROMPT_GAP_MS: a double tap or a handler bound twice sends once
  static let promptGap = Duration.seconds(1)

  /// Runs first: exposes `window.acpira.sendPrompt(text)` (gated on user activation and a per-view token no page script
  /// can read), fits desktop-wide or crushed grids to narrow phone widths, reports the content height to the app, and
  /// keeps links from navigating
  static func bootstrap(token: String = "") -> String {
    let secret = jsonString(token)
    return """
    (function () {
      var TOKEN = \(secret), post = window.webkit.messageHandlers.acpiraWidget.postMessage.bind(window.webkit.messageHandlers.acpiraWidget);
      window.acpira = Object.freeze({
        sendPrompt: function (text) {
          if (typeof text !== 'string' || !text.trim()) throw new TypeError('acpira.sendPrompt: text must be a non-empty string');
          if (text.length > \(promptMax)) throw new RangeError('acpira.sendPrompt: text is longer than \(promptMax) characters');
          if (navigator.userActivation && !navigator.userActivation.isActive) throw new Error('acpira.sendPrompt: call it from a click or key handler');
          post({ token: TOKEN, prompt: text });
        },
      });
      var MIN_SCALE = 0.48;
      var fitPref = true, fitW = 0, lastH = 0, lastVw = 0, lastWide = null, lastScaled = null, lastExpand = null;
      var raf = 0, pendingReprobe = false;
      function clearColor(c) {
        return !c || c === 'transparent' || /^rgba\\([^,]+,[^,]+,[^,]+,\\s*0(?:\\.0+)?\\s*\\)$/.test(c) || /\\/\\s*0(?:\\.0+)?%?\\s*\\)$/.test(c);
      }
      function trimBody() {
        var b = document.body;
        if (!b || typeof getComputedStyle !== 'function') return;
        var cs = getComputedStyle(b);
        if (!clearColor(cs.backgroundColor) || cs.backgroundImage !== 'none' || cs.boxShadow !== 'none') return;
        if (parseFloat(cs.borderTopWidth) > 0 || parseFloat(cs.borderRightWidth) > 0 || parseFloat(cs.borderBottomWidth) > 0 || parseFloat(cs.borderLeftWidth) > 0) return;
        var sides = ['Top', 'Right', 'Bottom', 'Left'];
        for (var i = 0; i < sides.length; i++) {
          var s = sides[i], k = s.toLowerCase();
          if (parseFloat(cs['padding' + s]) > 4) b.style.setProperty('padding-' + k, '0px', 'important');
          if (parseFloat(cs['margin' + s]) > 4) b.style.setProperty('margin-' + k, '0px', 'important');
        }
      }
      function clearFit() {
        var b = document.body, de = document.documentElement;
        if (b && b.querySelectorAll) {
          b.querySelectorAll('[data-acpira-inset]').forEach(function (row) { row.removeAttribute('data-acpira-inset'); });
        }
        if (b && b.style) {
          b.style.removeProperty('width');
          b.style.removeProperty('height');
          b.style.removeProperty('min-height');
          b.style.removeProperty('transform');
          b.style.removeProperty('transform-origin');
        }
        if (de && de.style) {
          de.style.removeProperty('height');
          de.style.removeProperty('overflow-x');
        }
        fitW = 0;
      }
      function applyFit(targetW, vw) {
        var b = document.body, de = document.documentElement;
        if (!b || !b.style || !de || !de.style) return;
        var s = vw / targetW;
        b.style.setProperty('width', targetW + 'px', 'important');
        b.style.setProperty('height', 'auto', 'important');
        b.style.setProperty('min-height', '0', 'important');
        b.style.setProperty('transform-origin', '0 0', 'important');
        b.style.setProperty('transform', 'scale(' + s + ')', 'important');
        de.style.setProperty('overflow-x', 'hidden', 'important');
        fitW = targetW;
      }
      // Some widgets draw a table as one grid per row. Only inset full-width rows whose last text touches the edge.
      function collectRow(rows, el, cs, vw) {
        if (el.tagName !== 'TR' && (cs.display !== 'grid' || cs.boxSizing !== 'border-box')) return;
        var first = el.firstElementChild, last = el.lastElementChild;
        if (last.childElementCount || !last.textContent.trim() || el.querySelector('canvas, svg, video, audio, input')) return;
        var box = el.getBoundingClientRect();
        if (Math.abs(box.left) > 2 || Math.abs(box.right - vw) > 2 || cs.direction !== 'ltr') return;
        if (parseFloat(cs.paddingLeft) + parseFloat(getComputedStyle(first).paddingLeft) > 8) return;
        if (first.getBoundingClientRect().bottom <= last.getBoundingClientRect().top) return;
        var text = document.createRange();
        text.selectNodeContents(last);
        if (Math.abs(text.getBoundingClientRect().right - vw) < 4) rows.push({ el: el, height: box.height, text: text });
      }
      function inspectWidth(vw) {
        var b = document.body, de = document.documentElement;
        if (!b || !de || vw <= 0 || typeof getComputedStyle !== 'function') return { need: 0, scroll: false };
        var need = 0, scroll = false, rows = [];
        var sw = Math.max(de.scrollWidth || 0, b.scrollWidth || 0);
        if (sw > vw + 8) need = sw;
        var all = b.getElementsByTagName('*');
        var limit = Math.min(all.length, 2000);
        for (var i = 0; i < limit; i++) {
          var el = all[i];
          var cs = getComputedStyle(el);
          if (!scroll && el.clientWidth > 0 && el.scrollWidth > el.clientWidth + 24 && (cs.overflowX === 'auto' || cs.overflowX === 'scroll')) {
            scroll = true;
          }
          if (el.children.length < 2) continue;
          if (vw < 640 && el.children.length >= 3) collectRow(rows, el, cs, vw);
          if (cs.display !== 'grid' && cs.display !== 'inline-grid') continue;
          var gap = parseFloat(cs.columnGap) || 0;
          var kids = el.children, kLimit = Math.min(kids.length, 400);
          var rowW = 0, rowTop = null, prevRight = -1e9, hit = false, maxRowW = 0;
          for (var j = 0; j < kLimit; j++) {
            var r = kids[j].getBoundingClientRect();
            if (r.width <= 0 || r.height <= 0) continue;
            if (rowTop === null || Math.abs(r.top - rowTop) >= 6) {
              if (hit && rowW > maxRowW) maxRowW = rowW;
              rowTop = r.top; rowW = r.width; prevRight = r.right; hit = false;
            } else {
              if (prevRight > r.left + 2) hit = true;
              rowW += gap + r.width;
              if (r.right > prevRight) prevRight = r.right;
            }
          }
          if (hit && rowW > maxRowW) maxRowW = rowW;
          if (maxRowW > 0) {
            var gr = el.getBoundingClientRect();
            var pad = gr.right > vw ? Math.max(0, gr.left) * 2 : Math.max(0, gr.left) + Math.max(0, vw - gr.right);
            var est = Math.ceil(maxRowW + pad + 4);
            if (est > need) need = est;
          }
        }
        // Batch the writes, then keep the original layout if the inset would wrap or clip a row.
        if (!need && rows.length) {
          rows.forEach(function (r) { r.el.setAttribute('data-acpira-inset', ''); });
          var cramped = rows.some(function (r) {
            return r.el.getBoundingClientRect().height > r.height + 1 || r.text.getBoundingClientRect().right > vw - 7 ||
              r.el.scrollWidth > r.el.clientWidth + 1 ||
              Array.prototype.some.call(r.el.children, function (cell) { return cell.scrollWidth > cell.clientWidth + 1; });
          });
          if (cramped) rows.forEach(function (r) { r.el.removeAttribute('data-acpira-inset'); });
        }
        return { need: need > vw + 8 ? need : 0, scroll: scroll };
      }
      function reportHeight() {
        var de = document.documentElement, b = document.body;
        if (!de) return;
        var h;
        if (fitW > 0 && b) {
          h = Math.ceil(b.getBoundingClientRect().height);
          if (de.style && h > 0) de.style.setProperty('height', h + 'px', 'important');
        } else {
          h = Math.ceil(de.getBoundingClientRect().height);
        }
        if (h > 0 && h !== lastH) { lastH = h; post({ token: TOKEN, height: h }); }
      }
      function hasStyle(node) {
        if (!node || node.nodeType !== 1) return false;
        if (node.nodeName === 'STYLE' || node.nodeName === 'LINK') return true;
        return !!(node.querySelector && node.querySelector('style, link[rel="stylesheet"]'));
      }
      function measure(reprobe) {
        var de = document.documentElement, b = document.body;
        if (!de || !b) { reportHeight(); return; }
        var vw = de.clientWidth || 0;
        if (vw <= 0) return;
        lastVw = vw;
        if (!reprobe) {
          var sw = Math.max(de.scrollWidth || 0, b.scrollWidth || 0);
          if (fitW > 0) {
            if ((b.scrollWidth || 0) > fitW + 8 && fitW < Math.round(vw / MIN_SCALE)) reprobe = true;
          } else if (fitPref && sw > vw + 8) {
            reprobe = true;
          }
        }
        if (reprobe) {
          clearFit();
          trimBody();
          var info = inspectWidth(vw);
          var isWide = info.need > 0;
          if (isWide && fitPref) {
            var maxW = Math.round(vw / MIN_SCALE);
            var targetW = Math.min(info.need, Math.max(vw + 1, maxW));
            applyFit(targetW, vw);
          }
          var isScaled = fitW > 0;
          var isExpand = isWide || info.scroll;
          if (isWide !== lastWide || isScaled !== lastScaled || isExpand !== lastExpand) {
            lastWide = isWide; lastScaled = isScaled; lastExpand = isExpand;
            post({ token: TOKEN, wide: isWide, scaled: isScaled, expandable: isExpand });
          }
        }
        reportHeight();
      }
      function schedule(reprobe) {
        pendingReprobe = pendingReprobe || !!reprobe;
        if (typeof requestAnimationFrame !== 'function') {
          var r = pendingReprobe; pendingReprobe = false; measure(r); return;
        }
        if (raf) return;
        raf = requestAnimationFrame(function () {
          raf = 0;
          var r = pendingReprobe; pendingReprobe = false;
          measure(r);
        });
      }
      Object.defineProperty(window, '__acpiraSetFit', {
        value: function (on) { fitPref = !!on; schedule(true); },
        configurable: false, enumerable: false, writable: false,
      });
      addEventListener('click', function (e) {
        var a = e.target && e.target.closest && e.target.closest('a[href]');
        if (a && !/^#/.test(a.getAttribute('href') || '')) e.preventDefault();
      }, true);
      document.addEventListener('DOMContentLoaded', function () {
        if (typeof ResizeObserver === 'function') {
          var ro = new ResizeObserver(function () {
            var vw = (document.documentElement && document.documentElement.clientWidth) || 0;
            schedule(vw > 0 && vw !== lastVw);
          });
          ro.observe(document.documentElement);
          if (document.body) ro.observe(document.body);
        }
        if (typeof MutationObserver === 'function') {
          new MutationObserver(function (records) {
            var restyled = false, changed = false;
            for (var i = 0; i < records.length; i++) {
              var r = records[i];
              if (r.target && r.target.nodeName === 'STYLE') { restyled = true; break; }
              for (var j = 0; j < r.addedNodes.length; j++) {
                var a = r.addedNodes[j];
                if (a.nodeType === 1) { changed = true; if (hasStyle(a)) { restyled = true; break; } }
              }
              if (restyled) break;
              for (var k = 0; k < r.removedNodes.length; k++) {
                var d = r.removedNodes[k];
                if (d.nodeType === 1) { changed = true; if (hasStyle(d)) { restyled = true; break; } }
              }
              if (restyled) break;
            }
            if (restyled || changed) schedule(restyled);
          }).observe(document, { childList: true, subtree: true });
        }
        schedule(true);
      });
      addEventListener('load', function () { schedule(true); });
    })();
    """
  }

  /// Toggles desktop-width fit scaling inside the widget without reloading it
  static func fit(enabled: Bool) -> String {
    "window.__acpiraSetFit && window.__acpiraSetFit(\(enabled ? "true" : "false"));"
  }

  private static func jsonString(_ value: String) -> String {
    (try? JSONSerialization.data(withJSONObject: [value])).flatMap {
      let array = String(decoding: $0, as: UTF8.self)
      return array.count >= 2 ? String(array.dropFirst().dropLast()) : nil
    } ?? "\"\""
  }

  /// Swaps the page's theme in place: the `dark` class Tailwind's variant reads, the colour scheme and every variable
  static func theme(dark: Bool) -> String {
    let pairs = vars(dark: dark).map { [$0.0, $0.1] }
    let json = (try? JSONSerialization.data(withJSONObject: pairs)).map { String(decoding: $0, as: UTF8.self) } ?? "[]"
    return """
    (function () {
      var r = document.documentElement;
      r.classList.toggle('dark', \(dark));
      r.style.colorScheme = '\(dark ? "dark" : "light")';
      \(json).forEach(function (p) { r.style.setProperty('--' + p[0], p[1]); });
    })();
    """
  }

  private static let cspMeta = /<meta\b[^>]*\bhttp-equiv\s*=\s*["']?\s*content-security-policy\b[^>]*>/.ignoresCase()
  private static let baseTag = /<base\b[^>]*>/.ignoresCase()

  /// The widget's page behind our head; the widget's own CSP (it could only narrow ours) and `<base>` are dropped
  static func build(_ source: String, dark: Bool) -> String {
    let body = source.replacing(cspMeta, with: "").replacing(baseTag, with: "")
    let csp = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:"
    let rootVars = vars(dark: dark).map { "--\($0.0): \($0.1);" }.joined(separator: " ")
    let base = """
    :root { \(rootVars) color-scheme: \(dark ? "dark" : "light"); }
    html, body { margin: 0; background: transparent; -webkit-tap-highlight-color: transparent; }
    body { color: var(--foreground); font-family: var(--font-sans); font-size: var(--font-size); line-height: 1.5; overflow-wrap: break-word; -webkit-text-size-adjust: 100%; }
    :where(button, [role="button"], label, summary, a) { touch-action: manipulation; }
    :where(button, [role="button"], summary):not(:disabled):active { opacity: 0.85; }
    [data-acpira-inset]:not(tr) { padding-inline: 8px !important; }
    tr[data-acpira-inset] > :first-child { padding-inline-start: 8px !important; }
    tr[data-acpira-inset] > :last-child { padding-inline-end: 8px !important; }
    """
    return """
    <!doctype html><html class="\(dark ? "dark" : "")"><head>
    <meta charset="utf-8">
    <meta http-equiv="Content-Security-Policy" content="\(csp)">
    <meta name="viewport" content="width=device-width, initial-scale=1">
    <style>\(base)</style>
    <style type="text/tailwindcss">\(tailwindTheme)</style>
    </head>
    \(body)
    """
  }
}
