package cc.hotic.acpira.store

import cc.hotic.acpira.logic.FileLink
import cc.hotic.acpira.logic.FileLinks
import cc.hotic.acpira.logic.code
import cc.hotic.acpira.model.DiffLine
import cc.hotic.acpira.model.ProjectHunk
import org.junit.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** The file page's rows as FileViewer.tsx viewRows lays them out, its path helpers and the app's own file links (apps/ios FilesTests.swift) */
class FilesTest {
  @Test fun removedLinesStandBeforeTheirReplacement() {
    // Line 2 replaced by two lines, line 4 removed at the end
    val rows = fileLines("a\nB1\nB2\nc\n", listOf(ProjectHunk(2, 2, listOf("b")), ProjectHunk(5, 0, listOf("d"))))
    assertEquals(listOf(DiffLine.Kind.ctx, DiffLine.Kind.del, DiffLine.Kind.add, DiffLine.Kind.add, DiffLine.Kind.ctx, DiffLine.Kind.del), rows.map { it.kind })
    assertEquals(listOf("a", "b", "B1", "B2", "c", "d"), rows.map { it.code })
    assertEquals(listOf(1, null, 2, 3, 4, null), rows.map { it.newLine })
    assertEquals(listOf(1, 2, null, null, 3, 4), rows.map { it.oldLine })
    assertEquals(listOf(1, 5), changeStarts(rows))
  }

  @Test fun crlfAndNoHunks() {
    val rows = fileLines("x\r\ny", emptyList())
    assertEquals(listOf("x", "y"), rows.map { it.code })
    assertTrue(changeStarts(rows).isEmpty())
  }

  @Test fun knownFoldersDoNotHideExtensionlessFilesOrSiblingPrefixes() {
    val cwd = "/workspace/app.main"
    assertTrue(FileLink(cwd).isKnownDirectory(cwd))
    assertTrue(FileLink("/workspace").isKnownDirectory(cwd))
    assertTrue(FileLink("./src/").isKnownDirectory(cwd))
    assertTrue(FileLink("C:\\src").isKnownDirectory("C:\\src\\app"))
    assertTrue(!FileLink("/workspace/app").isKnownDirectory(cwd))
    assertTrue(!FileLink("./Makefile").isKnownDirectory(cwd))
  }

  @Test fun pathParts() {
    assertEquals("App.tsx", fileName("src/ui/App.tsx"))
    assertEquals("src/ui", folderOf("src/ui/App.tsx"))
    assertEquals("", folderOf("README.md"))
  }

  @Test fun markdownPreview() {
    assertTrue(isMarkdownPath("docs/A.MD") && isMarkdownPath("x.mdx") && !isMarkdownPath("md") && !isMarkdownPath("a.ts"))
    // Front matter turns into a YAML block; a rule later in the file stays
    assertEquals("```yaml\nname: x\n```\n\n# T\n---\n", markdownPreviewText("---\nname: x\n---\n# T\n---\n"))
    assertEquals("# T\n---\nname: x\n---\n", markdownPreviewText("# T\n---\nname: x\n---\n"))
    assertEquals("docs/a.md", joinPath("docs/dev", "../a.md"))
    assertEquals("/w/docs/b/c.md", joinPath("/w/docs", "./b/c.md"))
    assertNull(joinPath("", "../a.md"))
    assertNull(joinPath("docs", "/abs/a.md"))
    // HTML image wrappers and <picture> normalize for native prose while code stays untouched
    val wrapped = "<p align=\"center\">\n  <img src=\"docs/assets/logo.svg\" alt=\"Beryl\" width=\"96\">\n</p>"
    assertEquals("""<img src="docs/assets/logo.svg" alt="Beryl" width="96">""", markdownPreviewText(wrapped))
    val picture = """
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/dark.svg">
        <source media="(prefers-color-scheme: light)" srcset="docs/light.svg">
        <img src="docs/fallback.svg" alt="diagram">
      </picture>
    """.trimIndent()
    assertEquals("""<img src="docs/dark.svg" alt="diagram">""", markdownPreviewText(picture, dark = true))
    assertEquals("""<img src="docs/light.svg" alt="diagram">""", markdownPreviewText(picture, dark = false))
    val fenced = "```html\n<p align=\"center\"><img src=\"a.svg\"></p>\n```\n`<p><img src=\"b.svg\"></p>`"
    assertEquals(fenced, markdownPreviewText(fenced, dark = true))
  }

