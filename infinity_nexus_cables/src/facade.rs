//! Facades dos cabos (port de `FacadeItem`, `FacadeData` e das partes de
//! `CableBlock`/`CableBlockEntity`/`CableEventHandler` ligadas a covers).

use std::sync::OnceLock;

use mod_api::{
    BlockEntityRef, BlockEntityShapes, BlockShapeKind, BlockState, Compound, Component,
    Host, HostBlockStates, HostSide, HostTransaction, Identifier, InteractionResult, ItemKey,
    ItemPart, ItemPlace, ItemResource, ItemStack, LevelHost, LevelRef, PlayerRef, Registrar,
    ServerHost, Tag, Text, UseItemEvent, UseOnEvent,
};

use crate::content;
use crate::cable;

pub const FACADE_STATE: &str = "infinity_nexus_cables:facade_state";
const COPY_ADD_LANG: &str = "item.infinity_nexus_cables.facade.copied";
const CLONE_LANG: &str = "item.infinity_nexus_cables.facade.cloned";
const CLEARED_LANG: &str = "item.infinity_nexus_cables.facade.cleared";
const NAMED_LANG: &str = "item.infinity_nexus_cables.facade.named";
const EMPTY_LANG: &str = "message.infinity_nexus_cables.facade_empty";
const NONE_LANG: &str = "message.infinity_nexus_cables.facade_none";

/// Default `coversEnabled` do `CableConfig` Java.
pub const COVERS_ENABLED: bool = true;

const DIRECTIONS: [&str; 6] = ["down", "up", "north", "south", "west", "east"];
const FULL_CUBE: [f64; 6] = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];

const LIQUID_BLOCKS: [&str; 4] = [
    "minecraft:water",
    "minecraft:lava",
    "minecraft:flowing_water",
    "minecraft:flowing_lava",
];

/// Blocos que o Java rejeita por `RenderShape != MODEL` (ou liquidos/BE).
/// A API do Horizon nao expoe `RenderShape`; esta lista cobre os casos vanilla.
const NON_MODEL_BLOCKS: [&str; 8] = [
    "minecraft:barrier",
    "minecraft:light",
    "minecraft:structure_void",
    "minecraft:moving_piston",
    "minecraft:nether_portal",
    "minecraft:end_portal",
    "minecraft:end_gateway",
    "minecraft:bubble_column",
];

static FACADE_ITEM: OnceLock<ItemKey> = OnceLock::new();

/// Componente que guarda o `BlockState` da facade como NBT (`Name`/`Properties`).
pub struct FacadeStateComponent;

pub const FACADE_STATE_COMPONENT: FacadeStateComponent = FacadeStateComponent;

impl Component for FacadeStateComponent {
    type Value = Compound;

    fn id(&self) -> &str {
        FACADE_STATE
    }

    fn decode(&self, value: &Tag) -> Option<Self::Value> {
        match value {
            Tag::Compound(compound) => Some(compound.clone()),
            _ => None,
        }
    }

    fn encode(&self, value: Self::Value) -> Tag {
        Tag::Compound(value)
    }
}

pub fn register(r: &mut dyn Registrar) {
    let key = r.item_key(content::FACADE);
    let _ = FACADE_ITEM.set(key);
    r.item_part(key, FacadePart);
}

pub fn item_key() -> Option<ItemKey> {
    FACADE_ITEM.get().copied()
}

/// `FacadeItem.getState`: le o componente e resolve o estado de bloco.
pub fn state_of(host: &dyn Host, stack: &ItemStack) -> Option<BlockState> {
    let nbt = stack.get(&FACADE_STATE_COMPONENT)?;
    host.block_state_from_nbt(&nbt)
}

/// NBT do estado como o `BlockState.CODEC` do Java.
pub fn state_nbt(host: &dyn Host, state: BlockState) -> Option<Compound> {
    host.block_state_nbt(state)
}

