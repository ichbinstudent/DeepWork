# The same blocks on several computers

DeepWork can keep your blocks the same on all of your computers, Windows and Linux mixed. There's no
account and no server of ours, and it costs nothing. The computers meet in a place that you choose:

- **a folder** that another program has on all of them, such as [Syncthing](https://syncthing.net),
  OneDrive, Dropbox, or Google Drive, or a folder in your network, or
- **your own server** with WebDAV, such as Nextcloud, ownCloud, or a NAS. DeepWork connects to it
  directly, so it needs no other program.

DeepWork only puts encrypted files there. Whoever runs the cloud drive or the server can't read them.

| | What you need | When changes arrive |
| --- | --- | --- |
| Syncthing | installed on each computer, no account | within seconds, as long as both computers are on |
| Cloud drive | the account you have, and its program on each computer | mostly within a minute, also if the other computer is off |
| Own server | its address, your name, and a password | within a minute, also if the other computer is off |

If you have none of this yet, take Syncthing. OneDrive has no program for Linux.

## Set it up

On the first computer:

1. Open *Settings → Sync & Backup → Set Up…*.
2. Choose where your computers meet. DeepWork offers the folders it knows. In the one you choose, it
   makes a folder *DeepWork Sync*.
3. You get a code with 30 characters.

On every other computer:

1. Open *Settings → Sync & Backup → Add this computer → Enter Code…*.
2. Choose the same folder, as it's called there, or the same server, and enter the code.

You find the code again on any of your computers with *Add Computer…*. The computers don't have to be on
at the same time, unless you use Syncthing without a third device that is always on.

If both computers had blocks before, you have all of them on both afterwards. Two with the same name
become one with everything that either had.

### With a server

For **Nextcloud**, the address that you see in the browser is enough. Make an app password for DeepWork
under *Personal settings → Security → Devices & sessions*, and use that one. For other servers, enter the
address of a WebDAV folder. It has to start with `https://`. Only for a server in your own network,
`http://` works as well.

### In the terminal

```sh
deepworkctl sync setup ~/Sync                 # the first computer; prints the code
deepworkctl sync setup --join ~/Sync          # the next one; asks for the code
deepworkctl sync setup --server https://cloud.example.com --user me
deepworkctl sync                              # how it's going
```

The app syncs while it runs, and the icon in the top bar or tray is enough for that. On a computer
where nobody opens the app, let `deepworkctl sync run` run.

## What is synced

- **Blocks** with their schedules, limits, and locks, **your own lists**, and the **settings** of the
  service. If you change something on two computers at the same time, both changes are kept. Only if it's
  the same field, the later one counts.
- **Running sessions**, if you like: start one on your laptop, and your desktop computer blocks as well.
  Turn this off with *Run sessions on all computers*.
- **Statistics**: the focus time, the streak, and the sessions of all computers are in *Statistics*, or
  those of a single one if you choose it there. Time that counts on two computers at once counts once.
  New numbers go to the others every 15 minutes, and when you click *Refresh*.

What **stays on each computer**: everything that Focus Coach noticed or learned, notes in the Parking
Lot, the preferences of the app (sounds, shortcuts, the mini-timer), and a freeze that you start by hand.
Weekly freezes are a setting, so all of the computers have them.

What a computer can't do is left out there, and *Changes that wait* says so: a Windows PC has no hardcore
lock, for example. The block stays as it is on the others.

## Sync is no way around a lock

A change from another computer is checked by the service like one that you make at the computer itself:

- What makes a block **stricter** counts right away.
- What makes a block **weaker** waits while the block is locked. It comes when the lock is over, or once
  you unlock the block there. Until then it's listed under *Changes that wait*.
- **Stopping** a block without a lock takes half a minute on each computer, as it does with the button.
- A password lock has the same password everywhere.

Without a connection, every computer goes on with the blocks that it has.

## Turn it off

*Settings → Sync & Backup → Turn Off…* removes the files of this computer from the folder. The blocks
stay everywhere, and the other computers go on without this one.

If you don't have a computer any more, remove it from the list *Your computers* on another one. Its
focus time then no longer counts in the statistics there. If you want to keep it, leave the computer in
the list.

## If it doesn't work

- **"Waiting for your other computer"**: its files haven't arrived. Look into the folder on both
  computers. There should be a file ending with `.dwsync` for each of them. If not, the program that
  syncs the folder has a problem, or you chose another folder.
- **"The files in this folder belong to computers with another code"**: check the code. If you lost it and
  no computer has it any more, delete the folder *DeepWork Sync* and start over.
- **"… has a newer DeepWork"**: update DeepWork on this computer.
- **A change doesn't arrive**: see *Changes that wait*. *Sync Now* tries it again at once.
- **"Another DeepWork program is syncing already"**: the app and `deepworkctl sync run` can't do it both.
- **A server at home isn't reachable** on the way: this is no problem. The changes come later. After three
  days without a connection, the app tells you once each time it starts.

## Safety

Every computer has two files there: `<ID>.dwsync` with the blocks and `<ID>.stats.dwsync` with the
statistics. They are encrypted with XChaCha20-Poly1305, and a file that somebody changed is ignored. The
key comes from the code, which has 128 random bits. Somebody with the code *and* the files can read and
change everything in them, so keep the code to yourself.

A password lock is synced as a hash, so that it's the same everywhere. As always, somebody else should
choose the password, and not use it for anything else.

In your user folder, `~/.local/share/deepwork/` or `%LOCALAPPDATA%\deepwork\`, the file `sync.json` has the
code, and the password of the server if you use one. Only your own account and administrators can read
it. `sync.history.json` next to it has the statistics of the other computers. The service has no part in
this: it neither opens the files nor connects to the server.
