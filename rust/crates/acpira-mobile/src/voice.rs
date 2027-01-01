//! Offline speech recognition for the phone's own microphone (acpira-voice). The app records, downloads and shows; this
//! side knows the language packs, checks and unpacks what was downloaded, and turns audio into text

use std::path::Path;
use std::sync::Arc;

use acpira_voice::packs::{self, PACKS, Packed, Store, VAD};
use acpira_voice::take::{Heard, Take, TakeOpts, Voice};
use parking_lot::Mutex;
use tokio::sync::mpsc;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct VoicePackInfo {
  pub id: String,
  /// The languages it is chosen for, as two-letter codes
  pub langs: Vec<String>,
  /// Languages it hears in between without being asked
  pub also: Vec<String>,
  /// What a first download fetches
  pub bytes: u64,
  pub installed: bool,
}

/// One file a pack still needs
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct VoiceFile {
  pub name: String,
  pub bytes: u64,
  /// Where it can be fetched, the first source first
  pub urls: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct VoiceOptions {
  pub pack: String,
  /// One of the pack's languages
  pub lang: String,
  /// Chinese comes out in Simplified characters
  pub simplified: bool,
  /// The microphone's sample rate
  pub rate: u32,
  /// Names and terms to lean towards
  pub words: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum VoiceHeard {
  /// Everything said so far
  Text { text: String },
  /// After `stop`: the final text came before this
  Done,
  Failed { message: String },
}

#[derive(Debug, Clone, uniffi::Error)]
pub enum VoiceError {
  Failed { message: String },
}

impl std::fmt::Display for VoiceError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let VoiceError::Failed { message } = self;
    f.write_str(message)
  }
}

impl std::error::Error for VoiceError {}

fn failed(message: impl std::fmt::Display) -> VoiceError {
  VoiceError::Failed { message: message.to_string() }
}

fn pack(id: &str) -> Result<&'static packs::Pack, VoiceError> {
  packs::by_id(id).ok_or_else(|| failed(format!("unknown voice pack {id}")))
}

/// The language packs in one folder of the app
#[derive(uniffi::Object)]
pub struct VoicePacks {
  store: Store,
}

#[uniffi::export]
impl VoicePacks {
  #[uniffi::constructor]
  pub fn new(dir: String) -> Arc<VoicePacks> {
    Arc::new(VoicePacks { store: Store::new(dir) })
  }

  pub fn list(&self) -> Vec<VoicePackInfo> {
    let owned = |codes: &[&str]| codes.iter().map(|c| (*c).to_owned()).collect();
    PACKS
      .iter()
      .map(|p| VoicePackInfo {
        id: p.id.into(),
        langs: owned(p.langs),
        also: owned(p.also),
        bytes: p.model.size + VAD.size,
        installed: self.store.installed(p),
      })
      .collect()
  }

  /// What a pack still needs, in the order to fetch it
  pub fn missing(&self, id: String) -> Result<Vec<VoiceFile>, VoiceError> {
    let urls = |f: &Packed| packs::sources().iter().map(|root| format!("{root}{}", f.name)).collect();
    Ok(self.store.missing(pack(&id)?).into_iter().map(|f| VoiceFile { name: f.name.into(), bytes: f.size, urls: urls(f) }).collect())
  }

  /// Checks the download at `path` against the digest this build was made with and unpacks it into the folder. The
  /// download is gone afterwards either way. Takes a moment: never on the main thread
  pub fn accept(&self, name: String, path: String) -> Result<(), VoiceError> {
    let file = std::iter::once(&VAD).chain(PACKS.iter().map(|p| &p.model)).find(|f| f.name == name).ok_or_else(|| failed(format!("unknown file {name}")))?;
    std::fs::create_dir_all(self.store.dir()).map_err(failed)?;
    self.store.accept(Path::new(&path), file).map_err(failed)
  }

  pub fn remove(&self, id: String) -> Result<(), VoiceError> {
    self.store.remove(pack(&id)?).map_err(failed)
  }

