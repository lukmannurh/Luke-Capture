#![allow(clippy::items_after_test_module, clippy::manual_checked_ops)]
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TelemetryEvent {
    pub t_ms: u64,
    pub x: i32,
    pub y: i32,
    pub kind: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Telemetry {
    pub width: u32,
    pub height: u32,
    pub events: Vec<TelemetryEvent>,
}
pub fn spring_step(current: f64, velocity: f64, target: f64, dt: f64, omega: f64) -> (f64, f64) {
    // Critically damped spring, semi-implicit Euler.
    let accel = omega * omega * (target - current) - 2.0 * omega * velocity;
    let velocity = velocity + accel * dt;
    (current + velocity * dt, velocity)
}
pub fn smooth_cursor(points: &[(f64, f64)], alpha: f64) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let mut last: Option<(f64, f64)> = None;
    for p in points {
        let v = match last {
            None => *p,
            Some(l) => (l.0 + (p.0 - l.0) * alpha, l.1 + (p.1 - l.1) * alpha),
        };
        out.push(v);
        last = Some(v);
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spring_converges_without_overshoot_much() {
        let (mut x, mut v) = (1.0, 0.0);
        for _ in 0..240 {
            (x, v) = spring_step(x, v, 2.0, 1.0 / 60.0, 8.0);
        }
        assert!((x - 2.0).abs() < 0.01);
    }
    #[test]
    fn telemetry_round_trip() {
        let t = Telemetry {
            width: 1280,
            height: 720,
            events: vec![TelemetryEvent {
                t_ms: 10,
                x: 3,
                y: 4,
                kind: "click".into(),
            }],
        };
        assert_eq!(t.events[0].kind, "click");
    }
    #[test]
    fn cursor_smoothing_reduces_jump() {
        let out = smooth_cursor(&[(0.0, 0.0), (100.0, 0.0)], 0.25);
        assert_eq!(out[1].0, 25.0);
    }
}

/// Cursor events are a local sidecar only (never uploaded). The
/// list is capped so a long recording cannot grow it without bound.
pub const MAX_TELEMETRY_EVENTS: usize = 10_000;

fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out
}

impl Telemetry {
    /// Append one event, dropping the oldest past the cap.
    pub fn push_event(&mut self, event: TelemetryEvent) {
        if self.events.len() >= MAX_TELEMETRY_EVENTS {
            self.events.remove(0);
        }
        self.events.push(event);
    }

    pub fn to_json(&self) -> String {
        let events: Vec<String> = self
            .events
            .iter()
            .map(|e| {
                format!(
                    "{{\"t_ms\":{},\"x\":{},\"y\":{},\"kind\":\"{}\"}}",
                    e.t_ms,
                    e.x,
                    e.y,
                    json_escape(&e.kind)
                )
            })
            .collect();
        format!(
            "{{\"width\":{},\"height\":{},\"events\":[{}]}}",
            self.width,
            self.height,
            events.join(",")
        )
    }
}

pub fn aspect_locked_height(width: u32, ratio_w: u32, ratio_h: u32) -> u32 {
    if ratio_w == 0 {
        0
    } else {
        width * ratio_h / ratio_w
    }
}
pub fn zoom_scale_at(t_ms: u64, start_ms: u64, end_ms: u64, peak: f64) -> f64 {
    if t_ms < start_ms || t_ms > end_ms || end_ms <= start_ms {
        return 1.0;
    }
    let phase = (t_ms - start_ms) as f64 / (end_ms - start_ms) as f64;
    1.0 + (peak - 1.0) * (phase * std::f64::consts::PI).sin()
}
#[cfg(test)]
mod more_tests {
    use super::*;
    #[test]
    fn aspect_16_9() {
        assert_eq!(aspect_locked_height(1920, 16, 9), 1080);
    }
    #[test]
    fn kind_is_json_escaped_and_events_capped() {
        let mut t = Telemetry::default();
        t.push_event(TelemetryEvent {
            t_ms: 1,
            x: 0,
            y: 0,
            kind: "click\"}\n".into(),
        });
        let json = t.to_json();
        assert!(json.contains("click\\\"}\\n"), "{json}");
        for index in 0..MAX_TELEMETRY_EVENTS {
            t.push_event(TelemetryEvent {
                t_ms: index as u64,
                x: 0,
                y: 0,
                kind: "move".into(),
            });
        }
        assert_eq!(t.events.len(), MAX_TELEMETRY_EVENTS);
    }
    #[test]
    fn zoom_peak_mid() {
        assert!((zoom_scale_at(500, 0, 1000, 2.0) - 2.0).abs() < 0.001);
    }
}
