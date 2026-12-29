# Changelog

All notable changes to DeepWork. The format follows [Keep a Changelog](https://keepachangelog.com),
and versions follow [Semantic Versioning](https://semver.org) (see
[docs/PLATFORMS.md](docs/PLATFORMS.md#versions) for what that promises).

## [Unreleased]

## [0.7.0] - 2026-12-29

DeepWork gets a coach that looks over your shoulder, and the same blocks on all of your computers.
The browser extension is in the Chrome Web Store and in Firefox Add-ons now. Version 0.6.0 was never
published, so what is listed there is new for you, too: browsers on Linux connect to DeepWork without
any setup.

### Added

- **Sync**: Have the same blocks on all of your computers, Windows and Linux mixed, without an account and
  without a server of ours. They meet in a folder that Syncthing, OneDrive, Dropbox, or Google Drive has
  on each of them, or on your own Nextcloud, NAS, or other WebDAV server. The files there are encrypted.
  Set it up under *Settings → Sync & Backup*, and enter the code on the other computers. Blocks, your own
  lists, and settings are the same everywhere then, and a session that you start on one computer runs on
  the others as well, if you like. What is locked on one computer can't be weakened from another one.
  In the terminal: `deepworkctl sync`. See
  [docs/SYNC.md](https://github.com/ichbinstudent/DeepWork/blob/main/docs/SYNC.md).
- **Statistics of all computers**: With the sync, *Statistics* has the focus time, the streak, and the
  sessions of all of your computers, or of a single one. Time at two of them at once counts once.
- **Focus Coach**: An owl on a page of its own, *Coach*, that looks over your shoulder while you work on
  a goal. It introduces itself in three short steps. When you drift away from your goal or switch around
  a lot, it gives you a tip first, then asks, and only blocks if you carry on. It reminds you of breaks,
  notes what it noticed, and tells you afterwards how it went and what to try next time. What distracted
  you can wait in the *Parking Lot* until the session is over. Ongoing calls, for example in Teams, don't
  count as a distraction. Everything stays on your computer.
- **Focus Coach in a small window**: On Windows the mini-timer comes up with what the coach says, without
  taking the keyboard, and goes again by itself. Elsewhere you get notifications, unless you turn on
  *Coach → Pop up when I have something to say*.
- **Focus Coach learns from your answers**: It asks later about websites and apps that belong to your
  work, and sooner about those you park, separately for each workflow tag. *Distracts me* teaches it a
  website or an app it doesn't know. *Coach → Learned rules* shows what it learned, and lets you
  overrule or forget it.
- **Focus Coach strictness**: A slider sets how soon it hints and asks: *Strict* after half
  the time, *Lenient* after twice the time.
- **Focus Coach understands titles** (off by default): A small language model on your computer compares
  the titles of windows and tabs with your goal. Focus Coach then also notices a distracting video or
  article on websites it doesn't know or usually leaves alone, and is quiet about one that belongs to your
  goal. It only hints and asks about titles and never blocks for them. It downloads the model (33 MB)
  from huggingface.co if you want that. The model understands German and English.
- **Focus Coach insights**: After five sessions, the coach tells you how long your focus usually lasts,
  what distraction starts with, and at which time of day you are most focused. If your focus usually
  ends earlier, a new session offers a shorter duration. In the terminal: `deepworkctl coach insights`
  and `deepworkctl coach rules`.
- **Browser extension in the stores**: Add it from the
  [Chrome Web Store](https://chromewebstore.google.com/detail/affbhkbblidmmbokjacjjbeglikdnmmf) or from
  [Firefox Add-ons](https://addons.mozilla.org/firefox/addon/deepwork-companion/), where it now stays when
  you close Firefox. On Windows, Chrome and Brave add it by themselves; you can turn that off when you
  install DeepWork. *Settings → Block page → Set Up* has both addresses.
- **News list**: Google News is on it now.
- **Mini-timer**: It shows Focus Coach sessions too, with your goal, the time left, and what the coach
  says. *Settings → General → Show when a session starts* opens it by itself.

### Changed

- **Settings**: *Backup & Help* is called *Sync & Backup* now. The help is under *General*.
- **Browser extension**: DeepWork says when a browser has one that is too old for Focus Coach, which can't
  see your websites until the browser has updated it.
- **Keyboard shortcuts**: `Ctrl+2` opens *Coach*. *Freeze*, *Statistics*, and *Settings* have moved to
  `Ctrl+3` to `Ctrl+5`.

### Fixed

- **Block editor**: DeepWork no longer crashes when you type a number and go on to choose apps or lists
  without confirming it. `Ctrl+S` saves such a number, too.
- **Dialogs**: Closing one could crash DeepWork, above all when animations are turned off in the settings
  of the computer.
- **Browser extension**: Its popup was only a narrow strip. And a website that you open right after a block
  started shows DeepWork's page now, instead of the browser's own message.
- **Updates on Windows**: Installing a new version failed with "Access is denied" while a browser with the
  extension was open, and it took longer than necessary.
- **Tray icon on Windows**: It could go on saying that the service isn't running after DeepWork had started,
  although it was. Until the service has answered, it says *Connecting…* now, also on Linux.
- **Screen readers**: They say what the menus in *Statistics* are for, not only what is chosen.
- **Keyboard**: The focus stays where it was when a list in a dialog changes. An open menu closes when you
  switch to another page.

## [0.6.0] - 2026-12-25

### Added

- **Browser extension on Linux**: The packages and `install.sh` include the extension and connect
  browsers to DeepWork. Before, this took several steps by hand.
- **Help with adding the extension**: *Set Up* next to *Browser extension* in Settings shows what to do
  in your browser, and whether the extension is connected.

### Changed

- **Browser extension**: When it isn't connected, it says what to do about it.
- **Browser extension in Firefox**: It needs Firefox 142 or newer. It declares, as Mozilla requires,
  that the DeepWork app on your computer gets the names of blocked sites you open.

### Fixed

- **Browser extension in Firefox on Windows**: The installed folder only worked in Chrome, Edge and
  Brave. Firefox now has its own.

## [0.5.1] - 2026-12-25

### Changed

- **`deepworkctl`** shows the help of a command when it's used wrongly, and some error messages are
  worded differently.

### Fixed

- **Adding a URL pattern closed the app**: The app crashed when a URL pattern or an exception to one
  was added in the block editor, and changes to the block that weren't saved yet were lost.
- **URL patterns that aren't added yet** stay in their fields when a block is unlocked in the editor.
- **Ghost windows in Alt+Tab on Windows on ARM**: After closing the window to the tray, Alt+Tab still
  showed it and its menus as windows without a name.

## [0.5.0] - 2026-12-25

DeepWork is still in [beta](docs/PLATFORMS.md#beta).

### Added

- **Do Not Disturb**: DeepWork can turn off other apps' notifications while a block runs, and on
  again during breaks (GNOME, KDE Plasma, Xfce and Windows).
- **Sounds**: Chimes when blocks and breaks start, are about to end, or end, and background sounds to
  focus with. *Mute audio* in the tray menu silences them.
- **Usage limits per hour, period or week**: The allowed time can start over every 30 minutes up to
  every week, not only every day.
- **URL patterns**: Block addresses with a wildcard (`*news*`) or a regular expression in browsers
  with the DeepWork extension.
- **Queued sessions**: Sessions planned with *Start Later* show on the Focus page and in the block
  editor, where they can be cancelled.
- **Freeze schedule guard**: The Freeze page, the tray menu and `deepworkctl freeze` show why a freeze
  can't be skipped or changed any more, and can bring back one that was skipped.
- **Help for each command**: `deepworkctl help <command>` and `deepworkctl <command> --help` show that
  command's options. A wrong command or option says what's wrong instead of printing all of the help.
- **Man pages and app store metadata** come with `install.sh` too.
- **Encrypted DNS blocking on Windows**: As on Linux, browsers and other apps can't look up blocked
  sites at well-known DNS-over-HTTPS/TLS servers while websites are blocked. *Block encrypted DNS* in
  Settings turns it off.
- **A notice when Firefox has to be restarted to open sites again**: Firefox keeps the blocked sites
  it read when it started, even after the block has ended.

### Changed

- **Settings in tabs**, with shorter and plainer descriptions.
- **Clearer block editor**: The parts most people need come first, and times show only while they're
  used. The schedule grid is easier to read, and schedules are summed up like "Weekdays 09:00–17:00,
  weekends 10:00–15:00".
- **Works in narrow windows**: Every page fits a window as narrow as a phone. The app also opens in the
  size you left it in.
- **Larger text on Windows**: The app uses the text size of current Windows apps; small text was hard
  to read.
- **No window shadow**: GTK's drop shadow is gone on every platform. A thin line marks the edge of each
  window.
- **Statistics count in hours** ("28h 10m" instead of "1d 4h").
- **New blocks get a colour of their own** as long as there's one left.
- **`deepworkctl status` and `lists`** keep their columns lined up and leave out what a block doesn't
  use. Commands in hints can be pasted, also for blocks with spaces in their names. `status` shows how
  much of a usage limit is left.
- **Windows installer**: It shows DeepWork's own pictures and is dark when Windows is.
- **Block page**: "Hide countdown" replaces "Pause countdown", which sounded like it pauses the block.

### Fixed

- **DeepWork didn't work on a new Windows computer** ("VCRUNTIME140.dll was not found") until another
  program had installed the Visual C++ runtime. It no longer needs it. The installer now also says so
  if the service doesn't start.
- **Notifications stayed off for good** if the app was killed during a block with Do Not Disturb, for
  example by an update on Windows or by signing out. The app now turns them on again at its next
  start, and quits properly when the installer or the system asks it to.
- **Allow-only blocks covered this computer**: While a block that allows only some websites ran,
  browsers also refused `localhost`, local files and their own tools.
- **Cut-off dialogs**: Dialogs grow with their content, so unlock texts and error messages are never
  cut off, and the main button stays in view. They also get wider when the system uses large text.
- **Accidental changes while scrolling**: The mouse wheel no longer changes times and volumes on its
  way down a page.
- **Sessions split by an update**: Restarting the service during a block no longer splits the session
  in the history or announces the block again.
- **"Skip next" and "Pause schedule"** name the weekly window they're about, not a one-off session
  that comes before it.
- **Screen readers**: Fields for numbers (minutes, breaks, limits) were hidden from them, and buttons
  only said "Start" or "Stop" without the name of the block. Pages in the sidebar and lists have
  names too.
- **Browser extension**: It notices when the service has stopped; before, it kept showing "Connected"
  and the old blocks. DeepWork no longer asks to restart Firefox while the extension blocks there
  already.
- **Settings can't get lost** any more when the app or the computer stops while they're saved.
- **Tray menu on Linux**: In GNOME, entries got mixed up after a block started or ended: old names
  stood between the entries, and some couldn't be clicked. In KDE Plasma, submenus could open outside
  the screen. *Show timer in top bar* is gone where the desktop can't show it (KDE Plasma and Xfce).
- **Window titles and active windows on Linux with X11**: The service looked only once, before anyone
  had signed in, whether they are available, so they seldom were. On Wayland, where they aren't,
  the app could offer them.
- **KDE Plasma**: The tray icon was black on a dark panel, and some symbols in the app were missing or
  in colour. When a blocked app or site was opened again, no notification showed.
- **Outdated notifications on Linux**: Warnings such as "Starting in 5 min" or "Your computer will stay
  locked" stayed on the screen after the block or freeze had started or ended.
- **Changes of the system clock**: An ended freeze or editing lock came back when the clock was set
  back, for example by a flat clock battery or by another system on the same computer. A clock change
  could also put a running block into a break early; it now keeps its rhythm of focus and breaks.
- **Hardcore mode** also refuses GRE tunnels over IPv6.
- **Missing icons on Debian and Ubuntu** when recommended packages aren't installed: the package now
  asks for the library that draws them.
- **Firefox that was already open got around blocks**: New versions of Firefox can take a site's
  address from a second DNS record, which the hosts file has no say in, so Discord and other sites
  behind Cloudflare stayed reachable until a restart. Lookups of blocked sites are now refused as
  well, on Linux and Windows.
- **Missing encrypted DNS servers**: The addresses that Chrome and Firefox use for Cloudflare today,
  and those of a few other services, weren't blocked.
- **Pages open over HTTP/3 stayed usable** when a block started, for as long as the browser kept the
  connection, for example on YouTube. HTTP/3 to newly blocked sites is now refused for a moment, on
  Linux and Windows, so that browsers have to connect again.
- **Browsers that already run on Windows** only noticed after up to 15 minutes that a block started
  or ended, unless the hosts file covered it. Blocks that allow only some websites did nothing in them
  until then. They now follow within a second.
- **Freeze did nothing on Windows** where a policy or a tuning tool had turned off locking the computer.
  It now leads to the sign-in screen there, as *Switch user* does.
- **Tiny text on Windows on ARM**: The app ignored display scaling between 125 % and 175 %.
- **First window with larger text**: With display scaling of 150 % on Windows, or large text on Linux,
  the app opened too small for its sidebar. Its first size now goes by the text and the screen.
- ***Until restart* lock on Windows**: It relied on a counter that Windows doesn't document, and would
  never have ended on a computer where that stands still. (If such a lock is on while you update from an
  older version, it ends with the update.)
- **App counts** on blocks and lists covered all systems and counted an app twice when it goes by two
  names. They now count the apps of this system, each once.
- **Protected browsers on Windows**: The app always listed five browsers. It now names those that are
  installed.
- **Tray icon on Windows**: It opens the app again after the window was closed from outside, for
  example by *End task*.
- **Window titles in Store apps** (Windows) are found, also in programs that run as administrator.
- **DeepWork couldn't be removed while its service was stopped**: The uninstallers and packages start
  the service to ask whether a block is locked. If it doesn't start, the saved blocks decide. The
  Linux packages also close the app.
- **`install.sh`** waits until the service answers, finds `nft` in `/usr/sbin`, and refuses to install
  over a package. `--help` shows how to use the scripts instead of running them.
- **Fedora package** asks for the right sound library.

### Security

- **Time zone**: It can't be changed to get around a block or freeze that is about to start.
- **Windows**: Programs without administrator rights can't stop the helper that closes windows with a
  blocked title. If it stops anyway, it's back within seconds.

## [0.4.3] - 2026-12-24

### Added

- **Browser extension on Windows**: The installer includes the extension for Chrome, Edge and Brave
  and connects it to the service, so blocked HTTPS sites can show DeepWork's page instead of the
  browser's own message.

### Changed

- **New block page**: A large ring counts down to the end of the block, next to the blocked site and
  your message. When the block ends, the page offers to open the site.
- **Extension without access to websites**: In Chrome, Edge and Brave the extension no longer asks to
  read and change data on all websites. DeepWork's browser policy blocks the sites, and the extension
  only shows the page.
- **Smoother app on Windows on ARM**: The app draws with the graphics chip instead of the
  processor, so scrolling and animations no longer stutter.

### Fixed

- **No standstill without the tray icon**: On Windows the app could stop for five seconds when it
  had a message to show and its icon wasn't in the taskbar.

### Security

- **Browser policy stays on with the extension**: While the extension was connected in one browser,
  Chrome, Edge and Brave lost DeepWork's website policy, so private windows and browsers without the
  extension could open sites outside an *allow only* list. The extension now replaces the browser's
  message, and the policy stays.

## [0.4.2] - 2026-12-23

### Fixed

- **Confirmations did nothing with animations turned off**: Starting a locked block, freezing,
  cancelling a scheduled session and other confirmed actions were silently cancelled when Windows'
  *Animation effects* (or GTK's animations) were off.
- **Blank texts**: The *Activity & usage metering* heading and messages naming a block with `&` or
  `<` are shown again.
- **Sandbox on Windows**: `deepwork-daemon --sandbox` accepts connections without administrator
  rights, and an app started with `DEEPWORK_SOCKET` is separate from the installed one.
- **Automation hooks on Windows**: Commands with quotes, such as paths with spaces, failed.
- **Browser extension on Windows**: The native messaging launcher finds the service next to it
  instead of on the `PATH`.
- **Linux packages**: `.deb` and `.rpm` recommend `curl`, which refreshing custom lists needs.
- **Documentation**: The README and privacy notes describe Freeze and *Until restart* on Windows,
  custom list downloads, session history and other features added in 0.4.1.

## [0.4.1] - 2026-12-23

### Added

- **MV3 companion browser extension**: Added a Manifest V3 companion extension (Chromium and
  Firefox) communicating with `deepwork-daemon --native-host` over read-only Native Messaging to
  render DeepWork's in-tab block page or redirect URL for blocked HTTPS and HTTP sites without TLS
  interception, with automatic fail-safe fallback to browser policies and hosts blocking.
- **Custom block messages, rotating quotes, and redirects**: Configure per-block custom
  block-page messages, rotating motivational quotes, and HTTP/extension redirect URLs.
- **Reusable custom website lists**: Create and share named custom website lists across blocks
  with client-side HTTPS URL refresh, deletion confirmation, and lock/cooldown protection.
- **Windows Freeze and Until-restart locks**: Added Freeze screen locking and *Until restart*
  locks on Windows using a volatile registry boot ID.
- **One-off scheduled sessions ("Start Later")**: Persist one-off future sessions with commitment
  lock enforcement and automatic undo-grace termination on start.
- **Floating mini-timer and global hotkeys**: Added a dedicated floating mini-timer window, native
  OS global hotkeys, shortcut settings, and a keyboard shortcuts overlay.
- **Pomodoro long breaks and Start dialog toggle**: Added configurable Pomodoro long breaks and a
  Pomodoro toggle directly in the Start dialog.
- **Per-block statistics, session history, and exports**: Added per-block daily statistics,
  session history with editable notes, daily streak goal, date-range filtering, and CSV/JSON
  export.
- **Focus search, multi-block start, and onboarding**: Added a Focus search bar (including running
  blocks), multi-block session start, an empty-state import action, and a protection readiness
  card.
- **Tray controls and automation hooks**: Added a tray freeze submenu and per-block schedule
  controls, a user-session GUI hook runner, and a `deepworkctl` JSON event stream.
- **Offline diagnostics and CLI reporting**: Added offline copy controls, diagnostic log report
  export, and CLI diagnostics in `deepworkctl`.

### Changed

- **Focus, schedule, and block editor workflow**:
  - Unified Focus rows with a wrapping layout and schedule menu; added exact minute-span schedule
    rendering with partial-cell protection and undo; supported plain window-title keyword
    matching; and stashed pending input per mode with gated website exceptions.
  - Upgraded Cold Turkey, LeechBlock, and JSON importers for 0.4.0 rules with categorized feedback,
    rule-aware usage limit validation, and an in-dialog *Restart Cooldown* button.
  - Replaced post-unlock modal alert dialogs with non-blocking toast feedback, unified inline
    modal errors, and scoped *Select all* to visible rows.
- **Foreground and idle usage gating**: Gate daily usage metering and focus statistics on
  foreground windows and OS idle time (using kernel input timestamps on Linux and a persistent
  `--session-guard` helper on Windows).
- **Firefox restart tracking and Linux launcher handling**: Track Firefox restarts via the process
  table and surface policy warnings in the GUI and CLI; unwrap Linux `Exec=env` launchers and
  group incompatible allow-only apps.
- **Canonical repository links**: Updated website, issue tracker, and repository links across the
  About dialog, documentation, and packaging/installer metadata to point to
  `https://github.com/ichbinstudent/DeepWork`.

### Fixed

- **Schedules, clocks, and undo grace**: Preserved scheduled blocks and freezes across backward
  clock jumps, reconciled clock and time zone during cleanup, ended undo grace when scheduled,
  usage-limit, or one-off windows start, and scoped Pomodoro overrides to manual-only windows.
- **Firefox policies and Windows registry**: Enforced fail-closed Firefox exception filtering and
  Windows registry policy reconciliation.
- **Statistics and Freeze tracking**: Fixed Freeze statistics tracking, session history note
  preservation, dense chart rendering, and filtered search exports.
- **Cooldowns, custom lists, and notifications**: Derived cooldown phase in `deepwork-core` with
  inline modal error display, hardened custom list refreshes/deletions/save feedback, routed
  `window_blocked` alerts and enforcement notifications to Focus, and fixed `UntilPicker` calendar
  confirmation.
- **Test stability**: Stabilized flaky Linux CI daemon tests (including
  `concurrent_reads_stay_fast_during_password_operations`) and migrated statics to `LazyLock` and
  `LazyCell`.

### Security

- **Commitment horizons, usage-limit locks, and exit cooldowns**:
  - Enforced daemon-side pre-window commitment horizons for locked scheduled blocks and imminent
    one-off sessions, preventing `warning_minutes` shrinking bypasses.
  - Locked daily usage limits while metering today; guarded freeze schedules with lock checks and
    pre-freeze cooldowns; and enforced exit cooldowns, lock checks, and cleanup across custom
    lists, config imports, GUI, tray, and CLI.
  - Capped cooldown unlock claim extensions and lifetime, cleared armed cooldowns on freeze, and
    guarded metering and block-page fields in settings and imports.
- **Web filter and data validation**: Refused TLS ECH and enabled DoH blocking during website
  usage metering; blocked private IP ranges and disabled `curl` URL globbing during custom list
  URL refreshes; validated imported stats dates and session IDs; and neutralized all exported CSV
  cells against formula injection.
- **Linux and X11 hardening**: Verified X11 auth files, peer sockets, server identity, root-owned
  protected executables, and client PIDs via X-Resource (failing closed); verified executable
  identity and narrowed scope exemptions for Linux sandboxes; and read `.flatpak-info` with
  non-blocking bounded regular-file checks.
- **Windows hardening**: Verified system file ownership in window-title protection, bounded
  session helper stdout reads with overlapped I/O, and replaced wall-clock fallback boot IDs with
  a volatile registry key.

### Performance

- **Linux web filter and daemon**: Replaced the thread-per-connection proxy relay with an `epoll`
  reactor and lookup pool; capped per-tick proxy blocked counts with overflow and O(1) DoH lookup;
  short-circuited `Enforcer::diff_plan` with `Arc::ptr_eq`; indexed per-block denied rules and
  stripped excepted hosts by suffix; and deduplicated Firefox policy arrays.
- **Desktop and platform polling**: Offloaded Linux idle polling and `loginctl` verification to
  background workers with batched calls; reused persistent X11 connections with cached atoms and
  title-first checks; replaced one-shot Windows window/activity helpers with a persistent
  `--session-guard` process; and cached Windows Chromium registry policy inputs using
  `RegQueryInfoKeyW` key stamps.
- **GUI responsiveness**: Paginated app chooser rows with deferred icon loading and indexed rule
  sync; maintained incremental browser-scope indexes in `BlockDraft`; and moved file I/O and JSON
  processing onto async GIO helpers and worker threads.

### Accessibility

- Upgraded shared GUI layout primitives for fluid reflow across viewports and standardized page
  and action-button row accessibility semantics.
- Unified timed dialog accessibility with unlock claim extension RPC, wired shared accessibility
  helpers across Statistics and custom list dialogs, and extended focus-restoration helpers across
  view transitions.
- Fixed schedule `SpinButton` accessibility and validation, disabled `Tab` capture in the custom
  list website editor with proper labeling, fixed Blocking limits scroller focus, and unified
  `FormError`, toast, and modal screen-reader announcements.

### CI & Tooling

- Pinned workflow container images to immutable `@sha256` digests with automated GitHub
  App-authenticated refresh, added a scheduled `cargo-deny` dependency advisories workflow, and
  added branch ruleset validation and drift detection for `main`.
- Added shared `namcap` Arch PKGBUILD linting, tarball provenance verification and Arch package
  attestation in `pacman.yml`, bounded download retries, and packaging tool caches.
- Split `windows-gui-check` from `windows-app`, overlapped daemon builds and E2E exit cooldowns,
  cached Windows packaging tools with MSYS2 fallback, added WinDefend RPC retries and
  hosts-cleanup polling after Windows uninstall, and wired local checks into `justfile` and
  `.githooks/pre-commit`.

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
  [known limitations](https://github.com/ichbinstudent/DeepWork/blob/main/docs/PLATFORMS.md#known-limitations).

[Unreleased]: https://github.com/ichbinstudent/DeepWork/compare/v0.7.0...HEAD
[0.7.0]: https://github.com/ichbinstudent/DeepWork/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/ichbinstudent/DeepWork/compare/v0.5.1...v0.6.0
[0.5.1]: https://github.com/ichbinstudent/DeepWork/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/ichbinstudent/DeepWork/compare/v0.4.3...v0.5.0
[0.4.3]: https://github.com/ichbinstudent/DeepWork/compare/v0.4.2...v0.4.3
[0.4.2]: https://github.com/ichbinstudent/DeepWork/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/ichbinstudent/DeepWork/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/ichbinstudent/DeepWork/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/ichbinstudent/DeepWork/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/ichbinstudent/DeepWork/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/ichbinstudent/DeepWork/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/ichbinstudent/DeepWork/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/ichbinstudent/DeepWork/releases/tag/v0.1.0
