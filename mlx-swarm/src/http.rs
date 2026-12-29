//! High-performance zero-crate HTTP/HTTPS transport:
//! - Local loopback MLX calls: pure-std TCP HTTP/1.1 (<0.3ms loopback)
//! - Cloud HTTPS (TypeSafe Jev 1.16): native macOS `libcurl` FFI with a
//!   persistent HTTP/2 TLS keep-alive handle pool (eliminates ~200-400ms TCP+TLS
//!   handshake overhead on every decision call after the first!).

use crate::json::{self, JsonValue};
use std::ffi::{c_char, c_int, c_long, c_void, CString};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::ptr;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

// ============================================================================
// Native macOS libcurl FFI (zero crates, persistent HTTP/2 TLS keep-alive)
// ============================================================================

#[repr(C)]
struct CurlSlist {
    _private: [u8; 0],
}

#[link(name = "curl")]
extern "C" {
    fn curl_global_init(flags: c_long) -> c_int;
    fn curl_easy_init() -> *mut c_void;
    fn curl_easy_cleanup(handle: *mut c_void);
    fn curl_easy_reset(handle: *mut c_void);
    fn curl_easy_setopt(handle: *mut c_void, option: c_int, ...) -> c_int;
    fn curl_easy_perform(handle: *mut c_void) -> c_int;
    fn curl_easy_getinfo(handle: *mut c_void, info: c_int, ...) -> c_int;
    fn curl_easy_strerror(code: c_int) -> *const c_char;
    fn curl_slist_append(list: *mut CurlSlist, string: *const c_char) -> *mut CurlSlist;
    fn curl_slist_free_all(list: *mut CurlSlist);
}

const CURL_GLOBAL_DEFAULT: c_long = 3;
const CURLE_OK: c_int = 0;

// Standard libcurl option constants (stable ABI across macOS libcurl)
const CURLOPT_URL: c_int = 10002;
const CURLOPT_HTTPHEADER: c_int = 10023;
const CURLOPT_POSTFIELDS: c_int = 10015;
const CURLOPT_POSTFIELDSIZE_LARGE: c_int = 30120;
const CURLOPT_CUSTOMREQUEST: c_int = 10036;
const CURLOPT_WRITEFUNCTION: c_int = 20011;
const CURLOPT_WRITEDATA: c_int = 10001;
const CURLOPT_TIMEOUT_MS: c_int = 155;
const CURLOPT_CONNECTTIMEOUT: c_int = 78;
const CURLOPT_NOSIGNAL: c_int = 99;
const CURLOPT_TCP_KEEPALIVE: c_int = 213;
const CURLOPT_HTTP_VERSION: c_int = 84;
const CURL_HTTP_VERSION_2TLS: c_long = 4;
const CURLINFO_RESPONSE_CODE: c_int = 0x200000 + 2;

struct ResponseBuffer {
    bytes: Vec<u8>,
    limit: usize,
}

extern "C" fn curl_write_cb(
    ptr: *const c_char,
    size: usize,
    nmemb: usize,
    userdata: *mut c_void,
) -> usize {
    let total = size.saturating_mul(nmemb);
    if ptr.is_null() || userdata.is_null() || total == 0 {
        return total;
    }
    unsafe {
        let buf = &mut *(userdata as *mut ResponseBuffer);
        if total > buf.limit.saturating_sub(buf.bytes.len()) {
            return 0;
        }
        let slice = std::slice::from_raw_parts(ptr as *const u8, total);
        buf.bytes.extend_from_slice(slice);
    }
    total
}

struct PersistentCurlHandle {
    raw: *mut c_void,
}

// Safety: access is serialized through a Mutex.
unsafe impl Send for PersistentCurlHandle {}

impl Drop for PersistentCurlHandle {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                curl_easy_cleanup(self.raw);
            }
        }
    }
}

fn shared_curl_pool() -> &'static Mutex<PersistentCurlHandle> {
    static POOL: OnceLock<Mutex<PersistentCurlHandle>> = OnceLock::new();
    POOL.get_or_init(|| unsafe {
        curl_global_init(CURL_GLOBAL_DEFAULT);
        let raw = curl_easy_init();
        Mutex::new(PersistentCurlHandle { raw })
    })
}

// Jev must never queue behind a long remote generation on the MLX handle.
// Keep connections warm on the coordinator thread across routing and reviews.
thread_local! {
    static JEV_HANDLE: Mutex<PersistentCurlHandle> = {
        shared_curl_pool(); // once-only curl_global_init
        Mutex::new(PersistentCurlHandle { raw: ptr::null_mut() })
    };
}

