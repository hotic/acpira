//! The shell's side of the envelope protocol (packages/shared/sidecar.ts, acpira-shared sidecar.rs). Page messages go out
//! and host messages come in as raw JSON: the shell reads only the few fields it acts on and relays the rest verbatim,
//! so a large session view is never parsed into a tree here

use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::value::RawValue;
use serde_json::{Map, Value};

pub use acpira_shared::sidecar::SIDECAR_PROTOCOL_VERSION;

/// What a view opens on: a session id, the most recent session, or an explicit empty state
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Initial {
  Session(String),
  MostRecent,
  Empty,
}

impl Serialize for Initial {
  fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
    match self {
      Initial::Session(id) => s.serialize_str(id),
      Initial::MostRecent => {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(Some(1))?;
        m.serialize_entry("mostRecent", &true)?;
        m.end()
      }
      Initial::Empty => {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(Some(1))?;
        m.serialize_entry("empty", &true)?;
        m.end()
      }
    }
  }
}

/// Shell → engine
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Outgoing {
  Hello {
    protocol_version: i64,
    request_id: String,
    client: Value,
    env: Value,
    settings: Map<String, Value>,
  },
  AttachView {
    view_id: String,
    host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    initial: Option<Initial>,
    #[serde(skip_serializing_if = "Option::is_none")]
    blob_base: Option<String>,
  },
  DetachView {
    view_id: String,
  },
  WebviewMessage {
    view_id: String,
    message: Box<RawValue>,
  },
  PlatformResponse {
    request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
  },
  PlatformEvent {
    event: Value,
  },
  PreviewOpen {
    request_id: String,
    panel_id: String,
    url: String,
    picker: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
  },
  PreviewClose {
    panel_id: String,
  },
  Shutdown,
}

impl Outgoing {
  /// The view an envelope belongs to: a view closed before the handshake takes its queued envelopes with it
  pub fn view_id(&self) -> Option<&str> {
    match self {
      Outgoing::AttachView { view_id, .. } | Outgoing::DetachView { view_id } | Outgoing::WebviewMessage { view_id, .. } => Some(view_id),
      _ => None,
    }
  }

  pub fn line(&self) -> String {
    let mut s = serde_json::to_string(self).unwrap_or_default();
    s.push('\n');
    s
  }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SidecarInfo {
  #[serde(default)]
  pub version: String,
  #[serde(default)]
  pub pid: u32,
}

/// Engine → shell, every envelope's fields in one shape; `message` stays raw
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Incoming {
  #[serde(rename = "type")]
  pub kind: String,
  pub view_id: Option<String>,
  pub message: Option<Box<RawValue>>,
  pub request_id: Option<String>,
  pub request: Option<Value>,
  pub sessions_dir: Option<String>,
  pub features: Option<Vec<String>>,
  pub sidecar: Option<SidecarInfo>,
  pub reason: Option<String>,
  pub url: Option<String>,
  pub token: Option<String>,
  pub error: Option<String>,
}

/// A host message as the shell relays it: the raw JSON, its type, and the session it shows when it carries one (`init`'s
/// active session, a `session` push, a `sessionPatch`'s view)
#[derive(Debug, Clone)]
pub struct HostMessage {
  pub raw: Box<RawValue>,
  pub kind: String,
  pub session: Option<String>,
}

impl HostMessage {
  pub fn from_raw(raw: Box<RawValue>) -> HostMessage {
    let (kind, session) = peek(raw.get());
    HostMessage { raw, kind, session }
  }

  /// Fast projection for already-validated JSON emitted by the local engine (`serde_json::from_str::<Incoming>`):
  /// stops as soon as `type` and (for view-carrying kinds) the session `id` are read, avoiding scanning megabytes of
  /// trailing `turns`/`blocks`. Falls back to full `peek` on any unexpected layout.
  pub fn from_engine_raw(raw: Box<RawValue>) -> HostMessage {
    let (kind, session) = peek_trusted(raw.get()).unwrap_or_else(|| peek(raw.get()));
    HostMessage { raw, kind, session }
  }

  /// A message the shell makes itself (a toast, a chime, a menu command), peeked the same way
  #[expect(clippy::expect_used, reason = "a serde_json::Value always serializes to valid JSON")]
  pub fn from_value(v: &Value) -> HostMessage {
    HostMessage::from_raw(RawValue::from_string(v.to_string()).expect("a JSON value serializes to valid JSON"))
  }
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(field_identifier, rename_all = "camelCase")]
enum Field {
  Type,
  Session,
  Patch,
  State,
  Id,
  View,
  Active,
  #[serde(other)]
  Other,
}

/// Walk the few objects on the projected paths. Let serde_json read strings and skip everything else.
struct Fields<'a>(&'a str);

