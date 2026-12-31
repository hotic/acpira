//! The overlay's pixels: the agent's pointer, which every system shows from this one bitmap, and for a system that
//! gives the driver a bitmap to fill instead of layers (Windows) the white frame around the window the agent works in
//! and the click ripple. Sizes are in the points macOS draws the frame and ripple with (`mac/overlay.rs`), times
//! `scale`.
//!
//! Shapes are drawn from their distance fields, so edges come out smooth without a rasterizer. Pixels are
//! premultiplied `0xAARRGGBB`, the layout of a 32-bit device-independent bitmap.

use std::cell::RefCell;

/// The frame is white with a soft white glow, over a thin dark rim that keeps it visible on a light desktop.
const FRAME_COLOR: (f64, f64, f64) = (1.0, 1.0, 1.0);
const FRAME_LINE: f64 = 2.5;
/// How far the dark rim shows on each side of the white line.
const FRAME_RIM: f64 = 0.5;
const FRAME_GLOW: f64 = 7.0;
/// The frame sits this far outside the window edge.
const FRAME_OUTSET: f64 = 2.0;
/// Room around the window for the line and its glow.
pub const FRAME_MARGIN: f64 = 16.0;

/// The agent's pointer is an arrow without a tail, standing like the system's (left edge upright) and smaller, so it
/// is not taken for the user's own: near black, lit from the top left, with a white edge. Its corners, tip first, in a
/// y-down space with the tip at the origin, each with the radius it is rounded by.
const POINTER_CORNERS: [((f64, f64), f64); 4] = [((0.0, 0.0), 0.9), ((0.0, 17.4), 2.1), ((4.9, 13.3), 1.3), ((12.9, 13.3), 2.1)];
/// Straight pieces each rounded corner is cut into.
const CORNER_STEPS: usize = 6;
/// The fill's colours along `POINTER_SHADE` from the tip: where on it (0 to 1), then the colour.
const POINTER_FILL: [(f64, (f64, f64, f64)); 3] = [(0.0, (0.227, 0.227, 0.251)), (0.55, (0.09, 0.09, 0.102)), (1.0, (0.035, 0.035, 0.043))];
const POINTER_SHADE: (f64, f64) = (9.0, 17.4);
const POINTER_EDGE: (f64, f64, f64) = (1.0, 1.0, 1.0);
const POINTER_LINE: f64 = 1.7;
/// How far a dark hairline shows outside the white edge, which keeps the pointer's outline on a white window.
const POINTER_RIM: f64 = 0.5;
/// The pointer's two shadows, a tight one that seats it and a wide one that lifts it: how far below, the blur's
/// standard deviation, the strength.
const POINTER_SHADOWS: [(f64, f64, f64); 2] = [(4.0, 4.0, 0.28), (1.0, 0.9, 0.4)];
/// The pointer's bitmap and where the tip is in it: room for the ripple around the tip and the shadows below.
pub const POINTER_SIZE: (f64, f64) = (60.0, 60.0);
pub const POINTER_TIP: (f64, f64) = (24.0, 24.0);
const RIPPLE_RADIUS: f64 = 9.0;

#[derive(Clone)]
pub struct Bitmap {
  pub width: usize,
  pub height: usize,
  pub pixels: Vec<u32>,
}

impl Bitmap {
  fn new(width: usize, height: usize) -> Bitmap {
    Bitmap { width, height, pixels: vec![0; width * height] }
  }

  /// Lays a colour over one pixel; `alpha` is 0 to 1.
  fn over(&mut self, x: usize, y: usize, color: (f64, f64, f64), alpha: f64) {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.0 {
      return;
    }
    let Some(pixel) = self.pixels.get_mut(y * self.width + x) else { return };
    let channel = |shift: u32| f64::from((*pixel >> shift) & 0xFF) / 255.0;
    let (a, r, g, b) = (channel(24), channel(16), channel(8), channel(0));
    let keep = 1.0 - alpha;
    let byte = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u32;
    *pixel = byte(alpha + a * keep) << 24 | byte(color.0 * alpha + r * keep) << 16 | byte(color.1 * alpha + g * keep) << 8 | byte(color.2 * alpha + b * keep);
  }

  /// Lays a bitmap of the same size over this one.
  fn cover_with(&mut self, top: &Bitmap) {
    for (under, over) in self.pixels.iter_mut().zip(&top.pixels) {
      let keep = 255 - (over >> 24);
      let channel = |shift: u32| (((over >> shift) & 0xFF) + ((*under >> shift) & 0xFF) * keep / 255).min(255) << shift;
      *under = channel(24) | channel(16) | channel(8) | channel(0);
    }
  }
}

/// How much of a pixel a shape covers, from the pixel centre's distance to the shape's edge (negative inside).
fn cover(distance: f64) -> f64 {
  (0.5 - distance).clamp(0.0, 1.0)
}

