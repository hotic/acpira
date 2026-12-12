//! Safari form edits. A posted keystroke can bring Safari forward; WebKit's range edit reaches the DOM field itself.

use super::ax::{Elem, Value};
use crate::apps::App;
use crate::core::Scene;
use core_foundation::string::CFString;
use core_foundation_sys::base::CFRange;

pub fn is_safari(app: &App) -> bool {
  matches!(app.bundle.as_str(), "com.apple.Safari" | "com.apple.SafariTechnologyPreview")
}

fn attr(elem: &Elem, name: &'static str) -> Option<Value> {
  elem.get(&CFString::from_static_string(name))
}

fn text_field(elem: &Elem) -> bool {
  matches!(attr(elem, "AXRole"), Some(Value::Text(role)) if matches!(role.as_str(), "AXTextField" | "AXTextArea" | "AXComboBox" | "AXSearchField" | "AXSecureTextField"))
}

pub fn field(scene: &Scene<Elem>, app: &Elem, on: Option<&str>) -> Result<Elem, String> {
  let window = &scene.target.window().ok_or("a background edit needs a window")?.elem;
  if let Some(reference) = on {
    let elem = scene.elem(reference)?;
    return (elem.in_window(window) && text_field(elem))
      .then(|| elem.clone())
      .ok_or_else(|| format!("{reference} is not a text field in this window; observe it again"));
  }
  if let Some(Value::Elems(focus)) = attr(app, "AXFocusedUIElement")
    && let Some(elem) = focus.into_iter().next()
    && elem.in_window(window)
    && text_field(&elem)
  {
    return Ok(elem);
  }
  // Behind another app WebKit can leave AXFocusedUIElement empty even though the DOM field reports AXFocused.
  // The outline predates this batch's clicks: consult the live flags, never its cached focus or the last click.
  let mut focused = scene
    .rows
    .unwrap_or_default()
    .iter()
    .filter(|row| row.reference.starts_with('t'))
    .filter_map(|row| scene.elem(&row.reference).ok())
    .filter(|elem| matches!(attr(elem, "AXFocused"), Some(Value::Bool(true))) && elem.in_window(window));
  if let Some(elem) = focused.next()
    && focused.next().is_none()
  {
    return Ok(elem.clone());
  }
  Err("Safari has no identifiable focused text field in this window; use type or set with the field's ref".into())
}

fn edit_range(value: &str, selection: Option<CFRange>, whole: bool) -> Result<CFRange, String> {
  let len = value.encode_utf16().count() as isize;
  if whole || len == 0 {
    return Ok(CFRange::init(0, len));
  }
  selection
    .filter(|r| r.location >= 0 && r.length >= 0 && r.location.checked_add(r.length).is_some_and(|end| end <= len))
    .ok_or_else(|| "Safari does not report a caret in this field; use set with its whole value".to_string())
}

pub fn edit(elem: &Elem, text: &str, whole: bool) -> Result<(), String> {
  let Some(Value::Text(value)) = attr(elem, "AXValue") else {
    return Err("Safari does not expose the field's text for a background edit".into());
  };
  let selection = if whole || value.is_empty() {
    None
  } else {
    match attr(elem, "AXSelectedTextRange") {
      Some(Value::Range(range)) => Some(range),
      _ => None,
    }
  };
  elem.replace_text(edit_range(&value, selection, whole)?, text)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn uses_webkits_utf16_range_without_guessing_a_missing_caret() {
    // A supplementary-plane code point occupies two UTF-16 units.
    let sample = "a\u{10000}b";
    assert_eq!(edit_range(sample, None, true).unwrap(), CFRange::init(0, 4));
    assert_eq!(edit_range("", None, false).unwrap(), CFRange::init(0, 0));
    assert_eq!(edit_range(sample, Some(CFRange::init(1, 2)), false).unwrap(), CFRange::init(1, 2));
    for bad in [None, Some(CFRange::init(-1, 0)), Some(CFRange::init(4, 1)), Some(CFRange::init(isize::MAX, 1))] {
      assert!(edit_range(sample, bad, false).is_err());
    }
  }
}
