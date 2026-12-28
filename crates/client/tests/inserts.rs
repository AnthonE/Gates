//! Insert transforms keep the drawn solids inside the aperture the sim owns.
#![cfg(feature = "render")]

use bevy::mesh::VertexAttributeValues;
use bevy::prelude::*;
use client::render::structures::{deploy_transform, insert_mesh, level_base_y};
use sim_core::build::{BUILD_CELL_M, LEVEL_H_M, LOC_EDGE_XLO, LOC_EDGE_ZLO};
use sim_core::collide::{DOOR_POST_W_M, FRAME_RIM_M, WINDOW_HEAD_M, WINDOW_SILL_M};
use sim_core::deploy::{
    ARCH_DOUBLE_DOOR, ARCH_GARAGE_DOOR, ARCH_WINDOW_BARS, ARCH_WINDOW_GLASS, ARCH_WINDOW_SHUTTER,
};

#[test]
fn inserts_fit_both_edge_axes_at_raised_and_upper_storeys() {
    let seed = 20260731;
    let haven = sim_core::terrain::haven(seed);
    for arch in [
        ARCH_WINDOW_BARS,
        ARCH_GARAGE_DOOR,
        ARCH_DOUBLE_DOOR,
        ARCH_WINDOW_GLASS,
        ARCH_WINDOW_SHUTTER,
    ] {
        let mesh = insert_mesh(arch);
        let Some(VertexAttributeValues::Float32x3(points)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("insert has no vertices")
        };
        for loc in [LOC_EDGE_XLO, LOC_EDGE_ZLO] {
            for level in [0, 2] {
                for plate in [0, 2] {
                    let addr = (682, 682, level, loc);
                    let base = level_base_y(seed, &haven, 682, 682, level, plate);
                    let t = deploy_transform(
                        seed,
                        &haven,
                        &sim_core::collide::ColIndex::new(),
                        addr,
                        arch,
                        false,
                        plate,
                    );
                    let (mut low, mut high) =
                        (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
                    for p in points {
                        let p = t.transform_point(Vec3::from(*p));
                        low = low.min(p);
                        high = high.max(p);
                    }
                    let (rim, sill, head) = if !matches!(arch, ARCH_GARAGE_DOOR | ARCH_DOUBLE_DOOR)
                    {
                        (DOOR_POST_W_M, WINDOW_SILL_M, WINDOW_HEAD_M)
                    } else {
                        (FRAME_RIM_M, 0.0, LEVEL_H_M - FRAME_RIM_M)
                    };
                    assert!((low.y - base - sill).abs() < 0.001);
                    assert!((high.y - base - head).abs() < 0.001);
                    let (lo, hi) = if loc == LOC_EDGE_XLO {
                        (low.z, high.z)
                    } else {
                        (low.x, high.x)
                    };
                    assert!((lo - 682.0 * BUILD_CELL_M - rim).abs() < 0.001);
                    assert!((hi - 683.0 * BUILD_CELL_M + rim).abs() < 0.001);
                    if arch == ARCH_GARAGE_DOOR {
                        let open = deploy_transform(
                            seed,
                            &haven,
                            &sim_core::collide::ColIndex::new(),
                            addr,
                            arch,
                            true,
                            plate,
                        );
                        for p in points {
                            let y = open.transform_point(Vec3::from(*p)).y;
                            assert!(y >= base + LEVEL_H_M - FRAME_RIM_M - 0.001);
                            assert!(y <= base + LEVEL_H_M + 0.001);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn open_shutters_leave_the_whole_aperture_clear() {
    let mesh = client::render::structures::open_shutters_mesh();
    let Some(VertexAttributeValues::Float32x3(points)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION)
    else {
        panic!("shutters have no vertices")
    };
    let half_opening = BUILD_CELL_M * 0.5 - DOOR_POST_W_M;
    for p in points {
        assert!(p[2].abs() >= half_opening - 1e-5);
    }
}

/// Both double doors shut fill the frame, and open leave it clear but for a
/// leaf's thickness at each post, standing into the cell on +x.
#[test]
fn double_doors_fill_the_frame_shut_and_clear_it_open() {
    let half = BUILD_CELL_M * 0.5 - FRAME_RIM_M;
    let t = sim_core::deploy::insert_thickness(ARCH_DOUBLE_DOOR);
    for metal in [false, true] {
        let points = |open: bool| {
            let mesh = client::render::structures::double_door_mesh(metal, open);
            let Some(VertexAttributeValues::Float32x3(p)) =
                mesh.attribute(Mesh::ATTRIBUTE_POSITION)
            else {
                panic!("the doors have no vertices")
            };
            p.clone()
        };
        let reach = |p: &[[f32; 3]], k: usize| {
            p.iter().fold((f32::MAX, f32::MIN), |(lo, hi), v| {
                (lo.min(v[k]), hi.max(v[k]))
            })
        };
        let shut = points(false);
        let (lo, hi) = reach(&shut, 2);
        assert!((lo + half).abs() < 1e-4 && (hi - half).abs() < 1e-4);
        // A gap between the leaves, thinner than anything could look through.
        let gap = shut.iter().map(|p| p[2].abs()).fold(f32::MAX, f32::min);
        assert!((0.001..0.02).contains(&gap), "metal {metal}: {gap}");
        let open = points(true);
        assert!(open.iter().all(|p| p[2].abs() > half - t - 0.031));
        let (near, far) = reach(&open, 0);
        assert!(
            near >= -1e-4,
            "metal {metal}: a leaf swings through the wall"
        );
        assert!((far - half).abs() < 0.02, "metal {metal}: {far}");
    }
}

/// Open, they stand into the cell their edge belongs to, as a single door
/// does and as `E` looks for them (`ui::interact`), on both edge axes.
#[test]
fn double_doors_open_into_their_own_cell() {
    let seed = 20260731;
    let haven = sim_core::terrain::haven(seed);
    let mesh = client::render::structures::double_door_mesh(false, true);
    let Some(VertexAttributeValues::Float32x3(points)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION)
    else {
        panic!("the doors have no vertices")
    };
    let cell = 682.0 * BUILD_CELL_M;
    for loc in [LOC_EDGE_XLO, LOC_EDGE_ZLO] {
        let t = deploy_transform(
            seed,
            &haven,
            &sim_core::collide::ColIndex::new(),
            (682, 682, 0, loc),
            ARCH_DOUBLE_DOOR,
            true,
            0,
        );
        for p in points {
            let p = t.transform_point(Vec3::from(*p));
            let out = if loc == LOC_EDGE_XLO { p.x } else { p.z } - cell;
            assert!((-1e-3..=BUILD_CELL_M).contains(&out), "loc {loc}: {out}");
        }
    }
}
