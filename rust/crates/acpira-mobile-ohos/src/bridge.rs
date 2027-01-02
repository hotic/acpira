//! What crosses into ArkTS, free of N-API calls so the host builds and tests it. The records are plain objects on the
//! ArkTS side (`#[napi(object)]` on OpenHarmony only, field names in camelCase there); enums cross as strings, the
//! identity key as hex, and every failure as an `Error` whose message is `Kind` or `Kind: detail`, which the app reads
//! back with `failureKind` (apps/harmony/entry/src/main/ets/remote/Net.ets).

use acpira_mobile as m;

/// An own relay of a computer and the token it asks for (acpira-mobile `RelayToken`)
#[cfg_attr(target_env = "ohos", napi_derive_ohos::napi(object))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayToken {
  pub url: String,
  pub token: String,
}

impl From<m::RelayToken> for RelayToken {
  fn from(r: m::RelayToken) -> Self {
    RelayToken { url: r.url, token: r.token }
  }
}

fn relay_tokens(from: Vec<m::RelayToken>) -> Vec<RelayToken> {
  from.into_iter().map(Into::into).collect()
}

/// Who to dial (acpira-mobile `ComputerAddr`): a computer's EndpointId and where it was last seen
#[cfg_attr(target_env = "ohos", napi_derive_ohos::napi(object))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Computer {
  pub id: String,
  pub relay: Option<String>,
  pub addrs: Vec<String>,
  /// The computer's own relays that ask for a token, as a pairing or an `addresses` event gave them
  pub relay_tokens: Option<Vec<RelayToken>>,
}

/// A computer with its name: what a pairing link names (`LinkTicket`) and what a pairing answers (`Paired`)
#[cfg_attr(target_env = "ohos", napi_derive_ohos::napi(object))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedComputer {
  pub id: String,
  pub name: String,
  pub relay: Option<String>,
  pub addrs: Vec<String>,
  /// The computer's own relays that ask for a token (a pairing's answer only), kept with the computer
  pub relay_tokens: Vec<RelayToken>,
}

/// The gateway's greeting on a new link
#[cfg_attr(target_env = "ohos", napi_derive_ohos::napi(object))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Greeting {
  pub name: String,
  pub version: String,
  pub protocol_version: i64,
}

/// One thing a link brought in (acpira-mobile `LinkEvent`): `kind` is `envelope` (with `line`), `addresses` (with
/// `relay` / `addrs`) or `denied` (with `what`)
#[cfg_attr(target_env = "ohos", napi_derive_ohos::napi(object))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkEvent {
  pub kind: String,
  pub line: Option<String>,
  pub relay: Option<String>,
  pub addrs: Option<Vec<String>>,
  pub what: Option<String>,
  /// With `addresses`: the computer's own relays that ask for a token, the whole set
  pub relay_tokens: Option<Vec<RelayToken>>,
}

/// The last failed dial to a computer (acpira-mobile `DialReport`): `step` is `dial` (the computer never answered) or
/// `greeting` (it answered; its gateway then closed the link, stayed silent or spoke another protocol version)
#[cfg_attr(target_env = "ohos", napi_derive_ohos::napi(object))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialReport {
  pub step: String,
  pub detail: String,
  pub relay_connected: Option<bool>,
  pub took_ms: u32,
  pub version: Option<String>,
  pub protocol: Option<i64>,
}

/// Where traffic goes when no direct path works: `mode` is `n0`, `custom` (with `urls`, `token`) or `off`
#[cfg_attr(target_env = "ohos", napi_derive_ohos::napi(object))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relays {
  pub mode: String,
  pub urls: Option<Vec<String>>,
  pub token: Option<String>,
}

/// A language pack of the offline recognizer (acpira-mobile `VoicePackInfo`)
#[cfg_attr(target_env = "ohos", napi_derive_ohos::napi(object))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoicePack {
  pub id: String,
  pub langs: Vec<String>,
  pub also: Vec<String>,
  pub bytes: i64,
  pub installed: bool,
}

/// One file a pack still needs, with its sources in order (acpira-mobile `VoiceFile`)
#[cfg_attr(target_env = "ohos", napi_derive_ohos::napi(object))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceFile {
  pub name: String,
  pub bytes: i64,
  pub urls: Vec<String>,
}

