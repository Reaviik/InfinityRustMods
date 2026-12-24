//! Conteudo do mod: os 42 blocos e 51 itens do Infinity Nexus Miner
//! (NeoForge: `ModBlocksMiner`, `ModItemsMiner`, `Crystals`, `DataCore`).

use std::collections::BTreeMap;

use mod_api::{
    Block, BlockShapes, BlockStateProperty, Item, Rarity, RenderShape, StateLight, Tag,
};

pub const MOD_ID: &str = "infinity_nexus_miner";

pub const MINER: &str = "infinity_nexus_miner:miner";
pub const COMPACT_MINER: &str = "infinity_nexus_miner:compact_miner";
pub const STRUCTURAL_BLOCK: &str = "infinity_nexus_miner:structural_block";
pub const DATA_CORE: &str = "infinity_nexus_miner:data_core";

const MINER_TEMPLATE: &str = "minecraft:stonecutter";
const STRUCTURE_TEMPLATE: &str = "minecraft:end_rod";
const LIGHT_CRYSTAL_TEMPLATE: &str = "minecraft:polished_blackstone_button";
const GLASS_TEMPLATE: &str = "minecraft:glass";
const STRUCTURAL_TEMPLATE: &str = "minecraft:structure_void";
const ITEM_TEMPLATE: &str = "minecraft:paper";

const SOUND_STONE: &str = "minecraft:stone";
const SOUND_GLASS: &str = "minecraft:glass";
const SOUND_AMETHYST: &str = "minecraft:amethyst_block";
const SOUND_WOOD: &str = "minecraft:oak_planks";
const SOUND_METAL: &str = "minecraft:iron_block";
const SOUND_COPPER: &str = "minecraft:copper_block";

/// `MapColor` ids (0..=61) usados pelos blocos do mod.
const MAP_METAL: u8 = 6;
const MAP_WOOD: u8 = 13;
const MAP_ORANGE: u8 = 15;
const MAP_YELLOW: u8 = 18;
const MAP_PINK: u8 = 20;
const MAP_GRAY: u8 = 21;
const MAP_CYAN: u8 = 23;
const MAP_PURPLE: u8 = 24;
const MAP_BLUE: u8 = 25;
const MAP_GREEN: u8 = 27;
const MAP_RED: u8 = 28;
const MAP_BLACK: u8 = 29;
const MAP_GOLD: u8 = 30;
const MAP_TERRACOTTA_WHITE: u8 = 36;

/// `Color` de cada familia de blocos coloridos (vidros, blocos de cristal e
/// cristais de luz). As cores sao as do Java (`DyeColor` + `MapColor` de cada
/// registro em `ModBlocksMiner`).
struct ColorDef {
    name: &'static str,
    glass_map: u8,
    crystal_map: u8,
    light_map: u8,
}

const COLORS: [ColorDef; 10] = [
    ColorDef { name: "purple", glass_map: MAP_PURPLE, crystal_map: MAP_PURPLE, light_map: MAP_PURPLE },
    ColorDef { name: "yellow", glass_map: MAP_YELLOW, crystal_map: MAP_YELLOW, light_map: MAP_YELLOW },
    ColorDef { name: "white", glass_map: MAP_TERRACOTTA_WHITE, crystal_map: MAP_TERRACOTTA_WHITE, light_map: MAP_TERRACOTTA_WHITE },
    ColorDef { name: "red", glass_map: MAP_RED, crystal_map: MAP_RED, light_map: MAP_RED },
    ColorDef { name: "orange", glass_map: MAP_ORANGE, crystal_map: MAP_ORANGE, light_map: MAP_ORANGE },
    ColorDef { name: "blue", glass_map: MAP_BLUE, crystal_map: MAP_BLUE, light_map: MAP_BLUE },
    ColorDef { name: "pink", glass_map: MAP_PINK, crystal_map: MAP_PINK, light_map: MAP_PINK },
    ColorDef { name: "green", glass_map: MAP_GREEN, crystal_map: MAP_GREEN, light_map: MAP_GREEN },
    ColorDef { name: "ancient", glass_map: MAP_CYAN, crystal_map: MAP_CYAN, light_map: MAP_BLUE },
    ColorDef { name: "christmas", glass_map: MAP_RED, crystal_map: MAP_RED, light_map: MAP_GRAY },
];

