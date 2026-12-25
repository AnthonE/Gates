# Icon credits

The PNGs in this directory are rasterised from **game-icons.net**,
released under the **Creative Commons Attribution 3.0 Unported**
licence (CC BY 3.0). The licence requires that the original authors be
credited, which is what this file is for — it ships in the depot beside
the icons, and `crates/client/tests/ui.rs` fails if it stops shipping.

Icons made by:

- carl-olsen
- delapouite
- lorc
- sbed
- skoll

Available on https://game-icons.net

Licence: https://creativecommons.org/licenses/by/3.0/

**Item icons are finished, not rasterised.** `ci/finish_icons.py` paints
each item's silhouette below in colour, or — where `ci/icons/renders/`
holds one — replaces it with a render of the game's own 3D model. A
render is ours and owes nothing; the silhouette credit stays listed for
every item either way, because the painted ones are derived works of it.

**The weapon attachments' silhouettes are ours** (holosight, 8x zoom
scope, silencer, muzzle brake, muzzle boost, weapon lasersight, weapon
flashlight, extended magazine): drawn as plain shapes in
`ci/icons/masks/` and painted like the rest, so they owe nothing. The
ammunition kinds beside the base rounds (HV, incendiary, explosive, the
slug, the incendiary and handmade shells) are recoloured renders of the
game's own models, ours as well.

## What maps to what

