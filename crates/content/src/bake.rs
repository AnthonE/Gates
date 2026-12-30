//! Bake: the validated content set → the pure fixed-capacity tables the
//! sim consumes (`sim_core::gather::GatherContent`). This is the one
//! bridge across CLAUDE.md wall 7 — data crosses, code never does. Item
//! indices are the rank of the item id in sorted order: canonical for a
//! given set, and the set itself is pinned by the content hash.
//!
//! Boot path only: allocation and `String` errors are fine here; nothing
//! in this module runs on the sim thread.

use crate::schema::{
    Ammo, Armor, CookStation, DeployArchetype, DeployMatter, Material, NodeArchetype, Placement,
    Shape, Station, Weapon, WeaponKind,
};
use crate::Content;
use sim_core::backpack::BackpackContent;
use sim_core::build::{
    BuildContent, PieceDef, MAT_METAL, MAT_STONE, MAT_TWIG, MAT_WOOD, SHAPE_DOORWAY, SHAPE_FLOOR,
    SHAPE_FLOOR_FRAME, SHAPE_FOUNDATION, SHAPE_FRAME, SHAPE_ROOF, SHAPE_STAIRS, SHAPE_TRI_FLOOR,
    SHAPE_TRI_FOUNDATION, SHAPE_TRI_ROOF, SHAPE_WALL, SHAPE_WINDOW,
};
use sim_core::combat::{
    AmmoDef, ArmorDef, CombatContent, HurlDef, MeleeDef, RangedDef, ThrowDef, NO_MAG, WEAR_NONE,
};
use sim_core::craft::{
    CraftContent, RecipeDef, STATION_FURNACE, STATION_NONE, STATION_WORKBENCH1, STATION_WORKBENCH2,
    STATION_WORKBENCH3,
};
use sim_core::deploy::{
    DeployContent, DeployDef, ARCH_BAG, ARCH_BOX, ARCH_DOOR, ARCH_FIRE, ARCH_FURNACE,
    ARCH_GARAGE_DOOR, ARCH_HEARTH, ARCH_LOCK, ARCH_RECYCLER, ARCH_RESEARCH, ARCH_WINDOW_BARS,
    ARCH_WORKBENCH, ARCH_WORKBENCH2, ARCH_WORKBENCH3, MATTER_CLOTH, MATTER_METAL, MATTER_STONE,
    MATTER_WOOD, PLACE_ANY, PLACE_DOOR, PLACE_DOORWAY, PLACE_FOUNDATION, PLACE_FRAME, PLACE_GROUND,
    PLACE_WINDOW,
};
use sim_core::gather::ItemStack;
use sim_core::gather::{GatherContent, NodeDef, MAX_TOOLS_PER_NODE, NO_ITEM};
use sim_core::inventory::SpawnKit;
use sim_core::limits::MAX_SPAWN_KIT;
use sim_core::limits::{
    ARROW_STEP_MM, HEARTH_STOCK_ROWS, MAX_ARROW_SUBSTEPS, MAX_BULLETS_PER_OWNER,
    MAX_BULLET_SUBSTEPS, MAX_COOK_ROWS, MAX_DEPLOY_COSTS, MAX_DEPLOY_DEFS, MAX_HITSCAN_SAMPLES,
    MAX_ITEM_DEFS, MAX_LOOT_ENTRIES, MAX_LOOT_GUARANTEED, MAX_LOOT_ROLLS, MAX_LOOT_TABLES,
    MAX_MAGS, MAX_PIECE_COSTS, MAX_PIECE_DEFS, MAX_RECIPES, MAX_RECIPE_INPUTS, MAX_RESEARCH_ROWS,
    MAX_SKINS, MAX_WEAPON_AMMO, TICK_HZ, WEAR_SLOTS,
};
use sim_core::loot::{
    LootContent, LootEntryDef, LootTableDef, LOOT_BARREL, LOOT_CACHE, LOOT_CRATE,
};
use sim_core::mob::{
    ButcherRow, FelTier, MobContent, MobDef, FEL_TIERS, GUARD_LOOT_ROWS, MAX_BUTCHER_TOOLS,
    MOB_LOOT_ROWS, MOB_PIG, MOB_WOLF,
};
use sim_core::oven::{CookContent, CookRow};
use sim_core::research::{ResearchContent, ResearchRow, NO_RECIPE};
use sim_core::skin::{SkinContent, SkinDef};
use sim_core::survival::{ConsumableDef, SurvivalContent, TICKS_PER_MIN};

/// Container name → baked `loot::LOOT_*` index, for exactly the containers
/// the sim owns an open verb for: a barrel is smashed (`gather::smash`) and
/// a crate or a cache is opened (`worldcont::open`, world containers v0,
/// 2026-08-14). One authority on purpose — `bake_loot` resolves through it
/// and `validate`'s reachability set widens by it — so "which containers a
/// verb opens" cannot drift between the two the way a hand-kept list would
/// (the CLAUDE.md mirror trap). `ci/haven_prize.mjs` greps this match for
/// the literal `"<container>" => LOOT_*` arms, so keep them spelled bare.
pub fn container_index(name: &str) -> Option<usize> {
    Some(match name {
        "barrel" => LOOT_BARREL,
        "crate" => LOOT_CRATE,
        "cache" => LOOT_CACHE,
        "green" => sim_core::loot::LOOT_GREEN,
        "blue" => sim_core::loot::LOOT_BLUE,
        "elite" => sim_core::loot::LOOT_ELITE,
        "oil_barrel" => sim_core::loot::LOOT_OIL_BARREL,
        "roadsign" => sim_core::loot::LOOT_ROADSIGN,
        "food" => sim_core::loot::LOOT_FOOD,
        "vault" => sim_core::loot::LOOT_VAULT,
        "supply" => sim_core::loot::LOOT_SUPPLY,
        "star" => sim_core::loot::LOOT_STAR,
        _ => return None,
    })
}

/// Gatherable index (`sim_core::gather::node_index`) of each archetype.
fn species_of(id: &str) -> Result<u8, String> {
    use sim_core::mob::{MOB_CARRIER, MOB_LURCHER, MOB_STAG, MOB_STRAY, MOB_WARDEN};
    Ok(match id {
        "mob.pig" => MOB_PIG,
        "mob.wolf" => MOB_WOLF,
        "mob.stag" => MOB_STAG,
        "mob.stray" => MOB_STRAY,
        "mob.carrier" => MOB_CARRIER,
        "mob.lurcher" => MOB_LURCHER,
        "mob.warden" => MOB_WARDEN,
        other => {
            return Err(format!(
                "bake: mobs names species `{other}`, which the sim has no roster kind for"
            ))
        }
    })
}

fn node_slot(a: NodeArchetype) -> usize {
    let o = match a {
        NodeArchetype::Stump => return sim_core::gather::STUMP_NODE,
        NodeArchetype::Tree => sim_core::terrain::Occupant::Tree,
        NodeArchetype::StoneNode => sim_core::terrain::Occupant::StoneNode,
        NodeArchetype::MetalNode => sim_core::terrain::Occupant::MetalNode,
        NodeArchetype::SulfurNode => sim_core::terrain::Occupant::SulfurNode,
        NodeArchetype::BerryBush => sim_core::terrain::Occupant::BerryBush,
        NodeArchetype::Hemp => sim_core::terrain::Occupant::Hemp,
        NodeArchetype::StonePile => sim_core::terrain::Occupant::StonePile,
        NodeArchetype::WoodPile => sim_core::terrain::Occupant::WoodPile,
        NodeArchetype::MetalPile => sim_core::terrain::Occupant::MetalPile,
        NodeArchetype::SulfurPile => sim_core::terrain::Occupant::SulfurPile,
        NodeArchetype::MushroomPatch => sim_core::terrain::Occupant::MushroomPatch,
        NodeArchetype::Cactus => sim_core::terrain::Occupant::Cactus,
        NodeArchetype::WildCorn => sim_core::terrain::Occupant::WildCorn,
        NodeArchetype::WildPumpkin => sim_core::terrain::Occupant::WildPumpkin,
    };
    sim_core::gather::node_index(o).expect("every archetype is a gather node")
}

/// The unlock that opens extraction: the work whose floor it is, is the
/// exchange (`sim_core::works::extract`).
pub const EXTRACT_UNLOCK: &str = "unlock.extraction";
/// The coin that leaves through it.
pub const EXTRACT_COIN: &str = "item.junk";
/// The longest work name and unlock display name the wire carries
/// (`protocol::WORK_NAME_BYTES`, `UNLOCK_NAME_BYTES`): past either, the
/// work's row is refused there and no client ever hears of it.
pub const WORK_NAME_BYTES: usize = 20;
pub const UNLOCK_NAME_BYTES: usize = 16;

/// The fel tier a bred brain starts driving in when its row does not say
/// (`mobs.toml` `genome_tier`): act II's wolves are bred, wipe day's are not.
pub const GENOME_TIER_DEFAULT: u32 = 1;

impl Content {
    /// Rank of `id` among all item ids, sorted — the sim-side item index.
    /// The wire slice will ship this same mapping in the join bundle.
    /// The id at a baked index — [`Self::item_index`] backwards.
    fn item_id(&self, index: u16) -> &str {
        self.items
            .iter()
            .find(|i| self.item_index(&i.id) == Some(index))
            .map_or("?", |i| i.id.as_str())
    }

    pub fn item_index(&self, id: &str) -> Option<u16> {
        let mut rank = 0u16;
        let mut found = false;
        for item in &self.items {
            if item.id.as_str() < id {
                rank += 1;
            } else if item.id == id {
                found = true;
            }
        }
        found.then_some(rank)
    }

    /// The gather tables. Refuses sets the sim's fixed capacities can't
    /// hold — a refused bake is a refused boot, same as failed validation.
    pub fn bake_gather(&self) -> Result<GatherContent, String> {
        if self.items.len() > MAX_ITEM_DEFS {
            return Err(format!(
                "bake: {} items exceed the sim's {MAX_ITEM_DEFS}-def table",
                self.items.len()
            ));
        }
        let mut gc = GatherContent::EMPTY;
        gc.item_count = self.items.len() as u16;
        for item in &self.items {
            let idx = self.item_index(&item.id).expect("own id") as usize;
            gc.stack_max[idx] = u16::try_from(item.stack)
                .map_err(|_| format!("bake: `{}` stack {} overflows u16", item.id, item.stack))?;
            gc.cond_max[idx] = u16::try_from(item.condition_max).map_err(|_| {
                format!(
                    "bake: `{}` condition_max {} overflows u16 hundredths",
                    item.id, item.condition_max
                )
            })?;
            gc.light_burn[idx] = u16::try_from(item.light_burn).map_err(|_| {
                format!(
                    "bake: `{}` light_burn {} overflows u16 hundredths/min",
                    item.id, item.light_burn
                )
            })?;
            // Data the stack's `cond` carries: the walls' ceiling for it.
            gc.cond_cap[idx] = match item.cond_carries {
                None => 0,
                Some(crate::schema::CondCarries::Genes) => sim_core::farm::GENOME_VALUES as u16,
                Some(crate::schema::CondCarries::Target) => MAX_ITEM_DEFS as u16,
            };
        }
        for g in &self.gatherables {
            let slot = node_slot(g.archetype);
            if gc.nodes[slot].output != NO_ITEM {
                return Err(format!(
                    "bake: duplicate gatherable for {:?} (`{}`)",
                    g.archetype, g.id
                ));
            }
            let mut def = NodeDef {
                output: self
                    .item_index(&g.output)
                    .ok_or_else(|| format!("bake: `{}` output missing", g.id))?,
                hits: u16::try_from(g.hits)
                    .map_err(|_| format!("bake: `{}` hits overflow u16", g.id))?,
                hand_yield: 0,
                weak_pct: u16::try_from(g.weak_spot_bonus_pct)
                    .map_err(|_| format!("bake: `{}` weak-spot bonus overflows u16", g.id))?,
                finish_pct: u16::try_from(g.finish_bonus_pct)
                    .map_err(|_| format!("bake: `{}` finish bonus overflows u16", g.id))?,
                tools: [(NO_ITEM, 0); MAX_TOOLS_PER_NODE],
                wear: [(NO_ITEM, 0); MAX_TOOLS_PER_NODE],
                swings: [(NO_ITEM, 0); MAX_TOOLS_PER_NODE],
                secondary: match &g.secondary {
                    None => (NO_ITEM, 0),
                    Some(s) => (
                        self.item_index(&s.output)
                            .ok_or_else(|| format!("bake: `{}` secondary output missing", g.id))?,
                        u16::try_from(s.per_hit).map_err(|_| {
                            format!("bake: `{}` secondary per_hit overflows u16", g.id)
                        })?,
                    ),
                },
            };
            let mut tool_n = 0usize;
            for (tool, per_hit) in &g.yield_per_hit {
                let per = u16::try_from(*per_hit)
                    .map_err(|_| format!("bake: `{}` yield for `{tool}` overflows u16", g.id))?;
                if tool == "hand" {
                    def.hand_yield = per;
                    continue;
                }
                if tool_n == MAX_TOOLS_PER_NODE {
                    return Err(format!(
                        "bake: `{}` has more than {MAX_TOOLS_PER_NODE} tool rows",
                        g.id
                    ));
                }
                let idx = self
                    .item_index(tool)
                    .ok_or_else(|| format!("bake: `{}` tool `{tool}` missing", g.id))?;
                def.tools[tool_n] = (idx, per);
                tool_n += 1;
            }
            // The wear table, resolved to item indices exactly as the
            // tool rows are. `validate` (V2–V6) has already refused a
            // `hand` row, a zero loss, an orphan tool and a tool with no
            // condition; what this adds is the width refusal and the
            // capacity one — the same posture as the tool loop above.
            for (wear_n, (tool, loss)) in g.condition_loss.iter().enumerate() {
                let per = u16::try_from(*loss).map_err(|_| {
                    format!("bake: `{}` condition_loss for `{tool}` overflows u16", g.id)
                })?;
                if wear_n == MAX_TOOLS_PER_NODE {
                    return Err(format!(
                        "bake: `{}` has more than {MAX_TOOLS_PER_NODE} condition_loss rows",
                        g.id
                    ));
                }
                let idx = self
                    .item_index(tool)
                    .ok_or_else(|| format!("bake: `{}` wear tool `{tool}` missing", g.id))?;
                def.wear[wear_n] = (idx, per);
            }
            // `validate` holds every row to a tool this node pays, so the
            // tool loop's capacity check already covers this one.
            for (n, (tool, swings)) in g.swings.iter().enumerate() {
                let idx = self
                    .item_index(tool)
                    .ok_or_else(|| format!("bake: `{}` swings tool `{tool}` missing", g.id))?;
                let swings = u16::try_from(*swings)
                    .map_err(|_| format!("bake: `{}` swings for `{tool}` overflow u16", g.id))?;
                def.swings[n] = (idx, swings);
            }
            gc.nodes[slot] = def;
        }
        Ok(gc)
    }

    /// Rank of `id` among all recipes — the wire-side recipe index:
    /// **blueprint recipes first**, then the rest, each run sorted by id.
    /// A player's blueprint mask (`Player::known`) is a bit per recipe
    /// index and only a blueprint recipe is ever asked of it, so ranking
    /// them first is what lets the table outgrow the mask
    /// (`limits::KNOWN_MASK_BITS`) while every blueprint still has its bit.
    pub fn recipe_index(&self, id: &str) -> Option<u16> {
        fn key(r: &crate::schema::Recipe) -> (bool, &str) {
            (!r.blueprint, r.id.as_str())
        }
        let mine = key(self.recipes.iter().find(|r| r.id == id)?);
        Some(self.recipes.iter().filter(|r| key(r) < mine).count() as u16)
    }

    /// The craft table. Refuses sets the sim's fixed capacities — or the
    /// wire's field widths (seconds u16, output count u8) — can't hold.
    pub fn bake_craft(&self) -> Result<CraftContent, String> {
        if self.recipes.len() > MAX_RECIPES {
            return Err(format!(
                "bake: {} recipes exceed the sim's {MAX_RECIPES}-row table",
                self.recipes.len()
            ));
        }
        let mut cc = CraftContent::EMPTY;
        cc.recipe_count = self.recipes.len() as u16;
        for r in &self.recipes {
            let idx = self.recipe_index(&r.id).expect("own id resolves") as usize;
            if r.blueprint && idx >= sim_core::limits::KNOWN_MASK_BITS {
                return Err(format!(
                    "bake: blueprint recipe `{}` ranks {idx}, past the {}-bit blueprint mask",
                    r.id,
                    sim_core::limits::KNOWN_MASK_BITS
                ));
            }
            if r.seconds == 0 || r.seconds > u16::MAX as u32 {
                return Err(format!(
                    "bake: `{}` seconds {} outside 1..=65535",
                    r.id, r.seconds
                ));
            }
            if r.count == 0 || r.count > u8::MAX as u32 {
                return Err(format!(
                    "bake: `{}` output count {} outside 1..=255",
                    r.id, r.count
                ));
            }
            if r.inputs.len() > MAX_RECIPE_INPUTS {
                return Err(format!(
                    "bake: `{}` has more than {MAX_RECIPE_INPUTS} inputs",
                    r.id
                ));
            }
            let unlock = match &r.unlock {
                None => sim_core::works::NO_UNLOCK,
                Some(u) => self.unlock_code(u).ok_or_else(|| {
                    format!("bake: `{}` needs `{u}`, which no work unlocks", r.id)
                })?,
            };
            let mut def = RecipeDef {
                blueprint: r.blueprint,
                unlock,
                output: self
                    .item_index(&r.output)
                    .ok_or_else(|| format!("bake: `{}` output missing", r.id))?,
                out_count: r.count as u16,
                ticks: r.seconds * TICK_HZ,
                station: station_code(r.station),
                n_inputs: r.inputs.len() as u8,
                inputs: [(0, 0); MAX_RECIPE_INPUTS],
            };
            for (n, input) in r.inputs.iter().enumerate() {
                let item = self
                    .item_index(&input.item)
                    .ok_or_else(|| format!("bake: `{}` input `{}` missing", r.id, input.item))?;
                let count = u16::try_from(input.count).map_err(|_| {
                    format!(
                        "bake: `{}` input `{}` count overflows u16",
                        r.id, input.item
                    )
                })?;
                def.inputs[n] = (item, count);
            }
            cc.recipes[idx] = def;
        }
        // `bake_building`'s posture: validated to 1..=100 already, refused
        // here anyway for a fixture that never ran the validator.
        cc.repair_pct = u16::try_from(self.balance.globals.item_repair_cost_pct)
            .ok()
            .filter(|&p| p <= 100)
            .ok_or_else(|| {
                format!(
                    "bake: item_repair_cost_pct {} is past 100",
                    self.balance.globals.item_repair_cost_pct
                )
            })?;
        let mut rows = cc.charges.iter_mut();
        for i in &self.items {
            let Some(cell) = &i.charged_by else { continue };
            let row = rows.next().ok_or_else(|| {
                format!(
                    "bake: `{}` is one charged item past the sim's {}",
                    i.id,
                    sim_core::limits::MAX_CHARGED
                )
            })?;
            *row = sim_core::craft::ChargeDef {
                gear: self.item_index(&i.id).expect("own id resolves"),
                cell: self
                    .item_index(cell)
                    .ok_or_else(|| format!("bake: `{}` charged by unknown `{cell}`", i.id))?,
                points: u16::try_from(i.condition_max * i.charge_pct / 100)
                    .ok()
                    .filter(|&p| p > 0)
                    .ok_or_else(|| format!("bake: `{}` charge_pct {}", i.id, i.charge_pct))?,
            };
        }
        Ok(cc)
    }

    /// Rank of `id` among all building-piece ids, sorted — the wire-side
    /// piece row (same canonical mapping as `item_index`).
    pub fn piece_index(&self, id: &str) -> Option<u16> {
        let mut rank = 0u16;
        let mut found = false;
        for p in &self.pieces {
            if p.id.as_str() < id {
                rank += 1;
            } else if p.id == id {
                found = true;
            }
        }
        found.then_some(rank)
    }

