//! Which window a tab is in, for the threads that work for the tab: they wake
//! that window when there is something new.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use egui::ViewportId;

/// Whether a window is minimized, as far as the system has said so. Nothing
/// runs for one then, except for the first window (see [`Home::wake`]).
pub type Asleep = Arc<AtomicBool>;

/// The window a tab is in. It changes when the tab is dragged out of it.
#[derive(Clone)]
pub struct Home {
    ctx: egui::Context,
    at: Arc<Mutex<(ViewportId, Asleep)>>,
}

impl Home {
    pub fn new(ctx: egui::Context, window: ViewportId, asleep: Asleep) -> Home {
        Home {
            ctx,
            at: Arc::new(Mutex::new((window, asleep))),
        }
    }

    pub fn ctx(&self) -> &egui::Context {
        &self.ctx
    }

    /// Not to be called before the window is there, and to be called with the
    /// first one before it goes: to egui, one that is woken is one to make.
    pub fn move_to(&self, window: ViewportId, asleep: Asleep) {
        *self.at.lock().unwrap_or_else(PoisonError::into_inner) = (window, asleep);
    }

    /// Has the window look for what is new. For one that is minimized the
    /// first window does it, which goes on without being seen.
    pub fn wake(&self) {
        // Kept until the end, so that the window does not go meanwhile.
        let at = self.at.lock().unwrap_or_else(PoisonError::into_inner);
        let asleep = at.1.load(Ordering::Relaxed);
        self.ctx
            .request_repaint_of(if asleep { ViewportId::ROOT } else { at.0 });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_the_tab_is_in_is_woken() {
        let ctx = egui::Context::default();
        let woken = Arc::new(Mutex::new(Vec::new()));
        let note = Arc::clone(&woken);
        ctx.set_request_repaint_callback(move |info| note.lock().unwrap().push(info.viewport_id));
        let other = ViewportId::from_hash_of("other");
        let asleep = Asleep::default();
        let home = Home::new(ctx, ViewportId::ROOT, Asleep::default());
        home.wake();
        home.move_to(other, Arc::clone(&asleep));
        home.wake();
        assert_eq!(*woken.lock().unwrap(), [ViewportId::ROOT, other]);
        woken.lock().unwrap().clear();
        // Asked for already, and nothing drawn since, the first window is
        // not asked again: another context.
        let ctx = egui::Context::default();
        let note = Arc::clone(&woken);
        ctx.set_request_repaint_callback(move |info| note.lock().unwrap().push(info.viewport_id));
        let home = Home::new(ctx, other, Arc::clone(&asleep));
        asleep.store(true, Ordering::Relaxed);
        home.wake();
        assert_eq!(*woken.lock().unwrap(), [ViewportId::ROOT]);
    }
}
