//! The hour of the crown (`ui::arc::finale`), as every client shows it: the
//! shaft over the summit, the strips round the terraces, the rings, the
//! light on the pad, the sky and the shake. All of it is a function of where
//! the finale stands and the seconds since its hour, so a player who joins
//! mid-countdown, or just after it went, sees what everyone else does.
//! `render::crown` draws it.

use super::arc::Finale;
use client_core::arc::ArcView;
use sim_core::limits::TICK_HZ;
use sim_core::works::{LAST_LEAD_TICKS, TAKEN_TICKS, WORK_LIT};

/// Metres over the pad its rings lie at while unfed, and hang at once fed.
pub const RING_REST_M: f32 = 0.3;
pub const RING_HIGH_M: f32 = 7.6;
/// The rings' radii, outermost first: they lie clear of the broken corners
/// and of the terminal between them.
pub const RINGS: [f32; 3] = [5.0, 4.2, 3.4];
/// The shaft never starts lower: whoever is on the pad fights under it.
const FOOT_MIN_M: f32 = 3.5;
/// The terraces that wear a strip, bottom first.
pub const STRIPS: usize = 4;
/// Seconds the rings are seen climbing.
const CLIMB_SEEN_S: f32 = 60.0;
/// Seconds after the hour the island ends, and how much longer the show
/// waits for an end that did not come before it lets go of the sky and of
/// whoever it took.
const LEAD_S: f32 = LAST_LEAD_TICKS as f32 / TICK_HZ as f32;
const OVER_S: f32 = TAKEN_TICKS as f32 / TICK_HZ as f32;
/// How long after the hour a client may first look and still tell who was
/// aboard: nobody climbs the last flight in less.
pub const TAKEN_WITHIN_S: f32 = 8.0;
/// Seconds the bodies it took are seen rising from outside.
const BODIES_SEEN_S: f32 = 12.0;
/// The card comes up this long after the hour, and stays this long.
const CARD_FROM_S: f32 = 1.5;
const CARD_S: f32 = 6.0;
/// Long over.
const LONG_AGO_S: f32 = 1e6;

/// Where the finale stands on this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Show {
    pub phase: Finale,
    /// Seconds since its hour, negative before it.
    pub t: f32,
    /// How much of the quota is in, `0..=1`.
    pub fill: f32,
    /// The island ends with it (`WorkDef::ends`).
    pub ends: bool,
    /// The tick of its hour: which finale this is.
    pub hour: u64,
}

/// The shaft of light: its brightness and width as shares of a fed one's,
/// and how far over the pad it starts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shaft {
    pub k: f32,
    pub wide: f32,
    pub foot: f32,
}

/// One ring: its middle over the pad, its size, how far it has opened from
/// flat (0) onto its own axis (1), how it glows and how fast it turns
/// (radians a second).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RingPose {
    pub y: f32,
    pub scale: f32,
    pub open: f32,
    pub glow: f32,
    pub spin: f32,
}

fn ease(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}

/// The finale's [`Show`] and which work it is, once its row and its state are
/// here: a row alone reads as one nobody fed.
pub fn show(arc: &ArcView, now: f64) -> Option<(usize, Show)> {
    let (k, w) = arc.known().find(|(_, w)| w.synced && w.def.is_finale())?;
    let phase = super::arc::finale(w, now)?;
    let since = (now - w.def.fallback_at as f64) / TICK_HZ as f64;
    let t = match phase {
        // Lit with its hour still ahead: a clock a moment behind the
        // server's, or a wipe posted since, which its next sweep wakes it for.
        Finale::Went if w.state == WORK_LIT && since < -5.0 => LONG_AGO_S,
        Finale::Went => since.max(0.0) as f32,
        _ => since as f32,
    };
    Some((
        k,
        Show {
            phase,
            t,
            fill: w.progress_pm() as f32 / 1000.0,
            ends: w.def.ends,
            hour: w.def.fallback_at,
        },
    ))
}

impl Show {
    /// How far into its last minute a fed one is.
    fn last(&self) -> f32 {
        ease(-60.0, 0.0, self.t)
    }

    /// The flare as it goes: up in a third of a second, once, and down.
    fn flare(&self) -> f32 {
        if self.t > 4.0 {
            0.0
        } else {
            ease(0.0, 0.35, self.t) * (1.0 - ease(0.35, 4.0, self.t))
        }
    }

    /// How far the rings, and whoever it took, have climbed: gathering speed
    /// for half a minute, then holding it.
    pub fn climb(&self) -> f32 {
        if self.phase != Finale::Went {
            return 0.0;
        }
        let t = self.t.min(OVER_S);
        let up = t.min(30.0);
        0.9 * up * up + 54.0 * (t - up)
    }

