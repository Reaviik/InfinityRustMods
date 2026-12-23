//! Cache das chaves de item usadas pelo minerador. `can_place_item` nao recebe
//! host, entao as chaves sao resolvidas uma vez e guardadas.

use std::sync::OnceLock;

use mod_api::{Host, ItemKey};

use infinity_nexus_core::content as core_content;
use infinity_nexus_core::utils;

use crate::content;

pub struct ItemKeys {
    pub linking_tool: Option<ItemKey>,
    pub data_core: Option<ItemKey>,
    pub upgrades: [Option<ItemKey>; 4],
    pub components: [Option<ItemKey>; 9],
    pub structures: [Option<ItemKey>; 9],
    pub pickaxes: Vec<ItemKey>,
    pub fuel: Vec<ItemKey>,
    pub enchanted_book: Option<ItemKey>,
    pub icons: StatusIcons,
}

/// Icones fixos das linhas de status e dos botoes da GUI.
pub struct StatusIcons {
    pub lever: Option<ItemKey>,
    pub component: Option<ItemKey>,
    pub redstone: Option<ItemKey>,
    pub structure: Option<ItemKey>,
    pub chest: Option<ItemKey>,
    pub coal_ore: Option<ItemKey>,
    pub pickaxe: Option<ItemKey>,
}

static KEYS: OnceLock<ItemKeys> = OnceLock::new();

pub fn keys(host: &dyn Host) -> &'static ItemKeys {
    KEYS.get_or_init(|| ItemKeys::build(host))
}

pub fn cached() -> Option<&'static ItemKeys> {
    KEYS.get()
}

impl ItemKeys {
    fn build(host: &dyn Host) -> Self {
        let mut pickaxes = Vec::new();
        let mut fuel = Vec::new();
        for item in host.item_keys() {
            let id = item.id(host);
            if id.ends_with("_pickaxe") {
                pickaxes.push(item);
            }
            if host.item_burn_time(item).unwrap_or(0) > 0 {
                fuel.push(item);
            }
        }
        let resolve = |id: &str| utils::resolve_item_key(host, id);
        Self {
            linking_tool: resolve(core_content::LINKING_TOOL),
            data_core: resolve(content::DATA_CORE),
            upgrades: [
                resolve(core_content::SPEED_UPGRADE),
                resolve(core_content::STRENGTH_UPGRADE),
                resolve(core_content::MUFFLER_UPGRADE),
                resolve(core_content::PUSHER_UPGRADE),
            ],
            components: [
                resolve(core_content::REDSTONE_COMPONENT),
                resolve(core_content::BASIC_COMPONENT),
                resolve(core_content::REINFORCED_COMPONENT),
                resolve(core_content::LOGIC_COMPONENT),
                resolve(core_content::ADVANCED_COMPONENT),
                resolve(core_content::REFINED_COMPONENT),
                resolve(core_content::INTEGRAL_COMPONENT),
                resolve(core_content::INFINITY_COMPONENT),
                resolve(core_content::ANCESTRAL_COMPONENT),
            ],
            structures: std::array::from_fn(|index| {
                let id = content::structure_id(content::STRUCTURE_NAMES[index]);
                resolve(&id)
            }),
            pickaxes,
            fuel,
            enchanted_book: resolve("minecraft:enchanted_book"),
            icons: StatusIcons {
                lever: resolve("minecraft:lever"),
                component: resolve(core_content::REDSTONE_COMPONENT),
                redstone: resolve("minecraft:redstone"),
                structure: resolve(content::STRUCTURAL_BLOCK),
                chest: resolve("minecraft:chest"),
                coal_ore: resolve("minecraft:coal_ore"),
                pickaxe: resolve("minecraft:diamond_pickaxe"),
            },
        }
    }
}
