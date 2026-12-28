//! A village on a lockstep island: one crew of scripted bodies from the beach
//! to its base, minutes of wall time to the island hour, and what each of
//! them did and failed at. It is how "the villages form" is checked: how
//! many are on the founder's team at 20 minutes, and what each crewmate has
//! brought home by 45 (`delivered` into the crew's boxes, `handed` to the
//! founder). `cargo run --release -p server --example village -- --hours 0.75
//! --every 5 --variant 0`; the variant is the spawn draw. `--trace N` prints
//! one body's goals as they end, `--probe MIN --who N --secs S` one body's
//! legs tick by tick, `--grid 1` what blocks a body round the founder's plot,
//! `--dump 1` the founder's base, `--gate 1|2` the Gate open or lit, `--solo
//! 1` the same bodies with no crew. `--arc 144` starts on the wipe's last day,
//! and `--crown SECS` with the finale fed and its hour that far off: each
//! report says what has gone up to it and who is on the pad. `--convoy MIN`
//! opens the Gate and sends it a column that many minutes in, with a line
//! every half minute of what became of it and who is with it; `--rival FILE`
//! is the character of the second crew (`--bots 14`). `--talk 1` lets them
//! speak and prints every line and every leg of a crew's run; `--guest 1` has a
//! person by the door when a run is called, who says yes and goes along.
//!
//! Each report names what the founder's next step is short of and what its
//! box holds; the end of the run says when each crew reached each milestone,
//! what it stood at then, the longest anyone went with nothing in the belly
//! or the flask, and what the bodies died of. `--last N` prints the last N
//! seconds of whoever dies.
#![allow(clippy::needless_range_loop)]
use server::agent::build::Milestone;
use server::agent::company::Leg;
use server::agent::lock::{LockCode, LockSecret};
use server::agent::society::{Board, Kin, Role, Society, MAX_ALLIES};
use server::agent_demo::{MindArgs, Source};
use server::explorer::Survivor;
use server::mind::{Goal, Outcome};
use sim_core::world::{Player, World};
use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;

fn arg(name: &str, d: f64) -> f64 {
    let a: Vec<String> = std::env::args().collect();
    a.iter()
        .position(|x| x == name)
        .and_then(|i| a.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(d)
}
/// A body as it stands, for the line that says how it died.
fn alive(w: &World, p: &Player, b: &Survivor) -> String {
    use sim_core::heli::HELI_SLOT;
    use sim_core::movement::POS_XZ_Q;
    let at = |x: i32, z: i32| (x as f32 * POS_XZ_Q, z as f32 * POS_XZ_Q);
    let (x, z) = at(p.body.qx, p.body.qz);
    let sky = &w.mobs.m[HELI_SLOT];
    let (hx, hz) = at(sky.body.qx, sky.body.qz);
    let off = if sky.alive {
        format!(", helicopter {:.0} m off", (hx - x).hypot(hz - z))
    } else {
        String::new()
    };
    format!(
        "at ({x:.0},{z:.0}) hp {} worn {} threat {} fel {}% {}{off} {:?} {:?}",
        p.hp,
        p.worn.iter().filter(|s| s.count > 0).count(),
        sim_core::heli::threat(&w.combat, p),
        p.fel / 10,
        b.goal().map_or("-", |g| g.key()),
        b.memory().abroad.heli,
        b.combat().mode(),
    )
}

/// `sim_core::world::DEATH_BY_*` in words.
const CAUSES: [&str; 15] = [
    "a player",
    "hunger",
    "thirst",
    "an arrow",
    "a creature",
    "a blast",
    "a round",
    "the cold",
    "a fall",
    "the heat",
    "the Verdigris",
    "a cactus",
    "spikes",
    "bleeding",
    "drowning",
];
/// ...and `sim_core::mob::MOB_*`, for a creature.
const BEASTS: [&str; 9] = [
    "a pig",
    "a wolf",
    "a stag",
    "a stray",
    "a carrier",
    "a lurcher",
    "a warden",
    "the helicopter",
    "a sentry gun",
];

/// Units of an item in a founder's boxes, as it last knew them.
fn stored(b: &Survivor, name: &str) -> u32 {
    let item = b
        .core()
        .and_then(|c| server::agent::build::item_named(c, name));
    item.map_or(0, |item| b.ledger().units(item))
}

fn sarg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter()
        .position(|x| x == name)
        .and_then(|i| a.get(i + 1))
        .cloned()
}