    /// The build table. Refuses sets the sim's fixed capacities — or the
    /// wire's field widths (hp u16) — can't hold.
    pub fn bake_building(&self) -> Result<BuildContent, String> {
        if self.pieces.len() > MAX_PIECE_DEFS {
            return Err(format!(
                "bake: {} building pieces exceed the sim's {MAX_PIECE_DEFS}-row table",
                self.pieces.len()
            ));
        }
        let mut bc = BuildContent::EMPTY;
        bc.piece_count = self.pieces.len() as u16;
        for p in &self.pieces {
            let idx = self.piece_index(&p.id).expect("own id resolves") as usize;
            if p.cost.len() > MAX_PIECE_COSTS {
                return Err(format!(
                    "bake: `{}` has more than {MAX_PIECE_COSTS} cost rows",
                    p.id
                ));
            }
            let mut def = PieceDef {
                shape: match p.shape {
                    Shape::Foundation => SHAPE_FOUNDATION,
                    Shape::Wall => SHAPE_WALL,
                    Shape::Doorway => SHAPE_DOORWAY,
                    Shape::Floor => SHAPE_FLOOR,
                    Shape::Stairs => SHAPE_STAIRS,
                    Shape::Roof => SHAPE_ROOF,
                    Shape::Window => SHAPE_WINDOW,
                    Shape::WallFrame => SHAPE_FRAME,
                    Shape::TriFoundation => SHAPE_TRI_FOUNDATION,
                    Shape::TriFloor => SHAPE_TRI_FLOOR,
                    Shape::TriRoof => SHAPE_TRI_ROOF,
                    Shape::FloorFrame => SHAPE_FLOOR_FRAME,
                    Shape::HalfWall => sim_core::build::SHAPE_HALF_WALL,
                    Shape::LowWall => sim_core::build::SHAPE_LOW_WALL,
                    Shape::FoundationSteps => sim_core::build::SHAPE_FOUNDATION_STEPS,
                    Shape::Ramp => sim_core::build::SHAPE_RAMP,
                    Shape::StairsL => sim_core::build::SHAPE_STAIRS_L,
                    Shape::StairsU => sim_core::build::SHAPE_STAIRS_U,
                    Shape::StairsSpiral => sim_core::build::SHAPE_STAIRS_SPIRAL,
                    Shape::StairsTriSpiral => sim_core::build::SHAPE_STAIRS_TRI_SPIRAL,
                    Shape::TriFloorFrame => sim_core::build::SHAPE_TRI_FLOOR_FRAME,
                },
                material: match p.material {
                    Material::Twig => MAT_TWIG,
                    Material::Wood => MAT_WOOD,
                    Material::Stone => MAT_STONE,
                    Material::Metal => MAT_METAL,
                },
                hp: u16::try_from(p.hp)
                    .map_err(|_| format!("bake: `{}` hp {} overflows u16", p.id, p.hp))?,
                n_costs: p.cost.len() as u8,
                costs: [(0, 0); MAX_PIECE_COSTS],
            };
            if def.hp == 0 {
                return Err(format!("bake: `{}` hp 0 is the inert sentinel", p.id));
            }
            for (n, cost) in p.cost.iter().enumerate() {
                let item = self
                    .item_index(&cost.item)
                    .ok_or_else(|| format!("bake: `{}` cost `{}` missing", p.id, cost.item))?;
                let count = u16::try_from(cost.count).map_err(|_| {
                    format!("bake: `{}` cost `{}` count overflows u16", p.id, cost.item)
                })?;
                // One row per item: the sim checks each row's
                // affordability independently, so a double-listed item
                // would pass the check yet under-collect.
                if def.costs[..n].iter().any(|&(i, _)| i == item) {
                    return Err(format!("bake: `{}` lists cost `{}` twice", p.id, cost.item));
                }
                def.costs[n] = (item, count);
            }
            bc.pieces[idx] = def;
        }
        // `validate::structural` has already pinned this to 1..=100, so the
        // narrow cannot fail on shipped content; it is written as a bake
        // refusal anyway because `bake_building` is reachable from fixtures
        // that never ran the validator.
        bc.repair_pct = u16::try_from(self.balance.globals.repair_cost_pct).map_err(|_| {
            format!(
                "bake: repair_cost_pct {} overflows u16",
                self.balance.globals.repair_cost_pct
            )
        })?;
        Ok(bc)
    }

    /// Rank of `id` among all deployable ids, sorted — the wire-side
    /// deployable row (same canonical mapping as `item_index`).
    pub fn deploy_index(&self, id: &str) -> Option<u16> {
        let mut rank = 0u16;
        let mut found = false;
        for d in &self.deployables {
            if d.id.as_str() < id {
                rank += 1;
            } else if d.id == id {
                found = true;
            }
        }
        found.then_some(rank)
    }

    /// The deployable table + upkeep globals. Refuses sets the sim's
    /// fixed capacities can't hold, including a build table whose cost
    /// items outgrow the hearth stock rows.
    pub fn bake_deployables(&self) -> Result<DeployContent, String> {
        if self.deployables.len() > MAX_DEPLOY_DEFS {
            return Err(format!(
                "bake: {} deployables exceed the sim's {MAX_DEPLOY_DEFS}-row table",
                self.deployables.len()
            ));
        }
        let mut dc = DeployContent::EMPTY;
        dc.def_count = self.deployables.len() as u16;
        for d in &self.deployables {
            let idx = self.deploy_index(&d.id).expect("own id resolves") as usize;
            let hp = u16::try_from(d.hp)
                .map_err(|_| format!("bake: `{}` hp {} overflows u16", d.id, d.hp))?;
            if hp == 0 {
                return Err(format!("bake: `{}` hp 0 is the inert sentinel", d.id));
            }
            // The repair price, joined from the recipe that makes this
            // deployable's item. Placement charges one crafted item and a
            // repair cannot: a fraction of one item rounds up to the whole
            // thing, so a scratched door would cost a whole door. Pricing
            // against what the door was *made* of gives the piece formula
            // something to divide (`build::repair_units`).
            //
            // `validate.rs` enforces one recipe per output, so this join
            // is 1:1 and never picks. A deployable with no recipe at all
            // bakes `n_costs = 0` and `repair` refuses it as unpriced —
            // it is not required to be craftable, only to be priced
            // before it can be mended.
            let mut costs = [(0u16, 0u16); MAX_DEPLOY_COSTS];
            let mut n_costs = 0u8;
            if let Some(r) = self.recipe_for(&d.id) {
                // Equal widths today; the guard is what keeps them from
                // diverging into an out-of-bounds write.
                if r.inputs.len() > MAX_DEPLOY_COSTS {
                    return Err(format!(
                        "bake: `{}` recipe has more than {MAX_DEPLOY_COSTS} inputs to price a repair against",
                        d.id
                    ));
                }
                for (n, input) in r.inputs.iter().enumerate() {
                    let item = self.item_index(&input.item).ok_or_else(|| {
                        format!("bake: `{}` repair input `{}` missing", d.id, input.item)
                    })?;
                    let count = u16::try_from(input.count).map_err(|_| {
                        format!(
                            "bake: `{}` repair input `{}` count overflows u16",
                            d.id, input.item
                        )
                    })?;
                    costs[n] = (item, count);
                }
                n_costs = r.inputs.len() as u8;
            }
            dc.defs[idx] = DeployDef {
                arch: match d.archetype {
                    DeployArchetype::Bag => ARCH_BAG,
                    DeployArchetype::Hearth => ARCH_HEARTH,
                    DeployArchetype::Box => ARCH_BOX,
                    DeployArchetype::BoxLarge => sim_core::deploy::ARCH_BOX_LARGE,
                    DeployArchetype::Fire => ARCH_FIRE,
                    DeployArchetype::Furnace => ARCH_FURNACE,
                    DeployArchetype::Workbench => ARCH_WORKBENCH,
                    DeployArchetype::Door => ARCH_DOOR,
                    DeployArchetype::Lock => ARCH_LOCK,
                    DeployArchetype::Recycler => ARCH_RECYCLER,
                    DeployArchetype::Research => ARCH_RESEARCH,
                    DeployArchetype::Workbench2 => ARCH_WORKBENCH2,
                    DeployArchetype::Workbench3 => ARCH_WORKBENCH3,
                    DeployArchetype::WindowBars => ARCH_WINDOW_BARS,
                    DeployArchetype::GarageDoor => ARCH_GARAGE_DOOR,
                    DeployArchetype::DoubleDoor => sim_core::deploy::ARCH_DOUBLE_DOOR,
                    DeployArchetype::WindowGlass => sim_core::deploy::ARCH_WINDOW_GLASS,
                    DeployArchetype::WindowShutter => sim_core::deploy::ARCH_WINDOW_SHUTTER,
                    DeployArchetype::Barricade => sim_core::deploy::ARCH_BARRICADE,
                    DeployArchetype::Planter => sim_core::deploy::ARCH_PLANTER,
                    DeployArchetype::Turret => sim_core::deploy::ARCH_TURRET,
                    DeployArchetype::Vending => sim_core::deploy::ARCH_VENDING,
                    DeployArchetype::BarricadeBarbed => sim_core::deploy::ARCH_BARRICADE_BARBED,
                    DeployArchetype::FloorSpikes => sim_core::deploy::ARCH_FLOOR_SPIKES,
                    DeployArchetype::Rug => sim_core::deploy::ARCH_RUG,
                    DeployArchetype::Ladder => sim_core::deploy::ARCH_LADDER,
                    DeployArchetype::Catcher => sim_core::deploy::ARCH_CATCHER,
                    DeployArchetype::Generator => sim_core::deploy::ARCH_GENERATOR,
                    DeployArchetype::Solar => sim_core::deploy::ARCH_SOLAR,
                    DeployArchetype::Battery => sim_core::deploy::ARCH_BATTERY,
                    DeployArchetype::Switch => sim_core::deploy::ARCH_SWITCH,
                    DeployArchetype::Splitter => sim_core::deploy::ARCH_SPLITTER,
                    DeployArchetype::Combiner => sim_core::deploy::ARCH_COMBINER,
                    DeployArchetype::Light => sim_core::deploy::ARCH_LIGHT,
                },
                placement: match d.placement {
                    Placement::Ground => PLACE_GROUND,
                    Placement::Foundation => PLACE_FOUNDATION,
                    Placement::Doorway => PLACE_DOORWAY,
                    Placement::Any => PLACE_ANY,
                    Placement::Door => PLACE_DOOR,
                    Placement::Window => PLACE_WINDOW,
                    Placement::WallFrame => PLACE_FRAME,
                },
                hp,
                matter: match d.matter {
                    DeployMatter::Wood => MATTER_WOOD,
                    DeployMatter::Stone => MATTER_STONE,
                    DeployMatter::Metal => MATTER_METAL,
                    DeployMatter::Cloth => MATTER_CLOTH,
                },
                item: self
                    .item_index(&d.id)
                    .ok_or_else(|| format!("bake: `{}` is not an item", d.id))?,
                n_costs,
                costs,
            };
        }
        // Upkeep materials: distinct build-cost items, ascending — the
        // hearth stock rows align to this order.
        let mut mats: Vec<u16> = Vec::new();
        for p in &self.pieces {
            for cost in &p.cost {
                let item = self
                    .item_index(&cost.item)
                    .ok_or_else(|| format!("bake: `{}` cost `{}` missing", p.id, cost.item))?;
                if !mats.contains(&item) {
                    mats.push(item);
                }
            }
        }
        mats.sort_unstable();
        if mats.len() > HEARTH_STOCK_ROWS {
            return Err(format!(
                "bake: {} distinct build-cost items exceed the {HEARTH_STOCK_ROWS} hearth stock rows",
                mats.len()
            ));
        }
        for (n, &item) in mats.iter().enumerate() {
            dc.mats[n] = item;
        }
        dc.mat_count = mats.len() as u8;
        for (m, pct) in &self.balance.globals.decay_pct_per_period {
            let idx = match m {
                Material::Twig => sim_core::build::MAT_TWIG,
                Material::Wood => sim_core::build::MAT_WOOD,
                Material::Stone => sim_core::build::MAT_STONE,
                Material::Metal => sim_core::build::MAT_METAL,
            } as usize;
            dc.decay_pct[idx] = u16::try_from(*pct)
                .map_err(|_| format!("bake: decay_pct_per_period {pct} overflows u16"))?;
        }
        dc.upkeep_pct_per_day =
            u16::try_from(self.balance.globals.upkeep_pct_per_day).map_err(|_| {
                format!(
                    "bake: upkeep_pct_per_day {} overflows u16",
                    self.balance.globals.upkeep_pct_per_day
                )
            })?;
        // Upkeep v2. Validation holds the ranges; the bake refuses only
        // what the baked widths cannot carry.
        let g = &self.balance.globals;
        if g.upkeep_steps.len() > sim_core::limits::UPKEEP_STEPS {
            return Err(format!(
                "bake: {} upkeep steps exceed the {} the sim carries",
                g.upkeep_steps.len(),
                sim_core::limits::UPKEEP_STEPS
            ));
        }
        for (n, [after, permille]) in g.upkeep_steps.iter().enumerate() {
            dc.upkeep_steps[n] = (
                u16::try_from(*after)
                    .map_err(|_| format!("bake: upkeep step {after} overflows u16"))?,
                u16::try_from(*permille)
                    .map_err(|_| format!("bake: upkeep rate {permille} overflows u16"))?,
            );
        }
        dc.upkeep_step_count = g.upkeep_steps.len() as u8;
        dc.inside_decay_pct = u16::try_from(g.inside_decay_pct.unwrap_or(0))
            .map_err(|_| "bake: inside_decay_pct overflows u16".to_string())?;
        dc.grief_periods = u16::try_from(g.grief_protection_h)
            .map_err(|_| "bake: grief_protection_h overflows u16".to_string())?;
        if let Some(d) = self.deployables.iter().find(|d| d.keyed) {
            dc.key_lock_item = self
                .item_index(&d.id)
                .ok_or_else(|| format!("bake: `{}` is not an item", d.id))?;
        }
        // A vending machine prices its offers in the island's coin.
        if self
            .deployables
            .iter()
            .any(|d| d.archetype == DeployArchetype::Vending)
        {
            dc.shop_coin = self
                .item_index(EXTRACT_COIN)
                .ok_or_else(|| format!("bake: a vending machine needs `{EXTRACT_COIN}`"))?;
        }
        Ok(dc)
    }

    /// The combat table: every `kind = "melee"` weapon row keyed by the
    /// item it arms, plus `globals.player_hp` — the same number
    /// `anchors()` divides by for the TTK band, so the band the data
    /// declares and the band the sim plays cannot drift apart.
    ///
    /// Both damage columns cross: body `damage` and `structure`. A melee
    /// row with a zero in either is refused rather than baked inert — a
    /// weapon that silently cannot raid is the bug the column exists to
    /// prevent.
    ///
    /// **Every kind crosses now.** Firearm rows were dropped here until
    /// 2026-08-19, on the rule this comment carried since melee v0 — a
    /// projectile the sim can read but not fire is a number that looks
    /// armed and is not — and the rule was right while `sim-core` had no
    /// hitscan path. What made it stop being right is that the revolver
    /// was not inert data: it is a barrel drop with a recipe, a research
    /// rung and a craftable round, so a player could pay three times over
    /// for a gun that could not shoot. `ranged::hitscan` is the path, and
    /// a firearm bakes through the same `bake_ranged` a bow does.
    ///
    /// The throwable stopped being one of those the tick `charge.rs`
    /// landed — its `structure` is what the raid ratio divides wall hp by,
    /// so leaving it out of the table was leaving the anchor unexecutable
    /// — and the bow stopped being one when `ranged.rs` landed.
    ///
    /// Every ranged rate converts to **per tick** here, once, and the sim
    /// never converts again: `speed_mps` to mm/tick, `drop_mps2` to
    /// mm/tick², `rate_per_min` to ticks between shots. That is where the
    /// quantize-both-sides law lands for a projectile — the arithmetic that
    /// could round is boot arithmetic, and flight is integer addition.
    pub fn bake_combat(&self) -> Result<CombatContent, String> {
        if self.items.len() > MAX_ITEM_DEFS {
            return Err(format!(
                "bake: {} items exceed the sim's {MAX_ITEM_DEFS}-def table",
                self.items.len()
            ));
        }
        let mut cc = CombatContent::EMPTY;
        cc.player_hp = u16::try_from(self.balance.globals.player_hp).map_err(|_| {
            format!(
                "bake: player_hp {} overflows u16",
                self.balance.globals.player_hp
            )
        })?;
        if cc.player_hp == 0 {
            return Err("bake: player_hp 0 would disarm combat entirely".to_string());
        }
        if let Some(f) = &self.balance.globals.fist {
            let narrow = |v: u32, what: &str| {
                u16::try_from(v).map_err(|_| format!("bake: fist {what} {v} overflows u16"))
            };
            cc.fist = MeleeDef {
                damage: narrow(f.damage, "damage")?,
                reach_cm: narrow(f.range_m.saturating_mul(100), "reach")?,
                ..CombatContent::EMPTY.fist
            };
            cc.fist_self_damage = narrow(f.self_damage, "self_damage")?;
        }
        // `validate::structural` has already pinned this to 0..=100, so the
        // narrow cannot fail on shipped content; it is written as a bake
        // refusal anyway for `repair_cost_pct`'s reason one function over —
        // `bake_combat` is reachable from fixtures that never validated.
        // Bleeding's half that a hit owns (`combat::hurt`); the clock's half
        // is `bake_survival`'s. `validate::structural` pins it to 0..=100.
        cc.bleed_pct = u16::try_from(self.balance.survival.bleed_pct)
            .ok()
            .filter(|&p| p <= 100)
            .ok_or_else(|| {
                format!(
                    "bake: survival bleed_pct {} is not a percentage",
                    self.balance.survival.bleed_pct
                )
            })?;
        cc.arrow_break_pct = u16::try_from(self.balance.globals.arrow_break_pct)
            .ok()
            .filter(|&p| p <= 100)
            .ok_or_else(|| {
                format!(
                    "bake: arrow_break_pct {} is not a percentage",
                    self.balance.globals.arrow_break_pct
                )
            })?;
        // Every item's condition ceiling, for armour wear and a broken gun.
        for item in &self.items {
            let idx = self.item_index(&item.id).expect("own id resolves") as usize;
            cc.cond_max[idx] = u16::try_from(item.condition_max)
                .map_err(|_| format!("bake: `{}` condition_max overflows u16", item.id))?;
        }
        // Seconds → ticks, checked, exactly like a throwable's `fuse_s`.
        // A lodge nobody could outlive is a lodge that never expires, so
        // the overflow is refused rather than saturated.
        cc.arrow_lodge_ticks = self
            .balance
            .globals
            .arrow_lodge_s
            .checked_mul(TICK_HZ)
            .ok_or_else(|| {
                format!(
                    "bake: arrow_lodge_s {} overflows a tick count",
                    self.balance.globals.arrow_lodge_s
                )
            })?;
        // Rounds before weapons: a bow's row is meaningless without the
        // ballistics its rounds carry, and baking them first means a
        // failure names the round rather than the weapon that happened to
        // list it.
        for a in &self.ammo {
            self.bake_ammo(a, &mut cc)?;
        }
        for a in &self.armors {
            self.bake_armor(a, &mut cc)?;
        }
        // The attachments, a bit each in declared order (`validate` holds
        // them to `MAX_MODS` and their numbers to `u16`).
        for (bit, a) in self.attachments.iter().enumerate() {
            let item = self
                .item_index(&a.id)
                .ok_or_else(|| format!("bake: attachment `{}` arms no item", a.id))?;
            cc.mods[bit] = sim_core::combat::ModDef {
                item,
                group: match a.slot {
                    crate::schema::ModSlot::Sight => sim_core::combat::MOD_SIGHT,
                    crate::schema::ModSlot::Muzzle => sim_core::combat::MOD_MUZZLE,
                    crate::schema::ModSlot::Underbarrel => sim_core::combat::MOD_UNDER,
                    crate::schema::ModSlot::Magazine => sim_core::combat::MOD_MAGAZINE,
                },
                aim_pct: a.aim_pct as u16,
                hip_pct: a.hip_pct as u16,
                damage_pct: a.damage_pct as u16,
                velocity_pct: a.velocity_pct as u16,
                rate_pct: a.rate_pct as u16,
                magazine_pct: a.magazine_pct as u16,
                quiet: a.quiet,
            };
        }
        // The dense magazine index, handed out in `self.weapons` order.
        // A counter rather than a scan of `cc.ranged`, because `cc.ranged`
        // is keyed by *item* and its order is the sorted-rank mapping's,
        // not this file's — so a scan would make a weapon's slot depend on
        // where its item happened to sort, and content is a hashed input
        // to a replay (wall 7). Bake order is `weapons.toml` order, which
        // is a thing a person can read.
        let mut next_mag: u8 = 0;
        for w in &self.weapons {
            if w.kind == WeaponKind::Bow || w.kind == WeaponKind::Firearm {
                self.bake_ranged(w, &mut next_mag, &mut cc)?;
                continue;
            }
            if w.kind != WeaponKind::Melee && w.kind != WeaponKind::Throwable {
                continue;
            }
            let idx = self
                .item_index(&w.id)
                .ok_or_else(|| format!("bake: weapon `{}` arms no item", w.id))?
                as usize;
            let reach = if w.kind == WeaponKind::Melee {
                Some(w.reach_cm)
            } else {
                w.range_m.checked_mul(100)
            };
            let reach_cm = reach.and_then(|cm| u16::try_from(cm).ok()).ok_or_else(|| {
                format!(
                    "bake: `{}` range {} m overflows the cm reach",
                    w.id, w.range_m
                )
            })?;
            // A grenade with none is thrown and never planted.
            let thrown_only = w.kind == WeaponKind::Throwable && w.throw.is_some();
            if reach_cm == 0 && !thrown_only {
                return Err(format!("bake: `{}` has no reach", w.id));
            }
            let structure = u16::try_from(w.structure)
                .map_err(|_| format!("bake: `{}` structure {} overflows u16", w.id, w.structure))?;
            if structure == 0 {
                return Err(format!("bake: `{}` deals no structure damage", w.id));
            }
            let damage = u16::try_from(w.damage)
                .map_err(|_| format!("bake: `{}` damage {} overflows u16", w.id, w.damage))?;
            // The spear's throw, or a grenade's, in the round's units (`bake_ammo`):
            // `validate` held every number to what the sim can fly.
            if let Some(t) = &w.throw {
                let rate2 = TICK_HZ * TICK_HZ;
                let hurl = HurlDef {
                    speed_mmpt: u16::try_from(t.speed_mps * 1000 / TICK_HZ)
                        .map_err(|_| format!("bake: `{}` throw speed overflows u16", w.id))?,
                    drop_mmpt2: u16::try_from((t.drop_mps2 * 1000 + rate2 / 2) / rate2)
                        .map_err(|_| format!("bake: `{}` throw drop overflows u16", w.id))?,
                    damage: u16::try_from(t.damage)
                        .map_err(|_| format!("bake: `{}` throw damage overflows u16", w.id))?,
                    windup_ticks: u8::try_from(u64::from(t.windup_ms) * u64::from(TICK_HZ) / 1000)
                        .map_err(|_| format!("bake: `{}` throw windup overflows a byte", w.id))?,
                };
                if hurl.speed_mmpt == 0 || hurl.damage == 0 || hurl.windup_ticks == 0 {
                    return Err(format!("bake: `{}` throws nothing", w.id));
                }
                cc.hurl[idx] = hurl;
            }
            if w.kind == WeaponKind::Throwable {
                // Seconds → ticks, the reach column's treatment: the
                // division lives here so the sim reads an integer it never
                // has to scale. A fuse that rounded to zero would blow the
                // instant it was planted, which is a different verb.
                let fuse_ticks = (w.fuse_s.unwrap_or(0))
                    .checked_mul(TICK_HZ)
                    .and_then(|t| u16::try_from(t).ok())
                    .ok_or_else(|| {
                        format!(
                            "bake: `{}` fuse {} s overflows the wire's tick field",
                            w.id,
                            w.fuse_s.unwrap_or(0)
                        )
                    })?;
                if fuse_ticks == 0 {
                    return Err(format!("bake: throwable `{}` has no fuse", w.id));
                }
                // Metres → cm, the reach column's treatment. Zero is
                // refused here as well as in `validate` because this is
                // the number a falloff will divide by once one exists, and
                // a bake that let a zero through would put that division
                // one call away from a NaN the determinism gates would
                // then have to catch for it.
                let blast_cm = (w.blast_m.unwrap_or(0))
                    .checked_mul(100)
                    .and_then(|cm| u16::try_from(cm).ok())
                    .ok_or_else(|| {
                        format!(
                            "bake: `{}` blast {} m overflows the cm radius",
                            w.id,
                            w.blast_m.unwrap_or(0)
                        )
                    })?;
                if blast_cm == 0 {
                    return Err(format!("bake: throwable `{}` has no blast radius", w.id));
                }
                if cc.throw[idx].structure != 0 {
                    return Err(format!("bake: duplicate throwable row for `{}`", w.id));
                }
                cc.throw[idx] = ThrowDef {
                    damage,
                    structure,
                    fuse_ticks,
                    reach_cm,
                    blast_cm,
                    // `validate` bounded it to 100.
                    dud_pct: w.dud_pct.unwrap_or(0).min(100) as u8,
                };
                continue;
            }
            if damage == 0 {
                return Err(format!("bake: melee `{}` deals no damage", w.id));
            }
            if cc.melee[idx].damage != 0 {
                return Err(format!("bake: duplicate weapon row for `{}`", w.id));
            }
            // The ladder, read for a melee row since melee aim v1
            // (2026-09-05): a swing has a line to cross now, so the two
            // columns every melee row has carried since the content crate
            // existed — priced, banded and content-hashed — finally reach
            // the sim. Validate already bounded both; `u16` for the
            // ranged row's reason (`RangedDef::head_pct`).
            let lit_bonus = u16::try_from(w.lit_damage.unwrap_or(0))
                .map_err(|_| format!("bake: `{}` lit_damage overflows u16", w.id))?;
            // Validate held it inside u16 (V1's shape); the bake says so
            // again rather than truncating.
            let wear = u16::try_from(w.condition_loss.unwrap_or(0))
                .map_err(|_| format!("bake: `{}` condition_loss overflows u16", w.id))?;
            cc.melee[idx] = MeleeDef {
                damage,
                structure,
                reach_cm,
                head_pct: w.headshot_pct as u16,
                limb_pct: w.limb_pct as u16,
                lit_bonus,
                wear,
            };
        }
        Ok(cc)
    }

