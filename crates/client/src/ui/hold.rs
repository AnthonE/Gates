//! What is in your hand, and therefore what the mouse means.
//!
//! **The reference's whole building interface is held-item modal**, and ours
//! was not: `B` opened the shape wheel whether you were holding a building
//! plan, a revolver or nothing at all, and upgrade/repair/pick-up were bare
//! keys that worked the same way. Facepunch's own wiki is explicit for both
//! items — *"right click when equipped for more options"* — and the two
//! items own different wheels:
//!
//! | held | hold right | left |
//! |---|---|---|
//! | building plan | the shape wheel, which **latches** | place the ghost |
//! | hammer | the action wheel, which **fires** | repair swing |
//!
//! **Neither item has an attack**, which is what makes this safe: the
//! reference lists the hammer's Damage Total as **0** and the building plan
//! has no damage stats at all, so binding left click away from the swing
//! costs a player nothing. That was checked before the binding moved —
//! `DECISIONS.md` "the mouse is held-item modal".
//!
//! ## Why this identifies items by NAME
//!
//! Because the wire carries nothing else. `protocol::ItemCatalog` is display
//! names and lengths; there is no content id, no tag, and no "this is a
//! building plan" flag on any table the client receives. Adding one is a
//! wire change (wall 6) for a fact the client can already derive, so the
//! same normalisation the icons key off ([`crate::ui::icons::stem`]) does
//! this too — one rule, one gate, and a rename in `content/items.toml`
//! breaks both in the same place rather than one of them silently.
//!
//! `crates/client/tests/ui.rs` §H holds the content to it: an item whose
//! normalised name is `building_plan` and one that is `hammer` must exist,
//! or this module quietly decides nothing is ever held and the mouse
//! reverts to a swing.

use crate::ui::icons::stem;
use protocol::ItemCatalog;
use sim_core::gather::ItemStack;

/// The file stem of the item that opens the shape wheel and places.
pub const PLAN_STEM: &str = "building_plan";
/// The file stem of the item that opens the action wheel and repairs.
pub const HAMMER_STEM: &str = "hammer";
/// The file stem of the item that runs wires between power parts
/// (`render::wires`).
pub const WIRE_STEM: &str = "wire_tool";
/// What calls a plane (`content/mobs.toml` `[airdrop]` `signal`).
pub const SIGNAL_STEM: &str = "signal_can";

/// What the selected hotbar slot is holding, as far as the mouse cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Held {
    /// Anything with no building verb attached — a weapon, a resource, an
    /// empty hand. The mouse keeps its ordinary meaning.
    #[default]
    Other,
    /// The building plan.
    Plan,
    /// The hammer.
    Hammer,
    /// The wire tool (`render::wires`).
    Wire,
    /// The signal can: left click sets it off.
    Signal,
}

impl Held {
    /// Does holding this open a wheel on right-click?
    pub fn opens_a_wheel(self) -> bool {
        matches!(self, Held::Plan | Held::Hammer)
    }

    /// Does left click place a building piece?
    pub fn places(self) -> bool {
        matches!(self, Held::Plan)
    }

    /// Does left click swing a repair?
    pub fn repairs(self) -> bool {
        matches!(self, Held::Hammer)
    }

    /// Should the build ghost be drawn?
    ///
    /// Only for the plan. The hammer acts on a piece that already stands, so
    /// a ghost under it would be offering a placement the left button does
    /// not make.
    pub fn shows_ghost(self) -> bool {
        matches!(self, Held::Plan)
    }
}

/// What the given stack is, by the catalog's name for it.
///
/// An empty stack is [`Held::Other`], not a special case: nothing in hand
/// and a rock in hand mean the same thing to the building verbs.
pub fn held(catalog: &ItemCatalog, stack: ItemStack) -> Held {
    if stack.count == 0 {
        return Held::Other;
    }
    let raw = catalog.name(stack.item as usize);
    let Ok(name) = core::str::from_utf8(raw) else {
        return Held::Other;
    };
    match stem(name).as_str() {
        PLAN_STEM => Held::Plan,
        HAMMER_STEM => Held::Hammer,
        WIRE_STEM => Held::Wire,
        SIGNAL_STEM => Held::Signal,
        _ => Held::Other,
    }
}

/// The stack in the selected hotbar slot, then [`held`] on it.
///
/// `sel` is the client-side hotbar latch, which is why it is clamped rather
/// than trusted: it is a `u8` off a keypress and the inventory is 30 slots.
pub fn held_in_hand(catalog: &ItemCatalog, inv: &[ItemStack], sel: u8) -> Held {
    if inv.is_empty() {
        return Held::Other;
    }
    let i = (sel as usize).min(inv.len() - 1);
    held(catalog, inv[i])
}

/// What a **left click** does with the selected stack — Rust's belt, where
/// the primary button uses whatever is in your hand. One answer read by the
/// input frame (swing or not), the verbs that send (eat, read, place) and
/// the HUD's hint line, so the three cannot disagree.
///
/// Until this existed only the plan and the hammer were modal, and a left
/// click with mushrooms in hand SWUNG them — at a tree ("cannot harvest
/// this") or at a person — while eating was a `J` nothing on screen named.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Click {
    /// A tool, a weapon, a resource, an empty hand (a punch, which costs
    /// the puncher hp: `CombatContent::fist`): the arm swings.
    #[default]
    Swing,
    /// The building plan places its ghost (`ghost::place_key`).
    Build,
    /// The hammer's repair swing (`verbs::keys`).
    Repair,
    /// A deployable goes down where its ghost stands (`ghost::deploy_key`).
    Deploy,
    /// Food or medicine: eat one (`ACT_CONSUME`) — the catalog's eat
    /// columns (wire v81) say which.
    Eat,
    /// A blueprint: read it (`ACT_RESEARCH`), as `J` and the pack's
    /// right-click already do (`ui::research::use_as`).
    Read,
    /// A seed (farming v2): plant one in the bed spot under the crosshair
    /// (`ACT_PLANT`, `render::farm_ghost`). A seed is what a planter's
    /// catalog roles call an input.
    Plant,
    /// The wire tool: pick a part's output, then another's input
    /// (`render::wires`).
    Wire,
    /// A charge: plant it on the structure under the crosshair
    /// (`verbs::throw_near`), as `X` does.
    Charge,
    /// Set the signal can off (`beacon::call`), by the eat verb.
    Signal,
}

/// The items a left click plants, by stem.
const CHARGE_STEMS: [&str; 2] = ["satchel_charge", "timed_explosive_charge"];

/// The grenade that is thrown and never planted (`ThrowDef::reach_cm`).
const NEVER_PLANTED: &str = "f1_grenade";

/// Would `X` be refused with this in hand because it is only ever thrown?
pub fn only_thrown(catalog: &ItemCatalog, stack: ItemStack) -> bool {
    stack.count > 0
        && core::str::from_utf8(catalog.name(stack.item as usize))
            .is_ok_and(|n| stem(n) == NEVER_PLANTED)
}

/// Is this stack a charge?
fn is_charge(catalog: &ItemCatalog, stack: ItemStack) -> bool {
    core::str::from_utf8(catalog.name(stack.item as usize))
        .is_ok_and(|n| CHARGE_STEMS.contains(&stem(n).as_str()))
}

impl Click {
    /// Does this click send `BTN_PRIMARY`? Only a swing does: a placement,
    /// a meal or a read that also swung would chop whatever it faced.
    pub fn swings(self) -> bool {
        self == Click::Swing
    }
}

/// Does pressing this stack's hotbar key EAT it rather than select it?
/// Rust's belt: food is never held — the key runs the eat and whatever was
/// in your hand stays there. A bandage is (Rust's `MedicalTool`): the key
/// brings it up and a left click wraps it on (`ItemRow::use_ticks`).
/// `render::input` skips the select and `render::verbs` sends the eat, both
/// off this.
pub fn eats_on_key(catalog: &ItemCatalog, stack: ItemStack) -> bool {
    let row = catalog.row(stack.item as usize);
    stack.count > 0 && row.eats() && row.use_ticks == 0
}

/// [`Click`] for one stack.
pub fn click_of(
    catalog: &ItemCatalog,
    research: &sim_core::research::ResearchContent,
    deploys: &sim_core::deploy::DeployContent,
    deploys_have: u16,
    stack: ItemStack,
) -> Click {
    if stack.count == 0 {
        return Click::Swing;
    }
    match held(catalog, stack) {
        Held::Plan => return Click::Build,
        Held::Hammer => return Click::Repair,
        Held::Wire => return Click::Wire,
        Held::Signal => return Click::Signal,
        Held::Other => {}
    }
    if crate::ui::research::is_paper(research, stack) {
        Click::Read
    } else if catalog.row(stack.item as usize).eats() {
        Click::Eat
    } else if is_seed(catalog, stack) {
        Click::Plant
    } else if is_charge(catalog, stack) {
        Click::Charge
    } else if crate::ui::structure::row_for_item(deploys, deploys_have, stack).is_some() {
        Click::Deploy
    } else {
        Click::Swing
    }
}

/// A stack a planter would grow: its catalog roles at `ARCH_PLANTER`
/// include `ROLE_INPUT` (farming v2's client hint, `CookContent::roles`).
pub fn is_seed(catalog: &ItemCatalog, stack: ItemStack) -> bool {
    stack.count > 0
        && crate::ui::oven::roles_of(catalog, sim_core::deploy::ARCH_PLANTER, stack.item)
            .is_some_and(|r| r & sim_core::oven::ROLE_INPUT != 0)
}

/// The HUD's bottom-left line for a hand that places nothing: what the left
/// click does with it, and a torch's light. Empty for a hand that only
/// swings — a hatchet needs no caption. The plan's and a deployable's lines
/// are `render::hud`'s, because they read the ghost.
///
/// `latch` is the client's torch latch (`render::Net::light`).
pub fn hand_hint(
    catalog: &ItemCatalog,
    research: &sim_core::research::ResearchContent,
    click: Click,
    stack: ItemStack,
    latch: bool,
) -> String {
    let name = || crate::ui::craft::item_label(catalog, stack.item).to_uppercase();
    match click {
        Click::Eat => {
            let row = catalog.row(stack.item as usize);
            let mut gives = Vec::new();
            for (n, what) in [(row.food, "food"), (row.water, "water"), (row.health, "hp")] {
                if n > 0 {
                    gives.push(format!("+{n} {what}"));
                }
            }
            // A bandage is USED, a mushroom EATEN — the verb the toast
            // prints either way is "used", but a caption can be exact.
            let verb = if row.food == 0 && row.water == 0 {
                "USE"
            } else {
                "EAT"
            };
            if row.use_ticks > 0 {
                let secs = f32::from(row.use_ticks) / sim_core::limits::TICK_HZ as f32;
                return format!(
                    "{verb}  {}  {}   (left click · {secs:.0} s)",
                    name(),
                    gives.join(" · ")
                );
            }
            format!("{verb}  {}  {}   (left click)", name(), gives.join(" · "))
        }
        Click::Read => format!(
            "READ  {}   (left click)",
            crate::ui::research::stack_label(catalog, research, stack).to_uppercase()
        ),
        Click::Repair => "REPAIR   (left click · hold right: upgrade, rotate, pick up)".to_string(),
        Click::Swing => {
            // A bow says how it is worked, which a first-time player cannot
            // guess: the left click alone does nothing with one.
            if catalog.row(stack.item as usize).draws() {
                return format!(
                    "{}   (hold right mouse to draw · left click to loose)",
                    name()
                );
            }
            // Nor would a tap tell anyone that a grenade is held to throw.
            if catalog.row(stack.item as usize).lob {
                let plant = if only_thrown(catalog, stack) {
                    ""
                } else {
                    " · [X] plant it"
                };
                return format!("{}   (hold left click to throw{plant})", name());
            }
            let Some(row) = held_model(catalog, stack) else {
                return String::new();
            };
            if HELD_MODELS[row].light.is_none() {
                return String::new();
            }
            let max = catalog.cond_max(stack.item as usize);
            if stack.cond == 0 {
                return format!("{}  BURNT OUT", name());
            }
            let left = if max > 0 {
                format!(
                    "  {}%",
                    (stack.cond as u32 * 100).div_ceil(max as u32).min(100)
                )
            } else {
                String::new()
            };
            if latch {
                format!("{}  LIT{left}   ([F] put out)", name())
            } else {
                format!("{}{left}   ([F] light)", name())
            }
        }
        Click::Plant => plant_hint(catalog, research, stack, crate::ui::farm::PlantAim::None),
        Click::Build | Click::Deploy => String::new(),
        Click::Charge => format!(
            "{}   (left click: plant it on the wall or door you are looking at)",
            name()
        ),
        Click::Signal => "CALL A PLANE HERE   (left click · the whole island is told)".to_string(),
        Click::Wire => {
            "[LMB] A PART'S OUTPUT, THEN ANOTHER'S INPUT  ·  [RMB] PULL A PART'S WIRES".to_string()
        }
    }
}

/// [`hand_hint`]'s line for a seed in hand, said against where the planting
/// ghost stands (`render::farm_ghost`): a bed spot, soft open ground, or the
/// reason the ground would refuse it, as the deploy line says a red ghost's.
/// A clone names its genome ("CORN CLONE · GGYHWX").
pub fn plant_hint(
    catalog: &ItemCatalog,
    research: &sim_core::research::ResearchContent,
    stack: ItemStack,
    aim: crate::ui::farm::PlantAim,
) -> String {
    use crate::ui::farm::PlantAim;
    let name = crate::ui::research::stack_label(catalog, research, stack).to_uppercase();
    match aim {
        PlantAim::None | PlantAim::Bed => format!("[LMB] PLANT {name}"),
        PlantAim::Ground => format!("[LMB] PLANT {name} IN SOFT GROUND"),
        PlantAim::No(why) => format!("PLANT {name}  — {why}"),
    }
}

