//! What every plugin in Rust needs: the functions the server calls, and those it gives. Copy it as it is.

#![allow(dead_code, reason = "a plugin uses its part")]

use std::io::{self, Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

#[link(wasm_import_module = "antilia")]
unsafe extern "C" {
    #[link_name = "http"]
    fn server_http(at: *const u8, len: usize) -> u64;
    #[link_name = "connect"]
    fn server_connect(at: *const u8, len: usize) -> u64;
    #[link_name = "resolve"]
    fn server_resolve(at: *const u8, len: usize) -> u64;
    #[link_name = "read"]
    fn server_read(connection: u32, at: *mut u8, len: usize) -> i64;
    #[link_name = "write"]
    fn server_write(connection: u32, at: *const u8, len: usize) -> i64;
    #[link_name = "log"]
    fn server_log(at: *const u8, len: usize);
}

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
    ask(server_http, request)
}

/// A connection over TCP, which is read and written as others are. The server closes it when the check ends.
///
/// At its end it reads 0 bytes. A check may read and write 1 MiB in all, and one read gives 64 KiB at most.
pub struct Connection {
    number: u32,
    /// How long it took to connect.
    pub millis: u64,
    /// When the certificate ends, in seconds since 1970, if the connection is secure.
    pub expires_at: Option<i64>,
}

impl Connection {
    /// Connects to `host`, a name or an address, or tells why it cannot. With `tls` the connection is secure from its
    /// beginning, as on the port 465 or 993: there is no STARTTLS.
    pub fn to(host: &str, port: u16, tls: bool) -> Result<Self, String> {
        #[derive(Serialize)]
        struct Wanted<'a> {
            host: &'a str,
            port: u16,
            tls: bool,
        }
        #[derive(Deserialize)]
        struct Connected {
            connection: u32,
            millis: u64,
            expires_at: Option<i64>,
        }
        let connected: Result<Connected, String> = ask::<Given<_>>(server_connect, &Wanted { host, port, tls }).into();
        connected.map(|connected| Self {
            number: connected.connection,
            millis: connected.millis,
            expires_at: connected.expires_at,
        })
    }
}

impl Read for Connection {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        // SAFETY: the server writes into these bytes alone, before it returns.
        moved(unsafe { server_read(self.number, into.as_mut_ptr(), into.len()) })
    }
}

impl Write for Connection {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // SAFETY: the server reads the bytes before it returns.
        moved(unsafe { server_write(self.number, bytes.as_ptr(), bytes.len()) })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// How many bytes were read or written.
fn moved(count: i64) -> io::Result<usize> {
    usize::try_from(count).map_err(|_| io::Error::other("The connection broke off."))
}

/// The addresses of `name`, private ones too, or why there are none. To connect, use the name.
pub fn resolve(name: &str) -> Result<Vec<String>, String> {
    #[derive(Serialize)]
    struct Wanted<'a> {
        name: &'a str,
    }
    #[derive(Deserialize)]
    struct Found {
        addresses: Vec<String>,
    }
    let found: Result<Found, String> = ask::<Given<_>>(server_resolve, &Wanted { name }).into();
    found.map(|found| found.addresses)
}

/// What the server gives for what was asked, or why it cannot.
#[derive(Deserialize)]
#[serde(untagged)]
enum Given<T> {
    Came(T),
    Failed { error: String },
}

impl<T> From<Given<T>> for Result<T, String> {
    fn from(came: Given<T>) -> Self {
        match came {
            Given::Came(came) => Ok(came),
            Given::Failed { error } => Err(error),
        }
    }
}

/// Calls a `function` of the server that reads JSON and gives JSON.
fn ask<T: DeserializeOwned>(function: unsafe extern "C" fn(*const u8, usize) -> u64, wanted: &impl Serialize) -> T {
    let wanted = serde_json::to_vec(wanted).expect("what is wanted is JSON");
    // SAFETY: the server reads the bytes before it returns.
    let answer = unsafe { function(wanted.as_ptr(), wanted.len()) };
    let at = (answer >> 32) as usize as *mut u8;
    let len = answer as u32 as usize;
    // SAFETY: the server wrote the answer into bytes that `allocate` gave it, all of them.
    let answer = unsafe { Vec::from_raw_parts(at, len, len) };
    serde_json::from_slice(&answer).expect("the server writes what is agreed")
}

/// Writes `text` to the log of the server, for its administrator. The server takes the secrets of the settings out, and
/// keeps the last 4 KiB of a check. A panic is written there by itself.
pub fn log(text: &str) {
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