    /// One `kind = "bow"` or `kind = "firearm"` row into the sim's ranged
    /// table. **One function for both, and the difference is one flag.**
    ///
    /// The two kinds are the same row — damage, a preference-ordered round
    /// list, a cadence and a reach — differing only in when the shot
    /// resolves: a bow stands an arrow up and the flight decides, a firearm
    /// decides on the tick the trigger is pulled. `RangedDef::hitscan`
    /// carries that and nothing else does, so the sim never re-derives it
    /// from whether a round happens to own ballistics.
    ///
    /// `validate.rs` has already refused a bow whose round has no
    /// `[[ammo]]` row, a firearm whose round *has* one, and either without
    /// an ammo item that exists, so the lookups below are re-checks rather
    /// than the first check — kept because a bake that trusts a validator
    /// it does not call is one refactor away from panicking at boot.
    ///
    /// The refusals that are genuinely new here are the two **sampler
    /// walls**, one per kind, and they are the same wall against different
    /// clocks. An arrow is traced by point samples `ARROW_STEP_MM` apart,
    /// at most `MAX_ARROW_SUBSTEPS` of them in a tick, so a muzzle speed
    /// past their product cannot be traced honestly — that one lives in
    /// `bake_ammo`, on the round. A bullet pays its whole reach in one
    /// tick, so the same spacing bounds `range_m` instead, at
    /// `MAX_HITSCAN_SAMPLES`. Content past either is refused at boot rather
    /// than shipped and silently clamped, because a clamped shot is a
    /// weapon whose reach is a lie the data does not admit to.
    fn bake_ranged(
        &self,
        w: &Weapon,
        next_mag: &mut u8,
        cc: &mut CombatContent,
    ) -> Result<(), String> {
        let idx = self
            .item_index(&w.id)
            .ok_or_else(|| format!("bake: weapon `{}` arms no item", w.id))?
            as usize;
        let round_ids = w
            .ammo
            .as_deref()
            .filter(|a| !a.is_empty())
            .ok_or_else(|| format!("bake: ranged weapon `{}` names no ammo", w.id))?;
        // Refused, never truncated: a list past the cap silently losing its
        // tail is a bow that stops firing when its first rounds run out,
        // which reads as a bug in the quiver rather than in the table.
        if round_ids.len() > MAX_WEAPON_AMMO {
            return Err(format!(
                "bake: ranged weapon `{}` lists {} rounds, past the {MAX_WEAPON_AMMO} a weapon \
                 may carry",
                w.id,
                round_ids.len()
            ));
        }
        let mut ammo = [NO_ITEM; MAX_WEAPON_AMMO];
        for (slot, id) in ammo.iter_mut().zip(round_ids) {
            *slot = self.item_index(id).ok_or_else(|| {
                format!("bake: ranged weapon `{}` ammo `{id}` is not an item", w.id)
            })?;
        }

        let damage = u16::try_from(w.damage)
            .map_err(|_| format!("bake: `{}` damage {} overflows u16", w.id, w.damage))?;
        // The melee arm's rule on the melee arm's column: refused, never
        // truncated. A `structure` past `u16` silently wrapping is a wall
        // that a bow opens in one shot.
        let structure = u16::try_from(w.structure)
            .map_err(|_| format!("bake: `{}` structure {} overflows u16", w.id, w.structure))?;
        if damage == 0 {
            return Err(format!("bake: ranged weapon `{}` deals no damage", w.id));
        }
        if w.rate_per_min == 0 {
            return Err(format!(
                "bake: ranged weapon `{}` never fires (rate 0)",
                w.id
            ));
        }
        let rate_ticks = u16::try_from((TICK_HZ * 60 / w.rate_per_min).max(1))
            .map_err(|_| format!("bake: ranged weapon `{}` rate overflows u16 ticks", w.id))?;
        // A firearm's reach of zero would be a hitscan segment with no
        // length. Refused here rather than left to read as a strange weapon,
        // because it is silent — it never errors and can never hit anything.
        // A bow carries none: its arrow flies until something stops it.
        let hitscan = w.kind == WeaponKind::Firearm;
        // A firearm's cadence to the 256th of a tick, so 343/min fires 343
        // rather than the 360 that whole ticks floor it to (`ranged::cadence`).
        let rate_sub = if hitscan {
            (TICK_HZ * 60 * 256 + w.rate_per_min / 2) / w.rate_per_min
        } else {
            0
        };
        if hitscan && w.range_m == 0 {
            return Err(format!("bake: ranged weapon `{}` has no reach", w.id));
        }
        for &round in ammo.iter().take_while(|&&r| r != NO_ITEM) {
            let flies = cc.ammo[round as usize];
            if flies.speed_mmpt == 0 {
                continue;
            }
            if !hitscan {
                // The arrow's sampler, which `bake_ammo` no longer applies
                // because a bullet has a wider one.
                let ceiling = ARROW_STEP_MM as u32 * MAX_ARROW_SUBSTEPS as u32;
                if u32::from(flies.speed_mmpt) > ceiling {
                    return Err(format!(
                        "bake: bow `{}` looses a round at {} mm/tick, past the {ceiling} mm/tick \
                         the arrow's collision sampler can trace ({ARROW_STEP_MM} mm x \
                         {MAX_ARROW_SUBSTEPS} samples)",
                        w.id, flies.speed_mmpt
                    ));
                }
                if u32::from(flies.drop_mmpt2) >= sim_core::world::SHOT_BULLET {
                    return Err(format!("bake: bow `{}` round drop reads as a bullet", w.id));
                }
                continue;
            }
            // The barrel's share of the round's speed, held to the bullet's
            // sampler as `bake_ammo` holds the round itself.
            let scale = w.gun.as_ref().map_or(100, |g| g.velocity_pct);
            let speed = u32::from(flies.speed_mmpt) * scale / 100;
            let ceiling = ARROW_STEP_MM as u32 * MAX_BULLET_SUBSTEPS as u32;
            if speed == 0 || speed > ceiling || speed > u32::from(u16::MAX) {
                return Err(format!(
                    "bake: firearm `{}` sends a round out at {speed} mm/tick, outside 1..={ceiling} \
                     the bullet's collision sampler can trace",
                    w.id
                ));
            }
            // A bullet's drop rides six bits of `EV_SHOT` (`world::shot_bullet_c`).
            if u32::from(flies.drop_mmpt2) >= 1 << sim_core::world::SHOT_DROP_BITS {
                return Err(format!(
                    "bake: firearm `{}` round drops {} mm/tick², past the wire's {}",
                    w.id,
                    flies.drop_mmpt2,
                    (1 << sim_core::world::SHOT_DROP_BITS) - 1
                ));
            }
            // Its share of the bullet store: pellets times the volleys in the
            // air at once at full cadence.
            let pellets = match flies.pellets {
                0 => w.gun.as_ref().map_or(1, |g| g.pellets.max(1)) as usize,
                n => usize::from(n),
            };
            let life = sim_core::bullet::life_ticks(w.range_m * 1000, speed as u16) as usize;
            let in_air = pellets * life.div_ceil(rate_ticks.max(1) as usize);
            if in_air > MAX_BULLETS_PER_OWNER {
                return Err(format!(
                    "bake: firearm `{}` keeps {in_air} bullets in the air at full cadence, past \
                     the {MAX_BULLETS_PER_OWNER} one shooter may",
                    w.id
                ));
            }
        }
        let instant = ammo
            .iter()
            .take_while(|&&r| r != NO_ITEM)
            .any(|&r| cc.ammo[r as usize].speed_mmpt == 0);
        if hitscan && instant {
            // The hitscan sampler wall. `ranged::hitscan` walks the reach at
            // `ARROW_STEP_MM`, and a gun that needs more taps than
            // `MAX_HITSCAN_SAMPLES` cannot be traced at the spacing a trunk
            // needs — it would shoot through cover past some distance
            // nothing writes down.
            let taps = w.range_m as usize * 1000 / ARROW_STEP_MM as usize + 1;
            if taps > MAX_HITSCAN_SAMPLES {
                return Err(format!(
                    "bake: firearm `{}` reaches {} m, which is {taps} collision samples, past \
                     the {MAX_HITSCAN_SAMPLES} one hitscan shot may take ({ARROW_STEP_MM} mm \
                     apart); it would shoot through cover",
                    w.id, w.range_m
                ));
            }
        }

        // The magazine, and the dense slot that indexes `Player::mag`.
        // `validate.rs` has already refused a firearm without one and a
        // magazine on anything else; this arm is what turns the column
        // into an index, and it is the only place that index is chosen.
        let magazine = u16::try_from(w.magazine.unwrap_or(0))
            .map_err(|_| format!("bake: `{}` magazine {:?} overflows u16", w.id, w.magazine))?;
        let reload_ticks = u16::try_from(w.reload_ms.unwrap_or(0) as u64 * TICK_HZ as u64 / 1000)
            .map_err(|_| {
            format!(
                "bake: `{}` reload_ms {:?} overflows u16 ticks",
                w.id, w.reload_ms
            )
        })?;
        if magazine > 0 && reload_ticks == 0 {
            return Err(format!(
                "bake: `{}` holds {magazine} rounds and reloads in no time at all",
                w.id
            ));
        }
        let draw_ticks = u16::try_from(w.draw_ms.unwrap_or(0) as u64 * TICK_HZ as u64 / 1000)
            .map_err(|_| {
                format!(
                    "bake: `{}` draw_ms {:?} overflows u16 ticks",
                    w.id, w.draw_ms
                )
            })?;
        // A bow takes a slot too, with no magazine in it: `Player::mag_round`
        // there is the kind of arrow it looses, the one `R` picks.
        let mag_slot = if magazine > 0 || w.kind == WeaponKind::Bow {
            // Refused rather than wrapped or dropped. A weapon that lost
            // its slot would fall back to spending straight out of the
            // pack — the mechanic silently gone, with every gate green,
            // which is the shape `limits::MAX_MAGS` is written against.
            if *next_mag as usize >= MAX_MAGS {
                return Err(format!(
                    "bake: `{}` is the {}th weapon with a magazine, past the \
                     {MAX_MAGS} slots `Player::mag` holds",
                    w.id,
                    *next_mag as usize + 1
                ));
            }
            let s = *next_mag;
            *next_mag += 1;
            s
        } else {
            // `NO_MAG` and not 0: slot 0 is a real magazine, so a
            // zero-defaulted `mag_slot` on a bow would name the first
            // firearm's rounds. The `NO_ITEM`-padded `ammo` array two
            // fields up refuses the identical mistake for the identical
            // reason.
            NO_MAG
        };
        if cc.ranged[idx].damage != 0 {
            return Err(format!("bake: duplicate weapon row for `{}`", w.id));
        }
        // What each shot wears off it (`CombatContent::shot_wear`).
        cc.shot_wear[idx] = u16::try_from(w.condition_loss.unwrap_or(0))
            .map_err(|_| format!("bake: `{}` condition_loss overflows u16", w.id))?;
        cc.ranged[idx] = RangedDef {
            damage,
            ammo,
            rate_ticks,
            rate_sub,
            hitscan,
            // Reach in millimetres. Flight time is no longer derived here
            // because it is no longer the weapon's to derive: with the
            // speed on the round, `range_m` over *which* speed? The sim
            // divides by the round it actually fires (`ranged::draw`).
            range_mm: w.range_m * 1000,
            // The structure column, carried at last. It has been on the
            // bow, the crossbow and the revolver in `weapons.toml` since
            // the content crate and been dropped here every bake — parsed,
            // range-checked, `canon`-hashed, and thrown away one line
            // before the sim could read it. `RangedDef::structure` says
            // what that cost.
            structure,
            // And the last of them, on the same terms. `headshot_pct` has
            // been parsed, banded and content-hashed since this crate was
            // written and dropped here every bake — `reference/
            // PROJECTILES.md` §9.4 named it as the outstanding case of
            // exactly the disease the lines above record. `u16` because
            // `combat::headshot` multiplies in `u32` and saturates; the
            // band is 2 and `validate` refuses a zero, so a shipped row
            // cannot arrive here as a hit that deals nothing.
            head_pct: w.headshot_pct as u16,
            // The other end of the ladder, and the first column in this
            // block that was never "armed and unread": it was parsed,
            // banded, hashed, baked and read by `ranged::part_crossed` in
            // one commit. `u16` for `headshot_pct`'s reason —
            // `combat::limb` multiplies in `u32` and divides by 100, and
            // `validate` holds the value in `1..=100`, so the product
            // cannot overflow and the quotient cannot exceed the raw.
            limb_pct: w.limb_pct as u16,
            // Reload v1's three, and unlike the four columns above them
            // none arrives armed and unread: `ranged::hitscan` spends
            // `magazine` and `ranged::reload` pays `reload_ticks` in the
            // same commit that bakes them (`RangedDef::limb_pct` names
            // that as the shape to copy).
            magazine,
            reload_ticks,
            mag_slot,
            // The draw (`reference/PROJECTILES.md` §6), validated to a bow
            // and to a nonzero, `u16` tick count (`validate.rs`).
            draw_ticks,
            gun: match &w.gun {
                None => sim_core::combat::Gun::NONE,
                // Bounded by `validate`: every angle and count fits its
                // field, the falloff's ends are ordered, the percents are.
                Some(g) => {
                    let ticks = |ms: u32| (ms as u64 * TICK_HZ as u64 / 1000) as u16;
                    sim_core::combat::Gun {
                        semi: !g.auto,
                        pellets: g.pellets as u8,
                        aim: g.aim_cdeg as u16,
                        hip: g.hip_cdeg as u16,
                        moving: g.move_cdeg as u16,
                        per_shot: g.bloom_cdeg as u16,
                        max: g.bloom_max_cdeg as u16,
                        recover_ticks: ticks(g.bloom_recover_ms),
                        delay_ticks: ticks(g.bloom_delay_ms),
                        pellet: g.pellet_cdeg as u16,
                        falloff_mm: g.falloff_m.map(|m| m * 1000),
                        falloff_pct: g.falloff_pct as u16,
                        recoil_pitch: g.recoil_pitch_cdeg.map(|v| v as u16),
                        recoil_yaw: g.recoil_yaw_cdeg.map(|v| v as i16),
                        ads_recoil_pct: g.ads_recoil_pct as u8,
                        velocity_pct: g.velocity_pct as u16,
                        mods: g
                            .mods
                            .iter()
                            .filter_map(|m| self.attachments.iter().position(|a| &a.id == m))
                            .fold(0u8, |mask, bit| mask | 1 << bit),
                    }
                }
            },
        };
        Ok(())
    }

