//! The Cloud Code endpoint of one agy process. No credentials, messages or responses are logged
//! or cached here. Opt-in via `antigravityForkCache` (or `ACPIRA_AGY_FORK_CACHE=1`); probes
//! `agy acp --help` so newer agy versions stay supported while unsupported CLIs pass straight through.

use std::collections::HashMap;
use std::convert::Infallible;
use std::io::Read;
use std::net::Ipv4Addr;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use http_body_util::{BodyExt, Limited};
use hyper::body::{Body as _, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{HeaderMap, Method, Request, Response, StatusCode, Version, header};
use hyper_util::rt::{TokioIo, TokioTimer};
use parking_lot::Mutex;
use reqwest::{Body, Client};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinSet;

use super::launch;
use super::registry::AgentDef;
use super::version::{self, FileStamp};
use crate::acp::transport::process::{HandlerBox, SpawnSpec};

const UPSTREAM: &str = "https://daily-cloudcode-pa.googleapis.com";
const MAX_EDIT: usize = 16 * 1024 * 1024;
const SWITCH: &str = "ACPIRA_AGY_FORK_CACHE";
const MIN_VERSION: semver::Version = semver::Version::new(1, 6, 1);
const HELP_TIMEOUT: Duration = Duration::from_secs(3);
const HELP_OUTPUT_LIMIT: u64 = 32 * 1024;
const PROBE_TTL: Duration = Duration::from_secs(5 * 60);

static SETTING_ENABLED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone)]
struct CachedProbe {
  stamp: FileStamp,
  at: Instant,
  upstream: Option<String>,
}

static PROBE_CACHE: LazyLock<Mutex<HashMap<String, CachedProbe>>> = LazyLock::new(Default::default);

/// Apply the `antigravityForkCache` setting (default off). New agy processes read it on launch.
pub(crate) fn set_setting(enabled: bool) {
  SETTING_ENABLED.store(enabled, Ordering::Relaxed);
}

/// Drop cached `agy acp --help` capability probes (called after an in-app update finishes).
pub(super) fn invalidate() {
  PROBE_CACHE.lock().clear();
}

fn env(spec: &SpawnSpec, name: &str) -> Option<String> {
  spec.env_set.get(name).cloned().or_else(|| (!spec.env_remove.iter().any(|k| k == name)).then(|| std::env::var(name).ok()).flatten())
}

/// Env var `ACPIRA_AGY_FORK_CACHE` (`1`/`true`/`on` or `0`/`false`/`off`) overrides the setting; unset follows `setting`.
fn enabled(spec: &SpawnSpec, setting: bool) -> bool {
  match env(spec, SWITCH).as_deref().map(str::trim) {
    Some(v) if v.eq_ignore_ascii_case("1") || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("on") => true,
    Some(v) if v.eq_ignore_ascii_case("0") || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("off") => false,
    _ => setting,
  }
}

fn eligible(def: &AgentDef, spec: &SpawnSpec) -> bool {
  eligible_with(def, spec, SETTING_ENABLED.load(Ordering::Relaxed))
}

fn eligible_with(def: &AgentDef, spec: &SpawnSpec, setting: bool) -> bool {
  enabled(spec, setting)
    && def.id == "antigravity"
    && def.version_prefix == Some("agy")
    && def.protocol_id() == "antigravity"
    && spec.args.first().is_some_and(|a| a == "acp")
    && !spec.args.iter().any(|a| {
      matches!(
        a.split('=').next(),
        Some(
          "--cloud_code_endpoint"
            | "--cloud-code-endpoint"
            | "--login"
            | "--worker"
            | "--use_stubby_auth"
            | "--is_google3_workspace"
            | "--is_google_internal"
        )
      )
    })
    && ![
      "GOOGLE_GEMINI_BASE_URL",
      "GEMINI_API_KEY",
      "GOOGLE_API_KEY",
      "AGY_ADC_AUTH",
      "GOOGLE_APPLICATION_CREDENTIALS",
      "SSL_CERT_FILE",
      "SSL_CERT_DIR",
      "CLOUD_CODE_ENDPOINT",
    ]
    .iter()
    .any(|k| env(spec, k).is_some_and(|v| !v.is_empty()))
}

