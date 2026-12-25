//! Which Flatpak or Snap app a process is. Anybody can start a program in a
//! scope with an app's name, and mount things for it, so this checks that the
//! program is a file of that app, installed by root.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use deepwork_core::model::{
    FLATPAK_PREFIX, SNAP_PREFIX, is_valid_flatpak_app_id, parse_snap_app_id,
};
use deepwork_core::procinfo::{app_id_from_cgroup, app_unit_from_cgroup};

use super::procs::read_small_file;

/// The program that a process runs.
#[derive(Clone, Copy)]
pub struct Exe<'a> {
    pub path: &'a str,
    /// Whether it's root's.
    pub system: bool,
    /// Its device and inode.
    pub file: (u64, u64),
}

/// `flatpak:<app>` or `snap:<package>_<app>` for a process of that app. `base`
/// is its folder in `/proc`.
pub fn verified_id(base: &str, cgroup: &str, exe: &Exe) -> Option<String> {
    let unit = app_unit_from_cgroup(cgroup)?;
    let id = app_id_from_cgroup(cgroup)?;
    let mounts = || fs::read_to_string(format!("{base}/mountinfo")).ok();
    if unit.starts_with("app-flatpak-") && is_valid_flatpak_app_id(&id) {
        let (_, info) = read_small_file(Path::new(&format!("{base}/root/.flatpak-info")))?;
        let root = PathBuf::from("/var/lib/flatpak");
        let app = PathBuf::from(format!("{base}/root/app"));
        let flatpak = Flatpak { root, app, uid: 0 };
        let info = String::from_utf8(info).ok()?;
        let verified = flatpak.has(&id, exe, &info, &parse_mounts(&mounts()?));
        verified.then(|| format!("{FLATPAK_PREFIX}{id}"))
    } else if unit.starts_with("snap.") {
        let (package, app) = parse_snap_app_id(&id)?;
        let snap = Snap {
            root: "/snap".into(),
            uid: 0,
        };
        let verified = snap.has(package, app, exe, &parse_mounts(&mounts()?));
        verified.then(|| format!("{SNAP_PREFIX}{package}_{app}"))
    } else {
        None
    }
}

/// A line of `mountinfo`.
struct Mount<'a> {
    device: &'a str,
    /// The folder of the file system that is mounted.
    root: String,
    at: String,
    options: &'a str,
    kind: &'a str,
    super_options: &'a str,
}

impl Mount<'_> {
    fn read_only(&self) -> bool {
        let mut options = self.options.split(',').chain(self.super_options.split(','));
        options.any(|option| option == "ro")
    }

    fn is_snap(&self) -> bool {
        self.kind == "squashfs" && self.read_only()
    }

    /// `root` as seen on the host: without the Btrfs subvolume.
    fn host_root(&self) -> &str {
        let subvolume = self
            .super_options
            .split(',')
            .find_map(|o| o.strip_prefix("subvol="));
        let rest = subvolume.and_then(|subvolume| self.root.strip_prefix(subvolume));
        rest.filter(|rest| rest.starts_with('/'))
            .unwrap_or(&self.root)
    }
}

fn parse_mounts(text: &str) -> Vec<Mount<'_>> {
    let mounts = text.lines().filter_map(|line| {
        let (mount, filesystem) = line.split_once(" - ")?;
        let mut mount = mount.split_ascii_whitespace().skip(2);
        let mut filesystem = filesystem.split_ascii_whitespace();
        Some(Mount {
            device: mount.next()?,
            root: unescape(mount.next()?),
            at: unescape(mount.next()?),
            options: mount.next()?,
            kind: filesystem.next()?,
            super_options: filesystem.nth(1).unwrap_or_default(),
        })
    });
    mounts.collect()
}

/// Undoes `\040` for a space and the like.
fn unescape(text: &str) -> String {
    let mut parts = text.split('\\');
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let octal = part
            .get(..3)
            .and_then(|digits| u8::from_str_radix(digits, 8).ok());
        out.push(octal.map_or('\\', char::from));
        out += &part[if octal.is_some() { 3 } else { 0 }..];
    }
    out
}

/// What is mounted at a place, on top of everything else there.
fn mounted<'m, 'a>(mounts: &'m [Mount<'a>], at: &str) -> Option<&'m Mount<'a>> {
    mounts.iter().rev().find(|mount| mount.at == at)
}

/// A path that can't lead out of its folder.
fn is_inner(path: &str) -> bool {
    !path.split('/').any(|part| matches!(part, "" | "." | ".."))
}

