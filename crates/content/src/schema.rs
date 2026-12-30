//! The content schemas (CONTENT.md §1) as serde shapes. Every struct is
//! `deny_unknown_fields`: a field that can't be written can't be sold —
//! the never-table (DESIGN.md §3.3) enforced at the schema layer. All
//! numbers are integers so the canonical hash is exact.

use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rarity {
    Common,
    Uncommon,
    Rare,
    VeryRare,
}

impl Rarity {
    pub fn canon(self) -> u32 {
        self as u32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EquipSlot {
    Hand,
    Head,
    Body,
    Feet,
    None,
    // Clothing v1 (Rust's seven clothing slots). Appended, so the hashed
    // discriminants of the older five do not move.
    Legs,
    Hands,
    Shirt,
    Face,
}

/// What an item is, for the craft rail (`sim_core::craft::CLASS_*`): the
/// reference's classes, CONSTRUCTION through AMMO, plus FOOD and OTHER.
/// Required on every row, so a new item cannot land in no bucket. The sim
/// never reads it; it rides the item catalog to the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemClass {
    Construction,
    Items,
    Resources,
    Clothing,
    Tools,
    Medical,
    Weapons,
    Ammo,
    Food,
    Other,
}

impl ItemClass {
    /// The wire's code. Named per variant rather than `as u8`, so the
    /// schema's order and the ledger's can move apart without a re-code.
    pub fn code(self) -> u8 {
        use sim_core::craft::*;
        match self {
            ItemClass::Construction => CLASS_CONSTRUCTION,
            ItemClass::Items => CLASS_ITEMS,
            ItemClass::Resources => CLASS_RESOURCES,
            ItemClass::Clothing => CLASS_CLOTHING,
            ItemClass::Tools => CLASS_TOOLS,
            ItemClass::Medical => CLASS_MEDICAL,
            ItemClass::Weapons => CLASS_WEAPONS,
            ItemClass::Ammo => CLASS_AMMO,
            ItemClass::Food => CLASS_FOOD,
            ItemClass::Other => CLASS_OTHER,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: String,
    pub name: String,
    /// One line for the craft pane (`protocol::MAX_ITEM_DESC_BYTES`, checked
    /// when the server bakes it). Absent means none.
    #[serde(default)]
    pub description: String,
    pub stack: u32,
    pub tier: u32,
    pub rarity: Rarity,
    pub slot: EquipSlot,
    /// The craft rail's class ([`ItemClass`]).
    pub class: ItemClass,
    /// Maximum condition, **hundredths of a point** (item durability v0,
    /// DECISIONS.md 2026-08-15 — taken from the reference, per item, never
    /// one constant: rock 10 000, torch 5 000, stone tools 10 000, metal
    /// tools 40 000). **Absent means 0 means never wears and can never be
    /// repaired** — the schema default IS the rule for non-tools, so wood
    /// and every consumable simply do not write the line. A nonzero value
    /// requires `stack = 1` (validation rule V7): condition is per-stack
    /// state and two conditions in one slot is a merge nobody can resolve.
    #[serde(default)]
    pub condition_max: u32,
    /// **Hundredths of condition burned per minute while this item is
    /// held up lit** (torch fuel v0). Absent means 0 means *this is not a
    /// light* — the field is the predicate as well as the price, and that
    /// is deliberate: an item that emitted light for free would be a
    /// decoration rather than the tradeoff `ALPHA.md` §1 names
    /// (*"light = visibility = target"*), so there is no way to declare
    /// the first without the second.
    ///
    /// **Taken from the reference** (`reference/BALANCE.md` §6's default):
    /// their torch burns **1/6 of a condition point per second** off a max
    /// of 50, which is five minutes of light. One sixth of a point per
    /// second is exactly 1 000 hundredths per minute, and 5 000 hundredths
    /// of ceiling divided by that is 5.00 minutes — the numbers fall out
    /// whole, so nothing here is rounded to look tidy.
    ///
    /// A nonzero value requires `condition_max > 0` (validation rule V8):
    /// a light with no condition to spend would burn forever, which is the
    /// free light this field exists to make unrepresentable. V9 holds it
    /// under `u16::MAX`, which is what makes the sim's debit at most one
    /// point per tick — see `sim_core::light::step`.
    #[serde(default)]
    pub light_burn: u32,
    /// What this item's `cond` carries when it is DATA, not wear ([`CondCarries`]).
    /// Absent means wear (or nothing, at `condition_max` 0). Requires
    /// `condition_max = 0`: one field cannot be both.
    #[serde(default)]
    pub cond_carries: Option<CondCarries>,
    /// The item that refills this one's condition, one a go
    /// (`sim_core::craft::ChargeDef`), where no recipe makes it and so no
    /// bench can mend it. Absent is an item that takes no charge.
    #[serde(default)]
    pub charged_by: Option<String>,
    /// How much of `condition_max` one puts back, per cent.
    #[serde(default)]
    pub charge_pct: u32,
}

/// An item whose stack `cond` is data (`sim_core::gather::GatherContent::cond_cap`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CondCarries {
    /// A crop seed: `cond` = a clone's genes + 1 (`sim_core::farm`), 0 a
    /// blank seed. Every `[[crop]]` seed carries genes, and nothing else does.
    Genes,
    /// The research blueprint: `cond` = the recipe's item + 1.
    Target,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeArchetype {
    Tree,
    StoneNode,
    MetalNode,
    SulfurNode,
    /// The berry bush (`terrain::Occupant::BerryBush`), picked by hand.
    BerryBush,
    /// Hemp (`terrain::Occupant::Hemp`), picked by hand — cloth's own plant.
    Hemp,
    /// Ground pickups (`terrain::Occupant::StonePile` …), picked by hand.
    StonePile,
    WoodPile,
    MetalPile,
    SulfurPile,
    MushroomPatch,
    /// A felled tree's stump (`sim_core::gather::STUMP_NODE`): no occupant of
    /// its own, the tree slot's second harvest.
    Stump,
    /// The desert's cactus (`terrain::Occupant::Cactus`), swung at.
    Cactus,
    /// Wild corn by a lake (`terrain::Occupant::WildCorn`), picked by hand.
    WildCorn,
    /// A wild pumpkin by a lake (`terrain::Occupant::WildPumpkin`), picked by hand.
    WildPumpkin,
}

/// A second thing one node pays, flat — the tree's mushrooms beside its
/// wood (DECISIONS.md §open, "food you can get"). Flat on purpose: no tool
/// row and no weak-spot bonus, because picking is not chopping.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secondary {
    pub output: String,
    /// Units per landed swing, whatever is in the hand.
    pub per_hit: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gatherable {
    pub id: String,
    pub archetype: NodeArchetype,
    /// Item this node yields.
    pub output: String,
    /// Unmarked hits to exhaust the node. The node's whole payout is
    /// `hits × yield_per_hit[tool]` however it is struck.
    pub hits: u32,
    /// Extra **budget** % a weak-spot hit (the glint / the X) spends.
    /// The mark buys SPEED, not yield: a marked swing takes a bigger
    /// bite of the same pool and is paid pro rata, so a skilled player
    /// empties the node in fewer swings and everyone banks the same
    /// total. `sim_core::gather::NodeDef::weak_pct` has the model.
    pub weak_spot_bonus_pct: u32,
    /// % of the node's whole payout withheld from the per-swing pay and
    /// handed to whoever lands the exhausting swing. A redistribution,
    /// never a bonus on top — it prices abandoning a half-struck node.
    /// 0 pays evenly.
    #[serde(default)]
    pub finish_bonus_pct: u32,
    /// Tool item id (or `hand`) → units per hit. BTreeMap: canonical order.
    pub yield_per_hit: BTreeMap<String, u32>,
    /// Tool item id → condition loss per landed hit, **hundredths of a
    /// point** (item durability v0; the reference's 0.3/hit is 30). Keyed
    /// per **(tool, node)** exactly as `yield_per_hit` is, because the
    /// table IS the wrong-tool predicate (`reference/DURABILITY.md` §2 —
    /// a metal hatchet pays 0.3 on a tree and 1.0 on flesh, one tool, two
    /// rates, chosen by what it is swung at). There is no predicate to
    /// port. Never `hand` (bare hands do not wear — V2), and every
    /// condition-carrying tool a node pays must have a row (V4).
    #[serde(default)]
    pub condition_loss: BTreeMap<String, u32>,
    /// Tool item id → unmarked swings that tool takes to exhaust the node.
    /// A tool with no row takes `hits`. Time only: the payout is still
    /// `hits × yield_per_hit[tool]`.
    #[serde(default)]
    pub swings: BTreeMap<String, u32>,
    /// The optional side payout. Absent on every node that pays one thing.
    #[serde(default)]
    pub secondary: Option<Secondary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Station {
    None,
    Workbench1,
    /// The bench ladder's second and third rungs (bench ladder v0, the
    /// pre-Oct-2025 scrap-era shape, operator 2026-08-15). Declared
    /// between `Workbench1` and `Furnace` so the enum's order stays the
    /// baked code's order — the furnace moved 2 → 4 with them.
    Workbench2,
    Workbench3,
    Furnace,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stack {
    pub item: String,
    pub count: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub id: String,
    pub output: String,
    /// Output quantity per craft.
    pub count: u32,
    pub station: Station,
    pub seconds: u32,
    pub inputs: Vec<Stack>,
    /// Locked behind research (`content/research.toml`, research v0):
    /// nobody may craft this until they have learned it. Defaults false —
    /// most of the ladder is open, and a gate you have to opt into is a
    /// gate you cannot apply by accident.
    #[serde(default)]
    pub blueprint: bool,
    /// A world unlock it needs (`content/arc.toml`, `ARC.md` F2): nobody may
    /// craft it until a work holding that unlock is lit.
    #[serde(default)]
    pub unlock: Option<String>,
}

/// One row of `content/research.toml`: an item you can take to a table,
/// and what learning it costs in the coin the file names.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Research {
    /// The item consumed. The recipe it unlocks is the one that outputs
    /// this item — resolved at bake, so the file never names a recipe id
    /// and the two can never disagree about which thing was learned.
    pub item: String,
    /// Units of the coin burned. Zero is legal (a free unlock is a
    /// tutorial, not a mistake).
    pub cost: u32,
    /// The tech tree's edge (tech tree v0): the **item** of another
    /// research row that must be learned before this node may be bought
    /// at a bench. Absent means a root. Written as an item rather than a
    /// recipe id for the same reason `item` is — the file speaks in
    /// things a player recognises, and the bake resolves the graph.
    /// Only the tree verb reads it; the research table takes a looted
    /// sample with no questions asked.
    #[serde(default)]
    pub requires: Option<String>,
}

/// The head of `content/research.toml`: what research is paid in.
///
/// One coin for the whole table, named here rather than assumed in code —
/// `sim-core/research.rs` receives an item index and never learns that it
/// is currency, which is what keeps `DESIGN.md` §3.1 out of `crates/`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchCoin {
    pub item: String,
}

/// `[table]` of `content/research.toml` (research table v1): what a
/// research table makes and how long it takes.
///
/// **One blueprint item for every recipe**, its target in the stack's
/// `cond` (`sim-core/research.rs` says why) — so the item this names must
/// be a stack of one with no condition, and minted by no other road
/// (`validate::structural`): every other mint writes a blank.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchTable {
    pub blueprint: String,
    /// How long one research takes, whole seconds. The reference's table
    /// takes ten.
    pub seconds: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    Foundation,
    Wall,
    Doorway,
    Floor,
    Stairs,
    Roof,
    /// The two socket shapes (catalogue v1, `reference/BUILDING.md`
    /// §9.13): openings priced by what they deny net of the insert you
    /// still owe — window 0.7 of the wall, frame 0.5 (§7b.3).
    Window,
    WallFrame,
    /// The triangle footprint (triangles v0, §9.14): the half-cell along
    /// a diagonal, at §7b.3's own ratios — tri foundation and tri roof
    /// 0.5 of the wall, tri floor 0.25. The diagonal WALL that closes a
    /// hypotenuse is not a shape: it is the wall, on a diagonal slot.
    TriFoundation,
    TriFloor,
    TriRoof,
    /// Square opening for a stairwell, priced like a floor.
    FloorFrame,
    HalfWall,
    LowWall,
    FoundationSteps,
    Ramp,
    StairsL,
    StairsU,
    StairsSpiral,
    StairsTriSpiral,
    TriFloorFrame,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Material {
    /// The placement state, not a grade: everything is built as twig and
    /// a hammer commits it upward (`reference/BUILDING.md` §7b.4). First
    /// in the enum because the order IS the upgrade ladder — `Ord` here
    /// is what `decay_pct_per_period`'s map and the ladder checks read.
    Twig,
    Wood,
    Stone,
    Metal,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Piece {
    pub id: String,
    pub shape: Shape,
    pub material: Material,
    pub hp: u32,
    /// Direct build cost, and the upgrade-into cost. Only a twig row is
    /// ever paid as a *placement*; the rest are paid on top of it, by the
    /// hammer (sim-core `build::place` refuses anything else).
    pub cost: Vec<Stack>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeaponKind {
    Melee,
    Bow,
    Firearm,
    Throwable,
}

/// One round, and **the object its own ballistics belong to**.
///
/// This used to be a `[weapon.ballistic]` block on the bow, and moving it
/// here is `reference/PROJECTILES.md` §9.3 (operator, 2026-08-10). The
/// reference game hangs ballistics off `ItemModProjectile` — a mod on the
/// *ammo item* — which is why one bow there fires four arrows that differ
/// in speed, drop and impact while the bow stays one object. With the
/// numbers on the weapon, an arrow variant is unreachable at any values:
/// the bow decides how fast its arrow flies, so every arrow it fires flies
/// the same.
///
/// Damage stays on the weapon. That is not the reference's split — theirs
/// scales the weapon's damage by the round's — but the multiplier is a
/// number nobody has spoken, and inventing one is `DECISIONS.md` §open's
/// job rather than this struct's.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ammo {
    /// Item id this row arms — ammo is an item first, exactly as weapons
    /// are. An `[[ammo]]` row naming no item is refused at boot.
    pub id: String,
    pub speed_mps: u32,
    pub drop_mps2: u32,
    /// The round's share of the weapon's `damage`, in percent: Rust's
    /// high-velocity, bone and fire arrows hit for 40 where its wooden
    /// arrow hits for 50. Absent is the identity, 100.
    #[serde(default = "hundred")]
    pub damage_pct: u32,
    /// The fire it leaves where it lands, the shortest and longest it
    /// burns, in seconds (Rust's fire arrow: 20 to 40). A round with one
    /// leaves no arrow. Absent, no fire.
    #[serde(default)]
    pub fire_s: [u32; 2],
    /// An exploding round (a rocket): where it lands it blows up like a
    /// planted charge (`sim_core::charge::blast`), and leaves no arrow.
    #[serde(default)]
    pub blast: Option<RoundBlast>,
    /// A firearm round's projectiles per shot, in place of the gun's
    /// `pellets` (a 12-gauge slug is one). Absent keeps the gun's.
    #[serde(default)]
    pub pellets: u32,
    /// A firearm round's own falloff, in place of the gun's (a slug's
    /// carries further than buckshot's). Absent, or a `falloff_pct` of 0,
    /// keeps the gun's.
    #[serde(default)]
    pub falloff_m: [u32; 2],
    #[serde(default)]
    pub falloff_pct: u32,
}

/// `[ammo.blast]`: radius in metres (at most one build cell, the charge's
/// own bound), and what it takes off a body and a structure at its heart.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoundBlast {
    pub blast_m: u32,
    pub damage: u32,
    pub structure: u32,
}

/// `[weapon.gun]` on a firearm: how it handles, in Rust's own terms
/// (`BaseProjectile` and `RecoilProperties`). Every angle is **hundredths
/// of a degree**; the cone ones are Rust's full apex (`aimCone`,
/// `hipAimCone`), so Rust's 0.2° reads 20.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GunSpec {
    /// Fires while the trigger is held. Absent: once per pull.
    #[serde(default)]
    pub auto: bool,
    /// Projectiles a shot throws (a shotgun's pellets). Absent is one.
    #[serde(default = "one")]
    pub pellets: u32,
    /// The cone through the sights (Rust's `aimCone`).
    pub aim_cdeg: u32,
    /// Added from the hip (Rust's `hipAimCone`).
    pub hip_cdeg: u32,
    /// Added on the move (Rust's stance penalty: a degree).
    #[serde(default = "hundred")]
    pub move_cdeg: u32,
    /// What each shot adds to the cone, up to `bloom_max_cdeg`, bleeding
    /// back to nothing over `bloom_recover_ms` once `bloom_delay_ms` have
    /// passed since the last shot (Rust's `aimconePenalty*`).
    #[serde(default)]
    pub bloom_cdeg: u32,
    #[serde(default)]
    pub bloom_max_cdeg: u32,
    #[serde(default)]
    pub bloom_recover_ms: u32,
    #[serde(default)]
    pub bloom_delay_ms: u32,
    /// Each pellet's own scatter about the shot's line (Rust's
    /// `projectileSpread`, 12° on buckshot).
    #[serde(default)]
    pub pellet_cdeg: u32,
    /// Damage is whole until `falloff_m[0]` and `falloff_pct` percent of
    /// itself from `falloff_m[1]` on (Rust's `damageDistances`).
    #[serde(default)]
    pub falloff_m: [u32; 2],
    #[serde(default = "hundred")]
    pub falloff_pct: u32,
    /// The view kick each shot gives from the hip, up (`pitch`) and to the
    /// side (`yaw`, negative left), drawn between the two ends (Rust's
    /// `recoilPitch*` and `recoilYaw*`). Through the sights it is
    /// `ads_recoil_pct` of that (Rust's `ADSScale`, a half).
    pub recoil_pitch_cdeg: [u32; 2],
    pub recoil_yaw_cdeg: [i32; 2],
    #[serde(default = "fifty")]
    pub ads_recoil_pct: u32,
    /// The gun's share of its round's muzzle speed, percent (Rust's
    /// `projectileVelocityScale`): the bolt rifle sends 5.56 out at 175 %,
    /// the Custom SMG pistol rounds at 80 %. Absent is the identity.
    #[serde(default = "hundred")]
    pub velocity_pct: u32,
    /// The attachments it takes, by item id (`[[attachment]]` rows).
    #[serde(default)]
    pub mods: Vec<String>,
}

/// Which slot of a gun an attachment takes (Rust's mod slots): one each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModSlot {
    Sight,
    Muzzle,
    Underbarrel,
    Magazine,
}

/// A weapon attachment (Rust's weapon mods): the item, the slot it takes,
/// and what it does — every number a percent of the gun's own, 100 the
/// identity and the default. The sim reads the shot's numbers; the client
/// reads the kick, the zoom and the three flags (`protocol::ModRow`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub id: String,
    pub slot: ModSlot,
    /// The cone through the sights and from the hip.
    #[serde(default = "hundred")]
    pub aim_pct: u32,
    #[serde(default = "hundred")]
    pub hip_pct: u32,
    /// The view kick (client).
    #[serde(default = "hundred")]
    pub recoil_pct: u32,
    #[serde(default = "hundred")]
    pub damage_pct: u32,
    #[serde(default = "hundred")]
    pub velocity_pct: u32,
    /// Shots a minute.
    #[serde(default = "hundred")]
    pub rate_pct: u32,
    #[serde(default = "hundred")]
    pub magazine_pct: u32,
    /// How far the sights narrow the view, percent of the field of view
    /// (client): a holosight's 1.5×, a scope's 8×. 0 keeps the iron sights.
    #[serde(default)]
    pub zoom_pct: u32,
    /// A silencer: heard as a bow is, no flash.
    #[serde(default)]
    pub quiet: bool,
    /// A laser sight's dot, and a flashlight's beam (client).
    #[serde(default)]
    pub laser: bool,
    #[serde(default)]
    pub light: bool,
}