    /// One `[[ammo]]` row into the sim's ballistics table.
    ///
    /// **The sampler wall lives here now, and moving it is the point.** It
    /// used to guard a bow, which meant a round too fast for the collision
    /// tracer was only refused if some *weapon* declared that speed. With
    /// ballistics on the round, the refusal belongs to the round: an arrow
    /// that outruns the sampler would pass through a wall between two taps
    /// whichever bow launched it.
    fn bake_ammo(&self, a: &Ammo, cc: &mut CombatContent) -> Result<(), String> {
        let idx =
            self.item_index(&a.id)
                .ok_or_else(|| format!("bake: ammo `{}` arms no item", a.id))? as usize;
        // m/s -> mm/tick. Floor: a round that flies a hair slower than the
        // data says is honest, one that flies faster than it was sampled
        // for is not.
        let speed_mmpt = a.speed_mps * 1000 / TICK_HZ;
        if speed_mmpt == 0 {
            return Err(format!(
                "bake: ammo `{}` flies slower than one mm a tick",
                a.id
            ));
        }
        // The bullet's sampler here (`MAX_BULLET_SUBSTEPS`); a bow's rounds
        // are held to the arrow's tighter one where the bow is baked.
        let ceiling = ARROW_STEP_MM as u32 * MAX_BULLET_SUBSTEPS as u32;
        if speed_mmpt > ceiling {
            return Err(format!(
                "bake: ammo `{}` at {} m/s is {speed_mmpt} mm/tick, past the {ceiling} mm/tick \
                 the collision sampler can trace ({ARROW_STEP_MM} mm x {MAX_BULLET_SUBSTEPS} \
                 samples); it would pass through a wall between two taps",
                a.id, a.speed_mps
            ));
        }
        let speed_mmpt = u16::try_from(speed_mmpt)
            .map_err(|_| format!("bake: ammo `{}` speed overflows u16 mm/tick", a.id))?;
        // m/s^2 -> mm/tick^2, over the square of the rate, to the nearest:
        // one step is 0.9 m/s^2 at 30 Hz, and a floor would take 7 m/s^2
        // to 6.3 where the nearest is 7.2.
        let rate2 = TICK_HZ * TICK_HZ;
        let drop_mmpt2 = u16::try_from((a.drop_mps2 * 1000 + rate2 / 2) / rate2)
            .map_err(|_| format!("bake: ammo `{}` drop overflows u16 mm/tick^2", a.id))?;

        if cc.ammo[idx].speed_mmpt != 0 {
            return Err(format!("bake: duplicate ammo row for `{}`", a.id));
        }
        cc.ammo[idx] = AmmoDef {
            speed_mmpt,
            drop_mmpt2,
            // 1..=200 by `validate`.
            damage_pct: a.damage_pct as u16,
            // At most 120 s by `validate`, 3600 ticks.
            fire_ticks: a.fire_s.map(|s| (s * TICK_HZ) as u16),
            // Bounded by `validate` to one build cell and to `u16`.
            blast: a.blast.map_or(sim_core::combat::RoundBlast::NONE, |b| {
                sim_core::combat::RoundBlast {
                    blast_cm: (b.blast_m * 100) as u16,
                    damage: b.damage as u16,
                    structure: b.structure as u16,
                }
            }),
            // Bounded by `validate` to `MAX_PELLETS` and to 1 000 m.
            pellets: a.pellets as u8,
            falloff_mm: a.falloff_m.map(|m| m * 1000),
            falloff_pct: a.falloff_pct as u16,
        };
        Ok(())
    }

    /// One `content/armor.toml` row into the sim's worn-protection table.
    ///
    /// **This is the function that stopped `armor.toml` from being priced,
    /// validated, hashed, balance-anchored and unread** (2026-08-19). Every
    /// column it does *not* carry across is a deliberate omission with a
    /// consumer that does not exist: `move_penalty_pct` reaches no line of
    /// `movement.rs`, and there is no damage-type vector because the
    /// reference's own Protection tables put Projectile and Melee at the
    /// same value on all three pieces we ship (`reference/RIPLIST.md` §1h).
    ///
    /// The slot crosses too, and it is not decoration: `Player::worn` is
    /// indexed *by* slot, so this is what makes a head piece protect from
    /// the head slot and nowhere else. Baked one-based
    /// (`combat::WEAR_HEAD`/`WEAR_BODY`) so that a zeroed table is an inert
    /// one — item index 0 is a real item, and a zero *slot* has to mean
    /// "not armor" rather than "a headpiece".
    ///
    /// The two refusals are the pattern `bake_ammo` set: a duplicate row
    /// (validation catches it upstream; this catches a table that was
    /// filled twice by a future caller) and a row the sim cannot represent.
    /// A zero reduction is refused here rather than at validation because
    /// the sentinel is the sim's — a zero row *is* "not armor" in
    /// `CombatContent`, so content that declares a piece protecting nothing
    /// would silently become an unwearable item rather than a useless one.
    fn bake_armor(&self, a: &Armor, cc: &mut CombatContent) -> Result<(), String> {
        let idx = self
            .item_index(&a.id)
            .ok_or_else(|| format!("bake: armor `{}` arms no item", a.id))?
            as usize;
        if cc.armor[idx].slot != WEAR_NONE {
            return Err(format!("bake: duplicate armor row for `{}`", a.id));
        }
        if a.reduction_pct == 0 {
            return Err(format!("bake: armor `{}` protects from nothing", a.id));
        }
        // `validate` already refuses a row over 90, so this cannot fail on
        // shipped content — it is here because the sim's field is a `u8`
        // and a bake that truncated would hand back a *lower* protection
        // than the data declares, which is the silent-wrong class.
        let reduction_pct = u8::try_from(a.reduction_pct).map_err(|_| {
            format!(
                "bake: armor `{}` reduction {} overflows the sim's u8 percent",
                a.id, a.reduction_pct
            )
        })?;
        cc.armor[idx] = ArmorDef {
            reduction_pct,
            slot: a.slot.wear(),
            // Every slot but its own for Rust's Full Body; else the slots
            // it names (`fills`), zero-based like `Player::worn`.
            fills: if a.full_body {
                (((1u16 << WEAR_SLOTS) - 1) as u8) & !(1 << (a.slot.wear() - 1))
            } else {
                a.fills.iter().fold(0u8, |m, f| m | 1 << (f.wear() - 1))
                    & !(1 << (a.slot.wear() - 1))
            },
        };
        Ok(())
    }

    /// The survival table: `[survival]`'s meters and rates, plus every
    /// `content/consumables.toml` row keyed by the item it feeds.
    ///
    /// **Minutes become ticks here and nowhere else.** The sim owns a tick
    /// counter and no clock (wall 1), so a span stated in minutes has to
    /// cross into ticks exactly once, at the boundary — doing it in the sim
    /// would put `TICK_HZ` arithmetic on the hot path and doing it twice
    /// would be two chances to disagree.
    ///
    /// `validate::structural` has already refused a zero meter, a zero
    /// rate, an inverted water/food ordering and a heal with no span; what
    /// this adds is the arithmetic refusal — a span whose tick count
    /// overflows u32, and a consumable that arms no item.
    /// The spawn kit: `[[spawn_kit]]` resolved to item indices.
    ///
    /// **Every refusal here is a boot refusal**, which is the point — a kit
    /// that names an item the content does not have, or a count past that
    /// item's own stack size, would otherwise seat a player holding
    /// something the rest of the tables disagree about. An empty table is
    /// not an error: it is a naked spawn, which is the game.
    pub fn bake_spawn_kit(&self) -> Result<SpawnKit, String> {
        let entries = &self.balance.spawn_kit;
        if entries.len() > MAX_SPAWN_KIT {
            return Err(format!(
                "bake: spawn_kit has {} stacks, past the sim's {MAX_SPAWN_KIT}-slot inventory",
                entries.len()
            ));
        }
        let mut kit = SpawnKit::EMPTY;
        for (i, e) in entries.iter().enumerate() {
            let idx = self
                .item_index(&e.item)
                .ok_or_else(|| format!("bake: spawn_kit names no such item `{}`", e.item))?;
            let def = self
                .items
                .iter()
                .find(|it| it.id == e.item)
                .ok_or_else(|| format!("bake: spawn_kit item `{}` vanished", e.item))?;
            if e.count == 0 {
                return Err(format!(
                    "bake: spawn_kit `{}` grants 0, which is a slot that draws empty",
                    e.item
                ));
            }
            if e.count > def.stack {
                return Err(format!(
                    "bake: spawn_kit `{}` grants {} past its own stack size {}",
                    e.item, e.count, def.stack
                ));
            }
            let count = u16::try_from(e.count)
                .map_err(|_| format!("bake: spawn_kit `{}` count overflows u16", e.item))?;
            // The kit's stack is minted at the item's own condition
            // ceiling, NOT 0 (item durability v0). Inert while the kit is
            // a rock and a torch — but a kit tool minted at 0 would be a
            // dead tool on every spawn, a one-line trap with a two-week
            // fuse the day a hatchet goes back in it.
            let cond = u16::try_from(def.condition_max)
                .map_err(|_| format!("bake: spawn_kit `{}` condition_max overflows u16", e.item))?;
            if !kit.set(
                i,
                ItemStack {
                    item: idx,
                    count,
                    cond,
                    skin: 0,
                    ..ItemStack::EMPTY
                },
            ) {
                return Err(format!("bake: spawn_kit slot {i} refused"));
            }
        }
        Ok(kit)
    }

    pub fn bake_survival(&self) -> Result<SurvivalContent, String> {
        if self.items.len() > MAX_ITEM_DEFS {
            return Err(format!(
                "bake: {} items exceed the sim's {MAX_ITEM_DEFS}-def table",
                self.items.len()
            ));
        }
        let s = &self.balance.survival;
        let mut sc = SurvivalContent::EMPTY;
        let u16f = |v: u32, what: &str| {
            u16::try_from(v).map_err(|_| format!("bake: survival {what} {v} overflows u16"))
        };
        sc.max_food = u16f(s.max_food, "max_food")?;
        sc.max_water = u16f(s.max_water, "max_water")?;
        sc.starve_hp_per_min = u16f(s.starve_hp_per_min, "starve_hp_per_min")?;
        sc.dehydrate_hp_per_min = u16f(s.dehydrate_hp_per_min, "dehydrate_hp_per_min")?;
        sc.drink_water = u16f(s.drink_water, "drink_water")?;
        sc.drink_hp_cost = u16f(s.drink_hp_cost, "drink_hp_cost")?;
        sc.spawn_hp = u16f(s.spawn_hp, "spawn_hp")?;
        sc.spawn_food = u16f(s.spawn_food, "spawn_food")?;
        sc.spawn_water = u16f(s.spawn_water, "spawn_water")?;
        sc.bleed_hp_per_min = u16f(s.bleed_hp_per_min, "bleed_hp_per_min")?;
        sc.sprint_food_pct = u16f(s.sprint_food_pct, "sprint_food_pct")?;
        sc.sprint_water_pct = u16f(s.sprint_water_pct, "sprint_water_pct")?;
        sc.swing_food_pct = u16f(s.swing_food_pct, "swing_food_pct")?;
        sc.swing_water_pct = u16f(s.swing_water_pct, "swing_water_pct")?;
        sc.drink_water_salt = u16f(
            s.drink_water_salt.unwrap_or(s.drink_water),
            "drink_water_salt",
        )?;
        if s.vessels.len() > sim_core::survival::MAX_VESSELS {
            return Err(format!(
                "bake: survival names {} vessels, over MAX_VESSELS {}",
                s.vessels.len(),
                sim_core::survival::MAX_VESSELS
            ));
        }
        for (k, v) in s.vessels.iter().enumerate() {
            let idx = |id: &str| {
                self.item_index(id)
                    .ok_or_else(|| format!("bake: survival vessel `{id}` is not an item"))
            };
            sc.vessels[k] = sim_core::survival::Vessel {
                item: idx(&v.item)?,
                ml: u16f(v.ml, "vessel ml")?,
                sip_ml: u16f(v.sip_ml, "vessel sip_ml")?,
                water_per_l: u16f(v.water_per_l, "vessel water_per_l")?,
                salt: v.salt,
            };
        }
        sc.vessel_count = s.vessels.len() as u8;
        let span = |min: u32, what: &str| {
            min.checked_mul(TICKS_PER_MIN)
                .ok_or_else(|| format!("bake: survival {what} {min} min overflows the tick span"))
        };
        sc.food_span_ticks = span(s.food_minutes_to_empty, "food_minutes_to_empty")?;
        sc.water_span_ticks = span(s.water_minutes_to_empty, "water_minutes_to_empty")?;
        if sc.max_food == 0 || sc.max_water == 0 {
            return Err("bake: a zero meter would disarm the survival clock".to_string());
        }
        // Wet and cold (weather v0). Validated to per mille already; the
        // casts cannot truncate what `validate` admitted.
        let e = &self.balance.exposure;
        let ex = &mut sc.exposure;
        ex.wet_rain_per_s = u16f(e.wet_rain_per_s, "wet_rain_per_s")?;
        ex.dry_per_s = u16f(e.dry_per_s, "dry_per_s")?;
        ex.dry_fire_per_s = u16f(e.dry_fire_per_s, "dry_fire_per_s")?;
        ex.soak_depth_cm = u16f(e.soak_depth_cm, "soak_depth_cm")?;
        ex.night_cold = u16f(e.night_cold, "night_cold")?;
        ex.rain_cold = u16f(e.rain_cold, "rain_cold")?;
        ex.wind_cold = u16f(e.wind_cold, "wind_cold")?;
        ex.wet_cold = u16f(e.wet_cold, "wet_cold")?;
        ex.fire_warmth = u16f(e.fire_warmth, "fire_warmth")?;
        ex.torch_warmth = u16f(e.torch_warmth, "torch_warmth")?;
        ex.heat_radius_cm = u16f(e.heat_radius_cm, "heat_radius_cm")?;
        ex.chill_rise_per_s = u16f(e.chill_rise_per_s, "chill_rise_per_s")?;
        ex.chill_fall_per_s = u16f(e.chill_fall_per_s, "chill_fall_per_s")?;
        ex.hurt_at = if e.chill_rise_per_s > 0 {
            u16f(e.hurt_at, "hurt_at")?
        } else {
            1000
        };
        ex.hurt_hp_per_min = u16f(e.hurt_hp_per_min, "hurt_hp_per_min")?;
        ex.cold_food_pct = u16f(e.cold_food_pct, "cold_food_pct")?;
        ex.cold_water_pct = u16f(e.cold_water_pct, "cold_water_pct")?;
        ex.fire_comfort = u16f(e.fire_comfort, "fire_comfort")?;
        ex.company_comfort = u16f(e.company_comfort, "company_comfort")?;
        ex.comfort_per_s = u16f(e.comfort_per_s, "comfort_per_s")?;
        ex.regen_hp_per_min = u16f(e.regen_hp_per_min, "regen_hp_per_min")?;
        ex.regen_fed_pct = u16f(e.regen_fed_pct, "regen_fed_pct")?;
        ex.regen_comfort_pct = u16f(e.regen_comfort_pct, "regen_comfort_pct")?;
        ex.regen_cap_pct = u16f(e.regen_cap_pct, "regen_cap_pct")?;
        ex.regen_food_min = u16f(e.regen_food_min, "regen_food_min")?;
        ex.regen_water_min = u16f(e.regen_water_min, "regen_water_min")?;
        ex.regen_chill_max = u16f(e.regen_chill_max, "regen_chill_max")?;
        ex.regen_calm_s = u16f(e.regen_calm_s, "regen_calm_s")?;
        ex.regen_food_pct = u16f(e.regen_food_pct, "regen_food_pct")?;
        ex.regen_water_pct = u16f(e.regen_water_pct, "regen_water_pct")?;
        // The air (climate v0). Degrees validated to ±100, so tenths fit i16.
        let dc = |c: i32| (c * 10) as i16;
        ex.cold_below_dc = dc(e.cold_below_c);
        ex.cold_per_c = u16f(e.cold_per_c, "cold_per_c")?;
        ex.hot_above_dc = dc(e.hot_above_c);
        ex.heat_per_c = u16f(e.heat_per_c, "heat_per_c")?;
        ex.shade_dc = dc(e.shade_c);
        ex.wet_cool = u16f(e.wet_cool, "wet_cool")?;
        ex.clothes_heat_pm = u16f(e.clothes_heat_pm, "clothes_heat_pm")?;
        ex.heat_water_pct = u16f(e.heat_water_pct, "heat_water_pct")?;
        ex.heat_hurt_at = if e.heat_per_c > 0 {
            u16f(e.heat_hurt_at, "heat_hurt_at")?
        } else {
            1000
        };
        ex.heat_hp_per_min = u16f(e.heat_hp_per_min, "heat_hp_per_min")?;
        // The Verdigris. A line nothing reaches when it is not armed.
        ex.fel_rise_per_s = u16f(e.fel_rise_per_s, "fel_rise_per_s")?;
        ex.fel_vent_per_s = u16f(e.fel_vent_per_s, "fel_vent_per_s")?;
        ex.fel_fall_per_s = u16f(e.fel_fall_per_s, "fel_fall_per_s")?;
        let armed = e.fel_rise_per_s > 0;
        ex.fel_hurt_at = if armed {
            u16f(e.fel_hurt_at, "fel_hurt_at")?
        } else {
            1000
        };
        ex.fel_hp_per_min = u16f(e.fel_hp_per_min, "fel_hp_per_min")?;
        ex.fel_regen_max = if armed {
            u16f(e.fel_regen_max, "fel_regen_max")?
        } else {
            1000
        };
        ex.fel_ward_max = u16f(e.fel_ward_max, "fel_ward_max")?;
        ex.fel_pocket_per_s = u16f(e.fel_pocket_per_s, "fel_pocket_per_s")?;
        ex.snow_wet_pm = u16f(e.snow_wet_pm, "snow_wet_pm")?;
        ex.air_ticks = u16f(e.air_s.saturating_mul(TICK_HZ), "air_s")?;
        ex.drown_hp_per_s = u16f(e.drown_hp_per_s, "drown_hp_per_s")?;
        ex.warm_full_pm = u16f(e.warm_full_pct.saturating_mul(10), "warm_full_pct")?;
        ex.dry_ref_dc = dc(e.dry_ref_c);
        let cl = &self.balance.climate;
        ex.air = sim_core::climate::ClimateContent {
            temperate_low_dc: dc(cl.temperate_low_c),
            temperate_high_dc: dc(cl.temperate_high_c),
            arid_low_dc: dc(cl.arid_low_c),
            arid_high_dc: dc(cl.arid_high_c),
            arctic_low_dc: dc(cl.arctic_low_c),
            arctic_high_dc: dc(cl.arctic_high_c),
            lapse_from_m: u16f(cl.lapse_from_m, "lapse_from_m")?,
            lapse_m: u16f(cl.lapse_m, "lapse_m")?,
            cloud_flatten_pm: u16f(cl.cloud_flatten_pm, "cloud_flatten_pm")?,
            rain_cool_dc: dc(cl.rain_cool_c),
            crop_frost_dc: dc(cl.crop_frost_c),
            crop_warm_dc: dc(cl.crop_warm_c),
            crop_hot_dc: dc(cl.crop_hot_c),
            crop_scorch_dc: dc(cl.crop_scorch_c),
        };
        for a in &self.armors {
            let idx = self
                .item_index(&a.id)
                .ok_or_else(|| format!("bake: armor `{}` names no item", a.id))?
                as usize;
            // Per cent to per mille of chill kept out, and of the Verdigris.
            ex.warmth[idx] = (a.cold_pct * 10) as i16;
            ex.ward[idx] = (a.fel_pct * 10) as u16;
            ex.waterproof[idx] = a.waterproof;
        }
        // Furnishings (a rug): comfort per item, read where the sim finds a
        // placed deployable's item (`World::furnish_comfort`).
        for d in self.deployables.iter().filter(|d| d.comfort > 0) {
            let idx = self
                .item_index(&d.id)
                .ok_or_else(|| format!("bake: deployable `{}` names no item", d.id))?
                as usize;
            ex.furnish[idx] = u16f(d.comfort, "comfort")?;
            ex.furnish_radius_cm[idx] = u16f(d.comfort_radius_cm, "comfort_radius_cm")?;
        }
        for con in &self.consumables {
            let idx = self
                .item_index(&con.id)
                .ok_or_else(|| format!("bake: consumable `{}` feeds no item", con.id))?
                as usize;
            if sc.consumable[idx].is_food() {
                return Err(format!("bake: duplicate consumable row for `{}`", con.id));
            }
            let health = u16f(con.health, "health")?;
            let seconds = u16f(con.seconds, "seconds")?;
            if con.belt_recovery && health == 0 {
                return Err(format!(
                    "bake: consumable `{}` belt recovery needs health",
                    con.id
                ));
            }
            if con.revive && health == 0 {
                return Err(format!("bake: consumable `{}` revive needs health", con.id));
            }
            if health > 0 && seconds == 0 {
                return Err(format!("bake: consumable `{}` heals over 0 s", con.id));
            }
            // The ramp's span in ticks must fit the sim's u32 too.
            (seconds as u32).checked_mul(TICK_HZ).ok_or_else(|| {
                format!("bake: consumable `{}` span {seconds} s overflows", con.id)
            })?;
            let fel = i16::try_from(con.fel)
                .ok()
                .filter(|v| (-1000..=1000).contains(v))
                .ok_or_else(|| {
                    format!(
                        "bake: consumable `{}` fel {} outside ±1000",
                        con.id, con.fel
                    )
                })?;
            let bleed = i16::try_from(con.bleed)
                .ok()
                .filter(|v| (-(sim_core::survival::BLEED_MAX as i16)..=0).contains(v))
                .ok_or_else(|| {
                    format!(
                        "bake: consumable `{}` bleed {} outside -{}..=0",
                        con.id,
                        con.bleed,
                        sim_core::survival::BLEED_MAX
                    )
                })?;
            // Ticks in a byte, the draw's resolution: 8.5 s is a ceiling
            // no use nears.
            let use_ticks =
                u8::try_from(con.use_seconds.saturating_mul(TICK_HZ)).map_err(|_| {
                    format!(
                        "bake: consumable `{}` use_seconds {} overflows",
                        con.id, con.use_seconds
                    )
                })?;
            let leaves = match &con.leaves {
                Some(l) => self
                    .item_index(l)
                    .ok_or_else(|| format!("bake: consumable `{}` leaves no item `{l}`", con.id))?,
                None => sim_core::gather::NO_ITEM,
            };
            if con.leaves_pm > 1000 || (leaves == sim_core::gather::NO_ITEM) != (con.leaves_pm == 0)
            {
                return Err(format!(
                    "bake: consumable `{}` leaves_pm {} does not match its leaves",
                    con.id, con.leaves_pm
                ));
            }
            let (brew, brew_amount) = match con.brew {
                None => (0, 0),
                // Degrees to tenths; a ward's per cent to per mille.
                Some(k) => (
                    k.code() + 1,
                    u16f(con.brew_amount.saturating_mul(10), "brew_amount")?,
                ),
            };
            if brew > 0 && con.brew_minutes == 0 {
                return Err(format!("bake: tea `{}` lasts no time", con.id));
            }
            sc.consumable[idx] = ConsumableDef {
                health,
                food: u16f(con.food, "food")?,
                water: u16f(con.water, "water")?,
                seconds,
                fel,
                bleed,
                use_ticks,
                leaves,
                leaves_pm: con.leaves_pm as u16,
                brew,
                brew_amount,
                brew_floor_dc: con.brew_floor_c.map_or(sim_core::exposure::NO_FLOOR, |c| {
                    (c.clamp(-100, 100) * 10) as i16
                }),
                brew_s: u16f(con.brew_minutes.saturating_mul(60), "brew_minutes")?,
            };
            sc.belt_recovery[idx] = con.belt_recovery;
            sc.revive[idx] = con.revive;
        }
        for v in sc.vessels() {
            if sc.consumable[v.item as usize].is_food() {
                // A vessel is drunk from by its water, a sip at a time: a
                // consumable row on it would eat the vessel.
                return Err("bake: a survival vessel is also a consumable".to_string());
            }
        }
        Ok(sc)
    }

