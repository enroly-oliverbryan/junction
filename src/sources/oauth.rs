//! Pieces every browser sign-in shares: secrets in the Keychain (read once per process), the
//! loopback redirect server, and opening the browser.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// Keychain reads by service, once per process (some callers read per request), written only
/// when they change. `None` in the map: read, nothing stored.
static CACHE: Mutex<Option<HashMap<String, Option<Vec<u8>>>>> = Mutex::new(None);

pub fn read_secret(service: &str) -> Result<Option<Vec<u8>>, Error> {
    let mut guard = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    let cache = guard.get_or_insert_with(HashMap::new);
    if let Some(v) = cache.get(service) {
        return Ok(v.clone());
    }
    let v = keychain::read(service)?;
    cache.insert(service.to_string(), v.clone());
    Ok(v)
}

pub fn write_secret(service: &str, account: &str, bytes: &[u8]) -> Result<(), Error> {
    let mut guard = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    let cache = guard.get_or_insert_with(HashMap::new);
    if cache.get(service).and_then(|v| v.as_deref()) == Some(bytes) {
        return Ok(());
    }
    keychain::write(service, account, bytes)?;
    cache.insert(service.to_string(), Some(bytes.to_vec()));
    Ok(())
}

pub fn delete_secret(service: &str) -> Result<(), Error> {
    keychain::delete(service)?;
    CACHE.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(HashMap::new).insert(service.to_string(), None);
    Ok(())
}

/// Junction's secrets in the login Keychain, written and read by Apple's `security` tool, as
/// `gh` keeps its tokens (go-keyring). An item the tool makes trusts the tool, in partition
/// `apple-tool:`, so no build of Junction ever needs to be let in: items Junction made itself got
/// a `cdhash:` partition (a build without an Apple Team ID has no stabler one), so each new build
/// asked for the login password, once per item. The tool takes the secret in hex, and nothing it
/// prints on a failed write is shown (it can quote the secret).
///
/// The items are named `<service>.v2`, apart from the ones Junction made, so the tool never
/// touches an old item (that would prompt for the tool). An old item is read once through the
/// Keychain API (its last prompt), moved to the new name, and deleted. Tests and headless runs use
/// Rune's in-memory store instead.
mod keychain {
    use std::process::{Command, Stdio};

    use super::Error;

    const TOOL: &str = "/usr/bin/security";
    /// `security`'s exit status for an item that isn't there.
    const NOT_FOUND: i32 = 44;

    pub(super) fn name(service: &str) -> String {
        format!("{service}.v2")
    }

    pub fn read(service: &str) -> Result<Option<Vec<u8>>, Error> {
        if !crate::live() {
            return Ok(memory().read(service).map_err(|e| e.to_string())?.map(|c| c.secret().to_vec()));
        }
        if let Some(v) = find(&name(service))? {
            return Ok(Some(v));
        }
        migrate(service)
    }

    pub fn write(service: &str, account: &str, bytes: &[u8]) -> Result<(), Error> {
        if !crate::live() {
            return Ok(memory().write(service, account, bytes).map_err(|e| e.to_string())?);
        }
        write_item(service, account, bytes)
    }

    pub(super) fn write_item(service: &str, account: &str, bytes: &[u8]) -> Result<(), Error> {
        // `find-generic-password -w` prints text as it is (else in hex), so only text goes in.
        if std::str::from_utf8(bytes).is_err() || bytes.iter().any(u8::is_ascii_control) {
            return Err("a Keychain secret must be one line of text".into());
        }
        // In hex, as an argument: `security -i` cuts a command line at about 4,000 characters
        // (a Jira sign-in is longer), and a bare `-w` reads at most 128 from stdin. Only processes
        // running as this user can see another's arguments, and those can read the item anyway.
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let status = Command::new(TOOL)
            .args(["add-generic-password", "-U", "-s", &name(service), "-a", account, "-X", &hex])
            .stdout(Stdio::null())
            // Its complaints can quote the command, secret and all: never shown.
            .stderr(Stdio::null())
            .status()?;
        if !status.success() {
            return Err(format!("saving to the Keychain failed (security exited with {})", status.code().unwrap_or(-1)).into());
        }
        Ok(())
    }

    pub fn delete(service: &str) -> Result<(), Error> {
        if !crate::live() {
            memory().delete(service).map_err(|e| e.to_string())?;
            return Ok(());
        }
        delete_item(service)
    }

    pub(super) fn delete_item(service: &str) -> Result<(), Error> {
        let out = Command::new(TOOL).args(["delete-generic-password", "-s", &name(service)]).output()?;
        match out.status.code() {
            Some(0 | NOT_FOUND) => Ok(()),
            _ => Err(format!("removing from the Keychain: {}", String::from_utf8_lossy(&out.stderr).trim()).into()),
        }
    }

    pub(super) fn find(item: &str) -> Result<Option<Vec<u8>>, Error> {
        let out = Command::new(TOOL).args(["find-generic-password", "-s", item, "-w"]).output()?;
        match out.status.code() {
            Some(0) => {
                let mut v = out.stdout;
                if v.last() == Some(&b'\n') {
                    v.pop();
                }
                Ok(Some(v))
            }
            Some(NOT_FOUND) => Ok(None),
            _ => Err(format!("reading the Keychain: {}", String::from_utf8_lossy(&out.stderr).trim()).into()),
        }
    }

