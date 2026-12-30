//! Structural validation (CONTENT.md §0): unique well-formed ids, no
//! orphan references anywhere, stations that exist, doors weaker than
//! their walls. Everything here is a boot refusal, not a warning.

use crate::schema::*;
use crate::Content;
use sim_core::limits::{INV_SLOTS, TICK_HZ};
use std::collections::BTreeSet;

/// Longest skin name, in bytes: the wire's name field
/// (`protocol::MAX_ITEM_NAME_BYTES`), pinned equal by the server's tests.
pub const SKIN_NAME_MAX_BYTES: usize = 24;

/// Longest item description, in bytes: the wire's line
/// (`protocol::MAX_ITEM_DESC_BYTES`), which refuses the boot past it too.
pub const ITEM_DESC_MAX_BYTES: usize = 96;

/// The furthest a species may hear any noise, metres (`mobs.toml` `hear_m`).
const HEAR_MAX_M: u32 = 500;

fn check_id(id: &str, prefix: &str, what: &str) -> Result<(), String> {
    let rest = id
        .strip_prefix(prefix)
        .ok_or_else(|| format!("{what} `{id}`: id must start with `{prefix}`"))?;
    if rest.is_empty()
        || !rest
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Err(format!(
            "{what} `{id}`: ids are lowercase [a-z0-9_] after the prefix"
        ));
    }
    Ok(())
}

