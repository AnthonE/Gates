//! The deep lab's seal (`lab::Seal`): a steel door only explosives open.
#![allow(
    clippy::disallowed_types,
    clippy::disallowed_macros,
    clippy::disallowed_methods
)]

use sim_core::combat::{CombatContent, ThrowDef};
use sim_core::gather::{GatherContent, ItemStack};
use sim_core::lab::{self, SealDef, DEEP_Y};
use sim_core::landmark::{self, Landmark};
use sim_core::limits::TICK_HZ;
use sim_core::mob::{self, MobContent};
use sim_core::movement::{quant_xz, quant_y, Body, POS_XZ_Q};
use sim_core::works::{WorksContent, WORK_LIT};
use sim_core::world::{Command, World};

const SHIPPED: u64 = 20_260_731;
/// The lab with the seal.
const K: usize = 2;
const SATCHEL: u16 = 9;
const FUSE: u16 = 30;
/// Local places: before the leaf in the hall, and past it.
const HALL: (f32, f32) = (1.5, -0.7);
const VAULT: (f32, f32) = (4.0, -5.0);

fn at(m: &Landmark, (lx, lz): (f32, f32)) -> Body {
    let (x, z) = landmark::to_world(m, lx, lz);
    Body {
        qx: quant_xz(x),
        qy: quant_y(m.y + DEEP_Y),
        qz: quant_xz(z),
        qvy: 0,
        grounded: true,
    }
}

fn local(m: &Landmark, b: &Body) -> (f32, f32) {
    landmark::to_local(m, b.qx as f32 * POS_XZ_Q, b.qz as f32 * POS_XZ_Q)
}

/// The shipped island with the Gate open, a raider with satchels in front of
/// the seal and a second body far off; nothing lives below.
fn raid() -> (Box<World>, Landmark) {
    let mut w = Box::new(World::new(SHIPPED));
    w.gather = GatherContent::probe_fixture();
    let mut cc = CombatContent::probe_fixture();
    cc.throw[SATCHEL as usize] = ThrowDef {
        damage: 475,
        structure: 125,
        fuse_ticks: FUSE,
        reach_cm: 200,
        blast_cm: 300,
        dud_pct: 0,
    };
    w.combat = cc;
    let mut wc = WorksContent::EMPTY;
    wc.count = 1;
    wc.defs[0].act = 3;
    wc.defs[0].floor = 1;
    wc.seal = SealDef {
        hp: 500,
        open_ticks: 20 * TICK_HZ,
        mend_ticks: 60 * TICK_HZ,
    };
    w.works_def = wc;
    w.works.w[0].state = WORK_LIT;
    w.works.refresh(&w.works_def);
    w.tick(&[Command::Join { id: 1 }, Command::Join { id: 2 }]);
    let m = *lab::host(&w.haven.marks, K).expect("the shipped island has the deep");
    w.players[0].inv[0] = ItemStack {
        item: SATCHEL,
        count: 20,
        ..ItemStack::EMPTY
    };
    (w, m)
}

/// One tick with each player held where it stands.
fn tick(w: &mut World, m: &Landmark, one: (f32, f32), two: (f32, f32), cmds: &[Command]) {
    w.players[0].body = at(m, one);
    w.players[1].body = at(m, two);
    w.tick(cmds);
}

const AWAY: (f32, f32) = (5.0, 5.0);
const FAR: (f32, f32) = (0.0, 90.0);

/// Plant one and stand off till it has blown.
fn blow(w: &mut World, m: &Landmark) {
    let (cx, cz, level, loc) = lab::seal_addr(K);
    let plant = Command::Throw {
        id: 1,
        deploy: true,
        cx,
        cz,
        level,
        loc,
    };
    let had = w.charges.len();
    tick(w, m, HALL, FAR, &[plant]);
    assert_eq!(w.charges.len(), had + 1, "it would not stick");
    for _ in 0..FUSE + 2 {
        tick(w, m, AWAY, FAR, &[]);
        w.players[0].hp = w.combat.player_hp;
    }
    assert_eq!(w.charges.len(), had, "it never blew");
}

fn open(w: &World) -> bool {
    w.card_door_bits & lab::seal_bit(K) != 0
}

/// **Three satchels leave it shut and the fourth opens it**, for as long as
/// it is told, and then it is whole again. Damage left alone is gone.
#[test]
fn four_satchels_open_the_seal_for_a_while() {
    let (mut w, m) = raid();
    for n in 0..3 {
        blow(&mut w, &m);
        assert!(!open(&w), "open after {}", n + 1);
    }
    assert_eq!(w.seals[K].dmg, 375);
    blow(&mut w, &m);
    assert!(open(&w), "four satchels did not open it");
    let until = w.seals[K].open_until;
    while open(&w) {
        assert!(w.tick <= until + 1, "it never shut");
        tick(&mut w, &m, AWAY, FAR, &[]);
    }
    assert!(w.tick >= until, "it shut early");
    assert_eq!(w.seals[K], lab::Seal::default());

    blow(&mut w, &m);
    assert_eq!(w.seals[K].dmg, 125);
    for _ in 0..61 * TICK_HZ {
        tick(&mut w, &m, AWAY, FAR, &[]);
    }
    assert_eq!(w.seals[K].dmg, 0, "a half breach was kept");
}

