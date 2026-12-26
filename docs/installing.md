# Installing Antilia Status

There is no release yet: build it from the repository.

One program and one folder. A proxy in front of it, such as [Caddy](https://caddyserver.com), answers over HTTPS and
passes the requests on.

## Settings

Each is an environment variable, or a line `NAME=value` in the file `ANTILIA_CONFIG` names, where `#` begins a line that
is not read. The environment wins over the file, and an empty value is none. A setting that cannot be read stops the
program as it starts, with its name.

| Setting | Unless given | What it is |
|---|---|---|
| `ANTILIA_LISTEN` | `127.0.0.1:3000` | The IP address and the port it listens on. |
| `ANTILIA_DATA` | `data` | The folder of all it keeps, made when there is none. |
| `ANTILIA_PUBLIC_URL` | `http://localhost:` and the port | The address your users open, `https://status.example.com`. Needed when it listens to other machines. It is HTTPS, or `localhost`: over plain HTTP browsers keep nobody signed in. |
| `ANTILIA_PROXIES` | this machine, when it listens there alone | The IP addresses of the proxy, separated by commas. A network stands for its addresses, at most 256: `172.30.0.0/28`. |
| `ANTILIA_ALLOWED_NETWORKS` | none | The private networks and addresses the checks and the webhooks may reach, separated by commas: `10.0.0.0/8, fd00::/8, 127.0.0.1`. |
| `ANTILIA_SECRET` | drawn at the first start, and kept in the data folder | 64 hexadecimal digits that sign the cookies, as `openssl rand -hex 32` draws them. Another one signs everybody out. |
| `ANTILIA_PLUGINS` | none | The folder of the [plugins](plugins.md) you add: programs, and modules in WebAssembly. |
| `ANTILIA_LOG` | `info` | What is logged: `error`, `warn`, `info` or `debug`. With `debug` the log holds the addresses that failed, also the secret ones the jobs call: keep it to yourself. |

- Name in `ANTILIA_PROXIES` nothing but the proxy. What it says about where a request came from is believed, and who tries
  passwords is told apart by it.
- `ANTILIA_ALLOWED_NETWORKS` opens your network to whoever administers the monitors. The addresses of the link itself,
  `169.254.x.x`, and those where clouds tell their machines secrets are opened only one by one, by exactly that address,
  never by a network that holds them, not even `0.0.0.0/0`.
- A program in the folder that `ANTILIA_PLUGINS` names is run by the server, and `ANTILIA_ALLOWED_NETWORKS` does not hold
  it. Install only what you would run yourself, and see [below](#the-folder-of-the-plugins).
- Give a file that holds the secret the mode 600.

## The first administrator

While there is none, each start writes a new code into the file `antilia-status.db.setup-code` of the data folder, which
only the program's user reads, and the log tells where. Open `/sign-in`, give the code, and choose a name and a password.
The file is deleted at the first start after that, and its code is worth nothing before.

## The binary

With Rust 1.94 or newer and a C compiler:

```sh
cargo build --release --locked
sudo install target/release/antilia-status /usr/local/bin/
```

A systemd unit runs it under a user of its own:

```ini
# /etc/systemd/system/antilia-status.service
[Unit]
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/bin/antilia-status
Environment=ANTILIA_DATA=/var/lib/antilia-status
Environment=ANTILIA_PUBLIC_URL=https://status.example.com
DynamicUser=yes
StateDirectory=antilia-status
StateDirectoryMode=0700
Restart=on-failure
TimeoutStopSec=15

[Install]
WantedBy=multi-user.target
```

And the proxy on the same machine, here Caddy, which gets the certificate by itself:

```caddyfile
status.example.com {
	reverse_proxy 127.0.0.1:3000 {
		header_up -Forwarded
	}
}
```

Caddy writes `X-Forwarded-Proto` and `X-Forwarded-For` itself. `Forwarded`, which it would pass on as the browser sent it,
is taken out; another proxy must do the same.

### The requests of one address

Whoever asks for a page of the administrator without being signed in has a session kept for 30 minutes, in `sessions.db`.
The program does not count the requests of an address: the proxy must limit them, or somebody who sends thousands a
second fills that file. It grows to 512 MiB at most. Then nobody signs in until the old sessions are removed, while the
checks and the alerts, which have a file of their own, go on.

nginx has such a limit built in. With this one, each address gets 10 requests a second, and 50 at once:

```nginx
limit_req_zone $binary_remote_addr zone=status:10m rate=10r/s;

server {
    # … the certificate, the name and the proxy's headers
    location / {
        limit_req zone=status burst=50 nodelay;
        limit_req_status 429;
        proxy_pass http://127.0.0.1:3000;
    }
}
```

Caddy has none of its own: build it with a module that limits requests, such as
[caddy-ratelimit](https://github.com/mholt/caddy-ratelimit), or limit them in the firewall. An address that calls for
many jobs, or an office behind one address, may need more.

## Docker

No image is published: build it from the repository.

```sh
docker build -t antilia-status .
```

It holds the program and the root certificates, no shell, and runs as the user 65534. What it keeps is in the volume
`/data`; a folder of yours mounted there must belong to that user. With Compose, and Caddy as the proxy, whose
`Caddyfile` is the one above with `antilia-status:3000` in place of `127.0.0.1:3000`:

```yaml
services:
  antilia-status:
    image: antilia-status
    restart: unless-stopped
    read_only: true
    cap_drop: [ALL]
    security_opt: [no-new-privileges:true]
    environment:
      ANTILIA_PUBLIC_URL: https://status.example.com
      ANTILIA_PROXIES: 172.30.0.2
    volumes:
      - data:/data
    networks:
      - proxied
  caddy:
    image: caddy:2
    restart: unless-stopped
    ports: ["80:80", "443:443"]
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile:ro
      - certificates:/data
    networks:
      proxied:
        ipv4_address: 172.30.0.2

volumes:
  data:
  certificates:

networks:
  proxied:
    ipam:
      config:
        - subnet: 172.30.0.0/28
          ip_range: 172.30.0.8/29
```

The image has no shell to read the code of the first administrator with, so copy the file out:

```sh
docker compose cp antilia-status:/data/antilia-status.db.setup-code setup-code
```

With `docker run`, it is `docker cp`, with the container's name.

To try it on your own machine, without a proxy:

```sh
docker run --name status --volume status:/data --publish 127.0.0.1:3000:3000 \
  --env ANTILIA_PUBLIC_URL=http://localhost:3000 antilia-status
```

In the Compose file the proxy has an address of its own, outside the range
Docker gives the others from, so that the program knows it.

## The folder of the plugins

[docs/plugins.md](plugins.md) tells what they are, and how to write one: programs, and modules in
WebAssembly, the files `*.wasm`. There are none until you name their folder:

- Have the folder and what is in it belong to root, writable by nobody else, so that not even the server may change what
  it runs. It refuses a file, or a folder on the way to it, that others than its owner may write, or that belongs to
  somebody else than root and its own user.
- Keep the data folder, and the file that `ANTILIA_CONFIG` names, out of the folder of the plugins, `/usr` and the other
  places a program may read: only so does Linux [keep the programs from them](plugins.md#what-it-is-kept-from). The log
  warns when it is not so, and when the kernel cannot do it.
- It looks into the folder as it starts: start it again after you add, change or remove one. The log tells which are there
  and which are refused.

```sh
sudo install -d -o root -g root -m 755 /usr/local/lib/antilia-status/plugins
sudo install -o root -g root -m 755 free_space.py /usr/local/lib/antilia-status/plugins/
sudo install -o root -g root -m 644 health_report.wasm /usr/local/lib/antilia-status/plugins/
```

With systemd, add `Environment=ANTILIA_PLUGINS=/usr/local/lib/antilia-status/plugins` to the unit. With Docker, give the
folder read-only: `./plugins:/plugins:ro` under `volumes`, and `ANTILIA_PLUGINS: /plugins`; its files belong to root
there too. A module runs in the image as it is. The image has no shell and no interpreter, so a program must be one
static binary there; for a script, build an image of your own with what it needs:

```dockerfile
FROM alpine:3
RUN apk add --no-cache ca-certificates python3 && install -d -o 65534 -g 65534 -m 700 /data
COPY --from=antilia-status /antilia-status /antilia-status
COPY --chown=root:root --chmod=755 plugins/ /plugins/
USER 65534:65534
ENV ANTILIA_LISTEN=0.0.0.0:3000 ANTILIA_DATA=/data TMPDIR=/data ANTILIA_PLUGINS=/plugins
VOLUME /data
ENTRYPOINT ["/antilia-status"]
```

## Health

`/health` answers `200` and `ok` while the program runs and its database answers, `503` when the database does not. It
answers over plain HTTP too, and tells nothing else. `antilia-status health`, with the same settings, asks it and ends
with 0 or 1: the image's health check. When one of its own tasks ends, as the one that checks the monitors, the program
ends with an error, for systemd or Docker to start it again.

## Stopping

On `SIGTERM` or Ctrl-C it takes no more requests, gives those under way 5 seconds, and closes its databases. A check that
ran is made again after the next start.

## What it keeps

In the data folder, which one program at a time may use:

- `antilia-status.db`: the monitors, their results, the incidents and the rest. Back it up with
  `sqlite3 antilia-status.db ".backup copy.db"`, or copy the folder while the program is stopped. The copy holds the
  secrets of your webhooks and of your monitors.
- `sessions.db`: who is signed in, and the open pages. It needs no backup, and may be deleted while the program is
  stopped.
- `secret`: what signs the cookies, when `ANTILIA_SECRET` is not given.
