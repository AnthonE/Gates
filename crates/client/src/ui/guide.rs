//! The first-hour guide: one card that names the next useful thing a new
//! player has not done yet, and the key that does it. It reads what the
//! player holds and has built ([`Seen`]), so it moves on by itself whatever
//! order things are done in, and it only ever says: nothing here decides
//! anything about the world.
//!
//! What a thing costs comes off the shard's own tables ([`Book`]). A shard
//! whose rows cannot walk a newcomer through the hour gets no guide.
//!
//! Every key is written as its default in brackets; `render/guide.rs` puts
//! the player's own in.

use protocol::ItemCatalog;
use sim_core::build::{
    BuildContent, MAT_TWIG, MAT_WOOD, SHAPE_DOORWAY, SHAPE_FLOOR, SHAPE_FOUNDATION, SHAPE_FRAME,
    SHAPE_ROOF, SHAPE_TRI_FLOOR, SHAPE_TRI_FOUNDATION, SHAPE_TRI_ROOF, SHAPE_WALL, SHAPE_WINDOW,
};
use sim_core::craft::{CraftContent, STATION_NONE};
use sim_core::gather::ItemStack;
use sim_core::limits::HOTBAR_SLOTS;

use super::arc::thousands;

/// The steps, in the order the card asks for them. The discriminant is the
/// step's bit in the settings file's `guide_done`, so append only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Step {
    Walk,
    Wood,
    Stone,
    Hatchet,
    Cloth,
    Bag,
    Plan,
    Foundation,
    Walls,
    Door,
    Lock,
    Upgrade,
    Hearth,
    Gate,
    Works,
    Give,
}

pub const STEPS: [Step; 16] = [
    Step::Walk,
    Step::Wood,
    Step::Stone,
    Step::Hatchet,
    Step::Cloth,
    Step::Bag,
    Step::Plan,
    Step::Foundation,
    Step::Walls,
    Step::Door,
    Step::Lock,
    Step::Upgrade,
    Step::Hearth,
    Step::Gate,
    Step::Works,
    Step::Give,
];

/// Every step's bit.
pub const ALL: u32 = (1 << STEPS.len()) - 1;
/// Set beside the steps when a player asked for the guide back: they are not
/// new, and it must not stand down for that.
pub const ASKED: u32 = 1 << 31;

/// Metres walked that count as knowing how.
const WALK_M: f32 = 20.0;
/// Upgraded pieces that count as knowing how: a one-room base's walls.
const GRADED: u32 = 4;

impl Step {
    pub fn bit(self) -> u32 {
        1 << self as u32
    }
}

pub fn finished(done: u32) -> bool {
    done & ALL == ALL
}

/// Where a thing the guide asks for is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Carried {
    #[default]
    No,
    /// In the crafting queue.
    Making,
    /// In the pack, where no key reaches it.
    Pack,
    /// On the belt, by the key that holds it (1 to 6).
    Belt(u8),
    /// In the hand.
    Held,
}

impl Carried {
    /// Paid for, whether or not it is made yet.
    pub fn got(self) -> bool {
        self != Carried::No
    }

    /// What has to be pressed before a left click means this thing.
    fn grab(self) -> String {
        match self {
            Carried::Belt(n) => format!("Press [{n}] to hold it, then left click"),
            Carried::Pack => "Drag it onto your belt in [TAB], hold it, then left click".into(),
            _ => "Left click".into(),
        }
    }
}

/// What this player has built, as far as the client saw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Base {
    pub foundations: u32,
    pub tri_foundations: u32,
    pub walls: u32,
    pub doorways: u32,
    pub tops: u32,
    /// Pieces upgraded past twig.
    pub graded: u32,
    pub doors: u32,
    pub locked: u32,
    pub hearths: u32,
}

impl Base {
    pub fn piece(&mut self, shape: u8, material: u8) {
        match shape {
            SHAPE_FOUNDATION => self.foundations += 1,
            SHAPE_TRI_FOUNDATION => self.tri_foundations += 1,
            SHAPE_WALL | SHAPE_WINDOW => self.walls += 1,
            // A wall frame takes the double doors.
            SHAPE_DOORWAY | SHAPE_FRAME => self.doorways += 1,
            SHAPE_FLOOR | SHAPE_TRI_FLOOR | SHAPE_ROOF | SHAPE_TRI_ROOF => self.tops += 1,
            _ => {}
        }
        if material != MAT_TWIG {
            self.graded += 1;
        }
    }

    pub fn door(&mut self, has_lock: bool) {
        self.doors += 1;
        self.locked += has_lock as u32;
    }

    fn floored(&self) -> bool {
        self.foundations + self.tri_foundations > 0
    }

    /// The walls a room on this ground takes beside its doorway.
    fn walls_wanted(&self) -> u32 {
        if self.foundations == 0 && self.tri_foundations > 0 {
            2
        } else {
            3
        }
    }

    fn walled(&self) -> bool {
        self.walls >= self.walls_wanted() && self.doorways > 0 && self.tops > 0
    }

