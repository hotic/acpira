//! The language packs: which languages each covers, where its file comes from, and the folder every shell of this machine
//! shares (`<ACPIRA_HOME>/models/asr/`).
//!
//! The digests are compiled in, not read from a signed manifest: a pack only fits the recognizer it is built with, so a
//! new pack always comes with a new build, whose own signature covers these lines. Whatever source answers is checked
//! against them (`scripts/release/voice-models.mjs` publishes the files)

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// The commit of dkaraush/tinyasr the files are taken from, at `models/<name>`
pub const REVISION: &str = "c2e03f26442ab2e4b9e14c3919a85eede2f86d84";
/// The release (and mirror folder) holding this set of files. Never reused for other bytes: a new set gets a new number
pub const RELEASE: &str = "voice-models-1";

/// One file as published: gzip on the wire, unpacked on disk
#[derive(Debug, PartialEq, Eq)]
pub struct Packed {
  pub name: &'static str,
  /// Of the .gz: its size and SHA-256
  pub size: u64,
  pub sha256: &'static str,
  /// The size once unpacked
  pub unpacked: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Pack {
  pub id: &'static str,
  /// The recognizer's own language codes this pack is offered for
  pub langs: &'static [&'static str],
  /// Languages it also hears without being asked for them, a whole sentence or words in between (tried 2027-01-01;
  /// `fr-de` and `en-es-it-pt` hear nothing in English)
  pub also: &'static [&'static str],
  pub model: Packed,
}

/// Finds speech in the audio; every pack needs it
pub const VAD: Packed = Packed {
  name: "silero_vad.onnx.gz",
  size: 1_936_861,
  sha256: "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13",
  unpacked: 2_204_103,
};

/// A pack of several languages needs to be told which one is spoken: under another's name it writes nonsense or nothing
pub const PACKS: &[Pack] = &[
  Pack {
    id: "zh",
    langs: &["zh"],
    also: &["en"],
    model: Packed {
      name: "zh.tzf.gz",
      size: 37_248_441,
      sha256: "5c381dab6ed388ac485c957835e3fe0d67edaebf00c98163b0666dabab478eea",
      unpacked: 49_852_403,
    },
  },
  Pack {
    id: "en-ru-uk",
    langs: &["en", "ru", "uk"],
    also: &[],
    model: Packed {
      name: "en-ru-uk.tzf.gz",
      size: 33_400_935,
      sha256: "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53",
      unpacked: 38_257_705,
    },
  },
  Pack {
    id: "ja",
    langs: &["ja"],
    also: &["en"],
    model: Packed {
      name: "ja.tzf.gz",
      size: 38_764_152,
      sha256: "a45ae9ceefd835f445129186d305162ee40a2c7603b2c8bd762e4a51cbb303d7",
      unpacked: 43_302_166,
    },
  },
  Pack {
    id: "ko",
    langs: &["ko"],
    also: &["en"],
    model: Packed {
      name: "ko.tzf.gz",
      size: 37_771_646,
      sha256: "90628502ceb88b0d06f7d47a0d01f2a2c5be7ff5df940050c8a58837396a24f0",
      unpacked: 42_241_406,
    },
  },
  Pack {
    id: "fr-de",
    langs: &["fr", "de"],
    also: &[],
    model: Packed {
      name: "fr-de.tzf.gz",
      size: 32_274_593,
      sha256: "bad824503ae2250abab9004e36e863746e540209e01200a2294314e185a6b226",
      unpacked: 37_013_290,
    },
  },
  Pack {
    id: "en-es-it-pt",
    langs: &["es", "it", "pt"],
    also: &[],
    model: Packed {
      name: "en-es-it-pt.tzf.gz",
      size: 32_201_841,
      sha256: "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20",
      unpacked: 36_923_569,
    },
  },
];

pub fn by_id(id: &str) -> Option<&'static Pack> {
  PACKS.iter().find(|p| p.id == id)
}

pub fn for_lang(lang: &str) -> Option<&'static Pack> {
  PACKS.iter().find(|p| p.langs.contains(&lang))
}

/// Where a published file can be fetched, the first source first: the mirror (reachable where GitHub is slow or
/// blocked, and a person waits for this download), the project's release, the model author's repository at `REVISION`
pub fn sources() -> [String; 3] {
  [
    format!("https://dl.acpira.com/releases/download/{RELEASE}/"),
    format!("https://github.com/hotic/acpira/releases/download/{RELEASE}/"),
    format!("https://raw.githubusercontent.com/dkaraush/tinyasr/{REVISION}/models/"),
  ]
}

/// The folder the packs are kept in
#[derive(Debug, Clone)]
pub struct Store {
  dir: PathBuf,
}

impl Store {
  pub fn new(dir: impl Into<PathBuf>) -> Store {
    Store { dir: dir.into() }
  }

  /// The one folder of a data root
  pub fn of_home(home: &Path) -> Store {
    Store::new(home.join("models").join("asr"))
  }

  pub fn dir(&self) -> &Path {
    &self.dir
  }

