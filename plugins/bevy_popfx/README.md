# bevy_popfx

Explosions, sparks, smoke and splashes for Bevy, in one line.

![Sparks, an explosion, magic and a pickup, drawn on WebGL2](effects.jpg)

```rust
use bevy::prelude::*;
use bevy_popfx::{Pop, PopFx, PopFxPlugin, Throw};

App::new().add_plugins((DefaultPlugins, PopFxPlugin::default()));

fn shot(mut fx: ResMut<PopFx>) {
    fx.pop(Pop::Explosion, Vec3::new(0.0, 0.0, -5.0));

    // Off a wall, gold, twice the size:
    fx.throw(Pop::Pickup, Throw::at(Vec3::Y).toward(Vec3::X).tinted(Color::srgb(1.0, 0.8, 0.2)).scaled(2.0));
}
```

- **Runs in every browser Bevy does.** No compute shaders, so WebGL2 is fine.
- **Two draw calls**, however much is going on. Nothing is uploaded while nothing flies.
- **No files to ship.** The sprites are drawn in code when the app starts.
- **Reads as light without bloom.**

Twelve effects: `Sparks`, `Dust`, `Plume`, `Muzzle`, `Explosion`, `Splash`,
`Blood`, `Leaves`, `Pickup`, `Magic`, `Fire`, `Smoke`. `Fire` and `Smoke` are
one lick and one wisp: throw one every few frames for something that burns.

## Sizes

Everything is life-size in metres, for a camera at head height. If yours
stands further back, set `fx.scale = 2.0` once.

Throw the big ones (`Explosion`, `Magic`, `Pickup`, `Smoke`) at the middle of
the thing, not at its feet: a sprite is cut in a straight line where it meets
the floor.

## Tune it while the game runs

```rust
fx.tune("Sparks.speed=4,12; Smoke.grow=6; Flash.c0=7,2,9,1")?;
```

Layer names are `Layer`'s, keys are `Recipe`'s fields. Hook it to a text box
and try looks without a rebuild.

## Your own

```rust
let snow = Recipe { cell: cell::SPECK, speed: (0.2, 0.5), gravity: 0.6, life: (3.0, 5.0), ..Recipe::BASE };
fx.emit(&snow, false, 20, Throw::at(Vec3::Y * 4.0).toward(Vec3::NEG_Y));
```

`true` for light (additive), `false` for matter (lit and blended).

## When to use something else

It is for bursts in a 3D game. The particles are moved on the CPU, in a pool
of 1,024 glowing and 512 soft by default. For a hundred thousand at once on
WebGPU or the desktop, use [bevy_hanabi](https://github.com/djeedai/bevy_hanabi).

Bevy 0.20. MIT. From [Gates](https://github.com/AnthonE/Gates), which draws
its own effects with the same pool, sprites and recipes.
