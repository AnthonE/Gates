//! What the island is told, as this body's client was told it: the last few
//! banners (a work changed, a convoy, a plane, a crate, the coffer, a star)
//! and the marks standing on its map. Kept here as facts, since the frame
//! that hears one may not allocate; the words are the HUD's own
//! (`client::ui::arc`, `client::ui::beacon`), made where a mind is asked.

use crate::mind::{Place, Who};
use client::ui::{arc, beacon};
use client_core::arc::{ArcView, WorkView};
use client_core::core::{BEACON_GONE, BEACON_LANDED};
use protocol::WireBeacon;
use serde_json::{json, Value};
use sim_core::beacon::{BEACON_COFFER, BEACON_SIGNAL, BEACON_STAR};
use sim_core::limits::{MAX_BEACONS, TICK_HZ};

/// How many of them it keeps.
pub const NEWS: usize = 6;

/// One thing the island was told.
#[derive(Clone, Copy, Debug)]
enum Told {
    /// A work changed: what the words need of its row, what happened, by
    /// whom, and whether this body stood on it.
    Work {
        name: [u8; protocol::WORK_NAME_BYTES],
        name_len: u8,
        act: u8,
        tankless: bool,
        ends: bool,
        what: u8,
        by: u32,
        who: Who,
        aboard: bool,
    },
    /// An announced thing changed ([`WireBeacon`] as it then stood).
    Mark {
        slot: u8,
        what: u8,
        mark: WireBeacon,
    },
}

#[derive(Clone, Copy, Debug)]
struct Item {
    tick: u32,
    told: Told,
}

impl Item {
    /// The banner's words, `None` for a change it says nothing of.
    fn line(&self) -> Option<String> {
        match self.told {
            Told::Work {
                name,
                name_len,
                act,
                tankless,
                ends,
                what,
                by,
                who,
                aboard,
            } => {
                let mut view = ArcView {
                    count: 1,
                    ..ArcView::default()
                };
                let w = &mut view.works[0];
                *w = WorkView {
                    known: true,
                    name,
                    name_len,
                    ..WorkView::default()
                };
                (w.def.act, w.def.ends) = (act, ends);
                w.def.fuel_max = u32::from(!tankless);
                let who = (who.id != 0).then(|| who.label());
                arc::feed_line(&view, 0, what, by, who.as_deref(), aboard)
            }
            Told::Mark { slot, what, mark } => {
                beacon::toast(slot, what, &mark, f64::from(self.tick))
            }
        }
    }
}

/// The last [`NEWS`] of them, oldest first.
#[derive(Clone, Copy, Debug)]
pub struct News {
    items: [Option<Item>; NEWS],
}

impl Default for News {
    fn default() -> Self {
        Self::NONE
    }
}

impl News {
    pub const NONE: Self = Self {
        items: [None; NEWS],
    };

    fn push(&mut self, tick: u32, told: Told) {
        if self.items[NEWS - 1].is_some() {
            self.items.rotate_left(1);
            self.items[NEWS - 1] = None;
        }
        if let Some(free) = self.items.iter_mut().find(|i| i.is_none()) {
            *free = Some(Item { tick, told });
        }
    }

    /// Work `w` changed (`ClientCore::pop_work_event`); `who` is whoever
    /// did it, nobody's row for nobody.
    pub fn work(&mut self, tick: u32, w: &WorkView, what: u8, by: u32, who: Who, aboard: bool) {
        self.push(
            tick,
            Told::Work {
                name: w.name,
                name_len: w.name_len,
                act: w.def.act,
                tankless: w.def.fuel_max == 0,
                ends: w.def.ends,
                what,
                by,
                who,
                aboard,
            },
        );
    }

    /// An announced slot changed (`ClientCore::pop_beacon_event`).
    pub fn mark(&mut self, tick: u32, slot: u8, what: u8, mark: &WireBeacon) {
        let said = if usize::from(slot) == BEACON_STAR {
            what == BEACON_LANDED
        } else {
            what != BEACON_GONE
        };
        if said {
            let mark = *mark;
            self.push(tick, Told::Mark { slot, what, mark });
        }
    }

    /// For a mind: how long ago and what. Worker only (it allocates).
    pub fn json(&self, now: u32) -> Value {
        self.items
            .iter()
            .flatten()
            .filter_map(|i| {
                let ago_s = now.wrapping_sub(i.tick) / TICK_HZ;
                Some(json!({"ago_s": ago_s, "said": i.line()?}))
            })
            .collect()
    }
}

/// What a trip or a goal calls slot `i`'s thing (`go:<name>`): the panel's
/// name for it, but a plane somebody called is told from the island's own.
pub fn mark_name(i: usize) -> &'static str {
    match i {
        BEACON_SIGNAL => "CALLED CRATE",
        _ => beacon::name(i),
    }
}

/// The slot [`mark_name`] calls `name`.
pub fn mark_slot(name: &str) -> Option<usize> {
    (0..MAX_BEACONS).find(|&i| mark_name(i) == name)
}

/// A mark on its map: what it is, where from here, and how long until it
/// opens.
#[derive(Clone, Copy, Debug)]
pub struct Mark {
    pub slot: u8,
    pub at: Place,
    pub wire: WireBeacon,
}

impl Mark {
    /// As a goal says it ([`mark_name`]).
    pub fn name(&self) -> &'static str {
        mark_name(usize::from(self.slot))
    }

    /// Worker only (it allocates).
    pub fn json(&self, now: u32) -> Value {
        let slot = usize::from(self.slot);
        let state = match beacon::status(slot, &self.wire, f64::from(now)) {
            s if s.is_empty() => "DOWN".into(),
            s => s,
        };
        let place = if slot == BEACON_COFFER {
            "on the ziggurat's summit, up its stairs"
        } else {
            "on open ground"
        };
        json!({"name": mark_name(slot), "at": self.at.json(), "state": state, "where": place})
    }
}
