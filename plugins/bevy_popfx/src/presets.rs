//! The effects that come with the plugin: each [`Pop`] is a few [`Layer`]s
//! thrown together, and each layer is one [`Recipe`] of plain numbers.

use crate::pool::Orient;
use crate::recipe::Recipe;

/// The sprite sheet's cells (`atlas::DEFAULT`), for a recipe of your own.
pub mod cell {
    pub const GLOW: u8 = 0;
    pub const STREAK: u8 = 1;
    /// Three star flashes from here (`cells: 3`).
    pub const STAR: u8 = 2;
    /// Three puffs from here (`cells: 3`).
    pub const PUFF: u8 = 5;
    /// Two smoke wisps from here (`cells: 2`).
    pub const SMOKE: u8 = 8;
    pub const DROPLET: u8 = 10;
    pub const RING: u8 = 11;
    pub const SPECK: u8 = 12;
    pub const LEAF: u8 = 13;
    pub const SPLINTER: u8 = 14;
    /// A flame tongue, tip up.
    pub const FLAME: u8 = 15;
}

/// A ready-made effect.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Pop {
    /// A bullet or blade on metal: a shower of sparks and a flash.
    Sparks,
    /// Something hits stone or ground: a puff and some grit. Tinted.
    Dust,
    /// Something big breaks or lands: a slow, hanging cloud. Tinted.
    Plume,
    /// A gun's muzzle: a star flash and a breath of smoke.
    Muzzle,
    /// A blast: flash, fireball, smoke, dust, sparks and a light.
    Explosion,
    /// Something falls in water.
    Splash,
    /// A body is hit.
    Blood,
    /// A bush is hit.
    Leaves,
    /// A coin or an item is taken. Tinted.
    Pickup,
    /// A spell lands or a power-up starts. Tinted.
    Magic,
    /// A lick of fire; throw one every few frames for a flame that burns.
    Fire,
    /// A wisp of smoke; throw one every few frames for a chimney.
    Smoke,
}

impl Pop {
    pub const ALL: [Pop; 12] = [
        Pop::Sparks,
        Pop::Dust,
        Pop::Plume,
        Pop::Muzzle,
        Pop::Explosion,
        Pop::Splash,
        Pop::Blood,
        Pop::Leaves,
        Pop::Pickup,
        Pop::Magic,
        Pop::Fire,
        Pop::Smoke,
    ];

    /// What it throws: each layer and how many of it.
    pub fn layers(self) -> &'static [(Layer, u8)] {
        use Layer as L;
        match self {
            Pop::Sparks => &[(L::Sparks, 18), (L::Flash, 1), (L::Dust, 1)],
            Pop::Dust => &[(L::Dust, 3), (L::Grit, 8)],
            Pop::Plume => &[(L::Plume, 8), (L::Grit, 12)],
            Pop::Muzzle => &[(L::Flash, 1), (L::GunSmoke, 2)],
            Pop::Explosion => &[
                (L::Flash, 1),
                (L::Fireball, 10),
                (L::Smoke, 8),
                (L::Dust, 8),
                (L::Sparks, 24),
            ],
            Pop::Splash => &[(L::Droplets, 10), (L::Ring, 1), (L::Mist, 2)],
            Pop::Blood => &[(L::BloodMist, 3), (L::BloodDrops, 8)],
            Pop::Leaves => &[(L::Leaves, 7), (L::Dust, 1)],
            Pop::Pickup => &[(L::Twinkle, 10), (L::Halo, 1)],
            Pop::Magic => &[(L::Mote, 24), (L::Halo, 1), (L::Twinkle, 6)],
            Pop::Fire => &[(L::Flame, 2)],
            Pop::Smoke => &[(L::Smoke, 1)],
        }
    }

    /// The light it gives off, if any.
    pub fn light(self) -> Option<Flash> {
        match self {
            Pop::Explosion => Some(Flash {
                lumens: 400_000.0,
                range: 30.0,
                secs: 0.45,
                color: [1.0, 0.62, 0.3],
            }),
            Pop::Muzzle => Some(Flash {
                lumens: 30_000.0,
                range: 8.0,
                secs: 0.07,
                color: [1.0, 0.75, 0.45],
            }),
            _ => None,
        }
    }
}

/// A light that flares and dies with an effect.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flash {
    /// At its brightest, `PointLight`'s lumens.
    pub lumens: f32,
    /// Metres.
    pub range: f32,
    pub secs: f32,
    /// Linear.
    pub color: [f32; 3],
}

