//! The Chromium `UserDataDir` enterprise policy as a discovery root.
//!
//! An administrator can move a Chromium browser's user data directory with
//! the `UserDataDir` policy (Windows registry policy, macOS managed
//! preferences). The browser then keeps every profile there, and the policy
//! wins over `--user-data-dir`. Discovery therefore ranks the policy directory
//! ahead of the registry's default roots.
//!
//! Everything here except the policy-store read is portable, so parsing and
//! variable expansion are unit-tested on every host. Only `platform` touches
//! the registry or `CFPreferences`.
//!
//! Expansion follows Chromium's `ExpandPathVariables` for a safe subset of the
//! documented directory variables
//! (<https://support.google.com/chrome/a?p=Supported_directory_variables>).
//! A value this crate cannot expand exactly as the browser would -- an
//! unsupported or unknown variable, a variable whose value is unavailable, a
//! repeated variable -- is rejected rather than guessed, and so is anything
//! that is not a plain absolute path once expanded.

use super::super::{
  BrowserDefinition, DiscoveryContext, DiscoveryIssue, DiscoveryStrategy, InstallationRoot,
  PlatformId,
};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use windows as platform;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod other;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use other as platform;

#[cfg(test)]
mod tests;

/// The registry value name and the managed-preference key.
const POLICY_NAME: &str = "UserDataDir";

/// Where one browser keeps its policies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PolicyLocation {
  /// Key below `HKLM`/`HKCU`. Every channel reads the same key: Chromium
  /// builds it without the channel suffix.
  pub(super) windows_key: &'static str,
  /// `CFPreferences` application id. Every Google Chrome channel reads
  /// `com.google.Chrome`, whatever its own bundle id.
  pub(super) macos_domain: &'static str,
}

/// The browsers whose policy templates define `UserDataDir`.
pub(super) fn policy_location(browser_id: &str) -> Option<PolicyLocation> {
  let (windows_key, macos_domain) = match browser_id {
    "chrome" => ("SOFTWARE\\Policies\\Google\\Chrome", "com.google.Chrome"),
    "edge" => ("SOFTWARE\\Policies\\Microsoft\\Edge", "com.microsoft.Edge"),
    "brave" => (
      "SOFTWARE\\Policies\\BraveSoftware\\Brave",
      "com.brave.Browser",
    ),
    "chromium" => ("SOFTWARE\\Policies\\Chromium", "org.chromium.Chromium"),
    _ => return None,
  };
  Some(PolicyLocation {
    windows_key,
    macos_domain,
  })
}

/// Where discovery reads raw `UserDataDir` policy values from.
#[derive(Debug, Clone)]
pub(crate) enum UserDataDirPolicySource {
  /// The running host's policy store.
  System,
  /// Fixed raw values keyed by canonical browser id. Tests and any context
  /// that must not observe the host's policy use this.
  Fixed(BTreeMap<String, String>),
  /// A policy store whose every read fails.
  #[cfg(test)]
  Unreadable,
}

impl UserDataDirPolicySource {
  /// No policy for any browser.
  pub(crate) fn none() -> Self {
    Self::Fixed(BTreeMap::new())
  }

  fn raw_value(
    &self,
    location: PolicyLocation,
    browser_id: &str,
  ) -> anyhow::Result<Option<String>> {
    match self {
      Self::System => platform::read_policy(location),
      Self::Fixed(values) => Ok(values.get(browser_id).cloned()),
      #[cfg(test)]
      Self::Unreadable => Err(anyhow::anyhow!("injected policy read failure")),
    }
  }
}

/// Why a policy value was not used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PolicyRejection {
  Empty,
  ControlCharacter,
  /// A `${` without a closing `}`.
  UnterminatedVariable,
  /// A variable Chromium does not define on this platform, or one this crate
  /// deliberately does not resolve.
  UnsupportedVariable(String),
  /// A supported variable whose value is unavailable in this environment.
  UnavailableVariable(String),
  /// Chromium replaces only the first occurrence of each variable, leaving
  /// later ones literal; reproducing that would yield a directory name nobody
  /// meant, so the value is rejected instead.
  RepeatedVariable(String),
  NotAbsolute,
  /// `\\?\` and `\\.\` paths bypass Win32 normalization.
  DeviceNamespace,
  ParentTraversal,
  /// A `:` past the drive letter names an NTFS alternate data stream.
  StreamSeparator,
}

impl std::fmt::Display for PolicyRejection {
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Empty => formatter.write_str("the policy value is empty"),
      Self::ControlCharacter => formatter.write_str("the policy value has a control character"),
      Self::UnterminatedVariable => formatter.write_str("the policy value has an unterminated ${"),
      Self::UnsupportedVariable(name) => {
        write!(formatter, "the variable ${{{name}}} is not supported")
      }
      Self::UnavailableVariable(name) => {
        write!(formatter, "the variable ${{{name}}} has no value here")
      }
      Self::RepeatedVariable(name) => {
        write!(formatter, "the variable ${{{name}}} appears more than once")
      }
      Self::NotAbsolute => formatter.write_str("the expanded path is not absolute"),
      Self::DeviceNamespace => formatter.write_str("the expanded path is a device-namespace path"),
      Self::ParentTraversal => formatter.write_str("the expanded path has a `..` component"),
      Self::StreamSeparator => formatter.write_str("the expanded path names an alternate stream"),
    }
  }
}