/// `FacadeItem.copyOf`: recusa ar, bloco com BE, liquidos e blocos sem modelo;
/// tira `waterlogged`/`powered` quando existem.
pub fn copy_of(host: &dyn Host, state: BlockState) -> Option<BlockState> {
    let metadata = host.block_states();
    if metadata.is_air(state)? {
        return None;
    }
    if metadata.has_block_entity(state)? {
        return None;
    }
    let name = host.block_state_string(state)?;
    let id = name.split(['[', ']']).next().unwrap_or(&name);
    if LIQUID_BLOCKS.contains(&id) || NON_MODEL_BLOCKS.contains(&id) {
        return None;
    }
    let mut out = state;
    if state
        .property(&metadata, "waterlogged")
        .ok()
        .flatten()
        .is_some()
    {
        out = out.with(&metadata, "waterlogged", "false").ok()?;
    }
    if state
        .property(&metadata, "powered")
        .ok()
        .flatten()
        .is_some()
    {
        out = out.with(&metadata, "powered", "false").ok()?;
    }
    Some(out)
}

fn get_tag<'a>(compound: &'a Compound, key: &str) -> Option<&'a Tag> {
    compound
        .iter()
        .find(|(name, _)| name.to_string_lossy() == key)
        .map(|(_, tag)| tag)
}

fn facade_key(direction: &str) -> String {
    format!("facade_{direction}")
}

fn state_from_nbt(host: &dyn Host, tag: &Tag) -> Option<BlockState> {
    match tag {
        Tag::Compound(nbt) => host.block_state_from_nbt(nbt),
        _ => None,
    }
}

fn direction_for_face(face: [i32; 3]) -> Option<&'static str> {
    match face {
        [0, -1, 0] => Some("down"),
        [0, 1, 0] => Some("up"),
        [0, 0, -1] => Some("north"),
        [0, 0, 1] => Some("south"),
        [-1, 0, 0] => Some("west"),
        [1, 0, 0] => Some("east"),
        _ => None,
    }
}

/// Primeira facade salva na ordem Java (`down, up, north, south, west, east`).
pub fn current_facade(host: &dyn Host, saved: &Compound) -> Option<BlockState> {
    for direction in DIRECTIONS {
        if let Some(tag) = get_tag(saved, &facade_key(direction)) {
            if let Some(state) = state_from_nbt(host, tag) {
                return Some(state);
            }
        }
    }
    None
}

/// NBT do update tag enviado ao cliente. O cliente faz merge do compound no
/// NBT que ja tem, entao chaves removidas no servidor precisam ir como
/// sentinela (Byte 0) para sobrescrever restos de facades antigas.
pub fn sync_tag(saved: &Compound) -> Compound {
    let mut tag = saved.clone();
    for direction in DIRECTIONS {
        let key = facade_key(direction);
        let present = matches!(get_tag(saved, &key), Some(Tag::Compound(_)));
        if !present {
            tag.insert(key.as_str().into(), Tag::Byte(0));
        }
    }
    tag
}

/// Facade salva para a face clicada (`CableBlockEntity.getFacade`).
pub fn facade_on_face(host: &dyn Host, saved: &Compound, face: [i32; 3]) -> Option<BlockState> {
    let direction = direction_for_face(face)?;
    let tag = get_tag(saved, &facade_key(direction))?;
    state_from_nbt(host, tag)
}

/// `CableBlock.facadeAt`: a face clicada primeiro, depois qualquer direcao.
pub fn facade_at(host: &dyn Host, saved: &Compound, face: [i32; 3]) -> Option<BlockState> {
    facade_on_face(host, saved, face).or_else(|| current_facade(host, saved))
}

/// `CableBlockEntity.isFullFacade() && facade.equals(getFacade(UP))`.
fn matches_all_facades(host: &dyn Host, saved: &Compound, state: BlockState) -> bool {
    DIRECTIONS.iter().all(|direction| {
        get_tag(saved, &facade_key(direction))
            .and_then(|tag| state_from_nbt(host, tag))
            == Some(state)
    })
}

fn state_from_nbt_level(level: &dyn LevelHost, tag: &Tag) -> Option<BlockState> {
    let Tag::Compound(nbt) = tag else {
        return None;
    };
    let name = match get_tag(nbt, "Name")? {
        Tag::String(value) => value.to_string_lossy(),
        _ => return None,
    };
    let mut text = name;
    if let Some(Tag::Compound(properties)) = get_tag(nbt, "Properties") {
        let pairs: Vec<String> = properties
            .iter()
            .filter_map(|(key, value)| match value {
                Tag::String(value) => {
                    Some(format!("{}={}", key.to_string_lossy(), value.to_string_lossy()))
                }
                _ => None,
            })
            .collect();
        if !pairs.is_empty() {
            text.push('[');
            text.push_str(&pairs.join(","));
            text.push(']');
        }
    }
    level.block_state_id(&text)
}

