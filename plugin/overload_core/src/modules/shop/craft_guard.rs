//! Craft-chain anti-arbitrage validator for the shop catalog.
//!
//! Horizon 26.4.1 exposes the server's recipe table natively through
//! `Host::recipes_of_type` (`Recipe { ingredients, results, rule }`). The guard collects every
//! shaped/shapeless crafting recipe, cooking recipe (smelting/blasting/smoking/campfire) and
//! stonecutting recipe, computes the cheapest way to obtain each item (buying it in the shop or
//! crafting/smelting it from cheaper shop-bought goods) and requires
//! `sell(output) <= acquisition_cost(inputs)`, i.e. `sell_cents <= cost per item` for every
//! sellable catalog item. It also enforces `sell_cents < buy_cents` strictly. Violating items are
//! logged with their exact and localized name and, when `auto_fix_arbitrage` is on, their
//! `sell_cents` is lowered (or selling is disabled when the safe price is below one cent).

use std::collections::HashMap;

use mod_api::{RecipeRule, ServerHost};

use super::ShopCategory;

/// Cost scale (microcents) so per-item recipe fractions stay exact enough with integer math.
const SCALE: i64 = 1_000_000;
const MAX_ITERATIONS: usize = 256;

struct NormRecipe {
    id: String,
    /// One candidate item-id list per consumed ingredient slot.
    ingredients: Vec<Vec<String>>,
    result_id: String,
    result_count: u32,
}

pub(super) struct GuardViolation {
    pub item_id: String,
    pub item_name: String,
    pub old_sell_cents: i64,
    pub new_sell_cents: i64,
    pub cost_cents: Option<i64>,
    pub source: Option<String>,
}

pub(super) struct GuardReport {
    pub recipes_checked: usize,
    pub native_recipes: bool,
    pub violations: Vec<GuardViolation>,
}

fn ingredient_candidates(ingredient: &mod_api::Ingredient) -> Vec<String> {
    let mut items: Vec<String> = if !ingredient.items.is_empty() {
        ingredient.items.iter().cloned().collect()
    } else {
        ingredient.order.clone()
    };
    items.sort();
    items.dedup();
    items
}

fn collect_native_recipes(host: &dyn ServerHost) -> Vec<NormRecipe> {
    let mut out = Vec::new();
    let kinds = [
        "minecraft:crafting",
        "minecraft:smelting",
        "minecraft:blasting",
        "minecraft:smoking",
        "minecraft:campfire_cooking",
        "minecraft:stonecutting",
    ];
    for kind in kinds {
        let recipes = host.recipes_of_type(kind);
        for recipe in recipes.iter() {
            let (ingredients, result) = if !recipe.ingredients.is_empty() && !recipe.results.is_empty() {
                let mut lists = Vec::with_capacity(recipe.ingredients.len());
                let mut ok = true;
                for ingredient in &recipe.ingredients {
                    let candidates = ingredient_candidates(ingredient);
                    if candidates.is_empty() {
                        ok = false;
                        break;
                    }
                    lists.push(candidates);
                }
                if !ok {
                    continue;
                }
                (lists, &recipe.results[0])
            } else if let Some(RecipeRule::Stonecutting { input, result }) = &recipe.rule {
                let candidates = ingredient_candidates(input);
                if candidates.is_empty() {
                    continue;
                }
                (vec![candidates], result)
            } else {
                // Smithing, brewing, banner/shield copying, dyeing and other special rules are
                // not fixed crafting-table chains; they are skipped.
                continue;
            };
            let result_id = result.item().id(host);
            let result_count = result.count().max(1);
            out.push(NormRecipe {
                id: recipe.id.clone(),
                ingredients,
                result_id,
                result_count,
            });
        }
    }
    out
}

fn simple_recipe(
    id: &str,
    ingredients: &[&[&str]],
    result_id: &str,
    result_count: u32,
) -> NormRecipe {
    NormRecipe {
        id: id.to_owned(),
        ingredients: ingredients
            .iter()
            .map(|candidates| candidates.iter().map(|item| (*item).to_owned()).collect())
            .collect(),
        result_id: result_id.to_owned(),
        result_count,
    }
}

