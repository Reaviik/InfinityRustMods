//! Transporte de recursos pela rede de cabos.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex};

use mod_api::{
    Capability, CapabilityKey, Compound, ENERGY, EnergyHandler, EntityRef, FLUIDS,
    FluidResource, Host, HostTransaction, ITEMS, ItemResource, LevelRef, ResourceHandler,
    ServerHost, NeighbourUpdate, Transaction,
};

use crate::cable::{
    DIRECTIONS, DIRECTION_VALUES, OFFSETS, OPPOSITE, cable_tier_of, cable_type_of, is_air, offset,
    state_block_id, state_property,
};
use crate::config::{
    CableConfig, ChannelMode, Distribution, ENTITY_CATEGORY_ITEM, ENTITY_CATEGORY_MOB,
    ENTITY_CATEGORY_PLAYER, ENTITY_CATEGORY_XP, FaceConfig, RedstoneChannel, SignalMode,
    Transform, slot_mask,
};
use crate::content::{CableTier, CableType};

const MAX_HOPS: usize = CableConfig::MAX_HOPS;

#[derive(Clone, Copy)]
enum Channel {
    Item,
    Fluid,
    Energy,
    Redstone,
    Entity,
}

impl Channel {
    fn index(self) -> usize {
        match self {
            Channel::Item => 0,
            Channel::Fluid => 1,
            Channel::Energy => 2,
            Channel::Redstone => 3,
            Channel::Entity => 4,
        }
    }

    fn cable_type(self) -> CableType {
        match self {
            Channel::Item => CableType::Item,
            Channel::Fluid => CableType::Fluid,
            Channel::Energy => CableType::Energy,
            Channel::Redstone => CableType::Redstone,
            Channel::Entity => CableType::Entity,
        }
    }

    fn ticks(self, tier: CableTier) -> u32 {
        CableConfig::TICKS[tier_index(tier)] as u32
    }

    fn amount(self, tier: CableTier) -> u32 {
        let index = tier_index(tier);
        match self {
            Channel::Item => [8, 16, 32, 64][index],
            Channel::Fluid => [1000, 2000, 4000, 8000][index],
            Channel::Energy => [1000, 4000, 16000, 64000][index],
            Channel::Redstone => 0,
            Channel::Entity => [1, 2, 4, 8][index],
        }
    }

    fn enabled(self, config: &FaceConfig) -> bool {
        match self {
            Channel::Item => config.item.enabled,
            Channel::Fluid => config.fluid.enabled,
            Channel::Energy => config.energy.enabled,
            Channel::Redstone => config.redstone.enabled,
            Channel::Entity => config.entity.enabled,
        }
    }

    fn mode(self, config: &FaceConfig) -> ChannelMode {
        match self {
            Channel::Item => config.item.mode,
            Channel::Fluid => config.fluid.mode,
            Channel::Energy => config.energy.mode,
            Channel::Redstone => config.redstone.mode,
            Channel::Entity => config.entity.mode,
        }
    }

    fn distribution(self, config: &FaceConfig) -> Distribution {
        match self {
            Channel::Item => config.item.dist,
            Channel::Fluid => config.fluid.dist,
            Channel::Energy => config.energy.dist,
            Channel::Redstone => Distribution::Nearest,
            Channel::Entity => config.entity.dist,
        }
    }

    fn signal(self, config: &FaceConfig) -> SignalMode {
        match self {
            Channel::Item => config.item.signal,
            Channel::Fluid => config.fluid.signal,
            Channel::Energy => config.energy.signal,
            Channel::Redstone => SignalMode::Ignored,
            Channel::Entity => config.entity.signal,
        }
    }

    fn max_amount(self, config: &FaceConfig) -> u32 {
        let value = match self {
            Channel::Item => config.item.max_amount,
            Channel::Fluid => config.fluid.max_amount,
            Channel::Energy => config.energy.max_amount,
            Channel::Redstone => config.redstone.max_amount,
            Channel::Entity => config.entity.max_amount,
        };
        value.max(0) as u32
    }

    fn keep_here(self, config: &FaceConfig) -> u32 {
        let value = match self {
            Channel::Item => config.item.keep_here,
            Channel::Fluid => config.fluid.keep_here,
            Channel::Energy => 0,
            Channel::Redstone => 0,
            Channel::Entity => config.entity.keep_here,
        };
        value.max(0) as u32
    }

    fn keep_amount(self, config: &FaceConfig) -> u32 {
        let value = match self {
            Channel::Item => config.item.keep_amount,
            Channel::Fluid => config.fluid.keep_amount,
            Channel::Energy => 0,
            Channel::Redstone => 0,
            Channel::Entity => config.entity.keep_amount,
        };
        value.max(0) as u32
    }

    fn slots(self, config: &FaceConfig) -> &str {
        match self {
            Channel::Item => &config.item.slots,
            Channel::Fluid => &config.fluid.slots,
            Channel::Energy | Channel::Redstone | Channel::Entity => "",
        }
    }
}

fn tier_index(tier: CableTier) -> usize {
    match tier {
        CableTier::T1 => 0,
        CableTier::T2 => 1,
        CableTier::T3 => 2,
        CableTier::T4 => 3,
    }
}

#[derive(Clone, Copy, Default)]
struct SleepState {
    failures: u8,
    ready_at: i64,
}

#[derive(Clone, Copy)]
struct RedstoneFaceRuntime {
    initialized: bool,
    last_active: bool,
    flip: bool,
    last_result: i8,
    pulse_until: i64,
    output: u8,
}

impl Default for RedstoneFaceRuntime {
    fn default() -> Self {
        Self {
            initialized: false,
            last_active: false,
            flip: false,
            last_result: -1,
            pulse_until: 0,
            output: 0,
        }
    }
}

#[derive(Clone)]
struct CableRuntime {
    timers: [u32; 6],
    round_robin: [[u32; 6]; 6],
    sleep: [[SleepState; 6]; 6],
    redstone: [RedstoneFaceRuntime; 6],
    redstone_timer: u32,
    redstone_refresh: i64,
}

impl Default for CableRuntime {
    fn default() -> Self {
        Self {
            timers: [0; 6],
            round_robin: [[0; 6]; 6],
            sleep: [[SleepState::default(); 6]; 6],
            redstone: [RedstoneFaceRuntime::default(); 6],
            redstone_timer: 0,
            redstone_refresh: 0,
        }
    }
}

fn runtime_redstone_outputs(runtime: &CableRuntime) -> [u8; 6] {
    std::array::from_fn(|face| runtime.redstone[face].output)
}