fn fifty() -> u32 {
    50
}

fn hundred() -> u32 {
    100
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Weapon {
    /// Item id this row arms — weapons are items first.
    pub id: String,
    pub kind: WeaponKind,
    /// Damage per body hit.
    pub damage: u32,
    /// Damage per hit against a building piece or a deployable — its own
    /// column, never `damage` scaled (weapons.toml's header states the two
    /// laws that hold it; balance.rs asserts them).
    pub structure: u32,
    /// What a hit that crossed the head band is worth, in **percent** of
    /// `damage`: 150 on a bow (Rust's arrows), 200 on the rest. 100 is the
    /// identity — a weapon whose skull is worth a chest.
    pub headshot_pct: u32,
    /// What a hit that reached nothing above the leg band is worth, in
    /// **percent** of `damage` — the reference's ×0.5 limb
    /// (`reference/PROJECTILES.md` §0), taken rather than argued
    /// (`reference/BALANCE.md` §6).
    ///
    /// Percent and not a multiplier because the ladder needs a fraction:
    /// `headshot_pct` says how much *more* a skull is worth and this
    /// says how much *less* a shin is, and one `u32` column cannot do
    /// both without every existing row moving. 100 is the identity — a
    /// weapon that does not discount a leg at all.
    pub limb_pct: u32,
    pub rate_per_min: u32,
    /// Reach in metres: a swing's, a firearm's trace, how far a throwable
    /// is planted. **Absent on a bow**, and refused there (`validate.rs`):
    /// an arrow flies until something stops it, so a bow's reach is its
    /// round's flight (`[[ammo]]`).
    #[serde(default)]
    pub range_m: u32,
    /// A **melee** row's reach in centimetres, from the eye to the struck
    /// body's skin — required there, in place of `range_m`, and refused on
    /// every other kind. Centimetres because the drawn weapon sets it: the
    /// rig's hand at the strike plus the item's length ahead of the grip
    /// (`client/tests/melee_reach.rs`), and a whole metre cannot tell a bat
    /// from a hatchet.
    #[serde(default)]
    pub reach_cm: u32,
    /// Rounds this weapon holds **loaded**, or absent for a weapon that
    /// spends straight out of the pack. Required on `firearm`, refused on
    /// every other kind (`validate.rs`).
    ///
    /// This is the column that gives a firefight a rhythm: `rate_per_min`
    /// alone makes a gun an unbroken stream of clicks, and the reference
    /// game makes a body-part ladder legible precisely because missing has
    /// a price — you go dry and you are helpless for a beat
    /// (`reference/PROJECTILES.md` §1: a bow is a one-round-magazine
    /// `BaseProjectile`, the same class as every gun, so the magazine is
    /// the shared mechanism and not a firearm special case).
    ///
    /// A bow deliberately does **not** carry one here even though the
    /// reference models it as a magazine of one: a one-round magazine
    /// reloaded after every shot is the nock, and the nock is already
    /// `rate_per_min`. Two names for one wait would be two cadences to
    /// keep in step.
    pub magazine: Option<u32>,
    /// Milliseconds to fill the magazine, baked to ticks against
    /// `TICK_HZ`. Required wherever `magazine` is, refused without it.
    ///
    /// Milliseconds rather than `fuse_s`'s whole seconds because this one
    /// is felt: it is the length of the hole in a fight, and the tick is
    /// 33 ms, so a second's granularity would round every reload in the
    /// catalogue to the same number. No float from a content file reaches
    /// the sim — the bake does the division (`range_m` → `range_mm`'s
    /// treatment).
    pub reload_ms: Option<u32>,
    /// Milliseconds the right mouse must be held before the weapon can
    /// loose — the draw (`reference/PROJECTILES.md` §6: the hunting bow's
    /// ~1 s). Only on a `bow`; absent is a weapon that fires from the hip,
    /// the crossbow's case. Baked to ticks against `TICK_HZ` like
    /// `reload_ms`.
    pub draw_ms: Option<u32>,
    /// The rounds this weapon can fire, in **preference order** — the sim
    /// spends the first one the shooter is actually carrying. Required on
    /// `bow`, refused on melee and throwable.
    ///
    /// A list rather than one id because the reference game's bow is a
    /// `BaseProjectile` with `SwitchAmmoTo`: one weapon, several rounds.
    /// We have the *capacity* here and not yet the verb — there is no way
    /// to ask for a particular arrow, so order in this list is the whole
    /// of the policy. Every shipped row names exactly one round today, so
    /// nothing about what a bow fires has changed with the schema.
    pub ammo: Option<Vec<String>>,
    /// Fuse seconds — required on `throwable`, refused on every other
    /// kind (`validate.rs`), because it is the one column a swing has no
    /// meaning for. The bake turns it into ticks against `TICK_HZ` the
    /// way `range_m` becomes `reach_cm`, so no float rounding of a
    /// content number reaches the sim.
    pub fuse_s: Option<u32>,
    /// Blast radius in metres — required on `throwable`, refused on every
    /// other kind, `fuse_s`'s treatment for `fuse_s`'s reason. Baked to cm
    /// like `range_m`, so no float from a content file reaches the sim.
    ///
    /// **No sim code reads the baked value yet.** It is intended to be the
    /// number that makes a breach a *hole* rather than a wall taken down
    /// one address at a time, scaling both damage columns — the
    /// `structure` a neighbouring piece takes and the `damage` a player
    /// standing in it takes, both falling off linearly to zero at this
    /// distance. That consumer does not exist; see `combat::ThrowDef`.
    pub blast_m: Option<u32>,
    /// Per cent of fuses that go out instead of blowing — only on a
    /// throwable, at most 100; absent is zero (`combat::ThrowDef::dud_pct`).
    pub dud_pct: Option<u32>,
    /// Extra body damage while the item is **alight** (the reference's
    /// torch deals heat on top of its blow). Only on a melee row whose item
    /// declares `light_burn` — a bonus for burning on something that cannot
    /// burn is a number nothing reads (`validate.rs`).
    pub lit_damage: Option<u32>,
    /// Hundredths of condition one **landed** blow takes off the item — a
    /// body, an animal or a built thing (`sim_core::combat::MeleeDef::wear`;
    /// the reference's torch, ~7 points a swing). A node hit wears by
    /// `gatherables.toml`'s `(tool, node)` table instead, and a whiff wears
    /// nothing. On a bow or a firearm it is what **each shot** takes
    /// (`CombatContent::shot_wear`; the reference's 0.25 a pull). Never on a
    /// throwable; only on an item that declares `condition_max`, nonzero and
    /// inside `u16` — the durability rules' V1/V5/V6 shapes (`validate.rs`).
    pub condition_loss: Option<u32>,
    /// How a firearm handles — trigger, pellets, cone, falloff, recoil.
    /// Required on every firearm and refused on everything else.
    pub gun: Option<GunSpec>,
    /// The weapon thrown: Rust's spear on a melee row (`ranged::hurl`), a
    /// grenade on a throwable one (`ranged::lob`; `range_m = 0` there is one
    /// that cannot be planted). `sim_core::combat::HurlDef`.
    pub throw: Option<ThrowSpec>,
}

/// A throw, `[weapon.throw]`. A grenade's is the left button held for
/// `windup_ms`; a melee weapon's, the right mouse held for it, then a click.
/// The weapon itself flies as an arrow does, to lie where it comes down. What it takes off a wall and what a head or a
/// leg is worth stay the row's own `structure`, `headshot_pct` and
/// `limb_pct`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThrowSpec {
    /// Speed out of the hand, m/s — a round's `speed_mps`, held to the
    /// arrow's sampler the same way.
    pub speed_mps: u32,
    /// Gravity in flight, m/s² — a round's `drop_mps2`.
    pub drop_mps2: u32,
    /// What it hits a body or an animal for.
    pub damage: u32,
    /// Milliseconds the button must be held before it can be thrown.
    pub windup_ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArmorSlot {
    Head,
    /// The outer torso layer: vests, plates, jackets, ponchos.
    Body,
    Feet,
    Legs,
    Hands,
    /// The inner torso layer, under `Body`: shirts, hoodies, tank tops.
    Shirt,
    /// Under the hat: masks and bandanas.
    Face,
}

impl ArmorSlot {
    /// The sim's one-based wear slot (`sim_core::combat::WEAR_*`).
    pub fn wear(self) -> u8 {
        use sim_core::combat::*;
        match self {
            ArmorSlot::Head => WEAR_HEAD,
            ArmorSlot::Body => WEAR_BODY,
            ArmorSlot::Feet => WEAR_FEET,
            ArmorSlot::Legs => WEAR_LEGS,
            ArmorSlot::Hands => WEAR_HANDS,
            ArmorSlot::Shirt => WEAR_SHIRT,
            ArmorSlot::Face => WEAR_FACE,
        }
    }

    /// The item row's `slot` this armor row must agree with.
    pub fn equip(self) -> EquipSlot {
        match self {
            ArmorSlot::Head => EquipSlot::Head,
            ArmorSlot::Body => EquipSlot::Body,
            ArmorSlot::Feet => EquipSlot::Feet,
            ArmorSlot::Legs => EquipSlot::Legs,
            ArmorSlot::Hands => EquipSlot::Hands,
            ArmorSlot::Shirt => EquipSlot::Shirt,
            ArmorSlot::Face => EquipSlot::Face,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Armor {
    pub id: String,
    pub slot: ArmorSlot,
    pub reduction_pct: u32,
    pub move_penalty_pct: u32,
    /// The reference's **Cold** column (weather v0, `exposure.rs`): the
    /// share of the chill a worn piece keeps out, in per cent. Negative
    /// draws it in — a road sign jacket is a sheet of metal. Absent is
    /// zero: a piece that says nothing about the cold does nothing for it.
    #[serde(default)]
    pub cold_pct: i32,
    /// The share of the Verdigris it wards off, per cent — the reference's
    /// Radiation column, our corruption (`exposure::corrode`).
    #[serde(default)]
    pub fel_pct: u32,
    /// Rust's Full Body layer (the hazmat suit): a body piece that fills
    /// the head and feet too, so it is worn alone (`combat::wear_clashes`).
    #[serde(default)]
    pub full_body: bool,
    /// Rust's two-layer pieces (clothing v1): the other slots this piece
    /// fills as well as its own — a snow jacket is the shirt too, a coffee
    /// can the face. Nothing else goes on in them while it is worn.
    #[serde(default)]
    pub fills: Vec<ArmorSlot>,
    /// Keeps every drop out (Rust's Drowned protection, the hazmat suit):
    /// a body wearing it never gets wet.
    #[serde(default)]
    pub waterproof: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Consumable {
    pub id: String,
    pub health: u32,
    pub food: u32,
    pub water: u32,
    pub seconds: u32,
    /// Spend one from the belt only if a wounded recovery roll fails.
    #[serde(default)]
    pub belt_recovery: bool,
    /// Used on a downed body in reach (`Command::Treat`), stand it up.
    #[serde(default)]
    pub revive: bool,
    /// Per mille of the Verdigris meter it moves, at once; negative draws
    /// the corruption out. ±1000.
    #[serde(default)]
    pub fel: i32,
    /// The wound it closes, in hp of bleeding: negative stops that much
    /// (Rust's bandage −50, medkit −100).
    #[serde(default)]
    pub bleed: i32,
    /// Seconds it takes in the hands before it lands (Rust's
    /// `MedicalTool`, the bandage's wrap): held and used with a click,
    /// switching away cancels it and spends nothing. Zero is instant.
    #[serde(default)]
    pub use_seconds: u32,
    /// What eating one leaves in the eater's hand (Rust's seeds-from-eating:
    /// a cob leaves a corn seed), `leaves_pm` per mille of the time.
    #[serde(default)]
    pub leaves: Option<String>,
    #[serde(default)]
    pub leaves_pm: u32,
    /// A tea (Rust's tea modifiers, `sim_core::exposure::Brew`): which kind,
    /// how strong, its floor, and for how many minutes.
    #[serde(default)]
    pub brew: Option<BrewKind>,
    /// Warming and cooling: whole degrees. Warding: per cent of the
    /// Verdigris kept out.
    #[serde(default)]
    pub brew_amount: u32,
    /// A warming tea's floor (Rust's Min Temperature), whole °C.
    #[serde(default)]
    pub brew_floor_c: Option<i32>,
    #[serde(default)]
    pub brew_minutes: u32,
}

/// What a tea does (`sim_core::exposure::BREW_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrewKind {
    Warming,
    Cooling,
    Warding,
}

impl BrewKind {
    pub fn code(self) -> u8 {
        match self {
            BrewKind::Warming => sim_core::exposure::BREW_WARM,
            BrewKind::Cooling => sim_core::exposure::BREW_COOL,
            BrewKind::Warding => sim_core::exposure::BREW_WARD,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    Ground,
    Foundation,
    Doorway,
    Any,
    /// On a door — the only class whose target must be **occupied**, and
    /// occupied by one specific archetype (lock v1).
    Door,
    Window,
    WallFrame,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeployArchetype {
    Bag,
    Hearth,
    Box,
    /// The large storage box: the box with its own size and the widest store
    /// (`sim-core/deploy.rs` `box_slots`).
    BoxLarge,
    Fire,
    Furnace,
    Workbench,
    Door,
    /// A code lock. The one archetype that becomes no deploy record: it
    /// bolts onto a door's address and lives in the sim's lock store
    /// (`sim-core/lock.rs`, `reference/DOORS.md` §9.1).
    Lock,
    /// A recycler (recycler v0): a container that converts without
    /// burning. An oven in the sim (`sim-core/oven.rs`) minus the fuel,
    /// and the economy's first faucet — what it pays is rows in
    /// `content/cooking.toml`, never code.
    Recycler,
    /// A research table (research v0). A **station** rather than a
    /// container — checked by proximity like the workbench, holding
    /// nothing (`sim-core/research.rs` says why) — and the coin's sink.
    Research,
    /// The bench ladder's upper rungs (bench ladder v0): stations like
    /// `Workbench`, one tier each. Their own archetypes rather than a
    /// tier field, because the archetype is what the wire carries, the
    /// client silhouettes and `bench_near` scans — `sim-core/deploy.rs`
    /// `bench_tier` is the one place the rung order is written.
    Workbench2,
    Workbench3,
    WindowBars,
    GarageDoor,
    /// Double doors: two leaves for a wall frame, wood or metal by the
    /// row's `material`.
    DoubleDoor,
    WindowGlass,
    WindowShutter,
    Barricade,
    /// A planter box (crops v0): a container that grows what is planted in
    /// it, by `cooking.toml`'s `planter` rows.
    Planter,
    /// A player's auto turret (`sim-core/src/turret.rs`): a container of
    /// rounds and a gun, `deployables.toml` `[turret]`.
    Turret,
    /// A player's vending machine (`sim-core/src/shop.rs`): a container
    /// whose stock anyone may buy at its owner's offers, priced in junk.
    Vending,
    /// Rust's barbed wooden barricade and wooden floor spikes: they cut a
    /// body that touches them (`World::prick_deploys`).
    BarricadeBarbed,
    FloorSpikes,
    /// A rug: a flat cloth floor piece, walked over. Its row's `comfort` is
    /// what it does.
    Rug,
    /// A wooden ladder: a body climbs it, anyone stands one anywhere they may
    /// build or raid, and anyone takes one away.
    Ladder,
    /// A water catcher (farming v2): banks rain, fills a waterskin, waters
    /// the planters and ground plants in reach (`cooking.toml` `[farm]`).
    Catcher,
    /// Electricity (`sim-core/src/power.rs`, `[power]` below): the small
    /// generator, the solar panel, a battery, the switch, the splitter, the
    /// root combiner and the ceiling light. Each row's numbers are its
    /// `[[power.part]]`.
    Generator,
    Solar,
    Battery,
    Switch,
    Splitter,
    Combiner,
    Light,
}

/// What a deployable is made of (`sim_core::deploy::MATTER_*`). The sim
/// never reads it; it rides the wire so a client knows what a blow on the
/// thing sounds and looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeployMatter {
    Wood,
    Stone,
    Metal,
    Cloth,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deployable {
    pub id: String,
    pub archetype: DeployArchetype,
    pub placement: Placement,
    /// What it is made of. A door's agrees with its `material`.
    pub matter: DeployMatter,
    /// Doors only: pairs the door under its material's wall hp.
    pub material: Option<Material>,
    pub hp: u32,
    /// Locks only: a key lock (no keypad, locked to its placer and the
    /// base's hearth crew) rather than a code lock.
    #[serde(default)]
    pub keyed: bool,
    /// Comfort, per mille, this deployable gives a body within
    /// `comfort_radius_cm` of it (a rug's). The best in reach counts, on top
    /// of a fire's; it needs no fire (`sim_core::exposure::comfort_target`).
    #[serde(default)]
    pub comfort: u32,
    #[serde(default)]
    pub comfort_radius_cm: u32,
}

/// What an oven burns (`content/cooking.toml`, `sim-core/oven.rs`).
/// One row for the whole game: the reference carries an
/// `ItemModBurnable` per item, and a second burnable here is a schema
/// change we will make when a second one exists rather than a `Vec` that
/// has held one element since the day it was written.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fuel {
    pub item: String,
    /// How long one unit burns.
    pub seconds: u32,
    /// What a burned unit leaves in the oven.
    pub byproduct: String,
    /// Hundredths of a byproduct unit banked per unit burned, paid whole
    /// at 100. An integer rather than a roll so the fire's yield is in
    /// `state_hash` without an RNG draw in the tick.
    pub byproduct_pct: u32,
}

/// The farm (`content/cooking.toml` `[farm]`, `sim_core::farm::FarmContent`).
/// Water is stated in plant-seconds — one plant drinking for one second —
/// and the bake multiplies by `TICK_HZ` into the sim's water units.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FarmSection {
    /// The waterskin planters and catchers take (a `[[survival.vessels]]`
    /// row): `skin_water` is what one holds full.
    pub water: String,
    /// One skin's water, a planter's tank, and what full rain banks in an
    /// open planter per second.
    pub skin_water: u32,
    pub planter_water: u32,
    pub rain_water: u32,
    /// Each growing stage's share of the grow, per cent: seed, seedling,
    /// sapling, crossbreed, mature, fruiting. Sums to 100.
    pub stage_pct: [u8; 6],
    /// How long a ripe plant stays ripe, and how long a dying one stands.
    pub ripe_seconds: u32,
    pub dying_seconds: u32,
    /// A rolled seed's genes, per slot, per mille: a good gene (G, Y or H)
    /// with `good_gene_pm`, else a W with `bad_w_pm`, else an X.
    pub good_gene_pm: u32,
    pub bad_w_pm: u32,
    /// Per gene, per cent: G's speed, Y's yield, the share of the soil and
    /// air gaps an H closes, and W's extra water.
    pub g_pct: u32,
    pub y_pct: u32,
    pub h_pct: u32,
    pub w_pct: u32,
    /// A clone cut pays its crop's `clones`, and one more for every
    /// `clone_y_per` Y genes the plant carries (Rust's two). Above 0.
    pub clone_y_per: u32,
    /// The open ground (Rust's fallback to a planter): what water a ground
    /// plant holds, and what full rain banks in it per second.
    pub ground_water: u32,
    pub ground_rain: u32,
    /// The ground's soil per biome (`sim_core::terrain::BIOME_NAMES`), per
    /// mille: a ground plant's pace at best. A biome left out refuses a
    /// seed; an unknown name is refused.
    pub soil: BTreeMap<String, u32>,
    /// The water catcher (`deployables.toml` archetype `catcher`): its
    /// barrel, what full rain banks in it per second, what it pours per
    /// second into each planter and ground plant in reach, and that reach.
    pub catcher_water: u32,
    pub catcher_rain: u32,
    pub catcher_flow: u32,
    pub catcher_reach_cm: u32,
}

/// One crop (`content/cooking.toml` `[[crop]]`): what plants it, what a
/// pick pays at full health, and how long it takes to ripen.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CropRow {
    pub id: String,
    /// How it is drawn (`sim_core::farm::LOOK_NAMES`, lower case).
    pub look: String,
    pub seed: String,
    #[serde(rename = "yield")]
    pub yield_item: String,
    pub count: u32,
    pub seconds: u32,
    /// Clones a take pays.
    pub clones: u32,
}

/// Which container runs a cook row. The archetype names of
/// `content/deployables.toml`, narrowed to the three that convert — a row
/// that named `box` would be a transformation with no station.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CookStation {
    Fire,
    Furnace,
    /// Converts without burning (recycler v0). The station that makes this
    /// table the economy's arming point: a row here is a faucet.
    Recycler,
}

/// One transformation a container performs: one unit in, `count` units of
/// `output` out, over `seconds`, at `station`.
///
/// **Several rows may share one `(station, input)`** — that is how a
/// component recycles into metal *and* coin — and when they do, the sim
/// fires all of them together on one clock. `validate::structural`
/// therefore holds such a set to a single `seconds` and refuses two rows
/// that pay the same output.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cook {
    pub input: String,
    pub output: String,
    /// Units of `output` one conversion pays. Defaults to 1, which is
    /// every cooking row — the field exists for the recycler, where a
    /// component is worth eight fragments.
    #[serde(default = "one")]
    pub count: u32,
    pub seconds: u32,
    pub station: CookStation,
}

/// `Cook::count`'s default. A free function because `serde(default = …)`
/// takes a path and not a literal.
fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LootEntry {
    pub item: String,
    pub weight: u32,
    pub count_min: u32,
    pub count_max: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LootTable {
    pub id: String,
    pub container: String,
    pub rolls_min: u32,
    pub rolls_max: u32,
    /// Swings to smash the container open. Content, not a code literal:
    /// re-pricing how long a barrel takes is a balance pass, and balance
    /// passes are `content/*.toml` only (CLAUDE.md wall 7). See
    /// DECISIONS.md §open, "barrel smash hits".
    pub hits: u32,
    /// Rows every open pays whatever the draw did (loot guaranteed column
    /// v0, 2026-09-22). The reference's container ladder is denominated in
    /// a certain scrap payout — barrel 2, military crate 8, every one at
    /// 100 % — which no weighted `entries` row can express
    /// (`reference/RIPLIST.md` row 1i). Optional; a table without one pays
    /// only its draw.
    #[serde(default)]
    pub guaranteed: Vec<LootGuaranteed>,
    pub entries: Vec<LootEntry>,
}

/// One guaranteed loot row: paid on every open, after the weighted draw.
/// No weight, because being certain is the whole of what it is.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LootGuaranteed {
    pub item: String,
    pub count_min: u32,
    pub count_max: u32,
}

/// One animal species (`sim-core/src/mob.rs`).
///
/// Speeds are **percentages of the player's own**, not metres per second,
/// and that is the schema being honest about the sim rather than being
/// friendly: an animal drives `movement::step` through the same
/// `InputFrame` a player does, so the only speed it can express is a
/// fraction of `WALK_SPEED` (or of `SPRINT_SPEED` while it runs). A
/// m/s field here would be a number the bake had to quietly round to the
/// nearest 1/127th, and a content author would never learn which way.
///
/// Distances are metres and times are seconds — the units a balance pass
/// is argued in. The bake converts both, so nothing in `mob.rs` knows what
/// a second is.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mob {
    /// `mob.<species>` — the ordinal the sim knows it by is resolved from
    /// this name at bake, the way a loot table's container is.
    pub id: String,
    pub name: String,
    pub hp: u32,
    /// Amble speed, percent of `WALK_SPEED`.
    pub walk_pct: u32,
    /// Flight-and-charge speed, percent of `SPRINT_SPEED` — one fast gait
    /// for both directions of a rousing.
    pub flee_pct: u32,
    /// How long one rousing lasts — the fright's span and the charge's
    /// commitment.
    pub flee_seconds: u32,
    /// Damage per bite. Zero = this species never fights (the pacifist
    /// row stays expressible; validate refuses the half-armed states).
    pub attack: u32,
    /// Bite reach, metres.
    pub attack_range_m: u32,
    /// Seconds between bites.
    pub attack_seconds: u32,
    /// Percent of max hp at which courage runs out: at or above it a
    /// roused animal charges its tormentor, below it the same rousing is
    /// a flight. The reference boar's rule — fights whole, flees hurt.
    pub brave_pct: u32,
    /// Per mille of the bitten body's corruption meter one bite adds while
    /// the animal stands turned in the Verdigris, before the body's ward.
    /// Absent is a bite that only hurts.
    #[serde(default)]
    pub fel_bite: u32,
    /// Leash radius from the home the seed chose.
    pub roam_m: u32,
    /// A player closer than this starts a flight — in daylight.
    pub spook_m: u32,
    /// The same radius after dusk. Required, like every other field here:
    /// a species that did not say what it does at night would be defaulted
    /// into an answer, and the whole point of the field is that the hour is
    /// a content decision. Free to be larger, smaller or equal — validate
    /// holds the reachability bands at *both* hours and takes no view on
    /// the direction.
    pub night_spook_m: u32,
    /// Time between a death and the slot standing up again — somewhere its
    /// habitat takes it, not where it fell (the reference's refill).
    pub respawn_seconds: u32,
    /// How many live per square kilometre of habitat: the reference's
    /// `boar.population` (5) and `wolf.population` (2). The island's
    /// roster of this species is this times its habitat-weighted land.
    pub per_km2: f32,
    /// More after dark, as a multiple of `per_km2` (`MobDef::night_extra_pct`):
    /// the extra animals hatch after dusk and leave at daybreak. 0–4.
    #[serde(default)]
    pub night_extra: f32,
    /// Where the species lives — a weight per biome the home draw is
    /// accepted at (the reference's spawn filter). Beach is never a home.
    pub habitat: Habitat,
    /// The animal's hit volume — a cylinder standing on its feet, radius
    /// and height in **centimetres** (melee aim v1, 2026-09-05). What a
    /// swing's ray has to enter to land (`sim-core/src/melee.rs`
    /// `mob_cast`), so a pig is 0.8 m tall to a spear because this row
    /// says so, and a level swing from a 1.6 m eye passes over it until
    /// the hunter looks down. Centimetres, like `range_m` becomes
    /// `reach_cm`, because an animal is not a whole number of metres tall.
    /// The client's drawn body is held to `body_h_cm` by a test
    /// (`client/tests/mob_volume.rs`), so the picture and the volume the
    /// sim tests cannot drift apart.
    pub body_r_cm: u32,
    pub body_h_cm: u32,
    /// The sight cone, whole degrees across (`sim-core/src/brain.rs`). A
    /// player walking or standing is heard across the whole notice radius
    /// from any bearing; a *crouched* one is seen only inside this cone, and
    /// behind it not at all — the blind spot a hunter sneaks up in.
    pub sight_deg: u32,
    /// How far this animal answers a pack-mate that is already on a target,
    /// metres. Zero is solitary; anything else is a pack animal, which also
    /// takes turns closing in and circles while it waits.
    pub pack_m: u32,
    /// A target holding a lit torch inside this many metres is circled
    /// rather than bitten. Zero fears nothing.
    pub fire_fear_m: u32,
    /// **The brain's numbers** (`sim-core/src/brain.rs`), every one
    /// required: at most this many animals bite one target at once, and the
    /// rest of a pack circles. Only a pack animal waits its turn.
    pub pack_biters: u32,
    /// Failed routes to one target before the animal gives up on it.
    pub give_up_tries: u32,
    /// Out of combat this long — not struck, nobody remembered — an animal
    /// starts to heal…
    pub heal_after_seconds: u32,
    /// …and takes this long from a scratch to whole, an even share of its
    /// hp every think.
    pub heal_seconds: u32,
    /// A pack animal howls for its pack at most this often.
    pub howl_seconds: u32,
    /// The circle a waiting animal walks round its target, metres.
    pub orbit_m: u32,
    /// Percent: the draw an idle animal makes at night, when its stand runs
    /// out, to bed down rather than roam. Only a design with a way into
    /// sleep asks (the boar's; a hunter never beds down).
    pub sleep_pct: u32,
    /// It hunts by ear alone (`MobDef::ear`): someone standing still or
    /// crouched is nobody to it. Absent is an animal with eyes.
    #[serde(default)]
    pub hunts_by_ear: bool,
    /// How far it hears each kind of noise, metres (`sim-core/src/noise.rs`).
    pub hear_m: Hearing,
    /// A bred brain choosing this species' fights (`sim-core/src/genome.rs`,
    /// `brain::WOLF_NET`): the text a breeding run prints, `gw1:` and
    /// base64url (`cargo run -p server --release --example zoo`). Absent is
    /// the rule table. Only a free pack hunter takes one: a guard keeps its
    /// post's table, and validate refuses one on a species that never bites.
    #[serde(default)]
    pub genome: Option<String>,
    /// The lowest fel tier (0–2) the bred brain drives in; below it the
    /// rule table does, so wipe day's wolves are the old ones. Absent is 1.
    #[serde(default)]
    pub genome_tier: Option<u32>,
    /// What the killing blow pays. Straight into the killer's inventory
    /// (`mob::strike`), so these are stacks and not a weighted table —
    /// butchering an animal is not opening a barrel.
    pub drops: Vec<Stack>,
}

/// How far a species hears each kind of noise, metres. Zero is deaf to it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hearing {
    /// A firearm going off.
    pub gun: u32,
    /// A bow loosing.
    pub bow: u32,
    /// A strike on a surface: a felling, a mining, a round landing.
    pub strike: u32,
    /// A charge going off.
    pub blast: u32,
}