/// Compact fallback table of the key crafting/cooking chains, used only if the game returns no
/// recipes at all (for example very early in the server lifecycle).
fn fallback_recipes() -> Vec<NormRecipe> {
    let planks = [
        "minecraft:oak_planks",
        "minecraft:spruce_planks",
        "minecraft:birch_planks",
        "minecraft:jungle_planks",
        "minecraft:acacia_planks",
        "minecraft:dark_oak_planks",
        "minecraft:cherry_planks",
        "minecraft:mangrove_planks",
        "minecraft:pale_oak_planks",
    ];
    let logs = [
        "minecraft:oak_log",
        "minecraft:spruce_log",
        "minecraft:birch_log",
        "minecraft:jungle_log",
        "minecraft:acacia_log",
        "minecraft:dark_oak_log",
        "minecraft:cherry_log",
        "minecraft:mangrove_log",
        "minecraft:pale_oak_log",
    ];
    let mut out = Vec::new();
    for (log, plank) in logs.iter().zip(planks.iter()) {
        out.push(simple_recipe(
            "fallback:planks",
            &[&[log]],
            plank,
            4,
        ));
    }
    out.push(simple_recipe(
        "fallback:sticks",
        &[&planks, &planks],
        "minecraft:stick",
        4,
    ));
    out.push(simple_recipe(
        "fallback:crafting_table",
        &[&planks, &planks, &planks, &planks],
        "minecraft:crafting_table",
        1,
    ));
    out.push(simple_recipe(
        "fallback:chest",
        &[
            &planks, &planks, &planks, &planks, &planks, &planks, &planks, &planks,
        ],
        "minecraft:chest",
        1,
    ));
    let iron = ["minecraft:iron_ingot"];
    let gold = ["minecraft:gold_ingot"];
    for (block, ingot, nugget) in [
        ("minecraft:iron_block", iron[0], "minecraft:iron_nugget"),
        ("minecraft:gold_block", gold[0], "minecraft:gold_nugget"),
    ] {
        out.push(simple_recipe(
            "fallback:storage_block",
            &[
                &[ingot], &[ingot], &[ingot], &[ingot], &[ingot], &[ingot], &[ingot], &[ingot],
                &[ingot],
            ],
            block,
            1,
        ));
        out.push(simple_recipe(
            "fallback:uncraft_block",
            &[&[block]],
            ingot,
            9,
        ));
        out.push(simple_recipe(
            "fallback:nuggets",
            &[&[ingot]],
            nugget,
            9,
        ));
        out.push(simple_recipe(
            "fallback:ingot_from_nuggets",
            &[
                &[nugget], &[nugget], &[nugget], &[nugget], &[nugget], &[nugget], &[nugget],
                &[nugget], &[nugget],
            ],
            ingot,
            1,
        ));
    }
    for (block, gem) in [
        ("minecraft:diamond_block", "minecraft:diamond"),
        ("minecraft:emerald_block", "minecraft:emerald"),
        ("minecraft:lapis_block", "minecraft:lapis_lazuli"),
        ("minecraft:redstone_block", "minecraft:redstone"),
        ("minecraft:coal_block", "minecraft:coal"),
        ("minecraft:copper_block", "minecraft:copper_ingot"),
    ] {
        out.push(simple_recipe(
            "fallback:gem_block",
            &[
                &[gem], &[gem], &[gem], &[gem], &[gem], &[gem], &[gem], &[gem], &[gem],
            ],
            block,
            1,
        ));
        out.push(simple_recipe(
            "fallback:uncraft_gem_block",
            &[&[block]],
            gem,
            9,
        ));
    }
    out.push(simple_recipe(
        "fallback:bread",
        &[&["minecraft:wheat"], &["minecraft:wheat"], &["minecraft:wheat"]],
        "minecraft:bread",
        1,
    ));
    out.push(simple_recipe(
        "fallback:paper",
        &[
            &["minecraft:sugar_cane"],
            &["minecraft:sugar_cane"],
            &["minecraft:sugar_cane"],
        ],
        "minecraft:paper",
        3,
    ));
    out.push(simple_recipe(
        "fallback:glass",
        &[&["minecraft:sand", "minecraft:red_sand"]],
        "minecraft:glass",
        1,
    ));
    out.push(simple_recipe(
        "fallback:stone",
        &[&["minecraft:cobblestone"]],
        "minecraft:stone",
        1,
    ));
    out.push(simple_recipe(
        "fallback:stone_bricks",
        &[
            &["minecraft:stone"],
            &["minecraft:stone"],
            &["minecraft:stone"],
            &["minecraft:stone"],
        ],
        "minecraft:stone_bricks",
        4,
    ));
    out
}