/// Variante para hooks que so recebem `LevelHost` (`block_drops`).
pub fn current_facade_level(level: &dyn LevelHost, saved: &Compound) -> Option<BlockState> {
    for direction in DIRECTIONS {
        if let Some(tag) = get_tag(saved, &facade_key(direction)) {
            if let Some(state) = state_from_nbt_level(level, tag) {
                return Some(state);
            }
        }
    }
    None
}

fn state_nbt_level(level: &dyn LevelHost, state: BlockState) -> Option<Compound> {
    let block_id = level.state_block(state)?;
    let mut nbt = Compound::new();
    nbt.insert("Name".into(), Tag::String(block_id.into()));
    let metadata = level.block_states();
    let mut properties = Compound::new();
    state
        .visit_properties(&metadata, |key, value| {
            properties.insert(key.into(), Tag::String(value.into()));
        })
        .ok()?;
    if !properties.is_empty() {
        nbt.insert("Properties".into(), Tag::Compound(properties));
    }
    Some(nbt)
}

pub fn create_stack(host: &dyn Host, state: BlockState) -> Option<ItemStack> {
    let identifier = Identifier::parse(content::FACADE).ok()?;
    let item = host.item_key(&identifier)?;
    let nbt = state_nbt(host, state)?;
    stack_with_state(item, nbt)
}

pub fn create_stack_level(level: &dyn LevelHost, state: BlockState) -> Option<ItemStack> {
    let item = item_key()?;
    let nbt = state_nbt_level(level, state)?;
    stack_with_state(item, nbt)
}

fn stack_with_state(item: ItemKey, nbt: Compound) -> Option<ItemStack> {
    let mut stack = ItemStack::new(item, 1)?;
    stack.set(&FACADE_STATE_COMPONENT, nbt).ok()?;
    Some(stack)
}

pub fn block_name_text(host: &dyn Host, state: BlockState) -> Text {
    let Some(serialized) = host.block_state_string(state) else {
        return Text::literal("?");
    };
    let id = serialized.split(['[', ']']).next().unwrap_or(&serialized);
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    Text::translate(format!("block.{namespace}.{path}"), Vec::new())
}



fn patch_all(host: &dyn Host, state: BlockState) -> Option<Compound> {
    let nbt = state_nbt(host, state)?;
    let mut patch = Compound::new();
    for direction in DIRECTIONS {
        patch.insert(
            facade_key(direction).as_str().into(),
            Tag::Compound(nbt.clone()),
        );
    }
    Some(patch)
}

/// `CableBlockEntity.setFacadeAll`.
pub fn set_all(
    host: &mut dyn ServerHost,
    level: LevelRef,
    entity: BlockEntityRef,
    pos: [i32; 3],
    state: BlockState,
) -> bool {
    let Some(patch) = patch_all(&*host, state) else {
        return false;
    };
    let _ = entity.merge_data(host, patch);
    publish_shapes(host, level, entity, pos, Some(state));
    true
}

/// Apaga as seis chaves `facade_*` e volta as formas padrao do cabo.
pub fn clear_all(
    host: &mut dyn ServerHost,
    level: LevelRef,
    entity: BlockEntityRef,
    pos: [i32; 3],
) {
    if let Some(mut data) = entity.data(&*host) {
        let keys: Vec<_> = data
            .keys()
            .filter(|key| key.to_string_lossy().starts_with("facade_"))
            .cloned()
            .collect();
        if !keys.is_empty() {
            for key in keys {
                data.remove(&key);
            }
            let _ = entity.replace_data(host, data);
        }
    }
    publish_shapes(host, level, entity, pos, None);
}

