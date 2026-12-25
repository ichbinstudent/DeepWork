//! What the editor says about websites, apps and other rules.

use deepwork_core::protocol::{Capabilities, WebsiteAllowlistCoverage as Coverage};

use crate::editor::draft::{BlockDraft, Rules};

fn platform_label(caps: &Capabilities) -> &str {
    if caps.os.is_empty() {
        "this system"
    } else {
        &caps.os
    }
}

pub(super) fn title(kind: Rules, allow_only: bool) -> &'static str {
    match kind {
        Rules::Sites if allow_only => "Allowed websites",
        Rules::Sites => "Websites",
        Rules::Exceptions => "Website exceptions",
        Rules::UrlPatterns => "URL patterns",
        Rules::UrlPatternExceptions => "URL pattern exceptions",
        Rules::Apps if allow_only => "Allowed applications",
        Rules::Apps => "Applications",
        Rules::WindowTitles => "Window titles",
    }
}

/// The title of a group with `count` rules.
pub(super) fn group_title(kind: Rules, allow_only: bool, count: usize) -> String {
    let (title, count) = (
        title(kind, allow_only),
        (count > 0).then(|| format_count(count)),
    );
    match (kind, count) {
        (Rules::UrlPatterns | Rules::UrlPatternExceptions, None) => {
            "URL patterns (extension)".into()
        }
        (Rules::UrlPatterns | Rules::UrlPatternExceptions, Some(count)) => {
            format!("URL patterns (extension, {count})")
        }
        (_, None) => title.into(),
        (_, Some(count)) => format!("{title} ({count})"),
    }
}

/// The title of the entry for new rules.
pub(super) fn add_title(kind: Rules, allow_only: bool, caps: &Capabilities) -> &'static str {
    match kind {
        Rules::Sites if allow_only => {
            "Allow website or URL path, e.g. docs.rs or youtube.com/@mitocw"
        }
        Rules::Sites => "Add website or URL path, e.g. reddit.com or youtube.com/shorts",
        Rules::Exceptions => "Add exception or path, e.g. youtube.com/@mitocw",
        Rules::UrlPatterns => "Add pattern, e.g. /reddit\\.com\\/r\\/news/ or *gambling*",
        Rules::UrlPatternExceptions => {
            "Add URL pattern exception, e.g. /youtube\\.com\\/watch\\?v=edu/"
        }
        Rules::Apps if !allow_only => "Add by process name, e.g. steam",
        Rules::Apps if caps.app_allowlist && cfg!(target_os = "linux") => {
            "Allow by path or sandbox ID, e.g. /usr/bin/firefox, flatpak:org.mozilla.firefox"
        }
        Rules::Apps => "Allow by process name, e.g. heptabase",
        Rules::WindowTitles => "Add keyword or wildcard pattern, e.g. YouTube or sports*",
    }
}

/// The browsers that take rules from DeepWork, and what to do for Firefox.
fn policy_browsers(caps: &Capabilities) -> (&'static str, &'static str) {
    let restart = " Restart Firefox if it's already open.";
    match (caps.chromium_policies, caps.firefox_policies) {
        (true, true) => ("Chrome, Edge, Brave, Chromium, and Firefox", restart),
        (true, false) => ("Chrome, Edge, Brave, and Chromium", ""),
        (false, true) => ("Firefox", restart),
        // A service that is older than the app doesn't say which ones.
        (false, false) => ("supported browsers", restart),
    }
}

/// The title and the subtitle of the switch that turns the list around.
pub(super) fn allow_only_texts(kind: Rules, caps: &Capabilities) -> (&'static str, String) {
    let missing = |what| {
        let os = platform_label(caps);
        format!("Isn't available on {os} yet — turn off to block specific {what} instead")
    };
    if kind == Rules::Apps {
        let subtitle = if caps.app_allowlist {
            "Only the apps on the list may run".into()
        } else {
            missing("apps")
        };
        return ("Block all apps except these", subtitle);
    }
    let subtitle = match caps.website_allowlist_coverage() {
        Coverage::Full => "Only the websites on the list may be reached".into(),
        Coverage::BrowserOnly => format!("Works only in {}", policy_browsers(caps).0),
        Coverage::None => missing("websites"),
    };
    ("Block all websites except these", subtitle)
}

