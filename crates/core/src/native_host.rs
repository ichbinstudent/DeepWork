//! Cross-platform per-user WebExtension Native Messaging host manifest
//! registration and discovery.
//!
//! Writes native messaging host manifests exclusively to per-user directories
//! (Linux / macOS) or `HKCU` registry keys (Windows) so the desktop app can
//! pair companion browser extensions without administrator or root elevation.

use std::path::{Path, PathBuf};

/// Native messaging host identifier registered with Chromium and Firefox.
pub const NATIVE_HOST_NAME: &str = "io.github.ichbinstudent.deepwork";

/// Deterministic Chromium extension ID derived from the bundled
/// `extension/manifest.json` `"key"` field.
pub const DEFAULT_CHROMIUM_EXTENSION_ID: &str = "affbhkbblidmmbokjacjjbeglikdnmmf";

/// Fixed Firefox Gecko add-on ID declared in `extension/manifest.firefox.json`.
pub const FIREFOX_EXTENSION_ID: &str = "deepwork@ichbinstudent.github.io";

const NATIVE_HOST_DESCRIPTION: &str = "DeepWork read-only companion native messaging host";

/// Browser engine family determining manifest format (`allowed_origins` vs
/// `allowed_extensions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserFamily {
    Chromium,
    Firefox,
}

/// Browsers supported for per-user native messaging host registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeHostBrowser {
    Chrome,
    Chromium,
    Brave,
    Edge,
    Firefox,
}

impl NativeHostBrowser {
    /// All supported browsers in display order.
    pub const ALL: [Self; 5] = [
        Self::Chrome,
        Self::Chromium,
        Self::Brave,
        Self::Edge,
        Self::Firefox,
    ];

    /// All supported Chromium-family browsers.
    pub const CHROMIUM_BROWSERS: [Self; 4] =
        [Self::Chrome, Self::Chromium, Self::Brave, Self::Edge];

    /// Human-readable browser name (privacy-safe for UI and diagnostics).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Chrome => "Chrome",
            Self::Chromium => "Chromium",
            Self::Brave => "Brave",
            Self::Edge => "Edge",
            Self::Firefox => "Firefox",
        }
    }

    /// Engine family of this browser.
    pub const fn family(self) -> BrowserFamily {
        match self {
            Self::Chrome | Self::Chromium | Self::Brave | Self::Edge => BrowserFamily::Chromium,
            Self::Firefox => BrowserFamily::Firefox,
        }
    }

    /// Windows `HKCU` registry subkey for this browser's native messaging host.
    #[cfg(any(windows, test))]
    pub const fn windows_registry_subkey(self) -> &'static str {
        match self {
            Self::Chrome => {
                r"Software\Google\Chrome\NativeMessagingHosts\io.github.ichbinstudent.deepwork"
            }
            Self::Chromium => {
                r"Software\Chromium\NativeMessagingHosts\io.github.ichbinstudent.deepwork"
            }
            Self::Brave => {
                r"Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\io.github.ichbinstudent.deepwork"
            }
            Self::Edge => {
                r"Software\Microsoft\Edge\NativeMessagingHosts\io.github.ichbinstudent.deepwork"
            }
            Self::Firefox => {
                r"Software\Mozilla\NativeMessagingHosts\io.github.ichbinstudent.deepwork"
            }
        }
    }
}

/// Strictly validate a Chromium Extension ID before writing manifest JSON.
///
/// Chromium extension IDs are always exactly 32 lowercase ASCII letters in the
/// range `a`–`p` (base-16 encoded SHA-256 prefix). Rejecting anything else
/// prevents malformed `chrome-extension://` origins.
pub fn validate_chromium_extension_id(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter the 32-letter Extension ID from your browser.".to_string());
    }
    if trimmed.len() != 32 || !trimmed.bytes().all(|b| (b'a'..=b'p').contains(&b)) {
        return Err(
            "Extension ID must be exactly 32 lowercase letters (a–p), for example \
             affbhkbblidmmbokjacjjbeglikdnmmf."
                .to_string(),
        );
    }
    Ok(trimmed.to_string())
}

