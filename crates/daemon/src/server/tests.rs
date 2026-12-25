use super::*;
use crate::persist::load;
use crate::state::Persisted;
use Caller::Admin;
use deepwork_core::client::Client as Tool;
use deepwork_core::make;
use deepwork_core::model::{BlockConfig, LockKind, Settings};
use deepwork_core::protocol::{Status, UnlockScope::Session};
use deepwork_core::testing::{TempDir, stop_clock, temp_dir, wait_for};
use std::sync::Barrier;

/// A service that saves to a folder of its own.
pub(crate) struct Test {
    pub(crate) dir: TempDir,
    pub(crate) server: Arc<Server>,
}

impl Test {
    pub(crate) fn new() -> Self {
        let dir = temp_dir();
        let daemon = Arc::new(RwLock::new(Daemon::fresh()));
        let saver = Arc::new(Saver::new(dir.join("state.json"), Arc::clone(&daemon)));
        Self {
            dir,
            server: Server::new(daemon, saver, None),
        }
    }

    /// Lets others connect, and returns where.
    pub(crate) fn listen(&self) -> String {
        let name = self.dir.file_name().unwrap().to_str().unwrap();
        let path = if cfg!(windows) {
            format!(r"\\.\pipe\{name}").into()
        } else {
            self.dir.join("socket")
        };
        let (server, to) = (Arc::clone(&self.server), path.clone());
        std::thread::spawn(move || crate::platform::serve(&to, &server).unwrap());
        let path = path.to_str().unwrap().to_string();
        wait_for(|| {
            Tool::new(&path)
                .status()
                .map_err(|e| eprintln!("{e:?}"))
                .is_ok()
        });
        path
    }

    fn answers(&self, caller: Caller, input: &[u8]) -> Vec<u8> {
        let mut answers = Vec::new();
        self.server
            .connect(caller)
            .unwrap()
            .serve(input, &mut answers);
        answers
    }

    fn send(&self, caller: Caller, request: &Request) -> Response {
        let mut line = serde_json::to_vec(request).unwrap();
        line.push(b'\n');
        serde_json::from_slice(&self.answers(caller, &line)).unwrap()
    }

    #[track_caller]
    fn ok(&self, caller: Caller, request: &Request) -> serde_json::Value {
        let answer = self.send(caller, request);
        assert!(answer.ok, "{:?}", answer.error);
        answer.data
    }

    #[track_caller]
    fn refuse(&self, caller: Caller, request: &Request, error: &str) {
        let answer = self.send(caller, request).error.unwrap();
        assert!(answer.contains(error), "{answer}");
    }

    /// Creates a block with the password "right", and starts it for half an hour.
    fn locked(&self) -> String {
        let id = self
            .ok(Admin, &create("right"))
            .as_str()
            .unwrap()
            .to_string();
        self.ok(Admin, &Request::start(&id, 30));
        id
    }

    fn saved(&self) -> Persisted {
        load(&self.dir.join("state.json")).unwrap().persisted
    }
}

fn config(site: &str) -> BlockConfig {
    make!(BlockConfig, name: site, websites: [site], lock: LockKind::Password, allowance_minutes: 10)
}

fn create(password: &str) -> Request {
    Request::CreateBlock {
        config: config("a.com"),
        password: Some(password.into()),
    }
}

fn update(id: &str, password: &str) -> Request {
    let (id, config) = (id.into(), config("a.com"));
    Request::UpdateBlock {
        id,
        config,
        password: Some(password.into()),
    }
}

#[test]
fn who_may_connect() {
    // The whole SID counts, not just its last number.
    let (sid, other) = ("S-1-5-21-1-2-3-1001", "S-1-5-21-9-9-9-1001");
    let test = Test::new();
    let everyone = &test.server;
    let allowed = serde_json::from_str(&format!("[\"{sid}\", 1000]")).unwrap();
    let list = Server::new(
        everyone.daemon.clone(),
        everyone.saver.clone(),
        Some(allowed),
    );
    let nobody = Server::new(
        everyone.daemon.clone(),
        everyone.saver.clone(),
        Some(vec![]),
    );
    let sid = |sid: &str| Caller::Sid(sid.into());
    for (caller, listed) in [
        (Admin, true),
        (Caller::Uid(1000), true),
        (Caller::Uid(1001), false),
        (sid(&"S-1-5-21-1-2-3-1001".to_lowercase()), true),
        (sid(other), false),
        (sid("S-1-5-21-1-2-3-1000"), false),
    ] {
        assert!(
            everyone.permits(&caller) && list.permits(&caller) == listed,
            "{caller:?}"
        );
        assert_eq!(nobody.permits(&caller), caller == Admin);
    }

    // They are told, without having to ask for something.
    let mut answer = Vec::new();
    let stranger = nobody.connect(Caller::Uid(1000)).unwrap();
    stranger.serve(std::io::empty(), &mut answer);
    let answer: Response = serde_json::from_slice(&answer).unwrap();
    assert!(!answer.ok && answer.error_code == Some(ErrorCode::Unauthorized));
    assert!(answer.error.unwrap().contains("not allowed"));
}

