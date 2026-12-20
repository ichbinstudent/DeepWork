use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn unlock_rejects_non_tty_piped_stdin() {
    let exe = env!("CARGO_BIN_EXE_deepworkctl");
    let mut child = Command::new(exe)
        .args(["unlock", "demo"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn deepworkctl");
    {
        let stdin = child.stdin.as_mut().expect("piped stdin");
        // The child checks `is_terminal()` immediately and may exit before
        // we write, producing `BrokenPipe`.
        let _ = stdin.write_all(b"some-pasted-answer\n");
    }
    let output = child.wait_with_output().expect("wait for deepworkctl");
    assert!(
        !output.status.success(),
        "deepworkctl unlock must fail when stdin is piped"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("interactive terminal"),
        "expected interactive terminal error, got: {stderr}"
    );
}

#[cfg(unix)]
mod unix_pty_tests {
    use std::ffi::CStr;
    use std::fs::File;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::fd::{FromRawFd, IntoRawFd};
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use deepwork_core::model::{BlockConfig, LockKind};
    use deepwork_core::protocol::{BlockStatus, Request, Response, Status};

    struct MockDaemon {
        sock_path: PathBuf,
        stop: Arc<AtomicBool>,
        unlock_responses: Arc<Mutex<Vec<String>>>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl MockDaemon {
        fn start(lock: LockKind, challenge_text: &str) -> Self {
            let sock_path = std::env::temp_dir().join(format!(
                "deepworkctl-pty-test-{}-{:?}.sock",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_file(&sock_path);
            let listener = UnixListener::bind(&sock_path).expect("bind mock socket");
            listener
                .set_nonblocking(true)
                .expect("set_nonblocking on listener");

            let stop = Arc::new(AtomicBool::new(false));
            let unlock_responses = Arc::new(Mutex::new(Vec::new()));
            let stop_bg = stop.clone();
            let responses_bg = unlock_responses.clone();
            let challenge = challenge_text.to_string();

            let handle = thread::spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let mut reader = BufReader::new(stream.try_clone().unwrap());
                            let mut line = String::new();
                            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                                let req: Request = serde_json::from_str(&line).unwrap();
                                let resp = match req {
                                    Request::Status { .. } => {
                                        let status = Status {
                                            version: "test".into(),
                                            blocks: vec![BlockStatus {
                                                id: "blk1".into(),
                                                config: BlockConfig {
                                                    name: "Focus".into(),
                                                    lock,
                                                    ..Default::default()
                                                },
                                                active: true,
                                                enforcing: true,
                                                locked: true,
                                                ..Default::default()
                                            }],
                                            ..Default::default()
                                        };
                                        Response::ok(status)
                                    }
                                    Request::UnlockChallenge { .. } => {
                                        Response::ok(challenge.clone())
                                    }
                                    Request::Unlock { response, .. } => {
                                        responses_bg.lock().unwrap().push(response);
                                        Response::ok(())
                                    }
                                    _ => Response::err("unexpected request"),
                                };
                                let mut out = serde_json::to_vec(&resp).unwrap();
                                out.push(b'\n');
                                let _ = stream.write_all(&out);
                                line.clear();
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
            });

            Self {
                sock_path,
                stop,
                unlock_responses,
                handle: Some(handle),
            }
        }
    }

    impl Drop for MockDaemon {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
            let _ = std::fs::remove_file(&self.sock_path);
        }
    }

    fn open_pty() -> (File, File) {
        unsafe {
            let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
            assert!(master >= 0, "posix_openpt failed");
            assert_eq!(libc::grantpt(master), 0, "grantpt failed");
            assert_eq!(libc::unlockpt(master), 0, "unlockpt failed");
            let name_ptr = libc::ptsname(master);
            assert!(!name_ptr.is_null(), "ptsname failed");
            let slave = libc::open(name_ptr, libc::O_RDWR | libc::O_NOCTTY);
            assert!(
                slave >= 0,
                "open slave {:?} failed",
                CStr::from_ptr(name_ptr)
            );
            // Set master non-blocking for polling output.
            let flags = libc::fcntl(master, libc::F_GETFL);
            libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK);
            (File::from_raw_fd(master), File::from_raw_fd(slave))
        }
    }

    fn read_until(master: &mut File, needle: &str, timeout: Duration) -> String {
        let mut collected = String::new();
        let mut buf = [0u8; 512];
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match master.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    collected.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if collected.contains(needle) {
                        return collected;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
        collected
    }

    fn drain_pty(master: &mut File, timeout: Duration) -> String {
        let mut collected = String::new();
        let mut buf = [0u8; 512];
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match master.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => collected.push_str(&String::from_utf8_lossy(&buf[..n])),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
        collected
    }

    fn spawn_on_pty(sock: &PathBuf, slave: File) -> std::process::Child {
        let slave_out = slave.try_clone().expect("clone slave for stdout");
        let slave_err = slave.try_clone().expect("clone slave for stderr");
        let exe = env!("CARGO_BIN_EXE_deepworkctl");
        unsafe {
            Command::new(exe)
                .args(["unlock", "Focus"])
                .env("DEEPWORK_SOCKET", sock)
                .stdin(Stdio::from_raw_fd(slave.into_raw_fd()))
                .stdout(Stdio::from_raw_fd(slave_out.into_raw_fd()))
                .stderr(Stdio::from_raw_fd(slave_err.into_raw_fd()))
                .spawn()
                .expect("spawn deepworkctl on pty")
        }
    }

    #[test]
    fn unlock_password_disables_terminal_echo_on_pty() {
        let daemon = MockDaemon::start(LockKind::Password, "");
        let (mut master, slave) = open_pty();
        let mut child = spawn_on_pty(&daemon.sock_path, slave);

        let prompt = read_until(&mut master, "Password to unlock", Duration::from_secs(3));
        assert!(
            prompt.contains("Password to unlock"),
            "missing password prompt: {prompt:?}"
        );
        // Brief pause so tcsetattr has disabled ECHO before we write.
        thread::sleep(Duration::from_millis(50));

        let secret = "Sup3rS3cretPass!";
        master.write_all(format!("{secret}\n").as_bytes()).unwrap();
        master.flush().unwrap();

        let status = child.wait().expect("wait for deepworkctl");
        let rest = drain_pty(&mut master, Duration::from_millis(300));
        let all_output = format!("{prompt}{rest}");

        assert!(
            status.success(),
            "expected password unlock to succeed, output: {all_output:?}"
        );
        assert!(
            !all_output.contains(secret),
            "password must not be echoed to terminal, output: {all_output:?}"
        );
        assert_eq!(
            daemon.unlock_responses.lock().unwrap().as_slice(),
            &[secret.to_string()]
        );
    }

    #[test]
    fn unlock_random_rejects_pasted_chunk_on_pty() {
        let challenge = "AbCdEfGhJkMnPqRsTuVwXy23";
        let daemon = MockDaemon::start(LockKind::Random, challenge);
        let (mut master, slave) = open_pty();
        let mut child = spawn_on_pty(&daemon.sock_path, slave);

        let prompt = read_until(&mut master, "> ", Duration::from_secs(3));
        assert!(prompt.contains(challenge), "missing challenge: {prompt:?}");
        thread::sleep(Duration::from_millis(50));

        // Paste the entire challenge in a single write.
        master.write_all(challenge.as_bytes()).unwrap();
        master.flush().unwrap();

        let status = child.wait().expect("wait for deepworkctl");
        let rest = drain_pty(&mut master, Duration::from_millis(300));
        let all_output = format!("{prompt}{rest}");

        assert!(
            !status.success(),
            "pasted random challenge must be rejected, output: {all_output:?}"
        );
        assert!(
            all_output.contains("pasting is disabled"),
            "expected paste error message, output: {all_output:?}"
        );
        assert!(
            daemon.unlock_responses.lock().unwrap().is_empty(),
            "pasted input must not be submitted to daemon"
        );
    }

    #[test]
    fn unlock_random_accepts_human_paced_typing_on_pty() {
        let challenge = "abc";
        let daemon = MockDaemon::start(LockKind::Random, challenge);
        let (mut master, slave) = open_pty();
        let mut child = spawn_on_pty(&daemon.sock_path, slave);

        let prompt = read_until(&mut master, "> ", Duration::from_secs(3));
        assert!(prompt.contains(challenge), "missing challenge: {prompt:?}");
        thread::sleep(Duration::from_millis(50));

        for b in challenge.bytes() {
            master.write_all(&[b]).unwrap();
            master.flush().unwrap();
            thread::sleep(Duration::from_millis(30));
        }
        master.write_all(b"\r").unwrap();
        master.flush().unwrap();

        let status = child.wait().expect("wait for deepworkctl");
        let rest = drain_pty(&mut master, Duration::from_millis(300));
        let all_output = format!("{prompt}{rest}");

        assert!(
            status.success(),
            "expected human-paced typing to succeed, output: {all_output:?}"
        );
        assert_eq!(
            daemon.unlock_responses.lock().unwrap().as_slice(),
            &[challenge.to_string()]
        );
    }
}
