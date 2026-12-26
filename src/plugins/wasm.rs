//! A plugin in WebAssembly: a module of its own memory that computes, and reaches nothing but what is given to it.
//! `docs/plugins-design.md` has what a module exports and imports, and why it is so.
//!
//! It is interpreted, a [slice](SLICE) at a time: between two the task yields, so a module that never ends holds no
//! thread, and the time limit of the check stops it as it stops any other. A module that asks for a request is left
//! where it is until the answer is there. Each check has an instance of its own, which goes with it.

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use bails::BoxFuture;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::header::{
    CONNECTION, CONTENT_LENGTH, EXPECT, HOST, HeaderName, HeaderValue, TE, TRAILER, TRANSFER_ENCODING, UPGRADE,
};
use hyper::{Method, Request};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;
use wasmi::errors::{ErrorKind, HostError, InstantiationError, MemoryError, TableError};
use wasmi::{
    Caller, CompilationMode, Config, EnforcedLimits, Engine, Error, Extern, Linker, Memory, Module, Store, StoreLimits,
    StoreLimitsBuilder, TrapCode, TypedFunc, TypedResumableCall, TypedResumableCallHostTrap, Val, WasmResults,
};

use crate::checks::PLUGIN_FAILED;
use crate::checks::http::web_address;
use crate::plugins::last_words::LastWords;
use crate::plugins::protocol::{self, Described, Secrets};
use crate::plugins::settings::Settings;
use crate::plugins::{About, Asked, Net, Outcome, Plugin};

/// The most bytes of a module. A plugin in Rust that reads JSON has about 100 KiB; the time and the memory it takes to
/// read a module grow with its size.
const MODULE_LIMIT: usize = 4 * 1024 * 1024;

/// The most bytes of memory of one check. The answer to a request takes some of it more than once, as the module reads
/// it; and as many checks run at once as are due.
const MEMORY_LIMIT: usize = 16 * 1024 * 1024;

/// The most entries of a module's tables, which are memory outside of [`MEMORY_LIMIT`].
const TABLE_LIMIT: usize = 10_000;

/// How much a module may compute before the others have their turn, in the runtime's fuel, about one for each
/// instruction. It took half a millisecond in a release build, which is not too long for a task to hold a thread.
const SLICE: u64 = 500_000;

/// How much one check may compute, in the same measure: about a second of a processor. More than any check needs, and
/// less than most time limits, so that a module that never ends is told as one that is broken, and not as a service that
/// is down.
const FUEL: u64 = 1_000_000_000;

/// The most bytes of the JSON that a module writes, as a program has it.
const JSON_LIMIT: usize = 64 * 1024;

/// The most bytes of the body of an answer that a module gets. As JSON they may be six times as many, which must fit
/// into [`MEMORY_LIMIT`] with room to read them.
const BODY_LIMIT: usize = 256 * 1024;

/// The most requests of one check: enough for a login and some pages, too few to load a service.
const REQUESTS: u32 = 10;

/// How long a module may take to describe itself, as a program has it.
const DESCRIBE_LIMIT: Duration = Duration::from_secs(5);

/// How long the file of a module may take to be read and made ready to run. That is the machine's time, which may be busy
/// with others, and none of the module.
const READ_LIMIT: Duration = Duration::from_secs(30);

/// What writing to the log takes of [`FUEL`], besides one for each byte, so that a slice stays short.
const LOG_FUEL: u64 = 1000;

/// The functions a module may import, all of the module [`SERVER`].
const SERVER: &str = "antilia";
const HTTP: &str = "http";
const LOG: &str = "log";

/// A plugin that is a module.
pub struct Wasm {
    described: Described,
    code: Code,
}

impl Wasm {
    /// Reads the module `bytes` and has it describe itself, as the plugin `id`. The error is for the log.
    pub async fn load(id: &str, bytes: Vec<u8>) -> Result<Self, String> {
        Self::made(id, || Ok(bytes)).await
    }

    /// The same, of the file at `path`.
    pub async fn open(id: &str, path: &Path) -> Result<Self, String> {
        let path = path.to_owned();
        let read = move || {
            let mut bytes = Vec::new();
            // One byte more tells that it is too large.
            let most = MODULE_LIMIT as u64 + 1;
            File::open(path)?.take(most).read_to_end(&mut bytes)?;
            Ok(bytes)
        };
        let bytes = move || read().map_err(|error: std::io::Error| error.to_string());
        Self::made(id, bytes).await
    }

