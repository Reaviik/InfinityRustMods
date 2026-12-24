//! BlockEntity `cable`: configuracao de face (`face_<dir>`), conexoes e interacoes com o wrench.

use mod_api::{
    BlockEntityOnLoadEvent, BlockEntityPart, BlockEntityRef, BlockEntitySubmitEvent,
    BlockEntityTickEvent, BlockEntityTickReply, BlockEntityTicksEvent, BlockEntityUpdateTagEvent,
    BlockHit, BlockPart, BlockSignalEvent, BlockState, ClientHost, Compound, Direction, Hand, Host,
    HostBlockStates, HostSide, InteractionResult, IsSignalSourceEvent, ItemPart, LevelHost, LevelRef,
    LevelSide, LevelTicksHost, OnBlockStateChangeEvent, Registrar, RegistrationContext, ServerHost,
    Tag, Text, TooltipEvent, UpdateShapeEvent, UseItemOnEvent, ENERGY, FLUIDS,
};

use crate::config::{CableConfig, FaceConfig};
use crate::content::{self, CableTier, CableType, MOD_ID, WRENCH};

pub const BLOCK_ENTITY_PATH: &str = "cable";

pub(crate) const DIRECTIONS: [&str; 6] = ["down", "up", "north", "south", "west", "east"];
const CHANNELS: [&str; 6] = ["item", "fluid", "energy", "redstone", "gas", "entity"];
pub(crate) const OFFSETS: [[i32; 3]; 6] = [
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
    [-1, 0, 0],
    [1, 0, 0],
];
pub(crate) const OPPOSITE: [usize; 6] = [1, 0, 3, 2, 5, 4];
pub(crate) const DIRECTION_VALUES: [Direction; 6] = [
    Direction::Down,
    Direction::Up,
    Direction::North,
    Direction::South,
    Direction::West,
    Direction::East,
];
const REDSTONE_PROPERTIES: [&str; 9] = [
    "power",
    "powered",
    "triggered",
    "extended",
    "unstable",
    "open",
    "enabled",
    "crafting",
    "lit",
];

pub fn register(r: &mut dyn Registrar, _context: &RegistrationContext) {
    let blocks: Vec<String> = content::blocks()
        .into_iter()
        .map(|block| block.id)
        .collect();
    let block_names: Vec<&str> = blocks.iter().map(String::as_str).collect();
    let kind = r
        .block_entity_type(BLOCK_ENTITY_PATH)
        .blocks(&block_names)
        .build();
    r.block_entity_part(&kind, CablePart)
        .expect("native cable block entity type");
    for kind in CableType::ALL {
        for tier in CableTier::ALL {
            let item = r.item_key(&content::cable_id(kind, tier));
            r.item_part(item, CableTooltipPart { kind, tier });
        }
    }
}

pub struct CableTooltipPart {
    kind: CableType,
    tier: CableTier,
}

fn tooltip_line(key: &str, args: Vec<Text>) -> (Text, u32) {
    let mut style = mod_api::text::TextStyle::default();
    style.color = Some("gray".to_string());
    (Text::translate(key, args).with_style(style), u32::MAX)
}

fn tooltip_number(key: &str, value: impl ToString) -> (Text, u32) {
    tooltip_line(key, vec![Text::literal(value.to_string())])
}

#[mod_api::horizon_part]
impl ItemPart for CableTooltipPart {
    fn tooltip(&self, _host: &dyn ClientHost, event: &mut TooltipEvent<'_>) {
        let index = usize::from(self.tier.number() - 1);
        let ticks = CableConfig::TICKS[index];
        let hops = CableConfig::MAX_HOPS;
        match self.kind {
            CableType::Universal => {
                event
                    .lines
                    .push(tooltip_line("tooltip.infinity_nexus_cables.universal_config", Vec::new()));
            }
            CableType::Redstone => {
                event
                    .lines
                    .push(tooltip_number("tooltip.infinity_nexus_cables.redstone_ticks", ticks));
                event
                    .lines
                    .push(tooltip_number("tooltip.infinity_nexus_cables.hops", hops));
            }
            kind => {
                event
                    .lines
                    .push(tooltip_number("tooltip.infinity_nexus_cables.ticks", ticks));
                event.lines.push(tooltip_number(
                    "tooltip.infinity_nexus_cables.transfer",
                    transfer_amount(kind, index),
                ));
                event
                    .lines
                    .push(tooltip_number("tooltip.infinity_nexus_cables.operations", 1));
                event
                    .lines
                    .push(tooltip_number("tooltip.infinity_nexus_cables.hops", hops));
                if kind == CableType::Entity {
                    event.lines.push(tooltip_line(
                        "tooltip.infinity_nexus_cables.entity_size",
                        vec![
                            Text::literal(format!("{:.1}", CableConfig::max_width(index))),
                            Text::literal(format!("{:.1}", CableConfig::max_height(index))),
                        ],
                    ));
                    event.lines.push(tooltip_line(
                        "tooltip.infinity_nexus_cables.entity_categories",
                        Vec::new(),
                    ));
                }
            }
        }
    }
}