#[test]
fn nonsense_is_answered() {
    let test = Test::new();
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut random = move |below: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % below as u64) as usize
    };
    let samples = [
        r#"{"cmd":"create_block","config":{"name":"x","websites":["a.com"],"lock":"strict"},"password":null}"#,
        r#"{"cmd":"update_block","id":"x","config":{"name":"y","apps":["firefox"]},"password":"p"}"#,
        r#"{"cmd":"start_block","id":"x","minutes":5}"#,
        r#"{"cmd":"unlock","id":"x","response":"abc"}"#,
        r#"{"cmd":"take_break","id":"x","minutes":4294967295}"#,
        r#"{"cmd":"set_settings","settings":{}}"#,
        r#"{"cmd":"freeze","minutes":1}"#,
        r#"{"cmd":"events","since":0}"#,
        r#"{"cmd":"stats","days":4000000000}"#,
    ];
    let junk = b"{}[]\":,0123456789-.eE ntrufalsxyz\\\x00\xff\n";
    for i in 0..3_000 {
        let mut request: Vec<u8> = if i % 3 == 0 {
            (0..random(120)).map(|_| random(256) as u8).collect()
        } else {
            let mut request = samples[random(samples.len())].as_bytes().to_vec();
            for _ in 0..=random(4) {
                let at = random(request.len());
                request[at] = junk[random(junk.len())];
            }
            request
        };
        request.push(b'\n');
        test.answers(Admin, &request);
    }
    for sample in samples {
        assert!(
            !test
                .answers(Admin, format!("{sample}\n").as_bytes())
                .is_empty(),
            "{sample}"
        );
    }
    let answer = test.answers(Admin, &vec![b'x'; MAX_IPC_FRAME + 10]);
    assert!(String::from_utf8(answer).unwrap().contains("too large"));
    test.ok(Admin, &Request::Ping);
    test.ok(Admin, &Request::status());
}

#[test]
fn nobody_can_keep_others_out() {
    let server = &Test::new().server;
    let connect = |caller: Caller| server.connect(caller);
    let mut connected: Vec<_> = (0..MAX_PER_USER)
        .map(|_| connect(Caller::Uid(1)).unwrap())
        .collect();
    assert!(connect(Caller::Uid(1)).is_none());
    assert!(connect(Caller::Sid("S-1-5-21-1".into())).is_some());
    connected.pop();
    connected.push(connect(Caller::Uid(1)).unwrap());

    connected.extend((2..).map_while(|uid| connect(Caller::Uid(uid))));
    assert_eq!(connected.len(), MAX_CONNECTIONS - KEPT_FOR_ADMINS);
    connected.extend(std::iter::from_fn(|| connect(Admin)));
    assert_eq!(connected.len(), MAX_CONNECTIONS);
    drop(connected);
    assert!(server.connected.lock().unwrap().is_empty());
}

/// Lists of websites are only sent if they changed.
#[test]
fn status_without_known_websites_is_small() {
    let test = Test::new();
    for name in ["a", "b"] {
        let sites = (0..10_000).map(|i| format!("site-{name}-{i:05}.example.com"));
        let block = make!(BlockConfig, name: name, websites: sites.collect::<Vec<_>>());
        test.ok(Admin, &Request::create(block));
    }
    let size = |version: Option<u64>| {
        let request = Request::Status {
            known_config_version: version,
        };
        let mut line = serde_json::to_vec(&request).unwrap();
        line.push(b'\n');
        test.answers(Admin, &line).len()
    };
    let tool = Tool::new(test.listen());
    let check = |status: Status, omitted: bool| {
        assert_eq!(status.configs_omitted, omitted);
        assert_eq!(
            status.blocks[0].config.websites.len(),
            if omitted { 0 } else { 10_000 }
        );
        let counts = status.blocks.iter().map(|b| b.effective_website_count);
        assert!(counts.eq([10_000, 10_000]));
        status.config_version
    };
    // Several times on the same connection.
    let versions = [(); 3].map(|()| check(tool.status().unwrap(), false));
    let version = Some(versions[2]);
    for _ in 0..3 {
        assert_eq!(
            check(tool.status_since(version).unwrap(), true),
            versions[0]
        );
    }
    let sizes = [size(None), size(version)];
    assert!(sizes[0] > 400_000 && sizes[1] < 2_500, "{sizes:?}");
}