/// [`click_of`] on the selected hotbar slot, clamped for [`held_in_hand`]'s
/// reason.
pub fn click_in_hand(
    catalog: &ItemCatalog,
    research: &sim_core::research::ResearchContent,
    deploys: &sim_core::deploy::DeployContent,
    deploys_have: u16,
    inv: &[ItemStack],
    sel: u8,
) -> Click {
    if inv.is_empty() {
        return Click::Swing;
    }
    let stack = inv[(sel as usize).min(inv.len() - 1)];
    click_of(catalog, research, deploys, deploys_have, stack)
}

/// Where a held row's geometry comes from.
///
/// Data only, deliberately: this module is the headless arithmetic tier, so
/// a generated row carries a NAME and `render::heldgen` owns the mesh behind
/// it. An unknown name there is a panic at boot and a red render-tier test
/// (`tests/held_assets.rs`), never a silent empty hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldSrc {
    /// A `.glb` under the asset root: single primitive, single material,
    /// authored standing (+Y up, feet at y = 0) — `ci/import_meshy.py`'s
    /// convention, gated per file by `tests/held_assets.rs`.
    Glb(&'static str),
    /// Built at startup by `render::heldgen`, same authoring convention.
    Gen(&'static str),
}

/// The viewmodel a held item draws, keyed by the same normalised name the
/// icons and the mouse modality key off.
///
/// **This is the third reader of `stem`, and that is the point.** The wire
/// carries display names (and, since v46, condition ceilings — a number,
/// not an identity) — no content id, no tag — so a
/// rename in `content/items.toml` has exactly one place to break rather than
/// three, and `tests/ui.rs` drives all three off the same table. The
/// alternative was an item→model id on the wire, which is wall 6 for a fact
/// the client can already derive.
///
/// Order is the model-handle order `render::viewmodel` loads, so an index
/// here is an index there. Paths are relative to the asset root.
///
/// **The deployables reuse the world's own `models/deploy/*.glb`**, scaled
/// down — holding a box shows the box you would place, out of assets already
/// shipped. Not the fire pit: `fire.glb` bakes a lit `emissiveFactor` and a
/// carried unlit one must not glow (`tests/held_assets.rs::nothing_held_glows`),
/// so its row is the prop kit's cold one, like every item with no file.
/// A long gun's lay and presentation yaw at the hip: solved so its barrel
/// runs from the fist to the crosshair fifteen metres out through the rest
/// hold's tilt (`render::viewmodel::tilt`), the top canted 17° in toward the
/// eye. The quarter-turn and the pistol's display yaw had it 17° right of
/// the view and 17° up, a carry rather than a gun on its target.
pub const LONG_GUN_LAY: f32 = 1.771;
pub const LONG_GUN_YAW: f32 = 0.578;

pub const HELD_MODELS: [HeldModelDef; 137] = [
    // **The bat replaced the rock** (operator, 2026-10-06: Triple T's bat,
    // the rock's numbers). Generated by `render::heldgen`, held near the knob.
    //
    // **Carried near upright, the way the reference carries a hatchet**, and not
    // on the hatchet's 1 o'clock row: the operator sent a reference frame (an
    // axe stood up in the lower right, whole in frame, the thumb wrapped round
    // the front of the haft) with *"too big"* and *"we have the hand kinda
    // odd"*, then *"let gravity pull the bat down some and make it a bit
    // bigger"*. Picked off captures, not reasoned: lay −60° / yaw 160° hangs
    // it at 72° on screen (the barrel's weight dropping it 18° right of
    // upright), top tipped 28° away from the eye, which keeps the whole bat
    // in frame.
    //
    // **Full size, scale 1.0, and that is not a taste call.** At 0.66 the
    // handle drew 2.2 cm across, thinner than the thumb closed on it
    // (operator: *"his thumb is thicker than the thinnest part of the
    // bat"*). At 1.0 it is the 3.4 cm the hand's grip line was measured for
    // (`VIEWMODEL_SEAT`'s 3.2 cm rod), so the fist and the bat agree.
    //
    // **The wrist is straight, and that is what the angles were solved
    // for.** The first full-size carry bent the wrist BACK 41° (operator:
    // *"his wrist looks bent back too far"*) — the hatchet's own row bends
    // it back 25°. These angles were swept against `hand_set`'s turn split
    // into extension and deviation in the hand bone's frame, and picked off
    // captures among the near-neutral ones: 6° in all, 0° of it extension,
    // the forearm turned 2° and the arm moved 2.7 cm. The roll is 0 — the
    // hold clip's own hand, which is why the arm barely moves. The fingers
    // closing on the handle is `render::fingers`, not this row.
    HeldModelDef {
        key: "bat",
        src: HeldSrc::Glb("models/held/bat.glb"),
        height_m: 0.840,
        grip_frac: 0.135,
        scale: 1.0,
        lay: -1.047,
        pose_yaw: 2.793,
        stroke: Stroke::Chop,
        light: None,
        grip_roll: Some(0.0),
        arm_turn: false,
    },
    // A hafted tool is held near the butt, far from the head. 0.25 of the
    // model is **36% up the haft**, which is where the number finally means
    // what this line has always claimed: the haft is the bottom 0.393 m of a
    // 0.562 m model and the head is the rest. It used to mean 48%, a choked
    // grip halfway up, because the haft was only half the model's declared
    // height when the model was measured across its own lean.
    //
    // **0.562 is not a regenerated asset, it is the same axe measured along
    // the haft instead of across the box** (`ci/stand_grip.py`, 2026-09-01).
    // The file was authored leaning 32°, so its +Y extent was the diagonal's
    // shadow — and, worse, `import_meshy.py` centres the BOUNDING BOX, which
    // on a heavy head hung off one side of a leaning handle put the haft
    // **121 mm from the +Y axis at the grip height**. `viewmodel::pose` did
    // what it says and slid thin air into the palm, so the axe hung a hand's
    // width beside the fist and pointed 32° across the frame (operator,
    // 2026-09-01, with the frame). Standing it up is a rigid rotation:
    // nothing about the axe changed size, and `scale` is still 1.0.
    //
    // **And it is neither `tool` nor plain `upright`; the pose is two
    // measured angles** (operator, 2026-09-01, twice, with a reference frame
    // each time: *"it needs to be a right angle"*, then *"it needs to tilt
    // more to the right and then back towards the character"*).
    //
    // `lay = FRAC_PI_2` — what `tool()` gives — is what a SPEAR wants. On a
    // hatchet it laid the haft to **19.5° above horizontal**, drawing at 36°
    // on screen, within a few degrees of the forearm's own diagonal: the axe
    // read as the arm continuing rather than as a thing being carried. Flat
    // upright (`lay = 0`) is 69° and 106.7° on screen — vertical, but leaning
    // 17° LEFT and only 13° back. These two angles are the pose the second
    // reference describes, solved rather than nudged. Then turned again
    // (operator, 2026-09-01: *"rotate the axe counter clockwise 22 degrees.
    // then if the bottom of the axe was pinned down the whole then need to
    // rotate forward way more"*): **22.3° CCW in the image plane — the
    // APPARENT angle, 84.6° → 106.9°, which is not the direction vector's
    // 94° because the item hangs 0.32 m right of centre and perspective
    // tilts it — and the head swung 55° forward, from 20.5° leaning back at
    // the eye to 35.0° away from it**, at 52.2° of elevation. Then 8° back
    // clockwise, then 45.8° more (*"if the rotation was in the middle of the
    // axe object then its facing at 11 oclock we need it at around 1 o
    // clock"*): butt-to-head **105.8° → 60.0°**, elevation held at 54.8°,
    // lean −10.1°.
    //
    // ⚠ **Measure that angle in PIXELS, not in NDC, and not on the point
    // cloud's principal axis.** Both wrong ways were tried here. NDC is
    // aspect-corrected and pixels are not, so a 16:9 frame stretches x by
    // 1.78 and an angle read in NDC is off by ~7° — the operator reads the
    // screen. And a PCA of the projected silhouette is not the direction the
    // axe points, because this head is 61% of the model's length and hangs
    // off one side, so the cloud's principal axis is the HEAD's axis: it
    // read 97° where the picture read 106°, and solving on it swung the axe
    // flat. Butt centroid to head centroid, projected, in pixels, is the one
    // that agreed with the frame (it put the head at 830, 348 against 835,
    // 375 measured off the capture).
    //
    // ⚠ **The elevation is the constraint nobody would guess, and it is why
    // the lean stops at 20°.** "Back towards the character" is depth, and
    // depth is foreshortening: at 27° the head starts to read as a lump and
    // at 34.5° — which was tried, and shot — the silhouette stops being an
    // axe at all. Holding elevation at 69° is what keeps the head high enough
    // in frame to still have a shape. The trade is visible in one place:
    // `posesheet.py`'s projection of these four poses, which is arithmetic
    // through the same camera and agreed with the captures it was checked
    // against.
    //
    // `pose_yaw` also decides which way the head faces, and that is the other
    // reason it is not 0: the head's long axis is the model's +X, so untwisted
    // it lies broadside — 34.5 of its 34.5 cm across the screen, on an axe
    // whose head is already 61% of its own length.
    //
    // The thumb line (*"in line with the thumb"*) is the HAND's to meet, not
    // this row's: every pose that satisfies the framing above sits ~90° off
    // the clip's thumb, so `grip_roll` turns the hand and forearm onto the
    // haft instead (`render::viewmodel::hand_fit`) and these angles stay.
    //
    // ⚠ **The lean was invisible until the model was stood up**: the file's
    // own 32° lean cancelled a third of the lay, so the wrong angle and the
    // wrong asset were hiding each other.
    HeldModelDef::hafted(
        "stone_hatchet",
        "models/held/stone_hatchet.glb",
        0.562,
        0.15,
        0.72,
    ),
    // **The pickaxe and the hammer are carried the way the axe is**, and they
    // are the same row three times rather than three tunings: measured with
    // `ci/posesheet.py`, both are head-heavy tools whose long axis IS the
    // model's +Y and whose butt-to-head vector is within 0.8° of it, so the
    // hatchet's angles put them at 1 o'clock the way they put the hatchet
    // there. That last part is the whole of the evidence, and it is worth
    // saying what is NOT evidence: elevation, lean and the haft's clearance
    // through the fist are functions of `lay` and `pose_yaw` alone — the
    // clearance measure is the distance from a line to the hand and never
    // touches the mesh — so "54.8° and 2.56 cm" is true of every row at these
    // angles, the building plan included, and says nothing about whether a
    // given tool belongs here. `clock()` is the only one of the four that
    // reads the model.
    //
    // They were `tool()`, i.e. `lay = FRAC_PI_2`, which is the pose the hatchet
    // was in before 2026-09-01 and is wrong for the same reason: it lays the
    // haft to 19.5° above horizontal, within a few degrees of the forearm's own
    // diagonal, so the tool reads as the arm continuing.
    HeldModelDef::hafted(
        "stone_pickaxe",
        "models/held/stone_pickaxe.glb",
        0.600,
        0.22,
        1.0,
    ),
    // Carried as the axe is, but it taps: the hammer's swing is a repair.
    HeldModelDef::hafted("hammer", "models/held/hammer.glb", 0.350, 0.25, 1.0).stroked(Stroke::Tap),
    // A rolled document is carried in the middle — no haft either, so the
    // fist closes around the roll rather than beside it. 0.50 of 0.069 is
    // 3.5 cm; the same fraction used to mean 15 cm up a model 6.9 cm tall.
    // Its click builds, so it never swings; if it did, a roll of paper bashes.
    HeldModelDef::tool(
        "building_plan",
        "models/held/building_plan.glb",
        0.069,
        0.50,
    )
    .stroked(Stroke::Bash),
    // **The spear is the reason this table has a fraction at all.** At 1.8 m
    // it is seventeen times the rock's height, and one shared offset put its
    // butt through the camera. The fist a third of the way up from the butt
    // is a carry — 1.17 m of shaft and point ahead of the hand, 0.63 m behind
    // it leaving the frame at the near plane, which is what every
    // first-person spear does. **And it is the only row that thrusts**: the
    // chop every other row draws swept this point across the frame and
    // landed it below the horizon, which is the wrong verb for a spear.
    HeldModelDef::thrust("wooden_spear", "models/held/wooden_spear.glb", 1.800, 0.35),
    HeldModelDef::thrust("stone_spear", "models/held/stone_spear.glb", 1.800, 0.35),
    // A bow is held at the riser, dead centre between the limbs — and held
    // UPRIGHT, which is what a bow looks like in a hand and what laying it
    // flat never did. Drawn at 0.8: a viewmodel's scale cheat, so the top
    // limb stays inside the frame instead of leaving it at the hold's depth.
    //
    // **"Upright" was a table entry and not a fact about the file until
    // 2026-09-01**: the bow was authored across a 45° diagonal, so keeping it
    // upright kept the diagonal, and the riser sat 165 mm off the axis the
    // fist is on — the hatchet's defect on the other modelled hold. 1.687 is
    // the limb-to-limb length, which is what 1.191 was a diagonal's shadow
    // of; the bow is the same size on screen, because `scale` is what sets
    // that and `ci/stand_grip.py` only turns the mesh.
    HeldModelDef::upright(
        "hunting_bow",
        "models/held/hunting_bow.glb",
        1.687,
        0.50,
        0.80,
    ),
    // A torch stays upright: its whole read is the head above the fist, and
    // the flame rides the model's crown (`flame_m`).
    HeldModelDef {
        key: "torch",
        src: HeldSrc::Glb("models/held/torch.glb"),
        height_m: 0.460,
        grip_frac: 0.35,
        scale: 1.0,
        lay: 0.0,
        pose_yaw: 0.0,
        stroke: Stroke::Swipe,
        light: Some(TORCH_LIGHT),
        grip_roll: Some(GRIP_ROLL_CARRIED),
        arm_turn: false,
    },
    // A revolver is authored barrel-up so the shared quarter-turn points it
    // forward, and gripped low, at the handle.
    HeldModelDef::gun(
        "revolver",
        "models/held/revolver.glb",
        0.264,
        0.19,
        1.0,
        -0.65,
    ),
    // A crossbow is laid forward the revolver's way and held at the wrist of
    // the stock, just behind the trigger, with the butt reaching back out of
    // the bottom of the frame. Turned IN rather than out: at +0.35 it points
    // down the view with the prod across the horizon (judged on
    // `ci/posesheet.py`'s projection against the revolver's -0.65).
    HeldModelDef::gun(
        "crossbow",
        "models/held/crossbow.glb",
        0.658,
        0.36,
        0.8,
        0.35,
    ),
    // The deployables, palmed level. `height_m` restates each FILE's +Y
    // extent (the gate measures it); the grip fraction puts the palm near the
    // TOP of the shown object — carried by an upper edge, hanging below the
    // fist — which is now what the number SAYS, 0.80-odd of the object's own
    // height, rather than a fraction of a different axis that happened to
    // land there.
    // Scales are small on purpose and were judged off a capture: the first
    // cut at 0.26 put a 29 cm crate at 43 cm from the eye and it ate a
    // quarter of the frame — a held deployable is a token of the thing, and
    // the placement ghost at the reticle is the actual size claim. The
    // stations' models grew 1.15-1.3x on 2026-10-20 and their scales here
    // shrank by the same factor, so the token in the hand did not.
    HeldModelDef::deploy("small_box", "models/deploy/box.glb", 0.610, 0.83, 0.16),
    HeldModelDef::deploy(
        "large_box",
        "models/deploy/box_large.glb",
        0.900,
        0.81,
        0.15,
    ),
    HeldModelDef::deploy("sleeping_bag", "models/deploy/bag.glb", 0.308, 0.80, 0.12),
    HeldModelDef::deploy(
        "workbench",
        "models/deploy/workbench.glb",
        0.987,
        0.81,
        0.125,
    ),
    HeldModelDef::deploy("hearth", "models/deploy/hearth.glb", 1.800, 0.80, 0.111),
    // Built in Blender by `ci/prop_kit.py` (`ci/prop_recipes.py`): authored
    // standing with the grip on the +Y axis, so no `stand_grip.py` pass. The
    // metal tools and the spear carry the stone rows' poses; everything small
    // is palmed upright. The deployables are the world's own models again.
    // The metal hatchet's edge is to −X like the stone one's: built to +X, it
    // was carried with the blade facing back at the player.
    HeldModelDef::hafted(
        "metal_hatchet",
        "models/held/metal_hatchet.glb",
        0.547,
        0.15,
        0.72,
    ),
    HeldModelDef::hafted(
        "metal_pickaxe",
        "models/held/metal_pickaxe.glb",
        0.640,
        0.22,
        1.00,
    ),
    HeldModelDef::thrust("metal_spear", "models/held/metal_spear.glb", 2.000, 0.35),
    HeldModelDef::upright(
        "satchel_charge",
        "models/held/satchel_charge.glb",
        0.297,
        0.45,
        0.90,
    ),
    HeldModelDef::upright("bandage", "models/held/bandage.glb", 0.072, 0.50, 1.00),
    HeldModelDef::upright("medkit", "models/held/medkit.glb", 0.182, 0.45, 0.90),
    HeldModelDef::upright("berries", "models/held/berries.glb", 0.098, 0.30, 1.00),
    HeldModelDef::upright("mushrooms", "models/held/mushrooms.glb", 0.114, 0.25, 1.00),
    HeldModelDef::upright("corn", "models/held/corn.glb", 0.215, 0.30, 1.00),
    HeldModelDef::upright("raw_meat", "models/held/raw_meat.glb", 0.205, 0.12, 1.00),
    HeldModelDef::upright(
        "cooked_meat",
        "models/held/cooked_meat.glb",
        0.205,
        0.12,
        1.00,
    ),
    HeldModelDef::upright(
        "burnt_meat",
        "models/held/burnt_meat.glb",
        0.205,
        0.12,
        1.00,
    ),
    HeldModelDef::upright(
        "green_keycard",
        "models/held/green_keycard.glb",
        0.086,
        0.30,
        1.00,
    ),
    HeldModelDef::upright(
        "blue_keycard",
        "models/held/blue_keycard.glb",
        0.086,
        0.30,
        1.00,
    ),
    HeldModelDef::upright(
        "red_keycard",
        "models/held/red_keycard.glb",
        0.086,
        0.30,
        1.00,
    ),
    HeldModelDef::deploy("furnace", "models/deploy/furnace.glb", 1.140, 0.80, 0.133),
    HeldModelDef::deploy("recycler", "models/deploy/recycler.glb", 1.349, 0.80, 0.115),
    HeldModelDef::deploy(
        "research_table",
        "models/deploy/research_table.glb",
        0.960,
        0.81,
        0.125,
    ),
    HeldModelDef::deploy(
        "workbench_2",
        "models/deploy/workbench2.glb",
        1.200,
        0.81,
        0.117,
    ),
    HeldModelDef::deploy(
        "workbench_3",
        "models/deploy/workbench3.glb",
        1.265,
        0.81,
        0.113,
    ),
    HeldModelDef::deploy("wooden_door", "models/deploy/door.glb", 2.186, 0.50, 0.08),
    HeldModelDef::deploy(
        "metal_door",
        "models/deploy/door_metal.glb",
        2.200,
        0.50,
        0.08,
    ),
    // **Every other item**: generated on Meshy where version 2 has landed
    // (`assets/models/MANIFEST.md` §held, `WANTED.md` §12), and from the prop
    // kit (`render::heldkit`) where it has not yet — primitives baked to one
    // mesh with its paint, its chamfers and its crevices' shadow in the
    // vertices. Either way the icon is photographed from the same mesh.
    // Heights are the model's own (the gate measures them); grips and scales
    // were judged on `iconbake --hand`, against the medkit's.
    //
    // Things with a haft, a roll or a body to close on are palmed upright.
    HeldModelDef::upright("gears", "models/held/gears.glb", 0.315, 0.45, 0.70),
    HeldModelDef::upright("rope", "models/held/rope.glb", 0.095, 0.50, 0.70),
    HeldModelDef::upright("leather", "models/held/leather.glb", 0.110, 0.50, 0.70),
    HeldModelDef::upright(
        "road_signs",
        "models/held/road_signs.glb",
        0.322,
        0.40,
        0.60,
    ),
    HeldModelDef::upright(
        "sewing_kit",
        "models/held/sewing_kit.glb",
        0.119,
        0.50,
        1.00,
    ),
    HeldModelDef::upright("blueprint", "models/held/blueprint.glb", 0.150, 0.50, 0.80),
    HeldModelDef::upright(
        "semi_automatic_body",
        "models/held/semi_automatic_body.glb",
        0.210,
        0.45,
        0.80,
    ),
    HeldModelDef::upright("smg_body", "models/held/smg_body.glb", 0.156, 0.45, 0.80),
    HeldModelDef::upright(
        "rifle_body",
        "models/held/rifle_body.glb",
        0.164,
        0.45,
        0.80,
    ),
    HeldModelDef::upright(
        "metal_blade",
        "models/held/metal_blade.glb",
        0.420,
        0.17,
        0.90,
    ),
    HeldModelDef::upright(
        "metal_pipe",
        "models/held/metal_pipe.glb",
        0.425,
        0.30,
        0.90,
    ),
    HeldModelDef::upright(
        "metal_spring",
        "models/held/metal_spring.glb",
        0.256,
        0.45,
        0.90,
    ),
    HeldModelDef::upright(
        "electric_fuse",
        "models/held/electric_fuse.glb",
        0.160,
        0.50,
        1.00,
    ),
    HeldModelDef::upright(
        "medical_syringe",
        "models/held/medical_syringe.glb",
        0.279,
        0.45,
        1.00,
    ),
    HeldModelDef::upright(
        "pistol_round",
        "models/held/pistol_round.glb",
        0.087,
        0.50,
        1.00,
    ),
    HeldModelDef::upright("key_lock", "models/held/key_lock.glb", 0.160, 0.35, 1.00),
    HeldModelDef::upright("code_lock", "models/held/code_lock.glb", 0.180, 0.40, 1.00),
    HeldModelDef::upright("waterskin", "models/held/waterskin.glb", 0.310, 0.45, 0.90),
    HeldModelDef::upright(
        "full_waterskin",
        "models/held/full_waterskin.glb",
        0.320,
        0.45,
        0.90,
    ),
    // The water pass's vessels borrow the skin's models until their own
    // ship: salt water is a full skin, the jug a skin drawn a fifth larger.
    HeldModelDef::upright(
        "salt_waterskin",
        "models/held/full_waterskin.glb",
        0.320,
        0.45,
        0.90,
    ),
    // The skin's model at its authored size, the most a held model may be
    // drawn: still a size up on the skin's 0.9.
    HeldModelDef::upright("water_jug", "models/held/waterskin.glb", 0.310, 0.45, 1.0),
    HeldModelDef::upright(
        "full_water_jug",
        "models/held/full_waterskin.glb",
        0.320,
        0.45,
        1.0,
    ),
    // Handfuls, armfuls, folded things and clothes rest on the open palm;
    // a garment turned to show its front rather than its edge.
    HeldModelDef::borne("stone", "models/held/stone.glb", 0.217, 0.15, 0.90),
    HeldModelDef::borne("metal_ore", "models/held/metal_ore.glb", 0.143, 0.15, 0.90),
    HeldModelDef::borne(
        "sulfur_ore",
        "models/held/sulfur_ore.glb",
        0.185,
        0.15,
        0.90,
    ),
    HeldModelDef::borne(
        "animal_fat",
        "models/held/animal_fat.glb",
        0.178,
        0.15,
        0.90,
    ),
    HeldModelDef::borne("charcoal", "models/held/charcoal.glb", 0.145, 0.15, 0.80),
    HeldModelDef::borne("junk", "models/held/junk.glb", 0.183, 0.15, 0.70),
    HeldModelDef::borne(
        "metal_fragments",
        "models/held/metal_fragments.glb",
        0.097,
        0.15,
        0.90,
    ),
    HeldModelDef::borne("sulfur", "models/held/sulfur.glb", 0.093, 0.15, 0.60),
    HeldModelDef::borne("gunpowder", "models/held/gunpowder.glb", 0.096, 0.15, 0.60),
    HeldModelDef::borne(
        "bone_fragments",
        "models/held/bone_fragments.glb",
        0.114,
        0.15,
        0.90,
    ),
    HeldModelDef::borne(
        "sheet_metal",
        "models/held/sheet_metal.glb",
        0.050,
        0.30,
        0.60,
    ),
    HeldModelDef::borne(
        "tech_trash",
        "models/held/tech_trash.glb",
        0.048,
        0.30,
        0.80,
    ),
    HeldModelDef::borne("corn_seed", "models/held/corn_seed.glb", 0.030, 0.30, 1.00),
    HeldModelDef::borne("hemp_seed", "models/held/hemp_seed.glb", 0.032, 0.30, 1.00),
    // Farming v2's second wave: three seed heaps, and the potato and the
    // pumpkin (Meshy; the pumpkin is the vine's fruit too).
    HeldModelDef::borne(
        "potato_seed",
        "models/held/potato_seed.glb",
        0.063,
        0.30,
        1.00,
    ),
    HeldModelDef::borne(
        "pumpkin_seed",
        "models/held/pumpkin_seed.glb",
        0.023,
        0.30,
        1.00,
    ),
    HeldModelDef::borne(
        "berry_seed",
        "models/held/berry_seed.glb",
        0.013,
        0.30,
        1.00,
    ),
    HeldModelDef::borne("potato", "models/held/potato.glb", 0.063, 0.30, 1.00),
    HeldModelDef::borne("pumpkin", "models/held/pumpkin.glb", 0.301, 0.30, 0.80),
    HeldModelDef::borne("wood", "models/held/wood.glb", 0.267, 0.15, 0.50).yawed(-0.9),
    HeldModelDef::borne("cloth", "models/held/cloth.glb", 0.144, 0.15, 0.60),
    HeldModelDef::borne("tarp", "models/held/tarp.glb", 0.152, 0.15, 0.55),
    HeldModelDef::borne(
        "low_grade_fuel",
        "models/held/low_grade_fuel.glb",
        0.330,
        0.10,
        0.60,
    ),
    HeldModelDef::borne(
        "empty_propane_tank",
        "models/held/empty_propane_tank.glb",
        0.370,
        0.10,
        0.55,
    ),
    HeldModelDef::borne(
        "burlap_tunic",
        "models/held/burlap_tunic.glb",
        0.480,
        0.12,
        0.45,
    )
    .yawed(GARMENT_YAW),
    HeldModelDef::borne(
        "burlap_hood",
        "models/held/burlap_hood.glb",
        0.260,
        0.12,
        0.55,
    ),
    HeldModelDef::borne(
        "hide_poncho",
        "models/held/hide_poncho.glb",
        0.520,
        0.12,
        0.45,
    )
    .yawed(GARMENT_YAW),
    HeldModelDef::borne(
        "bone_helmet",
        "models/held/bone_helmet.glb",
        0.273,
        0.12,
        0.50,
    ),
    HeldModelDef::borne(
        "roadsign_vest",
        "models/held/roadsign_vest.glb",
        0.450,
        0.12,
        0.50,
    )
    .yawed(GARMENT_YAW),
    // The deployables: a blueprint in your own hand (`render::sheet`), a
    // token of the thing in another's and on the ground. The barricade, the
    // planter and the catcher have the world's model; the fire pit's world
    // model is lit and glows, so the kit's cold one stands in.
    HeldModelDef::deploy(
        "wooden_barricade",
        "models/deploy/barricade.glb",
        1.349,
        0.80,
        0.12,
    ),
    HeldModelDef::deploy(
        "planter_box",
        "models/deploy/planter_box.glb",
        0.500,
        0.80,
        0.10,
    ),
    HeldModelDef::deploy(
        "auto_turret",
        "models/held/auto_turret.glb",
        1.082,
        0.80,
        0.14,
    ),
    HeldModelDef::kit_deploy("camp_fire", 0.193, 0.80, 0.30),
    HeldModelDef::kit_deploy("metal_window_bars", 1.200, 0.50, 0.12),
    HeldModelDef::kit_deploy("garage_door", 1.000, 0.50, 0.12),
    HeldModelDef::kit_deploy("wooden_double_door", 1.000, 0.50, 0.12),
    HeldModelDef::kit_deploy("sheet_metal_double_door", 1.000, 0.50, 0.12),
    HeldModelDef::kit_deploy("glass_window", 0.960, 0.50, 0.12),
    HeldModelDef::kit_deploy("wood_shutters", 1.200, 0.50, 0.12),
    HeldModelDef::deploy(
        "water_catcher",
        "models/deploy/water_catcher.glb",
        1.028,
        0.80,
        0.12,
    ),
    HeldModelDef::deploy(
        "barbed_wooden_barricade",
        "models/deploy/barbed_barricade.glb",
        1.314,
        0.80,
        0.12,
    ),
    HeldModelDef::deploy(
        "wooden_floor_spikes",
        "models/deploy/floor_spikes.glb",
        0.417,
        0.50,
        0.30,
    ),
    HeldModelDef::deploy(
        "abyss_rug",
        "models/deploy/abyss_rug.glb",
        0.020,
        0.50,
        0.30,
    ),
    // Arrows, carried laid forward. On the ground an arrow keeps its own
    // stand-in, stuck where it hit (`structures::sync_loot`).
    HeldModelDef::arrow("wooden_arrow", "models/held/wooden_arrow.glb", 0.790),
    HeldModelDef::arrow("bone_arrow", "models/held/bone_arrow.glb", 0.825),
    HeldModelDef::arrow("metal_arrow", "models/held/metal_arrow.glb", 0.860),
    HeldModelDef::arrow(
        "high_velocity_arrow",
        "models/held/high_velocity_arrow.glb",
        0.860,
    ),
    HeldModelDef::arrow("fire_arrow", "models/held/fire_arrow.glb", 0.790),
    // Rust's tree items (2026-10-17; Meshy, 2026-10-18). The head-heavy
    // ones take the hafted tools' carry; the swords take `blade`'s, leaned
    // near upright with the arm turned to show the thumb. Each `reach_cm` in `weapons.toml` is
    // its row's length past the grip (`tests/melee_reach.rs`).
    HeldModelDef::hafted(
        "salvaged_hammer",
        "models/held/salvaged_hammer.glb",
        0.521,
        0.18,
        1.00,
    ),
    HeldModelDef::blade(
        "salvaged_sword",
        "models/held/salvaged_sword.glb",
        0.780,
        0.10,
        1.00,
    ),
    HeldModelDef::hafted("mace", "models/held/mace.glb", 0.700, 0.15, 1.00),
    HeldModelDef::hafted(
        "salvaged_cleaver",
        "models/held/salvaged_cleaver.glb",
        0.660,
        0.14,
        1.00,
    ),
    HeldModelDef::blade("longsword", "models/held/longsword.glb", 1.100, 0.13, 0.90),
    HeldModelDef::hafted(
        "salvaged_axe",
        "models/held/salvaged_axe.glb",
        0.621,
        0.20,
        1.00,
    ),
    HeldModelDef::hafted(
        "salvaged_icepick",
        "models/held/salvaged_icepick.glb",
        0.578,
        0.20,
        1.00,
    ),
    HeldModelDef::borne(
        "coffee_can_helmet",
        "models/held/coffee_can_helmet.glb",
        0.231,
        0.12,
        0.50,
    ),
    // Strange gear (`ARC.md` act III) wears the forged pieces' models for
    // now: the blade is the longsword a size up, which is its reach
    // (`content/weapons.toml`, `tests/melee_reach.rs`), and the helm the can.
    HeldModelDef::blade(
        "humming_blade",
        "models/held/longsword.glb",
        1.100,
        0.13,
        1.15,
    ),
    HeldModelDef::borne(
        "still_helm",
        "models/held/coffee_can_helmet.glb",
        0.231,
        0.12,
        0.50,
    ),
    HeldModelDef::borne("tank_top", "models/held/tank_top.glb", 0.600, 0.12, 0.33),
    HeldModelDef::borne("boots", "models/held/boots.glb", 0.220, 0.12, 0.60),
    HeldModelDef::borne(
        "hazmat_suit",
        "models/held/hazmat_suit.glb",
        1.000,
        0.12,
        0.25,
    ),
    HeldModelDef::upright(
        "beancan_grenade",
        "models/held/beancan_grenade.glb",
        0.160,
        0.45,
        1.00,
    )
    .stroked(Stroke::Chop),
    HeldModelDef::upright("f1_grenade", "", 0.130, 0.40, 1.00)
        .stroked(Stroke::Chop)
        .built(),
    // The beancan's body until it has its own.
    HeldModelDef::upright(
        SIGNAL_STEM,
        "models/held/beancan_grenade.glb",
        0.160,
        0.45,
        1.00,
    ),
    // Rust's guns (guns v1, Meshy; `assets/models/MANIFEST.md`). Each is
    // stood barrel-up with its top to +Z, the revolver's authoring, so the
    // shared quarter-turn points it down the view; the fist is on the pistol
    // grip (`ci/stand_grip.py` put the material there on the axis), and the
    // long guns are carried at a hair under true size, the stock reaching
    // back toward the shoulder out of the bottom of the frame, the barrel on
    // the crosshair ([`LONG_GUN_LAY`]).
    HeldModelDef::shouldered(
        "assault_rifle",
        "models/held/assault_rifle.glb",
        0.888,
        0.32,
        0.85,
    ),
    HeldModelDef::shouldered(
        "semi_automatic_rifle",
        "models/held/semi_automatic_rifle.glb",
        0.957,
        0.36,
        0.85,
    ),
    HeldModelDef::shouldered("thompson", "models/held/thompson.glb", 0.870, 0.34, 0.85),
    HeldModelDef::shouldered("custom_smg", "models/held/custom_smg.glb", 0.621, 0.42, 0.9),
    HeldModelDef::shouldered(
        "bolt_action_rifle",
        "models/held/bolt_action_rifle.glb",
        1.090,
        0.33,
        0.8,
    ),
    HeldModelDef::shouldered(
        "pump_shotgun",
        "models/held/pump_shotgun.glb",
        0.949,
        0.30,
        0.85,
    ),
    HeldModelDef::gun(
        "semi_automatic_pistol",
        "models/held/semi_automatic_pistol.glb",
        0.201,
        0.22,
        1.0,
        -0.65,
    ),
    HeldModelDef::gun(
        "python_revolver",
        "models/held/python_revolver.glb",
        0.325,
        0.17,
        1.0,
        -0.65,
    ),
    HeldModelDef::shouldered(
        "rocket_launcher",
        "models/held/rocket_launcher.glb",
        1.058,
        0.45,
        0.8,
    ),
    // Their rounds, the rocket and the charge, carried like the rest.
    HeldModelDef::borne(
        "5_56_rifle_ammo",
        "models/held/5_56_rifle_ammo.glb",
        0.038,
        0.40,
        1.0,
    ),
    HeldModelDef::borne(
        "12_gauge_buckshot",
        "models/held/12_gauge_buckshot.glb",
        0.056,
        0.40,
        1.0,
    ),
    HeldModelDef::upright("rocket", "models/held/rocket.glb", 0.600, 0.15, 0.6),
    HeldModelDef::upright(
        "timed_explosive_charge",
        "models/held/timed_explosive_charge.glb",
        0.115,
        0.45,
        0.9,
    ),
];

/// A skin with a model of its own: it replaces its row's mesh and material
/// outright, where every other skin tints the row's (`content/skins.toml`'s
/// `tint`, which still colours its icon). Authored to the row's own height
/// and grip so the row's pose holds it unchanged; `tests/held_assets.rs`
/// checks the file against the row and the catalog id against the content.
#[derive(Clone, Copy, Debug)]
pub struct SkinModelDef {
    /// `content/skins.toml`'s `catalog`.
    pub catalog: u16,
    /// The [`HELD_MODELS`] row it covers.
    pub key: &'static str,
    pub path: &'static str,
    /// Its emissive map burns (`ci/meshy_retexture.py --glow`): Rust's glow
    /// skins. The one thing in a hand that may emit, and only where a skin
    /// says so here (`tests/held_assets.rs`). Bloom, not light: nothing
    /// around it is lit.
    pub glow: bool,
}

impl SkinModelDef {
    const fn new(catalog: u16, key: &'static str, path: &'static str) -> Self {
        Self {
            catalog,
            key,
            path,
            glow: false,
        }
    }

    const fn glowing(self) -> Self {
        Self { glow: true, ..self }
    }

    /// Its store and inventory picture under `assets/`: a render of the
    /// model (`iconbake --skins`), named by catalog id, the one key the
    /// browser shell's store has too (`client-web/web/app.js` `skinArt`).
    pub fn icon(&self) -> String {
        format!("icons/skins/{}.png", self.catalog)
    }
}

/// Every skin that has its own model. Made by `ci/meshy_gen.py` (a new
/// object) or `ci/meshy_retexture.py` (the row's own mesh repainted, Rust's
/// way: held, aimed and fired exactly as the item is), then
/// `assets/models/MANIFEST.md`, `held/skins/`.
pub const SKIN_MODELS: [SkinModelDef; 22] = [
    SkinModelDef::new(1, "bat", "models/held/skins/obsidian_bat.glb"),
    SkinModelDef::new(2, "stone_hatchet", "models/held/skins/ember_hatchet.glb").glowing(),
    SkinModelDef::new(3, "stone_pickaxe", "models/held/skins/frost_pickaxe.glb"),
    SkinModelDef::new(4, "hunting_bow", "models/held/skins/bone_bow.glb"),
    SkinModelDef::new(5, "revolver", "models/held/skins/gilded_revolver.glb"),
    SkinModelDef::new(7, "bat", "models/held/skins/founder_bat.glb"),
    SkinModelDef::new(8, "stone_hatchet", "models/held/skins/founder_hatchet.glb"),
    // The Realm drop (`content/skins.toml`): Verdigris, Lapis, Tidewrack.
    SkinModelDef::new(11, "assault_rifle", "models/held/skins/verdigris_rifle.glb").glowing(),
    SkinModelDef::new(
        12,
        "python_revolver",
        "models/held/skins/verdigris_python.glb",
    )
    .glowing(),
    SkinModelDef::new(13, "longsword", "models/held/skins/verdigris_longsword.glb").glowing(),
    SkinModelDef::new(
        14,
        "metal_hatchet",
        "models/held/skins/verdigris_hatchet.glb",
    )
    .glowing(),
    SkinModelDef::new(15, "thompson", "models/held/skins/lapis_thompson.glb"),
    SkinModelDef::new(
        16,
        "bolt_action_rifle",
        "models/held/skins/lapis_bolt_rifle.glb",
    ),
    SkinModelDef::new(17, "metal_pickaxe", "models/held/skins/lapis_pickaxe.glb"),
    SkinModelDef::new(18, "mace", "models/held/skins/lapis_mace.glb"),
    SkinModelDef::new(
        19,
        "pump_shotgun",
        "models/held/skins/tidewrack_shotgun.glb",
    ),
    SkinModelDef::new(20, "custom_smg", "models/held/skins/tidewrack_smg.glb"),
    SkinModelDef::new(
        21,
        "semi_automatic_rifle",
        "models/held/skins/tidewrack_sar.glb",
    ),
    SkinModelDef::new(
        22,
        "salvaged_cleaver",
        "models/held/skins/tidewrack_cleaver.glb",
    ),
    // Placed things (wire v143): the world model repainted, so one file is
    // the box where it stands, in a hand and on the ground.
    SkinModelDef::new(23, "large_box", "models/held/skins/strongbox_box.glb"),
    SkinModelDef::new(24, "metal_door", "models/held/skins/bulkhead_door.glb"),
    // The Pump Rug (`ci/icons/pump_rug.py`): the Abyss Rug's slab, drawn.
    SkinModelDef::new(25, "abyss_rug", "models/held/skins/pump_rug.glb"),
];

/// The [`SKIN_MODELS`] index of skin `skin` worn on [`HELD_MODELS`] row
/// `row`, if that skin has a model for that row.
pub fn skin_model(row: usize, skin: u16) -> Option<usize> {
    if skin == 0 {
        return None;
    }
    let key = HELD_MODELS.get(row)?.key;
    SKIN_MODELS
        .iter()
        .position(|s| s.catalog == skin && s.key == key)
}

/// A blade's carry: the hold-frame lay and yaw that stand it near upright,
/// a few degrees left of it (operator, 2026-11-03: the fist read as an open
/// palm with the sword lying on it, then *"more vertical"*). The bat's
/// carry, which the swords had, can only be closed on by a hand that shows
/// the eye its palm — the hold clip's arm comes in from the lower right, and
/// a fist turned to show its back on that carry puts the elbow in the middle
/// of the frame. Stood this way, a straight wrist on an arm from below shows
/// the thumb wrapped over the fist. Picked off a sweep of lay, yaw and hand
/// roll in 5° steps for the elbow below the frame, the thumb toward the eye,
/// the point on screen and the blade within 20° of upright.
pub const BLADE_LAY: f32 = 0.436;
/// See [`BLADE_LAY`].
pub const BLADE_YAW: f32 = 0.262;
/// The hand's roll on a blade's haft. See [`BLADE_LAY`].
pub const BLADE_ROLL: f32 = -0.960;

/// The pose a head-heavy hafted tool is carried in — the axe's, shared by the
/// pickaxe and the hammer.
///
/// **Named once because three rows use it and a copy would drift**, which this
/// file has already watched happen to a constant inside one afternoon. Solved
/// on the pixel-space butt-to-head measure (`ci/posesheet.py`'s `clock()`)
/// against a reference frame the operator supplied on 2026-09-01: 1 o'clock on
/// screen, 54.8° of true elevation, 10.2° of lean away from the eye, and a haft
/// clearance of 2.56 cm through the closed fist.
///
/// ⚠ **These are angles about the ITEM, so they only mean this for a model
/// whose long axis is its own +Y.** `tests/held_assets.rs` is what holds every
/// row to that; a model that is widest across X gets ROLLED by `lay` rather
/// than stood up, which is why the building plan is not in this family.
pub const HAFTED_LAY: f32 = 0.960;
/// See [`HAFTED_LAY`].
pub const HAFTED_YAW: f32 = -0.663;

/// How a held row is SWUNG — the stroke `render::viewmodel::animate` draws
/// when the primary button goes down.
///
/// A property of the item and not of the swing, and it lives here for the
/// module header's reason: the pose is arithmetic that can be silently wrong,
/// and so is this. A spear drawn with the hatchet's chop is not a bit off, it
/// is the wrong verb — the point sweeps across the frame and lands below the
/// horizon, where a thrust drives it down the view axis at whatever the
/// crosshair is on (operator, 2026-09-05: *"spear needs a thrust animation"*).
///
/// **The sim knows nothing of this and must not.** `melee::cast` resolves
/// every melee item as one ray along the look at the row's reach, so a chop
/// and a thrust are the same tick to the server; this only says where the
/// picture goes. What the picture owes the sim is the other half of
/// the same request — *"figure if everything lines up with where u aim"* — and
/// that is a gate rather than a field: `tests/viewmodel_arms.rs` holds a
/// thrust row's point on the view axis at the apex, at a depth inside the body
/// of a player standing at the row's content reach.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stroke {
    /// Wound up over the shoulder and brought down through the crosshair, the
    /// head landing just under it — a hatchet, a pickaxe.
    /// `render::viewmodel::swing_pose` for the arm, `chop_snap` for the wrist.
    Chop,
    /// The chop, short: a hammer's repair knock. `render::viewmodel::tap_pose`.
    Tap,
    /// The chop's strike with barely a wind-up — a torch, which is already
    /// carried up by the head and comes down across the crosshair from
    /// there, the reference's torch swing. The chop's draw over the shoulder
    /// took the whole torch off the top of the frame for a tenth of a second
    /// (operator, 2026-10-07: *"this can be swung like rust"*).
    /// `render::viewmodel::swipe_pose`, and the chop's wrist.
    Swipe,
    /// Drawn back and punched in toward the crosshair — a rock, an empty fist,
    /// anything small carried upright. `render::viewmodel::bash_pose`.
    Bash,
    /// Drawn back, then driven forward along the view axis with the point
    /// converging on the crosshair — a spear. `render::viewmodel::thrust_pose`
    /// for the arm and `thrust_snap` for the wrist.
    Thrust,
    /// Never swung: kicked back on each shot the sim fires — a crossbow, a
    /// revolver. The sim never swings these (`ranged::draw` takes the arm),
    /// so a chop drawn for one is a blow that did not happen.
    Shot,
}

