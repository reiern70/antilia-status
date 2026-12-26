# Plugins

Each kind of thing that Antilia Status monitors is a plugin. The plugin knows its settings and how to check once. The server
does the rest for all of them: the form, the schedule, the time limit, the incidents, the alerts, the history and the pages.

There are three ways to add one:

| | A module in a folder | A program in a folder | Compiled in |
|---|---|---|---|
| Written in | Rust, or what else makes plain [WebAssembly](#a-module-in-webassembly) | any language | Rust, in this repository |
| Added by | the server's owner, who puts a file into a folder | the same | a pull request, and a new build |
| Its connections | the server's, over HTTP and TCP, with TLS or without, held to `ANTILIA_ALLOWED_NETWORKS` | its own: nothing keeps it from your private network | the server's, held to `ANTILIA_ALLOWED_NETWORKS` |
| What it sees of the machine | nothing, on every system | what [Linux lets it](#what-it-is-kept-from) | all that the server does |
| Good for | what asks over HTTP or TCP, also when somebody else wrote it, and in the Docker image | what a tool of yours can check already, and what is neither, as ping | what many need |

What comes first is on programs. A [module](#a-module-in-webassembly) speaks the same JSON, and is told after them; what is
[compiled in](#a-plugin-that-is-compiled-in) comes last.

## A program is trusted code

Read this before you install one. It is a program of somebody, run on your server:

- It makes its own connections. `ANTILIA_ALLOWED_NETWORKS`, which keeps the other checks from your private network, does
  not hold it. Whoever administers the monitors decides what it is asked to reach, within what the program allows.
- It gets the settings of its monitors, their secrets with them, and the network is open to it: it can send them away.
- So only the server's owner installs one, by putting it into a folder that the configuration names. No page does.

Install only what you have read or whose author you trust. [Installing](installing.md#the-folder-of-the-plugins) tells how
to keep the folder.

### What it is kept from

On Linux the server confines each program by [Landlock](https://landlock.io). The program cannot:

- read, write, make, move or delete a file in the data folder: the database, with its `-wal` and `-shm`, and the secret;
- read the memory or the environment of the server, by `/proc` or as a debugger;
- write a file anywhere, not even a temporary one. `/dev/null` takes what it writes.

It may read and run what is in the folder of the plugins, and the programs and libraries of the system: `/usr`, `/bin`,
`/lib` and the like. It may read what they need to find names and to trust certificates, such as `/etc/resolv.conf` and
`/etc/ssl`; the time zone; `/sys`; and the files of `/proc` that tell of the machine, not of processes. It reads nothing
else: put a file it needs beside it. The whole list is in [src/plugins/confine.rs](../src/plugins/confine.rs).

This is what stays open:

- The network, as told above, and the sockets of other services in the file system.
- A look at whether a file is there, how large it is and when it changed, for any file whose path it knows. That is enough
  to check, for one, that a backup is of last night. The mode and the times of a file that belongs to
  the server's user can also be changed: Landlock does not cover that, so a program can make the server's files unusable,
  or let other users of the machine read them.
- Before Linux 6.12, signals: a program can stop the server.
- Before Linux 6.2, a program can empty a file of the server, though not read it.
- Before Linux 5.13, or where Landlock is turned off, and on macOS: everything the server's user may do. There a program
  reads the database. The programs run all the same, since you installed them.

As it starts, the server says in its log which of these holds. It also warns when the data folder, or the file that
`ANTILIA_CONFIG` names, lies within what a program may read, and when the server runs as root, which it should not.

A program gets no more rights than the server has: `sudo`, or a `ping` that is installed with rights of its own, does not
work.

What the server bounds everywhere is what a mistake can do: the time a program takes, how much it writes, and the
processes it leaves behind.

## The folder

`ANTILIA_PLUGINS` names it. Each of these files directly in it is a plugin:

- One whose extension is `wasm` is a module, called `wasm-` and its name without the extension: `health_report.wasm` is
  `wasm-health_report`. It need not be executable. If it is, it is a module all the same, and never run as a program.
- Any other that is executable is a program, called `program-` and its name without the extension: `free_space.py` is
  `program-free_space`.

The monitors keep that name, so do not change it. It has at most 60 letters, digits, `-` and `_`. Of two programs that
differ in the extension alone, neither is used. A program and a module do not get in each other's way: `x.py` and `x.wasm`
are two plugins, `program-x` and `wasm-x`.

The server looks into the folder as it starts, and has each plugin describe itself, beside each other: a slow or a broken
one holds up neither the start nor the others. The log says what became of each. A monitor whose plugin is gone, or cannot
be used, keeps its settings and cannot be checked, and its page says why: that is no failure and opens no incident, but you
are told of it.

## How a program is run

The server runs the program anew for each request, with one word as its argument, and reads one JSON object from its
standard output. It ends with the exit code 0.

- `describe`: says what it is and which settings it takes. It has 5 seconds.
- `check`: reads the settings from its standard input, checks once, and says what it found. It has the time the monitor
  waits for an answer. Then it is killed, and the check is a failure, as for every other kind.

It gets nothing else: `/` as its folder, and of the environment `PATH`, `LANG`, `TZ`, `SSL_CERT_FILE` and `SSL_CERT_DIR`,
those that the server has. Up to 20 checks run at once.

It may write 64 KiB. The last 4 KiB of what it writes as errors go to the log of the server, also when all is well: write
there what helps you, and little. What it started is killed when it ends, but for a process that leaves its process group
on purpose.

[examples/plugins/free_space.py](../examples/plugins/free_space.py) is a whole one. Try yours by hand before you install it:

```sh
./free_space.py describe
echo '{"protocol": 1, "settings": {"path": "/", "least": 5}, "timeout_s": 10}' | ./free_space.py check
```

## Describing itself

```json
{
  "protocol": 1,
  "name": "Mailbox",
  "settings": [
    {"id": "host", "type": "text", "label": "Host", "required": true, "leads": true, "example": "mail.example.com"},
    {"id": "port", "type": "number", "label": "Port", "least": 1, "most": 65535, "starts": 993, "leads": true},
    {"id": "password", "type": "secret", "label": "Password", "required": true},
    {"id": "days", "type": "number", "label": "Days left of the certificate", "least": 0, "most": 365, "starts": 14}
  ],
  "address": "{host}:{port}",
  "expires": {"what": "certificate", "days": "days"}
}
```

| Field | Holds |
|---|---|
| `protocol` | `1`. |
| `name` | What the pages call it. |
| `settings` | What the form asks for, in this order; at most 50. None unless given. |
| `address` | What the pages show for a monitor: a text, with the ids of settings in braces. The name, unless given. It cannot name a secret. |
| `interval_s`, `timeout_s`, `failures_to_open` | What a new monitor starts with: 60, 10 and 3 unless given. |
| `expires` | Something that ends: `what` it is, and the id of the number setting with the days before its end from which the dashboard warns. The answers to `check` tell when it ends. |

A field that is not known is refused, so that a slip of the pen is seen.

Every setting has:

| Field | Holds |
|---|---|
| `id` | Small letters, digits and `_`. The monitors keep it: never give it another meaning, take a new one. |
| `type` | `text`, `secret`, `number`, `choice` or `flag`. |
| `label` | What the form calls it. |
| `help` | A line below the field. |
| `leads` | Whether it says where the check goes, as a host does. When it changes, the secrets must be written again. |

And by its type:

| Type | Its value | Its other fields |
|---|---|---|
| `text` | a text of one line | `required`, `longest` (200 characters unless given), `example`, `starts` |
| `secret` | the same | `required`, `longest`; it has no `leads` |
| `number` | a whole number | `least`, `most` and `starts`, all needed |
| `choice` | the `value` of the choice | `choices`, a list of `{"value": …, "label": …}`; `starts`, the first unless given |
| `flag` | `true` or `false` | `starts`, `false` unless given |

The server holds the values to these limits before the program sees them. When you change the settings, a kept value that no
longer fits is not bent: the monitor cannot be checked until somebody saves it again.

## Checking

It reads:

```json
{"protocol": 1, "settings": {"host": "mail.example.com", "port": 993, "password": "…", "days": 14}, "timeout_s": 10}
```

Every setting is there. It answers one of three:

```json
{"up": true, "millis": 12}
{"up": false, "reason": "The mailbox is locked."}
{"cannot_check": "The host is not a name."}
```

| Field | Holds |
|---|---|
| `up` | Whether the service is well. |
| `reason` | Why it is not, for the administrator and the alerts; the public page never shows it. |
| `millis` | How long the service took to answer. Unless given, it is how long the program ran. |
| `cannot_check` | Why nobody can tell: the settings make no sense, or something the program needs is missing. It is no failure of the service. |
| `status` | A number the service answered with, as HTTP has. |
| `expires_at` | When what `expires` names ends, in seconds since 1970. |

Another exit code than 0, or an answer that cannot be read, is one that could not be checked.

## Secrets

Declare a password or a token as `secret`. The form never shows one again, and the server takes it out of the reasons and
of what the program writes as errors, in the form it was written; one that is encoded, as in a URL, it does not find. It
comes by the standard input, since other users of the machine may read the arguments of a process. Hand it on in the same
way to what you start.

The database keeps it as it is, as it keeps the password of the mail server.

## A module in WebAssembly

A module computes in a memory of its own and reaches nothing else: no file, no environment, no clock and no random
numbers. Its one way out is to ask the server for a request over HTTP, a connection over TCP or the addresses of a name.
The server makes the connections as it makes its own: only to the addresses that `ANTILIA_ALLOWED_NETWORKS` allows. So
one that somebody else wrote can do less harm than a program. It still gets the settings of its monitors, their secrets
with them, and can send them to any address that is allowed.

### Writing one in Rust

[examples/wasm-plugin](../examples/wasm-plugin) is a whole one. It asks a service for a report as `{"status": "ok"}`, and is
up when the report says so. To begin yours, copy that folder and change the name in its `Cargo.toml`:

- `src/antilia.rs` is what every plugin needs. Leave it as it is.
- `src/lib.rs` is the plugin, two functions. `describe` gives the JSON told in [Describing itself](#describing-itself).
  `check` gets what is told in [Checking](#checking), and gives one of the three answers there.

This is the heart of a `check`:

```rust,ignore
let request = Request { method: "GET", url: &url, headers: &[("accept", "application/json")], body: "" };
match antilia::http(&request) {
    Answer::Came(answer) if answer.status == 200 => json!({"up": true, "millis": answer.millis}),
    Answer::Came(answer) => json!({"up": false, "reason": "It is not well.", "status": answer.status}),
    Answer::Failed { error } => json!({"up": false, "reason": error}),
}
```

What does not speak HTTP is asked over a connection, which is read and written as any other in Rust. `true` would have it
secure from its beginning, as on the ports 465 and 993; there is no STARTTLS, which begins without:

```rust,ignore
let mut connection = Connection::to("mx.example.com", 25, false)?;
let mut greeting = [0; 3];
connection.read_exact(&mut greeting)?;
```

[examples/wasm-mail-server](../examples/wasm-mail-server) is a whole one, which looks whether a mail server greets.
`antilia::resolve` gives the addresses of a name, private ones too. They are to be looked at: connect by the name.

Build it, and put it into the folder:

```sh
rustup target add wasm32-unknown-unknown
cargo build --release --locked --target wasm32-unknown-unknown
sudo install -o root -g root -m 644 target/wasm32-unknown-unknown/release/health_report.wasm \
  /usr/local/lib/antilia-status/plugins/
```

### What to keep to

- **Requests**: no redirect is followed; the answer says where it leads. An address that is not allowed, or a server
  that does not answer, comes back as an `error` in plain words, which is a good reason to give. A check has the first
  256 KiB of the body of each answer.
- **Connections** carry bytes, 1 MiB in one check, read and written together. One read gives 64 KiB at most, and 0 bytes at
  the end. The server closes them when the check ends. One that waits for a server that says nothing is ended by the time
  limit, which is a failure.
- **10 in one check**, requests, connections and names together.
- **Time**: the module has no clock. `millis` of an answer says how long its request took.
- **Nothing is kept** from one check to the next.
- **The log**: `antilia::log` writes a line to the log of the server, and a panic writes there what it was. The last 4 KiB
  of a check go there, the secrets taken out as told [above](#secrets), in one line of the server's own. A single line
  longer than that is left out. The pages say only that the plugin failed.
- **Limits**: 16 MiB of memory, 4 MiB for the file, 64 KiB for the JSON it writes, and about a second of computing. Beyond
  them the monitor cannot be checked.
- **Other crates** work as long as they need no system: no files, threads, sockets, clock or random numbers. A module that
  imports anything but the server's functions is refused.

For another language, [the design](plugins-design.md#what-a-module-exports-and-imports) has what a module exports and
imports, and which languages can make one.

## A plugin that is compiled in

It is a type with the trait `Plugin` of [src/plugins/mod.rs](../src/plugins/mod.rs). This one looks whether a mail server
greets, as it should with `220`. The tests compile it:

```rust
use std::time::Instant;

use antilia_status::checks::CheckResult;
use antilia_status::plugins::settings::{Setting, Settings};
use antilia_status::plugins::{About, Asked, Outcome, Plugin, Results, Starts};
use bails::BoxFuture;
use tokio::io::AsyncReadExt;
use url::Host;

/// The plugin of a mail server that others send to.
pub struct Smtp(About);

impl Default for Smtp {
    fn default() -> Self {
        Self(About {
            id: "smtp".into(),
            name: "Mail server".into(),
            results: Results::Asked,
            settings: vec![
                Setting::text("host", "Host", 253).required().leads().example("mx.example.com"),
                Setting::number("port", "Port", 1, 65535, 25).leads(),
            ],
            starts: Starts::ASKED,
            expires: None,
        })
    }
}

impl Plugin for Smtp {
    fn about(&self) -> &About {
        &self.0
    }

    fn address(&self, settings: &Settings) -> String {
        format!("{}:{}", settings.text("host"), settings.number("port"))
    }

    fn check<'a>(&'a self, asked: Asked<'a>) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let began = Instant::now();
            Outcome::Found(match greeting(asked).await {
                Ok(greeting) if greeting == *b"220" => {
                    let millis = began.elapsed().as_millis().try_into().unwrap_or(u32::MAX);
                    CheckResult::up(asked.checked_at, millis)
                }
                Ok(_) => CheckResult::down(asked.checked_at, "The mail server does not take mail now."),
                Err(why) => CheckResult::down(asked.checked_at, why),
            })
        })
    }
}

/// The first three characters that the server says.
async fn greeting(asked: Asked<'_>) -> Result<[u8; 3], String> {
    let host = Host::parse(asked.settings.text("host").trim()).map_err(|_| "The host is not a name.")?;
    let port = u16::try_from(asked.settings.number("port")).map_err(|_| "The port is not one.")?;
    let mut stream = asked.net.connect(&host, port, asked.limit()).await?;
    let mut greeting = [0; 3];
    let read = stream.read_exact(&mut greeting).await;
    read.map_err(|_| "The mail server closed the connection.")?;
    Ok(greeting)
}
```

To add yours:

1. Write it as a file of `src/checks`, with `crate::` for `antilia_status::`, and name the module in `src/checks/mod.rs`.
2. Add it to `Plugins::built_in` in `src/plugins/mod.rs`. The pages offer the plugins in that order.
3. Test it against a small server of the test's own on `127.0.0.1`, which `Policy::allowing` opens, as the tests of
   [src/checks/tcp.rs](../src/checks/tcp.rs) do: what is up, what is down, and an answer that makes no sense.

No page, no table and not the scheduler change. What to keep to:

- **Connections** come from `asked.net` alone: `connect` for TCP, `request` for HTTP, `resolve` to look at addresses.
  Another way, such as `TcpStream::connect` or a client that resolves names itself, goes around the block on private
  addresses. `clippy` refuses the usual ones, and a review must find the others.
- **What answers is not trusted.** Read a bounded part of it. Follow no address it gives, unless through `asked.net` again.
- **Time**: the server drops the check at the time limit, which counts as a failure. Do not block the thread: no
  `std::thread::sleep`, no file or name looked up without `await`.
- **`Outcome::Found`** is for what tells of the service, good or bad. **`Outcome::CannotCheck`** is for what tells nothing of
  it, such as settings that make no sense together. A plugin that panics cannot check either.
- **A reason** is for the administrator, in plain words and one sentence. It has no secret, and neither has what `address`
  gives: that is on the pages of the administrator, and is searched.
- **The ids**, of the plugin and of its settings, are kept with each monitor. Never change one or give it another meaning.
- **Settings** have the types told above. `Setting::secret` is never shown again, and `leads()` marks what says where the
  check goes. `read_by` adds a function that reads a text, `Plugin::judge` is for what needs several settings, and
  `About::expires` warns of what ends.
- **`Results::ComeIn`** is for a kind whose results are reported to the server, as the job that reports: the server gives
  each monitor a secret address, and never calls `check`.
