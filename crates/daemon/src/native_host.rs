//! Strictly read-only WebExtension Native Messaging host bridging the
//! companion MV3 browser extension to `deepwork-daemon` over the local
//! authenticated IPC socket / named pipe.
//!
//! Framing follows the Chrome / Firefox Native Messaging protocol: each
//! message on stdin/stdout is prefixed by a 4-byte native-endian unsigned
//! length (`u32`) followed by UTF-8 JSON.
//!
//! Only read-only queries (`ping`, `get_state`) and non-weakening telemetry
//! (`block_rendered`) are accepted; any other command is refused before
//! reaching the daemon.

use std::io::{self, Read, Write};
use std::path::Path;

use deepwork_core::client::Client;
use deepwork_core::coach::{CoachActionKind, CoachExtensionState, CoachTabEvent};
use deepwork_core::protocol::{ExtensionState, Request, Response};
use serde::Deserialize;

/// Maximum incoming native messaging frame accepted from the browser (64 KiB).
/// Extension requests are tiny (`ping`, `get_state`, `block_rendered`).
pub(crate) const MAX_NATIVE_REQUEST: usize = 64 * 1024;

/// Maximum outgoing native messaging frame allowed by Chromium/Firefox (1 MiB).
const MAX_NATIVE_RESPONSE: usize = 1024 * 1024;

/// Strict allowlist of commands accepted from the browser extension.
#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum HostRequest {
    Ping,
    GetState {
        #[serde(default)]
        browser: Option<String>,
        #[serde(default)]
        version: Option<String>,
    },
    BlockRendered {
        host: String,
        #[serde(default)]
        browser: Option<String>,
        #[serde(default)]
        version: Option<String>,
    },
    CoachTabEvent {
        #[serde(flatten)]
        event: CoachTabEvent,
    },
    CoachAction {
        intervention_id: String,
        action: CoachActionKind,
        #[serde(default)]
        browser: Option<String>,
        #[serde(default)]
        version: Option<String>,
    },
    CoachAckClose {
        command_id: String,
        #[serde(default)]
        browser: Option<String>,
        #[serde(default)]
        version: Option<String>,
    },
}

/// Read one native-messaging framed JSON message. Returns `Ok(None)` on clean EOF.
pub(crate) fn read_frame(reader: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_ne_bytes(len_buf) as usize;
    if len == 0 || len > MAX_NATIVE_REQUEST {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("native messaging request length {len} out of bounds"),
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    Ok(Some(buf))
}

/// Write one native-messaging framed JSON message and flush.
pub(crate) fn write_frame(writer: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_NATIVE_RESPONSE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "native messaging response length {} exceeds 1 MiB limit",
                payload.len()
            ),
        ));
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "response too large"))?;
    writer.write_all(&len.to_ne_bytes())?;
    writer.write_all(payload)?;
    writer.flush()
}

fn dispatch_bytes(payload: &[u8], forward: &mut impl FnMut(Request) -> Response) -> Response {
    let req = match serde_json::from_slice::<HostRequest>(payload) {
        Ok(r) => r,
        Err(e) => {
            return Response::err(format!("Unsupported or invalid extension command: {e}"));
        }
    };
    let daemon_req = match req {
        HostRequest::Ping => Request::Ping,
        HostRequest::GetState { browser, version } => Request::ExtensionState { browser, version },
        HostRequest::BlockRendered {
            host,
            browser,
            version,
        } => Request::ExtensionBlockRendered {
            host,
            browser,
            version,
        },
        HostRequest::CoachTabEvent { event } => Request::ExtensionCoachTabEvent { event },
        HostRequest::CoachAction {
            intervention_id,
            action,
            browser,
            version,
        } => Request::ExtensionCoachAction {
            intervention_id,
            action,
            browser,
            version,
        },
        HostRequest::CoachAckClose {
            command_id,
            browser,
            version,
        } => Request::ExtensionCoachAckClose {
            command_id,
            browser,
            version,
        },
    };
    forward(daemon_req)
}

/// Run the native messaging loop over arbitrary streams (used by both `main` and unit tests).
pub(crate) fn serve_stream(
    reader: &mut impl Read,
    writer: &mut impl Write,
    mut forward: impl FnMut(Request) -> Response,
) -> io::Result<()> {
    while let Some(frame) = read_frame(reader)? {
        let resp = dispatch_bytes(&frame, &mut forward);
        let bytes =
            serde_json::to_vec(&resp).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_frame(writer, &bytes)?;
    }
    Ok(())
}

/// Run the native messaging host on stdin/stdout, forwarding read-only requests
/// to the daemon listening at `socket`.
pub fn run(socket: &Path) -> Result<(), String> {
    let client = Client::new(socket.to_string_lossy());
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    serve_stream(&mut reader, &mut writer, |req| match req {
        Request::Ping => match client.call::<String>(&req) {
            Ok(v) => Response::ok(v),
            Err(e) => Response::err(e.to_string()),
        },
        Request::ExtensionState { .. } => match client.call::<ExtensionState>(&req) {
            Ok(state) => Response::ok(state),
            Err(e) => Response::err(e.to_string()),
        },
        Request::ExtensionBlockRendered { .. } | Request::ExtensionCoachAckClose { .. } => {
            match client.call::<bool>(&req) {
                Ok(ok) => Response::ok(ok),
                Err(e) => Response::err(e.to_string()),
            }
        }
        Request::ExtensionCoachTabEvent { .. } | Request::ExtensionCoachAction { .. } => {
            match client.call::<Option<CoachExtensionState>>(&req) {
                Ok(state) => Response::ok(state),
                Err(e) => Response::err(e.to_string()),
            }
        }
        _ => Response::err("Only read-only extension commands are permitted"),
    })
    .map_err(|e| format!("native messaging host error: {e}"))
}

#[cfg(test)]
mod tests;