    async fn made(id: &str, bytes: impl FnOnce() -> Result<Vec<u8>, String> + Send + 'static) -> Result<Self, String> {
        // It takes a processor for as long as the module is large.
        let read = tokio::task::spawn_blocking(move || Code::read(&bytes()?));
        let code = timeout(READ_LIMIT, read)
            .await
            .map_err(|_| format!("it could not be read within {} s", READ_LIMIT.as_secs()))?
            .map_err(|_| "it cannot be read".to_owned())??;
        let words = LastWords::new(id, Secrets::default());
        let json = timeout(DESCRIBE_LIMIT, code.run(words, None, None))
            .await
            .map_err(|_| format!("it did not describe itself within {} s", DESCRIBE_LIMIT.as_secs()))?
            .map_err(|broken| broken.to_string())?;
        Ok(Self {
            described: Described::read(id, json.as_bytes())?,
            code,
        })
    }
}

impl Plugin for Wasm {
    fn about(&self) -> &About {
        &self.described.about
    }

    fn address(&self, settings: &Settings) -> String {
        self.described.address(settings)
    }

    fn check<'a>(&'a self, asked: Asked<'a>) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let started = Instant::now();
            let way_out = WayOut {
                net: asked.net,
                limit: asked.limit(),
            };
            let secrets = self.described.secrets(asked.settings);
            let words = LastWords::new(&self.described.about.id, secrets.clone());
            let request = protocol::request(&asked);
            match self.code.run(words, Some(&request), Some(way_out)).await {
                Ok(json) => {
                    let took = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
                    protocol::outcome(json.as_bytes(), &secrets, asked.checked_at, took)
                }
                Err(broken) => {
                    tracing::warn!("the plugin “{}” cannot check: {broken}", self.described.about.id);
                    Outcome::CannotCheck(broken.reason().into())
                }
            }
        })
    }
}

/// Why a module gave no answer. It is shown as it goes to the log.
#[derive(Debug)]
enum Broken {
    Memory,
    Fuel,
    Requests,
    /// It wrote something else than it should. This never has what it wrote.
    Unreadable(&'static str),
    /// It stopped itself, or did what a module cannot do.
    Trapped(Error),
}

impl Broken {
    /// What the pages tell: always one of these, so that nothing the module had can be in it.
    fn reason(&self) -> &'static str {
        match self {
            Self::Memory => "The plugin needs more memory than it may have.",
            Self::Fuel => "The plugin computes for longer than it may.",
            Self::Requests => "The plugin makes more requests than it may.",
            Self::Unreadable(_) => "What the plugin answered cannot be read.",
            Self::Trapped(_) => PLUGIN_FAILED,
        }
    }
}

impl fmt::Display for Broken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Memory => write!(f, "it needs more than {MEMORY_LIMIT} bytes of memory"),
            Self::Fuel => f.write_str("it computed for longer than it may"),
            Self::Requests => write!(f, "it made more than {REQUESTS} requests"),
            Self::Unreadable(what) => write!(f, "{what} cannot be read"),
            Self::Trapped(error) => write!(f, "it failed: {error}"),
        }
    }
}

impl From<Error> for Broken {
    fn from(error: Error) -> Self {
        let denied = matches!(
            error.kind(),
            ErrorKind::TrapCode(TrapCode::GrowthOperationLimited)
                | ErrorKind::Memory(MemoryError::ResourceLimiterDeniedAllocation)
                | ErrorKind::Table(TableError::ResourceLimiterDeniedAllocation)
                | ErrorKind::Instantiation(
                    InstantiationError::FailedToInstantiateMemory(MemoryError::ResourceLimiterDeniedAllocation)
                        | InstantiationError::FailedToInstantiateTable(TableError::ResourceLimiterDeniedAllocation)
                )
        );
        if denied { Self::Memory } else { Self::Trapped(error) }
    }
}

/// A module that was read, of which each check makes an instance.
struct Code {
    module: Module,
    linker: Linker<Holds>,
    /// How much one run may compute: [`FUEL`].
    fuel: u64,
}