/// A folder or file of `uid`, with all links followed.
fn owned(path: &Path, uid: u32) -> Option<(PathBuf, fs::Metadata)> {
    let path = fs::canonicalize(path).ok()?;
    let meta = fs::metadata(&path).ok()?;
    (meta.uid() == uid).then_some((path, meta))
}

/// Something of `uid` in `folder`, and not where a link leads out of it.
fn inside(folder: &Path, path: &str, uid: u32) -> Option<(PathBuf, fs::Metadata)> {
    let found = is_inner(path).then(|| owned(&folder.join(path), uid))??;
    found.0.starts_with(folder).then_some(found)
}

fn same_file(meta: &fs::Metadata, file: (u64, u64)) -> bool {
    (meta.dev(), meta.ino()) == file
}

/// Whether `exe` is a file of `folder`, which the sandbox has at `at`. The path
/// of a program may be the one in the sandbox or the one outside.
fn is_from(exe: &Exe, folder: &Path, at: &str, uid: u32) -> bool {
    let outside = || {
        let path = exe.path.strip_prefix(folder.to_str()?)?;
        path.strip_prefix('/')
    };
    let path = exe.path.strip_prefix(at).or_else(outside);
    let file = path.and_then(|path| inside(folder, path, uid));
    file.is_some_and(|(_, meta)| meta.is_file() && same_file(&meta, exe.file))
}

/// Flatpak apps for all users.
struct Flatpak {
    root: PathBuf,
    /// `/app` as the process sees it.
    app: PathBuf,
    /// Whose files count.
    uid: u32,
}

impl Flatpak {
    fn has(&self, id: &str, exe: &Exe, info: &str, mounts: &[Mount]) -> bool {
        // Flatpak mounts the file for reading only. In a sandbox that somebody
        // built themselves they could write anything into it.
        let info_mount = mounted(mounts, "/.flatpak-info").or_else(|| mounted(mounts, "/"));
        if !exe.system || flatpak_app(info) != Some(id) || !info_mount.is_some_and(Mount::read_only)
        {
            return false;
        }
        let Some((app, meta)) = self.folder(mounts, "/app", &format!("app/{id}")) else {
            return false;
        };
        let seen = fs::metadata(&self.app);
        if !seen.is_ok_and(|seen| same_file(&seen, (meta.dev(), meta.ino()))) {
            return false;
        }
        is_from(exe, &app, "/app/", self.uid)
            || self
                .folder(mounts, "/usr", "runtime")
                .is_some_and(|(runtime, _)| is_from(exe, &runtime, "/usr/", self.uid))
    }

    /// The folder in `subfolder` that is mounted at `at`.
    fn folder(
        &self,
        mounts: &[Mount],
        at: &str,
        subfolder: &str,
    ) -> Option<(PathBuf, fs::Metadata)> {
        let mount = mounted(mounts, at)?;
        // File systems that anybody can fill.
        if ["tmpfs", "ramfs", "devtmpfs", "proc", "sysfs", "fuse"].contains(&mount.kind)
            || mount.kind.starts_with("fuse.")
        {
            return None;
        }
        let (root, meta) = owned(&self.root, self.uid)?;
        let own_device =
            mount.device == format!("{}:{}", libc::major(meta.dev()), libc::minor(meta.dev()));
        let path = mount.host_root();
        let path = path
            .strip_prefix(root.to_str()?)
            .or(own_device.then_some(path))?;
        let path = path
            .strip_prefix('/')?
            .strip_prefix(subfolder)?
            .strip_prefix('/')?;
        let folder = inside(&root.join(subfolder), path, self.uid)?;
        folder.1.is_dir().then_some(folder)
    }
}

/// The app that a `.flatpak-info` file is for.
fn flatpak_app(info: &str) -> Option<&str> {
    let mut lines = info
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[Application]");
    lines.next()?;
    let mut settings = lines.take_while(|line| !line.starts_with('['));
    settings
        .find_map(|line| line.strip_prefix("name")?.trim_start().strip_prefix('='))
        .map(str::trim)
}

struct Snap {
    root: PathBuf,
    /// Whose files count.
    uid: u32,
}

