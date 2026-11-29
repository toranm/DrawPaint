//! Multi-finger gestures: two fingers move, zoom and rotate the view, and a
//! quick tap with two or three fingers undoes or redoes.

use std::time::{Duration, Instant};

use glam::Vec2;

/// A tap is over this quickly...
const TAP_TIME: Duration = Duration::from_millis(300);
/// ...and its fingers move no further than this, in pixels.
const TAP_TRAVEL: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPhase {
    Down,
    Move,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gesture {
    /// The two fingers moved: the point between them went from `from` to
    /// `to`, they spread apart by `zoom` and turned by `rotation` radians.
    View { from: Vec2, to: Vec2, zoom: f32, rotation: f32 },
    /// All fingers of a short, still touch lifted.
    Tap { fingers: usize },
}

/// What a touch event means for the single finger that may be painting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finger {
    /// This event belongs to the one finger on the screen.
    Alone,
    /// More fingers arrived: whatever the first one was doing is called off.
    Interrupted,
    /// Part of a multi-finger gesture, or left over from one.
    Gesturing,
}

struct GestureState {
    started: Instant,
    travel: f32,
    most_fingers: usize,
}

/// Follows the fingers on the screen.
#[derive(Default)]
pub struct TouchTracker {
    /// Fingers down, in the order they landed.
    touches: Vec<(u64, Vec2)>,
    gesture: Option<GestureState>,
}

impl TouchTracker {
    /// Forgets every finger, for when touch input is being ignored.
    pub fn reset(&mut self) {
        self.touches.clear();
        self.gesture = None;
    }

    /// Feeds one touch event. Returns what it means for a lone finger and
    /// the gesture it produced, if any.
    pub fn event(
        &mut self,
        id: u64,
        phase: TouchPhase,
        pos: Vec2,
        now: Instant,
    ) -> (Finger, Option<Gesture>) {
        match phase {
            TouchPhase::Down => {
                self.touches.retain(|(other, _)| *other != id);
                self.touches.push((id, pos));
                match (self.touches.len(), &mut self.gesture) {
                    (1, None) => (Finger::Alone, None),
                    (count, Some(gesture)) => {
                        gesture.most_fingers = gesture.most_fingers.max(count);
                        (Finger::Gesturing, None)
                    }
                    (count, None) => {
                        self.gesture = Some(GestureState { started: now, travel: 0.0, most_fingers: count });
                        (Finger::Interrupted, None)
                    }
                }
            }
            TouchPhase::Move => {
                let Some(index) = self.touches.iter().position(|(other, _)| *other == id) else {
                    return (Finger::Gesturing, None);
                };
                let Some(gesture) = &mut self.gesture else {
                    self.touches[index].1 = pos;
                    return (Finger::Alone, None);
                };
                let before = self.touches.clone();
                self.touches[index].1 = pos;
                gesture.travel += before[index].1.distance(pos);
                // The first two fingers steer the view; others just ride along.
                let view = (index < 2 && self.touches.len() >= 2)
                    .then(|| view_change([before[0].1, before[1].1], [self.touches[0].1, self.touches[1].1]));
                (Finger::Gesturing, view)
            }
            TouchPhase::Up => {
                self.touches.retain(|(other, _)| *other != id);
                let Some(gesture) = &self.gesture else { return (Finger::Alone, None) };
                if !self.touches.is_empty() {
                    return (Finger::Gesturing, None);
                }
                let tap = now.duration_since(gesture.started) <= TAP_TIME && gesture.travel <= TAP_TRAVEL;
                let fingers = gesture.most_fingers;
                self.gesture = None;
                (Finger::Gesturing, tap.then_some(Gesture::Tap { fingers }))
            }
        }
    }
}

