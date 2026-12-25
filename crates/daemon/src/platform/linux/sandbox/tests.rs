use std::time::{Duration, Instant};

use deepwork_core::testing::{TempDir, temp_dir};

use super::super::tests::{make_fifo, uid};
use super::*;

/// Apps as Flatpak and snapd install them, but of this user.
struct Host {
    dir: TempDir,
    root: String,
}

const APP: &str = "flatpak/app/org.mozilla.firefox/x86_64/stable/abcdef/files";
const RUNTIME: &str = "flatpak/runtime/org.freedesktop.Platform/x86_64/23.08/123456/files";
const INFO: &str = "[Application]\nname=org.mozilla.firefox\n";
const DEFAULT: &str = "/ rw tmpfs\n/.flatpak-info ro tmpfs";

impl Host {
    fn new() -> Self {
        let dir = temp_dir();
        let root = fs::canonicalize(&dir)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let host = Self { dir, root };
        for file in ["bin/firefox", "bin/other"] {
            host.write(&format!("{APP}/{file}"), "elf");
        }
        host.write(&format!("{RUNTIME}/bin/python3"), "elf");
        host.write("game", "elf");
        for program in ["bin/obsidian", "bin/helper", "lib/core"] {
            host.write(&format!("snap/obsidian/42/{program}"), "elf");
        }
        host
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// `path file [user]`: the program at `path` in a sandbox is `file` here,
    /// or on a device such as `7:1`, and may be a user's.
    fn exe<'a>(&self, program: &'a str) -> Exe<'a> {
        let words: Vec<&str> = program.split(' ').collect();
        let file = if let Some((major, minor)) = words[1].split_once(':') {
            (
                libc::makedev(major.parse().unwrap(), minor.parse().unwrap()),
                123,
            )
        } else {
            let meta = fs::metadata(self.dir.join(words[1])).unwrap();
            (meta.dev(), meta.ino())
        };
        Exe {
            path: words[0],
            system: words.len() < 3,
            file,
        }
    }

    /// `mountinfo` from lines with `place options type [device root [more]]`,
    /// where `~` is the folder of this host.
    fn mounts(&self, lines: &str) -> String {
        let lines = lines.replace('~', &self.root);
        let lines = lines.lines().map(|line| {
            let mut words = line.split_whitespace();
            let mut next = |default| words.next().unwrap_or(default);
            let (at, options, kind) = (next(""), next(""), next(""));
            let (device, root, more) = (next("0:51"), next("/"), next("rw"));
            format!("20 10 {device} {root} {at} {options},relatime shared:2 - {kind} dev {more}\n")
        });
        lines.collect()
    }

    fn is_flatpak(&self, exe: &str, info: &str, mounts: &str) -> bool {
        let (root, app) = (self.dir.join("flatpak"), self.dir.join(APP));
        let flatpak = Flatpak {
            root,
            app,
            uid: uid(),
        };
        let mounts = self.mounts(mounts);
        let is = |flatpak: &Flatpak, exe: &Exe| {
            flatpak.has("org.mozilla.firefox", exe, info, &parse_mounts(&mounts))
        };
        let verified = is(&flatpak, &self.exe(exe));
        // Never if it's a user's program, apps that a user installed, or
        // something else is at `/app`.
        assert!(!is(&flatpak, &self.exe(&format!("{exe} user"))));
        assert!(!is(
            &Flatpak {
                uid: uid() + 1,
                ..flatpak
            },
            &self.exe(exe)
        ));
        let root = self.dir.join("flatpak");
        assert!(!is(
            &Flatpak {
                root,
                app: self.dir.join("snap"),
                uid: uid()
            },
            &self.exe(exe)
        ));
        verified
    }

    fn is_snap(&self, app: &str, exe: &str, mounts: &str) -> bool {
        let snap = Snap {
            root: self.dir.join("snap"),
            uid: uid(),
        };
        let (exe, mounts) = (exe.replace('~', &self.root), self.mounts(mounts));
        let is = |snap: &Snap, exe: &str| {
            snap.has("obsidian", app, &self.exe(exe), &parse_mounts(&mounts))
        };
        assert!(!is(&snap, &format!("{exe} user")));
        assert!(!is(
            &Snap {
                uid: uid() + 1,
                root: snap.root.clone()
            },
            &exe
        ));
        is(&snap, &exe)
    }
}