/// What a take hears with (acpira-mobile `VoiceOptions`)
#[cfg_attr(target_env = "ohos", napi_derive_ohos::napi(object))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceOptions {
  pub pack: String,
  pub lang: String,
  pub simplified: bool,
  pub rate: u32,
  pub words: Vec<String>,
}

/// What a take heard (acpira-mobile `VoiceHeard`): `kind` is `text` (everything said so far), `done` or `failed` (why),
/// the words in `text`
#[cfg_attr(target_env = "ohos", napi_derive_ohos::napi(object))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceHeard {
  pub kind: String,
  pub text: String,
}

impl From<m::VoicePackInfo> for VoicePack {
  fn from(p: m::VoicePackInfo) -> Self {
    VoicePack { id: p.id, langs: p.langs, also: p.also, bytes: whole(p.bytes), installed: p.installed }
  }
}

impl From<m::VoiceFile> for VoiceFile {
  fn from(f: m::VoiceFile) -> Self {
    VoiceFile { name: f.name, bytes: whole(f.bytes), urls: f.urls }
  }
}

impl From<VoiceOptions> for m::VoiceOptions {
  fn from(o: VoiceOptions) -> Self {
    m::VoiceOptions { pack: o.pack, lang: o.lang, simplified: o.simplified, rate: o.rate, words: o.words }
  }
}

impl From<m::VoiceHeard> for VoiceHeard {
  fn from(h: m::VoiceHeard) -> Self {
    let (kind, text) = match h {
      m::VoiceHeard::Text { text } => ("text", text),
      m::VoiceHeard::Done => ("done", String::new()),
      m::VoiceHeard::Failed { message } => ("failed", message),
    };
    VoiceHeard { kind: kind.to_owned(), text }
  }
}

/// A size as ArkTS counts
fn whole(n: u64) -> i64 {
  i64::try_from(n).unwrap_or(i64::MAX)
}

pub fn voice_failure(e: &m::VoiceError) -> String {
  told("Voice", Some(&e.to_string()))
}

/// The microphone's 16-bit little-endian samples as the recognizer takes them; half a sample at the end is dropped
pub fn samples(pcm: &[u8]) -> Vec<f32> {
  pcm.as_chunks::<2>().0.iter().map(|s| f32::from(i16::from_le_bytes(*s)) / 32_768.0).collect()
}

/// An unknown mode is n0's public relays, the app's default
pub fn relay_choice(r: Relays) -> m::RelayChoice {
  match r.mode.as_str() {
    "off" => m::RelayChoice::Off,
    "custom" => m::RelayChoice::Custom { urls: r.urls.unwrap_or_default(), token: r.token },
    _ => m::RelayChoice::N0,
  }
}

/// `phone`, `tablet` or `computer`; anything else is a phone
pub fn device_type(kind: &str) -> m::DeviceType {
  match kind {
    "tablet" => m::DeviceType::Tablet,
    "computer" => m::DeviceType::Computer,
    _ => m::DeviceType::Phone,
  }
}

pub fn path_name(p: m::LinkPath) -> String {
  match p {
    m::LinkPath::Lan => "lan",
    m::LinkPath::Tailscale => "tailscale",
    m::LinkPath::Direct => "direct",
    m::LinkPath::Relay => "relay",
  }
  .to_owned()
}

impl From<Computer> for m::ComputerAddr {
  fn from(c: Computer) -> Self {
    let relay_tokens = c.relay_tokens.unwrap_or_default().into_iter().map(|r| m::RelayToken { url: r.url, token: r.token }).collect();
    m::ComputerAddr { id: c.id, relay: c.relay, addrs: c.addrs, relay_tokens }
  }
}

impl From<m::LinkTicket> for NamedComputer {
  fn from(t: m::LinkTicket) -> Self {
    NamedComputer { id: t.id, name: t.name, relay: t.relay, addrs: t.addrs, relay_tokens: vec![] }
  }
}

impl From<m::Paired> for NamedComputer {
  fn from(p: m::Paired) -> Self {
    NamedComputer { id: p.id, name: p.name, relay: p.relay, addrs: p.addrs, relay_tokens: relay_tokens(p.relay_tokens) }
  }
}