impl<'a> Fields<'a> {
  fn trim(&mut self) {
    self.0 = self.0.trim_start_matches([' ', '\n', '\r', '\t']);
  }

  fn take(&mut self, c: char) -> bool {
    self.trim();
    let Some(rest) = self.0.strip_prefix(c) else { return false };
    self.0 = rest;
    true
  }

  fn value<T: Deserialize<'a>>(&mut self) -> Option<T> {
    let mut values = serde_json::Deserializer::from_str(self.0).into_iter::<T>();
    let value = values.next()?.ok()?;
    self.0 = self.0.get(values.byte_offset()..)?;
    Some(value)
  }

  fn skip(&mut self) -> Option<()> {
    self.value::<IgnoredAny>().map(|_| ())
  }

  /// Scan remaining members of an already-opened object until `wanted` is matched, positioning right at its value.
  fn find_member_after_open(&mut self, wanted: Field) -> Option<()> {
    if self.take('}') {
      return None;
    }
    loop {
      self.trim();
      if !self.0.starts_with('"') {
        return None;
      }
      let field = self.value::<Field>();
      if field.is_none() {
        self.skip()?;
      }
      if !self.take(':') {
        return None;
      }
      if field == Some(wanted) {
        return Some(());
      }
      self.skip()?;
      if self.take('}') {
        return None;
      }
      if !self.take(',') {
        return None;
      }
    }
  }

  fn find_member(&mut self, wanted: Field) -> Option<()> {
    if !self.take('{') {
      return None;
    }
    self.find_member_after_open(wanted)
  }

  fn members(&mut self, mut visit: impl FnMut(&mut Self, Option<Field>) -> Option<()>) -> Option<()> {
    if self.take('}') {
      return Some(());
    }
    loop {
      if !self.0.starts_with('"') {
        return None;
      }
      let field = self.value::<Field>();
      if field.is_none() {
        // An escape can be valid when skipped but fail to decode as a field name.
        self.skip()?;
      }
      if !self.take(':') {
        return None;
      }
      visit(self, field)?;
      if self.take('}') {
        return Some(());
      }
      if !self.take(',') {
        return None;
      }
      self.trim();
    }
  }

  // The outer Option tracks syntax, the inner one tracks the projected field's shape.
  fn project(&mut self, path: &[Field]) -> Option<Option<String>> {
    let Some((&wanted, rest)) = path.split_first() else {
      return self.value::<String>().map(Some).or_else(|| self.skip().map(|()| None));
    };
    if self.take('{') {
      let mut found = None;
      let mut invalid = false;
      self.members(|json, field| {
        if field == Some(wanted) && found.is_none() {
          found = Some(json.project(rest)?);
          Some(())
        } else {
          invalid |= field.is_none() || field == Some(wanted);
          json.skip()
        }
      })?;
      return Some(found.flatten().filter(|_| !invalid));
    }
    // Serde's one-field structs also accept a one-element sequence.
    if self.take('[') {
      if self.take(']') {
        return Some(None);
      }
      let projected = self.project(rest)?;
      if self.take(']') {
        return Some(projected);
      }
      while self.take(',') {
        self.skip()?;
        if self.take(']') {
          return Some(None);
        }
      }
      return None;
    }
    self.skip()?;
    Some(None)
  }
}

/// The type of a host message and the session it shows, projected in one walk without materializing the payload.
pub fn peek(json: &str) -> (String, Option<String>) {
  let read = || {
    let mut json = Fields(json);
    if !json.take('{') {
      let kind = json.project(&[Field::Type])?.unwrap_or_default();
      json.trim();
      return json.0.is_empty().then_some((kind, None));
    }
    let mut kind = None;
    let mut session = None;
    let mut patch = None;
    let mut state = None;
    json.members(|json, field| {
      let (owner, path, id) = match field? {
        Field::Type => {
          if kind.is_some() {
            return None;
          }
          kind = Some(json.value::<String>()?);
          return Some(());
        }
        Field::Session => ("session", &[Field::Id][..], &mut session),
        Field::Patch => ("sessionPatch", &[Field::View, Field::Id][..], &mut patch),
        Field::State => ("init", &[Field::Active, Field::Id][..], &mut state),
        _ => return json.skip(),
      };
      if kind.as_deref().is_some_and(|kind| kind != owner) {
        return json.skip();
      }
      if id.is_some() {
        *id = Some(None);
        return json.skip();
      }
      *id = Some(json.project(path)?);
      Some(())
    })?;
    json.trim();
    if !json.0.is_empty() {
      return None;
    }
    let kind = kind.unwrap_or_default();
    let id = match kind.as_str() {
      "session" => session,
      "sessionPatch" => patch,
      "init" => state,
      _ => None,
    };
    Some((kind, id.flatten()))
  };
  read().unwrap_or_default()
}

