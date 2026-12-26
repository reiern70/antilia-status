# How monitors become plugins

Why the plugins are as they are. [plugins.md](plugins.md) is the guide for whoever writes one or installs one.

## The parts

A **plugin** knows one kind of thing to monitor. The **core** knows none: it keeps the schedule, the time limit, the
incidents, the alerts, the history, the pages and the policy of private addresses, and asks the plugin of a monitor for
the rest through one trait.

```rust
pub trait Plugin: Send + Sync + 'static {
    /// What it is and which settings it takes. The same for as long as the program runs.
    fn about(&self) -> &About;

    /// What the pages show as the monitor's address. No secret may be in it.
    fn address(&self, settings: &Settings) -> String;

    /// What no setting can tell alone, as that HEAD gets no text to look for.
    fn judge(&self, settings: &Settings) -> Result<(), Wrong> { Ok(()) }

    /// Checks once, with the settings, the time limit and the connections of `asked`. Never called for a plugin whose
    /// results come in.
    fn check<'a>(&'a self, asked: Asked<'a>) -> BoxFuture<'a, Outcome>;
}

pub struct About {
    pub id: String,             // "http", kept with each monitor
    pub name: String,           // "Web address"
    pub results: Results,       // Asked, or ComeIn
    pub settings: Vec<Setting>, // in the order of the form
    pub starts: Starts,         // interval, time limit and failures of a new monitor
    pub expires: Option<Expires>, // what may end, "certificate", and the setting with the days to warn before
}

pub enum Outcome {
    Found(CheckResult),
    /// The check could not be made, which says nothing of the service.
    CannotCheck(String),
}
```

The plugins are in a registry, which the `Checker` holds. The four present kinds are registered first, under their
present ids `http`, `tcp`, `dns` and `report`.

## Results that are asked for, and results that come in

`Results::Asked` is a check that the scheduler starts. `Results::ComeIn` is a monitor that is given a secret address,
where its results are reported; the core makes the key, takes the reports, and finds out when one is late. The job that
reports is a plugin of the second sort that takes no setting. The core never asks for the kind `report`: a monitor whose
results come in is one that has a `report_key`.

The two sorts also decide what the interval and the time limit mean, and so which choices the form offers for them:
"check it every" and "seconds to wait", or "the job reports every" and "it may be late by".

## Settings

A setting has an id, a label, a line of help, whether it is required, the value it starts with, and a field:

| Field | Its limits | In the form |
|---|---|---|
| `Text` | most characters, an example | one line |
| `Number` | least and most | a number |
| `Choice` | the values and their labels | a drop-down list |
| `Flag` | | a tick |
| `Secret` | most characters | a password field, never sent back to the browser |

The core holds a value to these limits. A compiled-in plugin may add a function that reads a text, as `web_address`
does, whose words are shown beside the other messages of the form. `judge` is for what needs several settings, and names
the one it is about.

`Settings` is a map from the id to a text, a whole number or a truth. The page builds the fields in the order declared,
in a `RepeatingView`, each a small panel of its kind. It knows no plugin.

A kept secret goes to no other place than the one it was written for, as the password of the mail server does: a setting
that says where a check goes is declared so (`leads: true`), and when it changes the secrets must be written again, for
a test as for saving.

## What is stored

What all monitors share stays in columns. `method`, `statuses`, `contains`, `redirects`, `cert_days` and `expected_ip`
become one column, and `kind` is no longer held to a list:

```sql
kind     TEXT NOT NULL,  -- the id of its plugin
settings TEXT NOT NULL,  -- a JSON object
address  TEXT NOT NULL,  -- what the plugin showed for them when they were saved, without secrets
```

Keeping the shown address has three uses: a list needs no plugin, the search reads what is seen and not a token in a
query, and a monitor whose plugin is gone still says what it was.

`monitor_state` gets `cannot_check`, the reason why the last check could not be made, and `cannot_check_in_row`, how many
could not. A table `blind` has a row for each time a monitor could not be checked for so long that it was told, with its
monitor, the reason, the start and the end. A `delivery` is then of an incident or of such a row, exactly one of them:

