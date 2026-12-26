# Antilia Status

Watches your sites and services, tells you when one stops answering, and shows your users a public status page. One
program to host yourself, written in Rust with [Bails](https://github.com/reiern70/bails).

**There is no release yet.** What is below works on the development branch, and can be built from it:
[docs/installing.md](docs/installing.md).

## What it does

- **Monitors**: an address and how often to check it: over HTTP (status, a text in the answer, the days left of the
  certificate), TCP (a port answers), DNS (a name has an address), or a job that reports by itself, and is late when it
  does not. More kinds are [plugins](docs/plugins.md): a program of yours in any language, or a module in WebAssembly.
- **Dashboard**: each monitor's state, response times and uptime, live in the browser without a reload.
- **Incidents**: opened after several failed checks in a row, closed when the service answers again, with notes you
  write for your users.
- **Alerts**: an email or a [webhook](docs/webhooks.md) when an incident opens and when it closes, but not when it ends
  because you pause or delete the monitor; and when a monitor cannot be checked, and is again.
- **Planned maintenance**: once or repeated, during which a failure opens no incident and sends no alert.
- **Status page**: public, with the monitors you choose, their last 90 days, the incidents and the maintenance.
- **Administration**: behind a login, with one administrator.
- **Private networks**: the checks and the webhooks reach none, unless you allow it. That holds for a
  plugin in WebAssembly too. One that is a program makes its own connections, which nothing holds.
- **Hosting**: one binary and one folder for its SQLite files, or a Docker image you build.

## Later

PostgreSQL, ping, several users with roles, an API, translations.

## License

Apache License 2.0.