fn transfer_amount(kind: CableType, index: usize) -> u32 {
    match kind {
        CableType::Item => [8, 16, 32, 64][index],
        CableType::Fluid | CableType::Gas => [1000, 2000, 4000, 8000][index],
        CableType::Energy => [1000, 4000, 16000, 64000][index],
        CableType::Entity => [1, 2, 4, 8][index],
        CableType::Redstone | CableType::Universal => 0,
    }
}

pub struct CablePart;

#[mod_api::horizon_part]
impl BlockPart for CablePart {
    fn use_item_on(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseItemOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        if click.hand != Hand::Main {
            return None;
        }
        let stack = click.stack?;
        let state_name = host.block_state_string(event.state)?;
        let block_id = state_name.split(['[', ']']).next().unwrap_or(&state_name);
        let cable_type = cable_type_of(block_id)?;
        let level = host.level(click.dimension.key().id())?;
        let entity = host.block_entity(level, click.pos)?;
        let saved = entity.data(&*host).unwrap_or_default();
        if stack.item().id(&*host) == content::FACADE {
            return Some(crate::facade::cable_use(
                host,
                level,
                click.pos,
                click.hit.face,
                click.player,
                entity,
                &saved,
                stack,
                click.hand,
            ));
        }
        if stack.item().id(&*host) != WRENCH {
            return None;
        }
        let face = resolve_target_face(&*host, event.state, click.pos, &click.hit);
        let shift = host
            .player(click.player)
            .and_then(|player| player.entity().is_shift_key_down(&*host))
            .unwrap_or(false);

        if shift {
            return Some(shift_click(
                host, level, click.pos, face, cable_type, entity, &saved,
            ));
        }

        let direction = DIRECTIONS[face];
        let mut config = FaceConfig::from_saved(&saved, face);
        for channel in target_channels(cable_type) {
            config.toggle_channel(channel);
        }

        let mut patch = Compound::new();
        let face_key = format!("face_{direction}");
        patch.insert(face_key.as_str().into(), Tag::Compound(config.to_nbt()));
        let _ = entity.merge_data(host, patch);

        let extract_key = format!("extract_{direction}");
        let extract_value = if config.has_extract() { "true" } else { "false" };
        let _ = host.set_block_property(click.pos, &extract_key, extract_value);

        Some(InteractionResult::Success)
    }

    fn update_shape(
        &self,
        _level: &mut dyn LevelTicksHost,
        event: &mut UpdateShapeEvent,
    ) -> Option<BlockState> {
        Some(event.state)
    }

    fn block_signal(&self, level: &dyn LevelHost, event: &mut BlockSignalEvent) {
        let Some(block_id) = level.state_block(event.state) else {
            return;
        };
        let Some(cable_type) = cable_type_of(block_id) else {
            return;
        };
        if !matches!(cable_type, CableType::Redstone | CableType::Universal) {
            return;
        }
        let Some(face) = DIRECTION_VALUES.iter().position(|dir| *dir == event.face) else {
            return;
        };
        if level.state_property(event.state, DIRECTIONS[face]) != Some("true") {
            return;
        }
        if let Some(outputs) =
            crate::transport::cached_redstone_outputs(
                event.dimension.key().id(),
                [event.pos.x, event.pos.y, event.pos.z],
            )
        {
            event.signal = i32::from(outputs[face]);
            return;
        }
        let extract_key = format!("extract_{}", DIRECTIONS[face]);
        if level.state_property(event.state, &extract_key) == Some("true") {
            return;
        }
        let power = level
            .state_property(event.state, "power")
            .and_then(|value| value.parse::<i32>().ok())
            .unwrap_or(0);
        event.signal = power.clamp(0, 15);
    }

