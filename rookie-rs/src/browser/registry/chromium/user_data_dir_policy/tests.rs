use super::super::super::test_seams::{context_for, seed_cookie, TempDir};
use super::super::discover_browser_with_context;
use super::*;
use std::path::Path;

fn windows_lookup(name: &str) -> Option<String> {
  match name {
    "local_app_data" => Some(r"C:\Users\alice\AppData\Local".to_owned()),
    "roaming_app_data" => Some(r"C:\Users\alice\AppData\Roaming".to_owned()),
    "global_app_data" => Some(r"C:\ProgramData".to_owned()),
    "profile" => Some(r"C:\Users\alice".to_owned()),
    "user_name" => Some("alice".to_owned()),
    _ => None,
  }
}

fn macos_lookup(name: &str) -> Option<String> {
  match name {
    "users" => Some("/Users".to_owned()),
    "documents" => Some("/Users/alice/Documents".to_owned()),
    "user_name" => Some("alice".to_owned()),
    _ => None,
  }
}

fn windows(raw: &str) -> Result<PathBuf, PolicyRejection> {
  expand_policy_path(PlatformId::Windows, raw, windows_lookup)
}

fn macos(raw: &str) -> Result<PathBuf, PolicyRejection> {
  expand_policy_path(PlatformId::Macos, raw, macos_lookup)
}

fn unsupported(name: &str) -> Result<PathBuf, PolicyRejection> {
  Err(PolicyRejection::UnsupportedVariable(name.to_owned()))
}

#[test]
fn windows_expands_each_supported_variable() {
  let cases = [
    (
      r"${local_app_data}\Corp\Chrome",
      r"C:\Users\alice\AppData\Local\Corp\Chrome",
    ),
    (
      r"${roaming_app_data}\Corp\Chrome",
      r"C:\Users\alice\AppData\Roaming\Corp\Chrome",
    ),
    (r"${global_app_data}\Chrome", r"C:\ProgramData\Chrome"),
    (r"${profile}\Chrome", r"C:\Users\alice\Chrome"),
    (r"D:\Data\${user_name}\Chrome", r"D:\Data\alice\Chrome"),
    (
      r"${profile}\${user_name}\${local_app_data}x",
      r"C:\Users\alice\alice\C:\Users\alice\AppData\Localx",
    ),
  ];
  for (raw, expected) in cases {
    if expected.matches(':').count() > 1 {
      // A second drive in the middle is a stream separator, not a path.
      assert_eq!(windows(raw), Err(PolicyRejection::StreamSeparator));
    } else {
      assert_eq!(windows(raw), Ok(PathBuf::from(expected)), "{raw}");
    }
  }
}

#[test]
fn macos_expands_each_supported_variable() {
  assert_eq!(
    macos("${users}/${user_name}/Chrome"),
    Ok(PathBuf::from("/Users/alice/Chrome"))
  );
  assert_eq!(
    macos("${documents}/Chrome"),
    Ok(PathBuf::from("/Users/alice/Documents/Chrome"))
  );
  assert_eq!(
    macos("/Volumes/Data/Chrome"),
    Ok(PathBuf::from("/Volumes/Data/Chrome"))
  );
}

#[test]
fn variables_belong_to_their_platform() {
  assert_eq!(
    macos("${local_app_data}/Chrome"),
    unsupported("local_app_data")
  );
  assert_eq!(windows(r"${users}\Chrome"), unsupported("users"));
  assert_eq!(
    expand_policy_path(PlatformId::Linux, "${user_name}/x", macos_lookup),
    unsupported("user_name")
  );
}

#[test]
fn documented_but_unresolved_variables_are_rejected_not_guessed() {
  for name in [
    "documents",
    "program_files",
    "windows",
    "machine_name",
    "client_name",
    "session_name",
  ] {
    assert_eq!(windows(&format!(r"${{{name}}}\Chrome")), unsupported(name));
  }
  assert_eq!(macos("/x/${machine_name}"), unsupported("machine_name"));
  // Undocumented names are arbitrary policy text and are never echoed.
  assert_eq!(macos("/x/${home}"), unsupported(UNKNOWN_VARIABLE));
  assert_eq!(macos("/x/${}"), unsupported(UNKNOWN_VARIABLE));
  assert_eq!(
    windows(r"${C:\Users\alice\secret}"),
    unsupported(UNKNOWN_VARIABLE)
  );
}