type RuntimeKey = (&'static str, [i32; 3]);

static RUNTIMES: LazyLock<Mutex<HashMap<RuntimeKey, CableRuntime>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static REDSTONE_OUTPUTS: LazyLock<Mutex<HashMap<RuntimeKey, [u8; 6]>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn store_redstone_outputs(dimension: &'static str, pos: [i32; 3], outputs: [u8; 6]) {
    let mut cache = REDSTONE_OUTPUTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cache.insert((dimension, pos), outputs);
}

pub(crate) fn cached_redstone_outputs(dimension: &'static str, pos: [i32; 3]) -> Option<[u8; 6]> {
    let cache = REDSTONE_OUTPUTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cache.get(&(dimension, pos)).copied()
}

pub(crate) fn clear_runtime(dimension: &'static str, pos: [i32; 3]) {
    if let Ok(mut runtimes) = RUNTIMES.lock() {
        runtimes.remove(&(dimension, pos));
    }
    if let Ok(mut outputs) = REDSTONE_OUTPUTS.lock() {
        outputs.remove(&(dimension, pos));
    }
}

pub(crate) fn clear_dimension(dimension: &str) {
    if let Ok(mut runtimes) = RUNTIMES.lock() {
        runtimes.retain(|(key, _), _| *key != dimension);
    }
    if let Ok(mut outputs) = REDSTONE_OUTPUTS.lock() {
        outputs.retain(|(key, _), _| *key != dimension);
    }
}

pub(crate) fn clear_chunk(dimension: &str, chunk: [i32; 2]) {
    let in_chunk = |pos: &[i32; 3]| (pos[0] >> 4) == chunk[0] && (pos[2] >> 4) == chunk[1];
    if let Ok(mut runtimes) = RUNTIMES.lock() {
        runtimes.retain(|(key, pos), _| !(*key == dimension && in_chunk(pos)));
    }
    if let Ok(mut outputs) = REDSTONE_OUTPUTS.lock() {
        outputs.retain(|(key, pos), _| !(*key == dimension && in_chunk(pos)));
    }
}

fn apply_redstone_transform(
    channel: &RedstoneChannel,
    signal: i32,
    state: &mut RedstoneFaceRuntime,
    now: i64,
) -> u8 {
    let result = channel.filter_signal(signal).clamp(0, 15);
    let active = result > 0;
    if !state.initialized {
        state.initialized = true;
        state.last_active = active;
    }
    let output = match channel.transform {
        Transform::Direct => result,
        Transform::Negate => {
            if active {
                0
            } else {
                15
            }
        }
        Transform::Pulse => {
            if state.last_result >= 0 && result != state.last_result as i32 && result > 0 {
                state.pulse_until = now.saturating_add(1);
            }
            state.last_result = result as i8;
            if now >= state.pulse_until {
                state.pulse_until = 0;
            }
            if now < state.pulse_until {
                result
            } else {
                0
            }
        }
        Transform::Flip => {
            if active != state.last_active {
                state.flip = !state.flip;
            }
            if state.flip {
                15
            } else {
                0
            }
        }
    };
    state.last_active = active;
    state.output = output.clamp(0, 15) as u8;
    state.output
}

fn runtime_key(level: LevelRef, pos: [i32; 3]) -> RuntimeKey {
    (level.dimension_id(), pos)
}

fn with_runtime<T>(
    _host: &dyn Host,
    level: LevelRef,
    pos: [i32; 3],
    action: impl FnOnce(&mut CableRuntime) -> T,
) -> T {
    let key = runtime_key(level, pos);
    let mut runtimes = RUNTIMES.lock().unwrap_or_else(|error| error.into_inner());
    let runtime = runtimes.entry(key).or_default();
    action(runtime)
}

fn channel_due(
    host: &dyn Host,
    level: LevelRef,
    pos: [i32; 3],
    channel: Channel,
    tier: CableTier,
) -> bool {
    let interval = channel.ticks(tier).max(1);
    with_runtime(host, level, pos, |runtime| {
        let timer = &mut runtime.timers[channel.index()];
        *timer += 1;
        if *timer >= interval {
            *timer = 0;
            true
        } else {
            false
        }
    })
}

fn is_transfer_sleeping(
    host: &dyn Host,
    level: LevelRef,
    pos: [i32; 3],
    face: usize,
    channel: Channel,
    game_time: i64,
) -> bool {
    with_runtime(host, level, pos, |runtime| {
        let state = runtime.sleep[face][channel.index()];
        state.ready_at > game_time
    })
}

fn record_transfer_result(
    host: &dyn Host,
    level: LevelRef,
    pos: [i32; 3],
    face: usize,
    channel: Channel,
    game_time: i64,
    moved: u32,
) {
    with_runtime(host, level, pos, |runtime| {
        if moved > 0 {
            runtime.sleep[face][channel.index()] = SleepState::default();
            return;
        }
        let state = &mut runtime.sleep[face][channel.index()];
        state.failures = (state.failures + 1).min(4);
        let shift = (state.failures.saturating_sub(1)).min(3) as i64;
        state.ready_at = game_time + 5i64.saturating_mul(1i64 << shift).min(40);
    });
}

fn next_round_robin(
    host: &dyn Host,
    level: LevelRef,
    pos: [i32; 3],
    face: usize,
    channel: Channel,
    size: usize,
) -> usize {
    if size == 0 {
        return 0;
    }
    with_runtime(host, level, pos, |runtime| {
        let cursor = &mut runtime.round_robin[face][channel.index()];
        let index = (*cursor as usize) % size;
        *cursor = ((index + 1) % size) as u32;
        index
    })
}

struct ResourceEndpoint<R: Clone> {
    target: [i32; 3],
    cable_pos: [i32; 3],
    face: usize,
    handler: Capability<dyn ResourceHandler<R>>,
    distance: usize,
    config: FaceConfig,
    cauldron: bool,
}

struct EnergyEndpoint {
    target: [i32; 3],
    cable_pos: [i32; 3],
    face: usize,
    handler: Capability<dyn EnergyHandler>,
    distance: usize,
    config: FaceConfig,
}

struct EntityEndpoint {
    target: [i32; 3],
    cable_pos: [i32; 3],
    face: usize,
    config: FaceConfig,
    tier: CableTier,
    distance: usize,
}

trait ResourceRule<R: Clone> {
    fn allows(&self, host: &dyn Host, config: &FaceConfig, resource: &R) -> bool;
    fn cauldron_allows(&self, _host: &dyn Host, _resource: &R) -> bool {
        true
    }
}

struct ItemRule;
struct FluidRule;

impl ResourceRule<ItemResource> for ItemRule {
    fn allows(&self, host: &dyn Host, config: &FaceConfig, resource: &ItemResource) -> bool {
        config.item.filter.allows(host, resource)
    }
}

impl ResourceRule<FluidResource> for FluidRule {
    fn allows(&self, host: &dyn Host, config: &FaceConfig, resource: &FluidResource) -> bool {
        config.fluid.filter.allows(host, resource)
    }

    fn cauldron_allows(&self, host: &dyn Host, resource: &FluidResource) -> bool {
        let Some(key) = resource.to_stack(1).key() else {
            return false;
        };
        #[cfg(test)]
        let id = mod_api::__private::fluid_identity_name(mod_api::FluidIdentity::Resolved(key));
        #[cfg(not(test))]
        let id = key.id(host);
        host.fluid_bucket(&id).is_some()
    }
}

fn is_cauldron_id(id: &str) -> bool {
    matches!(
        id,
        "minecraft:cauldron"
            | "minecraft:water_cauldron"
            | "minecraft:lava_cauldron"
            | "minecraft:powder_snow_cauldron"
    )
}

const TRANSFER_CHANNELS: [Channel; 4] = [
    Channel::Item,
    Channel::Fluid,
    Channel::Energy,
    Channel::Entity,
];

fn face_has_extract(config: &FaceConfig, channel: Channel) -> bool {
    channel.enabled(config) && channel.mode(config) == ChannelMode::Extract
}

pub(crate) fn tick_transport(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    cable_type: CableType,
    saved: &Compound,
) {
    match cable_type {
        CableType::Item => tick_channels(host, level, pos, saved, &[Channel::Item]),
        CableType::Fluid => tick_channels(host, level, pos, saved, &[Channel::Fluid]),
        CableType::Energy => tick_channels(host, level, pos, saved, &[Channel::Energy]),
        CableType::Redstone => tick_redstone(host, level, pos, cable_type, saved),
        CableType::Entity => tick_channels(host, level, pos, saved, &[Channel::Entity]),
        CableType::Universal => {
            tick_redstone(host, level, pos, cable_type, saved);
            tick_channels(host, level, pos, saved, &TRANSFER_CHANNELS);
        }
        _ => {}
    }
}

fn tick_channels(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    saved: &Compound,
    channels: &[Channel],
) {
    let faces: [FaceConfig; 6] = std::array::from_fn(|face| FaceConfig::from_saved(saved, face));
    let transfer_extract = faces.iter().any(|config| {
        TRANSFER_CHANNELS
            .iter()
            .any(|channel| face_has_extract(config, *channel))
            || (config.gas.enabled && config.gas.mode == ChannelMode::Extract)
    });
    if !transfer_extract {
        with_runtime(&*host, level, pos, |runtime| {
            for channel in TRANSFER_CHANNELS {
                runtime.timers[channel.index()] = 0;
            }
        });
        return;
    }
    let Some(state) = level.block_state(&*host, pos) else {
        return;
    };
    let Some(block_id) = state_block_id(&*host, state) else {
        return;
    };
    let Some(tier) = cable_tier_of(&block_id) else {
        return;
    };
    for &channel in channels {
        if !channel_due(&*host, level, pos, channel, tier) {
            continue;
        }
        if !faces.iter().any(|config| face_has_extract(config, channel)) {
            continue;
        }
        match channel {
            Channel::Item => {
                run_resource_network(host, level, pos, saved, channel, &ITEMS, &ItemRule)
            }
            Channel::Fluid => {
                run_resource_network(host, level, pos, saved, channel, &FLUIDS, &FluidRule)
            }
            Channel::Energy => run_energy_network(host, level, pos, saved, channel),
            Channel::Entity => run_entity_network(host, level, pos, saved),
            Channel::Redstone => {}
        }
    }
}

fn network_limit(current: u32, channel: Channel, tier: CableTier) -> u32 {
    current.min(channel.amount(tier))
}

fn node_supports_channel(node_type: CableType, channel: CableType) -> bool {
    node_type == channel || node_type == CableType::Universal
}

fn cable_saved_at(
    host: &mut dyn ServerHost,
    level: LevelRef,
    cable_pos: [i32; 3],
    extractor_pos: [i32; 3],
    extractor_saved: &Compound,
) -> Compound {
    if cable_pos == extractor_pos {
        extractor_saved.clone()
    } else {
        host.block_entity(level, cable_pos)
            .and_then(|entity| entity.data(&*host))
            .unwrap_or_default()
    }
}

fn publish_redstone_outputs(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    outputs: [u8; 6],
) {
    let Some(state) = level.block_state(&*host, pos) else {
        return;
    };
    let Some(block_id) = state_block_id(&*host, state) else {
        return;
    };
    if !matches!(cable_type_of(&block_id), Some(CableType::Redstone | CableType::Universal)) {
        return;
    }

    let dimension = level.dimension_id();
    let previous = cached_redstone_outputs(dimension, pos).unwrap_or([0; 6]);
    let power = outputs.iter().copied().max().unwrap_or(0);
    let power_value = power.to_string();
    let mut changed = previous != outputs;
    if state_property(&*host, state, "power").as_deref() != Some(power_value.as_str()) {
        let _ = host.set_block_property(pos, "power", &power_value);
        changed = true;
    }

    store_redstone_outputs(dimension, pos, outputs);

    if changed
        && let Some(updated) = level.block_state(&*host, pos)
    {
        let _ = level.update_neighbors(&mut *host, pos, updated, NeighbourUpdate::Neighbours);
    }
}

fn tick_redstone(
    host: &mut dyn ServerHost,
    level: LevelRef,
    root: [i32; 3],
    root_type: CableType,
    root_saved: &Compound,
) {
    if !matches!(root_type, CableType::Redstone | CableType::Universal) {
        return;
    }
    let Some(root_state) = level.block_state(&*host, root) else {
        return;
    };
    let Some(root_id) = state_block_id(&*host, root_state) else {
        return;
    };
    let Some(tier) = cable_tier_of(&root_id) else {
        return;
    };
    let now = level.game_time(&*host).unwrap_or(0);

    let (expired_outputs, pulse_expired) = with_runtime(&*host, level, root, |runtime| {
        let mut changed = false;
        for state in &mut runtime.redstone {
            if state.pulse_until != 0 && now >= state.pulse_until {
                state.pulse_until = 0;
                if state.output != 0 {
                    state.output = 0;
                    changed = true;
                }
            }
        }
        (runtime_redstone_outputs(runtime), changed)
    });
    if pulse_expired {
        publish_redstone_outputs(host, level, root, expired_outputs);
    }

    let interval = CableConfig::TICKS[tier_index(tier)].max(1) as u32;
    let due = with_runtime(&*host, level, root, |runtime| {
        if runtime.redstone_refresh != 0 && now >= runtime.redstone_refresh {
            runtime.redstone_refresh = 0;
            return true;
        }
        runtime.redstone_timer += 1;
        if runtime.redstone_timer >= interval {
            runtime.redstone_timer = 0;
            true
        } else {
            false
        }
    });
    if !due {
        return;
    }

    let mut queue = VecDeque::from([(root, 0usize)]);
    let mut visited = HashSet::from([root]);
    let mut members: Vec<([i32; 3], Compound)> = Vec::new();
    let mut max_signal = 0i32;

    while let Some((cable_pos, distance)) = queue.pop_front() {
        let Some(cable_state) = level.block_state(&*host, cable_pos) else {
            continue;
        };
        let Some(cable_id) = state_block_id(&*host, cable_state) else {
            continue;
        };
        let Some(node_type) = cable_type_of(&cable_id) else {
            continue;
        };
        if node_type != root_type {
            continue;
        }
        let cable_saved = cable_saved_at(host, level, cable_pos, root, root_saved);
        members.push((cable_pos, cable_saved.clone()));

        for face in 0..6 {
            let direction = DIRECTIONS[face];
            if state_property(&*host, cable_state, direction).as_deref() != Some("true") {
                continue;
            }
            let neighbor_pos = offset(cable_pos, OFFSETS[face]);
            let Some(neighbor_state) = level.block_state(&*host, neighbor_pos) else {
                continue;
            };
            let Some(neighbor_id) = state_block_id(&*host, neighbor_state) else {
                continue;
            };

            if let Some(neighbor_type) = cable_type_of(&neighbor_id) {
                if neighbor_type == root_type {
                    let opposite_connected =
                        state_property(&*host, neighbor_state, DIRECTIONS[OPPOSITE[face]])
                            .as_deref()
                            == Some("true");
                    if opposite_connected && distance < MAX_HOPS && visited.insert(neighbor_pos) {
                        queue.push_back((neighbor_pos, distance + 1));
                    }
                }
                continue;
            }

            let config = FaceConfig::from_saved(&cable_saved, face);
            let redstone = &config.redstone;
            if !redstone.enabled || redstone.mode != ChannelMode::Extract {
                continue;
            }
            let raw_signal = level
                .signal(&*host, neighbor_pos, DIRECTION_VALUES[face])
                .unwrap_or(0);
            let input = with_runtime(&*host, level, cable_pos, |runtime| {
                let output = apply_redstone_transform(
                    redstone,
                    raw_signal,
                    &mut runtime.redstone[face],
                    now,
                );
                if redstone.transform == Transform::Pulse && output > 0 {
                    runtime.redstone_refresh = now.saturating_add(1);
                }
                i32::from(output)
            });
            max_signal = max_signal.max(input);
        }
    }

    for (member_pos, member_saved) in members {
        let outputs = with_runtime(&*host, level, member_pos, |runtime| {
            let mut outputs = [0u8; 6];
            for face in 0..6 {
                let config = FaceConfig::from_saved(&member_saved, face).redstone;
                if config.enabled && config.mode == ChannelMode::Insert {
                    outputs[face] = apply_redstone_transform(
                        &config,
                        max_signal,
                        &mut runtime.redstone[face],
                        now,
                    );
                } else {
                    if config.mode == ChannelMode::Disabled {
                        runtime.redstone[face] = RedstoneFaceRuntime::default();
                    }
                    outputs[face] = 0;
                }
            }
            outputs
        });
        publish_redstone_outputs(host, level, member_pos, outputs);
    }
}
fn run_resource_network<R: Clone + PartialEq>(
    host: &mut dyn ServerHost,
    level: LevelRef,
    extractor_pos: [i32; 3],
    extractor_saved: &Compound,
    channel: Channel,
    key: &CapabilityKey<dyn ResourceHandler<R>>,
    rule: &dyn ResourceRule<R>,
) {
    let game_time = level.game_time(&*host).unwrap_or(0);
    let Some(root_state) = level.block_state(&*host, extractor_pos) else {
        return;
    };
    let Some(root_id) = state_block_id(&*host, root_state) else {
        return;
    };
    let Some(root_type) = cable_type_of(&root_id) else {
        return;
    };
    if !node_supports_channel(root_type, channel.cable_type()) {
        return;
    }

    let mut queue = VecDeque::from([(extractor_pos, 0usize)]);
    let mut visited = HashSet::from([extractor_pos]);
    let mut extracts: Vec<ResourceEndpoint<R>> = Vec::new();
    let mut inserts: Vec<ResourceEndpoint<R>> = Vec::new();
    let mut limit = u32::MAX;
    let channel_type = channel.cable_type();

    while let Some((cable_pos, distance)) = queue.pop_front() {
        let Some(cable_state) = level.block_state(&*host, cable_pos) else {
            continue;
        };
        let Some(cable_id) = state_block_id(&*host, cable_state) else {
            continue;
        };
        let Some(node_type) = cable_type_of(&cable_id) else {
            continue;
        };
        let Some(node_tier) = cable_tier_of(&cable_id) else {
            continue;
        };
        limit = network_limit(limit, channel, node_tier);
        let cable_saved =
            cable_saved_at(host, level, cable_pos, extractor_pos, extractor_saved);

        for face in 0..6 {
            let direction = DIRECTIONS[face];
            if state_property(&*host, cable_state, direction).as_deref() != Some("true") {
                continue;
            }
            let neighbor_pos = offset(cable_pos, OFFSETS[face]);
            let Some(neighbor_state) = level.block_state(&*host, neighbor_pos) else {
                continue;
            };
            let Some(neighbor_id) = state_block_id(&*host, neighbor_state) else {
                continue;
            };

            if cable_type_of(&neighbor_id).is_some() {
                let opposite_connected =
                    state_property(&*host, neighbor_state, DIRECTIONS[OPPOSITE[face]])
                        .as_deref()
                        == Some("true");
                if opposite_connected && distance < MAX_HOPS && visited.insert(neighbor_pos) {
                    queue.push_back((neighbor_pos, distance + 1));
                }
                continue;
            }

            if distance > MAX_HOPS
                || !node_supports_channel(node_type, channel_type)
            {
                continue;
            }
            let config = FaceConfig::from_saved(&cable_saved, face);
            if !channel.enabled(&config) {
                continue;
            }
            let is_extract = match channel.mode(&config) {
                ChannelMode::Extract if cable_pos == extractor_pos => true,
                ChannelMode::Insert => false,
                _ => continue,
            };
            let target_side = Some(DIRECTION_VALUES[OPPOSITE[face]]);
            let Some(handler) = level.capability(host, key, neighbor_pos, target_side) else {
                continue;
            };
            let endpoint = ResourceEndpoint {
                target: neighbor_pos,
                cable_pos,
                face,
                handler,
                distance,
                config,
                cauldron: is_cauldron_id(&neighbor_id)
                    || host.block_in_tag(neighbor_state.block(), "minecraft:cauldrons")
                        == Some(true),
            };
            if is_extract {
                extracts.push(endpoint);
            } else {
                inserts.push(endpoint);
            }
        }
    }

    if extracts.is_empty() || inserts.is_empty() || limit == 0 {
        return;
    }
    inserts.sort_by_key(|endpoint| (endpoint.distance, endpoint.cable_pos, endpoint.face));

    let active_inserts = active_resource_endpoints(
        host,
        level,
        &inserts,
        channel,
        &mut HashMap::new(),
    );
    if active_inserts.is_empty() {
        return;
    }
    let awake_extracts: Vec<usize> = extracts
        .iter()
        .enumerate()
        .filter(|(_, endpoint)| {
            !is_transfer_sleeping(
                &*host,
                level,
                extractor_pos,
                endpoint.face,
                channel,
                game_time,
            )
        })
        .map(|(index, _)| index)
        .collect();
    let active_extracts = active_resource_endpoints(
        host,
        level,
        &extracts,
        channel,
        &mut HashMap::new(),
    );
    let active_extracts: Vec<usize> = active_extracts
        .into_iter()
        .filter(|index| awake_extracts.contains(index))
        .collect();
    if active_extracts.is_empty() {
        return;
    }

    let mut moved_by_face = [0u32; 6];
    for &extract_index in &active_extracts {
        let extract = &extracts[extract_index];
        let initial = limit_of(limit, channel.max_amount(&extract.config));
        if initial == 0 {
            continue;
        }
        let moved = transfer_batch(
            host,
            level,
            extractor_pos,
            extract,
            &inserts,
            &active_inserts,
            initial,
            channel,
            rule,
            game_time,
        );
        moved_by_face[extract.face] = moved_by_face[extract.face].saturating_add(moved);
    }

    for &index in &active_extracts {
        let face = extracts[index].face;
        record_transfer_result(
            &*host,
            level,
            extractor_pos,
            face,
            channel,
            game_time,
            moved_by_face[face],
        );
    }
}

fn active_resource_endpoints<R: Clone>(
    host: &mut dyn ServerHost,
    level: LevelRef,
    endpoints: &[ResourceEndpoint<R>],
    channel: Channel,
    powered_cache: &mut HashMap<[i32; 3], bool>,
) -> Vec<usize> {
    let mut active = Vec::new();
    for (index, endpoint) in endpoints.iter().enumerate() {
        let signal = channel.signal(&endpoint.config);
        if signal != SignalMode::Ignored {
            let powered = *powered_cache.entry(endpoint.cable_pos).or_insert_with(|| {
                level.has_neighbor_signal(&*host, endpoint.cable_pos)
            });
            if !signal_active(powered, signal) {
                continue;
            }
        }
        active.push(index);
    }
    active
}

fn signal_active(powered: bool, signal: SignalMode) -> bool {
    match signal {
        SignalMode::Ignored => true,
        SignalMode::High => powered,
        SignalMode::Low => !powered,
    }
}

fn limit_of(base: u32, configured: u32) -> u32 {
    if configured > 0 {
        base.min(configured)
    } else {
        base
    }
}

#[allow(clippy::too_many_arguments)]
fn transfer_batch<R: Clone + PartialEq>(
    host: &mut dyn ServerHost,
    level: LevelRef,
    extractor_pos: [i32; 3],
    extract: &ResourceEndpoint<R>,
    inserts: &[ResourceEndpoint<R>],
    active_inserts: &[usize],
    initial: u32,
    channel: Channel,
    rule: &dyn ResourceRule<R>,
    game_time: i64,
) -> u32 {
    let mut remaining = initial;
    let distribution = channel.distribution(&extract.config);
    let mut candidates: Vec<usize> = active_inserts
        .iter()
        .copied()
        .filter(|index| extract.target != inserts[*index].target)
        .collect();
    if candidates.is_empty() {
        return 0;
    }

    match distribution {
        Distribution::Nearest => {}
        Distribution::Random => {
            let seed = (game_time as u64)
                ^ ((extractor_pos[0] as u64) << 32)
                ^ ((extractor_pos[1] as u64) << 16)
                ^ (extractor_pos[2] as u64)
                ^ ((extract.face as u64) << 8);
            shuffle(&mut candidates, seed);
        }
        Distribution::RoundRobin => {
            let offset = next_round_robin(
                &*host,
                level,
                extractor_pos,
                extract.face,
                channel,
                candidates.len(),
            );
            candidates.rotate_left(offset);
        }
    }

    for index in candidates {
        if remaining == 0 {
            break;
        }
        let insert = &inserts[index];
        let target_limit = limit_of(remaining, channel.max_amount(&insert.config));
        if target_limit == 0 {
            continue;
        }
        let moved = transfer_resources(host, rule, channel, extract, insert, target_limit);
        remaining = remaining.saturating_sub(moved);
    }
    initial - remaining
}

fn shuffle(values: &mut [usize], mut seed: u64) {
    if values.len() < 2 {
        return;
    }
    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
    for index in (1..values.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let swap = (seed as usize) % (index + 1);
        values.swap(index, swap);
    }
}

fn transfer_resources<R: Clone + PartialEq>(
    host: &mut dyn ServerHost,
    rule: &dyn ResourceRule<R>,
    channel: Channel,
    source: &ResourceEndpoint<R>,
    destination: &ResourceEndpoint<R>,
    limit: u32,
) -> u32 {
    if limit == 0 {
        return 0;
    }
    let src = &source.handler;
    let dst = &destination.handler;
    let cauldron = source.cauldron || destination.cauldron;
    if cauldron && !CableConfig::cauldron_fluid_interaction() {
        return 0;
    }

    let keep_here_limit = channel.keep_here(&source.config);
    let keep_limit = combine_keep(
        channel.keep_amount(&source.config),
        channel.keep_amount(&destination.config),
    );
    let source_slots = slot_mask(
        channel.slots(&source.config),
        src.size(host),
    );
    let destination_slots = slot_mask(
        channel.slots(&destination.config),
        dst.size(host),
    );

    let mut moved_total = 0u32;
    let slots = src.size(host);
    for slot in 0..slots {
        if moved_total >= limit {
            break;
        }
        if source_slots
            .as_ref()
            .is_some_and(|mask| mask.get(slot) != Some(&true))
        {
            continue;
        }
        let Some(resource) = src.resource(host, slot) else {
            continue;
        };
        if cauldron && !rule.cauldron_allows(host, &resource) {
            continue;
        }
        if !rule.allows(&*host, &source.config, &resource) {
            continue;
        }
        if !rule.allows(&*host, &destination.config, &resource) {
            continue;
        }
        let available = src.amount(host, slot);
        if available == 0 {
            continue;
        }
        let mut amount = available.min(limit - moved_total);
        if keep_here_limit > 0 {
            let stored = count_stored(host, src, &resource);
            if stored <= keep_here_limit {
                continue;
            }
            amount = amount.min(stored - keep_here_limit);
        }
        if keep_limit > 0 {
            let stored = count_stored(host, dst, &resource);
            if stored >= keep_limit {
                continue;
            }
            amount = amount.min(keep_limit - stored);
        }
        if amount == 0 {
            continue;
        }
        let moved = transfer_slot(
            host,
            src,
            slot,
            &resource,
            amount,
            dst,
            destination_slots.as_deref(),
        );
        moved_total += moved;
    }
    moved_total
}

fn transfer_slot<R: Clone>(
    host: &mut dyn ServerHost,
    src: &Capability<dyn ResourceHandler<R>>,
    slot: usize,
    resource: &R,
    amount: u32,
    dst: &Capability<dyn ResourceHandler<R>>,
    destination_mask: Option<&[bool]>,
) -> u32 {
    let mut request = amount;
    for _ in 0..3 {
        if request == 0 {
            break;
        }
        let answer = host.transaction(|host, tx| -> Result<u32, u32> {
            let inserted = insert_into_slots(dst, destination_mask, resource, request, host, tx);
            if inserted == 0 {
                return Err(0);
            }
            let extracted = src.extract(host, tx, slot, resource, inserted);
            if extracted == inserted {
                Ok(extracted)
            } else if extracted == 0 || extracted >= inserted {
                Err(0)
            } else {
                Err(extracted)
            }
        });
        match answer {
            Ok(moved) => return moved,
            Err(0) => return 0,
            Err(partial) => {
                if partial >= request {
                    return 0;
                }
                request = partial;
            }
        }
    }
    0
}

fn insert_into_slots<R: Clone>(
    handler: &Capability<dyn ResourceHandler<R>>,
    mask: Option<&[bool]>,
    resource: &R,
    amount: u32,
    host: &mut dyn ServerHost,
    tx: &Transaction,
) -> u32 {
    let Some(mask) = mask else {
        return handler.insert_any(host, tx, resource, amount);
    };
    let mut inserted = 0u32;
    let size = mask.len().min(handler.size(host));
    for (index, allowed) in mask.iter().enumerate().take(size) {
        if !*allowed || inserted >= amount {
            continue;
        }
        inserted += handler.insert(host, tx, index, resource, amount - inserted);
    }
    inserted
}

fn count_stored<R: Clone + PartialEq>(
    host: &mut dyn ServerHost,
    handler: &Capability<dyn ResourceHandler<R>>,
    resource: &R,
) -> u32 {
    let mut total = 0u32;
    let size = handler.size(host);
    for index in 0..size {
        if handler.resource(host, index).is_some_and(|stored| stored == *resource) {
            total = total.saturating_add(handler.amount(host, index));
        }
    }
    total
}

fn combine_keep(source_keep: u32, destination_keep: u32) -> u32 {
    if source_keep == 0 {
        destination_keep
    } else if destination_keep == 0 {
        source_keep
    } else {
        source_keep.min(destination_keep)
    }
}

fn run_energy_network(
    host: &mut dyn ServerHost,
    level: LevelRef,
    extractor_pos: [i32; 3],
    extractor_saved: &Compound,
    channel: Channel,
) {
    let game_time = level.game_time(&*host).unwrap_or(0);
    let Some(root_state) = level.block_state(&*host, extractor_pos) else {
        return;
    };
    let Some(root_id) = state_block_id(&*host, root_state) else {
        return;
    };
    let Some(root_type) = cable_type_of(&root_id) else {
        return;
    };
    if !node_supports_channel(root_type, channel.cable_type()) {
        return;
    }

    let mut queue = VecDeque::from([(extractor_pos, 0usize)]);
    let mut visited = HashSet::from([extractor_pos]);
    let mut extracts: Vec<EnergyEndpoint> = Vec::new();
    let mut inserts: Vec<EnergyEndpoint> = Vec::new();
    let mut limit = u32::MAX;
    let channel_type = channel.cable_type();

    while let Some((cable_pos, distance)) = queue.pop_front() {
        let Some(cable_state) = level.block_state(&*host, cable_pos) else {
            continue;
        };
        let Some(cable_id) = state_block_id(&*host, cable_state) else {
            continue;
        };
        let Some(node_type) = cable_type_of(&cable_id) else {
            continue;
        };
        let Some(node_tier) = cable_tier_of(&cable_id) else {
            continue;
        };
        limit = network_limit(limit, channel, node_tier);
        let cable_saved =
            cable_saved_at(host, level, cable_pos, extractor_pos, extractor_saved);

        for face in 0..6 {
            let direction = DIRECTIONS[face];
            if state_property(&*host, cable_state, direction).as_deref() != Some("true") {
                continue;
            }
            let neighbor_pos = offset(cable_pos, OFFSETS[face]);
            let Some(neighbor_state) = level.block_state(&*host, neighbor_pos) else {
                continue;
            };
            let Some(neighbor_id) = state_block_id(&*host, neighbor_state) else {
                continue;
            };

            if cable_type_of(&neighbor_id).is_some() {
                let opposite_connected =
                    state_property(&*host, neighbor_state, DIRECTIONS[OPPOSITE[face]])
                        .as_deref()
                        == Some("true");
                if opposite_connected && distance < MAX_HOPS && visited.insert(neighbor_pos) {
                    queue.push_back((neighbor_pos, distance + 1));
                }
                continue;
            }

            if distance > MAX_HOPS || !node_supports_channel(node_type, channel_type) {
                continue;
            }
            let config = FaceConfig::from_saved(&cable_saved, face);
            if !channel.enabled(&config) {
                continue;
            }
            let is_extract = match channel.mode(&config) {
                ChannelMode::Extract if cable_pos == extractor_pos => true,
                ChannelMode::Insert => false,
                _ => continue,
            };
            let target_side = Some(DIRECTION_VALUES[OPPOSITE[face]]);
            let Some(handler) = level.capability(host, &ENERGY, neighbor_pos, target_side)
            else {
                continue;
            };
            let endpoint = EnergyEndpoint {
                target: neighbor_pos,
                cable_pos,
                face,
                handler,
                distance,
                config,
            };
            if is_extract {
                extracts.push(endpoint);
            } else {
                inserts.push(endpoint);
            }
        }
    }

    if extracts.is_empty() || inserts.is_empty() || limit == 0 {
        return;
    }
    inserts.sort_by_key(|endpoint| (endpoint.distance, endpoint.cable_pos, endpoint.face));

    let active_inserts = active_energy_endpoints(
        host,
        level,
        &inserts,
        channel,
        &mut HashMap::new(),
    );
    if active_inserts.is_empty() {
        return;
    }
    let active_extracts: Vec<usize> = active_energy_endpoints(
        host,
        level,
        &extracts,
        channel,
        &mut HashMap::new(),
    )
    .into_iter()
    .filter(|index| {
        !is_transfer_sleeping(
            &*host,
            level,
            extractor_pos,
            extracts[*index].face,
            channel,
            game_time,
        )
    })
    .collect();
    if active_extracts.is_empty() {
        return;
    }

    let mut moved_by_face = [0u32; 6];
    for &extract_index in &active_extracts {
        let extract = &extracts[extract_index];
        let initial = limit_of(limit, channel.max_amount(&extract.config));
        if initial == 0 {
            continue;
        }
        let mut remaining = initial;
        let distribution = channel.distribution(&extract.config);
        let mut candidates: Vec<usize> = active_inserts
            .iter()
            .copied()
            .filter(|index| extract.target != inserts[*index].target)
            .collect();
        match distribution {
            Distribution::Nearest => {}
            Distribution::Random => {
                let seed = (game_time as u64)
                    ^ ((extractor_pos[0] as u64) << 32)
                    ^ ((extractor_pos[1] as u64) << 16)
                    ^ (extractor_pos[2] as u64)
                    ^ ((extract.face as u64) << 8);
                shuffle(&mut candidates, seed);
            }
            Distribution::RoundRobin => {
                let offset = next_round_robin(
                    &*host,
                    level,
                    extractor_pos,
                    extract.face,
                    channel,
                    candidates.len(),
                );
                candidates.rotate_left(offset);
            }
        }
        for index in candidates {
            if remaining == 0 {
                break;
            }
            let insert = &inserts[index];
            let target_limit = limit_of(remaining, channel.max_amount(&insert.config));
            if target_limit == 0 {
                continue;
            }
            let moved = transfer_energy(host, &extract.handler, &insert.handler, target_limit);
            remaining = remaining.saturating_sub(moved);
        }
        moved_by_face[extract.face] = moved_by_face[extract.face].saturating_add(initial - remaining);
    }

    for &index in &active_extracts {
        let face = extracts[index].face;
        record_transfer_result(
            &*host,
            level,
            extractor_pos,
            face,
            channel,
            game_time,
            moved_by_face[face],
        );
    }
}

fn active_energy_endpoints(
    host: &mut dyn ServerHost,
    level: LevelRef,
    endpoints: &[EnergyEndpoint],
    channel: Channel,
    powered_cache: &mut HashMap<[i32; 3], bool>,
) -> Vec<usize> {
    let mut active = Vec::new();
    for (index, endpoint) in endpoints.iter().enumerate() {
        let signal = channel.signal(&endpoint.config);
        if signal != SignalMode::Ignored {
            let powered = *powered_cache.entry(endpoint.cable_pos).or_insert_with(|| {
                level.has_neighbor_signal(&*host, endpoint.cable_pos)
            });
            if !signal_active(powered, signal) {
                continue;
            }
        }
        active.push(index);
    }
    active
}

fn transfer_energy(
    host: &mut dyn ServerHost,
    from: &Capability<dyn EnergyHandler>,
    to: &Capability<dyn EnergyHandler>,
    max: u32,
) -> u32 {
    if max == 0 {
        return 0;
    }
    let available = from.amount(host);
    if available == 0 {
        return 0;
    }
    let room = to.capacity(host).saturating_sub(to.amount(host));
    let mut request = max.min(available).min(room);
    if request == 0 {
        return 0;
    }
    for _ in 0..3 {
        let answer = host.transaction(|host, tx| -> Result<u32, u32> {
            let inserted = to.insert(host, tx, request);
            if inserted == 0 {
                return Err(0);
            }
            let extracted = from.extract(host, tx, inserted);
            if extracted == inserted {
                Ok(extracted)
            } else if extracted == 0 || extracted >= inserted {
                Err(0)
            } else {
                Err(extracted)
            }
        });
        match answer {
            Ok(moved) => return moved,
            Err(0) => return 0,
            Err(partial) => {
                if partial >= request {
                    return 0;
                }
                request = partial;
            }
        }
    }
    0
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntityCategory {
    Player,
    Mob,
    Item,
    Xp,
}

impl EntityCategory {
    fn bit(self) -> i32 {
        match self {
            EntityCategory::Player => ENTITY_CATEGORY_PLAYER,
            EntityCategory::Mob => ENTITY_CATEGORY_MOB,
            EntityCategory::Item => ENTITY_CATEGORY_ITEM,
            EntityCategory::Xp => ENTITY_CATEGORY_XP,
        }
    }
}

struct EntityIdentity {
    kind: String,
    category: EntityCategory,
    is_mob: bool,
    hostile: bool,
    baby: Option<bool>,
}

fn entity_kind_id(host: &dyn Host, entity: EntityRef) -> Option<String> {
    let id = entity.kind(host)?.id(host);
    (!id.is_empty()).then_some(id)
}

fn entity_identity(host: &dyn Host, entity: EntityRef) -> Option<EntityIdentity> {
    let living = host.living(entity);
    let kind = entity_kind_id(host, entity)?;
    if living.is_some_and(|living| living.player(host).is_some()) {
        return Some(EntityIdentity {
            kind,
            category: EntityCategory::Player,
            is_mob: false,
            hostile: false,
            baby: None,
        });
    }
    if kind == "minecraft:item" {
        return Some(EntityIdentity {
            kind,
            category: EntityCategory::Item,
            is_mob: false,
            hostile: false,
            baby: None,
        });
    }
    if kind == "minecraft:experience_orb" {
        return Some(EntityIdentity {
            kind,
            category: EntityCategory::Xp,
            is_mob: false,
            hostile: false,
            baby: None,
        });
    }
    let living = living?;
    if matches!(kind.as_str(), "minecraft:armor_stand" | "minecraft:mannequin") {
        return None;
    }
    Some(EntityIdentity {
        hostile: host.entity_type_is_enemy(&kind),
        baby: living.baby(host),
        kind,
        category: EntityCategory::Mob,
        is_mob: true,
    })
}

fn entity_size_allowed(host: &dyn Host, entity: EntityRef, tier: CableTier) -> bool {
    let Some([width, height]) = entity.dimensions(host) else {
        return false;
    };
    let index = tier_index(tier);
    width <= CableConfig::max_width(index) + 1.0e-6
        && height <= CableConfig::max_height(index) + 1.0e-6
}

fn entity_matches_configured(host: &dyn Host, entity: EntityRef, identity: &EntityIdentity) -> bool {
    if CableConfig::entity_blocked(&identity.kind) {
        return false;
    }
    if !CableConfig::entity_transfer_bosses()
        && host.entity_type_in_tag(&identity.kind, "c:bosses")
    {
        return false;
    }
    if !CableConfig::entity_transfer_players() && identity.category == EntityCategory::Player {
        return false;
    }
    if !CableConfig::entity_transfer_named()
        && matches!(entity.custom_name(host), Ok(Some(_)))
    {
        return false;
    }
    true
}

fn entity_accepts(
    host: &dyn Host,
    endpoint: &EntityEndpoint,
    entity: EntityRef,
    identity: &EntityIdentity,
) -> bool {
    let channel = &endpoint.config.entity;
    if !channel.has_category(identity.category.bit()) {
        return false;
    }
    if !entity_size_allowed(host, entity, endpoint.tier) {
        return false;
    }
    if !entity_matches_configured(host, entity, identity) {
        return false;
    }
    channel.filter.allows(
        host,
        &identity.kind,
        identity.is_mob,
        identity.hostile,
        identity.baby,
    )
}

fn entity_can_move(
    host: &dyn Host,
    entity: EntityRef,
    extract: &EntityEndpoint,
    identity: &EntityIdentity,
    moved_this_cycle: &HashSet<u128>,
    uuid: u128,
) -> bool {
    if !host.entity_is_valid(entity) || entity.is_alive(host) != Some(true) {
        return false;
    }
    if entity.spectator(host) == Some(true) {
        return false;
    }
    if entity.is_passenger(host) == Some(true) || entity.is_vehicle(host) == Some(true) {
        return false;
    }
    if identity.category == EntityCategory::Player
        && host
            .living(entity)
            .is_some_and(|living| living.is_sleeping(host) == Some(true))
    {
        return false;
    }
    if moved_this_cycle.contains(&uuid) {
        return false;
    }
    if !extract
        .config
        .entity
        .has_category(identity.category.bit())
    {
        return false;
    }
    entity_size_allowed(host, entity, extract.tier)
        && entity_accepts(host, extract, entity, identity)
}

fn entity_block_area(pos: [i32; 3]) -> [[f64; 3]; 2] {
    [
        [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])],
        [
            f64::from(pos[0]) + 1.0,
            f64::from(pos[1]) + 1.0,
            f64::from(pos[2]) + 1.0,
        ],
    ]
}

