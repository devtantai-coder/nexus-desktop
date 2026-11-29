//! Cron schedule parsing (port of `nextRunAt` in `cron.ts`).
//!
//! Computes the next fire time for a 5-field cron expression in local time.
//! The `CronManager` (timers + delivery) and HTTP `deliver` are not ported yet;
//! `next_run_at` is pure and used to validate `automation.create`.

use std::collections::HashSet;

use chrono::{Datelike, Duration, Local, TimeZone, Timelike};

use crate::errors::{codes, CoreResult, NexusError};

const RANGES: [(i64, i64); 5] = [(0, 59), (0, 23), (1, 31), (1, 12), (0, 6)];

fn field_values(field: &str, min: i64, max: i64) -> CoreResult<HashSet<i64>> {
    let mut values = HashSet::new();
    for part in field.split(',') {
        let mut pieces = part.splitn(2, '/');
        let base = pieces.next().unwrap_or("");
        let step_raw = pieces.next();
        let step: i64 = match step_raw {
            None => 1,
            Some(s) => s
                .parse()
                .map_err(|_| NexusError::new(codes::E_VALIDATION, format!("Invalid cron step: {part}")))?,
        };
        if step < 1 {
            return Err(NexusError::new(
                codes::E_VALIDATION,
                format!("Invalid cron step: {part}"),
            ));
        }
        let (mut from, mut to) = (min, max);
        if base != "*" && !base.is_empty() {
            if base.contains('-') {
                let mut bounds = base.splitn(2, '-');
                let a: i64 = bounds
                    .next()
                    .unwrap_or("")
                    .parse()
                    .map_err(|_| NexusError::new(codes::E_VALIDATION, format!("Invalid cron field: {field}")))?;
                let b: i64 = bounds
                    .next()
                    .unwrap_or("")
                    .parse()
                    .map_err(|_| NexusError::new(codes::E_VALIDATION, format!("Invalid cron field: {field}")))?;
                from = a;
                to = b;
            } else {
                from = base
                    .parse()
                    .map_err(|_| NexusError::new(codes::E_VALIDATION, format!("Invalid cron field: {field}")))?;
                to = if step_raw.is_none() { from } else { max };
            }
        }
        if from < min || to > max || from > to {
            return Err(NexusError::new(
                codes::E_VALIDATION,
                format!("Invalid cron field: {field}"),
            ));
        }
        let mut value = from;
        while value <= to {
            values.insert(value);
            value += step;
        }
    }
    Ok(values)
}

/// Next run time (epoch ms) for a 5-field cron schedule, starting after `from`.
pub fn next_run_at(schedule: &str, from_ms: i64) -> CoreResult<i64> {
    let fields: Vec<&str> = schedule.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(NexusError::new(codes::E_VALIDATION, "Cron schedule needs 5 fields"));
    }
    let minutes = field_values(fields[0], RANGES[0].0, RANGES[0].1)?;
    let hours = field_values(fields[1], RANGES[1].0, RANGES[1].1)?;
    let days = field_values(fields[2], RANGES[2].0, RANGES[2].1)?;
    let months = field_values(fields[3], RANGES[3].0, RANGES[3].1)?;
    let weekdays = field_values(fields[4], RANGES[4].0, RANGES[4].1)?;

    let dom_restricted = fields[2] != "*";
    let dow_restricted = fields[4] != "*";

    // Start at the next whole minute after `from`.
    let start = Local
        .timestamp_millis_opt(from_ms)
        .single()
        .ok_or_else(|| NexusError::new(codes::E_VALIDATION, "Invalid time"))?;
    let mut cursor = (start + Duration::minutes(1))
        .with_second(0)
        .and_then(|t| t.with_nanosecond(0))
        .unwrap_or(start);

    let limit = 5 * 366 * 24 * 60;
    for _ in 0..limit {
        let minute = cursor.minute() as i64;
        let hour = cursor.hour() as i64;
        let day = cursor.day() as i64;
        let month = cursor.month() as i64;
        let weekday = cursor.weekday().num_days_from_sunday() as i64;
        let day_match = if dom_restricted && dow_restricted {
            days.contains(&day) || weekdays.contains(&weekday)
        } else {
            (!dom_restricted || days.contains(&day)) && (!dow_restricted || weekdays.contains(&weekday))
        };
        if minutes.contains(&minute)
            && hours.contains(&hour)
            && day_match
            && months.contains(&month)
        {
            return Ok(cursor.timestamp_millis());
        }
        cursor += Duration::minutes(1);
    }
    Err(NexusError::new(
        codes::E_VALIDATION,
        "Cron schedule has no upcoming slot",
    ))
}
/* ---------------------------------------------------------- delivery + manager */

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::events::EventBus;
use crate::http::{http_request, HttpRequest};
use crate::store::Store;
use crate::util::{now_ms, url_encode};

fn http_url(raw: &str) -> CoreResult<String> {
    let lower = raw.to_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Ok(raw.to_string())
    } else {
        Err(NexusError::new(
            codes::E_VALIDATION,
            "Delivery target must be an http(s) URL",
        ))
    }
}

