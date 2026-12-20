# Changelog

All notable changes to DeepWork. The format follows [Keep a Changelog](https://keepachangelog.com),
and versions follow [Semantic Versioning](https://semver.org) (see
[docs/PLATFORMS.md](docs/PLATFORMS.md#versions) for what that promises).

## [Unreleased]

## [0.4.0] - 2026-12-20

### Added

- **Website allowlist mode and exceptions**: Block all websites except an allowed list, with
  per-block website exceptions, per-allowlist block metadata, and rule-keyed throttling.
- **Automatic daily usage limits**: Meter app and web-filter usage automatically and enforce
  blocks once daily time limits are reached.
- **Window-title blocking**: Platform-gated wildcard window-title matching for app blocking.
- **Schedule controls and precision**: Pause a block's schedule or skip its next scheduled window
  across IPC, `deepworkctl`, and the GUI; minute-precision schedule inputs that preserve
  sub-30-minute grid ranges; end-time mode and overnight schedule splitting.
- **Recurring freeze schedules and advance warnings**: Configure recurring screen freezes and
  pre-block, freeze, and break-end advance warning notifications.
- **Cooldown locks, exit cooldowns, and split unlock scopes**:
  - New cooldown lock type, default random lock, and per-action exit/stop cooldowns with live
    undo-grace confirmation dialogs, grace expiry warnings, and grace extensions.
  - Separate session and settings unlock scopes with short grace timers and scope-aware unlock
    prompts across the GUI and CLI.
- **Import, export, duplication, and starter blocks**:
  - Import blocklists from Cold Turkey and LeechBlock.
  - Export and import versioned JSON configuration via the daemon.
  - Duplicate existing blocks in the GUI and CLI, and create starter blocks with one click on
    empty Focus pages.
- **Blocked website statistics, notifications, and diagnostics**:
  - Track daily blocked website counts by domain with JSON export (gated on web filter state with
    in-app Settings guidance).
  - Enriched HTTP block page and urgent cross-platform desktop notifications for blocked sites and
    break events.
  - Expose browser policy status, in-app diagnostics, and dismissible state recovery warnings in
    the GUI and CLI.
- **Linux allow-only Flatpak and Snap rules**: Verified Flatpak and Snap app ID rules for Linux
  allow-only mode.
- **CLI (`deepworkctl`)**: Added `break` and `end-break` commands (with break allowance shown in
  `status`), block duplication, and schedule pause / skip-next controls.

### Changed

- **Unified Focus view and editor workflow**: Consolidated Focus and Blocks into a unified Focus
  view; the block editor returns to the originating page and guards unsaved edits across
  navigation, unlock, save, and bulk-clear actions.
- **Searchable, paginated lists and dialogs**: Added live search filtering and *Show more*
  pagination to website lists; inline search, paging, and multi-select in the app chooser;
  persistent quick-start defaults; GTK4 keyboard shortcuts; and pre-filled confirmation dialogs
  for locked tray starts and extensions.
- **Settings, error handling, and offline recovery**: Always show the Settings page with
  platform-gated Freeze and OS-aware filter lists; unified plain-language error formatting; and
  typed connection/daemon error recovery on the offline screen with troubleshooting links.
- **Accessibility (WCAG 2.2) and responsive layout**:
  - Keyboard-accessible schedule grid and time-range editor, collapsible 14-day focus table,
    preserved keyboard focus across list rebuilds and view transitions, and explicit activation
    for calendar popovers and sidebar navigation.
  - Theme-aware contrast tokens, dynamic Pango text scaling, 320px compact reflow with linear
    ring fallback and single-column stats, WCAG 1.4.13 hover callouts, inline form error feedback,
    centralized screen reader announcements, visible lock text, dynamic tray descriptions, and
    WCAG 2.2 fixes for the daemon HTTP block page.
- **Performance and responsiveness**:
  - Moved GUI daemon IPC, app picker loading, and website import off the GTK main thread with
    persistent connections, versioned status polling, and lazy-loaded cached icons.
  - Split cold block catalogs from hot runtime/statistics state files; precompiled schedules, app
    rules, and cached enforcement plans; byte-native hosts rendering with coalesced writes;
    cached browser policy synchronization; async DNS resolution; and Linux `NETLINK_SOCK_DIAG`
    socket owner lookups with procfs fallback and a singleflight LRU DNS cache.

### Fixed

- `deepworkctl`: Fixed masked password prompts when unlocking, `--help` exit code, start command
  feedback, status details, and duplicate block-name lookup.
- Carried over break allowance usage across system time zone shifts.
- Resolved canonical executable paths for Linux allow-only mode and revalidated executables and
  command lines in the Linux `ProcFs` process cache.
- Rebound `lock_boot_id` unconditionally when starting a manual session.
- Bounded Windows named pipe handshake reads with overlapped timeouts.

### Security

- **Web filter and browser enforcement**: Reject TLS Encrypted Client Hello (ECH) extensions in
  the web filter; enforce a global website cap with bounded hosts and Firefox policy outputs;
  harden browser policy enforcement and Windows registry healing.
- **Process and privilege verification**: Verify Linux process identity with `pidfd` before
  sending termination signals; bind Linux allow-only rules to canonical root-owned executable
  paths; impersonate Windows named pipe clients and verify the Administrators SID.
- **Tamper resistance and reconciliation**: Added periodic enforcement reconciliation, immediate
  startup apply, structural `nftables` verification, fail-closed lock checks across uninstall and
  cleanup gates, and freeze mutation guards with Linux screen-lock verification.
- **Lock and clock hardening**: Enforced daemon-side unlock timing, backoff, rotation, CLI TTY
  guards, minimum break debit, break cooldown, Hardcore tunnel blocking, and cumulative clock-skew
  tracking across IPC and restarts.
- **State durability and password hashing**: Persist critical state synchronously with rolling
  backups, and offload PBKDF2 and state persistence outside locks with password hashing
  rate-limiting.
- Updated `rand` in `deepwork-core` to 0.10.5.

## [0.3.1]

### Fixed

- On Linux, sleep or suspend no longer counts as a clock change. Before, a scheduled block that
  was on when the computer went to sleep ran on after waking for as long as the computer had
  slept (for example until 3:00 instead of 17:00), and a strict lock kept it from being stopped.

### Security

- Updated serde and serde_json: serde 1.0.229 was yanked, and serde_json 1.0.154 has a published
  advisory.

## [0.3.0]

### Added

- Blocks can block all apps except some (Linux): *Block all apps except these* in the block's
  Applications section, or `deepworkctl add Focus only:heptabase`. Every other app is closed while
  the block is on; the desktop, services and what the system starts at login keep running.
- Daemon clients can read optional error codes for locked blocks, unsupported features,
  invalid input, and missing blocks. Responses still include a human-readable message.

### Fixed

- The service reports filesystem read errors at startup instead of starting with empty state.
  Failed state writes retry on the next service tick.

## [0.2.0]

### Added

- App blocking on Windows: programs and Store apps are closed while a block is on, for every
  person's account (never services). Programs that were open already are asked to close first, so
  they can save. The app picker lists the Start menu's apps with their icons, and those that are
  running.
- Filter lists: Windows apps.
- `deepworkctl add` takes apps: `deepworkctl add Games app:steam`.

## [0.1.1]

Security fixes, and smoother scrolling on Windows. Please update.

### Fixed

- Windows: scrolling and animations could stutter, because the app's frames were timed with
  Windows' coarse 15.6 ms timer. The app now asks for a 1 ms timer.

### Security

Fixes for problems found by code scanning:

- Without `config.json` (e.g. a Linux package installed from a root shell, where `SUDO_UID` isn't
  set), every local user could control DeepWork. Now only administrators may until users are
  added; the package also recognises installs through `doas`.
- Windows: the data folder could be prepared by a standard user before installation and keep
  their access; now a folder that doesn't belong to administrators is moved aside, and every
  permission in it is set from scratch. Lock-password hashes and the log are no longer readable
  by standard users. The installer no longer learns who started it from a file in the shared
  `Public` folder, and users who may not control DeepWork can no longer use up the service's
  connections by leaving its answers unread.
- Windows: keys that DeepWork created for browser policies are only removed when nothing else was
  put into them.
- Hardcore mode: all hardcore blocks together keep administrator rights away for at most 7 days in
  a row (chaining blocks, or turning a long session hardcore, no longer gets around it); then the
  rights come back for at least an hour.
- App blocking no longer closes processes of system accounts (services), and a program can't
  escape it by renaming itself to a protected name such as `bash`.
- HTTPS filter: every plain-HTTP request on a connection is checked, not just the first;
  connections that don't name their site are refused; the filter listens on ports chosen at
  start-up (no other user can occupy them first), limits the connections it relays, closes idle
  ones, and refuses web traffic instead of letting it through when it can't run.
- Adding websites to a locked block can no longer push its earlier websites out of the hosts
  file's subdomains or Chromium's 1,000-entry blocklist.
- Changing the time zone no longer ends a running scheduled block early.
- Firefox's encrypted DNS is only turned off while websites are blocked.
- The service no longer writes through, or reads, links in folders that non-administrators can
  change (macOS: Firefox's policy file in an app bundle a user owns).
- Windows: the app and `deepworkctl` only talk to the service's own pipe. A program that took its
  name while the service wasn't running no longer gets block passwords, and the service keeps
  enforcing blocks instead of failing to start.
- Changing the time zone and then, before the service noticed, deleting a scheduled block or
  turning its schedule off no longer gets around its lock Neither does changing it while
  the service is handling a request.
- Changing the breaks of a locked block (or adding schedule time before a running window) no
  longer jumps straight into a break: a new break rhythm starts with focus.
- After 5 wrong passwords in a row for a block, everyone has to wait between guesses, from 5
  seconds doubling up to 5 minutes.
- A hosts file that can't be read is left alone, and one that isn't UTF-8 keeps its bytes; the
  service no longer touches the hosts file at all when it has nothing to add or remove.
- Firefox policies that are changed during a block are kept when it ends (only the website
  filter and encrypted DNS settings are DeepWork's while it runs), and a `policies.json` that
  isn't valid JSON is left alone.
- Websites added to a block whose settings are protected until a date, while it isn't running, go
  behind its earlier websites, so they can't push those out of the hosts file's subdomains or
  Chromium's blocklist when it runs.
- Closing open connections when a website is added to a running block only closes outgoing web
  connections (ports 443 and 80) of people's programs (Linux: people's accounts; Windows: programs
  in someone's session). Giving a website the address of another machine no longer cuts off root's
  or a service's connections to it, or SSH and Remote Desktop sessions from it.
- One user can no longer use up all of the service's connections (on Windows for good), which kept
  everyone else, administrators included, from reaching it.
- Files the service replaces, such as `/etc/hosts` and `/etc/sudoers`, keep their SELinux label.
- HTTPS filter: a site name must lead to the address the connection goes to (by the system's DNS),
  for HTTPS and plain HTTP alike. Sending an allowed site's name (or an address in place of a
  name, however it is written) to a blocked site's server no longer reaches the blocked site, and the filter never
  connects anywhere the program didn't, so it can't be used to get past the firewall's
  encrypted-DNS and VPN rules. Plain HTTP by address only works for local networks (routers,
  printers). Connections through the filter are closed as soon as their site gets blocked, and one
  user can no longer take all of its connections.
- Hardcore mode on Linux: the sudo rule now goes at the end of `/etc/sudoers`, after every file it
  includes, so a file in `/etc/sudoers.d` that sorts later, or a rule after the include, can't
  grant sudo again. doas is denied to everyone a `permit` rule names, not only to `wheel` and
  regular accounts.

## [0.1.0]

First release, in beta.

### Linux

- Blocks of websites and apps, with schedules, breaks, pomodoro and daily allowances.
- Website blocking through `/etc/hosts` and browser policies (Chromium family and Firefox).
- Encrypted DNS blocking, an optional HTTPS filter (by site name, nothing decrypted) and VPN
  blocking.
- Locks: random text, password, strict, until restart, protected settings and hardcore mode.
- Freeze: lock the screen for a while.
- The GTK app with statistics, a top-bar indicator and notifications; `deepworkctl` for the
  command line.

### Windows (x64 and ARM64)

- Native installers that set up the DeepWork service, the app with its notification-area icon,
  the Start menu entry and `deepworkctl`.
- Website blocking through the hosts file and browser policies in the registry (Chrome, Edge,
  Brave, Chromium) and Firefox. Open connections to newly blocked sites are cut.
- Not yet on Windows: app blocking, Freeze, network protections, the *Until restart* lock and
  hardcore mode.

### Known limitations of this beta

- The Windows installers aren't code-signed yet: SmartScreen warns about them (*More info → Run
  anyway*), and some antivirus programs may be wary of a program that edits the hosts file.
- Tested automatically on Windows 11 ARM64, Windows Server 2025 x64, Debian 13 and Fedora 42
  (including a Microsoft Defender scan), but only lightly by hand on real PCs and desktops.
  Please report what doesn't work.
- An administrator can always end a block by stopping the service; see the
  [known limitations](https://github.com/ichbinstudent/deepwork/blob/main/docs/PLATFORMS.md#known-limitations).

[Unreleased]: https://github.com/ichbinstudent/deepwork/compare/v0.4.0...HEAD
[0.4.0]: https://github.com/ichbinstudent/deepwork/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/ichbinstudent/deepwork/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/ichbinstudent/deepwork/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/ichbinstudent/deepwork/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/ichbinstudent/deepwork/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/ichbinstudent/deepwork/releases/tag/v0.1.0
