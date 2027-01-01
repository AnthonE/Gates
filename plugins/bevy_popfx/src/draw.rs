//! The two pools as two Bevy meshes, and the lights.

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::NoFrustumCulling;
use bevy::image::ImageSampler;
use bevy::light::NotShadowCaster;
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

use crate::pool::{self, Cam, Pool, Verts};
use crate::{atlas, PopFx, PopFxCamera};

/// A hitch must not fling everything across the level.
const MAX_DT: f32 = 0.1;
/// A mesh's length moves in steps of this many quads.
const TRIM_QUADS: usize = 64;
/// Mip levels of the sprite sheet: past this a cell is a few texels and its
/// neighbours bleed in.
const MIPS: u32 = 5;

#[derive(Component)]
pub(crate) struct PoolMesh {
    glow: bool,
    mesh: Handle<Mesh>,
}

#[derive(Component)]
pub(crate) struct FlareLight(usize);

pub(crate) fn setup(
    mut commands: Commands,
    fx: Res<PopFx>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let sheet = images.add(sheet_image());
    let base = StandardMaterial {
        base_color_texture: Some(sheet),
        perceptual_roughness: 1.0,
        metallic: 0.0,
        reflectance: 0.0,
        double_sided: true,
        cull_mode: None,
        ..default()
    };
    let soft = materials.add(StandardMaterial {
        alpha_mode: AlphaMode::Blend,
        ..base.clone()
    });
    let glow = materials.add(StandardMaterial {
        alpha_mode: AlphaMode::Add,
        unlit: true,
        ..base
    });
    for (is_glow, cap, material) in [(false, fx.soft.cap(), soft), (true, fx.glow.cap(), glow)] {
        let mesh = meshes.add(pool_mesh(cap));
        // Always visible, collapsed until something flies, so the pipelines
        // compile as the game loads and not on the first explosion.
        commands.spawn((
            Name::new(if is_glow { "popfx glow" } else { "popfx soft" }),
            PoolMesh {
                glow: is_glow,
                mesh: mesh.clone(),
            },
            Mesh3d(mesh),
            MeshMaterial3d(material),
            NoFrustumCulling,
            NotShadowCaster,
        ));
    }
    for i in 0..fx.flares.len() {
        commands.spawn((
            Name::new("popfx light"),
            FlareLight(i),
            PointLight {
                intensity: 0.0,
                ..default()
            },
            Visibility::Hidden,
        ));
    }
}

pub(crate) fn draw(
    time: Res<Time>,
    mut fx: ResMut<PopFx>,
    cams: Query<(&Camera, &GlobalTransform, Has<PopFxCamera>), (With<Camera3d>, Without<PoolMesh>)>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut pools: Query<(&PoolMesh, &mut Transform, &mut GlobalTransform)>,
) {
    let dt = time.delta_secs().min(MAX_DT);
    fx.glow.step(dt);
    fx.soft.step(dt);
    let Some((_, eye, _)) = cams
        .iter()
        .filter(|(c, _, _)| c.is_active)
        .max_by_key(|(_, _, marked)| *marked)
    else {
        return;
    };
    let cam = Cam {
        pos: eye.translation().into(),
        right: Vec3::from(eye.right()).into(),
        up: Vec3::from(eye.up()).into(),
    };
    for (m, mut tf, mut gt) in &mut pools {
        // Transparent meshes draw far to near by their origin: the light at
        // the eye, the matter a metre ahead, so sparks land over smoke.
        let (pool, anchor) = if m.glow {
            (&mut fx.glow, eye.translation())
        } else {
            (&mut fx.soft, eye.translation() + Vec3::from(eye.forward()))
        };
        if tf.translation != anchor {
            tf.translation = anchor;
            *gt = GlobalTransform::from_translation(anchor);
        }
        // An idle pool leaves its mesh alone: nothing is uploaded.
        if !pool.needs_write() {
            continue;
        }
        if let Some(mut mesh) = meshes.get_mut(&m.mesh) {
            write(pool, &mut mesh, &cam, anchor);
        }
    }
}

/// Burn the lights down: bright at once, a quadratic fall.
pub(crate) fn flare(
    time: Res<Time>,
    mut fx: ResMut<PopFx>,
    mut lights: Query<(
        &FlareLight,
        &mut PointLight,
        &mut Transform,
        &mut GlobalTransform,
        &mut Visibility,
    )>,
) {
    let dt = time.delta_secs().min(MAX_DT);
    for (FlareLight(i), mut light, mut tf, mut gt, mut vis) in &mut lights {
        let slot = &mut fx.flares[*i];
        let Some(f) = slot.as_mut().filter(|f| f.left > 0.0) else {
            *slot = None;
            vis.set_if_neq(Visibility::Hidden);
            continue;
        };
        let k = (f.left / f.def.secs.max(1e-4)).powi(2);
        light.intensity = f.def.lumens * k;
        light.range = f.def.range;
        light.color = Color::linear_rgb(f.def.color[0], f.def.color[1], f.def.color[2]);
        tf.translation = f.at;
        *gt = GlobalTransform::from_translation(f.at);
        vis.set_if_neq(Visibility::Visible);
        f.left -= dt;
    }
}

