//! Which picture belongs to which item — the pure half.
//!
//! Lives here rather than in `render::icons` for this crate's standing rule:
//! **everything with arithmetic in it is in `crate::ui`**, headless and gated
//! by `crates/client/tests/ui.rs`, and everything under `render` is nodes and
//! handles. The name→stem normalisation is arithmetic in the sense that
//! matters — it can be silently wrong, and being wrong draws an empty cell —
//! so it is testable without a window, and `tests/ui.rs` §G drives it against
//! `content/items.toml` and against what `assets/icons/` actually ships.

/// Normalise a display name to a file stem, the same rule the baker uses.
///
/// Lowercase, and every run of non-alphanumerics becomes one underscore.
/// `"Low Grade Fuel"` → `low_grade_fuel`, `"Metal Fragments"` →
/// `metal_fragments`.
pub fn stem(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut pending = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            if pending && !out.is_empty() {
                out.push('_');
            }
            pending = false;
            out.push(c.to_ascii_lowercase());
        } else {
            pending = true;
        }
    }
    out
}

/// The icon a stack draws in an inventory cell, or `None` for an empty slot
/// and for an item whose picture we do not ship.
///
/// **`None` for a missing icon is deliberate and is not a fallback.** A cell
/// showing the wrong picture is worse than a cell showing none: the count is
/// still drawn, so the player can see they are carrying *something*, and an
/// unfamiliar blank reads as "no art yet" where a wrong silhouette reads as
/// the wrong item. `tests/ui.rs` §G already fails if `STEMS` and the shipped
/// directory drift, so a `Some` here is a file that exists.
///
/// Keyed by normalised display name, the same rule [`stem`] states and the
/// same one `ui::hold` resolves models by — one rename, one breakage.
pub fn icon_stem(
    catalog: &protocol::ItemCatalog,
    stack: sim_core::gather::ItemStack,
) -> Option<&'static str> {
    if stack.count == 0 {
        return None;
    }
    let (look, plain) = looks(catalog, stack)?;
    STEMS
        .iter()
        .copied()
        .find(|k| *k == look)
        .or_else(|| STEMS.iter().copied().find(|k| *k == plain))
}

/// The stem a stack is drawn by, and its item's plain one: a vessel with
/// water in it (`sim_core::survival::Water`, its data) is drawn full —
/// `full_waterskin`, or `salt_waterskin` with the sea in it — where that
/// picture or model exists, else as itself. `None` for an empty slot.
pub fn looks(
    catalog: &protocol::ItemCatalog,
    stack: sim_core::gather::ItemStack,
) -> Option<(String, String)> {
    if stack.count == 0 {
        return None;
    }
    let name = core::str::from_utf8(catalog.name(stack.item as usize)).ok()?;
    let plain = stem(name);
    let w = sim_core::survival::Water::of(stack.data);
    let look = if catalog.row(stack.item as usize).pour && w.ml > 0 {
        format!("{}_{plain}", if w.salt { "salt" } else { "full" })
    } else {
        plain.clone()
    };
    Some((look, plain))
}