/// Every directory variable Chromium documents, on any platform.
const DOCUMENTED_VARIABLES: &[&str] = &[
  "documents",
  "local_app_data",
  "roaming_app_data",
  "global_app_data",
  "profile",
  "program_files",
  "windows",
  "user_name",
  "machine_name",
  "client_name",
  "session_name",
  "users",
];

/// Stands in for an undocumented variable name in a rejection.
const UNKNOWN_VARIABLE: &str = "<unknown>";

/// The directory variables expanded on `platform`, in Chromium's order.
///
/// Documented variables missing here are unsupported on purpose:
/// `${documents}` (Windows, redirectable), `${program_files}` and `${windows}`
/// (bitness-dependent and never a user data directory), and `${machine_name}`,
/// `${client_name}`, `${session_name}` (need host APIs whose results the
/// environment does not reliably mirror).
fn supported_variables(platform: PlatformId) -> &'static [&'static str] {
  match platform {
    PlatformId::Windows => &[
      "local_app_data",
      "roaming_app_data",
      "global_app_data",
      "profile",
      "user_name",
    ],
    PlatformId::Macos => &["users", "documents", "user_name"],
    PlatformId::Linux => &[],
  }
}

/// Expands and validates a raw policy value.
///
/// `lookup` returns a supported variable's value, or `None` when it is
/// unavailable. Expansion is a single left-to-right pass, so a substituted
/// value is never itself scanned for variables.
pub(super) fn expand_policy_path(
  platform: PlatformId,
  raw: &str,
  lookup: impl Fn(&str) -> Option<String>,
) -> Result<PathBuf, PolicyRejection> {
  let raw = trim_enclosing_quotes(raw);
  if raw.is_empty() {
    return Err(PolicyRejection::Empty);
  }
  if raw.chars().any(char::is_control) {
    return Err(PolicyRejection::ControlCharacter);
  }

  let supported = supported_variables(platform);
  let mut expanded = String::with_capacity(raw.len());
  let mut seen = HashSet::new();
  let mut rest = raw;
  while let Some(start) = rest.find("${") {
    expanded.push_str(&rest[..start]);
    let after = &rest[start + 2..];
    let end = after
      .find('}')
      .ok_or(PolicyRejection::UnterminatedVariable)?;
    let name = &after[..end];
    if !supported.contains(&name) {
      // Echo only a documented variable name: anything else is arbitrary
      // policy text, which can name a user, and diagnostics must not carry it.
      let shown = if DOCUMENTED_VARIABLES.contains(&name) {
        name
      } else {
        UNKNOWN_VARIABLE
      };
      return Err(PolicyRejection::UnsupportedVariable(shown.to_owned()));
    }
    if !seen.insert(name) {
      return Err(PolicyRejection::RepeatedVariable(name.to_owned()));
    }
    let value = lookup(name)
      .filter(|value| !value.is_empty())
      .ok_or_else(|| PolicyRejection::UnavailableVariable(name.to_owned()))?;
    let mut tail = &after[end + 1..];
    // Chromium drops the template's separator after a value that already
    // ends in one (a drive root), so `${x}\Data` never doubles it.
    if value.ends_with(['\\', '/']) {
      tail = tail.strip_prefix(['\\', '/']).unwrap_or(tail);
    }
    expanded.push_str(&value);
    rest = tail;
  }
  expanded.push_str(rest);

  if expanded.chars().any(char::is_control) {
    return Err(PolicyRejection::ControlCharacter);
  }
  validate_absolute(platform, &expanded)?;
  Ok(PathBuf::from(strip_trailing_separators(
    platform, &expanded,
  )))
}

/// Strips one pair of matching quotes around the whole value, as Chromium does.
fn trim_enclosing_quotes(raw: &str) -> &str {
  for quote in ['"', '\''] {
    if raw.len() > 1 && raw.starts_with(quote) && raw.ends_with(quote) {
      return &raw[1..raw.len() - 1];
    }
  }
  raw
}

fn strip_trailing_separators(platform: PlatformId, path: &str) -> &str {
  let separators: &[char] = match platform {
    PlatformId::Windows => &['\\', '/'],
    PlatformId::Macos | PlatformId::Linux => &['/'],
  };
  let trimmed = path.trim_end_matches(separators);
  // Keep a root (`/`, `C:\`) a root.
  match platform {
    PlatformId::Windows if trimmed.len() == 2 && trimmed.ends_with(':') => &path[..3],
    PlatformId::Macos | PlatformId::Linux if trimmed.is_empty() => &path[..1],
    _ => trimmed,
  }
}