fn entity_scan_area(pos: [i32; 3], radius: i32) -> [[f64; 3]; 2] {
    if radius <= 0 {
        return entity_block_area(pos);
    }
    let radius = f64::from(radius);
    [
        [
            f64::from(pos[0]) - radius,
            f64::from(pos[1]) - radius,
            f64::from(pos[2]) - radius,
        ],
        [
            f64::from(pos[0]) + radius + 1.0,
            f64::from(pos[1]) + radius + 1.0,
            f64::from(pos[2]) + radius + 1.0,
        ],
    ]
}

fn entity_box_intersects(host: &dyn Host, entity: EntityRef, area: [[f64; 3]; 2]) -> bool {
    let Some([min, max]) = entity.bounding_box(host) else {
        return false;
    };
    (0..3).all(|axis| min[axis] < area[1][axis] && max[axis] > area[0][axis])
}

fn count_entity_types(
    host: &dyn Host,
    level: LevelRef,
    area: [[f64; 3]; 2],
) -> HashMap<String, u32> {
    let mut counts = HashMap::new();
    for entity in level
        .entities_in(host, area[0], area[1])
        .unwrap_or_default()
    {
        if entity.is_alive(host) != Some(true) {
            continue;
        }
        if let Some(kind) = entity_kind_id(host, entity) {
            *counts.entry(kind).or_insert(0u32) += 1;
        }
    }
    counts
}