    /// What the room still lacks, in words.
    fn missing(&self) -> String {
        let mut out = Vec::new();
        match self.walls_wanted().saturating_sub(self.walls) {
            0 => {}
            1 => out.push("a wall".to_string()),
            n => out.push(format!("{n} walls")),
        }
        if self.doorways == 0 {
            out.push("a doorway".into());
        }
        if self.tops == 0 {
            out.push("a floor on top".into());
        }
        listed(&out)
    }
}

/// Everything the guide reads, once a tick of its own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen {
    pub walked_m: f32,
    pub wood: u32,
    pub stone: u32,
    pub cloth: u32,
    pub hatchet: Carried,
    pub bag: Carried,
    pub plan: Carried,
    pub door: Carried,
    pub lock: Carried,
    pub hearth: Carried,
    /// Sleeping bags standing.
    pub bags: usize,
    pub base: Base,
    /// The shard names this player on a hearth's crew. It says so only every
    /// ten seconds, and not at all from outside the claim.
    pub crewed: bool,
    /// Metres and compass point to THE GATE; `None` on an island without it.
    pub gate: Option<(f32, &'static str)>,
    pub gate_known: bool,
    pub has_works: bool,
    pub island_opened: bool,
    /// The open work to name and what it takes.
    pub work: Option<(String, String)>,
    pub given: bool,
    /// Night, and no light burning in the hand.
    pub dark: bool,
    pub torch: Carried,
    pub thirsty: bool,
    pub hungry: bool,
    /// Metres and compass point to the pack left by the last death.
    pub dropped: Option<(f32, &'static str)>,
}

/// One thing the guide has the player craft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Make {
    /// The recipe the crafting page opens on.
    pub recipe: u16,
    pub output: u16,
    /// `200 wood and 100 stone`.
    pub cost: String,
    /// The wood half of it, for the bar.
    pub wood: u32,
}

/// The shard's own numbers and indices for what the guide names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Book {
    pub wood: u16,
    pub stone: u16,
    pub cloth: u16,
    pub torch: Option<u16>,
    /// Every item that fells a tree at least as well as the stone hatchet.
    pub choppers: Vec<u16>,
    pub doors: Vec<u16>,
    pub locks: Vec<u16>,
    pub hatchet: Make,
    pub bag: Make,
    pub plan: Make,
    pub door: Make,
    pub lock: Make,
    pub hearth: Make,
    pub hatchet_stone: u32,
    pub bag_cloth: u32,
    /// A foundation, a wall, and that wall's step up to wood.
    pub foundation_wood: u32,
    pub wall_wood: u32,
    pub upgrade_wood: u32,
}

impl Book {
    /// Read it off the tables a join drips, or `None` while a row is missing
    /// or on a shard where one of these cannot be made by hand from the start.
    pub fn read(
        recipes: &CraftContent,
        pieces: &BuildContent,
        catalog: &ItemCatalog,
    ) -> Option<Book> {
        let items: Vec<String> = (0..catalog.count as usize)
            .map(|i| {
                let name = core::str::from_utf8(catalog.name(i)).unwrap_or("");
                super::icons::stem(name)
            })
            .collect();
        let item = |stem: &str| items.iter().position(|s| s == stem).map(|i| i as u16);
        let every = |want: &dyn Fn(&str) -> bool| -> Vec<u16> {
            (0..items.len())
                .filter(|&i| want(&items[i]))
                .map(|i| i as u16)
                .collect()
        };
        let (wood, stone, cloth) = (item("wood")?, item("stone")?, item("cloth")?);
        let units = |recipe: u16, of: u16| -> u32 {
            let def = &recipes.recipes[recipe as usize];
            def.inputs[..def.n_inputs as usize]
                .iter()
                .filter(|(i, _)| *i == of)
                .map(|(_, n)| *n as u32)
                .sum()
        };
        let make = |stem: &str| -> Option<Make> {
            let output = item(stem)?;
            let recipe = recipes.recipes[..recipes.recipe_count as usize]
                .iter()
                .position(|r| r.output == output && r.out_count > 0)?;
            let def = &recipes.recipes[recipe];
            if def.station != STATION_NONE
                || def.blueprint
                || def.unlock != sim_core::works::NO_UNLOCK
            {
                return None;
            }
            let cost: Vec<String> = def.inputs[..def.n_inputs as usize]
                .iter()
                .map(|(i, n)| {
                    let name = super::craft::item_label(catalog, *i).to_lowercase();
                    format!("{} {name}", thousands(*n as u32))
                })
                .collect();
            Some(Make {
                recipe: recipe as u16,
                output,
                cost: listed(&cost),
                wood: units(recipe as u16, wood),
            })
        };
        let piece_wood = |shape: u8, material: u8| -> Option<u32> {
            let def = pieces.pieces[..pieces.piece_count as usize]
                .iter()
                .find(|p| p.shape == shape && p.material == material)?;
            Some(
                def.costs[..def.n_costs as usize]
                    .iter()
                    .filter(|(i, _)| *i == wood)
                    .map(|(_, n)| *n as u32)
                    .sum(),
            )
        };
        let (hatchet, bag) = (make("stone_hatchet")?, make("sleeping_bag")?);
        Some(Book {
            wood,
            stone,
            cloth,
            torch: item("torch"),
            choppers: every(&|s| s.ends_with("hatchet") || s.ends_with("_axe")),
            doors: every(&|s| {
                s == "wooden_door" || s == "metal_door" || s.ends_with("_double_door")
            }),
            locks: every(&|s| s == "key_lock" || s == "code_lock"),
            hatchet_stone: units(hatchet.recipe, stone),
            bag_cloth: units(bag.recipe, cloth),
            hatchet,
            bag,
            plan: make("building_plan")?,
            door: make("wooden_door")?,
            lock: make("key_lock")?,
            hearth: make("hearth")?,
            foundation_wood: piece_wood(SHAPE_FOUNDATION, MAT_TWIG)?,
            wall_wood: piece_wood(SHAPE_WALL, MAT_TWIG)?,
            upgrade_wood: piece_wood(SHAPE_WALL, MAT_WOOD)?,
        })
    }
}