| file | source icon |
|---|---|
| `animal_fat.png` | `lorc/meat` |
| `ash_mask.png` | `lorc/gas-mask` |
| `ash_suit.png` | `delapouite/hazmat-suit` |
| `auto_turret.png` | `lorc/sentry-gun` |
| `ceiling_light.png` | `delapouite/ceiling-light` |
| `large_battery.png` | `delapouite/car-battery` |
| `large_solar_panel.png` | `lorc/sun` |
| `root_combiner.png` | `delapouite/join` |
| `small_battery.png` | `sbed/battery-pack-alt` |
| `small_generator.png` | `delapouite/power-generator` |
| `splitter.png` | `delapouite/split-arrows` |
| `switch.png` | `lorc/lever` |
| `wire_tool.png` | `delapouite/wire-coil` |
| `backpack.png` | `delapouite/backpack` |
| `bandage.png` | `lorc/bandage-roll` |
| `bandana.png` | `delapouite/bandana` |
| `barbed_wooden_barricade.png` | `lorc/spiked-fence` |
| `bat.png` | `delapouite/baseball-bat` |
| `beancan_grenade.png` | `lorc/grenade` |
| `beenie_hat.png` | `delapouite/winter-hat` |
| `berries.png` | `delapouite/berries-bowl` |
| `blueprint.png` | `lorc/tied-scroll` |
| `bone_arrow.png` | `lorc/arrowhead` |
| `bone_fragments.png` | `lorc/crossed-bones` |
| `bone_helmet.png` | `lorc/horned-helm` |
| `boots.png` | `lorc/leather-boot` |
| `building_plan.png` | `delapouite/notebook` |
| `burlap_gloves.png` | `delapouite/gloves` |
| `burlap_hood.png` | `lorc/hood` |
| `burlap_shoes.png` | `delapouite/slippers` |
| `burlap_trousers.png` | `lorc/trousers` |
| `burlap_tunic.png` | `lorc/leather-vest` |
| `cactus_flesh.png` | `delapouite/cactus` |
| `camp_fire.png` | `lorc/campfire` |
| `charcoal.png` | `delapouite/coal-pile` |
| `charcoal_tonic.png` | `lorc/standing-potion` |
| `cloth.png` | `delapouite/rolled-cloth` |
| `code_lock.png` | `delapouite/dial-padlock` |
| `coffee_can_helmet.png` | `lorc/visored-helm` |
| `cooked_meat.png` | `lorc/chicken-leg` |
| `cooling_tea.png` | `delapouite/coffee-cup` |
| `corn.png` | `delapouite/corn` |
| `corn_seed.png` | `delapouite/plant-seed` |
| `crossbow.png` | `carl-olsen/crossbow` |
| `electric_fuse.png` | `delapouite/electrical-resistance` |
| `empty_propane_tank.png` | `delapouite/fire-extinguisher` |
| `fire_arrow.png` | `lorc/flaming-arrow` |
| `full_waterskin.png` | `delapouite/water-flask` |
| `salt_waterskin.png` | `delapouite/water-flask`, by `full_waterskin.png` (`ci/icons/water_vessels.py` salts it) |
| `furnace.png` | `delapouite/furnace` |
| `garage_door.png` | `delapouite/home-garage` |
| `gears.png` | `lorc/gears` |
| `glass_window.png` | `delapouite/window` |
| `gunpowder.png` | `lorc/powder` |
| `hammer.png` | `lorc/claw-hammer` |
| `hazmat_suit.png` | `delapouite/hazmat-suit` |
| `healing_tea.png` | `delapouite/herbs-bundle` |
| `hearth.png` | `delapouite/fireplace` |
| `hemp_seed.png` | `delapouite/sesame` |
| `hide_boots.png` | `delapouite/fur-boot` |
| `hide_hood.png` | `lorc/hood` |
| `hide_pants.png` | `delapouite/leg-armor` |
| `hide_poncho.png` | `delapouite/poncho` |
| `hide_vest.png` | `lorc/leather-vest` |
| `high_velocity_arrow.png` | `lorc/supersonic-arrow` |
| `hoodie.png` | `delapouite/hoodie` |
| `hunting_bow.png` | `delapouite/bow-arrow` |
| `improvised_balaclava.png` | `delapouite/robber-mask` |
| `jacket.png` | `delapouite/pirate-coat` |
| `junk.png` | `delapouite/hexagonal-nut` |
| `key_lock.png` | `lorc/padlock` |
| `large_box.png` | `delapouite/cargo-crate` |
| `leather.png` | `delapouite/animal-hide` |
| `leather_gloves.png` | `delapouite/winter-gloves` |
| `longsword.png` | `lorc/broadsword` |
| `low_grade_fuel.png` | `delapouite/jerrycan` |
| `mace.png` | `lorc/spiked-mace` |
| `map_bed.png` | `delapouite/sleeping-bag` |
| `map_death.png` | `lorc/skull-mask` |
| `map_hearth.png` | `delapouite/fireplace` |
| `map_heli.png` | `delapouite/helicopter` |
| `map_site.png` | `delapouite/hut` |
| `medical_syringe.png` | `lorc/syringe` |
| `medkit.png` | `delapouite/first-aid-kit` |
| `metal_arrow.png` | `lorc/broadhead-arrow` |
| `metal_blade.png` | `lorc/plain-dagger` |
| `metal_door.png` | `delapouite/closed-doors` |
| `metal_fragments.png` | `lorc/metal-bar` |
| `metal_hatchet.png` | `delapouite/sharp-axe` |
| `metal_ore.png` | `delapouite/gold-nuggets` |
| `metal_pickaxe.png` | `delapouite/war-pick` |
| `metal_pipe.png` | `delapouite/pipes` |
| `metal_spear.png` | `lorc/barbed-spear` |
| `metal_spring.png` | `delapouite/spring` |
| `metal_window_bars.png` | `delapouite/window-bars` |
| `mushrooms.png` | `delapouite/mushrooms` |
| `pants.png` | `lorc/trousers` |
| `pistol_round.png` | `delapouite/heavy-bullets` |
| `planter_box.png` | `lorc/sprout` |
| `raw_meat.png` | `delapouite/steak` |
| `recycler.png` | `lorc/recycle` |
| `research_table.png` | `lorc/scroll-unfurled` |
| `revolver.png` | `delapouite/revolver` |
| `rifle_body.png` | `skoll/ak47` |
| `road_signs.png` | `delapouite/stop-sign` |
| `roadsign_vest.png` | `lorc/armor-vest` |
| `rope.png` | `delapouite/rope-coil` |
| `salvaged_axe.png` | `lorc/battle-axe` |
| `salvaged_cleaver.png` | `lorc/meat-cleaver` |
| `salvaged_hammer.png` | `lorc/flat-hammer` |
| `salvaged_icepick.png` | `lorc/mining` |
| `salvaged_sword.png` | `lorc/broad-dagger` |
| `satchel_charge.png` | `delapouite/dynamite` |
| `semi_automatic_body.png` | `skoll/mp5` |
| `sewing_kit.png` | `delapouite/yarn` |
| `sheet_metal.png` | `delapouite/metal-plate` |
| `sleeping_bag.png` | `delapouite/sleeping-bag` |
| `small_box.png` | `delapouite/wooden-crate` |
| `smg_body.png` | `skoll/thompson-m1928` |
| `snow_jacket.png` | `delapouite/sleeveless-jacket` |
| `stone.png` | `delapouite/stone-pile` |
| `stone_hatchet.png` | `delapouite/hatchet` |
| `stone_pickaxe.png` | `delapouite/war-pick` |
| `stone_spear.png` | `lorc/stone-spear` |
| `strong_warming_tea.png` | `lorc/teapot` |
| `sulfur.png` | `delapouite/powder-bag` |
| `sulfur_ore.png` | `lorc/crystal-cluster` |
| `tank_top.png` | `delapouite/tank-top` |
| `tarp.png` | `delapouite/camping-tent` |
| `tech_trash.png` | `lorc/circuitry` |
| `torch.png` | `delapouite/torch` |
| `ui_clock.png` | `lorc/stopwatch` |
| `ui_lock.png` | `lorc/padlock` |
| `ui_pin.png` | `delapouite/position-marker` |
| `ui_respawn.png` | `delapouite/clockwise-rotation` |
| `ui_star.png` | `delapouite/round-star` |
| `vending_machine.png` | `delapouite/vending-machine` |
| `verb_demolish.png` | `lorc/demolish` |
| `verb_pick_up.png` | `lorc/grab` |
| `verb_repair.png` | `lorc/auto-repair` |
| `verb_rotate.png` | `delapouite/clockwise-rotation` |
| `verb_upgrade.png` | `delapouite/upgrade` |
| `vital_food.png` | `delapouite/hot-meal` |
| `vital_hp.png` | `sbed/health-normal` |
| `vital_water.png` | `sbed/water-drop` |
| `warding_tea.png` | `delapouite/teapot-leaves` |
| `warming_tea.png` | `lorc/coffee-mug` |
| `waterskin.png` | `delapouite/water-flask` |
| `wood.png` | `delapouite/wood-pile` |
| `wood_shutters.png` | `delapouite/closed-doors` |
| `wooden_arrow.png` | `lorc/arrowhead` |
| `wooden_barricade.png` | `delapouite/palisade` |
| `wooden_door.png` | `delapouite/door` |
| `wooden_double_door.png`, `sheet_metal_double_door.png` | renders of the game's own doors (ours) |
| `wooden_floor_spikes.png` | `delapouite/spiky-pit` |
| `wooden_ladder.png` | a render of the game's own ladder (ours) |
| `wooden_spear.png` | `lorc/spears` |
| `workbench.png` | `lorc/hammer-nails` |
| `workbench_2.png` | `lorc/anvil-impact` |
| `workbench_3.png` | `lorc/gear-hammer` |