fn main() -> Result<(), String> {
    let hours = arg("--hours", 2.0);
    let bots = arg("--bots", 7.0) as usize;
    let per = arg("--crew", 7.0) as usize;
    let arc = arg("--arc", 0.0) as u32;
    let variant = arg("--variant", 0.0) as u64;
    let convoy = arg("--convoy", 0.0);
    // 1 open for deposits, 2 lit
    let gate = arg("--gate", f64::from(u8::from(convoy > 0.0)));
    let solo = arg("--solo", 0.0) > 0.0;
    let mut cfg = server::agent_demo::local_config()?;
    if arg("--devspawn", 0.0) == 0.0 {
        cfg.dev_spawn = None;
    }
    let content = content::Content::load_dir(&server::agent_demo::local_content())
        .map_err(|e| e.to_string())?;
    let haven = sim_core::terrain::haven(cfg.seed);
    let t0 = Instant::now();
    let mut island = server::lockstep::Island::new(&content, &cfg, haven, arc, t0, variant)?;
    if gate > 0.0 {
        let w = &mut island.core.world;
        for k in 0..w.works_def.count as usize {
            if w.works_def.defs[k].act == 3 {
                w.works.w[k].state = if gate >= 2.0 {
                    sim_core::works::WORK_LIT
                } else {
                    sim_core::works::WORK_OPEN
                };
            } else if gate >= 2.0 {
                w.works.w[k].state = sim_core::works::WORK_LIT;
            }
        }
        let def = w.works_def;
        w.works.refresh(&def);
    }
    if convoy > 0.0 {
        let w = &mut island.core.world;
        let due = w.tick + (convoy * 1800.0) as u64;
        w.works_def.convoy_every = w.works_def.convoy_every.min(due);
        let k = usize::from(w.works_def.convoy_work);
        w.works_def.defs[k].opens_at = due - w.works_def.convoy_every;
    }
    let crown_s = arg("--crown", 0.0);
    if crown_s > 0.0 {
        island.core.stage_finale(true, crown_s as u32);
    }
    let persona = sarg("--character").unwrap_or("ops/personas/millers.toml".into());
    let cast = server::character::Cast::load(std::path::Path::new(&persona))?;
    let rival = match sarg("--rival") {
        Some(file) => server::character::Cast::load(std::path::Path::new(&file))?,
        None => cast.clone(),
    };
    let names: Vec<_> = (0..bots)
        .map(|i| server::agent_demo::bot_name("Miller", i, bots.max(2)).unwrap())
        .collect();
    let wallets: Vec<String> = (0..bots).map(server::lockstep::wallet).collect();
    let board: &'static Board = Box::leak(Box::new(Board::new()));
    for i in 0..bots {
        let (crew_no, me) = (i / per, i % per);
        let mut m = MindArgs {
            source: Source::Scripted,
            inline: true,
            ..MindArgs::default()
        };
        if !solo {
            m.cast = Some(if crew_no == 0 { &cast } else { &rival }.clone());
        }
        m.cast_body(names[i].as_str(), Some(&wallets[i]), true);
        let mut opts = m.opts();
        opts.neighbour = true;
        opts.lock = Some(LockSecret::Code(LockCode::derive(
            b"warp",
            names[i].as_str(),
        )));
        if !solo {
            let mut soc = Society {
                role: if me == 0 {
                    Role::Founder
                } else {
                    Role::nth(me)
                },
                me: me as u8,
                crew: [Kin::NONE; protocol::TEAM_MAX],
                crew_len: 0,
                allies: [Kin::NONE; MAX_ALLIES],
                allies_len: 0,
                code: None,
                crew_no: crew_no as u8,
                board: Some(board),
                turncoat: false,
            };
            for j in 0..bots {
                let (c, p) = (j / per, j % per);
                let addr = protocol::Address::from_hex(wallets[j].as_bytes());
                let kin = Kin::member(names[j], addr, c as u8, p as u8);
                if c == crew_no {
                    soc.crew[soc.crew_len as usize] = kin;
                    soc.crew_len += 1;
                    if p == 0 {
                        soc.code = Some(LockSecret::Code(LockCode::derive(
                            b"warp",
                            names[j].as_str(),
                        )));
                    }
                } else if (soc.allies_len as usize) < MAX_ALLIES {
                    soc.allies[soc.allies_len as usize] = kin;
                    soc.allies_len += 1;
                }
            }
            opts.society = Some(soc);
            opts.temperament = soc.role.temperament();
        }
        let mind = m.build()?;
        let slot = island.seat(Survivor::with(mind, opts), &wallets[i])?;
        let id = island.seats[slot].id;
        let pk = server::store::PlayerKey::new(wallets[i].as_bytes()).unwrap();
        island.core.note_agent(slot, true);
        island.core.tag_join(slot, id, Some(&pk));
        island.core.name_agent(slot, names[i]);
    }
    // tallies
    let mut time: Vec<BTreeMap<String, u64>> = vec![BTreeMap::new(); bots];
    let mut ends: BTreeMap<(String, String), u32> = BTreeMap::new();
    // Goals that ended as they began: how many of each, and each body's run
    // of them now.
    let mut at_once: BTreeMap<String, u32> = BTreeMap::new();
    let mut spin = vec![0u32; bots];
    let mut done: Vec<(u64, u64, u64)> = vec![(0, 0, 0); bots];
    // When each crew's founder first stood at each milestone, and how long
    // each body has been, and was at the worst, out of food or water.
    let crews = bots.div_ceil(per);
    let mut reached = vec![[None::<u64>; Milestone::ALL.len()]; crews];
    let mut starved = vec![[(0u64, 0u64); 2]; bots];
    let mut fell: BTreeMap<String, u32> = BTreeMap::new();
    let mut slain: BTreeMap<(String, String), u32> = BTreeMap::new();
    // Where falls ended, to twenty metres.
    let mut cliffs: BTreeMap<[i32; 2], u32> = BTreeMap::new();
    let mut deaths = vec![0u64; bots];
    let mut by_step: BTreeMap<(usize, String), u64> = BTreeMap::new();
    // The first powder each founder held, and the most.
    let mut powder = vec![(None::<u64>, 0u32); crews];
    let ticks = (hours * 3600.0 * 30.0) as u64;
    let every = (arg("--every", 30.0) * 60.0 * 30.0) as u64;
    let wall = Instant::now();
    let trace = arg("--trace", -1.0);
    let last = arg("--last", 0.0) as usize;
    let mut lately = vec![VecDeque::<String>::new(); bots];
    let from = (arg("--probe", -1.0) * 1800.0) as i64;
    let until = from + 30 * arg("--secs", 30.0) as i64;
    let who = arg("--who", 0.0) as usize;
    let guest = arg("--guest", 0.0) > 0.0;
    let talk = guest || arg("--talk", 0.0) > 0.0;
    island.said = talk.then(Vec::new);
    let mut legs = [Leg::Over; 4];
    let mut visitor = Visitor::default();
    for t in 0..ticks {
        island.step();
        if talk {
            let min = t as f64 / 1800.0;
            for (c, leg) in legs.iter_mut().enumerate().take(bots.div_ceil(per)) {
                let run = board.notes().run(c as u8);
                if run.leg() != *leg {
                    *leg = run.leg();
                    let n = run.count(island.core.world.tick as u32);
                    println!(
                        "run {min:.1} min: crew {c} {leg:?} for {:?}, {n} of them",
                        run.to
                    );
                }
            }
            let said = island.said.replace(Vec::new()).unwrap_or_default();
            for (i, m) in &said {
                let text = String::from_utf8_lossy(m.text.as_bytes()).into_owned();
                println!(
                    "say {min:.1} min {} {:?}: {text}",
                    names[*i].as_str(),
                    m.channel
                );
            }
            if guest {
                visitor.step(&mut island, board, bots, &said);
            }
        }
        {
            if from >= 0 && (t as i64) >= from && (t as i64) < until && t % 10 == 0 {
                let s = &island.seats[who];
                let p = &island.core.world.players[who];
                let it = s.bot.intent();
                println!("t {:.2} ({:.2},{:.2},{:.2}) yaw {} goal {:?} phase {:?} travel {:?} mz {} btn {} look {:?} passing {} region {:?} blocked {:?}", t as f64 / 1800.0, p.body.qx as f32 * sim_core::movement::POS_XZ_Q, p.body.qy as f32 * sim_core::movement::POS_Y_Q, p.body.qz as f32 * sim_core::movement::POS_XZ_Q, p.frame.yaw, s.bot.goal().map(|g| g.key()), s.bot.stats.phase.text(), it.travel, it.move_z, it.buttons, it.look, s.bot.builder().passing(), s.view.get(s.id).map(|b| s.bot.builder().region(b)), s.bot.route().blocked_by().map(|b| (b.0, b.2)));
            }
        }
        for i in 0..bots {
            let b = &island.seats[i].bot;
            let g = b.goal().map(|g| g.key().to_string()).unwrap_or("-".into());
            *time[i].entry(g.clone()).or_default() += 1;
            if i % per == 0 {
                let at = b.builder().survey().milestone;
                let k = Milestone::ALL.iter().position(|m| *m == at).unwrap_or(0);
                for r in reached[i / per][..=k].iter_mut() {
                    r.get_or_insert(t);
                }
                *by_step.entry((k, g)).or_default() += 1;
                let held = b.held("Gunpowder") + stored(b, "Gunpowder");
                let (first, most) = &mut powder[i / per];
                if held > 0 {
                    first.get_or_insert(t);
                    *most = (*most).max(held);
                }
            }
            let p = &island.core.world.players[i];
            if !p.dead && t % 30 == i as u64 {
                let line = alive(&island.core.world, p, b);
                lately[i].push_back(line);
                if lately[i].len() > last.max(1) {
                    lately[i].pop_front();
                }
            }
            for (k, bar) in [p.food, p.water].into_iter().enumerate() {
                let (now, worst) = &mut starved[i][k];
                *now = if bar == 0 && !p.dead { *now + 1 } else { 0 };
                *worst = (*worst).max(*now);
            }
            if b.stats.deaths != deaths[i] {
                deaths[i] = b.stats.deaths;
                let how = b.core().map_or(0, |c| c.own_death_cause);
                let by = b.core().map_or(0, |c| c.own_death_killer);
                let how = match sim_core::mob::slot_of_id(by).map(sim_core::mob::kind_of) {
                    Some(kind) if how == sim_core::world::DEATH_BY_MOB => {
                        BEASTS.get(usize::from(kind)).unwrap_or(&"a creature")
                    }
                    _ => CAUSES.get(usize::from(how)).unwrap_or(&"?"),
                };
                let doing = b.history.iter().last().map_or("-", |r| r.goal.key());
                *fell.entry(format!("{how} ({doing})")).or_default() += 1;
                *slain
                    .entry((names[i].as_str().to_string(), how.to_string()))
                    .or_default() += 1;
                if *how == "a fall" {
                    let q = sim_core::movement::POS_XZ_Q;
                    let at = [p.body.qx, p.body.qz].map(|v| (v as f32 * q / 20.0) as i32 * 20);
                    *cliffs.entry(at).or_default() += 1;
                }
                println!(
                    "t {:.1} min {} DIED of {how} ({doing}), {}",
                    t as f64 / 1800.0,
                    names[i].as_str(),
                    lately[i].back().map_or("", String::as_str),
                );
                if last > 0 {
                    for l in &lately[i] {
                        println!("      {l}");
                    }
                }
                lately[i].clear();
            }
            let s = b.stats;
            let now = (s.goals_done, s.goals_failed, s.goals_interrupted);
            if now != done[i] {
                done[i] = now;
                if let Some(r) = b.history.iter().last() {
                    let why = match r.outcome {
                        Outcome::Done => "done".to_string(),
                        Outcome::Failed(w) => format!("FAILED {}", w.text()),
                        Outcome::Interrupted(w) => format!("interrupted {}", w.text()),
                        Outcome::Running => "running".into(),
                    };
                    *ends
                        .entry((r.goal.key().to_string(), why.clone()))
                        .or_default() += 1;
                    // One that ended as it began, again and again, is a body
                    // that spins: what it had on it says why.
                    spin[i] = if r.secs == 0 && r.outcome != Outcome::Running {
                        *at_once.entry(r.goal.key().to_string()).or_default() += 1;
                        spin[i] + 1
                    } else {
                        0
                    };
                    if spin[i] == 5 && b.core().is_some() {
                        let core = b.core().unwrap();
                        let name = |item: u16| {
                            String::from_utf8_lossy(core.catalog.name(usize::from(item)))
                                .into_owned()
                        };
                        let bill: Vec<_> = b
                            .builder()
                            .survey()
                            .bill()
                            .iter()
                            .map(|r| (name(r.0), r.1))
                            .collect();
                        let stacks = |s: &[sim_core::gather::ItemStack]| -> Vec<_> {
                            s.iter()
                                .filter(|s| s.count > 0)
                                .map(|s| (name(s.item), s.count))
                                .collect()
                        };
                        println!(
                            "t {:.1} min {} SPINS on {:?} {why}: bill {bill:?}, pack {:?}, boxes {:?}, upkeep {:?}",
                            t as f64 / 1800.0,
                            names[i].as_str(),
                            r.goal,
                            stacks(&core.inv),
                            stacks(b.ledger().slots()),
                            b.home().upkeep(),
                        );
                    }
                    if trace as i64 == i as i64 {
                        let p = &island.core.world.players[i];
                        println!(
                            "t {:.1} min {} {:?} {} gained {} {}s at ({:.0},{:.0})",
                            t as f64 / 1800.0,
                            names[i].as_str(),
                            r.goal,
                            why,
                            r.gained,
                            r.secs,
                            p.body.qx as f32 * sim_core::movement::POS_XZ_Q,
                            p.body.qz as f32 * sim_core::movement::POS_XZ_Q
                        );
                    }
                }
            }
        }
        if (t + 1) % 900 == 0 {
            column(&island, t + 1);
        }
        if (t + 1) % every == 0 || t + 1 == ticks {
            println!(
                "=== {:.0} min (wall {:.0} s)",
                (t + 1) as f64 / 1800.0,
                wall.elapsed().as_secs_f64()
            );
            let w = &island.core.world;
            if let Some((k, d)) = w.works_def.finale() {
                let q = sim_core::movement::POS_XZ_Q;
                let on = |p: &&sim_core::world::Player| {
                    let feet = p.body.qy as f32 * sim_core::movement::POS_Y_Q;
                    let (x, z) = (p.body.qx as f32 * q, p.body.qz as f32 * q);
                    p.active
                        && !p.dead
                        && sim_core::monument::on_crown(&w.haven.ziggurat, x, feet, z)
                };
                let climbing = |s: &&server::lockstep::Seat| {
                    s.bot.goal().is_some_and(|g| matches!(g, Goal::Go(_)))
                };
                println!(
                    "crown: state {} got {:?}, its hour in {} s, {} on the pad, {} on the way",
                    w.works.w[k].state,
                    w.works.w[k].got,
                    d.fallback_at.saturating_sub(w.tick) / 30,
                    w.players.iter().filter(on).count(),
                    island.seats.iter().filter(climbing).count(),
                );
            }
            if arg("--quiet", 0.0) > 0.0 {
                continue;
            }
            for i in (0..bots).step_by(per) {
                let b = &island.seats[i].bot;
                let Some(core) = b.core() else { continue };
                let list = |rows: &[(u16, u32)]| {
                    rows.iter()
                        .map(|&(it, n)| {
                            format!(
                                "{} {n}",
                                String::from_utf8_lossy(core.catalog.name(usize::from(it)))
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let mut rows = [(0u16, 0u32); 32];
                let n = b.ledger().totals(&mut rows);
                println!(
                    "crew {} at {}: next {:?}, short of [{}], box [{}], {} pieces {} deploys on the island",
                    i / per,
                    b.builder().survey().milestone.word(),
                    b.builder().in_hand(),
                    list(b.builder().survey().needs()),
                    list(&rows[..n]),
                    w.pieces.entries().len(),
                    w.deploys.entries().len(),
                );
                let mut pack = [(0u16, 0u32); 32];
                let mut n = 0;
                for s in core.inv.iter().filter(|s| s.count > 0) {
                    pack[n.min(31)] = (s.item, u32::from(s.count));
                    n += 1;
                }
                println!("its pack [{}]", list(&pack[..n.min(32)]));
            }
            let mut kinds: BTreeMap<String, u32> = BTreeMap::new();
            if let Some(core) = island.seats[0].bot.core() {
                for d in w.deploys.entries() {
                    let item = core.deploy_defs.defs[usize::from(d.row)].item;
                    let name = String::from_utf8_lossy(core.catalog.name(usize::from(item)));
                    *kinds.entry(name.into_owned()).or_default() += 1;
                }
            }
            println!("deploys: {kinds:?}");
            for i in 0..bots {
                let seat = &island.seats[i];
                let b = &seat.bot;
                let core = b.core();
                let held = |n: &str| b.held(n);
                let p = &island.core.world.players[i];
                let s = b.stats;
                let soc = b.senses().society;
                println!("{:10} {:8} crew {}+{} near {} foe {} hp {:3} f{:3} w{:3} at ({:4.0},{:4.0}) deaths {} done {} fail {} int {} | wood {} stone {} ore {} frags {} junk {} | delivered {} handed {} took {} | team {} home_boxes {} code {} milestone {} | goal {:?}",
                    names[i].as_str(), b.role().map_or("solo", |r| r.name()), soc.crew_on_team, soc.crew_missing, soc.crew_near.count, b.senses().hostile_afield, p.hp, p.food, p.water, p.body.qx as f32 * sim_core::movement::POS_XZ_Q, p.body.qz as f32 * sim_core::movement::POS_XZ_Q,
                    s.deaths, s.goals_done, s.goals_failed, s.goals_interrupted, held("Wood"), held("Stone"), held("Metal Ore"), held("Metal Fragments"), held("Junk"), b.delivered, b.handed, b.took, core.map_or(0, |c| c.team().count), b.shared().box_count(), b.shared().crewed(), b.builder().survey().milestone.word(), b.goal().map(|g| g.label().as_str().to_string()));
            }
        }
    }
    if arg("--grid", 0.0) > 0.0 {
        // what stops a standing body, 0.25 m apart, round the founder's plot
        let plan = island.seats[0].bot.builder().plan();
        if let Some(plan) = plan {
            let c = [(plan.cx as f32 + 1.0) * 3.0, (plan.cz as f32 + 1.0) * 3.0];
            let w = &mut island.core.world;
            for r in w.deploys.entries() {
                let (ax, az) = sim_core::build::anchor(r.cx, r.cz, r.loc);
                if (ax - c[0]).hypot(az - c[1]) < 20.0 {
                    println!("  world deploy row {} cell ({},{}) loc {} owner {} at ({ax:.1},{az:.1}) pose {:?}", r.row, r.cx, r.cz, r.loc, r.owner, r.pose);
                }
            }
            for i in 0..bots {
                let q = &w.players[i];
                println!(
                    "  {} at ({:.2},{:.2})",
                    names[i].as_str(),
                    q.body.qx as f32 * sim_core::movement::POS_XZ_Q,
                    q.body.qz as f32 * sim_core::movement::POS_XZ_Q
                );
            }
            let seed = cfg.seed;
            let y = 34.6f32.max(sim_core::terrain::ground(
                seed,
                &w.haven,
                c[0] + 0.65,
                c[1] + 1.5,
            ));
            let cols = w.pieces.cols();
            let mut occ = sim_core::occupy::Occupants {
                doors: 0,
                table: &w.scatter,
                haven: &w.haven,
                harvested: &w.slot_lives,
                cache: &mut w.slot_cache,
            };
            println!("  legend: O occupant D deploy P plane W segment-west-blocked . free; rows z from {:.1} up; cols x from {:.1}", c[1] + 4.0, c[0] - 4.0);
            let mut zi = 4.0f32;
            while zi >= -4.0 {
                let mut line = String::new();
                let mut xi = -4.0f32;
                while xi <= 4.0 {
                    let (x, z) = (c[0] + xi, c[1] + zi);
                    let ch = if occ.blocks(seed, x, z, y) {
                        'O'
                    } else if sim_core::collide::deploy_blocked(seed, &w.haven, cols, x, z, y) {
                        'D'
                    } else if sim_core::collide::plane_blocked(seed, &w.haven, cols, x, z, y) {
                        'P'
                    } else if sim_core::collide::blocked(seed, &w.haven, cols, x, z, x - 0.09, z, y)
                    {
                        'W'
                    } else {
                        '.'
                    };
                    line.push(ch);
                    xi += 0.25;
                }
                println!("  z {:7.2} {line}", c[1] + zi);
                zi -= 0.25;
            }
        }
    }
    if arg("--dump", 0.0) > 0.0 {
        let w = &island.core.world;
        let p = &w.players[0];
        let (fx, fz) = (
            p.body.qx as f32 * sim_core::movement::POS_XZ_Q,
            p.body.qz as f32 * sim_core::movement::POS_XZ_Q,
        );
        println!(
            "founder at ({fx:.2},{fz:.2}) y {:.2} ground {:.2}",
            p.body.qy as f32 * sim_core::movement::POS_Y_Q,
            sim_core::terrain::ground(cfg.seed, &w.haven, fx, fz)
        );
        for i in 0..bots {
            let q = &w.players[i];
            println!(
                "  {} at ({:.2},{:.2}) y {:.2}",
                names[i].as_str(),
                q.body.qx as f32 * sim_core::movement::POS_XZ_Q,
                q.body.qz as f32 * sim_core::movement::POS_XZ_Q,
                q.body.qy as f32 * sim_core::movement::POS_Y_Q
            );
        }
        let core = island.seats[0].bot.core().unwrap();
        for r in core.pieces.entries() {
            let (ax, az) = sim_core::build::anchor(r.cx, r.cz, r.loc);
            if (ax - fx).hypot(az - fz) < 14.0 {
                let d = core.piece_defs.pieces[r.row as usize];
                println!("  piece shape {} mat {} cell ({},{}) level {} loc {} at ({ax:.1},{az:.1}) hp {}", d.shape, d.material, r.cx, r.cz, r.level, r.loc, r.hp);
            }
        }
        for r in core.deploys.entries() {
            let (ax, az) = sim_core::build::anchor(r.cx, r.cz, r.loc);
            if (ax - fx).hypot(az - fz) < 14.0 {
                let d = core.deploy_defs.defs[r.row as usize];
                println!("  deploy arch {} cell ({},{}) level {} loc {} at ({ax:.1},{az:.1}) open {:?} lock {}", d.arch, r.cx, r.cz, r.level, r.loc, r.open, r.has_lock);
            }
        }
        {
            // the chain, as the server walks it
            let plan = island.seats[0].bot.builder().plan().unwrap();
            let c = [(plan.cx as f32 + 1.0) * 3.0, (plan.cz as f32 + 1.0) * 3.0];
            let chain = [
                [-1.5f32, -1.5],
                [-1.5, -2.42],
                [-0.3, -2.42],
                [-0.3, -0.65],
                [1.5, -0.65],
                [1.5, 0.65],
                [0.65, 0.65],
                [0.65, 1.5],
                [-1.0, 1.5],
                [-2.0, 1.5],
                [-3.0, 1.5],
            ];
            let seed = cfg.seed;
            let plate = core.pieces.cols().plate(plan.cx, plan.cz);
            println!(
                "  floor y {:.2} plate {:?}",
                sim_core::build::column_floor_y(
                    seed,
                    &w.haven,
                    plan.cx,
                    plan.cz,
                    plate.unwrap_or(0)
                ),
                plate
            );
            for (i, d) in chain.iter().enumerate() {
                let (x, z) = (c[0] + d[0], c[1] + d[1]);
                println!(
                    "  chain {i} ({x:.2},{z:.2}) ground {:.2}",
                    sim_core::terrain::ground(seed, &w.haven, x, z)
                );
            }
            // things in the scatter near
            let table = sim_core::terrain::ScatterTable::alpha_default();
            let (ccx, ccz) = (
                (c[0] / sim_core::terrain::CELL_SIZE) as i32,
                (c[1] / sim_core::terrain::CELL_SIZE) as i32,
            );
            for dx in -2..=2 {
                for dz in -2..=2 {
                    let s = sim_core::terrain::scatter(seed, &table, &w.haven, ccx + dx, ccz + dz);
                    if !matches!(s.occupant, sim_core::terrain::Occupant::None) {
                        println!(
                            "  scatter {:?} at ({:.1},{:.1}) y {:.1} scale {:.2}",
                            s.occupant, s.x, s.z, s.y, s.scale
                        );
                    }
                }
            }
        }
        println!(
            "founder plan {:?} region {:?} passing {} route blocked {:?}",
            island.seats[0].bot.builder().plan().map(|p| (p.cx, p.cz)),
            {
                let v = island.seats[0].view.get(island.seats[0].id).copied();
                v.map(|b| island.seats[0].bot.builder().region(&b))
            },
            island.seats[0].bot.builder().passing(),
            island.seats[0].bot.route().blocked_by().map(|b| b.0)
        );
    }
    println!("--- goal minutes by role");
    let mut by: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    for i in 0..bots {
        let r = island.seats[i]
            .bot
            .role()
            .map_or("solo", |r| r.name())
            .to_string();
        for (k, v) in &time[i] {
            *by.entry(r.clone())
                .or_default()
                .entry(k.clone())
                .or_default() += v;
        }
    }
    for (r, m) in &by {
        let tot: u64 = m.values().sum();
        let mut v: Vec<_> = m.iter().collect();
        v.sort_by_key(|x| std::cmp::Reverse(*x.1));
        println!(
            "{r}: {}",
            v.iter()
                .take(18)
                .map(|(k, n)| format!("{k} {:.0}%", **n as f64 * 100.0 / tot as f64))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    println!("--- milestones, hours");
    for (c, r) in reached.iter().enumerate() {
        let at: Vec<_> = Milestone::ALL
            .iter()
            .zip(r)
            .skip(1)
            .map(|(m, t)| match t {
                Some(t) => format!("{} {:.1}", m.word(), *t as f64 / 108_000.0),
                None => format!("{} -", m.word()),
            })
            .collect();
        println!("crew {c}: {}", at.join(", "));
    }
    for (c, (first, most)) in powder.iter().enumerate() {
        match first {
            Some(t) => println!(
                "crew {c}: first gunpowder at {:.1}, {most} at the most",
                *t as f64 / 108_000.0
            ),
            None => println!("crew {c}: no gunpowder"),
        }
    }
    println!("--- the founder's hours at each step");
    for (k, m) in Milestone::ALL.iter().enumerate() {
        let mut v: Vec<_> = by_step.iter().filter(|((s, _), _)| *s == k).collect();
        v.sort_by_key(|x| std::cmp::Reverse(*x.1));
        let tot: u64 = v.iter().map(|x| *x.1).sum();
        if tot > 0 {
            let top: Vec<_> = v
                .iter()
                .take(8)
                .map(|((_, g), n)| format!("{g} {:.1}", **n as f64 / 108_000.0))
                .collect();
            println!(
                "{} {:.1}: {}",
                m.word(),
                tot as f64 / 108_000.0,
                top.join(", ")
            );
        }
    }
    println!("--- worst minutes on end with nothing");
    for i in 0..bots {
        let m = |t: u64| t / 1800;
        println!(
            "{} food {} water {} deaths {}",
            names[i].as_str(),
            m(starved[i][0].1),
            m(starved[i][1].1),
            deaths[i]
        );
    }
    let mut v: Vec<_> = fell.into_iter().collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.1));
    println!("died of (and at): {v:?}");
    let mut v: Vec<_> = cliffs.into_iter().collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.1));
    println!("fell at: {v:?}");
    let mut v: Vec<_> = slain.into_iter().collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.1));
    println!("killed by: {v:?}");
    println!("--- goals that ended as they began: {at_once:?}");
    println!("--- goal ends");
    let mut v: Vec<_> = ends.into_iter().collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.1));
    for ((g, w), n) in v.iter().take(70) {
        println!("{n:5} {g:14} {w}");
    }
    let w = &island.core.world;
    println!("--- works");
    for k in 0..w.works_def.count as usize {
        println!(
            "{k} state {} got {:?}",
            w.works.w[k].state, w.works.w[k].got
        );
    }
    println!(
        "pieces {} deploys {}",
        w.pieces.entries().len(),
        w.deploys.entries().len()
    );
    Ok(())
}