/// Where the first of `items` in the pack is: the hand first, then the belt,
/// then the rest, then the crafting queue.
pub fn carried(items: &[u16], inv: &[ItemStack], sel: u8, making: bool) -> Carried {
    let is = |s: &ItemStack| s.count > 0 && items.contains(&s.item);
    if inv.get(sel as usize).is_some_and(is) {
        return Carried::Held;
    }
    match inv.iter().position(is) {
        Some(i) if i < HOTBAR_SLOTS => Carried::Belt(i as u8 + 1),
        Some(_) => Carried::Pack,
        None if making => Carried::Making,
        None => Carried::No,
    }
}

/// Latch every step `seen` shows done, in any order, with what each implies
/// about the ones before it. A bit once set stays set.
pub fn advance(done: u32, seen: &Seen, book: &Book) -> u32 {
    let b = &seen.base;
    let hatchet = seen.hatchet.got();
    let bag = seen.bag.got() || seen.bags > 0;
    let met = |step: Step| match step {
        Step::Walk => seen.walked_m >= WALK_M,
        Step::Wood => hatchet || seen.wood >= book.hatchet.wood,
        Step::Stone => hatchet || seen.stone >= book.hatchet_stone,
        Step::Hatchet => seen.hatchet == Carried::Held,
        Step::Cloth => bag || seen.cloth >= book.bag_cloth,
        Step::Bag => seen.bags > 0,
        Step::Plan => b.floored() || (seen.plan.got() && seen.plan != Carried::Making),
        Step::Foundation => b.floored(),
        Step::Walls => b.walled(),
        Step::Door => b.doors > 0,
        Step::Lock => b.locked > 0,
        Step::Upgrade => b.graded >= GRADED,
        Step::Hearth => b.hearths > 0 || seen.crewed,
        Step::Gate => seen.gate_known,
        Step::Works => seen.island_opened || seen.given,
        Step::Give => seen.given,
    };
    STEPS
        .iter()
        .filter(|s| met(**s))
        .fold(done, |d, s| d | s.bit())
}

/// The step the card asks for: the lowest not done that this island has. A
/// work to give to waits until one is open.
pub fn current(done: u32, seen: &Seen) -> Option<Step> {
    STEPS.into_iter().find(|s| {
        done & s.bit() == 0
            && match s {
                Step::Gate => seen.gate.is_some(),
                Step::Works => seen.has_works,
                Step::Give => seen.work.is_some(),
                _ => true,
            }
    })
}

/// The recipe the crafting page should open on: what the step is making, or
/// getting the materials for, until it is made or on its way.
pub fn wants(done: u32, seen: &Seen, book: &Book) -> Option<u16> {
    let (have, make) = match current(done, seen)? {
        Step::Walk | Step::Wood | Step::Stone | Step::Hatchet => (seen.hatchet, &book.hatchet),
        Step::Cloth | Step::Bag => (seen.bag, &book.bag),
        Step::Plan => (seen.plan, &book.plan),
        Step::Door => (seen.door, &book.door),
        Step::Lock => (seen.lock, &book.lock),
        Step::Hearth => (seen.hearth, &book.hearth),
        _ => return None,
    };
    (!have.got()).then_some(make.recipe)
}

/// What the card says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    /// The step's place in the list, from 1; 0 for a word that is not a step.
    pub n: usize,
    pub title: String,
    pub how: String,
    /// The bar under it, per mille.
    pub bar_pm: Option<u32>,
}

impl Line {
    fn aside(title: &str, how: impl Into<String>) -> Line {
        Line {
            title: title.into(),
            how: how.into(),
            ..Line::default()
        }
    }

    /// `FIRST HOUR  ·  4 / 16`.
    pub fn eyebrow(&self) -> String {
        if self.n == 0 {
            "FIRST HOUR".into()
        } else {
            format!("FIRST HOUR  ·  {} / {}", self.n, STEPS.len())
        }
    }
}