/// A species' liking for each biome, 0–1 (`terrain::Biome`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Habitat {
    pub meadow: f32,
    pub forest: f32,
    pub highland: f32,
    /// The arid north. Optional: a row that does not say lives nowhere there.
    #[serde(default)]
    pub desert: f32,
    /// The Verdigris. Optional, the desert's way.
    #[serde(default)]
    pub fel: f32,
    /// The snow. Optional, the desert's way.
    #[serde(default)]
    pub snow: f32,
}

/// THE GATE's sentry guns (`sim-core/src/sentry.rs`): Rust's Outpost
/// turrets, shooting hostile players inside the town's safe zone. Optional —
/// a `sites.toml` without `[sentry]` is a town without guns. Metres and
/// milliseconds; the bake converts.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sentry {
    /// How far a gun looks and shoots.
    pub range_m: u32,
    /// Per round that lands, before armour.
    pub damage: u32,
    /// Rounds per burst, between rounds, and between bursts.
    pub burst: u32,
    pub rate_ms: u32,
    pub burst_gap_ms: u32,
    /// From the lock-on beep to the first round.
    pub lock_ms: u32,
    /// Unseen this long and it lets the target go.
    pub lose_ms: u32,
    /// Aim wobble: within this many centimetres per 10 m, on each axis.
    pub spread_cm_per_10m: u32,
}