impl Snap {
    fn has(&self, package: &str, app: &str, exe: &Exe, mounts: &[Mount]) -> bool {
        let folder = owned(&self.root, self.uid).and_then(|(root, _)| {
            let (folder, meta) = inside(&root, package, self.uid)?;
            meta.is_dir().then_some(folder)
        });
        let Some(folder) = folder.filter(|_| exe.system) else {
            return false;
        };
        let places = [
            format!("/snap/{package}/"),
            format!("{}/", folder.display()),
        ];
        mounts.iter().any(|mount| {
            let revision = places
                .iter()
                .find_map(|place| mount.at.strip_prefix(place.as_str()));
            let revision = revision.filter(|revision| !revision.contains('/'));
            let on_top = mounted(mounts, &mount.at).is_some_and(|top| std::ptr::eq(top, mount));
            let Some((folder, _)) = revision
                .filter(|_| on_top && mount.is_snap())
                .and_then(|revision| inside(&folder, revision, self.uid))
                .filter(|(_, meta)| meta.is_dir())
            else {
                return false;
            };
            let revision = revision.unwrap_or_default();
            let place = places.iter().map(|place| format!("{place}{revision}/"));
            if let Some(place) = place.into_iter().find(|place| exe.path.starts_with(place)) {
                let path = &exe.path[place.len()..];
                return is_from(exe, &folder, &place, self.uid)
                    && self.declares(&folder, package, app, Some(path));
            }
            // A program of the base snap, which strict snaps have as `/`.
            let base = mounted(mounts, "/").filter(|base| base.is_snap());
            let (major, minor) = (libc::major(exe.file.0), libc::minor(exe.file.0));
            let mut folders = ["/usr/bin/", "/bin/", "/usr/lib/snapd/"].iter();
            base.is_some_and(|base| base.device == format!("{major}:{minor}"))
                && folders.any(|folder| exe.path.strip_prefix(folder).is_some_and(is_inner))
                && self.declares(&folder, package, app, None)
        })
    }

    /// Whether the `snap.yaml` in `folder` has this app, and `program` isn't
    /// one of another app.
    fn declares(&self, folder: &Path, package: &str, app: &str, program: Option<&str>) -> bool {
        let file = folder.join("meta/snap.yaml");
        match fs::metadata(&file) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return true,
            Ok(meta) if meta.is_file() && meta.uid() == self.uid => {}
            _ => return false,
        }
        let Ok(text) = fs::read_to_string(&file) else {
            return false;
        };
        let (name, apps) = parse_snap_yaml(&text);
        let starts = |app: &str| program.is_some_and(|program| apps[app].contains(&program));
        name.is_none_or(|name| name == package)
            && apps.contains_key(app)
            && (starts(app) || !apps.keys().any(|other| starts(other)))
    }
}

fn unquote(text: &str) -> &str {
    let text = text.trim();
    let quoted = |quote| text.strip_prefix(quote)?.strip_suffix(quote);
    quoted('\'').or_else(|| quoted('"')).unwrap_or(text)
}

/// The programs of a snap that a command starts.
fn programs(command: &str) -> impl Iterator<Item = &str> {
    unquote(command)
        .split_whitespace()
        .enumerate()
        .filter_map(|(i, word)| {
            let word = unquote(word);
            let own = word
                .strip_prefix("$SNAP/")
                .or_else(|| word.strip_prefix("${SNAP}/"));
            let path = own.or_else(|| (i == 0).then(|| word.trim_start_matches('/')))?;
            is_inner(path).then_some(path)
        })
}

/// The name of a snap and the programs of its apps, from its `snap.yaml`.
fn parse_snap_yaml(text: &str) -> (Option<&str>, HashMap<&str, Vec<&str>>) {
    let mut name = None;
    let mut apps: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut in_apps = false;
    // How far apps and the entries of a `command-chain` are indented.
    let (mut app_indent, mut chain_indent) = (None, None);
    let mut app = None;
    for line in text.lines() {
        let entry = line.trim();
        if entry.is_empty() || entry.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        let (key, value) = entry.split_once(':').unwrap_or((entry, "-"));
        let (key, value) = (unquote(key), unquote(value));
        if indent == 0 {
            in_apps = key == "apps" && value.is_empty();
            if key == "name" && !value.is_empty() {
                name = Some(value);
            }
            (app_indent, chain_indent, app) = (None, None, None);
            continue;
        }
        let app_indent = *app_indent.get_or_insert(indent);
        in_apps &= indent >= app_indent;
        if !in_apps {
            continue;
        }
        if indent == app_indent {
            chain_indent = None;
            if entry.contains(':') {
                app = Some(key).filter(|key| !key.is_empty());
                app.map(|app| apps.entry(app).or_default());
            }
            continue;
        }
        let Some(programs_of_app) = app.and_then(|app| apps.get_mut(app)) else {
            continue;
        };
        let in_chain = chain_indent.is_some_and(|chain| indent >= chain);
        if let Some(command) = entry.strip_prefix('-').filter(|_| in_chain) {
            programs_of_app.extend(programs(command));
            continue;
        }
        chain_indent = (key == "command-chain").then_some(indent);
        if key == "command" {
            programs_of_app.extend(programs(value));
        }
    }
    (name, apps)
}

#[cfg(test)]
mod tests;