/// A satchel is refused from across the hall, through the wall beside the
/// doorway, and on an open seal: nothing leaves the pack.
#[test]
fn the_seal_takes_a_charge_only_from_in_front_of_it() {
    let (mut w, m) = raid();
    let (cx, cz, level, loc) = lab::seal_addr(K);
    let tried = |w: &mut World, from: (f32, f32)| {
        let plant = Command::Throw {
            id: 1,
            deploy: true,
            cx,
            cz,
            level,
            loc,
        };
        tick(w, &m, from, FAR, &[plant]);
        w.charges.len()
    };
    assert_eq!(tried(&mut w, (1.5, 3.0)), 0, "from across the hall");
    w.seals[K].open_until = w.tick + 1_000;
    assert_eq!(tried(&mut w, HALL), 0, "on an open seal");
    w.seals[K].open_until = 0;
    assert_eq!(tried(&mut w, HALL), 1);
}

/// A rocket's blast against the leaf owes it the whole number, as one on a
/// wall does; one that lands short owes what the distance leaves, and one on
/// the court far over it nothing.
#[test]
fn a_rocket_on_the_leaf_counts_in_full() {
    use sim_core::charge::{blast, Blast, BlastKills, BlastMobs};
    let (mut w, m) = raid();
    let s = lab::seal_at(&w.haven.marks, K).unwrap();
    let mut owed = |at: (f32, f32, f32)| {
        let b = Blast {
            at,
            cell: (0, 0),
            struck: None,
            structure: 125,
            damage: 0,
            blast_cm: 300,
            owner: 1,
            mark_lift: 0.0,
        };
        let w = &mut *w;
        let mut mobs = BlastMobs::new();
        blast(
            None,
            0,
            SHIPPED,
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
            &mut mobs,
            &mut w.events,
        );
        mobs.seals
    };
    assert_eq!(owed(s.off(0.2, 1.4)), [0, 0, 125]);
    let short = owed(s.off(1.65, 1.4))[K];
    assert!((50..75).contains(&short), "a metre and a half off: {short}");
    assert_eq!(owed((s.x, m.y + 0.2, s.z)), [0; 3]);
}

/// A blast on the hall's side hurts whoever is in the hall and nobody past
/// the door.
#[test]
fn a_satchel_on_the_seal_is_not_felt_behind_it() {
    let (mut w, m) = raid();
    let (cx, cz, level, loc) = lab::seal_addr(K);
    w.players[1].hp = w.combat.player_hp;
    let plant = Command::Throw {
        id: 1,
        deploy: true,
        cx,
        cz,
        level,
        loc,
    };
    // Asleep past the leaf, a metre and a half off it: awake it would be
    // put out in the hall.
    w.players[1].sleeping = true;
    tick(&mut w, &m, HALL, (1.5, -3.8), &[plant]);
    for _ in 0..FUSE + 2 {
        tick(&mut w, &m, HALL, (1.5, -3.8), &[]);
    }
    assert_eq!(w.charges.len(), 0);
    assert_eq!(w.players[0].hp, 0, "the planter stood on it unhurt");
    assert_eq!(w.players[1].hp, w.combat.player_hp, "hurt through the door");
}

