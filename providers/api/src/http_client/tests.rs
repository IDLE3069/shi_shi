use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;

/// Serve one response per accepted connection.
pub(crate) fn serve(responses: Vec<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    std::thread::spawn(move || {
        for response in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 65536];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(response.as_bytes());
        }
    });
    url
}

fn ok(body: &str) -> String {
    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

#[test]
fn sends_downloads_and_bounds_bodies() {
    let url = serve(vec![ok("hello"), ok("hello"), ok("abcdef")]);
    let r = send(&HttpRequest::get(&url, Duration::from_secs(5), 100), None).unwrap();
    assert_eq!((r.status, r.body.as_slice()), (200, &b"hello"[..]));
    let too_small = send(&HttpRequest::get(&url, Duration::from_secs(5), 3), None).unwrap_err();
    assert_eq!(too_small, HttpError::ResponseTooLarge);
    let dir = std::env::temp_dir().join(format!("shishi-api-dl-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join("f");
    let mut seen = 0;
    assert_eq!(download(&HttpRequest::get(&url, Duration::from_secs(5), 100), &dest, &mut |n| seen = n).unwrap(), 200);
    assert_eq!((std::fs::read(&dest).unwrap(), seen), (b"abcdef".to_vec(), 6));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn only_https_or_local_network_http_and_cancel_is_honored() {
    for ok_url in [
        "https://example.com/v1",
        "http://127.0.0.1:8080/v1",
        "http://localhost:8080/v1",
        "http://[::1]:8080/v1",
        "http://192.168.1.10:8080/v1",
        "http://10.0.0.5:8080/v1",
        "http://172.16.0.1/v1",
        "http://172.31.255.254/v1",
        "http://100.64.0.1/v1",
        "http://169.254.1.2/v1",
        "http://[fd00::1]:8080/v1",
        "http://gateway.local/v1",
    ] {
        assert!(allowed(&reqwest::Url::parse(ok_url).unwrap()), "{ok_url}");
    }
    for bad_url in [
        "http://example.com/",
        "http://172.32.0.1/v1",
        "http://192.169.0.1/v1",
        "http://8.8.8.8/v1",
        "ftp://127.0.0.1/v1",
    ] {
        assert!(!allowed(&reqwest::Url::parse(bad_url).unwrap()), "{bad_url}");
    }
    let err = send(&HttpRequest::get("http://example.com/", Duration::from_secs(1), 1), None).unwrap_err();
    assert_eq!(err, HttpError::InvalidUrl);
    let redirect =
        serve(vec!["HTTP/1.1 302 Found\r\nLocation: http://example.com/\r\nContent-Length: 0\r\n\r\n".into()]);
    assert!(send(&HttpRequest::get(&redirect, Duration::from_secs(5), 10), None).is_err());
    let cancel = AtomicBool::new(true);
    let url = serve(vec![ok("x")]);
    let mut request = HttpRequest::get(&url, Duration::from_secs(1), 10);
    request.cancel = Some(&cancel);
    assert_eq!(send(&request, None).unwrap_err(), HttpError::Cancelled);
}

#[test]
fn winhttp_proxy_lists_and_bypass_patterns() {
    let url = reqwest::Url::parse("https://api.example.com/v1").unwrap();
    assert_eq!(proxy_for(&url, "http=a:1;https=b:2", ""), Some("http://b:2".into()));
    assert_eq!(proxy_for(&url, "c:3", "*.example.com"), None);
    assert_eq!(proxy_for(&url, "c:3", "<local>"), Some("http://c:3".into()));
    assert!(wildcard("a*c*", "abcde") && !wildcard("a*x", "abc"));
}

#[test]
fn machine_proxy_and_its_bypass_precede_the_current_users_proxy() {
    let url = reqwest::Url::parse("https://api.example.com/path").unwrap();
    let settings = |s: &str, bypass: &str| Some((s.to_owned(), bypass.to_owned()));
    let user = || settings("https=user:80", "");
    assert_eq!(configured_proxy(&url, None, user).as_deref(), Some("http://user:80"));
    assert_eq!(configured_proxy(&url, None, || settings("user:80", "*.example.com")), None);
    assert_eq!(configured_proxy(&url, None, || None), None);
    for (bypass, expected) in [("", Some("http://machine:80")), ("*.example.com", None)] {
        assert_eq!(
            configured_proxy(&url, settings("machine:80", bypass), || panic!("machine settings apply")).as_deref(),
            expected
        );
    }
}
