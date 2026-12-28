//! Blocking HTTP/HTTPS over one shared reqwest runtime. One deadline covers
//! the whole call; the cancel flag is polled while waiting. Plain `http://` is
//! accepted only for loopback and private LAN hosts.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HttpError {
    #[error("HTTP transport error: invalid URL")]
    InvalidUrl,
    #[error("HTTP连接失败")]
    Network,
    #[error("网络连接已断开（{0}）")]
    Disconnected(ErrorKind),
    #[error("读取HTTP响应体时连接已断开")]
    Body,
    #[error("HTTP transport error: timeout")]
    Timeout,
    #[error("HTTP transport error: TLS validation failed")]
    Tls,
    #[error("HTTP transport error: cancelled")]
    Cancelled,
    #[error("HTTP transport error: response too large")]
    ResponseTooLarge,
    #[error("HTTP transport error: protocol error")]
    Protocol,
    #[error("HTTP transport error: file write failed")]
    Io,
}

impl From<reqwest::Error> for HttpError {
    fn from(error: reqwest::Error) -> Self {
        let mut source = std::error::Error::source(&error);
        let mut io = None;
        while let Some(cause) = source {
            if cause.is::<native_tls::Error>() {
                return Self::Tls;
            }
            if let Some(e) = cause.downcast_ref::<std::io::Error>() {
                io = Some(e.kind());
            }
            source = cause.source();
        }
        match io {
            Some(
                kind @ (ErrorKind::UnexpectedEof
                | ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::BrokenPipe
                | ErrorKind::ConnectionRefused
                | ErrorKind::NotConnected
                | ErrorKind::NetworkUnreachable
                | ErrorKind::HostUnreachable
                | ErrorKind::TimedOut),
            ) => Self::Disconnected(kind),
            _ if error.is_timeout() => Self::Timeout,
            _ if error.is_builder() => Self::InvalidUrl,
            _ if error.is_connect() || error.is_request() && io.is_none() => Self::Network,
            None if error.is_body() || error.is_decode() => Self::Body,
            _ => Self::Protocol,
        }
    }
}

pub struct HttpRequest<'a> {
    pub post: Option<&'a [u8]>,
    pub url: &'a str,
    pub bearer: Option<&'a str>,
    pub headers: &'a [(&'a str, &'a str)],
    pub timeout: Duration,
    pub max_bytes: usize,
    pub cancel: Option<&'a AtomicBool>,
}

impl<'a> HttpRequest<'a> {
    pub fn get(url: &'a str, timeout: Duration, max_bytes: usize) -> Self {
        Self { post: None, url, bearer: None, headers: &[], timeout, max_bytes, cancel: None }
    }
}

#[derive(Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

fn private_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || (ip.octets()[0] == 100 && (ip.octets()[1] & 0xc0) == 64)
}

fn private_ipv6(ip: Ipv6Addr) -> bool {
    ip.is_loopback()
        || (ip.segments()[0] & 0xfe00) == 0xfc00
        || (ip.segments()[0] & 0xffc0) == 0xfe80
        || ip.to_ipv4_mapped().is_some_and(private_ipv4)
}

fn parse_ipv6(host: &str) -> Option<Ipv6Addr> {
    host.strip_prefix('[').and_then(|s| s.strip_suffix(']')).and_then(|s| s.parse().ok())
}

fn loopback(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else { return false };
    host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
        || parse_ipv6(host).is_some_and(|ip| ip.is_loopback())
}

fn local_network(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else { return false };
    loopback(url)
        || host.ends_with(".local")
        || host.parse::<Ipv4Addr>().is_ok_and(private_ipv4)
        || parse_ipv6(host).is_some_and(private_ipv6)
}

/// HTTPS, or plain HTTP to loopback / private LAN hosts.
pub(crate) fn allowed(url: &reqwest::Url) -> bool {
    url.scheme() == "https" || url.scheme() == "http" && local_network(url)
}

static RUNTIME: OnceLock<tokio::runtime::Handle> = OnceLock::new();

