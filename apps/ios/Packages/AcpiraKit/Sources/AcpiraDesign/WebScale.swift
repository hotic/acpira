import SwiftUI

// The transcript (and the rows it shares with the dock) is the webview's port, matched against the LAB reference
// (`lab/ios-reference.preview.tsx`) at the reading size the app runs at: ui 17 / code 15, over the reference page's
// 16 / 13. Code takes two points so a path or command beside a label keeps the desktop's 13 / 12 balance; at 14 it read
// a size smaller than the prose next to it, and 16 truncates a short command on a 402 pt screen. Type steps follow
// tokens.css's formulas at that size; every other measure is
// the airy density's own, which tokens.css does not scale with the font. The chrome around the transcript (list,
// settings, composer, sheets) is phone-only design and keeps its own steps in `TypeScale` / `Metrics`.

/// The webview's type steps (`--text-*`, `--text-mono`) at the app's ui / code size
public enum WebType {
  private static let baseUi: CGFloat = Tokens.baseUiFont + 1
  private static let baseCode: CGFloat = Tokens.baseCodeFont + 2
  private static func step(_ size: CGFloat, _ lineHeight: CGFloat, mono: Bool = false) -> TextStyle {
    TextStyle(size: Tokens.scaled(size), lineHeight: Tokens.scaled(lineHeight), mono: mono)
  }
  /// --ui-font-size / --code-font-size
  public static var ui: CGFloat { Tokens.scaled(baseUi) }
  public static var code: CGFloat { Tokens.scaled(baseCode) }
  /// --text-1 (airy: ui / ui + 9): prose, the user card
  public static var text1: TextStyle { step(baseUi, baseUi + 9) }
  /// --text-2 (ui / ui + 5): rows
  public static var text2: TextStyle { step(baseUi, baseUi + 5) }
  /// --text-3 (ui − 1 / ui + 3): captions, trailing meta
  public static var text3: TextStyle { step(baseUi - 1, baseUi + 3) }
  /// --text-4 (ui − 2 / ui + 2)
  public static var text4: TextStyle { step(baseUi - 2, baseUi + 2) }
  /// --text-mono (code / code + 6)
  public static var mono: TextStyle { step(baseCode, baseCode + 6, mono: true) }
  /// Code output lines: --text-mono at --code-output-line-height
  public static var codeOutput: TextStyle { step(baseCode, WebMetrics.codeOutputLine, mono: true) }
}

/// The webview's measures under density airy (`[data-density="airy"]` over the base tokens), font-independent
public enum WebMetrics {
  public static let row: CGFloat = 32
  public static let rowDense: CGFloat = 28
  /// Minimum proposal for a prose column's text (8em); shorter labels use their measured width.
  public static var tableReadingMin: CGFloat { WebType.text2.size * 8 }
  public static let chatRow: CGFloat = 30
  public static let processRow: CGFloat = 24
  public static let lead: CGFloat = 20
  public static let icon: CGFloat = 14
  public static let iconCtl: CGFloat = 16
  /// Tailwind size-3: the fold chevron, the run's ✓ / ✗
  public static let chevron: CGFloat = 12
  public static let ctl: CGFloat = 32
  public static let ctlSm: CGFloat = 26
  public static let msgGap: CGFloat = 24
  /// The transcript's row gap (chat.css `--row-gap`): a row's lead takes only the icon's width, so its label follows the
  /// gap plus 4, the slot's air no longer stacked on the gap
  public static var rowGap: CGFloat { Metrics.gap + 4 }
  /// The label column (chat.css `--indent`): the icon and the row gap after it. Bodies under a row start here
  public static var indent: CGFloat { icon + rowGap }
  /// --code-output-max / --code-output-line-height / mobile MCP input header cap (~4 lines)
  public static let codeOutputMax: CGFloat = 350
  public static let mcpInputMax: CGFloat = 96
  public static let codeOutputLine: CGFloat = 22
  /// --subagent-mark: the subagent row's state mark fills its lead slot, so the dotted bars read
  public static let subagentMark: CGFloat = 20
  /// --subagent-check-scale: the settled ✓ shrinks back to --icon inside that slot
  public static let subagentCheckScale: CGFloat = 0.7
  /// --subagent-badge / --subagent-badge-inset: a summoned child's CLI mark on the state mark's corner
  public static let subagentBadge: CGFloat = 11
  public static let subagentBadgeInset: CGFloat = -3
  /// ChipTag small (h-3.5): the effort badge beside a summoned child's model
  public static let chipTagSmall: CGFloat = 14
}
