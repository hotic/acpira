import Foundation

// The phone's side of paired remote access: the computers it paired with, finding one on this network, pairing with a
// link or a code, and a wire to a paired computer's engine. The pairing screens talk to `PairingService` only; the
// iroh-backed implementation (the acpira-mobile XCFramework) and the preview fake both conform.

/// A computer this phone paired with, kept by the service across launches
public struct PairedComputer: Codable, Hashable, Identifiable, Sendable {
  /// The computer's EndpointId: its identity, pinned at pairing
  public var id: String
  /// What the computer calls itself; it may rename itself, and the service updates this on the next connection
  public var name: String
  /// The computer's `hw.model` when it advertised one (picks the icon)
  public var model: String?
  /// Where the computer was last reachable, handed to iroh on every connect
  public var relay: String?
  /// The computer's own relays that ask for a token: given by the computer, never typed here
  public var relayTokens: [PairedRelay]?
  public var addrs: [String]
  public var pairedAt: Date
  /// The remote Acpira version last reported by the computer's gateway
  public var version: String?

  public init(id: String, name: String, model: String? = nil, relay: String? = nil, relayTokens: [PairedRelay]? = nil, addrs: [String] = [], pairedAt: Date = .now,
              version: String? = nil) {
    self.id = id
    self.name = name
    self.model = model
    self.relay = relay
    self.relayTokens = relayTokens
    self.addrs = addrs
    self.pairedAt = pairedAt
    self.version = version
  }
}

/// An own relay of a paired computer and the token it asks for
public struct PairedRelay: Codable, Hashable, Sendable {
  public var url: String
  public var token: String

  public init(url: String, token: String) {
    self.url = url
    self.token = token
  }
}

/// A computer with its pairing window open on this network. The gateway advertises Bonjour `_acpira-pair._udp` only
/// while a window is open: instance name = the computer's name, TXT `v=1`, `id=<EndpointId>`, `a=<ip:port,...>` (its
/// LAN addresses), `m=<hw.model>` (optional)
public struct NearbyComputer: Hashable, Identifiable, Sendable {
  public var id: String
  public var name: String
  public var model: String?
  public var addrs: [String]

  public init(id: String, name: String, model: String? = nil, addrs: [String] = []) {
    self.id = id
    self.name = name
    self.model = model
    self.addrs = addrs
  }
}

/// How a connection travels right now (Rust `acpira_shared::devices::PathKind`)
public enum PathKind: String, Codable, Hashable, Sendable {
  case lan, tailscale, direct, relay
}

/// Why pairing did not happen
public enum PairingError: Error, Equatable, Sendable {
  /// The computer refused: no window open, the code expired, it was used already, the code is wrong
  case closed, expired, used, wrong
  /// Not an `acpira://pair/…` link this version reads
  case invalidLink
  /// The computer did not answer in time
  case unreachable
  /// The computer did not answer and no relay could carry the pairing: the computer's link named none, or this device
  /// could not reach its own. Only the same network joins them then
  case noRelay
  /// The computer answered but could not prove it knows the code: not the computer it claims to be
  case impostor
  case other(String)
}

/// Why a connection to a paired computer ended or never started
public enum ConnectionError: Error, Equatable, Sendable {
  /// Nothing answered: asleep, off, or remote access turned off
  case offline
  /// The computer removed this phone
  case revoked
  /// The two sides speak different protocol versions; the message says which side to update
  case incompatible(String)
  /// This app went to the background and closed the wire itself; coming back dials again, so nothing failed
  case suspended
  case other(String)
}

/// Where the last dial to a paired computer stopped: the failure page's sentence, and the report its owner can copy and
/// send. It sits beside `ConnectionError`, which alone decides what is dialed again
public struct ConnectionDiagnosis: Equatable, Sendable {
  public enum Stop: String, Sendable {
    /// This device has no network at all
    case network
    /// The computer did not answer and this device reached no relay: only a shared network joins the two
    case relay
    /// The computer did not answer the dial: asleep, off, Acpira not running, or remote access off
    case unanswered
    /// The computer answered, then its Acpira closed the link or greeted nobody (starting, stopping, restarting)
    case notReady
    /// The two speak different protocol versions: the computer's Acpira is the older one, this app is, or it is not
    /// known which
    case computerOlder, appOlder, incompatible
  }

  public var stop: Stop
  /// What the connection said, in its own words (English)
  public var detail: String
  /// Whether this device's relay was connected when the dial failed; nil when nothing was dialed or relays are off
  public var relayConnected: Bool?
  /// How long the dial ran
  public var tookMs: Int?
  /// The computer's Acpira and protocol versions, when its gateway greeted
  public var computerVersion: String?
  public var computerProtocol: Int?
  public var at: Date

