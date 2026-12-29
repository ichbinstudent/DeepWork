# Privacy

DeepWork runs entirely on your computer. It has no account, no telemetry, no analytics, no crash
reporting and no ads, and it never sends anything about you anywhere, unless you connect your own
computers with each other ([Sync](#sync), off by default).

## What it stores

| What | Where | Who can read it |
| --- | --- | --- |
| Blocks (names, websites, apps, schedules, locks) and settings | `config.json` in `/var/lib/deepwork` (Linux) or `C:\ProgramData\DeepWork\state` (Windows) | root / administrators only |
| Statistics: focus time per day, how often each blocked app was closed and each website was blocked | `runtime.json` next to it | the same |
| Session history: when each block ran, and the notes you add | `sessions.json` next to it | the same |
| Focus Coach history: session goals, context intervals (domain + window/tab title only; full URLs only for items you explicitly park), interventions, and Parking Lot. The context intervals are deleted after 90 days | `coach.db` (SQLite) next to it | the same (you can delete it at any time on the *Coach* page or with `deepworkctl coach reset`) |
| What Focus Coach learned: how often you gave which answer about a website or an app, per workflow tag, and your own rules for them. Answers without a rule of yours are deleted a year after the last one | in `coach.db`, too | the same (*Coach → Learned rules* or `deepworkctl coach reset --scope rules`) |
| Lock passwords | with the blocks, as salted hashes (never the password itself) | the same |
| Who may control DeepWork (user ids or SIDs) | Linux: `/etc/deepwork/config.json`; Windows: `C:\ProgramData\DeepWork\config.json` | readable by all users |
| The service's log (starts, errors, closed connections; no browsing history) | Linux: the systemd journal; Windows: `C:\ProgramData\DeepWork\deepwork.log` | administrators (Linux: per journal settings) |
| If you use the sync: its code, where your computers meet (with the password of your own server if you use one), what they last had in common, and the statistics of the others | `sync.json` and `sync.history.json` in `~/.local/share/deepwork/` or `%LOCALAPPDATA%\deepwork\` | you |
| The app's own preferences (e.g. sounds, Do Not Disturb, automation hooks) | `~/.config/deepwork/` or `%LOCALAPPDATA%\deepwork\` | you |
| The language model of Focus Coach, if you downloaded it | `~/.local/share/deepwork/title-model` or `%LOCALAPPDATA%\deepwork\title-model` | you |

Outside of Focus Coach sessions, DeepWork doesn't record which websites you visit. The HTTPS filter
(Linux, off by default) looks at the name of each site a connection goes to, to refuse blocked ones;
it doesn't keep it, and it never decrypts anything.

Focus Coach works out what it learns and its insights on your computer, with simple formulas and
without any online service. What it says comes from fixed texts in DeepWork. What it noticed in a session,
as listed on the *Coach* page, is only kept in memory until the session ends.

If you turn on *Understand titles (local AI)* (off by default), a language model on your computer
compares the titles of windows and tabs with your goal while a session runs. A program with only your
own rights does this. It opens no connections, writes nothing to the disk, and ends with the session.
Whether a title led to a hint is kept with the context intervals above.

## Sync

If you turn on *Settings → Sync & Backup*, DeepWork puts two files for each of your computers into the
folder that you choose, or on your own server. They have your blocks, lists, settings, and running
sessions, the statistics and the session history with your notes, and the name of the computer. Lock
passwords are in there as salted hashes, so that they're the same everywhere. What Focus Coach saw or
learned is not.

The files are encrypted on your computer with a code that only your computers have. The provider of a
cloud drive or a server sees that they are there, how big they are, and when they change, but not what
is in them. DeepWork's authors get nothing, and there is no server of DeepWork.

[Turning it off](SYNC.md#turn-it-off) deletes the files of this computer there.

## Browser extension

The optional extension *DeepWork Companion* compares the address of each page you open with the blocks
you started, to show DeepWork's page instead of a blocked one. It does this inside the browser and
keeps no list of the pages. When it replaces a blocked page, it tells the DeepWork service on the same
computer the name of that site, so that you don't get a notification about it as well. The service
remembers the name for a few seconds.

Only while a **Focus Coach** session runs that you started, the extension tells the DeepWork service on
the same computer the address and the title of the page in front, so that the coach notices when you
drift away, and it can close a tab that you choose to park. Without a session, the service only gets the
names of the blocked sites, as described above. DeepWork keeps the name of the website and the title in its
history (see [What it stores](#what-it-stores)), and only saves the full address of what you park for
later.

Firefox asks about this as "browsing activity" when you add the extension, because it counts what goes to
an app on the same computer.

The extension sends nothing over the network, and nobody else gets this information. Its use of
information complies with the Chrome Web Store
[User Data Policy](https://developer.chrome.com/docs/webstore/program-policies/user-data-faq),
including the Limited Use requirements.

## Network

DeepWork makes DNS lookups for sites you block, so it can close connections that are already open to
them. If you give a custom list a web address, DeepWork downloads the list from there when you fetch
or refresh it, and that server sees your IP address as with any download. The same goes for the
language model of Focus Coach: it comes from `huggingface.co`, once, when you click *Download* on
the *Coach* page. If you sync over your own server, DeepWork connects to it, twice a minute. With
a folder, it's the program for that folder that uses the network. DeepWork does nothing else on the
network, and it doesn't check for updates.

Uninstalling with "delete my data" (Linux: `--purge`, Windows: the uninstaller's question or
`/PURGE=1`) removes everything listed above, except what is in your own user folder: the app's
preferences, the language model, and the files of the sync. You can delete the model on the *Coach* page
and turn off the sync before, or delete the folder later.