    fn is_signal_source(&self, level: &dyn LevelHost, event: &mut IsSignalSourceEvent) {
        let Some(block_id) = level.state_block(event.state) else {
            return;
        };
        if matches!(
            cable_type_of(block_id),
            Some(CableType::Redstone | CableType::Universal)
        ) {
            event.source = true;
        }
    }

    fn on_block_state_change(&self, level: LevelSide, event: &mut OnBlockStateChangeEvent) {
        if event.predicted {
            return;
        }
        let LevelSide::Server(level) = level else {
            return;
        };
        let Some(old_id) = level.state_block(event.old) else {
            return;
        };
        let old_block = old_id.split(['[', ']']).next().unwrap_or(old_id);
        if cable_type_of(old_block).is_none() {
            return;
        }
        let same_block = level
            .state_block(event.new)
            .map(|id| id.split(['[', ']']).next().unwrap_or(id) == old_block)
            .unwrap_or(false);
        if same_block {
            return;
        }
        crate::transport::clear_runtime(
            event.dimension.key().id(),
            [event.pos.x, event.pos.y, event.pos.z],
        );
    }
}

#[mod_api::horizon_part]
impl BlockEntityPart for CablePart {
    fn block_entity_ticks(&self, _host: &dyn Host, event: &mut BlockEntityTicksEvent<'_>) {
        event.ticks = true;
    }

    fn block_entity_tick(
        &self,
        host: &mut dyn ServerHost,
        event: &mut BlockEntityTickEvent<'_>,
    ) {
        *event.reply = BlockEntityTickReply::Unchanged;
        let dimension = host.dimension();
        let Some(level) = host.level(dimension) else {
            return;
        };
        let Some(state) = level.block_state(&*host, event.pos) else {
            return;
        };
        let Some(block_id) = state_block_id(&*host, state) else {
            return;
        };
        let Some(cable_type) = cable_type_of(&block_id) else {
            return;
        };
        let saved = host
            .block_entity(level, event.pos)
            .and_then(|entity| entity.data(&*host))
            .unwrap_or_else(|| event.entity.nbt.clone());
        let desired = compute_desired_state(host, level, event.pos, state, cable_type, &saved);
        if desired != state {
            for (key, value) in collect_property_changes(&*host, state, desired) {
                let _ = host.set_block_property(event.pos, &key, &value);
            }
        }
        crate::transport::tick_transport(host, level, event.pos, cable_type, &saved);
    }

    fn block_entity_update_tag(
        &self,
        event: &mut BlockEntityUpdateTagEvent<'_>,
    ) -> Option<Compound> {
        let mut tag = crate::facade::sync_tag(&event.entity.nbt);
        for direction in DIRECTIONS {
            let key = format!("face_{direction}");
            if tag.get(&key.as_str().into()).is_none() {
                tag.insert(key.as_str().into(), Tag::Byte(0));
            }
        }
        Some(tag)
    }

    fn block_entity_on_load(&self, host: HostSide<'_>, event: &mut BlockEntityOnLoadEvent) {
        if let HostSide::Server(host) = host {
            crate::facade::publish_from_saved(host, event.level, event.entity, event.pos);
        }
    }

    fn block_entity_submit(&self, host: &dyn ClientHost, event: &mut BlockEntitySubmitEvent<'_>) {
        let Some(facade_state) = crate::facade::current_facade(host, &event.entity.nbt) else {
            return;
        };
        let metadata = host.block_states();
        let mut properties: Vec<(String, String)> = Vec::new();
        if facade_state
            .visit_properties(&metadata, |key, value| {
                properties.push((key.to_string(), value.to_string()));
            })
            .is_err()
        {
            return;
        }
        let refs: Vec<(&str, &str)> = properties
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let _ = event.draw.block(facade_state.block(), &refs);
    }
}

