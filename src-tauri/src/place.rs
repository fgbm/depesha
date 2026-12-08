//! The place of the main window on the screen while it is hidden (#203). GTK forgets the place of
//! a window it hides, so on X11 the window manager puts the window anew when it is shown.

use std::sync::Mutex;

use depesha_core::best_effort;
use tauri::{PhysicalPosition, PhysicalRect, WebviewWindow};

use crate::state::lock;

type Rect = PhysicalRect<i32, u32>;

#[derive(Debug, Clone, Copy)]
struct Stood {
    at: Rect,
    /// Maximized or fullscreen: the window manager gives such a window its place.
    whole: bool,
}

/// So much of the window's top has to be on a monitor, in pixels, for it to be dragged by.
const GRIP: i64 = 48;

/// Where the window goes when it is shown again; `None` leaves that to the window manager.
fn back_to(stood: Stood, monitors: &[Rect]) -> Option<PhysicalPosition<i32>> {
    let Rect { position, size } = stood.at;
    let (left, top) = (i64::from(position.x), i64::from(position.y));
    let right = left + i64::from(size.width);
    let reachable = monitors.iter().any(|m| {
        let (m_left, m_top) = (i64::from(m.position.x), i64::from(m.position.y));
        let m_right = m_left + i64::from(m.size.width);
        let m_bottom = m_top + i64::from(m.size.height);
        right.min(m_right) - left.max(m_left) >= GRIP && top >= m_top && top + GRIP <= m_bottom
    });
    (reachable && !stood.whole).then_some(position)
}

#[derive(Default)]
pub struct Place(Mutex<Option<Stood>>);

impl Place {
    /// Before the window hides. A hidden one is not asked: what it says is not where it stood.
    pub fn keep(&self, w: &WebviewWindow) {
        if w.is_visible().unwrap_or(false)
            && loses_its_place(w)
            && let Ok(position) = w.outer_position()
            && let Ok(size) = w.outer_size()
        {
            *lock(&self.0) = Some(Stood {
                at: Rect { position, size },
                whole: w.is_maximized().unwrap_or(true) || w.is_fullscreen().unwrap_or(true),
            });
        }
    }

    /// Where the window that is about to show stood; a window that is on screen already stays
    /// where it is, for the answer is given once.
    pub fn take(&self, w: &WebviewWindow) -> Option<PhysicalPosition<i32>> {
        let stood = lock(&self.0).take()?;
        let monitors: Vec<Rect> = w
            .available_monitors()
            .ok()?
            .iter()
            .map(|m| Rect {
                position: *m.position(),
                size: *m.size(),
            })
            .collect();
        back_to(stood, &monitors)
    }
}

pub fn put(w: &WebviewWindow, at: Option<PhysicalPosition<i32>>) {
    if let Some(at) = at {
        best_effort("put the window back", w.set_position(at));
    }
}

/// On Wayland a window neither knows its place nor chooses it.
#[cfg(target_os = "linux")]
fn loses_its_place(w: &WebviewWindow) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    w.window_handle()
        .is_ok_and(|h| matches!(h.as_raw(), RawWindowHandle::Xlib(_)))
}

/// Windows and macOS show a hidden window where it was.
#[cfg(not(target_os = "linux"))]
fn loses_its_place(_: &WebviewWindow) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            position: (x, y).into(),
            size: (width, height).into(),
        }
    }

    fn window(x: i32, y: i32) -> Stood {
        Stood {
            at: rect(x, y, 1280, 820),
            whole: false,
        }
    }

    fn one() -> Vec<Rect> {
        vec![rect(0, 0, 1920, 1080)]
    }

    /// The second one at the left of the first, and lower.
    fn two() -> Vec<Rect> {
        vec![rect(1920, 0, 1920, 1080), rect(0, 200, 1920, 1080)]
    }

    #[test]
    fn the_window_comes_back_where_it_stood() {
        for (x, y) in [(0, 0), (300, 120), (640, 260)] {
            assert_eq!(back_to(window(x, y), &one()), Some((x, y).into()));
        }
        // On either monitor, or across the two.
        for (x, y) in [(100, 220), (1500, 300), (2200, 40)] {
            assert_eq!(back_to(window(x, y), &two()), Some((x, y).into()));
        }
    }

    #[test]
    fn a_window_partly_off_the_screen_comes_back_so() {
        for (x, y) in [(-900, 120), (1800, 120), (300, 1000)] {
            assert_eq!(back_to(window(x, y), &one()), Some((x, y).into()));
        }
    }

    #[test]
    fn a_maximized_window_is_left_to_the_window_manager() {
        let stood = Stood {
            whole: true,
            ..window(0, 0)
        };
        assert_eq!(back_to(stood, &one()), None);
    }

    #[test]
    fn a_window_of_an_unplugged_monitor_is_left_to_the_window_manager() {
        assert_eq!(back_to(window(2200, 40), &one()), None);
        assert_eq!(back_to(window(300, 1100), &one()), None);
        assert_eq!(back_to(window(300, 120), &[]), None);
    }

    #[test]
    fn a_window_that_cannot_be_caught_is_left_to_the_window_manager() {
        // A sliver at either side, and the top edge above the screen or at its very bottom.
        for (x, y) in [(-1270, 120), (1910, 120), (300, -700), (300, 1070)] {
            assert_eq!(back_to(window(x, y), &one()), None, "{x}, {y}");
        }
        // Above the lower of two monitors there is no screen.
        assert_eq!(back_to(window(100, 40), &two()), None);
    }
}