/// Short-circuiting projection for trusted, already-validated engine JSON where `"type"` is serialized first.
/// Returns `None` on any non-canonical shape so the caller falls back to full `peek`.
fn peek_trusted(json: &str) -> Option<(String, Option<String>)> {
  let mut json = Fields(json);
  if !json.take('{') {
    return None;
  }
  json.trim();
  if !json.0.starts_with('"') {
    return None;
  }
  if json.value::<Field>()? != Field::Type || !json.take(':') {
    return None;
  }
  let kind = json.value::<String>()?;
  if !matches!(kind.as_str(), "session" | "sessionPatch" | "init") {
    return Some((kind, None));
  }
  if !json.take(',') {
    return None;
  }
  match kind.as_str() {
    "session" => {
      json.find_member_after_open(Field::Session)?;
      json.find_member(Field::Id)?;
      Some((kind, Some(json.value::<String>()?)))
    }
    "sessionPatch" => {
      json.find_member_after_open(Field::Patch)?;
      json.find_member(Field::View)?;
      json.find_member(Field::Id)?;
      Some((kind, Some(json.value::<String>()?)))
    }
    "init" => {
      json.find_member_after_open(Field::State)?;
      json.find_member(Field::Active)?;
      json.trim();
      if json.0.strip_prefix("null").is_some_and(|r| r.is_empty() || matches!(r.as_bytes()[0], b',' | b'}' | b' ' | b'\n' | b'\r' | b'\t')) {
        return Some((kind, None));
      }
      json.find_member(Field::Id)?;
      Some((kind, Some(json.value::<String>()?)))
    }
    _ => Some((kind, None)),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  #[test]
  fn envelopes_serialize_as_the_engine_reads_them() {
    let attach = Outgoing::AttachView { view_id: "V".into(), host: "editor".into(), initial: Some(Initial::MostRecent), blob_base: None };
    assert_eq!(
      serde_json::from_str::<Value>(&attach.line()).unwrap(),
      json!({ "type": "attachView", "viewId": "V", "host": "editor", "initial": { "mostRecent": true } })
    );
    let empty_attach = Outgoing::AttachView { view_id: "E".into(), host: "editor".into(), initial: Some(Initial::Empty), blob_base: None };
    assert_eq!(
      serde_json::from_str::<Value>(&empty_attach.line()).unwrap(),
      json!({ "type": "attachView", "viewId": "E", "host": "editor", "initial": { "empty": true } })
    );
    let msg = Outgoing::WebviewMessage { view_id: "V".into(), message: RawValue::from_string(r#"{"type":"ready"}"#.into()).unwrap() };
    assert_eq!(msg.line(), "{\"type\":\"webviewMessage\",\"viewId\":\"V\",\"message\":{\"type\":\"ready\"}}\n");
    let ok = Outgoing::PlatformResponse { request_id: "r".into(), result: Some(Value::Null), error: None };
    assert_eq!(serde_json::from_str::<Value>(&ok.line()).unwrap(), json!({ "type": "platformResponse", "requestId": "r", "result": null }));
    // What the engine's own parser accepts
    for m in [attach, empty_attach, msg, ok, Outgoing::Shutdown, Outgoing::PreviewClose { panel_id: "p".into() }] {
      serde_json::from_str::<acpira_shared::sidecar::ShellMsg>(&m.line()).unwrap();
    }
  }

  #[test]
  fn peeks_large_views_in_either_field_order() {
    let text = "a\u{2028}b".repeat(1_500_000);
    let turns = format!(r#"[{{"id":"turn","text":"{text}"}}]"#);
    for json in [
      format!(r#"{{"type":"session","session":{{"id":"S","turns":{turns}}}}}"#),
      format!(r#"{{"session":{{"turns":{turns},"id":"S"}},"type":"session"}}"#),
    ] {
      assert_eq!(peek(&json), ("session".into(), Some("S".into())));
    }
    let json = format!(r#"{{"patch":{{"tail":{turns},"view":{{"id":"P"}}}},"type":"sessionPatch"}}"#);
    assert_eq!(peek(&json), ("sessionPatch".into(), Some("P".into())));
    let json = format!(r#"{{"type":"init","state":{{"sessions":{turns},"active":{{"id":"I"}}}}}}"#);
    assert_eq!(peek(&json), ("init".into(), Some("I".into())));
  }

  #[test]
  fn projects_only_the_matching_branch_and_decodes_escaped_names() {
    let json = r#"{"session":{"id":"ignored"},"st\u0061te":{"act\u0069ve":{"i\u0064":"S\"\u005c\u2028\uD83D\uDE00"}},"patch":[1e999],"ty\u0070e":"\u0069nit"}"#;
    assert_eq!(peek(json), ("init".into(), Some("S\"\\\u{2028}😀".into())));
    let json = r#"{"state":false,"patch":{"view":{"id":"ignored"}},"type":"toast","session":{"id":"ignored"},"patch":null}"#;
    assert_eq!(peek(json), ("toast".into(), None));
    let json = r#"{"patch":{"view":{"id":"P"}},"session":null,"session":17,"type":"sessionPatch"}"#;
    assert_eq!(peek(json), ("sessionPatch".into(), Some("P".into())));
  }

  #[test]
  fn distinguishes_bad_message_syntax_from_a_bad_session_shape() {
    for json in [
      r#"{"type":"session","session":{"id":"S","turns":[0,]}}"#,
      r#"{"type":"session","session":{"id":"S"}} []"#,
      r#"{"type":"toast","ignored":{"missing":}}"#,
      r#"{"type":"toast","type":"toast"}"#,
      r#"{"session":{"id":"S"},"type":null}"#,
      r#"{"type":"\uD800","session":{"id":"S"}}"#,
      r#"{"\uD800":true,"type":"session","session":{"id":"S"}}"#,
      r#"{"session":{"id":"S"}}"#,
      r#"{"type":"session","session":{"id":"S"},"tail":"\q"}"#,
    ] {
      assert_eq!(peek(json), (String::new(), None), "{json}");
    }
    for json in [
      r#"{"type":"session","session":{"id":"S","id":"S"}}"#,
      r#"{"session":{"id":"S"},"session":null,"type":"session"}"#,
      r#"{"type":"session","session":{"id":"\uD800"}}"#,
      r#"{"session":{"\uD800":0,"id":"S"},"type":"session"}"#,
      r#"{"type":"session","session":{"id":1e999}}"#,
      r#"{"type":"session","session":["S","extra"]}"#,
      r#"{"type":"session","session":{"id":null}}"#,
      r#"{"type":"session","session":{}}"#,
      r#"["session"]"#,
    ] {
      assert_eq!(peek(json), ("session".into(), None), "{json}");
    }
    assert_eq!(peek(r#"{"type":"session","session":["S"]}"#), ("session".into(), Some("S".into())));
    assert_eq!(peek(r#"{"type":"session","session":{"id":"S","unknown":"\uD800"}}"#), ("session".into(), Some("S".into())));
  }

  #[test]
  fn peeks_the_type_and_the_shown_session_without_the_rest() {
    assert_eq!(peek(r#"{"type":"session","session":{"turns":[{"id":"t"}],"id":"S1"}}"#), ("session".into(), Some("S1".into())));
    assert_eq!(peek(r#"{"type":"sessionPatch","patch":{"view":{"id":"S2"},"tail":[]}}"#), ("sessionPatch".into(), Some("S2".into())));
    assert_eq!(peek(r#"{"type":"init","state":{"active":null}}"#), ("init".into(), None));
    assert_eq!(peek(r#"{"type":"init","state":{"active":{"id":"S3"}}}"#), ("init".into(), Some("S3".into())));
    // A session field of another shape on another message is not read
    assert_eq!(peek(r#"{"type":"toast","session":"x"}"#), ("toast".into(), None));
    // U+2028 inside a string stays one envelope
    let raw = RawValue::from_string("{\"type\":\"session\",\"session\":{\"id\":\"S\",\"t\":\"a\u{2028}b\"}}".into()).unwrap();
    assert_eq!(HostMessage::from_raw(raw).session.as_deref(), Some("S"));
  }

  #[test]
  fn from_engine_raw_matches_peek_across_canonical_and_fallback_shapes() {
    let cases = [
      r#"{"type":"session","session":{"id":"S1","turns":[{"role":"user","text":"x"}]}}"#,
      r#"{"type":"sessionPatch","patch":{"id":"S2","base":1,"view":{"id":"S2","rev":2,"turns":[]},"keep":0,"turns":[]}}"#,
      r#"{"type":"init","state":{"sessions":[],"active":{"id":"S3","turns":[]}}}"#,
      r#"{"type":"init","state":{"sessions":[],"active":null}}"#,
      r#"{"type":"subagent","sessionId":"S1","subagentId":"sub","rev":3,"running":true,"turns":[]}"#,
      r#"{"type":"subagentPatch","patch":{"sessionId":"S1","subagentId":"sub","base":3,"rev":4,"running":true,"keep":1,"turns":[]}}"#,
      r#"{"type":"sessionsPatch","patch":{"base":0,"rev":1,"size":0,"runs":[]}}"#,
      // Reversed field order falls back to full peek cleanly
      r#"{"session":{"turns":[],"id":"S4"},"type":"session"}"#,
    ];
    for json in cases {
      let a = HostMessage::from_raw(RawValue::from_string(json.into()).unwrap());
      let b = HostMessage::from_engine_raw(RawValue::from_string(json.into()).unwrap());
      assert_eq!((b.kind, b.session), (a.kind, a.session), "{json}");
    }
  }
}