/// The card's last word, once everything is done.
pub fn end() -> Line {
    Line::aside("THAT IS THE START", "The rest is yours.")
}

/// The card now: something that will not wait if there is one, else the step.
pub fn line(done: u32, seen: &Seen, book: &Book) -> Option<Line> {
    if finished(done) {
        return None;
    }
    aside(seen).or_else(|| current(done, seen).map(|s| step_line(s, seen, book)))
}

/// What is worth saying before the next step. Never moves the guide on.
fn aside(seen: &Seen) -> Option<Line> {
    if seen.thirsty {
        return Some(Line::aside(
            "DRINK",
            "Stand at a lake and press [H]. The sea works too, and costs blood.",
        ));
    }
    if seen.hungry {
        return Some(Line::aside(
            "EAT",
            "Drag food onto your belt in [TAB], then press that slot's number to eat it. \
             [E] picks berries and mushrooms.",
        ));
    }
    if let Some((m, point)) = seen.dropped {
        return Some(Line::aside(
            "YOUR PACK IS WHERE YOU FELL",
            format!(
                "{} {point}: follow the skull on the compass. It lasts five minutes or more.",
                far(m)
            ),
        ));
    }
    if seen.dark {
        let how = match seen.torch {
            Carried::Held => "[F] lights the torch in your hand.".to_string(),
            Carried::Belt(n) => format!("[{n}] holds your torch and [F] lights it."),
            Carried::Pack => {
                "Your torch is in your pack: drag it onto your belt in [TAB], then [F].".into()
            }
            _ => return None,
        };
        return Some(Line::aside("IT IS DARK", how));
    }
    None
}

fn step_line(step: Step, seen: &Seen, book: &Book) -> Line {
    let (title, how, bar_pm) = match step {
        Step::Walk => (
            "WALK INLAND".into(),
            "[W] [A] [S] [D] walks, [SHIFT] runs. Trees stand just off the sand.".into(),
            None,
        ),
        Step::Wood => (
            format!("GET {} WOOD", thousands(book.hatchet.wood)),
            if seen.wood == 0 {
                "Face a tree and hold the left mouse button. The bat in your hand will do.".into()
            } else {
                "Swing from the side that shows the cross and the tree falls faster.".into()
            },
            Some(pm(seen.wood, book.hatchet.wood)),
        ),
        Step::Stone => (
            format!("GET {} STONE", thousands(book.hatchet_stone)),
            "Hit a boulder that reads MINE STONE. [E] picks up loose stone.".into(),
            Some(pm(seen.stone, book.hatchet_stone)),
        ),
        Step::Hatchet => match seen.hatchet {
            Carried::Pack | Carried::Belt(_) => (
                "HOLD THE HATCHET".into(),
                match seen.hatchet {
                    Carried::Belt(n) => {
                        format!("It is on your belt: press [{n}]. It takes more from a tree than the bat.")
                    }
                    _ => "Drag it onto your belt in [TAB], then press that slot's number.".into(),
                },
                None,
            ),
            c => (
                "MAKE A STONE HATCHET".into(),
                making(c, &book.hatchet, seen, "[Q] opens crafting. Press CRAFT"),
                None,
            ),
        },
        Step::Cloth => (
            format!("GET {} CLOTH", thousands(book.bag_cloth)),
            "Hemp is a leafy green plant, shoulder high. [E] picks it.".into(),
            Some(pm(seen.cloth, book.bag_cloth)),
        ),
        Step::Bag => placed(
            seen.bag,
            &book.bag,
            seen,
            ("MAKE A SLEEPING BAG", "PUT THE SLEEPING BAG DOWN"),
            "[Q], then CRAFT",
            "the ground. Die, and you can wake there.",
        ),
        Step::Plan => (
            "MAKE A BUILDING PLAN".into(),
            making(seen.plan, &book.plan, seen, "[Q], then CRAFT"),
            short(seen.plan, seen, &book.plan),
        ),
        Step::Foundation => (
            "PUT A FOUNDATION DOWN".into(),
            poor(seen.wood, book.foundation_wood, "A foundation").unwrap_or_else(|| {
                "Hold the plan, look at the ground, left click. If the outline is red, the \
                 bottom of the screen says why."
                    .into()
            }),
            None,
        ),
        Step::Walls => (
            "WALL IT IN".into(),
            poor(seen.wood, book.wall_wood, "A wall").unwrap_or_else(|| {
                format!(
                    "Hold the plan and the right mouse button to pick a shape. Still to go: {}.",
                    seen.base.missing()
                )
            }),
            None,
        ),
        Step::Door => placed(
            seen.door,
            &book.door,
            seen,
            ("MAKE A DOOR", "HANG THE DOOR"),
            "[Q], Wooden Door, CRAFT",
            "the doorway.",
        ),
        Step::Lock => placed(
            seen.lock,
            &book.lock,
            seen,
            ("MAKE A LOCK", "LOCK THE DOOR"),
            "Without one the door opens for anybody. [Q], Key Lock, CRAFT",
            "the door. Without a lock it opens for anybody.",
        ),
        Step::Upgrade => (
            "TURN THE TWIG TO WOOD".into(),
            poor(seen.wood, book.upgrade_wood, "A wooden wall").unwrap_or_else(|| {
                format!(
                    "Twig rots away within the hour. [U] turns the wall you look at to wood, or to the \
                     last grade picked on a hammer's wheel. Wood takes {}.",
                    thousands(book.upgrade_wood)
                )
            }),
            Some(pm(seen.base.graded, GRADED)),
        ),
        Step::Hearth => placed(
            seen.hearth,
            &book.hearth,
            seen,
            ("MAKE A HEARTH", "PUT THE HEARTH INSIDE"),
            "It claims the ground and, fed, stops the rot. [Q], Hearth, CRAFT",
            "the floor. It claims the ground, and wood fed to it with [E] stops the rot.",
        ),
        Step::Gate => (
            "WALK TO THE GATE".into(),
            match seen.gate {
                Some((m, point)) => format!(
                    "{} {point}; hold [G] for the map. Safe ground: no weapons, no killing. \
                     Reach it once and you can wake there.",
                    far(m)
                ),
                None => String::new(),
            },
            None,
        ),
        Step::Works => (
            "SEE THE WORKS".into(),
            "[O] shows them. The whole server is switching them back on.".into(),
            None,
        ),
        Step::Give => {
            let (name, takes) = seen.work.clone().unwrap_or_default();
            (
                format!("GIVE TO {name}"),
                format!(
                    "It takes {takes}: [E] at its terminal. What it lights is lit for everybody."
                ),
                None,
            )
        }
    };
    Line {
        n: step as usize + 1,
        title,
        how,
        bar_pm,
    }
}

