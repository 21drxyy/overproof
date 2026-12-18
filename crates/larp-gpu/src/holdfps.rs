//! Hold my fps (`hold_fps`): keeps the frame rate near a target by
//! thinning crowds and traffic, and at the deepest levels the draw
//! distance, while the game runs under it, and giving them back once there
//! is room.
//!
//! The performance advisor's worker ([`crate::overlay::advisor`]) hands
//! [`observe`] the title's real frame rate every half second. Only steady
//! gameplay counts: the world drawn for a few seconds in a row, no
//! pipelines being made, no start-up queue and no F10 menu. Anything else
//! holds the level where it is.
//!
//! The level is a rung of [`LADDER`]: shares of the player's own crowd
//! density, traffic density and draw distance. 0 is their choice. Crowds
//! and traffic go first: fewer people and cars cut the title's CPU work
//! with no pop-in, where a shorter draw distance brings detail changes
//! nearer the camera, so it is only touched on the last rungs.
//! `larp_hle` reads the shares where it hands those settings to the title,
//! and [`take_change`] tells it to hand them over again. Nothing is saved:
//! the file keeps the player's values.
//!
//! Lowering: the frame rate under [`LOW_SHARE`] of the target for
//! [`LOWER_TICKS`] samples in a row (2 s). Raising: over [`HIGH_SHARE`] for
//! [`RAISE_TICKS`] (8 s), or, when a frame cap hides the room left, at the
//! target for [`PROBE_TICKS`] (20 s), doubled for each raise that had to
//! be undone soon after ([`BOUNCE_TICKS`]), up to [`MOST_BOUNCES`]. After
//! any change the next [`SETTLE_TICKS`] samples are left out while the
//! title streams the new distance in.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::Duration;

/// Per level: the shares of the player's crowd density, traffic density
/// and draw distance in use.
const LADDER: [(f32, f32, f64); 6] = [
    (1.0, 1.0, 1.0),
    (0.85, 1.0, 1.0),
    (0.85, 0.85, 1.0),
    (0.7, 0.7, 1.0),
    (0.6, 0.6, 0.9),
    (0.5, 0.5, 0.8),
];
/// The deepest level.
pub const MOST_LEVEL: u32 = LADDER.len() as u32 - 1;
/// Under this share of the target the frame rate is short.
const LOW_SHARE: f32 = 0.95;
/// At least this share of the target is "at the target" (a cap holds it there).
const AT_SHARE: f32 = 0.98;
/// Over this share of the target there is clear room.
const HIGH_SHARE: f32 = 1.15;
/// Samples (half seconds) short in a row before a lowering.
const LOWER_TICKS: u32 = 4;
/// Samples with clear room in a row before a raise.
const RAISE_TICKS: u32 = 16;
/// Samples at the target in a row before a raise is tried under a cap.
const PROBE_TICKS: u32 = 40;
/// A lowering this soon after a raise undoes it: the next probe waits longer.
const BOUNCE_TICKS: u32 = 20;
const MOST_BOUNCES: u32 = 3;
/// Samples left out after a change.
const SETTLE_TICKS: u32 = 6;
/// The world drawn this long in a row before its frame rate counts.
const STEADY_AFTER: Duration = Duration::from_secs(5);

/// The controller's state, one step per sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Hold {
    level: u32,
    short: u32,
    room: u32,
    at: u32,
    settle: u32,
    bounces: u32,
    /// Samples since the last raise (saturating); `u32::MAX` before any.
    since_raise: u32,
    /// The last raise has not been undone yet.
    raised: bool,
}

impl Hold {
    const NEW: Hold =
        Hold { level: 0, short: 0, room: 0, at: 0, settle: 0, bounces: 0, since_raise: u32::MAX, raised: false };