/// `Structure` (9 blocos de estrutura): resistencia a explosao, som e cor de mapa.
struct StructureDef {
    name: &'static str,
    explosion_resistance: f32,
    sounds: &'static str,
    map_color: u8,
}

const STRUCTURES: [StructureDef; 9] = [
    StructureDef { name: "wood", explosion_resistance: 1.0, sounds: SOUND_WOOD, map_color: MAP_WOOD },
    StructureDef { name: "stone", explosion_resistance: 3.0, sounds: SOUND_COPPER, map_color: MAP_ORANGE },
    StructureDef { name: "copper", explosion_resistance: 6.0, sounds: SOUND_METAL, map_color: MAP_GOLD },
    StructureDef { name: "iron", explosion_resistance: 4.0, sounds: SOUND_COPPER, map_color: MAP_TERRACOTTA_WHITE },
    StructureDef { name: "gold", explosion_resistance: 4.0, sounds: SOUND_COPPER, map_color: MAP_TERRACOTTA_WHITE },
    StructureDef { name: "quartz", explosion_resistance: 4.0, sounds: SOUND_COPPER, map_color: MAP_BLACK },
    StructureDef { name: "diamond", explosion_resistance: 5.0, sounds: SOUND_METAL, map_color: MAP_BLACK },
    StructureDef { name: "emerald", explosion_resistance: 5.0, sounds: SOUND_METAL, map_color: MAP_YELLOW },
    StructureDef { name: "netherite", explosion_resistance: 5.0, sounds: SOUND_METAL, map_color: MAP_BLACK },
];

/// Os 8 cristais (`Crystals`): nome, raridade e `tier` (1..=8).
pub const CRYSTALS: [(&str, Rarity, u8); 8] = [
    ("amber_crystal", Rarity::Common, 1),
    ("marine_crystal", Rarity::Common, 2),
    ("citrium_crystal", Rarity::Uncommon, 3),
    ("rubium_crystal", Rarity::Uncommon, 4),
    ("demetrium_crystal", Rarity::Rare, 5),
    ("agate_crystal", Rarity::Rare, 6),
    ("darium_crystal", Rarity::Epic, 7),
    ("termurium_crystal", Rarity::Epic, 8),
];

pub fn id(path: &str) -> String {
    format!("{MOD_ID}:{path}")
}

pub fn crystal_id(name: &str) -> String {
    format!("{MOD_ID}:{name}")
}

pub fn structure_id(name: &str) -> String {
    format!("{MOD_ID}:{name}_structure")
}

/// Nomes dos 9 blocos de estrutura, na ordem dos tiers 1..=9
/// (`MinerTierStructure.getStructureBlock`).
pub const STRUCTURE_NAMES: [&str; 9] = [
    "wood", "stone", "copper", "iron", "gold", "quartz", "diamond", "emerald", "netherite",
];

/// Id do bloco de estrutura exigido pelo nivel `tier` (1..=9); `None` fora do intervalo.
pub fn structure_block_id(tier: i32) -> Option<String> {
    let index = usize::try_from(tier).ok()?.checked_sub(1)?;
    STRUCTURE_NAMES.get(index).map(|name| structure_id(name))
}

/// Id do cristal sorteado pelo roll `value` (`getCrystalForRoll`: 2..=8 e o
/// tier; qualquer outro valor cai no cristal amber).
pub fn crystal_id_for_roll(value: i32) -> &'static str {
    match value {
        2..=8 => CRYSTALS[(value - 1) as usize].0,
        _ => CRYSTALS[0].0,
    }
}

pub fn light_crystal_id(name: &str) -> String {
    format!("{MOD_ID}:{name}_light_crystal")
}