/// Publica as formas da facade (cubo para bloco com BE/invalido; senao as
/// formas do bloco da facade no estado). `None` restaura o shape do cabo.
pub fn publish_shapes(
    host: &mut dyn ServerHost,
    level: LevelRef,
    entity: BlockEntityRef,
    pos: [i32; 3],
    facade: Option<BlockState>,
) {
    let Some(state) = facade else {
        let _ = entity.set_shapes(host, None);
        return;
    };
    let has_block_entity = host
        .block_states()
        .has_block_entity(state)
        .unwrap_or(false);
    let shapes = if has_block_entity {
        BlockEntityShapes::new(vec![FULL_CUBE], vec![FULL_CUBE])
    } else {
        let outline = level
            .block_shape(&*host, state, pos, BlockShapeKind::Outline)
            .unwrap_or_else(|| vec![FULL_CUBE]);
        let collision = level
            .block_shape(&*host, state, pos, BlockShapeKind::Collision)
            .unwrap_or_else(|| vec![FULL_CUBE]);
        if outline.len() > BlockEntityShapes::MAX_BOXES
            || collision.len() > BlockEntityShapes::MAX_BOXES
        {
            BlockEntityShapes::new(vec![FULL_CUBE], vec![FULL_CUBE])
        } else {
            BlockEntityShapes::new(outline, collision)
        }
    };
    if entity.set_shapes(host, Some(shapes)).is_err() {
        let _ = entity.set_shapes(
            host,
            Some(BlockEntityShapes::new(vec![FULL_CUBE], vec![FULL_CUBE])),
        );
    }
}

/// `CableBlockEntity.loadAdditional` normaliza qualquer facade salva para a
/// primeira; publica as formas iniciais no load.
pub fn publish_from_saved(
    host: &mut dyn ServerHost,
    level: LevelRef,
    entity: BlockEntityRef,
    pos: [i32; 3],
) {
    let Some(saved) = entity.data(&*host) else {
        return;
    };
    let Some(facade) = current_facade(&*host, &saved) else {
        return;
    };
    let normalized = DIRECTIONS.iter().all(|direction| {
        get_tag(&saved, &facade_key(direction))
            .and_then(|tag| state_from_nbt(&*host, tag))
            == Some(facade)
    });
    if !normalized {
        if let Some(nbt) = state_nbt(&*host, facade) {
            let _ = entity.merge_data(host, facade_patch(&nbt));
        }
    }
    publish_shapes(host, level, entity, pos, Some(facade));
}

fn facade_patch(nbt: &Compound) -> Compound {
    let mut patch = Compound::new();
    for direction in DIRECTIONS {
        patch.insert(
            facade_key(direction).as_str().into(),
            Tag::Compound(nbt.clone()),
        );
    }
    patch
}

/// `use_item`/`use_on` do item Facade: edita a mao viva via `ItemPlace::edit`.
pub fn edit_held_state(
    host: &mut dyn ServerHost,
    player: u128,
    hand: mod_api::Hand,
    state: Option<BlockState>,
) -> bool {
    let nbt = match state {
        Some(state) => match state_nbt(&*host, state) {
            Some(nbt) => Some(nbt),
            None => return false,
        },
        None => None,
    };
    let place = ItemPlace::PlayerHand { player, hand };
    host.transaction(|host, tx| -> Result<(), ()> {
        let edited = place.edit(host, tx, |stack| match &nbt {
            Some(nbt) => {
                let _ = stack.set(&FACADE_STATE_COMPONENT, nbt.clone());
            }
            None => stack.remove(&FACADE_STATE_COMPONENT),
        });
        if edited { Ok(()) } else { Err(()) }
    })
    .is_ok()
}

/// Consome 1 item da mao (equivalente ao `stack.shrink(1)` Java).
pub fn consume_held(
    host: &mut dyn ServerHost,
    player: u128,
    hand: mod_api::Hand,
    stack: &ItemStack,
) {
    let place = ItemPlace::PlayerHand { player, hand };
    let resource = ItemResource::of(stack);
    let _ = host.transaction(|host, tx| -> Result<(), ()> {
        if place.extract(host, tx, &resource, 1) == 1 {
            Ok(())
        } else {
            Err(())
        }
    });
}

fn block_face_from_vector(face: [i32; 3]) -> mod_api::BlockFace {
    match face {
        [0, -1, 0] => mod_api::BlockFace::Down,
        [0, 1, 0] => mod_api::BlockFace::Up,
        [0, 0, -1] => mod_api::BlockFace::North,
        [0, 0, 1] => mod_api::BlockFace::South,
        [-1, 0, 0] => mod_api::BlockFace::West,
        _ => mod_api::BlockFace::East,
    }
}

