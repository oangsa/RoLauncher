//! Wheel scrolling shared by pages, tables, and overlays.

use gpui::{
    App, Div, Element, IntoElement, Pixels, Point, RenderOnce, ScrollHandle, Stateful, Styled,
    Window, prelude::*,
};
use std::{cell::Cell, rc::Rc, time::Instant};

/// Scrolls a viewport vertically and persists its position across redraws.
pub fn scroll_y(surface: Stateful<Div>) -> ScrollArea {
    ScrollArea {
        surface: surface.overflow_y_hidden(),
        horizontal: false,
        handle: None,
    }
}

/// Scrolls a viewport horizontally, including with Shift+wheel on Windows.
pub fn scroll_x(surface: Stateful<Div>) -> ScrollArea {
    ScrollArea {
        surface: surface.overflow_x_hidden(),
        horizontal: true,
        handle: None,
    }
}

#[derive(IntoElement)]
pub struct ScrollArea {
    surface: Stateful<Div>,
    horizontal: bool,
    handle: Option<ScrollHandle>,
}

impl ScrollArea {
    /// Uses an existing handle for programmatic scrolling.
    pub fn with_handle(mut self, handle: ScrollHandle) -> Self {
        self.handle = Some(handle);
        self
    }
}

#[derive(Clone, Copy)]
struct WheelMotion {
    start: Instant,
    from: Point<Pixels>,
    target: Point<Pixels>,
}

#[derive(Default)]
struct ScrollState {
    handle: ScrollHandle,
    motion: Rc<Cell<Option<WheelMotion>>>,
}

impl RenderOnce for ScrollArea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = Element::id(&self.surface).expect("scroll viewport must have an ID");
        let state = window.use_keyed_state(id, cx, |_, _| ScrollState::default());
        let state = state.read(cx);
        let handle = self.handle.unwrap_or_else(|| state.handle.clone());
        let motion = state.motion.clone();
        let smooth = !cx.reduce_motion();

        if let Some(wheel) = motion.get() {
            // Cubic ease-out keeps discrete wheel steps responsive.
            let progress = if smooth {
                (wheel.start.elapsed().as_secs_f32() / 0.13).min(1.0)
            } else {
                1.0
            };
            let target = clamp_offset(wheel.target, &handle);
            let eased = 1.0 - (1.0 - progress).powi(3);
            handle.set_offset(clamp_offset(
                wheel.from + (target - wheel.from) * eased,
                &handle,
            ));
            if progress < 1.0 {
                window.request_animation_frame();
            } else {
                motion.set(None);
            }
        }

        // The tracked handle supplies GPUI's clipping and layout. Our handler
        // moves it so nested areas can yield to their parent at the edges.
        let horizontal = self.horizontal;
        self.surface
            .track_scroll(&handle)
            .on_scroll(move |event, window, cx| {
                let mut delta = event.delta.pixel_delta(window.line_height());
                if horizontal {
                    if delta.x.abs() < delta.y.abs() {
                        return;
                    }
                    delta.y = Pixels::ZERO;
                } else {
                    if delta.y.abs() < delta.x.abs() {
                        return;
                    }
                    delta.x = Pixels::ZERO;
                }
                let from = handle.offset();
                let animate = smooth && !event.delta.precise();
                let previous = if animate {
                    motion.get().map_or(from, |wheel| wheel.target)
                } else {
                    motion.take();
                    from
                };
                let target = clamp_offset(previous + delta, &handle);
                if target == previous {
                    return;
                }
                if animate {
                    motion.set(Some(WheelMotion {
                        start: Instant::now(),
                        from,
                        target,
                    }));
                } else {
                    handle.set_offset(target);
                }
                cx.stop_propagation();
                window.refresh();
            })
    }
}

fn clamp_offset(offset: Point<Pixels>, handle: &ScrollHandle) -> Point<Pixels> {
    let limit = handle.max_offset();
    gpui::point(
        offset.x.clamp(-limit.x, Pixels::ZERO),
        offset.y.clamp(-limit.y, Pixels::ZERO),
    )
}