/// One held model: the item it answers to, its geometry source, and how the
/// hand carries it.
///
/// **The pose lives here rather than in `render` for this crate's standing
/// rule** — arithmetic in `crate::ui`, headless and gated; nodes and handles
/// in `render`. A grip offset is arithmetic in the sense that matters: it can
/// be silently wrong, and being wrong puts the butt of a spear through the
/// player's eye — or, as shipped for a while, hangs every tool `grip_m` BELOW
/// the fist, because the offset was applied on the parent's Y after the model
/// had been quarter-turned onto −Z. The offset is now a point (`grip_m` up
/// the model's own +Y) and `render::viewmodel::swap` rotates it with the
/// model, so the axis cannot be wrong twice.
pub struct HeldModelDef {
    /// The normalised display name this draws for.
    pub key: &'static str,
    /// Where the geometry comes from — a shipped `.glb` or a generated mesh.
    pub src: HeldSrc,
    /// The model's own **+Y extent** in metres — the size
    /// `ci/import_meshy.py` gave it (or `render::heldgen` builds), restated
    /// so the grip can be a fraction rather than hand-tuned offsets that
    /// drift when an asset is regenerated. `tests/held_assets.rs` holds both
    /// kinds to the file.
    ///
    /// ⚠ **The +Y extent and not the longest axis, and the difference was a
    /// shipped defect.** This said `length_m` and measured whichever axis was
    /// longest, while [`grip_frac`](Self::grip_frac) has always been applied
    /// up +Y. For a haft that is the same number — a spear is 1.8 m of Y and
    /// nothing else — so the two agreed on every row anyone was looking at.
    /// They do not agree on a model that is WIDER than it is tall: the rock is
    /// 0.200 across and 0.103 up, so "half its length" put the fist at 97% of
    /// its height, on the far face, and the whole stone hung between the hand
    /// and the eye with the hand hidden behind it (operator, 2026-08-26:
    /// *"can we make sure the rock is in the hand better somehow?"*). The
    /// building plan was worse and unreported: 0.150 up a model 0.069 tall,
    /// a grip point 8 cm off the object entirely. Declaring the axis the grip
    /// actually slides along is what makes a fraction mean one thing.
    pub height_m: f32,
    /// Where along the model's own +Y the hand sits, as a fraction of
    /// `height_m`: 0.0 is the foot, 1.0 the crown.
    pub grip_frac: f32,
    /// Uniform in-hand scale. 1.0 for the hafted tools, which are modelled at
    /// hand size; below 1.0 for the deployables, which are modelled at WORLD
    /// size and would fill the frame — the ordinary viewmodel scale cheat —
    /// and for the rock, which is not that case: it is a held prop simply
    /// authored wider than the hand can close on, and a thing bigger than the
    /// hand around it reads as floating however it is placed.
    pub scale: f32,
    /// How far the model is laid off its own +Y, radians, about the hold
    /// frame's X — 0 keeps it upright, `FRAC_PI_2` lays it flat forward
    /// (+Y → −Z, the quarter-turn a swung tool wants).
    ///
    /// ⚠ **This was a `bool` and the thing it controls is an ANGLE**, which
    /// cost the hatchet two passes. A rotation about the hold frame's X and
    /// `render::viewmodel::VIEWMODEL_TILT`'s pitch term are near-parallel —
    /// the item frame's own X sits 31° off the view's — so between them they
    /// decide how far off vertical a haft stands, and with one of the two
    /// pinned to 0 or 90° the row could ask for **19.5° or 69° and nothing
    /// in between**. Neither is what an axe wants. Now the row says the
    /// angle and `pose_yaw` says which way it leans, which together point
    /// the model's +Y anywhere on the sphere.
    pub lay: f32,
    /// Extra presentation yaw about the fist, radians, composed onto the
    /// pose. Zero for almost everything; the revolver turns so the frame
    /// shows its PROFILE — seen from dead behind, a gun is a stack of
    /// blocks, and the L-shape is the whole read.
    pub pose_yaw: f32,
    /// How this row is swung. See [`Stroke`].
    pub stroke: Stroke,
    /// What this item puts into the world when it is in the hand, or `None`
    /// for the twelve rows that put nothing. See [`HeldLight`].
    pub light: Option<HeldLight>,
    /// How the hand closes on this row, or `None` to leave the hold clip's
    /// hand as it is (the old wrist: the item hung where the camera put it).
    ///
    /// `Some(roll)` turns the hand so the model's +Y (its haft) runs along
    /// the hand's own grip line, `render::viewmodel::VIEWMODEL_SEAT_DIR`
    /// through `VIEWMODEL_SEAT`: across the palm, out past the thumb, with
    /// the curled fingers round it. `roll` is the turn about the haft,
    /// radians, from the smallest turn that gets the haft there; it picks
    /// which side of the fist faces the eye. The item itself does not move:
    /// the hand and arm do (`render::viewmodel::hand_fit`).
    pub grip_roll: Option<f32>,
    /// The first-person arm turns WITH the hand to close on this row
    /// (`render::viewmodel::hand_set`), instead of the wrist and forearm
    /// taking the whole turn. A row whose carry shows the back or thumb side
    /// of the fist needs it: the hold clip's arm presents the palm, and
    /// turning the hand off it at the wrist alone is a broken wrist.
    pub arm_turn: bool,
}

