//! Boot-time preconditions on the seed a shard was told to run.
//!
//! Content validates at boot (CLAUDE.md wall 7) and so does the config. The
//! island did not. `terrain::haven(seed)` resolves the authored sites — the
//! haven pad plus `MINOR_SITES` lesser ones, across two tiers — and
//! `pick_minor` leaves a slot dead when no candidate its tier can reach
//! clears `WAYSTATION_MIN_SEP_M`. That is the right call, and `terrain.rs` says why:
//! a site placed too close to another is worse than a site missing. It is
//! also *silent*, and a shard boots whatever seed `shard.toml` names, so a
//! seed the ring cannot fill ships an island a third smaller with no counter,
//! event or log line (`pass-20260805-074623-02-judge.md` fix 1, inherited
//! twice).
//!
//! **Measured before this was written, and it changes what this file is.**
//! Seeds 0..20_000 scanned on 2026-08-05: `sites_live == 3` on every one of
//! them, `sites_complete` false on none. The eight seeds this repo actually
//! names — `shard.toml.example` and `shard-public.toml` both run 20260731,
//! plus the test seeds 0, 1, 42, 1024, 0xC0FFEE, 20260804, 0xDEADBEEF — are
//! all complete. So the refusal below is a **tripwire, not a live hole**: no
//! seed reachable today takes the short branch, and nothing here closes a gap
//! a player can currently fall into. It fires when a change to the ring
//! radii, the separation floor, or the candidate search makes a short tier
//! possible — which is exactly the moment nobody is looking at waystations.
//! The counter on the success path is the half with value today: NOW.md's
//! complaint was "no counter, event or log line", and two of those three were
//! missing even on a seed that fills.
//!
//! The second refusal is a live one: most seeds raise a mountain the wire's
//! height field cannot describe ([`check_island`]).
//!
//! Pure and socket-free on purpose. `spawn_shard` calls it before it loads an
//! identity or binds an endpoint, so an island refusal costs no port and no
//! certificate, and a test can reach it on a box without IPv6 — which this
//! one is (`CLAUDE.md`: `bot_smoke` is red here for that reason alone).

use sim_core::terrain::{
    self, Haven, SiteKind, INLAND_SITES, MINOR_SITES, WAYSTATIONS, WAYSTATION_MIN_SEP_M,
};

/// Every authored site an island is supposed to carry: the haven pad, which
/// `haven()` returns unconditionally, plus the lesser tier. This is the
/// number `sites_live` counts up to — it includes the pad, which is the
/// opposite convention from `tests/waystation.rs`, where `live` counts
/// waystations alone against `WAYSTATIONS`.
///
/// **Every lesser tier, not just the ring one.** It was `WAYSTATIONS + 1`
/// while the ring was the only lesser tier; `MINOR_SITES` is the length of
/// `Haven::minor`, which is the thing `sites_live` actually walks.
pub const AUTHORED_SITES: u32 = MINOR_SITES as u32 + 1;

/// How far over the highest ground a body can legally stand, metres: a base
/// built to the cap on the highest plate the slope rule allows, and the jump
/// off its roof.
const HEADROOM_M: f32 = (sim_core::limits::MAX_BUILD_LEVELS as f32) * sim_core::build::LEVEL_H_M
    + (sim_core::build::PLATE_RISE_MAX_BANDS as f32) * sim_core::build::BUILD_BASE_Q_M
    + 2.0;

/// The highest y a snapshot can carry, metres (`protocol::POS_Y_BITS`).
const WIRE_TOP_M: f32 =
    ((1 << protocol::POS_Y_BITS) - 1 - protocol::POS_Y_BIAS) as f32 * sim_core::movement::POS_Y_Q;

/// Refuse an island that is short of its authored sites ([`check_sites`]) or
/// too tall for the wire: a body past [`WIRE_TOP_M`] gets no snapshots at
/// all, so the game freezes for whoever climbs there. About two seeds in
/// three are, so an operator choosing one for a wipe meets this at boot and
/// not on the summit.
///
/// The shard binary asks it. A shard raised in process (`spawn_shard`, the
/// wire suites) checks the sites alone: nobody climbs those.
pub fn check_island(seed: u64, haven: &Haven) -> Result<u32, String> {
    let live = check_sites(seed, haven)?;
    let (y, x, z) = highest_ground(seed);
    if y + HEADROOM_M > WIRE_TOP_M {
        return Err(format!(
            "island refused: seed {seed} peaks at {y:.1} m, at ({x:.0}, {z:.0}). A base \
             built on it reaches {:.1} m, and the wire carries a player no higher than \
             {WIRE_TOP_M:.1} m: up there they would get no snapshots. Pick a seed whose \
             highest ground is under {:.1} m.",
            y + HEADROOM_M,
            WIRE_TOP_M - HEADROOM_M,
        ));
    }
    Ok(live)
}

/// The island's highest ground, `(y, x, z)` in metres: a 32 m grid, then a
/// climb from its best sixteen points. Against an 8 m grid over 48 seeds it
/// was never lower. 17,000 height samples: about 12 ms in a release build.
fn highest_ground(seed: u64) -> (f32, f32, f32) {
    const STEP_M: f32 = 32.0;
    let at = |x: f32, z: f32| (terrain::height(seed, x, z), x, z);
    let n = (terrain::ISLAND_SIZE / STEP_M) as i32;
    let mut top: Vec<_> = (0..=n)
        .flat_map(|i| (0..=n).map(move |j| (i as f32 * STEP_M, j as f32 * STEP_M)))
        .map(|(x, z)| at(x, z))
        .collect();
    top.sort_by(|a, b| b.0.total_cmp(&a.0));
    top.truncate(16);
    for p in &mut top {
        let mut step = STEP_M / 2.0;
        while step >= 1.0 {
            let (_, x, z) = *p;
            let best = (-1..=1)
                .flat_map(|i| (-1..=1).map(move |j| (i as f32, j as f32)))
                .map(|(i, j)| at(x + i * step, z + j * step))
                .max_by(|a, b| a.0.total_cmp(&b.0))
                .unwrap_or(*p);
            if best.0 > p.0 {
                *p = best;
            } else {
                step /= 2.0;
            }
        }
    }
    top.into_iter()
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap_or_default()
}

