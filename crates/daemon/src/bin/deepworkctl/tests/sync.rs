use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use deepwork_core::sync::{Engine, SyncCode};
use deepwork_core::testing::{Machine, temp_dir};

use super::*;

/// Runs a command on a computer with something piped into it, or without a terminal.
fn run_on(machine: &Machine, input: &str, args: &[&str]) -> (i32, String) {
    let (mut out, mut err) = (vec![], vec![]);
    let result = Cli {
        client: machine.client(),
        interactive: false,
        input: &mut input.as_bytes(),
        out: &mut out,
        err: &mut err,
        sync_memory: Some(machine.memory()),
    }
    .run(args);
    let exit = result.err().unwrap_or(CliExit::silent(0));
    let said = String::from_utf8([out, err].concat()).unwrap();
    (exit.code, said + &exit.message.unwrap_or_default())
}

#[track_caller]
fn succeeds(machine: &Machine, input: &str, args: &[&str]) -> String {
    let (code, said) = run_on(machine, input, args);
    assert_eq!(code, 0, "{said}");
    said
}

#[track_caller]
fn fails(machine: &Machine, input: &str, args: &[&str], why: &str) {
    let (code, said) = run_on(machine, input, args);
    assert!(code == 1 && said.contains(why), "{code} {said}");
}

fn path(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn two_computers_sync_from_the_command_line() {
    let (a, b) = (Machine::new(&["Social"]), Machine::new(&["News"]));
    let shared = temp_dir();
    let folder = path(&shared);
    assert!(succeeds(&a, "", &["sync"]).starts_with("Sync is off."));
    fails(&a, "", &["sync", "now"], "Sync is off.");
    assert!(succeeds(&a, "", &["sync", "off"]).starts_with("Sync is off."));

    let said = succeeds(&a, "", &["sync", "setup", folder]);
    let code = succeeds(&a, "", &["sync", "code"]);
    let code = code.trim();
    assert!(
        SyncCode::parse(code).is_ok() && said.contains(code),
        "{said}"
    );
    assert!(said.contains("No other computer is there yet."));

    let join = ["sync", "setup", "--join", folder];
    fails(&b, "", &["sync", "setup", folder], "Add this computer");
    fails(&b, "ABC\n", &join, "has 30 characters, not 3");
    let said = succeeds(&b, &format!("{code}\n"), &join);
    assert!(
        said.contains("Synced with ") && !said.contains(code),
        "{said}"
    );
    assert_eq!(b.blocks(), ["News", "Social"]);

    assert!(succeeds(&a, "", &["sync", "now"]).starts_with("Synced with "));
    assert_eq!(a.blocks(), ["News", "Social"]);

    let status = succeeds(&a, "", &["sync", "status"]);
    let address = shared.join("DeepWork Sync");
    assert!(status.starts_with(&format!("Folder: {}\n", address.display())));
    assert!(!status.contains("none yet") && status.contains("Nothing is syncing right now"));
    assert!(status.contains("Run sessions on all computers: on"));
    succeeds(&a, "", &["sync", "sessions", "off"]);
    let engine = Engine::open(&a.memory()).unwrap().unwrap();
    assert!(!engine.memory().shares_sessions);
    let status = succeeds(&a, "", &["sync"]);
    assert!(status.contains("all computers: off") && status.contains("app is syncing"));
    fails(&a, "", &["sync", "now"], "syncing already");
    fails(&a, "", &["sync", "off", "--yes"], "syncing already");
    drop(engine);

    fails(&a, "", &["sync", "off"], "pass --yes to confirm");
    assert_eq!(
        succeeds(&a, "", &["sync", "off", "--yes"]),
        "Sync is off.\n"
    );
    assert!(!a.memory().exists());
}

#[test]
fn a_server_needs_a_name_and_a_password() {
    let a = Machine::new(&[]);
    let usage = "wrong arguments for “sync”";
    fails(&a, "", &["sync", "setup"], usage);
    fails(
        &a,
        "",
        &["sync", "setup", "--server", "https://a.com"],
        usage,
    );
    let server = ["--server", "http://example.com", "--user", "me"];
    let args = [&["sync", "setup", "folder"][..], &server].concat();
    fails(&a, "", &args, usage);
    let args = [&["sync", "setup"][..], &server].concat();
    fails(&a, "secret\n", &args, "https://");
    fails(&a, "", &["sync", "sessions", "maybe"], usage);
    assert!(!a.memory().exists());

    let (code, said) = run_typing(without_service(), None, &["sync"]);
    assert!(code == 1 && said.contains("DEEPWORK_SOCKET"), "{said}");
}

/// Tells about each line, until it has had enough.
struct Lines(mpsc::Sender<String>, usize);

impl Write for Lines {
    fn write(&mut self, text: &[u8]) -> std::io::Result<usize> {
        if self.1 == 0 {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        self.1 -= text.iter().filter(|&&b| b == b'\n').count();
        self.0.send(String::from_utf8_lossy(text).into()).unwrap();
        Ok(text.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn it_keeps_syncing_until_it_is_stopped() {
    let (a, b) = (Machine::new(&["Social"]), Machine::new(&["News"]));
    let shared = temp_dir();
    let (code, _) = a.sync(&*shared, None);
    let (tell, lines) = mpsc::channel();
    let (client, memory): (_, PathBuf) = (a.client(), a.memory());
    let running = std::thread::spawn(move || {
        Cli {
            client,
            interactive: false,
            input: &mut &b""[..],
            out: &mut Lines(tell, 2),
            err: &mut vec![],
            sync_memory: Some(memory),
        }
        .run(&["sync", "run"])
    });
    let wait_for = |text: &str| {
        let mut said = String::new();
        while !said.contains(text) {
            said += &lines.recv_timeout(Duration::from_secs(5)).unwrap();
        }
    };
    wait_for("No other computer is there yet.");
    b.sync(&*shared, Some(code));
    wait_for("Synced with ");
    assert_eq!(a.blocks(), ["News", "Social"]);
    std::fs::remove_dir_all(shared.join("DeepWork Sync")).unwrap();
    // Nobody hears about the problem any more.
    assert_eq!(running.join().unwrap(), Err(CliExit::silent(0)));
}