/// How far a garment carried on the palm is turned about the fist, radians:
/// the hold's own yaw (`render::viewmodel::VIEWMODEL_TILT`) undone, so the
/// front of a shirt faces the eye instead of its side.
pub const GARMENT_YAW: f32 = 0.5;

/// The hand's roll about a haft carried upright — the torch, the bow, the
/// small things palmed. Turns the back of the fist toward the eye so the
/// fingers read wrapped round what they hold. It was the hatchet's too,
/// chosen so the thumb ran up the haft (operator, 2026-09-01: *"in line
/// with the thumb"*), until the fingers had bones: see [`GRIP_ROLL_HAFTED`].
pub const GRIP_ROLL_CARRIED: f32 = -0.52;
/// The hand's roll on the hafted tools — hatchets, pickaxes, the hammer.
///
/// **0, the hold clip's own hand, because anything else bends the wrist
/// back.** `GRIP_ROLL_CARRIED` put the thumb up the haft at the cost of a
/// wrist bent BACK 25.5° (35° in all), which is the bat's defect on the
/// hatchet (operator, 2026-10-07: *"fix the hatchet wrist too"*). At 0 the
/// same axe, at the same angles on screen — the roll turns the hand about
/// the haft and never the item — is held with the wrist 4° forward and 21°
/// toward the little finger, which is a hammer grip, and the forearm turned
/// 1°. The thumb no longer runs up the haft; since `render::fingers` it
/// wraps over the front of it, which is the grip the reference frame shows.
pub const GRIP_ROLL_HAFTED: f32 = 0.0;
/// The hand's roll for a row laid forward (the spear, the rolled plan): the
/// fingers come round the near side of the shaft, at a 19° wrist.
pub const GRIP_ROLL_LAID: f32 = 0.35;