/// Refuse an island whose authored sites are short, and report how many are
/// live when they are not.
///
/// `seed` is carried only so the message can name it; the decision is a pure
/// function of `haven`. Split that way because the branch this guards cannot
/// be reached through `terrain::haven` on any seed measured (see the module
/// docs) — a test has to hand it a `Haven` with a dead `Waystation` to prove
/// the refusal says anything at all, and a gate that cannot exercise its own
/// failure path is decoration.
pub fn check_sites(seed: u64, haven: &Haven) -> Result<u32, String> {
    let live = terrain::sites_live(haven);
    if terrain::sites_complete(haven) {
        debug_assert_eq!(live, AUTHORED_SITES);
        return Ok(live);
    }
    // Counted per TIER, off the dead slot's own `kind` rather than off its
    // index — `terrain::empty_minor` is what makes that readable. The two
    // tiers fail for different reasons and an operator does different things
    // about them, so a message that said "waystations" for a short interior
    // would send them to look at the road ring.
    let dead_ring = dead_of(haven, SiteKind::Waystation);
    let dead_inland = dead_of(haven, SiteKind::Inland);
    Err(format!(
        "island refused: seed {seed} fills {live} of {AUTHORED_SITES} authored sites \
         — {dead_ring} of {WAYSTATIONS} waystations found no candidate on the road ring, \
         {dead_inland} of {INLAND_SITES} inland sites none in the interior, \
         clearing WAYSTATION_MIN_SEP_M = {WAYSTATION_MIN_SEP_M} m. A short tier is \
         a deliberate refusal to crowd two sites together, not a defect, but it \
         ships a smaller island in silence: pick another seed, or move the floor \
         and register the knob."
    ))
}

/// Dead slots of one tier. The dead slot carries its own `kind`
/// (`terrain::empty_minor`), so this is a filter and not an index range.
fn dead_of(haven: &Haven, kind: SiteKind) -> usize {
    haven
        .minor
        .iter()
        .filter(|w| !w.live && w.kind == kind)
        .count()
}

/// `check_island` against the island the seed actually generates. What the
/// shard binary calls at boot.
pub fn check_seed(seed: u64) -> Result<u32, String> {
    check_island(seed, &terrain::haven(seed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_core::terrain::Waystation;

    /// The seed both shipped configs name. If this ever goes red the public
    /// shard is the thing that changed, not the test.
    #[test]
    fn the_shipped_seed_fills_its_island() {
        assert_eq!(check_seed(20_260_731), Ok(AUTHORED_SITES));
    }

    /// Seed 3's summit is 173 m, past the window by itself; the refusal says
    /// where, and seed 1's 123 m is refused for the base that fits on it.
    #[test]
    fn an_island_too_tall_for_the_wire_is_refused_by_its_peak() {
        let err = check_seed(3).expect_err("a 173 m summit must refuse");
        assert!(err.contains("seed 3 peaks at 173."), "{err}");
        assert!(err.contains("at (13"), "message must say where: {err}");
        let (y, ..) = highest_ground(1);
        assert!(y < WIRE_TOP_M && y + HEADROOM_M > WIRE_TOP_M, "{y}");
        assert!(check_seed(1).is_err());
        assert_eq!(
            check_sites(3, &terrain::haven(3)),
            Ok(AUTHORED_SITES),
            "its sites were never the trouble"
        );
    }

    /// The branch no seed reaches. Built by hand for exactly that reason —
    /// see the module docs for the 20_000-seed scan that says so.
    #[test]
    fn a_short_tier_is_refused_and_the_message_counts() {
        let mut haven = terrain::haven(20_260_731);
        haven.minor[WAYSTATIONS - 1] = Waystation::NONE;
        let err = check_island(7, &haven).expect_err("a dead waystation must refuse");
        assert!(err.contains("seed 7"), "message must name the seed: {err}");
        assert!(
            err.contains(&format!("{} of {AUTHORED_SITES}", AUTHORED_SITES - 1)),
            "message must count live against the target: {err}"
        );
        assert!(
            err.contains("WAYSTATION_MIN_SEP_M"),
            "message must name the floor that refused, so the operator can \
             move it deliberately rather than guess: {err}"
        );
    }

    /// Every waystation dead, not just one — the count in the message has to
    /// track, or it reads as a fixed string.
    #[test]
    fn an_empty_tier_counts_the_pad_alone() {
        let mut haven = terrain::haven(20_260_731);
        haven.minor = terrain::empty_minor();
        assert_eq!(terrain::sites_live(&haven), 1, "the pad always survives");
        let err = check_island(9, &haven).expect_err("an empty tier must refuse");
        assert!(
            err.contains(&format!("1 of {AUTHORED_SITES}")),
            "an empty tier must report the pad alone: {err}"
        );
        assert!(
            err.contains(&format!("{WAYSTATIONS} of {WAYSTATIONS} waystations")),
            "an empty tier must say all of them are dead: {err}"
        );
        assert!(
            err.contains(&format!("{INLAND_SITES} of {INLAND_SITES} inland")),
            "an empty roster must count the interior tier separately, or the \
             operator is sent to look at the road ring: {err}"
        );
    }
}