/// Build the Chromium native messaging host manifest JSON string.
pub fn chromium_manifest_json(launcher_path: &Path, extension_id: &str) -> Result<String, String> {
    let id = validate_chromium_extension_id(extension_id)?;
    let path_str = launcher_path.to_string_lossy();
    let value = serde_json::json!({
        "name": NATIVE_HOST_NAME,
        "description": NATIVE_HOST_DESCRIPTION,
        "path": path_str,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{id}/")],
    });
    serde_json::to_string_pretty(&value)
        .map(|mut s| {
            s.push('\n');
            s
        })
        .map_err(|e| format!("Failed to serialize Chromium manifest JSON: {e}"))
}

/// Build the Firefox native messaging host manifest JSON string.
pub fn firefox_manifest_json(launcher_path: &Path) -> String {
    let path_str = launcher_path.to_string_lossy();
    let value = serde_json::json!({
        "name": NATIVE_HOST_NAME,
        "description": NATIVE_HOST_DESCRIPTION,
        "path": path_str,
        "type": "stdio",
        "allowed_extensions": [FIREFOX_EXTENSION_ID],
    });
    let mut s = serde_json::to_string_pretty(&value).unwrap_or_default();
    s.push('\n');
    s
}

/// Result of registering per-user native messaging host manifests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationReport {
    /// Browsers whose native messaging host manifests were written.
    pub registered: Vec<NativeHostBrowser>,
    /// Launcher script path embedded in the written manifests.
    pub launcher_path: PathBuf,
}

/// Locate the bundled companion extension directory (containing `manifest.json`).
pub fn find_extension_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        // Windows installer places extension files in `<install_dir>/browser-extension`.
        candidates.push(exe_dir.join("browser-extension"));
        candidates.push(exe_dir.join("extension"));
        // Linux prefix install (`<prefix>/bin/deepwork` -> `<prefix>/share/deepwork/extension`).
        if let Some(prefix) = exe_dir.parent() {
            candidates.push(prefix.join("share").join("deepwork").join("extension"));
            // Development build (`target/debug/deepwork` -> `<repo>/extension`).
            if let Some(repo_root) = prefix.parent() {
                candidates.push(repo_root.join("extension"));
            }
        }
    }

    #[cfg(unix)]
    {
        candidates.push(PathBuf::from("/usr/local/share/deepwork/extension"));
        candidates.push(PathBuf::from("/usr/share/deepwork/extension"));
    }

    #[cfg(windows)]
    {
        if let Ok(pf) = std::env::var("ProgramFiles") {
            candidates.push(PathBuf::from(pf).join("DeepWork").join("browser-extension"));
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("extension"));
    }

    candidates
        .into_iter()
        .find(|dir| dir.join("manifest.json").is_file())
}