fn sites_description(allow_only: bool, has_browser_only: bool, caps: &Capabilities) -> String {
    let coverage = caps.website_allowlist_coverage();
    let ((browsers, restart), os) = (policy_browsers(caps), platform_label(caps));
    let mut text = match coverage {
        _ if !allow_only => "Blocked in every browser. Subdomains are included.".into(),
        Coverage::Full => "Every other website is blocked while the block is on. Subdomains are \
                           included; websites of filter lists stay blocked."
            .into(),
        Coverage::BrowserOnly => format!(
            "Every other website is blocked in {browsers} while the block is on. Other browsers \
             and apps aren't filtered. Subdomains are included; websites of filter lists stay \
             blocked.{restart}"
        ),
        Coverage::None => format!(
            "Blocking all websites except these isn't available on {os} yet. \
             Websites of filter lists are still blocked."
        ),
    };
    if has_browser_only && (!allow_only || coverage == Coverage::Full) {
        if caps.browser_policies || caps.chromium_policies || caps.firefox_policies {
            let note = format!(" Entries with a path or * work only in {browsers}.{restart}");
            text += &note;
        } else {
            text += &format!(" Entries with a path or * don't work on {os}.");
        }
    }
    text
}

/// What the group of `kind` says about itself.
pub(super) fn description(kind: Rules, draft: &BlockDraft, caps: &Capabilities) -> String {
    let (allow_only, os) = (draft.is_allow_only(kind), platform_label(caps));
    match kind {
        Rules::Sites => return sites_description(allow_only, draft.has_browser_only_rules(), caps),
        Rules::Exceptions => {
            "Left open even if a list or website above would block them. Subdomains are included."
        }
        Rules::UrlPatterns | Rules::UrlPatternExceptions => {
            "Block addresses that match a regular expression (/pattern/), and websites with a \
             keyword in their name (*keyword*). Needs the DeepWork browser extension."
        }
        Rules::Apps if !allow_only => "Closed as soon as they start while the block is on.",
        Rules::Apps if !caps.app_allowlist => {
            return format!(
                "Blocking all apps except these isn't available on {os} yet. \
                 Apps of filter lists are still blocked."
            );
        }
        Rules::Apps if cfg!(target_os = "linux") => {
            "Every other app is closed while the block is on. On Linux, only system-installed \
             apps, system Flatpaks, and Snaps can be allowed; apps installed only for your \
             user account cannot be added. Your desktop and system services keep running; \
             apps of filter lists stay blocked."
        }
        Rules::Apps => {
            "Every other app is closed while the block is on. Your desktop and system \
             services keep running; apps of filter lists stay blocked."
        }
        Rules::WindowTitles if caps.window_titles => {
            "Windows whose title matches are asked to close while the block is on. \
             Plain text matches anywhere in a title (case-insensitive); use * for wildcard patterns."
        }
        Rules::WindowTitles if caps.os == "Linux" => {
            "Blocking by window title isn't available on Wayland sessions yet (supported on \
             Linux X11 and Windows). Existing rules are kept on this block."
        }
        Rules::WindowTitles => {
            return format!(
                "Blocking by window title isn't available on {os} yet (supported on Windows and \
                 Linux X11). Existing rules are kept on this block."
            );
        }
    }
    .into()
}

/// `n` with commas between the thousands.
pub(super) fn format_count(n: usize) -> String {
    let digits = n.to_string();
    let groups = digits.as_bytes().rchunks(3).rev();
    let groups: Vec<_> = groups.map(String::from_utf8_lossy).collect();
    groups.join(",")
}