pub fn structural(c: &Content) -> Result<(), String> {
    // The arc refuses here as well as at the bake, so a content set with a
    // broken work never loads at all (`ARC.md` F1).
    c.bake_arc()?;
    c.bake_lore()?;
    c.bake_mechs()?;
    c.bake_arc_text()?;
    for (item, w) in &c.standings.worth {
        if c.item(item).is_none() {
            return Err(format!("[standings] worth: no item `{item}`"));
        }
        if !w.is_finite() || *w < 0.0 {
            return Err(format!("[standings] worth `{item}`: {w} is not a price"));
        }
    }
    for r in &c.recipes {
        if let Some(u) = &r.unlock {
            if c.unlock_code(u).is_none() {
                return Err(format!("recipe `{}`: no work unlocks `{u}`", r.id));
            }
        }
    }
    for v in &c.vendors {
        for o in &v.offer {
            if let Some(u) = &o.unlock {
                if c.unlock_code(u).is_none() {
                    return Err(format!("vendor `{}`: no work unlocks `{u}`", v.name));
                }
            }
        }
    }
    // Ids: well-formed, and unique across the whole set.
    let mut seen = BTreeSet::new();
    let mut unique = |id: &str| -> Result<(), String> {
        if !seen.insert(id.to_string()) {
            return Err(format!("duplicate id `{id}`"));
        }
        Ok(())
    };
    for i in &c.items {
        check_id(&i.id, "item.", "item")?;
        if i.description.len() > ITEM_DESC_MAX_BYTES {
            return Err(format!(
                "item `{}`: description is {} bytes, over {ITEM_DESC_MAX_BYTES}",
                i.id,
                i.description.len()
            ));
        }
        unique(&i.id)?;
        if i.stack == 0 {
            return Err(format!("item `{}`: stack must be ≥ 1", i.id));
        }
        if i.tier > 2 {
            return Err(format!("item `{}`: tier is 0–2 (CONTENT §1)", i.id));
        }
        if i.name.trim().is_empty() {
            return Err(format!("item `{}`: empty name", i.id));
        }
        // --- durability V7, FIRST because everything else leans on it: a
        // condition-carrying item stacks to exactly 1. Condition is
        // per-stack state, so a stack of 30 hatchets with one condition is
        // a merge nobody can resolve — and `stack = 1` is what lets
        // `plan_move` and `inv_add` keep their arithmetic unchanged: no
        // merge path is ever asked to reconcile two conditions.
        if i.condition_max > 0 && i.stack != 1 {
            return Err(format!(
                "item `{}`: condition_max {} on a stack of {} — condition is \
                 per-stack state, so a wearing item must stack to 1 (V7)",
                i.id, i.condition_max, i.stack
            ));
        }
        // A data `cond` (a clone's genes, a blueprint's target) is not wear:
        // an item whose condition both wore and carried data would have its
        // genes rewritten by every swing.
        if i.cond_carries.is_some() && i.condition_max != 0 {
            return Err(format!(
                "item `{}`: cond_carries with condition_max {} — a data \
                 condition cannot also wear",
                i.id, i.condition_max
            ));
        }
        // --- torch fuel V8: a light spends condition, so it must have
        // some. `light_burn` is the predicate for *is this a light* as
        // well as its price (see the schema field), and a light with no
        // ceiling to spend would burn forever — the free light the field
        // exists to make unrepresentable.
        if i.light_burn > 0 && i.condition_max == 0 {
            return Err(format!(
                "item `{}`: light_burn {} with no condition_max — a light \
                 burns its own condition, so one that never wears would be \
                 a free light (V8)",
                i.id, i.light_burn
            ));
        }
        // --- torch fuel V9: the rate fits `u16`, and that bound is load-
        // bearing rather than tidy. `light::step` runs
        // `tick_units(acc, light_burn, TICK_HZ * 60 * 100)`, whose
        // denominator is 180 000; a numerator below 65 536 can never put
        // more than one whole point out of the accumulator in a tick, so
        // the per-tick debit is bounded by construction rather than by a
        // clamp somebody has to remember (wall 4). It is also a real
        // ceiling: 65 535 hundredths a minute burns the torch's whole
        // 5 000 in under five seconds.
        if i.light_burn > u16::MAX as u32 {
            return Err(format!(
                "item `{}`: light_burn {} overflows u16 (max {}) — the sim's \
                 per-tick debit is bounded by this fitting (V9)",
                i.id,
                i.light_burn,
                u16::MAX
            ));
        }
        // --- durability V1: the ceiling fits the sim's u16 hundredths.
        // 65 535 hundredths is 655 points — the metal tier's 40 000 sits
        // inside it with headroom, and a value past it would truncate in
        // the bake rather than mean anything.
        if i.condition_max > u16::MAX as u32 {
            return Err(format!(
                "item `{}`: condition_max {} overflows the sim's u16 \
                 hundredths (max {}) (V1)",
                i.id,
                i.condition_max,
                u16::MAX
            ));
        }
        // A charge is a second way to mend: on a thing that wears, that no
        // recipe makes (or it would have two prices), by a thing that does
        // not wear itself.
        match &i.charged_by {
            None if i.charge_pct == 0 => {}
            Some(cell)
                if (1..=100).contains(&i.charge_pct)
                    && i.condition_max > 0
                    && c.item(cell).is_some_and(|x| x.condition_max == 0)
                    && !c.recipes.iter().any(|r| r.output == i.id) => {}
            _ => {
                return Err(format!(
                    "item `{}`: charged_by {:?} at charge_pct {} — a charge puts back 1–100 \
                     per cent of an item that wears and no recipe makes, out of one that \
                     does not wear",
                    i.id, i.charged_by, i.charge_pct
                ))
            }
        }
    }
    for g in &c.gatherables {
        check_id(&g.id, "gather.", "gatherable")?;
        unique(&g.id)?;
    }
    for r in &c.recipes {
        check_id(&r.id, "recipe.", "recipe")?;
        unique(&r.id)?;
    }
    for p in &c.pieces {
        check_id(&p.id, "build.", "building piece")?;
        unique(&p.id)?;
    }
    for l in &c.loot_tables {
        check_id(&l.id, "loot.", "loot table")?;
        unique(&l.id)?;
    }
    for m in &c.mobs {
        check_id(&m.id, "mob.", "mob")?;
        unique(&m.id)?;
    }
    for s in &c.skins {
        check_id(&s.id, "skin.", "skin")?;
        unique(&s.id)?;
    }

    let item_exists = |id: &str, what: &str| -> Result<(), String> {
        if c.item(id).is_none() {
            return Err(format!("{what}: `{id}` is not an item"));
        }
        Ok(())
    };

    // Gatherables: outputs and tools exist; tools are held items.
    for g in &c.gatherables {
        item_exists(&g.output, &format!("gatherable `{}` output", g.id))?;
        if g.hits == 0 {
            return Err(format!("gatherable `{}`: hits must be ≥ 1", g.id));
        }
        if g.yield_per_hit.is_empty() {
            return Err(format!("gatherable `{}`: empty yield table", g.id));
        }
        // The finish share is a slice of the node's own payout, so 100
        // means "pays nothing until it falls" and past 100 the per-swing
        // arithmetic would owe negative yield. A one-hit node cannot
        // withhold from itself — its only swing is the finishing one —
        // so a share there is a content mistake wearing a plausible
        // number, not a harmless no-op.
        if g.finish_bonus_pct > 100 {
            return Err(format!(
                "gatherable `{}`: finish_bonus_pct {} is a share of the node's \
                 own payout and cannot exceed 100",
                g.id, g.finish_bonus_pct
            ));
        }
        if g.finish_bonus_pct > 0 && g.hits < 2 {
            return Err(format!(
                "gatherable `{}`: finish_bonus_pct {} on a {}-hit node — the \
                 only swing IS the finish, so nothing is withheld from anyone",
                g.id, g.finish_bonus_pct, g.hits
            ));
        }
        for (tool, per_hit) in &g.yield_per_hit {
            if *per_hit == 0 {
                return Err(format!("gatherable `{}`: zero yield for `{tool}`", g.id));
            }
            if tool == "hand" {
                continue;
            }
            item_exists(tool, &format!("gatherable `{}` tool", g.id))?;
            if c.item(tool).map(|i| i.slot) != Some(EquipSlot::Hand) {
                return Err(format!(
                    "gatherable `{}`: tool `{tool}` is not a hand item",
                    g.id
                ));
            }
        }
        for (tool, swings) in &g.swings {
            if tool == "hand" || !g.yield_per_hit.contains_key(tool) {
                return Err(format!(
                    "gatherable `{}`: swings names `{tool}`, which is not a tool \
                     this node pays",
                    g.id
                ));
            }
            // Past one budget unit a swing the count stops being the count.
            if *swings == 0 || *swings > g.hits * sim_core::gather::HIT_UNIT {
                return Err(format!(
                    "gatherable `{}`: {swings} swings for `{tool}` is out of range",
                    g.id
                ));
            }
        }
        // --- durability V2–V6: the wear table, keyed per (tool, node)
        // exactly as `yield_per_hit` is. The rules are the two directions
        // of one completeness claim plus three shapes of dead row, and
        // every one is a boot refusal because a wear table that is quietly
        // wrong is a tool economy that is quietly wrong.
        for (tool, loss) in &g.condition_loss {
            // V2: bare hands do not wear. A `hand` row here is a loss
            // nothing can pay — the hand is not an item and carries no
            // condition.
            if tool == "hand" {
                return Err(format!(
                    "gatherable `{}`: condition_loss has a `hand` row — bare \
                     hands are not an item and cannot wear (V2)",
                    g.id
                ));
            }
            item_exists(tool, &format!("gatherable `{}` condition_loss", g.id))?;
            // V5: a zero loss row is an inert row. "This tool does not
            // wear here" is said by omitting the row; "this item never
            // wears" is said by omitting `condition_max` — a zero here is
            // one of those wearing the other's clothes.
            if *loss == 0 {
                return Err(format!(
                    "gatherable `{}`: condition_loss for `{tool}` is 0 — drop \
                     the row (no wear on this node) or drop the item's \
                     condition_max (never wears) instead of shipping an inert \
                     row (V5)",
                    g.id
                ));
            }
            // V1's shape for the loss: it must fit the sim's u16.
            if *loss > u16::MAX as u32 {
                return Err(format!(
                    "gatherable `{}`: condition_loss {} for `{tool}` \
                     overflows the sim's u16 hundredths (V1)",
                    g.id, loss
                ));
            }
            // V3: a loss row must name a tool with a yield row on this
            // node. Wear happens only on a landed, paying hit — a swing
            // the node pays nothing for is refused before the wear — so a
            // loss row for a non-paying tool is unreachable by
            // construction and reads as coverage that is not there.
            if !g.yield_per_hit.contains_key(tool) {
                return Err(format!(
                    "gatherable `{}`: condition_loss names `{tool}`, which has \
                     no yield_per_hit row here — wear lands only on a paying \
                     hit, so this row is unreachable (V3)",
                    g.id
                ));
            }
            // V6: the tool must declare a condition to lose. A loss row
            // for an item with condition_max 0 is arithmetic on a meter
            // the item does not have.
            if c.item(tool).map(|i| i.condition_max) == Some(0) {
                return Err(format!(
                    "gatherable `{}`: condition_loss names `{tool}`, whose \
                     condition_max is 0 — nothing wears on an item with no \
                     condition (V6)",
                    g.id
                ));
            }
        }
        // V4, the set check — the class this repo keeps getting bitten
        // by: every non-hand tool that carries condition and is paid by
        // this node must have a loss row on it. Without this, adding a
        // tool row quietly mints a tool that farms this node for free
        // forever, green on every gate.
        for tool in g.yield_per_hit.keys() {
            if tool == "hand" {
                continue;
            }
            let has_cond = c.item(tool).map(|i| i.condition_max > 0) == Some(true);
            if has_cond && !g.condition_loss.contains_key(tool) {
                return Err(format!(
                    "gatherable `{}`: `{tool}` carries condition and pays \
                     here, and condition_loss has no row for it — the pair \
                     would farm this node free forever (V4)",
                    g.id
                ));
            }
        }
        if let Some(s) = &g.secondary {
            item_exists(&s.output, &format!("gatherable `{}` secondary", g.id))?;
            if s.per_hit == 0 {
                return Err(format!(
                    "gatherable `{}`: secondary `{}` pays nothing — drop the \
                     row rather than shipping a payout of zero",
                    g.id, s.output
                ));
            }
            // Two payouts of the same item is one payout with the sum
            // written twice, and it would put two `EV_GATHER` lines for one
            // item on the client's toast stack.
            if s.output == g.output {
                return Err(format!(
                    "gatherable `{}`: secondary repeats the primary output `{}`",
                    g.id, g.output
                ));
            }
        }
    }

    // Recipes: outputs/inputs exist, one recipe per output (the cost
    // expansion in balance.rs needs a single well-defined chain), and
    // crafting stations exist as deployables.
    let mut outputs = BTreeSet::new();
    for r in &c.recipes {
        item_exists(&r.output, &format!("recipe `{}` output", r.id))?;
        if !outputs.insert(r.output.clone()) {
            return Err(format!(
                "recipe `{}`: `{}` already has a recipe — one per output",
                r.id, r.output
            ));
        }
        if r.count == 0 {
            return Err(format!("recipe `{}`: count must be ≥ 1", r.id));
        }
        if r.inputs.is_empty() {
            return Err(format!("recipe `{}`: no inputs", r.id));
        }
        for input in &r.inputs {
            item_exists(&input.item, &format!("recipe `{}` input", r.id))?;
            if input.count == 0 {
                return Err(format!("recipe `{}`: zero-count input", r.id));
            }
            if input.item == r.output {
                return Err(format!("recipe `{}` consumes its own output", r.id));
            }
        }
        let station_item = match r.station {
            Station::None => None,
            Station::Workbench1 => Some("item.workbench1"),
            Station::Workbench2 => Some("item.workbench2"),
            Station::Workbench3 => Some("item.workbench3"),
            Station::Furnace => Some("item.furnace"),
        };
        if let Some(id) = station_item {
            if !c.deployables.iter().any(|d| d.id == id) {
                return Err(format!(
                    "recipe `{}`: station `{id}` is not a deployable",
                    r.id
                ));
            }
        }
    }

    // Building pieces: one row per shape × material, costs exist, hp
    // strictly rising with material tier per shape.
    let mut combos = BTreeSet::new();
    for p in &c.pieces {
        if !combos.insert((p.shape as u8, p.material as u8)) {
            return Err(format!("building `{}`: duplicate shape × material", p.id));
        }
        if p.hp == 0 {
            return Err(format!("building `{}`: hp must be ≥ 1", p.id));
        }
        if p.cost.is_empty() {
            return Err(format!("building `{}`: no cost", p.id));
        }
        for cost in &p.cost {
            item_exists(&cost.item, &format!("building `{}` cost", p.id))?;
            if cost.count == 0 {
                return Err(format!("building `{}`: zero-count cost", p.id));
            }
        }
    }
    // Repair is priced as a percent of the pro-rata share of the piece's
    // own build cost, so both ends of the range are a live defect rather
    // than a taste: at 0 a wall heals free and no raid can ever land, and
    // above 100 repairing costs strictly more than the damage destroyed —
    // which is a rebuild with extra steps, and makes the verb dead weight.
    // The ceiling is 100 exactly for that reason; loosening past it is an
    // operator act, not a data edit.
    let rp = c.balance.globals.repair_cost_pct;
    if rp == 0 || rp > 100 {
        return Err(format!(
            "globals: repair_cost_pct {rp} must be 1..=100 — 0 heals a base \
             for free, over 100 costs more than rebuilding"
        ));
    }
    // An item's mend is a share of its recipe: 0 mends free and over 100
    // costs more than crafting a new one, which is the verb dead weight.
    let ip = c.balance.globals.item_repair_cost_pct;
    if ip == 0 || ip > 100 {
        return Err(format!(
            "globals: item_repair_cost_pct {ip} must be 1..=100 — 0 mends an \
             item for free, over 100 costs more than crafting a new one"
        ));
    }
    // A break chance is a percentage and both ends of the range mean
    // something, so this refuses only the value that is not a percentage.
    // 0 is "an arrow is forever" and 100 is "an arrow is spent", which is
    // the game that existed before arrow recovery v0 — a shard may choose
    // either end, and `CombatContent::EMPTY` chooses 100 for the reason
    // stated there.
    let bp = c.balance.globals.arrow_break_pct;
    if bp > 100 {
        return Err(format!(
            "globals: arrow_break_pct {bp} is not a percentage — 0 is an \
             arrow that never breaks, 100 is one that always does"
        ));
    }
    // The punch is the weakest thing in the game: slower to kill with than
    // the slowest melee weapon the band allows, and a price that leaves the
    // puncher standing.
    if let Some(f) = &c.balance.globals.fist {
        let hp = c.balance.globals.player_hp;
        let slowest = c.balance.bands.ttk_melee[1];
        if f.damage == 0 || f.range_m == 0 || f.range_m > 2 {
            return Err(format!(
                "globals: fist needs damage and a reach of 1..=2 m, has {} dmg {} m",
                f.damage, f.range_m
            ));
        }
        if hp.div_ceil(f.damage) <= slowest {
            return Err(format!(
                "globals: fist kills in {} hits, no fewer than {} allowed — a \
                 punch must be weaker than every melee weapon",
                hp.div_ceil(f.damage),
                slowest + 1
            ));
        }
        if f.self_damage >= hp {
            return Err(format!(
                "globals: fist self_damage {} is a whole body",
                f.self_damage
            ));
        }
    }
    let piece_hp = |shape: Shape, material: Material| -> Option<u32> {
        c.pieces
            .iter()
            .find(|p| p.shape == shape && p.material == material)
            .map(|p| p.hp)
    };
    for p in &c.pieces {
        for (lo, hi) in [
            // Twig is on the ladder because it is where every piece
            // starts: a shape with a wood rung and no twig rung under it
            // is a shape nothing can ever place (`build::place` takes
            // twig and nothing else), which is the same hole the two
            // rungs below describe, one step lower.
            (Material::Twig, Material::Wood),
            (Material::Wood, Material::Stone),
            (Material::Stone, Material::Metal),
        ] {
            if let (Some(a), Some(b)) = (piece_hp(p.shape, lo), piece_hp(p.shape, hi)) {
                if a >= b {
                    return Err(format!(
                        "building `{}`: {:?} hp must rise {:?} < {:?}",
                        p.id, p.shape, lo, hi
                    ));
                }
            }
            // The ladder has no holes: upgrade-in-place climbs shape by
            // shape (sim-core build.rs), so a stone rung with no wood one
            // under it is a piece nothing can ever be upgraded into.
            if piece_hp(p.shape, hi).is_some() && piece_hp(p.shape, lo).is_none() {
                return Err(format!(
                    "building `{}`: {:?} has a {:?} rung but no {:?} — the upgrade ladder must be whole",
                    p.id, p.shape, hi, lo
                ));
            }
        }
    }

    // Weapons: item-backed hand items; projectile kinds carry ballistic +
    // existing ammo; melee carries neither.
    for w in &c.weapons {
        item_exists(&w.id, "weapon")?;
        if c.item(&w.id).map(|i| i.slot) != Some(EquipSlot::Hand) {
            return Err(format!("weapon `{}`: not a hand item", w.id));
        }
        if w.damage == 0 || w.rate_per_min == 0 {
            return Err(format!("weapon `{}`: zero damage/rate", w.id));
        }
        // A head worth less than the chest under it would invert `Part`'s
        // ordering in data, `limb_pct`'s refusal at the other end.
        if w.headshot_pct < 100 {
            return Err(format!(
                "weapon `{}`: headshot_pct is {}, under the identity 100",
                w.id, w.headshot_pct
            ));
        }
        // Both ends of the ladder, and the bounds are not symmetric. Zero
        // is a leg hit that costs the body nothing — a hit that announces
        // itself on `EV_HIT`, spends the round and does not move the hp,
        // which reads to the player as the game losing the shot. Above
        // 100 is a leg worth more than the chest above it, which inverts
        // `Part`'s ordering in data: `part_crossed` would still score the
        // chest, correctly, and the shooter would be punished for the
        // better hit.
        if w.limb_pct == 0 || w.limb_pct > 100 {
            return Err(format!(
                "weapon `{}`: limb_pct is {}, outside 1..=100",
                w.id, w.limb_pct
            ));
        }
        // A weapon with no reach cannot hit anything, and since wire v54 it
        // is also unsendable: a firearm's `EV_SHOT` carries `range_m` as a
        // reach in decimetres, and the encoder refuses an instant shot whose
        // reach is zero because a beam of no length is the same nonsense a
        // zero-speed arrow was. Refused at the door rather than guarded at
        // the encoder — the ammo block below makes the identical argument
        // about `speed_mps`, and for the identical reason: a content bound
        // is a boot failure a person reads, and an encoder bound is an
        // event that silently stops arriving.
        //
        // A bow is the one kind that carries none: its arrow flies until
        // something stops it, so its reach is its round's flight, and a
        // `range_m` on one would be a number nothing reads.
        if w.kind == WeaponKind::Bow {
            if w.range_m != 0 {
                return Err(format!(
                    "weapon `{}`: a bow's reach is its round's flight — no range_m",
                    w.id
                ));
            }
        } else if w.kind == WeaponKind::Melee {
            if w.range_m != 0 || w.reach_cm == 0 {
                return Err(format!(
                    "weapon `{}`: a melee row's reach is `reach_cm`, not `range_m`",
                    w.id
                ));
            }
        } else if w.range_m == 0 && !(w.kind == WeaponKind::Throwable && w.throw.is_some()) {
            // A grenade with no range is thrown and never planted.
            return Err(format!("weapon `{}`: a weapon with no reach", w.id));
        }
        if w.kind != WeaponKind::Melee && w.reach_cm != 0 {
            return Err(format!(
                "weapon `{}`: `reach_cm` is a melee row's; this kind reaches by `range_m`",
                w.id
            ));
        }
        match w.kind {
            WeaponKind::Bow => {
                let rounds = w
                    .ammo
                    .as_deref()
                    .filter(|a| !a.is_empty())
                    .ok_or_else(|| format!("weapon `{}`: bows need ammo", w.id))?;
                // Every round is an item AND has a ballistic row. The
                // second half is the check the schema move exists for: a
                // bow used to carry its own numbers and could not miss
                // them, and now it names rounds that have to supply them.
                // A bow whose arrow has no `[[ammo]]` row would otherwise
                // fire at zero speed rather than refuse to load.
                for id in rounds {
                    item_exists(id, &format!("weapon `{}` ammo", w.id))?;
                    if !c.ammo.iter().any(|a| &a.id == id) {
                        return Err(format!(
                            "weapon `{}`: round `{id}` has no [[ammo]] row to fly by",
                            w.id
                        ));
                    }
                }
                // Preference order is the whole of the ammo policy until a
                // switch verb exists, so a duplicate is a silently dead
                // entry rather than a harmless one.
                for (i, id) in rounds.iter().enumerate() {
                    if rounds[..i].contains(id) {
                        return Err(format!("weapon `{}`: round `{id}` listed twice", w.id));
                    }
                }
            }
            WeaponKind::Firearm => {
                let rounds = w
                    .ammo
                    .as_deref()
                    .filter(|a| !a.is_empty())
                    .ok_or_else(|| format!("weapon `{}`: firearms need ammo", w.id))?;
                // A firearm's round may carry ballistics, and the shipped
                // ones do: it then flies as a bullet with travel time and
                // drop (`sim_core::bullet`). A round without an `[[ammo]]`
                // row still resolves on the trigger's tick (`hitscan`).
                for id in rounds {
                    item_exists(id, &format!("weapon `{}` ammo", w.id))?;
                }
                // A duplicate is a silently dead entry here for the same
                // reason it is on a bow: preference order is the whole of
                // the ammo policy until a switch verb exists.
                for (i, id) in rounds.iter().enumerate() {
                    if rounds[..i].contains(id) {
                        return Err(format!("weapon `{}`: round `{id}` listed twice", w.id));
                    }
                }
            }
            WeaponKind::Melee | WeaponKind::Throwable => {
                if w.ammo.is_some() {
                    return Err(format!(
                        "weapon `{}`: melee/throwable carries no ammo",
                        w.id
                    ));
                }
            }
        }
        // A burning bonus belongs to a melee row whose item can burn —
        // anywhere else it is a number nothing reads.
        if let Some(extra) = w.lit_damage {
            let burns = c.item(&w.id).is_some_and(|i| i.light_burn > 0);
            if w.kind != WeaponKind::Melee || !burns || extra == 0 {
                return Err(format!(
                    "weapon `{}`: lit_damage is a nonzero bonus on a melee row whose \
                     item declares light_burn",
                    w.id
                ));
            }
        }
        // Wear on a blow (NOW §0tl 3), held to the gather table's shapes
        // for a loss row. Melee only: a shot and a charge land through
        // verbs that never read it. V5 (a zero is an inert row — omit it),
        // V1 (it fits the sim's u16), V6 (the item has a condition to
        // lose). V3 has no twin here: every melee row deals body and
        // structure damage (the bake refuses one that does not), so a
        // landed blow always reaches the row.
        if let Some(loss) = w.condition_loss {
            if w.kind == WeaponKind::Throwable {
                return Err(format!(
                    "weapon `{}`: condition_loss on a throwable — the charge \
                     is spent whole, so there is nothing left to wear",
                    w.id
                ));
            }
            if loss == 0 {
                return Err(format!(
                    "weapon `{}`: condition_loss is 0 — drop the row (no wear \
                     on a blow) instead of shipping an inert one (V5)",
                    w.id
                ));
            }
            if loss > u16::MAX as u32 {
                return Err(format!(
                    "weapon `{}`: condition_loss {loss} overflows the sim's u16 \
                     hundredths (V1)",
                    w.id
                ));
            }
            if !c.item(&w.id).is_some_and(|i| i.condition_max > 0) {
                return Err(format!(
                    "weapon `{}`: condition_loss on an item whose condition_max \
                     is 0 — nothing wears on an item with no condition (V6)",
                    w.id
                ));
            }
        }
        // The fuse belongs to exactly one kind, checked both ways for the
        // reason `ballistic` is: a throwable without one is a charge that
        // never blows, and a fuse on a hatchet is a number nothing reads,
        // which is how a content file starts lying about what it arms.
        match w.kind {
            WeaponKind::Throwable => {
                if w.fuse_s.unwrap_or(0) == 0 {
                    return Err(format!(
                        "weapon `{}`: throwables need a nonzero fuse_s",
                        w.id
                    ));
                }
                // A throwable is the raid tool (balance.rs anchor 1) and
                // the raid ratio divides wall hp by this column. Zero here
                // would make that division meaningless *and* plant charges
                // that take nothing off a wall.
                if w.structure == 0 {
                    return Err(format!(
                        "weapon `{}`: the raid tool must deal structure damage",
                        w.id
                    ));
                }
                // A zero radius is not "no splash", it is a division no
                // falloff can do — the falloff divides by it — so it is
                // refused at the door rather than guarded at every use.
                if w.blast_m.unwrap_or(0) == 0 {
                    return Err(format!(
                        "weapon `{}`: throwables need a nonzero blast_m",
                        w.id
                    ));
                }
                // And bounded above at one build cell: the detonation's
                // 3×3 column ring is complete only while a blast cannot
                // reach past one cell (`limits::BLAST_MAX_CM`; the const
                // block in `charge.rs` restates it). A wider blast is a
                // sim change, not a content edit.
                if w.dud_pct.unwrap_or(0) > 100 {
                    return Err(format!(
                        "weapon `{}`: dud_pct {} is over 100",
                        w.id,
                        w.dud_pct.unwrap_or(0)
                    ));
                }
                if w.blast_m.unwrap_or(0) * 100 > sim_core::limits::BLAST_MAX_CM as u32 {
                    return Err(format!(
                        "weapon `{}`: blast_m {} exceeds the sim's one-cell blast scan \
                         (limits::BLAST_MAX_CM) — widen the ring in charge.rs first",
                        w.id,
                        w.blast_m.unwrap_or(0)
                    ));
                }
            }
            _ => {
                if w.fuse_s.is_some() {
                    return Err(format!("weapon `{}`: only throwables carry a fuse_s", w.id));
                }
                if w.blast_m.is_some() {
                    return Err(format!(
                        "weapon `{}`: only throwables carry a blast_m",
                        w.id
                    ));
                }
                if w.dud_pct.is_some() {
                    return Err(format!(
                        "weapon `{}`: only throwables carry a dud_pct",
                        w.id
                    ));
                }
            }
        }
        // The magazine belongs to exactly one kind, checked both ways for
        // the fuse's reason: a firearm without one is the mechanic this
        // column exists to add silently absent — a gun that fires the pack
        // dry in one unbroken stream — and a magazine on a hatchet is a
        // number nothing reads.
        match w.kind {
            WeaponKind::Firearm => {
                if w.magazine.unwrap_or(0) == 0 {
                    return Err(format!(
                        "weapon `{}`: firearms need a nonzero magazine",
                        w.id
                    ));
                }
                if w.reload_ms.unwrap_or(0) == 0 {
                    return Err(format!(
                        "weapon `{}`: a magazine needs a nonzero reload_ms",
                        w.id
                    ));
                }
            }
            _ => {
                if w.magazine.is_some() {
                    return Err(format!("weapon `{}`: only firearms carry a magazine", w.id));
                }
                if w.reload_ms.is_some() {
                    return Err(format!(
                        "weapon `{}`: only a weapon with a magazine carries a reload_ms",
                        w.id
                    ));
                }
            }
        }
        // The draw belongs to the bow: a firearm or a club held drawn is a
        // number nothing reads. Present, it must bake to a real wait — a
        // draw that rounds to nothing is a bow that fires from the hip
        // while its row says otherwise — and fit `RangedDef`'s `u16`.
        if let Some(ms) = w.draw_ms {
            if w.kind != WeaponKind::Bow {
                return Err(format!("weapon `{}`: only a bow carries a draw_ms", w.id));
            }
            let ticks = ms as u64 * sim_core::limits::TICK_HZ as u64 / 1000;
            if ticks == 0 || ticks > u16::MAX as u64 {
                return Err(format!(
                    "weapon `{}`: draw_ms {ms} is {ticks} ticks at {} Hz, outside 1..=u16",
                    w.id,
                    sim_core::limits::TICK_HZ
                ));
            }
        }
        // Both baked fields are `u16` on `RangedDef`, so the ceiling is the
        // field and not a taste — refused here, where a person reads the
        // message, rather than truncated at the bake.
        // The rounds live in the gun's stack data, a byte of it
        // (`combat::GunState`): an extended magazine at its 300% ceiling
        // still fits.
        if w.magazine.unwrap_or(0) * 3 > u32::from(sim_core::combat::GUN_LOADED_MAX) {
            return Err(format!(
                "weapon `{}`: magazine over 85, past what a gun's data holds extended",
                w.id
            ));
        }
        let reload_ticks =
            w.reload_ms.unwrap_or(0) as u64 * sim_core::limits::TICK_HZ as u64 / 1000;
        if reload_ticks > u16::MAX as u64 {
            return Err(format!(
                "weapon `{}`: reload_ms {} is {reload_ticks} ticks, over u16",
                w.id,
                w.reload_ms.unwrap_or(0)
            ));
        }
        // A reload that rounds to nothing is a reload the player never
        // pays, which is this whole column arriving armed and unread —
        // `RangedDef`'s three doc comments name that failure by name.
        if w.magazine.is_some() && reload_ticks == 0 {
            return Err(format!(
                "weapon `{}`: reload_ms {} rounds to zero ticks at {} Hz",
                w.id,
                w.reload_ms.unwrap_or(0),
                sim_core::limits::TICK_HZ
            ));
        }
        // How a gun handles belongs to a gun, and every gun says.
        match (w.kind, &w.gun) {
            (WeaponKind::Firearm, None) => {
                return Err(format!("weapon `{}`: a firearm needs a [weapon.gun]", w.id));
            }
            (WeaponKind::Firearm, Some(g)) => {
                let err = |what: &str| Err(format!("weapon `{}`: gun {what}", w.id));
                if g.pellets == 0 || g.pellets as usize > sim_core::limits::MAX_PELLETS {
                    return err("pellets outside 1..=MAX_PELLETS");
                }
                let angles = [
                    g.aim_cdeg,
                    g.hip_cdeg,
                    g.move_cdeg,
                    g.bloom_cdeg,
                    g.bloom_max_cdeg,
                    g.pellet_cdeg,
                ];
                // 45° of apex is a gun that cannot hit a barn; past it, a typo.
                if angles.iter().any(|&a| a > 4500) {
                    return err("cone over 45 degrees");
                }
                if g.bloom_cdeg > 0 && (g.bloom_max_cdeg < g.bloom_cdeg || g.bloom_recover_ms == 0)
                {
                    return err("bloom needs a max at least one shot's and a recovery");
                }
                if g.pellets == 1 && g.pellet_cdeg > 0 {
                    return err("pellet spread on a one-projectile gun");
                }
                let [near, far] = g.falloff_m;
                if near > far || far > 1000 || g.falloff_pct == 0 || g.falloff_pct > 100 {
                    return err("falloff is not near <= far <= 1000 m, 1..=100 %");
                }
                let [plo, phi] = g.recoil_pitch_cdeg;
                let [ylo, yhi] = g.recoil_yaw_cdeg;
                if plo > phi || phi > 2000 || ylo > yhi || ylo < -2000 || yhi > 2000 {
                    return err("recoil ends out of order or past 20 degrees");
                }
                if g.ads_recoil_pct > 100 {
                    return err("ads_recoil_pct over 100");
                }
                if !(25..=400).contains(&g.velocity_pct) {
                    return err("velocity_pct outside 25..=400");
                }
                for (i, m) in g.mods.iter().enumerate() {
                    if !c.attachments.iter().any(|a| &a.id == m) {
                        return Err(format!(
                            "weapon `{}`: takes `{m}`, which is no [[attachment]]",
                            w.id
                        ));
                    }
                    if g.mods[..i].contains(m) {
                        return Err(format!("weapon `{}`: takes `{m}` twice", w.id));
                    }
                }
                if [g.bloom_recover_ms, g.bloom_delay_ms]
                    .iter()
                    .any(|&ms| ms > 60_000)
                {
                    return err("bloom times over a minute");
                }
            }
            (_, Some(_)) => {
                return Err(format!(
                    "weapon `{}`: only a firearm carries a [weapon.gun]",
                    w.id
                ));
            }
            (_, None) => {}
        }
        // A throw belongs to a melee weapon (the spear) or a throwable (a
        // grenade), and every number
        // on it has to be one the sim can fly: the arrow's sampler, the
        // catalog's windup byte, an arrow's drop on `EV_SHOT`.
        if let Some(t) = &w.throw {
            let err = |what: String| Err(format!("weapon `{}`: throw {what}", w.id));
            // A grenade's `cond` is its burning fuse (`ranged::lob`).
            let wears = c.item(&w.id).is_some_and(|i| i.condition_max > 0);
            match w.kind {
                WeaponKind::Throwable if wears => {
                    return err("on a grenade with a condition_max".into());
                }
                WeaponKind::Melee | WeaponKind::Throwable => {}
                _ => {
                    return err("on a row that is neither a melee weapon nor a throwable".into());
                }
            }
            if t.damage == 0 || t.damage > u32::from(u16::MAX) {
                return err(format!("damage {} outside 1..=u16", t.damage));
            }
            let hz = sim_core::limits::TICK_HZ;
            let speed = t.speed_mps * 1000 / hz;
            let ceiling = sim_core::limits::ARROW_STEP_MM as u32
                * sim_core::limits::MAX_ARROW_SUBSTEPS as u32;
            if speed == 0 || speed > ceiling {
                return err(format!(
                    "speed_mps {} is {speed} mm/tick, outside 1..={ceiling} the arrow's \
                     sampler can trace",
                    t.speed_mps
                ));
            }
            let drop = (t.drop_mps2 * 1000 + hz * hz / 2) / (hz * hz);
            if t.drop_mps2 == 0 || drop >= sim_core::world::SHOT_BULLET {
                return err(format!(
                    "drop_mps2 {} must be nonzero and fly as an arrow",
                    t.drop_mps2
                ));
            }
            let ticks = u64::from(t.windup_ms) * u64::from(hz) / 1000;
            if ticks == 0 || ticks > u64::from(u8::MAX) {
                return err(format!(
                    "windup_ms {} is {ticks} ticks at {hz} Hz, outside 1..=255",
                    t.windup_ms
                ));
            }
        }
    }

    // `Player::mag` is indexed by a dense `mag_slot`, so the number of
    // magazine-bearing rows is a hard cap and not a soft one. Refused here
    // and asserted again at the bake: a ninth firearm that silently lost
    // its slot would fire straight out of the pack, which is the mechanic
    // gone rather than a number wrong.
    let mags = c
        .weapons
        .iter()
        .filter(|w| w.magazine.unwrap_or(0) > 0 || w.kind == WeaponKind::Bow)
        .count();
    if mags > sim_core::limits::MAX_MAGS {
        return Err(format!(
            "{mags} weapons carry a magazine or pick a round, over MAX_MAGS ({})",
            sim_core::limits::MAX_MAGS
        ));
    }

    // Ammo: item-backed rounds carrying the ballistics that used to sit on
    // the bow (`reference/PROJECTILES.md` §9.3). The sampler wall — a round
    // too fast for the collision tracer — is deliberately NOT here: it is
    // arithmetic over `ARROW_STEP_MM` and `TICK_HZ`, which are sim-core's
    // constants, so `bake.rs` keeps it where it can read them.
    for a in &c.ammo {
        item_exists(&a.id, "ammo")?;
        if c.ammo.iter().filter(|o| o.id == a.id).count() > 1 {
            return Err(format!("ammo `{}`: listed twice", a.id));
        }
        // Zero speed is an arrow that never leaves the bow, and it is a
        // division below (`range_mm / speed`), so it is refused at the
        // door rather than guarded at the use.
        if a.speed_mps == 0 {
            return Err(format!("ammo `{}`: a round with no muzzle speed", a.id));
        }
        // Zero drop is legal and means a flat round — the schema has no
        // opinion about gravity, only about a round that cannot fly.
        //
        // A round that hits for nothing, or for more than twice what its
        // weapon says, is a typo rather than a balance call — unless it
        // names its own pellets, when it is a different shot entirely: a
        // slug is one ball worth a whole shell of buckshot.
        let ceiling = if a.pellets > 0 { 1000 } else { 200 };
        if a.damage_pct == 0 || a.damage_pct > ceiling {
            return Err(format!(
                "ammo `{}`: damage_pct {} is outside 1..={ceiling}",
                a.id, a.damage_pct
            ));
        }
        // A fire that goes out before it starts, or outlives the wire's
        // twelve bits of ticks (`world::EV_FIRE`), is a typo.
        let [lo, hi] = a.fire_s;
        if a.fire_s != [0, 0] && (lo == 0 || lo > hi || hi > 120) {
            return Err(format!(
                "ammo `{}`: fire_s [{lo}, {hi}] is not 1 <= shortest <= longest <= 120",
                a.id
            ));
        }
        // A round's own pellets and falloff, the gun's bounds.
        if a.pellets as usize > sim_core::limits::MAX_PELLETS {
            return Err(format!("ammo `{}`: pellets past MAX_PELLETS", a.id));
        }
        let [near, far] = a.falloff_m;
        if a.falloff_pct > 100 || (a.falloff_pct > 0 && (near > far || far > 1000)) {
            return Err(format!(
                "ammo `{}`: falloff is not near <= far <= 1000 m, 0..=100 %",
                a.id
            ));
        }
        // (see the attachments below)
        // A blast is a planted charge's, so it has a charge's bound: one
        // build cell (`charge::BLAST_MAX_CM`), and numbers that fit `u16`.
        if let Some(b) = a.blast {
            if b.blast_m == 0 || b.blast_m * 100 > 300 {
                return Err(format!("ammo `{}`: blast_m outside 1..=3", a.id));
            }
            if b.damage > u16::MAX as u32 || b.structure > u16::MAX as u32 {
                return Err(format!("ammo `{}`: blast numbers over u16", a.id));
            }
            if a.fire_s != [0, 0] {
                return Err(format!("ammo `{}`: a round either burns or blows up", a.id));
            }
        }
    }

    // Weapon attachments: item-backed, one bit each of a gun's mask, and
    // every number a share of the gun's own inside a range a typo leaves.
    if c.attachments.len() > sim_core::limits::MAX_MODS {
        return Err(format!(
            "{} attachments, past the {} bits of a gun's mask",
            c.attachments.len(),
            sim_core::limits::MAX_MODS
        ));
    }
    for (i, a) in c.attachments.iter().enumerate() {
        item_exists(&a.id, "attachment")?;
        if c.attachments[..i].iter().any(|o| o.id == a.id) {
            return Err(format!("attachment `{}`: listed twice", a.id));
        }
        let shares = [
            ("aim_pct", a.aim_pct, 10, 300),
            ("hip_pct", a.hip_pct, 10, 300),
            ("recoil_pct", a.recoil_pct, 10, 300),
            ("damage_pct", a.damage_pct, 10, 300),
            ("velocity_pct", a.velocity_pct, 25, 200),
            ("rate_pct", a.rate_pct, 50, 200),
            ("magazine_pct", a.magazine_pct, 100, 300),
        ];
        for (what, v, lo, hi) in shares {
            if !(lo..=hi).contains(&v) {
                return Err(format!(
                    "attachment `{}`: {what} {v} outside {lo}..={hi}",
                    a.id
                ));
            }
        }
        if a.zoom_pct > 95 {
            return Err(format!("attachment `{}`: zoom_pct past 95", a.id));
        }
    }

    // Armor: item-backed, worn in the slot the item declares, sane range.
    for a in &c.armors {
        item_exists(&a.id, "armor")?;
        let item_slot = c.item(&a.id).map(|i| i.slot);
        if item_slot != Some(a.slot.equip()) {
            return Err(format!("armor `{}`: item slot disagrees", a.id));
        }
        if a.reduction_pct > 90 {
            return Err(format!("armor `{}`: reduction over 90%", a.id));
        }
        if a.full_body && a.slot != ArmorSlot::Body {
            return Err(format!(
                "armor `{}`: a full-body piece is worn on the body",
                a.id
            ));
        }
        if a.fills.contains(&a.slot) || (a.full_body && !a.fills.is_empty()) {
            return Err(format!(
                "armor `{}`: fills its own slot, or names fills on a full-body piece",
                a.id
            ));
        }
    }

    // Consumables and deployables: item-backed; doors declare material
    // and stay strictly weaker than that material's wall (the intended
    // breach point); non-doors declare none.
    for con in &c.consumables {
        item_exists(&con.id, "consumable")?;
        if con.belt_recovery && con.health == 0 {
            return Err(format!(
                "consumable `{}`: belt recovery needs health",
                con.id
            ));
        }
        if con.health == 0 && con.food == 0 && con.water == 0 {
            // A row that only moves the Verdigris would work in the sim and
            // never be eaten: the client's eat verb reads the catalog's
            // food, water and health (`ItemRow::eats`), which carry no fel.
            if con.fel != 0 {
                return Err(format!(
                    "consumable `{}`: a fel-only row is never eaten — give it some health, food or water",
                    con.id
                ));
            }
            return Err(format!("consumable `{}`: does nothing", con.id));
        }
        if !(-1000..=1000).contains(&con.fel) {
            return Err(format!(
                "consumable `{}`: fel {} outside ±1000 per mille",
                con.id, con.fel
            ));
        }
        // A heal with no span would be an instant heal, and the sim's ramp
        // divides by the span — refuse the row rather than let a division
        // decide (survival.rs).
        if con.health > 0 && con.seconds == 0 {
            return Err(format!(
                "consumable `{}`: heals {} hp over 0 s — health needs a span",
                con.id, con.health
            ));
        }
        // The meters are u16 in the sim and the bake refuses past them;
        // catch it here, where the message can name the file.
        if con.food > u16::MAX as u32 || con.water > u16::MAX as u32 {
            return Err(format!("consumable `{}`: food/water overflows u16", con.id));
        }
        // Seeds from eating: the leftover is a real item, its chance a per
        // mille, and a chance with nothing to leave is a typo.
        match &con.leaves {
            Some(l) => {
                item_exists(l, "consumable leaves")?;
                if con.leaves_pm == 0 || con.leaves_pm > 1000 {
                    return Err(format!(
                        "consumable `{}`: leaves_pm {} outside 1..=1000",
                        con.id, con.leaves_pm
                    ));
                }
            }
            None if con.leaves_pm != 0 => {
                return Err(format!(
                    "consumable `{}`: leaves_pm {} with nothing to leave",
                    con.id, con.leaves_pm
                ));
            }
            None => {}
        }
    }

    // Wet and cold (weather v0). Everything is per mille of a meter, so
    // nothing may pass 1000, and a cold that kills a full body in under five
    // minutes is a bug, not a winter.
    {
        let e = &c.balance.exposure;
        for (name, v) in [
            ("wet_rain_per_s", e.wet_rain_per_s),
            ("dry_per_s", e.dry_per_s),
            ("dry_fire_per_s", e.dry_fire_per_s),
            ("night_cold", e.night_cold),
            ("rain_cold", e.rain_cold),
            ("wind_cold", e.wind_cold),
            ("wet_cold", e.wet_cold),
            ("fire_warmth", e.fire_warmth),
            ("torch_warmth", e.torch_warmth),
            ("chill_rise_per_s", e.chill_rise_per_s),
            ("chill_fall_per_s", e.chill_fall_per_s),
            ("hurt_at", e.hurt_at),
            ("fire_comfort", e.fire_comfort),
            ("company_comfort", e.company_comfort),
            ("comfort_per_s", e.comfort_per_s),
            ("regen_chill_max", e.regen_chill_max),
            ("cold_per_c", e.cold_per_c),
            ("heat_per_c", e.heat_per_c),
            ("wet_cool", e.wet_cool),
            ("clothes_heat_pm", e.clothes_heat_pm),
            ("heat_hurt_at", e.heat_hurt_at),
            ("fel_rise_per_s", e.fel_rise_per_s),
            ("fel_vent_per_s", e.fel_vent_per_s),
            ("fel_fall_per_s", e.fel_fall_per_s),
            ("fel_hurt_at", e.fel_hurt_at),
            ("fel_regen_max", e.fel_regen_max),
            ("fel_ward_max", e.fel_ward_max),
            ("fel_pocket_per_s", e.fel_pocket_per_s),
            ("snow_wet_pm", e.snow_wet_pm),
        ] {
            if v > 1000 {
                return Err(format!("exposure `{name}`: {v} is past 1000 per mille"));
            }
        }
        if e.soak_depth_cm > u16::MAX as u32 || e.heat_radius_cm > u16::MAX as u32 {
            return Err("exposure: a distance overflows u16 cm".to_string());
        }
        if e.chill_rise_per_s > 0 && e.chill_fall_per_s == 0 {
            return Err("exposure: a chill that never falls would never warm".to_string());
        }
        // Clothing v1: the share's denominator, a byte of per cent short of
        // overflowing the sim's per mille.
        if e.warm_full_pct > 6000 {
            return Err(format!(
                "exposure: warm_full_pct {} past 6000",
                e.warm_full_pct
            ));
        }
        if e.dry_ref_c < 0 {
            return Err("exposure: dry_ref_c under 0 would never dry".to_string());
        }
        let hp = c.balance.globals.player_hp;
        let cl = &c.balance.climate;
        for (name, v) in [
            ("cold_below_c", e.cold_below_c),
            ("hot_above_c", e.hot_above_c),
            ("shade_c", e.shade_c),
            ("dry_ref_c", e.dry_ref_c),
            ("temperate_low_c", cl.temperate_low_c),
            ("temperate_high_c", cl.temperate_high_c),
            ("arid_low_c", cl.arid_low_c),
            ("arid_high_c", cl.arid_high_c),
            ("arctic_low_c", cl.arctic_low_c),
            ("arctic_high_c", cl.arctic_high_c),
            ("rain_cool_c", cl.rain_cool_c),
            ("crop_frost_c", cl.crop_frost_c),
            ("crop_warm_c", cl.crop_warm_c),
            ("crop_hot_c", cl.crop_hot_c),
            ("crop_scorch_c", cl.crop_scorch_c),
        ] {
            if !(-100..=100).contains(&v) {
                return Err(format!("climate `{name}`: {v} °C is past ±100"));
            }
        }
        if cl.temperate_low_c > cl.temperate_high_c
            || cl.arid_low_c > cl.arid_high_c
            || cl.arctic_low_c > cl.arctic_high_c
        {
            return Err("[climate]: a biome's dawn is warmer than its afternoon".into());
        }
        if cl.cloud_flatten_pm > 1000 || cl.lapse_from_m > u16::MAX as u32 || cl.lapse_m > 1000 {
            return Err("[climate]: cloud past 1000 per mille or a lapse out of range".into());
        }
        // Snow (snow v0): an armed exposure reads the air for what falls,
        // and with no `[climate]` the air is 0 °C everywhere: every rain
        // would be snow, on the bodies and in every client's sky.
        let no_air = [
            cl.temperate_low_c,
            cl.temperate_high_c,
            cl.arid_low_c,
            cl.arid_high_c,
        ] == [0; 4];
        if (e.chill_rise_per_s > 0 || e.fel_rise_per_s > 0) && no_air {
            return Err(
                "[exposure] is armed with no [climate]: the air would read 0 °C \
                 everywhere and every rain would fall as snow"
                    .into(),
            );
        }
        let crop = [
            cl.crop_frost_c,
            cl.crop_warm_c,
            cl.crop_hot_c,
            cl.crop_scorch_c,
        ];
        if crop != [0; 4] && !(crop[0] < crop[1] && crop[1] <= crop[2] && crop[2] < crop[3]) {
            return Err("[climate]: the crop curve must run frost < warm <= hot < scorch".into());
        }
        if e.heat_per_c > 0 && e.hot_above_c <= e.cold_below_c {
            return Err("[exposure]: the air turns hot before it stops being cold".into());
        }
        if e.heat_water_pct > 300 {
            return Err("[exposure]: the heat burns at most 300% more water".into());
        }
        if e.fel_rise_per_s > 0 && e.fel_fall_per_s == 0 {
            return Err("exposure: a Verdigris that never falls would never leave you".into());
        }
        if e.fel_rise_per_s > 0 && e.fel_regen_max > e.fel_hurt_at {
            return Err("exposure: a body may not mend while the Verdigris hurts it".into());
        }
        if e.fel_hp_per_min > 0 && hp / e.fel_hp_per_min < 5 {
            return Err(format!(
                "exposure: a full Verdigris kills {hp} hp in under 5 min ({} hp/min)",
                e.fel_hp_per_min
            ));
        }
        if e.heat_hp_per_min > 0 && hp / e.heat_hp_per_min < 5 {
            return Err(format!(
                "exposure: full heat kills {hp} hp in under 5 min ({} hp/min)",
                e.heat_hp_per_min
            ));
        }
        if e.cold_food_pct > 300 || e.cold_water_pct > 300 {
            return Err("[exposure]: the cold burns at most 300% more food or water".into());
        }
        if e.regen_hp_per_min > 60 {
            return Err("[exposure]: regen heals at most 60 hp a minute".into());
        }
        if e.regen_fed_pct > 100 || e.regen_comfort_pct > 1000 || e.regen_cap_pct > 100 {
            return Err("[exposure]: regen's fed ≤ 100%, comfort ≤ 1000%, cap ≤ 100%".into());
        }
        if e.regen_food_pct > 300 || e.regen_water_pct > 300 {
            return Err("[exposure]: regen burns at most 300% more food or water".into());
        }
        if e.regen_hp_per_min > 0 && e.regen_chill_max >= e.hurt_at {
            // Regen and the cold share one accumulator (`exposure::step`).
            return Err("[exposure]: regen_chill_max must be under hurt_at".into());
        }
        if e.fire_comfort > 0 && e.comfort_per_s == 0 {
            return Err("[exposure]: comfort that never moves would never rise".into());
        }
        // A zero meter is `[survival]`'s to refuse, with its own words.
        let sv = &c.balance.survival;
        if sv.max_food > 0
            && sv.max_water > 0
            && (e.regen_food_min > sv.max_food || e.regen_water_min > sv.max_water)
        {
            return Err("[exposure]: regen asks for more food or water than a meter holds".into());
        }
        if e.regen_calm_s > u16::MAX as u32 {
            return Err("[exposure]: regen_calm_s overflows u16".into());
        }
        if e.hurt_hp_per_min > 0 && hp / e.hurt_hp_per_min < 5 {
            return Err(format!(
                "exposure: full cold kills {hp} hp in under 5 min ({} hp/min)",
                e.hurt_hp_per_min
            ));
        }
        for a in &c.armors {
            if !(-100..=100).contains(&a.cold_pct) {
                return Err(format!(
                    "armor `{}`: cold_pct {} outside ±100",
                    a.id, a.cold_pct
                ));
            }
        }
    }

    // The survival clock. Every one of these would be a division by zero,
    // a meter that never moves, or a body that cannot be hurt — each of
    // which would make the clock silently inert, which is the failure mode
    // the module's whole point is to avoid.
    {
        let s = &c.balance.survival;
        for (name, v) in [
            ("max_food", s.max_food),
            ("max_water", s.max_water),
            ("food_minutes_to_empty", s.food_minutes_to_empty),
            ("water_minutes_to_empty", s.water_minutes_to_empty),
            ("starve_hp_per_min", s.starve_hp_per_min),
            ("dehydrate_hp_per_min", s.dehydrate_hp_per_min),
        ] {
            if v == 0 {
                return Err(format!("survival `{name}`: must be ≥ 1"));
            }
        }
        if s.max_food > u16::MAX as u32 || s.max_water > u16::MAX as u32 {
            return Err("survival: meter ceiling overflows u16".to_string());
        }
        for (name, v) in [
            ("sprint_food_pct", s.sprint_food_pct),
            ("sprint_water_pct", s.sprint_water_pct),
            ("swing_food_pct", s.swing_food_pct),
            ("swing_water_pct", s.swing_water_pct),
        ] {
            if v > 1000 {
                return Err(format!("survival: {name} {v} is over 1000"));
            }
        }
        // A wound that opens must also close: with no rate it would never
        // drain, and the BLEEDING chip would stay up forever.
        if s.bleed_pct > 100 || (s.bleed_pct > 0 && s.bleed_hp_per_min == 0) {
            return Err(format!(
                "survival: bleed_pct {} needs a percentage and a bleed_hp_per_min",
                s.bleed_pct
            ));
        }
        if s.spawn_food > s.max_food
            || s.spawn_water > s.max_water
            || s.spawn_hp > c.balance.globals.player_hp
        {
            return Err("survival: a spawn value is over its ceiling".to_string());
        }
        // A clock that kills a full-hp body faster than it takes to notice
        // is a bug, not a balance choice. One point per minute per meter is
        // the floor the band asserts against in `test_content`.
        let hp = c.balance.globals.player_hp;
        let worst = s.starve_hp_per_min + s.dehydrate_hp_per_min;
        if worst == 0 || hp / worst < 5 {
            return Err(format!(
                "survival: both meters empty kill {hp} hp in under 5 min ({worst} hp/min)"
            ));
        }
        // **A clock must have an answer.** The clock shipped on 2026-08-03
        // over an island that paid no food at all: five consumable rows
        // parsed, validated and hashed into the WAL header, and not one
        // node, recipe or verb that produced a single unit of any of them
        // (the merge-gate judge's ranked gap 1,
        // `findings/archive-prestamp/pass-20260803-041958-02-judge.md`).
        // Every other check in this block refuses a clock that is silently
        // *inert*; this one refuses a clock that is silently
        // **unanswerable**, which costs a player the whole session rather
        // than nothing.
        //
        // A drink that costs more hp than a body has is not a hard choice,
        // it is a suicide button; and one that costs hp while restoring
        // nothing is a tax with no purchase. Both are refused here, where
        // the message can name the file (survival.rs `drink`).
        if s.drink_water == 0 && s.drink_hp_cost > 0 {
            return Err(format!(
                "survival: the drink costs {} hp and restores no water",
                s.drink_hp_cost
            ));
        }
        if s.drink_hp_cost >= hp {
            return Err(format!(
                "survival: one drink costs {} of {hp} hp — the sea is salt, not lethal",
                s.drink_hp_cost
            ));
        }

        // Reachable means a gatherable pays it, **or the drink verb is
        // armed, or a live verb opens a container whose table rolls it** —
        // the payout paths the sim has. The drink counts because it is a
        // verb the sim actually runs against the heightfield every shard
        // boots on. Loot tables count since world containers v0
        // (2026-08-14): a barrel is smashed (`gather::smash`) and a crate
        // or a cache is opened (`worldcont::open`), so every container
        // `bake::container_index` knows is reachable loot — and only
        // those, because a table naming any other container is refused at
        // bake and its rows reach nobody. This comment refused to count
        // loot while no verb opened a container and promised to widen the
        // set in the commit the verb landed in; the verb landed, and the
        // widening is below (2026-08-17).
        let mut gathered_food = false;
        let mut gathered_water = s.drink_water > 0;
        for g in &c.gatherables {
            for id in [Some(&g.output), g.secondary.as_ref().map(|s| &s.output)]
                .into_iter()
                .flatten()
            {
                for con in &c.consumables {
                    if &con.id != id {
                        continue;
                    }
                    gathered_food |= con.food > 0;
                    gathered_water |= con.water > 0;
                }
            }
        }
        for l in &c.loot_tables {
            if crate::bake::container_index(&l.container).is_none() {
                continue;
            }
            // A guaranteed row pays on every open, so it is as reachable as
            // any weighted one — more so.
            let paid = l
                .entries
                .iter()
                .map(|e| &e.item)
                .chain(l.guaranteed.iter().map(|g| &g.item));
            for item in paid {
                for con in &c.consumables {
                    if &con.id != item {
                        continue;
                    }
                    gathered_food |= con.food > 0;
                    gathered_water |= con.water > 0;
                }
            }
        }
        if !gathered_food {
            return Err("survival: hunger drains and nothing on the island pays \
                 a consumable with `food` — the clock has no answer"
                .to_string());
        }
        if !gathered_water {
            return Err(
                "survival: thirst drains, `drink_water` is 0 and nothing on the \
                 island pays a consumable with `water` — the clock has no answer"
                    .to_string(),
            );
        }
    }

    // The spawn kit. Every refusal here is the same class: a kit that seats
    // a player holding something the rest of the tables disagree about.
    // An EMPTY kit is legal and means a naked beach spawn — but only while
    // bare hands can start the loop; the boot rule at the end of this
    // block is the coupling (NOW.md §0kit).
    {
        let kit = &c.balance.spawn_kit;
        if kit.len() > INV_SLOTS {
            return Err(format!(
                "spawn_kit: {} stacks will not fit {INV_SLOTS} inventory slots",
                kit.len()
            ));
        }
        let mut seen_items = BTreeSet::new();
        for e in kit {
            let def = c
                .item(&e.item)
                .ok_or_else(|| format!("spawn_kit: no such item `{}`", e.item))?;
            if e.count == 0 {
                return Err(format!(
                    "spawn_kit `{}`: grants 0, which is a slot that draws empty",
                    e.item
                ));
            }
            if e.count > def.stack {
                return Err(format!(
                    "spawn_kit `{}`: grants {} past its own stack size {}",
                    e.item, e.count, def.stack
                ));
            }
            // One entry per item. Two stacks of the same thing is not
            // wrong so much as a typo that silently halves what the author
            // thought they were granting — `grant_kit` writes slots in
            // order and never merges.
            if !seen_items.insert(&e.item) {
                return Err(format!("spawn_kit: `{}` granted twice", e.item));
            }
        }
        // The boot rule (NOW.md §0kit). Since 2026-08-15 no swung node pays
        // bare hands, so the kit is the only thing standing between a fresh
        // spawn and a world it cannot touch. When that is true of the
        // tables, the kit must hold a tool at least one swung node pays —
        // an empty kit, or a kit of non-tools (a torch), would boot a
        // world where `gather::swing` refuses every swing forever:
        // unwinnable, and green on every other gate. A swung node is
        // `hits >= 2`; the bush (`hits = 1`) is an instant hand pickup and
        // keeps its `hand` row on purpose, so it neither lifts the
        // condition nor satisfies the kit.
        let swung: Vec<&Gatherable> = c.gatherables.iter().filter(|g| g.hits >= 2).collect();
        let hands_pay = swung.iter().any(|g| g.yield_per_hit.contains_key("hand"));
        if !swung.is_empty() && !hands_pay {
            let kit_pays = kit
                .iter()
                .any(|e| swung.iter().any(|g| g.yield_per_hit.contains_key(&e.item)));
            if !kit_pays {
                return Err(
                    "spawn_kit: no swung node pays bare hands and the kit grants \
                     no tool any swung node pays — a fresh spawn could never \
                     gather; grant a paying tool in balance.toml `[[spawn_kit]]` \
                     (the rock) or give a swung node a `hand` row in \
                     gatherables.toml"
                        .to_string(),
                );
            }
        }
    }

    for d in &c.deployables {
        item_exists(&d.id, "deployable")?;
        if c.item(&d.id).map(|i| i.slot) != Some(EquipSlot::Hand) {
            return Err(format!("deployable `{}`: not a hand item", d.id));
        }
        if d.hp == 0 {
            return Err(format!("deployable `{}`: hp must be ≥ 1", d.id));
        }
        match (d.archetype, d.material) {
            (
                DeployArchetype::Door | DeployArchetype::GarageDoor | DeployArchetype::DoubleDoor,
                None,
            ) => {
                return Err(format!("deployable `{}`: doors declare material", d.id));
            }
            (
                DeployArchetype::Door | DeployArchetype::GarageDoor | DeployArchetype::DoubleDoor,
                Some(m),
            ) => {
                let wall = piece_hp(Shape::Wall, m)
                    .ok_or_else(|| format!("deployable `{}`: no {m:?} wall exists", d.id))?;
                if d.hp >= wall {
                    return Err(format!(
                        "deployable `{}`: door hp {} must stay under the {m:?} wall's {wall}",
                        d.id, d.hp
                    ));
                }
                // The door says what it is made of twice: `material` for
                // the wall it stays under, `matter` for what a blow on it
                // sounds like. A wooden door that rang like steel is the
                // disagreement this refuses.
                let said = match m {
                    Material::Twig | Material::Wood => DeployMatter::Wood,
                    Material::Stone => DeployMatter::Stone,
                    Material::Metal => DeployMatter::Metal,
                };
                if d.matter != said {
                    return Err(format!(
                        "deployable `{}`: matter {:?} disagrees with material {m:?}",
                        d.id, d.matter
                    ));
                }
            }
            (_, Some(_)) => {
                return Err(format!(
                    "deployable `{}`: only doors declare material",
                    d.id
                ));
            }
            (_, None) => {}
        }
        // The lock and its placement class are one thing said twice, and
        // the sim indexes on both: `place_deploy` picks the lock branch
        // off the archetype and picks "the address must hold a door" off
        // the placement. A row that said one without the other would be
        // a lock that mints a deploy record on a doorway, or a door-class
        // deployable the lock store never hears about.
        match (d.archetype, d.placement) {
            (DeployArchetype::Lock, Placement::Door) => {}
            (DeployArchetype::Lock, p) => {
                return Err(format!(
                    "deployable `{}`: a lock is placement `door`, not {p:?}",
                    d.id
                ));
            }
            (a, Placement::Door) => {
                return Err(format!(
                    "deployable `{}`: placement `door` is the lock's alone, not {a:?}'s",
                    d.id
                ));
            }
            _ => {}
        }
        let socket = match d.archetype {
            DeployArchetype::Door => Some(Placement::Doorway),
            DeployArchetype::WindowBars
            | DeployArchetype::WindowGlass
            | DeployArchetype::WindowShutter => Some(Placement::Window),
            DeployArchetype::GarageDoor | DeployArchetype::DoubleDoor => Some(Placement::WallFrame),
            _ => None,
        };
        if socket.is_some_and(|p| d.placement != p)
            || (socket.is_none()
                && matches!(
                    d.placement,
                    Placement::Doorway | Placement::Window | Placement::WallFrame
                ))
        {
            return Err(format!("deployable `{}`: insert and socket disagree", d.id));
        }
    }
    // At most one code lock and one key lock. The sim resolves the item to
    // give back when a lock is unbolted by which kind it was
    // (`deploy::lock_row`), so a second row of a kind would hand back the
    // wrong item.
    for keyed in [false, true] {
        let locks = c
            .deployables
            .iter()
            .filter(|d| d.archetype == DeployArchetype::Lock && d.keyed == keyed)
            .count();
        if locks > 1 {
            return Err(format!(
                "deployables: {locks} lock rows with keyed = {keyed}, and the sim can only name one"
            ));
        }
    }
    if let Some(d) = c
        .deployables
        .iter()
        .find(|d| d.keyed && d.archetype != DeployArchetype::Lock)
    {
        return Err(format!("deployable `{}`: only a lock can be keyed", d.id));
    }
    // Comfort is per mille and needs a reach, and a reach needs comfort.
    for d in &c.deployables {
        if d.comfort > 1000 {
            return Err(format!(
                "deployable `{}`: comfort is per mille, at most 1000",
                d.id
            ));
        }
        if (d.comfort > 0) != (d.comfort_radius_cm > 0) {
            return Err(format!(
                "deployable `{}`: comfort and comfort_radius_cm come together",
                d.id
            ));
        }
        if d.comfort_radius_cm > u32::from(u16::MAX) {
            return Err(format!("deployable `{}`: comfort_radius_cm over u16", d.id));
        }
    }

    // The decay ladder: one rate per material, each a live percent, and
    // **monotone against toughness** — a tougher grade must not rot
    // faster than a weaker one, or upgrading would cost materials to
    // shorten a base's life. That is the reference's shape (§5's ladder
    // runs 1 h twig → 3 h wood → 5 h stone → 8 h metal) and it is the one
    // property of these four numbers a reader cannot check by eye.
    {
        let d = &c.balance.globals.decay_pct_per_period;
        for m in [
            Material::Twig,
            Material::Wood,
            Material::Stone,
            Material::Metal,
        ] {
            match d.get(&m) {
                None => return Err(format!("balance: no decay rate for {m:?}")),
                Some(0) => {
                    return Err(format!(
                        "balance: {m:?} decays 0% per period, which is a piece                          that never rots — turn upkeep off with                          upkeep_pct_per_day instead of by rounding"
                    ))
                }
                Some(p) if *p > 100 => {
                    return Err(format!("balance: {m:?} decays {p}% per period, over 100"))
                }
                Some(_) => {}
            }
        }
        let (tw, w, st, me) = (
            d[&Material::Twig],
            d[&Material::Wood],
            d[&Material::Stone],
            d[&Material::Metal],
        );
        if !(tw >= w && w >= st && st >= me) {
            return Err(format!(
                "balance: the decay ladder is not monotone (twig {tw}, wood {w},                  stone {st}, metal {me}) — a tougher grade rotting faster makes an                  upgrade cost materials to shorten a base's life"
            ));
        }
    }

    // Upkeep v2. The ladder climbs: its steps strictly ascending and each
    // rate at least the one below it (first against `upkeep_pct_per_day`),
    // because a base that got cheaper per piece by growing would make the
    // reference's lever against sprawl pay the sprawler. A rate over 100 %
    // a day is a base that costs more to keep than to build, which is not
    // a number anybody meant.
    {
        let g = &c.balance.globals;
        if g.upkeep_steps.len() > sim_core::limits::UPKEEP_STEPS {
            return Err(format!(
                "balance: {} upkeep steps, the sim carries {}",
                g.upkeep_steps.len(),
                sim_core::limits::UPKEEP_STEPS
            ));
        }
        let (mut after_prev, mut rate_prev) = (0u32, g.upkeep_pct_per_day * 10);
        for [after, permille] in &g.upkeep_steps {
            if *after <= after_prev {
                return Err(format!(
                    "balance: upkeep step at {after} pieces does not climb past {after_prev}"
                ));
            }
            if *permille < rate_prev || *permille > 1000 {
                return Err(format!(
                    "balance: upkeep step past {after} pieces charges {permille}‰ a day — the \
                     ladder must not fall below {rate_prev}‰ nor pass 1000‰"
                ));
            }
            (after_prev, rate_prev) = (*after, *permille);
        }
        if let Some(p) = g.inside_decay_pct {
            if p == 0 || p > 100 {
                return Err(format!(
                    "balance: inside_decay_pct {p} — a live percent of the ladder rate, 1..=100 \
                     (leave it out for the full rate)"
                ));
            }
        }
    }

    // Loot: every entry exists, weights and count ranges sane.
    let mut containers = BTreeSet::new();
    for l in &c.loot_tables {
        if !containers.insert(l.container.clone()) {
            return Err(format!("loot `{}`: duplicate container", l.id));
        }
        if l.rolls_min == 0 || l.rolls_min > l.rolls_max {
            return Err(format!("loot `{}`: bad rolls range", l.id));
        }
        if l.entries.is_empty() {
            return Err(format!("loot `{}`: empty table", l.id));
        }
        // A container nothing can open is a container that never pays.
        if l.hits == 0 {
            return Err(format!("loot `{}`: zero hits would never open", l.id));
        }
        for e in &l.entries {
            item_exists(&e.item, &format!("loot `{}` entry", l.id))?;
            if e.weight == 0 {
                return Err(format!("loot `{}`: zero weight on `{}`", l.id, e.item));
            }
            if e.count_min == 0 || e.count_min > e.count_max {
                return Err(format!("loot `{}`: bad count range on `{}`", l.id, e.item));
            }
        }
        // Guaranteed rows (loot guaranteed column v0): real items, a count
        // that pays something, and each item once — two certain rows of one
        // item are one row written twice, and the second is where a price
        // edit goes to be missed.
        let mut sure = BTreeSet::new();
        for g in &l.guaranteed {
            item_exists(&g.item, &format!("loot `{}` guaranteed row", l.id))?;
            if g.count_min == 0 || g.count_min > g.count_max {
                return Err(format!(
                    "loot `{}`: bad guaranteed count range on `{}`",
                    l.id, g.item
                ));
            }
            if !sure.insert(g.item.clone()) {
                return Err(format!("loot `{}`: `{}` is guaranteed twice", l.id, g.item));
            }
        }
    }

    // The heli: every number has to be something it can fly. Its gun
    // reach is bounded by the round's walk (`heli::ROUND_SAMPLES` samples
    // of `ARROW_STEP_MM`), and its heights by the wire's y window.
    if let Some(h) = &c.heli {
        let positive = [
            (h.first_seconds, "first_seconds"),
            (h.every_seconds, "every_seconds"),
            (h.patrol_seconds, "patrol_seconds"),
            (h.speed_mps, "speed_mps"),
            (h.engage_speed_mps, "engage_speed_mps"),
            (h.cruise_m, "cruise_m"),
            (h.engage_m, "engage_m"),
            (h.orbit_m, "orbit_m"),
            (h.detect_m, "detect_m"),
            (h.lose_seconds, "lose_seconds"),
            (h.range_m, "range_m"),
            (h.damage, "damage"),
            (h.burst, "burst"),
            (h.rate_ms, "rate_ms"),
            (h.burst_gap_ms, "burst_gap_ms"),
        ];
        if let Some((_, what)) = positive.iter().find(|(v, _)| *v == 0) {
            return Err(format!("heli: `{what}` is zero"));
        }
        if h.every_seconds <= h.patrol_seconds {
            return Err("heli: every_seconds is the whole cycle, so it outlasts the patrol".into());
        }
        if h.speed_mps > 60 || h.engage_speed_mps > h.speed_mps {
            return Err("heli: speeds are 1–60 m/s, engage no faster than cruise".into());
        }
        if h.cruise_m > 100 || h.engage_m > 100 || h.engage_m < 10 {
            return Err("heli: heights are 10–100 m over the ground".into());
        }
        if h.range_m > 100 {
            return Err("heli: range_m past 100 m outruns the round's walk".into());
        }
        if h.detect_m > 170 {
            return Err(
                "heli: detect_m past 170 m spots players who cannot see it yet \
                 (the snapshot interest band is 176 m)"
                    .into(),
            );
        }
        if h.damage > 100 || h.burst > 60 {
            return Err("heli: damage is at most 100 a round, a burst at most 60".into());
        }
        if h.spread_cm_per_10m > 200 || h.rate_ms > 10_000 || h.burst_gap_ms > 60_000 {
            return Err("heli: spread at most 200 cm per 10 m, rate 10 s, gap 60 s".into());
        }
    }

    // The supply drop: a timetable one slot can keep, and tables that pay.
    if let Some(a) = &c.airdrop {
        if !(10..=1440).contains(&a.every_minutes) || a.first_minutes > 1440 {
            return Err("airdrop: every_minutes is 10-1440, first_minutes at most 1440".into());
        }
        if a.jitter_minutes >= a.every_minutes {
            return Err("airdrop: jitter_minutes must be under every_minutes".into());
        }
        item_exists(&a.signal, "airdrop: signal")?;
        if !(10..=600).contains(&a.signal_lock_seconds) {
            return Err("airdrop: signal_lock_seconds is 10-600".into());
        }
        if !(10..=600).contains(&a.lock_seconds) || !(1..=120).contains(&a.mark_minutes) {
            return Err("airdrop: lock_seconds is 10-600, mark_minutes 1-120".into());
        }
        if a.min_awake > sim_core::limits::MAX_PLAYERS as u32 {
            return Err("airdrop: min_awake is more players than a shard seats".into());
        }
        if !(1..=8).contains(&a.early_rolls) {
            return Err("airdrop: early_rolls is 1-8".into());
        }
        for name in [&a.container, &a.early_container] {
            if !containers.contains(name) {
                return Err(format!("airdrop: no loot table fills `{name}`"));
            }
        }
    }

    if let Some(k) = &c.coffer {
        if !(2..=60).contains(&k.count_minutes) || !(1..=1440).contains(&k.rest_minutes) {
            return Err("coffer: count_minutes is 2-60, rest_minutes 1-1440".into());
        }
        if !(1..=8).contains(&k.rolls) {
            return Err("coffer: rolls is 1-8".into());
        }
        if !containers.contains(&k.container) {
            return Err(format!("coffer: no loot table fills `{}`", k.container));
        }
    }

    if let Some(s) = &c.star {
        if !(1..=100).contains(&s.one_night_in) {
            return Err("star: one_night_in is 1-100".into());
        }
        if !containers.contains(&s.container) {
            return Err(format!("star: no loot table fills `{}`", s.container));
        }
    }

    // The town's sentries: a gun that can reach the zone's far corner from
    // its tower, inside the round's walk (`sentry::ROUND_SAMPLES`).
    if let Some(t) = &c.sentry {
        let positive = [
            (t.range_m, "range_m"),
            (t.damage, "damage"),
            (t.burst, "burst"),
            (t.rate_ms, "rate_ms"),
            (t.burst_gap_ms, "burst_gap_ms"),
            (t.lock_ms, "lock_ms"),
            (t.lose_ms, "lose_ms"),
        ];
        if let Some((_, what)) = positive.iter().find(|(v, _)| *v == 0) {
            return Err(format!("sentry: `{what}` is zero"));
        }
        if t.range_m < 50 || t.range_m > 100 {
            return Err(
                "sentry: range_m is 50–100 m (the zone's middle to its tower's walk)".into(),
            );
        }
        if t.damage > 100 || t.burst > 30 {
            return Err("sentry: damage is at most 100 a round, a burst at most 30".into());
        }
        if t.rate_ms > 10_000 || t.burst_gap_ms > 60_000 || t.lock_ms > 10_000 || t.lose_ms > 60_000
        {
            return Err("sentry: rate 10 s, gap 60 s, lock 10 s, lose 60 s at most".into());
        }
        if t.spread_cm_per_10m > 200 {
            return Err("sentry: spread at most 200 cm per 10 m".into());
        }
    }

    // A guard's tier: real items, real counts.
    if let Some(g) = &c.guard {
        for d in &g.drops {
            item_exists(&d.item, "[guard] drop")?;
            if d.count == 0 {
                return Err(format!("[guard]: `{}` drops zero", d.item));
            }
        }
    }

    // Butchering: every tool is a melee weapon, pays at least the hand's 100
    // (or it is worse than `E`), and wears by `gatherables.toml`'s two rules.
    if let Some(b) = &c.butcher {
        if b.yield_pct.is_empty() {
            return Err("[butcher]: an empty yield table is no table; delete it".into());
        }
        for (tool, &pct) in &b.yield_pct {
            let melee = c
                .weapons
                .iter()
                .any(|w| &w.id == tool && w.kind == WeaponKind::Melee);
            if !melee {
                return Err(format!("[butcher]: `{tool}` is not a melee weapon"));
            }
            if !(100..=300).contains(&pct) {
                return Err(format!(
                    "[butcher]: `{tool}` pays {pct}%, outside 100–300 (100 is the hand's E)"
                ));
            }
            let worn = c.item(tool).is_some_and(|i| i.condition_max > 0);
            match b.condition_loss.get(tool) {
                None | Some(0) if worn => {
                    return Err(format!(
                        "[butcher]: `{tool}` carries condition and has no condition_loss row"
                    ));
                }
                Some(&w) if w > 0 && !worn => {
                    return Err(format!(
                        "[butcher]: `{tool}` wears {w} but carries no condition"
                    ));
                }
                _ => {}
            }
        }
        if let Some(t) = b
            .condition_loss
            .keys()
            .find(|t| !b.yield_pct.contains_key(*t))
        {
            return Err(format!(
                "[butcher]: condition_loss names `{t}`, which pays nothing"
            ));
        }
    }

    // Mobs: every band here is a *reachability* check rather than a taste
    // one — an animal that cannot be killed, cannot be caught, or cannot be
    // left behind is content that reads as a bug in the sim.
    for m in &c.mobs {
        if m.hp == 0 {
            return Err(format!(
                "mob `{}`: zero hp is how the roster says a species is disarmed — \
                 a row that means it should be deleted, not written",
                m.id
            ));
        }
        if m.name.trim().is_empty() {
            return Err(format!("mob `{}`: empty name", m.id));
        }
        if m.walk_pct == 0 || m.walk_pct > 100 || m.flee_pct == 0 || m.flee_pct > 150 {
            return Err(format!(
                "mob `{}`: the walk is 1–100 percent of the player's walk, the run \
                 1–150 of the player's sprint",
                m.id
            ));
        }
        // The notice radius is now two numbers, one per hour, and every band
        // below is stated against the hour that can break it. Before
        // nocturnal senses these three read `spook_m` alone; that was total
        // when there was one radius and would have been a hole the day the
        // second arrived — a species could have been given a night radius
        // outside its leash, or a blind night, or a bite it could not have
        // noticed after dusk, and every band here would still have passed.
        let widest = m.spook_m.max(m.night_spook_m);
        let narrowest = m.spook_m.min(m.night_spook_m);
        // The leash has to be wider than the fright radius, or the animal
        // spends its whole life being turned around at the leash while a
        // player stands inside the radius that started it.
        if m.roam_m <= widest {
            return Err(format!(
                "mob `{}`: a {}m leash inside a {}m spook radius is a treadmill",
                m.id, m.roam_m, widest
            ));
        }
        if narrowest == 0 || m.flee_seconds == 0 {
            return Err(format!(
                "mob `{}`: an animal that never flees is scenery — and an \
                 animal that never flees *at one hour* is scenery for that \
                 half of the day, which is the same row written less \
                 obviously (spook {}m by day, {}m by night)",
                m.id, m.spook_m, m.night_spook_m
            ));
        }
        if m.respawn_seconds == 0 {
            return Err(format!(
                "mob `{}`: a zero respawn hatches the slot on the tick it died",
                m.id
            ));
        }
        // Density and habitat: a number of animals per km² and where they
        // live. Zero density is legal (a wolf row can arm only the site
        // guards); a density with nowhere to live is a row that cannot be.
        let h = &m.habitat;
        let weights = [h.meadow, h.forest, h.highland, h.desert, h.fel, h.snow];
        if !(0.0..=50.0).contains(&m.per_km2) || weights.iter().any(|w| !(0.0..=1.0).contains(w)) {
            return Err(format!(
                "mob `{}`: per_km2 is 0–50 and each habitat weight 0–1",
                m.id
            ));
        }
        if !(0.0..=4.0).contains(&m.night_extra) {
            return Err(format!("mob `{}`: night_extra is 0–4", m.id));
        }
        if m.per_km2 > 0.0 && weights.iter().all(|w| *w == 0.0) {
            return Err(format!(
                "mob `{}`: {} per km² of no habitat at all",
                m.id, m.per_km2
            ));
        }
        // The hit volume: an animal nothing can hit is not a species, and
        // one wider than a cell or taller than a house is a typo. The
        // bands are generous on purpose — a moose is a content row, not a
        // code change — and the floor is the melee probe's own scale.
        if !(10..=200).contains(&m.body_r_cm) || !(20..=300).contains(&m.body_h_cm) {
            return Err(format!(
                "mob `{}`: body_r_cm {} / body_h_cm {} — the hit volume must be \
                 10–200 cm wide and 20–300 cm tall, or a swing cannot land on it",
                m.id, m.body_r_cm, m.body_h_cm
            ));
        }
        // The bite is armed whole or not at all: `attack = 0` is the
        // pacifist row and every other field must be zero with it, while
        // an armed row needs a reach, a cadence and a courage floor —
        // half-armed states are the "reads as a bug in the sim" class
        // this block exists for (a biter with zero reach never lands one;
        // zero seconds is a bite every tick).
        if m.attack == 0 {
            if m.attack_range_m != 0 || m.attack_seconds != 0 || m.brave_pct != 0 || m.fel_bite != 0
            {
                return Err(format!(
                    "mob `{}`: attack fields set on a species with zero attack",
                    m.id
                ));
            }
        } else {
            if m.attack_range_m == 0 || m.attack_seconds == 0 {
                return Err(format!(
                    "mob `{}`: an armed bite needs a range and a cadence",
                    m.id
                ));
            }
            if m.brave_pct > 100 {
                return Err(format!(
                    "mob `{}`: brave_pct is a percent of max hp, 0–100",
                    m.id
                ));
            }
            if m.fel_bite > 1000 {
                return Err(format!(
                    "mob `{}`: fel_bite {} is per mille of the meter, 0–1000",
                    m.id, m.fel_bite
                ));
            }
            // A bite from further than the spook radius would be an animal
            // attacking players it has not even noticed — at the hour whose
            // radius is the tighter of the two, since a reach legal at noon
            // and illegal at midnight is illegal.
            if m.attack_range_m > narrowest {
                return Err(format!(
                    "mob `{}`: a {}m bite outreaches its {}m spook radius",
                    m.id, m.attack_range_m, narrowest
                ));
            }
        }
        // The brain's senses (`sim-core/src/brain.rs`): a cone is 1–360
        // degrees across, and the pack and fire radii are distances an
        // animal can act across without leaving its own leash behind.
        if !(1..=360).contains(&m.sight_deg) {
            return Err(format!(
                "mob `{}`: sight_deg {} — a sight cone is 1–360 degrees across",
                m.id, m.sight_deg
            ));
        }
        if m.pack_m > m.roam_m || m.fire_fear_m > m.roam_m {
            return Err(format!(
                "mob `{}`: pack_m {} / fire_fear_m {} reach past its {}m leash",
                m.id, m.pack_m, m.fire_fear_m, m.roam_m
            ));
        }
        // The brain's numbers. A pack none of which may bite never closes
        // in, zero tries gives up before the first route, a heal that takes
        // no time is a divide by nothing, and a circle inside its own bite or
        // past its own leash is not one the animal can walk. The upper
        // bands are typo guards, generous on purpose.
        if !(1..=16).contains(&m.pack_biters) || !(1..=20).contains(&m.give_up_tries) {
            return Err(format!(
                "mob `{}`: pack_biters {} / give_up_tries {} — 1–16 bite one target at \
                 once, and 1–20 failed routes give it up",
                m.id, m.pack_biters, m.give_up_tries
            ));
        }
        if m.heal_seconds == 0 {
            return Err(format!(
                "mob `{}`: heal_seconds 0 — healing back to whole takes at least a second",
                m.id
            ));
        }
        // A bred brain: text that decodes, on a species whose fights it can
        // choose, from a tier the island has.
        match (&m.genome, m.genome_tier) {
            (None, Some(_)) => {
                return Err(format!(
                    "mob `{}`: genome_tier without a genome — a tier for a brain that is not there",
                    m.id
                ));
            }
            (Some(g), tier) => {
                sim_core::genome::Genome::decode(sim_core::brain::WOLF_NET_PREFIX, g.as_bytes())
                    .map_err(|e| {
                        format!(
                        "mob `{}`: genome does not read as a bred wolf brain ({e:?}); it starts {}",
                        m.id,
                        std::str::from_utf8(sim_core::brain::WOLF_NET_PREFIX).unwrap_or("gw1:")
                    )
                    })?;
                if m.pack_m == 0 || m.attack == 0 {
                    return Err(format!(
                        "mob `{}`: a genome chooses a pack hunter's fights, and this species \
                         never hunts in one (pack_m {}, attack {})",
                        m.id, m.pack_m, m.attack
                    ));
                }
                if tier.unwrap_or(0) as usize >= sim_core::mob::FEL_TIERS {
                    return Err(format!(
                        "mob `{}`: genome_tier {} — the island has fel tiers 0–{}",
                        m.id,
                        tier.unwrap_or(0),
                        sim_core::mob::FEL_TIERS - 1
                    ));
                }
            }
            (None, None) => {}
        }
        if m.orbit_m <= m.attack_range_m || m.orbit_m > m.roam_m {
            return Err(format!(
                "mob `{}`: orbit_m {} — the circle lies outside its {}m bite and inside \
                 its {}m leash",
                m.id, m.orbit_m, m.attack_range_m, m.roam_m
            ));
        }
        if m.sleep_pct > 100 {
            return Err(format!(
                "mob `{}`: sleep_pct {} is a percent, 0–100",
                m.id, m.sleep_pct
            ));
        }
        let ears = &m.hear_m;
        if [ears.gun, ears.bow, ears.strike, ears.blast]
            .iter()
            .any(|&r| r > HEAR_MAX_M)
        {
            return Err(format!(
                "mob `{}`: hear_m past {HEAR_MAX_M}m — an ear that long is a typo",
                m.id
            ));
        }
        if m.drops.is_empty() {
            return Err(format!("mob `{}`: killing it pays nothing", m.id));
        }
        for d in &m.drops {
            item_exists(&d.item, &format!("mob `{}` drop", m.id))?;
            if d.count == 0 {
                return Err(format!("mob `{}`: zero count on `{}`", m.id, d.item));
            }
        }
    }

    // The fel tiers: three or none, each a sane fraction, and no tier may
    // shrink a fighter's notice radius under its own bite (nothing bites
    // what it has not noticed — the band below, held in every tier).
    if !c.fel_tiers.is_empty() {
        if c.fel_tiers.len() != sim_core::mob::FEL_TIERS {
            return Err(format!(
                "[[fel_tier]]: {} rows, and a tier table is exactly {} (light, medium, heavy)",
                c.fel_tiers.len(),
                sim_core::mob::FEL_TIERS
            ));
        }
        for (i, t) in c.fel_tiers.iter().enumerate() {
            for (v, what) in [
                (t.hp_pct, "hp_pct"),
                (t.attack_pct, "attack_pct"),
                (t.notice_pct, "notice_pct"),
            ] {
                if !(10..=400).contains(&v) {
                    return Err(format!("[[fel_tier]] {i}: {what} {v} is outside 10..=400"));
                }
            }
            if t.brave_min_pct > 100 {
                return Err(format!(
                    "[[fel_tier]] {i}: a courage floor of {}% is an animal that never fights",
                    t.brave_min_pct
                ));
            }
            // A row with a zero radius is the species check's to refuse, in
            // its own words ("scenery"); this band is about the tier.
            for m in c
                .mobs
                .iter()
                .filter(|m| m.attack > 0 && m.spook_m.min(m.night_spook_m) > 0)
            {
                let narrowest = m.spook_m.min(m.night_spook_m) * t.notice_pct;
                if narrowest < m.attack_range_m * 100 {
                    return Err(format!(
                        "[[fel_tier]] {i}: mob `{}` would notice at {narrowest}cm and bite at {}m",
                        m.id, m.attack_range_m
                    ));
                }
            }
        }
    }

    // Skins: appearance rows only (the schema already can't carry stats);
    // covered items must exist, prices are nonzero bare-ticker amounts.
    if c.skins.len() > sim_core::limits::MAX_SKINS {
        return Err(format!(
            "skins: {} rows, the sim holds {} (limits.rs MAX_SKINS)",
            c.skins.len(),
            sim_core::limits::MAX_SKINS
        ));
    }
    let mut catalogs = std::collections::BTreeSet::new();
    for s in &c.skins {
        item_exists(&s.covers, &format!("skin `{}` covers", s.id))?;
        match (s.coin, s.price) {
            (None, None) => {}
            (Some(_), Some(0)) => return Err(format!("skin `{}`: zero price", s.id)),
            (Some(_), Some(_)) => {}
            _ => {
                return Err(format!(
                    "skin `{}`: `coin` and `price` go together — a price in no coin, \
                     or a coin with no price, is not a price",
                    s.id
                ))
            }
        }
        // The id items carry: 0 is "no skin" on every stack, and two rows
        // on one id would paint one saved item two ways.
        if s.catalog == 0 {
            return Err(format!("skin `{}`: catalog 0 means no skin", s.id));
        }
        if !catalogs.insert(s.catalog) {
            return Err(format!("skin `{}`: catalog {} is taken", s.id, s.catalog));
        }
        // The name rides the wire in the item catalog's field (24 bytes,
        // `protocol::MAX_ITEM_NAME_BYTES`) and is drawn as text.
        if s.name.is_empty()
            || s.name.len() > SKIN_NAME_MAX_BYTES
            || !s.name.bytes().all(|b| (0x20..0x7f).contains(&b))
        {
            return Err(format!(
                "skin `{}`: name must be 1..={SKIN_NAME_MAX_BYTES} printable ASCII bytes",
                s.id
            ));
        }
        // A painted skin: a whole sha256, on an item whose UVs are frozen
        // for painting. Anywhere else the picture would land on a layout
        // nobody promised to keep.
        if let Some(t) = &s.texture {
            if t.len() != 64 || !t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                return Err(format!(
                    "skin `{}`: texture is the PNG's sha256, 64 lowercase hex",
                    s.id
                ));
            }
            if s.unlock {
                return Err(format!(
                    "skin `{}`: an unlock is not worn, so it has no picture",
                    s.id
                ));
            }
            if !crate::SKIN_CANVAS_ITEMS.contains(&s.covers.as_str()) {
                return Err(format!(
                    "skin `{}`: `{}` cannot be painted (canvases: {})",
                    s.id,
                    s.covers,
                    crate::SKIN_CANVAS_ITEMS.join(", ")
                ));
            }
        }
        // An unlock gates a recipe, so its item has to be one somebody can
        // make; the look rules below are about wearing, which it never is.
        if s.unlock {
            if !c.recipes.iter().any(|r| r.output == s.covers) {
                return Err(format!(
                    "skin `{}` unlocks `{}`, which no recipe makes",
                    s.id, s.covers
                ));
            }
            continue;
        }
        // A skin is on ONE item: condition and stacking are per-stack, and
        // a skin on a stack of forty would have to decide whose look forty
        // merged stacks wear. V7's shape.
        if let Some(item) = c.item(&s.covers) {
            if item.stack != 1 {
                return Err(format!(
                    "skin `{}` covers `{}`, which stacks to {} — a skin fits one item",
                    s.id, s.covers, item.stack
                ));
            }
        }
    }

    // Balance globals point at real items.
    for id in c
        .balance
        .globals
        .farm_per_min
        .keys()
        .chain(c.balance.globals.component_minutes.keys())
    {
        item_exists(id, "balance globals")?;
    }
    for (id, rate) in &c.balance.globals.farm_per_min {
        if *rate == 0 {
            return Err(format!("balance: zero farm rate for `{id}`"));
        }
    }
    for pc in &c.balance.starter_base.pieces {
        if !c.pieces.iter().any(|p| p.id == pc.piece) {
            return Err(format!("starter base: `{}` is not a piece", pc.piece));
        }
        if pc.count == 0 {
            return Err(format!("starter base: zero count for `{}`", pc.piece));
        }
    }
    for it in &c.balance.starter_base.items {
        item_exists(&it.item, "starter base")?;
        if it.count == 0 {
            return Err(format!("starter base: zero count for `{}`", it.item));
        }
    }
    for arch in &c.balance.banded_nodes {
        if !c.gatherables.iter().any(|g| g.archetype == *arch) {
            return Err(format!("balance: banded node {arch:?} has no gatherable"));
        }
    }

    // The oven table (`content/cooking.toml`). Every rule here is a
    // refusal of a *silently inert* oven rather than a taste call: a fire
    // is the one deployable whose whole behaviour is content, so content
    // that disarms it leaves a placeable object with no verb behind it
    // and nothing else in the tree to notice.
    let f = &c.fuel;
    if !c.items.iter().any(|i| i.id == f.item) {
        return Err(format!("fuel: `{}` is not an item", f.item));
    }
    if !c.items.iter().any(|i| i.id == f.byproduct) {
        return Err(format!("fuel: byproduct `{}` is not an item", f.byproduct));
    }
    if f.seconds == 0 {
        return Err("fuel: a unit that burns for 0 s never runs out".to_string());
    }
    if f.byproduct_pct > 100 {
        return Err(format!(
            "fuel: byproduct_pct {} is hundredths of ONE unit per unit burned, so 100 is the \
             ceiling — a fire that pays more than it eats is a wood duplicator",
            f.byproduct_pct
        ));
    }
    if f.item == f.byproduct {
        return Err("fuel: a byproduct that IS the fuel burns forever".to_string());
    }
    // The oven has to be reachable, exactly as the survival clock has to
    // be answerable: a fuel nothing pays would arm the verb against a
    // world that cannot use it. Gather is the payout path the check
    // trusts (see the clock's own note above), and the fuel shipped
    // today — wood — is what every tree pays.
    if !c
        .gatherables
        .iter()
        .any(|g| g.output == f.item || g.secondary.as_ref().is_some_and(|s| s.output == f.item))
    {
        return Err(format!(
            "fuel: `{}` is not paid by any gatherable — an oven nothing can feed",
            f.item
        ));
    }
    // Every station a row names must have a deployable to stand in the
    // world, or the row is a transformation with nowhere to happen — the
    // same silently-inert failure the fuel checks above refuse, one level
    // out. Cheap to check and it is what catches a `recycler` row shipped
    // before the recycler itself.
    for k in &c.cooks {
        let arch = match k.station {
            CookStation::Fire => DeployArchetype::Fire,
            CookStation::Furnace => DeployArchetype::Furnace,
            CookStation::Recycler => DeployArchetype::Recycler,
        };
        if !c.deployables.iter().any(|d| d.archetype == arch) {
            return Err(format!(
                "cook: `{}` runs at {:?}, and no deployable is one",
                k.input, k.station
            ));
        }
    }
    // Rows may share a `(station, input)` — that is how one component
    // recycles into metal AND coin — so what has to be refused is not the
    // second row but a SET that cannot run as one conversion. The sim
    // fires every row over an input together off one slot timer
    // (`oven::sweep`), which imposes exactly two rules:
    //
    // - they must agree about `seconds`, because a slot holds one clock;
    // - they must pay distinct outputs, or which row is "the" payer of an
    //   item becomes an accident of file order — the positional-payload
    //   trap wearing a content hat, which is what the one-row-per-input
    //   rule that stood here used to prevent outright.
    let mut cook_seen: std::collections::BTreeMap<(u32, String), (u32, BTreeSet<String>)> =
        std::collections::BTreeMap::new();
    for k in &c.cooks {
        if !c.items.iter().any(|i| i.id == k.input) {
            return Err(format!("cook: input `{}` is not an item", k.input));
        }
        if !c.items.iter().any(|i| i.id == k.output) {
            return Err(format!("cook: output `{}` is not an item", k.output));
        }
        if k.seconds == 0 {
            return Err(format!("cook: `{}` converts in 0 s", k.input));
        }
        if k.count == 0 {
            return Err(format!(
                "cook: `{}` pays 0 units of `{}` — an inert row",
                k.input, k.output
            ));
        }
        // A row into itself boils (`oven::step`): only a salt vessel's.
        let boils = c
            .balance
            .survival
            .vessels
            .iter()
            .any(|v| v.item == k.input && v.salt);
        if k.input == k.output && !boils {
            return Err(format!("cook: `{}` cooks into itself", k.input));
        }
        // The fuel is not a cook input **at a station that burns**: such
        // an oven consumes it as fuel first, so the row could never fire,
        // and the move verb would be admitting an item for a
        // transformation that does not happen. A recycler burns nothing,
        // so the conflict does not exist there and the rule does not
        // reach — it is scoped rather than global because an over-broad
        // rule with a stale reason is how a comment starts lying.
        if k.input == f.item && matches!(k.station, CookStation::Fire | CookStation::Furnace) {
            return Err(format!(
                "cook: `{}` is the fuel — it burns, it does not cook",
                k.input
            ));
        }
        let group = cook_seen
            .entry((k.station as u32, k.input.clone()))
            .or_insert_with(|| (k.seconds, BTreeSet::new()));
        if group.0 != k.seconds {
            return Err(format!(
                "cook: rows for `{}` at the same station disagree about seconds ({} vs {}) — \
                 they fire together off one slot timer, so they share one clock",
                k.input, group.0, k.seconds
            ));
        }
        if !group.1.insert(k.output.clone()) {
            return Err(format!(
                "cook: two rows pay `{}` for `{}` at the same station",
                k.output, k.input
            ));
        }
    }

    // The farm (`content/cooking.toml` `[farm]` and `[[crop]]`, farming v2).
    // Each rule refuses a farm that would plant and never pay, or pay and
    // never water.
    let fm = &c.farm;
    let item_of = |id: &str| c.items.iter().find(|i| i.id == id);
    // The vessels: the water lives in one item's data (`survival::Water`),
    // so a vessel never stacks, and holds what that data can.
    for v in &c.balance.survival.vessels {
        let Some(it) = item_of(&v.item) else {
            return Err(format!("survival: vessel `{}` is not an item", v.item));
        };
        if it.stack != 1 {
            return Err(format!(
                "survival: vessel `{}` stacks; its water is its own",
                v.item
            ));
        }
        if v.ml == 0 || v.ml > u32::from(sim_core::survival::WATER_ML_MAX) {
            return Err(format!(
                "survival: vessel `{}` ml {} out of 1..=32767",
                v.item, v.ml
            ));
        }
        if v.sip_ml == 0 || v.sip_ml > v.ml {
            return Err(format!(
                "survival: vessel `{}` sip_ml {} out of 1..=ml",
                v.item, v.sip_ml
            ));
        }
    }
    if item_of(&fm.water).is_none() {
        return Err(format!("farm: water `{}` is not an item", fm.water));
    }
    if !c
        .balance
        .survival
        .vessels
        .iter()
        .any(|v| v.item == fm.water)
    {
        return Err(format!(
            "farm: water `{}` is not a survival vessel",
            fm.water
        ));
    }
    if fm.clone_y_per == 0 {
        return Err("farm: clone_y_per must be above 0".to_string());
    }
    if fm.stage_pct.contains(&0) {
        return Err("farm: every stage_pct share must be above 0".to_string());
    }
    let pct: u32 = fm.stage_pct.iter().map(|&p| p as u32).sum();
    if pct != 100 {
        return Err(format!("farm: stage_pct sums to {pct}, not 100"));
    }
    if fm.ripe_seconds == 0 || fm.dying_seconds == 0 {
        return Err("farm: ripe_seconds and dying_seconds must be above 0".to_string());
    }
    for (what, v) in [("good_gene_pm", fm.good_gene_pm), ("bad_w_pm", fm.bad_w_pm)] {
        if v > 1000 {
            return Err(format!("farm: {what} {v} is past 1000 per mille"));
        }
    }
    for (what, v) in [
        ("g_pct", fm.g_pct),
        ("y_pct", fm.y_pct),
        ("h_pct", fm.h_pct),
        ("w_pct", fm.w_pct),
    ] {
        if v > 100 {
            return Err(format!("farm: {what} {v} is past 100 per cent"));
        }
    }
    for (biome, v) in &fm.soil {
        if !sim_core::terrain::BIOME_NAMES.contains(&biome.as_str()) {
            return Err(format!(
                "farm: soil names `{biome}`, not a biome ({})",
                sim_core::terrain::BIOME_NAMES.join(", ")
            ));
        }
        if *v > 1000 {
            return Err(format!("farm: soil `{biome}` {v} is past 1000 per mille"));
        }
    }
    // The sim refuses a seed outside the soft biomes and the client's
    // planting ghost reads the same table (`sim_core::farm::SOFT_SOIL`), so
    // the soil names exactly those, each above 0: a soft biome at 0 would
    // draw a green ghost the sim refuses, and any other biome could never
    // be sown.
    for (b, name) in sim_core::terrain::BIOME_NAMES.iter().enumerate() {
        let soft = sim_core::farm::SOFT_SOIL[b];
        let pm = fm.soil.get(*name).copied().unwrap_or(0);
        if soft != (pm > 0) {
            return Err(format!(
                "farm: soil `{name}` is {pm}, but {name} is {}soft ground (sim_core::farm::SOFT_SOIL)",
                if soft { "" } else { "not " }
            ));
        }
    }
    // A ground plant that soil takes must be one a skin can water: a pour
    // is refused unless a quarter skin fits, so a tank under that would
    // never take one.
    if fm.soil.values().any(|&v| v > 0) && fm.ground_water < fm.skin_water.div_ceil(4) {
        return Err(format!(
            "farm: ground_water {} holds less than a quarter skin ({}), so no skin pours",
            fm.ground_water, fm.skin_water
        ));
    }
    if fm.skin_water == 0 || fm.skin_water > fm.planter_water {
        return Err(format!(
            "farm: a skin ({}) must hold water and fit a planter ({})",
            fm.skin_water, fm.planter_water
        ));
    }
    // A catcher fills a skin only once its barrel holds one, and waters a
    // reach a hand could walk: a barrel under a skin fills nothing, and a
    // reach of 0 or past 10 m is a typo.
    if c.deployables
        .iter()
        .any(|d| d.archetype == DeployArchetype::Catcher)
    {
        if fm.catcher_water < fm.skin_water {
            return Err(format!(
                "farm: catcher_water {} holds less than a skin ({}), so no skin fills",
                fm.catcher_water, fm.skin_water
            ));
        }
        if !(1..=1000).contains(&fm.catcher_reach_cm) {
            return Err(format!(
                "farm: catcher_reach_cm {} is not within 1..=1000",
                fm.catcher_reach_cm
            ));
        }
    }
    if !c
        .deployables
        .iter()
        .any(|d| d.archetype == DeployArchetype::Planter)
        && !c.crops.is_empty()
    {
        return Err("farm: crops with no planter to grow them in".to_string());
    }
    let mut crop_ids = BTreeSet::new();
    let mut crop_seeds = BTreeSet::new();
    for k in &c.crops {
        if !crop_ids.insert(k.id.as_str()) {
            return Err(format!("crop: `{}` appears twice", k.id));
        }
        if !sim_core::farm::LOOK_NAMES
            .iter()
            .any(|n| n.eq_ignore_ascii_case(&k.look))
        {
            return Err(format!("crop: `{}` has no look `{}`", k.id, k.look));
        }
        let Some(seed) = item_of(&k.seed) else {
            return Err(format!("crop: `{}` seed `{}` is not an item", k.id, k.seed));
        };
        if item_of(&k.yield_item).is_none() {
            return Err(format!(
                "crop: `{}` yield `{}` is not an item",
                k.id, k.yield_item
            ));
        }
        if !crop_seeds.insert(k.seed.as_str()) {
            return Err(format!("crop: `{}` is the seed of two crops", k.seed));
        }
        // A seed stacks, and carries no condition: a plant's genes ride its
        // clone's `cond`, and a wearing seed would rewrite them.
        if seed.stack <= 1 || seed.condition_max != 0 {
            return Err(format!(
                "crop: seed `{}` must stack past 1 with condition_max 0",
                k.seed
            ));
        }
        if k.count == 0 || k.seconds == 0 {
            return Err(format!("crop: `{}` pays nothing or grows in 0 s", k.id));
        }
        if (k.seconds as u64) * (sim_core::limits::TICK_HZ as u64) * 1000 > u32::MAX as u64 {
            return Err(format!(
                "crop: `{}` grows {} s, past what a plant can count",
                k.id, k.seconds
            ));
        }
    }

    // Genes ride a seed's `cond` (`sim_core::farm`, a clone). Every crop
    // seed carries them and nothing else may, and nothing that takes items
    // cond-blind (a craft's inputs, a kiosk, a work's quota) may take a
    // genes item: it would eat a prized clone as a blank seed.
    use crate::schema::CondCarries;
    for i in &c.items {
        let is_seed = c.crops.iter().any(|k| k.seed == i.id);
        let genes = i.cond_carries == Some(CondCarries::Genes);
        if is_seed != genes {
            return Err(format!(
                "item `{}`: a crop seed must carry cond_carries = \"genes\", and \
                 only a crop seed may",
                i.id
            ));
        }
    }
    let genes_item = |id: &str| {
        c.items
            .iter()
            .any(|i| i.id == id && i.cond_carries == Some(CondCarries::Genes))
    };
    for r in &c.recipes {
        if let Some(s) = r.inputs.iter().find(|s| genes_item(&s.item)) {
            return Err(format!(
                "recipe `{}`: input `{}` carries genes, and a craft takes it \
                 blind to them",
                r.id, s.item
            ));
        }
    }
    for v in &c.vendors {
        for o in &v.offer {
            if genes_item(&o.pay) || genes_item(&o.get) {
                return Err(format!(
                    "vendor `{}`: an offer trades a genes item (`{}` for `{}`), \
                     and a kiosk is blind to genes",
                    v.name, o.pay, o.get
                ));
            }
        }
    }
    for w in &c.works {
        if let Some(s) = w.inputs.iter().find(|s| genes_item(&s.item)) {
            return Err(format!(
                "work `{}`: input `{}` carries genes, and a deposit takes it \
                 blind to them",
                w.id, s.item
            ));
        }
    }

    // The research table (`content/research.toml`, research v0). Same
    // posture as the oven rules above: every one of these refuses a
    // *silently inert* sink rather than a taste call, because a coin with
    // a faucet and no working sink is the exact failure research exists to
    // close.
    if !c.items.iter().any(|i| i.id == c.research_coin.item) {
        return Err(format!(
            "research: coin `{}` is not an item",
            c.research_coin.item
        ));
    }
    // The table's paper (research table v1). One item for every recipe,
    // its target in the stack's `cond` — so it must be a stack of ONE (a
    // second sheet merged into a slot would be a second target with nowhere
    // to live) with NO ceiling (anything that wears or repairs `cond` would
    // rewrite what the paper teaches), and minted by no road but the table:
    // every other mint writes `cond = 0`, which is a blank sheet that
    // teaches nothing and looks like loot.
    let t = &c.research_table;
    let Some(paper) = c.items.iter().find(|i| i.id == t.blueprint) else {
        return Err(format!(
            "research: table blueprint `{}` is not an item",
            t.blueprint
        ));
    };
    if paper.stack != 1
        || paper.condition_max != 0
        || paper.cond_carries != Some(crate::schema::CondCarries::Target)
    {
        return Err(format!(
            "research: blueprint `{}` must be stack 1 with no condition and \
             cond_carries = \"target\" — its `cond` names what it teaches",
            t.blueprint
        ));
    }
    if let Some(i) = c
        .items
        .iter()
        .find(|i| i.id != t.blueprint && i.cond_carries == Some(crate::schema::CondCarries::Target))
    {
        return Err(format!(
            "item `{}`: cond_carries = \"target\" belongs to the research \
             blueprint alone",
            i.id
        ));
    }
    let bp = t.blueprint.as_str();
    let elsewhere = c
        .recipes
        .iter()
        .any(|k| k.output == bp || k.inputs.iter().any(|s| s.item == bp))
        || c.cooks.iter().any(|k| k.input == bp || k.output == bp)
        || c.fuel.item == bp
        || c.fuel.byproduct == bp
        || c.loot_tables.iter().any(|l| {
            l.entries.iter().any(|e| e.item == bp) || l.guaranteed.iter().any(|g| g.item == bp)
        })
        || c.balance.spawn_kit.iter().any(|s| s.item == bp)
        || c.mobs.iter().any(|m| m.drops.iter().any(|d| d.item == bp))
        || c.gatherables
            .iter()
            .any(|g| g.output == bp || g.secondary.as_ref().is_some_and(|s| s.output == bp))
        || c.research.iter().any(|r| r.item == bp)
        || c.research_coin.item == bp
        || c.consumables.iter().any(|k| k.id == bp)
        || c.weapons.iter().any(|w| w.id == bp)
        || c.armors.iter().any(|a| a.id == bp)
        || c.deployables.iter().any(|d| d.id == bp);
    if elsewhere {
        return Err(format!(
            "research: blueprint `{bp}` is named by another table — only a \
             research table may make paper, or it arrives blank"
        ));
    }
    if t.seconds == 0 || t.seconds.saturating_mul(TICK_HZ) > u16::MAX as u32 {
        return Err(format!(
            "research: a table research takes {} s — it must be 1..={} s",
            t.seconds,
            u16::MAX as u32 / TICK_HZ
        ));
    }
    if !c.research.is_empty() {
        // A table nobody can stand at teaches nothing. The deployable is
        // what makes the verb reachable, so its absence is a bake error
        // and not a shrug — the cook rows one block up take the same
        // check for the same reason.
        if !c
            .deployables
            .iter()
            .any(|d| d.archetype == DeployArchetype::Research)
        {
            return Err(
                "research: rows exist and no deployable is a research table —                  a sink nobody can reach"
                    .to_string(),
            );
        }
    }
    let mut research_seen = BTreeSet::new();
    for r in &c.research {
        if !c.items.iter().any(|i| i.id == r.item) {
            return Err(format!("research: `{}` is not an item", r.item));
        }
        if !research_seen.insert(r.item.clone()) {
            return Err(format!("research: two rows for `{}`", r.item));
        }
        // The row must unlock something, and exactly one thing. Two
        // recipes for one item would make WHICH one a blueprint teaches an
        // accident of file order — the positional-payload trap, in the one
        // table where the player has paid for the answer.
        let n = c.recipes.iter().filter(|k| k.output == r.item).count();
        if n == 0 {
            return Err(format!(
                "research: `{}` unlocks nothing — no recipe outputs it",
                r.item
            ));
        }
        if n > 1 {
            return Err(format!(
                "research: `{}` is output by {n} recipes, so which one a \
                 blueprint teaches would be file order",
                r.item
            ));
        }
        // --- the ladder's edge ---
        //
        // One parent, not a set (the 2026-08-15 integration took the tree's
        // single-edge model). The duplicate check the list form carried is
        // gone with it — `Option` cannot repeat — and the three checks that
        // still mean something are kept: an edge must not be a self-loop,
        // must name a real item, and must name a *researchable* one, since
        // a prerequisite nobody can learn locks the row forever.
        if let Some(req) = &r.requires {
            if req == &r.item {
                return Err(format!("research: `{}` requires itself", r.item));
            }
            if !c.items.iter().any(|i| &i.id == req) {
                return Err(format!(
                    "research: `{}` requires `{req}`, which is not an item",
                    r.item
                ));
            }
            if !c.research.iter().any(|o| &o.item == req) {
                return Err(format!(
                    "research: `{}` requires `{req}`, which is not researchable — \
                     a prerequisite nobody can learn locks the row forever",
                    r.item
                ));
            }
            // **One tree per bench** (operator, 2026-09-22 — the reference's
            // own shape, `reference/BLUEPRINTS.md` §2): a parent that unlocks
            // at another bench is a line to a board the player is not
            // standing at. The tier is the sim's own reading of the station
            // (`research::node_tier` of `bake::station_code`), so the rung
            // refused here is the rung `research::unlock` would demand.
            let tier_of = |item: &str| {
                c.recipes
                    .iter()
                    .find(|k| k.output == item)
                    .map(|k| sim_core::research::node_tier(crate::bake::station_code(k.station)))
            };
            if let (Some(own), Some(theirs)) = (tier_of(&r.item), tier_of(req)) {
                if own != theirs {
                    return Err(format!(
                        "research: `{}` (workbench {own} tree) requires `{req}` \
                         (workbench {theirs} tree) — each bench has its own tree, \
                         so an edge may not cross one",
                        r.item
                    ));
                }
            }
        }
    }

    // --- the ladder's edges, against the craft graph ---
    //
    // The floor. If a blueprint-gated recipe consumes an item that is
    // ITSELF blueprint-gated, then the dependency is already a fact of the
    // data — you cannot craft the output without first learning the input —
    // and the research row has to say so, or the tree and the recipes
    // disagree about the same edge. Authoring MORE edges than this is a
    // design call and stays legal; authoring fewer is a drift.
    for r in &c.research {
        let Some(k) = c.recipes.iter().find(|k| k.output == r.item) else {
            continue; // already refused above
        };
        for input in &k.inputs {
            let gated = c
                .recipes
                .iter()
                .any(|o| o.output == input.item && o.blueprint);
            if gated && !r.requires.iter().any(|q| q == &input.item) {
                return Err(format!(
                    "research: `{}` is crafted from `{}`, which is itself \
                     blueprint-gated, so the row must require it",
                    r.item, input.item
                ));
            }
        }
    }

    // --- the ladder is walkable ---
    //
    // One fixpoint from the empty known-set, which catches BOTH ways a
    // dependency graph goes wrong: a cycle never becomes reachable, and
    // neither does a row behind one. Same shape as the consumable
    // reachability walk in the content gate, and the reason it is one
    // check rather than two is that "unreachable" is the thing a player
    // actually experiences — a cycle is only one cause of it.
    let mut learned: BTreeSet<&str> = BTreeSet::new();
    loop {
        let before = learned.len();
        for r in &c.research {
            if learned.contains(r.item.as_str()) {
                continue;
            }
            if r.requires.iter().all(|q| learned.contains(q.as_str())) {
                learned.insert(r.item.as_str());
            }
        }
        if learned.len() == before {
            break;
        }
    }
    if learned.len() != c.research.len() {
        let stuck: Vec<&str> = c
            .research
            .iter()
            .map(|r| r.item.as_str())
            .filter(|i| !learned.contains(i))
            .collect();
        return Err(format!(
            "research: {} row(s) can never be learned — a prerequisite cycle \
             or a row behind one: {}",
            stuck.len(),
            stuck.join(", ")
        ));
    }
    // The tech tree's graph (tech tree v0): every `requires` names
    // another research row, no row requires itself, and the graph is
    // acyclic. A cycle would not dead-end the content — the research
    // table ignores parents, so a looted sample still unlocks a cycled
    // node — but it would draw a tree panel with nodes no path reaches,
    // which is a lie about a price. The walk is a parent-chase with a
    // step budget of the row count: any chain longer than the table has
    // revisited something.
    for r in &c.research {
        let Some(req) = &r.requires else { continue };
        if req == &r.item {
            return Err(format!("research: `{}` requires itself", r.item));
        }
        if !c.research.iter().any(|p| &p.item == req) {
            return Err(format!(
                "research: `{}` requires `{req}`, which no research row \
                 teaches — the tree cannot reach it",
                r.item
            ));
        }
        let mut at = req;
        let mut steps = 0usize;
        loop {
            let parent = c.research.iter().find(|p| &p.item == at);
            let Some(parent) = parent else { break };
            let Some(next) = &parent.requires else { break };
            if next == &r.item {
                return Err(format!(
                    "research: `{}` and `{next}` require each other around a \
                     cycle — no tree path reaches either",
                    r.item
                ));
            }
            steps += 1;
            if steps > c.research.len() {
                return Err(format!(
                    "research: the `requires` chain above `{}` never ends — \
                     a cycle with no path to a root",
                    r.item
                ));
            }
            at = next;
        }
    }

    // Every gate must have a key, and this is the half a content editor
    // actually gets wrong: a recipe marked `blueprint` with no research row
    // is a recipe **nobody can ever craft**, and it fails silently — the
    // catalog lists it, the craft panel offers it, and the refusal says
    // "you have not learned this" forever.
    for k in &c.recipes {
        if k.blueprint && !c.research.iter().any(|r| r.item == k.output) {
            return Err(format!(
                "recipe `{}` is blueprint-gated and no research row teaches \
                 `{}` — nobody could ever craft it",
                k.id, k.output
            ));
        }
    }

    // The backpack despawn ladder: a base that exists, and multipliers
    // that rise strictly with rarity. Without the strict rise a rarer
    // item could make a bag despawn *sooner* than a common one — the
    // exact inversion NETCODE.md §6.4's tier shape exists to prevent.
    let bp = &c.balance.backpack;
    if bp.despawn_base_min == 0 {
        return Err("backpack: despawn_base_min must be ≥ 1 minute".to_string());
    }
    let mults = bp.mults();
    if mults[0] == 0 {
        return Err("backpack: mult_common must be ≥ 1".to_string());
    }
    for w in mults.windows(2) {
        if w[1] <= w[0] {
            return Err(format!(
                "backpack: despawn multipliers must rise strictly with rarity ({:?})",
                mults
            ));
        }
    }

    Ok(())
}
