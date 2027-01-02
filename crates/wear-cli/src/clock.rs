//! `--time`: how long the steps of a command took.

use crate::ui;
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Clock {
    last: Instant,
    steps: Vec<(&'static str, Duration)>,
}

/// `None` unless `--time` was given.
static CLOCK: Mutex<Option<Clock>> = Mutex::new(None);

/// `begin` is when the command began.
pub fn start(begin: Instant) {
    *CLOCK.lock().unwrap() = Some(Clock { last: begin, steps: vec![] });
}

/// A step has come to its end.
pub fn step(name: &'static str) {
    if let Some(clock) = &mut *CLOCK.lock().unwrap() {
        let now = Instant::now();
        clock.steps.push((name, now - clock.last));
        clock.last = now;
    }
}

/// Shows the steps on stderr.
pub fn show() {
    let Some(clock) = CLOCK.lock().unwrap().take() else { return };
    let total: Duration = clock.steps.iter().map(|s| s.1).sum();
    for (name, time) in clock.steps.iter().copied().chain([("total", total)]) {
        ui::err(&format!("{name:<9} {:>9.3} ms\n", time.as_secs_f64() * 1000.0));
    }
}