    /// The backpack despawn ladder: `[backpack]`'s base minutes and the
    /// per-rarity multipliers, resolved against every item's declared
    /// rarity into one lifetime-in-ticks row per item index. The sim then
    /// never sees a rarity, a minute, or a multiplier — only "this item
    /// keeps a bag alive this many ticks", which is the whole reason the
    /// max-over-contents rule is two comparisons and no table lookup
    /// chain (CLAUDE.md wall 7).
    ///
    /// `validate::structural` has already refused a zero base and a
    /// ladder that does not rise strictly with rarity; what this adds is
    /// the arithmetic refusal — a product that overflows the sim's u32
    /// tick field is a content bug, not a saturated bag.
    /// The oven table: the one fuel row and every cook row, with seconds
    /// resolved to ticks the way a recipe's are.
    ///
    /// `validate::structural` has already refused rows naming items that
    /// do not exist and a fuel that burns for no time; what this adds is
    /// the arithmetic and capacity refusals, which are the sim's and not
    /// the content's — a table past `MAX_COOK_ROWS` is a refused boot
    /// rather than a silently truncated tail, because a row the sim never
    /// sees is a transformation the player is told about and cannot
    /// perform.
    pub fn bake_cooking(&self) -> Result<CookContent, String> {
        let mut cc = CookContent::EMPTY;
        let f = &self.fuel;
        cc.fuel_item = self
            .item_index(&f.item)
            .ok_or_else(|| format!("bake: fuel `{}` names no item", f.item))?;
        cc.byproduct = self
            .item_index(&f.byproduct)
            .ok_or_else(|| format!("bake: fuel byproduct `{}` names no item", f.byproduct))?;
        cc.fuel_ticks = f
            .seconds
            .checked_mul(TICK_HZ)
            .ok_or_else(|| format!("bake: fuel burn {} s overflows the tick span", f.seconds))?;
        cc.byproduct_pct = u16::try_from(f.byproduct_pct)
            .map_err(|_| format!("bake: fuel byproduct_pct {} overflows u16", f.byproduct_pct))?;
        // The small generator's fuel (`deployables.toml` `[power]`).
        if let Some(p) = &self.power {
            cc.gen_fuel_item = self
                .item_index(&p.fuel)
                .ok_or_else(|| format!("bake: power fuel `{}` names no item", p.fuel))?;
            cc.gen_fuel_ticks = p.fuel_s.checked_mul(TICK_HZ).ok_or_else(|| {
                format!("bake: power fuel {} s overflows the tick span", p.fuel_s)
            })?;
        }
        if self.cooks.len() > MAX_COOK_ROWS {
            return Err(format!(
                "bake: {} cook rows exceed the sim's {MAX_COOK_ROWS}-row table",
                self.cooks.len()
            ));
        }
        for (i, c) in self.cooks.iter().enumerate() {
            let input = self
                .item_index(&c.input)
                .ok_or_else(|| format!("bake: cook input `{}` names no item", c.input))?;
            let output = self
                .item_index(&c.output)
                .ok_or_else(|| format!("bake: cook output `{}` names no item", c.output))?;
            let ticks = c
                .seconds
                .checked_mul(TICK_HZ)
                .ok_or_else(|| format!("bake: cook `{}` {} s overflows", c.input, c.seconds))?;
            let count = u16::try_from(c.count).map_err(|_| {
                format!(
                    "bake: cook `{}` pays {} units, past a u16",
                    c.input, c.count
                )
            })?;
            cc.rows[i] = CookRow {
                input,
                output,
                count,
                ticks,
                arch: match c.station {
                    CookStation::Fire => ARCH_FIRE,
                    CookStation::Furnace => ARCH_FURNACE,
                    CookStation::Recycler => ARCH_RECYCLER,
                },
            };
        }
        cc.row_count = self.cooks.len() as u16;
        cc.farm = self.bake_farm()?;
        Ok(cc)
    }

    /// The farm (`cooking.toml` `[farm]` and `[[crop]]`, `sim_core::farm`), for
    /// [`Self::bake_cooking`]:
    /// seconds to ticks, plant-seconds to water units (× `TICK_HZ`), the
    /// stage shares made cumulative, and each crop's look resolved. Refuses a
    /// value past its integer and a table past `MAX_CROPS`.
    fn bake_farm(&self) -> Result<sim_core::farm::FarmContent, String> {
        use sim_core::farm::{CropDef, FarmContent, LOOK_NAMES};
        let mut fc = FarmContent::EMPTY;
        let f = &self.farm;
        let item = |id: &str, what: &str| {
            self.item_index(id)
                .ok_or_else(|| format!("bake: farm {what} `{id}` names no item"))
        };
        let ticks = |v: u32, what: &str| {
            v.checked_mul(TICK_HZ)
                .ok_or_else(|| format!("bake: farm {what} {v} overflows a u32 of ticks"))
        };
        fc.water_vessel = item(&f.water, "water")?;
        fc.water_ml = self
            .balance
            .survival
            .vessels
            .iter()
            .find(|v| v.item == f.water)
            .and_then(|v| u16::try_from(v.ml).ok())
            .ok_or_else(|| format!("bake: farm water `{}` is not a vessel", f.water))?;
        fc.skin_wu = ticks(f.skin_water, "skin_water")?;
        fc.planter_cap_wu = ticks(f.planter_water, "planter_water")?;
        fc.rain_wu_s = ticks(f.rain_water, "rain_water")?;
        fc.ripe_ticks = ticks(f.ripe_seconds, "ripe_seconds")?;
        fc.dying_ticks = ticks(f.dying_seconds, "dying_seconds")?;
        let pm = |v: u32, what: &str| {
            u16::try_from(v)
                .ok()
                .filter(|&v| v <= 1000)
                .ok_or_else(|| format!("bake: farm {what} {v} is past 1000 per mille"))
        };
        let pct = |v: u32, what: &str| {
            u8::try_from(v)
                .ok()
                .filter(|&v| v <= 100)
                .ok_or_else(|| format!("bake: farm {what} {v} is past 100 per cent"))
        };
        fc.good_gene_pm = pm(f.good_gene_pm, "good_gene_pm")?;
        fc.bad_w_pm = pm(f.bad_w_pm, "bad_w_pm")?;
        fc.g_pct = pct(f.g_pct, "g_pct")?;
        fc.y_pct = pct(f.y_pct, "y_pct")?;
        fc.h_pct = pct(f.h_pct, "h_pct")?;
        fc.w_pct = pct(f.w_pct, "w_pct")?;
        fc.clone_y_per = u8::try_from(f.clone_y_per)
            .ok()
            .filter(|&v| v > 0)
            .ok_or_else(|| {
                format!(
                    "bake: farm clone_y_per {} is not within 1..=255",
                    f.clone_y_per
                )
            })?;
        fc.ground_cap_wu = ticks(f.ground_water, "ground_water")?;
        fc.ground_rain_wu_s = ticks(f.ground_rain, "ground_rain")?;
        fc.catcher_cap_wu = ticks(f.catcher_water, "catcher_water")?;
        fc.catcher_rain_wu_s = ticks(f.catcher_rain, "catcher_rain")?;
        fc.catcher_flow_wu_s = ticks(f.catcher_flow, "catcher_flow")?;
        fc.catcher_reach_cm = u16::try_from(f.catcher_reach_cm).map_err(|_| {
            format!(
                "bake: farm catcher_reach_cm {} is past a u16",
                f.catcher_reach_cm
            )
        })?;
        for (name, v) in &f.soil {
            let b = sim_core::terrain::BIOME_NAMES
                .iter()
                .position(|n| n == name)
                .ok_or_else(|| format!("bake: farm soil names no biome `{name}`"))?;
            fc.soil_pm[b] = pm(*v, "soil")?;
        }
        let mut sum = 0u32;
        for (k, pct) in f.stage_pct.iter().enumerate() {
            sum += *pct as u32;
            fc.stage_end_pct[k] = u8::try_from(sum)
                .map_err(|_| format!("bake: farm stage_pct sums past 255 ({sum})"))?;
        }
        if self.crops.len() > sim_core::limits::MAX_CROPS {
            return Err(format!(
                "bake: {} crops exceed the sim's {}-row table",
                self.crops.len(),
                sim_core::limits::MAX_CROPS
            ));
        }
        for (k, c) in self.crops.iter().enumerate() {
            let look = LOOK_NAMES
                .iter()
                .position(|n| n.eq_ignore_ascii_case(&c.look))
                .ok_or_else(|| format!("bake: crop `{}` has no look `{}`", c.id, c.look))?;
            let grow_ticks = ticks(c.seconds, "crop seconds")?;
            if grow_ticks.checked_mul(1000).is_none() {
                return Err(format!(
                    "bake: crop `{}` grows {} s, past a u32 of milli-ticks",
                    c.id, c.seconds
                ));
            }
            fc.crops[k] = CropDef {
                look: look as u8,
                seed: item(&c.seed, "crop seed")?,
                yield_item: item(&c.yield_item, "crop yield")?,
                count: u16::try_from(c.count).map_err(|_| {
                    format!("bake: crop `{}` pays {} units, past a u16", c.id, c.count)
                })?,
                grow_ticks,
                clones: u8::try_from(c.clones)
                    .map_err(|_| format!("bake: crop `{}` clones {} past a u8", c.id, c.clones))?,
            };
        }
        fc.crop_count = self.crops.len() as u8;
        Ok(fc)
    }

    /// The research table: what may be learned, what it unlocks, and what
    /// it is paid in (`content/research.toml`, `sim-core/research.rs`).
    ///
    /// The recipe is resolved HERE, from the item, which is the whole
    /// reason the file names an item and never a recipe id: the two cannot
    /// then disagree about which thing was learned, and a row for an item
    /// nothing crafts is a bake error rather than a coin sink that unlocks
    /// nothing.
    pub fn bake_research(&self) -> Result<ResearchContent, String> {
        let mut rc = ResearchContent::EMPTY;
        rc.coin = self.item_index(&self.research_coin.item).ok_or_else(|| {
            format!(
                "bake: research coin `{}` names no item",
                self.research_coin.item
            )
        })?;
        // The table's paper and its wait (research table v1). Validate has
        // held the paper to a stack of one with no ceiling and the wait to
        // a u16 of ticks; the resolves here can only fail on a bug there.
        rc.blueprint = self
            .item_index(&self.research_table.blueprint)
            .ok_or_else(|| {
                format!(
                    "bake: research blueprint `{}` names no item",
                    self.research_table.blueprint
                )
            })?;
        rc.table_ticks = self
            .research_table
            .seconds
            .checked_mul(TICK_HZ)
            .and_then(|t| u16::try_from(t).ok())
            .filter(|&t| t > 0)
            .ok_or_else(|| {
                format!(
                    "bake: a {} s research is not 1..={} ticks",
                    self.research_table.seconds,
                    u16::MAX
                )
            })?;
        if self.research.len() > MAX_RESEARCH_ROWS {
            return Err(format!(
                "bake: {} research rows exceed the sim's {MAX_RESEARCH_ROWS}-row table",
                self.research.len()
            ));
        }
        for (i, r) in self.research.iter().enumerate() {
            let item = self
                .item_index(&r.item)
                .ok_or_else(|| format!("bake: research item `{}` names no item", r.item))?;
            let recipe_id = self
                .recipes
                .iter()
                .find(|c| c.output == r.item)
                .ok_or_else(|| {
                    format!(
                        "bake: research row `{}` unlocks nothing — no recipe outputs it",
                        r.item
                    )
                })?;
            let recipe = self.recipe_index(&recipe_id.id).expect("own id resolves");
            let cost = u16::try_from(r.cost)
                .map_err(|_| format!("bake: research `{}` costs {}, past a u16", r.item, r.cost))?;
            // The tree edge: the parent is named by ITEM and stored as the
            // parent row's RECIPE index, because the mask the sim checks
            // is over recipes (tech tree v0). Validate has already walked
            // the graph — this resolve can only fail on a bug there, so
            // it errors rather than defaulting.
            let requires = match &r.requires {
                None => NO_RECIPE,
                Some(parent_item) => {
                    let parent = self
                        .recipes
                        .iter()
                        .find(|c| &c.output == parent_item)
                        .ok_or_else(|| {
                            format!(
                                "bake: research row `{}` requires `{parent_item}`, \
                                 which no recipe outputs",
                                r.item
                            )
                        })?;
                    self.recipe_index(&parent.id).expect("own id resolves")
                }
            };
            // The mask the sim sets and asks is a bit per recipe index:
            // a row past it could be researched and never learned.
            let past = |r: u16| r != NO_RECIPE && r as usize >= sim_core::limits::KNOWN_MASK_BITS;
            if past(recipe) || past(requires) {
                return Err(format!(
                    "bake: research row `{}` names a recipe past the {}-bit blueprint mask",
                    r.item,
                    sim_core::limits::KNOWN_MASK_BITS
                ));
            }
            rc.rows[i] = ResearchRow {
                item,
                recipe,
                cost,
                requires,
            };
        }
        rc.row_count = self.research.len() as u16;
        Ok(rc)
    }

    pub fn bake_backpack(&self) -> Result<BackpackContent, String> {
        if self.items.len() > MAX_ITEM_DEFS {
            return Err(format!(
                "bake: {} items exceed the sim's {MAX_ITEM_DEFS}-def table",
                self.items.len()
            ));
        }
        let bp = &self.balance.backpack;
        let base_ticks = bp
            .despawn_base_min
            .checked_mul(60)
            .and_then(|s| s.checked_mul(TICK_HZ))
            .ok_or_else(|| {
                format!(
                    "bake: backpack base {} min overflows the tick field",
                    bp.despawn_base_min
                )
            })?;
        if base_ticks == 0 {
            return Err("bake: a zero backpack base would disarm the drop".to_string());
        }
        let mults = bp.mults();
        let mut bc = BackpackContent::EMPTY;
        bc.base_ticks = base_ticks;
        if bp.body_drops.len() > sim_core::backpack::MAX_BODY_DROPS {
            return Err(format!(
                "bake: [backpack] body_drops has {} rows, past the sim's {}",
                bp.body_drops.len(),
                sim_core::backpack::MAX_BODY_DROPS
            ));
        }
        for (i, d) in bp.body_drops.iter().enumerate() {
            let item = self
                .item(&d.item)
                .ok_or_else(|| format!("bake: [backpack] body_drops unknown `{}`", d.item))?;
            if d.count == 0 || d.count > item.stack {
                return Err(format!(
                    "bake: [backpack] body_drops `{}` count {} must be 1..={} (one stack)",
                    d.item, d.count, item.stack
                ));
            }
            bc.body[i] = ItemStack {
                item: self.item_index(&d.item).expect("own id"),
                count: u16::try_from(d.count)
                    .map_err(|_| format!("bake: [backpack] `{}` count overflows", d.item))?,
                cond: u16::try_from(item.condition_max)
                    .map_err(|_| format!("bake: [backpack] `{}` condition overflows", d.item))?,
                skin: 0,
                ..ItemStack::EMPTY
            };
        }
        for item in &self.items {
            let idx = self.item_index(&item.id).expect("own id") as usize;
            let mult = mults[item.rarity.canon() as usize];
            bc.despawn_ticks[idx] = base_ticks.checked_mul(mult).ok_or_else(|| {
                format!(
                    "bake: `{}` lifetime ({base_ticks} ticks × {mult}) overflows the tick field",
                    item.id
                )
            })?;
        }
        Ok(bc)
    }