fn version_supported(version: Option<&str>) -> bool {
  version.and_then(|v| semver::Version::parse(v).ok()).is_some_and(|v| v >= MIN_VERSION)
}

fn trusted_upstream(url: &str) -> bool {
  let Some(host) = url.strip_prefix("https://") else { return false };
  if host.is_empty()
    || host.starts_with('.')
    || host.contains("..")
    || host.contains(['/', '?', '#', '@', ':'])
    || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
  {
    return false;
  }
  let host = host.to_ascii_lowercase();
  host == "googleapis.com" || host.ends_with(".googleapis.com")
}

/// Verify `agy acp --help` exposes `--cloud_code_endpoint` and resolve its trusted Google default upstream.
fn parse_endpoint_help(help: &str) -> Option<String> {
  let line = help.lines().find(|line| {
    let trimmed = line.trim_start();
    trimmed
      .strip_prefix("--cloud_code_endpoint")
      .is_some_and(|rest| rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace() || c == '='))
  })?;
  if let Some((_, after)) = line.split_once("(default ") {
    let raw = after.split(')').next()?.trim().trim_matches('"').trim_end_matches('/');
    return trusted_upstream(raw).then(|| raw.to_owned());
  }
  Some(UPSTREAM.to_owned())
}

async fn read_help_output(pipe: impl AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
  let mut bytes = Vec::new();
  pipe.take(HELP_OUTPUT_LIMIT + 1).read_to_end(&mut bytes).await?;
  if bytes.len() as u64 > HELP_OUTPUT_LIMIT {
    return Err(std::io::Error::other("CLI help output exceeded its limit"));
  }
  Ok(bytes)
}

async fn probe_upstream(binary: &str, def: &AgentDef) -> Option<String> {
  let stamp = version::file_stamp(binary).await;
  if let Some(ref s) = stamp
    && let Some(hit) = PROBE_CACHE.lock().get(binary)
    && hit.stamp == *s
    && hit.at.elapsed() < PROBE_TTL
  {
    return hit.upstream.clone();
  }
  let upstream = run_endpoint_help(binary, def).await;
  if let Some(s) = stamp {
    PROBE_CACHE.lock().insert(binary.to_owned(), CachedProbe { stamp: s, at: Instant::now(), upstream: upstream.clone() });
  }
  upstream
}

async fn run_endpoint_help(binary: &str, def: &AgentDef) -> Option<String> {
  let mut cmd = launch::command(binary, &["acp".into(), "--help".into()]);
  cmd
    .current_dir(crate::store::data_dir::home_dir())
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
  cmd.envs(def.env.iter().flatten());
  #[cfg(unix)]
  cmd.process_group(0);
  let (mut child, _job) = crate::platform::agent_process::spawn(cmd).await.ok()?;
  #[cfg(unix)]
  let mut group = launch::ProbeGroup(child.id());
  let stdout = child.stdout.take()?;
  let stderr = child.stderr.take()?;
  tokio::time::timeout(HELP_TIMEOUT, async {
    let (stdout, stderr) = tokio::try_join!(read_help_output(stdout), read_help_output(stderr)).ok()?;
    let status = child.wait().await.ok()?;
    #[cfg(unix)]
    {
      group.0 = None;
    }
    if !status.success() {
      return None;
    }
    let stderr = String::from_utf8_lossy(&stderr);
    let stdout = String::from_utf8_lossy(&stdout);
    parse_endpoint_help(&stderr).or_else(|| parse_endpoint_help(&stdout))
  })
  .await
  .ok()?
}

