//! Shop catalog (`config/overload_core/shop.toml`): parsing, validation and first-run creation.

use std::collections::HashSet;

use mod_api::{ConfigFileError, ConfigPath, ServerHost};
use serde::{Deserialize, Serialize};

use crate::{
    api::OverloadAPI,
    core::config::{ShopCategoryConfig, ShopConfig},
    modules::menus,
};

use super::{ShopCategory, ShopItem, craft_guard};

pub(crate) const SHOP_CATALOG_FILE: &str = "overload_core/shop.toml";
pub(crate) const DEFAULT_SHOP_TOML: &str = include_str!("default_shop.toml");

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShopCatalogFile {
    pub categories: Vec<CatalogCategory>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CatalogCategory {
    pub id: String,
    pub title: String,
    pub icon: String,
    pub items: Vec<CatalogItem>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CatalogItem {
    pub id: String,
    pub name: String,
    pub buy_cents: i64,
    pub sell_cents: i64,
}

pub(crate) struct LoadedCatalog {
    pub catalog: Vec<ShopCategory>,
    pub warnings: Vec<String>,
    pub recipes_checked: usize,
    pub native_recipes: bool,
    pub violations: usize,
    pub created: bool,
}

pub(crate) fn catalog_path() -> Result<ConfigPath, String> {
    ConfigPath::new(SHOP_CATALOG_FILE).map_err(|error| format!("config/{SHOP_CATALOG_FILE}: {error}"))
}

fn legacy_price_cents(value: f64) -> Result<i64, String> {
    if !value.is_finite() || value < 0.0 {
        return Err("цена не может быть отрицательной".into());
    }
    let cents = (value * 100.0).round();
    if cents > i64::MAX as f64 {
        return Err("слишком большая цена".into());
    }
    Ok(cents as i64)
}

fn legacy_catalog_toml(categories: &[ShopCategoryConfig]) -> Result<String, String> {
    let mut file = ShopCatalogFile::default();
    for category in categories {
        let id = category.id.trim();
        if id.is_empty() {
            continue;
        }
        let mut items = Vec::new();
        for item in &category.items {
            let item_id = item.id.trim();
            if item_id.is_empty() {
                continue;
            }
            items.push(CatalogItem {
                id: item_id.to_owned(),
                name: item.name.trim().to_owned(),
                buy_cents: legacy_price_cents(item.buy_price)?,
                sell_cents: legacy_price_cents(item.sell_price)?,
            });
        }
        let title = category.title.trim();
        file.categories.push(CatalogCategory {
            id: id.to_owned(),
            title: if title.is_empty() { id } else { title }.to_owned(),
            icon: category.icon.trim().to_owned(),
            items,
        });
    }
    toml::to_string(&file).map_err(|error| error.to_string())
}

fn build_catalog(
    host: &dyn ServerHost,
    file: &ShopCatalogFile,
) -> Result<(Vec<ShopCategory>, Vec<String>), String> {
    let mut warnings = Vec::new();
    let mut catalog = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut seen_categories: HashSet<String> = HashSet::new();
    for (category_index, category) in file.categories.iter().enumerate() {
        let id = category.id.trim();
        if id.is_empty() {
            warnings.push(format!(
                "shop.toml: categories[{category_index}]: пустой id категории — категория пропущена"
            ));
            continue;
        }
        if !seen_categories.insert(id.to_ascii_lowercase()) {
            warnings.push(format!(
                "shop.toml: categories[{category_index}]: повторный id категории `{id}` — категория пропущена"
            ));
            continue;
        }
        let mut items = Vec::new();
        for (item_index, item) in category.items.iter().enumerate() {
            let item_id = item.id.trim();
            if item_id.is_empty() || !item_id.contains(':') {
                warnings.push(format!(
                    "shop.toml: {id}.items[{item_index}]: некорректный id предмета `{}` — пропущен",
                    item.id
                ));
                continue;
            }
            if seen_ids.contains(item_id) {
                warnings.push(format!(
                    "shop.toml: {id}.items[{item_index}]: предмет `{item_id}` уже есть в каталоге — пропущен"
                ));
                continue;
            }
            if menus::item_stack(host, item_id, 1).is_none() {
                warnings.push(format!(
                    "shop.toml: {id}.items[{item_index}]: предмет `{item_id}` недоступен в этом мире — пропущен"
                ));
                continue;
            }
            if item.buy_cents < 0 || item.sell_cents < 0 {
                warnings.push(format!(
                    "shop.toml: {id}.items[{item_index}] (`{item_id}`): отрицательная цена — пропущен"
                ));
                continue;
            }
            if item.buy_cents == 0 && item.sell_cents == 0 {
                warnings.push(format!(
                    "shop.toml: {id}.items[{item_index}] (`{item_id}`): обе цены нулевые — пропущен"
                ));
                continue;
            }
            let display_name = {
                let name = item.name.trim();
                (!name.is_empty()).then(|| name.to_owned())
            };
            items.push(ShopItem {
                id: item_id.to_owned(),
                display_name,
                buy_cents: (item.buy_cents > 0).then_some(item.buy_cents),
                sell_cents: (item.sell_cents > 0).then_some(item.sell_cents),
            });
            seen_ids.insert(item_id.to_owned());
        }
        if items.is_empty() {
            warnings.push(format!(
                "shop.toml: категория `{id}` пуста — пропущена"
            ));
            continue;
        }
        let title = category.title.trim();
        let title = if title.is_empty() { id } else { title };
        let icon = category.icon.trim();
        let icon = if !icon.is_empty() && menus::item_stack(host, icon, 1).is_some() {
            icon.to_owned()
        } else {
            items
                .first()
                .map(|item| item.id.clone())
                .unwrap_or_else(|| "minecraft:chest".into())
        };
        catalog.push(ShopCategory {
            id: id.to_owned(),
            title: title.to_owned(),
            icon,
            items,
        });
    }
    if catalog.is_empty() {
        return Err("каталог не содержит доступных категорий и товаров".into());
    }
    Ok((catalog, warnings))
}

/// Reads `config/overload_core/shop.toml` through Horizon's config storage, creating it from the
/// embedded default catalog (or a legacy `[shop.categories]` config) on first run, then validates
/// items and prices with the craft-chain anti-arbitrage guard.
pub(crate) fn load_catalog(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    config: &ShopConfig,
) -> Result<LoadedCatalog, String> {
    let path = catalog_path()?;
    let mut created = false;
    let mut warnings = Vec::new();
    let text = match host.config_files().read(&path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map_err(|error| format!("config/{SHOP_CATALOG_FILE}: invalid UTF-8 ({error})"))?,
        Err(ConfigFileError::NotFound) => {
            let text = if config.categories.is_empty() {
                DEFAULT_SHOP_TOML.to_owned()
            } else {
                match legacy_catalog_toml(&config.categories) {
                    Ok(text) => format!(
                        "# OverloadCore shop catalog (migrated from [shop.categories]).\n{text}"
                    ),
                    Err(error) => {
                        warnings.push(format!(
                            "shop: старый каталог [shop.categories] некорректен ({error}); записан встроенный каталог"
                        ));
                        DEFAULT_SHOP_TOML.to_owned()
                    }
                }
            };
            match host.config_files().write(&path, text.as_bytes()) {
                Ok(()) => created = true,
                Err(error) => warnings.push(format!(
                    "shop: не удалось создать config/{SHOP_CATALOG_FILE}: {error}"
                )),
            }
            text
        }
        Err(error) => return Err(format!("config/{SHOP_CATALOG_FILE}: {error}")),
    };
    let file: ShopCatalogFile = toml::from_str(&text)
        .map_err(|error| format!("config/{SHOP_CATALOG_FILE}: {error}"))?;
    let (mut catalog, build_warnings) = build_catalog(host, &file)?;
    warnings.extend(build_warnings);
    let report = craft_guard::validate_and_fix(host, &mut catalog, config.auto_fix_arbitrage);
    let violations = report.violations.len();
    for violation in &report.violations {
        let old_sell = api.format_balance(violation.old_sell_cents);
        let new_sell = if violation.new_sell_cents <= 0 {
            "продажа отключена".to_owned()
        } else {
            api.format_balance(violation.new_sell_cents)
        };
        let cost = violation
            .cost_cents
            .map(|cents| api.format_balance(cents))
            .unwrap_or_else(|| "нет данных".into());
        let source = violation.source.as_deref().unwrap_or("рецепт");
        let suffix = if config.auto_fix_arbitrage {
            ""
        } else {
            " [только предупреждение: auto_fix_arbitrage = false]"
        };
        warnings.push(format!(
            "shop: анти-арбитраж: {} ({}) — продажа {} -> {}{} (минимальная закупка сырья/крафта: {}, источник: {})",
            violation.item_id, violation.item_name, old_sell, new_sell, suffix, cost, source
        ));
    }
    if !report.native_recipes {
        warnings.push(
            "shop: нативные рецепты Horizon недоступны, анти-арбитраж использовал встроенную таблицу рецептов"
                .into(),
        );
    }
    Ok(LoadedCatalog {
        catalog,
        warnings,
        recipes_checked: report.recipes_checked,
        native_recipes: report.native_recipes,
        violations,
        created,
    })
}

/// Counts categories/items in the current catalog for reload feedback.
pub(crate) fn catalog_counts(catalog: &[ShopCategory]) -> (usize, usize) {
    (
        catalog.len(),
        catalog.iter().map(|category| category.items.len()).sum(),
    )
}
