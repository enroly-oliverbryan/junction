//! OpenCode, through its V2 server. `opencode-kit` (opencode-rune's client) finds the local
//! service where OpenCode's own clients look: the registration `opencode serve --service` writes
//! (`~/.local/state/opencode/service.json`: URL and password), else `OPENCODE_SERVER_URL`, else
//! `http://127.0.0.1:4096`. Junction connects to a service that's already running; it doesn't
//! start one.

use std::time::Duration;

use opencode_kit::client::default_server;
use opencode_kit::local_service::read_local_service;
use opencode_kit::servers::probe::{self, HttpBase, RequestError};

/// One probe's budget. The service is local: anything slower is as good as down.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// What the last `/api/info` probe found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Connected { version: String, url: String },
    /// The service answered 401: the registration's password (or `OPENCODE_SERVER_PASSWORD`) is wrong.
    Unauthorized { url: String },
    /// Nothing answered as OpenCode there.
    NotRunning { url: String, registered: bool, reason: String },
}

/// The service to talk to: the registered one, else the default address with the environment's
/// password. An explicit `OPENCODE_SERVER_URL` wins over the registration, as in OpenCode's clients.
pub fn endpoint() -> (HttpBase, bool) {
    let explicit = std::env::var("OPENCODE_SERVER_URL").is_ok_and(|v| !v.trim().is_empty());
    if !explicit && let Some(svc) = read_local_service() {
        let http = HttpBase { url: svc.base, password: svc.password };
        return (http, true);
    }
    let password = std::env::var("OPENCODE_SERVER_PASSWORD").ok().filter(|p| !p.trim().is_empty());
    (HttpBase { url: default_server(), password }, false)
}

/// Finds the service and asks it `/api/info`. Blocking: run it off the UI thread.
pub fn check() -> Status {
    let (http, registered) = endpoint();
    status(&http.url, registered, probe::info(&http, PROBE_TIMEOUT))
}

fn status(url: &str, registered: bool, info: Result<probe::ServerInfo, RequestError>) -> Status {
    let url = url.to_owned();
    match info {
        Ok(info) => Status::Connected { version: info.version, url },
        Err(RequestError::Status(401)) => Status::Unauthorized { url },
        Err(e) => {
            let reason = match e {
                RequestError::Transport(_) => "nothing is listening".into(),
                RequestError::Timeout => "it didn't answer in time".into(),
                RequestError::Status(code) => format!("it answered {code}"),
                RequestError::Body(_) => "it doesn't answer as OpenCode".into(),
            };
            Status::NotRunning { url, registered, reason }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_probe_answers() {
        let ok = probe::ServerInfo { version: "2.4.3".into(), ..Default::default() };
        assert_eq!(status("http://127.0.0.1:4096", true, Ok(ok)), Status::Connected { version: "2.4.3".into(), url: "http://127.0.0.1:4096".into() });
        assert_eq!(status("u", true, Err(RequestError::Status(401))), Status::Unauthorized { url: "u".into() });
        assert!(matches!(status("u", false, Err(RequestError::Transport("refused".into()))), Status::NotRunning { registered: false, .. }));
    }

    /// Needs a running service: `cargo test live_opencode -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_opencode() {
        let status = check();
        println!("{status:?}");
        assert!(matches!(status, Status::Connected { .. }), "{status:?}");
    }
}