fn count_candidate_types(host: &dyn Host, entities: &[EntityRef]) -> HashMap<String, u32> {
    let mut counts = HashMap::new();
    for &entity in entities {
        if entity.is_alive(host) != Some(true) {
            continue;
        }
        if let Some(kind) = entity_kind_id(host, entity) {
            *counts.entry(kind).or_insert(0u32) += 1;
        }
    }
    counts
}

fn entity_extraction_candidates(
    host: &dyn Host,
    level: LevelRef,
    extract: &EntityEndpoint,
) -> Vec<EntityRef> {
    if CableConfig::extract_only_connected() {
        let area = entity_block_area(extract.target);
        level
            .entities_in(host, area[0], area[1])
            .unwrap_or_default()
            .into_iter()
            .filter(|entity| {
                entity.block_position(host) == Some(extract.target)
            })
            .collect()
    } else {
        let radius = CableConfig::entity_scan_radius(tier_index(extract.tier));
        let area = entity_scan_area(extract.target, radius);
        level
            .entities_in(host, area[0], area[1])
            .unwrap_or_default()
    }
}

fn entity_target_is_air(host: &dyn Host, level: LevelRef, pos: [i32; 3]) -> bool {
    let Some(state) = level.block_state(host, pos) else {
        return false;
    };
    state_block_id(host, state).is_some_and(|block_id| is_air(&block_id))
}