impl Code {
    fn read(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MODULE_LIMIT {
            return Err(format!("it has more than {MODULE_LIMIT} bytes"));
        }
        let mut config = Config::default();
        config
            .consume_fuel(true)
            // The work is done here once, and not by the first check, whose time it would take.
            .compilation_mode(CompilationMode::Eager)
            .enforced_limits(EnforcedLimits::strict())
            // It would run before there is an instance that could be left and taken up again.
            .allow_start_fn(false)
            // A stack that is used again would still hold what another check had.
            .set_max_cached_stacks(0);
        let engine = Engine::new(&config);
        let module =
            Module::new(&engine, bytes).map_err(|error| format!("it is not a module that can run: {error}"))?;
        if let Some(other) = module
            .imports()
            .find(|one| one.module() != SERVER || ![HTTP, LOG].contains(&one.name()))
        {
            return Err(format!(
                "it imports {:?} of {:?}, and there are only {HTTP:?} and {LOG:?} of {SERVER:?}",
                other.name(),
                other.module(),
            ));
        }
        let mut linker = Linker::new(&engine);
        linker
            // Its error suspends the module, which goes on once the answer is there.
            .func_wrap(SERVER, HTTP, |at: u32, len: u32| -> Result<u64, Error> {
                Err(Error::host(Wants(Span { at, len })))
            })
            .and_then(|linker| linker.func_wrap(SERVER, LOG, log))
            .map_err(|error| error.to_string())?;
        Ok(Self {
            module,
            linker,
            fuel: FUEL,
        })
    }

    /// Runs `check` with `input`, or `describe` without one, in a new instance, and gives the JSON it wrote. It may make
    /// requests by `way_out` alone. What it writes to the log is added to `words`.
    async fn run(&self, words: LastWords, input: Option<&str>, way_out: Option<WayOut<'_>>) -> Result<String, Broken> {
        let mut running = Running::start(self, words)?;
        let mut call = if let Some(input) = input {
            let input = running.give(input).await?;
            let check = running.check;
            check.call_resumable(&mut running.store, (input.at, input.len))?
        } else {
            let describe = running.describe;
            describe.call_resumable(&mut running.store, ())?
        };
        let mut requests = 0;
        loop {
            match running.until_it_stops(call).await? {
                Stopped::Ended(packed) => return running.take(Span::unpacked(packed), "its answer"),
                Stopped::Wants(span, waiting) => {
                    let Some(way_out) = way_out else {
                        return Err(Broken::Unreadable("a request where none can be made"));
                    };
                    requests += 1;
                    if requests > REQUESTS {
                        return Err(Broken::Requests);
                    }
                    let request = running.take(span, "a request")?;
                    let answer = way_out.ask(&request).await?;
                    let answer = running.give(&answer).await?;
                    call = waiting.resume(&mut running.store, &[Val::I64(answer.packed().cast_signed())])?;
                }
            }
        }
    }
}

/// What the server has of an instance besides its memory.
struct Holds {
    limits: StoreLimits,
    words: LastWords,
}

/// The function by which a module writes a line to the log: the `len` bytes `at` this place of its memory.
fn log(mut caller: Caller<'_, Holds>, at: u32, len: u32) -> Result<(), Error> {
    let memory = caller.get_export("memory").and_then(Extern::into_memory);
    let memory = memory.ok_or_else(|| Error::new("it has no memory"))?;
    let fuel = caller.get_fuel()?;
    caller.set_fuel(fuel.saturating_sub(LOG_FUEL + u64::from(len)))?;
    let (memory, holds) = memory.data_and_store_mut(&mut caller);
    let line = Span { at, len }.of(memory);
    holds
        .words
        .keep(line.ok_or_else(|| Error::new("what it writes to the log is not in its memory"))?);
    holds.words.keep(b"\n");
    Ok(())
}

/// Bytes in the memory of a module.
#[derive(Clone, Copy, Debug)]
struct Span {
    at: u32,
    len: u32,
}

impl Span {
    /// Both in one number, for a function gives one: where it is in the upper half, and how long it is in the lower.
    fn packed(self) -> u64 {
        u64::from(self.at) << 32 | u64::from(self.len)
    }

    #[expect(clippy::cast_possible_truncation, reason = "each half is taken")]
    fn unpacked(packed: u64) -> Self {
        Self {
            at: (packed >> 32) as u32,
            len: packed as u32,
        }
    }

    /// The bytes themselves, unless they are not all within `memory`.
    fn of(self, memory: &[u8]) -> Option<&[u8]> {
        let at = self.at as usize;
        memory.get(at..at.checked_add(self.len as usize)?)
    }
}

/// What the imported function fails with: the module wants the request that is written there.
#[derive(Debug)]
struct Wants(Span);

impl fmt::Display for Wants {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("it wants to make a request")
    }
}

impl HostError for Wants {}

/// Why a module does not go on by itself.
enum Stopped<R> {
    Ended(R),
    Wants(Span, TypedResumableCallHostTrap<R>),
}