#[test]
fn a_flatpak_app_runs_roots_files_from_its_own_folder() {
    let host = Host::new();
    let mounts = |app: &str| format!("{DEFAULT}\n{app}\n/usr ro ext4 8:1 ~/{RUNTIME}");
    let good = mounts(&format!("/app ro ext4 8:1 ~/{APP}"));
    let firefox = format!("/app/bin/firefox {APP}/bin/firefox");
    let python = format!("/usr/bin/python3 {RUNTIME}/bin/python3");
    assert!(host.is_flatpak(&firefox, INFO, &good));
    assert!(host.is_flatpak(&python, INFO, &good), "from its runtime");
    // Btrfs shows the subvolume.
    let btrfs = mounts(&format!("/app ro btrfs 0:30 /@~/{APP} rw,subvol=/@"));
    assert!(host.is_flatpak(&firefox, INFO, &btrfs));

    for program in ["/usr/bin/game game", "/app/bin/firefox game"] {
        assert!(!host.is_flatpak(program, INFO, &good), "{program}");
    }
    for info in [
        "[Application]\nname=com.other.App\n",
        "[Instance]\nname=org.mozilla.firefox\n",
    ] {
        assert!(!host.is_flatpak(&firefox, info, &good));
    }
    for mounts in [
        // Somebody's own sandbox, where they can write the info.
        format!("/ rw tmpfs\n/app ro ext4 8:1 ~/{APP}"),
        format!("{DEFAULT}\n/.flatpak-info rw tmpfs\n/app ro ext4 8:1 ~/{APP}"),
        mounts(&format!("/app ro tmpfs 0:99 ~/{APP}")),
        mounts(&format!("/app ro fuse.x 0:99 ~/{APP}")),
        mounts(&format!("/app ro ext4 8:1 /tmp/fake~/{APP}")),
        mounts(&format!("/app ro ext4 8:1 ~/{APP}/../files")),
        mounts(""),
    ] {
        assert!(!host.is_flatpak(&firefox, INFO, &mounts), "{mounts}");
    }

    for (info, app) in [
        (
            "[Application]\n name = a.b.C \n[Instance]\nname=x.y.Z",
            Some("a.b.C"),
        ),
        (
            "# name=x\n[Application]\nruntime=r\nnames=1\nname=a.b.C",
            Some("a.b.C"),
        ),
        ("[Instance]\nname=a.b.C\n", None),
    ] {
        assert_eq!(flatpak_app(info), app);
    }
}

#[test]
fn a_snap_runs_roots_files_from_its_own_mount() {
    let host = Host::new();
    let own = "~/snap/obsidian/42/bin/obsidian snap/obsidian/42/bin/obsidian";
    let env = "/usr/bin/env 7:1";
    let is = |exe: &str, mounts: &str| host.is_snap("obsidian", exe, mounts);

    // Strict snaps see their base snap as `/`.
    let strict = "/ ro squashfs 7:1\n~/snap/obsidian/42 ro squashfs 7:2";
    assert!(is(env, strict) && is(own, strict));
    assert!(!is("/usr/bin/game 8:1", strict), "a program of the host");
    assert!(!is("/opt/env 7:1", strict));
    // Classic ones see everything.
    let classic = "/ rw ext4 8:1\n~/snap/obsidian/42 ro squashfs 7:2";
    assert!(is(own, classic));
    assert!(!is("/usr/bin/game game", classic) && !is(env, classic));
    assert!(
        !is("~/snap/obsidian/42/bin/obsidian game", classic),
        "another file"
    );
    // Not a snap, or something else on top of it.
    let folder = "/ ro squashfs 7:1\n~/snap/obsidian/42 ro ext4 8:1";
    let hidden = format!("{classic}\n~/snap/obsidian/42 rw tmpfs 0:99");
    assert!(!is(env, folder) && !is(own, folder) && !is(own, &hidden));
}

