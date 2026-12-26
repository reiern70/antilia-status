# Receiving alerts by webhook

A webhook is an address of yours that Antilia Status calls when an incident opens and when it closes, and when a monitor
[cannot be checked](#a-monitor-that-cannot-be-checked). Add one under Alerts, Webhooks, with a secret that both sides
know. «Send a test» calls it at once and says what it answered.

Each webhook that was told that an incident opened is told that it closed, with two exceptions: when you pause the
monitor its incident closes, and when you delete the monitor its incidents go with it, and neither calls anyone. A
program that keeps the open incidents must let you close one by hand.

## The request

A `POST` with a body of JSON in UTF-8:

```json
{
  "version": 1,
  "id": "incident-12-closed",
  "event": "incident.closed",
  "sent_at": "2026-12-26T17:15:24Z",
  "incident": {
    "id": 12,
    "title": "Shop is down",
    "reason": "No answer within 10 s.",
    "by_hand": false,
    "opened_at": "2026-12-26T17:13:54Z",
    "closed_at": "2026-12-26T17:15:23Z"
  },
  "monitor": { "id": 3, "name": "Shop" },
  "link": "https://status.example.com/admin/incidents/12"
}
```

| Field | Holds |
|---|---|
| `version` | `1`. New fields may come without a new version, so ignore those you do not know. |
| `id` | Names what is told. Each attempt to tell the same has the same. |
| `event` | `incident.opened`, `incident.closed`, `monitor.cannot_check`, `monitor.checked_again` or `test`. |
| `sent_at` | When this attempt was made. |
| `incident` | The incident; `null` in a test, and when a monitor cannot be checked. |
| `incident.reason` | Why the checks failed, or `null`. It may name what is private: do not publish it. |
| `incident.by_hand` | Whether an administrator opened it, rather than the checks. |
| `incident.closed_at` | `null` while it is open. |
| `monitor` | The monitor; `null` in a test, and for an incident of no one monitor. |
| `link` | The page of the incident or of the monitor, which asks an administrator to sign in; `null` in a test. |

### A monitor that cannot be checked

The plugin of a monitor may be gone, or its settings may no longer fit it. That tells nothing of the service, so it is no
incident. After as many such checks in a row as failures would open one, the event is `monitor.cannot_check`, and
`monitor.checked_again` once a check could be made, whether it went well or not. `incident` is `null`, and the body has
one more field, which it has for no other event:

```json
"cannot_check": {
  "id": 5,
  "reason": "The plugin “ping” is not there.",
  "began_at": "2026-12-26T17:13:54Z",
  "ended_at": null
}
```

Every time is in UTC, as RFC 3339 writes it.

| Header | Holds |
|---|---|
| `Antilia-Id` | The body's `id`. |
| `Antilia-Timestamp` | When this attempt was made, in seconds since the Unix epoch. |
| `Antilia-Signature` | `sha256=` and the signature, in hexadecimal digits. |

## Checking the signature

Anyone may call your address, so check each request before you believe it:

1. Join the header `Antilia-Id`, a dot, the header `Antilia-Timestamp`, a dot, and the body, byte for byte as it came,
   before any JSON is read.
2. Compute its HMAC-SHA256 with the secret, and compare it with the header `Antilia-Signature` in constant time.
3. Refuse a timestamp more than five minutes away from your clock, so that nobody sends an old request again.

In Python:

```python
import hashlib, hmac, time

def is_genuine(secret: str, headers, body: bytes) -> bool:
    timestamp = headers["Antilia-Timestamp"]
    signed = f"{headers['Antilia-Id']}.{timestamp}.".encode() + body
    expected = "sha256=" + hmac.new(secret.encode(), signed, hashlib.sha256).hexdigest()
    return hmac.compare_digest(expected, headers["Antilia-Signature"]) and abs(time.time() - int(timestamp)) < 300
```

To try yours: with the secret `key`, the id `incident-12-opened`, the timestamp `1798305324` and the body `{"version":1}`,
the signature is `70c9cec5a338766dd0e751a2f5f06733e54677f2bcf806ff34eea91a54d832f1`.

## The answer

- Any status `2xx` takes the alert. The body of the answer is not read.
- Anything else, or no answer within 10 seconds, is a failure, and the alert is sent again later, with longer and longer
  waits, until it is given up. A test is sent once.
- An answer that comes too late counts as a failure though you had the request, so the same alert may come twice: keep
  the `id`s you had, and answer `2xx` to one you know.
- Redirects are not followed: give the final address.
- Answer first and do slow work after.
- The address must be one the installation may reach. Private addresses are refused unless its configuration allows
  them.