fn shift_click(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    face: usize,
    cable_type: CableType,
    entity: BlockEntityRef,
    saved: &Compound,
) -> InteractionResult {
    let direction = DIRECTIONS[face];
    let Some(state) = level.block_state(&*host, pos) else {
        return InteractionResult::Success;
    };
    let connected = state_property(&*host, state, direction).as_deref() == Some("true");
    let bit = 1i32 << face;
    let mut forced = int_field(saved, "forced_connections");
    let mut disabled = int_field(saved, "disabled_connections");
    let neighbor_pos = offset(pos, OFFSETS[face]);
    let neighbor_state = level.block_state(&*host, neighbor_pos);
    let neighbor_type = neighbor_state
        .and_then(|state| state_block_id(&*host, state))
        .and_then(|id| cable_type_of(&id));

    if connected {
        disabled |= bit;
        forced &= !bit;
        write_connection_bits(host, entity, forced, disabled);
        let _ = host.set_block_property(pos, direction, "false");
        let extract_key = format!("extract_{direction}");
        let _ = host.set_block_property(pos, &extract_key, "false");
        if neighbor_type.is_some() {
            set_neighbor_connection_bits(host, level, neighbor_pos, OPPOSITE[face], true);
        }
    } else {
        let target_cable =
            matches!(neighbor_type, Some(kind) if can_connect_types(cable_type, kind));
        if !target_cable
            && !has_manual_target(host, level, neighbor_pos, OPPOSITE[face], cable_type)
        {
            return InteractionResult::Success;
        }
        forced |= bit;
        disabled &= !bit;
        write_connection_bits(host, entity, forced, disabled);
        let _ = host.set_block_property(pos, direction, "true");
        let extract_key = format!("extract_{direction}");
        let config = FaceConfig::from_saved(saved, face);
        let extract_value = if config.has_extract() { "true" } else { "false" };
        let _ = host.set_block_property(pos, &extract_key, extract_value);
        if neighbor_type.is_some() {
            set_neighbor_connection_bits(host, level, neighbor_pos, OPPOSITE[face], false);
        }
    }
    InteractionResult::Success
}

fn write_connection_bits(
    host: &mut dyn ServerHost,
    entity: BlockEntityRef,
    forced: i32,
    disabled: i32,
) {
    let mut patch = Compound::new();
    patch.insert("forced_connections".into(), Tag::Int(forced));
    patch.insert("disabled_connections".into(), Tag::Int(disabled));
    let _ = entity.merge_data(host, patch);
}

fn set_neighbor_connection_bits(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    face: usize,
    disable: bool,
) {
    let Some(entity) = host.block_entity(level, pos) else {
        return;
    };
    let Some(data) = entity.data(&*host) else {
        return;
    };
    let mut forced = int_field(&data, "forced_connections");
    let mut disabled = int_field(&data, "disabled_connections");
    let bit = 1i32 << face;
    if disable {
        disabled |= bit;
        forced &= !bit;
    } else {
        disabled &= !bit;
    }
    write_connection_bits(host, entity, forced, disabled);
}

fn compute_desired_state(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    state: BlockState,
    cable_type: CableType,
    saved: &Compound,
) -> BlockState {
    let forced = int_field(saved, "forced_connections");
    let disabled = int_field(saved, "disabled_connections");
    let faces: [FaceConfig; 6] = std::array::from_fn(|face| FaceConfig::from_saved(saved, face));
    let mut new_state = state;
    for face in 0..6 {
        let direction = DIRECTIONS[face];
        let neighbor_pos = offset(pos, OFFSETS[face]);
        let neighbor = level.block_state(&*host, neighbor_pos);
        let connected = face_connected(
            host,
            level,
            neighbor,
            neighbor_pos,
            face,
            cable_type,
            &faces[face],
            forced,
            disabled,
        );
        let metadata = host.block_states();
        let connected_value = if connected { "true" } else { "false" };
        if let Ok(updated) = new_state.with(&metadata, direction, connected_value) {
            new_state = updated;
        }
        let extract = connected && faces[face].has_extract();
        let extract_key = format!("extract_{direction}");
        let extract_value = if extract { "true" } else { "false" };
        if let Ok(updated) = new_state.with(&metadata, &extract_key, extract_value) {
            new_state = updated;
        }
    }
    new_state
}

