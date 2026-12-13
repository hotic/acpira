import Foundation

// The running turn outside the app: a Live Activity on the lock screen and in the Dynamic Island. The app starts one
// for the turn it follows and updates it while its wire is up (AcpiraUI `LiveCenter`); once iOS suspends the app, the
// computer's gateway goes on updating it through APNs and ends it with the turn (acpira-gateway `push.rs`).

/// What the activity shows. The gateway's updates arrive as this very value (an APNs `content-state`, acpira-shared
/// `devices::LiveState`), so the property names are a wire format: a rename leaves the activity of an app in use
/// undecodable. From the computer the words are in its language, from the app in the phone's
public struct LiveState: Codable, Hashable, Sendable {
  /// The session's title
  public var title: String
  /// Why the turn waits on the user ("Awaiting approval"), in place of the second line; nil while it runs
  public var status: String?
  /// The third line: the to-do under way, or the waiting card's request
  public var line: String?
  /// The to-do list's count ("To-do 3/7"), at the end of that line
  public var count: String?
  /// Completed to-dos, when the turn carries a to-do list
  public var done: Int?
  /// Total to-dos, when the turn carries a to-do list
  public var total: Int?
  /// When the turn started, in ms since the epoch (a plain number: ActivityKit decodes a `Date` from the reference date)
  public var since: Double?

  public init(title: String, status: String? = nil, line: String? = nil, count: String? = nil,
              done: Int? = nil, total: Int? = nil, since: Double? = nil) {
    self.title = title; self.status = status; self.line = line; self.count = count
    self.done = done; self.total = total; self.since = since
  }

  /// Waiting on user approval or input
  public var isWaiting: Bool { status != nil }

  /// To-do progress `(done, total)`: reads structured fields first, falling back to a `d/t` pair inside `count`
  /// so older gateways still render progress on the card and in the island
  public var progress: (done: Int, total: Int)? {
    if let done, let total, total > 0 {
      return (min(max(done, 0), total), total)
    }
    guard let count else { return nil }
    return Self.parseCount(count)
  }

  /// Extracts a `done/total` integer pair from a localized count string such as `"To-do 3/7"` or `"待办 3/7"`
  private static func parseCount(_ text: String) -> (done: Int, total: Int)? {
    guard let slash = text.firstIndex(of: "/") else { return nil }
    let leftDigits = text[..<slash].reversed().prefix { $0.isASCII && $0.isNumber }.reversed()
    let rightDigits = text[text.index(after: slash)...].prefix { $0.isASCII && $0.isNumber }
    guard let done = Int(String(leftDigits)), let total = Int(String(rightDigits)), total > 0 else { return nil }
    return (min(max(done, 0), total), total)
  }
}

/// The link a tapped activity opens the app with: `acpira://live/<computer>/<session>`. A development engine has no
/// computer and writes `-`
public enum LiveLink {
  public static func url(session: String, computer: String?) -> URL? {
    var parts = URLComponents()
    parts.scheme = "acpira"
    parts.host = "live"
    parts.path = "/\(computer ?? "-")/\(session)"
    return parts.url
  }

  public static func parse(_ url: URL) -> (session: String, computer: String?)? {
    guard url.scheme == "acpira", url.host() == "live" else { return nil }
    let parts = url.pathComponents.filter { $0 != "/" }
    guard parts.count == 2 else { return nil }
    return (parts[1], parts[0] == "-" ? nil : parts[0])
  }
}
