use std::io::Cursor;

use deepwork_core::protocol::{ExtensionState, Request, Response};

use super::{MAX_NATIVE_REQUEST, read_frame, serve_stream, write_frame};

fn encode_frame(val: &serde_json::Value) -> Vec<u8> {
    let payload = serde_json::to_vec(val).unwrap();
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_ne_bytes());
    out.extend_from_slice(&payload);
    out
}

fn decode_all_frames(bytes: &[u8]) -> Vec<Response> {
    let mut cursor = Cursor::new(bytes);
    let mut out = Vec::new();
    while let Some(frame) = read_frame(&mut cursor).unwrap() {
        out.push(serde_json::from_slice(&frame).unwrap());
    }
    out
}

#[test]
fn native_host_allows_only_read_only_commands() {
    let mut input = Vec::new();
    input.extend_from_slice(&encode_frame(&serde_json::json!({"cmd": "ping"})));
    input.extend_from_slice(&encode_frame(&serde_json::json!({
        "cmd": "get_state",
        "browser": "chromium",
        "version": "0.4.0"
    })));
    input.extend_from_slice(&encode_frame(&serde_json::json!({
        "cmd": "block_rendered",
        "host": "reddit.com",
        "browser": "firefox",
        "version": "0.4.0"
    })));
    // Mutating commands must be rejected before ever reaching the daemon.
    input.extend_from_slice(&encode_frame(&serde_json::json!({
        "cmd": "stop_block",
        "id": "b1"
    })));
    input.extend_from_slice(&encode_frame(&serde_json::json!({
        "cmd": "unlock",
        "id": "b1",
        "response": "secret"
    })));

    let mut forwarded = Vec::new();
    let mut output = Vec::new();
    serve_stream(&mut Cursor::new(input), &mut output, |req| {
        forwarded.push(req.clone());
        match req {
            Request::Ping => Response::ok("0.4.0"),
            Request::ExtensionState { .. } => Response::ok(ExtensionState {
                now: 1234.0,
                active: true,
                plan_generation: 3,
                blocked_rules: vec!["reddit.com".into()],
                ..ExtensionState::default()
            }),
            Request::ExtensionBlockRendered { .. } => Response::ok(true),
            other => panic!("mutating request should never be forwarded: {other:?}"),
        }
    })
    .unwrap();

    assert_eq!(forwarded.len(), 3);
    assert!(matches!(forwarded[0], Request::Ping));
    assert!(matches!(
        &forwarded[1],
        Request::ExtensionState {
            browser: Some(b),
            version: Some(v)
        } if b == "chromium" && v == "0.4.0"
    ));
    assert!(matches!(
        &forwarded[2],
        Request::ExtensionBlockRendered {
            host,
            browser: Some(b),
            version: Some(v)
        } if host == "reddit.com" && b == "firefox" && v == "0.4.0"
    ));

    let responses = decode_all_frames(&output);
    assert_eq!(responses.len(), 5);
    assert!(responses[0].ok);
    assert!(responses[1].ok);
    assert!(responses[2].ok);
    assert!(!responses[3].ok);
    assert!(!responses[4].ok);
}

#[test]
fn native_host_allows_scoped_coach_commands() {
    let mut input = Vec::new();
    input.extend_from_slice(&encode_frame(&serde_json::json!({
        "cmd": "coach_tab_event",
        "tab_id": 12,
        "domain": "youtube.com",
        "url": "https://youtube.com/watch?v=1",
        "title": "Demo Video",
        "browser": "firefox",
        "version": "0.5.0",
        "event_kind": "activated"
    })));
    input.extend_from_slice(&encode_frame(&serde_json::json!({
        "cmd": "coach_action",
        "intervention_id": "frc-1",
        "action": { "action": "snooze", "minutes": 5 },
        "browser": "firefox",
        "version": "0.5.0"
    })));
    input.extend_from_slice(&encode_frame(&serde_json::json!({
        "cmd": "coach_ack_close",
        "command_id": "close-1",
        "browser": "chrome",
        "version": "0.5.0"
    })));
    input.extend_from_slice(&encode_frame(&serde_json::json!({
        "cmd": "stop_coach_session"
    })));

    let mut forwarded = Vec::new();
    let mut output = Vec::new();
    serve_stream(&mut Cursor::new(input), &mut output, |req| {
        forwarded.push(req.clone());
        match req {
            Request::ExtensionCoachTabEvent { .. } | Request::ExtensionCoachAction { .. } => {
                Response::ok(None::<deepwork_core::coach::CoachExtensionState>)
            }
            Request::ExtensionCoachAckClose { .. } => Response::ok(true),
            other => panic!("unexpected request forwarded: {other:?}"),
        }
    })
    .unwrap();

    assert_eq!(forwarded.len(), 3);
    let responses = decode_all_frames(&output);
    assert_eq!(responses.len(), 4);
    assert!(responses[0].ok);
    assert!(responses[1].ok);
    assert!(responses[2].ok);
    assert!(
        !responses[3].ok,
        "stop_coach_session must not be exposed to extension"
    );
}

#[test]
fn native_host_rejects_empty_and_oversized_frames() {
    let zero_len = 0u32.to_ne_bytes();
    assert!(read_frame(&mut Cursor::new(zero_len)).is_err());

    let too_big = ((MAX_NATIVE_REQUEST + 1) as u32).to_ne_bytes();
    assert!(read_frame(&mut Cursor::new(too_big)).is_err());

    let mut out = Vec::new();
    let oversized = vec![b'a'; (1024 * 1024) + 1];
    assert!(write_frame(&mut out, &oversized).is_err());
}