#[allow(clippy::too_many_arguments)]
fn face_connected(
    host: &mut dyn ServerHost,
    level: LevelRef,
    neighbor: Option<BlockState>,
    neighbor_pos: [i32; 3],
    face: usize,
    cable_type: CableType,
    config: &FaceConfig,
    forced: i32,
    disabled: i32,
) -> bool {
    let Some(neighbor) = neighbor else {
        return false;
    };
    let Some(neighbor_id) = state_block_id(&*host, neighbor) else {
        return false;
    };
    let air = is_air(&neighbor_id);
    let neighbor_type = cable_type_of(&neighbor_id);
    let compatible = matches!(neighbor_type, Some(kind) if can_connect_types(cable_type, kind));
    let mut matches =
        compatible && !neighbor_face_disabled(&*host, level, neighbor_pos, OPPOSITE[face]);
    let opposite = DIRECTION_VALUES[OPPOSITE[face]];
    let neighbor_has_block_entity = host.block_entity(level, neighbor_pos).is_some();

    match cable_type {
        CableType::Item | CableType::Fluid | CableType::Energy => {
            if !matches && !air {
                matches =
                    neighbor_has_connection_capability(host, level, neighbor_pos, opposite, cable_type);
            }
        }
        CableType::Redstone => {
            if !matches
                && !air
                && (is_redstone_connectable(&*host, neighbor, neighbor_has_block_entity)
                    || level
                        .signal(&*host, neighbor_pos, DIRECTION_VALUES[face])
                        .unwrap_or(0)
                        > 0)
            {
                matches = true;
            }
        }
        CableType::Universal => {
            if !matches
                && !air
                && (neighbor_has_connection_capability(host, level, neighbor_pos, opposite, cable_type)
                    || is_redstone_connectable(&*host, neighbor, neighbor_has_block_entity)
                    || level
                        .signal(&*host, neighbor_pos, DIRECTION_VALUES[face])
                        .unwrap_or(0)
                        > 0)
            {
                matches = true;
            }
        }
        _ => {}
    }

    let bit = 1i32 << face;
    if config.is_disabled() || (disabled & bit) != 0 {
        matches = false;
    } else if (forced & bit) != 0 {
        let type_compatible = match neighbor_type {
            Some(kind) => can_connect_types(cable_type, kind),
            None => true,
        };
        matches = type_compatible
            && (!air || matches!(cable_type, CableType::Entity | CableType::Universal));
    }
    matches
}

fn neighbor_has_connection_capability(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    opposite: Direction,
    cable_type: CableType,
) -> bool {
    let has_item = level.has_item_capability(&*host, pos, Some(opposite)) == Some(true)
        || level
            .block_state(&*host, pos)
            .and_then(|state| state_block_id(&*host, state))
            .is_some_and(|id| crate::beehive::is_beehive(&id));
    match cable_type {
        CableType::Item => has_item,
        CableType::Fluid => level.capability(host, &FLUIDS, pos, Some(opposite)).is_some(),
        CableType::Energy => level.capability(host, &ENERGY, pos, Some(opposite)).is_some(),
        CableType::Universal => {
            has_item
                || level.capability(host, &FLUIDS, pos, Some(opposite)).is_some()
                || level.capability(host, &ENERGY, pos, Some(opposite)).is_some()
        }
        _ => false,
    }
}

fn neighbor_face_disabled(
    host: &dyn Host,
    level: LevelRef,
    neighbor_pos: [i32; 3],
    face: usize,
) -> bool {
    let Some(entity) = host.block_entity(level, neighbor_pos) else {
        return false;
    };
    let Some(data) = entity.data(host) else {
        return false;
    };
    FaceConfig::from_saved(&data, face).is_disabled()
}

fn is_redstone_connectable(host: &dyn Host, state: BlockState, has_block_entity: bool) -> bool {
    if state_block_id(host, state)
        .as_deref()
        .and_then(cable_type_of)
        .is_some()
    {
        return false;
    }
    let metadata = host.block_states();
    REDSTONE_PROPERTIES.iter().any(|key| {
        if state.property(&metadata, key).ok().flatten().is_none() {
            return false;
        }
        !(*key == "lit" && has_block_entity)
    })
}

fn has_manual_target(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    opposite_face: usize,
    cable_type: CableType,
) -> bool {
    let Some(state) = level.block_state(&*host, pos) else {
        return false;
    };
    let block_id = state_block_id(&*host, state).unwrap_or_default();
    let air = is_air(&block_id);
    if air && matches!(cable_type, CableType::Entity | CableType::Universal) {
        return true;
    }
    let opposite = DIRECTION_VALUES[opposite_face];
    if neighbor_has_connection_capability(host, level, pos, opposite, cable_type) {
        return true;
    }
    !air && matches!(cable_type, CableType::Redstone | CableType::Universal)
}

fn collect_property_changes(
    host: &dyn Host,
    state: BlockState,
    desired: BlockState,
) -> Vec<(String, String)> {
    let mut changes = Vec::new();
    let metadata = host.block_states();
    for direction in DIRECTIONS {
        let extract_key = format!("extract_{direction}");
        for key in [direction.to_string(), extract_key] {
            let old = state
                .property(&metadata, &key)
                .ok()
                .flatten()
                .map(str::to_string);
            let new = desired
                .property(&metadata, &key)
                .ok()
                .flatten()
                .map(str::to_string);
            if old != new
                && let Some(value) = new
            {
                changes.push((key, value));
            }
        }
    }
    changes
}