impl From<m::Welcome> for Greeting {
  fn from(w: m::Welcome) -> Self {
    Greeting { name: w.name, version: w.version, protocol_version: w.protocol_version }
  }
}

impl From<m::LinkEvent> for LinkEvent {
  fn from(e: m::LinkEvent) -> Self {
    let none = LinkEvent { kind: String::new(), line: None, relay: None, addrs: None, what: None, relay_tokens: None };
    match e {
      m::LinkEvent::Envelope { line } => LinkEvent { kind: "envelope".into(), line: Some(line), ..none },
      m::LinkEvent::Addresses { relay, addrs, relay_tokens: given } => LinkEvent { kind: "addresses".into(), relay, addrs: Some(addrs), relay_tokens: Some(relay_tokens(given)), ..none },
      m::LinkEvent::Denied { what } => LinkEvent { kind: "denied".into(), what: Some(what), ..none },
    }
  }
}

impl From<m::DialReport> for DialReport {
  fn from(r: m::DialReport) -> Self {
    let step = match r.step {
      m::DialStep::Dial => "dial",
      m::DialStep::Greeting => "greeting",
    };
    DialReport {
      step: step.to_owned(),
      detail: r.detail,
      relay_connected: r.relay_connected,
      took_ms: u32::try_from(r.took_ms).unwrap_or(u32::MAX),
      version: r.version,
      protocol: r.protocol,
    }
  }
}

/// `Kind` alone, or `Kind: detail` when the failure carries one
fn told(kind: &str, detail: Option<&str>) -> String {
  match detail {
    Some(d) => format!("{kind}: {d}"),
    None => kind.to_owned(),
  }
}

pub fn link_failure(f: &m::LinkFailure) -> String {
  match f {
    m::LinkFailure::Offline => told("Offline", None),
    m::LinkFailure::Revoked => told("Revoked", None),
    m::LinkFailure::Incompatible { message } => told("Incompatible", Some(message)),
    m::LinkFailure::Behind => told("Behind", None),
    m::LinkFailure::Engine { message } => told("Engine", Some(message)),
    m::LinkFailure::Other { message } => told("Other", Some(message)),
  }
}

pub fn pair_failure(f: &m::PairFailure) -> String {
  match f {
    m::PairFailure::Closed => told("Closed", None),
    m::PairFailure::Expired => told("Expired", None),
    m::PairFailure::Used => told("Used", None),
    m::PairFailure::Wrong => told("Wrong", None),
    m::PairFailure::InvalidLink => told("InvalidLink", None),
    m::PairFailure::Unreachable => told("Unreachable", None),
    m::PairFailure::Impostor => told("Impostor", None),
    m::PairFailure::Other { message } => told("Other", Some(message)),
  }
}

pub fn node_failure(f: &m::NodeFailure) -> String {
  match f {
    m::NodeFailure::BadKey => told("BadKey", None),
    m::NodeFailure::Other { message } => told("Other", Some(message)),
  }
}

/// The identity key as ArkTS keeps it (lowercase hex)
pub fn key_hex(key: &[u8]) -> String {
  key.iter().map(|b| format!("{b:02x}")).collect()
}

/// Hex back to bytes; `None` for an odd length or a non-hex digit
pub fn key_bytes(hex: &str) -> Option<Vec<u8>> {
  let hex = hex.trim();
  if !hex.len().is_multiple_of(2) {
    return None;
  }
  hex.as_bytes().chunks(2).map(|pair| std::str::from_utf8(pair).ok().and_then(|s| u8::from_str_radix(s, 16).ok())).collect()
}