    /// One sample: the title's frame rate in steady gameplay, else `None`.
    /// The new level if it changed.
    pub(crate) fn step(&mut self, target: f32, fps: Option<f32>) -> Option<u32> {
        self.since_raise = self.since_raise.saturating_add(1);
        if self.raised && self.since_raise > BOUNCE_TICKS {
            // The last raise held: trust the next probe a little more.
            self.raised = false;
            self.bounces = self.bounces.saturating_sub(1);
        }
        let Some(fps) = fps.filter(|f| f.is_finite() && *f > 0.0) else {
            (self.short, self.room, self.at) = (0, 0, 0);
            return None;
        };
        if self.settle > 0 {
            self.settle -= 1;
            return None;
        }
        self.short = if fps < target * LOW_SHARE { self.short + 1 } else { 0 };
        self.room = if fps >= target * HIGH_SHARE { self.room + 1 } else { 0 };
        self.at = if fps >= target * AT_SHARE { self.at + 1 } else { 0 };
        if self.short >= LOWER_TICKS && self.level < MOST_LEVEL {
            if std::mem::take(&mut self.raised) {
                self.bounces = (self.bounces + 1).min(MOST_BOUNCES);
            }
            return Some(self.change(self.level + 1));
        }
        if self.level > 0 && (self.room >= RAISE_TICKS || self.at >= PROBE_TICKS << self.bounces) {
            (self.since_raise, self.raised) = (0, true);
            return Some(self.change(self.level - 1));
        }
        None
    }

    fn change(&mut self, level: u32) -> u32 {
        (self.level, self.short, self.room, self.at, self.settle) = (level, 0, 0, 0, SETTLE_TICKS);
        level
    }
}

/// The target frame rate, 0 for off.
static TARGET: AtomicU32 = AtomicU32::new(0);
/// [`Hold::level`] as the settings read it.
static LEVEL: AtomicU32 = AtomicU32::new(0);
/// The level changed and the settings have not written it yet.
static CHANGED: AtomicBool = AtomicBool::new(false);
static HOLD: Mutex<Hold> = Mutex::new(Hold::NEW);

/// Sets the target (`hold_fps`); `None` or 0 turns it off and gives the
/// player's draw distance back.
pub fn set_target(fps: Option<u32>) {
    let fps = fps.unwrap_or(0);
    if TARGET.swap(fps, Relaxed) == fps {
        return;
    }
    *HOLD.lock().unwrap_or_else(|e| e.into_inner()) = Hold::NEW;
    publish(0);
    if fps > 0 {
        tracing::info!(fps, "hold my fps: holding {fps} frames a second with the draw distance");
    }
}

/// The target, if on.
pub fn target() -> Option<u32> {
    Some(TARGET.load(Relaxed)).filter(|&t| t > 0)
}

/// The rung of [`LADDER`] in use, 0 when not holding.
pub fn level() -> u32 {
    LEVEL.load(Relaxed)
}

fn rung(level: u32) -> (f32, f32, f64) {
    LADDER[level.min(MOST_LEVEL) as usize]
}

/// The share of the player's crowd density in use: 1.0 when not holding.
pub fn crowd_share() -> f32 {
    rung(level()).0
}

/// The share of the player's traffic density in use.
pub fn traffic_share() -> f32 {
    rung(level()).1
}

/// The share of the player's draw distance in use.
pub fn draw_share() -> f64 {
    rung(level()).2
}

/// Whether the level changed since the settings last wrote it.
pub fn change_pending() -> bool {
    CHANGED.load(Relaxed)
}

/// Clears the change once the settings take it to write.
pub fn take_change() -> bool {
    CHANGED.swap(false, Relaxed)
}

fn publish(level: u32) {
    if LEVEL.swap(level, Relaxed) != level {
        CHANGED.store(true, Relaxed);
    }
}

/// A half second's frame rate from the advisor's worker, `None` when
/// nothing was presented.
pub(crate) fn observe(fps: Option<f32>) {
    let Some(target) = target() else { return };
    let steady = fps.filter(|_| {
        crate::draw::world_drawn_for().is_some_and(|d| d >= STEADY_AFTER)
            && !crate::pipeline::startup_active()
            && crate::pipeline::host_counts()[3] == 0
            && !crate::overlay::menu_shown()
    });
    let mut hold = HOLD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(level) = hold.step(target as f32, steady) {
        drop(hold);
        publish(level);
        tracing::info!(
            target,
            fps = steady.unwrap_or(0.0),
            level,
            shares = %shares_text(level),
            "hold my fps: level changed"
        );
    }
}

fn shares_text(level: u32) -> String {
    let (crowd, traffic, draw) = rung(level);
    format!("crowds {:.0}%, traffic {:.0}%, draw distance {:.0}%", crowd * 100.0, traffic * 100.0, draw * 100.0)
}

