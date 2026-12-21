//! Media the file viewer shows from a file on disk rather than as text. Mirror of `packages/ui/panel/files.tsx`
//! `mediaKind`; the desktop `/file` route and SCM's commit media both use this one table.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaKind {
  Image,
  Video,
  Audio,
  Pdf,
}

impl MediaKind {
  pub fn as_str(self) -> &'static str {
    match self {
      MediaKind::Image => "image",
      MediaKind::Video => "video",
      MediaKind::Audio => "audio",
      MediaKind::Pdf => "pdf",
    }
  }
}

/// The viewer kind of a file name, from its extension. SVG stays text, previewed from its source as an inert data image
pub fn media_kind(name: &str) -> Option<MediaKind> {
  let tail = name.rsplit(['/', '\\']).next().unwrap_or(name);
  let ext = tail.rsplit_once('.')?.1.to_ascii_lowercase();
  match ext.as_str() {
    "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "bmp" | "ico" | "tif" | "tiff" | "heic" | "heif" => Some(MediaKind::Image),
    "mp4" | "m4v" | "mov" | "webm" | "ogv" => Some(MediaKind::Video),
    "mp3" | "wav" | "m4a" | "aac" | "flac" | "ogg" | "oga" | "opus" => Some(MediaKind::Audio),
    "pdf" => Some(MediaKind::Pdf),
    _ => None,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_viewer_knows_the_same_formats_on_both_sides() {
    for (name, kind) in [
      ("a/shot.PNG", MediaKind::Image),
      ("clip.mp4", MediaKind::Video),
      ("tone.mp3", MediaKind::Audio),
      ("doc.pdf", MediaKind::Pdf),
    ] {
      assert_eq!(media_kind(name), Some(kind), "{name}");
    }
    for name in ["a.svg", "code.ts", "no-extension", "archive.zip"] {
      assert_eq!(media_kind(name), None, "{name}");
    }
  }
}