```sql
CREATE TABLE blind (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    monitor_id INTEGER NOT NULL REFERENCES monitor (id) ON DELETE CASCADE,
    reason     TEXT    NOT NULL,
    began_at   INTEGER NOT NULL,
    ended_at   INTEGER
);
CREATE UNIQUE INDEX blind_now ON blind (monitor_id) WHERE ended_at IS NULL;

-- In delivery: incident_id may be NULL, and
blind_id   INTEGER REFERENCES blind (id) ON DELETE CASCADE,
CHECK ((incident_id IS NULL) <> (blind_id IS NULL)),
UNIQUE (channel_id, blind_id, event)
```

## When a plugin changes its settings

The stored settings are read against those declared now, for each check and each form:

- A setting that is new has its starting value. If it is required and starts empty, the monitor cannot be checked until
  someone fills it in.
- One that is gone is not given to the plugin, and is dropped when the monitor is next saved.
- A value that no longer fits, of another type or outside the limits, makes the monitor one that cannot be checked. The
  reason names the setting and never has the value, which may be a secret of an older declaration. It is never bent to
  fit.
- An id never gets another meaning: a plugin that wants one takes a new id.

Reading them so writes nothing, so the monitor keeps its revision, its history and its incident.

## A monitor that cannot be checked

Its plugin is not there or panicked, its settings no longer fit, or a program broke. Then no result is
written: no failure is counted, no incident opens or closes, and the uptime has a gap. The state is a new one, "Cannot be
checked", with the reason, for the administrator. The dashboard counts it apart, since a monitor that watches nothing
must be seen. The public page says what it says of a monitor without a result. An incident that was open stays open:
nobody knows that it ended. It is tried again at each interval, and a result ends it.

Silence would read as "all is well", so somebody is told: after as many checks in a row that could not be made as the
monitor's `failures_to_open`, the channels get one alert, "Shop cannot be checked", with the reason, and one more when it
is checked again. Never the public page. A result, good or bad, starts the count again; so does a pause.

A check that reaches its time limit is a failure, for a program too: the usual cause is the service.

## Connections

A compiled-in plugin gets a `Net`, which holds the policy and the trusted certificates, and has all that the present
checks need: `connect`, `request` over HTTP and `resolve`. Nothing else in the program opens a connection. Rust cannot
take the network away from code that is compiled in, so `clippy.toml` refuses `TcpStream::connect`, `UdpSocket`,
`lookup_host` and their like outside `src/checks/reach.rs`: a mistake does not pass the continuous integration.

## Programs in a folder