/// Computing the hash of a password takes a while, so a user can only have a few
/// at a time. That doesn't concern others, nor requests without a password.
#[test]
fn password_changes_are_limited() {
    let test = Test::new();
    let (user, other) = (|| Caller::Uid(1000), || Caller::Uid(1001));
    let start = Instant::now();
    let may = |caller: Caller, at| test.server.may_change_password(&caller, at);
    assert!((0..PASSWORDS).all(|_| may(user(), start)) && !may(user(), start));
    assert!(may(Admin, start) && may(other(), start));
    let later = start + PASSWORD_INTERVAL;
    assert!(may(user(), later) && !may(user(), later));

    let id = test
        .ok(Admin, &create("first"))
        .as_str()
        .unwrap()
        .to_string();
    let later = start + Duration::from_secs(600);
    while may(user(), later) {}
    for request in [create("second"), update(&id, "second")] {
        test.refuse(user(), &request, "Too many password changes");
    }
    test.ok(user(), &update(&id, ""));
    test.ok(
        user(),
        &Request::create(make!(BlockConfig, name: "No password", websites: ["b.com"])),
    );
    test.ok(other(), &create("third"));
    test.refuse(Admin, &update("gone", "x"), "No such block");

    // The last one counts.
    test.ok(Admin, &update(&id, "second"));
    test.ok(Admin, &Request::start(&id, 30));
    test.refuse(
        user(),
        &Request::unlock(&id, "first", Session),
        "Wrong password",
    );
    test.ok(user(), &Request::unlock(&id, "second", Session));
}

#[test]
fn passwords_do_not_keep_others_waiting() {
    let test = Test::new();
    let unlock = Request::unlock(test.locked(), "wrong", Session);
    test.ok(Admin, &Request::status());
    let stats = Request::Stats {
        days: 7,
        start_date: None,
        end_date: None,
        block_id: None,
    };
    let read = [
        Request::status(),
        Request::Ping,
        Request::Events { since: 0 },
        stats,
    ];
    let start = Barrier::new(3);
    let time = |caller: Caller, request: &Request| {
        let start = Instant::now();
        test.send(caller, request);
        start.elapsed()
    };
    std::thread::scope(|s| {
        let slow = [(1000, &unlock), (1001, &create("other"))].map(|(uid, request)| {
            let (request, start, time) = (request.clone(), &start, &time);
            s.spawn(move || {
                start.wait();
                time(Caller::Uid(uid), &request)
            })
        });
        start.wait();
        let (mut meanwhile, mut times) = (vec![], vec![]);
        while !slow.iter().all(|slow| slow.is_finished()) || times.len() < 80 {
            let answers = read.each_ref().map(|request| time(Admin, request));
            if !slow.iter().any(|slow| slow.is_finished()) {
                meanwhile.extend(answers);
            }
            times.extend(answers);
        }
        let slow = slow
            .map(|slow| slow.join().unwrap())
            .into_iter()
            .min()
            .unwrap();
        times.sort();
        let (worst, median) = (meanwhile.iter().max().unwrap(), times[times.len() / 2]);
        assert!(
            meanwhile.len() >= 40 && *worst < slow / 2,
            "{meanwhile:?} {slow:?}"
        );
        assert!(
            median < Duration::from_millis(50).min(slow / 10),
            "{median:?} {slow:?}"
        );
    });
}