  /// A file's place, its digest in the name: a build with other models keeps its own beside this one's
  pub fn path(&self, file: &Packed) -> PathBuf {
    let name = file.name.trim_end_matches(".gz");
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "bin"));
    let mark: String = file.sha256.chars().take(8).collect();
    self.dir.join(format!("{stem}-{mark}.{ext}"))
  }

  /// Where its download is written until `accept`
  pub fn download_path(&self, file: &Packed) -> PathBuf {
    let mark: String = file.sha256.chars().take(8).collect();
    self.dir.join(format!("{mark}-{}", file.name))
  }

  pub fn has(&self, file: &Packed) -> bool {
    fs::metadata(self.path(file)).is_ok_and(|m| m.is_file() && m.len() == file.unpacked)
  }

  pub fn installed(&self, pack: &Pack) -> bool {
    self.has(&pack.model) && self.has(&VAD)
  }

  /// Whether a dictation can be heard at all
  pub fn any(&self) -> bool {
    PACKS.iter().any(|p| self.installed(p))
  }

  /// What a pack still needs, the small shared file first
  pub fn missing(&self, pack: &'static Pack) -> Vec<&'static Packed> {
    [&VAD, &pack.model].into_iter().filter(|f| !self.has(f)).collect()
  }

  /// Checks a downloaded .gz against its digest and unpacks it into place; the download goes either way
  pub fn accept(&self, gz: &Path, file: &Packed) -> Result<(), String> {
    let done = self.unpack(gz, file);
    let _ = fs::remove_file(gz);
    done
  }

  fn unpack(&self, gz: &Path, file: &Packed) -> Result<(), String> {
    let wrap = |e: io::Error| format!("{}: {e}", file.name);
    let mut hash = Sha256::new();
    io::copy(&mut File::open(gz).map_err(wrap)?, &mut hash).map_err(wrap)?;
    let sha: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if sha != file.sha256 {
      return Err(format!("{}: SHA-256 {sha} is not the expected one", file.name));
    }
    let to = self.path(file);
    let tmp = to.with_extension(format!("tmp-{}", std::process::id()));
    let written = (|| {
      let mut out = BufWriter::new(File::create(&tmp)?);
      let n = io::copy(&mut flate2::read::GzDecoder::new(BufReader::new(File::open(gz)?)).take(file.unpacked + 1), &mut out)?;
      out.flush()?;
      out.get_ref().sync_all()?;
      Ok(n)
    })()
    .map_err(wrap);
    match written {
      Ok(n) if n == file.unpacked => fs::rename(&tmp, &to).map_err(wrap),
      other => {
        let _ = fs::remove_file(&tmp);
        Err(other.err().unwrap_or_else(|| format!("{}: unpacked to an unexpected size", file.name)))
      }
    }
  }

  /// Deletes a pack, and the shared file with the last one
  pub fn remove(&self, pack: &Pack) -> io::Result<()> {
    let gone = |file: &Packed| match fs::remove_file(self.path(file)) {
      Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
      _ => Ok(()),
    };
    gone(&pack.model)?;
    if PACKS.iter().any(|p| self.has(&p.model)) { Ok(()) } else { gone(&VAD) }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn packed(body: &[u8]) -> (Vec<u8>, Packed) {
    let mut gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
    gz.write_all(body).unwrap();
    let gz = gz.finish().unwrap();
    let sha: String = Sha256::digest(&gz).iter().map(|b| format!("{b:02x}")).collect();
    let file = Packed { name: "t.tzf.gz", size: gz.len() as u64, sha256: Box::leak(sha.into_boxed_str()), unpacked: body.len() as u64 };
    (gz, file)
  }

  #[test]
  fn every_interface_language_has_a_pack() {
    for lang in ["en", "zh", "ja", "ko", "es", "de", "fr", "ru"] {
      assert!(for_lang(lang).is_some(), "{lang}");
    }
    assert_eq!(for_lang("en").map(|p| p.id), Some("en-ru-uk"));
    assert!(PACKS.iter().all(|p| p.model.sha256.len() == 64 && by_id(p.id) == Some(p)));
  }

  #[test]
  fn a_download_is_unpacked_only_when_its_digest_matches() {
    let d = tempfile::tempdir().unwrap();
    let store = Store::new(d.path());
    let (gz, file) = packed(&[7; 5000]);
    let from = store.download_path(&file);
    fs::write(&from, &gz).unwrap();
    store.accept(&from, &file).unwrap();
    assert!(store.has(&file) && !from.exists());
    assert_eq!(fs::read(store.path(&file)).unwrap(), [7; 5000]);

    fs::remove_file(store.path(&file)).unwrap();
    let (other, _) = packed(&[8; 5000]);
    fs::write(&from, other).unwrap();
    assert!(store.accept(&from, &file).unwrap_err().contains("SHA-256"));
    assert!(!store.has(&file) && !from.exists());
    assert_eq!(fs::read_dir(d.path()).unwrap().count(), 0, "nothing half written stays");
  }
}
