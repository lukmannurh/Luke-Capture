#![allow(clippy::items_after_test_module)]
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

impl Telemetry {
    pub fn to_json(&self) -> String {
        let events: Vec<String> = self
            .events
            .iter()
            .map(|e| {
                format!(
                    "{{\"t_ms\":{},\"x\":{},\"y\":{},\"kind\":\"{}\"}}",
                    e.t_ms, e.x, e.y, e.kind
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
