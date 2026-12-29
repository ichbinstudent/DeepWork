# Supported systems, features and versions

## Supported systems

| | Supported | Notes |
| --- | --- | --- |
| **Windows** | Windows 11, and Windows 10 22H2 (build 19045) or later | x64 and ARM64, each with its own native installer. Windows Server may work but isn't supported. |
| **Linux** | x86_64 with systemd, GTK 4.14+ and libadwaita 1.7+ | The packages are tested on Debian 13, Fedora 42 and Arch. Ubuntu 25.04+ and other current distributions should work too. |
| **Linux desktops** | GNOME, KDE Plasma, and others with StatusNotifierItem tray support | On GNOME the tray icon needs the AppIndicator extension; without it you can still keep the floating mini-timer open to track countdowns and keep the app alive when closing the main window. |
| **Browsers** | Chrome, Edge, Brave, Chromium, Vivaldi (Linux), Firefox | Every browser is covered by the hosts file. The Chromium family also gets an enterprise URL blocklist, and Firefox gets a policy file at its next start. |
| **Not supported** | macOS, Linux on ARM (aarch64), 32-bit systems | aarch64 Linux can be built from source but isn't tested. The macOS code compiles but has never run. |

Immutable Linux distributions (Fedora Atomic, SteamOS, Bazzite) aren't supported by the install
script: it writes to `/usr/local` and `/etc`. Flatpak, Snap and AppImage can't install a system
service, so DeepWork isn't offered in those formats.

## Features per platform

The service reports what it can do on each system. The app hides or disables everything else,
and the service refuses it.

| Feature | Linux | Windows |
| --- | --- | --- |
| Website blocking (hosts file) | ✅ | ✅ |
| Cutting off sites that are already open | ✅ | ✅ |
| Browser policies (URL blocklist, secure DNS off) | ✅ | ✅ |
| App blocking | ✅ | ✅ |
| Blocking all apps except some | ✅ | — |
| Encrypted DNS blocking | ✅ | ✅ |
| HTTPS filter, VPN blocking | ✅ | — |
| Freeze (lock the screen) | ✅ | ✅ |
| Locks: random text, password, strict, protected settings | ✅ | ✅ |
| *Until restart* lock | ✅ | ✅ |
| Hardcore lock | ✅ | — |
| Tray icon | ✅ | ✅ |
| Floating mini-timer | ✅ (best-effort on-top) | ✅ (always-on-top) |
| Focus Coach | ✅ (websites with the browser extension; apps on X11 only) | ✅ |
| [Sync](SYNC.md) between computers | ✅ | ✅ |
| Do Not Disturb during blocks | ✅ (GNOME, KDE Plasma, Xfce) | ✅ |
| Sounds | ✅ | ✅ |
| Running-app picker | ✅ | ✅ |

### Known limitations

**Both:**
- A user with administrator (root) rights can always end a block: stop the service, edit the
  hosts file, or uninstall DeepWork once the lock is over. DeepWork makes giving up harder; it
  can't make it impossible for an administrator. Use a standard account for everyday work, or
  hardcore mode on Linux.
- Browsers that use their own encrypted DNS or a proxy can get around the hosts file. DeepWork
  turns secure DNS off in the browsers it manages policies for, and blocks well-known encrypted-DNS
  servers. Proxy and VPN extensions in the Chromium family and Firefox are
  covered by the URL blocklist.
- A Firefox that was already open when a block starts can still open a site it visited just before for
  up to five minutes, unless the DeepWork extension is connected.
- Firefox removes the DeepWork extension when it's closed, until Mozilla has signed it. Until then it has
  to be added again after each start.
- A page that is already open loses its connection when a block starts, but its tab stays open
  (it shows the site's own "offline" state until it is reloaded).
- Schedules follow the computer's time zone (on Windows any user may change it). Changing it
  doesn't end a scheduled block that is running, but later scheduled times move with it.

**Windows:**
- Firefox only gets its policy when it's installed for all users in the usual folder
  (`C:\Program Files\Mozilla Firefox`). Copies from the Microsoft Store or in other folders are covered
  by the hosts file alone, so blocks that allow only some websites don't work in them.
- The HTTPS filter, VPN blocking and hardcore mode aren't available yet.
- Windows Fast Startup (hybrid shutdown) preserves kernel session state across a normal *Shut down*,
  so unlocking an *Until restart* lock requires a full **Restart** (not *Shut down* followed by
  turning the PC back on).
- The installer isn't code-signed yet, so Windows SmartScreen warns about it.
- Locks only stop standard users: an administrator can stop the DeepWork service.
- Programs that were open when a block starts are asked to close, and closed after 10 seconds if
  they don't; unsaved work in them is lost.
- Web apps that Chrome or Edge installed run in the browser, so they can't be blocked as apps
  (block their website instead).

**Linux:**
- *Block all apps except these* closes the apps your desktop started as apps: those it runs in
  their own systemd unit (`app-*`, as GNOME, KDE Plasma and Flatpak do, and snaps). The
  desktop itself, services, and what the system starts at login (`/etc/xdg/autostart`: input
  methods, applets) keep running. On desktops that don't start apps in units of their own (e.g. a
  window manager started without systemd), it closes nothing but the filter lists' apps.
- Hardcore mode removes administrator rights through sudo, doas, polkit and the root password.
  Other ways to become root (a root shell left open, `su` with another password, physical access)
  aren't covered.
- The DeepWork extension may not be able to connect in browsers installed as a Flatpak or Snap (Ubuntu's
  Firefox is a Snap), because they are kept apart from the rest of the system.
- On Wayland, no program may see which window is in front. Focus Coach then only notices websites, and
  only with the browser extension; usage limits count apps whenever they run.
- The floating mini-timer runs as a compact utility window. Always-on-top pinning is best-effort on
  Linux because Wayland compositors restrict client-initiated always-on-top positioning; under X11
  or Wayland you can use your window manager's "Always on Top" window action if needed.

## Beta

DeepWork 0.x is **beta** on both systems: complete for everyday use, but not yet widely tested.
On Windows, *beta* also means the installer isn't code-signed yet and DeepWork has had little
testing on real PCs. The label is used the same way in the README, the app's About dialog and the
release notes.

## Versions

DeepWork follows [Semantic Versioning](https://semver.org).

- **Patch** releases (0.5.1) only fix bugs.
- **Minor** releases (0.6.0) add features. While the major version is 0, they may also change or
  remove something you rely on, such as a command or the `--json` output of `deepworkctl`, or a
  supported system. The [changelog](../CHANGELOG.md) says so.
- The app and the service of the same release always work together. The protocol between them may
  change in any release; after an update the app asks to be reopened if an older copy is still
  running.
- **Stored data** (blocks, locks, schedules, statistics, settings) is never lost in an update.
  Every release reads the data of all earlier releases. The files have a format number, and a
  release that finds data from a newer release refuses to start instead of overwriting it.
- **Downgrades** aren't supported: the Windows installer refuses them, and on Linux an older
  service refuses data written by a newer one.
- Running locks stay locked through an update.
- DeepWork doesn't check for updates itself. New versions are published as
  [GitHub releases](https://github.com/ichbinstudent/DeepWork/releases); follow them with
  *Watch → Custom → Releases*, or the releases feed.
