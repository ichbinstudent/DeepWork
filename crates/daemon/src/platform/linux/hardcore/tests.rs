use super::*;

const SUDOERS_MAIN: &str = "root ALL=(ALL:ALL) ALL\n@includedir /etc/sudoers.d\n";

fn paths_sudoers_d(dir: &Path) -> PathBuf {
    dir.join("etc/sudoers.d")
}

fn sandbox() -> (PathBuf, Paths) {
    let dir = std::env::temp_dir().join(format!(
        "deepwork-hardcore-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("etc/sudoers.d")).unwrap();
    fs::create_dir_all(dir.join("etc/polkit-1/rules.d")).unwrap();
    fs::create_dir_all(dir.join("state")).unwrap();
    fs::write(dir.join("etc/sudoers"), SUDOERS_MAIN).unwrap();
    fs::write(dir.join("etc/doas.conf"), "permit persist :wheel\n").unwrap();
    fs::write(
        dir.join("etc/passwd"),
        "root:x:0:0::/root:/bin/bash\nalice:x:1000:1000::/home/alice:/bin/bash\n\
         nobody:x:65534:65534::/:/usr/bin/nologin\n",
    )
    .unwrap();
    let paths = Paths::new(&dir, &dir.join("state"));
    (dir, paths)
}

#[test]
fn engage_and_release() {
    let (dir, paths) = sandbox();
    let mut h = Hardcore::new(paths, false);
    h.apply(1000.0);
    h.wait_idle();
    let warnings = h.warnings();
    assert!(warnings.is_empty(), "{warnings:?}");
    let sudoers = dir.join("etc/sudoers");
    assert_eq!(
        fs::read_to_string(&sudoers).unwrap(),
        format!("{SUDOERS_MAIN}{BEGIN}\n{SUDOERS}{END}\n")
    );
    assert!(!paths_sudoers_d(&dir).join(SUDOERS_NAME).exists());
    assert!(dir.join("etc/polkit-1/rules.d").join(POLKIT_NAME).exists());
    let doas = fs::read_to_string(dir.join("etc/doas.conf")).unwrap();
    assert!(doas.starts_with("permit persist :wheel\n"));
    assert!(doas.contains("deny alice\n") && !doas.contains("deny nobody"));
    assert_eq!(doas.matches("deny :wheel\n").count(), 1);
    let script = fs::read_to_string(dir.join("state/hardcore-release.sh")).unwrap();
    assert!(script.contains("-ge 1060 ]"));
    assert!(
        dir.join("etc/systemd/system/deepwork-hardcore-release.timer")
            .exists()
    );

    // A later end only moves the safety net's deadline.
    h.apply(2000.0);
    h.wait_idle();
    let script = fs::read_to_string(dir.join("state/hardcore-release.sh")).unwrap();
    assert!(script.contains("-ge 2060 ]"));

    h.apply(0.0);
    h.wait_idle();
    assert_eq!(fs::read_to_string(&sudoers).unwrap(), SUDOERS_MAIN);
    assert!(!dir.join("etc/polkit-1/rules.d").join(POLKIT_NAME).exists());
    assert_eq!(
        fs::read_to_string(dir.join("etc/doas.conf")).unwrap(),
        "permit persist :wheel\n"
    );
    assert!(
        !dir.join("etc/systemd/system/deepwork-hardcore-release.timer")
            .exists()
    );
    assert!(!dir.join("state/hardcore-release.sh").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn startup_cleans_up_leftovers() {
    let (dir, paths) = sandbox();
    // The drop-in of earlier releases, and a section left by a crash.
    let drop_in = paths.sudoers_file();
    fs::write(&drop_in, SUDOERS).unwrap();
    let sudoers = dir.join("etc/sudoers");
    fs::write(&sudoers, with_section(SUDOERS_MAIN, SUDOERS)).unwrap();
    let mut h = Hardcore::new(paths, false);
    h.apply(0.0);
    h.wait_idle();
    assert!(!drop_in.exists());
    assert_eq!(fs::read_to_string(&sudoers).unwrap(), SUDOERS_MAIN);
    let _ = fs::remove_dir_all(&dir);
}

/// Files in sudoers.d that sort later, and rules after the include, are
/// all read before the end of /etc/sudoers, where the rule goes.
#[test]
fn sudo_rule_comes_last() {
    let (dir, paths) = sandbox();
    let sudoers = dir.join("etc/sudoers");
    let main = "root ALL=(ALL:ALL) ALL\n@includedir /etc/sudoers.d\nalice ALL=(ALL) ALL";
    fs::write(&sudoers, main).unwrap();
    fs::write(
        paths_sudoers_d(&dir).join("zzz-local"),
        "alice ALL=(ALL) ALL\n",
    )
    .unwrap();
    let mut h = Hardcore::new(paths, false);
    h.apply(1000.0);
    h.wait_idle();
    let text = fs::read_to_string(&sudoers).unwrap();
    assert!(text.starts_with(&format!("{main}\n{BEGIN}\n")), "{text}");
    assert!(text.ends_with("ALL, !root ALL=(ALL:ALL) !ALL\n# END deepwork hardcore\n"));
    // Checked again later: still once, still last.
    h.apply(2000.0);
    h.wait_idle();
    assert_eq!(fs::read_to_string(&sudoers).unwrap(), text);
    h.apply(0.0);
    h.wait_idle();
    assert_eq!(fs::read_to_string(&sudoers).unwrap(), format!("{main}\n"));
    let _ = fs::remove_dir_all(&dir);
}

/// Everyone a permit rule lets in is denied, not only regular accounts.
#[test]
fn doas_is_denied_to_everyone_it_permits() {
    let conf = "\
# local rules
permit persist :wheel
permit nopass setenv { PATH=/usr/bin -HOME } bob as root cmd /usr/bin/reboot
permit \"carol\" # a directory account
permit keepenv \\
    dave
permit setenv {FOO} :ops cmd ls
permit nopass root
permit nopass 0
deny eve
";
    assert_eq!(
        doas_permitted(conf),
        [":wheel", "bob", "carol", "dave", ":ops"]
    );

    let (dir, paths) = sandbox();
    let doas = dir.join("etc/doas.conf");
    fs::write(&doas, conf).unwrap();
    let mut h = Hardcore::new(paths, false);
    h.apply(1000.0);
    h.wait_idle();
    let text = fs::read_to_string(&doas).unwrap();
    assert!(text.starts_with(conf));
    for who in [":wheel", "bob", "carol", "dave", ":ops", "alice"] {
        assert_eq!(text.matches(&format!("\ndeny {who}\n")).count(), 1, "{who}");
    }
    assert!(!text.contains("deny root"));
    h.apply(0.0);
    h.wait_idle();
    assert_eq!(fs::read_to_string(&doas).unwrap(), conf);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reads_doas_rules() {
    let rules = doas_rules("permit \"a b\"#x\n\n  deny\tc{d}\\\n e # f \"g\n");
    assert_eq!(
        rules,
        [vec!["permit", "a b"], vec!["deny", "c", "{", "d", "}", "e"]]
    );
}

#[test]
fn root_password_detection() {
    use RootPassword::*;
    assert_eq!(root_password("root:$6$abc:19000:0:::::\n"), Set);
    assert_eq!(root_password("root::19000::::::\n"), Empty);
    assert_eq!(root_password("root:!$6$abc:19000::::::\n"), Locked);
    assert_eq!(root_password("root:*:19000::::::\n"), Locked);
    assert_eq!(root_password("bin:x:1::::::\n"), Locked);
}

#[test]
fn release_script_validates_sudoers_with_visudo_and_replaces_atomically() {
    let (dir, paths) = sandbox();
    let sudoers = dir.join("etc/sudoers");
    let doas = dir.join("etc/doas.conf");
    let locked_sudoers = with_section(SUDOERS_MAIN, SUDOERS);
    let locked_doas = with_section("permit persist :wheel\n", &doas_section(&["alice".into()]));
    fs::write(&sudoers, &locked_sudoers).unwrap();
    fs::write(&doas, &locked_doas).unwrap();

    // Deadline in the past so the script executes immediately.
    let script = release_script(&paths, 1);
    assert!(script.contains("visudo -cqf"), "{script}");
    assert!(script.contains("mv -f"), "{script}");
    assert!(!script.contains("sed -i"), "{script}");
    let script_path = dir.join("release.sh");
    fs::write(&script_path, &script).unwrap();

    // Create mock bin dir with visudo (succeeds) and no-op systemctl/usermod.
    let bin_ok = dir.join("bin_ok");
    fs::create_dir_all(&bin_ok).unwrap();
    for (name, body) in [
        ("visudo", "#!/bin/sh\nexit 0\n"),
        ("systemctl", "#!/bin/sh\nexit 0\n"),
        ("usermod", "#!/bin/sh\nexit 0\n"),
    ] {
        let p = bin_ok.join(name);
        fs::write(&p, body).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let path_env = format!(
        "{}:{}",
        bin_ok.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = std::process::Command::new("/bin/sh")
        .arg(&script_path)
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read_to_string(&sudoers).unwrap(), SUDOERS_MAIN);
    assert_eq!(
        fs::read_to_string(&doas).unwrap(),
        "permit persist :wheel\n"
    );
    assert!(!dir.join("etc/sudoers.deepwork-release").exists());
    assert!(!dir.join("etc/doas.conf.deepwork-release").exists());

    // Now test visudo rejection: /etc/sudoers must remain intact and failure logged.
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&sudoers, fs::Permissions::from_mode(0o644)).unwrap();
    }
    fs::write(&sudoers, &locked_sudoers).unwrap();
    let bin_fail = dir.join("bin_fail");
    fs::create_dir_all(&bin_fail).unwrap();
    for (name, body) in [
        ("visudo", "#!/bin/sh\nexit 1\n"),
        ("systemctl", "#!/bin/sh\nexit 0\n"),
        ("usermod", "#!/bin/sh\nexit 0\n"),
    ] {
        let p = bin_fail.join(name);
        fs::write(&p, body).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path_env_fail = format!(
        "{}:{}",
        bin_fail.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out_fail = std::process::Command::new("/bin/sh")
        .arg(&script_path)
        .env("PATH", &path_env_fail)
        .output()
        .unwrap();
    assert!(out_fail.status.success());
    let stderr = String::from_utf8_lossy(&out_fail.stderr);
    assert!(stderr.contains("visudo rejected"), "stderr: {stderr}");
    assert_eq!(fs::read_to_string(&sudoers).unwrap(), locked_sudoers);
    assert!(!dir.join("etc/sudoers.deepwork-release").exists());

    let _ = fs::remove_dir_all(&dir);
}

struct BlockingRunnerState {
    gate: (Mutex<bool>, Condvar),
    entered: (Mutex<bool>, Condvar),
    fail_systemctl: Mutex<Option<String>>,
}

struct BlockingRunner(Arc<BlockingRunnerState>);

impl BlockingRunner {
    fn new() -> (Self, Arc<BlockingRunnerState>) {
        let state = Arc::new(BlockingRunnerState {
            gate: (Mutex::new(false), Condvar::new()),
            entered: (Mutex::new(false), Condvar::new()),
            fail_systemctl: Mutex::new(None),
        });
        (Self(Arc::clone(&state)), state)
    }
}

impl CmdRunner for BlockingRunner {
    fn run(&self, cmd: &str, _args: &[&str]) -> Result<(), String> {
        {
            let mut e = self.0.entered.0.lock().unwrap();
            *e = true;
            self.0.entered.1.notify_all();
        }
        let mut open = self.0.gate.0.lock().unwrap();
        while !*open {
            open = self.0.gate.1.wait(open).unwrap();
        }
        if cmd == "systemctl"
            && let Some(err) = self.0.fail_systemctl.lock().unwrap().clone()
        {
            return Err(err);
        }
        Ok(())
    }
}

#[test]
fn apply_is_non_blocking_coalesces_deadlines_and_publishes_warnings() {
    let (dir, paths) = sandbox();
    fs::write(dir.join("etc/shadow"), "root:!locked:19000::::::\n").unwrap();
    let (runner, state) = BlockingRunner::new();
    let mut h = Hardcore::with_runner(paths, true, Box::new(runner));
    let live = Arc::clone(&h.live_workers);
    assert_eq!(live.load(std::sync::atomic::Ordering::SeqCst), 1);

    let start = Instant::now();
    h.apply(1000.0);
    assert!(
        start.elapsed() < Duration::from_millis(50),
        "Hardcore::apply must return immediately"
    );

    // Wait until worker is blocked inside the first subprocess call.
    {
        let mut e = state.entered.0.lock().unwrap();
        while !*e {
            e = state.entered.1.wait(e).unwrap();
        }
    }

    // warnings() must return immediately while worker is blocked.
    let warn_start = Instant::now();
    assert!(h.warnings().is_empty());
    assert!(warn_start.elapsed() < Duration::from_millis(50));

    // Fire rapid deadline updates while worker is blocked; intermediate deadlines coalesce.
    let rapid_start = Instant::now();
    h.apply(2000.0);
    h.apply(3000.0);
    h.apply(4000.0);
    assert!(rapid_start.elapsed() < Duration::from_millis(50));

    // Simulate a systemctl timeout and release the gate.
    *state.fail_systemctl.lock().unwrap() = Some("systemctl timed out after 5s".into());
    {
        let mut open = state.gate.0.lock().unwrap();
        *open = true;
        state.gate.1.notify_all();
    }
    h.wait_idle();

    // Final coalesced deadline (4000 + 60 = 4060) must be written in the safety net script.
    let script = fs::read_to_string(dir.join("state/hardcore-release.sh")).unwrap();
    assert!(
        script.contains("-ge 4060 ]"),
        "expected coalesced final deadline 4060, got:\n{script}"
    );
    let warnings = h.warnings();
    assert!(
        warnings.iter().any(|w| w.contains("systemctl timed out")),
        "expected timeout warning, got {warnings:?}"
    );

    // Synchronous release clears warnings and removes hardcore files.
    h.release();
    assert!(h.warnings().is_empty());
    assert!(!dir.join("state/hardcore-release.sh").exists());
    assert_eq!(
        fs::read_to_string(dir.join("etc/sudoers")).unwrap(),
        SUDOERS_MAIN
    );

    // Dropping Hardcore stops and joins the worker thread cleanly.
    drop(h);
    assert_eq!(live.load(std::sync::atomic::Ordering::SeqCst), 0);
    let _ = fs::remove_dir_all(&dir);
}