/// The text of the first QR code found in a greyscale frame (one byte per pixel, `stride` bytes per row: a camera's Y
/// plane), or `None`. A frame shorter than its size says is read as none. A frame with no code is read again with its
/// luma turned over: the desktop's dark theme draws the pairing code light on a dark card (the Android scanner inverts
/// its source the same way). ZXing reads it, as on Android: the card draws round dots that do not touch, rounded
/// finder eyes and an open centre, and a decoder that flood-fills for its grid (rqrr) finds none in that
pub fn decode_qr(grey: &[u8], width: usize, height: usize, stride: usize) -> Option<String> {
  if width == 0 || height == 0 || stride < width || grey.len() < stride * (height - 1) + width {
    return None;
  }
  // The rows without their padding
  let mut luma: Vec<u8> = grey.chunks(stride).take(height).flat_map(|row| &row[..width]).copied().collect();
  read_qr(&luma, width, height).or_else(|| {
    luma.iter_mut().for_each(|v| *v = u8::MAX - *v);
    read_qr(&luma, width, height)
  })
}

fn read_qr(luma: &[u8], width: usize, height: usize) -> Option<String> {
  let found = rxing::helpers::detect_in_luma_slice(luma, width as u32, height as u32, Some(rxing::BarcodeFormat::QR_CODE));
  found.ok().map(|code| code.getText().to_string())
}

/// The calls the N-API layer makes, one each, with failures already told as text (`napi.rs` only wraps them): the host
/// tests run exactly this against a gateway
pub mod call {
  use std::sync::Arc;

  use super::*;

  pub fn decode_link(link: String) -> Result<NamedComputer, String> {
    m::decode_link(link).map(NamedComputer::from).map_err(|e| pair_failure(&e))
  }

  pub async fn start_node(secret: &str, relays: Relays) -> Result<Arc<m::Node>, String> {
    let key = key_bytes(secret).ok_or_else(|| node_failure(&m::NodeFailure::BadKey))?;
    m::start_node(key, relay_choice(relays)).await.map_err(|e| node_failure(&e))
  }

  pub async fn pair_link(node: Arc<m::Node>, link: String, name: String, kind: &str, version: String, within_ms: u32) -> Result<NamedComputer, String> {
    let paired = node.pair_link(link, name, device_type(kind), version, within_ms.into()).await;
    paired.map(NamedComputer::from).map_err(|e| pair_failure(&e))
  }

  pub async fn pair_code(node: Arc<m::Node>, computer: Computer, code: String, name: String, kind: &str, version: String, within_ms: u32) -> Result<NamedComputer, String> {
    let paired = node.pair_code(computer.into(), code, name, device_type(kind), version, within_ms.into()).await;
    paired.map(NamedComputer::from).map_err(|e| pair_failure(&e))
  }

  pub async fn connect(node: Arc<m::Node>, computer: Computer, protocol_version: i64, within_ms: u32) -> Result<Arc<m::Link>, String> {
    node.connect(computer.into(), protocol_version, within_ms.into()).await.map_err(|e| link_failure(&e))
  }

  /// How the last dial to this computer failed; `None` once a dial opened a link, or before any failed
  pub fn dial_report(node: &m::Node, computer_id: String) -> Option<DialReport> {
    node.dial_report(computer_id).map(DialReport::from)
  }

  pub async fn send(link: Arc<m::Link>, line: String) -> Result<(), String> {
    link.send(line).await.map_err(|e| link_failure(&e))
  }

  pub async fn recv(link: Arc<m::Link>) -> Result<Option<LinkEvent>, String> {
    let next = link.recv().await.map_err(|e| link_failure(&e))?;
    Ok(next.map(LinkEvent::from))
  }

  pub async fn fetch_blob(link: Arc<m::Link>, session_id: String, name: String, within_ms: u32) -> Result<Vec<u8>, String> {
    link.fetch_blob(session_id, name, within_ms.into()).await.map_err(|e| link_failure(&e))
  }

  pub async fn fetch_blob_to(link: Arc<m::Link>, session_id: String, name: String, path: String, idle_ms: u32) -> Result<i64, String> {
    let size = link.fetch_blob_to(session_id, name, path, idle_ms.into(), Arc::new(Silent)).await.map_err(|e| link_failure(&e))?;
    Ok(whole(size))
  }

  pub async fn ping(link: Arc<m::Link>, within_ms: u32) -> Result<u32, String> {
    let rtt = link.ping(within_ms.into()).await.map_err(|e| link_failure(&e))?;
    Ok(u32::try_from(rtt).unwrap_or(u32::MAX))
  }

