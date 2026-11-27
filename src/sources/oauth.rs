//! Pieces every browser sign-in shares: secrets in the Keychain (read once per process), the
//! loopback redirect server, and opening the browser.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// Keychain reads by service. Each read of an item can prompt (debug builds are re-signed on
/// every build, so "Always Allow" doesn't carry over), and some callers read per request, so
/// each item is read once per process and written only when it changes. `None` in the map:
/// read, nothing stored.
static CACHE: Mutex<Option<HashMap<String, Option<Vec<u8>>>>> = Mutex::new(None);

pub fn read_secret(service: &str) -> Result<Option<Vec<u8>>, Error> {
    let mut guard = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    let cache = guard.get_or_insert_with(HashMap::new);
    if let Some(v) = cache.get(service) {
        return Ok(v.clone());
    }
    let found = rune::credentials::Credentials::system().read(service).map_err(|e| e.to_string())?;
    let v = found.map(|c| c.secret().to_vec());
    cache.insert(service.to_string(), v.clone());
    Ok(v)
}

pub fn write_secret(service: &str, account: &str, bytes: &[u8]) -> Result<(), Error> {
    let mut guard = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    let cache = guard.get_or_insert_with(HashMap::new);
    if cache.get(service).and_then(|v| v.as_deref()) == Some(bytes) {
        return Ok(());
    }
    rune::credentials::Credentials::system().write(service, account, bytes).map_err(|e| e.to_string())?;
    cache.insert(service.to_string(), Some(bytes.to_vec()));
    Ok(())
}

pub fn delete_secret(service: &str) -> Result<(), Error> {
    rune::credentials::Credentials::system().delete(service).map_err(|e| e.to_string())?;
    CACHE.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(HashMap::new).insert(service.to_string(), None);
    Ok(())
}

pub fn open_browser(url: &str) -> Result<(), Error> {
    std::process::Command::new("open").arg(url).status()?;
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
            let n = stream.read(&mut buf).await?;
            let head = String::from_utf8_lossy(&buf[..n]);
            let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
            let ok = path.starts_with("/callback");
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
            b'%' if i + 2 < bytes.len() => {
                match u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 3;
                        continue;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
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
}