/// Deliver a message to a webhook, Discord webhook or Telegram bot.
pub fn deliver(channel: &str, target: &str, message: &str, token: &str) -> CoreResult<Value> {
    if channel == "none" {
        return Ok(serde_json::json!({ "delivered": false, "channel": channel }));
    }
    let text: String = message.chars().take(8000).collect();
    let (url, body) = if channel == "webhook" || channel == "discord" {
        let payload = if channel == "discord" {
            serde_json::json!({ "content": text })
        } else {
            serde_json::json!({ "text": text })
        };
        (http_url(target)?, payload.to_string())
    } else if channel == "telegram" {
        if token.is_empty() {
            return Err(NexusError::new(
                codes::E_CONFIG,
                "Telegram bot token is not configured",
            ));
        }
        let url = format!(
            "https://api.telegram.org/bot{}/sendMessage",
            url_encode(token)
        );
        let payload = serde_json::json!({ "chat_id": target, "text": text });
        (url, payload.to_string())
    } else {
        return Err(NexusError::new(
            codes::E_VALIDATION,
            format!("Unknown delivery channel: {channel}"),
        ));
    };
    let response = http_request(&HttpRequest {
        url,
        method: "POST".to_string(),
        headers: vec![("content-type".to_string(), "application/json".to_string())],
        body: Some(body),
        timeout_seconds: 10,
        ..Default::default()
    });
    let status = crate::util::json_int(&response, "status", 0);
    let error = crate::util::json_str(&response, "error", "");
    Ok(serde_json::json!({
        "delivered": error.is_empty() && (200..300).contains(&status),
        "channel": channel,
        "status": status,
    }))
}

pub type AutomationDispatcher = Arc<dyn Fn(&Value) -> CoreResult<String> + Send + Sync>;

/// Periodic automation runner (port of `CronManager`).
pub struct CronManager {
    store: Arc<Mutex<Store>>,
    events: EventBus,
    dispatcher: AutomationDispatcher,
    token: Arc<dyn Fn() -> String + Send + Sync>,
    running: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl CronManager {
    pub fn new(
        store: Store,
        events: EventBus,
        dispatcher: AutomationDispatcher,
        token: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        Self {
            store: Arc::new(Mutex::new(store)),
            events,
            dispatcher,
            token,
            running: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn start(&self) {
        if self.stop.load(Ordering::SeqCst) {
            return;
        }
        let store = self.store.clone();
        let events = self.events.clone();
        let dispatcher = self.dispatcher.clone();
        let token = self.token.clone();
        let running = self.running.clone();
        let stop = self.stop.clone();
        std::thread::spawn(move || loop {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            tick(&store, &events, &dispatcher, &token, &running);
            for _ in 0..300 {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        });
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn run_now(&self, id: &str) -> CoreResult<Value> {
        let job = self
            .store
            .lock()
            .unwrap()
            .automation_get(id)?;
        if job.is_null() {
            return Err(NexusError::new(
                codes::E_NOT_FOUND,
                format!("Automation {id} not found"),
            ));
        }
        self.execute(&job)
    }

    pub fn test_channel(&self, channel: &str, target: &str) -> CoreResult<Value> {
        deliver(
            channel,
            target,
            "NEXUS Desktop: kiểm tra kênh gửi kết quả.",
            &(self.token)(),
        )
    }

    fn execute(&self, job: &Value) -> CoreResult<Value> {
        let id = crate::util::json_str(job, "id", "");
        let now = now_ms() as i64;
        let schedule = crate::util::json_str(job, "schedule", "");
        let next = next_run_at(&schedule, now)?;
        self.store
            .lock()
            .unwrap()
            .automation_set_run(&id, now, next)?;
        let result = (self.dispatcher)(job);
        match result {
            Ok(summary) => {
                let name = crate::util::json_str(job, "name", "Automation");
                let channel = crate::util::json_str(job, "channel", "none");
                let target = crate::util::json_str(job, "target", "");
                let delivery = deliver(&channel, &target, &format!("{name}\n{summary}"), &(self.token)())
                    .unwrap_or(Value::Null);
                self.events.emit(
                    "automation.ran",
                    serde_json::json!({ "id": id, "nextRunAt": next, "delivery": delivery }),
                );
                Ok(serde_json::json!({ "id": id, "ok": true, "nextRunAt": next, "delivery": delivery }))
            }
            Err(error) => {
                self.events.emit(
                    "automation.failed",
                    serde_json::json!({ "id": id, "error": error.message }),
                );
                Ok(serde_json::json!({ "id": id, "ok": false, "nextRunAt": next, "error": error.message }))
            }
        }
    }
}

fn tick(
    store: &Arc<Mutex<Store>>,
    events: &EventBus,
    dispatcher: &AutomationDispatcher,
    token: &Arc<dyn Fn() -> String + Send + Sync>,
    running: &Arc<AtomicBool>,
) {
    if running.swap(true, Ordering::SeqCst) {
        return;
    }
    let due = store.lock().unwrap().automation_due(now_ms() as i64).unwrap_or_default();
    let manager = CronManager {
        store: store.clone(),
        events: events.clone(),
        dispatcher: dispatcher.clone(),
        token: token.clone(),
        running: running.clone(),
        stop: Arc::new(AtomicBool::new(true)),
    };
    for job in due {
        let _ = manager.execute(&job);
    }
    running.store(false, Ordering::SeqCst);
}