pub fn may_use(
    host: &dyn Host,
    player: PlayerRef,
    pos: [i32; 3],
    face: [i32; 3],
    stack: &ItemStack,
) -> bool {
    player.may_interact(host, pos).unwrap_or(false)
        && player
            .may_use_item_at(host, pos, block_face_from_vector(face), stack)
            .unwrap_or(false)
}

fn is_cable_block(host: &dyn Host, state: BlockState) -> bool {
    let Some(serialized) = host.block_state_string(state) else {
        return false;
    };
    let id = serialized.split(['[', ']']).next().unwrap_or(&serialized);
    cable::cable_type_of(id).is_some()
}

fn shift_down(host: &dyn Host, player: PlayerRef) -> bool {
    player
        .entity()
        .is_shift_key_down(host)
        .unwrap_or(false)
}

fn send_action_bar(host: &mut dyn ServerHost, player: PlayerRef, text: Text) {
    let _ = player.action_bar(host, text.clone());
}

pub struct FacadePart;

#[mod_api::horizon_part]
impl ItemPart for FacadePart {
    fn use_on(
        &self,
        host: HostSide<'_>,
        event: &mut UseOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let is_server = matches!(&host, HostSide::Server(_));
        let copied = {
            let host_ref: &dyn Host = match &host {
                HostSide::Server(host) => &**host,
                HostSide::Client(host) => &**host,
            };
            if event.hand != mod_api::Hand::Main {
                return None;
            }
            let player = host_ref.player(event.player)?;
            let level = player.level(host_ref)?;
            let clicked = level.block_state(host_ref, event.pos)?;
            if is_cable_block(host_ref, clicked) {
                return None;
            }
            let current = state_of(host_ref, event.stack);
            let shift = shift_down(host_ref, player);
            if current.is_some() && !shift {
                return None;
            }
            if !COVERS_ENABLED {
                return None;
            }
            if is_server && !may_use(host_ref, player, event.pos, event.face, event.stack) {
                return Some(InteractionResult::Fail);
            }
            let Some(copied) = copy_of(host_ref, clicked) else {
                return Some(InteractionResult::Fail);
            };
            copied
        };
        if !is_server {
            return Some(InteractionResult::Success);
        }
        let HostSide::Server(host) = host else {
            return Some(InteractionResult::Success);
        };
        let Some(player) = host.player(event.player) else {
            return Some(InteractionResult::Fail);
        };
        let edited = edit_held_state(host, event.player, event.hand, Some(copied));
        if edited {
            let name = block_name_text(&*host, copied);
            send_action_bar(host, player, Text::translate(COPY_ADD_LANG, vec![name]));
            Some(InteractionResult::Success)
        } else {
            Some(InteractionResult::Fail)
        }
    }

    fn use_item(
        &self,
        host: HostSide<'_>,
        event: &mut UseItemEvent<'_>,
    ) -> Option<InteractionResult> {
        if event.hand != mod_api::Hand::Main {
            return None;
        }
        let is_server = matches!(&host, HostSide::Server(_));
        {
            let host_ref: &dyn Host = match &host {
                HostSide::Server(host) => &**host,
                HostSide::Client(host) => &**host,
            };
            let Some(_) = state_of(host_ref, event.stack) else {
                return None;
            };
            let player = host_ref.player(event.player)?;
            if !shift_down(host_ref, player) {
                return None;
            }
            if !COVERS_ENABLED {
                return Some(InteractionResult::Fail);
            }
        }
        if !is_server {
            return Some(InteractionResult::Success);
        }
        let HostSide::Server(host) = host else {
            return Some(InteractionResult::Success);
        };
        let Some(player) = host.player(event.player) else {
            return Some(InteractionResult::Fail);
        };
        let cleared = edit_held_state(host, event.player, event.hand, None);
        if cleared {
            send_action_bar(host, player, Text::translate(CLEARED_LANG, Vec::new()));
            Some(InteractionResult::Success)
        } else {
            Some(InteractionResult::Fail)
        }
    }