/// Copy a pool into its mesh in place. The buffers keep their capacity, so
/// this allocates nothing once the game is running.
fn write(pool: &mut Pool, mesh: &mut Mesh, cam: &Cam, anchor: Vec3) {
    resize(mesh, pool.cap());
    let (mut pos, mut uv, mut col) = (None, None, None);
    for (attr, values) in mesh.attributes_mut() {
        let id = attr.id;
        match values {
            VertexAttributeValues::Float32x3(v) if id == Mesh::ATTRIBUTE_POSITION.id => {
                pos = Some(v);
            }
            VertexAttributeValues::Float32x2(v) if id == Mesh::ATTRIBUTE_UV_0.id => uv = Some(v),
            VertexAttributeValues::Float32x4(v) if id == Mesh::ATTRIBUTE_COLOR.id => col = Some(v),
            _ => {}
        }
    }
    let (Some(pos), Some(uv), Some(col)) = (pos, uv, col) else {
        return;
    };
    let out = Verts {
        pos,
        uv,
        col,
        uv2: None,
        nrm: None,
        aux: None,
    };
    pool.fill(out, cam, anchor.into());
    resize(mesh, used(mesh).div_ceil(TRIM_QUADS).max(1) * TRIM_QUADS);
}

/// Quads up to the last one in use: a free slot's corners are all at zero.
fn used(mesh: &Mesh) -> usize {
    let Some(VertexAttributeValues::Float32x3(pos)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION)
    else {
        return 0;
    };
    pos.chunks_exact(4)
        .rposition(|q| q.iter().any(|c| *c != [0.0; 3]))
        .map_or(0, |i| i + 1)
}

/// Make the mesh hold `quads` quads, so what is uploaded is what is alive
/// and not the whole pool.
fn resize(mesh: &mut Mesh, quads: usize) {
    let n = quads * 4;
    for (attr, values) in mesh.attributes_mut() {
        match values {
            VertexAttributeValues::Float32x3(v) => {
                let rest = if attr.id == Mesh::ATTRIBUTE_NORMAL.id {
                    pool::NORMAL
                } else {
                    [0.0; 3]
                };
                v.resize(n, rest);
            }
            VertexAttributeValues::Float32x2(v) => v.resize(n, [0.0; 2]),
            VertexAttributeValues::Float32x4(v) => v.resize(n, [0.0; 4]),
            _ => {}
        }
    }
    if let Some(Indices::U32(idx)) = mesh.indices_mut() {
        idx.truncate(quads * 6);
        for q in (idx.len() / 6) as u32..quads as u32 {
            let b = q * 4;
            idx.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
        }
    }
}

/// An empty mesh for a pool of `cap` quads. Its normals point up, so smoke
/// is lit like the ground under it.
fn pool_mesh(cap: usize) -> Mesh {
    let n = cap * 4;
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32; 3]; n])
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vec![pool::NORMAL; n])
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.0f32; 2]; n])
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, vec![[0.0f32; 4]; n])
    .with_inserted_indices(Indices::U32(pool::indices(cap)))
}

/// The sprite sheet and its smaller copies: white, the shape in the alpha.
fn sheet_image() -> Image {
    let (mut data, w, h) = atlas::sheet(&atlas::DEFAULT);
    let mut img = Image::new(
        Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data.clone(),
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    let (mut src, mut sw, mut sh) = (data.clone(), w as usize, h as usize);
    for _ in 1..MIPS {
        let (dw, dh) = (sw / 2, sh / 2);
        let mut dst = vec![255u8; dw * dh * 4];
        for y in 0..dh {
            for x in 0..dw {
                let a = |dx: usize, dy: usize| {
                    src[((2 * y + dy) * sw + 2 * x + dx) * 4 + 3] as u32
                };
                dst[(y * dw + x) * 4 + 3] =
                    ((a(0, 0) + a(1, 0) + a(0, 1) + a(1, 1) + 2) / 4) as u8;
            }
        }
        data.extend_from_slice(&dst);
        (src, sw, sh) = (dst, dw, dh);
    }
    img.texture_descriptor.mip_level_count = MIPS;
    img.data = Some(data);
    img.sampler = ImageSampler::linear();
    img
}