    /// The loot tables: `content/loot.toml`'s weighted rows resolved into
    /// item indices, with the weight sum baked once so the sim's roll is a
    /// multiply-shift and a walk rather than a sum-then-walk.
    ///
    /// The container **name** is content and the container **index** is
    /// code (`loot::LOOT_*`), the same split `bake_deployables` makes for
    /// archetypes: content may re-price a barrel, and it may not invent a
    /// container the sim has no verb for. A table naming an unknown
    /// container is therefore a bake refusal, not a silently ignored row —
    /// silently ignoring it is how you ship a crate table that never
    /// spawns and never says so.
    ///
    /// `validate::structural` has already refused a zero-weight row, an
    /// empty table, a bad count range and zero hits; what this adds is the
    /// arithmetic refusal — a weight or count past the sim's `u16` field,
    /// and a weight sum past `u32`.
    pub fn bake_loot(&self) -> Result<LootContent, String> {
        if self.loot_tables.len() > MAX_LOOT_TABLES {
            return Err(format!(
                "bake: {} loot tables exceed the sim's {MAX_LOOT_TABLES}-table store",
                self.loot_tables.len()
            ));
        }
        let mut lc = LootContent::EMPTY;
        for l in &self.loot_tables {
            let which = container_index(&l.container).ok_or_else(|| {
                format!(
                    "bake: loot `{}` names container `{}`, which the sim has no verb for",
                    l.id, l.container
                )
            })?;
            if l.entries.len() > MAX_LOOT_ENTRIES {
                return Err(format!(
                    "bake: loot `{}` has {} rows, past the sim's {MAX_LOOT_ENTRIES}",
                    l.id,
                    l.entries.len()
                ));
            }
            let small = |v: u32, what: &str| -> Result<u16, String> {
                u16::try_from(v)
                    .map_err(|_| format!("bake: loot `{}` {what} {v} overflows the sim", l.id))
            };
            // Wall 4: the roll loop is per-tick work driven by a content
            // number, so the number needs a cap and a stated policy.
            // Policy is refusal at boot, `MAX_LOOT_ENTRIES`'s policy — a
            // clamp would pay a table that silently rolls fewer times than
            // it reads as rolling, which is worse than not booting.
            if l.rolls_max as usize > MAX_LOOT_ROLLS {
                return Err(format!(
                    "bake: loot `{}` rolls up to {}, past the sim's {MAX_LOOT_ROLLS} per smash",
                    l.id, l.rolls_max
                ));
            }
            let mut t = LootTableDef::INERT;
            t.rolls_min = small(l.rolls_min, "rolls_min")?;
            t.rolls_max = small(l.rolls_max, "rolls_max")?;
            t.hits = small(l.hits, "hits")?;
            t.len = l.entries.len() as u16;
            for (i, e) in l.entries.iter().enumerate() {
                let item = self
                    .item_index(&e.item)
                    .ok_or_else(|| format!("bake: loot `{}` names unknown `{}`", l.id, e.item))?;
                t.entries[i] = LootEntryDef {
                    item,
                    weight: small(e.weight, "weight")?,
                    count_min: small(e.count_min, "count_min")?,
                    count_max: small(e.count_max, "count_max")?,
                };
                t.total_weight = t
                    .total_weight
                    .checked_add(e.weight)
                    .ok_or_else(|| format!("bake: loot `{}` weight sum overflows", l.id))?;
            }
            // The guaranteed rows (loot guaranteed column v0): refused past
            // the store rather than clamped, `MAX_LOOT_ENTRIES`'s policy — a
            // table that silently dropped a certain payout would read as
            // paying it.
            if l.guaranteed.len() > MAX_LOOT_GUARANTEED {
                return Err(format!(
                    "bake: loot `{}` has {} guaranteed rows, past the sim's {MAX_LOOT_GUARANTEED}",
                    l.id,
                    l.guaranteed.len()
                ));
            }
            t.guaranteed_len = l.guaranteed.len() as u16;
            for (i, g) in l.guaranteed.iter().enumerate() {
                let item = self.item_index(&g.item).ok_or_else(|| {
                    format!("bake: loot `{}` guarantees unknown `{}`", l.id, g.item)
                })?;
                t.guaranteed[i] = LootEntryDef {
                    item,
                    weight: 0,
                    count_min: small(g.count_min, "count_min")?,
                    count_max: small(g.count_max, "count_max")?,
                };
            }
            lc.tables[which] = t;
        }
        Ok(lc)
    }
    /// The skin catalog (`sim_core::skin`): each row's catalog id and the
    /// item row it fits, in file order, which is the row order a player's
    /// owned set indexes. Names, tints and prices are not the sim's business
    /// and stay here for the server's wire catalog.
    pub fn bake_skins(&self) -> Result<SkinContent, String> {
        if self.skins.len() > MAX_SKINS {
            return Err(format!(
                "skins: {} rows, limit {MAX_SKINS}",
                self.skins.len()
            ));
        }
        let mut sc = SkinContent::EMPTY;
        for (i, s) in self.skins.iter().enumerate() {
            let covers = self
                .item_index(&s.covers)
                .ok_or_else(|| format!("skin `{}` covers `{}`: not an item", s.id, s.covers))?;
            sc.defs[i] = SkinDef {
                catalog: s.catalog,
                covers,
                unlock: s.unlock,
            };
        }
        sc.count = self.skins.len() as u16;
        Ok(sc)
    }

    /// The town's vendor offers (`sim_core::vend`), vendor-major in file
    /// order: the wire's offer index. Refuses what the sim could not honour
    /// and any table a player could farm: junk on exactly one side of every
    /// offer, and buying anything must cost more junk than selling it back
    /// fetches — directly or after a recycler has turned it into other
    /// things SALVAGE buys.
    pub fn bake_vend(&self) -> Result<sim_core::vend::VendContent, String> {
        use sim_core::limits::{MAX_VENDORS, MAX_VEND_OFFERS};
        if self.vendors.len() > MAX_VENDORS {
            return Err(format!(
                "sites: {} vendors, {MAX_VENDORS} kiosks",
                self.vendors.len()
            ));
        }
        let junk = self
            .item_index("item.junk")
            .ok_or("sites: no item.junk to trade in")?;
        let mut vc = sim_core::vend::VendContent::EMPTY;
        let mut n = 0usize;
        for (v, vendor) in self.vendors.iter().enumerate() {
            if vendor.name.is_empty() || vendor.name.len() > 16 {
                return Err(format!("sites: vendor {v} name must be 1..=16 bytes"));
            }
            for o in &vendor.offer {
                let pay = self
                    .item_index(&o.pay)
                    .ok_or_else(|| format!("sites: {}: `{}` is not an item", vendor.name, o.pay))?;
                let get = self
                    .item_index(&o.get)
                    .ok_or_else(|| format!("sites: {}: `{}` is not an item", vendor.name, o.get))?;
                if (pay == junk) == (get == junk) {
                    return Err(format!(
                        "sites: {}: {} -> {}: junk must be on exactly one side",
                        vendor.name, o.pay, o.get
                    ));
                }
                if o.pay_n == 0 || o.get_n == 0 {
                    return Err(format!("sites: {}: a zero count", vendor.name));
                }
                if n == MAX_VEND_OFFERS {
                    return Err(format!("sites: more than {MAX_VEND_OFFERS} offers"));
                }
                let unlock = match &o.unlock {
                    None => sim_core::works::NO_UNLOCK,
                    Some(u) => self.unlock_code(u).ok_or_else(|| {
                        format!("sites: {}: `{u}` is not unlocked by any work", vendor.name)
                    })?,
                };
                vc.offers[n] = sim_core::vend::VendOffer {
                    vendor: v as u8,
                    pay,
                    pay_n: o.pay_n,
                    get,
                    get_n: o.get_n,
                    unlock,
                };
                n += 1;
            }
        }
        vc.count = n as u16;
        // No arbitrage. Junk per unit as a fraction, compared by cross-
        // multiplying in u64 so nothing rounds.
        let offers = &vc.offers[..n];
        // Best junk per unit SALVAGE pays for an item: (junk, units).
        let sell_rate = |item: u16| -> (u64, u64) {
            let mut best = (0u64, 1u64);
            for o in offers.iter().filter(|o| o.pay == item && o.get == junk) {
                let r = (o.get_n as u64, o.pay_n as u64);
                if r.0 * best.1 > best.0 * r.1 {
                    best = r;
                }
            }
            best
        };
        for o in offers.iter().filter(|o| o.pay == junk) {
            let item = o.get;
            // Price per unit: pay_n / get_n junk.
            let (price_j, price_u) = (o.pay_n as u64, o.get_n as u64);
            let (sell_j, sell_u) = sell_rate(item);
            if sell_j * price_u >= price_j * sell_u {
                return Err(format!(
                    "sites: {} sells back for as much as it costs",
                    self.item_id(item)
                ));
            }
            // Through a recycler: every row out of this item, valued at
            // SALVAGE's best rate (junk itself at one).
            let mut value = (0u64, 1u64);
            for c in self.cooks.iter().filter(|c| {
                matches!(c.station, crate::schema::CookStation::Recycler)
                    && self.item_index(&c.input) == Some(item)
            }) {
                let Some(out) = self.item_index(&c.output) else {
                    continue;
                };
                let (j, u) = if out == junk { (1, 1) } else { sell_rate(out) };
                // value += count * j / u
                value = (value.0 * u + c.count as u64 * j * value.1, value.1 * u);
            }
            if value.0 * price_u >= price_j * value.1 {
                return Err(format!(
                    "sites: {} recycles into more junk than it costs",
                    self.item_id(item)
                ));
            }
        }
        Ok(vc)
    }

    /// The keycard each ziggurat door takes (`monument::DOORS`), as item
    /// indices. A door naming an item content lacks is a refused boot.
    pub fn bake_cards(&self) -> Result<[u16; sim_core::monument::CARD_DOORS], String> {
        let mut out = [sim_core::gather::NO_ITEM; sim_core::monument::CARD_DOORS];
        for (d, door) in sim_core::monument::DOORS.iter().enumerate() {
            out[d] = self
                .item_index(door.card)
                .ok_or_else(|| format!("monument: door {d} takes `{}`, not an item", door.card))?;
        }
        Ok(out)
    }

    /// Every unlock id a work grants, floor or ceiling, sorted: an unlock's
    /// code is its rank + 1 (`sim_core::works::NO_UNLOCK` is 0).
    pub fn unlock_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .works
            .iter()
            .flat_map(|w| [w.floor_unlock.clone(), w.ceiling_unlock.clone()])
            .flatten()
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// The code of unlock `id`: rank + 1 among [`Self::unlock_ids`].
    pub fn unlock_code(&self, id: &str) -> Option<u8> {
        self.unlock_ids()
            .iter()
            .position(|u| u == id)
            .map(|i| i as u8 + 1)
    }

    /// Each unlock's display name, code order (code 1 first): the id after
    /// `unlock.`, upper case, underscores as spaces.
    pub fn bake_unlock_names(&self) -> Vec<String> {
        self.unlock_ids()
            .iter()
            .map(|u| {
                u.trim_start_matches("unlock.")
                    .replace('_', " ")
                    .to_uppercase()
            })
            .collect()
    }

    /// Each work's name, file order.
    pub fn bake_work_names(&self) -> Vec<String> {
        self.works.iter().map(|w| w.name.clone()).collect()
    }

    /// What one unit of every item is worth on the standings, hundredths of
    /// a farm-minute, by sim item index (`server::standings`).
    pub fn bake_worth(&self) -> Vec<u32> {
        let mut out = vec![0u32; self.items.len()];
        for it in &self.items {
            if let Some(i) = self.item_index(&it.id) {
                let w = crate::balance::worth_minutes(self, &it.id) * 100.0;
                // What a kiosk sells rounds down, or the rounding itself
                // would make buying it pay.
                let w = match crate::balance::kiosk_price(self, &it.id) {
                    Some(_) => (w + 1e-6).floor(),
                    None => w.round(),
                };
                out[i as usize] = w.clamp(0.0, u32::MAX as f64) as u32;
            }
        }
        out
    }

    /// The works and their effects (`sim_core::works`, `content/arc.toml`).
    /// Hours become ticks and metres centimetres here; every reference is
    /// resolved or the boot is refused.
    pub fn bake_arc(&self) -> Result<sim_core::works::WorksContent, String> {
        use sim_core::limits::{MAX_ARC_EFFECTS, MAX_UNLOCKS, MAX_WORKS, MAX_WORK_INPUTS, TICK_HZ};
        use sim_core::works::{ArcEffect, WorkDef, WorkInput, WorksContent};
        let ids = self.unlock_ids();
        if ids.len() > MAX_UNLOCKS {
            return Err(format!(
                "arc: {} unlocks, the sim holds {MAX_UNLOCKS}",
                ids.len()
            ));
        }
        for (id, name) in ids.iter().zip(self.bake_unlock_names()) {
            if name.len() > UNLOCK_NAME_BYTES {
                return Err(format!(
                    "arc: `{id}` shows as `{name}`, over {UNLOCK_NAME_BYTES} bytes"
                ));
            }
        }
        if self.works.len() > MAX_WORKS {
            return Err(format!(
                "arc: {} works, the sim holds {MAX_WORKS}",
                self.works.len()
            ));
        }
        if self.arc_effects.len() > MAX_ARC_EFFECTS {
            return Err(format!("arc: more than {MAX_ARC_EFFECTS} effects"));
        }
        let a = &self.arc;
        if a.quiet_burn_pct > 100 || a.busy_players < a.quiet_players {
            return Err("arc: quiet_burn_pct is 0..=100 and busy_players ≥ quiet_players".into());
        }
        if !(24..=2160).contains(&a.wipe_hours) {
            return Err("arc: wipe_hours is 24..=2160".into());
        }
        let mut wc = WorksContent::EMPTY;
        wc.quiet_players = a.quiet_players;
        wc.busy_players = a.busy_players;
        wc.quiet_burn_pct = a.quiet_burn_pct;
        let hour = 3600 * TICK_HZ as u64;
        let code = |u: &Option<String>, w: &str| -> Result<u8, String> {
            match u {
                None => Ok(sim_core::works::NO_UNLOCK),
                Some(u) if u.starts_with("unlock.") => Ok(self.unlock_code(u).expect("own id")),
                Some(u) => Err(format!("arc: {w}: `{u}` must start `unlock.`")),
            }
        };
        for (k, w) in self.works.iter().enumerate() {
            if !w.id.starts_with("work.") || w.name.is_empty() || w.name.len() > WORK_NAME_BYTES {
                return Err(format!(
                    "arc: work {k}: id must start `work.`, name 1..={WORK_NAME_BYTES} bytes"
                ));
            }
            if !(1..=4).contains(&w.act) {
                return Err(format!("arc: {}: act is 1..=4", w.id));
            }
            if w.opens_hour > w.fallback_hour {
                return Err(format!("arc: {}: opens_hour ≤ fallback_hour", w.id));
            }
            if w.fallback_hour > a.wipe_hours {
                return Err(format!(
                    "arc: {}: falls back at hour {}, after the {}-hour wipe",
                    w.id, w.fallback_hour, a.wipe_hours
                ));
            }
            if w.countdown_hours > w.fallback_hour - w.opens_hour {
                return Err(format!(
                    "arc: {}: countdown_hours fits between opens_hour and fallback_hour",
                    w.id
                ));
            }
            if w.inputs.is_empty() || w.inputs.len() > MAX_WORK_INPUTS {
                return Err(format!("arc: {}: 1..={MAX_WORK_INPUTS} inputs", w.id));
            }
            let site = match w.site.as_str() {
                "town" => sim_core::spot::SITE_TOWN,
                "ziggurat" => sim_core::spot::SITE_ZIGGURAT,
                kind => {
                    let k = [
                        "mast", "ruin", "tower", "stones", "yard", "anvil", "arch", "spires",
                    ]
                    .iter()
                    .position(|n| *n == kind)
                    .ok_or_else(|| format!("arc: {}: no site `{kind}`", w.id))?;
                    sim_core::spot::SITE_LANDMARK0 + k as u8
                }
            };
            let cm = |m: f32| -> Result<i16, String> {
                if !(-300.0..=300.0).contains(&m) {
                    return Err(format!("arc: {}: `at` is within 300 m of the site", w.id));
                }
                Ok((m * 100.0).round() as i16)
            };
            let fuel = self
                .item_index(&w.fuel)
                .ok_or_else(|| format!("arc: {}: fuel `{}` is not an item", w.id, w.fuel))?;
            let mut def = WorkDef {
                spot: sim_core::spot::Spot {
                    site,
                    nth: w.nth,
                    x_cm: cm(w.at[0])?,
                    y_cm: cm(w.at[1])?,
                    z_cm: cm(w.at[2])?,
                },
                act: w.act,
                opens_at: w.opens_hour as u64 * hour,
                fallback_at: w.fallback_hour as u64 * hour,
                countdown: w.countdown_hours as u64 * hour,
                ends: false,
                floor: code(&w.floor_unlock, &w.id)?,
                ceiling: code(&w.ceiling_unlock, &w.id)?,
                fuel,
                fuel_max: w.fuel_max,
                burn_per_hour: w.burn_per_hour,
                n_inputs: w.inputs.len() as u8,
                inputs: [WorkInput::default(); MAX_WORK_INPUTS],
            };
            if w.burn_per_hour > 1_000_000 || w.fuel_max > 1_000_000 {
                return Err(format!(
                    "arc: {}: fuel_max and burn_per_hour ≤ 1,000,000",
                    w.id
                ));
            }
            for (i, s) in w.inputs.iter().enumerate() {
                let item = self
                    .item_index(&s.item)
                    .ok_or_else(|| format!("arc: {}: input `{}` is not an item", w.id, s.item))?;
                if s.count == 0 || s.count > 10_000_000 {
                    return Err(format!("arc: {}: input counts are 1..=10,000,000", w.id));
                }
                def.inputs[i] = WorkInput {
                    item,
                    need: s.count,
                };
            }
            if def.is_finale() {
                if def.countdown != def.fallback_at - def.opens_at
                    || def.fuel_max > 0
                    || (def.floor, def.ceiling)
                        != (sim_core::works::NO_UNLOCK, sim_core::works::NO_UNLOCK)
                    || w.convoy_carriers > 0
                {
                    return Err(format!(
                        "arc: {}: act 4 is the finale: countdown_hours is its whole window, \
                         and it has no tank, unlock or convoy",
                        w.id
                    ));
                }
                if self.works[..k].iter().any(|o| o.act == w.act) {
                    return Err(format!("arc: {}: one finale ends a wipe", w.id));
                }
            }
            wc.defs[k] = def;
            if w.convoy_carriers > 0 || w.convoy_minutes > 0 {
                if w.convoy_carriers == 0
                    || w.convoy_carriers as usize > sim_core::limits::MAX_CONVOY
                    || !(1..=24 * 60).contains(&w.convoy_minutes)
                {
                    return Err(format!(
                        "arc: {}: a convoy is 1..={} carriers every 1..=1440 minutes",
                        w.id,
                        sim_core::limits::MAX_CONVOY
                    ));
                }
                if w.act <= 2 || wc.convoy_work != sim_core::works::NO_CONVOY {
                    return Err(format!(
                        "arc: {}: convoys feed one work, the war effort past act II",
                        w.id
                    ));
                }
                wc.convoy_work = k as u8;
                wc.convoy_carriers = w.convoy_carriers;
                wc.convoy_every = w.convoy_minutes as u64 * 60 * TICK_HZ as u64;
            }
        }
        let s = &self.seal;
        let ticks = |m: u32| (1..=600).contains(&m).then(|| m * 60 * TICK_HZ);
        wc.seal = match (
            u16::try_from(s.hp),
            ticks(s.open_minutes),
            ticks(s.mend_minutes),
        ) {
            (Ok(hp), Some(open_ticks), Some(mend_ticks)) if hp > 0 => sim_core::lab::SealDef {
                hp,
                open_ticks,
                mend_ticks,
            },
            _ => {
                return Err(format!(
                    "arc: [seal] hp {} for {} min, mending in {}: hp is 1–65535 and each \
                     span 1–600 minutes",
                    s.hp, s.open_minutes, s.mend_minutes
                ))
            }
        };
        wc.count = self.works.len() as u8;
        for (i, e) in self.arc_effects.iter().enumerate() {
            let unlock = self
                .unlock_code(&e.unlock)
                .ok_or_else(|| format!("arc: effect {i}: no work unlocks `{}`", e.unlock))?;
            let knob = match e.knob.as_str() {
                "smelt_pct" => sim_core::works::KNOB_SMELT_PCT,
                "heal_pct" => sim_core::works::KNOB_HEAL_PCT,
                "research_pct" => sim_core::works::KNOB_RESEARCH_PCT,
                "gather_pct" => sim_core::works::KNOB_GATHER_PCT,
                "extract_pct" => sim_core::works::KNOB_EXTRACT_PCT,
                "notice_pct" => sim_core::works::KNOB_NOTICE_PCT,
                k => return Err(format!("arc: effect {i}: no knob `{k}`")),
            };
            if e.pct == 0 || e.pct > 1000 {
                return Err(format!("arc: effect {i}: pct is 1..=1000"));
            }
            wc.effects[i] = ArcEffect {
                unlock,
                knob,
                pct: e.pct,
            };
        }
        wc.n_effects = self.arc_effects.len() as u8;
        // Extraction: the work whose floor is this unlock is the exchange,
        // and JUNK is what leaves through it (`WORLD.md` §4).
        if let Some(u) = self.unlock_code(EXTRACT_UNLOCK) {
            if !self
                .works
                .iter()
                .any(|w| w.floor_unlock.as_deref() == Some(EXTRACT_UNLOCK))
            {
                return Err(format!(
                    "arc: `{EXTRACT_UNLOCK}` must be a work's floor — extraction is \
                     guaranteed, never only while something burns"
                ));
            }
            wc.extract_unlock = u;
            wc.coin = self
                .item_index(EXTRACT_COIN)
                .ok_or_else(|| format!("arc: extraction needs the coin `{EXTRACT_COIN}`"))?;
        }
        Ok(wc)
    }