fn entity_target_position(
    host: &dyn Host,
    level: LevelRef,
    entity: EntityRef,
    target_pos: [i32; 3],
) -> Option<[f64; 3]> {
    if !entity_target_is_air(host, level, target_pos) {
        return None;
    }
    let [width, height] = entity.dimensions(host)?;
    let half_width = width / 2.0;
    let x = f64::from(target_pos[0]) + 0.5;
    let y = f64::from(target_pos[1]);
    let z = f64::from(target_pos[2]) + 0.5;
    let box_area = [
        x - half_width,
        y,
        z - half_width,
        x + half_width,
        y + height,
        z + half_width,
    ];
    if level.has_collisions(host, box_area) != Some(false) {
        return None;
    }
    Some([x, y, z])
}

fn copy_entity(
    host: &mut dyn ServerHost,
    level: LevelRef,
    entity: EntityRef,
    target: [f64; 3],
    rotation: [f32; 2],
) -> Option<u128> {
    let kind = entity_kind_id(&*host, entity)?;
    let mut nbt = entity.nbt(host)?;
    nbt.retain(|key, _| {
        !matches!(
            key.to_string_lossy().as_str(),
            "UUID" | "Pos" | "Motion" | "Dimension" | "id"
        )
    });
    let dimension = level.dimension().id(&*host)?;
    let id = host.summon(&dimension, &kind, target, nbt)?;
    let copy = host.entity(id)?;
    let _ = copy.set_rotation(host, rotation[0], rotation[1]);
    let _ = copy.set_velocity(host, [0.0, 0.0, 0.0]);
    let new_uuid = copy.uuid(host);
    if !entity.discard(host) {
        let _ = copy.discard(host);
        return None;
    }
    new_uuid
}

