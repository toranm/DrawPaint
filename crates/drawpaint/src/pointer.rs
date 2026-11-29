//! Merges the native pen backend and winit's pointer events into one stream
//! of [`PointerSample`]s.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use dp_input::{DeviceKind, NativePen, Phase, PointerSample};
use glam::Vec2;

use crate::gestures::{self, Finger, Gesture, TouchTracker};
use winit::event::{ElementState, MouseButton, Touch, TouchPhase};

/// After a pen sample, mouse events are ignored for this long: the system may
/// synthesize mouse input from the pen, which would draw every stroke twice.
const PEN_MOUSE_SUPPRESSION: Duration = Duration::from_millis(500);
const RATE_WINDOW: Duration = Duration::from_secs(1);

pub struct PointerInput {
    native: Option<NativePen>,
    start: Instant,
    cursor: Vec2,
    mouse_down: bool,
    tracker: TouchTracker,
    /// The finger that is painting, if a lone finger is.
    painting_finger: Option<u64>,
    last_pen: Option<Instant>,
    /// Arrival times of recent samples, for the samples-per-second readout.
    arrivals: VecDeque<Instant>,
    last_sample: Option<PointerSample>,
}

impl PointerInput {
    pub fn new(native: Option<NativePen>) -> Self {
        Self {
            native,
            start: Instant::now(),
            cursor: Vec2::ZERO,
            mouse_down: false,
            tracker: TouchTracker::default(),
            painting_finger: None,
            last_pen: None,
            arrivals: VecDeque::new(),
            last_sample: None,
        }
    }

    pub fn has_native_pen(&self) -> bool {
        self.native.is_some()
    }

    pub fn cursor(&self) -> Vec2 {
        self.cursor
    }

    pub fn last_sample(&self) -> Option<PointerSample> {
        self.last_sample
    }

    pub fn samples_per_second(&mut self) -> u32 {
        let now = Instant::now();
        while self.arrivals.front().is_some_and(|t| now.duration_since(*t) > RATE_WINDOW) {
            self.arrivals.pop_front();
        }
        self.arrivals.len() as u32
    }

    /// Whether samples arrived recently enough that the readout is still
    /// counting down and the UI should keep refreshing.
    pub fn rate_is_settling(&self) -> bool {
        !self.arrivals.is_empty()
    }

    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    fn pen_recently_seen(&self) -> bool {
        self.last_pen.is_some_and(|t| t.elapsed() < PEN_MOUSE_SUPPRESSION)
    }

    fn record(&mut self, sample: PointerSample, out: &mut Vec<PointerSample>) {
        self.cursor = sample.pos;
        self.arrivals.push_back(Instant::now());
        self.last_sample = Some(sample);
        out.push(sample);
    }

    /// Collects samples from the native pen backend, if any.
    pub fn poll_native(&mut self, out: &mut Vec<PointerSample>) {
        let Some(native) = &self.native else { return };
        let mut samples = Vec::new();
        native.drain(&mut samples);
        for sample in samples {
            self.last_pen = Some(Instant::now());
            self.record(sample, out);
        }
    }

    pub fn cursor_moved(&mut self, pos: Vec2, out: &mut Vec<PointerSample>) {
        if self.pen_recently_seen() {
            return;
        }
        let phase = if self.mouse_down { Phase::Move } else { Phase::Hover };
        let sample = self.mouse_sample(pos, phase);
        self.record(sample, out);
    }

    pub fn mouse_button(&mut self, button: MouseButton, state: ElementState, out: &mut Vec<PointerSample>) {
        if button != MouseButton::Left || self.pen_recently_seen() {
            return;
        }
        let pressed = state == ElementState::Pressed;
        if pressed == self.mouse_down {
            return;
        }
        self.mouse_down = pressed;
        let sample = self.mouse_sample(self.cursor, if pressed { Phase::Down } else { Phase::Up });
        self.record(sample, out);
    }

    fn mouse_sample(&self, pos: Vec2, phase: Phase) -> PointerSample {
        PointerSample {
            device: DeviceKind::Mouse,
            phase,
            pos,
            pressure: if phase == Phase::Hover || phase == Phase::Up { 0.0 } else { 1.0 },
            tilt: Vec2::ZERO,
            twist: 0.0,
            time: self.now(),
        }
    }

    /// Handles winit touches, which is also how winit reports pens.
    ///
    /// A lone finger paints only if no pen has ever been seen: once there is
    /// a pen, fingers are for gestures. While the pen is near the surface,
    /// touches are ignored altogether, since they are the pen itself or the
    /// hand that holds it.
    pub fn touch(&mut self, touch: &Touch, out: &mut Vec<PointerSample>) -> Option<TouchAction> {
        if self.pen_recently_seen() {
            self.tracker.reset();
            return self.painting_finger.take().map(|_| TouchAction::CancelStroke);
        }
        let pos = Vec2::new(touch.location.x as f32, touch.location.y as f32);
        let phase = match touch.phase {
            TouchPhase::Started => gestures::TouchPhase::Down,
            TouchPhase::Moved => gestures::TouchPhase::Move,
            TouchPhase::Ended | TouchPhase::Cancelled => gestures::TouchPhase::Up,
        };
        let (finger, gesture) = self.tracker.event(touch.id, phase, pos, Instant::now());
        match finger {
            Finger::Alone => {
                let painting = self.painting_finger == Some(touch.id);
                let stroke_phase = match phase {
                    gestures::TouchPhase::Down if self.last_pen.is_none() => {
                        self.painting_finger = Some(touch.id);
                        Phase::Down
                    }
                    gestures::TouchPhase::Move if painting => Phase::Move,
                    gestures::TouchPhase::Up if painting => {
                        self.painting_finger = None;
                        Phase::Up
                    }
                    _ => return None,
                };
                let pressure = match stroke_phase {
                    Phase::Up => 0.0,
                    _ => touch.force.map_or(1.0, |f| f.normalized() as f32),
                };
                let sample = PointerSample {
                    device: DeviceKind::Touch,
                    phase: stroke_phase,
                    pos,
                    pressure,
                    tilt: Vec2::ZERO,
                    twist: 0.0,
                    time: self.now(),
                };
                self.record(sample, out);
                None
            }
            // What the first finger had started was the beginning of a
            // gesture, not a stroke.
            Finger::Interrupted => self.painting_finger.take().map(|_| TouchAction::CancelStroke),
            Finger::Gesturing => gesture.map(TouchAction::Gesture),
        }
    }
}

/// Something a touch asks of the app beyond pointer samples.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TouchAction {
    /// Drop the stroke in progress without keeping it.
    CancelStroke,
    Gesture(Gesture),
}