    /// A spot from content's `site`, `nth` and `at` (`sim_core::spot`).
    fn spot_of(
        &self,
        what: &str,
        site: &str,
        nth: u8,
        at: [f32; 3],
    ) -> Result<sim_core::spot::Spot, String> {
        let site = match site {
            "town" => sim_core::spot::SITE_TOWN,
            "ziggurat" => sim_core::spot::SITE_ZIGGURAT,
            kind => {
                let k = [
                    "mast", "ruin", "tower", "stones", "yard", "anvil", "arch", "spires",
                ]
                .iter()
                .position(|n| *n == kind)
                .ok_or_else(|| format!("arc: {what}: no site `{kind}`"))?;
                sim_core::spot::SITE_LANDMARK0 + k as u8
            }
        };
        let cm = |m: f32| -> Result<i16, String> {
            if !(-300.0..=300.0).contains(&m) {
                return Err(format!("arc: {what}: `at` is within 300 m of the site"));
            }
            Ok((m * 100.0).round() as i16)
        };
        Ok(sim_core::spot::Spot {
            site,
            nth,
            x_cm: cm(at[0])?,
            y_cm: cm(at[1])?,
            z_cm: cm(at[2])?,
        })
    }

    /// The glyph mask of `chars`: bit `g` for each character's place in the
    /// alphabet.
    pub fn glyph_mask(&self, what: &str, chars: &str) -> Result<u64, String> {
        let mut mask = 0u64;
        for ch in chars.chars() {
            let g = self
                .glyphs
                .alphabet
                .chars()
                .position(|a| a == ch)
                .ok_or_else(|| format!("arc: {what}: `{ch}` is not in the alphabet"))?;
            mask |= 1 << g;
        }
        Ok(mask)
    }

    /// Speakers and inscriptions (`sim_core::lore`).
    pub fn bake_lore(&self) -> Result<sim_core::lore::LoreContent, String> {
        use sim_core::limits::{MAX_GLYPHS, MAX_INSCRIPTIONS, MAX_SPEAKERS};
        let alphabet = &self.glyphs.alphabet;
        if alphabet.is_empty() || alphabet.chars().count() > MAX_GLYPHS || !alphabet.is_ascii() {
            return Err(format!(
                "arc: the alphabet is 1..={MAX_GLYPHS} ascii characters"
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        if !alphabet.chars().all(|c| c != ' ' && seen.insert(c)) {
            return Err("arc: the alphabet repeats a character or holds a space".into());
        }
        if self.speakers.len() > MAX_SPEAKERS || self.inscriptions.len() > MAX_INSCRIPTIONS {
            return Err(format!(
                "arc: at most {MAX_SPEAKERS} speakers and {MAX_INSCRIPTIONS} inscriptions"
            ));
        }
        let mut lc = sim_core::lore::LoreContent::EMPTY;
        for (k, sp) in self.speakers.iter().enumerate() {
            if !sp.id.starts_with("speaker.") || sp.name.is_empty() || sp.name.len() > 24 {
                return Err(format!(
                    "arc: speaker {k}: id `speaker.`, name 1..=24 bytes"
                ));
            }
            if sp.topic.is_empty() || sp.topic.len() > sim_core::lore::MAX_TOPICS {
                return Err(format!(
                    "arc: {}: 1..={} topics",
                    sp.id,
                    sim_core::lore::MAX_TOPICS
                ));
            }
            for t in &sp.topic {
                if t.title.is_empty() || t.title.len() > 24 || t.lines.is_empty() {
                    return Err(format!(
                        "arc: {}: a topic needs a title of 1..=24 bytes and lines",
                        sp.id
                    ));
                }
                let mut gifts = [false; 6];
                for l in &t.lines {
                    if l.text.is_empty() || l.text.len() > ARC_TEXT_BYTES {
                        return Err(format!(
                            "arc: {}: a line is 1..={ARC_TEXT_BYTES} bytes",
                            sp.id
                        ));
                    }
                    let when = match &l.when {
                        Some(w) => self
                            .when_of(w)
                            .map_err(|e| format!("arc: {}: {e}", sp.id))?,
                        None => When::Always,
                    };
                    match (when, t.gift.is_some()) {
                        (When::Gift(g), true) => gifts[g as usize] = true,
                        (When::Gift(_), false) | (_, true) => {
                            return Err(format!(
                                "arc: {}: `{}`: gift lines go in a gift topic, and only there",
                                sp.id, t.title
                            ));
                        }
                        _ => {}
                    }
                }
                if let Some(season) = &t.gift {
                    self.gift_set(season)
                        .map_err(|e| format!("arc: {}: {e}", sp.id))?;
                    if gifts[..3] != [true; 3] || !gifts[Gift::Early as usize] {
                        return Err(format!(
                            "arc: {}: `{}` needs a gift:guest, gift:owned, gift:given and gift:early line",
                            sp.id, t.title
                        ));
                    }
                }
                let priced_lines = gifts[Gift::Short as usize] || gifts[Gift::Waiting as usize];
                let all_priced = gifts[Gift::Short as usize] && gifts[Gift::Waiting as usize];
                match (&t.price, priced_lines) {
                    (Some(_), _) if t.gift.is_none() => {
                        return Err(format!(
                            "arc: {}: `{}`: only a gift topic has a price",
                            sp.id, t.title
                        ));
                    }
                    (Some(p), _) if all_priced => {
                        self.topic_price(p)
                            .map_err(|e| format!("arc: {}: `{}`: {e}", sp.id, t.title))?;
                    }
                    (Some(_), _) => {
                        return Err(format!(
                            "arc: {}: `{}` has a price, so it needs a gift:short and a gift:waiting line",
                            sp.id, t.title
                        ));
                    }
                    (None, true) => {
                        return Err(format!(
                            "arc: {}: `{}`: gift:short and gift:waiting lines go in a priced gift",
                            sp.id, t.title
                        ));
                    }
                    (None, false) => {}
                }
            }
            lc.speakers[k] = sim_core::lore::SpeakerDef {
                spot: self.spot_of(&sp.id, &sp.site, sp.nth, sp.at)?,
                topics: sp.topic.len() as u8,
            };
        }
        lc.n_speakers = self.speakers.len() as u8;
        for (k, ins) in self.inscriptions.iter().enumerate() {
            if !ins.id.starts_with("inscription.") {
                return Err(format!(
                    "arc: inscription {k}: id must start `inscription.`"
                ));
            }
            let plain = self.strip_holes(&ins.id, &ins.text)?;
            if plain.is_empty() || ins.text.len() > ARC_TEXT_BYTES {
                return Err(format!(
                    "arc: {}: text is 1..={ARC_TEXT_BYTES} bytes",
                    ins.id
                ));
            }
            self.glyph_mask(&ins.id, &plain.replace(' ', ""))?;
            lc.inscriptions[k] = sim_core::lore::InscriptionDef {
                spot: self.spot_of(&ins.id, &ins.site, ins.nth, ins.at)?,
                teaches: self.glyph_mask(&ins.id, &ins.teaches)?,
            };
        }
        lc.n_inscriptions = self.inscriptions.len() as u8;
        Ok(lc)
    }

    /// `text` with each `{mech.x}` or `{last.crown}` hole checked and removed.
    fn strip_holes(&self, what: &str, text: &str) -> Result<String, String> {
        let mut out = String::new();
        let mut rest = text;
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let close = rest[open..]
                .find('}')
                .ok_or_else(|| format!("arc: {what}: an unclosed `{{`"))?;
            let name = &rest[open + 1..open + close];
            if name != LAST_CROWN && !self.mechanisms.iter().any(|m| m.id == name) {
                return Err(format!("arc: {what}: `{{{name}}}` names no mechanism"));
            }
            rest = &rest[open + close + 1..];
        }
        out.push_str(rest);
        Ok(out)
    }

    /// Every skin row of season `season`, the thing a gift topic gives.
    fn gift_set(&self, season: &str) -> Result<sim_core::skin::SkinSet, String> {
        let mut set = sim_core::skin::SkinSet::EMPTY;
        for (i, s) in self.skins.iter().enumerate() {
            if s.season == season {
                if s.price.is_some() {
                    return Err(format!("gift `{season}`: `{}` is on sale", s.id));
                }
                set.insert(i);
            }
        }
        if set.count() as usize > sim_core::lore::MAX_GIFT_ROWS {
            return Err(format!(
                "gift `{season}`: more than {} rows",
                sim_core::lore::MAX_GIFT_ROWS
            ));
        }
        // An empty gift is legal: whoever asks already holds all of it.
        Ok(set)
    }

    /// A gift topic's price: the item's row and how many, at least one and
    /// no more than one stack of it could hold twice over.
    fn topic_price(&self, p: &crate::schema::Stack) -> Result<(u16, u16), String> {
        let item = self
            .item_index(&p.item)
            .ok_or_else(|| format!("price: `{}` is not an item", p.item))?;
        let count = u16::try_from(p.count)
            .ok()
            .filter(|&c| c > 0)
            .ok_or_else(|| format!("price: {} of `{}` is not 1..=65535", p.count, p.item))?;
        Ok((item, count))
    }

    /// A speaker line's condition.
    fn when_of(&self, w: &str) -> Result<When, String> {
        let (kind, arg) = w
            .split_once(':')
            .ok_or_else(|| format!("`{w}` is not `kind:id`"))?;
        let work = || {
            self.works
                .iter()
                .position(|x| x.id == arg)
                .map(|k| k as u8)
                .ok_or_else(|| format!("`{arg}` is not a work"))
        };
        let unlock = || {
            self.unlock_code(arg)
                .ok_or_else(|| format!("`{arg}` is not an unlock any work grants"))
        };
        Ok(match kind {
            "sealed" => When::Sealed(work()?),
            "open" => When::Open(work()?),
            "lit" => When::Lit(work()?),
            "burning" => When::Burning(work()?),
            "embers" => When::Embers(work()?),
            "counting" => When::Counting(work()?),
            "took" => When::Last(work()?, LastCrown::Took),
            "empty" => When::Last(work()?, LastCrown::Empty),
            "dark" => When::Last(work()?, LastCrown::Dark),
            "holds" => When::Holds(unlock()?),
            "lacks" => When::Lacks(unlock()?),
            "gift" => When::Gift(match arg {
                "guest" => Gift::Guest,
                "owned" => Gift::Owned,
                "given" => Gift::Given,
                "short" => Gift::Short,
                "waiting" => Gift::Waiting,
                "early" => Gift::Early,
                _ => {
                    return Err(format!(
                        "`{w}`: a gift line is guest, owned, given, short, waiting or early"
                    ))
                }
            }),
            _ => return Err(format!("`{kind}` is not a condition")),
        })
    }

    /// Mechanisms (`sim_core::mech`).
    pub fn bake_mechs(&self) -> Result<sim_core::mech::MechContent, String> {
        use sim_core::limits::{MAX_DIALS, MAX_MECHS, TICK_HZ};
        if self.mechanisms.len() > MAX_MECHS {
            return Err(format!("arc: at most {MAX_MECHS} mechanisms"));
        }
        let mut mc = sim_core::mech::MechContent::EMPTY;
        for (k, m) in self.mechanisms.iter().enumerate() {
            if !m.id.starts_with("mech.") || m.name.is_empty() || m.name.len() > 24 {
                return Err(format!("arc: mechanism {k}: id `mech.`, name 1..=24 bytes"));
            }
            if m.dials == 0 || m.dials as usize > MAX_DIALS {
                return Err(format!("arc: {}: 1..={MAX_DIALS} dials", m.id));
            }
            if !(2..=sim_core::mech::MAX_VALUES).contains(&m.values) {
                return Err(format!(
                    "arc: {}: 2..={} notches",
                    m.id,
                    sim_core::mech::MAX_VALUES
                ));
            }
            // Its answer is written in digits, so the alphabet must hold them.
            for d in 0..m.values {
                let ch = char::from(b'0' + d);
                if !self.glyphs.alphabet.contains(ch) {
                    return Err(format!("arc: {}: the alphabet lacks `{ch}`", m.id));
                }
            }
            let reward = self
                .item_index(&m.reward)
                .ok_or_else(|| format!("arc: {}: `{}` is not an item", m.id, m.reward))?;
            if m.reward_n == 0 || m.rest_minutes > 24 * 60 * 30 {
                return Err(format!(
                    "arc: {}: reward_n ≥ 1 and a rest under 30 days",
                    m.id
                ));
            }
            mc.defs[k] = sim_core::mech::MechDef {
                spot: self.spot_of(&m.id, &m.site, m.nth, m.at)?,
                dials: m.dials,
                values: m.values,
                reward,
                reward_n: m.reward_n,
                rest_ticks: m.rest_minutes * 60 * TICK_HZ,
            };
        }
        mc.count = self.mechanisms.len() as u8;
        Ok(mc)
    }

    /// What the server answers a word or a read with (`ARC.md` F5–F6): the
    /// words never reach the sim.
    pub fn bake_arc_text(&self) -> Result<ArcText, String> {
        let mut speakers = Vec::new();
        for sp in &self.speakers {
            let mut topics = Vec::new();
            for t in &sp.topic {
                let mut lines = Vec::new();
                for l in &t.lines {
                    let when = match &l.when {
                        None => When::Always,
                        Some(w) => self.when_of(w)?,
                    };
                    lines.push((when, l.text.clone()));
                }
                topics.push(TopicText {
                    title: t.title.clone(),
                    gift: t.gift.as_deref().map(|g| self.gift_set(g)).transpose()?,
                    price: t.price.as_ref().map(|p| self.topic_price(p)).transpose()?,
                    lines,
                });
            }
            speakers.push(SpeakerText {
                name: sp.name.clone(),
                topics,
            });
        }
        Ok(ArcText {
            alphabet: self.glyphs.alphabet.clone(),
            speakers,
            inscriptions: self.inscriptions.iter().map(|i| i.text.clone()).collect(),
            mech_ids: self.mechanisms.iter().map(|m| m.id.clone()).collect(),
            mech_names: self.mechanisms.iter().map(|m| m.name.clone()).collect(),
            last: LastCrown::None,
            last_crown: "NOBODY YET".into(),
        })
    }

    /// Each vendor's name, kiosk order, for the wire's offer catalog.
    pub fn bake_vendor_names(&self) -> Vec<String> {
        self.vendors.iter().map(|v| v.name.clone()).collect()
    }

    /// The animal species table (`sim-core/src/mob.rs`).
    ///
    /// Three conversions happen here and nowhere else, which is the point
    /// of the bake: seconds become ticks, metres become the centimetres the
    /// sim compares distances in, and a percentage of the player's speed
    /// becomes the `−127..=127` move axis `movement::step` scales by. After
    /// this, `mob.rs` does not know what a second, a metre or a percent is.
    ///
    /// The species *ordinal* is resolved from the id here, exactly as a
    /// loot table's container is: an unknown name is a refusal at boot and
    /// never a silently ignored row, because a shard that booted with a row
    /// nothing reads is a shard whose content hash promises wildlife it
    /// does not have.
    /// The attack helicopter (`[heli]`), in sim units, or
    /// `HeliDef::INERT` for a set without one. Validate bounded every field,
    /// so no product here can overflow.
    pub fn bake_heli(&self) -> Result<sim_core::heli::HeliDef, String> {
        let Some(h) = &self.heli else {
            return Ok(sim_core::heli::HeliDef::INERT);
        };
        let ticks = |s: u32| s as u64 * TICK_HZ as u64;
        let ms_ticks = |ms: u32| -> Result<u16, String> {
            u16::try_from((ms as u64 * TICK_HZ as u64 / 1000).max(1))
                .map_err(|_| format!("bake: heli {ms} ms overflows the sim"))
        };
        let mm = |m: u32| m * 1000;
        Ok(sim_core::heli::HeliDef {
            first_ticks: ticks(h.first_seconds),
            every_ticks: ticks(h.every_seconds),
            patrol_ticks: ticks(h.patrol_seconds),
            speed_mmpt: mm(h.speed_mps) / TICK_HZ,
            engage_speed_mmpt: mm(h.engage_speed_mps) / TICK_HZ,
            cruise_mm: mm(h.cruise_m),
            engage_mm: mm(h.engage_m),
            orbit_mm: mm(h.orbit_m),
            detect_mm: mm(h.detect_m),
            lose_ticks: ticks(h.lose_seconds),
            range_mm: mm(h.range_m),
            damage: h.damage as u16,
            burst: h.burst as u8,
            rate_ticks: ms_ticks(h.rate_ms)?,
            gap_ticks: ms_ticks(h.burst_gap_ms)?,
            // Centimetres per 10 m is millimetres per metre.
            spread_pm: h.spread_cm_per_10m as u16,
        })
    }

    /// The announced things (`[airdrop]`, `[coffer]`, `[star]`), in ticks, each inert
    /// for a set without its table. Validate bounded every number.
    pub fn bake_beacons(&self) -> Result<sim_core::beacon::BeaconDef, String> {
        let table = |name: &str| {
            container_index(name)
                .map(|i| i as u8)
                .ok_or_else(|| format!("mobs.toml: no container `{name}`"))
        };
        let seconds = |s: u32| s as u64 * TICK_HZ as u64;
        let mut def = sim_core::beacon::BeaconDef::INERT;
        if let Some(k) = &self.coffer {
            def.coffer = sim_core::beacon::CofferDef {
                count: seconds(k.count_minutes * 60),
                rest: seconds(k.rest_minutes * 60),
                container: table(&k.container)?,
                rolls: k.rolls as u8,
            };
        }
        if let Some(s) = &self.star {
            def.star = sim_core::beacon::StarDef {
                nights: s.one_night_in,
                unlock: self
                    .unlock_code(&s.unlock)
                    .ok_or_else(|| format!("star: no work unlocks `{}`", s.unlock))?,
                container: table(&s.container)?,
            };
        }
        let Some(a) = &self.airdrop else {
            return Ok(def);
        };
        Ok(sim_core::beacon::BeaconDef {
            signal: self
                .item_index(&a.signal)
                .ok_or_else(|| format!("airdrop: `{}` is not an item", a.signal))?,
            signal_lock: seconds(a.signal_lock_seconds),
            first: seconds(a.first_minutes * 60),
            every: seconds(a.every_minutes * 60),
            jitter: seconds(a.jitter_minutes * 60),
            lock: seconds(a.lock_seconds),
            keep: seconds(a.mark_minutes * 60),
            min_awake: a.min_awake as u16,
            container: table(&a.container)?,
            early_container: table(&a.early_container)?,
            early_rolls: a.early_rolls as u8,
            until_unlock: self.unlock_code(&a.until_unlock).ok_or_else(|| {
                format!(
                    "airdrop: waits for `{}`, which no work unlocks",
                    a.until_unlock
                )
            })?,
            ..def
        })
    }

    /// THE GATE's sentries (`[sentry]`), in sim units, or
    /// `SentryDef::INERT` for a set without them.
    pub fn bake_sentry(&self) -> Result<sim_core::sentry::SentryDef, String> {
        let Some(t) = &self.sentry else {
            return Ok(sim_core::sentry::SentryDef::INERT);
        };
        let ms_ticks = |ms: u32| -> Result<u16, String> {
            u16::try_from((ms as u64 * TICK_HZ as u64 / 1000).max(1))
                .map_err(|_| format!("bake: sentry {ms} ms overflows the sim"))
        };
        Ok(sim_core::sentry::SentryDef {
            range_mm: t.range_m * 1000,
            damage: t.damage as u16,
            burst: t.burst as u8,
            rate_ticks: ms_ticks(t.rate_ms)?,
            gap_ticks: ms_ticks(t.burst_gap_ms)?,
            lock_ticks: ms_ticks(t.lock_ms)?,
            lose_ticks: ms_ticks(t.lose_ms)?,
            // Centimetres per 10 m is millimetres per metre.
            spread_pm: t.spread_cm_per_10m as u16,
        })
    }

    /// A player auto turret's gun (`[turret]`), in sim units, or
    /// `TurretDef::INERT` for a set without one.
    /// Electricity (`[power]`): each part's numbers on its deploy row, the
    /// wire tool, and a wire's span. A battery's capacity goes from rWm to
    /// rW·ticks, the unit the sim charges in.
    pub fn bake_power(&self) -> Result<sim_core::power::PowerContent, String> {
        let Some(p) = &self.power else {
            return Ok(sim_core::power::PowerContent::EMPTY);
        };
        let mut pc = sim_core::power::PowerContent::EMPTY;
        pc.wire_tool = self
            .item_index(&p.wire_tool)
            .ok_or_else(|| format!("bake: power wire_tool `{}` names no item", p.wire_tool))?;
        pc.wire_max_mm = p
            .wire_max_m
            .checked_mul(1000)
            .ok_or_else(|| format!("bake: power wire_max_m {} overflows", p.wire_max_m))?;
        for part in &p.part {
            let row = self
                .deploy_index(&part.id)
                .ok_or_else(|| format!("bake: power part `{}` is no deployable", part.id))?;
            let rw = |what: &str, v: u32| {
                u16::try_from(v)
                    .map_err(|_| format!("bake: power `{}` {what} {v} overflows", part.id))
            };
            pc.parts[row as usize] = sim_core::power::PowerDef {
                out_rw: rw("out_rw", part.out_rw)?,
                draw_rw: rw("draw_rw", part.draw_rw)?,
                capacity: part
                    .capacity_rwm
                    .checked_mul(60 * TICK_HZ)
                    .ok_or_else(|| format!("bake: power `{}` capacity overflows", part.id))?,
                charge_pct: rw("charge_pct", part.charge_pct)?,
            };
        }
        Ok(pc)
    }

    pub fn bake_turret(&self) -> Result<sim_core::turret::TurretDef, String> {
        let Some(t) = &self.turret else {
            return Ok(sim_core::turret::TurretDef::INERT);
        };
        let ms_ticks = |ms: u32| -> Result<u16, String> {
            u16::try_from((ms as u64 * TICK_HZ as u64 / 1000).max(1))
                .map_err(|_| format!("bake: turret {ms} ms overflows the sim"))
        };
        if t.guns.len() > sim_core::limits::MAX_TURRET_GUNS {
            return Err(format!(
                "bake: turret names {} guns, past MAX_TURRET_GUNS {}",
                t.guns.len(),
                sim_core::limits::MAX_TURRET_GUNS
            ));
        }
        let mut def = sim_core::turret::TurretDef::INERT;
        for (k, id) in t.guns.iter().enumerate() {
            let w = self
                .weapons
                .iter()
                .find(|w| &w.id == id)
                .filter(|w| w.kind == WeaponKind::Firearm)
                .ok_or_else(|| format!("bake: turret gun `{id}` is no firearm row"))?;
            let (Some(magazine), Some(reload_ms), Some(ammo)) = (
                w.magazine,
                w.reload_ms,
                w.ammo.as_ref().and_then(|a| a.first()),
            ) else {
                return Err(format!(
                    "bake: turret gun `{id}` has no magazine, reload or round"
                ));
            };
            let pellets = w.gun.as_ref().map_or(1, |g| g.pellets);
            let damage = w.damage * pellets * t.damage_pct / 100;
            def.guns[k] = sim_core::turret::TurretGun {
                item: self
                    .item_index(id)
                    .ok_or_else(|| format!("bake: turret gun `{id}` names no item"))?,
                def: sim_core::sentry::SentryDef {
                    range_mm: t.range_m * 1000,
                    damage: u16::try_from(damage)
                        .map_err(|_| format!("bake: turret `{id}` damage {damage} overflows"))?,
                    burst: u8::try_from(magazine)
                        .map_err(|_| format!("bake: turret `{id}` burst {magazine} overflows"))?,
                    rate_ticks: ms_ticks(60_000 / w.rate_per_min.max(1))?,
                    gap_ticks: ms_ticks(reload_ms)?,
                    lock_ticks: ms_ticks(t.lock_ms)?,
                    lose_ticks: ms_ticks(t.lose_ms)?,
                    spread_pm: t.spread_cm_per_10m as u16,
                },
                ammo: self
                    .item_index(ammo)
                    .ok_or_else(|| format!("bake: turret `{id}` round `{ammo}` names no item"))?,
            };
            def.n = k as u8 + 1;
        }
        Ok(def)
    }

    /// The bred brains the species rows carry (`genome`, `genome_tier`),
    /// installed per roster kind. Empty when no row has one, which leaves
    /// every animal on its rule table.
    pub fn bake_nets(&self) -> Result<sim_core::brain::Nets, String> {
        let mut nets = sim_core::brain::Nets::default();
        for m in &self.mobs {
            let Some(text) = &m.genome else {
                continue;
            };
            let kind = species_of(&m.id)?;
            let genome =
                sim_core::genome::Genome::decode(sim_core::brain::WOLF_NET_PREFIX, text.as_bytes())
                    .map_err(|e| format!("bake: mob `{}` genome: {e:?}", m.id))?;
            let tier = m.genome_tier.unwrap_or(GENOME_TIER_DEFAULT);
            let tier = u8::try_from(tier)
                .map_err(|_| format!("bake: mob `{}` genome_tier {tier} overflows", m.id))?;
            nets.install(kind, genome, tier);
        }
        Ok(nets)
    }

    pub fn bake_mobs(&self) -> Result<MobContent, String> {
        let mut mc = MobContent::EMPTY;
        for m in &self.mobs {
            let which = species_of(&m.id)? as usize;
            if mc.defs[which].hp != 0 {
                return Err(format!("bake: duplicate mob row for `{}`", m.id));
            }
            if m.drops.len() > MOB_LOOT_ROWS {
                return Err(format!(
                    "bake: mob `{}` drops {} stacks, past the sim's {MOB_LOOT_ROWS}",
                    m.id,
                    m.drops.len()
                ));
            }
            let small = |v: u32, what: &str| -> Result<u16, String> {
                u16::try_from(v)
                    .map_err(|_| format!("bake: mob `{}` {what} {v} overflows the sim", m.id))
            };
            // A percentage of the axis, floored: 50% is 63, which is
            // 1.389 m/s out of `WALK_SPEED`. Floored rather than rounded
            // because the axis is the ceiling on speed and a content
            // number should never buy more than it asked for.
            let axis = |pct: u32| -> u8 { ((pct.min(100) * 127) / 100) as u8 };
            let mut def = MobDef {
                hp: small(m.hp, "hp")?,
                gait: axis(m.walk_pct),
                flee_gait: axis(m.flee_pct),
                run_pct: small(m.flee_pct, "flee_pct")?,
                flee_ticks: small(
                    m.flee_seconds
                        .checked_mul(TICK_HZ)
                        .ok_or_else(|| format!("bake: mob `{}` flee span overflows", m.id))?,
                    "flee_seconds",
                )?,
                attack: small(m.attack, "attack")?,
                attack_range_cm: m.attack_range_m as i64 * 100,
                attack_ticks: small(
                    m.attack_seconds
                        .checked_mul(TICK_HZ)
                        .ok_or_else(|| format!("bake: mob `{}` bite cadence overflows", m.id))?,
                    "attack_seconds",
                )?,
                // Validate bounded it to 0..=100; the cast cannot truncate.
                brave_pct: m.brave_pct as u8,
                fel_bite: small(m.fel_bite, "fel_bite")?,
                roam_cm: m.roam_m as i64 * 100,
                spook_cm: m.spook_m as i64 * 100,
                night_spook_cm: m.night_spook_m as i64 * 100,
                respawn_ticks: m
                    .respawn_seconds
                    .checked_mul(TICK_HZ)
                    .ok_or_else(|| format!("bake: mob `{}` respawn span overflows", m.id))?,
                // Thousandths per km², and per mille per biome in
                // `terrain::Biome` order (beach, meadow, forest, highland,
                // desert, the Verdigris, the snow).
                // Validate bounded every value, so the casts cannot wrap.
                per_km2_milli: (m.per_km2 * 1000.0).round() as u32,
                night_extra_pct: (m.night_extra * 100.0).round() as u16,
                habitat_pm: [
                    0,
                    (m.habitat.meadow * 1000.0).round() as u16,
                    (m.habitat.forest * 1000.0).round() as u16,
                    (m.habitat.highland * 1000.0).round() as u16,
                    (m.habitat.desert * 1000.0).round() as u16,
                    (m.habitat.fel * 1000.0).round() as u16,
                    (m.habitat.snow * 1000.0).round() as u16,
                ],
                // Centimetres straight through: the hit volume a swing's ray
                // is tested against (`melee::mob_cast`). Validate bounded
                // both, so `small` cannot refuse a row it accepted.
                body_r_cm: small(m.body_r_cm, "body_r_cm")?,
                body_h_cm: small(m.body_h_cm, "body_h_cm")?,
                // The cone's half-angle as a cosine, in permille: the sim
                // may not call trig (wall 1), and a bake may. Rounded to a
                // permille so the value is the same on every build that
                // bakes it. Validate bounded the degrees to 1..=360.
                sight_dot_pm: ((m.sight_deg as f64 * 0.5).to_radians().cos() * 1000.0).round()
                    as i16,
                pack_cm: m.pack_m as i64 * 100,
                fire_fear_cm: m.fire_fear_m as i64 * 100,
                // The brain's numbers. Validate bounded the counts and the
                // percent, so the narrowing casts cannot truncate; spans are
                // ticks, and the heal is a count of thinks.
                pack_biters: m.pack_biters as u8,
                give_up_tries: m.give_up_tries as u8,
                heal_after_ticks: m
                    .heal_after_seconds
                    .checked_mul(TICK_HZ)
                    .ok_or_else(|| format!("bake: mob `{}` heal delay overflows", m.id))?,
                heal_parts: small(
                    m.heal_seconds
                        .checked_mul(TICK_HZ)
                        .ok_or_else(|| format!("bake: mob `{}` heal span overflows", m.id))?
                        / sim_core::limits::MOB_THINK_TICKS as u32,
                    "heal_seconds",
                )?,
                howl_ticks: m
                    .howl_seconds
                    .checked_mul(TICK_HZ)
                    .ok_or_else(|| format!("bake: mob `{}` howl cooldown overflows", m.id))?,
                orbit_cm: m.orbit_m as i64 * 100,
                sleep_pct: m.sleep_pct as u8,
                ear: m.hunts_by_ear,
                hear: sim_core::noise::Hearing {
                    gun_cm: m.hear_m.gun as i64 * 100,
                    bow_cm: m.hear_m.bow as i64 * 100,
                    strike_cm: m.hear_m.strike as i64 * 100,
                    blast_cm: m.hear_m.blast as i64 * 100,
                },
                loot: [ItemStack {
                    item: NO_ITEM,
                    count: 0,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                }; MOB_LOOT_ROWS],
            };
            for (i, d) in m.drops.iter().enumerate() {
                let item = self
                    .item_index(&d.item)
                    .ok_or_else(|| format!("bake: mob `{}` drops unknown `{}`", m.id, d.item))?;
                // A drop is a mint, so it arrives at its own ceiling —
                // 0 for meat, and whole the day a species drops a tool.
                def.loot[i] = ItemStack {
                    item,
                    count: small(d.count, "drop count")?,
                    cond: u16::try_from(self.item(&d.item).map(|it| it.condition_max).unwrap_or(0))
                        .map_err(|_| {
                            format!("bake: mob `{}` drop `{}` condition overflows", m.id, d.item)
                        })?,
                    skin: 0,
                    ..ItemStack::EMPTY
                };
            }
            mc.defs[which] = def;
        }
        if !self.fel_tiers.is_empty() {
            if self.fel_tiers.len() != FEL_TIERS {
                return Err(format!(
                    "bake: mobs.toml names {} [[fel_tier]] rows; the sim has {FEL_TIERS} tiers",
                    self.fel_tiers.len()
                ));
            }
            for (i, t) in self.fel_tiers.iter().enumerate() {
                let pct = |v: u32, what: &str| {
                    u16::try_from(v).map_err(|_| format!("bake: fel_tier {i} {what} overflows"))
                };
                mc.tiers[i] = FelTier {
                    hp_pct: pct(t.hp_pct, "hp_pct")?,
                    attack_pct: pct(t.attack_pct, "attack_pct")?,
                    notice_pct: pct(t.notice_pct, "notice_pct")?,
                    brave_min: u8::try_from(t.brave_min_pct)
                        .map_err(|_| format!("bake: fel_tier {i} brave_min_pct overflows"))?,
                };
            }
        }
        if let Some(g) = &self.guard {
            if g.drops.len() > GUARD_LOOT_ROWS {
                return Err(format!(
                    "bake: [guard] drops {} stacks, past the sim's {GUARD_LOOT_ROWS}",
                    g.drops.len()
                ));
            }
            for (i, d) in g.drops.iter().enumerate() {
                let item = self
                    .item_index(&d.item)
                    .ok_or_else(|| format!("bake: [guard] drops unknown `{}`", d.item))?;
                mc.guard_loot[i] = ItemStack {
                    item,
                    count: u16::try_from(d.count)
                        .map_err(|_| format!("bake: [guard] `{}` count overflows", d.item))?,
                    cond: u16::try_from(self.item(&d.item).map(|it| it.condition_max).unwrap_or(0))
                        .map_err(|_| format!("bake: [guard] `{}` condition overflows", d.item))?,
                    skin: 0,
                    ..ItemStack::EMPTY
                };
            }
        }
        if let Some(b) = &self.butcher {
            if b.yield_pct.len() > MAX_BUTCHER_TOOLS {
                return Err(format!(
                    "bake: [butcher] names {} tools, past the sim's {MAX_BUTCHER_TOOLS}",
                    b.yield_pct.len()
                ));
            }
            for (i, (tool, &pct)) in b.yield_pct.iter().enumerate() {
                let item = self
                    .item_index(tool)
                    .ok_or_else(|| format!("bake: [butcher] names unknown tool `{tool}`"))?;
                let wear = b.condition_loss.get(tool).copied().unwrap_or(0);
                mc.butcher[i] = ButcherRow {
                    tool: item,
                    pct: u16::try_from(pct)
                        .map_err(|_| format!("bake: [butcher] `{tool}` pct overflows"))?,
                    wear: u16::try_from(wear)
                        .map_err(|_| format!("bake: [butcher] `{tool}` wear overflows"))?,
                };
            }
        }
        Ok(mc)
    }
}

/// The sim's station code for a schema station — **the one mapping**, shared
/// by the recipe bake and the research tree's tier rule (`validate.rs`), so
/// the tier a node is refused for and the tier the sim demands at unlock
/// (`research::node_tier` of this code) cannot be two different readings.
pub fn station_code(s: Station) -> u8 {
    match s {
        Station::None => STATION_NONE,
        Station::Workbench1 => STATION_WORKBENCH1,
        Station::Workbench2 => STATION_WORKBENCH2,
        Station::Workbench3 => STATION_WORKBENCH3,
        Station::Furnace => STATION_FURNACE,
    }
}

/// The longest line a speaker says or a stone holds, bytes (one event).
pub const ARC_TEXT_BYTES: usize = 280;

/// The hole a stone spells the last crown's names in ([`ArcText::last_crown`]).
pub const LAST_CROWN: &str = "last.crown";

/// What the last island's crown did (`server/src/standings.rs`'s hall).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LastCrown {
    /// No island behind this one had its hour.
    #[default]
    None,
    /// It was not fed.
    Dark,
    /// It went, and took nobody.
    Empty,
    Took,
}

/// A speaker line's condition, against the works (`sim_core::works`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    Always,
    Sealed(u8),
    Open(u8),
    Lit(u8),
    Burning(u8),
    Embers(u8),
    /// Its quota is met and it is counting down (`works::WORK_COUNTDOWN`).
    Counting(u8),
    /// It is sealed and has yet to wake, and this is what the last island's
    /// did (`took:`, `empty:`, `dark:`).
    Last(u8, LastCrown),
    Holds(u8),
    Lacks(u8),
    /// A gift topic's outcome, said by [`ArcText::gift_line`] and never by
    /// [`ArcText::line`].
    Gift(Gift),
}