/// A step that makes a thing and then puts it down.
fn placed(
    c: Carried,
    make: &Make,
    seen: &Seen,
    (craft, put): (&str, &str),
    how: &str,
    on: &str,
) -> (String, String, Option<u32>) {
    match c {
        Carried::No | Carried::Making => (
            craft.into(),
            making(c, make, seen, how),
            short(c, seen, make),
        ),
        _ => (put.into(), format!("{} {on}", c.grab()), None),
    }
}

/// How to craft it: the keys and the cost, or that it is on its way.
fn making(c: Carried, make: &Make, seen: &Seen, how: &str) -> String {
    match c {
        Carried::Making => "It is being made. You can walk while it finishes.".into(),
        _ if seen.wood < make.wood => format!(
            "{how}. It takes {}, and you have {} wood.",
            make.cost,
            thousands(seen.wood)
        ),
        _ => format!("{how}. It takes {}.", make.cost),
    }
}

/// The bar for the wood a craft still wants, gone once it is all there.
fn short(c: Carried, seen: &Seen, make: &Make) -> Option<u32> {
    (c == Carried::No && seen.wood < make.wood).then(|| pm(seen.wood, make.wood))
}

/// What a piece costs, said only to a player who cannot pay for it.
fn poor(wood: u32, need: u32, what: &str) -> Option<String> {
    (wood < need).then(|| {
        format!(
            "{what} takes {} wood and you have {}. Trees have more.",
            thousands(need),
            thousands(wood)
        )
    })
}

fn pm(have: u32, need: u32) -> u32 {
    (have as u64 * 1000 / need.max(1) as u64).min(1000) as u32
}

/// `1.6 km`, `340 m`.
fn far(m: f32) -> String {
    if m >= 1000.0 {
        format!("{:.1} km", m / 1000.0)
    } else {
        format!("{} m", (m / 10.0).round() as u32 * 10)
    }
}

/// `a, b and c`.
pub fn listed(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
    }
}

/// Whether a meter is down to its last tenth. A maximum of zero is no
/// reading yet.
pub fn low(have: u16, max: u16) -> bool {
    max > 0 && (have as u32) * 10 < max as u32
}

/// What else has the player's attention, any of which quiets the card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Quiet {
    pub off: bool,
    pub watching: bool,
    /// Dead, or down.
    pub down: bool,
    /// Any page, chat, map or menu.
    pub busy: bool,
    pub streamer: bool,
}

impl Quiet {
    pub fn any(self) -> bool {
        self.off || self.watching || self.down || self.busy || self.streamer
    }
}

/// `--guide-step N`: step `N` from 1, then the four asides and the last word,
/// each with a player half way through it.
pub const STAGES: usize = STEPS.len() + 5;