pub(crate) fn jev_request(
    url: &str,
    payload: &JsonValue,
    key: &str,
    timeout_ms: u64,
) -> Result<JsonValue, &'static str> {
    let body = payload.to_json_string();
    let response = JEV_HANDLE
        .with(|pool| {
            libcurl_request(
                pool,
                "POST",
                url,
                Some(&body),
                Some(key),
                timeout_ms,
                256 * 1024,
            )
        })
        .map_err(|_| "transport_error")?;
    // Never propagate server response bodies, URLs or credentials into run logs.
    match response.status {
        200..=299 => json::parse(&response.body).map_err(|_| "invalid_json"),
        401 | 403 => Err("auth_error"),
        429 => Err("rate_limited"),
        _ => Err("http_error"),
    }
}

fn libcurl_request(
    pool: &Mutex<PersistentCurlHandle>,
    method: &str,
    url: &str,
    body: Option<&str>,
    bearer: Option<&str>,
    timeout_ms: u64,
    limit: usize,
) -> Result<HttpResponse, String> {
    let mut guard = pool
        .lock()
        .map_err(|_| "curl pool mutex poisoned".to_string())?;

    if guard.raw.is_null() {
        guard.raw = unsafe { curl_easy_init() };
        if guard.raw.is_null() {
            return Err("curl_easy_init returned null".to_string());
        }
    }

    let handle = guard.raw;
    let c_url = CString::new(url).map_err(|_| "URL contains NUL byte".to_string())?;
    let c_method = CString::new(method).map_err(|_| "HTTP method contains NUL byte".to_string())?;

    let mut headers: *mut CurlSlist = ptr::null_mut();
    let mut response_buf = ResponseBuffer {
        bytes: Vec::with_capacity(1024),
        limit,
    };

    unsafe {
        // curl_easy_reset preserves live TCP/TLS/HTTP2 connections in the handle's connection cache!
        curl_easy_reset(handle);
        curl_easy_setopt(handle, CURLOPT_URL, c_url.as_ptr());
        curl_easy_setopt(handle, CURLOPT_CUSTOMREQUEST, c_method.as_ptr());
        curl_easy_setopt(handle, CURLOPT_HTTP_VERSION, CURL_HTTP_VERSION_2TLS);
        curl_easy_setopt(handle, CURLOPT_TCP_KEEPALIVE, 1 as c_long);
        curl_easy_setopt(handle, CURLOPT_NOSIGNAL, 1 as c_long);
        if curl_easy_setopt(handle, CURLOPT_TIMEOUT_MS, timeout_ms.max(1) as c_long) != CURLE_OK {
            return Err("could not set request timeout".into());
        }
        curl_easy_setopt(
            handle,
            CURLOPT_CONNECTTIMEOUT,
            timeout_ms.div_ceil(1000).clamp(1, 10) as c_long,
        );

        let h_accept = CString::new("Accept: application/json").unwrap();
        headers = curl_slist_append(headers, h_accept.as_ptr());

        let h_ua = CString::new("User-Agent: mlx-swarm/0.3").unwrap();
        headers = curl_slist_append(headers, h_ua.as_ptr());

        let h_auth = bearer.map(|t| CString::new(format!("Authorization: Bearer {t}")).unwrap());
        if let Some(ref auth) = h_auth {
            headers = curl_slist_append(headers, auth.as_ptr());
        }

        let h_ct = body.map(|_| CString::new("Content-Type: application/json").unwrap());
        if let Some(ref ct) = h_ct {
            headers = curl_slist_append(headers, ct.as_ptr());
        }

        curl_easy_setopt(handle, CURLOPT_HTTPHEADER, headers);

        if let Some(b) = body {
            curl_easy_setopt(handle, CURLOPT_POSTFIELDS, b.as_ptr() as *const c_char);
            curl_easy_setopt(handle, CURLOPT_POSTFIELDSIZE_LARGE, b.len() as i64);
        }

        let write_fn: extern "C" fn(*const c_char, usize, usize, *mut c_void) -> usize =
            curl_write_cb;
        curl_easy_setopt(handle, CURLOPT_WRITEFUNCTION, write_fn);
        curl_easy_setopt(
            handle,
            CURLOPT_WRITEDATA,
            (&mut response_buf as *mut ResponseBuffer) as *mut c_void,
        );

        let rc = curl_easy_perform(handle);
        curl_slist_free_all(headers);

        if rc != CURLE_OK {
            let err_ptr = curl_easy_strerror(rc);
            let err_msg = if err_ptr.is_null() {
                format!("curl error code {rc}")
            } else {
                std::ffi::CStr::from_ptr(err_ptr)
                    .to_string_lossy()
                    .into_owned()
            };
            return Err(format!("HTTPS request to {url} failed: {err_msg}"));
        }

        let mut status_code: c_long = 0;
        curl_easy_getinfo(
            handle,
            CURLINFO_RESPONSE_CODE,
            &mut status_code as *mut c_long,
        );

        Ok(HttpResponse {
            status: status_code as u16,
            body: String::from_utf8_lossy(&response_buf.bytes).to_string(),
        })
    }
}

