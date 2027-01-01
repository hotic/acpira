//! A picture of one window. The window server hands over the window's own surface, so a window that is covered or
//! behind others comes out whole.

use super::{apps, private};
use super::overlay::{Point, Rect, Size};
use crate::picture::{QUALITY, SMALL, Shot, even, fit};
use core_foundation::base::{CFType, TCFType};
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use std::ffi::c_void;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
  fn CGPreflightScreenCaptureAccess() -> bool;
  fn CGRequestScreenCaptureAccess() -> bool;
  fn CGImageGetWidth(image: *mut c_void) -> usize;
  fn CGImageGetHeight(image: *mut c_void) -> usize;
  fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
  fn CGBitmapContextCreate(data: *mut c_void, width: usize, height: usize, bits_per_component: usize, bytes_per_row: usize, space: *mut c_void, bitmap_info: u32) -> *mut c_void;
  fn CGBitmapContextCreateImage(context: *mut c_void) -> *mut c_void;
  fn CGContextSetInterpolationQuality(context: *mut c_void, quality: i32);
  fn CGContextDrawImage(context: *mut c_void, rect: Rect, image: *mut c_void);
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
  static kCGImageDestinationLossyCompressionQuality: CFStringRef;
  static kCGImageDestinationImageMaxPixelSize: CFStringRef;
  fn CGImageDestinationCreateWithData(data: *mut c_void, kind: CFStringRef, count: usize, options: *const c_void) -> *mut c_void;
  fn CGImageDestinationAddImage(destination: *mut c_void, image: *mut c_void, properties: *const c_void);
  fn CGImageDestinationFinalize(destination: *mut c_void) -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
  fn CFDataCreateMutable(allocator: *const c_void, capacity: isize) -> *mut c_void;
  fn CFDataGetLength(data: *mut c_void) -> isize;
  fn CFDataGetBytePtr(data: *mut c_void) -> *const u8;
  fn CFRelease(object: *mut c_void);
}

/// An owned Core Foundation object, released on drop.
struct Owned(*mut c_void);

impl Drop for Owned {
  fn drop(&mut self) {
    if !self.0.is_null() {
      // SAFETY: balances the create or copy call that produced the pointer.
      unsafe { CFRelease(self.0) };
    }
  }
}

/// Whether macOS lets this process read other apps' windows. With `prompt`, macOS shows its dialog when it does not.
pub fn allowed(prompt: bool) -> bool {
  // SAFETY: plain queries with no arguments.
  unsafe { if prompt { CGRequestScreenCaptureAccess() } else { CGPreflightScreenCaptureAccess() } }
}

/// `kCGImageAlphaNoneSkipLast`: 32-bit pixels without transparency, which would only cost bytes.
const OPAQUE: u32 = 5;
/// `kCGInterpolationHigh`.
const SMOOTH: i32 = 3;

/// A picture of the window `window`, whose size on screen is `points`: an AVIF under `limit` bytes when there is a limit
/// and one that small can still be read, else a JPEG.
pub fn window(window: u32, points: (f64, f64), limit: Option<usize>) -> Result<Shot, String> {
  if !allowed(false) {
    return Err("Screen Recording is not granted to the app that runs the agent (System Settings > Privacy & Security > Screen Recording), so pictures are unavailable in this session; do not retry computer_see or screenshot:true, use computer_observe and element refs instead".into());
  }
  // Ask WindowServer about sharing only when capture failed. A blank picture alone proves nothing.
  let unavailable = |reason: &str| -> String {
    if apps::sharing_disabled(window) {
      "this window blocks screen capture. Use computer_observe to read any accessible controls instead.".into()
    } else {
      reason.into()
    }
  };
  let Some(image) = private::capture_window(window).map(Owned) else {
    return Err(unavailable("the window server has no picture of this window (it may be minimized or closed)"));
  };
  // SAFETY: a live CGImage.
  let pixels = unsafe { (CGImageGetWidth(image.0), CGImageGetHeight(image.0)) };
  if pixels.0 == 0 || pixels.1 == 0 {
    return Err(unavailable("the window has no surface to picture"));
  }
  let (width, height, scale) = fit(points, pixels);
  if let Some(limit) = limit {
    for (by, quality) in SMALL {
      let size = even((width, height), *by);
      if let Some(bytes) = resized(&image, size).and_then(|small| encode(&small, "public.avif", *quality, None)).filter(|bytes| bytes.len() <= limit) {
        return Ok(Shot { bytes, mime: "image/avif", width: size.0, height: size.1, scale: scale * f64::from(size.0) / f64::from(width), reduced: true });
      }
    }
  }
  let bytes = encode(&image, "public.jpeg", QUALITY, Some(width.max(height))).ok_or("the picture could not be encoded")?;
  Ok(Shot { bytes, mime: "image/jpeg", width, height, scale, reduced: false })
}

/// `image` drawn at exactly `size`.
fn resized(image: &Owned, size: (u32, u32)) -> Option<Owned> {
  let (width, height) = (size.0 as usize, size.1 as usize);
  // SAFETY: the context allocates its own pixels for the size it is given; `Owned` releases what was created here.
  unsafe {
    let space = Owned(CGColorSpaceCreateDeviceRGB());
    let context = Owned(CGBitmapContextCreate(std::ptr::null_mut(), width, height, 8, 0, space.0, OPAQUE));
    if context.0.is_null() {
      return None;
    }
    CGContextSetInterpolationQuality(context.0, SMOOTH);
    CGContextDrawImage(context.0, Rect { origin: Point::default(), size: Size { w: f64::from(size.0), h: f64::from(size.1) } }, image.0);
    Some(Owned(CGBitmapContextCreateImage(context.0))).filter(|image| !image.0.is_null())
  }
}

/// `image` as a file of the type `kind`, scaled down to `longest` pixels when given. None when the system cannot write it.
fn encode(image: &Owned, kind: &'static str, quality: f64, longest: Option<u32>) -> Option<Vec<u8>> {
  // SAFETY: both keys are framework constants.
  let (quality_key, max_size) = unsafe {
    (CFString::wrap_under_get_rule(kCGImageDestinationLossyCompressionQuality), CFString::wrap_under_get_rule(kCGImageDestinationImageMaxPixelSize))
  };
  let mut pairs = vec![(quality_key, CFNumber::from(quality).as_CFType())];
  pairs.extend(longest.map(|longest| (max_size, CFNumber::from(i64::from(longest)).as_CFType())));
  let properties: CFDictionary<CFString, CFType> = CFDictionary::from_CFType_pairs(&pairs);
  let kind = CFString::from_static_string(kind);
  // SAFETY: the data, destination, image and dictionary are live for every call; `Owned` releases what was created.
  unsafe {
    let data = Owned(CFDataCreateMutable(std::ptr::null(), 0));
    let destination = Owned(CGImageDestinationCreateWithData(data.0, kind.as_concrete_TypeRef(), 1, std::ptr::null()));
    if data.0.is_null() || destination.0.is_null() {
      return None;
    }
    CGImageDestinationAddImage(destination.0, image.0, properties.as_concrete_TypeRef().cast());
    if !CGImageDestinationFinalize(destination.0) {
      return None;
    }
    let length = usize::try_from(CFDataGetLength(data.0)).unwrap_or(0);
    Some(std::slice::from_raw_parts(CFDataGetBytePtr(data.0), length).to_vec())
  }
}