fn arm_face(hit: &BlockHit, pos: [i32; 3]) -> Option<usize> {
    let dx = hit.point[0] - pos[0] as f64 - 0.5;
    let dy = hit.point[1] - pos[1] as f64 - 0.5;
    let dz = hit.point[2] - pos[2] as f64 - 0.5;
    let adx = dx.abs();
    let ady = dy.abs();
    let adz = dz.abs();

    if adx > 0.19 && adx >= ady && adx >= adz {
        Some(if dx > 0.0 { 5 } else { 4 })
    } else if ady > 0.19 && ady >= adx && ady >= adz {
        Some(if dy > 0.0 { 1 } else { 0 })
    } else if adz > 0.19 {
        Some(if dz > 0.0 { 3 } else { 2 })
    } else {
        None
    }
}

fn resolve_target_face(host: &dyn Host, state: BlockState, pos: [i32; 3], hit: &BlockHit) -> usize {
    if let Some(face) = arm_face(hit, pos)
        && state_property(host, state, DIRECTIONS[face]).as_deref() == Some("true")
    {
        return face;
    }
    face_index(hit.face)
}

pub(crate) fn resolve_connected_face(
    host: &dyn Host,
    state: BlockState,
    pos: [i32; 3],
    hit: &BlockHit,
) -> Option<usize> {
    if let Some(face) = arm_face(hit, pos)
        && state_property(host, state, DIRECTIONS[face]).as_deref() == Some("true")
    {
        return Some(face);
    }
    let hit_face = face_index(hit.face);
    if state_property(host, state, DIRECTIONS[hit_face]).as_deref() == Some("true") {
        Some(hit_face)
    } else {
        None
    }
}

pub(crate) fn face_index(face: [i32; 3]) -> usize {
    match face {
        [0, -1, 0] => 0,
        [0, 1, 0] => 1,
        [0, 0, -1] => 2,
        [0, 0, 1] => 3,
        [-1, 0, 0] => 4,
        [1, 0, 0] => 5,
        _ => 1,
    }
}

pub(crate) fn offset(pos: [i32; 3], offset: [i32; 3]) -> [i32; 3] {
    [pos[0] + offset[0], pos[1] + offset[1], pos[2] + offset[2]]
}

pub(crate) fn state_block_id(host: &dyn Host, state: BlockState) -> Option<String> {
    host.block_state_string(state)
        .map(|name| name.split(['[', ']']).next().unwrap_or(&name).to_string())
}

pub(crate) fn state_property(host: &dyn Host, state: BlockState, key: &str) -> Option<String> {
    let metadata = host.block_states();
    state
        .property(&metadata, key)
        .ok()
        .flatten()
        .map(str::to_string)
}

pub(crate) fn is_air(block_id: &str) -> bool {
    matches!(
        block_id,
        "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
    )
}

fn can_connect_types(a: CableType, b: CableType) -> bool {
    a == b
}

pub(crate) fn cable_type_of(block_id: &str) -> Option<CableType> {
    CableType::ALL.into_iter().find(|cable_type| {
        block_id.starts_with(&format!("{MOD_ID}:cable_{}_t", cable_type.name()))
    })
}

pub(crate) fn cable_tier_of(block_id: &str) -> Option<CableTier> {
    CableTier::ALL
        .into_iter()
        .find(|tier| block_id.ends_with(&format!("_t{}", tier.number())))
}

pub(crate) fn field<'a>(compound: &'a Compound, name: &str) -> Option<&'a Tag> {
    compound
        .iter()
        .find(|(key, _)| key.to_string_lossy() == name)
        .map(|(_, value)| value)
}

pub(crate) fn int_field(compound: &Compound, name: &str) -> i32 {
    match field(compound, name) {
        Some(Tag::Int(value)) => *value,
        Some(Tag::Short(value)) => *value as i32,
        Some(Tag::Byte(value)) => *value as i32,
        _ => 0,
    }
}

fn target_channels(cable_type: CableType) -> &'static [&'static str] {
    match cable_type {
        CableType::Item => &["item"],
        CableType::Fluid => &["fluid"],
        CableType::Energy => &["energy"],
        CableType::Redstone => &["redstone"],
        CableType::Gas => &["gas"],
        CableType::Entity => &["entity"],
        CableType::Universal => &CHANNELS,
    }
}