/// Every stem `assets/icons/` ships.
///
/// A const list rather than a directory walk, because the render path must
/// not do I/O to find out what it has — and because a gate can then compare
/// it against the directory and fail on either half drifting
/// (`tests/ui.rs` §G).
///
/// **Two kinds of file share this list.** The items are full-colour pictures
/// (`ci/finish_icons.py`: a render of the model, or the silhouette painted)
/// and draw untinted; everything else is a white glyph the draw tints —
/// see [`is_glyph`].
pub const STEMS: [&str; 239] = [
    // the shape wheel
    "metal_window_bars",
    "garage_door",
    "wooden_double_door",
    "sheet_metal_double_door",
    "wooden_ladder",
    "glass_window",
    "wood_shutters",
    "shape_foundation",
    "shape_tri_foundation",
    "shape_wall",
    "shape_doorway",
    "shape_window",
    "shape_wall_frame",
    "shape_floor",
    "shape_floor_frame",
    "shape_tri_floor",
    "shape_stairs",
    "shape_half_wall",
    "shape_low_wall",
    "shape_foundation_steps",
    "shape_ramp",
    "shape_stairs_l",
    "shape_stairs_u",
    "shape_stairs_spiral",
    "shape_stairs_tri_spiral",
    "shape_tri_floor_frame",
    "shape_roof",
    "shape_tri_roof",
    // the hammer wheel's verbs (`ui::hammer::verb_icon`), after the
    // builder's achievement (`server::achievements`)
    "verb_upgrade",
    "grade_wood",
    "grade_stone",
    "grade_metal",
    "verb_repair",
    "verb_demolish",
    "verb_pick_up",
    "verb_rotate",
    // items, by normalised display name
    "wood",
    "stone",
    "metal_ore",
    "sulfur_ore",
    "cloth",
    "animal_fat",
    "charcoal",
    "metal_fragments",
    "sulfur",
    "gunpowder",
    "low_grade_fuel",
    "gears",
    "rope",
    "tarp",
    "junk",
    // Rust's components (2026-10-13), recycled for junk.
    "metal_blade",
    "empty_propane_tank",
    "sewing_kit",
    "metal_spring",
    "sheet_metal",
    "metal_pipe",
    "road_signs",
    "semi_automatic_body",
    "smg_body",
    "rifle_body",
    "tech_trash",
    "electric_fuse",
    // Rust's tree items (2026-10-17).
    "salvaged_hammer",
    "salvaged_sword",
    "mace",
    "salvaged_cleaver",
    "longsword",
    "salvaged_axe",
    "salvaged_icepick",
    "coffee_can_helmet",
    // Strange gear (`ARC.md` act III): the vaults' own, recoloured from
    // the longsword, the coffee can and the tonic.
    "humming_blade",
    "still_helm",
    "bright_draught",
    // …and what it runs on, drawn by the same script.
    "warm_cell",
    "signal_can",
    "tank_top",
    "beancan_grenade",
    "f1_grenade",
    "barbed_wooden_barricade",
    "wooden_floor_spikes",
    "abyss_rug",
    "boots",
    "hazmat_suit",
    // Clothing v1: Rust's clothes for every slot, and their teas.
    "burlap_trousers",
    "burlap_shoes",
    "burlap_gloves",
    "hide_pants",
    "hide_boots",
    "hide_vest",
    "hide_hood",
    "leather_gloves",
    "hoodie",
    "pants",
    "jacket",
    "snow_jacket",
    "bandana",
    "improvised_balaclava",
    "beenie_hat",
    "warming_tea",
    "strong_warming_tea",
    "cooling_tea",
    "warding_tea",
    "healing_tea",
    "blueprint",
    "bat",
    "torch",
    "wooden_spear",
    "stone_spear",
    "stone_hatchet",
    "stone_pickaxe",
    "hunting_bow",
    "wooden_arrow",
    "bandage",
    "sleeping_bag",
    "small_box",
    "camp_fire",
    "workbench",
    "workbench_2",
    "workbench_3",
    "hearth",
    "metal_hatchet",
    "metal_pickaxe",
    "metal_spear",
    "furnace",
    "large_box",
    "code_lock",
    "waterskin",
    "full_waterskin",
    // The water pass's vessels, painted rather than baked from a model:
    // the full skin's own picture salted, and a clay jug, until the jug's
    // model ships.
    "salt_waterskin",
    "water_jug",
    "full_water_jug",
    "wooden_barricade",
    "leather",
    "hide_poncho",
    "bone_helmet",
    "ash_mask",
    "ash_suit",
    "key_lock",
    "recycler",
    "research_table",
    "wooden_door",
    "building_plan",
    "hammer",
    "burlap_hood",
    "burlap_tunic",
    "metal_arrow",
    "high_velocity_arrow",
    "bone_arrow",
    "fire_arrow",
    "bone_fragments",
    "crossbow",
    "revolver",
    "pistol_round",
    // Rust's guns (guns v1): their rounds, the rocket and the charge.
    "assault_rifle",
    "semi_automatic_rifle",
    "thompson",
    "custom_smg",
    "bolt_action_rifle",
    "pump_shotgun",
    "semi_automatic_pistol",
    "python_revolver",
    "rocket_launcher",
    "5_56_rifle_ammo",
    "hv_5_56_rifle_ammo",
    "incendiary_5_56_ammo",
    "explosive_5_56_ammo",
    "hv_pistol_round",
    "incendiary_pistol_round",
    "12_gauge_slug",
    "incendiary_shell",
    "handmade_shell",
    "holosight",
    "8x_zoom_scope",
    "silencer",
    "muzzle_brake",
    "muzzle_boost",
    "weapon_lasersight",
    "weapon_flashlight",
    "extended_magazine",
    "12_gauge_buckshot",
    "rocket",
    "timed_explosive_charge",
    "satchel_charge",
    "metal_door",
    "roadsign_vest",
    "medkit",
    "medical_syringe",
    "charcoal_tonic",
    "berries",
    "mushrooms",
    "cactus_flesh",
    "corn",
    // Crops v0: the seeds and the bed they grow in.
    "corn_seed",
    "hemp_seed",
    "planter_box",
    "auto_turret",
    // Electricity's core kit (`sim_core::power`).
    "wire_tool",
    "small_generator",
    "large_solar_panel",
    "small_battery",
    "large_battery",
    "switch",
    "splitter",
    "root_combiner",
    "ceiling_light",
    "vending_machine",
    // Farming v2's water catcher (`ci/icons/water_catcher.py`, ours).
    "water_catcher",
    // Farming v2's second wave (`ci/icons/crops.py`, ours).
    "potato",
    "potato_seed",
    "pumpkin",
    "pumpkin_seed",
    "berry_seed",
    // The food loop's states. `burnt_meat` is the one PNG in
    // `assets/icons/` that is not game-icons.net — the archive has none, so
    // it is ours. The other two were briefly ours as well and are archive
    // icons again; `CREDITS.md` draws the line, and this comment claimed all
    // three until 2026-08-09.
    "raw_meat",
    "cooked_meat",
    "burnt_meat",
    // The ziggurat's keycards (`ci/icons/keycards.py`, ours).
    "green_keycard",
    "blue_keycard",
    "red_keycard",
    // The map screen's markers (`ui::map::MarkKind::icon`). Not items, for
    // the same reason the vitals below are not: they name something on the
    // ISLAND — a site the worldgen placed, the player themselves — which the
    // content will never carry a row for.
    "map_site",
    "map_player",
    "map_shop",
    "backpack",
    // White versions of the bed and the hearth for the map, which tints its
    // markers. They were the item files until items became colour pictures
    // (`ci/finish_icons.py`); a picture multiplied by a badge colour is mud.
    "map_bed",
    "map_hearth",
    // Where you died, on the death screen's map (Rust's skull pin).
    "map_death",
    // The attack helicopter, while it is over the island.
    "map_heli",
    // A supply drop on the map and the compass, and the plane bringing it.
    "map_drop",
    // The ziggurat's coffer, while it counts and stands open.
    "map_coffer",
    // Where something fell, until it is emptied.
    "map_star",
    "map_plane",
    // The panels' own marks, drawn over or beside an item picture: the
    // padlock on a recipe or tech node not yet learned, the favourite star,
    // and the clock beside a craft time — Rust's three, in white for the
    // draw to tint. The typeface has no star or stopwatch to fall back on.
    "ui_lock",
    "ui_star",
    "ui_clock",
    // The death screen's bag pin and RANDOM RESPAWN's turn.
    "ui_pin",
    "ui_respawn",
    // The three vitals, bottom right. Not items — these are the only stems
    // that name a HUD readout rather than something a player can hold, and
    // they are here because `tests/ui.rs` §G holds this list equal to the
    // baked set and a picture with no stem would fail it either way.
    "vital_hp",
    "vital_water",
    "vital_food",
];

