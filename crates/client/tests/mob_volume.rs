//! Gate: the animal the client DRAWS is the animal the sim lets you hit.
//!
//! Melee aim v1 (2026-09-05) made a swing a ray, so an animal needs a volume
//! — `MobDef::{body_r_cm, body_h_cm}`, off `content/mobs.toml`. That volume is
//! authored from what this client draws (`render::mobs`: a pig is 1.5 m long
//! and 0.78 m high), and the two live in different crates with a TOML file
//! between them, which is exactly the shape `CLAUDE.md` warns about twice: a
//! hand-kept mirror of another crate's surface goes stale. So read both and
//! compare, rather than trusting the comment in either.
//!
//! **What is pinned and what is not.** The HEIGHT is an equality: the sim's
//! cylinder must be the drawn animal's shoulder height, because that is the
//! number that decides whether a level swing from a 1.6 m eye passes over the
//! back of a pig, and a client that drew one height while the server hit
//! another would be a hunter aiming at a picture. The RADIUS is a band: a
//! cylinder is round and a body is long, so `body_r_cm` covers the drawn
//! width with room and stays inside the drawn length — a radius past the
//! nose is an animal you hit by aiming at the air beside it.
//!
//! Reads the shipped `content/` through the real loader and the real bake,
//! for `viewmodel_arms.rs`'s reason: a number typed into a gate is a second
//! copy of the thing under test.

use client::render::mobs::{PIG_H_M, PIG_LEN_M, STAG_H_M, STAG_LEN_M, WOLF_H_M, WOLF_LEN_M};
use client::render::dwellers::{LURCHER_SCALE, WARDEN_SCALE};
use client::render::stray::SCALE;
use sim_core::mob::{
    MOB_CARRIER, MOB_LURCHER, MOB_PIG, MOB_STAG, MOB_STRAY, MOB_WARDEN, MOB_WOLF,
};

/// The baked roster, off `content/`.
fn mobs() -> sim_core::mob::MobContent {
    let content = content::Content::load_dir(std::path::Path::new("../../content"))
        .unwrap_or_else(|e| panic!("content/ does not load: {e}"));
    content
        .bake_mobs()
        .unwrap_or_else(|e| panic!("bake_mobs: {e}"))
}

/// A drawn body's width — the massing is longer than it is wide, and the
/// client draws both off one pair of constants, so the width the cylinder
/// has to cover is the smaller dimension in plan. Kept here rather than
/// exported from `render::mobs` because it is this gate's reading of the
/// massing, not a number the renderer uses.
const PLAN_ASPECT: f32 = 0.45;

#[test]
fn the_hit_cylinder_is_the_animal_the_client_draws() {
    let mc = mobs();
    for (kind, name, h_m, len_m) in [
        (MOB_PIG, "pig", PIG_H_M, PIG_LEN_M),
        (MOB_WOLF, "wolf", WOLF_H_M, WOLF_LEN_M),
        (MOB_STAG, "stag", STAG_H_M, STAG_LEN_M),
        // Drawn with the wolf's model, stretched.
        (MOB_STRAY, "stray", WOLF_H_M * SCALE.y, WOLF_LEN_M * SCALE.z),
        // Drawn with the stag's.
        (MOB_CARRIER, "carrier", STAG_H_M, STAG_LEN_M),
        // The labs' two: the wolf's, low and long, and the pig's, big.
        (
            MOB_LURCHER,
            "lurcher",
            WOLF_H_M * LURCHER_SCALE.y,
            WOLF_LEN_M * LURCHER_SCALE.z,
        ),
        (
            MOB_WARDEN,
            "warden",
            PIG_H_M * WARDEN_SCALE,
            PIG_LEN_M * WARDEN_SCALE,
        ),
    ] {
        let def = mc.def(kind);
        let h = f32::from(def.body_h_cm) * 0.01;
        let r = f32::from(def.body_r_cm) * 0.01;
        // Height: an equality, at the centimetre the content file can say.
        assert!(
            (h - h_m).abs() < 0.005,
            "{name}: content stands it {h:.2} m tall and the client draws it \
             {h_m:.2} m — a level swing decides on this number, so they cannot \
             differ (content/mobs.toml `body_h_cm`, render/mobs.rs)"
        );
        // The box along its heading (`melee::animal_entry`): nearly the drawn
        // length and never past it, and the drawn width give or take 15%.
        let len = r * sim_core::melee::ANIMAL_LEN_PER_R;
        let wide = len * sim_core::melee::ANIMAL_WIDTH_PER_LEN;
        let width = len_m * PLAN_ASPECT;
        assert!(
            len <= len_m && len >= len_m * 0.85,
            "{name}: a {len:.2} m hit box on a {len_m:.2} m body — past it, a \
             swing at the air ahead lands; well short, one at the snout misses"
        );
        assert!(
            (wide - width).abs() <= width * 0.15,
            "{name}: a {wide:.2} m wide hit box on a {width:.2} m wide body"
        );
        println!("{name}: drawn {len_m:.2} x {width:.2} x {h_m:.2} m, hit box {len:.2} x {wide:.2} x {h:.2}");
    }
}

/// **Both species are hittable at all**, which is the failure a zeroed row
/// would make invisible: `MobDef::EMPTY` carries zeros, and a bake that
/// dropped the two columns would leave every animal a ghost the ray passes
/// straight through with every other gate green.
#[test]
fn no_shipped_species_is_a_ghost() {
    let mc = mobs();
    for (kind, name) in [
        (MOB_PIG, "pig"),
        (MOB_WOLF, "wolf"),
        (MOB_STAG, "stag"),
        (MOB_STRAY, "stray"),
        (MOB_CARRIER, "carrier"),
        (MOB_LURCHER, "lurcher"),
        (MOB_WARDEN, "warden"),
    ] {
        let def = mc.def(kind);
        assert!(
            def.body_r_cm > 0 && def.body_h_cm > 0,
            "{name} has no hit volume ({} x {} cm) — nothing can be swung at it",
            def.body_r_cm,
            def.body_h_cm
        );
    }
}

/// `NOW.md` §0pr item 4: a wolf you can hear growl has already seen you.
///
/// The growl's radius is also the howl→growl switch (`sound::voice::switch_m`),
/// and it was set inside the wolf's smallest notice radius by hand. The two
/// numbers live in different crates with `content/mobs.toml` between them, so
/// read both: a `spook_m`/`night_spook_m` edit below the growl now reddens here.
#[test]
fn a_growl_is_never_heard_before_the_wolf_notices() {
    let def = mobs().def(MOB_WOLF);
    let narrowest_m = def.spook_cm.min(def.night_spook_cm) as f32 * 0.01;
    let growl_m = sound::voice::switch_m();
    assert!(
        growl_m < narrowest_m,
        "the wolf growls out to {growl_m} m but notices only inside {narrowest_m} m \
         (content/mobs.toml `spook_m`/`night_spook_m`, sound CUES' growl row) — \
         a player would hear a threat from an animal that has not seen them"
    );
}