  /// Starts a take. The models are read on its own thread for this take alone, so their memory (~80 MB) goes with it;
  /// audio pushed meanwhile waits for them
  pub fn listen(&self, options: VoiceOptions) -> Result<Arc<VoiceTake>, VoiceError> {
    let pack = pack(&options.pack)?;
    let store = self.store.clone();
    let (tx, rx) = mpsc::unbounded_channel();
    let take = Take::start(
      TakeOpts { rate: options.rate, lang: options.lang, simplified: options.simplified, words: options.words, low_cpu: true },
      move || Voice::load(&store, pack).map(Arc::new),
      move |h| {
        let _ = tx.send(match h {
          Heard::Text(text) => VoiceHeard::Text { text },
          Heard::Done => VoiceHeard::Done,
          Heard::Failed(message) => VoiceHeard::Failed { message },
        });
      },
    );
    Ok(Arc::new(VoiceTake { take: Mutex::new(Some(take)), heard: tokio::sync::Mutex::new(rx) }))
  }
}

/// One recording becoming text
#[derive(uniffi::Object)]
pub struct VoiceTake {
  take: Mutex<Option<Take>>,
  heard: tokio::sync::Mutex<mpsc::UnboundedReceiver<VoiceHeard>>,
}

#[uniffi::export]
impl VoiceTake {
  /// Mono samples at the rate the take started with; returns at once
  pub fn push(&self, samples: Vec<f32>) {
    if let Some(t) = self.take.lock().as_ref() {
      t.push(samples);
    }
  }

  /// No more audio: the last words follow, then `Done`
  pub fn stop(&self) {
    if let Some(t) = self.take.lock().as_ref() {
      t.stop();
    }
  }

  /// Ends without another word
  pub fn cancel(&self) {
    *self.take.lock() = None;
  }

  /// What was heard next; `None` once the take is over
  pub async fn next(&self) -> Option<VoiceHeard> {
    self.heard.lock().await.recv().await
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn options(pack: &str) -> VoiceOptions {
    VoiceOptions { pack: pack.into(), lang: "zh".into(), simplified: true, rate: 48_000, words: vec![] }
  }

  #[test]
  fn an_empty_folder_lists_every_pack_and_what_it_needs() {
    let d = tempfile::tempdir().unwrap();
    let packs = VoicePacks::new(d.path().join("voice").to_string_lossy().into());
    let list = packs.list();
    assert!(list.len() == PACKS.len() && list.iter().all(|p| !p.installed));
    let files = packs.missing("zh".into()).unwrap();
    assert_eq!(files.iter().map(|f| f.bytes).sum::<u64>(), list[0].bytes);
    assert!(files.iter().all(|f| f.urls.len() > 1 && f.urls.iter().all(|u| u.starts_with("https://") && u.ends_with(&f.name))));
    assert!(packs.missing("xx".into()).is_err());
  }

  #[test]
  fn a_download_with_other_bytes_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let packs = VoicePacks::new(d.path().join("voice").to_string_lossy().into());
    let gz = d.path().join("download");
    std::fs::write(&gz, b"not a pack").unwrap();
    assert!(packs.accept("zh.tzf.gz".into(), gz.to_string_lossy().into()).is_err());
    assert!(!gz.exists() && !packs.list()[0].installed);
  }

  #[tokio::test]
  async fn a_take_ends_once_however_it_ends() {
    let d = tempfile::tempdir().unwrap();
    let packs = VoicePacks::new(d.path().to_string_lossy().into());
    // No models in the folder
    let take = packs.listen(options("zh")).unwrap();
    take.push(vec![0.0; 480]);
    assert!(matches!(take.next().await, Some(VoiceHeard::Failed { .. })));
    assert_eq!(take.next().await, None);
    let dropped = packs.listen(options("zh")).unwrap();
    dropped.cancel();
    dropped.push(vec![0.0; 480]);
    while let Some(h) = dropped.next().await {
      assert!(matches!(h, VoiceHeard::Failed { .. }));
    }
  }
}