#[test]
fn unavailable_and_repeated_variables_are_rejected() {
  let empty = |name: &str| (name == "user_name").then(String::new);
  assert_eq!(
    expand_policy_path(PlatformId::Macos, "/Users/${user_name}", empty),
    Err(PolicyRejection::UnavailableVariable("user_name".to_owned()))
  );
  assert_eq!(
    expand_policy_path(PlatformId::Windows, r"${profile}\x", |_| None),
    Err(PolicyRejection::UnavailableVariable("profile".to_owned()))
  );
  assert_eq!(
    windows(r"C:\${user_name}\${user_name}"),
    Err(PolicyRejection::RepeatedVariable("user_name".to_owned()))
  );
}

#[test]
fn malformed_values_are_rejected() {
  assert_eq!(windows(""), Err(PolicyRejection::Empty));
  assert_eq!(windows("\"\""), Err(PolicyRejection::Empty));
  assert_eq!(
    windows(r"${local_app_data\Chrome"),
    Err(PolicyRejection::UnterminatedVariable)
  );
  assert_eq!(
    windows("C:\\Chrome\u{0}x"),
    Err(PolicyRejection::ControlCharacter)
  );
  assert_eq!(
    macos("/Chrome\nData"),
    Err(PolicyRejection::ControlCharacter)
  );
}

#[test]
fn substituted_values_are_validated_but_never_rescanned() {
  let lookup = |name: &str| match name {
    "user_name" => Some("${profile}".to_owned()),
    "profile" => Some("..".to_owned()),
    _ => None,
  };
  assert_eq!(
    expand_policy_path(PlatformId::Windows, r"C:\${user_name}", lookup),
    Ok(PathBuf::from(r"C:\${profile}"))
  );
  // A value is checked after substitution, so it cannot smuggle traversal or
  // control characters into an otherwise clean template.
  assert_eq!(
    expand_policy_path(PlatformId::Windows, r"C:\x\${profile}\y", lookup),
    Err(PolicyRejection::ParentTraversal)
  );
  let control = |_: &str| Some("a\rb".to_owned());
  assert_eq!(
    expand_policy_path(PlatformId::Macos, "/${user_name}", control),
    Err(PolicyRejection::ControlCharacter)
  );
}