pub fn clear_glass_id(name: &str) -> String {
    format!("{MOD_ID}:{name}_clear_glass")
}

pub fn crystal_block_id(name: &str) -> String {
    format!("{MOD_ID}:{name}_crystal_block")
}

pub fn blocks() -> Vec<Block> {
    let mut blocks = Vec::with_capacity(42);
    blocks.push(miner_block(MINER));
    blocks.push(miner_block(COMPACT_MINER));
    blocks.push(structural_block());
    for def in &STRUCTURES {
        blocks.push(structure_block(def));
    }
    for def in &COLORS {
        blocks.push(light_crystal_block(def));
        blocks.push(clear_glass_block(def));
        blocks.push(crystal_block(def));
    }
    blocks
}

pub fn items() -> Vec<Item> {
    let mut items = Vec::with_capacity(9);
    let mut data_core = Item::new(DATA_CORE, ITEM_TEMPLATE);
    data_core.max_stack_size = Some(1);
    items.push(data_core);
    for (name, rarity, tier) in CRYSTALS {
        let mut item = Item::new(crystal_id(name), ITEM_TEMPLATE);
        item.rarity = Some(rarity);
        if tier == 8 {
            item.components.push((
                "minecraft:enchantment_glint_override".to_string(),
                Some(Tag::Byte(1)),
            ));
        }
        items.push(item);
    }
    items
}

fn lit_state_properties(max: u8) -> BTreeMap<String, BlockStateProperty> {
    let values = (0..=max).map(|v| v.to_string()).collect();
    let mut map = BTreeMap::new();
    map.insert("lit".to_string(), BlockStateProperty::Enum { values });
    map
}

fn lit_default() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    map.insert("lit".to_string(), "0".to_string());
    map
}

fn full_cube_shapes() -> BlockShapes {
    BlockShapes {
        properties: Vec::new(),
        values: BTreeMap::new(),
        default: Some(vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]),
    }
}

fn empty_shapes() -> BlockShapes {
    BlockShapes {
        properties: Vec::new(),
        values: BTreeMap::new(),
        default: Some(Vec::new()),
    }
}

/// `Miner` e `CompactMiner`: `strength(3.0, 6.0)`, `requiresCorrectToolForDrops`,
/// `lightLevel(lit >= 8 ? 2 : 0)`, `noOcclusion`, `MapColor.METAL`, `LIT` 0..=17.
fn miner_block(block_id: &str) -> Block {
    let mut block = Block::new(block_id, MINER_TEMPLATE);
    block.properties.hardness = Some(3.0);
    block.properties.explosion_resistance = Some(6.0);
    block.properties.requires_tool = Some(true);
    block.properties.occludes = Some(false);
    block.properties.map_color = Some(MAP_METAL);
    block.state_properties = lit_state_properties(17);
    block.default_state = lit_default();
    block.shapes = Some(full_cube_shapes());
    block.collision_shapes = Some(full_cube_shapes());
    let mut values = BTreeMap::new();
    for lit in 9..=17 {
        values.insert(lit.to_string(), 2u8);
    }
    block.state_light = Some(StateLight {
        properties: vec!["lit".to_string()],
        values,
        default: Some(0),
    });
    block
}

/// `Structure`: `strength(2.0, resistencia)`, `requiresCorrectToolForDrops`, som e
/// `MapColor` proprios, `LIT` 0..=3, `FACING` nas 6 direcoes (template `end_rod`).
fn structure_block(def: &StructureDef) -> Block {
    let mut block = Block::new(&structure_id(def.name), STRUCTURE_TEMPLATE);
    block.properties.hardness = Some(2.0);
    block.properties.explosion_resistance = Some(def.explosion_resistance);
    block.properties.requires_tool = Some(true);
    block.properties.sounds = Some(def.sounds.to_string());
    block.properties.map_color = Some(def.map_color);
    block.properties.light = Some(0);
    block.state_properties = lit_state_properties(3);
    block.default_state = lit_default();
    block.shapes = Some(full_cube_shapes());
    block
}