macro_rules! layers {
    ($($(#[$doc:meta])* $name:ident),* $(,)?) => {
        /// One kind of particle an effect throws. Its name is what
        /// [`PopFx::tune`](crate::PopFx::tune) calls it.
        #[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
        pub enum Layer { $($(#[$doc])* $name),* }

        impl Layer {
            pub const ALL: &'static [Layer] = &[$(Layer::$name),*];

            pub fn name(self) -> &'static str {
                match self { $(Layer::$name => stringify!($name)),* }
            }
        }
    };
}

layers! {
    /// Hot streaks that cool from white to red and bounce once.
    Sparks,
    Flash,
    Dust,
    Grit,
    Plume,
    Droplets,
    /// A ring spreading flat on the water.
    Ring,
    Mist,
    Leaves,
    BloodMist,
    BloodDrops,
    Smoke,
    GunSmoke,
    Fireball,
    Flame,
    /// Little stars that pop up and fall.
    Twinkle,
    /// Soft points of light that drift up.
    Mote,
    /// A ring of light opening toward the camera.
    Halo,
}

impl Layer {
    /// The layer of this name, in any case.
    pub fn named(name: &str) -> Option<Layer> {
        Layer::ALL
            .iter()
            .copied()
            .find(|l| l.name().eq_ignore_ascii_case(name))
    }

    /// Light (drawn additively, unlit) or matter (lit and blended).
    pub fn glows(self) -> bool {
        matches!(
            self,
            Layer::Sparks
                | Layer::Flash
                | Layer::Fireball
                | Layer::Flame
                | Layer::Twinkle
                | Layer::Mote
                | Layer::Halo
        )
    }

    /// Its recipe as shipped.
    pub fn recipe(self) -> Recipe {
        const WATER: [f32; 3] = [0.72, 0.8, 0.86];
        let water = |a: f32| [WATER[0], WATER[1], WATER[2], a];
        let base = Recipe::BASE;
        match self {
            Layer::Sparks => Recipe {
                orient: Orient::Stretch,
                cell: cell::STREAK,
                speed: (3.0, 9.0),
                spray: 0.65,
                up: 0.8,
                gravity: 9.81,
                drag: 2.4,
                life: (0.16, 0.42),
                size: (0.006, 0.008),
                grow: 0.5,
                c0: [22.0, 13.0, 5.0, 1.0],
                c1: [2.2, 0.35, 0.05, 0.0],
                stretch: 0.016,
                bounce: true,
                ..base
            },
            Layer::Flash => Recipe {
                cell: cell::STAR,
                cells: 3,
                life: (0.05, 0.08),
                size: (0.06, 0.1),
                grow: 1.4,
                c0: [7.0, 5.5, 3.0, 1.0],
                c1: [1.5, 0.8, 0.3, 0.0],
                ..base
            },
            Layer::Dust => Recipe {
                cells: 3,
                speed: (0.4, 1.6),
                spray: 0.55,
                up: 0.2,
                gravity: -0.25,
                drag: 2.8,
                life: (0.8, 1.4),
                size: (0.05, 0.08),
                grow: 6.0,
                c0: [0.95, 0.95, 0.95, 0.4],
                c1: [1.05, 1.05, 1.05, 0.0],
                tinted: true,
                spin: 0.8,
                ..base
            },
            Layer::Grit => Recipe {
                cell: cell::SPECK,
                speed: (2.0, 4.5),
                spray: 0.6,
                up: 1.0,
                gravity: 9.81,
                drag: 0.6,
                life: (0.35, 0.7),
                size: (0.010, 0.014),
                grow: 0.8,
                c0: [0.55, 0.55, 0.55, 1.0],
                c1: [0.55, 0.55, 0.55, 0.7],
                tinted: true,
                bounce: true,
                ..base
            },
            Layer::Plume => Recipe {
                cells: 3,
                speed: (0.5, 2.0),
                spray: 0.5,
                up: 0.5,
                gravity: -0.12,
                drag: 2.2,
                life: (1.4, 2.4),
                size: (0.14, 0.24),
                grow: 4.0,
                c0: [0.95, 0.95, 0.95, 0.42],
                c1: [1.05, 1.05, 1.05, 0.0],
                tinted: true,
                spin: 0.4,
                ..base
            },
            Layer::Droplets => Recipe {
                cell: cell::DROPLET,
                speed: (1.5, 4.0),
                spray: 0.85,
                up: 1.5,
                gravity: 9.81,
                drag: 0.4,
                life: (0.45, 0.8),
                size: (0.02, 0.03),
                grow: 0.8,
                c0: water(0.85),
                c1: water(0.3),
                ..base
            },
            Layer::Ring => Recipe {
                orient: Orient::Flat,
                cell: cell::RING,
                life: (0.55, 0.7),
                size: (0.05, 0.06),
                grow: 10.0,
                c0: water(0.55),
                c1: water(0.0),
                ..base
            },
            Layer::Mist => Recipe {
                cells: 3,
                speed: (0.3, 0.9),
                spray: 0.9,
                gravity: -0.1,
                drag: 2.0,
                life: (0.5, 0.8),
                size: (0.08, 0.1),
                grow: 5.0,
                c0: water(0.35),
                c1: water(0.0),
                spin: 0.5,
                ..base
            },
            Layer::Leaves => Recipe {
                cell: cell::LEAF,
                speed: (1.0, 2.5),
                spray: 0.4,
                up: 1.0,
                gravity: 2.2,
                drag: 2.2,
                life: (0.9, 1.6),
                size: (0.03, 0.04),
                c0: [0.10, 0.20, 0.04, 1.0],
                c1: [0.10, 0.18, 0.04, 0.0],
                spin: 7.0,
                ..base
            },
            Layer::BloodMist => Recipe {
                cells: 3,
                speed: (0.5, 1.8),
                spray: 0.6,
                gravity: 0.6,
                drag: 4.0,
                life: (0.3, 0.5),
                size: (0.04, 0.06),
                grow: 5.0,
                c0: [0.20, 0.004, 0.004, 0.85],
                c1: [0.24, 0.01, 0.01, 0.0],
                spin: 1.0,
                ..base
            },
            Layer::BloodDrops => Recipe {
                cell: cell::DROPLET,
                speed: (1.5, 3.5),
                spray: 0.5,
                up: 0.8,
                gravity: 9.81,
                drag: 0.5,
                life: (0.35, 0.7),
                size: (0.010, 0.014),
                grow: 0.8,
                c0: [0.16, 0.002, 0.002, 1.0],
                c1: [0.16, 0.002, 0.002, 0.6],
                ..base
            },
            Layer::Smoke => Recipe {
                cell: cell::SMOKE,
                cells: 2,
                speed: (0.3, 1.0),
                spray: 0.8,
                gravity: -0.6,
                drag: 1.2,
                life: (2.5, 4.5),
                size: (0.3, 0.45),
                grow: 4.0,
                c0: [0.25, 0.24, 0.23, 0.55],
                c1: [0.35, 0.35, 0.35, 0.0],
                spin: 0.3,
                ..base
            },
            Layer::GunSmoke => Recipe {
                cell: cell::SMOKE,
                cells: 2,
                speed: (0.6, 1.6),
                spray: 0.85,
                gravity: -0.3,
                drag: 3.0,
                life: (0.6, 1.0),
                size: (0.04, 0.06),
                grow: 5.0,
                c0: [0.55, 0.55, 0.55, 0.28],
                c1: [0.6, 0.6, 0.6, 0.0],
                spin: 0.6,
                ..base
            },
            Layer::Fireball => Recipe {
                cell: cell::GLOW,
                speed: (1.0, 4.0),
                spray: 0.3,
                gravity: -1.0,
                drag: 3.0,
                life: (0.25, 0.5),
                size: (0.3, 0.45),
                grow: 3.0,
                c0: [14.0, 6.0, 1.5, 1.0],
                c1: [1.2, 0.2, 0.02, 0.0],
                spin: 0.5,
                ..base
            },
            Layer::Flame => Recipe {
                cell: cell::GLOW,
                speed: (0.2, 0.7),
                spray: 0.7,
                gravity: -2.5,
                drag: 1.0,
                life: (0.35, 0.7),
                size: (0.09, 0.14),
                grow: 0.25,
                c0: [3.2, 1.1, 0.22, 0.8],
                c1: [1.4, 0.12, 0.01, 0.0],
                ..base
            },
            Layer::Twinkle => Recipe {
                cell: cell::STAR,
                cells: 3,
                speed: (1.0, 2.4),
                spray: 0.45,
                up: 1.2,
                gravity: 5.0,
                drag: 1.5,
                life: (0.35, 0.75),
                size: (0.05, 0.09),
                grow: 0.2,
                c0: [5.0, 5.0, 5.0, 1.0],
                c1: [1.5, 1.5, 1.5, 0.0],
                tinted: true,
                spin: 5.0,
                ..base
            },
            Layer::Mote => Recipe {
                cell: cell::GLOW,
                speed: (0.6, 2.2),
                spray: 0.15,
                gravity: -1.4,
                drag: 2.6,
                life: (0.5, 1.1),
                size: (0.03, 0.06),
                grow: 0.3,
                c0: [5.0, 5.0, 5.0, 1.0],
                c1: [1.0, 1.0, 1.0, 0.0],
                tinted: true,
                ..base
            },
            Layer::Halo => Recipe {
                cell: cell::RING,
                life: (0.28, 0.34),
                size: (0.08, 0.08),
                grow: 7.0,
                c0: [3.0, 3.0, 3.0, 0.9],
                c1: [0.8, 0.8, 0.8, 0.0],
                tinted: true,
                ..base
            },
        }
    }
}