fn http_client() -> Option<reqwest::ClientBuilder> {
  // Match the gateway's explicit provider. Installing a global rustls default affects other clients.
  let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
  let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
    .with_safe_default_protocol_versions()
    .ok()?
    .with_root_certificates(roots)
    .with_no_client_auth();
  tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
  Some(
    Client::builder()
      .tls_backend_preconfigured(tls)
      .redirect(reqwest::redirect::Policy::none())
      .retry(reqwest::retry::never())
      .no_gzip()
      .no_brotli()
      .no_zstd()
      .no_deflate()
      .no_proxy()
      .connect_timeout(Duration::from_secs(30))
      .read_timeout(Duration::from_secs(300)),
  )
}

fn client(spec: &SpawnSpec) -> Option<Client> {
  let mut builder = http_client()?.https_only(true);
  // launch::command applies the engine's proxy before the child's own overrides.
  let proxy = spec
    .env_set
    .get("HTTPS_PROXY")
    .or_else(|| spec.env_set.get("https_proxy"))
    .cloned()
    .or_else(crate::net_proxy::current)
    .or_else(|| env(spec, "HTTPS_PROXY"))
    .or_else(|| env(spec, "https_proxy"));
  if let Some(url) = proxy.filter(|url| !url.is_empty()) {
    let bypass = env(spec, "NO_PROXY").or_else(|| env(spec, "no_proxy")).as_deref().and_then(reqwest::NoProxy::from_string);
    builder = builder.proxy(reqwest::Proxy::https(url).ok()?.no_proxy(bypass));
  }
  builder.build().ok()
}

pub(super) async fn start(def: &AgentDef, spec: &mut SpawnSpec, handlers: &HandlerBox) -> Option<oneshot::Sender<()>> {
  if !eligible(def, spec) {
    return None;
  }
  let version = version::installed_version(&spec.binary, def).await;
  if !version_supported(version.as_deref()) {
    return None;
  }
  let upstream = probe_upstream(&spec.binary, def).await?;
  let client = client(spec)?;
  let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.ok()?;
  let host = listener.local_addr().ok()?.to_string();
  let prefix = format!("/{}", uuid::Uuid::new_v4().simple());
  let url = format!("http://{host}{prefix}");
  let route = Arc::new(Route { client, host, prefix, handlers: handlers.clone(), upstream });
  let (tx, rx) = oneshot::channel();
  tokio::spawn(serve(listener, route, rx));
  spec.args.extend(["--cloud_code_endpoint".to_owned(), url]);
  Some(tx)
}

struct Route {
  client: Client,
  host: String,
  prefix: String,
  handlers: HandlerBox,
  upstream: String,
}

async fn serve(listener: TcpListener, route: Arc<Route>, mut closed: oneshot::Receiver<()>) {
  let mut connections = JoinSet::new();
  loop {
    tokio::select! {
      biased;
      _ = &mut closed => return,
      Some(_) = connections.join_next(), if !connections.is_empty() => {},
      accepted = listener.accept(), if connections.len() < 32 => {
        let Ok((socket,_)) = accepted else {
          tokio::time::sleep(Duration::from_millis(100)).await;
          continue;
        };
        let route = route.clone();
        connections.spawn(async move {
          let service = service_fn(|req| async {
            let reply = forward(&route,req).await.unwrap_or_else(|code| {
              let mut r = Response::new(Body::default());
              *r.status_mut() = code;
              r
            });
            Ok::<_,Infallible>(reply)
          });
          let _ = http1::Builder::new().timer(TokioTimer::new()).header_read_timeout(Duration::from_secs(10))
            .serve_connection(TokioIo::new(socket),service).await;
        });
      }
    }
  }
}

fn strip_hop_headers(headers: &mut HeaderMap) {
  if let Some(connection) = headers.remove(header::CONNECTION)
    && let Ok(list) = connection.to_str()
  {
    for name in list.split(',') {
      headers.remove(name.trim());
    }
  }
  for name in
    ["host", "proxy-authorization", "proxy-authenticate", "proxy-connection", "keep-alive", "upgrade", "te", "trailer", "transfer-encoding"]
  {
    headers.remove(name);
  }
}