/// Whether a stem is a white glyph the draw tints, rather than an item's
/// full-colour picture. A glyph multiplied by a colour is that colour; a
/// picture multiplied by one is mud, so every call site that tints needs to
/// know which it holds.
pub fn is_glyph(stem: &str) -> bool {
    ["shape_", "verb_", "grade_", "vital_", "map_", "ui_"]
        .iter()
        .any(|p| stem.starts_with(p))
        || stem == "backpack"
}

#[cfg(test)]
mod tests {
    use super::{icon_stem, is_glyph, stem};

    #[test]
    fn items_are_pictures_and_the_rest_are_glyphs() {
        assert!(!is_glyph("wood"));
        assert!(!is_glyph("code_lock"));
        assert!(!is_glyph("sleeping_bag"));
        assert!(is_glyph("ui_lock"));
        assert!(is_glyph("map_bed"));
        assert!(is_glyph("shape_wall"));
        assert!(is_glyph("verb_upgrade"));
        assert!(is_glyph("grade_stone"));
        assert!(is_glyph("vital_hp"));
        assert!(is_glyph("backpack"));
    }

    #[test]
    fn the_stem_matches_the_bakers_rule() {
        assert_eq!(stem("Low Grade Fuel"), "low_grade_fuel");
        assert_eq!(stem("Metal Fragments"), "metal_fragments");
        assert_eq!(stem("Wood"), "wood");
        // Runs of punctuation collapse to one separator, and a leading or
        // trailing run produces none — the baker's `strip('_')`.
        assert_eq!(stem("  Animal   Fat  "), "animal_fat");
        assert_eq!(stem("Workbench-1"), "workbench_1");
    }

