//! The skill the app's page is showing in its frame: the `skill://` protocol serves only its
//! files (`protocol.rs`, known issue 14). A skill that brings another skill's page into its
//! own frame gets "Non trovato", so no other skill's code ever runs with its bridge.
//!
//! One skill at a time, as the app shows one frame at a time. Every opening has its own
//! ticket: closing an earlier opening never closes a later one, whatever order the two
//! requests arrive in.
use std::sync::Mutex;

#[derive(Default)]
pub struct OpenSkill(Mutex<State>);

#[derive(Default)]
struct State {
    last_ticket: u32,
    open: Option<(String, u32)>,
}

impl OpenSkill {
    /// The page is about to show `id`: from now on only its files are served.
    pub fn open(&self, id: &str) -> u32 {
        let mut s = self.0.lock().unwrap();
        s.last_ticket = s.last_ticket.wrapping_add(1);
        s.open = Some((id.to_string(), s.last_ticket));
        s.last_ticket
    }

    /// The frame of that opening is gone, its bridge already closed.
    pub fn close(&self, ticket: u32) {
        let mut s = self.0.lock().unwrap();
        if s.open.as_ref().is_some_and(|(_, t)| *t == ticket) {
            s.open = None;
        }
    }

    /// The app's page is reloading: nothing is open.
    pub fn clear(&self) {
        self.0.lock().unwrap().open = None;
    }

    /// Runs `f` only if `id` is not the open skill, holding the lock: the page cannot open
    /// it meanwhile (`open` waits). For the swap of an automatic update.
    pub fn while_closed<R>(&self, id: &str, f: impl FnOnce() -> R) -> Option<R> {
        let s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if s.open.as_ref().is_some_and(|(open, _)| open == id) {
            return None;
        }
        Some(f())
    }

    #[cfg_attr(not(any(target_os = "linux", target_os = "android")), allow(dead_code))]
    pub fn is_open(&self, id: &str) -> bool {
        self.0.lock().unwrap().open.as_ref().is_some_and(|(open, _)| open == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // An update swaps the files only of a skill that is not open.
    #[test]
    fn while_closed() {
        let s = OpenSkill::default();
        let t = s.open("lista");
        assert_eq!(s.while_closed("lista", || 1), None);
        assert_eq!(s.while_closed("note", || 2), Some(2));
        s.close(t);
        assert_eq!(s.while_closed("lista", || 3), Some(3));
    }

    #[test]
    fn only_the_open_skill() {
        let s = OpenSkill::default();
        assert!(!s.is_open("note"), "nothing is open at start");
        let t = s.open("note");
        assert!(s.is_open("note") && !s.is_open("lista"));
        s.close(t);
        assert!(!s.is_open("note"));
    }

    // Closing an earlier opening that arrives late leaves the later one open.
    #[test]
    fn late_close_ignored() {
        let s = OpenSkill::default();
        let a = s.open("note");
        let b = s.open("lista");
        s.close(a);
        assert!(s.is_open("lista"));
        // The same skill opened again (the frame remounted): the old close does not count.
        let c = s.open("lista");
        s.close(b);
        assert!(s.is_open("lista"));
        s.close(c);
        assert!(!s.is_open("lista"));
    }

    #[test]
    fn page_reload_clears() {
        let s = OpenSkill::default();
        s.open("note");
        s.clear();
        assert!(!s.is_open("note"));
    }
}
