//! Hardcore mode: while a hardcore block runs, nobody gets administrator
//! rights, so nobody can stop the service, edit `/etc/hosts` or flush the
//! firewall.
//!
//! - sudo: a section at the very end of `/etc/sudoers`, after everything it
//!   includes, denies every command to everyone but root (the last matching
//!   rule wins, so no other file or rule can come after it).
//! - doas: a `deny` section at the end of `/etc/doas.conf`, if it exists,
//!   for everyone its `permit` rules let in.
//! - polkit (pkexec, run0, systemctl, GNOME Software…): administrator
//!   authentication needs root's password, and the dangerous actions are
//!   refused outright, even where a distribution allows them for admins.
//! - su and root logins: root's password is locked (if it was set) and
//!   unlocked again afterwards.
//!
//! Everything is undone when the block ends. A systemd timer with a release
//! script is the safety net in case the service itself can't do that: it
//! gives the rights back shortly after the deadline even if this binary is
//! broken or gone.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::cmd;
use crate::platform::AdminLockout;
use crate::write_atomic;

/// Upper bound on any single `systemctl`, `visudo`, or `usermod` invocation.
const CMD_TIMEOUT: Duration = Duration::from_secs(5);

/// The sudoers drop-in of earlier releases (removed when found).
const SUDOERS_NAME: &str = "zz-deepwork-hardcore";
const POLKIT_NAME: &str = "00-deepwork-hardcore.rules";
const UNIT: &str = "deepwork-hardcore-release";
/// Lines around the section in `/etc/sudoers` and `/etc/doas.conf`.
const BEGIN: &str = "# BEGIN deepwork hardcore";
const END: &str = "# END deepwork hardcore";
/// The safety net waits this long after the end, so the service normally
/// gets there first.
const RELEASE_GRACE: f64 = 60.0;

pub struct Paths {
    pub sudoers: PathBuf,
    pub sudoers_d: PathBuf,
    pub doas: PathBuf,
    pub polkit_dir: PathBuf,
    pub units: PathBuf,
    /// Marker: root's password was locked by us.
    pub root_marker: PathBuf,
    pub script: PathBuf,
    pub passwd: PathBuf,
    pub shadow: PathBuf,
}

impl Paths {
    pub fn new(root: &Path, state_dir: &Path) -> Self {
        Paths {
            sudoers: root.join("etc/sudoers"),
            sudoers_d: root.join("etc/sudoers.d"),
            doas: root.join("etc/doas.conf"),
            polkit_dir: root.join("etc/polkit-1"),
            units: root.join("etc/systemd/system"),
            root_marker: state_dir.join("hardcore-root-locked"),
            script: state_dir.join("hardcore-release.sh"),
            passwd: root.join("etc/passwd"),
            shadow: root.join("etc/shadow"),
        }
    }

    /// Where earlier releases put their rule.
    fn sudoers_file(&self) -> PathBuf {
        self.sudoers_d.join(SUDOERS_NAME)
    }

    fn polkit_file(&self) -> PathBuf {
        self.polkit_dir.join("rules.d").join(POLKIT_NAME)
    }

    fn unit(&self, ext: &str) -> PathBuf {
        self.units.join(format!("{UNIT}.{ext}"))
    }
}

pub(super) trait CmdRunner: Send + 'static {
    fn run(&self, cmd: &str, args: &[&str]) -> Result<(), String>;
}

struct SystemRunner;

impl CmdRunner for SystemRunner {
    fn run(&self, cmd: &str, args: &[&str]) -> Result<(), String> {
        run(cmd, args)
    }
}

struct HardcoreCore {
    paths: Paths,
    /// Run system commands (usermod, systemctl, visudo). Off in the sandbox.
    system: bool,
    runner: Box<dyn CmdRunner>,
    prev_warnings: Vec<String>,
}

struct HardcoreWorkerState {
    pending: Option<f64>,
    in_flight: Option<f64>,
    /// Deadline currently in force; `None` until the first apply finishes.
    applied: Option<f64>,
    warnings: Vec<String>,
    sync_release: bool,
    shutdown: bool,
}

enum HardcoreTask {
    SyncRelease,
    Apply(f64),
}