/// Register the core runtime for calls from threads outside it.
pub fn use_runtime(handle: tokio::runtime::Handle) {
    let _ = RUNTIME.set(handle);
}

fn handle() -> tokio::runtime::Handle {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        return handle;
    }
    #[cfg(any(test, feature = "loopback-http"))]
    if RUNTIME.get().is_none() {
        static TEST: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
        let rt = TEST.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap()
        });
        use_runtime(rt.handle().clone());
    }
    RUNTIME.get().cloned().expect("HTTP runtime registered")
}

/// One client per proxy setting; redirects stay within allowed URLs and never downgrade HTTPS.
fn client(proxy: Option<String>) -> Result<reqwest::Client, HttpError> {
    static CLIENT: Mutex<Option<(Option<String>, reqwest::Client)>> = Mutex::new(None);
    let mut cached = CLIENT.lock().unwrap();
    if let Some((_, client)) = cached.as_ref().filter(|(key, _)| *key == proxy) {
        return Ok(client.clone());
    }
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.stop()
            } else if !allowed(attempt.url())
                || (attempt.previous().iter().any(|u| u.scheme() == "https") && attempt.url().scheme() != "https")
            {
                attempt.error("redirect to disallowed URL")
            } else {
                attempt.follow()
            }
        }))
        .retry(reqwest::retry::never())
        .http1_only()
        .user_agent("ShiShi/1.0");
    if let Some(address) = &proxy {
        builder = builder.proxy(reqwest::Proxy::all(address)?);
    }
    let client = builder.build()?;
    *cached = Some((proxy, client.clone()));
    Ok(client)
}

async fn guarded<T>(
    future: impl std::future::Future<Output = Result<T, reqwest::Error>>,
    deadline: Instant,
    cancel: Option<&AtomicBool>,
) -> Result<T, HttpError> {
    tokio::pin!(future);
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(HttpError::Cancelled);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(HttpError::Timeout);
        }
        tokio::select! {
            result = &mut future => return result.map_err(HttpError::from),
            _ = tokio::time::sleep(remaining.min(Duration::from_millis(20))) => {}
        }
    }
}

/// Send `request`. With `chunk`, a 2xx body goes to it (`Ok(false)` ends the read)
/// instead of being kept; other bodies are always kept for the caller.
pub fn send(
    request: &HttpRequest<'_>,
    mut chunk: Option<&mut dyn FnMut(&[u8]) -> Result<bool, HttpError>>,
) -> Result<HttpResponse, HttpError> {
    let deadline = Instant::now() + request.timeout;
    let url = reqwest::Url::parse(request.url).ok().filter(allowed).ok_or(HttpError::InvalidUrl)?;
    let proxy = if loopback(&url) { None } else { system_proxy(&url) };
    handle().block_on(async {
        let client = client(proxy)?;
        let mut pending = match request.post {
            Some(body) => client.post(url).header("Content-Type", "application/json").body(body.to_vec()),
            None => client.get(url),
        };
        if let Some(token) = request.bearer {
            pending = pending.bearer_auth(token);
        }
        for (name, value) in request.headers {
            pending = pending.header(*name, *value);
        }
        let mut response = guarded(pending.send(), deadline, request.cancel).await?;
        let status = response.status().as_u16();
        let success = (200..300).contains(&status);
        let mut body = Vec::new();
        loop {
            let bytes = match guarded(response.chunk(), deadline, request.cancel).await {
                Ok(Some(bytes)) => bytes,
                Ok(None) => break,
                Err(HttpError::Disconnected(_) | HttpError::Body) if !success => break,
                Err(e) => return Err(e),
            };
            if chunk.is_none() || !success {
                if body.len() + bytes.len() > request.max_bytes {
                    return Err(HttpError::ResponseTooLarge);
                }
                body.extend_from_slice(&bytes);
            } else if !chunk.as_mut().unwrap()(&bytes)? {
                break;
            }
        }
        Ok(HttpResponse { status, body })
    })
}

