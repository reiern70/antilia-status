# Antilia Status

Watches your sites and services, tells you when one stops answering, and shows your users a public status page. One
program to host yourself, written in Rust with [Bails](https://github.com/reiern70/bails).

**There is nothing to install yet: this is the plan of the first version.**

## The first version

- **Monitors**: an address and how often to check it, over HTTP (status, a text in the answer, the days left of the
  certificate) or TCP (a port answers).
- **Dashboard**: each monitor's state, response times and uptime, live in the browser without a reload.
- **Incidents**: opened after several failed checks in a row, closed when the service answers again, with notes you
  write for your users.
- **Alerts**: an email or a webhook when an incident opens and when it closes.
- **Status page**: public, with the monitors you choose, their last 90 days and the incidents.
- **Administration**: behind a login.
- **Hosting**: one binary and one SQLite file, or a Docker image.

## Later

PostgreSQL, more kinds of checks (DNS, ping, a job that reports by itself), planned maintenance, several users with
roles, an API, translations.

## License

Apache License 2.0.