/// A soft falloff over `radius`, for glows and shadows.
fn soft(distance: f64, radius: f64) -> f64 {
  let t = (distance / radius).clamp(0.0, 1.0);
  (1.0 - t) * (1.0 - t)
}

/// How much of a shadow blurred by `deviation` falls at `distance` from the edge of what casts it: half at the edge,
/// all of it two deviations inside, none two outside.
fn blurred(distance: f64, deviation: f64) -> f64 {
  let t = (0.5 - distance / (4.0 * deviation)).clamp(0.0, 1.0);
  t * t * (3.0 - 2.0 * t)
}

/// Distance from a point to a rounded rectangle centred on the origin (negative inside).
fn rounded_box(x: f64, y: f64, half: (f64, f64), radius: f64) -> f64 {
  let (qx, qy) = (x.abs() - half.0 + radius, y.abs() - half.1 + radius);
  qx.max(qy).min(0.0) + (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() - radius
}

/// The frame for a window of `window` pixels with corners of `radius` points. The bitmap is larger than the window by
/// `FRAME_MARGIN` points on every side.
pub fn frame(window: (usize, usize), radius: f64, scale: f64) -> Bitmap {
  let margin = (FRAME_MARGIN * scale).ceil();
  let (width, height) = (window.0 + 2 * margin as usize, window.1 + 2 * margin as usize);
  let mut bitmap = Bitmap::new(width, height);
  let outset = FRAME_OUTSET * scale;
  let half = (window.0 as f64 / 2.0 + outset, window.1 as f64 / 2.0 + outset);
  let radius = ((radius + FRAME_OUTSET) * scale).min(half.0).min(half.1);
  let (line, glow) = (FRAME_LINE * scale / 2.0, FRAME_GLOW * scale);
  // Only a band along the edges holds anything: the middle of a large window is never visited.
  let band = (margin + outset + radius + glow).ceil() as usize + 1;
  for y in 0..height {
    let edge_row = y < band || y + band >= height;
    let mut x = 0;
    while x < width {
      if !edge_row && x == band && width > 2 * band {
        x = width - band;
      }
      let distance = rounded_box(x as f64 + 0.5 - width as f64 / 2.0, y as f64 + 0.5 - height as f64 / 2.0, half, radius).abs();
      bitmap.over(x, y, FRAME_COLOR, 0.5 * soft(distance - line, glow));
      bitmap.over(x, y, (0.0, 0.0, 0.0), 0.28 * cover(distance - line - FRAME_RIM * scale));
      bitmap.over(x, y, FRAME_COLOR, 0.95 * cover(distance - line));
      x += 1;
    }
  }
  bitmap
}

/// Distance from a point to a closed polygon (negative inside).
fn polygon(x: f64, y: f64, points: &[(f64, f64)]) -> f64 {
  let mut nearest = f64::MAX;
  let mut inside = false;
  for (index, a) in points.iter().enumerate() {
    let b = points[(index + 1) % points.len()];
    let (ex, ey) = (b.0 - a.0, b.1 - a.1);
    let (px, py) = (x - a.0, y - a.1);
    let t = ((px * ex + py * ey) / (ex * ex + ey * ey)).clamp(0.0, 1.0);
    nearest = nearest.min(((px - ex * t).powi(2) + (py - ey * t).powi(2)).sqrt());
    if (a.1 > y) != (b.1 > y) && x < a.0 + (y - a.1) / ey * ex {
      inside = !inside;
    }
  }
  if inside { -nearest } else { nearest }
}

/// The pointer's outline: `POINTER_CORNERS` with each corner cut by an arc of its radius, as straight pieces.
fn outline() -> Vec<(f64, f64)> {
  let count = POINTER_CORNERS.len();
  let mut points = Vec::with_capacity(count * (CORNER_STEPS + 1));
  for (index, (corner, radius)) in POINTER_CORNERS.into_iter().enumerate() {
    // Unit vectors from the corner along its two edges, and how long those edges are.
    let toward = |other: (f64, f64)| {
      let (dx, dy) = (other.0 - corner.0, other.1 - corner.1);
      let length = dx.hypot(dy);
      ((dx / length, dy / length), length)
    };
    let (back, back_length) = toward(POINTER_CORNERS[(index + count - 1) % count].0);
    let (ahead, ahead_length) = toward(POINTER_CORNERS[(index + 1) % count].0);
    let half = (back.0 * ahead.0 + back.1 * ahead.1).clamp(-1.0, 1.0).acos() / 2.0;
    // The arc leaves each edge this far from the corner; never more than about half of a short edge.
    let cut = (radius / half.tan()).min(back_length * 0.48).min(ahead_length * 0.48);
    let radius = cut * half.tan();
    let between = (back.0 + ahead.0).hypot(back.1 + ahead.1);
    let reach = radius / half.sin() / between;
    let center = (corner.0 + (back.0 + ahead.0) * reach, corner.1 + (back.1 + ahead.1) * reach);
    let from = (corner.1 + back.1 * cut - center.1).atan2(corner.0 + back.0 * cut - center.0);
    let to = (corner.1 + ahead.1 * cut - center.1).atan2(corner.0 + ahead.0 * cut - center.0);
    // The short way round.
    let turn = (to - from + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
    for step in 0..=CORNER_STEPS {
      let angle = from + turn * step as f64 / CORNER_STEPS as f64;
      points.push((center.0 + radius * angle.cos(), center.1 + radius * angle.sin()));
    }
  }
  points
}

/// The fill's colour at a point of the pointer.
fn fill(x: f64, y: f64) -> (f64, f64, f64) {
  let along = ((x * POINTER_SHADE.0 + y * POINTER_SHADE.1) / (POINTER_SHADE.0.powi(2) + POINTER_SHADE.1.powi(2))).clamp(0.0, 1.0);
  let mut from = POINTER_FILL[0];
  for to in POINTER_FILL {
    if along <= to.0 {
      let t = if to.0 > from.0 { (along - from.0) / (to.0 - from.0) } else { 0.0 };
      let mix = |a: f64, b: f64| a + (b - a) * t;
      return (mix(from.1.0, to.1.0), mix(from.1.1, to.1.1), mix(from.1.2, to.1.2));
    }
    from = to;
  }
  from.1
}

/// The pointer with its shadows and nothing else.
fn body(scale: f64) -> Bitmap {
  let size = ((POINTER_SIZE.0 * scale).ceil() as usize, (POINTER_SIZE.1 * scale).ceil() as usize);
  let mut bitmap = Bitmap::new(size.0, size.1);
  let outline = outline();
  let line = POINTER_LINE / 2.0;
  for y in 0..size.1 {
    for x in 0..size.0 {
      // In points, from the tip.
      let (px, py) = ((x as f64 + 0.5) / scale - POINTER_TIP.0, (y as f64 + 0.5) / scale - POINTER_TIP.1);
      for (below, deviation, strength) in POINTER_SHADOWS {
        bitmap.over(x, y, (0.0, 0.0, 0.0), strength * blurred(polygon(px, py - below, &outline) - line, deviation));
      }
      let distance = polygon(px, py, &outline);
      bitmap.over(x, y, (0.0, 0.0, 0.0), 0.34 * cover((distance.abs() - line - POINTER_RIM) * scale));
      bitmap.over(x, y, fill(px, py), cover(distance * scale));
      bitmap.over(x, y, POINTER_EDGE, cover((distance.abs() - line) * scale));
    }
  }
  bitmap
}

thread_local! {
  /// The pointer itself is the same picture on every frame of a ripple: drawn once for each scale the overlay's thread
  /// has used.
  static BODIES: RefCell<Vec<(u64, Bitmap)>> = const { RefCell::new(Vec::new()) };
}

/// The agent's pointer. `ripple` is how far a click's ring has grown, 0 to 1; `None` without a click.
pub fn pointer(scale: f64, ripple: Option<f64>) -> Bitmap {
  let body = BODIES.with_borrow_mut(|bodies| match bodies.iter().find(|(key, _)| *key == scale.to_bits()) {
    Some((_, body)) => body.clone(),
    None => {
      let body = body(scale);
      bodies.push((scale.to_bits(), body.clone()));
      body
    }
  });
  let Some(progress) = ripple else { return body };
  let progress = progress.clamp(0.0, 1.0);
  let mut bitmap = Bitmap::new(body.width, body.height);
  // The ring grows from half its size to a bit over twice, and fades as it goes.
  let grown = 0.5 + 1.7 * progress;
  let fade = 0.9 * (1.0 - progress);
  for y in 0..bitmap.height {
    for x in 0..bitmap.width {
      let (px, py) = ((x as f64 + 0.5) / scale - POINTER_TIP.0, (y as f64 + 0.5) / scale - POINTER_TIP.1);
      let ring = (px.hypot(py) - RIPPLE_RADIUS * grown).abs() - grown;
      // A shade under the white, so the ring reads on a light window too.
      bitmap.over(x, y, (0.0, 0.0, 0.0), 0.5 * fade * soft(ring.max(0.0), 2.5));
      bitmap.over(x, y, POINTER_EDGE, 0.95 * fade * cover(ring * scale));
    }
  }
  // The ring spreads out from under the tip: the pointer covers it.
  bitmap.cover_with(&body);
  bitmap
}

#[cfg(test)]
mod tests {
  use super::*;

  fn parts(pixel: u32) -> (u32, u32, u32, u32) {
    (pixel >> 24, (pixel >> 16) & 0xFF, (pixel >> 8) & 0xFF, pixel & 0xFF)
  }

  #[test]
  fn the_frame_is_a_white_line_around_an_empty_middle() {
    let bitmap = frame((400, 300), 10.0, 1.0);
    assert_eq!((bitmap.width, bitmap.height), (432, 332));
    let at = |x: usize, y: usize| parts(bitmap.pixels[y * bitmap.width + x]);
    // The line runs two points outside the window's edge, which is 16 pixels in.
    let (a, r, g, b) = at(216, 14);
    assert!(a > 230 && r > 220 && g > 220 && b > 220, "line pixel {:?}", (a, r, g, b));
    // Just outside it, the dark rim: opaque enough to show, darker than the line.
    let (a, r, _, _) = at(216, 12);
    assert!(a > 60 && r < 200, "rim pixel {:?}", (a, r));
    assert_eq!(at(216, 166), (0, 0, 0, 0));
    assert_eq!(at(60, 166), (0, 0, 0, 0));
    assert_eq!(at(0, 0), (0, 0, 0, 0));
    // Mirrored: the left edge matches the top.
    assert!(at(14, 166).0 > 230);
  }

  #[test]
  fn the_outline_rounds_every_corner_inside_its_corners() {
    let outline = outline();
    assert_eq!(outline.len(), POINTER_CORNERS.len() * (CORNER_STEPS + 1));
    let sharp: Vec<(f64, f64)> = POINTER_CORNERS.iter().map(|(corner, _)| *corner).collect();
    for point in &outline {
      // Rounding only takes from a corner that sticks out and barely fills the notch: an arc turning the wrong way
      // would bulge out of the sharp shape.
      let distance = polygon(point.0, point.1, &sharp);
      assert!(distance < 0.2 && distance > -1.0, "{point:?} is {distance} from the sharp shape");
    }
    // The tip is rounded back by less than two points, so a click still lands where it points.
    let tip = polygon(0.0, 0.0, &outline);
    assert!(tip > 0.5 && tip < 2.0, "tip is {tip} from the outline");
  }

  #[test]
  fn the_pointer_is_black_with_a_white_edge() {
    let bitmap = pointer(2.0, None);
    assert_eq!((bitmap.width, bitmap.height), (120, 120));
    let at = |x: f64, y: f64| parts(bitmap.pixels[((POINTER_TIP.1 + y) * 2.0) as usize * bitmap.width + ((POINTER_TIP.0 + x) * 2.0) as usize]);
    // Well inside the arrow: opaque and dark, lighter towards the tip.
    let (a, r, g, b) = at(3.0, 10.0);
    assert!(a == 255 && r < 40 && g < 40 && b < 45, "fill pixel {:?}", (a, r, g, b));
    assert!(at(1.5, 4.0).1 > r, "the fill is lit from the top left");
    // Under it, the shadow.
    let (a, r, _, _) = at(5.0, 16.0);
    assert!(a > 40 && r < 10, "shadow pixel {:?}", (a, r));
    // On its left edge: white.
    let (a, r, _, _) = at(0.0, 10.0);
    assert!(a > 240 && r > 200, "edge pixel {:?}", (a, r));
    // Far from it: nothing.
    assert_eq!(at(-20.0, -20.0), (0, 0, 0, 0));
    // A click's ring appears around the tip and is gone at the end.
    let clicked = pointer(2.0, Some(0.5));
    let ring = RIPPLE_RADIUS * (0.5 + 1.7 * 0.5);
    let pixel = clicked.pixels[(POINTER_TIP.1 * 2.0) as usize * clicked.width + ((POINTER_TIP.0 - ring) * 2.0) as usize];
    assert!(parts(pixel).0 > 80, "ring pixel {:?}", parts(pixel));
    assert_eq!(pointer(2.0, Some(1.0)).pixels[(POINTER_TIP.1 * 2.0) as usize * clicked.width + ((POINTER_TIP.0 - 20.0) * 2.0) as usize], 0);
  }

  /// Writes the bitmaps as raw BGRA files for a look: `CU_PAINT_DUMP=<dir> cargo test -p acpira-computer paint -- --ignored`.
  #[test]
  #[ignore = "manual debug helper that dumps bitmaps when CU_PAINT_DUMP is set"]
  fn dump() {
    let Ok(dir) = std::env::var("CU_PAINT_DUMP") else { return };
    for (name, bitmap) in [("frame", frame((640, 400), 16.0, 2.0)), ("pointer", pointer(2.0, None)), ("ripple", pointer(2.0, Some(0.4)))] {
      let bytes: Vec<u8> = bitmap.pixels.iter().flat_map(|pixel| pixel.to_le_bytes()).collect();
      std::fs::write(format!("{dir}/{name}-{}x{}.bgra", bitmap.width, bitmap.height), bytes).unwrap();
    }
  }
}