/// A player auto turret (`deployables.toml` `[turret]`,
/// `sim-core/src/turret.rs`): how it looks, and the guns it fires. Each gun
/// fires at its own `weapons.toml` row's numbers (`bake_turret`): its damage
/// scaled by `damage_pct` (a shotgun's pellets landing as one round), its
/// magazine as a burst, its rate, its reload between bursts, its first round.
/// Optional — without it a placed turret never fires.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurretSpec {
    pub range_m: u32,
    pub lock_ms: u32,
    pub lose_ms: u32,
    pub spread_cm_per_10m: u32,
    /// Per cent of a gun's own damage a turret deals with it.
    pub damage_pct: u32,
    /// The guns a turret fires: `firearm` rows, by item id.
    pub guns: Vec<String>,
}

/// Electricity (`deployables.toml` `[power]`, `sim_core::power`): the wire
/// tool and how far a wire reaches, what the generator burns, and each
/// part's numbers.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PowerSpec {
    pub wire_tool: String,
    pub wire_max_m: u32,
    /// What the small generator burns, and how long a unit runs it.
    pub fuel: String,
    pub fuel_s: u32,
    #[serde(default)]
    pub part: Vec<PowerPart>,
}

/// One deployable's power numbers, by its item id. Absent fields are 0, and
/// `charge_pct` 100.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PowerPart {
    pub id: String,
    #[serde(default)]
    pub out_rw: u32,
    #[serde(default)]
    pub draw_rw: u32,
    #[serde(default)]
    pub capacity_rwm: u32,
    #[serde(default = "full_charge")]
    pub charge_pct: u32,
}

