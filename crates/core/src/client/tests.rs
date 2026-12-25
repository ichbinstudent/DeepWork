use super::*;

fn refused(message: &str, code: Option<ErrorCode>) -> ClientError {
    let message = message.into();
    ClientError::Refused { message, code }
}

#[test]
fn says_why_the_service_does_not_answer() {
    let io = |kind| unreachable(std::io::Error::from(kind));
    let unavailable = |why: &str| ClientError::Unavailable(why.into());
    let timeout = unreachable(std::io::Error::new(ErrorKind::TimedOut, "timed out"));
    let (stopped, denied) = (
        ClientError::ServiceNotRunning,
        ClientError::PermissionDenied,
    );
    assert_eq!(io(ErrorKind::NotFound), stopped);
    assert_eq!(io(ErrorKind::ConnectionRefused), stopped);
    assert_eq!(io(ErrorKind::PermissionDenied), denied);
    assert_eq!(timeout, unavailable("timed out"));

    // Only the default pipe has to belong to an administrator.
    let spoofed = ClientError::SpoofedService;
    assert_eq!(check_pipe_ownership(true, false), Err(spoofed.clone()));
    assert_eq!(check_pipe_ownership(true, true), Ok(()));
    assert_eq!(check_pipe_ownership(false, false), Ok(()));

    let posing = "another program is posing as it. Restart the computer, and if that doesn't \
                  help, ask an administrator to look for it.";
    for (error, kind, text) in [
        (
            stopped,
            OfflineKind::ServiceStopped,
            "the service isn't running. Is DeepWork installed?",
        ),
        (
            denied,
            OfflineKind::PermissionDenied,
            "you aren't allowed to connect to it",
        ),
        (spoofed, OfflineKind::PipeSpoofed, posing),
        (
            unavailable(MSG_PIPE_SPOOFED),
            OfflineKind::PipeSpoofed,
            posing,
        ),
        (timeout, OfflineKind::Other, "timed out"),
    ] {
        assert_eq!(error.offline_kind(), kind, "{text}");
        assert_eq!(
            error.to_string(),
            format!("DeepWork service unavailable: {text}")
        );
    }
    let protocol = ClientError::Protocol("expected value".into());
    assert_eq!(protocol.to_string(), "Protocol error: expected value");
    assert_eq!(protocol.offline_kind(), OfflineKind::Other);

    // Older services don't send a code.
    let old = "You are not allowed to control DeepWork on this computer";
    for (error, kind) in [
        (
            refused("another text", Some(ErrorCode::Unauthorized)),
            OfflineKind::PermissionDenied,
        ),
        (refused(old, None), OfflineKind::PermissionDenied),
        (
            refused("Already locked", Some(ErrorCode::Locked)),
            OfflineKind::Other,
        ),
    ] {
        assert_eq!(error.offline_kind(), kind, "{error}");
    }
}

#[cfg(unix)]
mod with_socket {
    use super::*;
    use crate::testing::{MockDaemon, temp_dir};
    use serde_json::json;
    use std::os::unix::net::UnixListener;

    /// Answers with the numbers of the connection and of the request on it.
    fn counting(max_requests: usize, refuse_every_second: bool) -> MockDaemon {
        MockDaemon::start_at(None, max_requests, move |_, conn, handled| {
            if refuse_every_second && handled.is_multiple_of(2) {
                Response::err("refused for test")
            } else {
                Response::ok([conn, handled])
            }
        })
    }

    #[test]
    fn keeps_its_connection() {
        let daemon = counting(usize::MAX, false);
        let client = daemon.client();
        for i in 1..=5 {
            assert_eq!(client.call_raw(&Request::Ping), Ok(json!([0, i])));
        }
        // A copy has its own.
        let other = client.clone();
        assert_eq!(other.call_raw(&Request::Ping), Ok(json!([1, 1])));

        // Also after a refusal.
        let daemon = counting(usize::MAX, true);
        let client = daemon.client();
        let answers = [(); 3].map(|()| client.call_raw(&Request::Ping));
        let refusal = refused("refused for test", None);
        assert_eq!(
            answers,
            [Ok(json!([0, 1])), Err(refusal), Ok(json!([0, 3]))]
        );
    }

    #[test]
    fn connects_again_if_the_service_closed_the_connection() {
        let daemon = counting(1, false);
        let client = daemon.client();
        for connection in 0..2 {
            let answer = client.call_raw(&Request::Ping);
            assert_eq!(answer, Ok(json!([connection, 1])));
        }
    }

    #[test]
    fn notices_missing_and_wrong_services() {
        let dir = temp_dir();
        let path = dir.join("socket");
        let client = Client::new(path.to_string_lossy());
        let missing = client.call_raw(&Request::Ping);
        assert_eq!(missing, Err(ClientError::ServiceNotRunning));

        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            let _ = BufReader::new(stream.try_clone().unwrap()).read_line(&mut line);
            let _ = stream.write_all(b"not valid json\n");
        });
        let wrong = client.call_raw(&Request::Ping);
        assert!(matches!(wrong, Err(ClientError::Protocol(_))));
        server.join().unwrap();
    }
}
