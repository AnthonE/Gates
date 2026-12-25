//! The crown's hour as every client shows it (`ui::crown`), by the clock
//! alone.

use client::ui::arc::Finale;
use client::ui::crown::{show, Show, RINGS, RING_HIGH_M, RING_REST_M, STRIPS};
use client_core::arc::ArcView;
use sim_core::limits::TICK_HZ;
use sim_core::works::{WorkInput, WORK_COUNTDOWN, WORK_LIT, WORK_OPEN, WORK_SEALED};

const HOUR: u64 = 500_000;

/// The crown's row with `got` of 100 in, in `state`.
fn arc(state: u8, got: u32) -> ArcView {
    let mut a = ArcView {
        count: 1,
        ..ArcView::default()
    };
    let w = &mut a.works[0];
    w.known = true;
    w.synced = true;
    w.state = state;
    w.got[0] = got;
    w.def.act = sim_core::works::ACT_FINALE;
    w.def.n_inputs = 1;
    w.def.inputs[0] = WorkInput { item: 1, need: 100 };
    w.def.opens_at = 100_000;
    w.def.fallback_at = HOUR;
    w.def.countdown = HOUR - 100_000;
    w.def.ends = true;
    w.lights_at = HOUR as u32;
    a
}

/// The show `t` seconds after the hour.
fn at(a: &ArcView, t: f64) -> Show {
    show(a, HOUR as f64 + t * TICK_HZ as f64)
        .expect("a finale")
        .1
}

/// What was drawn before the server's word for it came is what is drawn
/// after: a client that joined counting down and one that joined late agree.
#[test]
fn a_late_joiner_sees_the_same_moment() {
    let (counting, lit) = (arc(WORK_COUNTDOWN, 100), arc(WORK_LIT, 100));
    for t in [0.0, 1.0, 5.0, 40.0, 74.0] {
        assert_eq!(at(&counting, t), at(&lit, t), "{t} s after it went");
        assert_eq!(at(&lit, t).phase, Finale::Went);
        assert!((at(&lit, t).t as f64 - t).abs() < 0.05);
    }
    let (open, dark) = (arc(WORK_OPEN, 40), arc(WORK_SEALED, 40));
    for t in [0.0, 5.0, 74.0] {
        assert_eq!(at(&open, t), at(&dark, t), "{t} s after it did not");
        assert_eq!(at(&dark, t).phase, Finale::Failed);
    }
    // A row whose state is still on its way is not a crown nobody fed.
    let mut a = arc(WORK_SEALED, 0);
    a.works[0].synced = false;
    assert!(show(&a, HOUR as f64 + 5.0).is_none());
    // Lit for an hour that has since been moved: it does not go twice.
    let old = at(&lit, -3600.0);
    assert_eq!(old.flash(false), 0.0);
    assert!(old.ring(0).is_none() && old.shaft().is_none() && !old.holds());
    // A clock a moment behind the server's is at the hour, not before it.
    assert_eq!(at(&lit, -0.5).t, 0.0);
}

/// The quota is read off the terraces, a quarter each, from the bottom.
#[test]
fn the_strips_fill_a_terrace_a_quarter() {
    let lit = |got| {
        let s = at(&arc(WORK_OPEN, got), -900.0);
        core::array::from_fn::<f32, STRIPS, _>(|k| s.strip(k).0)
    };
    assert_eq!(lit(0), [0.0; STRIPS]);
    assert_eq!(lit(25), [1.0, 0.0, 0.0, 0.0]);
    let part = lit(60);
    assert_eq!(part[..2], [1.0, 1.0]);
    assert!((part[2] - 0.4).abs() < 1e-3 && part[3] == 0.0, "{part:?}");
    assert_eq!(lit(100), [1.0; STRIPS]);
    // And off the rings and the shaft, which start on the pad.
    let s = |got| at(&arc(WORK_OPEN, got), -900.0);
    assert_eq!(
        s(0).ring(0).map(|r| (r.y, r.open)),
        Some((RING_REST_M, 0.0))
    );
    assert!(s(50).ring(0).unwrap().y > 2.0);
    assert!(s(0).shaft().unwrap().k < s(80).shaft().unwrap().k);
    // Nobody on the pad stands in it, at any quota.
    for got in 0..=100 {
        assert!(s(got).shaft().unwrap().foot > 3.0);
    }
    // Asleep it shows nothing but its rings lying there.
    let asleep = at(&arc(WORK_SEALED, 0), -20_000.0);
    assert_eq!(asleep.phase, Finale::Waiting);
    assert!(asleep.shaft().is_none() && asleep.pad() == 0.0);
    assert_eq!((asleep.strip(0).0, asleep.seams()), (0.0, 1.0));
}