/// GET into `dest`, reporting the bytes written; a non-2xx status writes
/// nothing. A failure removes the partial file.
pub fn download(request: &HttpRequest<'_>, dest: &Path, progress: &mut dyn FnMut(u64)) -> Result<u16, HttpError> {
    use std::io::Write;
    let mut file = std::fs::File::create(dest).map_err(|_| HttpError::Io)?;
    let mut written = 0u64;
    let result = send(
        request,
        Some(&mut |bytes| {
            if written + bytes.len() as u64 > request.max_bytes as u64 {
                return Err(HttpError::ResponseTooLarge);
            }
            file.write_all(bytes).map_err(|_| HttpError::Io)?;
            written += bytes.len() as u64;
            progress(written);
            Ok(true)
        }),
    )
    .and_then(|r| file.sync_all().map(|_| r.status).map_err(|_| HttpError::Io));
    if !matches!(result, Ok(s) if (200..300).contains(&s)) {
        let _ = std::fs::remove_file(dest);
    }
    result
}

/// The product ships for Windows only; development hosts connect directly.
#[cfg(not(windows))]
fn system_proxy(_: &reqwest::Url) -> Option<String> {
    None
}

#[cfg(windows)]
fn system_proxy(url: &reqwest::Url) -> Option<String> {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::Networking::WinHttp::*;
    unsafe fn take(ptr: *mut u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        let len = (0..).take_while(|&i| *ptr.add(i) != 0).count();
        let value = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
        GlobalFree(ptr.cast());
        value
    }
    let mut info: WINHTTP_PROXY_INFO = unsafe { std::mem::zeroed() };
    let machine = if unsafe { WinHttpGetDefaultProxyConfiguration(&mut info) } != 0 {
        let settings = unsafe { (take(info.lpszProxy), take(info.lpszProxyBypass)) };
        (info.dwAccessType == WINHTTP_ACCESS_TYPE_NAMED_PROXY).then_some(settings)
    } else {
        None
    };
    configured_proxy(url, machine, || {
        let mut user: WINHTTP_CURRENT_USER_IE_PROXY_CONFIG = unsafe { std::mem::zeroed() };
        if unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut user) } == 0 {
            return None;
        }
        unsafe {
            GlobalFree(user.lpszAutoConfigUrl.cast());
            Some((take(user.lpszProxy), take(user.lpszProxyBypass)))
        }
    })
}

// A bypass in an explicit machine configuration also takes precedence over the user's proxy.
#[cfg(any(windows, test))]
fn configured_proxy(
    url: &reqwest::Url,
    machine: Option<(String, String)>,
    current_user: impl FnOnce() -> Option<(String, String)>,
) -> Option<String> {
    let (proxy, bypass) = machine.or_else(current_user)?;
    proxy_for(url, &proxy, &bypass)
}

/// The first WinHTTP proxy entry for `url`, unless a bypass pattern matches.
#[cfg_attr(not(windows), allow(dead_code))]
fn proxy_for(url: &reqwest::Url, proxy: &str, bypass: &str) -> Option<String> {
    let entries =
        |text: &str| text.split([';', ' ', '\t']).filter(|s| !s.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    let host = url.host_str().unwrap_or("");
    if entries(bypass)
        .iter()
        .any(|p| (p.eq_ignore_ascii_case("<local>") && !host.contains('.')) || wildcard(&p.to_ascii_lowercase(), host))
    {
        return None;
    }
    entries(proxy).into_iter().find_map(|entry| {
        let address = match entry.split_once('=') {
            Some((scheme, address)) if scheme.eq_ignore_ascii_case(url.scheme()) => address.to_owned(),
            Some(_) => return None,
            None => entry,
        };
        Some(if address.contains("://") { address } else { format!("http://{address}") })
    })
}

#[cfg_attr(not(windows), allow(dead_code))]
fn wildcard(pattern: &str, host: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == host,
        Some((head, rest)) => host.starts_with(head) && (head.len()..=host.len()).any(|i| wildcard(rest, &host[i..])),
    }
}

#[cfg(test)]
mod tests;
