//! The two movement keys that can stay down by themselves: crouch as a toggle
//! (a setting) and auto-run (a key of its own). `render::input::gather` asks,
//! and the answer goes out as the buttons a held key would send.

/// What is latched down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stance {
    pub crouch: bool,
    pub run: bool,
}

impl Stance {
    /// Crouched this frame? The key held, or with `toggle` on, flipped by
    /// each press of it. In the water the key is a dive, always held, and
    /// nothing of it is latched for the beach.
    pub fn crouch(&mut self, toggle: bool, swimming: bool, pressed: bool, held: bool) -> bool {
        if swimming {
            self.crouch = false;
            return held;
        }
        self.crouch = if toggle { self.crouch != pressed } else { held };
        self.crouch
    }

    /// Running by itself this frame? Its key starts and stops it, and a press
    /// of forward or back (`steered`) takes the legs back.
    pub fn run(&mut self, pressed: bool, steered: bool) -> bool {
        self.run = !steered && self.run != pressed;
        self.run
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crouch_is_held_until_the_setting_makes_it_a_toggle() {
        let mut s = Stance::default();
        assert!(s.crouch(false, false, true, true));
        assert!(!s.crouch(false, false, false, false), "let go, stand up");
        // Each press flips it; the holding and the letting go do nothing.
        assert!(s.crouch(true, false, true, true));
        assert!(s.crouch(true, false, false, true));
        assert!(s.crouch(true, false, false, false));
        assert!(!s.crouch(true, false, true, true));
        // Turned back into a held key, a latched crouch does not stick.
        assert!(s.crouch(true, false, true, true));
        assert!(!s.crouch(false, false, false, false));
    }

    #[test]
    fn a_dive_is_held_and_never_comes_ashore_as_a_crouch() {
        let mut s = Stance::default();
        // Latched on the beach, and the water takes it off.
        assert!(s.crouch(true, false, true, true));
        assert!(!s.crouch(true, true, false, false));
        assert!(s.crouch(true, true, true, true), "held, a dive");
        // Out of the water with the key still down, then let go.
        assert!(!s.crouch(true, false, false, true));
        assert!(!s.crouch(true, false, false, false));
        assert!(
            s.crouch(true, false, true, true),
            "a press on land crouches"
        );
    }

    #[test]
    fn auto_run_goes_until_its_key_or_the_legs() {
        let mut s = Stance::default();
        assert!(!s.run(false, false));
        assert!(s.run(true, false));
        assert!(s.run(false, false));
        assert!(!s.run(true, false), "its own key stops it");
        assert!(s.run(true, false));
        assert!(!s.run(false, true), "so does forward or back");
        assert!(!s.run(false, false), "and it stays stopped");
    }
}