pub struct Hardcore {
    last_check: Instant,
    shared: Arc<(Mutex<HardcoreWorkerState>, Condvar)>,
    worker: Option<JoinHandle<()>>,
    #[cfg(test)]
    live_workers: Arc<std::sync::atomic::AtomicUsize>,
}

impl AdminLockout for Hardcore {
    fn apply(&mut self, until: f64) {
        Hardcore::apply(self, until)
    }

    fn release(&mut self) {
        Hardcore::release(self)
    }

    fn warnings(&self) -> Vec<String> {
        Hardcore::warnings(self)
    }
}

impl Hardcore {
    pub fn new(paths: Paths, system: bool) -> Self {
        Self::with_runner(paths, system, Box::new(SystemRunner))
    }

    pub(super) fn with_runner(paths: Paths, system: bool, runner: Box<dyn CmdRunner>) -> Self {
        let shared = Arc::new((
            Mutex::new(HardcoreWorkerState {
                pending: None,
                in_flight: None,
                applied: None,
                warnings: vec![],
                sync_release: false,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let core = HardcoreCore {
            paths,
            system,
            runner,
            prev_warnings: vec![],
        };
        #[cfg(test)]
        let live_workers = Arc::new(std::sync::atomic::AtomicUsize::new(1));
        #[cfg(test)]
        let worker_live = Arc::clone(&live_workers);
        let worker_shared = Arc::clone(&shared);
        let worker = std::thread::spawn(move || {
            #[cfg(test)]
            struct LiveGuard(Arc<std::sync::atomic::AtomicUsize>);
            #[cfg(test)]
            impl Drop for LiveGuard {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                }
            }
            #[cfg(test)]
            let _guard = LiveGuard(worker_live);
            hardcore_worker_loop(worker_shared, core);
        });
        Hardcore {
            last_check: Instant::now(),
            shared,
            worker: Some(worker),
            #[cfg(test)]
            live_workers,
        }
    }

    #[cfg(test)]
    pub(super) fn wait_idle(&self) {
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        while (state.pending.is_some() || state.in_flight.is_some() || state.sync_release)
            && !state.shutdown
        {
            state = cvar.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn warnings(&self) -> Vec<String> {
        self.shared
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .warnings
            .clone()
    }

    /// Keep administrator rights away until `until`, or give them back when
    /// it is 0.
    pub fn apply(&mut self, until: f64) {
        let mut state = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        if until > 0.0 {
            let recheck = self.last_check.elapsed() > Duration::from_secs(30);
            let same_applied = state.applied == Some(until);
            let same_queued = state.pending == Some(until)
                || (state.pending.is_none() && state.in_flight == Some(until));
            if (!same_applied && !same_queued) || recheck {
                self.last_check = Instant::now();
                state.pending = Some(until);
                drop(state);
                self.shared.1.notify_all();
            }
        } else {
            let same_applied = state.applied == Some(0.0);
            let same_queued = state.pending == Some(0.0)
                || (state.pending.is_none() && state.in_flight == Some(0.0));
            if !same_applied && !same_queued {
                // Also runs once at start-up, to clean up after a crash.
                state.pending = Some(0.0);
                drop(state);
                self.shared.1.notify_all();
            }
        }
    }

    /// Give administrator rights back synchronously (uninstall / explicit release).
    pub fn release(&mut self) {
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        if state.shutdown {
            return;
        }
        state.pending = None;
        state.sync_release = true;
        cvar.notify_all();
        while state.sync_release && !state.shutdown {
            state = cvar.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Drop for Hardcore {
    fn drop(&mut self) {
        let mut state = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        state.shutdown = true;
        state.pending = None;
        state.sync_release = false;
        drop(state);
        self.shared.1.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn hardcore_worker_loop(
    shared: Arc<(Mutex<HardcoreWorkerState>, Condvar)>,
    mut core: HardcoreCore,
) {
    let (lock, cvar) = &*shared;
    loop {
        let task = {
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if state.shutdown {
                    return;
                }
                if state.sync_release {
                    state.pending = None;
                    break HardcoreTask::SyncRelease;
                }
                if let Some(until) = state.pending.take() {
                    state.in_flight = Some(until);
                    break HardcoreTask::Apply(until);
                }
                state = cvar.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };

        match task {
            HardcoreTask::SyncRelease => {
                core.release();
                let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                state.applied = Some(0.0);
                state.warnings.clear();
                state.sync_release = false;
                cvar.notify_all();
            }
            HardcoreTask::Apply(until) => {
                let warnings = if until > 0.0 {
                    core.engage(until)
                } else {
                    core.release();
                    vec![]
                };
                let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                state.in_flight = None;
                state.applied = Some(until);
                state.warnings = warnings;
                cvar.notify_all();
            }
        }
    }
}

impl HardcoreCore {
    fn engage(&mut self, until: f64) -> Vec<String> {
        let mut warnings = vec![];
        if let Err(e) = self.lock_sudo() {
            warnings.push(format!("sudo: {e}"));
        }
        if let Err(e) = self.lock_doas() {
            warnings.push(format!("doas: {e}"));
        }
        if let Err(e) = self.lock_polkit() {
            warnings.push(format!("polkit: {e}"));
        }
        if let Err(e) = self.lock_root() {
            warnings.push(format!("su: {e}"));
        }
        if let Err(e) = self.arm_safety_net(until) {
            warnings.push(format!("safety net: {e}"));
        }
        for w in &warnings {
            if !self.prev_warnings.contains(w) {
                eprintln!("deepwork: hardcore mode: {w}");
            }
        }
        self.prev_warnings = warnings.clone();
        warnings
    }

    /// Give administrator rights back.
    fn release(&mut self) {
        let p = &self.paths;
        for f in [p.sudoers_file(), p.polkit_file()] {
            if f.exists()
                && let Err(e) = fs::remove_file(&f)
            {
                eprintln!("deepwork: cannot remove {}: {e}", f.display());
            }
        }
        for (file, mode) in [(&p.sudoers, 0o440), (&p.doas, 0o600)] {
            if let Ok(text) = fs::read_to_string(file) {
                let cleaned = strip_section(&text);
                if cleaned != text
                    && let Err(e) = write_atomic(file, cleaned.as_bytes(), mode)
                {
                    eprintln!("deepwork: cannot update {}: {e}", file.display());
                }
            }
        }
        if p.root_marker.exists() {
            match if self.system {
                self.runner.run("usermod", &["-U", "root"])
            } else {
                Ok(())
            } {
                Ok(()) => {
                    let _ = fs::remove_file(&p.root_marker);
                }
                // Kept, so the next start (or the safety net) tries again.
                Err(e) => eprintln!("deepwork: cannot unlock root's password: {e}"),
            }
        }
        if p.unit("timer").exists() {
            if self.system {
                let _ = self
                    .runner
                    .run("systemctl", &["disable", "--now", &format!("{UNIT}.timer")]);
            }
            let _ = fs::remove_file(p.unit("timer"));
            let _ = fs::remove_file(p.unit("service"));
            if self.system {
                let _ = self.runner.run("systemctl", &["daemon-reload"]);
            }
        }
        let _ = fs::remove_file(&p.script);
        self.prev_warnings.clear();
    }

    /// Puts the rule at the very end of `/etc/sudoers`: what it includes
    /// (`/etc/sudoers.d` and others) is read where the include stands, so
    /// nothing can come after the rule, and the last matching rule wins.
    fn lock_sudo(&self) -> Result<(), String> {
        let p = &self.paths;
        let Ok(text) = fs::read_to_string(&p.sudoers) else {
            return Ok(()); // sudo isn't installed
        };
        let wanted = with_section(&text, SUDOERS);
        if wanted == text {
            return Ok(());
        }
        if self.system {
            // Never install a file that would break sudo's parser. Checked
            // next to the real one, so relative includes find the same files.
            let check = p.sudoers.with_file_name("sudoers.deepwork-check");
            write_atomic(&check, wanted.as_bytes(), 0o440).map_err(|e| e.to_string())?;
            let ok = self
                .runner
                .run("visudo", &["-cqf", &check.to_string_lossy()]);
            let _ = fs::remove_file(&check);
            if let Err(e) = ok {
                return Err(format!("the rule was rejected by visudo: {e}"));
            }
        }
        write_atomic(&p.sudoers, wanted.as_bytes(), 0o440).map_err(|e| e.to_string())
    }

    fn lock_doas(&self) -> Result<(), String> {
        let p = &self.paths;
        let Ok(text) = fs::read_to_string(&p.doas) else {
            return Ok(()); // doas isn't set up
        };
        let mut who = vec![":wheel".to_string()];
        who.extend(doas_permitted(&strip_section(&text)));
        who.extend(regular_users(&p.passwd));
        let wanted = with_section(&text, &doas_section(&who));
        if wanted == text {
            return Ok(());
        }
        write_atomic(&p.doas, wanted.as_bytes(), 0o600).map_err(|e| e.to_string())
    }

    fn lock_polkit(&self) -> Result<(), String> {
        let p = &self.paths;
        if !p.polkit_dir.is_dir() {
            return Ok(()); // polkit isn't installed
        }
        let file = p.polkit_file();
        if fs::read_to_string(&file).is_ok_and(|c| c == POLKIT_RULES) {
            return Ok(());
        }
        fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
        write_atomic(&file, POLKIT_RULES.as_bytes(), 0o644).map_err(|e| e.to_string())
    }

    /// Lock root's password so `su` and root logins fail. Only if it has one
    /// and we haven't already; the marker records that we must unlock it.
    fn lock_root(&self) -> Result<(), String> {
        let p = &self.paths;
        if p.root_marker.exists() || !self.system {
            return Ok(());
        }
        let shadow = fs::read_to_string(&p.shadow).map_err(|e| e.to_string())?;
        match root_password(&shadow) {
            RootPassword::Set => {}
            RootPassword::Locked => return Ok(()),
            // usermod can't unlock an empty password again, so leave it.
            RootPassword::Empty => {
                return Err("root has no password, so anyone can become root with su. \
                            Lock it with `sudo passwd -l root`."
                    .into());
            }
        }
        // Write the marker first: if we crash in between, the release
        // runs `usermod -U`, which is harmless on an unlocked account.
        fs::write(&p.root_marker, b"").map_err(|e| e.to_string())?;
        self.runner
            .run("usermod", &["-L", "root"])
            .inspect_err(|_| {
                let _ = fs::remove_file(&p.root_marker);
            })
    }

    fn arm_safety_net(&self, until: f64) -> Result<(), String> {
        let p = &self.paths;
        let deadline = (until + RELEASE_GRACE).ceil() as i64;
        let script = release_script(p, deadline);
        if fs::read_to_string(&p.script).ok().as_deref() != Some(script.as_str()) {
            write_atomic(&p.script, script.as_bytes(), 0o700).map_err(|e| e.to_string())?;
        }
        let service = release_service(&p.script);
        let new_units = fs::read_to_string(p.unit("service")).ok().as_deref()
            != Some(service.as_str())
            || fs::read_to_string(p.unit("timer")).ok().as_deref() != Some(RELEASE_TIMER);
        if new_units {
            fs::create_dir_all(&p.units).map_err(|e| e.to_string())?;
            write_atomic(&p.unit("service"), service.as_bytes(), 0o644)
                .map_err(|e| e.to_string())?;
            write_atomic(&p.unit("timer"), RELEASE_TIMER.as_bytes(), 0o644)
                .map_err(|e| e.to_string())?;
        }
        if self.system {
            if new_units {
                self.runner.run("systemctl", &["daemon-reload"])?;
            }
            let timer = format!("{UNIT}.timer");
            if new_units
                || self
                    .runner
                    .run("systemctl", &["is-active", "--quiet", &timer])
                    .is_err()
            {
                self.runner.run("systemctl", &["enable", "--now", &timer])?;
            }
        }
        Ok(())
    }
}

const SUDOERS: &str = "\
# Written by DeepWork while a hardcore block runs, and removed when it ends.
# Until then nobody but root may use sudo: the last matching rule wins, so
# this must stay the last line.
ALL, !root ALL=(ALL:ALL) !ALL
";

const POLKIT_RULES: &str = r#"// Written by DeepWork while a hardcore block runs, and removed when it ends.

// Administrator authentication needs root's password, which is locked.
polkit.addAdminRule(function (action, subject) {
    return ["unix-user:0"];
});

// Refuse what could stop DeepWork outright, even where the distribution
// lets administrators do it without a password.
polkit.addRule(function (action, subject) {
    if (subject.user == "root") {
        return polkit.Result.NOT_HANDLED;
    }
    var denied = [
        "org.freedesktop.policykit.exec",
        "org.freedesktop.systemd1.",
        "org.freedesktop.packagekit.",
        "org.freedesktop.machine1.",
        "org.freedesktop.import1.",
        "org.freedesktop.portable1.",
        "org.freedesktop.sysupdate1.",
        "org.freedesktop.accounts.user-administration",
        "org.freedesktop.timedate1.set-time",
        "org.freedesktop.timedate1.set-ntp",
        "org.freedesktop.timedate1.set-local-rtc"
    ];
    for (var i = 0; i < denied.length; i++) {
        var d = denied[i];
        var prefix = d.charAt(d.length - 1) == ".";
        if (action.id == d || (prefix && action.id.indexOf(d) == 0)) {
            return polkit.Result.NO;
        }
    }
    return polkit.Result.NOT_HANDLED;
});
"#;

const RELEASE_TIMER: &str = "\
[Unit]
Description=Safety net for DeepWork hardcore mode

[Timer]
OnBootSec=2min
OnUnitActiveSec=5min
AccuracySec=30s

[Install]
WantedBy=timers.target
";

fn release_service(script: &Path) -> String {
    format!(
        "[Unit]\n\
         Description=Give administrator rights back after DeepWork hardcore mode\n\n\
         [Service]\n\
         Type=oneshot\n\
         ExecStart=/bin/sh {}\n",
        script.display()
    )
}

/// Shell script that undoes everything once the deadline has passed. It
/// doesn't depend on the DeepWork binaries.
fn release_script(p: &Paths, deadline: i64) -> String {
    let q = |path: PathBuf| format!("'{}'", path.display());
    let sudoers_tmp = p.sudoers.with_file_name("sudoers.deepwork-release");
    let doas_tmp = p.doas.with_file_name("doas.conf.deepwork-release");
    format!(
        "#!/bin/sh\n\
         # DeepWork hardcore mode safety net: gives administrator rights back\n\
         # after the deadline in case the DeepWork service couldn't.\n\
         [ \"$(date +%s)\" -ge {deadline} ] || exit 0\n\
         rm -f {sudoers_d} {polkit}\n\
         if [ -f {sudoers} ]; then\n\
         \x20   tmp={sudoers_tmp}\n\
         \x20   if sed '/^{begin}$/,/^{end}$/d' {sudoers} > \"$tmp\" && chmod 0440 \"$tmp\"; then\n\
         \x20       if visudo -cqf \"$tmp\"; then\n\
         \x20           mv -f \"$tmp\" {sudoers}\n\
         \x20       else\n\
         \x20           echo \"deepwork: visudo rejected candidate sudoers file; leaving {sudoers} intact\" >&2\n\
         \x20           rm -f \"$tmp\"\n\
         \x20       fi\n\
         \x20   else\n\
         \x20       echo \"deepwork: failed to prepare candidate sudoers file; leaving {sudoers} intact\" >&2\n\
         \x20       rm -f \"$tmp\"\n\
         \x20   fi\n\
         fi\n\
         if [ -f {doas} ]; then\n\
         \x20   tmp={doas_tmp}\n\
         \x20   if sed '/^{begin}$/,/^{end}$/d' {doas} > \"$tmp\" && chmod 0600 \"$tmp\"; then\n\
         \x20       mv -f \"$tmp\" {doas}\n\
         \x20   else\n\
         \x20       echo \"deepwork: failed to prepare candidate doas.conf; leaving {doas} intact\" >&2\n\
         \x20       rm -f \"$tmp\"\n\
         \x20   fi\n\
         fi\n\
         if [ -e {marker} ]; then usermod -U root && rm -f {marker}; fi\n\
         systemctl disable --now {UNIT}.timer\n",
        sudoers_d = q(p.sudoers_file()),
        sudoers = q(p.sudoers.clone()),
        sudoers_tmp = q(sudoers_tmp),
        polkit = q(p.polkit_file()),
        doas = q(p.doas.clone()),
        doas_tmp = q(doas_tmp),
        marker = q(p.root_marker.clone()),
        begin = BEGIN,
        end = END,
    )
}

/// `deny` rules for these users and `:groups` (each once).
fn doas_section(who: &[String]) -> String {
    let mut s = String::from("# Nobody may use doas until DeepWork's hardcore block ends.\n");
    let mut seen = std::collections::HashSet::new();
    for w in who.iter().filter(|w| seen.insert(*w)) {
        s.push_str(&format!("deny {w}\n"));
    }
    s
}

/// Whom the `permit` rules of a doas.conf let in: users, and groups as
/// `:group`. doas lets in nobody else, so denying all of them after those
/// rules (the last matching rule wins) leaves doas to no one. Root is left
/// out; it doesn't need doas.
fn doas_permitted(conf: &str) -> Vec<String> {
    let mut who = vec![];
    for rule in doas_rules(conf) {
        let mut words = rule.iter().map(String::as_str);
        if words.next() != Some("permit") {
            continue;
        }
        // Options come first: nopass, nolog, persist, keepenv, setenv { … }.
        let mut braces = false;
        let ident = words.find(|w| match *w {
            "{" => {
                braces = true;
                false
            }
            "}" => {
                braces = false;
                false
            }
            _ if braces => false,
            "nopass" | "nolog" | "persist" | "keepenv" | "setenv" => false,
            _ => true,
        });
        let Some(ident) = ident else { continue };
        let plain = ident
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-:$@".contains(c));
        if plain && !["root", "0"].contains(&ident) {
            who.push(ident.to_string());
        }
    }
    who
}

/// The rules of a doas.conf, one list of words each, the way doas reads
/// them: `#` starts a comment, a backslash joins lines, `"…"` quotes, and
/// `{` and `}` are words of their own.
fn doas_rules(conf: &str) -> Vec<Vec<String>> {
    let mut rules = vec![];
    let mut rule: Vec<String> = vec![];
    let mut word: Option<String> = None;
    let (mut quoted, mut comment) = (false, false);
    let mut chars = conf.chars();
    while let Some(c) = chars.next() {
        if comment {
            if c != '\n' {
                continue;
            }
            comment = false;
        }
        match c {
            '\\' => match chars.next() {
                Some('\n') | None => {}
                Some(next) => word.get_or_insert_default().push(next),
            },
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            _ if quoted && c != '\n' => word.get_or_insert_default().push(c),
            '#' => comment = true,
            '{' | '}' | ' ' | '\t' | '\n' => {
                rule.extend(word.take());
                if c == '{' || c == '}' {
                    rule.push(c.to_string());
                }
                if c == '\n' {
                    quoted = false;
                    if !rule.is_empty() {
                        rules.push(std::mem::take(&mut rule));
                    }
                }
            }
            _ => word.get_or_insert_default().push(c),
        }
        if comment {
            rule.extend(word.take());
        }
    }
    rule.extend(word);
    if !rule.is_empty() {
        rules.push(rule);
    }
    rules
}

/// `text` with `body` as its section at the end, in place of any it had.
fn with_section(text: &str, body: &str) -> String {
    let mut out = strip_section(text);
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&format!("{BEGIN}\n{body}{END}\n"));
    out
}

/// `text` without the section, otherwise unchanged.
fn strip_section(text: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        if bare == BEGIN {
            inside = true;
        } else if bare == END {
            inside = false;
        } else if !inside {
            out.push_str(line);
        }
    }
    out
}

/// Login names of regular users (uid 1000–59999).
fn regular_users(passwd: &Path) -> Vec<String> {
    fs::read_to_string(passwd)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut f = l.split(':');
            let name = f.next()?;
            let uid: u32 = f.nth(1)?.parse().ok()?;
            ((1000..60000).contains(&uid) && !name.is_empty()).then(|| name.to_string())
        })
        .collect()
}

#[derive(Debug, PartialEq)]
enum RootPassword {
    Set,
    Empty,
    /// Locked, disabled or missing.
    Locked,
}

fn root_password(shadow: &str) -> RootPassword {
    let hash = shadow
        .lines()
        .find_map(|l| l.strip_prefix("root:"))
        .and_then(|rest| rest.split(':').next());
    match hash {
        Some("") => RootPassword::Empty,
        Some(h) if !h.starts_with('!') && !h.starts_with('*') => RootPassword::Set,
        _ => RootPassword::Locked,
    }
}

fn run(cmd: &str, args: &[&str]) -> Result<(), String> {
    let out = cmd::run_with_timeout(cmd, args, None, false, true, CMD_TIMEOUT)?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("{cmd} failed ({})", out.status)
        } else {
            err
        })
    }
}

#[cfg(test)]
mod tests;
