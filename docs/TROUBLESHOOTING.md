# Troubleshooting

## Is the service running?

| | Linux | Windows |
| --- | --- | --- |
| Status | `systemctl status deepwork` | `sc query DeepWork`, or *Services* → DeepWork |
| Start | `sudo systemctl start deepwork` | `sc start DeepWork` (administrator terminal) |
| Log | `journalctl -u deepwork` | `C:\ProgramData\DeepWork\deepwork.log` (restarts after 1 MB) |
| Blocks and what's running | `deepworkctl status` | `deepworkctl status` |
| Version | `deepworkctl --version`, `deepwork-daemon --version` | the same, or *Settings → Apps* |

The app shows "Service offline" when it can't reach the service, with the command to start it.

## "You are not allowed to control DeepWork"

Only the user who installed DeepWork and administrators may control it.

- Linux: add your user id (`id -u`) to `allowed_users` in `/etc/deepwork/config.json` and run
  `sudo systemctl restart deepwork`.
- Windows: in an administrator terminal run `deepwork-daemon --allow-user <SID>` (your SID is in
  `whoami /user`), then `sc stop DeepWork` and `sc start DeepWork`.

If `config.json` is missing, broken or lists nobody, only administrators may control DeepWork
until it's fixed; the log says so.

## "Another program is posing as it" (Windows)

A program took the name of the service's connection (`\\.\pipe\deepwork`) while the service
wasn't running, so the app won't talk to it: it could be after your block passwords. Blocks are
still enforced. Restarting the computer ends that program; the log says when the service has its
name back. If it happens again, an administrator should find out which program it is.

## A site is still reachable

- Reload the page. Pages that were already open lose their connection when a block starts but
  stay on screen. (Connections over HTTP/3 are only ended on Linux if nftables is installed.)
- Check that the hosts file has the site: `/etc/hosts` or
  `C:\Windows\System32\drivers\etc\hosts`, between the `DeepWork` markers.
- Browsers with their own encrypted DNS (secure DNS) or a VPN can get around the hosts file. In
  Chrome, Edge and Brave, `chrome://policy` (or `edge://policy`) should list `URLBlocklist`; click
  *Reload policies* if it doesn't.
- A Firefox that was already open when the block started can still open a site it visited just before
  for up to five minutes. Restart it, or connect the DeepWork extension, which blocks right away. The
  app and `deepworkctl status` say so when a restart is needed.
- On Linux, some protections need the `nftables` package; Settings says so when it's missing. Turn on
  the HTTPS filter there to cover every app.
- On Windows, a company's policy can set its own rules for name lookups (the *Name Resolution Policy
  Table*). Windows then ignores DeepWork's, and some browsers can find sites around the hosts file.

## An allowed site or app doesn't connect (Linux, HTTPS filter)

While websites are blocked, the HTTPS filter only lets a connection through if it names its site
and the name leads to the address it goes to (by the system's DNS). It refuses HTTPS to bare IP
addresses, plain HTTP to addresses outside your local network, and programs that look names up
some other way (their own DNS server, or addresses built in). That is on purpose: otherwise an
allowed name could carry a blocked site. Such programs work again when the block ends, or with the
HTTPS filter off in Settings (hardcore blocks keep it on).

## Sites stay blocked after a block ended

If it's only in Firefox, restart Firefox: it reads DeepWork's list only when it starts. The app and
`deepworkctl status` say so when that's needed.

The service removes its entries when nothing is blocked any more. If the service was removed
without cleaning up (e.g. its files were deleted by hand), run as administrator:

- Linux: `sudo deepwork-daemon --cleanup`
- Windows: `"C:\Program Files\DeepWork\deepwork-daemon.exe" --cleanup`

This removes the hosts-file section, browser policies, firewall and name lookup rules, and gives
administrator rights back after hardcore mode. For safety, `--cleanup` refuses to run while a lock
or freeze is still active, or if the saved blocks can't be read safely.
As a last resort, delete the lines between the `DeepWork` markers in the hosts file and the
`URLBlocklist` policies. On Windows, also delete the keys that start with `{DEE9B10C` below
`HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig`.

## Locked out

Locks are meant to hold, but never forever:

- A block's lock ends when the block ends. *Until restart* ends with a restart.
- Hardcore mode (Linux) gives administrator rights back when it ends, and an independent timer
  does the same even if the service is gone. If something still fails, start a recovery shell
  (on most distributions: add `systemd.unit=rescue.target` to the kernel command line) and run
  `deepwork-daemon --cleanup --force-recovery` (plain `deepwork-daemon --cleanup` refuses while
  locks are active; `--force-recovery` is accepted only in a rescue or single-user environment, or
  once all locks have expired).
- On Windows, an administrator can stop the DeepWork service at any time; to clear leftover rules
  while a lock is still recorded, boot into Safe Mode and run
  `"C:\Program Files\DeepWork\deepwork-daemon.exe" --cleanup --force-recovery`.

## Focus Coach doesn't notice anything

- It only watches during a session that you started on the *Coach* page, and a short look at something
  else is fine with it. *Strictness* there sets how long it waits.
- It sees websites only with the [browser extension](../extension/README.md). The *Coach* page says so if
  it's missing, or if a browser still has the one from before an update of DeepWork: restart the browser,
  or reload the extension there. In Firefox, add it again.
- On Linux with Wayland, it can't see which app is in front, only websites.
- It leaves websites and apps alone that it doesn't know. *Distracts me*, below the session, teaches it
  one, and *Understand titles (local AI)* lets it judge by the title.

## Sync doesn't bring anything

DeepWork has to be open or in the tray on both computers, and the program for the folder has to run, too.
*Settings → Sync & Backup* shows how it's going. For more, see
[SYNC.md](SYNC.md#if-it-doesnt-work).

## Notifications stay off

DeepWork turns notifications back on when a block ends, if you let it turn them off (*Settings →
Notifications*). If the app was killed during a block, it does so when it starts the next time: open
DeepWork once. If you turned them off yourself, DeepWork leaves them off.

## Corrupt or missing data

DeepWork keeps its data in `config.json` (blocks and settings), `runtime.json` (running blocks and
statistics) and `sessions.json` (session history), in `/var/lib/deepwork` or
`C:\ProgramData\DeepWork\state`. If one of them contains invalid data, the service keeps a copy
(e.g. `config.json.corrupt`), goes back to the last backup (`config.json.bak`), and the app says so.
If the service reports a read error, check the file's permissions and storage.
If a newer DeepWork wrote the data, reinstall that version.

## Reporting a bug

Open an issue with your system, how you installed DeepWork, its version, and the service log
around the time of the problem. Security problems: see [SECURITY.md](../SECURITY.md).