/// One flash and one white, each up once and down once, over inside four
/// seconds, and neither for a viewer who asked for calm. Nothing else blinks.
#[test]
fn it_flashes_once_and_never_strobes() {
    let a = arc(WORK_LIT, 100);
    let turns = |f: &dyn Fn(f64) -> f32, from: f64, to: f64| {
        let (mut n, mut was, mut up) = (0, f(from), true);
        let mut t = from;
        while t < to {
            t += 1.0 / 60.0;
            let v = f(t);
            if (v - was).abs() > 1e-4 {
                if (v > was) != up {
                    n += 1;
                    up = v > was;
                }
                was = v;
            }
        }
        n
    };
    let flash = |t| at(&a, t).flash(false);
    let white = |t| at(&a, t).white(false);
    for f in [&flash as &dyn Fn(f64) -> f32, &white] {
        assert_eq!(turns(f, 0.0, 75.0), 1, "up and down, once");
        assert!((0..60).any(|i| f(i as f64 / 60.0) > 0.95));
        assert_eq!(f(4.0), 0.0);
    }
    for i in 0..300 {
        let s = at(&a, i as f64 / 60.0);
        assert_eq!((s.flash(true), s.white(true)), (0.0, 0.0));
        assert!(s.flash(false) == 0.0 || s.hushed(), "the storm's holds off");
    }
    // The light of a fed one breathes at a quarter a second, no faster.
    let fed = arc(WORK_COUNTDOWN, 100);
    let strip = |t| at(&fed, t).strip(0).1;
    assert!(turns(&strip, -60.0, 0.0) <= 31);
    // Its going and its failing only ever go down once they are up.
    let dark = arc(WORK_SEALED, 70);
    for (a, max) in [(&a, 1), (&dark, 1)] {
        let pad = |t| at(a, t).pad();
        let seams = |t| at(a, t).seams();
        let shaft = |t| at(a, t).shaft().map_or(0.0, |s| s.k);
        for f in [&pad as &dyn Fn(f64) -> f32, &seams, &shaft] {
            assert!(turns(f, 0.0, 75.0) <= max);
        }
    }
}