  pub async fn next_path(link: Arc<m::Link>) -> Option<String> {
    link.next_path().await.map(path_name)
  }

  /// Downloads report no progress to ArkTS: the file's length tells it
  struct Silent;

  impl m::BlobProgress for Silent {
    fn progress(&self, _have: u64, _total: u64) {}
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn keys_survive_hex() {
    let key = m::generate_key();
    let hex = key_hex(&key);
    assert_eq!(hex.len(), 64);
    assert_eq!(key_bytes(&hex), Some(key));
    assert_eq!(key_bytes("abc"), None);
    assert_eq!(key_bytes("zz"), None);
  }

  #[test]
  fn failures_name_their_kind_first() {
    assert_eq!(link_failure(&m::LinkFailure::Offline), "Offline");
    assert_eq!(link_failure(&m::LinkFailure::Incompatible { message: "update this app".into() }), "Incompatible: update this app");
    assert_eq!(pair_failure(&m::PairFailure::InvalidLink), "InvalidLink");
    assert_eq!(node_failure(&m::NodeFailure::BadKey), "BadKey");
  }

  #[test]
  fn events_carry_their_fields() {
    let e = LinkEvent::from(m::LinkEvent::Addresses { relay: None, addrs: vec!["10.0.2.2:1".into()], relay_tokens: vec![] });
    assert_eq!(e.kind, "addresses");
    assert_eq!(e.addrs, Some(vec!["10.0.2.2:1".to_owned()]));
    assert_eq!(LinkEvent::from(m::LinkEvent::Envelope { line: "{}".into() }).line.as_deref(), Some("{}"));
  }

  #[test]
  fn dial_reports_name_their_step() {
    let unanswered = m::DialReport { step: m::DialStep::Dial, detail: "no answer within 15 s".into(), relay_connected: Some(false), took_ms: 15_004, version: None, protocol: None };
    let told = DialReport::from(unanswered);
    assert_eq!((told.step.as_str(), told.detail.as_str(), told.relay_connected, told.took_ms), ("dial", "no answer within 15 s", Some(false), 15_004));
    assert_eq!((told.version, told.protocol), (None, None));
    let greeted = m::DialReport { step: m::DialStep::Greeting, detail: "update this app".into(), relay_connected: None, took_ms: u64::MAX, version: Some("2.1.0".into()), protocol: Some(2) };
    let told = DialReport::from(greeted);
    assert_eq!((told.step.as_str(), told.relay_connected, told.took_ms), ("greeting", None, u32::MAX));
    assert_eq!((told.version.as_deref(), told.protocol), (Some("2.1.0"), Some(2)));
  }

  #[test]
  fn reads_a_code_from_a_padded_frame() {
    let link = "acpira://pair/ABCDEFGHIJKLMNOPQRSTUVWXYZ234567abcdefghijklmnop";
    let code = qrcode::QrCode::new(link).unwrap();
    let (modules, scale, quiet) = (code.width(), 6, 4);
    let colors = code.to_colors();
    // A camera-like frame: rows padded past the picture, the code off-centre on a light ground
    let (width, height, stride) = ((modules + 2 * quiet) * scale + 30, (modules + 2 * quiet) * scale + 10, (modules + 2 * quiet) * scale + 64);
    let mut grey = vec![230u8; stride * height];
    for y in 0..modules * scale {
      for x in 0..modules * scale {
        if colors[(y / scale) * modules + x / scale] == qrcode::Color::Dark {
          grey[(y + quiet * scale) * stride + x + quiet * scale + 20] = 20;
        }
      }
    }
    assert_eq!(decode_qr(&grey, width, height, stride).as_deref(), Some(link));
    // The desktop's dark theme draws the code light on a dark card
    let dark: Vec<u8> = grey.iter().map(|v| u8::MAX - v).collect();
    assert_eq!(decode_qr(&dark, width, height, stride).as_deref(), Some(link), "a light code on a dark ground");
    assert_eq!(decode_qr(&vec![230u8; stride * height], width, height, stride), None);
    assert_eq!(decode_qr(&grey[..10], width, height, stride), None, "a short frame is no frame");
  }

