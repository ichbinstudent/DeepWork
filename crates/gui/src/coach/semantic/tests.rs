use std::path::Path;

use super::*;

/// Its model can't be downloaded.
pub fn coach_without_model(folder: &Path) -> Rc<SemanticCoach> {
    let store = Rc::new(Store::new());
    let source = "https://127.0.0.1:9";
    SemanticCoach::with(
        &store,
        folder.to_path_buf(),
        source,
        PathBuf::from("missing"),
    )
}

/// Something that looks like the model.
pub fn install_model(folder: &Path) {
    model::tests::fill(folder);
}

#[cfg(unix)]
mod with_program {
    use std::sync::Mutex;

    use deepwork_core::protocol::{Request, Response, Status};
    use deepwork_core::testing::{MockDaemon, TempDir, temp_dir, wait_for};

    use super::*;
    use crate::util::tests::run_on_gtk_thread;

    /// A program that rates the titles it gets, and one that ends at once.
    const RATES: &str = "#!/bin/sh\nread -r goal\necho \"$goal\" > \"$1/goal\"\n\
        while read -r title; do\n\
        echo \"{\\\"title\\\": $title, \\\"goal\\\": 0.5, \\\"distraction\\\": 0.2, \\\"nothing\\\": 0.1}\"\n\
        done\necho ended > \"$1/ended\"\n";
    const ENDS: &str = "#!/bin/sh\necho >> \"$1/started\"\nexit 1\n";

    type Ratings = Arc<Mutex<Vec<RatedTitle>>>;

    /// A service that wants to know about two titles.
    fn service() -> (MockDaemon, Ratings) {
        let ratings = Ratings::default();
        let received = ratings.clone();
        let daemon = MockDaemon::start(move |request| match request {
            Request::CoachRateTitle { session_id, rated } if session_id == "s1" => {
                let mut received = received.lock().unwrap();
                received.extend(rated);
                Response::ok(["Zwei \"Bücher\"", "Ten recipes"].get(received.len()))
            }
            _ => Response::err("This Focus Coach session is over"),
        });
        (daemon, ratings)
    }

    fn write_program(folder: &Path, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let program = folder.join("program");
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, PermissionsExt::from_mode(0o700)).unwrap();
        program
    }

    fn job(daemon: &MockDaemon, folder: &TempDir, script: &str) -> RatingJob {
        RatingJob {
            client: daemon.client(),
            program: write_program(folder, script),
            model: folder.to_path_buf(),
            session_id: "s1".into(),
            goal: "Thesis".into(),
            stop: Arc::default(),
        }
    }

    #[test]
    fn each_title_the_service_asks_for_is_rated_until_the_session_ends() {
        let ((daemon, ratings), folder) = (service(), temp_dir());
        let job = job(&daemon, &folder, RATES);
        let rater = Rater {
            session_id: job.session_id.clone(),
            stop: job.stop.clone(),
        };
        let thread = std::thread::spawn(move || job.run());
        wait_for(|| ratings.lock().unwrap().len() == 2);
        drop(rater);
        assert_eq!(thread.join().unwrap(), Ok(()));
        let ratings = ratings.lock().unwrap();
        let titles: Vec<_> = ratings.iter().map(|rated| rated.title.as_str()).collect();
        assert_eq!(titles, ["Zwei \"Bücher\"", "Ten recipes"]);
        assert_eq!(ratings[0].meaning.goal, 0.5);
        let goal = std::fs::read_to_string(folder.join("goal")).unwrap();
        assert_eq!(goal, "\"Thesis\"\n");
    }

    #[test]
    fn a_program_that_fails_is_an_error() {
        let ((daemon, ratings), folder) = (service(), temp_dir());
        let error = job(&daemon, &folder, ENDS).run().unwrap_err();
        assert!(error.contains("the language model ended"), "{error}");
        let missing = RatingJob {
            program: folder.join("missing"),
            ..job(&daemon, &folder, ENDS)
        };
        let error = missing.run().unwrap_err();
        assert!(error.contains("missing didn't start"), "{error}");
        assert!(ratings.lock().unwrap().is_empty());
    }
    #[test]
    fn titles_are_rated_only_during_a_session_and_if_the_user_wants_it() {
        run_on_gtk_thread(|| {
            let ((daemon, ratings), folder) = (service(), temp_dir());
            let program = write_program(&folder, RATES);
            install_model(&folder);
            let store = Rc::new(Store::with_client(daemon.client()));
            let coach = SemanticCoach::with(&store, folder.to_path_buf(), "", program);
            let session = |id: Option<&str>| {
                let coach_status = id.map(|id| CoachStatus {
                    session_id: id.into(),
                    intent: "Thesis".into(),
                    ..CoachStatus::default()
                });
                let status = make!(Status, coach: coach_status);
                store.set_status(Ok(status), false);
                coach.follow_session();
                coach.rater.borrow().is_some()
            };
            assert!(!session(Some("s1")));
            coach.turn(true);
            assert!(session(Some("s1")));
            wait_for(|| ratings.lock().unwrap().len() == 2);
            assert!(!session(None));
            assert!(session(Some("s1")));
            coach.turn(false);
            assert!(coach.rater.borrow().is_none());
        });
    }

    #[test]
    fn a_program_that_fails_is_shown_and_not_started_again_by_itself() {
        run_on_gtk_thread(|| {
            let ((daemon, _), folder) = (service(), temp_dir());
            let program = write_program(&folder, ENDS);
            install_model(&folder);
            let store = Rc::new(Store::with_client(daemon.client()));
            let coach = SemanticCoach::with(&store, folder.to_path_buf(), "", program);
            let running = CoachStatus {
                session_id: "s1".into(),
                ..CoachStatus::default()
            };
            store.set_status(Ok(make!(Status, coach: Some(running))), false);
            let starts = || std::fs::read_to_string(folder.join("started")).map_or(0, |s| s.len());
            coach.turn(true);
            crate::util::tests::wait_for(|| coach.error().is_some());
            assert!(coach.error().unwrap().starts_with("Titles aren't rated: "));
            coach.follow_session();
            coach.follow_session();
            assert_eq!(starts(), 1);
            // Turning it off and on tries again.
            coach.turn(false);
            assert_eq!(coach.error(), None);
            coach.turn(true);
            crate::util::tests::wait_for(|| coach.error().is_some());
            assert_eq!(starts(), 2);
        });
    }
}
