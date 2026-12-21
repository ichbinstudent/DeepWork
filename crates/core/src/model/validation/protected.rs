/// Process names that must never be killed, no matter what a user enters.
const PROTECTED: &[&str] = &["deepwork", "deepwork-daemon"];

/// Those of the desktop and its sessions, per system (lowercase, on Windows
/// without `.exe`).
#[cfg(not(any(windows, target_os = "macos")))]
const PROTECTED_HERE: &[&str] = &[
    "systemd",
    "init",
    "dbus-daemon",
    "dbus-broker",
    "gnome-shell",
    "gnome-session-binary",
    "kwin_wayland",
    "kwin_x11",
    "plasmashell",
    "xorg",
    "xwayland",
    "gdm",
    "sddm",
    "lightdm",
    "sshd",
    "login",
    "sudo",
    "su",
    "pkexec",
    "polkitd",
    "bash",
    "zsh",
    "fish",
    "sh",
    "dash",
    "pipewire",
    "wireplumber",
    "pulseaudio",
    "networkmanager",
    "mutter",
    "loginctl",
    "systemctl",
    "kworker",
    "xdg-desktop-portal",
];

#[cfg(windows)]
const PROTECTED_HERE: &[&str] = &[
    "applicationframehost",
    "atbroker",
    "audiodg",
    "cmd",
    "conhost",
    "consent",
    "credentialuibroker",
    "csrss",
    "ctfmon",
    "deepworkctl",
    "dllhost",
    "dwm",
    "explorer",
    "fontdrvhost",
    "livecaptions",
    "lockapp",
    "logonui",
    "lsaiso",
    "lsass",
    "magnify",
    "msiexec",
    "narrator",
    "openconsole",
    "osk",
    "powershell",
    "pwsh",
    "rundll32",
    "runtimebroker",
    "searchhost",
    "securityhealthsystray",
    "services",
    "shellexperiencehost",
    "shellhost",
    "sihost",
    "smss",
    "spoolsv",
    "startmenuexperiencehost",
    "svchost",
    "taskhostw",
    "textinputhost",
    "userinit",
    "utilman",
    "voiceaccess",
    "wininit",
    "winlogon",
    "wudfhost",
];

#[cfg(target_os = "macos")]
const PROTECTED_HERE: &[&str] = &[
    "deepworkctl",
    "bash",
    "cfprefsd",
    "controlcenter",
    "controlstrip",
    "coreauthd",
    "coreservicesuiagent",
    "distnoted",
    "dock",
    "finder",
    "kernel_task",
    "launchd",
    "launchservicesd",
    "login",
    "loginwindow",
    "lsd",
    "notificationcenter",
    "secd",
    "securityagent",
    "sh",
    "sshd",
    "su",
    "sudo",
    "systemuiserver",
    "tccd",
    "universalaccessd",
    "usereventagent",
    "windowmanager",
    "windowserver",
    "zsh",
];

pub fn is_protected_process(name: &str) -> bool {
    let n = name.to_lowercase();
    let n = if cfg!(windows) {
        n.strip_suffix(".exe").unwrap_or(&n)
    } else {
        &n
    };
    PROTECTED.contains(&n) || PROTECTED_HERE.contains(&n) || (cfg!(windows) && is_shell_package(n))
}

/// Packages that are parts of Windows (Start menu, search, Settings): their
/// family names end in its publisher id.
pub(crate) fn is_shell_package(family: &str) -> bool {
    family.to_lowercase().ends_with("_cw5n1h2txyewy")
}