/// A light a held item casts. One row carries one today — the torch.
///
/// **It is a table entry rather than a `match` in `render`** for the reason
/// the module header states about the grip: the pose lives with the item
/// because it can be silently wrong, and a light is the same shape of fact.
/// A `match arch` in the renderer is how `structures::burns` had to be
/// written — the deployables have no per-row table to hang it on — and this
/// one does.
///
/// **The colour is deliberately NOT here.** There is exactly one flame
/// colour in this client (`render::structures::FIRE_COLOR`) and a second
/// copy of it in a second module is the drift `CLAUDE.md` warns about on
/// every mirror: a torch and a campfire burn the same thing, so they read
/// the same constant. Lumens and metres are arithmetic and live here;
/// a `Color` is a render type and could not live here anyway.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct HeldLight {
    /// Luminous flux, lumens — the unit Bevy's `PointLight::intensity` is
    /// in. **(knob)**, registered in `DECISIONS.md` §open.
    pub lumens: f32,
    /// Where the light is cut off, metres. **(knob)** Past this the fragment
    /// is not touched at all; it is a budget, not a look, and it wants to be
    /// set where the contribution has already fallen to black.
    pub range_m: f32,
}

/// The torch's light. **(knob)** — `DECISIONS.md` §open, "torch light v0".
///
/// **Priced ordinally, which is what the emission rule in
/// `.claude/skills/threejs-procedural-vfx` actually asks for**: its numbers
/// "are evidence of relative hierarchy inside that scene, not universal
/// exposure-independent constants… preserve the relationship." So it is
/// **600 lm — deliberately under `structures::FIRE_LUMENS`**, because a hand
/// torch that out-lit a fire pit standing next to one is the inverted
/// hierarchy that rule exists to forbid. A large pitch torch is ~250 lm by
/// the candle chain (4π lm a candle, ~0.16 lm/W for a sooting flame).
///
/// **What it buys is set by the night eye, not by this number.** The
/// camera's exposure is daylight's and fixed, so 600 lm alone drew the
/// ground under a lit torch at 1/255; `render::rig::flame_gain` opens every
/// flame by up to 1000× in the dark, the way an eye adapts, which puts the
/// ground at the player's feet about a twentieth of the way to white and
/// leaves it black by 8 m (`tests/hand_light.rs` holds both).
///
/// Range matches the campfire's 6 m: past there even the opened flame is a
/// rounding error on black, and all a longer reach buys is fragments
/// touched.
pub const TORCH_LIGHT: HeldLight = HeldLight {
    lumens: 600.0,
    range_m: 6.0,
};

impl HeldModelDef {
    /// A swung tool: full scale, laid forward.
    const fn tool(key: &'static str, path: &'static str, height_m: f32, grip_frac: f32) -> Self {
        Self {
            key,
            src: HeldSrc::Glb(path),
            height_m,
            grip_frac,
            scale: 1.0,
            lay: core::f32::consts::FRAC_PI_2,
            pose_yaw: 0.0,
            stroke: Stroke::Chop,
            light: None,
            grip_roll: Some(GRIP_ROLL_LAID),
            arm_turn: false,
        }
    }

    /// A thrusting weapon: carried exactly as a [`tool`](Self::tool) — full
    /// scale, laid forward, point away from the eye — and swung as a
    /// [`Stroke::Thrust`]. The carry is the same because the stroke is not
    /// what a resting spear looks like; it is what a swung one does.
    const fn thrust(key: &'static str, path: &'static str, height_m: f32, grip_frac: f32) -> Self {
        Self {
            key,
            src: HeldSrc::Glb(path),
            height_m,
            grip_frac,
            scale: 1.0,
            lay: core::f32::consts::FRAC_PI_2,
            pose_yaw: 0.0,
            stroke: Stroke::Thrust,
            light: None,
            grip_roll: Some(GRIP_ROLL_LAID),
            arm_turn: false,
        }
    }