fn full_charge() -> u32 {
    100
}

/// One fel tier (`mobs.toml` `[[fel_tier]]`, `ARC.md` §2): how far every
/// species moves while the island is in it, in per cent of the species' own
/// row. Exactly three rows when any are given, light to heavy.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FelTier {
    pub hp_pct: u32,
    pub attack_pct: u32,
    /// Every notice radius: day and night sight, and each kind of hearing.
    pub notice_pct: u32,
    /// A fighter's courage floor, per cent of max hp (`brave_pct`, raised
    /// to this, never lowered).
    pub brave_min_pct: u32,
}

/// A site guard's own loot (`mobs.toml` `[guard]`): stacks its carcass
/// holds on top of its species' `drops`. A guard is a wolf slot holding a
/// site (`mob::guard_site_of`), so this is a tier, not a species.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Guard {
    pub drops: Vec<Stack>,
}

/// Butchering (`mobs.toml` `[butcher]`): a tool swung at an animal's
/// carcass cuts one stack out of it per hit and pays `yield_pct` percent of
/// it. A tool with no row cannot butcher; `E` still pulls the carcass apart
/// by hand at 100. Keyed per tool, `gatherables.toml`'s shape.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Butcher {
    pub yield_pct: BTreeMap<String, u32>,
    /// Hundredths of condition per cut, per tool — `Gatherable`'s
    /// `condition_loss`, with its two rules: a row for every
    /// condition-carrying tool that butchers, and none for one that does not.
    #[serde(default)]
    pub condition_loss: BTreeMap<String, u32>,
}