/// An instance of a module.
struct Running {
    store: Store<Holds>,
    memory: Memory,
    allocate: TypedFunc<u32, u32>,
    describe: TypedFunc<(), u64>,
    check: TypedFunc<(u32, u32), u64>,
    /// How much it may compute still, besides what the store has.
    fuel: u64,
}

impl Running {
    fn start(code: &Code, words: LastWords) -> Result<Self, Broken> {
        let limits = StoreLimitsBuilder::new()
            .memory_size(MEMORY_LIMIT)
            .table_elements(TABLE_LIMIT)
            .instances(1)
            // Else the module is told, and what it does then says less.
            .trap_on_grow_failure(true)
            .build();
        let mut store = Store::new(code.module.engine(), Holds { limits, words });
        store.limiter(|holds| &mut holds.limits);
        store.set_fuel(SLICE)?;
        let instance = code.linker.instantiate_and_start(&mut store, &code.module)?;
        Ok(Self {
            memory: instance
                .get_memory(&store, "memory")
                .ok_or(Broken::Unreadable("a module without a memory"))?,
            allocate: instance.get_typed_func(&store, "allocate")?,
            describe: instance.get_typed_func(&store, "describe")?,
            check: instance.get_typed_func(&store, "check")?,
            fuel: code.fuel,
            store,
        })
    }

    /// Goes on with `call`, yielding after each slice, until it ends or wants a request.
    async fn until_it_stops<R: WasmResults>(&mut self, mut call: TypedResumableCall<R>) -> Result<Stopped<R>, Broken> {
        loop {
            match call {
                TypedResumableCall::Finished(result) => return Ok(Stopped::Ended(result)),
                TypedResumableCall::HostTrap(waiting) => {
                    let Some(Wants(span)) = waiting.host_error().downcast_ref() else {
                        // One of `log`.
                        return Err(Broken::Trapped(Error::new(waiting.host_error().to_string())));
                    };
                    return Ok(Stopped::Wants(*span, waiting));
                }
                TypedResumableCall::OutOfFuel(paused) => {
                    // One instruction that fills or copies much memory may need more than a slice.
                    let more = SLICE.max(paused.required_fuel());
                    self.fuel = self.fuel.checked_sub(more).ok_or(Broken::Fuel)?;
                    tokio::task::yield_now().await;
                    let left = self.store.get_fuel()?;
                    self.store.set_fuel(left.saturating_add(more))?;
                    call = paused.resume(&mut self.store)?;
                }
            }
        }
    }

    /// Writes `text` into memory that the module gives for it.
    async fn give(&mut self, text: &str) -> Result<Span, Broken> {
        let len = u32::try_from(text.len()).map_err(|_| Broken::Memory)?;
        let allocate = self.allocate;
        let call = allocate.call_resumable(&mut self.store, len)?;
        let Stopped::Ended(at) = self.until_it_stops(call).await? else {
            return Err(Broken::Unreadable("a request where none can be made"));
        };
        self.memory
            .write(&mut self.store, at as usize, text.as_bytes())
            .map_err(|error| Broken::Trapped(error.into()))?;
        Ok(Span { at, len })
    }

    /// The text at `span`, which is `what`.
    fn take(&self, span: Span, what: &'static str) -> Result<String, Broken> {
        let unreadable = || Broken::Unreadable(what);
        if span.len as usize > JSON_LIMIT {
            return Err(unreadable());
        }
        let bytes = span.of(self.memory.data(&self.store)).ok_or_else(unreadable)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| unreadable())
    }
}

/// A request that a module wants to make.
#[derive(Deserialize)]
struct Wanted {
    method: String,
    url: String,
    #[serde(default)]
    headers: Vec<(String, String)>,
    #[serde(default)]
    body: String,
}

/// What came of it, as the module reads it.
#[derive(Serialize)]
#[serde(untagged)]
enum Came {
    Answer {
        status: u16,
        headers: Vec<(String, String)>,
        body: String,
        /// How long it took, for the module has no clock.
        millis: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        expires_at: Option<i64>,
    },
    Failure {
        error: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        expires_at: Option<i64>,
    },
}

/// What a module reaches the network by: one request over HTTP, through the [`Net`] every plugin has.
#[derive(Clone, Copy)]
struct WayOut<'a> {
    net: Net<'a>,
    limit: Duration,
}