/// Locate the installed native messaging host launcher script
/// (`deepwork-native-host.sh` on Unix, `deepwork-native-host.cmd` on Windows).
pub fn find_native_host_launcher() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        #[cfg(windows)]
        {
            candidates.push(exe_dir.join("deepwork-native-host.cmd"));
        }
        #[cfg(unix)]
        {
            if let Some(prefix) = exe_dir.parent() {
                candidates.push(
                    prefix
                        .join("lib")
                        .join("deepwork")
                        .join("deepwork-native-host.sh"),
                );
                if let Some(repo_root) = prefix.parent() {
                    candidates.push(
                        repo_root
                            .join("extension")
                            .join("native-messaging")
                            .join("deepwork-native-host.sh"),
                    );
                }
            }
        }
    }

    #[cfg(unix)]
    {
        candidates.push(PathBuf::from(
            "/usr/local/lib/deepwork/deepwork-native-host.sh",
        ));
        candidates.push(PathBuf::from("/usr/lib/deepwork/deepwork-native-host.sh"));
    }

    #[cfg(windows)]
    {
        if let Ok(pf) = std::env::var("ProgramFiles") {
            candidates.push(
                PathBuf::from(pf)
                    .join("DeepWork")
                    .join("deepwork-native-host.cmd"),
            );
        }
    }

    if let Some(ext_dir) = find_extension_dir() {
        #[cfg(unix)]
        candidates.push(
            ext_dir
                .join("native-messaging")
                .join("deepwork-native-host.sh"),
        );
        #[cfg(windows)]
        candidates.push(
            ext_dir
                .join("native-messaging")
                .join("deepwork-native-host.cmd"),
        );
    }

    candidates.into_iter().find(|p| p.is_file())
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn linux_manifest_path(
    home_dir: &Path,
    xdg_config_home: Option<&Path>,
    browser: NativeHostBrowser,
) -> PathBuf {
    let config_dir = xdg_config_home
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home_dir.join(".config"));
    let filename = format!("{NATIVE_HOST_NAME}.json");
    match browser {
        NativeHostBrowser::Chrome => config_dir
            .join("google-chrome")
            .join("NativeMessagingHosts")
            .join(filename),
        NativeHostBrowser::Chromium => config_dir
            .join("chromium")
            .join("NativeMessagingHosts")
            .join(filename),
        NativeHostBrowser::Brave => config_dir
            .join("BraveSoftware")
            .join("Brave-Browser")
            .join("NativeMessagingHosts")
            .join(filename),
        NativeHostBrowser::Edge => config_dir
            .join("microsoft-edge")
            .join("NativeMessagingHosts")
            .join(filename),
        NativeHostBrowser::Firefox => home_dir
            .join(".mozilla")
            .join("native-messaging-hosts")
            .join(filename),
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn macos_manifest_path(home_dir: &Path, browser: NativeHostBrowser) -> PathBuf {
    let app_support = home_dir.join("Library").join("Application Support");
    let filename = format!("{NATIVE_HOST_NAME}.json");
    match browser {
        NativeHostBrowser::Chrome => app_support
            .join("Google")
            .join("Chrome")
            .join("NativeMessagingHosts")
            .join(filename),
        NativeHostBrowser::Chromium => app_support
            .join("Chromium")
            .join("NativeMessagingHosts")
            .join(filename),
        NativeHostBrowser::Brave => app_support
            .join("BraveSoftware")
            .join("Brave-Browser")
            .join("NativeMessagingHosts")
            .join(filename),
        NativeHostBrowser::Edge => app_support
            .join("Microsoft Edge")
            .join("NativeMessagingHosts")
            .join(filename),
        NativeHostBrowser::Firefox => app_support
            .join("Mozilla")
            .join("NativeMessagingHosts")
            .join(filename),
    }
}

#[cfg(any(target_os = "linux", test))]
fn linux_browser_config_root(
    home_dir: &Path,
    xdg_config_home: Option<&Path>,
    browser: NativeHostBrowser,
) -> PathBuf {
    let config_dir = xdg_config_home
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home_dir.join(".config"));
    match browser {
        NativeHostBrowser::Chrome => config_dir.join("google-chrome"),
        NativeHostBrowser::Chromium => config_dir.join("chromium"),
        NativeHostBrowser::Brave => config_dir.join("BraveSoftware").join("Brave-Browser"),
        NativeHostBrowser::Edge => config_dir.join("microsoft-edge"),
        NativeHostBrowser::Firefox => home_dir.join(".mozilla"),
    }
}

#[cfg(any(target_os = "macos", test))]
fn macos_browser_config_root(home_dir: &Path, browser: NativeHostBrowser) -> PathBuf {
    let app_support = home_dir.join("Library").join("Application Support");
    match browser {
        NativeHostBrowser::Chrome => app_support.join("Google").join("Chrome"),
        NativeHostBrowser::Chromium => app_support.join("Chromium"),
        NativeHostBrowser::Brave => app_support.join("BraveSoftware").join("Brave-Browser"),
        NativeHostBrowser::Edge => app_support.join("Microsoft Edge"),
        NativeHostBrowser::Firefox => app_support.join("Mozilla"),
    }
}

#[cfg(target_os = "linux")]
fn command_exists_on_path(bin: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(bin).is_file())
}

