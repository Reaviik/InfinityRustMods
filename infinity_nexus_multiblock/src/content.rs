//! Conteudo do mod: o bloco controlador de multiblock
//! (NeoForge: `ModBlocks`).

use std::collections::BTreeMap;

use mod_api::{Block, BlockStateProperty, Host, Identifier, Item, ItemStack, StateLight};

use crate::components;

pub const MOD_ID: &str = "infinity_nexus_multiblock";

pub const CONTROLLER: &str = "infinity_nexus_multiblock:multiblock_controller";
/// Id da creative tab (`infinity_nexus_multiblock:multiblock`).
pub const CREATIVE_TAB: &str = "infinity_nexus_multiblock:multiblock";
/// Nome curto da block entity type (`infinity_nexus_multiblock:multiblock_controller`).
pub const CONTROLLER_ENTITY: &str = "multiblock_controller";

/// Template do bloco: traz `facing` horizontal (norte/leste/sul/oeste) e e um
/// bloco de bloqueio com forma parcial; a forma cheia vem de `shapes`/`collision_shapes`.
const CONTROLLER_TEMPLATE: &str = "minecraft:stonecutter";

/// `MapColor.METAL`.
const MAP_METAL: u8 = 6;

pub fn blocks() -> Vec<Block> {
    vec![controller_block()]
}

/// Itens proprios do mod. O item do controlador e gerado pelo proprio bloco
/// (`Block::new` deixa `item = true` e `use_block_description_prefix = true`);
/// o comportamento de `MultiblockControllerItem` (nome pela definicao) vem do
/// `ItemPart` registrado no controlador.
pub fn items() -> Vec<Item> {
    Vec::new()
}

/// `ModBlocks.CONTROLLER_ITEM`: item do controlador no registro.
pub fn controller_item_key(host: &dyn Host) -> Option<mod_api::ItemKey> {
    let id = Identifier::parse(CONTROLLER).ok()?;
    host.item_key(&id)
}

/// `ModBlocks.controllerWithDefinition`: pilha do controlador com o componente
/// `multiblock_definition` (ou sem componente quando `definition` e `None`).
pub fn controller_stack(host: &dyn Host, definition: Option<&str>) -> Option<ItemStack> {
    let item = controller_item_key(host)?;
    let stack = ItemStack::of(item);
    Some(match definition {
        Some(definition_id) => components::with_definition(stack, definition_id),
        None => stack,
    })
}

/// `multiblock_controller`: `mapColor(METAL)`, `strength(4.0F)`,
/// `requiresCorrectToolForDrops`, `noOcclusion`, `lightLevel(processing ||
/// building ? 15 : 0)`, `FACING` horizontal (do template), `FORMED`,
/// `PROCESSING` e `BUILDING` booleanos falsos por padrao.
fn controller_block() -> Block {
    let mut block = Block::new(CONTROLLER, CONTROLLER_TEMPLATE);
    block.properties.hardness = Some(4.0);
    block.properties.explosion_resistance = Some(4.0);
    block.properties.requires_tool = Some(true);
    block.properties.occludes = Some(false);
    block.properties.map_color = Some(MAP_METAL);

    let mut state_properties = BTreeMap::new();
    for name in ["formed", "processing", "building"] {
        state_properties.insert(name.to_string(), BlockStateProperty::Boolean);
    }
    block.state_properties = state_properties;

    let mut default_state = BTreeMap::new();
    for name in ["formed", "processing", "building"] {
        default_state.insert(name.to_string(), "false".to_string());
    }
    block.default_state = default_state;

    // A forma vem do block entity (`getShape`/`getCollisionShape`): cubo cheio
    // ou a forma da definicao rotacionada pelo `facing`.
    block.shapes_from_block_entity = true;
    block.shapes = None;
    block.collision_shapes = None;

    let mut values = BTreeMap::new();
    values.insert("false,false".to_string(), 0);
    values.insert("false,true".to_string(), 15);
    values.insert("true,false".to_string(), 15);
    values.insert("true,true".to_string(), 15);
    block.state_light = Some(StateLight {
        properties: vec!["building".to_string(), "processing".to_string()],
        values,
        default: Some(0),
    });
    block
}