impl WayOut<'_> {
    /// Makes the request written in `json`, and gives what came of it as JSON. A request that got no answer, or could
    /// not be made, is for the module to tell; one that is not in the agreed JSON is its fault.
    async fn ask(self, json: &str) -> Result<String, Broken> {
        let wanted: Wanted = serde_json::from_str(json).map_err(|_| Broken::Unreadable("a request"))?;
        let came = self.answer(wanted).await.unwrap_or_else(|failure| failure);
        serde_json::to_string(&came).map_err(|_| Broken::Unreadable("an answer"))
    }

    async fn answer(self, wanted: Wanted) -> Result<Came, Came> {
        let failure = |error: String| Came::Failure {
            error,
            expires_at: None,
        };
        let url = web_address(&wanted.url).map_err(|error| failure(error.to_string()))?;
        let request = request(wanted).map_err(failure)?;

        let started = Instant::now();
        let asked = self.net.request(&url, request, self.limit).await;
        let mut answer = asked.map_err(|failure| Came::Failure {
            error: failure.reason,
            expires_at: failure.cert_expires_at.map(seconds),
        })?;
        let mut body = Vec::new();
        while body.len() < BODY_LIMIT {
            let Some(frame) = answer.response.body_mut().frame().await else {
                break;
            };
            let frame = frame.map_err(|_| failure("The answer broke off before its end.".into()))?;
            if let Ok(data) = frame.into_data() {
                body.extend_from_slice(&data[..data.len().min(BODY_LIMIT - body.len())]);
            }
        }
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        let headers = answer.response.headers().iter();
        Ok(Came::Answer {
            status: answer.response.status().as_u16(),
            headers: headers
                .map(|(name, value)| (name.as_str().to_owned(), text(value.as_bytes())))
                .collect(),
            body: text(&body),
            millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            expires_at: answer.cert_expires_at.map(seconds),
        })
    }
}

/// The time `millis` as the JSON has it, in seconds.
fn seconds(millis: i64) -> i64 {
    millis.div_euclid(1000)
}

/// The request that is `wanted`, but for its address.
fn request(wanted: Wanted) -> Result<Request<Full<Bytes>>, String> {
    let methods = [
        Method::GET,
        Method::HEAD,
        Method::POST,
        Method::PUT,
        Method::PATCH,
        Method::DELETE,
        Method::OPTIONS,
    ];
    let Some(method) = methods.into_iter().find(|one| one.as_str() == wanted.method) else {
        return Err("The method must be GET, HEAD, POST, PUT, PATCH, DELETE or OPTIONS.".into());
    };
    let mut request = Request::new(Full::from(wanted.body));
    *request.method_mut() = method;
    for (name, value) in wanted.headers {
        // Neither repeats what was written, which may hold a secret.
        let name: HeaderName = name.parse().map_err(|_| "The name of a header cannot be read.")?;
        if is_ours(&name) {
            return Err(format!("The header “{name}” is not the plugin's to set."));
        }
        let value: HeaderValue = value.parse().map_err(|_| "The value of a header cannot be read.")?;
        request.headers_mut().append(name, value);
    }
    Ok(request)
}

