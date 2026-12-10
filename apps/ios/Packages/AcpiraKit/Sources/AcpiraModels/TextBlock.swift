/// Only a validated textAppend carries its predecessor's identity. A replacement, even at the
/// same byte length, starts a new chain. Tokens hold no text or references to earlier generations.
package final class MarkdownVersion: Sendable {}

private struct AppendTracked: Codable, Hashable, Sendable {
  var text: String {
    didSet { version = nil; parent = nil }
  }
  var version: MarkdownVersion?
  var parent: MarkdownVersion?

  mutating func append(_ suffix: String) {
    let previous = version
    text.append(contentsOf: suffix)
    parent = previous
    version = MarkdownVersion()
  }

  init(text: String) { self.text = text }
  init(from decoder: Decoder) throws { text = try String(from: decoder) }
  func encode(to encoder: Encoder) throws { try text.encode(to: encoder) }
  static func == (lhs: Self, rhs: Self) -> Bool { lhs.text == rhs.text }
  func hash(into hasher: inout Hasher) { hasher.combine(text) }
}

public struct TextBlock: Codable, Hashable, Sendable {
  public enum Phase: String, TolerantEnum {
    case commentary, final
    public static var unknownCase: Self { .commentary }
  }
  public var id: String?
  public var phase: Phase?
  private var tracked = AppendTracked(text: "")
  public var markdown: String {
    get { tracked.text }
    set { tracked.text = newValue }
  }
  public var streaming: Bool?
  public var images: [ImageRef]?
  public var endedAt: Double?
  public var resumedAt: Double?

  private enum CodingKeys: String, CodingKey {
    case id, phase, streaming, images, endedAt, resumedAt
    case tracked = "markdown"
  }

  package var markdownVersion: MarkdownVersion? { tracked.version }
  package var appendParent: MarkdownVersion? { tracked.parent }
  package mutating func appendMarkdown(_ suffix: String) { tracked.append(suffix) }
}