#[test]
fn quotes_and_separators_are_normalized_like_chromium() {
  assert_eq!(
    windows(r#""${local_app_data}\Chrome""#),
    Ok(PathBuf::from(r"C:\Users\alice\AppData\Local\Chrome"))
  );
  assert_eq!(macos("'/Data/Chrome'"), Ok(PathBuf::from("/Data/Chrome")));
  // Mismatched quotes are kept, and a quote makes the path relative.
  assert_eq!(macos("\"/Data/Chrome'"), Err(PolicyRejection::NotAbsolute));
  assert_eq!(windows(r"C:\Chrome\\/"), Ok(PathBuf::from(r"C:\Chrome")));
  assert_eq!(macos("/Data/Chrome//"), Ok(PathBuf::from("/Data/Chrome")));
  assert_eq!(windows(r"C:\"), Ok(PathBuf::from(r"C:\")));
  assert_eq!(macos("/"), Ok(PathBuf::from("/")));
  // A value ending in a separator does not double the template's separator.
  let drive = |_: &str| Some(r"E:\".to_owned());
  assert_eq!(
    expand_policy_path(PlatformId::Windows, r"${profile}\Chrome", drive),
    Ok(PathBuf::from(r"E:\Chrome"))
  );
}

#[test]
fn only_plain_absolute_paths_are_accepted() {
  assert_eq!(windows(r"Corp\Chrome"), Err(PolicyRejection::NotAbsolute));
  assert_eq!(windows(r"C:Chrome"), Err(PolicyRejection::NotAbsolute));
  assert_eq!(windows(r"\Chrome"), Err(PolicyRejection::NotAbsolute));
  assert_eq!(macos("Chrome"), Err(PolicyRejection::NotAbsolute));
  assert_eq!(macos("~/Chrome"), Err(PolicyRejection::NotAbsolute));
  assert_eq!(
    windows(r"${profile}\..\bob\Chrome"),
    Err(PolicyRejection::ParentTraversal)
  );
  assert_eq!(
    macos("/Users/alice/../bob"),
    Err(PolicyRejection::ParentTraversal)
  );
  for device in [
    r"\\?\C:\Chrome",
    r"\\.\C:\Chrome",
    "//?/C:/Chrome",
    r"\\.\pipe\x",
  ] {
    assert_eq!(
      windows(device),
      Err(PolicyRejection::DeviceNamespace),
      "{device}"
    );
  }
  assert_eq!(
    windows(r"C:\Chrome:hidden"),
    Err(PolicyRejection::StreamSeparator)
  );
  assert_eq!(
    windows(r"\\server\share\Chrome"),
    Ok(PathBuf::from(r"\\server\share\Chrome"))
  );
  assert_eq!(windows(r"\\server"), Err(PolicyRejection::NotAbsolute));
  assert_eq!(windows(r"\\server\\x"), Err(PolicyRejection::NotAbsolute));
  // `...` and names merely containing dots are ordinary components.
  assert_eq!(
    macos("/Data/.../a..b/.Chrome"),
    Ok(PathBuf::from("/Data/.../a..b/.Chrome"))
  );
}

#[test]
fn policy_locations_cover_the_browsers_that_read_the_policy() {
  let chrome = policy_location("chrome").expect("Chrome policy");
  assert_eq!(chrome.windows_key, r"SOFTWARE\Policies\Google\Chrome");
  assert_eq!(chrome.macos_domain, "com.google.Chrome");
  let edge = policy_location("edge").expect("Edge policy");
  assert_eq!(edge.windows_key, r"SOFTWARE\Policies\Microsoft\Edge");
  assert_eq!(edge.macos_domain, "com.microsoft.Edge");
  let brave = policy_location("brave").expect("Brave policy");
  assert_eq!(brave.windows_key, r"SOFTWARE\Policies\BraveSoftware\Brave");
  assert_eq!(brave.macos_domain, "com.brave.Browser");
  let chromium = policy_location("chromium").expect("Chromium policy");
  assert_eq!(chromium.windows_key, r"SOFTWARE\Policies\Chromium");
  assert_eq!(chromium.macos_domain, "org.chromium.Chromium");
  assert_eq!(policy_location("opera"), None);
  assert_eq!(policy_location("vivaldi"), None);
}

/// A raw policy value that expands, on this host's own platform, to `target`,
/// which must be `<LOCALAPPDATA>/<leaf>` in [`policy_context`].
fn host_policy(platform: PlatformId, target: &Path) -> String {
  match platform {
    // Exercise a variable, not only a literal path.
    PlatformId::Windows => {
      let leaf = target
        .file_name()
        .and_then(|name| name.to_str())
        .expect("policy leaf");
      format!(r"${{local_app_data}}\{leaf}")
    }
    PlatformId::Macos | PlatformId::Linux => target.to_str().expect("UTF-8 temp path").to_owned(),
  }
}

fn policy_context(
  temp: &TempDir,
  policy: Option<String>,
) -> (
  PlatformId,
  DiscoveryContext<super::super::super::RealDiscoveryFs>,
) {
  let platform = PlatformId::current().expect("supported host platform");
  let home = temp.path().join("home");
  let mut context = context_for(
    platform,
    home.clone(),
    [
      ("LOCALAPPDATA", temp.path().join("policy-base")),
      ("APPDATA", home.join("AppData")),
    ],
  );
  if let Some(policy) = policy {
    context.user_data_dir_policy =
      UserDataDirPolicySource::Fixed(BTreeMap::from([("chrome".to_owned(), policy)]));
  }
  (platform, context)
}

#[test]
fn a_policy_directory_is_discovered_ahead_of_the_default_roots() {
  let temp = TempDir::new("user-data-dir-policy");
  let platform = PlatformId::current().expect("supported host platform");
  let policy_dir = temp.path().join("policy-base").join("Moved");
  let (_, context) = policy_context(&temp, Some(host_policy(platform, &policy_dir)));
  seed_cookie(&policy_dir.join("Default"), true, "policy", "value");
  let default_root = super::super::super::test_seams::channel_root(&context, "stable");
  seed_cookie(&default_root.join("Default"), true, "default", "value");

  let discovery = discover_browser_with_context(&context, "chrome").expect("discover Chrome");
  let canonical_policy = policy_dir.canonicalize().expect("canonical policy dir");
  let roots: Vec<(&str, &Path)> = discovery
    .installations
    .iter()
    .map(|installation| (installation.root_id.as_str(), installation.path.as_path()))
    .collect();
  if platform == PlatformId::Linux {
    // Chromium honors the policy only on Windows and macOS.
    assert!(roots.iter().all(|(_, path)| *path != canonical_policy));
    return;
  }
  assert_eq!(
    roots.first(),
    Some(&("chrome-user-data-dir-policy", canonical_policy.as_path())),
    "{roots:?}"
  );
  assert!(
    roots.len() >= 2,
    "the default root is still discovered: {roots:?}"
  );
  let first = &discovery.installations[0];
  assert_eq!(first.priority, 0);
  assert_eq!(first.legacy_priority, 0);
  assert!(discovery.installations[1..]
    .iter()
    .all(|installation| installation.legacy_priority > 0));
  let profiles = discovery.profiles();
  assert_eq!(profiles[0].path, canonical_policy.join("Default"));
  assert!(discovery
    .issues
    .iter()
    .all(|issue| !issue.code.starts_with("user_data_dir_policy")));
}

#[test]
fn a_policy_naming_a_default_root_does_not_duplicate_it() {
  let temp = TempDir::new("user-data-dir-policy-duplicate");
  let platform = PlatformId::current().expect("supported host platform");
  if platform == PlatformId::Linux {
    return;
  }
  let (_, probe) = policy_context(&temp, None);
  let default_root = super::super::super::test_seams::channel_root(&probe, "stable");
  seed_cookie(&default_root.join("Default"), true, "default", "value");
  let policy = default_root.to_str().expect("UTF-8 temp path").to_owned();
  let (_, context) = policy_context(&temp, Some(policy));

  let discovery = discover_browser_with_context(&context, "chrome").expect("discover Chrome");
  assert_eq!(
    discovery
      .profiles()
      .iter()
      .filter(|profile| profile.directory_name == "Default")
      .count(),
    1
  );
  assert_eq!(
    discovery.installations[0].root_id,
    "chrome-user-data-dir-policy"
  );
  assert!(discovery
    .issues
    .iter()
    .any(|issue| issue.code == "duplicate_installation"));
}

#[test]
fn an_unusable_policy_is_reported_and_the_defaults_still_apply() {
  let temp = TempDir::new("user-data-dir-policy-rejected");
  let platform = PlatformId::current().expect("supported host platform");
  let (_, context) = policy_context(&temp, Some("${machine_name}/Chrome".to_owned()));
  let default_root = super::super::super::test_seams::channel_root(&context, "stable");
  seed_cookie(&default_root.join("Default"), true, "default", "value");

  let discovery = discover_browser_with_context(&context, "chrome").expect("discover Chrome");
  assert!(!discovery.profiles().is_empty());
  let rejected = discovery
    .issues
    .iter()
    .filter(|issue| issue.code == "user_data_dir_policy_rejected")
    .collect::<Vec<_>>();
  if platform == PlatformId::Linux {
    assert!(rejected.is_empty());
  } else {
    assert_eq!(rejected.len(), 1);
    // The raw value can name a user; the diagnostic carries only the reason.
    assert!(!rejected[0].message.contains("Chrome"));
    assert_eq!(rejected[0].path, PathBuf::new());
  }
}

#[test]
fn browsers_without_the_policy_ignore_a_value_keyed_to_them() {
  let temp = TempDir::new("user-data-dir-policy-other-browser");
  let (_, mut context) = policy_context(&temp, None);
  context.user_data_dir_policy = UserDataDirPolicySource::Fixed(BTreeMap::from([(
    "vivaldi".to_owned(),
    "${machine_name}".to_owned(),
  )]));
  let discovery = discover_browser_with_context(&context, "vivaldi").expect("discover Vivaldi");
  assert!(discovery
    .issues
    .iter()
    .all(|issue| !issue.code.starts_with("user_data_dir_policy")));
}

#[test]
fn an_unusable_policy_never_makes_an_absent_browser_fail() {
  let temp = TempDir::new("user-data-dir-policy-absent");
  let (_, context) = policy_context(&temp, Some("${machine_name}/Chrome".to_owned()));
  let discovery = discover_browser_with_context(&context, "chrome").expect("discover Chrome");
  assert!(discovery.profiles().is_empty());
  assert!(discovery
    .issues
    .iter()
    .all(|issue| super::super::super::is_informational_discovery_issue(issue.code)));
  for code in [
    "user_data_dir_policy_read_failed",
    "user_data_dir_policy_rejected",
  ] {
    assert!(super::super::super::is_informational_discovery_issue(code));
  }
  let profiles =
    super::super::profiles_for_listing("chrome", discovery).expect("absent, not failed");
  assert!(profiles.is_empty());
}

#[test]
fn an_unreadable_policy_store_is_reported_and_the_defaults_still_apply() {
  let temp = TempDir::new("user-data-dir-policy-unreadable");
  let platform = PlatformId::current().expect("supported host platform");
  let (_, mut context) = policy_context(&temp, None);
  context.user_data_dir_policy = UserDataDirPolicySource::Unreadable;
  let default_root = super::super::super::test_seams::channel_root(&context, "stable");
  seed_cookie(&default_root.join("Default"), true, "default", "value");

  let discovery = discover_browser_with_context(&context, "chrome").expect("discover Chrome");
  assert!(!discovery.profiles().is_empty());
  let failures = discovery
    .issues
    .iter()
    .filter(|issue| issue.code == "user_data_dir_policy_read_failed")
    .count();
  assert_eq!(failures, usize::from(platform != PlatformId::Linux));
}