    /// A head-heavy hafted tool, carried head-up and turned so the head faces
    /// the swing: the axe's pose, shared.
    ///
    /// **The angles are one number each because the three tools are one
    /// problem.** They are the hatchet's, solved on the pixel-space
    /// butt-to-head measure (`ci/posesheet.py`'s `clock()`) against a reference
    /// frame the operator supplied, and they reproduce on any model whose long
    /// axis is its own +Y — which `tests/held_assets.rs` is what checks. A tool
    /// that is NOT that shape does not belong here: the building plan's long
    /// axis is its X, so `lay` would roll it rather than stand it up, and the
    /// spear is 1.8 m, which stood upright is 151% of the frame's height.
    const fn hafted(
        key: &'static str,
        path: &'static str,
        height_m: f32,
        grip_frac: f32,
        scale: f32,
    ) -> Self {
        Self {
            key,
            src: HeldSrc::Glb(path),
            height_m,
            grip_frac,
            scale,
            lay: HAFTED_LAY,
            pose_yaw: HAFTED_YAW,
            stroke: Stroke::Chop,
            light: None,
            grip_roll: Some(GRIP_ROLL_HAFTED),
            arm_turn: false,
        }
    }

    /// A carried object: stays upright, drawn at `scale`, and bashed with.
    const fn upright(
        key: &'static str,
        path: &'static str,
        height_m: f32,
        grip_frac: f32,
        scale: f32,
    ) -> Self {
        Self {
            key,
            src: HeldSrc::Glb(path),
            height_m,
            grip_frac,
            scale,
            lay: 0.0,
            pose_yaw: 0.0,
            stroke: Stroke::Bash,
            light: None,
            grip_roll: Some(GRIP_ROLL_CARRIED),
            arm_turn: false,
        }
    }

    /// The same row, swung as `stroke`.
    /// A gun: laid forward on the shared quarter-turn, turned `pose_yaw`
    /// about the fist, and fired rather than swung ([`Stroke::Shot`]: the
    /// sights, the kick, no chop). The hold clip's hand, as the revolver's.
    const fn gun(
        key: &'static str,
        path: &'static str,
        height_m: f32,
        grip_frac: f32,
        scale: f32,
        pose_yaw: f32,
    ) -> Self {
        Self {
            key,
            src: HeldSrc::Glb(path),
            height_m,
            grip_frac,
            scale,
            lay: core::f32::consts::FRAC_PI_2,
            pose_yaw,
            stroke: Stroke::Shot,
            light: None,
            grip_roll: None,
            arm_turn: false,
        }
    }

    /// A long gun's row: [`HeldModelDef::gun`] carried at the hip with its
    /// barrel on the crosshair ([`LONG_GUN_LAY`], [`LONG_GUN_YAW`]).
    const fn shouldered(
        key: &'static str,
        path: &'static str,
        height_m: f32,
        grip_frac: f32,
        scale: f32,
    ) -> Self {
        let mut row = Self::gun(key, path, height_m, grip_frac, scale, LONG_GUN_YAW);
        row.lay = LONG_GUN_LAY;
        row
    }

    /// A long gun — fired, and half a metre or more of it: shouldered in two
    /// hands by a remote body (`render::anim::RIFLE_HOLD_CLIP`), where a
    /// pistol is held out in one.
    pub fn long_gun(&self) -> bool {
        self.stroke == Stroke::Shot && self.height_m >= 0.5
    }

    const fn stroked(mut self, stroke: Stroke) -> Self {
        self.stroke = stroke;
        self
    }

    /// Built at startup (`render::heldkit`) rather than loaded.
    const fn built(mut self) -> Self {
        self.src = HeldSrc::Gen(self.key);
        self
    }

    /// A deployable, shown as a token of the world model. Not closed on:
    /// first person holds these as a blueprint (`render::sheet`), and a
    /// remote's box hangs where it always has.
    const fn deploy(
        key: &'static str,
        path: &'static str,
        height_m: f32,
        grip_frac: f32,
        scale: f32,
    ) -> Self {
        let mut d = Self::upright(key, path, height_m, grip_frac, scale);
        d.grip_roll = None;
        d
    }

    /// A kit prop too big or too loose to close a fist on — an armful of
    /// logs, a handful of ore, folded cloth, a garment — borne on the open
    /// hand: the palm under its foot, the clip's hand left as it is. Hung
    /// from the hand by its top instead (the deployables' carry), a can or a
    /// coat dropped out of the bottom of the frame (`iconbake --hand`).
    const fn kit_borne(key: &'static str, height_m: f32, grip_frac: f32, scale: f32) -> Self {
        let mut d = Self::borne(key, "", height_m, grip_frac, scale);
        d.src = HeldSrc::Gen(key);
        d
    }

    /// [`kit_borne`](Self::kit_borne)'s carry for a model with a file of its
    /// own: the deployables' row under the name of what it does here.
    const fn borne(
        key: &'static str,
        path: &'static str,
        height_m: f32,
        grip_frac: f32,
        scale: f32,
    ) -> Self {
        Self::deploy(key, path, height_m, grip_frac, scale)
    }

    /// The same row turned `yaw` about the fist, so a flat thing faces the eye.
    const fn yawed(mut self, yaw: f32) -> Self {
        self.pose_yaw = yaw;
        self
    }

    /// A deployable from the kit: the [`deploy`](Self::deploy) row's carry.
    const fn kit_deploy(key: &'static str, height_m: f32, grip_frac: f32, scale: f32) -> Self {
        Self::kit_borne(key, height_m, grip_frac, scale)
    }

    /// A blade: stood near upright, the thumb side of the
    /// fist toward the eye and the forearm coming up from below
    /// ([`BLADE_LAY`]), chopped down through the crosshair.
    const fn blade(
        key: &'static str,
        path: &'static str,
        height_m: f32,
        grip_frac: f32,
        scale: f32,
    ) -> Self {
        Self {
            key,
            src: HeldSrc::Glb(path),
            height_m,
            grip_frac,
            scale,
            lay: BLADE_LAY,
            pose_yaw: BLADE_YAW,
            stroke: Stroke::Chop,
            light: None,
            grip_roll: Some(BLADE_ROLL),
            arm_turn: true,
        }
    }

    /// A kit arrow, carried laid forward like the spear and the rolled plan,
    /// point away from the eye. It is never swung at anything; a punch with
    /// one in the fist is a bash.
    const fn arrow(key: &'static str, path: &'static str, height_m: f32) -> Self {
        Self::tool(key, path, height_m, 0.40).stroked(Stroke::Bash)
    }

    /// How far up the model's own +Y the grip point sits once scaled, metres.
    /// `swap` rotates this with the model's pose and slides the model so the
    /// point lands in the fist — the one place the item is attached to.
    ///
    /// A fraction of [`height_m`](Self::height_m), which is the +Y extent,
    /// because +Y is the axis this offset is spent on. That reads as a
    /// tautology and it is the whole bug fix — see the field.
    pub fn grip_m(&self) -> f32 {
        self.height_m * self.scale * self.grip_frac
    }

    /// How much of the model lies BEYOND the fist along its own +Y, metres —
    /// the crown side, which for a laid-forward row is the end pointing away
    /// from the eye. A spear's point is this far past the hand, and it is the
    /// length `render::viewmodel::thrust_snap` has to land on the view axis;
    /// `grip_m` and this sum to the model's whole drawn height.
    pub fn ahead_m(&self) -> f32 {
        self.height_m * self.scale - self.grip_m()
    }

    /// How far above the fist this row's light sits, metres — the crown of
    /// the model plus [`FLAME_LIFT_M`].
    ///
    /// **Derived from the mesh rather than typed**, for the reason
    /// [`grip_m`](Self::grip_m) is: a hand-tuned offset drifts the moment
    /// the geometry is regenerated, and a light that has drifted INSIDE the
    /// head lights nothing at all while looking like a dead constant. The
    /// crown is `height_m · scale` up the model's own +Y and the fist is
    /// `grip_m` up the same axis, so the flame is the difference.
    ///
    /// Only meaningful for an upright row, and every row that declares a
    /// light is one — `tests/hand_light.rs` refuses a lit row with
    /// a non-zero `lay`, because a laid-forward model's +Y is the view's −Z
    /// and this offset would push the flame out of the frame instead of up.
    pub fn flame_m(&self) -> f32 {
        self.height_m * self.scale - self.grip_m() + FLAME_LIFT_M
    }
}

/// How far the flame's light sits above the model's crown, metres — in the
/// body of the flame, which climbs about twice this off the head.
/// **(knob)**
///
/// Not zero, and the reason is the one thing a point light cannot do: it
/// does not light the surface it is standing on. At the crown exactly, the
/// torch's own wrapped head is at the light's origin and stays black while
/// everything around it brightens — a lamp with a dark bulb. Up in the
/// flame the head is lit from above like anything else the torch lights.
pub const FLAME_LIFT_M: f32 = 0.06;

/// Which [`HELD_MODELS`] row an item draws, or `None` for an empty hand and
/// for everything we have no model for.
///
/// `None` is not a failure and must not draw a fallback tool: an empty hand
/// is the commonest state in the game, and a stone standing in for a
/// revolver is worse than an empty hand, because it tells the player
/// something false about what they are carrying.
pub fn held_model(catalog: &ItemCatalog, stack: ItemStack) -> Option<usize> {
    if stack.count == 0 {
        return None;
    }
    let (look, plain) = crate::ui::icons::looks(catalog, stack)?;
    HELD_MODELS
        .iter()
        .position(|m| m.key == look)
        .or_else(|| HELD_MODELS.iter().position(|m| m.key == plain))
}

/// The draw of the stack in hand — `(draw_ticks, nock_ticks)` off the
/// catalog (wire v82) — or `None` for anything that fires from the hip or
/// does not fire. Clamped for [`held_in_hand`]'s reason.
pub fn draw_in_hand(catalog: &ItemCatalog, inv: &[ItemStack], sel: u8) -> Option<(u8, u8)> {
    if inv.is_empty() {
        return None;
    }
    let s = inv[(sel as usize).min(inv.len() - 1)];
    let row = catalog.row(s.item as usize);
    (s.count > 0 && row.draws()).then_some((row.draw_ticks, row.nock_ticks))
}

/// Is the stack in hand a melee weapon the right mouse winds up to throw (the
/// spear, `ItemRow::hurl_ticks`)? Held, the sim takes no swing and a click
/// throws it (`ranged::hurl`).
pub fn hurl_in_hand(catalog: &ItemCatalog, inv: &[ItemStack], sel: u8) -> bool {
    thrown_in_hand(catalog, inv, sel).is_some_and(|lob| !lob)
}

/// Is the stack in hand a grenade (`ItemRow::lob`)? The left button held
/// winds it up and throws it (`ranged::lob`); it is never swung.
pub fn lob_in_hand(catalog: &ItemCatalog, inv: &[ItemStack], sel: u8) -> bool {
    thrown_in_hand(catalog, inv, sel).is_some_and(|lob| lob)
}

/// `Some` if the stack in hand is thrown, and whether it is a grenade.
fn thrown_in_hand(catalog: &ItemCatalog, inv: &[ItemStack], sel: u8) -> Option<bool> {
    let s = inv.get((sel as usize).min(inv.len().max(1) - 1))?;
    let row = catalog.row(s.item as usize);
    (s.count > 0 && row.hurls()).then_some(row.lob)
}

/// Is the stack in hand a gun aimed down its sights — fired from the hip
/// ([`Stroke::Shot`]) and not drawn? The revolver and the crossbow. The right
/// mouse raises them (`render::input`, `BTN_AIM`): the view narrows, and the
/// body walks as a drawn bow does.
pub fn sights_in_hand(catalog: &ItemCatalog, inv: &[ItemStack], sel: u8) -> bool {
    held_model_in_hand(catalog, inv, sel).is_some_and(|i| HELD_MODELS[i].stroke == Stroke::Shot)
        && draw_in_hand(catalog, inv, sel).is_none()
}

/// Does the pack hold any arrows? Asked before the viewmodel draws a loose
/// the sim would refuse for an empty quiver.
pub fn carries_arrows(catalog: &ItemCatalog, inv: &[ItemStack]) -> bool {
    inv.iter().any(|s| s.count > 0 && is_arrow(catalog, s.item))
}

/// Whether an item is an arrow. A loose one is drawn standing in the ground
/// where it fell (`render::structures`), not as the generic pouch.
pub fn is_arrow(catalog: &ItemCatalog, item: u16) -> bool {
    core::str::from_utf8(catalog.name(item as usize)).is_ok_and(|n| stem(n).ends_with("arrow"))
}

/// Whether an item is a crossbow: a shot it looses is heard as a crossbow,
/// not a bow (`render/audio.rs::shots`).
pub fn is_crossbow(catalog: &ItemCatalog, item: u16) -> bool {
    core::str::from_utf8(catalog.name(item as usize)).is_ok_and(|n| stem(n) == "crossbow")
}

/// [`held_model`] on the selected hotbar slot. Clamped for [`held_in_hand`]'s
/// reason: `sel` is a keypress, not a checked index.
pub fn held_model_in_hand(catalog: &ItemCatalog, inv: &[ItemStack], sel: u8) -> Option<usize> {
    if inv.is_empty() {
        return None;
    }
    held_model(catalog, inv[(sel as usize).min(inv.len() - 1)])
}

/// The model files of what is on the belt, painted copies included: what the
/// browser fetches ahead of every other tool (`render::asset_fetch::want`).
pub fn belt_models<'a>(
    catalog: &'a ItemCatalog,
    inv: &'a [ItemStack],
) -> impl Iterator<Item = &'static str> + 'a {
    let belt = inv.iter().take(sim_core::limits::HOTBAR_SLOTS);
    belt.filter_map(|s| Some((held_model(catalog, *s)?, s.skin)))
        .flat_map(|(row, skin)| {
            let own = match HELD_MODELS[row].src {
                HeldSrc::Glb(path) => Some(path),
                HeldSrc::Gen(_) => None,
            };
            let painted = skin_model(row, skin).map(|i| SKIN_MODELS[i].path);
            [own, painted].into_iter().flatten()
        })
}