#[test]
fn a_snap_has_the_apps_that_it_declares() {
    let host = Host::new();
    let mounts = "/ ro squashfs 7:1\n~/snap/obsidian/42 ro squashfs 7:2";
    let exe = |file: &str| format!("~/snap/obsidian/42/{file} snap/obsidian/42/{file}");
    let yaml = "name: obsidian\nversion: '1.5.12'\napps:\n  obsidian:\n    \
                command: bin/obsidian\n  helper:\n    command: bin/helper\n";
    host.write("snap/obsidian/42/meta/snap.yaml", yaml);
    for (app, file, expected) in [
        ("obsidian", "bin/obsidian", true),
        ("obsidian", "lib/core", true), // started by its own program
        ("obsidian", "bin/helper", false),
        ("helper", "bin/helper", true),
        ("nonexistent", "bin/obsidian", false),
    ] {
        assert_eq!(
            host.is_snap(app, &exe(file), mounts),
            expected,
            "{app} {file}"
        );
    }
    assert!(host.is_snap("helper", "/usr/bin/env 7:1", mounts));
    assert!(!host.is_snap("nonexistent", "/usr/bin/env 7:1", mounts));
    host.write(
        "snap/obsidian/42/meta/snap.yaml",
        &yaml.replace("name: ", "name: other-"),
    );
    assert!(!host.is_snap("obsidian", &exe("bin/obsidian"), mounts));
}

#[test]
fn parses_snap_yaml() {
    let yaml = "\
# Top-level comment
name: 'my-snap'
version: \"2.0\"

apps:
  # Comment before first app
  'primary-app':
    command-chain:
      # Comment inside command-chain
      - snap/command-chain/desktop-launch
      - $SNAP/bin/wrapper --flag
    command: ${SNAP}/bin/primary --arg
    plugs:
      - desktop
      - home
  \"secondary-app\":
    command-chain:
      - /usr/local/launch
  '':
    command: bin/ignored
  third-app:
    command: bin/third
    command-chain:
      - snap/chain-last
plugs:
  not-an-app:
    command: bin/should-not-parse
";
    let (name, apps) = parse_snap_yaml(yaml);
    assert_eq!(name, Some("my-snap"));
    let primary = vec![
        "snap/command-chain/desktop-launch",
        "bin/wrapper",
        "bin/primary",
    ];
    let expected = [
        ("primary-app", primary),
        ("secondary-app", vec!["usr/local/launch"]),
        ("third-app", vec!["bin/third", "snap/chain-last"]),
    ];
    assert_eq!(apps, expected.into());

    let outdented = "\
name: \"obsidian\"
apps:
    main:
      command: bin/obsidian
  outdented-sibling:
    command: bin/should-be-ignored
    another:
      command: bin/also-ignored
";
    let (name, apps) = parse_snap_yaml(outdented);
    assert_eq!(
        (name, apps),
        (Some("obsidian"), [("main", vec!["bin/obsidian"])].into())
    );
}

#[test]
fn a_pipe_as_flatpak_info_holds_nothing_up() {
    let dir = temp_dir();
    fs::create_dir(dir.join("root")).unwrap();
    make_fifo(&dir.join("root/.flatpak-info"));
    let start = Instant::now();
    for unit in [
        "app-flatpak-org.example.Test-1.scope",
        "app-flatpak-notvalid-1.scope",
    ] {
        let cgroup = format!("0::/user.slice/user-1000.slice/{unit}\n");
        let exe = Exe {
            path: "/app/bin/test",
            system: true,
            file: (0, 0),
        };
        assert_eq!(verified_id(dir.to_str().unwrap(), &cgroup, &exe), None);
    }
    assert!(start.elapsed() < Duration::from_secs(1));
}