    fn item_name(&self, host: &dyn Host, event: &mut mod_api::ItemNameEvent<'_>) {
        let Some(state) = state_of(host, event.stack) else {
            return;
        };
        *event.name = Some(Text::translate(
            NAMED_LANG,
            vec![block_name_text(host, state)],
        ));
    }
}

/// Usado pelo `CablePart::use_item_on` ao aplicar/clonar facade num cabo.
pub fn cable_use(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    face: [i32; 3],
    player_id: u128,
    entity: BlockEntityRef,
    saved: &Compound,
    stack: &ItemStack,
    hand: mod_api::Hand,
) -> InteractionResult {
    if !COVERS_ENABLED {
        return InteractionResult::Fail;
    }
    let Some(player) = host.player(player_id) else {
        return InteractionResult::Fail;
    };
    let shift = shift_down(&*host, player);
    let item_state = state_of(&*host, stack);

    if current_facade(&*host, saved).is_some() && !shift {
        if !may_use(&*host, player, pos, face, stack) {
            return InteractionResult::Fail;
        }
        let Some(stored) = facade_at(&*host, saved, face) else {
            send_action_bar(
                host,
                player,
                Text::translate(NONE_LANG, Vec::new()),
            );
            return InteractionResult::Fail;
        };
        if !edit_held_state(host, player_id, hand, Some(stored)) {
            return InteractionResult::Fail;
        }
        let name = block_name_text(&*host, stored);
        send_action_bar(host, player, Text::translate(CLONE_LANG, vec![name]));
        return InteractionResult::Success;
    }

    let Some(facade) = item_state else {
        send_action_bar(host, player, Text::translate(EMPTY_LANG, Vec::new()));
        return InteractionResult::Fail;
    };
    if !may_use(&*host, player, pos, face, stack) {
        return InteractionResult::Fail;
    }
    if matches_all_facades(&*host, saved, facade) {
        return InteractionResult::Success;
    }
    if !set_all(host, level, entity, pos, facade) {
        return InteractionResult::Fail;
    }
    if !player.has_infinite_materials(&*host).unwrap_or(false) {
        consume_held(host, player_id, hand, stack);
    }
    InteractionResult::Success
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facade_component_roundtrips_compound() {
        let mut nbt = Compound::new();
        nbt.insert("Name".into(), Tag::String("minecraft:stone".into()));
        let tag = FACADE_STATE_COMPONENT.encode(nbt.clone());
        assert_eq!(FACADE_STATE_COMPONENT.decode(&tag), Some(nbt));
        assert_eq!(FACADE_STATE_COMPONENT.decode(&Tag::Int(1)), None);
    }

    #[test]
    fn sync_tag_marks_absent_facades_as_sentinels() {
        let mut nbt = Compound::new();
        nbt.insert("facade_up".into(), Tag::Compound(Compound::new()));
        let tag = sync_tag(&nbt);
        assert!(matches!(get_tag(&tag, "facade_up"), Some(Tag::Compound(_))));
        for direction in ["down", "north", "south", "west", "east"] {
            assert!(matches!(
                get_tag(&tag, &facade_key(direction)),
                Some(Tag::Byte(0))
            ));
        }
    }

    #[test]
    fn face_vectors_map_to_direction_keys() {
        assert_eq!(direction_for_face([0, -1, 0]), Some("down"));
        assert_eq!(direction_for_face([0, 1, 0]), Some("up"));
        assert_eq!(direction_for_face([0, 0, -1]), Some("north"));
        assert_eq!(direction_for_face([0, 0, 1]), Some("south"));
        assert_eq!(direction_for_face([-1, 0, 0]), Some("west"));
        assert_eq!(direction_for_face([1, 0, 0]), Some("east"));
        assert_eq!(direction_for_face([0, 0, 0]), None);
    }

    #[test]
    fn facade_patch_normalizes_all_faces() {
        let mut nbt = Compound::new();
        nbt.insert("Name".into(), Tag::String("minecraft:stone".into()));
        let patch = facade_patch(&nbt);
        for direction in DIRECTIONS {
            assert_eq!(
                get_tag(&patch, &facade_key(direction)),
                Some(&Tag::Compound(nbt.clone()))
            );
        }
    }
}
