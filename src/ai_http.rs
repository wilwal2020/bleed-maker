//! Asks a web server for something with Windows' own WinHTTP, which uses the system's
//! certificates and proxy. A request can be stopped from another thread.

use std::{
    ffi::c_void,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetTimeouts,
};

/// Largest answer that is taken in. An 8K picture is about 60 MB as text.
const MOST: usize = 400 << 20;

/// Lets the requests of a round be stopped, also one that is on its way.
#[derive(Default)]
pub struct Stop {
    /// Goes up by one each time everything is stopped.
    round: AtomicU64,
    /// The request on its way, as a number, while there is one.
    request: Mutex<usize>,
}

impl Stop {
    /// Stops this round, and the request on its way.
    pub fn stop(&self) {
        self.round.fetch_add(1, Ordering::SeqCst);
        self.close();
    }

    /// The round that requests are made in now.
    pub fn round(&self) -> u64 {
        self.round.load(Ordering::SeqCst)
    }

    fn hold(&self, request: *mut c_void) {
        *self.request.lock().unwrap_or_else(|e| e.into_inner()) = request as usize;
    }

    /// Closing the request makes WinHTTP give up on what it is waiting for.
    fn close(&self) {
        let mut request = self.request.lock().unwrap_or_else(|e| e.into_inner());
        if *request != 0 {
            // SAFETY: the handle is still open: it is only closed here, once.
            unsafe { WinHttpCloseHandle(*request as *mut c_void) };
            *request = 0;
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Failure {
    Stopped,
    /// No answer came, or it didn't arrive whole: worth trying again.
    NoAnswer(String),
}

/// The parts of a web address.
struct Address {
    secure: bool,
    host: String,
    port: u16,
    path: String,
}

fn parse(url: &str) -> Option<Address> {
    let (secure, rest) = match url.split_once("://")? {
        ("https", rest) => (true, rest),
        ("http", rest) => (false, rest),
        _ => return None,
    };
    let (place, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let (host, port) = match place.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().ok()?),
        None => (place, if secure { 443 } else { 80 }),
    };
    // Plain http only to this PC, for the pretend server in the tests.
    if !secure && !matches!(host, "127.0.0.1" | "localhost") {
        return None;
    }
    let path = if path.is_empty() { "/".into() } else { path.into() };
    Some(Address { secure, host: host.into(), port, path })
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn last_error() -> String {
    std::io::Error::last_os_error().to_string()
}

/// Closes the handles it is given when it is dropped.
struct Handles(Vec<*mut c_void>);

impl Drop for Handles {
    fn drop(&mut self) {
        for handle in self.0.drain(..).rev() {
            // SAFETY: each was opened by WinHTTP and is closed once.
            unsafe { WinHttpCloseHandle(handle) };
        }
    }
}

/// Sends a request and gives the status and body of the answer. `headers` are lines that
/// each end with "\r\n". Waits at most `seconds` for the answer. Gives up when `round` is
/// stopped.
pub fn request(method: &str, url: &str, headers: &str, body: &[u8], seconds: u32, stop: &Stop, round: u64) -> Result<(u16, Vec<u8>), Failure> {
    let address = parse(url).ok_or_else(|| Failure::NoAnswer("the address can't be used".into()))?;
    let stopped = || stop.round() != round;
    let failed = |what: &str| if stopped() { Failure::Stopped } else { Failure::NoAnswer(format!("{what} ({})", last_error())) };
    if stopped() {
        return Err(Failure::Stopped);
    }
    let agent = wide("Bleed Maker");
    // SAFETY: the strings end with a zero and live until after the calls. Every handle is
    // closed by `Handles`, except the request, which `stop` holds and closes.
    unsafe {
        let mut session = WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0);
        if session.is_null() {
            // Windows 7 can't find the proxy by itself.
            session = WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, std::ptr::null(), std::ptr::null(), 0);
        }
        if session.is_null() {
            return Err(failed("Windows couldn't start a connection"));
        }
        let mut handles = Handles(vec![session]);
        let wait = (seconds.min(3600) * 1000) as i32;
        WinHttpSetTimeouts(session, 30_000, 30_000, 120_000, wait);
        let host = wide(&address.host);
        let connection = WinHttpConnect(session, host.as_ptr(), address.port, 0);
        if connection.is_null() {
            return Err(failed("couldn't reach the server"));
        }
        handles.0.push(connection);
        let (verb, path) = (wide(method), wide(&address.path));
        let flags = if address.secure { WINHTTP_FLAG_SECURE } else { 0 };
        let request = WinHttpOpenRequest(connection, verb.as_ptr(), path.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), flags);
        if request.is_null() {
            return Err(failed("couldn't make the request"));
        }
        stop.hold(request);
        let answer = (|| {
            if stopped() {
                return Err(Failure::Stopped);
            }
            let lines = wide(headers);
            let sent = WinHttpSendRequest(
                request,
                lines.as_ptr(),
                u32::MAX,
                body.as_ptr().cast(),
                body.len() as u32,
                body.len() as u32,
                0,
            );
            if sent == 0 {
                return Err(failed("couldn't send the request"));
            }
            if WinHttpReceiveResponse(request, std::ptr::null_mut()) == 0 {
                return Err(failed("no answer came"));
            }
            let (mut status, mut size) = (0u32, 4u32);
            let what = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
            if WinHttpQueryHeaders(request, what, std::ptr::null(), (&raw mut status).cast(), &mut size, std::ptr::null_mut()) == 0 {
                return Err(failed("the answer had no status"));
            }
            let mut text = Vec::new();
            loop {
                let mut waiting = 0u32;
                if WinHttpQueryDataAvailable(request, &mut waiting) == 0 {
                    return Err(failed("the answer didn't arrive whole"));
                }
                if waiting == 0 {
                    break;
                }
                if text.len() + waiting as usize > MOST {
                    return Err(Failure::NoAnswer("the answer is too large".into()));
                }
                let start = text.len();
                text.resize(start + waiting as usize, 0);
                let mut read = 0u32;
                if WinHttpReadData(request, text[start..].as_mut_ptr().cast(), waiting, &mut read) == 0 {
                    return Err(failed("the answer didn't arrive whole"));
                }
                text.truncate(start + read as usize);
            }
            Ok((status as u16, text))
        })();
        stop.close();
        drop(handles);
        if stopped() {
            return Err(Failure::Stopped);
        }
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_understood() {
        let google = parse("https://generativelanguage.googleapis.com/v1beta/interactions").unwrap();
        assert!(google.secure);
        assert_eq!((google.host.as_str(), google.port, google.path.as_str()), ("generativelanguage.googleapis.com", 443, "/v1beta/interactions"));
        let here = parse("http://127.0.0.1:5123/v1beta/interactions").unwrap();
        assert_eq!((here.secure, here.port), (false, 5123));
        // Plain http goes nowhere else.
        assert!(parse("http://example.com/").is_none());
        assert!(parse("ftp://127.0.0.1/").is_none());
    }
}