/// It goes up: slowly, then out of sight, with whoever it took; and dark it
/// comes down, the strips out from the top.
#[test]
fn it_goes_up_or_comes_down() {
    let went = arc(WORK_LIT, 100);
    let mut was = 0.0;
    for t in 1..=75 {
        let up = at(&went, t as f64).climb();
        assert!(up > was && up - was < 60.0, "{t} s: {was} to {up}");
        was = up;
    }
    let s = at(&went, 1.0);
    assert!(s.climb() < 1.0, "it is seen leaving");
    assert_eq!(s.ring(0).unwrap().y, RING_HIGH_M + s.climb());
    assert!(at(&went, 59.0).ring(0).is_some());
    assert!(at(&went, 61.0).ring(0).is_none());
    assert!(at(&went, 74.0).holds() && !at(&went, 91.0).holds());

    let dark = arc(WORK_SEALED, 70);
    let first = at(&arc(WORK_OPEN, 70), -0.05);
    for i in 0..RINGS.len() {
        let falls = at(&dark, 0.0).ring(i).unwrap();
        assert!((falls.y - first.ring(i).unwrap().y).abs() < 1e-3);
        let landed = at(&dark, 5.0).ring(i).unwrap();
        assert_eq!((landed.y, landed.open), (RING_REST_M, 0.0));
        for t in 0..300 {
            assert!(at(&dark, t as f64 / 60.0).ring(i).unwrap().y >= RING_REST_M);
        }
    }
    let k = |t: f64| core::array::from_fn::<f32, STRIPS, _>(|k| at(&dark, t).strip(k).1);
    let mid = k(3.0);
    assert_eq!((mid[3], mid[0]), (0.0, 1.0), "from the top down");
    assert_eq!(k(9.0), [0.0; STRIPS]);
    assert_eq!((at(&dark, 9.0).pad(), at(&dark, 9.0).seams()), (0.0, 0.0));
    assert_eq!(at(&dark, 9.0).climb(), 0.0);
}

/// The sky turns only on an island that ends, and gives itself back if the
/// end did not come. The cards say which it was.
#[test]
fn the_sky_and_the_card_know_whether_the_island_ends() {
    let went = arc(WORK_LIT, 100);
    let dark = arc(WORK_SEALED, 0);
    assert_eq!(at(&went, 45.0).verdigris(), 0.0);
    assert!(at(&went, 74.9).verdigris() > 0.99);
    assert!(at(&dark, 43.0).verdigris() > 0.99);
    assert_eq!(at(&dark, 120.0).verdigris(), 0.0);
    let title = |a: &ArcView, t, aboard| at(a, t).card(aboard, 0.0).map(|c| c.1);
    assert_eq!(title(&went, 3.0, true), Some("IT TOOK YOU"));
    assert_eq!(title(&went, 3.0, false), Some("IT WENT WITHOUT YOU"));
    assert_eq!(title(&dark, 3.0, true), Some("NOTHING WENT"));
    assert_eq!(title(&went, 12.0, true), None);
    assert_eq!(title(&arc(WORK_COUNTDOWN, 100), -3.0, true), None);
    // Late, to a player who was dead: it says a minute only while there is
    // one, and nothing at the very end or long after.
    let under = |a: &ArcView, up: f32| at(a, up as f64 + 1.0).card(false, up).map(|c| c.2);
    for a in [&went, &dark] {
        assert!(under(a, 10.0).unwrap().contains("ENDS IN A MINUTE"));
        assert!(!under(a, 50.0).unwrap().contains("ENDS"));
        assert_eq!((under(a, 72.0), under(a, 3_600.0)), (None, None));
    }

    for a in [went, dark] {
        let mut a = a;
        a.works[0].def.ends = false;
        for t in 0..90 {
            let s = at(&a, t as f64);
            assert_eq!(s.verdigris(), 0.0);
            assert!(!s.holds(), "nobody is taken");
            assert!(s.card(true, 0.0).is_none_or(|c| !c.1.contains("YOU")));
            assert!(s.card(true, 0.0).is_none_or(|c| !c.2.contains("ENDS")));
        }
    }
}

/// The whole island feels it; the pad feels it most, and hums before.
#[test]
fn the_ground_shakes_with_it() {
    let went = arc(WORK_LIT, 100);
    let s = at(&went, 1.0);
    assert!(s.shake(10.0) > 0.75);
    assert!((0.2..0.3).contains(&s.shake(3_000.0)));
    assert_eq!(at(&went, 8.0).shake(10.0), 0.0);
    let fed = arc(WORK_COUNTDOWN, 100);
    assert!(at(&fed, -2.0).shake(5.0) > 0.25);
    assert_eq!(at(&fed, -2.0).shake(500.0), 0.0);
    assert_eq!(at(&fed, -90.0).shake(5.0), 0.0);
}