/// The convoy on the road, if one is: each beast's health and how far it has
/// to go, who of the crews is out for it and how far off, and what THE
/// SEVERED GATE has had.
fn column(island: &server::lockstep::Island, t: u64) {
    use sim_core::mob::CARRIER_SLOT0;
    let w = &island.core.world;
    let q = sim_core::movement::POS_XZ_Q;
    let at = |b: &sim_core::movement::Body| (b.qx as f32 * q, b.qz as f32 * q);
    let off = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).hypot(a.1 - b.1);
    let carriers = &w.mobs.m[CARRIER_SLOT0..CARRIER_SLOT0 + sim_core::limits::MAX_CONVOY];
    let up: Vec<_> = carriers.iter().filter(|m| m.alive).collect();
    if up.is_empty() {
        return;
    }
    let beasts: Vec<_> = up
        .iter()
        .map(|m| {
            (
                m.hp,
                off(at(&m.body), (w.haven.town.x, w.haven.town.z)) as u32,
            )
        })
        .collect();
    let out: Vec<_> = island
        .seats
        .iter()
        .enumerate()
        .filter(|(_, s)| matches!(s.bot.goal(), Some(Goal::Escort | Goal::Ambush)))
        .map(|(i, s)| {
            let me = at(&w.players[i].body);
            let d = up.iter().map(|m| off(me, at(&m.body)) as u32).min();
            (i, s.bot.goal().map(|g| g.key()), d)
        })
        .collect();
    println!(
        "convoy {:.1} min: beasts (hp, m to town) {beasts:?} | out {out:?} | got {:?}",
        t as f64 / 1800.0,
        w.works.w[usize::from(w.works_def.convoy_work)].got,
    );
}