/// **The client's copy of `sim_core::light::is_lit`**, returning the
/// [`HELD_MODELS`] row that is actually alight (torch fuel v0).
///
/// The same three facts the sim reads, in the same order, from data both
/// ends already hold — which is the whole reason a flame is derived on
/// both sides instead of stored on one and shipped to the other:
///
/// 1. `latch` — the player's own `BTN_LIGHT`, `render::Net::light`, which
///    is what crosses to the sim;
/// 2. the row declaring a [`HeldLight`] at all, this side's spelling of
///    the content row's `light_burn`;
/// 3. `cond > 0` — the fuel, mirrored here by `SUB_INV`, which is how a
///    torch that burned out goes dark on this side without a message
///    existing to say "your torch went out".
///
/// It lags the sim by exactly one round trip on the third fact and by
/// nothing on the other two, and lagging is the correct failure: the
/// flame dies a few frames late, never lights something that is not
/// burning.
///
/// **`cond` is only asked of a row that declares a light.** A zero
/// condition means *never wears* for everything else in the game
/// (`GatherContent::cond_max`), and asking it of a hatchet would put out
/// a light no hatchet has. Content rule V8 is what makes the question
/// safe here — a light always has a ceiling to spend.
pub fn lit_model_in_hand(
    catalog: &ItemCatalog,
    inv: &[ItemStack],
    sel: u8,
    latch: bool,
) -> Option<usize> {
    if !latch || inv.is_empty() {
        return None;
    }
    let stack = inv[(sel as usize).min(inv.len() - 1)];
    let row = held_model(catalog, stack)?;
    if HELD_MODELS[row].light.is_none() || stack.cond == 0 {
        return None;
    }
    Some(row)
}

/// The [`HELD_MODELS`] row **another player's** hand draws, from the item
/// id wire v56 puts on their entity record.
///
/// The remote twin of [`held_model_in_hand`], and the asymmetry between
/// them is the point: your own hand is an index into an inventory this
/// client mirrors, and theirs is a single id, because their inventory is
/// not yours to see. One id is also all a remote hand can honestly show —
/// `count` is theirs, `cond` is theirs, and the wire deliberately carries
/// neither.
///
/// `None` covers an empty hand and an item with no model, exactly as
/// [`held_model`] does and for the same reason: a stand-in tool on someone
/// else's body is a *worse* lie than an empty one, because it is the fact
/// a fight opens by reading.
pub fn held_model_of(catalog: &ItemCatalog, held: Option<u16>) -> Option<usize> {
    // `count: 1` because the wire already answered the question `count`
    // exists to answer here — the server sends `None` for an empty slot
    // (`server/core.rs` `held_of`), so a stack that reaches this call is
    // one somebody is holding. `cond` is unread by `held_model`.
    held_model(
        catalog,
        ItemStack {
            item: held?,
            count: 1,
            cond: 1,
            skin: 0,
            ..ItemStack::EMPTY
        },
    )
}