/// `LightCrystal`: `ButtonBlock` (`BlockSetType.POLISHED_BLACKSTONE`), forca 2.0/6.0,
/// som de vidro, luz 15, `noOcclusion`, `canSurvive` sempre verdadeiro e formas proprias.
fn light_crystal_block(def: &ColorDef) -> Block {
    let mut block = Block::new(&light_crystal_id(def.name), LIGHT_CRYSTAL_TEMPLATE);
    block.properties.hardness = Some(2.0);
    block.properties.explosion_resistance = Some(6.0);
    block.properties.light = Some(15);
    block.properties.occludes = Some(false);
    block.properties.map_color = Some(def.light_map);
    block.properties.sounds = Some(SOUND_GLASS.to_string());
    block.shapes = Some(light_crystal_shapes());
    block
}

fn light_crystal_shapes() -> BlockShapes {
    let floor = vec![[0.375, 0.0, 0.375, 0.625, 0.25, 0.625]];
    let ceiling = vec![[0.375, 0.75, 0.375, 0.625, 1.0, 0.625]];
    let east = vec![[0.0, 0.375, 0.375, 0.25, 0.625, 0.625]];
    let west = vec![[0.75, 0.375, 0.375, 1.0, 0.625, 0.625]];
    let south = vec![[0.375, 0.375, 0.0, 0.625, 0.625, 0.25]];
    let north = vec![[0.375, 0.375, 0.75, 0.625, 0.625, 1.0]];
    let mut values = BTreeMap::new();
    for facing in ["north", "south", "west", "east"] {
        values.insert(format!("floor,{facing}"), floor.clone());
        values.insert(format!("ceiling,{facing}"), ceiling.clone());
    }
    values.insert("wall,east".to_string(), east);
    values.insert("wall,west".to_string(), west);
    values.insert("wall,south".to_string(), south);
    values.insert("wall,north".to_string(), north);
    BlockShapes {
        properties: vec!["face".to_string(), "facing".to_string()],
        values,
        default: None,
    }
}

/// `StainedGlassBlock`: forca 0.3/0.1, som de vidro, luz 5, `noOcclusion`.
fn clear_glass_block(def: &ColorDef) -> Block {
    let mut block = Block::new(&clear_glass_id(def.name), GLASS_TEMPLATE);
    block.properties.hardness = Some(0.3);
    block.properties.explosion_resistance = Some(0.1);
    block.properties.light = Some(5);
    block.properties.occludes = Some(false);
    block.properties.map_color = Some(def.glass_map);
    block.properties.sounds = Some(SOUND_GLASS.to_string());
    block
}

/// `StainedGlassBlock`: forca 0.3/0.1, som de ametista, sem luz, `noOcclusion`.
fn crystal_block(def: &ColorDef) -> Block {
    let mut block = Block::new(&crystal_block_id(def.name), GLASS_TEMPLATE);
    block.properties.hardness = Some(0.3);
    block.properties.explosion_resistance = Some(0.1);
    block.properties.occludes = Some(false);
    block.properties.map_color = Some(def.crystal_map);
    block.properties.sounds = Some(SOUND_AMETHYST.to_string());
    block
}

/// `structural_block`: `replaceable`, sem colisao, sem oclusao, `instabreak`,
/// `noLootTable`, `MapColor.COLOR_RED`, renderizado como modelo (template `structure_void`
/// e invisivel por padrao e tem contorno vazio).
fn structural_block() -> Block {
    let mut block = Block::new(STRUCTURAL_BLOCK, STRUCTURAL_TEMPLATE);
    block.properties.hardness = Some(0.0);
    block.properties.explosion_resistance = Some(0.0);
    block.properties.requires_tool = Some(false);
    block.properties.occludes = Some(false);
    block.properties.map_color = Some(MAP_RED);
    block.properties.sounds = Some(SOUND_STONE.to_string());
    block.properties.render_shape = Some(RenderShape::Model);
    block.properties.replaceable = Some(true);
    block.shapes = Some(full_cube_shapes());
    block.collision_shapes = Some(empty_shapes());
    block
}
