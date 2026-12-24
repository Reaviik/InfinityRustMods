//! Conteudo do mod: os 28 cabos (7 tipos x 4 tiers) e os itens wrench/facade
//! (NeoForge: `ModBlocks`, `ModItems`, `CableType`, `CableTier`, `CableColors`).

use std::collections::BTreeMap;

use mod_api::{
    Block, BlockStateProperty, Item, RegisterBlockTintSourcesEvent, VanillaTint,
};

pub const MOD_ID: &str = "infinity_nexus_cables";

pub const WRENCH: &str = "infinity_nexus_cables:wrench";
pub const FACADE: &str = "infinity_nexus_cables:facade";

const ITEM_TEMPLATE: &str = "minecraft:paper";
const CABLE_TEMPLATE: &str = "minecraft:chorus_plant";
const CABLE_SOUNDS: &str = "minecraft:iron_block";
const CABLE_MAP_COLOR: u8 = 21;
const CABLE_THICKNESS: f32 = 6.0;

const DIRECTIONS: [&str; 6] = ["down", "east", "north", "south", "up", "west"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CableType {
    Item,
    Fluid,
    Energy,
    Redstone,
    Gas,
    Entity,
    Universal,
}

impl CableType {
    pub const ALL: [CableType; 7] = [
        CableType::Item,
        CableType::Fluid,
        CableType::Energy,
        CableType::Redstone,
        CableType::Gas,
        CableType::Entity,
        CableType::Universal,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            CableType::Item => "item",
            CableType::Fluid => "fluid",
            CableType::Energy => "energy",
            CableType::Redstone => "redstone",
            CableType::Gas => "gas",
            CableType::Entity => "entity",
            CableType::Universal => "universal",
        }
    }

    /// `CableColors.base`: cor ARGB (tintindex 0).
    pub const fn base_color(self) -> u32 {
        match self {
            CableType::Item => 0xFFD98F45,
            CableType::Fluid => 0xFF4A86E8,
            CableType::Energy => 0xFFE04A4A,
            CableType::Redstone => 0xFF8F1414,
            CableType::Gas => 0xFF2ECC71,
            CableType::Entity => 0xFFE05AD8,
            CableType::Universal => 0xFFA24DE0,
        }
    }

    /// `CableColors.accent`: cor ARGB (tintindex 1).
    pub const fn accent_color(self) -> u32 {
        match self {
            CableType::Item => 0xFFFFC98A,
            CableType::Fluid => 0xFF9CC2FF,
            CableType::Energy => 0xFFFF9C9C,
            CableType::Redstone => 0xFFE06060,
            CableType::Gas => 0xFF8EF0B5,
            CableType::Entity => 0xFFFFA6F2,
            CableType::Universal => 0xFFD4A6FF,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CableTier {
    T1,
    T2,
    T3,
    T4,
}

impl CableTier {
    pub const ALL: [CableTier; 4] = [
        CableTier::T1,
        CableTier::T2,
        CableTier::T3,
        CableTier::T4,
    ];

    pub const fn number(self) -> u8 {
        match self {
            CableTier::T1 => 1,
            CableTier::T2 => 2,
            CableTier::T3 => 3,
            CableTier::T4 => 4,
        }
    }
}

pub fn cable_id(kind: CableType, tier: CableTier) -> String {
    format!("{MOD_ID}:cable_{}_t{}", kind.name(), tier.number())
}

pub fn blocks() -> Vec<Block> {
    let mut blocks = Vec::with_capacity(CableType::ALL.len() * CableTier::ALL.len());
    for kind in CableType::ALL {
        for tier in CableTier::ALL {
            blocks.push(cable_block(kind, &cable_id(kind, tier)));
        }
    }
    blocks
}

pub fn cable_connects_tag(kind: CableType) -> String {
    format!("{MOD_ID}:cable_connects_{}", kind.name())
}

fn cable_block(kind: CableType, id: &str) -> Block {
    let mut block = Block::new(id, CABLE_TEMPLATE);
    block.connects_to = Some(cable_connects_tag(kind));
    block.shapes_from_block_entity = true;
    block.properties.hardness = Some(0.5);
    block.properties.explosion_resistance = Some(0.5);
    block.properties.requires_tool = Some(false);
    block.properties.map_color = Some(CABLE_MAP_COLOR);
    block.properties.sounds = Some(CABLE_SOUNDS.to_string());
    block.properties.occludes = Some(false);
    block.thickness = Some(CABLE_THICKNESS);

    let mut state_properties = BTreeMap::new();
    for direction in DIRECTIONS {
        state_properties.insert(
            format!("extract_{direction}"),
            BlockStateProperty::Boolean,
        );
    }
    if matches!(kind, CableType::Redstone | CableType::Universal) {
        state_properties.insert(
            "power".to_string(),
            BlockStateProperty::Enum {
                values: (0..=15).map(|value| value.to_string()).collect(),
            },
        );
    }
    block.state_properties = state_properties;
    block
}

pub fn items() -> Vec<Item> {
    vec![
        Item::new(WRENCH, ITEM_TEMPLATE),
        Item::new(FACADE, ITEM_TEMPLATE),
    ]
}

/// `InfinityNexusCablesClient.registerBlockTintSources`: uma lista de duas
/// camadas (base e accent) por cabo; cada tipo tem cores constantes.
pub fn register_tints(event: &mut RegisterBlockTintSourcesEvent<'_>) {
    for kind in CableType::ALL {
        let ids: Vec<String> = CableTier::ALL
            .iter()
            .map(|tier| cable_id(kind, *tier))
            .collect();
        event.sources.register(
            vec![
                VanillaTint::Constant(kind.base_color()).into(),
                VanillaTint::Constant(kind.accent_color()).into(),
            ],
            ids,
        );
    }
}