/// The row **another player's** hand is burning, or `None`.
///
/// The remote twin of [`lit_model_in_hand`], and it reads ONE fact where
/// that one reads three: the latch and the fuel are the holder's own, so
/// the server resolved all three once (`sim-core/light.rs` `is_lit`) and
/// sent the answer. This side only re-asks the question that is about
/// *drawing* — does this row declare a light at all — which is why a
/// content row with `light_burn` and no [`HeldLight`] shows a lit item
/// and no glow rather than a glow from nowhere.
///
/// **Not derived from `held` alone, and that is the disclosure.** A torch
/// with no fuel left is still a torch in the hand; if this returned a
/// light for every torch, `ALPHA.md` §1's *light = visibility = target*
/// would run backwards — the one thing another player must not be able
/// to fake is being dark.
pub fn lit_model_of(catalog: &ItemCatalog, held: Option<u16>, lit: bool) -> Option<usize> {
    if !lit {
        return None;
    }
    let row = held_model_of(catalog, held)?;
    HELD_MODELS[row].light.is_some().then_some(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog_with(names: &[&str]) -> ItemCatalog {
        let mut c = ItemCatalog::EMPTY;
        for (i, n) in names.iter().enumerate() {
            c.set(i, n.as_bytes(), protocol::ItemRow::EMPTY)
                .expect("a short name fits");
        }
        c.count = names.len() as u16;
        c
    }

    /// The client's half of the derived flame, one fact at a time.
    ///
    /// This is the mirror of `sim_core::light::tests::
    /// a_flame_needs_the_latch_the_row_and_the_fuel`, deliberately shaped
    /// the same way, because the two are one predicate computed twice —
    /// the quantize-both-sides law applied to a flag. A drift between them
    /// is a torch that glows on one screen and burns on the other, and
    /// neither side's own suite can see it alone.
    #[test]
    fn a_drawn_flame_needs_the_latch_the_row_and_the_fuel() {
        let c = catalog_with(&["Torch", "Bat"]);
        let full = ItemStack {
            item: 0,
            count: 1,
            cond: 5_000,
            skin: 0,
            ..ItemStack::EMPTY
        };
        let inv = |s: ItemStack| [s, ItemStack::default()];

        assert_eq!(
            lit_model_in_hand(&c, &inv(full), 0, true),
            Some(torch_row()),
            "latch, row and fuel all hold"
        );
        assert_eq!(
            lit_model_in_hand(&c, &inv(full), 0, false),
            None,
            "the latch is off — a torch in the hand is not a lit torch"
        );
        assert_eq!(
            lit_model_in_hand(&c, &inv(ItemStack { cond: 0, ..full }), 0, true),
            None,
            "spent: `SUB_INV` is how this side hears the flame died"
        );
        let rock = ItemStack {
            item: 1,
            count: 1,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        assert_eq!(
            lit_model_in_hand(&c, &inv(rock), 0, true),
            None,
            "a bat declares no light, and its zero `cond` means *never \
             wears* rather than *spent* — the row is what refuses it"
        );
        assert_eq!(
            lit_model_in_hand(&c, &inv(ItemStack::default()), 0, true),
            None,
            "an empty hand"
        );
        assert_eq!(
            lit_model_in_hand(&c, &[], 0, true),
            None,
            "and an inventory that has not arrived yet"
        );
    }

    /// The row index the assertions above want, found by the same lookup
    /// the client uses rather than typed — `HELD_MODELS` is reordered by
    /// anyone adding a model.
    fn torch_row() -> usize {
        HELD_MODELS
            .iter()
            .position(|m| m.light.is_some())
            .expect("exactly one row declares a light")
    }

    /// **The seam this design creates, gated at the seam.**
    ///
    /// A flame is derived on both sides, and the two sides spell "this is
    /// a light" differently: over here it is a `HELD_MODELS` row with a
    /// [`HeldLight`], over there it is a `light_burn` in `content/
    /// items.toml`. Nothing links them — the client links no content
    /// crate (`PROTO_VER`'s own note on why the catalog drips) — so the
    /// two lists can drift apart in either direction and every other gate
    /// in both crates stays green: a content row losing `light_burn`
    /// leaves a torch that glows and never burns, and a `HELD_MODELS` row
    /// losing its `light` leaves one that burns and never glows.
    ///
    /// So this reads the TOML as text, which is the only thing this crate
    /// can do and is the right shape anyway (`CLAUDE.md`: read the
    /// surface, do not keep a mirror of it). Both directions, by name.
    #[test]
    fn the_lit_rows_and_the_burning_content_rows_are_the_same_set() {
        let toml = include_str!("../../../../content/items.toml");
        // `[[item]]` blocks, each reduced to (stem of `name`, has a
        // `light_burn` line). A whole TOML parser is not owed here: the
        // file is generated by nobody and read by `crates/content` for
        // real, so what this needs is the two fields, spelled the way the
        // file spells them.
        let mut burning: Vec<String> = Vec::new();
        for block in toml.split("[[item]]").skip(1) {
            let body = block.split("[[").next().unwrap_or(block);
            let name = body.lines().find_map(|l| {
                let l = l.trim();
                let rest = l.strip_prefix("name")?.trim_start().strip_prefix('=')?;
                Some(rest.trim().trim_matches('"').to_string())
            });
            let burns = body.lines().any(|l| {
                let l = l.trim();
                l.starts_with("light_burn") && !l.starts_with('#')
            });
            if burns {
                burning.push(stem(&name.expect("every item row has a name")).to_string());
            }
        }
        assert!(
            !burning.is_empty(),
            "no `[[item]]` row in content/items.toml declares `light_burn` — \
             either the scrape stopped matching the file or every light in \
             the game became free"
        );
        let mut drawn: Vec<String> = HELD_MODELS
            .iter()
            .filter(|m| m.light.is_some())
            .map(|m| m.key.to_string())
            .collect();
        burning.sort();
        drawn.sort();
        assert_eq!(
            drawn, burning,
            "the set of held models that DRAW a light and the set of item \
             rows that BURN for one have drifted apart. A row on the left \
             only glows for free; a row on the right only burns in the dark."
        );
    }

    /// A belt of one of each: the item index is the slot.
    struct Belt {
        catalog: ItemCatalog,
        research: sim_core::research::ResearchContent,
        deploys: sim_core::deploy::DeployContent,
    }

    const WOOD: u16 = 0;
    const PLAN: u16 = 1;
    const HAMMER: u16 = 2;
    const MUSHROOMS: u16 = 3;
    const BANDAGE: u16 = 4;
    const TORCH: u16 = 5;
    const PAPER: u16 = 6;
    const BOX: u16 = 7;

    fn belt() -> Belt {
        let mut catalog = catalog_with(&[
            "Wood",
            "Building Plan",
            "Hammer",
            "Mushrooms",
            "Bandage",
            "Torch",
            "Blueprint",
            "Small Box",
        ]);
        catalog.rows[MUSHROOMS as usize] = protocol::ItemRow {
            food: 15,
            water: 5,
            health: 3,
            ..protocol::ItemRow::EMPTY
        };
        catalog.rows[BANDAGE as usize] = protocol::ItemRow {
            health: 20,
            ..protocol::ItemRow::EMPTY
        };
        catalog.rows[TORCH as usize] = protocol::ItemRow {
            cond_max: 5_000,
            stack_max: 1,
            ..protocol::ItemRow::EMPTY
        };
        let mut research = sim_core::research::ResearchContent::EMPTY;
        research.blueprint = PAPER;
        let mut deploys = sim_core::deploy::DeployContent::EMPTY;
        deploys.defs[0].item = BOX;
        deploys.def_count = 1;
        Belt {
            catalog,
            research,
            deploys,
        }
    }

    fn one(item: u16) -> ItemStack {
        ItemStack {
            item,
            count: 1,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        }
    }

    /// **What the operator could not do** (2026-09-28: *"i still cant eat
    /// mushrooms from the hotbar"*): a left click with food in hand swung it.
    /// Every item class on the belt, one click meaning each.
    #[test]
    fn a_left_click_uses_what_is_in_the_hand() {
        let b = belt();
        let click = |s: ItemStack| click_of(&b.catalog, &b.research, &b.deploys, 1, s);
        assert_eq!(click(one(MUSHROOMS)), Click::Eat, "food is eaten");
        assert_eq!(click(one(BANDAGE)), Click::Eat, "a heal is eaten too");
        assert_eq!(click(one(PAPER)), Click::Read, "a blueprint is read");
        assert_eq!(click(one(BOX)), Click::Deploy, "a box is put down");
        assert_eq!(click(one(PLAN)), Click::Build);
        assert_eq!(click(one(HAMMER)), Click::Repair);
        assert_eq!(click(one(WOOD)), Click::Swing, "a resource swings");
        assert_eq!(
            click(one(TORCH)),
            Click::Swing,
            "a torch swings; right click lights it"
        );
        assert_eq!(click(ItemStack::default()), Click::Swing, "a fist");
        // Rust's belt: a food slot's KEY eats; nothing else does.
        assert!(eats_on_key(&b.catalog, one(MUSHROOMS)));
        assert!(eats_on_key(&b.catalog, one(BANDAGE)));
        for s in [one(WOOD), one(TORCH), one(PAPER), one(BOX), one(PLAN)] {
            assert!(!eats_on_key(&b.catalog, s), "{s:?} is selected, not eaten");
        }
        let none_left = ItemStack {
            count: 0,
            ..one(MUSHROOMS)
        };
        assert!(!eats_on_key(&b.catalog, none_left), "an empty slot selects");
        // Only the swing sends `BTN_PRIMARY`.
        for s in [one(MUSHROOMS), one(PAPER), one(BOX), one(PLAN), one(HAMMER)] {
            assert!(!click(s).swings(), "{s:?} must not also swing");
        }
        // A deployable the defs have not dripped yet is not placeable, so
        // it swings rather than sending a placement for a row nobody knows.
        assert_eq!(
            click_of(&b.catalog, &b.research, &b.deploys, 0, one(BOX)),
            Click::Swing
        );
    }

    /// A left click plants a charge and the line under it says so; the
    /// grenades and the ammunition beside them on the belt are not one.
    #[test]
    fn a_charge_in_hand_is_planted() {
        let c = catalog_with(&[
            "Satchel Charge",
            "Timed Explosive Charge",
            "Rocket",
            "Beancan Grenade",
            "F1 Grenade",
        ]);
        let r = sim_core::research::ResearchContent::EMPTY;
        let d = sim_core::deploy::DeployContent::EMPTY;
        for i in 0..2 {
            assert_eq!(click_of(&c, &r, &d, 0, one(i)), Click::Charge, "{i}");
        }
        assert!(!Click::Charge.swings());
        for i in 2..5 {
            assert_eq!(click_of(&c, &r, &d, 0, one(i)), Click::Swing, "{i}");
        }
        assert_eq!(
            hand_hint(&c, &r, Click::Charge, one(0), false),
            "SATCHEL CHARGE   (left click: plant it on the wall or door you are looking at)"
        );
        // The ones this file knows by the names shipped content gives them.
        let items = include_str!("../../../../content/items.toml");
        for name in ["Satchel Charge", "Timed Explosive Charge", "F1 Grenade"] {
            assert!(items.contains(&format!("name = \"{name}\"")), "{name}");
        }
    }

    /// The left button is a grenade's throw, not a swing or a plant, the
    /// right does nothing with one, and the line says which can be planted.
    #[test]
    fn a_grenade_in_hand_is_thrown() {
        let mut c = catalog_with(&["Beancan Grenade", "F1 Grenade", "Wooden Spear"]);
        for (i, lob) in [(0, true), (1, true), (2, false)] {
            c.rows[i] = protocol::ItemRow {
                hurl_ticks: 12,
                lob,
                ..c.rows[i]
            };
        }
        let r = sim_core::research::ResearchContent::EMPTY;
        let hint = |i| hand_hint(&c, &r, Click::Swing, one(i), false);
        assert_eq!(
            hint(0),
            "BEANCAN GRENADE   (hold left click to throw · [X] plant it)"
        );
        assert_eq!(hint(1), "F1 GRENADE   (hold left click to throw)");
        for i in 0..3u16 {
            let inv = [one(i)];
            assert_eq!(lob_in_hand(&c, &inv, 0), i < 2, "{i}");
            assert_eq!(hurl_in_hand(&c, &inv, 0), i == 2, "{i}");
        }
        assert!(!lob_in_hand(&c, &[ItemStack::default()], 0));
        assert!(!lob_in_hand(&c, &[], 0));
    }

    /// A seed in hand plants (farming v2): the planter's catalog roles call
    /// it an input, and the hint names the click.
    #[test]
    fn a_seed_in_hand_plants() {
        let mut c = catalog_with(&["Wood", "Corn Seed"]);
        let k = sim_core::oven::ROLE_ARCHES
            .iter()
            .position(|&a| a == sim_core::deploy::ARCH_PLANTER)
            .unwrap();
        c.rows[1].oven = (sim_core::oven::ROLE_INPUT as u16) << (3 * k);
        let r = sim_core::research::ResearchContent::EMPTY;
        let d = sim_core::deploy::DeployContent::EMPTY;
        let seed = one(1);
        assert_eq!(click_of(&c, &r, &d, 0, seed), Click::Plant);
        assert!(!Click::Plant.swings(), "a seed is not swung at a tree");
        assert_eq!(click_of(&c, &r, &d, 0, one(0)), Click::Swing);
        assert_eq!(
            hand_hint(&c, &r, Click::Plant, seed, false),
            "[LMB] PLANT CORN SEED"
        );
        // A clone is the seed carrying genes + 1 in `cond`: it plants the
        // same, and says what it will grow.
        let genes = 2 + 2 * 5 + 3 * 25 + 4 * 125 + 625; // GGYHWX
        let clone = ItemStack {
            cond: genes + 1,
            ..seed
        };
        assert_eq!(click_of(&c, &r, &d, 0, clone), Click::Plant);
        assert_eq!(
            hand_hint(&c, &r, Click::Plant, clone, false),
            "[LMB] PLANT CORN CLONE · GGYHWX"
        );
        // Over open ground the line says whether it is soft, and why not.
        use crate::ui::farm::PlantAim;
        assert_eq!(
            plant_hint(&c, &r, seed, PlantAim::Ground),
            "[LMB] PLANT CORN SEED IN SOFT GROUND"
        );
        assert_eq!(
            plant_hint(&c, &r, seed, PlantAim::No("ON THE ROAD")),
            "PLANT CORN SEED  — ON THE ROAD"
        );
        assert_eq!(
            plant_hint(&c, &r, seed, PlantAim::Bed),
            hand_hint(&c, &r, Click::Plant, seed, false)
        );
        assert_eq!(
            crate::ui::research::stack_label(&c, &r, clone),
            "Corn Clone · GGYHWX"
        );
        // Past the genome count it is no clone (the wall refuses it), and
        // a non-seed with a `cond` is never one.
        let wild = ItemStack {
            cond: sim_core::farm::GENOME_VALUES as u16 + 1,
            ..seed
        };
        assert_eq!(crate::ui::research::stack_label(&c, &r, wild), "Corn Seed");
        let wood = ItemStack { cond: 5, ..one(0) };
        assert_eq!(crate::ui::research::clone_genes(&c, wood), None);
    }

    /// The bottom-left line says what the click will do, with the numbers,
    /// and how to light a torch — the question the operator asked next.
    #[test]
    fn the_hint_names_the_click_and_the_torch() {
        let b = belt();
        let hint = |s: ItemStack, latch: bool| {
            let click = click_of(&b.catalog, &b.research, &b.deploys, 1, s);
            hand_hint(&b.catalog, &b.research, click, s, latch)
        };
        assert_eq!(
            hint(one(MUSHROOMS), false),
            "EAT  MUSHROOMS  +15 food · +5 water · +3 hp   (left click)"
        );
        assert_eq!(
            hint(one(BANDAGE), false),
            "USE  BANDAGE  +20 hp   (left click)"
        );
        let torch = |cond| ItemStack { cond, ..one(TORCH) };
        assert_eq!(hint(torch(5_000), false), "TORCH  100%   ([F] light)");
        assert_eq!(hint(torch(2_000), true), "TORCH  LIT  40%   ([F] put out)");
        assert_eq!(hint(torch(0), true), "TORCH  BURNT OUT");
        assert_eq!(hint(one(WOOD), false), "", "a resource says nothing");
        assert_eq!(hint(ItemStack::default(), false), "", "nor a fist");
    }

    #[test]
    fn the_two_building_items_are_recognised_by_their_display_name() {
        let c = catalog_with(&["Wood", "Building Plan", "Hammer"]);
        assert_eq!(
            held(
                &c,
                ItemStack {
                    item: 1,
                    count: 1,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                }
            ),
            Held::Plan
        );
        assert_eq!(
            held(
                &c,
                ItemStack {
                    item: 2,
                    count: 1,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                }
            ),
            Held::Hammer
        );
        assert_eq!(
            held(
                &c,
                ItemStack {
                    item: 0,
                    count: 5,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                }
            ),
            Held::Other
        );
    }

    #[test]
    fn an_empty_hand_is_not_a_building_item() {
        let c = catalog_with(&["Wood", "Building Plan"]);
        // Count zero is an empty slot whatever the item word says — the
        // inventory leaves the id behind when a stack drains.
        assert_eq!(
            held(
                &c,
                ItemStack {
                    item: 1,
                    count: 0,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                }
            ),
            Held::Other
        );
    }

    #[test]
    fn an_unnamed_item_is_other_rather_than_a_panic() {
        // A catalog row the server has not sent yet reads empty. Deciding
        // "not a building item" is the safe answer: the mouse keeps its
        // ordinary meaning until the content arrives.
        let c = catalog_with(&["Building Plan"]);
        assert_eq!(
            held(
                &c,
                ItemStack {
                    item: 40,
                    count: 1,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                }
            ),
            Held::Other
        );
    }

    #[test]
    fn the_selection_is_clamped_to_the_inventory() {
        let c = catalog_with(&["Wood", "Hammer"]);
        let inv = [
            ItemStack {
                item: 1,
                count: 1,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            },
            ItemStack {
                item: 0,
                count: 9,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            },
        ];
        assert_eq!(held_in_hand(&c, &inv, 0), Held::Hammer);
        // Past the end clamps to the last slot rather than indexing out.
        assert_eq!(held_in_hand(&c, &inv, 200), Held::Other);
        assert_eq!(held_in_hand(&c, &[], 0), Held::Other);
    }

    #[test]
    fn an_empty_hand_draws_no_model_at_all() {
        let c = catalog_with(&["Bat"]);
        // The commonest state in the game, and the one worth stating: a count
        // of zero is not "hold a rock", it is hold nothing. `viewmodel::swap`
        // hides the model on `None`, so a tool must never appear over an
        // empty cell.
        assert_eq!(
            held_model(
                &c,
                ItemStack {
                    item: 0,
                    count: 0,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                }
            ),
            None
        );
        assert_eq!(
            held_model(
                &c,
                ItemStack {
                    item: 0,
                    count: 1,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                }
            ),
            Some(0)
        );
    }

    #[test]
    fn an_item_with_no_model_is_none_and_not_a_default() {
        // The revolver, the metal hatchet and then the burlap hood were this
        // test's example until each grew a model, which is the point of the
        // table; since the prop kit every item in content has one. The
        // example now is a name this client has never heard of — an item a
        // newer shard added.
        let c = catalog_with(&["Pocket Sundial"]);
        // `None` here means an empty fist, never somebody else's model:
        // returning `Some(0)` would put a rock in the player's hand.
        assert_eq!(
            held_model(
                &c,
                ItemStack {
                    item: 0,
                    count: 1,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                }
            ),
            None
        );
        // An id past the catalog is the same answer, never a panic: `sel` and
        // the stack both arrive from outside this function.
        assert_eq!(
            held_model(
                &c,
                ItemStack {
                    item: 900,
                    count: 1,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                }
            ),
            None
        );
    }

    #[test]
    fn the_belt_names_its_models_and_their_paint() {
        let c = catalog_with(&["Stone Hatchet", "Wooden Spear"]);
        let of = |item, skin| ItemStack {
            item,
            count: 1,
            skin,
            ..ItemStack::EMPTY
        };
        let hatchet = SKIN_MODELS.iter().find(|s| s.key == "stone_hatchet");
        let skin = hatchet.expect("a painted stone hatchet");
        let mut inv = [ItemStack::EMPTY; sim_core::limits::INV_SLOTS];
        inv[1] = of(0, skin.catalog);
        inv[sim_core::limits::HOTBAR_SLOTS] = of(1, 0);
        let files: Vec<_> = belt_models(&c, &inv).collect();
        // The spear is in the pack, not on the belt.
        assert_eq!(files, ["models/held/stone_hatchet.glb", skin.path]);
    }

    #[test]
    fn the_model_lookup_keys_off_the_display_name() {
        // The whole point of `stem`: the catalog says "Stone Hatchet" and the
        // file is `stone_hatchet.glb`, with no id table between them.
        let c = catalog_with(&["Stone Hatchet", "Wooden Spear"]);
        assert_eq!(
            held_model(
                &c,
                ItemStack {
                    item: 0,
                    count: 1,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                }
            ),
            Some(
                HELD_MODELS
                    .iter()
                    .position(|m| m.key == "stone_hatchet")
                    .unwrap()
            )
        );
        assert_eq!(
            held_model_in_hand(
                &c,
                &[ItemStack {
                    item: 1,
                    count: 1,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                }],
                0
            ),
            Some(
                HELD_MODELS
                    .iter()
                    .position(|m| m.key == "wooden_spear")
                    .unwrap()
            )
        );
        assert_eq!(held_model_in_hand(&c, &[], 0), None);
    }

    #[test]
    fn the_verbs_each_item_owns() {
        assert!(Held::Plan.opens_a_wheel() && Held::Hammer.opens_a_wheel());
        assert!(!Held::Other.opens_a_wheel());
        // Place and repair are exclusive: one left button, one meaning.
        assert!(Held::Plan.places() && !Held::Plan.repairs());
        assert!(Held::Hammer.repairs() && !Held::Hammer.places());
        assert!(!Held::Other.places() && !Held::Other.repairs());
        // Only the plan previews, because only the plan places.
        assert!(Held::Plan.shows_ghost() && !Held::Hammer.shows_ghost());
    }

    /// A gun from the hip is aimed down its sights; a bow is drawn instead,
    /// and a hatchet has neither.
    #[test]
    fn a_gun_aims_down_its_sights_and_a_bow_draws() {
        let mut c = catalog_with(&["Revolver", "Crossbow", "Hunting Bow", "Stone Hatchet"]);
        c.rows[2] = protocol::ItemRow {
            draw_ticks: 30,
            ..protocol::ItemRow::EMPTY
        };
        let stack = |item| ItemStack {
            item,
            count: 1,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        let inv = [stack(0), stack(1), stack(2), stack(3)];
        assert!(sights_in_hand(&c, &inv, 0), "a revolver");
        assert!(sights_in_hand(&c, &inv, 1), "a crossbow fires from the hip");
        assert!(!sights_in_hand(&c, &inv, 2), "a bow draws instead");
        assert!(!sights_in_hand(&c, &inv, 3), "a hatchet is swung");
        assert!(!sights_in_hand(&c, &[], 0));
    }

    /// The draw rides the catalog (wire v82): a bow in hand draws, says how
    /// it is worked, and a hatchet does neither.
    #[test]
    fn a_bow_draws_and_says_so() {
        let mut c = catalog_with(&["Hunting Bow", "Stone Hatchet", "Wooden Arrow"]);
        c.rows[0] = protocol::ItemRow {
            stack_max: 1,
            draw_ticks: 30,
            nock_ticks: 60,
            ..protocol::ItemRow::EMPTY
        };
        let stack = |item| ItemStack {
            item,
            count: 1,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        let inv = [stack(0), stack(1)];
        assert_eq!(draw_in_hand(&c, &inv, 0), Some((30, 60)));
        assert_eq!(draw_in_hand(&c, &inv, 1), None);
        assert_eq!(draw_in_hand(&c, &[], 0), None);
        let research = sim_core::research::ResearchContent::EMPTY;
        let hint = hand_hint(&c, &research, Click::Swing, stack(0), false);
        assert!(
            hint.contains("right mouse") && hint.contains("HUNTING BOW"),
            "{hint}"
        );
        assert!(hand_hint(&c, &research, Click::Swing, stack(1), false).is_empty());
        assert!(!carries_arrows(&c, &inv));
        assert!(carries_arrows(&c, &[stack(1), stack(2)]));
    }
}
