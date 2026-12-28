//! Whoever goes with THE BROKEN CROWN (`Player::taken`): from its hour until
//! the island is over nothing kills them, or the ride would end on a death
//! screen.

use sim_core::charge::{blast, Blast, BlastKills, BlastMobs};
use sim_core::combat::{self, CombatContent};
use sim_core::kit;
use sim_core::movement::{quant_y, Body, POS_XZ_Q, POS_Y_Q};
use sim_core::survival::{SurvivalContent, BLEED_MAX};
use sim_core::works::{WorkDef, WorksContent, ACT_FINALE, TAKEN_TICKS, WORK_LIT, WORK_OPEN};
use sim_core::world::{Command, World};

const HOUR: u64 = 50_000;

/// The crown gone at `HOUR`, one body on its pad and one at its foot, both
/// starving, bleeding and on their last points.
fn world(state: u8, ends: bool) -> World {
    let mut w = World::new(20_260_731);
    w.combat = CombatContent::probe_fixture();
    w.survival = SurvivalContent::probe_fixture();
    let mut wc = WorksContent::EMPTY;
    wc.count = 1;
    wc.defs[0] = WorkDef {
        act: ACT_FINALE,
        opens_at: HOUR - 10_000,
        fallback_at: HOUR,
        countdown: 10_000,
        ends,
        ..WorkDef::default()
    };
    w.works_def = wc;
    w.tick(&[Command::Join { id: 1 }, Command::Join { id: 2 }]);
    w.works.w[0].state = state;
    let zig = w.haven.ziggurat;
    assert!(zig.live, "this seed has the ziggurat");
    for (i, up) in [(0, true), (1, false)] {
        let (x, z) = kit::to_world(&zig.placed(), 2.0, if up { 2.0 } else { 60.0 });
        let mut body = Body::at(w.seed, &w.haven, x, z);
        if up {
            body.qy = quant_y(zig.floor_y + 25.0);
        }
        let p = &mut w.players[i];
        (p.body, p.hp, p.food, p.water, p.bleed) = (body, 3, 0, 0, BLEED_MAX);
    }
    w.tick = HOUR;
    w
}

#[test]
fn nobody_it_took_dies_before_the_island_does() {
    let mut w = world(WORK_LIT, true);
    w.tick(&[]);
    assert!(w.players[0].taken && !w.players[1].taken);
    assert!(combat::protected(&w.players[0]));
    // Nor does it make a safe gun platform of the pad.
    let (mut a, v) = (w.players[0], w.players[1]);
    assert!(combat::shielded(&mut a, &v));
    while w.tick < HOUR + TAKEN_TICKS {
        w.tick(&[]);
    }
    assert!(w.players[1].dead, "the foot of it is no refuge");
    assert_eq!((w.players[0].dead, w.players[0].hp), (false, 3));
    // It is plain by now that the island did not end.
    w.tick(&[]);
    assert!(!w.players[0].taken);
}

/// One that went dark, or that ends nothing, has nobody.
#[test]
fn a_crown_that_did_not_go_takes_nobody() {
    for (state, ends) in [(WORK_OPEN, true), (WORK_LIT, false)] {
        let mut w = world(state, ends);
        w.tick(&[]);
        assert!(!w.players[0].taken, "{state} {ends}");
    }
}

/// What one of them threw or planted before the hour goes off among the
/// others and hurts nobody.
#[test]
fn what_one_it_took_left_ticking_hurts_nobody() {
    let hurt = |state: u8| {
        let mut w = world(state, true);
        for p in &mut w.players[..2] {
            (p.hp, p.food, p.water, p.bleed) = (100, 100, 100, 0);
        }
        w.tick(&[]);
        let at = w.players[1].body;
        let b = Blast {
            at: (
                at.qx as f32 * POS_XZ_Q,
                at.qy as f32 * POS_Y_Q + 0.3,
                at.qz as f32 * POS_XZ_Q,
            ),
            cell: ((at.qx / 100) as u16, (at.qz / 100) as u16),
            struck: None,
            structure: 0,
            damage: 50,
            blast_cm: 300,
            owner: 1,
            mark_lift: 0.0,
        };
        let (had, w) = (w.players[1].hp, &mut w);
        blast(
            None,
            0,
            w.seed,
            &w.haven,
            &w.build,
            &w.deploy,
            &w.combat,
            &b,
            &mut w.pieces,
            &mut w.deploys,
            &mut w.players,
            &mut 8,
            &mut BlastKills::new(),
            &w.mobs,
            &mut BlastMobs::new(),
            &mut w.events,
        );
        had - w.players[1].hp
    };
    assert_eq!(hurt(WORK_LIT), 0);
    assert!(hurt(WORK_OPEN) > 0, "with nobody taken it is a blast");
}