/// Whether the header `name` says where a request goes, or where it ends.
fn is_ours(name: &HeaderName) -> bool {
    [
        CONNECTION,
        CONTENT_LENGTH,
        EXPECT,
        HOST,
        TE,
        TRAILER,
        TRANSFER_ENCODING,
        UPGRADE,
    ]
    .contains(name)
        || ["keep-alive", "proxy-connection"].contains(&name.as_str())
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::checks::http::Tls;
    use crate::checks::reach::Policy;
    use crate::checks::{CheckResult, Checker};
    use crate::monitor::Monitor;
    use crate::plugins::Plugins;

    const DESCRIBES: &str = r#"{"protocol":1,"name":"Test","settings":[{"id":"key","type":"secret","label":"Key"}]}"#;
    const UP: &str = r#"{"up": true, "millis": 1}"#;
    const DOWN: &str = r#"{"up": false, "reason": "It was here before."}"#;
    const ASKS: &str = r#"{"method": "GET", "url": "http://127.0.0.1:1/"}"#;
    const LINES: &str = "the key hunter2\nERROR a line of its own";

    /// A module whose `check` is `check`, with a page of memory that has the texts above. `allocate` takes a page more
    /// each time, so that the memory moves while the module waits.
    fn module(check: &str) -> Vec<u8> {
        let data = |at: u32, text: &str| format!("(data (i32.const {at}) {text:?})");
        let texts = [
            data(0, DESCRIBES),
            data(100, UP),
            data(200, DOWN),
            data(300, ASKS),
            data(400, LINES),
        ]
        .concat();
        let describes = packed(0, DESCRIBES);
        wat::parse_str(format!(
            r#"(module
                (import "antilia" "http" (func $http (param i32 i32) (result i64)))
                (import "antilia" "log" (func $log (param i32 i32)))
                (memory (export "memory") 1)
                {texts}
                (global $runs (mut i32) (i32.const 0))
                (func (export "allocate") (param i32) (result i32)
                    (i32.mul (memory.grow (i32.const 1)) (i32.const 65536)))
                (func (export "describe") (result i64) (i64.const {describes}))
                (func (export "check") (param i32 i32) (result i64) {check}))"#
        ))
        .unwrap()
    }

    /// Where `text` is, as a module tells it.
    fn packed(at: u32, text: &str) -> u64 {
        let len = u32::try_from(text.len()).unwrap();
        Span { at, len }.packed()
    }

    async fn load(check: &str) -> Wasm {
        Wasm::load("test", module(check)).await.unwrap()
    }

    /// Checks once with `plugin`, in a second at most.
    async fn run(plugin: Wasm) -> Outcome {
        let (checker, monitor) = checker(plugin);
        checker.check(&monitor).await
    }

    fn checker(plugin: Wasm) -> (Checker, Monitor) {
        let mut monitor = Monitor::new(plugin.about());
        monitor.timeout_s = 1;
        let checker = Checker {
            plugins: Plugins::of(vec![Arc::new(plugin)]),
            ..Checker::default()
        };
        (checker, monitor)
    }

    fn cannot(broken: &Broken) -> Outcome {
        Outcome::CannotCheck(broken.reason().into())
    }

    fn is_up(outcome: &Outcome) -> bool {
        matches!(outcome, Outcome::Found(CheckResult { up: true, .. }))
    }

    #[tokio::test]
    async fn an_endless_loop_is_stopped_while_others_are_checked() {
        let mut endless = load("(loop (br 0)) (unreachable)").await;
        endless.code.fuel = u64::MAX;
        let (endless, endless_monitor) = checker(endless);
        let (good, good_monitor) = checker(load(&format!("(i64.const {})", packed(100, UP))).await);
        // Both have the one thread of this test.
        let endless = endless.check(&endless_monitor);
        tokio::pin!(endless);
        for _ in 0..3 {
            tokio::select! {
                biased;
                _ = &mut endless => panic!("it is checked for a second"),
                outcome = good.check(&good_monitor) => assert!(is_up(&outcome), "{outcome:?}"),
            }
        }
        let Outcome::Found(result) = endless.await else {
            panic!("the time limit is a failure, as for every plugin");
        };
        assert_eq!(result.reason.as_deref(), Some("No answer within 1 s."));
    }

    #[tokio::test]
    async fn what_computes_too_much_cannot_check() {
        for check in [
            "(loop (br 0)) (unreachable)",
            // One instruction that needs more than a slice.
            "(loop (memory.fill (i32.const 0) (i32.const 1) (i32.const 65536)) (br 0)) (unreachable)",
        ] {
            let mut plugin = load(check).await;
            plugin.code.fuel = 3 * SLICE;
            assert_eq!(run(plugin).await, cannot(&Broken::Fuel), "{check}");
        }
    }

    #[tokio::test]
    async fn too_much_memory_is_refused() {
        let pages = MEMORY_LIMIT / 65536;
        let grow = |pages: usize| {
            let up = packed(100, UP);
            format!("(drop (memory.grow (i32.const {pages}))) (i64.const {up})")
        };
        // It has one page, and `allocate` took another for the request.
        assert!(is_up(&run(load(&grow(pages - 2)).await).await));
        assert_eq!(run(load(&grow(pages - 1)).await).await, cannot(&Broken::Memory));

        let large = wat::parse_str(format!(r#"(module (memory (export "memory") {}))"#, pages + 1)).unwrap();
        let refused = Wasm::load("test", large).await.err().unwrap();
        assert!(refused.contains("bytes of memory"), "{refused}");
        let refused = Wasm::load("test", vec![0; MODULE_LIMIT + 1]).await.err().unwrap();
        assert!(refused.contains("more than"), "{refused}");
    }

    #[tokio::test]
    async fn nothing_is_kept_between_two_checks() {
        // Up, unless the global or the memory is not as at the start.
        let check = format!(
            "(if (i32.or (global.get $runs) (i32.load (i32.const 5000))) (then (return (i64.const {}))))
             (global.set $runs (i32.const 1))
             (i32.store (i32.const 5000) (i32.const 1))
             (i64.const {})",
            packed(200, DOWN),
            packed(100, UP)
        );
        let (checker, monitor) = checker(load(&check).await);
        for _ in 0..3 {
            let outcome = checker.check(&monitor).await;
            assert!(is_up(&outcome), "{outcome:?}");
        }
    }

    #[tokio::test]
    async fn a_module_that_wants_more_than_there_is_is_refused() {
        for (module, wrong) in [
            (
                r#"(module (import "wasi_snapshot_preview1" "fd_write" (func)))"#,
                r#"it imports "fd_write" of "wasi_snapshot_preview1""#,
            ),
            (r#"(module (import "antilia" "file" (func)))"#, r#"it imports "file""#),
            (r#"(module (import "antilia" "http" (func)))"#, "failed"),
            (r#"(module (import "antilia" "log" (func)))"#, "failed"),
            ("(module (func $start) (start $start))", "not a module that can run"),
            ("(module)", "without a memory"),
            (r#"(module (memory (export "memory") 1))"#, "failed"),
        ] {
            let refused = Wasm::load("test", wat::parse_str(module).unwrap()).await.err().unwrap();
            assert!(refused.contains(wrong), "{module}: {refused}");
        }
        let refused = Wasm::load("test", b"#!/bin/sh".to_vec()).await.err().unwrap();
        assert!(refused.contains("not a module that can run"), "{refused}");
    }

    #[tokio::test]
    async fn what_breaks_cannot_check_and_tells_no_more() {
        let http = format!("(call $http (i32.const 300) (i32.const {}))", ASKS.len());
        for (check, broken) in [
            ("(unreachable)".into(), PLUGIN_FAILED),
            // Outside of its memory, longer than an answer may be, and not JSON.
            ("(i64.const -1)".into(), Broken::Unreadable("").reason()),
            (
                format!("(i64.const {})", JSON_LIMIT + 1),
                Broken::Unreadable("").reason(),
            ),
            (
                format!("(i64.const {})", packed(101, "up")),
                Broken::Unreadable("").reason(),
            ),
            // A request that is not one.
            (
                "(call $http (i32.const 0) (i32.const 5))".into(),
                Broken::Unreadable("").reason(),
            ),
            (
                format!("(loop (drop {http}) (br 0)) (unreachable)"),
                Broken::Requests.reason(),
            ),
        ] {
            assert_eq!(
                run(load(&check).await).await,
                Outcome::CannotCheck(broken.into()),
                "{check}"
            );
        }
    }

    #[tokio::test]
    async fn the_memory_may_move_while_it_waits() {
        // What was written before the request, and what `allocate` gave for the answer, are both there after it.
        let check = format!(
            "(local $answer i64)
             (i32.store (i32.const 5000) (i32.const 7))
             (local.set $answer (call $http (i32.const 300) (i32.const {})))
             (if (i32.ne (i32.load (i32.const 5000)) (i32.const 7)) (then (unreachable)))
             (if (i32.ne (i32.load8_u (i32.wrap_i64 (i64.shr_u (local.get $answer) (i64.const 32)))) (i32.const 123))
                (then (unreachable)))
             (i64.const {})",
            ASKS.len(),
            packed(100, UP)
        );
        let outcome = run(load(&check).await).await;
        assert!(is_up(&outcome), "{outcome:?}");
    }

    /// The log of this thread, until it is dropped.
    #[derive(Clone, Default)]
    struct Logged(Arc<Mutex<Vec<u8>>>);

    impl Logged {
        fn start() -> (Self, tracing::subscriber::DefaultGuard) {
            let logged = Self::default();
            let writer = logged.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish();
            (logged, tracing::subscriber::set_default(subscriber))
        }

        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    impl Write for Logged {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn what_it_writes_goes_to_the_log_alone() {
        let log = format!("(call $log (i32.const 400) (i32.const {}))", LINES.len());
        for (rest, outcome) in [
            // As a panic ends.
            ("(unreachable)", Some(Outcome::CannotCheck(PLUGIN_FAILED.into()))),
            // Its time is over.
            ("(loop (br 0)) (unreachable)", None),
        ] {
            let mut plugin = load(&format!("{log} {log} {rest}")).await;
            plugin.code.fuel = u64::MAX;
            let (checker, mut monitor) = checker(plugin);
            monitor.settings.set("key", "hunter2");
            let (logged, guard) = Logged::start();
            let found = checker.check(&monitor).await;
            drop(guard);
            if let Some(outcome) = outcome {
                assert_eq!(found, outcome);
            }
            assert!(!format!("{found:?}").contains("line of its own"), "{found:?}");
            let text = logged.text();
            let told = r#"wrote: "the key …\nERROR a line of its own\nthe key …\nERROR a line of its own""#;
            assert_eq!(text.matches(told).count(), 1, "{text}");
            assert!(!text.contains("hunter2"), "{text}");
            assert!(text.lines().all(|line| line.contains("the plugin “test”")), "{text}");
        }
    }

    #[tokio::test]
    async fn writing_to_the_log_is_bounded() {
        // All of its memory, again and again: each costs as much as it is long.
        let mut plugin = load("(loop (call $log (i32.const 0) (i32.const 65536)) (br 0)) (unreachable)").await;
        plugin.code.fuel = 3 * SLICE;
        let (logged, guard) = Logged::start();
        assert_eq!(run(plugin).await, cannot(&Broken::Fuel));
        // What is not in its memory.
        let plugin = load("(call $log (i32.const 65536) (i32.const -1)) (unreachable)").await;
        assert_eq!(run(plugin).await, Outcome::CannotCheck(PLUGIN_FAILED.into()));
        drop(guard);
        let text = logged.text();
        assert!(text.contains("a line of more than 4096 bytes"), "{text}");
        assert!(
            text.contains("what it writes to the log is not in its memory"),
            "{text}"
        );
        assert!(text.len() < 2000, "{text}");
    }

    /// What a module gets for `wanted` when it may reach this machine.
    async fn ask(wanted: serde_json::Value) -> serde_json::Value {
        let (policy, tls) = (Policy::allowing("127.0.0.0/8").unwrap(), Tls::default());
        let way_out = WayOut {
            net: Net::new(&policy, &tls),
            limit: Duration::from_secs(5),
        };
        serde_json::from_str(&way_out.ask(&wanted.to_string()).await.unwrap()).unwrap()
    }

    #[tokio::test]
    async fn a_request_goes_out_as_it_was_written() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/a?b=c", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut asked = Vec::new();
            while !asked.ends_with(b"hello") {
                assert_ne!(stream.read_buf(&mut asked).await.unwrap(), 0);
            }
            let head = "HTTP/1.1 302 Found\r\nLocation: /there\r\nX-A: 1\r\nX-A: 2\r\nConnection: close\r\n\r\n";
            stream.write_all(head.as_bytes()).await.unwrap();
            stream.write_all(&vec![b'x'; BODY_LIMIT + 10]).await.unwrap();
            // The rest is not read, and the connection may end before it is written.
            let _ = stream.shutdown().await;
            String::from_utf8(asked).unwrap()
        });
        let came = ask(serde_json::json!({
            "method": "POST", "url": url, "headers": [["X-B", "1"], ["X-B", "2"]], "body": "hello"
        }))
        .await;
        // The redirect is not followed.
        assert_eq!(came["status"], 302, "{came}");
        assert_eq!(came["body"].as_str().unwrap().len(), BODY_LIMIT);
        let headers = came["headers"].as_array().unwrap();
        for value in ["1", "2"] {
            assert!(headers.contains(&serde_json::json!(["x-a", value])), "{headers:?}");
        }
        let asked = server.await.unwrap();
        assert!(asked.starts_with("POST /a?b=c HTTP/1.1\r\n"), "{asked}");
        assert!(asked.contains("x-b: 1\r\nx-b: 2\r\n"), "{asked}");
    }

    #[tokio::test]
    async fn a_request_cannot_be_framed_by_the_plugin() {
        for name in [
            "Host",
            "content-length",
            "Transfer-Encoding",
            "connection",
            "keep-alive",
            "upgrade",
        ] {
            let came = ask(serde_json::json!({
                "method": "GET", "url": "http://127.0.0.1:1/", "headers": [[name, "secret"]]
            }))
            .await;
            let error = came["error"].as_str().unwrap();
            assert!(
                error.contains("not the plugin's to set") && !error.contains("secret"),
                "{error}"
            );
        }
        for (key, value) in [
            ("method", "CONNECT"),
            ("method", "GET / HTTP/1.1\r\nA:"),
            ("url", "file:///etc/passwd"),
        ] {
            let mut wanted = serde_json::json!({"method": "GET", "url": "http://127.0.0.1:1/"});
            wanted[key] = value.into();
            let came = ask(wanted).await;
            assert!(came["error"].is_string(), "{key}: {came}");
        }
    }
}