/// How the view should follow two fingers that moved from `before` to `after`.
fn view_change(before: [Vec2; 2], after: [Vec2; 2]) -> Gesture {
    let (span_before, span_after) = (before[1] - before[0], after[1] - after[0]);
    // Fingers that are (almost) touching give no usable distance or angle.
    let steady = span_before.length() > 1.0 && span_after.length() > 1.0;
    Gesture::View {
        from: (before[0] + before[1]) * 0.5,
        to: (after[0] + after[1]) * 0.5,
        zoom: if steady { span_after.length() / span_before.length() } else { 1.0 },
        rotation: if steady { span_before.angle_to(span_after) } else { 0.0 },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::vec2;

    fn later(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn one_finger_is_left_alone() {
        let mut tracker = TouchTracker::default();
        let t = Instant::now();
        assert_eq!(tracker.event(1, TouchPhase::Down, vec2(10.0, 10.0), t), (Finger::Alone, None));
        assert_eq!(tracker.event(1, TouchPhase::Move, vec2(50.0, 10.0), t), (Finger::Alone, None));
        assert_eq!(tracker.event(1, TouchPhase::Up, vec2(50.0, 10.0), t), (Finger::Alone, None));
    }

    #[test]
    fn second_finger_interrupts_and_steers_the_view() {
        let mut tracker = TouchTracker::default();
        let t = Instant::now();
        tracker.event(1, TouchPhase::Down, vec2(100.0, 100.0), t);
        assert_eq!(tracker.event(2, TouchPhase::Down, vec2(200.0, 100.0), t), (Finger::Interrupted, None));

        // The second finger moves away: twice the distance, no turn.
        let (finger, gesture) = tracker.event(2, TouchPhase::Move, vec2(300.0, 100.0), t);
        assert_eq!(finger, Finger::Gesturing);
        let Some(Gesture::View { from, to, zoom, rotation }) = gesture else { panic!("{gesture:?}") };
        assert_eq!((from, to), (vec2(150.0, 100.0), vec2(200.0, 100.0)));
        assert!((zoom - 2.0).abs() < 1e-5 && rotation.abs() < 1e-5);

        // Swinging it a quarter turn around the first finger rotates.
        let Some(Gesture::View { zoom, rotation, .. }) =
            tracker.event(2, TouchPhase::Move, vec2(100.0, 300.0), t).1
        else {
            panic!()
        };
        assert!((zoom - 1.0).abs() < 1e-5);
        assert!((rotation - std::f32::consts::FRAC_PI_2).abs() < 1e-5);

        // After one finger lifts, the other neither paints nor gestures.
        assert_eq!(tracker.event(2, TouchPhase::Up, vec2(100.0, 300.0), t), (Finger::Gesturing, None));
        assert_eq!(tracker.event(1, TouchPhase::Move, vec2(120.0, 100.0), t), (Finger::Gesturing, None));
        // A long, moving touch is not a tap.
        assert_eq!(tracker.event(1, TouchPhase::Up, vec2(120.0, 100.0), t), (Finger::Gesturing, None));
        // The next lone finger is free again.
        assert_eq!(tracker.event(3, TouchPhase::Down, vec2(5.0, 5.0), t), (Finger::Alone, None));
    }

    #[test]
    fn quick_still_touches_are_taps() {
        let mut tracker = TouchTracker::default();
        let t = Instant::now();
        tracker.event(1, TouchPhase::Down, vec2(100.0, 100.0), t);
        tracker.event(2, TouchPhase::Down, vec2(200.0, 100.0), later(t, 20));
        tracker.event(2, TouchPhase::Move, vec2(202.0, 101.0), later(t, 60));
        tracker.event(1, TouchPhase::Up, vec2(100.0, 100.0), later(t, 100));
        let (_, gesture) = tracker.event(2, TouchPhase::Up, vec2(202.0, 101.0), later(t, 120));
        assert_eq!(gesture, Some(Gesture::Tap { fingers: 2 }));

        // Three fingers, even if one lifts before the others.
        tracker.event(1, TouchPhase::Down, vec2(100.0, 100.0), t);
        tracker.event(2, TouchPhase::Down, vec2(200.0, 100.0), t);
        tracker.event(3, TouchPhase::Down, vec2(300.0, 100.0), t);
        tracker.event(1, TouchPhase::Up, vec2(100.0, 100.0), later(t, 80));
        tracker.event(3, TouchPhase::Up, vec2(300.0, 100.0), later(t, 90));
        let (_, gesture) = tracker.event(2, TouchPhase::Up, vec2(200.0, 100.0), later(t, 100));
        assert_eq!(gesture, Some(Gesture::Tap { fingers: 3 }));

        // Held too long: not a tap.
        tracker.event(1, TouchPhase::Down, vec2(100.0, 100.0), t);
        tracker.event(2, TouchPhase::Down, vec2(200.0, 100.0), t);
        tracker.event(1, TouchPhase::Up, vec2(100.0, 100.0), later(t, 900));
        assert_eq!(tracker.event(2, TouchPhase::Up, vec2(200.0, 100.0), later(t, 900)).1, None);
    }

    #[test]
    fn touching_fingers_do_not_blow_up_the_zoom() {
        let gesture = view_change([vec2(10.0, 10.0), vec2(10.2, 10.0)], [vec2(10.0, 10.0), vec2(90.0, 10.0)]);
        let Gesture::View { zoom, rotation, .. } = gesture else { panic!() };
        assert_eq!((zoom, rotation), (1.0, 0.0));
    }
}
