# Plugins

Each kind of thing that Antilia Status monitors is a plugin. Four are compiled in. Another one may be a program of yours, in
any language.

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
