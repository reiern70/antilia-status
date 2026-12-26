//! What every plugin in Rust needs: the functions the server calls, and those it gives. Copy it as it is.

use serde::{Deserialize, Serialize};

/// A request over HTTP. The server sets `Host` and what frames the body, and follows no redirect.
#[derive(Serialize)]
pub struct Request<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: &'a str,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum Answer {
    Came(Came),
    /// There was none, for this reason.
    Failed {
        error: String,
    },
}

/// An answer. It also has `headers`, a list of names and values, and `expires_at`, when the certificate ends.
#[derive(Deserialize)]
pub struct Came {
    pub status: u16,
    /// Its first 256 KiB, as text.
    pub body: String,
    pub millis: u64,
}

/// Makes `request`, and waits for its answer.
pub fn http(request: &Request) -> Answer {
    #[link(wasm_import_module = "antilia")]
    unsafe extern "C" {
        #[link_name = "http"]
        fn server_http(at: *const u8, len: usize) -> u64;
    }
    let request = serde_json::to_vec(request).expect("a request is JSON");
    // SAFETY: the server reads the bytes before it returns.
    let answer = unsafe { server_http(request.as_ptr(), request.len()) };
    let at = (answer >> 32) as usize as *mut u8;
    let len = answer as u32 as usize;
    // SAFETY: the server wrote the answer into bytes that `allocate` gave it, all of them.
    let answer = unsafe { Vec::from_raw_parts(at, len, len) };
    serde_json::from_slice(&answer).expect("the server writes what is agreed")
}

/// Writes `text` to the log of the server, for its administrator. The server takes the secrets of the settings out, and
/// keeps the last 4 KiB of a check. A panic is written there by itself.
pub fn log(text: &str) {
    #[link(wasm_import_module = "antilia")]
    unsafe extern "C" {
        #[link_name = "log"]
        fn server_log(at: *const u8, len: usize);
    }
    // SAFETY: the server reads the bytes before it returns.
    unsafe { server_log(text.as_ptr(), text.len()) }
}

fn log_panics() {
    std::panic::set_hook(Box::new(|panic| log(&panic.to_string())));
}

/// Gives `len` bytes for the server to write to. Whoever reads them owns them.
#[unsafe(no_mangle)]
extern "C" fn allocate(len: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; len].into_boxed_slice()).cast()
}

#[unsafe(no_mangle)]
extern "C" fn describe() -> u64 {
    log_panics();
    give(&crate::describe())
}

#[unsafe(no_mangle)]
extern "C" fn check(at: *mut u8, len: usize) -> u64 {
    log_panics();
    // SAFETY: the server wrote the settings into bytes that `allocate` gave it, all of them.
    let asked = unsafe { Vec::from_raw_parts(at, len, len) };
    give(&crate::check(
        serde_json::from_slice(&asked).expect("the server writes what is agreed"),
    ))
}

/// Where `json` is, and how long. It stays until the instance goes, which is when the check ends.
fn give(json: &serde_json::Value) -> u64 {
    let json = json.to_string().into_bytes().leak();
    (json.as_ptr() as u64) << 32 | json.len() as u64
}
