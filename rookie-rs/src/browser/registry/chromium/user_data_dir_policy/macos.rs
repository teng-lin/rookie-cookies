//! Reads the `UserDataDir` policy through `CFPreferences`, as Chromium does.
//!
//! Chromium (`policy_path_parser_mac.mm`) honors the preference only when it
//! is forced, that is, set by managed preferences
//! (`/Library/Managed Preferences/...`), and ignores a value the user wrote
//! with `defaults`. `CFPreferences` resolves the user- and machine-level
//! managed files and their precedence, so neither is parsed here.

use super::{PolicyLocation, POLICY_NAME};
use anyhow::{bail, Result};
use std::ffi::c_void;

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFIndex = isize;

#[repr(C)]
struct CFRange {
  location: CFIndex,
  length: CFIndex,
}

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
/// Longest value accepted, in UTF-16 units; far beyond any real path.
const MAX_POLICY_UTF16_UNITS: CFIndex = 32 * 1024;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
  fn CFStringCreateWithBytes(
    allocator: *const c_void,
    bytes: *const u8,
    num_bytes: CFIndex,
    encoding: u32,
    is_external_representation: u8,
  ) -> CFStringRef;
  fn CFPreferencesAppValueIsForced(key: CFStringRef, application_id: CFStringRef) -> u8;
  fn CFPreferencesCopyAppValue(key: CFStringRef, application_id: CFStringRef) -> CFTypeRef;
  fn CFGetTypeID(value: CFTypeRef) -> usize;
  fn CFStringGetTypeID() -> usize;
  fn CFStringGetLength(string: CFStringRef) -> CFIndex;
  fn CFStringGetBytes(
    string: CFStringRef,
    range: CFRange,
    encoding: u32,
    loss_byte: u8,
    is_external_representation: u8,
    buffer: *mut u8,
    max_buffer_length: CFIndex,
    used_buffer_length: *mut CFIndex,
  ) -> CFIndex;
  fn CFRelease(value: CFTypeRef);
}

/// An owned (+1) Core Foundation reference, released on drop.
struct Owned(CFTypeRef);

impl Owned {
  fn new(value: CFTypeRef) -> Option<Self> {
    (!value.is_null()).then_some(Self(value))
  }
}

impl Drop for Owned {
  fn drop(&mut self) {
    // SAFETY: `self.0` is a non-null reference this wrapper owns from a
    // Create/Copy call and releases exactly once.
    unsafe { CFRelease(self.0) }
  }
}

fn cf_string(value: &str) -> Result<Owned> {
  let Ok(length) = CFIndex::try_from(value.len()) else {
    bail!("string too long for CFString");
  };
  // SAFETY: `value` is valid UTF-8 of `length` bytes and outlives the call;
  // a null allocator selects the default allocator.
  let string = unsafe {
    CFStringCreateWithBytes(
      std::ptr::null(),
      value.as_ptr(),
      length,
      K_CF_STRING_ENCODING_UTF8,
      0,
    )
  };
  Owned::new(string).ok_or_else(|| anyhow::anyhow!("CFStringCreateWithBytes failed"))
}

fn rust_string(string: CFStringRef) -> Result<String> {
  // SAFETY: `string` is a live CFString (type checked by the caller).
  let length = unsafe { CFStringGetLength(string) };
  if !(0..=MAX_POLICY_UTF16_UNITS).contains(&length) {
    bail!("{POLICY_NAME} value is too long");
  }
  let range = CFRange {
    location: 0,
    length,
  };
  // UTF-8 needs at most 3 bytes per UTF-16 unit.
  let mut buffer = vec![0u8; usize::try_from(length)? * 3];
  let mut used: CFIndex = 0;
  // SAFETY: `string` is live, `range` lies within it, and `buffer` is
  // writable for the `max_buffer_length` passed; `used` is a valid out-pointer.
  let converted = unsafe {
    CFStringGetBytes(
      string,
      range,
      K_CF_STRING_ENCODING_UTF8,
      0,
      0,
      buffer.as_mut_ptr(),
      CFIndex::try_from(buffer.len())?,
      &mut used,
    )
  };
  if converted != length {
    bail!("{POLICY_NAME} value is not representable as UTF-8");
  }
  buffer.truncate(usize::try_from(used)?);
  Ok(String::from_utf8(buffer)?)
}

pub(super) fn read_policy(location: PolicyLocation) -> Result<Option<String>> {
  let key = cf_string(POLICY_NAME)?;
  let domain = cf_string(location.macos_domain)?;
  // SAFETY: `key` and `domain` are live CFStrings for the duration of the call.
  if unsafe { CFPreferencesAppValueIsForced(key.0, domain.0) } == 0 {
    return Ok(None);
  }
  // SAFETY: as above; the returned value follows the Copy rule (+1), which
  // `Owned` releases.
  let Some(value) = Owned::new(unsafe { CFPreferencesCopyAppValue(key.0, domain.0) }) else {
    return Ok(None);
  };
  // SAFETY: `value.0` is a live CF object; both calls only read type ids.
  if unsafe { CFGetTypeID(value.0) != CFStringGetTypeID() } {
    // Chromium ignores a non-string value.
    return Ok(None);
  }
  rust_string(value.0).map(Some)
}