#[test]
fn guessing_at_the_same_time_does_not_help() {
    let test = Test::new();
    let id = test.locked();
    let unlock = |password: &str| Request::unlock(&id, password, Session);
    let guess = || {
        test.send(Caller::Uid(1000), &unlock("wrong"))
            .error
            .unwrap()
    };
    for _ in 0..4 {
        assert_eq!(guess(), "Wrong password");
    }
    // The next one is checked, and then has to wait like the others.
    let start = Barrier::new(6);
    let errors = std::thread::scope(|s| {
        let guesses = [(); 6].map(|()| {
            s.spawn(|| {
                start.wait();
                guess()
            })
        });
        guesses.map(|guess| guess.join().unwrap())
    });
    let count = |text| errors.iter().filter(|error| error.contains(text)).count();
    assert_eq!(count("Try again in 5 seconds"), 1, "{errors:?}");
    let refused = count("already in progress") + count("Too many wrong passwords");
    assert_eq!(refused, 5, "{errors:?}");
    test.refuse(Admin, &unlock("right"), "Too many wrong passwords");
}

/// What a request finds is as if the clock had not been changed, even before the
/// service notices by itself.
#[test]
fn changing_the_clock_does_not_end_a_lock() {
    let test = Test::new();
    let start = 1_800_000_000.0;
    stop_clock(start);
    let send = |request: Request, wall: f64, mono: f64| -> Response {
        let clock = || (start + wall, 10_000.0 + mono, system_zone());
        serde_json::from_slice(&test.server.answer(request, &Admin, clock)).unwrap()
    };
    let mut strict =
        make!(BlockConfig, name: "Strict", websites: ["b.com"], lock: LockKind::Strict);
    let [strict_id, id] = [Request::create(strict.clone()), create("right")].map(|request| {
        let id = send(request, 0.0, 0.0).data.as_str().unwrap().to_string();
        assert!(send(Request::start(&id, 10), 0.0, 0.0).ok);
        id
    });
    // The strict one can't be undone anymore, and the other isn't guessed.
    for _ in 0..5 {
        assert!(!send(Request::unlock(&id, "wrong", Session), 65.0, 65.0).ok);
    }
    let changed = |wall, mono| {
        let daemon = test.server.daemon.read().unwrap();
        daemon.needs_clock_sync(start + wall, 10_000.0 + mono)
    };
    assert!(!changed(65.5, 65.5) && changed(1265.5, 65.5));
    strict.websites.clear();
    for request in [
        Request::stop(&strict_id),
        Request::delete(&strict_id),
        Request::update(&strict_id, strict),
        Request::unlock(&id, "right", Session),
    ] {
        let error = send(request, 1265.5, 65.5).error.unwrap();
        assert!(error.contains("Too many wrong passwords") || !error.contains("password"));
    }
    let status = send(Request::status(), 1266.0, 66.0).data;
    let status: Status = serde_json::from_value(status).unwrap();
    assert!(status.blocks.iter().all(|b| b.locked && b.active));
}

#[test]
fn changes_are_saved_before_they_are_confirmed() {
    let test = Test::new();
    let id = test
        .ok(Admin, &create("right"))
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(test.saved().blocks.len(), 1);
    assert!(test.dir.join("config.json").exists() && test.dir.join("config.json.bak").exists());
    test.ok(Admin, &Request::start(&id, 30));
    assert!(test.saved().blocks[0].rt.session_until > 0.0);
    assert!(test.dir.join("runtime.json").exists() && test.dir.join("runtime.json.bak").exists());
    test.ok(Admin, &Request::take_break(&id, 2));
    assert!(test.saved().blocks[0].rt.pause_until > 0.0);
    test.ok(Admin, &Request::end_break(&id));
    assert_eq!(test.saved().blocks[0].rt.pause_until, 0.0);
    test.ok(
        Admin,
        &Request::set_settings(make!(Settings, block_doh: true)),
    );
    assert!(test.saved().settings.block_doh);
    for n in 1..=5 {
        test.refuse(
            Admin,
            &Request::unlock(&id, "wrong", Session),
            "Wrong password",
        );
        assert_eq!(test.saved().guesses[&id].0, n);
    }
    let right = Request::unlock(&id, "right", Session);
    Daemon::booted("boot-2", test.saved()).refuse(right, now(), "Too many wrong passwords");
    test.ok(Admin, &Request::Freeze { minutes: 5 });
    assert!(test.saved().frozen_until > 0.0);

    std::fs::remove_dir_all(&*test.dir).unwrap();
    test.refuse(
        Admin,
        &Request::Freeze { minutes: 9 },
        "Could not save state",
    );
    assert!(test.server.daemon.read().unwrap().runtime_dirty);
}