    /// Where the rings hang and how far they have opened, by the quota.
    fn hang(&self) -> (f32, f32) {
        (
            mix(RING_REST_M, RING_HIGH_M, ease(0.0, 1.0, self.fill)),
            ease(0.25, 1.0, self.fill),
        )
    }

    pub fn shaft(&self) -> Option<Shaft> {
        let quota = Shaft {
            k: 0.12 + 0.5 * self.fill,
            wide: 0.35 + 0.4 * self.fill,
            foot: self.hang().0.max(FOOT_MIN_M),
        };
        match self.phase {
            Finale::Waiting => None,
            Finale::Feeding => Some(quota),
            Finale::Fed => Some(Shaft {
                k: 1.0 + 0.8 * self.last(),
                wide: 0.8 + 0.4 * self.last(),
                foot: RING_HIGH_M,
            }),
            Finale::Went => (self.t < CLIMB_SEEN_S).then(|| Shaft {
                k: (1.8 + 3.0 * self.flare()) * (1.0 - ease(20.0, CLIMB_SEEN_S, self.t)),
                wide: 1.2 + 1.6 * self.flare(),
                foot: RING_HIGH_M + self.climb(),
            }),
            // It thins to nothing.
            Finale::Failed => (self.t < 2.5).then(|| {
                let left = 1.0 - ease(0.0, 2.5, self.t);
                Shaft {
                    k: quota.k * left,
                    wide: quota.wide * left,
                    ..quota
                }
            }),
        }
    }

    /// Ring `i` of [`RINGS`], or `None` once it is gone.
    pub fn ring(&self, i: usize) -> Option<RingPose> {
        let (hang, open) = self.hang();
        let still = RingPose {
            y: RING_REST_M,
            scale: 1.0,
            open: 0.0,
            glow: 0.0,
            spin: 0.0,
        };
        Some(match self.phase {
            Finale::Waiting => still,
            Finale::Feeding => RingPose {
                y: hang,
                open,
                glow: 0.15 + 0.5 * self.fill,
                spin: 0.1 + 0.35 * self.fill,
                ..still
            },
            Finale::Fed => RingPose {
                y: RING_HIGH_M,
                open: 1.0,
                glow: 1.0 + 1.5 * self.last(),
                spin: 0.5 + 2.0 * self.last(),
                ..still
            },
            Finale::Went if self.t >= CLIMB_SEEN_S => return None,
            // It grows as it climbs, or the beach would lose sight of it.
            Finale::Went => RingPose {
                y: RING_HIGH_M + self.climb(),
                scale: 1.0 + 0.014 * self.climb(),
                open: 1.0,
                glow: 3.0 + 6.0 * self.flare(),
                spin: 2.5,
            },
            // They drop one after the next, and bounce once.
            Finale::Failed => {
                const G2: f32 = 4.9;
                let t = (self.t - 0.25 * i as f32).max(0.0);
                let h = (hang - RING_REST_M).max(0.01);
                let land = (h / G2).sqrt();
                let bounce = 2.0 * (0.1 * h / G2).sqrt();
                let s = t - land;
                let up = if s < 0.0 {
                    h - G2 * t * t
                } else if s < bounce {
                    G2 * s * (bounce - s)
                } else {
                    0.0
                };
                RingPose {
                    y: RING_REST_M + up,
                    open: open * (1.0 - (t / land).min(1.0)),
                    glow: (0.15 + 0.5 * self.fill) * (1.0 - ease(0.0, 3.0, self.t)),
                    ..still
                }
            }
        })
    }

    /// Terrace `k`'s strip: how much of its round is lit, and how brightly.
    pub fn strip(&self, k: usize) -> (f32, f32) {
        let k = k as f32;
        let paid = (self.fill * STRIPS as f32 - k).clamp(0.0, 1.0);
        match self.phase {
            Finale::Waiting => (0.0, 0.0),
            Finale::Feeding => (paid, 1.0),
            // A slow wave up the steps, one in four seconds.
            Finale::Fed => {
                let wave = (self.t * core::f32::consts::FRAC_PI_2 - k * 0.8).sin();
                (1.0, 1.1 + 0.35 * wave + 0.6 * self.last())
            }
            // Drawn up after it, foot first.
            Finale::Went => (
                1.0,
                (1.7 + 2.0 * self.flare()) * (1.0 - ease(1.0 + 1.5 * k, 4.0 + 1.5 * k, self.t)),
            ),
            // Out from the top down.
            Finale::Failed => {
                let from = 2.0 * (STRIPS as f32 - 1.0 - k);
                (paid, 1.0 - ease(from, from + 2.0, self.t))
            }
        }
    }

    /// How brightly the black stone's own seams and windows glow, against
    /// every other day's: they go dim for the strips to be read by.
    pub fn seams(&self) -> f32 {
        match self.phase {
            Finale::Waiting => 1.0,
            Finale::Feeding => 0.02,
            Finale::Fed => 0.6 + 0.4 * self.last(),
            Finale::Went => (1.0 + 2.0 * self.flare()) * (1.0 - ease(4.0, 12.0, self.t)),
            Finale::Failed => 0.02 * (1.0 - ease(0.0, 8.0, self.t)),
        }
    }

