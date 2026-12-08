#![no_main]
#![forbid(unsafe_code)]

use std::time::Duration;

use arbitrary::Arbitrary;
use dockspace::{
    CubicBezier, Curve, LogicalRect, RectMotion, RectMotionSample, RectVelocity, Transition,
};
use libfuzzer_sys::fuzz_target;

#[derive(Arbitrary, Debug)]
struct Input {
    raw_controls: [f64; 4],
    bounded_controls: [u16; 4],
    progress: f64,
    start: [i16; 4],
    end: [i16; 4],
    timing_ms: u16,
    steps: Vec<Step>,
}

#[derive(Arbitrary, Debug)]
struct Step {
    rect: [f64; 4],
    bounded_rect: [i16; 4],
    timing: (u64, u32),
    timestamp: (u64, u32),
    sample_at: (u64, u32),
    kind: u8,
    use_raw: bool,
}

fn bounded_rect([x, y, w, h]: [i16; 4]) -> LogicalRect {
    LogicalRect::new(
        f64::from(x),
        f64::from(y),
        f64::from(w.unsigned_abs()),
        f64::from(h.unsigned_abs()),
    )
    .unwrap()
}

fn channels(rect: LogicalRect) -> [f64; 4] {
    [rect.x(), rect.y(), rect.width(), rect.height()]
}

fn timestamp((seconds, nanos): (u64, u32)) -> Duration {
    Duration::new(seconds, nanos % 1_000_000_000)
}

fn assert_sample(sample: RectMotionSample) {
    let r = sample.rect();
    assert!(channels(r).into_iter().all(f64::is_finite));
    assert!(r.max().x().is_finite() && r.max().y().is_finite());
    assert!(r.width() >= 0.0 && r.height() >= 0.0);
    let v = sample.velocity();
    assert!(
        [v.x, v.y, v.width, v.height]
            .into_iter()
            .all(f64::is_finite)
    );
    if !sample.is_active() {
        assert_eq!(v, RectVelocity::ZERO);
    }
}

fn assert_curve(curve: Curve, progress: f64) {
    assert_eq!(curve.sample(0.0), 0.0);
    assert_eq!(curve.sample(1.0), 1.0);
    assert_eq!(curve.sample(f64::NAN), 0.0);
    assert!((0.0..=1.0).contains(&curve.sample(progress)));
    let mut prev = 0.0;
    for i in 0..=64 {
        let next = curve.sample(f64::from(i) / 64.0);
        assert!((0.0..=1.0).contains(&next));
        assert!(next + 1e-12 >= prev, "non-monotone Bezier");
        prev = next;
    }
}

fuzz_target!(|input: Input| {
    let [x1, y1, x2, y2] = input.raw_controls;
    let raw = CubicBezier::new(x1, y1, x2, y2).ok().map(Curve::Bezier);
    let [x1, y1, x2, y2] = input
        .bounded_controls
        .map(|value| f64::from(value) / f64::from(u16::MAX));
    let custom = CubicBezier::new(x1, y1, x2, y2).map_or(Curve::EaseOut, Curve::Bezier);
    for curve in [
        Curve::Linear,
        Curve::EaseOut,
        Curve::EaseInOut,
        custom,
        raw.unwrap_or(custom),
    ] {
        assert_curve(curve, input.progress);
    }

    let from = bounded_rect(input.start);
    let target = bounded_rect(input.end);
    let timing = Duration::from_millis(u64::from(input.timing_ms % 500) + 1);
    for transition in [
        Transition::Tween {
            duration: timing,
            curve: custom,
        },
        Transition::CriticalSpring { response: timing },
    ] {
        let mut motion = RectMotion::new(from);
        motion.retarget(target, transition, Duration::ZERO);
        let start = channels(from);
        let end = channels(target);
        let mut previous = start;
        for i in 0..=64_u32 {
            let sample = motion.sample(timing * i / 8);
            assert_sample(sample);
            let current = channels(sample.rect());
            // Fresh trajectories start at rest (spring) or follow a bounded curve (tween).
            for j in 0..4 {
                if end[j] >= start[j] {
                    assert!(current[j] + 1e-6 >= previous[j] && current[j] <= end[j] + 1e-6);
                } else {
                    assert!(current[j] - 1e-6 <= previous[j] && current[j] >= end[j] - 1e-6);
                }
            }
            previous = current;
        }
        let deadline = motion.sample(timing * 32);
        assert!(!deadline.is_active());
        assert_eq!(deadline.rect(), target);
    }

    let mut motion = RectMotion::new(from);
    let mut last_target = from;
    for step in input.steps.into_iter().take(64) {
        let [x, y, w, h] = step.rect;
        let candidate = if step.use_raw {
            // Arbitrary bits exercise invalid NaNs / infinities and finite overflow-sized geometry.
            LogicalRect::new(x, y, w, h).unwrap_or_else(|_| bounded_rect(step.bounded_rect))
        } else {
            bounded_rect(step.bounded_rect)
        };
        let timing = timestamp(step.timing);
        let transition = match step.kind % 4 {
            0 => Transition::Instant,
            1 => Transition::Tween {
                duration: timing,
                curve: custom,
            },
            2 => Transition::CriticalSpring { response: timing },
            _ => Transition::Tween {
                duration: Duration::from_nanos(timing.subsec_nanos().into()),
                curve: raw.unwrap_or(custom),
            },
        };
        let now = timestamp(step.timestamp);
        motion.retarget(candidate, transition, now);
        last_target = candidate;
        assert_sample(motion.sample(now));
        let at = timestamp(step.sample_at);
        let sample = motion.sample(at);
        assert_sample(sample);
        assert_eq!(motion.sample(at), sample, "sampling depends on frame rate");
        assert_sample(motion.sample(now.saturating_add(timing)));
        assert_eq!(motion.sample(Duration::MAX).rect(), last_target);
    }
    let settled = motion.sample(Duration::MAX);
    assert_sample(settled);
    assert!(!settled.is_active());
    assert_eq!(settled.rect(), last_target);
});