/// The card `--guide-step n` draws.
pub fn stage(n: usize, book: &Book) -> Option<Line> {
    let mut seen = Seen {
        wood: 120,
        stone: 50,
        cloth: 10,
        base: Base {
            foundations: 1,
            walls: 1,
            graded: 2,
            ..Base::default()
        },
        gate: Some((1640.0, "NE")),
        has_works: true,
        work: Some((
            "THE CRUCIBLE".into(),
            "stone, metal ore and charcoal".into(),
        )),
        torch: Carried::Belt(2),
        ..Seen::default()
    };
    if let Some(step) = n.checked_sub(1).and_then(|i| STEPS.get(i)) {
        return Some(step_line(*step, &seen, book));
    }
    match n.checked_sub(STEPS.len())? {
        1 => seen.thirsty = true,
        2 => seen.hungry = true,
        3 => seen.dropped = Some((240.0, "SW")),
        4 => seen.dark = true,
        5 => return Some(end()),
        _ => return None,
    }
    aside(&seen)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `content/` through the shard's own loader and bakes: what a join drips.
    fn tables() -> (Box<CraftContent>, Box<BuildContent>, Box<ItemCatalog>) {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        let content = content::Content::load_dir(&dir).expect("content/ loads");
        let mut cat = Box::new(ItemCatalog::EMPTY);
        for item in &content.items {
            let i = content.item_index(&item.id).expect("own id resolves");
            cat.set(
                i as usize,
                item.name.as_bytes(),
                protocol::ItemRow::default(),
            )
            .expect("a legal row");
        }
        cat.count = content.items.len() as u16;
        (
            Box::new(content.bake_craft().expect("recipes bake")),
            Box::new(content.bake_building().expect("pieces bake")),
            cat,
        )
    }

    fn book() -> Book {
        let (recipes, pieces, cat) = tables();
        Book::read(&recipes, &pieces, &cat).expect("the shipped content walks the whole hour")
    }

    fn ready() -> Seen {
        Seen {
            gate: Some((1640.0, "NE")),
            has_works: true,
            work: Some(("THE CRUCIBLE".into(), "stone".into())),
            ..Seen::default()
        }
    }

    #[test]
    fn the_shipped_content_has_every_thing_the_guide_names() {
        let b = book();
        // What a blow from the starting bat pays for must be what is asked.
        assert_eq!(b.hatchet.cost, "200 wood and 100 stone");
        assert_eq!(b.hatchet.wood, 200);
        assert_eq!((b.hatchet_stone, b.bag_cloth), (100, 30));
        assert_eq!(b.hearth.cost, "1,000 wood");
        assert_eq!(
            (b.foundation_wood, b.wall_wood, b.upgrade_wood),
            (50, 50, 200)
        );
        assert!(b.torch.is_some());
        assert!(b.choppers.contains(&b.hatchet.output) && b.choppers.len() >= 2);
        assert!(b.doors.contains(&b.door.output) && b.locks.contains(&b.lock.output));
    }

    /// A shard that gates one of them behind a bench or a blueprint cannot be
    /// walked through, and gets no guide rather than a wrong one.
    #[test]
    fn a_gated_recipe_means_no_guide() {
        let (recipes, pieces, cat) = tables();
        let b = Book::read(&recipes, &pieces, &cat).unwrap();
        let mut gated = recipes.clone();
        gated.recipes[b.lock.recipe as usize].blueprint = true;
        assert!(Book::read(&gated, &pieces, &cat).is_none());
        let mut benched = recipes.clone();
        benched.recipes[b.hearth.recipe as usize].station = 1;
        assert!(Book::read(&benched, &pieces, &cat).is_none());
        assert!(Book::read(&CraftContent::EMPTY, &pieces, &cat).is_none());
    }

    /// Up the ladder one thing at a time: the card names each step in turn,
    /// and nothing it asks for is skipped.
    #[test]
    fn a_newcomer_walks_the_whole_ladder() {
        let b = book();
        let mut s = ready();
        let mut done = 0;
        type Act = fn(&mut Seen);
        let acts: [(Step, Act); 16] = [
            (Step::Walk, |s| s.walked_m = 21.0),
            (Step::Wood, |s| s.wood = 200),
            (Step::Stone, |s| s.stone = 100),
            (Step::Hatchet, |s| s.hatchet = Carried::Held),
            (Step::Cloth, |s| s.cloth = 30),
            (Step::Bag, |s| s.bags = 1),
            (Step::Plan, |s| s.plan = Carried::Belt(3)),
            (Step::Foundation, |s| {
                s.base.piece(SHAPE_FOUNDATION, MAT_TWIG)
            }),
            (Step::Walls, |s| {
                for shape in [
                    SHAPE_WALL,
                    SHAPE_WALL,
                    SHAPE_WALL,
                    SHAPE_DOORWAY,
                    SHAPE_FLOOR,
                ] {
                    s.base.piece(shape, MAT_TWIG);
                }
            }),
            (Step::Door, |s| s.base.doors = 1),
            (Step::Lock, |s| s.base.locked = 1),
            (Step::Upgrade, |s| s.base.graded = 4),
            (Step::Hearth, |s| s.base.hearths = 1),
            (Step::Gate, |s| s.gate_known = true),
            (Step::Works, |s| s.island_opened = true),
            (Step::Give, |s| s.given = true),
        ];
        for (i, (step, act)) in acts.into_iter().enumerate() {
            done = advance(done, &s, &b);
            assert_eq!(current(done, &s), Some(step));
            let l = line(done, &s, &b).unwrap();
            assert_eq!(l.eyebrow(), format!("FIRST HOUR  ·  {} / 16", i + 1));
            act(&mut s);
        }
        done = advance(done, &s, &b);
        assert!(finished(done));
        assert_eq!(line(done, &s, &b), None);
        // Spent, looted, burnt down: what was done stays done.
        assert_eq!(advance(done, &ready(), &b), done);
    }

    #[test]
    fn steps_done_out_of_order_count_and_imply_the_ones_before() {
        let b = book();
        // A friend's hatchet: the wood and stone behind it are not asked for.
        let mut s = ready();
        s.hatchet = Carried::Belt(4);
        let d = advance(0, &s, &b);
        assert_eq!(d, Step::Wood.bit() | Step::Stone.bit());
        s.walked_m = 30.0;
        let l = line(advance(d, &s, &b), &s, &b).unwrap();
        assert!(
            l.title == "HOLD THE HATCHET" && l.how.contains("[4]"),
            "{l:?}"
        );
        // The stone a craft in the queue has eaten is still paid.
        s.hatchet = Carried::Making;
        assert_eq!(advance(0, &s, &b) & Step::Stone.bit(), Step::Stone.bit());

        let mut s = ready();
        s.bags = 1;
        s.base.piece(SHAPE_FOUNDATION, MAT_TWIG);
        let d = advance(0, &s, &b);
        assert_eq!(
            d,
            Step::Cloth.bit() | Step::Bag.bit() | Step::Plan.bit() | Step::Foundation.bit()
        );
        // A plan still in the queue is not a plan.
        let mut s = ready();
        s.plan = Carried::Making;
        assert_eq!(advance(0, &s, &b), 0);
    }

    #[test]
    fn a_room_on_a_triangle_takes_two_walls() {
        let mut base = Base::default();
        base.piece(SHAPE_TRI_FOUNDATION, MAT_TWIG);
        base.piece(SHAPE_WALL, MAT_TWIG);
        assert_eq!(base.missing(), "a wall, a doorway and a floor on top");
        base.piece(SHAPE_WALL, MAT_WOOD);
        base.piece(SHAPE_DOORWAY, MAT_WOOD);
        base.piece(SHAPE_TRI_ROOF, MAT_TWIG);
        assert!(base.walled());
        assert_eq!(base.graded, 2);
        base.piece(SHAPE_FOUNDATION, MAT_TWIG);
        assert_eq!(base.missing(), "a wall", "a square room takes three");
        // Closed by a wall frame for double doors, it is as much a room.
        base.doorways = 0;
        base.piece(SHAPE_FRAME, MAT_TWIG);
        assert_eq!(base.missing(), "a wall");
    }

    /// A step this island cannot ask for is passed over, and one it cannot
    /// ask for yet leaves the card quiet rather than finished.
    #[test]
    fn an_island_without_a_gate_or_an_open_work_skips_them() {
        let b = book();
        let mut s = ready();
        let upto = |s: Step| s.bit() - 1;
        s.gate = None;
        assert_eq!(current(upto(Step::Gate), &s), Some(Step::Works));
        s.work = None;
        let d = upto(Step::Give);
        assert_eq!(line(d, &s, &b), None);
        assert!(!finished(d), "it comes back when a work opens");
        s.has_works = false;
        assert_eq!(current(upto(Step::Gate), &s), None);
    }

    #[test]
    fn what_will_not_wait_is_said_first_and_moves_nothing() {
        let b = book();
        let mut s = ready();
        s.dark = true;
        assert_eq!(line(0, &s, &b).unwrap().title, "WALK INLAND", "no torch");
        s.torch = Carried::Belt(2);
        let l = line(0, &s, &b).unwrap();
        assert!(l.how.contains("[2]") && l.how.contains("[F]"));
        assert_eq!(l.eyebrow(), "FIRST HOUR");
        s.dropped = Some((240.0, "SW"));
        assert!(line(0, &s, &b).unwrap().how.starts_with("240 m SW"));
        s.hungry = true;
        assert_eq!(line(0, &s, &b).unwrap().title, "EAT");
        s.thirsty = true;
        assert_eq!(line(0, &s, &b).unwrap().title, "DRINK");
        assert_eq!(advance(0, &s, &b), 0);
        assert_eq!(line(ALL, &s, &b), None, "a finished guide stays quiet");
        assert!(low(24, 250) && !low(25, 250) && !low(0, 0));
    }

    /// A belt key eats food and never holds it (`hold::eats_on_key`), so a
    /// click would swing whatever is in the hand.
    #[test]
    fn a_hungry_player_is_told_the_key_that_eats() {
        let s = Seen {
            hungry: true,
            ..ready()
        };
        let how = line(0, &s, &book()).unwrap().how;
        assert!(how.contains("number to eat") && !how.contains("click"));
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        let content = content::Content::load_dir(&dir).unwrap();
        let bites = content.bake_survival().unwrap();
        let mut cat = ItemCatalog::EMPTY;
        let mut foods = 0;
        for (i, bite) in bites.consumable[..content.items.len()].iter().enumerate() {
            if bite.food == 0 {
                continue;
            }
            let row = protocol::ItemRow {
                food: bite.food,
                use_ticks: bite.use_ticks,
                ..protocol::ItemRow::default()
            };
            cat.set(i, content.items[i].name.as_bytes(), row).unwrap();
            let one = ItemStack {
                item: i as u16,
                count: 1,
                ..ItemStack::EMPTY
            };
            assert!(crate::ui::hold::eats_on_key(&cat, one), "item {i}");
            foods += 1;
        }
        assert!(foods > 0);
    }

    #[test]
    fn the_crafting_page_opens_on_what_the_step_needs() {
        let b = book();
        let mut s = ready();
        let at = |s: Step| s.bit() - 1;
        assert_eq!(wants(at(Step::Wood), &s, &b), Some(b.hatchet.recipe));
        assert_eq!(wants(at(Step::Foundation), &s, &b), None, "nothing to make");
        assert_eq!(wants(at(Step::Hatchet), &s, &b), Some(b.hatchet.recipe));
        assert_eq!(wants(at(Step::Hearth), &s, &b), Some(b.hearth.recipe));
        s.hatchet = Carried::Making;
        assert_eq!(wants(at(Step::Hatchet), &s, &b), None, "already queued");
        s.lock = Carried::Pack;
        assert_eq!(wants(at(Step::Lock), &s, &b), None, "already made");
    }

    #[test]
    fn a_player_short_of_wood_is_told_what_it_takes() {
        let b = book();
        let mut s = ready();
        s.wood = 40;
        let at = |s: Step| s.bit() - 1;
        let l = line(at(Step::Walls), &s, &b).unwrap();
        assert!(l.how.contains("50 wood and you have 40"), "{l:?}");
        let l = line(at(Step::Hearth), &s, &b).unwrap();
        assert!(l.how.contains("1,000 wood, and you have 40"), "{l:?}");
        assert_eq!(l.bar_pm, Some(40));
    }

    #[test]
    fn carried_finds_the_hand_then_the_belt_then_the_pack() {
        let one = |item| ItemStack {
            item,
            count: 1,
            ..ItemStack::EMPTY
        };
        let mut inv = [ItemStack::EMPTY; HOTBAR_SLOTS + 4];
        // Item 0 is real, and every empty slot reads as it.
        assert_eq!(carried(&[0], &inv, 0, false), Carried::No);
        assert_eq!(carried(&[0], &inv, 0, true), Carried::Making);
        inv[HOTBAR_SLOTS + 1] = one(7);
        assert_eq!(carried(&[7, 9], &inv, 0, true), Carried::Pack);
        inv[2] = one(9);
        assert_eq!(carried(&[7, 9], &inv, 0, false), Carried::Belt(3));
        assert_eq!(carried(&[7, 9], &inv, 2, false), Carried::Held);
    }

    #[test]
    fn anything_else_on_screen_quiets_the_card() {
        assert!(!Quiet::default().any());
        for q in [
            Quiet {
                off: true,
                ..Quiet::default()
            },
            Quiet {
                watching: true,
                ..Quiet::default()
            },
            Quiet {
                down: true,
                ..Quiet::default()
            },
            Quiet {
                busy: true,
                ..Quiet::default()
            },
            Quiet {
                streamer: true,
                ..Quiet::default()
            },
        ] {
            assert!(q.any(), "{q:?}");
        }
    }

    /// Every card fits its three lines, and a key is always in brackets, or a
    /// rebound one would be named wrong.
    #[test]
    fn the_words_fit_and_name_their_keys() {
        let b = book();
        let mut all: Vec<Line> = (1..=STAGES).map(|n| stage(n, &b).unwrap()).collect();
        assert_eq!(stage(0, &b), None);
        assert_eq!(stage(STAGES + 1, &b), None);
        for wood in [0, 90, 5000] {
            for c in [
                Carried::No,
                Carried::Making,
                Carried::Pack,
                Carried::Belt(4),
                Carried::Held,
            ] {
                let s = Seen {
                    wood,
                    hatchet: c,
                    bag: c,
                    plan: c,
                    door: c,
                    lock: c,
                    hearth: c,
                    work: Some((
                        "THE ANCIENT LAMPWORK".into(),
                        "metal fragments, low grade fuel and charcoal".into(),
                    )),
                    ..ready()
                };
                all.extend(STEPS.iter().map(|st| step_line(*st, &s, &b)));
            }
        }
        for l in &all {
            assert!(!l.title.is_empty() && !l.how.is_empty());
            assert!(l.title.chars().count() <= 32, "{l:?}");
            assert!(
                l.how.chars().count() <= 140,
                "{} {l:?}",
                l.how.chars().count()
            );
            let bare = l
                .how
                .split('[')
                .map(|p| p.split_once(']').map_or(p, |x| x.1));
            for word in bare.flat_map(|p| p.split(|c: char| !c.is_ascii_alphanumeric())) {
                assert!(
                    !matches!(
                        word,
                        "F" | "E" | "Q" | "G" | "H" | "O" | "U" | "SHIFT" | "TAB"
                    ),
                    "a bare key in {l:?}"
                );
            }
        }
    }
}
