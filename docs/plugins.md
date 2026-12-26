# Plugins

Each kind of thing that Antilia Status monitors is a plugin. The plugin knows its settings and how to check once. The server
does the rest for all of them: the form, the schedule, the time limit, the incidents, the alerts, the history and the pages.

There are two ways to add one:

| | A program in a folder | Compiled in |
|---|---|---|
| Written in | any language | Rust, in this repository |
| Added by | the server's owner, who puts a file into a folder | a pull request, and a new build |
| Its connections | its own: nothing keeps it from your private network | the server's, held to `ANTILIA_ALLOWED_NETWORKS` |
| Good for | what only you need, or what a tool of yours can check already | what many need |

A third is being tried and cannot be used yet: [a module in WebAssembly](plugins-design.md#modules-in-webassembly), behind
the cargo feature `wasm`. Nothing loads one from the folder so far.

The first and longer part here is on programs; [the second](#a-plugin-that-is-compiled-in) on what is compiled in.

## A program is trusted code

Read this before you install one. It is a program of somebody, run on your server:

- It makes its own connections. `ANTILIA_ALLOWED_NETWORKS`, which keeps the other checks from your private network, does
  not hold it. Whoever administers the monitors decides what it is asked to reach, within what the program allows.
- It gets the settings of its monitors, their secrets with them, and the network is open to it: it can send them away.
- So only the server's owner installs one, by putting it into a folder that the configuration names. No page does.

Install only what you have read or whose author you trust. [Installing](installing.md#plugins-that-are-programs) tells how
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

`ANTILIA_PLUGINS` names it. Each executable file directly in it is a plugin, called `program-` and its name without the
extension: `free_space.py` is `program-free_space`. The monitors keep that name, so do not change it. It has letters,
digits, `-` and `_`. Of two files that differ in the extension alone, neither is used.

The server looks into the folder as it starts, and has each program describe itself. The log says what became of each. A
monitor whose program is gone, or cannot be used, keeps its settings and cannot be checked: that is no failure and opens
no incident, but you are told of it.

## How it is run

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