fn validate_absolute(platform: PlatformId, path: &str) -> Result<(), PolicyRejection> {
  let components: Vec<&str> = match platform {
    PlatformId::Windows => {
      let bytes = path.as_bytes();
      let is_separator = |byte: u8| byte == b'\\' || byte == b'/';
      let drive_absolute = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && is_separator(bytes[2]);
      let unc = bytes.len() >= 2 && is_separator(bytes[0]) && is_separator(bytes[1]);
      if unc {
        // `\\?\`, `\\.\` and their forward-slash spellings.
        if matches!(bytes.get(2), Some(b'?' | b'.'))
          && bytes.get(3).is_some_and(|b| is_separator(*b))
        {
          return Err(PolicyRejection::DeviceNamespace);
        }
        let mut parts = path[2..].split(['\\', '/']);
        let server = parts.next().unwrap_or_default();
        let share = parts.next().unwrap_or_default();
        if server.is_empty() || share.is_empty() {
          return Err(PolicyRejection::NotAbsolute);
        }
      } else if !drive_absolute {
        return Err(PolicyRejection::NotAbsolute);
      }
      let after_drive = if drive_absolute { &path[2..] } else { path };
      if after_drive.contains(':') {
        return Err(PolicyRejection::StreamSeparator);
      }
      path.split(['\\', '/']).collect()
    }
    PlatformId::Macos | PlatformId::Linux => {
      if !path.starts_with('/') {
        return Err(PolicyRejection::NotAbsolute);
      }
      path.split('/').collect()
    }
  };
  if components.contains(&"..") {
    return Err(PolicyRejection::ParentTraversal);
  }
  Ok(())
}

/// The value of a supported variable in `context`'s environment.
fn variable_value<F>(context: &DiscoveryContext<F>, name: &str) -> Option<String> {
  let env = |key: &str| {
    context
      .env_path(key)
      .and_then(|path| path.into_os_string().into_string().ok())
  };
  let home = || {
    context
      .home
      .clone()
      .and_then(|home| home.into_os_string().into_string().ok())
  };
  match (context.platform, name) {
    (PlatformId::Windows, "local_app_data") => env("LOCALAPPDATA"),
    (PlatformId::Windows, "roaming_app_data") => env("APPDATA"),
    (PlatformId::Windows, "global_app_data") => env("PROGRAMDATA"),
    (PlatformId::Windows, "profile") => home(),
    (PlatformId::Windows, "user_name") => env("USERNAME"),
    // NSUserDirectory's first match across all domains.
    (PlatformId::Macos, "users") => Some("/Users".to_owned()),
    // NSDocumentDirectory's first match across all domains is the user's.
    (PlatformId::Macos, "documents") => {
      home().map(|home| format!("{}/Documents", home.trim_end_matches('/')))
    }
    (PlatformId::Macos, "user_name") => env("USER").or_else(|| env("LOGNAME")),
    _ => None,
  }
}

/// The policy directory as a synthetic installation root ranked ahead of every
/// registry root, or `None` when no usable policy is set.
///
/// A policy that cannot be read or used leaves a discovery issue and falls
/// back to the default roots, which is where the browser itself falls back
/// when it cannot use the policy directory.
pub(super) fn policy_root<F>(
  context: &DiscoveryContext<F>,
  definition: &BrowserDefinition,
  issues: &mut Vec<DiscoveryIssue>,
) -> Option<(InstallationRoot, PathBuf)> {
  if !matches!(context.platform, PlatformId::Windows | PlatformId::Macos) {
    return None;
  }
  let location = policy_location(&definition.canonical_id)?;
  let raw = match context
    .user_data_dir_policy
    .raw_value(location, &definition.canonical_id)
  {
    Ok(Some(raw)) => raw,
    Ok(None) => return None,
    Err(error) => {
      issues.push(DiscoveryIssue::new(
        "user_data_dir_policy_read_failed",
        PathBuf::new(),
        format!("read the {POLICY_NAME} policy: {error}"),
      ));
      return None;
    }
  };
  match expand_policy_path(context.platform, &raw, |name| variable_value(context, name)) {
    Ok(path) => Some((
      InstallationRoot {
        root_id: format!("{}-user-data-dir-policy", definition.canonical_id),
        template: String::new(),
        channel: "stable".to_owned(),
        discovery: DiscoveryStrategy::ChromiumUserData,
        priority: 0,
        legacy_priority: None,
        legacy_profile_layout: Default::default(),
      },
      path,
    )),
    Err(rejection) => {
      issues.push(DiscoveryIssue::new(
        "user_data_dir_policy_rejected",
        PathBuf::new(),
        format!("ignored the {POLICY_NAME} policy: {rejection}"),
      ));
      None
    }
  }
}