  public init(stop: Stop, detail: String, relayConnected: Bool? = nil, tookMs: Int? = nil, computerVersion: String? = nil,
              computerProtocol: Int? = nil, at: Date = .now) {
    self.stop = stop
    self.detail = detail
    self.relayConnected = relayConnected
    self.tookMs = tookMs
    self.computerVersion = computerVersion
    self.computerProtocol = computerProtocol
    self.at = at
  }
}

/// A wire to a paired computer's engine: envelopes like any other transport, plus the path it travels on
public protocol PairedConnection: EngineTransport {
  /// The current path first, then every change, until the connection ends
  func paths() -> AsyncStream<PathKind>
  /// Why the connection ended, once it has (the envelope client only keeps a message); nil while open or when closed
  /// from this side
  func endReason() -> ConnectionError?
  /// Where this phone's notifications go, or nil to stop them; the computer keeps it until it changes or the phone is
  /// removed (acpira-net `Control::Push`)
  func registerPush(_ target: PushTarget?) async
  /// Whether the computer can update a Live Activity this phone starts: its gateway holds an APNs key (acpira-net
  /// `FEATURE_LIVE`)
  var liveUpdates: Bool { get }
  /// Where the updates of the Live Activity shown for `session` go (`target.token` is the activity's own), or nil
  /// once the phone ended it; the computer forgets it with the turn (acpira-net `Control::Live`)
  func registerLive(session: String, _ target: PushTarget?) async
  /// Whether this wire still carries traffic within `withinMs` (a ping answer or an incoming frame)
  func probe(withinMs: UInt64) async -> Bool
}

public extension PairedConnection {
  func endReason() -> ConnectionError? { nil }
  func registerPush(_ target: PushTarget?) async {}
  var liveUpdates: Bool { false }
  func registerLive(session: String, _ target: PushTarget?) async {}
  func probe(withinMs: UInt64) async -> Bool { true }
}

/// An APNs registration as the computer's gateway needs it (acpira-shared `devices::PushTarget`)
public struct PushTarget: Equatable, Sendable {
  /// The device token, hex
  public var token: String
  /// The app's bundle id
  public var topic: String
  /// The team the app is signed by
  public var team: String
  /// A development-signed build: APNs' sandbox
  public var sandbox: Bool

  public init(token: String, topic: String, team: String, sandbox: Bool) {
    self.token = token
    self.topic = topic
    self.team = team
    self.sandbox = sandbox
  }
}

public protocol PairingService: AnyObject, Sendable {
  /// Paired computers, most recently paired first. An unreadable store throws so first-run UI waits for a real list.
  func computers() async throws -> [PairedComputer]
  /// The computer a link names, for the confirmation step before pairing; throws `.invalidLink`
  func computerName(link: String) throws -> String
  /// Pair through a scanned QR code or a pasted link
  func pair(link: String) async throws -> PairedComputer
  /// Pair with a computer found on this network and the 6-digit code its pairing card shows
  func pair(nearby: NearbyComputer, code: String) async throws -> PairedComputer
  /// Computers with their pairing window open on this network, updated as they come and go; browsing stops when the
  /// stream's consumer goes away
  func nearby() -> AsyncStream<[NearbyComputer]>
  /// Forget a computer on this side (the computer keeps its entry until its owner removes the phone)
  func remove(_ id: String) async
  /// Open a wire to the computer's engine; throws `ConnectionError`
  func connect(_ computer: PairedComputer) async throws -> any PairedConnection
  /// Whether a paired computer answers right now and over which path, without opening an engine wire: the title menu
  /// and the settings list show it for every computer, not only the one the app follows. nil: not known
  func presence(of computer: PairedComputer) async -> Presence?
  /// Where the last `connect` to this computer stopped; nil once one opened a wire, before any failed, or when the
  /// computer removed this phone (that page says it all)
  func diagnosis(of computer: PairedComputer) async -> ConnectionDiagnosis?
  /// Called when the app returns to the foreground, before dialing, so the service clears background state and probes
  /// or rebuilds its endpoint first. Idempotent when already called for the same foreground transition
  func enterForeground() async
  /// Drops the current endpoint (closing it in the background) so the next dial starts on a fresh healthy node
  func resetNode() async
  /// Emits when network reachability returns after being offline so backed-off redials can wake immediately
  func networkRestored() -> AsyncStream<Void>
}

/// A paired computer's state as a probe saw it
public enum Presence: Hashable, Sendable {
  case online(PathKind)
  /// Nothing answered: asleep, off, or remote access turned off
  case offline
  /// The computer removed this phone
  case revoked
}

extension PairingService {
  /// A service without a cheap probe says nothing; the screens then show a computer's state once connected to it
  public func presence(of computer: PairedComputer) async -> Presence? { nil }
  public func diagnosis(of computer: PairedComputer) async -> ConnectionDiagnosis? { nil }
  public func enterForeground() async {}
  public func resetNode() async {}
  public func networkRestored() -> AsyncStream<Void> { AsyncStream { $0.finish() } }
}
