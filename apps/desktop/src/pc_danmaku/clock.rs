//! Smooth MPV timestamps independently of display refresh and IPC cadence.
use serde_json::Value;
use std::time::Instant;

#[derive(Clone)]
pub(super) struct Clock {
    position: f64,
    correction: f64,
    synced: bool,
    at: Instant,
    paused: bool,
    buffering: bool,
    seeking: bool,
    pub(super) idle: bool,
    speed: f64,
}
impl Default for Clock {
    fn default() -> Self {
        Self {
            position: 0.,
            correction: 0.,
            synced: false,
            at: Instant::now(),
            paused: true,
            buffering: false,
            seeking: false,
            idle: true,
            speed: 1.,
        }
    }
}
impl Clock {
    pub(super) fn moving(&self) -> bool {
        !self.paused && !self.buffering && !self.seeking && !self.idle
    }
    pub(super) fn time(&self) -> f64 {
        self.time_at(Instant::now())
    }
    fn time_at(&self, at: Instant) -> f64 {
        if !self.moving() {
            return self.position;
        }
        // IPC arrival jitter must not move glyphs backwards. Consume only the
        // pending error, even when MPV stops reporting timestamps for a while.
        let elapsed = at.saturating_duration_since(self.at).as_secs_f64();
        let advance = elapsed * self.speed;
        let limit = advance * 0.02;
        self.position + advance + self.correction.clamp(-limit, limit)
    }
    pub(super) fn update(&mut self, name: &str, data: &Value) {
        self.update_at(name, data, Instant::now());
    }
    fn update_at(&mut self, name: &str, data: &Value, at: Instant) {
        let predicted = self.time_at(at);
        let elapsed = at.saturating_duration_since(self.at).as_secs_f64();
        let consumed = if self.moving() {
            self.correction
                .clamp(-elapsed * self.speed * 0.02, elapsed * self.speed * 0.02)
        } else {
            0.
        };
        self.correction -= consumed;
        self.at = at;
        self.position = predicted;
        match name {
            "time-pos" => {
                if let Some(p) = data.as_f64().filter(|v| v.is_finite()) {
                    let error = p - predicted;
                    if self.synced && self.moving() && error.abs() < 0.25 * self.speed {
                        self.correction = error;
                    } else {
                        self.position = p;
                        self.correction = 0.;
                    }
                    self.synced = !self.seeking && !self.idle;
                } else {
                    self.synced = false;
                }
            }
            "pause" => self.paused = data.as_bool().unwrap_or(true),
            "paused-for-cache" => self.buffering = data.as_bool().unwrap_or(false),
            "seeking" => {
                self.correction = 0.;
                self.seeking = data.as_bool().unwrap_or(false);
                self.synced = false;
            }
            "idle-active" => {
                self.correction = 0.;
                self.idle = data.as_bool().unwrap_or(true);
                self.synced = false;
            }
            "speed" => {
                self.speed = data
                    .as_f64()
                    .filter(|s| s.is_finite() && *s > 0.)
                    .unwrap_or(1.)
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;
    #[test]
    fn clock_smooths_bursty_mpv_reports_without_losing_seek_sync() {
        let mut clock = Clock::default();
        let start = clock.at;
        clock.update_at("idle-active", &json!(false), start);
        clock.update_at("pause", &json!(false), start);
        clock.update_at("time-pos", &json!(30.), start);
        for hz in [60, 120, 144, 240] {
            let mut c = clock.clone();
            let mut last = c.time_at(start);
            for i in 1..=hz * 4 {
                let t = f64::from(i) / f64::from(hz);
                let at = start + Duration::from_secs_f64(t);
                if i % 5 != 0 {
                    let lag = if i % 3 == 0 { 0.022 } else { 0.003 };
                    c.update_at("time-pos", &json!(30. + t - lag), at);
                }
                let now = c.time_at(at);
                let step = (now - last) * f64::from(hz);
                assert!((0.974..=1.026).contains(&step), "{hz} Hz step {step}");
                assert!((now - 30. - t).abs() < 0.025);
                last = now;
            }
        }
        clock.update_at("seeking", &json!(true), start);
        clock.update_at("seeking", &json!(false), start);
        clock.update_at("time-pos", &json!(29.9), start);
        assert_eq!(clock.time_at(start), 29.9);
        clock.update_at("time-pos", &json!(12.), start);
        assert_eq!(clock.time_at(start), 12.);
    }
    #[test]
    fn clock_converges_despite_frequent_ipc_samples_and_state_notifications() {
        for hz in [24, 60, 120, 240] {
            let mut c = Clock::default();
            let start = c.at;
            c.update_at("idle-active", &json!(false), start);
            c.update_at("pause", &json!(false), start);
            c.update_at("time-pos", &json!(10.), start);
            for i in 1..=hz * 8 {
                let t = i as f64 / hz as f64;
                let at = start + Duration::from_secs_f64(t);
                c.update_at("time-pos", &json!(10. + t - 0.08), at);
                c.update_at("speed", &json!(1.), at);
            }
            let error = c.time_at(start + Duration::from_secs(8)) - 17.92;
            assert!(error.abs() < 0.002, "{hz} Hz drift: {error}");
        }
    }
    #[test]
    fn clock_pause_buffer_seek_and_speed() {
        let mut c = Clock::default();
        c.update("idle-active", &json!(false));
        c.update("pause", &json!(false));
        c.update("time-pos", &json!(100.));
        c.at -= Duration::from_secs(2);
        assert!((c.time() - 102.).abs() < 0.05);
        c.update("pause", &json!(true));
        let p = c.time();
        c.at -= Duration::from_secs(10);
        assert_eq!(c.time(), p);
        c.update("time-pos", &json!(4.));
        assert_eq!(c.time(), 4.);
        c.update("pause", &json!(false));
        c.update("speed", &json!(2.));
        c.at -= Duration::from_secs(1);
        assert!((c.time() - 6.).abs() < 0.05);
        c.update("paused-for-cache", &json!(true));
        let p = c.time();
        c.at -= Duration::from_secs(5);
        assert_eq!(c.time(), p);
    }
}