#[cfg(target_os = "linux")]
fn linux_browser_binary_installed(browser: NativeHostBrowser) -> bool {
    let bins: &[&str] = match browser {
        NativeHostBrowser::Chrome => &["google-chrome", "google-chrome-stable"],
        NativeHostBrowser::Chromium => &["chromium", "chromium-browser"],
        NativeHostBrowser::Brave => &["brave-browser", "brave"],
        NativeHostBrowser::Edge => &["microsoft-edge", "microsoft-edge-stable"],
        NativeHostBrowser::Firefox => &["firefox", "firefox-esr"],
    };
    bins.iter().any(|b| command_exists_on_path(b))
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn write_manifest_file(path: &Path, contents: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Could not create native messaging host directory: {e}"))?;
    }
    std::fs::write(path, contents)
        .map_err(|e| format!("Could not write native messaging host manifest: {e}"))
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn register_linux_in_root(
    home_dir: &Path,
    xdg_config_home: Option<&Path>,
    launcher_path: &Path,
    chromium_extension_id: Option<&str>,
    include_firefox: bool,
    check_path_binaries: bool,
) -> Result<RegistrationReport, String> {
    let mut registered = Vec::new();

    if let Some(ext_id) = chromium_extension_id {
        let json = chromium_manifest_json(launcher_path, ext_id)?;
        let detected: Vec<NativeHostBrowser> = NativeHostBrowser::CHROMIUM_BROWSERS
            .iter()
            .copied()
            .filter(|&b| {
                linux_browser_config_root(home_dir, xdg_config_home, b).exists()
                    || (check_path_binaries && {
                        #[cfg(target_os = "linux")]
                        {
                            linux_browser_binary_installed(b)
                        }
                        #[cfg(not(target_os = "linux"))]
                        {
                            false
                        }
                    })
            })
            .collect();
        let targets = if detected.is_empty() {
            NativeHostBrowser::CHROMIUM_BROWSERS.to_vec()
        } else {
            detected
        };
        for browser in targets {
            let dest = linux_manifest_path(home_dir, xdg_config_home, browser);
            write_manifest_file(&dest, &json)?;
            registered.push(browser);
        }
    }

    if include_firefox {
        let json = firefox_manifest_json(launcher_path);
        let dest = linux_manifest_path(home_dir, xdg_config_home, NativeHostBrowser::Firefox);
        write_manifest_file(&dest, &json)?;
        registered.push(NativeHostBrowser::Firefox);
    }

    Ok(RegistrationReport {
        registered,
        launcher_path: launcher_path.to_path_buf(),
    })
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn register_macos_in_root(
    home_dir: &Path,
    launcher_path: &Path,
    chromium_extension_id: Option<&str>,
    include_firefox: bool,
) -> Result<RegistrationReport, String> {
    let mut registered = Vec::new();

    if let Some(ext_id) = chromium_extension_id {
        let json = chromium_manifest_json(launcher_path, ext_id)?;
        let detected: Vec<NativeHostBrowser> = NativeHostBrowser::CHROMIUM_BROWSERS
            .iter()
            .copied()
            .filter(|&b| macos_browser_config_root(home_dir, b).exists())
            .collect();
        let targets = if detected.is_empty() {
            NativeHostBrowser::CHROMIUM_BROWSERS.to_vec()
        } else {
            detected
        };
        for browser in targets {
            let dest = macos_manifest_path(home_dir, browser);
            write_manifest_file(&dest, &json)?;
            registered.push(browser);
        }
    }

    if include_firefox {
        let json = firefox_manifest_json(launcher_path);
        let dest = macos_manifest_path(home_dir, NativeHostBrowser::Firefox);
        write_manifest_file(&dest, &json)?;
        registered.push(NativeHostBrowser::Firefox);
    }

    Ok(RegistrationReport {
        registered,
        launcher_path: launcher_path.to_path_buf(),
    })
}

#[cfg(windows)]
fn windows_user_manifest_dir() -> Result<PathBuf, String> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .ok_or_else(|| "LOCALAPPDATA environment variable is not set.".to_string())?;
    Ok(base.join("DeepWork").join("native-messaging"))
}

#[cfg(windows)]
fn register_hkcu_manifest(browser: NativeHostBrowser, manifest_path: &Path) -> Result<(), String> {
    let key = format!(r"HKCU\{}", browser.windows_registry_subkey());
    let value = manifest_path.to_string_lossy();
    let output = std::process::Command::new("reg.exe")
        .args(["add", &key, "/ve", "/t", "REG_SZ", "/d", &value, "/f"])
        .output()
        .map_err(|e| format!("Could not run reg.exe for {}: {e}", browser.name()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "Failed to register native host for {} ({})",
            browser.name(),
            stderr.trim()
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn windows_registry_key_exists(root: &str, subkey: &str) -> bool {
    let key = format!(r"{root}\{subkey}");
    std::process::Command::new("reg.exe")
        .args(["query", &key, "/ve"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Register per-user native messaging host manifests for detected browsers
/// without requiring root or administrator privileges.
///
/// - When `chromium_extension_id` is `Some(id)`, validates `id` strictly and
///   registers manifests for detected Chromium-family browsers (Chrome,
///   Chromium, Brave, Edge).
/// - When `include_firefox` is `true`, registers the Firefox native messaging
///   host manifest using the fixed Gecko add-on ID.
pub fn register_per_user_native_hosts(
    chromium_extension_id: Option<&str>,
    include_firefox: bool,
) -> Result<RegistrationReport, String> {
    let launcher = find_native_host_launcher().ok_or_else(|| {
        "DeepWork native host launcher script was not found. Reinstall DeepWork or run \
         install.sh to install it."
            .to_string()
    })?;

    #[cfg(target_os = "linux")]
    {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| "HOME environment variable is not set.".to_string())?;
        let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        register_linux_in_root(
            &home,
            xdg.as_deref(),
            &launcher,
            chromium_extension_id,
            include_firefox,
            true,
        )
    }

    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| "HOME environment variable is not set.".to_string())?;
        register_macos_in_root(&home, &launcher, chromium_extension_id, include_firefox)
    }

    #[cfg(windows)]
    {
        let dir = windows_user_manifest_dir()?;
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Could not create native messaging directory: {e}"))?;
        let mut registered = Vec::new();
        if let Some(ext_id) = chromium_extension_id {
            let json = chromium_manifest_json(&launcher, ext_id)?;
            let manifest_path = dir.join(format!("{NATIVE_HOST_NAME}.chromium.json"));
            std::fs::write(&manifest_path, &json)
                .map_err(|e| format!("Could not write Chromium manifest: {e}"))?;
            for browser in NativeHostBrowser::CHROMIUM_BROWSERS {
                register_hkcu_manifest(browser, &manifest_path)?;
                registered.push(browser);
            }
        }
        if include_firefox {
            let json = firefox_manifest_json(&launcher);
            let manifest_path = dir.join(format!("{NATIVE_HOST_NAME}.firefox.json"));
            std::fs::write(&manifest_path, &json)
                .map_err(|e| format!("Could not write Firefox manifest: {e}"))?;
            register_hkcu_manifest(NativeHostBrowser::Firefox, &manifest_path)?;
            registered.push(NativeHostBrowser::Firefox);
        }
        Ok(RegistrationReport {
            registered,
            launcher_path: launcher,
        })
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = (launcher, chromium_extension_id, include_firefox);
        Err("Per-user native host registration is not supported on this platform.".to_string())
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn detect_linux_registrations_in_root(
    home_dir: &Path,
    xdg_config_home: Option<&Path>,
) -> Vec<NativeHostBrowser> {
    NativeHostBrowser::ALL
        .iter()
        .copied()
        .filter(|&browser| linux_manifest_path(home_dir, xdg_config_home, browser).is_file())
        .collect()
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn detect_macos_registrations_in_root(home_dir: &Path) -> Vec<NativeHostBrowser> {
    NativeHostBrowser::ALL
        .iter()
        .copied()
        .filter(|&browser| macos_manifest_path(home_dir, browser).is_file())
        .collect()
}

/// Detect which browsers currently have a DeepWork native messaging host
/// manifest registered.
///
/// Returns only browser enum variants (no paths or usernames), making the
/// result safe to include in diagnostic exports.
pub fn detect_native_host_registrations() -> Vec<NativeHostBrowser> {
    #[cfg(target_os = "linux")]
    {
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
            return Vec::new();
        };
        let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        detect_linux_registrations_in_root(&home, xdg.as_deref())
    }

    #[cfg(target_os = "macos")]
    {
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
            return Vec::new();
        };
        detect_macos_registrations_in_root(&home)
    }

    #[cfg(windows)]
    {
        NativeHostBrowser::ALL
            .iter()
            .copied()
            .filter(|&browser| {
                let subkey = browser.windows_registry_subkey();
                windows_registry_key_exists("HKCU", subkey)
                    || windows_registry_key_exists("HKLM", subkey)
            })
            .collect()
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Vec::new()
    }
}

#[cfg(test)]
mod tests;
