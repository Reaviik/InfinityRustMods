//! Declaracoes de conteudo do Infinity Nexus Core: blocos e itens
//! (NeoForge: `ModBlocks` e `ModItems`).

use mod_api::{Block, Compound, Item, Rarity, Tag};

pub const MOD_ID: &str = "infinity_nexus_core";

pub const FAKE_STONE: &str = "infinity_nexus_core:fake_stone";
pub const FAKE_GRASS_BLOCK: &str = "infinity_nexus_core:fake_grass_block";
pub const FAKE_DIRT: &str = "infinity_nexus_core:fake_dirt";

pub const SPEED_UPGRADE: &str = "infinity_nexus_core:speed_upgrade";
pub const STRENGTH_UPGRADE: &str = "infinity_nexus_core:strength_upgrade";
pub const MUFFLER_UPGRADE: &str = "infinity_nexus_core:muffler_upgrade";
pub const PUSHER_UPGRADE: &str = "infinity_nexus_core:pusher_upgrade";
pub const LINKING_TOOL: &str = "infinity_nexus_core:linking_tool";

pub const REDSTONE_COMPONENT: &str = "infinity_nexus_core:redstone_component";
pub const BASIC_COMPONENT: &str = "infinity_nexus_core:basic_component";
pub const REINFORCED_COMPONENT: &str = "infinity_nexus_core:reinforced_component";
pub const LOGIC_COMPONENT: &str = "infinity_nexus_core:logic_component";
pub const ADVANCED_COMPONENT: &str = "infinity_nexus_core:advanced_component";
pub const REFINED_COMPONENT: &str = "infinity_nexus_core:refined_component";
pub const INTEGRAL_COMPONENT: &str = "infinity_nexus_core:integral_component";
pub const INFINITY_COMPONENT: &str = "infinity_nexus_core:infinity_component";
pub const ANCESTRAL_COMPONENT: &str = "infinity_nexus_core:ancestral_component";

pub const GUIDE: &str = "infinity_nexus_core:guide";

const ITEM_TEMPLATE: &str = "minecraft:paper";

pub fn blocks() -> Vec<Block> {
    vec![
        block(FAKE_STONE, "minecraft:stone", 11, "minecraft:stone"),
        block(
            FAKE_GRASS_BLOCK,
            "minecraft:dirt",
            1,
            "minecraft:rooted_dirt",
        ),
        block(FAKE_DIRT, "minecraft:dirt", 10, "minecraft:rooted_dirt"),
    ]
}

pub fn items() -> Vec<Item> {
    vec![
        upgrade(SPEED_UPGRADE, 4),
        upgrade(STRENGTH_UPGRADE, 4),
        upgrade(MUFFLER_UPGRADE, 1),
        upgrade(PUSHER_UPGRADE, 1),
        linking_tool(),
        component(REDSTONE_COMPONENT, Some(1000), Rarity::Common),
        component(BASIC_COMPONENT, Some(2000), Rarity::Common),
        component(REINFORCED_COMPONENT, Some(4000), Rarity::Uncommon),
        component(LOGIC_COMPONENT, Some(8000), Rarity::Uncommon),
        component(ADVANCED_COMPONENT, Some(16000), Rarity::Rare),
        component(REFINED_COMPONENT, Some(32000), Rarity::Rare),
        component(INTEGRAL_COMPONENT, Some(64000), Rarity::Epic),
        component(INFINITY_COMPONENT, None, Rarity::Epic),
        component(ANCESTRAL_COMPONENT, None, Rarity::Epic),
        guide(),
    ]
}

fn block(id: &str, template: &str, map_color: u8, sounds: &str) -> Block {
    let mut block = Block::new(id, template);
    block.properties.hardness = Some(2.0);
    block.properties.explosion_resistance = Some(6.0);
    block.properties.requires_tool = Some(false);
    block.properties.map_color = Some(map_color);
    block.properties.sounds = Some(sounds.to_string());
    block
}

fn upgrade(id: &str, stack: u8) -> Item {
    let mut item = Item::new(id, ITEM_TEMPLATE);
    item.max_stack_size = Some(stack);
    item.rarity = Some(Rarity::Uncommon);
    item
}

fn linking_tool() -> Item {
    let mut item = Item::new(LINKING_TOOL, ITEM_TEMPLATE);
    item.max_stack_size = Some(1);
    item.components.push((
        "minecraft:unbreakable".to_string(),
        Some(Tag::Compound(Compound::new())),
    ));
    item
}

fn component(id: &str, durability: Option<i32>, rarity: Rarity) -> Item {
    let mut item = Item::new(id, ITEM_TEMPLATE);
    item.max_stack_size = Some(1);
    item.rarity = Some(rarity);
    if let Some(durability) = durability {
        item.components.push((
            "minecraft:max_damage".to_string(),
            Some(Tag::Int(durability)),
        ));
    }
    item
}

fn guide() -> Item {
    let mut item = Item::new(GUIDE, ITEM_TEMPLATE);
    item.max_stack_size = Some(1);
    item
}