    /// An item an earlier Junction made: read (it may prompt, a last time), written under the
    /// new name, and deleted (the same build, now let in, deletes it without asking).
    fn migrate(service: &str) -> Result<Option<Vec<u8>>, Error> {
        let old = rune::credentials::Credentials::system();
        let Some(found) = old.read(service).map_err(|e| e.to_string())? else { return Ok(None) };
        let bytes = found.secret().to_vec();
        write_item(service, found.account(), &bytes)?;
        if let Err(e) = old.delete(service) {
            crate::log::error(format_args!("removing the old Keychain item {service}: {e}"));
        }
        Ok(Some(bytes))
    }

    /// One in-memory store for the process: tests never touch the real Keychain.
    fn memory() -> rune::credentials::Credentials {
        static STORE: std::sync::OnceLock<rune::credentials::Credentials> = std::sync::OnceLock::new();
        STORE.get_or_init(rune::credentials::Credentials::memory).clone()
    }
}

pub fn open_browser(url: &str) -> Result<(), Error> {
    let status = std::process::Command::new("/usr/bin/open").arg(url).status()?;
    if !status.success() {
        return Err(format!("couldn't open the browser ({status})").into());
    }
    Ok(())
}

/// Serves the loopback redirect until `/callback` arrives (ignoring a favicon request, say), and
/// returns the full callback URL. Gives up after five minutes.
pub async fn wait_for_callback(listener: TcpListener, service_name: &str) -> Result<String, Error> {
    let port = listener.local_addr()?.port();
    let serve = async {
        loop {
            let (mut stream, _) = listener.accept().await?;
            let mut buf = vec![0u8; 8192];
            // A browser's speculative connection sends nothing: don't let it hold up the real one.
            let n = match tokio::time::timeout(READ_TIMEOUT, stream.read(&mut buf)).await {
                Ok(Ok(n)) => n,
                Ok(Err(_)) | Err(_) => continue,
            };
            let head = String::from_utf8_lossy(&buf[..n]);
            let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
            let ok = is_callback(&path);
            let body = if ok { format!("Junction is connected to {service_name}. You can close this tab.") } else { "Not found".into() };
            let status = if ok { "200 OK" } else { "404 Not Found" };
            let resp = format!(
                "HTTP/1.1 {status}\r\ncontent-type: text/plain\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            if ok {
                return Ok::<_, Error>(format!("http://127.0.0.1:{port}{path}"));
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(300), serve).await.map_err(|_| "sign-in timed out")?
}

/// How long one loopback connection gets to send its request.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// The provider's redirect: `/callback` with a code, or an error to report.
fn is_callback(path: &str) -> bool {
    let Some(("/callback", query)) = path.split_once('?') else { return false };
    query.split('&').any(|p| p.starts_with("code=") || p.starts_with("error="))
}

/// A query parameter from a callback URL, percent-decoded.
pub fn query_param(url: &str, name: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == name).then(|| percent_decode(v))
    })
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            // Bytes, not a `str` slice: a multi-byte character after `%` isn't a char boundary.
            b'%' if i + 2 < bytes.len() => match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                (Some(hi), Some(lo)) => {
                    out.push(hi << 4 | lo);
                    i += 3;
                    continue;
                }
                _ => out.push(b'%'),
            },
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

#[cfg(test)]
mod tests {
    /// The real round trip through `security`, under a scratch name (deleted after):
    /// `cargo test live_keychain -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_keychain_round_trip_through_the_security_tool() {
        use super::keychain::{delete_item, find, name, write_item};
        let service = format!("dev.junction.test-{}", std::process::id());
        // Quotes, spaces, and longer than `security -i` takes on one line (a Jira sign-in is).
        let secret = format!(r#"{{"refresh_token":"a b \"quoted\"","access_token":"{}"}}"#, "x".repeat(6000)).into_bytes();
        write_item(&service, "test", &secret).unwrap();
        assert_eq!(find(&name(&service)).unwrap().as_deref(), Some(secret.as_slice()));
        delete_item(&service).unwrap();
        assert_eq!(find(&name(&service)).unwrap(), None);
        delete_item(&service).expect("deleting what isn't there is fine");
    }

    #[test]
    fn tests_keep_secrets_in_memory() {
        super::write_secret("dev.junction.memory-test", "a", b"one").unwrap();
        assert_eq!(super::keychain::read("dev.junction.memory-test").unwrap().as_deref(), Some(&b"one"[..]));
        super::delete_secret("dev.junction.memory-test").unwrap();
        assert_eq!(super::keychain::read("dev.junction.memory-test").unwrap(), None);
    }

    use super::*;

    #[test]
    fn reads_query_params() {
        let url = "http://127.0.0.1:5000/callback?state=abc&code=4%2F0Ab_x&scope=a+b";
        assert_eq!(query_param(url, "code").as_deref(), Some("4/0Ab_x"));
        assert_eq!(query_param(url, "state").as_deref(), Some("abc"));
        assert_eq!(query_param(url, "scope").as_deref(), Some("a b"));
        assert_eq!(query_param(url, "missing"), None);
        assert_eq!(query_param("http://x/callback", "code"), None);
    }

    #[test]
    fn percent_decoding_survives_malformed_input() {
        assert_eq!(percent_decode("%aé"), "%aé");
        assert_eq!(percent_decode("%é"), "%é");
        assert_eq!(percent_decode("a%2"), "a%2");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("%C3%A9"), "é");
        assert_eq!(percent_decode("%ff"), "\u{fffd}");
    }

    #[test]
    fn only_a_callback_with_a_code_or_error_ends_the_wait() {
        assert!(is_callback("/callback?code=1&state=2"));
        assert!(is_callback("/callback?error=access_denied"));
        assert!(!is_callback("/callback"));
        assert!(!is_callback("/callbackX?code=1"));
        assert!(!is_callback("/favicon.ico"));
    }
}