  /// A frame of the code as the desktop's pairing card draws it (packages/ui/remote/pairGeometry.ts): round dots that
  /// do not touch, rounded finder eyes, the centre left open for the mark; `light` as its dark theme
  fn card_frame(link: &str, scale: usize, light: bool) -> (Vec<u8>, usize, usize, usize) {
    let code = qrcode::QrCode::new(link).unwrap();
    let (n, quiet) = (code.width(), 4);
    assert_eq!(n, 57, "a pairing link takes a version 10 code");
    let colors = code.to_colors();
    let side = (n + 2 * quiet) * scale;
    let (width, height, stride) = (side + 30, side + 10, side + 64);
    // A screen through a camera reaches neither black nor white
    let (ink, ground) = if light { (215, 38) } else { (30, 225) };
    let mut grey = vec![ground; stride * height];
    let rounded = |x: f64, y: f64, at: f64, bt: f64, side: f64, r: f64| {
      let inside = x >= at && y >= bt && x <= at + side && y <= bt + side;
      inside && (x - x.clamp(at + r, at + side - r)).hypot(y - y.clamp(bt + r, bt + side - r)) <= r
    };
    let hole = (n - 11) / 2..(n + 11) / 2;
    for py in 0..n * scale {
      for px in 0..n * scale {
        let (x, y) = ((px as f64 + 0.5) / scale as f64, (py as f64 + 0.5) / scale as f64);
        let (mx, my) = (px / scale, py / scale);
        let eye = [(0, 0), (n - 7, 0), (0, n - 7)].into_iter().find(|(ex, ey)| (*ex..ex + 7).contains(&mx) && (*ey..ey + 7).contains(&my));
        let on = match eye {
          Some((ex, ey)) => {
            let (ex, ey) = (ex as f64, ey as f64);
            (rounded(x, y, ex, ey, 7.0, 2.3) && !rounded(x, y, ex + 1.0, ey + 1.0, 5.0, 1.5)) || rounded(x, y, ex + 2.0, ey + 2.0, 3.0, 1.05)
          }
          None => {
            let open = hole.contains(&mx) && hole.contains(&my);
            !open && colors[my * n + mx] == qrcode::Color::Dark && (x - mx as f64 - 0.5).hypot(y - my as f64 - 0.5) <= 0.42
          }
        };
        if on {
          grey[(py + quiet * scale) * stride + px + quiet * scale + 20] = ink;
        }
      }
    }
    (grey, width, height, stride)
  }

  #[test]
  fn reads_the_code_as_the_desktop_draws_it() {
    let link = format!("acpira://pair/{}", "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_".repeat(5));
    for light in [false, true] {
      let (grey, width, height, stride) = card_frame(&link, 5, light);
      assert_eq!(decode_qr(&grey, width, height, stride).as_deref(), Some(link.as_str()), "light on dark: {light}");
    }
  }

  #[test]
  fn voice_crosses_as_plain_values() {
    assert_eq!(samples(&[0, 0, 0, 0x80, 0xff, 0x7f, 7]), [0.0, -1.0, 32_767.0 / 32_768.0]);
    let heard = VoiceHeard::from(m::VoiceHeard::Text { text: "你好".into() });
    assert_eq!((heard.kind.as_str(), heard.text.as_str()), ("text", "你好"));
    assert_eq!(VoiceHeard::from(m::VoiceHeard::Done).kind, "done");
    let dir = tempfile::tempdir().unwrap();
    let packs = m::VoicePacks::new(dir.path().to_string_lossy().into());
    let pack = VoicePack::from(packs.list().remove(0));
    assert!(pack.id == "zh" && pack.bytes > 30_000_000 && !pack.installed);
    assert!(voice_failure(&packs.missing("xx".into()).unwrap_err()).starts_with("Voice: "));
  }

  #[test]
  fn strings_pick_enums() {
    assert_eq!(relay_choice(Relays { mode: "off".into(), urls: None, token: None }), m::RelayChoice::Off);
    assert_eq!(relay_choice(Relays { mode: "?".into(), urls: None, token: None }), m::RelayChoice::N0);
    assert_eq!(device_type("tablet"), m::DeviceType::Tablet);
    assert_eq!(path_name(m::LinkPath::Relay), "relay");
  }
}
