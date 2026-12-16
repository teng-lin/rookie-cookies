//! Reads the `UserDataDir` policy from the registry, as Chromium does.
//!
//! Chromium (`chrome/install_static/user_data_dir.cc`) reads a `REG_SZ`
//! `UserDataDir` value under `SOFTWARE\Policies\<vendor>\<browser>`, from
//! HKLM first and then HKCU; the first hive with a value wins.

use super::{PolicyLocation, POLICY_NAME};
use anyhow::{bail, Result};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
  RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
};

/// Longest value accepted, in bytes; far beyond any real path.
const MAX_POLICY_BYTES: u32 = 64 * 1024;

fn wide(value: &str) -> Vec<u16> {
  value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read_string(root: HKEY, subkey: &[u16], name: &[u16]) -> Result<Option<String>> {
  let mut size: u32 = 0;
  // SAFETY: `subkey` and `name` are NUL-terminated UTF-16 buffers that
  // outlive the call; a null data pointer asks only for the size.
  let status = unsafe {
    RegGetValueW(
      root,
      PCWSTR(subkey.as_ptr()),
      PCWSTR(name.as_ptr()),
      RRF_RT_REG_SZ,
      None,
      None,
      Some(&mut size),
    )
  };
  if status == ERROR_FILE_NOT_FOUND {
    return Ok(None);
  }
  if status != ERROR_SUCCESS && status != ERROR_MORE_DATA {
    // Includes a value of another type, which Chromium ignores too; report
    // it so a misconfigured policy is not silent.
    bail!("{POLICY_NAME} registry read failed with error {}", status.0);
  }
  if size > MAX_POLICY_BYTES {
    bail!("{POLICY_NAME} registry value is too long");
  }
  let mut buffer = vec![0u16; (size as usize).div_ceil(2).max(1)];
  let mut written = u32::try_from(buffer.len() * 2)?;
  // SAFETY: as above, and `buffer` is writable for `written` bytes.
  let status = unsafe {
    RegGetValueW(
      root,
      PCWSTR(subkey.as_ptr()),
      PCWSTR(name.as_ptr()),
      RRF_RT_REG_SZ,
      None,
      Some(buffer.as_mut_ptr().cast()),
      Some(&mut written),
    )
  };
  if status == ERROR_FILE_NOT_FOUND {
    return Ok(None);
  }
  if status != ERROR_SUCCESS {
    bail!("{POLICY_NAME} registry read failed with error {}", status.0);
  }
  buffer.truncate((written as usize) / 2);
  while buffer.last() == Some(&0) {
    buffer.pop();
  }
  Ok(Some(String::from_utf16(&buffer).map_err(|_| {
    anyhow::anyhow!("{POLICY_NAME} registry value is not valid UTF-16")
  })?))
}

pub(super) fn read_policy(location: PolicyLocation) -> Result<Option<String>> {
  let subkey = wide(location.windows_key);
  let name = wide(POLICY_NAME);
  // Like Chromium, a hive whose value is unusable does not stop the next
  // hive from supplying one; the failure surfaces only if neither does.
  let mut first_error = None;
  for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
    match read_string(root, &subkey, &name) {
      Ok(Some(value)) => return Ok(Some(value)),
      Ok(None) => {}
      Err(error) => {
        first_error.get_or_insert(error);
      }
    }
  }
  first_error.map_or(Ok(None), Err)
}