/// The attack helicopter (`sim-core/src/heli.rs`): an AI gunship that
/// patrols the island on a schedule and shoots the players it can see.
/// Optional — a `mobs.toml` without `[heli]` is a shard without one.
/// Metres, seconds and milliseconds; the bake converts.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Heli {
    /// From boot to the first arrival.
    pub first_seconds: u32,
    /// From one arrival to the next: the whole cycle.
    pub every_seconds: u32,
    /// How long one visit patrols before heading back out to sea.
    pub patrol_seconds: u32,
    pub speed_mps: u32,
    /// While circling a target.
    pub engage_speed_mps: u32,
    /// Height over the ground on patrol, and while circling a target.
    pub cruise_m: u32,
    pub engage_m: u32,
    /// The circle's radius round a target.
    pub orbit_m: u32,
    /// How far it spots a player, given line of sight.
    pub detect_m: u32,
    /// Unseen this long and it gives up on its target.
    pub lose_seconds: u32,
    /// The gun's reach.
    pub range_m: u32,
    /// Per round that lands, before armour.
    pub damage: u32,
    /// Rounds per burst, between rounds, and between bursts.
    pub burst: u32,
    pub rate_ms: u32,
    pub burst_gap_ms: u32,
    /// Aim wobble: the aim point lands within this many centimetres per
    /// 10 m of range, on each axis.
    pub spread_cm_per_10m: u32,
}

/// The supply drop (`sim-core/src/beacon.rs`): a plane crosses on this
/// timetable and lets a crate go where the whole island can see it.
/// Optional — a `mobs.toml` without `[airdrop]` is a shard without one.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Airdrop {
    /// From the start of the wipe to the first plane.
    pub first_minutes: u32,
    /// From one plane to the next.
    pub every_minutes: u32,
    /// Each plane is up to this much late, drawn.
    pub jitter_minutes: u32,
    /// How long the crate lies locked once it is down.
    pub lock_seconds: u32,
    /// How long after opening the mark stays if nobody empties it.
    pub mark_minutes: u32,
    /// Fewer awake than this and the plane does not come.
    pub min_awake: u32,
    /// The loot table it opens into (`loot.toml` `container`).
    pub container: String,
    /// What it pays instead, `early_rolls` of them at once, until a work has
    /// granted `until_unlock`.
    pub early_container: String,
    pub early_rolls: u32,
    pub until_unlock: String,
    /// The item that calls one, and how long that crate lies locked.
    pub signal: String,
    pub signal_lock_seconds: u32,
}

/// The ziggurat's coffer (`sim_core::beacon`, `mobs.toml` `[coffer]`).
/// Optional: without it the one on the summit never opens.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coffer {
    /// From forced to open.
    pub count_minutes: u32,
    /// From opening until it can be forced again.
    pub rest_minutes: u32,
    /// The loot table it pays, `rolls` times over.
    pub container: String,
    pub rolls: u32,
}

/// The falling star (`sim_core::beacon`, `mobs.toml` `[star]`). Optional:
/// without it none falls.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Star {
    /// Only while a work holds this.
    pub unlock: String,
    /// One night in this many has one.
    pub one_night_in: u32,
    pub container: String,
}

/// Bare tickers only (CLAUDE.md wall 8) — the enum cannot spell `$ELO`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Coin {
    #[serde(rename = "ELO")]
    Elo,
    #[serde(rename = "ORBS")]
    Orbs,
    /// The play coin, and what skins are bought with (2026-10-18).
    #[serde(rename = "JUNK")]
    Junk,
}

/// Appearance only: no stat field exists to write (DESIGN.md §3.3).
///
/// A row is Rust's item definition for a skin: the id items carry
/// (`catalog`, the skin's `catalogId` on the platform's item contract), the
/// item it fits, what it is called and what it looks like. **The price is
/// optional**: a row can ship its look before the operator prices it
/// (`coin` and `price` together or neither), and the store reads an
/// unpriced row as not on sale yet.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skin {
    pub id: String,
    /// The id an item wearing this skin carries (`ItemStack::skin`), and
    /// the `catalogId` the platform mints it under. Nonzero, unique, and
    /// never reused for a different look: a saved item keeps it forever.
    pub catalog: u16,
    /// The display name, what the store and the item's label say.
    pub name: String,
    pub covers: String,
    /// The look, v0: an sRGB multiply over the item's own colours. A
    /// painted skin's tint is its picture's average colour: what its icon
    /// and the store card wear.
    pub tint: [u8; 3],
    /// A painted skin: the sha256 (64 lowercase hex) of the square PNG drawn
    /// as the item's whole surface (`client::render::canvas`). The platform
    /// serves it by hash (`/api/items/skin/<first 16 hex>.png`), so a new
    /// one needs no client release. Only on a [`crate::SKIN_CANVAS_ITEMS`]
    /// item.
    #[serde(default)]
    pub texture: Option<String>,
    #[serde(default)]
    pub coin: Option<Coin>,
    #[serde(default)]
    pub price: Option<u32>,
    pub season: String,
    /// An unlock rather than a look (Rust's Frog Boots): owning the row is
    /// what lets a player craft `covers`, and nobody else can
    /// (`sim_core::skin::SkinContent::may_make`). It is never worn, so it
    /// may cover a deployable, and it carries no picture.
    #[serde(default)]
    pub unlock: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Globals {
    pub player_hp: u32,
    pub farm_per_min: BTreeMap<String, u32>,
    pub component_minutes: BTreeMap<String, u32>,
    pub upkeep_pct_per_day: u32,
    /// Repair price as a percent of the pro-rata share of the piece's own
    /// build cost (100 = the damage's worth exactly). Percent so the file
    /// stays integer-only, like `raid_ratio_stone_pct`.
    pub repair_cost_pct: u32,
    /// What mending a worn item from nothing back to whole costs at a
    /// workbench, as a percent of the recipe that makes it
    /// (`sim_core::craft::repair_item`). Percent for `repair_cost_pct`'s
    /// reason.
    pub item_repair_cost_pct: u32,
    /// Unpaid decay per upkeep period, % of max hp, keyed by material.
    /// A map rather than three fields so a fourth grade is a data change
    /// (`Material`'s own set is what validate checks it against).
    pub decay_pct_per_period: BTreeMap<Material, u32>,
    /// The rent's size ladder (upkeep v2, `sim_core::upkeep::tax`): each
    /// `[after, permille]` says past `after` graded pieces in one base, each
    /// further piece's day costs `permille` ‰ of its build cost; the first
    /// rung is `upkeep_pct_per_day`. Per mille because the reference's top
    /// rung is 33.3 %. **Defaulted empty**, and empty is the flat rate — a
    /// `balance.toml` older than the ladder plays the game it played.
    #[serde(default)]
    pub upkeep_steps: Vec<[u32; 2]>,
    /// Percent of its ladder rate an unpaid piece rots at while something
    /// is built over it (upkeep v2, `sim_core::upkeep::inside`). **Absent is
    /// the full rate**, v1's game; present, it must be a live percent.
    #[serde(default)]
    pub inside_decay_pct: Option<u32>,
    /// Upkeep periods (hours) a destroyed hearth's stock may still buy the
    /// building it stood in (upkeep v2, `sim_core::deploy::grieve`).
    /// **Absent is none** — v1's game, where breaking a hearth left every
    /// wall unpaid on the next sweep.
    #[serde(default)]
    pub grief_protection_h: u32,
    /// Chance in 100 that an arrow is destroyed where it lands rather
    /// than becoming an item on the ground (arrow recovery v0). A
    /// *global* and not an ammo column on purpose: `[[ammo]]` carries no
    /// damage column either (`content/weapons.toml` says why), and one
    /// break rate for every round is the same posture one tick further
    /// out. §9.3's per-round ballistics table is where a per-round break
    /// chance would go the day one is wanted.
    pub arrow_break_pct: u32,
    /// Seconds an arrow that dealt damage lies in its target before it
    /// may be taken back; a missed arrow is takeable at once. Seconds so
    /// the file stays free of the tick rate, exactly like `fuse_s`.
    pub arrow_lodge_s: u32,
    /// The punch (`sim_core::combat::CombatContent::fist`). **Absent is no
    /// punch**: an empty hand hits nothing.
    #[serde(default)]
    pub fist: Option<Fist>,
}