fn move_entity(
    host: &mut dyn ServerHost,
    level: LevelRef,
    entity: EntityRef,
    target_pos: [i32; 3],
    is_player: bool,
) -> Option<u128> {
    let target = entity_target_position(&*host, level, entity, target_pos)?;
    if is_player {
        if !entity.teleport_to(host, target, None) {
            return None;
        }
        return entity.uuid(host);
    }
    let rotation = entity.rotation(&*host).unwrap_or([0.0, 0.0]);
    if let Some(moved_uuid) = copy_entity(host, level, entity, target, rotation) {
        return Some(moved_uuid);
    }
    if entity.teleport_to(host, target, None) {
        entity.uuid(host)
    } else {
        None
    }
}

fn active_entity_endpoints(
    host: &mut dyn ServerHost,
    level: LevelRef,
    endpoints: &[EntityEndpoint],
    powered_cache: &mut HashMap<[i32; 3], bool>,
) -> Vec<usize> {
    let mut active = Vec::new();
    for (index, endpoint) in endpoints.iter().enumerate() {
        let signal = endpoint.config.entity.signal;
        if signal != SignalMode::Ignored {
            let powered = *powered_cache.entry(endpoint.cable_pos).or_insert_with(|| {
                level.has_neighbor_signal(&*host, endpoint.cable_pos)
            });
            if !signal_active(powered, signal) {
                continue;
            }
        }
        active.push(index);
    }
    active
}