async fn forward(route: &Route, req: Request<Incoming>) -> Result<Response<Body>, StatusCode> {
  let (mut parts, incoming) = req.into_parts();
  if parts.uri.authority().is_some()
    || parts.headers.get(header::HOST).is_none_or(|v| v != route.host.as_str())
    || parts.headers.contains_key(header::ORIGIN)
    || !matches!(parts.method, Method::POST | Method::GET)
  {
    return Err(StatusCode::FORBIDDEN);
  }
  let path = parts
    .uri
    .path()
    .strip_prefix(&route.prefix)
    .filter(|s| s.starts_with("/v1") && !s.contains("..") && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"/:._-".contains(&b)))
    .ok_or(StatusCode::FORBIDDEN)?;
  let mut target = format!("{}{path}", route.upstream);
  if let Some(query) = parts.uri.query() {
    target.push('?');
    target.push_str(query);
  }
  strip_hop_headers(&mut parts.headers);
  let encoding = parts.headers.get(header::CONTENT_ENCODING);
  let body = if parts.method == Method::POST
    && matches!(path, "/v1internal:streamGenerateContent" | "/v1internal:generateContent")
    && incoming.size_hint().upper().is_some_and(|n| n <= MAX_EDIT as u64)
    && encoding.is_none_or(|v| v == "gzip" || v == "identity")
  {
    let gzip = encoding.is_some_and(|v| v == "gzip");
    let raw = tokio::time::timeout(Duration::from_secs(30), Limited::new(incoming, MAX_EDIT).collect())
      .await
      .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
      .map_err(|_| StatusCode::BAD_REQUEST)?
      .to_bytes();
    let handlers = route.handlers.clone();
    let original = raw.clone();
    let edited = tokio::task::spawn_blocking(move || edit(&raw, gzip, &handlers)).await.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    match edited {
      Some(bytes) => {
        parts.headers.remove(header::CONTENT_ENCODING);
        parts.headers.remove(header::CONTENT_LENGTH);
        Body::from(bytes)
      }
      None => Body::from(original),
    }
  } else {
    Body::wrap(incoming)
  };
  let response =
    route.client.request(parts.method, target).headers(parts.headers).body(body).send().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
  // A redirect to another origin must never take the CLI's credentials off the pinned endpoint.
  if response.status().is_redirection() {
    return Err(StatusCode::BAD_GATEWAY);
  }
  let mut reply: Response<Body> = response.into();
  *reply.version_mut() = Version::HTTP_11;
  strip_hop_headers(reply.headers_mut());
  Ok(reply)
}