    fn catalog_with(names: &[&str]) -> protocol::ItemCatalog {
        let mut c = protocol::ItemCatalog::EMPTY;
        for (i, n) in names.iter().enumerate() {
            c.set(i, n.as_bytes(), protocol::ItemRow::EMPTY)
                .expect("a short name fits");
        }
        c.count = names.len() as u16;
        c
    }

    #[test]
    fn an_empty_slot_draws_no_icon() {
        let c = catalog_with(&["Wood"]);
        let s = |count| {
            icon_stem(
                &c,
                sim_core::gather::ItemStack {
                    item: 0,
                    count,
                    cond: 0,
                    skin: 0,
                    ..sim_core::gather::ItemStack::EMPTY
                },
            )
        };
        assert_eq!(s(0), None, "an empty slot must draw nothing at all");
        assert_eq!(s(1), Some("wood"));
    }

    #[test]
    fn an_item_we_ship_no_picture_for_is_none_and_never_a_stand_in() {
        // The cell then shows its COUNT over an empty square, which reads as
        // "no art yet". A fallback silhouette would read as the wrong item,
        // which is strictly worse than blank.
        let c = catalog_with(&["Nonexistent Widget"]);
        assert_eq!(
            icon_stem(
                &c,
                sim_core::gather::ItemStack {
                    item: 0,
                    count: 3,
                    cond: 0,
                    skin: 0,
                    ..sim_core::gather::ItemStack::EMPTY
                }
            ),
            None
        );
        // An id past the catalog is the same answer and not a panic: the id
        // arrives from the wire and the slot index from a keypress.
        assert_eq!(
            icon_stem(
                &c,
                sim_core::gather::ItemStack {
                    item: 999,
                    count: 1,
                    cond: 0,
                    skin: 0,
                    ..sim_core::gather::ItemStack::EMPTY
                }
            ),
            None
        );
    }

    #[test]
    fn the_icon_and_the_model_key_off_one_name() {
        // The property that makes a rename break in one place: both lookups
        // normalise the same string with the same function.
        let c = catalog_with(&["Stone Hatchet"]);
        let st = sim_core::gather::ItemStack {
            item: 0,
            count: 1,
            cond: 0,
            skin: 0,
            ..sim_core::gather::ItemStack::EMPTY
        };
        assert_eq!(icon_stem(&c, st), Some("stone_hatchet"));
        assert_eq!(
            crate::ui::hold::held_model(&c, st),
            Some(
                crate::ui::hold::HELD_MODELS
                    .iter()
                    .position(|m| m.key == "stone_hatchet")
                    .unwrap()
            )
        );
    }
}