  @Test fun documentImagesResolveRasterAndSvgWithinProject() {
    assertEquals(
      MediaSource.SvgFile("s", "docs/assets/logo.svg"),
      MediaSource.documentImage("docs/assets/logo.svg", "README.zh-CN.md", "s"),
    )
    assertEquals(
      MediaSource.SvgFile("s", "logo.svg"),
      MediaSource.documentImage("../logo.svg?raw=1", "docs/guide.md", "s"),
    )
    assertEquals(
      MediaSource.HostFile("s", "media/a #.png", shown = false),
      MediaSource.documentImage("/media/a%20%23.png?raw=1", "docs/guide.md", "s"),
    )
    assertEquals(
      MediaSource.Web("https://example.com/mit.svg"),
      MediaSource.documentImage("https://example.com/mit.svg", "README.md", "s"),
    )
    for (bad in listOf("../../logo.svg", "../notes.txt", "file:///shot.svg", "//host/a.svg")) {
      assertNull(MediaSource.documentImage(bad, "docs/guide.md", "s"))
    }
    val svg = """<svg xmlns="http://www.w3.org/2000/svg"><rect/></svg>"""
    assertTrue(looksLikeSvg(svg))
    assertTrue(!looksLikeSvg("not an svg"))
    assertEquals(svg, svgTextFromBytes(svg.toByteArray()))
    assertNull(svgTextFromBytes(byteArrayOf(0, 1, 2)))
    assertEquals(
      MediaSource.InlineSvg(svg),
      MediaSource.dataUri("data:image/svg+xml;charset=utf-8,${java.net.URLEncoder.encode(svg, "UTF-8").replace("+", "%20")}"),
    )
  }

  @Test fun ownLinkRoundTrips() {
    val link = FileLink("/repo/my file#1.ts", 40)
    val url = FileLinks.url(link)
    assertTrue(url.startsWith("${FileLinks.SCHEME}:"))
    assertEquals(link, FileLinks.decode(url))
    assertEquals(link, FileLinks.parse(url))
    assertNull(FileLinks.decode("https://example.com/a.ts"))
  }

  @Test fun mixedReadRowsPairWithTheirImages() {
    val refs = listOf(cc.hotic.acpira.model.ImageRef(blob = "x1.png", mimeType = "image/png"), cc.hotic.acpira.model.ImageRef(blob = "x2.png", mimeType = "image/png"))
    val mixed = listOf("/w/marks.tsx:180", "/w/SidekickRelay.tsx", "/w/.acpira/tmp/a.png", "/w/.acpira/tmp/b.png")
    assertNull(cc.hotic.acpira.ui.rowImage(mixed[0], 0, mixed, refs))
    assertEquals(refs[0], cc.hotic.acpira.ui.rowImage(mixed[2], 2, mixed, refs))
    assertEquals(refs[1], cc.hotic.acpira.ui.rowImage(mixed[3], 3, mixed, refs))
    assertEquals(MediaSource.HostFile("s", "/w/b.png", shown = false), cc.hotic.acpira.ui.fileRowImage("/w/b.png", null, "s", canStage = true))
  }