fn compute_costs(
    catalog: &[ShopCategory],
    recipes: &[NormRecipe],
) -> (HashMap<String, i64>, HashMap<String, String>) {
    let mut cost: HashMap<String, i64> = HashMap::new();
    let mut source: HashMap<String, String> = HashMap::new();
    for category in catalog {
        for item in &category.items {
            if let Some(buy) = item.buy_cents {
                if buy > 0 {
                    cost.insert(item.id.clone(), buy.saturating_mul(SCALE));
                    source.insert(item.id.clone(), "покупка в магазине".to_owned());
                }
            }
        }
    }
    for _ in 0..MAX_ITERATIONS {
        let mut changed = false;
        for recipe in recipes {
            let mut batch = 0i64;
            let mut reachable = true;
            for candidates in &recipe.ingredients {
                let mut best = i64::MAX;
                for candidate in candidates {
                    if let Some(&value) = cost.get(candidate) {
                        if value < best {
                            best = value;
                        }
                    }
                }
                if best == i64::MAX {
                    reachable = false;
                    break;
                }
                batch = batch.saturating_add(best);
            }
            if !reachable {
                continue;
            }
            let per_unit = batch / i64::from(recipe.result_count.max(1));
            let current = cost.get(&recipe.result_id).copied().unwrap_or(i64::MAX);
            if per_unit < current {
                cost.insert(recipe.result_id.clone(), per_unit);
                source.insert(recipe.result_id.clone(), recipe.id.clone());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    (cost, source)
}

/// Validates every sell price against the cheapest acquisition cost (shop buy or native recipe
/// chains) and the strict `sell < buy` spread. With `auto_fix` on, violating `sell_cents` values
/// are reduced in place (or disabled with `0`).
pub(super) fn validate_and_fix(
    host: &dyn ServerHost,
    catalog: &mut [ShopCategory],
    auto_fix: bool,
) -> GuardReport {
    let mut recipes = collect_native_recipes(host);
    let native_recipes = !recipes.is_empty();
    if !native_recipes {
        recipes = fallback_recipes();
    }
    let recipes_checked = recipes.len();
    let (cost, source) = compute_costs(catalog, &recipes);
    let mut violations = Vec::new();
    for category in catalog.iter_mut() {
        for item in category.items.iter_mut() {
            let Some(old_sell_cents) = item.sell_cents else {
                continue;
            };
            if old_sell_cents <= 0 {
                continue;
            }
            let mut limit: Option<i64> = None;
            let mut apply_limit = |value: i64| {
                limit = Some(limit.map_or(value, |current| current.min(value)));
            };
            if let Some(buy) = item.buy_cents {
                if buy > 0 {
                    apply_limit(buy.saturating_sub(1));
                }
            }
            let cost_cents = cost.get(&item.id).map(|scaled| scaled / SCALE);
            if let Some(cost_cents) = cost_cents {
                apply_limit(cost_cents);
            }
            let Some(limit) = limit else {
                continue;
            };
            let safe_sell = limit.max(0);
            if old_sell_cents > safe_sell {
                let item_name = crate::modules::menus::item_name_by_id(host, &item.id);
                violations.push(GuardViolation {
                    item_id: item.id.clone(),
                    item_name,
                    old_sell_cents,
                    new_sell_cents: safe_sell,
                    cost_cents,
                    source: source.get(&item.id).cloned(),
                });
                if auto_fix {
                    item.sell_cents = (safe_sell > 0).then_some(safe_sell);
                }
            }
        }
    }
    GuardReport {
        recipes_checked,
        native_recipes,
        violations,
    }
}
