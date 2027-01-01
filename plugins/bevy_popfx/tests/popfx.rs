use bevy::prelude::*;
use bevy_popfx::{Layer, Pop, PopFx, PopFxPlugin, Recipe, Throw};

fn app(glow: u16, soft: u16) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin))
        .init_asset::<Mesh>()
        .init_asset::<Image>()
        .init_asset::<StandardMaterial>()
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(20),
        ))
        .add_plugins(PopFxPlugin {
            glow,
            soft,
            lights: 2,
        });
    app.world_mut().spawn(Camera3d::default());
    app.update();
    app
}

fn quads(app: &mut App) -> Vec<usize> {
    let handles: Vec<_> = app
        .world_mut()
        .query::<&Mesh3d>()
        .iter(app.world())
        .map(|m| m.0.clone())
        .collect();
    let meshes = app.world().resource::<Assets<Mesh>>();
    handles
        .iter()
        .map(|h| meshes.get(h).unwrap().count_vertices() / 4)
        .collect()
}

#[test]
fn every_effect_flies_then_dies_and_the_mesh_shrinks_back() {
    for what in Pop::ALL {
        let mut app = app(1024, 512);
        app.world_mut()
            .resource_mut::<PopFx>()
            .pop(what, Vec3::new(0.0, 0.0, -5.0));
        let n: usize = what.layers().iter().map(|(_, n)| *n as usize).sum();
        assert_eq!(app.world().resource::<PopFx>().live(), n, "{what:?}");
        app.update();
        for _ in 0..300 {
            app.update();
        }
        assert_eq!(app.world().resource::<PopFx>().live(), 0, "{what:?}");
        assert!(quads(&mut app).iter().all(|q| *q == 64), "{what:?}");
    }
}

#[test]
fn a_full_pool_takes_any_number_of_pops() {
    // Neither is a multiple of the step a mesh is trimmed in.
    let mut app = app(100, 70);
    for i in 0..200 {
        app.world_mut()
            .resource_mut::<PopFx>()
            .throw(Pop::Explosion, Throw::at(Vec3::X * i as f32).scaled(3.0));
        app.update();
    }
    assert!(app.world().resource::<PopFx>().live() <= 170);
    assert!(quads(&mut app).iter().all(|q| *q <= 128));
}

#[test]
fn nothing_is_thrown_at_nan() {
    let mut app = app(64, 64);
    let mut fx = app.world_mut().resource_mut::<PopFx>();
    fx.pop(Pop::Sparks, Vec3::NAN);
    fx.emit(
        &Recipe::BASE,
        true,
        5,
        Throw::at(Vec3::ZERO).toward(Vec3::NAN),
    );
    assert_eq!(fx.live(), 0);
}

#[test]
fn tuning_is_all_or_nothing() {
    let mut app = app(64, 64);
    let mut fx = app.world_mut().resource_mut::<PopFx>();
    fx.tune("sparks.speed=4,12; Smoke.grow=6").unwrap();
    assert_eq!(fx.recipe(Layer::Sparks).speed, (4.0, 12.0));
    assert_eq!(fx.recipe(Layer::Smoke).grow, 6.0);
    assert!(fx.tune("Sparks.speed=1,2;Nope.grow=1").is_err());
    assert_eq!(fx.recipe(Layer::Sparks).speed, (4.0, 12.0));
}

/// The pool, the sprites and the recipes are `crates/fx`'s, copied so this
/// crate stands on its own. Change them there, then `plugins/sync.sh`.
#[test]
fn the_copied_files_match_the_game() {
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let game = here.join("../../crates/fx/src");
    if !game.is_dir() {
        return;
    }
    for f in ["atlas.rs", "pool.rs", "recipe.rs", "v3.rs"] {
        let read = |p: std::path::PathBuf| std::fs::read(p).unwrap();
        assert!(
            read(here.join("src").join(f)) == read(game.join(f)),
            "{f} differs: run plugins/sync.sh"
        );
    }
}