  @Test fun directFileKindsAndMediaTime() {
    assertEquals(cc.hotic.acpira.ui.FileKind.IMAGE, cc.hotic.acpira.ui.fileKind("shot.png"))
    assertEquals(cc.hotic.acpira.ui.FileKind.IMAGE, cc.hotic.acpira.ui.fileKind("dir/photo.HEIC"))
    assertEquals(cc.hotic.acpira.ui.FileKind.VIDEO, cc.hotic.acpira.ui.fileKind("promo/demo.mp4"))
    assertEquals(cc.hotic.acpira.ui.FileKind.AUDIO, cc.hotic.acpira.ui.fileKind("clip.m4a"))
    assertEquals(cc.hotic.acpira.ui.FileKind.PDF, cc.hotic.acpira.ui.fileKind("docs/report.pdf"))
    // Source files, SVG (rendered with source toggle) and unsupported archives stay off direct inline preview
    assertNull(cc.hotic.acpira.ui.fileKind("src/index.ts"))
    assertNull(cc.hotic.acpira.ui.fileKind("src/mod.mts"))
    assertNull(cc.hotic.acpira.ui.fileKind("logo.svg"))
    assertNull(cc.hotic.acpira.ui.fileKind("index.html"))
    assertNull(cc.hotic.acpira.ui.fileKind("archive.zip"))
    assertTrue(cc.hotic.acpira.ui.opensDirectly("image.png"))
    assertTrue(!cc.hotic.acpira.ui.opensDirectly("archive.zip"))
    assertEquals("0:00", cc.hotic.acpira.ui.formatMediaTime(0L))
    assertEquals("0:00", cc.hotic.acpira.ui.formatMediaTime(-1000L))
    assertEquals("1:05", cc.hotic.acpira.ui.formatMediaTime(65_900L))
    assertEquals("1:01:01", cc.hotic.acpira.ui.formatMediaTime(3_661_000L))
  }

  @Test fun htmlPreviewAndNavigationPolicy() {
    assertTrue(isHtmlPath("index.html"))
    assertTrue(isHtmlPath("dist/REPORT.HTM"))
    assertTrue(!isHtmlPath("html"))
    assertTrue(!isHtmlPath("src/app.tsx"))

    assertEquals(cc.hotic.acpira.ui.HtmlNavDecision.ALLOW, cc.hotic.acpira.ui.decideHtmlNavigation("https://acpira-local.invalid/#sec", isMainFrame = true, hasGesture = true, allowedLocalPath = null))
    assertEquals(cc.hotic.acpira.ui.HtmlNavDecision.CANCEL, cc.hotic.acpira.ui.decideHtmlNavigation("https://acpira-local.invalid/other.html", isMainFrame = true, hasGesture = true, allowedLocalPath = null))
    assertEquals(cc.hotic.acpira.ui.HtmlNavDecision.OPEN_EXTERNAL, cc.hotic.acpira.ui.decideHtmlNavigation("https://example.com/docs", isMainFrame = true, hasGesture = true, allowedLocalPath = null))
    assertEquals(cc.hotic.acpira.ui.HtmlNavDecision.CANCEL, cc.hotic.acpira.ui.decideHtmlNavigation("https://example.com/docs", isMainFrame = true, hasGesture = false, allowedLocalPath = null))
    assertEquals(cc.hotic.acpira.ui.HtmlNavDecision.CANCEL, cc.hotic.acpira.ui.decideHtmlNavigation("acpira://pair/token", isMainFrame = true, hasGesture = true, allowedLocalPath = null))
    assertEquals(cc.hotic.acpira.ui.HtmlNavDecision.ALLOW, cc.hotic.acpira.ui.decideHtmlNavigation("https://acpira-local.invalid/index.html#p2", isMainFrame = true, hasGesture = true, allowedLocalPath = "/index.html"))
    assertEquals(cc.hotic.acpira.ui.HtmlNavDecision.CANCEL, cc.hotic.acpira.ui.decideHtmlNavigation("file:///etc/hosts", isMainFrame = true, hasGesture = true, allowedLocalPath = "/index.html"))
    assertEquals(cc.hotic.acpira.ui.HtmlNavDecision.CANCEL, cc.hotic.acpira.ui.decideHtmlNavigation("file:///etc/hosts", isMainFrame = false, hasGesture = false, allowedLocalPath = "/index.html"))
    assertEquals(cc.hotic.acpira.ui.HtmlNavDecision.ALLOW, cc.hotic.acpira.ui.decideHtmlNavigation("about:srcdoc", isMainFrame = false, hasGesture = false, allowedLocalPath = "/index.html"))
  }
}