/// A line for the F10 menu.
pub fn status() -> String {
    match target() {
        None => String::new(),
        Some(t) if level() == 0 => format!("Holding {t} FPS. Everything is at your settings."),
        Some(t) => format!("Holding {t} FPS: {} of your settings.", shares_text(level())),
    }
}

/// The F9 panel's value: the target and how far below the player's settings it holds.
pub fn panel_text() -> Option<String> {
    let t = target()?;
    Some(match level() {
        0 => format!("{t} fps, full"),
        l => format!("{t} fps, step {l}/{MOST_LEVEL}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(h: &mut Hold, fps: f32, ticks: u32) -> Vec<u32> {
        (0..ticks).filter_map(|_| h.step(30.0, Some(fps))).collect()
    }

    #[test]
    fn short_for_two_seconds_lowers_one_level_then_settles() {
        let mut h = Hold::NEW;
        assert!(run(&mut h, 25.0, LOWER_TICKS - 1).is_empty());
        assert_eq!(run(&mut h, 25.0, 1), [1]);
        // Left out while the new distance streams in, then counted again.
        assert!(run(&mut h, 25.0, SETTLE_TICKS + LOWER_TICKS - 1).is_empty());
        assert_eq!(run(&mut h, 25.0, 1), [2]);
        // Never below the most.
        assert_eq!(run(&mut h, 10.0, 200), [3, 4, 5]);
        assert_eq!(rung(MOST_LEVEL), (0.5, 0.5, 0.8));
    }

    #[test]
    fn crowds_and_traffic_go_before_the_draw_distance() {
        for level in 1..=MOST_LEVEL {
            let (crowd, traffic, draw) = rung(level);
            let (c0, t0, d0) = rung(level - 1);
            assert!(crowd <= c0 && traffic <= t0 && draw <= d0, "each rung gives up at least as much");
            if draw < 1.0 {
                assert!(crowd <= 0.6 && traffic <= 0.6, "the draw distance only after crowds and traffic");
            }
        }
        assert_eq!(rung(99), rung(MOST_LEVEL));
    }

    #[test]
    fn near_the_target_holds_and_clear_room_raises() {
        let mut h = Hold::NEW;
        assert!(run(&mut h, 29.0, 1000).is_empty(), "within 5% is held, not lowered");
        assert_eq!(run(&mut h, 20.0, LOWER_TICKS), [1]);
        assert!(run(&mut h, 36.0, SETTLE_TICKS + RAISE_TICKS - 1).is_empty());
        assert_eq!(run(&mut h, 36.0, 1), [0]);
        // At the player's own distance there is nothing to raise.
        assert!(run(&mut h, 60.0, 1000).is_empty());
    }

    #[test]
    fn under_a_cap_a_raise_is_probed_and_backs_off_when_undone() {
        let mut h = Hold::NEW;
        assert_eq!(run(&mut h, 20.0, LOWER_TICKS), [1]);
        // Capped at the target: no clear room, so a probe after 20 s.
        assert!(run(&mut h, 30.0, SETTLE_TICKS + PROBE_TICKS - 1).is_empty());
        assert_eq!(run(&mut h, 30.0, 1), [0]);
        // Too much: lowered again soon after, so the next probe waits twice as long.
        assert_eq!(run(&mut h, 20.0, SETTLE_TICKS + LOWER_TICKS), [1]);
        assert_eq!(h.bounces, 1);
        assert!(run(&mut h, 30.0, SETTLE_TICKS + PROBE_TICKS * 2 - 1).is_empty());
        assert_eq!(run(&mut h, 30.0, 1), [0]);
        // This raise holds past the bounce window: the backoff eases again.
        assert!(run(&mut h, 30.0, BOUNCE_TICKS + 1).is_empty());
        assert_eq!(h.bounces, 0);
    }

    #[test]
    fn loading_and_compiling_hold_the_level() {
        let mut h = Hold::NEW;
        for _ in 0..LOWER_TICKS - 1 {
            assert_eq!(h.step(30.0, Some(20.0)), None);
        }
        // A loading screen in between resets the run.
        assert_eq!(h.step(30.0, None), None);
        assert!(run(&mut h, 20.0, LOWER_TICKS - 1).is_empty());
        assert_eq!(run(&mut h, 20.0, 1), [1]);
        assert!((0..1000).all(|_| h.step(30.0, None).is_none()));
    }
}
