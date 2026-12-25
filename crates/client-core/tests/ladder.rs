//! A climb is predicted: the ladder the wire carried is climbed to the bit
//! as the shard climbs the one it stands, or every rung is a rubber band.
use client_core::core::ClientCore;
use client_core::predict::Predictor;
use protocol::*;
use sim_core::build::LOC_PLANE;
use sim_core::deploy::{DeployContent, ARCH_LADDER};
use sim_core::footprint::Pose;
use sim_core::gather::ItemStack;
use sim_core::input::{InputFrame, BTN_JUMP};
use sim_core::movement::{Body, POS_Y_Q};
use sim_core::occupy::Scratch;
use sim_core::terrain;
use sim_core::world::{Command, World};

const SEED: u64 = 20260731;
const ID: u32 = 7;

fn own(w: &World) -> EntityState {
    let b = w.players[0].body;
    EntityState {
        id: ID,
        qx: b.qx,
        qy: b.qy,
        qz: b.qz,
        qvy: b.qvy,
        grounded: b.grounded,
        ..EntityState::default()
    }
}

#[test]
fn a_climb_is_predicted_to_the_bit() {
    let haven = terrain::haven(SEED);
    let (x, z) = sim_core::deploy::cell_center(682, 682);
    let mut w = World::new(SEED);
    w.deploy = DeployContent::probe_fixture();
    w.deploy.defs[1].arch = ARCH_LADDER;
    w.dev_spawn = Some((x, z - 1.0));
    w.tick(&[Command::Join { id: ID }]);
    w.players[0].body = Body::at(SEED, &haven, x, z - 1.0);
    w.players[0].inv[0] = ItemStack {
        item: 3,
        count: 1,
        ..ItemStack::EMPTY
    };
    // Set down on the slant and off the grid, as an aimed one is.
    w.tick(&[Command::PlaceDeploy {
        id: ID,
        row: 1,
        cx: 682,
        cz: 682,
        level: 0,
        loc: LOC_PLANE,
        pose: Pose {
            yaw: 9,
            ..Pose::CENTRE
        },
    }]);
    assert_eq!(w.deploys.len(), 1, "the ladder did not place");

    let mut core = Box::new(ClientCore::new(SEED, ID, 0));
    let mut buf = [0; MAX_EVENT_MSG_BYTES];
    let (n, _) = encode_event_deploy_defs(&w.deploy, 0, 0, &mut buf).unwrap();
    core.on_stream(&buf[..n]).unwrap();
    let n = encode_event_deploy_placed(&w.deploys.entries()[0], &mut buf).unwrap();
    core.on_stream(&buf[..n]).unwrap();

    let mut occ = Scratch::live(SEED);
    let mut p = Predictor::new(SEED);
    p.reconcile(&own(&w), 0, core.pieces.cols(), &mut occ.occupants());
    let from = p.position()[1];
    let (mut top, mut held) = (from, 0);
    for seq in 1..=300u16 {
        let (move_z, buttons) = match seq {
            1..=70 => (127, 0),
            71..=90 => (0, 0),
            91..=120 => (-127, 0),
            121..=180 => (127, 0),
            181 => (0, BTN_JUMP),
            _ => (127, 0),
        };
        let f = InputFrame {
            seq,
            pitch: 128,
            move_z,
            buttons,
            ..InputFrame::default()
        };
        p.step(f, core.pieces.cols(), &mut occ.occupants());
        w.tick(&[Command::Input {
            id: ID,
            frame: f,
            favour: 0,
        }]);
        p.reconcile(&own(&w), seq, core.pieces.cols(), &mut occ.occupants());
        top = top.max(p.position()[1]);
        let b = w.players[0].body;
        held += u32::from(!b.grounded && b.qvy == 0 && b.qy as f32 * POS_Y_Q > from + 1.0);
    }
    assert!(top > from + 3.0, "never climbed: {}", top - from);
    assert!(held > 60, "on the rungs for {held} ticks");
    assert_eq!((p.mispredictions, p.corrections_minor), (0, 0));
    assert_eq!(p.confirmations, 300);
}