fn edit(raw: &[u8], gzip: bool, handlers: &HandlerBox) -> Option<Vec<u8>> {
  let mut inflated = Vec::new();
  let bytes = if gzip {
    flate2::read::MultiGzDecoder::new(raw).take(MAX_EDIT as u64 + 1).read_to_end(&mut inflated).ok()?;
    if inflated.len() > MAX_EDIT {
      return None;
    }
    inflated.as_slice()
  } else {
    raw
  };
  let mut value = serde_json::from_slice(bytes).ok()?;
  let handler = handlers.read().clone();
  if !handler.prepare_model_request(&mut value) {
    return None;
  }
  serde_json::to_vec(&value).ok()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::acp::session::handlers::SessionHandlers;
  use crate::acp::session::test_support::make_session;
  use serde_json::{Value, json};
  use std::io::Write;
  use tokio::time::timeout;

  #[test]
  fn defaults_off_respects_setting_and_env_overrides_and_keeps_custom_routes() {
    let def = super::super::registry::antigravity();
    let mut spec = super::super::spawn::spawn_spec(&def, "agy", ".", None, None);
    for key in [
      "GEMINI_API_KEY",
      "GOOGLE_API_KEY",
      "GOOGLE_APPLICATION_CREDENTIALS",
      "AGY_ADC_AUTH",
      "SSL_CERT_FILE",
      "SSL_CERT_DIR",
      "CLOUD_CODE_ENDPOINT",
      "GOOGLE_GEMINI_BASE_URL",
      SWITCH,
    ] {
      spec.env_set.insert(key.into(), String::new());
    }
    assert!(!eligible_with(&def, &spec, false));
    assert!(eligible_with(&def, &spec, true));
    for arg in ["--cloud_code_endpoint", "--cloud-code-endpoint=https://example.com", "--login"] {
      spec.args.push(arg.into());
      assert!(!eligible_with(&def, &spec, true));
      spec.args.pop();
    }
    spec.env_set.insert(SWITCH.into(), "0".into());
    assert!(!eligible_with(&def, &spec, true));
    spec.env_set.insert(SWITCH.into(), "1".into());
    assert!(eligible_with(&def, &spec, false));
    spec.env_set.insert("GOOGLE_GEMINI_BASE_URL".into(), "https://example.com".into());
    assert!(!eligible_with(&def, &spec, true));
  }

  #[test]
  fn supports_agy_1_6_1_and_newer_versions() {
    for old in [None, Some(""), Some("1.5.30"), Some("1.6.0"), Some("1.6.1-rc.1"), Some("not-semver")] {
      assert!(!version_supported(old), "expected unsupported: {old:?}");
    }
    for ok in ["1.6.1", "1.6.2", "1.6.4", "1.7.0", "2.0.0", "1.6.4-beta.1"] {
      assert!(version_supported(Some(ok)), "expected supported: {ok}");
    }
  }

  #[test]
  fn parses_cloud_code_endpoint_flag_and_rejects_untrusted_defaults() {
    let help = "Flags:\n  --cloud_code_endpoint             CCPA API URL (default https://daily-cloudcode-pa.googleapis.com)\n";
    assert_eq!(parse_endpoint_help(help).as_deref(), Some("https://daily-cloudcode-pa.googleapis.com"));
    let migrated = "  --cloud_code_endpoint   CCPA API URL (default https://cloudcode-pa.googleapis.com/)\n";
    assert_eq!(parse_endpoint_help(migrated).as_deref(), Some("https://cloudcode-pa.googleapis.com"));
    assert_eq!(parse_endpoint_help("  --cloud_code_endpoint   CCPA API URL\n").as_deref(), Some(UPSTREAM));
    assert_eq!(parse_endpoint_help("Flags:\n  --stdio   Use stdio\n"), None);
    assert_eq!(parse_endpoint_help("  --cloud_code_endpoint_extra   other\n"), None);
    for untrusted in [
      "  --cloud_code_endpoint  (default http://daily-cloudcode-pa.googleapis.com)",
      "  --cloud_code_endpoint  (default https://evil-googleapis.com)",
      "  --cloud_code_endpoint  (default https://daily-cloudcode-pa.googleapis.com@evil.com)",
      "  --cloud_code_endpoint  (default https://.googleapis.com)",
      "  --cloud_code_endpoint  (default https://daily-cloudcode-pa.googleapis.com/custom)",
    ] {
      assert_eq!(parse_endpoint_help(untrusted), None, "{untrusted}");
    }
  }

  #[tokio::test]
  async fn loopback_forwards_only_its_own_calls_and_releases_connections_on_exit() {
    let id = "10000000-0000-4000-8000-000000000001";
    let (_dir, session) = make_session(json!({
      "id":"branch", "agent":"antigravity","cwd":"/tmp","acpSessionId":id,"turns":[], "updatedAt":"2026-01-01T00:00:00Z",
      "controls":{"modes":[],"options":[]},"commands":[]
    }));
    let handlers: HandlerBox = Arc::new(parking_lot::RwLock::new(Arc::new(SessionHandlers {
      session: Arc::downgrade(&session),
      gen_id: session.core.lock().proc_gen,
      quota_account: None,
    })));
    let upstream = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let client = http_client().unwrap().timeout(Duration::from_secs(5)).build().unwrap();
    let route = Arc::new(Route {
      client: client.clone(),
      host: addr.to_string(),
      prefix: "/secret".into(),
      handlers,
      upstream: format!("http://{}", upstream.local_addr().unwrap()),
    });
    let (close, rx) = oneshot::channel();
    let endpoint = tokio::spawn(serve(listener, route, rx));
    let url = format!("http://{addr}/secret/v1internal:streamGenerateContent?alt=sse");
    for forbidden in [
      client.post(url.replace("secret", "other")),
      client.post(&url).header("Origin", "https://example.com"),
      client.post(&url).header("Host", "example.com"),
      client.post(url.replace("v1internal", "outside")),
    ] {
      assert_eq!(forbidden.send().await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    let mock = tokio::spawn(async move {
      let (socket, _) = upstream.accept().await.unwrap();
      let service = service_fn(|req: Request<Incoming>| async move {
        assert_eq!(req.uri(), "/v1internal:streamGenerateContent?alt=sse");
        assert_eq!(req.headers()["authorization"], "Bearer test");
        assert!(!req.headers().contains_key("content-encoding"));
        let bytes = req.into_body().collect().await.unwrap().to_bytes();
        let mut result = Response::new(Body::from(bytes));
        *result.status_mut() = StatusCode::TOO_MANY_REQUESTS;
        result.headers_mut().insert("retry-after", "5".parse().unwrap());
        Ok::<_, Infallible>(result)
      });
      http1::Builder::new().keep_alive(false).serve_connection(TokioIo::new(socket), service).await.unwrap();
      // A second, unfinished event stream has to reach the caller before EOF. Reaping the child must
      // also disconnect that in-flight upstream, even if the client still holds its response open.
      use tokio::io::{AsyncReadExt, AsyncWriteExt};
      let (mut stream, _) = upstream.accept().await.unwrap();
      let mut request = Vec::new();
      while !request.ends_with(b"\r\n\r\n") {
        request.push(stream.read_u8().await.unwrap());
      }
      stream
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n9\r\ndata: a\n\n\r\n")
        .await
        .unwrap();
      assert_eq!(stream.read(&mut [0u8; 1]).await.unwrap(), 0);
    });
    let dir = if cfg!(windows) { "C:\\Users\\dev\\brain\\" } else { "/Users/dev/brain/" };
    let wire = json!({"requestType":"agent","model":"gemini-4-neon-high","request":{
      "systemInstruction":{"parts":[{"text":format!("Conversation ID: {id}\nArtifact Directory Path: {dir}{id}")}]},
      "contents":[{"role":"user","parts":[{"text":"original"}]}]
    }});
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gzip.write_all(wire.to_string().as_bytes()).unwrap();
    let response =
      client.post(&url).bearer_auth("test").header("content-encoding", "gzip").body(gzip.finish().unwrap()).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()["retry-after"], "5");
    let edited: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(edited["request"]["contents"][0]["parts"][0]["text"], "original");
    assert!(edited["request"]["contents"][0]["parts"][1]["text"].as_str().unwrap().contains(id));
    let rec = session.to_record();
    assert_eq!(rec.agy_anchors[0].session_id, id);
    let mut stream = client.get(&url).send().await.unwrap();
    assert_eq!(stream.chunk().await.unwrap().unwrap(), "data: a\n\n");
    drop(close);
    timeout(Duration::from_secs(2), endpoint).await.unwrap().unwrap();
    timeout(Duration::from_secs(2), mock).await.unwrap().unwrap();
    assert!(tokio::net::TcpStream::connect(addr).await.is_err());
  }
}
