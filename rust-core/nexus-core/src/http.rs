//! HTTP client for providers/MCP (port of `http.ts`).
//!
//! Blocking `ureq` client. Streaming/SSE callbacks are not ported yet; the
//! response body is read fully (capped). The `error`/`redirectUrl` semantics
//! match the TypeScript `HttpResponse`.

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::Read;

const MAX_BODY: usize = 16 * 1024 * 1024;

pub struct HttpRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    pub timeout_seconds: u64,
    pub follow_redirects: bool,
    pub accept: String,
}

impl Default for HttpRequest {
    fn default() -> Self {
        Self {
            url: String::new(),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
            timeout_seconds: 300,
            follow_redirects: true,
            accept: "application/json".to_string(),
        }
    }
}

pub fn http_request(request: &HttpRequest) -> Value {
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in &request.headers {
        headers.insert(k.to_lowercase(), v.clone());
    }
    headers
        .entry("accept".into())
        .or_insert_with(|| request.accept.clone());
    headers
        .entry("user-agent".into())
        .or_insert_with(|| "NEXUS-Desktop/0.1".to_string());

    let mut builder = ureq::AgentBuilder::new();
    if request.timeout_seconds > 0 {
        builder = builder.timeout(std::time::Duration::from_secs(request.timeout_seconds));
    }
    if !request.follow_redirects {
        builder = builder.redirects(0);
    }
    let agent = builder.build();

    let method = request.method.to_uppercase();
    let mut req = agent.request(&method, &request.url);
    for (k, v) in &headers {
        req = req.set(k, v);
    }

    let outcome: Result<ureq::Response, ureq::Error> = match &request.body {
        Some(body) if !body.is_empty() => req.send_string(body),
        _ => req.call(),
    };

    let mut response = json!({
        "status": 0,
        "body": "",
        "headers": {},
        "error": "",
        "redirectUrl": "",
    });

    match outcome {
        Ok(resp) => {
            let status = resp.status();
            let mut resp_headers = Map::new();
            for name in resp.headers_names() {
                if let Some(value) = resp.header(&name) {
                    resp_headers.insert(name.to_lowercase(), json!(value));
                }
            }
            let redirect = if !request.follow_redirects {
                resp.header("location").unwrap_or("").to_string()
            } else {
                String::new()
            };
            let mut body = String::new();
            let mut limited = resp.into_reader().take(MAX_BODY as u64);
            let _ = limited.read_to_string(&mut body);
            response["status"] = json!(status);
            response["headers"] = Value::Object(resp_headers);
            response["body"] = json!(body);
            response["redirectUrl"] = json!(redirect);
        }
        Err(error) => {
            let message = match error {
                ureq::Error::Status(code, resp) => {
                    let mut body = String::new();
                    let mut limited = resp.into_reader().take(MAX_BODY as u64);
                    let _ = limited.read_to_string(&mut body);
                    response["status"] = json!(code);
                    response["body"] = json!(body);
                    return response;
                }
                other => other.to_string(),
            };
            response["error"] = json!(message);
        }
    }
    response
}