/// An empty hand's swing: a melee row with no item, no structure column and
/// a price paid in the puncher's own hp.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fist {
    pub damage: u32,
    pub range_m: u32,
    /// Hp a punch that lands takes off the puncher.
    pub self_damage: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bands {
    pub ttk_melee: [u32; 2],
    /// Hits to kill for a melee row whose item is a **light** (its item
    /// declares `light_burn`): the torch. A light is a lamp that happens
    /// to hit — the reference prices its torch at half a rock — so it has
    /// its own band rather than being forced up into the weapons' band or
    /// lowering that band for every real weapon.
    pub ttk_light: [u32; 2],
    pub ttk_bow: [u32; 2],
    pub ttk_firearm: [u32; 2],
    /// Every banded weapon's headshot percent sits in this band, and none
    /// kills a naked body in one hit (`balance.rs`).
    pub headshot_pct: [u32; 2],
    /// And exactly this limb percent, for the same reason: a data edit
    /// must not be able to quietly turn a leg hit into a full one (or
    /// into nothing) underneath the TTK band, which is measured on body
    /// hits and says nothing about either end of the ladder.
    pub limb_pct: u32,
    pub armor_extra_hits_max: u32,
    pub node_yield: [u32; 2],
    pub node_hits: [u32; 2],
    pub wood_wall_minutes: [u32; 2],
    /// Percent so the file stays integer-only: [100, 300] = 1.0×–3.0×.
    pub raid_ratio_stone_pct: [u32; 2],
    /// Melee swings to break the weakest door with the best melee weapon.
    /// The door is the intended breach point, so this band is the one
    /// place a hand raid is *meant* to be possible.
    pub door_breach_swings: [u32; 2],
    /// Floor on melee swings to break *any* wall at any material — the
    /// wall is what the satchel is for, and melee must never undercut it.
    pub wall_breach_swings_min: u32,
    pub upkeep_solo_daily_max_min: u32,
}

/// The death backpack's despawn ladder (`content/balance.toml`
/// `[backpack]`; NETCODE.md §6.4 — one base constant × a rarity
/// multiplier). Lifetime = base × the multiplier of the rarest item the
/// bag holds; an empty bag rides the base.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backpack {
    pub despawn_base_min: u32,
    pub mult_common: u32,
    pub mult_uncommon: u32,
    pub mult_rare: u32,
    pub mult_very_rare: u32,
    /// What every player body adds to its death bag, carrying or not.
    #[serde(default)]
    pub body_drops: Vec<Stack>,
}

impl Backpack {
    /// The ladder in `Rarity::canon()` order — the one place the four
    /// named fields become an indexable row.
    pub fn mults(&self) -> [u32; 4] {
        [
            self.mult_common,
            self.mult_uncommon,
            self.mult_rare,
            self.mult_very_rare,
        ]
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PieceCount {
    pub piece: String,
    pub count: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StarterBase {
    pub pieces: Vec<PieceCount>,
    pub items: Vec<Stack>,
}

/// The survival clock (`content/balance.toml` `[survival]`; DESIGN.md §2
/// "hunger/thirst minimal — a slow health drain past a timer, food to reset
/// it"). Minutes and per-minute rates, because those are the units the
/// design speaks; `bake_survival` converts them to ticks once so the sim
/// never multiplies a clock. Proposed defaults, DECISIONS.md §open
/// ("survival clock v0").
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Survival {
    pub max_food: u32,
    pub max_water: u32,
    /// What a fresh body starts with (join and respawn), Rust-style: not
    /// full. Zero or absent is a full meter / full hp.
    #[serde(default)]
    pub spawn_hp: u32,
    #[serde(default)]
    pub spawn_food: u32,
    #[serde(default)]
    pub spawn_water: u32,
    /// Minutes from a full meter to an empty one, at rest.
    pub food_minutes_to_empty: u32,
    pub water_minutes_to_empty: u32,
    /// Hit points a minute while the matching meter reads zero.
    pub starve_hp_per_min: u32,
    pub dehydrate_hp_per_min: u32,
    /// The drink verb (wire v15, `survival::drink`): water units one
    /// mouthful of the sea restores, and the hit points swallowing it
    /// costs. The sea is salt — that is the design, not a tax. Zero
    /// `drink_water` disarms the verb, and `validate::structural` then
    /// requires a gatherable to answer thirst instead.
    pub drink_water: u32,
    pub drink_hp_cost: u32,
    /// A mouthful of the sea, when it differs from a lake's `drink_water`
    /// (the water pass: salt water is the poorer drink). Absent is the
    /// lake's mouthful; zero refuses the sea to the mouth.
    #[serde(default)]
    pub drink_water_salt: Option<u32>,
    /// The water vessels (`survival::drink`, `World::pour`): one with room,
    /// held at water, the drink verb fills to the brim (with the sea's salt
    /// water only when `salt`); eating from it drinks a sip.
    #[serde(default)]
    pub vessels: Vec<VesselDef>,
    /// Bleeding (Rust's metabolism `bleeding`): the share of the hp a hit
    /// takes that opens a wound, per cent, and the hp a minute an open
    /// wound costs until it has taken that much or is bandaged. Absent is
    /// no bleeding at all.
    #[serde(default)]
    pub bleed_pct: u32,
    #[serde(default)]
    pub bleed_hp_per_min: u32,
    /// What work costs on top of the drain at rest, per cent of it: a
    /// sprint while it lasts, and a melee or tool swing for its interval.
    /// Absent is no activity cost.
    #[serde(default)]
    pub sprint_food_pct: u32,
    #[serde(default)]
    pub sprint_water_pct: u32,
    #[serde(default)]
    pub swing_food_pct: u32,
    #[serde(default)]
    pub swing_water_pct: u32,
}

/// One water vessel (`[[survival.vessels]]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VesselDef {
    pub item: String,
    /// What it holds full, ml.
    pub ml: u32,
    /// One drink, ml.
    pub sip_ml: u32,
    /// The water meter a litre is worth.
    pub water_per_l: u32,
    /// It may be filled at the sea.
    #[serde(default)]
    pub salt: bool,
}

/// Wet and cold (`content/balance.toml` `[exposure]`; weather v0,
/// `sim_core::exposure`). Everything per mille of a full meter and per
/// second, because the sim steps a body once a second; distances in
/// centimetres. Absent is the inert default: nothing gets wet, nobody
/// gets cold.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exposure {
    /// Wet gained a second in the heaviest rain, with nothing overhead.
    pub wet_rain_per_s: u32,
    /// Wet lost a second when nothing is wetting you, and beside a fire.
    pub dry_per_s: u32,
    pub dry_fire_per_s: u32,
    /// Standing in water this deep soaks you through, cm.
    pub soak_depth_cm: u32,
    /// The chill the night, the heaviest rain, the strongest wind and being
    /// soaked through each add. The night's only counts with `cold_per_c` 0
    /// (no air): with the air armed, the night's cold is its temperature.
    #[serde(default)]
    pub night_cold: u32,
    pub rain_cold: u32,
    pub wind_cold: u32,
    pub wet_cold: u32,
    /// The chill a fire in reach and a torch in hand take away.
    pub fire_warmth: u32,
    pub torch_warmth: u32,
    /// How near a fire has to be to warm you, cm.
    pub heat_radius_cm: u32,
    /// How fast the body's chill follows where the world is pushing it.
    pub chill_rise_per_s: u32,
    pub chill_fall_per_s: u32,
    /// Past this chill the cold costs hp; this many a minute at full chill.
    pub hurt_at: u32,
    pub hurt_hp_per_min: u32,
    /// The cold's metabolic cost: percent of the normal food and water drain
    /// added at full chill, scaled by the chill.
    #[serde(default)]
    pub cold_food_pct: u32,
    #[serde(default)]
    pub cold_water_pct: u32,
    /// Comfort (Rust's), per mille: a lit fire's, each other body's at it,
    /// and how far the meter moves a second.
    #[serde(default)]
    pub fire_comfort: u32,
    #[serde(default)]
    pub company_comfort: u32,
    #[serde(default)]
    pub comfort_per_s: u32,
    /// Natural regen (Rust's metabolism): hp a minute at an empty stomach
    /// and no comfort; what a full stomach and full comfort add, per cent;
    /// how far it mends with no comfort, per cent of max hp.
    #[serde(default)]
    pub regen_hp_per_min: u32,
    #[serde(default)]
    pub regen_fed_pct: u32,
    #[serde(default)]
    pub regen_comfort_pct: u32,
    #[serde(default)]
    pub regen_cap_pct: u32,
    /// What regen asks: more food and water than these, no more chill than
    /// this, and this many seconds unhurt.
    #[serde(default)]
    pub regen_food_min: u32,
    #[serde(default)]
    pub regen_water_min: u32,
    #[serde(default)]
    pub regen_chill_max: u32,
    #[serde(default)]
    pub regen_calm_s: u32,
    /// What regen costs: percent of the normal food and water drain added.
    #[serde(default)]
    pub regen_food_pct: u32,
    #[serde(default)]
    pub regen_water_pct: u32,
    /// The air (climate v0): under `cold_below_c` it chills, `cold_per_c`
    /// per mille a degree, in place of `night_cold` (0 keeps the night's
    /// flat cold). Over `hot_above_c` it heats, `heat_per_c` a degree.
    #[serde(default)]
    pub cold_below_c: i32,
    #[serde(default)]
    pub cold_per_c: u32,
    #[serde(default)]
    pub hot_above_c: i32,
    #[serde(default)]
    pub heat_per_c: u32,
    /// Degrees a roof's shade takes off the heat.
    #[serde(default)]
    pub shade_c: i32,
    /// Heat being soaked through takes away, per mille.
    #[serde(default)]
    pub wet_cool: u32,
    /// Per mille of worn warmth that holds heat in when it is hot.
    #[serde(default)]
    pub clothes_heat_pm: u32,
    /// Percent of the normal water drain added at full heat.
    #[serde(default)]
    pub heat_water_pct: u32,
    /// Past this heat it costs hp; this many a minute at full heat.
    #[serde(default)]
    pub heat_hurt_at: u32,
    #[serde(default)]
    pub heat_hp_per_min: u32,
    /// The Verdigris' meter (`sim_core::exposure::corrode`), per mille: what
    /// a second at its heart adds, what a vent's fire adds on top, what a
    /// second out of it takes away; past `fel_hurt_at` it costs
    /// `fel_hp_per_min` at a full meter; over `fel_regen_max` nothing mends;
    /// no worn set wards off more than `fel_ward_max`. All optional: absent
    /// is a Verdigris that only looks the part.
    #[serde(default)]
    pub fel_rise_per_s: u32,
    #[serde(default)]
    pub fel_vent_per_s: u32,
    #[serde(default)]
    pub fel_fall_per_s: u32,
    #[serde(default)]
    pub fel_hurt_at: u32,
    #[serde(default)]
    pub fel_hp_per_min: u32,
    #[serde(default)]
    pub fel_regen_max: u32,
    #[serde(default)]
    pub fel_ward_max: u32,
    /// What a second at a hot spot's core adds (`sim_core::blight`: the loot
    /// sites burning from act II), per mille. Optional; absent is hot spots
    /// that only look the part.
    #[serde(default)]
    pub fel_pocket_per_s: u32,
    /// Snow (snow v0): per mille of the rain's wetting that snow does where
    /// the air freezes. Absent, snow wets as the rain does.
    #[serde(default = "thousand")]
    pub snow_wet_pm: u32,
    /// Drowning (`sim_core::World::breathe`): the seconds of breath a body
    /// holds with its mouth under, and the hp a second the water costs at
    /// none left, ramping in from half. Absent is water nobody drowns in.
    #[serde(default)]
    pub air_s: u32,
    #[serde(default)]
    pub drown_hp_per_s: u32,
    /// Clothing v1 (Rust's rule): the summed worn `cold_pct` that takes all
    /// of the cold away (theirs: 400). Absent is the old flat rule.
    #[serde(default)]
    pub warm_full_pct: u32,
    /// The air at which clothes dry at `dry_per_s`, whole °C; slower under
    /// it, none at freezing but by a fire. Absent is the flat rate.
    #[serde(default)]
    pub dry_ref_c: i32,
}

/// `Exposure::snow_wet_pm`'s default: all of the rain's.
fn thousand() -> u32 {
    1000
}

/// The air (`content/balance.toml` `[climate]`; climate v0,
/// `sim_core::climate`): whole degrees Celsius by the hour, the biome, the height
/// and the weather. Absent is 0 °C everywhere, which nothing reads unless
/// `[exposure]` asks for the air — and an armed `[exposure]` always does,
/// for whether the rain falls as snow (snow v0), so it needs one.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Climate {
    /// Temperate ground at dawn and at the warmest hour.
    pub temperate_low_c: i32,
    pub temperate_high_c: i32,
    /// The arid north's.
    pub arid_low_c: i32,
    pub arid_high_c: i32,
    /// The arctic south's (snowcaps v0).
    pub arctic_low_c: i32,
    pub arctic_high_c: i32,
    /// Above this height the air cools a degree every `lapse_m`.
    pub lapse_from_m: u32,
    pub lapse_m: u32,
    /// How much of the day's swing full cloud takes away, per mille.
    pub cloud_flatten_pm: u32,
    /// How much colder the heaviest rain makes the air.
    pub rain_cool_c: i32,
    /// Crops grow at full pace from `crop_warm_c` to `crop_hot_c`, slower
    /// toward `crop_frost_c` and `crop_scorch_c`, not at all past either.
    /// All four 0: crops ignore the air.
    #[serde(default)]
    pub crop_frost_c: i32,
    #[serde(default)]
    pub crop_warm_c: i32,
    #[serde(default)]
    pub crop_hot_c: i32,
    #[serde(default)]
    pub crop_scorch_c: i32,
}

