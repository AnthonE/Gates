//! The species drawn from another's model: a stray from the wolf's, the
//! labs' two (`dwellers.rs`) from the wolf's and the pig's. Each wears the
//! plain animal, stretched, in a coat of its own.

use std::collections::HashMap;

use bevy::asset::AssetId;
use bevy::prelude::*;
use sim_core::mob;

use super::{dwellers, stray};

/// The fel tier whose model they wear: the plain animal.
pub const TIER: usize = 0;

/// On the root of anything that wears a coat: the animal, its carcass.
#[derive(Component, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Coat {
    Stray,
    Lurcher,
    Warden,
}

impl Coat {
    /// The coat a species wears, if it wears one.
    pub fn of(kind: u8) -> Option<Self> {
        match kind {
            mob::MOB_STRAY => Some(Self::Stray),
            mob::MOB_LURCHER => Some(Self::Lurcher),
            mob::MOB_WARDEN => Some(Self::Warden),
            _ => None,
        }
    }

    /// The model it is drawn from, stretched by this. The height is the
    /// sim's hit volume over the model's (`tests/mob_volume.rs`).
    pub fn scale(self) -> Vec3 {
        match self {
            Self::Stray => stray::SCALE,
            Self::Lurcher => dwellers::LURCHER_SCALE,
            Self::Warden => Vec3::splat(dwellers::WARDEN_SCALE),
        }
    }

    /// The same animal on its side, its height along x.
    pub fn carcass_scale(self) -> Vec3 {
        let s = self.scale();
        Vec3::new(s.y, s.x, s.z)
    }

    /// The model's own material, worn as this.
    fn cut(self, m: &StandardMaterial) -> StandardMaterial {
        let c = m.base_color.to_linear();
        let tint = |k: [f32; 3]| Color::linear_rgb(c.red * k[0], c.green * k[1], c.blue * k[2]);
        let mut m = StandardMaterial {
            emissive: LinearRgba::BLACK,
            emissive_texture: None,
            ..m.clone()
        };
        match self {
            Self::Stray => m.base_color = tint(stray::COAT),
            Self::Lurcher => {
                // Bare hide, all one colour: the texture had the eyes in it.
                m.base_color = dwellers::LURCHER_HIDE;
                m.base_color_texture = None;
                m.metallic = 0.0;
                m.metallic_roughness_texture = None;
                m.perceptual_roughness = 0.55;
            }
            Self::Warden => m.base_color = tint(dwellers::WARDEN_COAT),
        }
        m
    }
}

/// Hung on an animal in a material of its own: [`dress`] leaves it.
#[derive(Component)]
pub struct Trim;

/// Put the coat on every mesh under an animal that wears one, as it spawns.
/// The scene's material is shared with every animal of its model, so each
/// coat is one copy of it.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn dress(
    mut commands: Commands,
    mut cut: Local<HashMap<(AssetId<StandardMaterial>, Coat), Handle<StandardMaterial>>>,
    mut waiting: Local<Vec<(Entity, Coat)>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    coats: Query<&Coat>,
    parents: Query<&ChildOf>,
    added: Query<Entity, (Added<MeshMaterial3d<StandardMaterial>>, Without<Trim>)>,
    worn: Query<&MeshMaterial3d<StandardMaterial>>,
) {
    if coats.is_empty() {
        waiting.clear();
        return;
    }
    let coat_of = |e: Entity| {
        std::iter::once(e)
            .chain(parents.iter_ancestors(e))
            .find_map(|a| coats.get(a).ok().copied())
    };
    waiting.extend(added.iter().filter_map(|e| Some((e, coat_of(e)?))));
    waiting.retain(|&(e, coat)| {
        let Ok(m) = worn.get(e) else {
            return false;
        };
        let id = m.0.id();
        let ours = match cut.get(&(id, coat)) {
            Some(c) => c.clone(),
            None => {
                // Its model is still loading: ask again.
                let Some(c) = materials.get(id).map(|m| coat.cut(m)) else {
                    return true;
                };
                let c = materials.add(c);
                cut.insert((id, coat), c.clone());
                c
            }
        };
        commands.entity(e).insert(MeshMaterial3d(ours));
        false
    });
}
