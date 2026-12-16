//! No `UserDataDir` policy store: Chromium honors the policy only on Windows
//! and macOS.

use super::PolicyLocation;

pub(super) fn read_policy(_location: PolicyLocation) -> anyhow::Result<Option<String>> {
  Ok(None)
}