/// **It never shuts on anybody awake**, in the room or in the doorway; a
/// sleeper does not hold it, and one left in the leaf is put out in the
/// hall. Whoever wakes past it is put out there too, and it stays shut, or
/// a night in there would be worth a breach: no fresh warden and no crates.
#[test]
fn the_seal_waits_for_the_awake_and_puts_out_who_wakes_inside() {
    let (mut w, m) = raid();
    w.mob = MobContent::probe_fixture();
    let warden = mob::LAB_SLOT0 + lab::keeper(K).unwrap();
    for (s, d) in w.mobs.m.iter_mut().enumerate() {
        d.homed = s == warden;
        d.alive = false;
    }
    for _ in 0..4 {
        blow(&mut w, &m);
    }
    assert!(open(&w));
    for _ in 0..40 * TICK_HZ {
        tick(&mut w, &m, AWAY, VAULT, &[]);
    }
    assert!(open(&w), "it shut on somebody awake in the room");
    w.players[1].sleeping = true;
    for _ in 0..2 * TICK_HZ {
        tick(&mut w, &m, AWAY, VAULT, &[]);
    }
    assert!(!open(&w), "a sleeper held it");

    // The warden dies; the sleeper comes back in, across the room and then
    // against the leaf.
    w.mobs.m[warden].alive = false;
    w.mobs.m[warden].respawn_at = u64::MAX;
    for at in [VAULT, (1.5, -2.7)] {
        w.players[1].sleeping = true;
        tick(&mut w, &m, AWAY, at, &[]);
        let (_, lz) = local(&m, &w.players[1].body);
        assert!(lz < -2.3, "a sleeper was put out");
        w.tick(&[Command::Wake { id: 2, sleeper: 2 }]);
        assert!(!w.players[1].sleeping);
        let (_, lz) = local(&m, &w.players[1].body);
        assert!(lz > -1.8, "awake past a shut seal at {lz:.2}");
        for _ in 0..12 * TICK_HZ {
            w.tick(&[]);
            assert!(!open(&w), "it opened to somebody inside");
        }
    }
    // However somebody awake gets in there (an admin's teleport), the same.
    w.players[1].body = at(&m, VAULT);
    w.tick(&[]);
    let (_, lz) = local(&m, &w.players[1].body);
    assert!(lz > -1.8 && !open(&w), "walled in at {lz:.2}");
    assert!(!w.mobs.m[warden].alive, "the warden came back unbreached");

    // Left asleep in the doorway as it shuts.
    for _ in 0..4 {
        blow(&mut w, &m);
    }
    assert!(open(&w));
    w.players[1].sleeping = true;
    let leaf = (1.5, -2.1);
    while open(&w) {
        tick(&mut w, &m, AWAY, leaf, &[]);
    }
    let (_, lz) = local(&m, &w.players[1].body);
    assert!(lz > -1.8, "left in the leaf at {lz:.2}");
}

/// Nor does somebody awake hold it for good, or one breach would pay for
/// every refill of the crates behind it: a minute, then out in the hall.
#[test]
fn nobody_keeps_the_seal_open_by_staying() {
    let (mut w, m) = raid();
    for _ in 0..4 {
        blow(&mut w, &m);
    }
    let last = w.seals[K].open_until + lab::SEAL_GRACE_TICKS;
    while w.tick < last {
        assert!(open(&w));
        tick(&mut w, &m, AWAY, VAULT, &[]);
    }
    tick(&mut w, &m, AWAY, VAULT, &[]);
    assert!(!open(&w), "it is still held");
    let (_, lz) = local(&m, &w.players[1].body);
    assert!(lz > -1.8, "walled in at {lz:.2}");
}

/// The warden is back at its post, whole, when the seal shuts, dead or not.
#[test]
fn the_warden_stands_behind_a_shut_seal() {
    let (mut w, m) = raid();
    w.mob = MobContent::probe_fixture();
    for _ in 0..4 {
        blow(&mut w, &m);
    }
    let slot = mob::LAB_SLOT0 + lab::keeper(K).unwrap();
    assert_eq!(w.mobs.m[slot].kind, mob::MOB_WARDEN);
    w.mobs.m[slot].alive = false;
    w.mobs.m[slot].respawn_at = u64::MAX;
    while open(&w) {
        tick(&mut w, &m, FAR, FAR, &[]);
    }
    let d = &w.mobs.m[slot];
    assert!(d.alive && d.hp == w.mob.def(mob::MOB_WARDEN).hp);
    let (lx, lz) = local(&m, &d.body);
    let home = lab::LABS[K].dwell[4];
    assert!((lx - home.0).abs() < 0.5 && (lz - home.2).abs() < 0.5);
}

/// A breach, and damage short of one, outlast a restart.
#[test]
fn a_save_keeps_the_seal() {
    use sim_core::worldsave;
    let (mut w, m) = raid();
    blow(&mut w, &m);
    let half = w.seals;
    let through = |w: &World| {
        let mut buf = vec![0u8; worldsave::WORLD_SAVE_MAX_BYTES];
        let n = worldsave::encode(w, &mut buf).expect("encodes");
        let mut back = Box::new(World::new(SHIPPED));
        back.works_def = w.works_def;
        back.gather = w.gather;
        back.combat = w.combat;
        worldsave::decode_into(&mut back, &buf[..n]).expect("decodes");
        back
    };
    assert_eq!(through(&w).seals, half);
    for _ in 0..3 {
        blow(&mut w, &m);
    }
    let mut back = through(&w);
    assert_eq!(back.seals, w.seals);
    back.tick(&[]);
    assert!(open(&back), "the breach shut over the restart");
    let mut fresh = Box::new(World::new(SHIPPED));
    let bare = fresh.state_hash();
    fresh.seals[K].dmg = 1;
    assert_ne!(fresh.state_hash(), bare, "a hurt seal is not in the hash");
}