    /// The light on the pad, as a share of a fed one's.
    pub fn pad(&self) -> f32 {
        let quota = 0.35 + 0.65 * self.fill;
        match self.phase {
            Finale::Waiting => 0.0,
            Finale::Feeding => quota,
            Finale::Fed => 1.0 + 0.5 * self.last(),
            Finale::Went => (1.5 + 4.0 * self.flare()) * (1.0 - ease(3.0, 25.0, self.t)),
            Finale::Failed => quota * (1.0 - ease(0.5, 6.0, self.t)),
        }
    }

    /// The one flash over the island as it goes, `0..=1`; none for a viewer
    /// who asked for `calm`.
    pub fn flash(&self, calm: bool) -> f32 {
        if self.phase != Finale::Went || calm || self.t >= 2.2 {
            return 0.0;
        }
        let fall = 1.0 - ((self.t - 0.15) / 2.05).max(0.0);
        ease(0.0, 0.15, self.t) * fall * fall
    }

    /// Whether the sky's own lightning holds off, so [`Self::flash`] is one.
    pub fn hushed(&self) -> bool {
        self.phase == Finale::Went && self.t < 4.0
    }

    /// The white over the screen of a player it took, `0..=1`.
    pub fn white(&self, calm: bool) -> f32 {
        if self.phase != Finale::Went || calm {
            0.0
        } else {
            ease(0.0, 0.15, self.t) * (1.0 - ease(0.8, 4.0, self.t))
        }
    }

    /// How far the Verdigris has the sky, `0..=1`, wherever the eye is: once
    /// it went dark, or once it is gone. Only on an island that ends.
    pub fn verdigris(&self) -> f32 {
        if !self.ends || self.t >= OVER_S {
            return 0.0;
        }
        match self.phase {
            Finale::Went => ease(50.0, LEAD_S, self.t),
            Finale::Failed => ease(2.0, 42.0, self.t),
            _ => 0.0,
        }
    }

    /// The least the ground shakes (trauma, `render::shake`) `d` metres from
    /// the pad.
    pub fn shake(&self, d: f32) -> f32 {
        let near = 1.0 - ease(60.0, 600.0, d);
        match self.phase {
            Finale::Fed => 0.3 * self.last() * (1.0 - ease(20.0, 60.0, d)),
            Finale::Went => {
                mix(0.25, 0.8, near) * ease(0.0, 0.2, self.t) * (1.0 - ease(3.0, 7.0, self.t))
            }
            _ => 0.0,
        }
    }

    /// Whether it still has whoever was aboard: from its hour until the
    /// island ends, or it is plain that it did not.
    pub fn holds(&self) -> bool {
        self.phase == Finale::Went && self.ends && self.t < OVER_S
    }

    /// Whether the bodies it took are still in sight from outside.
    pub fn bodies_seen(&self) -> bool {
        self.t < BODIES_SEEN_S
    }

    /// When this player was last kept from the card by the death screen, in
    /// seconds after the hour, from what it `was`. One who saw it out before
    /// they died is not shown it again.
    pub fn kept(&self, was: f32, dead: bool) -> f32 {
        if dead && self.t < was.max(CARD_FROM_S) + CARD_S {
            self.t
        } else {
            was.min(self.t)
        }
    }

    /// The card, and the seconds since it came up: to a player it took
    /// (`aboard`), once the white clears; to one who was dead ([`Self::kept`]),
    /// once they are up, if the island still has the time.
    pub fn card(&self, aboard: bool, kept: f32) -> Option<(f32, &'static str, &'static str)> {
        let from = kept.max(if aboard { 2.0 } else { CARD_FROM_S });
        // Past that the banner's own count is the one to read.
        let minute = LEAD_S - from >= 45.0;
        let (title, under) = match (self.phase, self.ends) {
            (Finale::Went, true) if aboard => ("IT TOOK YOU", ""),
            (Finale::Went, true) if minute => {
                ("IT WENT WITHOUT YOU", "THE ISLAND ENDS IN A MINUTE")
            }
            (Finale::Went, true) => ("IT WENT WITHOUT YOU", ""),
            (Finale::Went, false) => ("IT WENT", ""),
            (Finale::Failed, true) if minute => (
                "NOTHING WENT",
                "IT WAS NOT FED  \u{b7}  THE ISLAND ENDS IN A MINUTE",
            ),
            (Finale::Failed, _) => ("NOTHING WENT", "IT WAS NOT FED"),
            _ => return None,
        };
        (from + CARD_S <= LEAD_S && (from..from + CARD_S).contains(&self.t)).then_some((
            self.t - from,
            title,
            under,
        ))
    }
}