/// What asking a gift topic came to (`server/src/gifts.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gift {
    /// No wallet to give to.
    Guest,
    /// This wallet already holds every row.
    Owned,
    /// Given just now.
    Given,
    /// A priced gift the asker could not pay for: nothing was taken.
    Short,
    /// Paid for, and its token is still on the way to the wallet
    /// (`server/src/mints.rs`): nothing was taken.
    Waiting,
    /// A wallet that has not played long enough this wipe to be given or
    /// sold anything (`server/src/gifts.rs` `GIFT_MIN_MINUTES`): come back.
    Early,
}

impl When {
    pub fn holds(&self, works: &sim_core::works::Works, last: LastCrown) -> bool {
        use sim_core::works::{WORK_COUNTDOWN, WORK_LIT, WORK_OPEN, WORK_SEALED};
        let w = |k: u8| works.w.get(k as usize).copied().unwrap_or_default();
        match *self {
            When::Always => true,
            // A finale that went dark is sealed too, and keeps when.
            When::Sealed(k) => w(k).state == WORK_SEALED && w(k).lit_at == 0,
            When::Open(k) => w(k).state == WORK_OPEN,
            When::Lit(k) => w(k).state == WORK_LIT,
            When::Burning(k) => w(k).state == WORK_LIT && w(k).fuel > 0,
            When::Embers(k) => w(k).state == WORK_LIT && w(k).fuel == 0,
            When::Counting(k) => w(k).state == WORK_COUNTDOWN,
            When::Last(k, did) => did == last && When::Sealed(k).holds(works, last),
            When::Holds(u) => sim_core::works::holds(works.unlocks, u),
            When::Lacks(u) => !sim_core::works::holds(works.unlocks, u),
            When::Gift(_) => false,
        }
    }
}

/// One topic's lines, the first that holds is said.
#[derive(Clone, Debug)]
pub struct TopicText {
    pub title: String,
    /// A gift topic's skins, over the baked catalog's rows.
    pub gift: Option<sim_core::skin::SkinSet>,
    /// What it costs: the item's row and how many.
    pub price: Option<(u16, u16)>,
    pub lines: Vec<(When, String)>,
}

/// One speaker's name and topics.
#[derive(Clone, Debug)]
pub struct SpeakerText {
    pub name: String,
    pub topics: Vec<TopicText>,
}

/// The arc's words, held by the server.
#[derive(Clone, Debug, Default)]
pub struct ArcText {
    pub alphabet: String,
    pub speakers: Vec<SpeakerText>,
    /// Each inscription's text, `{mech.x}` holes and all.
    pub inscriptions: Vec<String>,
    /// What the last crown did, and what a `{last.crown}` hole says of it in
    /// the alphabet. The server's, from its hall.
    pub last: LastCrown,
    pub last_crown: String,
    pub mech_ids: Vec<String>,
    pub mech_names: Vec<String>,
}

impl ArcText {
    /// What speaker `k` says on topic `t` now, if anything holds.
    pub fn line(&self, k: usize, t: usize, works: &sim_core::works::Works) -> Option<&str> {
        let topic = self.speakers.get(k)?.topics.get(t)?;
        topic
            .lines
            .iter()
            .find(|(w, _)| w.holds(works, self.last))
            .map(|(_, s)| s.as_str())
    }

    /// The skins topic `t` of speaker `k` gives, if it is a gift topic.
    pub fn gift(&self, k: usize, t: usize) -> Option<sim_core::skin::SkinSet> {
        self.speakers.get(k)?.topics.get(t)?.gift
    }

    /// What gift topic `t` of speaker `k` costs, if anything.
    pub fn price(&self, k: usize, t: usize) -> Option<(u16, u16)> {
        self.speakers.get(k)?.topics.get(t)?.price
    }

    /// What speaker `k` says on gift topic `t` when asking came to `g`.
    pub fn gift_line(&self, k: usize, t: usize, g: Gift) -> Option<&str> {
        let topic = self.speakers.get(k)?.topics.get(t)?;
        topic
            .lines
            .iter()
            .find(|(w, _)| *w == When::Gift(g))
            .map(|(_, s)| s.as_str())
    }

    /// Inscription `k`'s text for this world: every `{mech.x}` replaced by
    /// that mechanism's answer, digit by digit, and `{last.crown}` by whom
    /// the last crown took.
    pub fn inscription(
        &self,
        k: usize,
        mc: &sim_core::mech::MechContent,
        salt: u64,
        seed: u64,
    ) -> Option<String> {
        let text = self.inscriptions.get(k)?;
        let mut out = String::new();
        let mut rest = text.as_str();
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let close = rest[open..].find('}')?;
            let name = &rest[open + 1..open + close];
            if name == LAST_CROWN {
                out.push_str(&self.last_crown);
                rest = &rest[open + close + 1..];
                continue;
            }
            let m = self.mech_ids.iter().position(|id| id == name)?;
            let def = mc.get(m)?;
            let answer = sim_core::mech::answers(salt, seed, m, def);
            let digits: Vec<String> = answer[..def.dials as usize]
                .iter()
                .map(|d| d.to_string())
                .collect();
            out.push_str(&digits.join(" "));
            rest = &rest[open + close + 1..];
        }
        out.push_str(rest);
        Some(out)
    }
}
