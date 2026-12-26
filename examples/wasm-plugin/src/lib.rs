//! Asks a service for a report in JSON, as `{"status": "ok"}`, and is up when the report says so.

mod antilia;

use antilia::{Answer, Request};
use serde::Deserialize;
use serde_json::{Value, json};

/// What the plugin is, and the settings that the form of a monitor asks for.
fn describe() -> Value {
    json!({
        "protocol": 1,
        "name": "Health report",
        "settings": [
            {
                "id": "url", "type": "text", "label": "Address of the report", "required": true, "leads": true,
                "longest": 500, "example": "https://example.com/health"
            },
            {
                "id": "good", "type": "text", "label": "Good status", "required": true, "starts": "ok",
                "help": "What the report has as its “status” when all is well."
            }
        ],
        "address": "{url}"
    })
}

/// What a check is made with.
#[derive(Deserialize)]
struct Check {
    settings: Settings,
}

#[derive(Deserialize)]
struct Settings {
    url: String,
    good: String,
}

fn check(check: Check) -> Value {
    let Settings { url, good } = check.settings;
    let request = Request {
        method: "GET",
        url: &url,
        headers: &[("accept", "application/json")],
        body: "",
    };
    let answer = match antilia::http(&request) {
        Answer::Came(answer) => answer,
        Answer::Failed { error } => return json!({"up": false, "reason": error}),
    };
    let mut result = match serde_json::from_str::<Value>(&answer.body) {
        Ok(report) if report["status"] == *good => json!({"up": true, "millis": answer.millis}),
        Ok(report) => json!({"up": false, "reason": format!("The report says {}.", report["status"])}),
        Err(_) => json!({"up": false, "reason": "The report is not JSON."}),
    };
    result["status"] = answer.status.into();
    result
}