`ANTILIA_PLUGINS` names the folder; without it there are none. Each executable file directly in it, but for
[modules](#modules-in-webassembly), is a plugin, whose id is `program-` and the file's name without its extension. The
prefix keeps a program from taking the place of a compiled-in kind. Two files whose names differ in the extension alone
are both refused. So is a file, or a folder, that others than its owner may write. No page installs, names or changes
one.

The programs describe themselves beside each other, and the server does not wait for them to answer its pages: a check that
is due meanwhile waits for the program it needs. One that is refused, is too slow or answers nonsense is named in the log
with the number of monitors that use it, which then cannot be checked, for that reason. It is asked again at the next start.

The program is run once for each request, `describe` or `check`, reads JSON and answers one JSON object.
[plugins.md](plugins.md) has the whole of it. An exit code other than 0, or an answer that cannot be read, is "cannot be
checked".

- **Time**: 5 seconds to describe itself, the monitor's limit for a check. Then it is killed.
- **Output**: 64 KiB. More is "cannot be checked", and it is killed. The last 4 KiB of its error output go to the log.
- **Environment**: empty but for `PATH`, `LANG`, `TZ`, `SSL_CERT_FILE` and `SSL_CERT_DIR`. No setting of the server.
- **Children**: it runs in a process group of its own, which is killed when it ends, when its time is over and when the
  server stops. A child that leaves the group on purpose is not found.
- **Secrets**: the settings go in by its input, never by arguments or the environment, which other users of the machine
  can see. A secret that comes back in a reason or in the error output is taken out.

A program is trusted code all the same: the network is open to it, the block on private addresses does not hold it, and it
gets the secrets of its settings.

On Linux it is kept from the files of the server and from its memory:

- **Landlock** lets it read and run its own folder and the system's programs and libraries, read what these need, and write
  only to `/dev/null`. Landlock only allows and cannot take a folder out of an allowed one, so the server checks that the
  data folder and the file of its settings lie in none, and says so if they do. A thread is made for each start: it
  restricts itself, starts the program, which inherits that, and ends. So nothing of ours runs between the fork and the
  start of the program, and no thread of the server is confined.
- **`PR_SET_DUMPABLE`** is set to 0 as the server starts: `/proc/<server>/environ` and `mem` are then root's, for every
  other process of its user. The server writes no core dump any more, and a debugger needs root.
- **What is not covered**: looking at and changing the mode, the owner and the times of a file; the sockets of other services;
  signals before Linux 6.12; emptying a file before 6.2; and everything before 5.13, on macOS, or where Landlock is off. The
  programs run there too, and the log warns. If Landlock is there and fails, no program runs.
- A server that is root is hidden from no plugin by `PR_SET_DUMPABLE`, only by Landlock. Neither our systemd unit nor our
  image runs as root, and the log warns.

[plugins.md](plugins.md#what-it-is-kept-from) says all that to whoever installs one, and `docs/installing.md` has the folder
belong to root and read-only for the server, with systemd and with Docker. The Docker image has no shell and no
interpreter: there a plugin is a module or a static binary, or the image is built upon.

## Modules in WebAssembly

The third way. It is the cargo feature `wasm`, which is on unless a build leaves it out with `--no-default-features`;
such a server refuses the modules of its folder and says so. A module computes in a memory of its own and reaches
nothing else: it gets no file, no environment, no clock and no random numbers, on every system alike. Its one way out
are functions of the server that go through `Net`, so the block on private addresses holds it. That is the difference
that remains: a program is kept from the server's files and memory, on Linux, but not from the network nor from private
addresses. A module too is trusted with the settings of its own monitors, their secrets among them, which it can send to
any address that `Net` allows.

The modules lie in the folder of the programs, under the same rules on who may write there and on names, and describe
themselves beside each other as they do. Each file whose extension is `wasm`, in small or capital letters, is a module and
its id `wasm-` and its name. The extension decides, and not the mode: some systems run an executable module by an
interpreter of their own, with rights that nobody meant to give it. The prefix differs from that of the programs, so
`x.py` and `x.wasm` are two plugins, and nobody has to choose which one hides the other.

### What a module exports and imports

It speaks the JSON of the programs, which [plugins.md](plugins.md) has, in its memory instead of over pipes. Each
function that gives JSON gives one `i64`: where it is in the upper 32 bits, and its length in the lower.

| Exports | Is called |
|---|---|
| `memory` | |
| `allocate(len: i32) -> i32` | before the server writes: it gives the place for `len` bytes, which are then the module's |
| `describe() -> i64` | once, when it is loaded; it can make no request |
| `check(at: i32, len: i32) -> i64` | for each check, with what a program reads |

It may import six functions of the module `antilia`. `log(at: i32, len: i32)` writes a line to the log of the server. The
last 4 KiB of a check are told there, also when its time is over, as the error output of a program is: the secrets taken
out, and in one line, so that no module writes a line of the log of its own. The example has its panics written so.

`http(at: i32, len: i32) -> i64` makes one request, and the module waits for it:

| | |
|---|---|
| Reads | `{"method": "GET", "url": …, "headers": [[name, value], …], "body": …}`, the last two if it has them |
| Writes | `{"status": 200, "headers": [[name, value], …], "body": …, "millis": 12}`, with `expires_at`, when the certificate ends, over HTTPS; or `{"error": …}` with the reason in plain words |

The methods are GET, HEAD, POST, PUT, PATCH, DELETE and OPTIONS. `millis` is there because the module has no clock. No
redirect is followed. The headers that say where a request goes or how it is framed, as `Host`, `Content-Length`,
`Transfer-Encoding` and `Connection`, are refused, and `User-Agent` is the server's. A body is text both ways: what is
not UTF-8 in an answer is replaced.

Two more take and give JSON in the same way:

| | Reads | Writes |
|---|---|---|
| `connect(at: i32, len: i32) -> i64` | `{"host": "mx.example.com", "port": 25, "tls": false}`, the last if it has it | `{"connection": 0, "millis": 12}`, with `expires_at` if it is secure; or `{"error": …}` |
| `resolve(at: i32, len: i32) -> i64` | `{"name": "example.com"}` | `{"addresses": ["192.0.2.1", …], "millis": 3}`, or `{"error": …}` |

`connect` goes the same guarded way as every connection of the server: the addresses of the name are judged, and one of
those is connected to. What `resolve` tells is only told, private addresses too, as the compiled-in check of a name does;
to connect to one it has to pass the same judgement. `tls` is the TLS of the HTTP client, with the certificates this
machine trusts and without naming a protocol. It is there from the beginning or not at all: STARTTLS would be one more
function.

What goes over a connection is bytes and no text, so its two functions have no JSON:

| | |
|---|---|
| `read(connection: i32, at: i32, len: i32) -> i64` | writes at most `len` bytes there, once some came |
| `write(connection: i32, at: i32, len: i32) -> i64` | sends all of these bytes |

Both give how many bytes that were, 0 at the end, and -1 when the connection broke. A connection is a number that means
something in its own check alone. One that is not there, or a place outside of the memory, ends the check as a panic
does. There is no function that closes one: all are closed when the check ends, however it ends, and no more than 10 can be
made.

A module that imports anything else is refused when it is loaded, and so is one with a start function.

Each check has a new instance, which goes with it: nothing is kept from one to the next.

### Limits

| | Most | Reached |
|---|---|---|
| Time of a check | the monitor's | a failure, as for every plugin |
| Time to describe itself | 5 s | refused |
| What one check computes | 1,000,000,000 units of the runtime's fuel, about one for each instruction | cannot be checked |
| Memory | 16 MiB | cannot be checked |
| The module | 4 MiB | refused |
| Time to read it and make it ready | 30 s | refused |
| What it writes to the log | the last 4 KiB; each line costs fuel by its length | the rest is left out |
| JSON it writes | 64 KiB | cannot be checked |
| Requests, connections and names of one check, together | 10 | cannot be checked |
| Read from connections and written to them in one check, together | 1 MiB | cannot be checked |
| One read | 64 KiB | the rest stays for the next |
| Body of an answer | 256 KiB | the rest is not read |

A check runs a slice at a time, and yields to the others after each. So an endless loop holds no thread, and what it may
compute ends it, mostly before its time limit does. What the pages tell of a module that broke is always one of a few
sentences; the rest is in the log, which has the runtime's error and what the module wrote there.

### The runtime

It is [wasmi](https://github.com/wasmi-labs/wasmi) 2, an interpreter, under MIT or Apache-2.0. It counts what is
computed, and leaves a call where it is, both when the fuel is used up and when a function of the server is called; so a
module can wait for a request without a thread or a stack of its own. wasmtime does the same with compiled code, many
times as fast, but brings a compiler and some 70 more crates, and its present releases need a newer Rust than ours. The
interface is a plain module's, so it would run there too.

What this rules out, for whoever writes a plugin:

- **Rust** works: the examples are `examples/wasm-plugin` and `examples/wasm-mail-server`. The first one's
  `src/antilia.rs` is all it needs. The target is `wasm32-unknown-unknown`.
- **C** works without its standard library: one was built with clang 23 for `wasm32`, and checked with.
- The usual builds of **Go**, **Python** and **JavaScript** do not: they import WASI, or what a browser gives, for their
  clock, their files or their start. Neither does any other module that was built for WASI.
- There is no component model and no WIT, so no bindings are made: the few functions above are written by hand.
- Long computations are slow, and end at the limit.

wasmi was audited in its versions 0.31 and 0.36 to 0.38. Version 2 has had no audit of its own.