/// The declared bands + globals the anchors compute against
/// (`content/balance.toml`; DECISIONS.md §open "balance bands").
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Balance {
    pub globals: Globals,
    pub bands: Bands,
    pub banded_nodes: Vec<NodeArchetype>,
    pub starter_base: StarterBase,
    pub backpack: Backpack,
    pub survival: Survival,
    /// Wet and cold (weather v0). Defaulted: content without it plays dry.
    #[serde(default)]
    pub exposure: Exposure,
    /// The air (climate v0). Defaulted with `exposure`.
    #[serde(default)]
    pub climate: Climate,
    /// What a fresh character spawns holding (`[[spawn_kit]]`).
    ///
    /// **Defaulted, because a naked spawn is the game.** Content that
    /// authors no kit still boots and grants nothing — which is what a
    /// public shard wants and what every test fixture already assumes. The
    /// alpha's kit exists so the build and hammer verbs can be exercised at
    /// all; `DECISIONS.md` §open "spawn kit v0" is where it gets armed or
    /// emptied for a real shard, and that is an operator call.
    #[serde(default)]
    pub spawn_kit: Vec<Stack>,
}

/// One of the town's vendors (`content/sites.toml`, `sim_core::vend`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Vendor {
    /// What the kiosk's panel is headed with.
    pub name: String,
    pub offer: Vec<Offer>,
}

/// Pay `pay_n` of `pay` for `get_n` of `get`; junk on exactly one side.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub pay: String,
    pub pay_n: u16,
    pub get: String,
    pub get_n: u16,
    /// A world unlock the offer waits on (`content/arc.toml`).
    #[serde(default)]
    pub unlock: Option<String>,
}

/// `content/arc.toml` `[seal]`: the steel door inside a lab
/// (`sim_core::lab::Seal`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seal {
    /// Structure damage that opens it.
    pub hp: u32,
    /// How long it then stands open.
    pub open_minutes: u32,
    /// How long after the last hit damage short of that is gone.
    pub mend_minutes: u32,
}

/// `content/arc.toml` `[standings]`: what a wipe's players are ranked on
/// (`server::standings`). Every score is farm-minutes of goods, the balance
/// math's currency, so a base's hoard, a deposit to a work and a kill sit on
/// one scale. Absent means these defaults.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Standings {
    /// A deposit to a work counts this per cent of what it is worth: the
    /// public good outranks a hoard, so a player raided on day two still
    /// has a board to climb.
    pub given_pct: u32,
    /// The deposit that lights a work, per act of that work.
    pub lit_points: u32,
    /// Fuel into a dry tank.
    pub rekindled_points: u32,
    /// Solving a lock.
    pub solved_points: u32,
    /// Killing another player.
    pub kill_points: u32,
    /// What a base holds counts this per cent toward the island score.
    pub hoard_pct: u32,
    /// Farm-minutes a unit, for items the balance math cannot price (loot
    /// and drops). Anything it can price and this does not name is priced
    /// by recipe expansion; anything neither prices is worth nothing.
    pub worth: BTreeMap<String, f64>,
}

impl Default for Standings {
    fn default() -> Self {
        Standings {
            given_pct: 200,
            lit_points: 300,
            rekindled_points: 50,
            solved_points: 200,
            kill_points: 30,
            hoard_pct: 100,
            worth: BTreeMap::new(),
        }
    }
}

/// `content/arc.toml` `[arc]`: the wipe its hours are written for, and how a
/// quiet shard's works burn (`sim_core::works`, `ARC.md` F1).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArcGlobals {
    /// How long a wipe the works' hours are written for, 24..=2160. A shard
    /// on a schedule scales them to its own (`WorksContent::fit`).
    #[serde(default = "week_hours")]
    pub wipe_hours: u32,
    /// At or below this many players online a tank burns at
    /// `quiet_burn_pct`; at or above `busy_players`, at full rate.
    pub quiet_players: u16,
    pub busy_players: u16,
    pub quiet_burn_pct: u16,
}

fn week_hours() -> u32 {
    168
}

/// One work (`[[work]]`): a broken machine the server pays to light.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Work {
    pub id: String,
    /// What the island panel and the terminal call it.
    pub name: String,
    /// `town`, `ziggurat`, or a landmark kind (`mast`, `ruin`, `tower`,
    /// `stones`, `yard`, `anvil`, `arch`, `spires`).
    pub site: String,
    /// Which of that landmark kind, nearest the island's middle first.
    #[serde(default)]
    pub nth: u8,
    /// The terminal, metres in the site's own frame: [x, y, z].
    pub at: [f32; 3],
    /// The act it belongs to (`ARC.md` §2), 1..=4.
    pub act: u8,
    /// The hour of the wipe deposits open.
    pub opens_hour: u32,
    /// The hour it lights itself if nobody paid.
    pub fallback_hour: u32,
    /// Hours between its quota being met and it lighting (THE SEVERED GATE's
    /// countdown); 0, the default, lights on the deposit that meets it.
    /// Unpaid, it starts counting this long before `fallback_hour`.
    #[serde(default)]
    pub countdown_hours: u32,
    /// Set for the rest of the wipe once lit (an `unlock.` id).
    #[serde(default)]
    pub floor_unlock: Option<String>,
    /// Held only while its tank has fuel.
    #[serde(default)]
    pub ceiling_unlock: Option<String>,
    /// What the tank burns, how much it holds, and how much an hour.
    pub fuel: String,
    pub fuel_max: u32,
    pub burn_per_hour: u32,
    /// The quota.
    pub inputs: Vec<Stack>,
    /// Convoys (`sim_core::convoy`): a column of this many carriers
    /// (`mob.carrier`) sets out for it every `convoy_minutes` while it takes
    /// deposits. Both 0, the default, is a work no convoy feeds; at most one
    /// work, past act II, may have them.
    #[serde(default)]
    pub convoy_carriers: u8,
    #[serde(default)]
    pub convoy_minutes: u32,
}

/// One effect (`[[effect]]`): while `unlock` is held, `knob` runs at `pct`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArcEffect {
    pub unlock: String,
    /// A knob the sim knows: `smelt_pct`, `heal_pct`, `research_pct`,
    /// `gather_pct`, `extract_pct`, `notice_pct` (`sim_core::works::KNOB_*`).
    pub knob: String,
    pub pct: u16,
}

/// `content/arc.toml` `[glyphs]`: the ancients' script, one glyph per
/// character, fixed forever (`sim_core::lore`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Glyphs {
    pub alphabet: String,
}

/// One speaker (`[[speaker]]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Speaker {
    pub id: String,
    pub name: String,
    pub site: String,
    #[serde(default)]
    pub nth: u8,
    pub at: [f32; 3],
    pub topic: Vec<Topic>,
}

/// One topic a speaker answers: the first line whose `when` holds is said.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Topic {
    pub title: String,
    /// A skin season (`content/skins.toml`): asking this topic gives every
    /// row of it to the asker's wallet, and its lines are the three `gift:`
    /// outcomes (`server/src/gifts.rs`).
    #[serde(default)]
    pub gift: Option<String>,
    /// What a gift topic costs, taken from the asker's pack when it gives
    /// (THE OUTFITTER's Abyss Rug, for junk). A priced gift also says a
    /// `gift:short` line to whoever cannot pay.
    #[serde(default)]
    pub price: Option<Stack>,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    #[serde(default)]
    pub when: Option<String>,
    pub text: String,
}

/// One inscription (`[[inscription]]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inscription {
    pub id: String,
    pub site: String,
    #[serde(default)]
    pub nth: u8,
    pub at: [f32; 3],
    /// The glyphs reading it teaches, as characters of the alphabet.
    #[serde(default)]
    pub teaches: String,
    /// What it says, in the alphabet and spaces; `{mech.x}` is replaced by
    /// that mechanism's answer for this wipe.
    pub text: String,
}

/// One mechanism (`[[mechanism]]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mechanism {
    pub id: String,
    pub name: String,
    pub site: String,
    #[serde(default)]
    pub nth: u8,
    pub at: [f32; 3],
    pub dials: u8,
    pub values: u8,
    pub reward: String,
    pub reward_n: u16,
    pub rest_minutes: u32,
}