/// A person who stands by the first crew's door when it calls a run, says yes
/// when asked, takes the invite, and walks along behind its first guard.
#[derive(Default)]
struct Visitor {
    here: bool,
    trail: std::collections::VecDeque<sim_core::movement::Body>,
    was: (usize, bool, u32, bool),
}

impl Visitor {
    fn step(
        &mut self,
        island: &mut server::lockstep::Island,
        board: &Board,
        slot: usize,
        said: &[(usize, protocol::ChatMsg)],
    ) {
        const GUARD: usize = 2;
        let id = protocol::player_id(7, slot);
        let run = board.notes().run(0);
        let tick = island.core.world.tick;
        if !self.here {
            if run.leg() == Leg::Rally {
                self.here = island.core.connect(slot, id);
            }
            return;
        }
        let Some(p) = island.core.world.players.iter().position(|p| p.id == id) else {
            return;
        };
        let ahead = island.core.world.players[GUARD].body;
        self.trail.push_back(ahead);
        let body = if run.leg() == Leg::Rally || self.trail.len() < 60 {
            let haven = island.core.world.haven;
            let [x, z] = run.home;
            sim_core::movement::Body::at(island.core.world.seed, &haven, x + 4.0, z + 1.0)
        } else {
            let at = self.trail[self.trail.len() - 60];
            while self.trail.len() > 60 {
                self.trail.pop_front();
            }
            at
        };
        let p = &mut island.core.world.players[p];
        (p.body, p.hp, p.food, p.water) = (body, p.hp_max, 400, 200);
        let load: u32 = p.inv.iter().map(|s| u32::from(s.count)).sum();
        let asked = said.iter().any(|(_, m)| {
            m.channel == protocol::Channel::Local && m.text.as_bytes().ends_with(b"oming?")
        });
        if asked {
            let text = protocol::ChatText::sanitize(b"yes").unwrap();
            let channel = protocol::Channel::Local;
            island
                .core
                .push_chat(slot, protocol::ChatMsg { channel, text });
        }
        let on = island.core.teams.team_of(id).len();
        if on == 0 && tick.is_multiple_of(60) && island.core.wants_action(slot) {
            let act = protocol::ActionMsg::Team {
                op: protocol::TEAM_OP_ACCEPT,
                target: island.seats[0].id,
            };
            island.core.push_action(slot, act);
        }
        let asked = island.core.teams.view(id, tick, |_| (0, 0, 0)).invite != 0;
        let now = (on, run.guest().is_some(), load, asked);
        if now != self.was {
            self.was = now;
            println!(
                "person {:.1} min: team of {on}, guest {}, carries {load}, invited {asked}",
                tick as f64 / 1800.0,
                run.guest().is_some(),
            );
        }
    }
}