// ============================================================================
// Pure-std HTTP/1.1 client for local loopback MLX servers
// ============================================================================

fn parse_local_http_url(url: &str) -> Result<(String, String, String), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("expected http:// URL for direct TCP client, got: {url}"))?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let socket_addr = if authority.contains(':') {
        authority.to_string()
    } else {
        format!("{authority}:80")
    };
    Ok((authority.to_string(), socket_addr, path.to_string()))
}

pub fn http_request(
    method: &str,
    url: &str,
    body: Option<&str>,
    bearer: Option<&str>,
    timeout_s: u64,
) -> Result<HttpResponse, String> {
    if url.starts_with("https://") {
        return libcurl_request(
            shared_curl_pool(),
            method,
            url,
            body,
            bearer,
            timeout_s.saturating_mul(1000),
            usize::MAX,
        );
    }

    let (host_header, socket_addr, path) = parse_local_http_url(url)?;
    let addr = socket_addr
        .to_socket_addrs()
        .map_err(|e| format!("failed to resolve {socket_addr}: {e}"))?
        .next()
        .ok_or_else(|| format!("no socket address for {socket_addr}"))?;

    let timeout = Duration::from_secs(timeout_s.max(1));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(timeout_s.clamp(1, 10)))
        .map_err(|e| format!("connect failed to {url}: {e}"))?;
    let _ = stream.set_nodelay(true);
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| format!("set_read_timeout failed: {e}"))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|e| format!("set_write_timeout failed: {e}"))?;

    let body_bytes = body.unwrap_or("").as_bytes();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\n\
         Host: {host_header}\r\n\
         User-Agent: mlx-swarm/0.3\r\n\
         Accept: application/json\r\n\
         Connection: close\r\n"
    );
    if let Some(tok) = bearer {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("HTTP header write failed: {e}"))?;
    if !body_bytes.is_empty() {
        stream
            .write_all(body_bytes)
            .map_err(|e| format!("HTTP body write failed: {e}"))?;
    }
    stream
        .flush()
        .map_err(|e| format!("HTTP flush failed: {e}"))?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("HTTP read failed from {url}: {e}"))?;

    parse_http_response(&raw)
}

fn parse_http_response(raw: &[u8]) -> Result<HttpResponse, String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response (missing header terminator)".to_string())?;

    let header_str = std::str::from_utf8(&raw[..split])
        .map_err(|_| "non-UTF8 HTTP response headers".to_string())?;
    let mut lines = header_str.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| "empty HTTP response".to_string())?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("invalid HTTP status line: {status_line}"))?;

    let mut is_chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            }
        }
    }

    let body_raw = &raw[split + 4..];
    let body_bytes = if is_chunked {
        decode_chunked(body_raw)?
    } else {
        body_raw.to_vec()
    };

    let body = String::from_utf8_lossy(&body_bytes).to_string();
    Ok(HttpResponse { status, body })
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let crlf = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| "malformed chunked encoding (missing size CRLF)".to_string())?;
        let size_line = std::str::from_utf8(&data[..crlf])
            .map_err(|_| "invalid UTF-8 in chunk size".to_string())?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| format!("invalid chunk size hex: {size_hex}"))?;
        data = &data[crlf + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size + 2 {
            return Err("truncated chunked body".to_string());
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
    Ok(out)
}

pub fn post_json(
    url: &str,
    payload: &JsonValue,
    bearer: Option<&str>,
    timeout_s: u64,
) -> Result<JsonValue, String> {
    let serialized = payload.to_json_string();
    let resp = http_request("POST", url, Some(&serialized), bearer, timeout_s)?;
    if !(200..300).contains(&resp.status) {
        let preview: String = resp.body.chars().take(400).collect();
        return Err(format!("HTTP {} from {}: {}", resp.status, url, preview));
    }
    json::parse(&resp.body).map_err(|e| {
        let preview: String = resp.body.chars().take(240).collect();
        format!("invalid JSON response from {url}: {e} (body: {preview})")
    })
}

pub fn health_check(base_url: &str, timeout_s: u64) -> bool {
    let url = format!("{}/v1/models", base_url.trim_end_matches('/'));
    match http_request("GET", &url, None, None, timeout_s) {
        Ok(r) => (200..500).contains(&r.status),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_chunked_http_response() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n7\r\n{\"a\":1,\r\n6\r\n\"b\":2}\r\n0\r\n\r\n";
        let resp = parse_http_response(raw).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, "{\"a\":1,\"b\":2}");
    }
}