## Not from game-icons.net

Ours, authored in `ci/icons/` and rasterised by the same script. **No
attribution is owed for these and the CC BY notice above does not cover
them** — they are listed so the line between what the licence covers and
what it does not is written down rather than inferred from a table.

Each is here because the archive has no icon for the thing, not because
the archive was unreachable — that was true for one day and is not any
more (`ci/bake_icons.py` fetches from GitHub).

| file | source |
|---|---|
| `abyss_rug.png` | `ci/icons/abyss_rug.py` (ours) |
| `blue_keycard.png` | `ci/icons/keycards.py` (ours) |
| `full_water_jug.png` | `ci/icons/water_vessels.py` (ours) |
| `burnt_meat.png` | `ci/icons/burnt_meat.svg` (ours) |
| `grade_metal.png` | `ci/icons/grade_icons.py` (ours) |
| `grade_stone.png` | `ci/icons/grade_icons.py` (ours) |
| `grade_wood.png` | `ci/icons/grade_icons.py` (ours) |
| `green_keycard.png` | `ci/icons/keycards.py` (ours) |
| `map_coffer.png` | `ci/icons/map_coffer.svg` (ours) |
| `map_drop.png` | `ci/icons/map_drop.svg` (ours) |
| `map_plane.png` | `ci/icons/map_plane.svg` (ours) |
| `map_player.png` | `ci/icons/map_player.svg` (ours) |
| `map_shop.png` | `ci/icons/map_shop.svg` (ours) |
| `map_star.png` | `ci/icons/map_star.svg` (ours) |
| `red_keycard.png` | `ci/icons/keycards.py` (ours) |
| `shape_doorway.png` | `ci/icons/shape_doorway.svg` (ours) |
| `shape_floor.png` | `ci/icons/shape_floor.svg` (ours) |
| `shape_floor_frame.png` | `ci/icons/shape_floor_frame.svg` (ours) |
| `shape_foundation.png` | `ci/icons/shape_foundation.svg` (ours) |
| `shape_foundation_steps.png` | `ci/icons/shape_foundation_steps.svg` (ours) |
| `shape_half_wall.png` | `ci/icons/shape_half_wall.svg` (ours) |
| `shape_low_wall.png` | `ci/icons/shape_low_wall.svg` (ours) |
| `shape_ramp.png` | `ci/icons/shape_ramp.svg` (ours) |
| `shape_roof.png` | `ci/icons/shape_roof.svg` (ours) |
| `shape_stairs.png` | `ci/icons/shape_stairs.svg` (ours) |
| `shape_stairs_l.png` | `ci/icons/shape_stairs_l.svg` (ours) |
| `shape_stairs_spiral.png` | `ci/icons/shape_stairs_spiral.svg` (ours) |
| `shape_stairs_tri_spiral.png` | `ci/icons/shape_stairs_tri_spiral.svg` (ours) |
| `shape_stairs_u.png` | `ci/icons/shape_stairs_u.svg` (ours) |
| `shape_tri_floor.png` | `ci/icons/shape_tri_floor.svg` (ours) |
| `shape_tri_floor_frame.png` | `ci/icons/shape_tri_floor_frame.svg` (ours) |
| `shape_tri_foundation.png` | `ci/icons/shape_tri_foundation.svg` (ours) |
| `shape_tri_roof.png` | `ci/icons/shape_tri_roof.svg` (ours) |
| `shape_wall.png` | `ci/icons/shape_wall.svg` (ours) |
| `shape_wall_frame.png` | `ci/icons/shape_wall_frame.svg` (ours) |
| `shape_window.png` | `ci/icons/shape_window.svg` (ours) |
| `water_jug.png` | `ci/icons/water_vessels.py` (ours) |
| `water_catcher.png` | `ci/icons/water_catcher.py` (ours) |
| `potato.png` | `ci/icons/crops.py` (ours) |
| `potato_seed.png` | `ci/icons/crops.py` (ours) |
| `pumpkin.png` | `ci/icons/crops.py` (ours) |
| `pumpkin_seed.png` | `ci/icons/crops.py` (ours) |
| `berry_seed.png` | `ci/icons/crops.py` (ours) |
| `humming_blade.png` | `lorc/broadsword`, the longsword's recoloured |
| `still_helm.png` | `lorc/visored-helm`, the coffee can's recoloured |
| `signal_can.png` | `ci/icons/signal_can.py` (ours) |
| `f1_grenade.png` | the kit's own model (`render/heldkit.rs`), photographed (ours) |
| `bright_draught.png` | `lorc/standing-potion`, the tonic's recoloured |
| `warm_cell.png` | `ci/icons/strange_gear.py` (ours) |
