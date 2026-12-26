//! Looks whether a mail server greets, as it does with `220` when it takes mail.

// The file of the other example. In a plugin of yours it is a copy, and this line is not there.
#[path = "../../wasm-plugin/src/antilia.rs"]
mod antilia;

use std::io::{BufRead, BufReader, Read, Write};

use antilia::Connection;
use serde::Deserialize;
use serde_json::{Value, json};

/// The most bytes of a line that a mail server says.
const LINE: u64 = 512;

fn describe() -> Value {
    json!({
        "protocol": 1,
        "name": "Mail server",
        "settings": [
            {
                "id": "host", "type": "text", "label": "Host", "required": true, "leads": true, "longest": 253,
                "example": "mx.example.com"
            },
            {"id": "port", "type": "number", "label": "Port", "least": 1, "most": 65535, "starts": 25, "leads": true},
            {
                "id": "tls", "type": "flag", "label": "Secure from the beginning", "leads": true,
                "help": "As on the port 465. On 25 and 587 it is not."
            }
        ],
        "address": "{host}:{port}"
    })
}

/// What a check is made with.
#[derive(Deserialize)]
struct Check {
    settings: Settings,
}

#[derive(Deserialize)]
struct Settings {
    host: String,
    port: u16,
    tls: bool,
}

fn check(check: Check) -> Value {
    let Settings { host, port, tls } = check.settings;
    let connection = match Connection::to(&host, port, tls) {
        Ok(connection) => connection,
        Err(why) => return json!({"up": false, "reason": why}),
    };
    let mut connection = BufReader::new(connection);
    let mut greeting = Vec::new();
    if let Err(error) = connection.by_ref().take(LINE).read_until(b'\n', &mut greeting) {
        return json!({"up": false, "reason": error.to_string()});
    }
    // It is well, however it takes this.
    let _ = connection.get_mut().write_all(b"QUIT\r\n");
    if greeting.starts_with(b"220") {
        json!({"up": true, "millis": connection.get_ref().millis})
    } else {
        let greeting = String::from_utf8_lossy(&greeting);
        json!({"up": false, "reason": format!("The mail server does not take mail now: {greeting:?}.")})
    }
}