fn run_entity_network(
    host: &mut dyn ServerHost,
    level: LevelRef,
    extractor_pos: [i32; 3],
    extractor_saved: &Compound,
) {
    let channel = Channel::Entity;
    let game_time = level.game_time(&*host).unwrap_or(0);
    let Some(root_state) = level.block_state(&*host, extractor_pos) else {
        return;
    };
    let Some(root_id) = state_block_id(&*host, root_state) else {
        return;
    };
    let Some(root_type) = cable_type_of(&root_id) else {
        return;
    };
    if !node_supports_channel(root_type, CableType::Entity) {
        return;
    }

    let mut queue = VecDeque::from([(extractor_pos, 0usize)]);
    let mut visited = HashSet::from([extractor_pos]);
    let mut extracts: Vec<EntityEndpoint> = Vec::new();
    let mut inserts: Vec<EntityEndpoint> = Vec::new();
    let mut limit = u32::MAX;

    while let Some((cable_pos, distance)) = queue.pop_front() {
        let Some(cable_state) = level.block_state(&*host, cable_pos) else {
            continue;
        };
        let Some(cable_id) = state_block_id(&*host, cable_state) else {
            continue;
        };
        let Some(node_type) = cable_type_of(&cable_id) else {
            continue;
        };
        let Some(node_tier) = cable_tier_of(&cable_id) else {
            continue;
        };
        limit = network_limit(limit, channel, node_tier);
        let cable_saved =
            cable_saved_at(host, level, cable_pos, extractor_pos, extractor_saved);

        for face in 0..6 {
            let direction = DIRECTIONS[face];
            if state_property(&*host, cable_state, direction).as_deref() != Some("true") {
                continue;
            }
            let neighbor_pos = offset(cable_pos, OFFSETS[face]);
            let Some(neighbor_state) = level.block_state(&*host, neighbor_pos) else {
                continue;
            };
            let Some(neighbor_id) = state_block_id(&*host, neighbor_state) else {
                continue;
            };

            if cable_type_of(&neighbor_id).is_some() {
                let opposite_connected =
                    state_property(&*host, neighbor_state, DIRECTIONS[OPPOSITE[face]])
                        .as_deref()
                        == Some("true");
                if opposite_connected && distance < MAX_HOPS && visited.insert(neighbor_pos) {
                    queue.push_back((neighbor_pos, distance + 1));
                }
                continue;
            }

            if distance > MAX_HOPS
                || !node_supports_channel(node_type, CableType::Entity)
                || !is_air(&neighbor_id)
            {
                continue;
            }
            let config = FaceConfig::from_saved(&cable_saved, face);
            if !channel.enabled(&config) {
                continue;
            }
            let is_extract = match channel.mode(&config) {
                ChannelMode::Extract if cable_pos == extractor_pos => true,
                ChannelMode::Insert => false,
                _ => continue,
            };
            let endpoint = EntityEndpoint {
                target: neighbor_pos,
                cable_pos,
                face,
                config,
                tier: node_tier,
                distance,
            };
            if is_extract {
                extracts.push(endpoint);
            } else {
                inserts.push(endpoint);
            }
        }
    }

    if extracts.is_empty() || inserts.is_empty() || limit == 0 {
        return;
    }
    inserts.sort_by_key(|endpoint| (endpoint.distance, endpoint.cable_pos));

    let active_inserts = active_entity_endpoints(
        host,
        level,
        &inserts,
        &mut HashMap::new(),
    );
    if active_inserts.is_empty() {
        return;
    }
    let active_extracts: Vec<usize> = active_entity_endpoints(
        host,
        level,
        &extracts,
        &mut HashMap::new(),
    )
    .into_iter()
    .filter(|index| {
        !is_transfer_sleeping(
            &*host,
            level,
            extractor_pos,
            extracts[*index].face,
            channel,
            game_time,
        )
    })
    .collect();
    if active_extracts.is_empty() {
        return;
    }

    let mut moved_by_face = [0u32; 6];
    let mut moved_this_cycle = HashSet::new();
    for &extract_index in &active_extracts {
        let extract = &extracts[extract_index];
        let initial = limit_of(limit, channel.max_amount(&extract.config));
        if initial == 0 {
            continue;
        }
        let moved = transfer_entity_batch(
            host,
            level,
            extractor_pos,
            extract,
            &inserts,
            &active_inserts,
            initial,
            &mut moved_this_cycle,
        );
        moved_by_face[extract.face] = moved_by_face[extract.face].saturating_add(moved);
    }

    for &index in &active_extracts {
        let face = extracts[index].face;
        record_transfer_result(
            &*host,
            level,
            extractor_pos,
            face,
            channel,
            game_time,
            moved_by_face[face],
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn transfer_entity_batch(
    host: &mut dyn ServerHost,
    level: LevelRef,
    extractor_pos: [i32; 3],
    extract: &EntityEndpoint,
    inserts: &[EntityEndpoint],
    active_inserts: &[usize],
    initial: u32,
    moved_this_cycle: &mut HashSet<u128>,
) -> u32 {
    if !level.is_loaded(&*host, extract.target) || !entity_target_is_air(&*host, level, extract.target)
    {
        return 0;
    }
    let candidates = entity_extraction_candidates(&*host, level, extract);
    if candidates.is_empty() {
        return 0;
    }
    let mut destinations: Vec<usize> = active_inserts
        .iter()
        .copied()
        .filter(|index| {
            inserts[*index].target != extract.target
                && level.is_loaded(&*host, inserts[*index].target)
        })
        .collect();
    if destinations.is_empty() {
        return 0;
    }

    match Channel::Entity.distribution(&extract.config) {
        Distribution::Nearest => {}
        Distribution::Random => {
            let seed = (level.game_time(&*host).unwrap_or(0) as u64)
                ^ ((extractor_pos[0] as u64) << 32)
                ^ ((extractor_pos[1] as u64) << 16)
                ^ (extractor_pos[2] as u64)
                ^ ((extract.face as u64) << 8);
            shuffle(&mut destinations, seed);
        }
        Distribution::RoundRobin => {
            let offset = next_round_robin(
                &*host,
                level,
                extractor_pos,
                extract.face,
                Channel::Entity,
                destinations.len(),
            );
            destinations.rotate_left(offset);
        }
    }

    let keep_here_limit = extract.config.entity.keep_here.max(0) as u32;
    let mut source_counts = if keep_here_limit > 0 {
        count_candidate_types(&*host, &candidates)
    } else {
        HashMap::new()
    };
    let mut destination_counts: HashMap<[i32; 3], HashMap<String, u32>> = HashMap::new();
    let mut sent_to_target: HashMap<[i32; 3], u32> = HashMap::new();
    let mut remaining = initial;

    for entity in candidates {
        if remaining == 0 {
            break;
        }
        let Some(identity) = entity_identity(&*host, entity) else {
            continue;
        };
        let Some(entity_uuid) = entity.uuid(host) else {
            continue;
        };
        if !entity_can_move(
            &*host,
            entity,
            extract,
            &identity,
            moved_this_cycle,
            entity_uuid,
        ) {
            continue;
        }
        if keep_here_limit > 0
            && source_counts
                .get(&identity.kind)
                .copied()
                .unwrap_or(0)
                <= keep_here_limit
        {
            continue;
        }

        for &insert_index in &destinations {
            if remaining == 0 {
                break;
            }
            let insert = &inserts[insert_index];
            let target_limit = limit_of(remaining, Channel::Entity.max_amount(&insert.config));
            if target_limit == 0 {
                continue;
            }
            let already_sent = sent_to_target.get(&insert.target).copied().unwrap_or(0);
            if already_sent >= target_limit {
                continue;
            }
            if !entity_accepts(&*host, insert, entity, &identity) {
                continue;
            }

            let keep_limit = combine_keep(
                extract.config.entity.keep_amount.max(0) as u32,
                insert.config.entity.keep_amount.max(0) as u32,
            );
            let mut already_in_destination = false;
            if keep_limit > 0 {
                let area = entity_block_area(insert.target);
                let counts = destination_counts
                    .entry(insert.target)
                    .or_insert_with(|| count_entity_types(&*host, level, area));
                already_in_destination = entity_box_intersects(&*host, entity, area);
                let occupied = counts
                    .get(&identity.kind)
                    .copied()
                    .unwrap_or(0)
                    .saturating_sub(u32::from(already_in_destination));
                if occupied >= keep_limit {
                    continue;
                }
            }

            let Some(moved_uuid) = move_entity(
                host,
                level,
                entity,
                insert.target,
                identity.category == EntityCategory::Player,
            ) else {
                continue;
            };
            moved_this_cycle.insert(moved_uuid);
            if keep_here_limit > 0
                && let Some(count) = source_counts.get_mut(&identity.kind)
            {
                *count = count.saturating_sub(1);
            }
            if keep_limit > 0
                && !already_in_destination
                && let Some(counts) = destination_counts.get_mut(&insert.target)
            {
                *counts.entry(identity.kind.clone()).or_insert(0) += 1;
            }
            *sent_to_target.entry(insert.target).or_insert(0) += 1;
            remaining -= 1;
            break;
        }
    }

    initial - remaining
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ItemFilter;
    use mod_api::__private::part_tests::game_thread;
    use mod_api::FluidStack;
    use mod_api::prelude::{BlockStatesHost, ItemsHost};
    use mod_api::testing::{FakeBattery, FakeHost, FakeTank};

    const SOURCE: [i32; 3] = [0, 64, 0];
    const TARGET: [i32; 3] = [2, 64, 0];

    fn battery(
        host: &mut FakeHost,
        pos: [i32; 3],
        amount: u32,
        capacity: u32,
        max_insert: u32,
        max_extract: u32,
    ) {
        let mut value = FakeBattery::new(amount, capacity);
        value.max_insert = max_insert;
        value.max_extract = max_extract;
        host.level.block_entity(pos).energy = Some(value);
    }

    fn energy_at(host: &FakeHost, pos: [i32; 3]) -> u32 {
        host.level
            .block_entity_at(pos)
            .and_then(|be| be.energy.as_ref())
            .map_or(0, |battery| battery.amount)
    }

    fn move_energy(world: &mut FakeHost, max: u32) -> u32 {
        let level = world.level.level();
        let host: &mut dyn ServerHost = world;
        let from = level.capability(host, &ENERGY, SOURCE, None).unwrap();
        let to = level.capability(host, &ENERGY, TARGET, None).unwrap();
        transfer_energy(host, &from, &to, max)
    }

    #[test]
    fn transfer_energy_respects_source_limit_target_limit_and_room() {
        let mut world = FakeHost::new();
        battery(&mut world, SOURCE, 900, 1000, u32::MAX, 300);
        battery(&mut world, TARGET, 700, 1000, 250, u32::MAX);

        assert_eq!(move_energy(&mut world, 1000), 250);
        assert_eq!(energy_at(&world, SOURCE), 650);
        assert_eq!(energy_at(&world, TARGET), 950);

        assert_eq!(move_energy(&mut world, 1000), 50);
        assert_eq!(energy_at(&world, SOURCE), 600);
        assert_eq!(energy_at(&world, TARGET), 1000);

        assert_eq!(move_energy(&mut world, 1000), 0);
        assert_eq!(energy_at(&world, SOURCE), 600);
        assert_eq!(energy_at(&world, TARGET), 1000);
    }

    #[test]
    fn transfer_energy_retries_partial_extract_without_losing_energy() {
        let mut world = FakeHost::new();
        battery(&mut world, SOURCE, 900, 1000, u32::MAX, 20);
        battery(&mut world, TARGET, 700, 1000, 250, u32::MAX);

        assert_eq!(move_energy(&mut world, 1000), 20);
        assert_eq!(energy_at(&world, SOURCE), 880);
        assert_eq!(energy_at(&world, TARGET), 720);

        assert_eq!(move_energy(&mut world, 0), 0);
        assert_eq!(energy_at(&world, SOURCE), 880);
        assert_eq!(energy_at(&world, TARGET), 720);
    }

    #[test]
    fn transfer_sleep_backs_off_and_resets_after_a_move() {
        game_thread();
        let mut world = FakeHost::new();
        let level = world.level.level();
        let host: &mut dyn ServerHost = &mut world;
        let pos = SOURCE;
        let face = 0;
        assert!(!is_transfer_sleeping(host, level, pos, face, Channel::Item, 100));
        record_transfer_result(host, level, pos, face, Channel::Item, 100, 0);
        assert!(is_transfer_sleeping(host, level, pos, face, Channel::Item, 104));
        assert!(!is_transfer_sleeping(host, level, pos, face, Channel::Item, 105));
        record_transfer_result(host, level, pos, face, Channel::Item, 105, 0);
        assert!(is_transfer_sleeping(host, level, pos, face, Channel::Item, 114));
        assert!(!is_transfer_sleeping(host, level, pos, face, Channel::Item, 115));
        record_transfer_result(host, level, pos, face, Channel::Item, 115, 1);
        assert!(!is_transfer_sleeping(host, level, pos, face, Channel::Item, 115));
    }

    fn item_resource(host: &FakeHost, item: &str) -> ItemResource {
        let id = mod_api::Identifier::parse(item).unwrap();
        let key = host.item_key(&id).unwrap();
        ItemResource::of(&mod_api::ItemStack::new(key, 1).unwrap())
    }

    fn fill_container(
        host: &mut FakeHost,
        pos: [i32; 3],
        slots: &[Option<(ItemResource, u32)>],
    ) {
        let entity = host.level.block_entity(pos).with_items(slots.len());
        let container = entity.items.as_mut().unwrap();
        for (slot, entry) in slots.iter().enumerate() {
            container.slots[slot] = entry
                .as_ref()
                .map(|(resource, count)| resource.to_stack(*count).unwrap());
        }
    }

    fn item_count(host: &FakeHost, pos: [i32; 3], item: &str) -> u32 {
        host.level
            .block_entity_at(pos)
            .and_then(|entity| entity.items.as_ref())
            .map_or(0, |container| container.count(item))
    }

    fn endpoint(
        host: &mut FakeHost,
        pos: [i32; 3],
        face: usize,
        config: FaceConfig,
    ) -> ResourceEndpoint<ItemResource> {
        let level = host.level.level();
        let host_ref: &mut dyn ServerHost = host;
        let handler = level.capability(host_ref, &ITEMS, pos, None).unwrap();
        ResourceEndpoint {
            target: pos,
            cable_pos: [100, 64, 100],
            face,
            handler,
            distance: 0,
            config,
            cauldron: false,
        }
    }

    fn item_filter(item: &str) -> ItemFilter {
        ItemFilter {
            enabled: true,
            items: vec![crate::config::ItemTemplate {
                item: item.to_string(),
                count: 1,
                components: None,
            }],
            ..Default::default()
        }
    }

    fn item_config(slots: &str, filter: ItemFilter) -> FaceConfig {
        let mut config = FaceConfig::empty(4);
        config.item.enabled = true;
        config.item.slots = slots.to_string();
        config.item.filter = filter;
        config
    }

    fn fluid_config(dist: Distribution) -> FaceConfig {
        let mut config = FaceConfig::empty(4);
        config.fluid.enabled = true;
        config.fluid.dist = dist;
        config
    }

    fn fluid_endpoint(
        host: &mut FakeHost,
        pos: [i32; 3],
        face: usize,
        config: FaceConfig,
    ) -> ResourceEndpoint<FluidResource> {
        let level = host.level.level();
        let host_ref: &mut dyn ServerHost = host;
        let handler = level.capability(host_ref, &FLUIDS, pos, None).unwrap();
        ResourceEndpoint {
            target: pos,
            cable_pos: [100, 64, 100],
            face,
            handler,
            distance: 0,
            config,
            cauldron: false,
        }
    }

    fn fluid_amount(host: &FakeHost, pos: [i32; 3]) -> u32 {
        host.level
            .block_entity_at(pos)
            .and_then(|entity| entity.tanks.first())
            .and_then(|tank| tank.held.as_ref())
            .map_or(0, |held| held.amount)
    }

    #[test]
    fn cauldron_fluid_transfer_requires_a_bucket_fluid() {
        let mut host = FakeHost::new();
        host.registries.resolve_fluids(["minecraft:water"]).unwrap();
        let bucket_id = mod_api::Identifier::parse("minecraft:water_bucket").unwrap();
        host.registries.resolve_items([bucket_id]).unwrap();
        let water = host.fluid_key("minecraft:water").unwrap();
        for pos in [SOURCE, TARGET] {
            host.level.block_entity(pos).tanks.push(FakeTank::new(1000));
        }
        host.level.block_entity(SOURCE).tanks[0].held = Some(FluidStack::new(water, 4));
        let mut from = fluid_endpoint(&mut host, SOURCE, 0, fluid_config(Distribution::Nearest));
        let mut to = fluid_endpoint(&mut host, TARGET, 1, fluid_config(Distribution::Nearest));
        from.cauldron = true;
        assert_eq!(
            transfer_resources(&mut host, &FluidRule, Channel::Fluid, &from, &to, 4),
            4
        );
        assert_eq!(fluid_amount(&host, TARGET), 4);

        host.registries
            .fluid_bucket("minecraft:water", "minecraft:no_bucket");
        host.level.block_entity(SOURCE).tanks[0].held = Some(FluidStack::new(water, 4));
        host.level.block_entity(TARGET).tanks[0].held = None;
        assert_eq!(
            transfer_resources(&mut host, &FluidRule, Channel::Fluid, &from, &to, 4),
            0
        );
        assert_eq!(fluid_amount(&host, SOURCE), 4);
        assert_eq!(fluid_amount(&host, TARGET), 0);

        to.cauldron = true;
        from.cauldron = false;
        assert_eq!(
            transfer_resources(&mut host, &FluidRule, Channel::Fluid, &from, &to, 4),
            0
        );
        assert_eq!(fluid_amount(&host, SOURCE), 4);
        assert_eq!(fluid_amount(&host, TARGET), 0);
    }

    #[test]
    fn item_transfer_applies_filters_and_slot_masks() {
        let mut host = FakeHost::new();
        let stone_id = mod_api::Identifier::parse("minecraft:stone").unwrap();
        let dirt_id = mod_api::Identifier::parse("minecraft:dirt").unwrap();
        host.registries.resolve_items([stone_id, dirt_id]).unwrap();
        let stone = item_resource(&host, "minecraft:stone");
        let dirt = item_resource(&host, "minecraft:dirt");
        fill_container(
            &mut host,
            SOURCE,
            &[
                Some((stone.clone(), 10)),
                Some((dirt.clone(), 10)),
                Some((stone.clone(), 5)),
            ],
        );
        fill_container(&mut host, TARGET, &[None, None, None]);

        let empty_inverted = ItemFilter {
            enabled: true,
            inverted: true,
            ..Default::default()
        };
        let from = endpoint(
            &mut host,
            SOURCE,
            0,
            item_config("2", empty_inverted),
        );
        let to = endpoint(&mut host, TARGET, 1, item_config("3", ItemFilter::default()));
        let moved = transfer_resources(
            &mut host,
            &ItemRule,
            Channel::Item,
            &from,
            &to,
            64,
        );
        assert_eq!(moved, 10);
        assert_eq!(item_count(&host, SOURCE, "minecraft:stone"), 15);
        assert_eq!(item_count(&host, SOURCE, "minecraft:dirt"), 0);
        assert_eq!(item_count(&host, TARGET, "minecraft:dirt"), 10);
        assert_eq!(item_count(&host, TARGET, "minecraft:stone"), 0);
        let slots = host
            .level
            .block_entity_at(TARGET)
            .unwrap()
            .items
            .as_ref()
            .unwrap()
            .slots
            .clone();
        assert!(slots[0].is_none() && slots[1].is_none() && slots[2].is_some());

        let from = endpoint(
            &mut host,
            SOURCE,
            0,
            item_config("", item_filter("minecraft:stone")),
        );
        let to = endpoint(
            &mut host,
            TARGET,
            1,
            item_config("", item_filter("minecraft:dirt")),
        );
        assert_eq!(
            transfer_resources(&mut host, &ItemRule, Channel::Item, &from, &to, 64),
            0
        );

        let from = endpoint(
            &mut host,
            SOURCE,
            0,
            item_config("", item_filter("minecraft:stone")),
        );
        let to = endpoint(
            &mut host,
            TARGET,
            1,
            item_config("", item_filter("minecraft:stone")),
        );
        assert_eq!(
            transfer_resources(&mut host, &ItemRule, Channel::Item, &from, &to, 64),
            15
        );
        assert_eq!(item_count(&host, SOURCE, "minecraft:stone"), 0);
        assert_eq!(item_count(&host, TARGET, "minecraft:stone"), 15);
    }

    #[test]
    fn item_transfer_honors_keep_here_and_keep_amount() {
        let mut host = FakeHost::new();
        let stone_id = mod_api::Identifier::parse("minecraft:stone").unwrap();
        host.registries.resolve_items([stone_id]).unwrap();
        let stone = item_resource(&host, "minecraft:stone");
        fill_container(
            &mut host,
            SOURCE,
            &[Some((stone.clone(), 10)), Some((stone.clone(), 10))],
        );
        fill_container(
            &mut host,
            TARGET,
            &[Some((stone.clone(), 7)), None, None],
        );
        let mut source_config = item_config("", ItemFilter::default());
        source_config.item.keep_here = 15;
        source_config.item.keep_amount = 12;
        let mut target_config = item_config("", ItemFilter::default());
        target_config.item.keep_amount = 20;
        let from = endpoint(&mut host, SOURCE, 0, source_config);
        let to = endpoint(&mut host, TARGET, 1, target_config);
        assert_eq!(
            transfer_resources(&mut host, &ItemRule, Channel::Item, &from, &to, 64),
            5
        );
        assert_eq!(item_count(&host, SOURCE, "minecraft:stone"), 15);
        assert_eq!(item_count(&host, TARGET, "minecraft:stone"), 12);
        assert_eq!(
            transfer_resources(&mut host, &ItemRule, Channel::Item, &from, &to, 64),
            0
        );
    }

    #[test]
    fn transfer_batch_honors_target_max_amount() {
        let mut host = FakeHost::new();
        let stone_id = mod_api::Identifier::parse("minecraft:stone").unwrap();
        host.registries.resolve_items([stone_id]).unwrap();
        let stone = item_resource(&host, "minecraft:stone");
        fill_container(&mut host, SOURCE, &[Some((stone, 20))]);
        let dest_a = [10, 64, 0];
        let dest_b = [11, 64, 0];
        fill_container(&mut host, dest_a, &[None, None]);
        fill_container(&mut host, dest_b, &[None, None]);

        let extractor = endpoint(
            &mut host,
            SOURCE,
            0,
            item_config("", ItemFilter::default()),
        );
        let mut config_a = item_config("", ItemFilter::default());
        config_a.item.max_amount = 5;
        let insert_a = endpoint(&mut host, dest_a, 1, config_a);
        let insert_b = endpoint(
            &mut host,
            dest_b,
            1,
            item_config("", ItemFilter::default()),
        );
        let inserts = [insert_a, insert_b];
        let level = host.level.level();
        let moved = transfer_batch(
            &mut host,
            level,
            SOURCE,
            &extractor,
            &inserts,
            &[0, 1],
            64,
            Channel::Item,
            &ItemRule,
            0,
        );
        assert_eq!(moved, 20);
        assert_eq!(item_count(&host, SOURCE, "minecraft:stone"), 0);
        assert_eq!(item_count(&host, dest_a, "minecraft:stone"), 5);
        assert_eq!(item_count(&host, dest_b, "minecraft:stone"), 15);
    }

    #[test]
    fn transfer_batch_honors_nearest_and_round_robin_distribution() {
        game_thread();
        for (distribution, expected_a, expected_b) in [
            (Distribution::Nearest, 2, 0),
            (Distribution::RoundRobin, 1, 1),
        ] {
            let mut host = FakeHost::new();
            let stone_id = mod_api::Identifier::parse("minecraft:stone").unwrap();
            host.registries.resolve_items([stone_id]).unwrap();
            let stone = item_resource(&host, "minecraft:stone");
            fill_container(&mut host, SOURCE, &[Some((stone, 4))]);
            let dest_a = [10, 64, 0];
            let dest_b = [11, 64, 0];
            fill_container(&mut host, dest_a, &[None, None]);
            fill_container(&mut host, dest_b, &[None, None]);

            let mut extract_config = item_config("", ItemFilter::default());
            extract_config.item.dist = distribution;
            let extractor = endpoint(&mut host, SOURCE, 0, extract_config);
            let insert_a = endpoint(&mut host, dest_a, 1, item_config("", ItemFilter::default()));
            let insert_b = endpoint(&mut host, dest_b, 1, item_config("", ItemFilter::default()));
            let inserts = [insert_a, insert_b];
            let level = host.level.level();
            for _ in 0..2 {
                assert_eq!(
                    transfer_batch(
                        &mut host,
                        level,
                        SOURCE,
                        &extractor,
                        &inserts,
                        &[0, 1],
                        1,
                        Channel::Item,
                        &ItemRule,
                        0,
                    ),
                    1
                );
            }
            assert_eq!(item_count(&host, SOURCE, "minecraft:stone"), 2);
            assert_eq!(item_count(&host, dest_a, "minecraft:stone"), expected_a);
            assert_eq!(item_count(&host, dest_b, "minecraft:stone"), expected_b);
        }
    }

    #[test]
    fn fluid_transfer_batch_honors_nearest_and_round_robin_distribution() {
        game_thread();
        for (distribution, expected_a, expected_b) in [
            (Distribution::Nearest, 2, 0),
            (Distribution::RoundRobin, 1, 1),
        ] {
            let mut host = FakeHost::new();
            host.registries.resolve_fluids(["minecraft:water"]).unwrap();
            let water = host.fluid_key("minecraft:water").unwrap();
            let dest_a = [10, 64, 0];
            let dest_b = [11, 64, 0];
            for pos in [SOURCE, dest_a, dest_b] {
                host.level.block_entity(pos).tanks.push(FakeTank::new(1000));
            }
            host.level.block_entity(SOURCE).tanks[0].held = Some(FluidStack::new(water, 4));

            let extractor = fluid_endpoint(&mut host, SOURCE, 0, fluid_config(distribution));
            let insert_a = fluid_endpoint(&mut host, dest_a, 1, fluid_config(Distribution::Nearest));
            let insert_b = fluid_endpoint(&mut host, dest_b, 1, fluid_config(Distribution::Nearest));
            let inserts = [insert_a, insert_b];
            let level = host.level.level();
            for _ in 0..2 {
                assert_eq!(
                    transfer_batch(
                        &mut host,
                        level,
                        SOURCE,
                        &extractor,
                        &inserts,
                        &[0, 1],
                        1,
                        Channel::Fluid,
                        &FluidRule,
                        0,
                    ),
                    1
                );
            }
            assert_eq!(fluid_amount(&host, SOURCE), 2);
            assert_eq!(fluid_amount(&host, dest_a), expected_a);
            assert_eq!(fluid_amount(&host, dest_b), expected_b);
        }
    }

    #[test]
    fn round_robin_cycles_through_endpoints() {
        game_thread();
        let world = FakeHost::new();
        let level = world.level.level();
        let host: &dyn Host = &world;
        let size = 3;
        for expected in [0, 1, 2, 0, 1] {
            assert_eq!(
                next_round_robin(host, level, SOURCE, 0, Channel::Item, size),
                expected
            );
        }
    }
}
