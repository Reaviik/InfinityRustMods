//! Miner e Compact Miner: block entities, tick de producao, botoes e registro
//! das parts (NeoForge: `MinerBlockEntity`, `CompactMinerBlockEntity`).

use std::sync::OnceLock;

use mod_api::{
    BlockEntityDrawContext, BlockEntityEvent, BlockEntityPart, BlockEntitySubmitEvent,
    BlockEntityTickEvent, BlockEntityTickReply, BlockEntityTicksEvent, BlockEntityUpdateTagEvent,
    BlockPart, CanPlaceItemEvent, ClientHost, Compound, Host, HostTransaction, ITEMS,
    ItemDisplayContext, ItemResource, ItemStack, LegacyRandom, LevelRef, LevelSide,
    MenuButtonEvent, ParticleKey, ParticleOptions, RandomSource, Registrar, Screen,
    ScreenClickEvent, ScreenDrawEvent, ScreenEvent, ScreenTooltipEvent, ServerHost, SoundSource,
    Tag,
};

use infinity_nexus_core::utils::{self, ModUtils, SoundUtils};
use infinity_nexus_core::{LinkTarget, RestrictedItemStackHandler, LINKINGTOOL_COORDS_COMPONENT};

use crate::config;
use crate::content;
use crate::data_core;
use crate::keys;
use crate::menu;
use crate::recipes;
use crate::structure;

pub const ENERGY_CAPACITY: i32 = 150_000;
pub const ENERGY_TRANSFER: i32 = 100_000;
const ENERGY_PER_OPERATION_BASE: i32 = 100;
const FUEL_MULTIPLIER: i32 = 5;
const MAX_VERIFY: i32 = 15;
const SOUND_BREAK: &str = "minecraft:entity.bee.hurt";

const KEY_ENERGY: &str = "energy";
const KEY_PROGRESS: &str = "progress";
const KEY_MAX_PROGRESS: &str = "max_progress";
const KEY_ACTIVE: &str = "active";
const KEY_STATUS: &str = "status";
const KEY_VERIFY: &str = "verify";
const KEY_STRUCTURE: &str = "structure";
const KEY_LAST_COMPONENT_LEVEL: &str = "last_component_level";
const KEY_RENDER_ITEM: &str = "render_item";
const KEY_RENDER_ORES: &str = "render_ores";
const COMPACT_RENDER_LIMIT: usize = 16;
const ITEM_DRAW_HEIGHT: f32 = 1.15;
const ITEM_DRAW_SCALE: f32 = 0.5;
const GLASS_DRAW_SCALE: f32 = 0.6;
const COMPACT_DRAW_Y: f32 = 0.94;
const ROTATION_DEGREES_PER_TICK: f64 = 0.3;
const PORTAL_PARTICLES: i32 = 12;
const PORTAL_PARTICLE_SPEED: f64 = 0.1;

static PORTAL_PARTICLE: OnceLock<ParticleKey> = OnceLock::new();

pub fn register_particle_keys(r: &mut dyn Registrar) {
    let _ = PORTAL_PARTICLE.set(r.particle_key("minecraft:portal"));
}

/// Dados iniciais do block entity (`newBlockEntity`).
pub fn initial_nbt() -> Compound {
    let mut nbt = Compound::new();
    nbt.insert(KEY_ENERGY.into(), Tag::Int(0));
    nbt.insert(KEY_PROGRESS.into(), Tag::Int(0));
    nbt.insert(KEY_MAX_PROGRESS.into(), Tag::Int(0));
    nbt.insert(KEY_ACTIVE.into(), Tag::Byte(0));
    nbt.insert(KEY_STATUS.into(), Tag::Int(0));
    nbt.insert(KEY_VERIFY.into(), Tag::Int(MAX_VERIFY));
    nbt.insert(KEY_STRUCTURE.into(), Tag::Int(0));
    nbt.insert(KEY_LAST_COMPONENT_LEVEL.into(), Tag::Int(-1));
    nbt
}

fn get_i32(nbt: &Compound, key: &str) -> i32 {
    match utils::compound_get(nbt, key) {
        Some(Tag::Int(value)) => *value,
        Some(Tag::Byte(value)) => i32::from(*value),
        Some(Tag::Short(value)) => i32::from(*value),
        _ => 0,
    }
}

fn get_bool(nbt: &Compound, key: &str) -> bool {
    utils::compound_get(nbt, key)
        .and_then(utils::tag_as_bool)
        .unwrap_or(false)
}

fn set_i32(nbt: &mut Compound, key: &str, value: i32, changed: &mut bool) {
    let present = matches!(utils::compound_get(nbt, key), Some(Tag::Int(_)));
    if !present || get_i32(nbt, key) != value {
        nbt.insert(key.into(), Tag::Int(value));
        *changed = true;
    }
}

fn set_bool(nbt: &mut Compound, key: &str, value: bool, changed: &mut bool) {
    let present = matches!(utils::compound_get(nbt, key), Some(Tag::Byte(_)));
    if !present || get_bool(nbt, key) != value {
        nbt.insert(key.into(), Tag::Byte(if value { 1 } else { 0 }));
        *changed = true;
    }
}

fn get_string(nbt: &Compound, key: &str) -> Option<String> {
    match utils::compound_get(nbt, key) {
        Some(Tag::String(value)) => Some(value.to_string_lossy()),
        _ => None,
    }
}

fn get_string_list(nbt: &Compound, key: &str) -> Vec<String> {
    match utils::compound_get(nbt, key) {
        Some(Tag::List(entries)) => entries
            .iter()
            .filter_map(|tag| match tag {
                Tag::String(value) => Some(value.to_string_lossy()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn set_string(nbt: &mut Compound, key: &str, value: &str) -> bool {
    let same = matches!(
        utils::compound_get(nbt, key),
        Some(Tag::String(current)) if current.to_string_lossy() == value
    );
    if same {
        return false;
    }
    nbt.insert(key.into(), Tag::String(value.into()));
    true
}

fn set_string_list(nbt: &mut Compound, key: &str, values: &[String]) -> bool {
    if get_string_list(nbt, key) == values {
        return false;
    }
    let list = values
        .iter()
        .map(|value| Tag::String(value.as_str().into()))
        .collect();
    nbt.insert(key.into(), Tag::List(list));
    true
}

fn compact_render_ores(host: &dyn Host, core: Option<&ItemStack>) -> Vec<String> {
    let Some(core) = core else {
        return Vec::new();
    };
    if keys::keys(host).data_core != Some(core.item()) {
        return Vec::new();
    }
    let ores = data_core::read_ores(core);
    let mut ids = Vec::new();
    for (key, tag) in ores.iter() {
        if ids.len() >= COMPACT_RENDER_LIMIT {
            break;
        }
        let complete = matches!(tag, Tag::Int(value) if *value >= data_core::MAX_PROGRESS);
        if !complete {
            continue;
        }
        if let Some(id) = recipes::ore_display_id(host, &key.to_string_lossy()) {
            ids.push(id);
        }
    }
    ids
}

fn component_level(host: &dyn Host, items: &[Option<ItemStack>]) -> i32 {
    items
        .get(menu::COMPONENT_SLOT)
        .and_then(Option::as_ref)
        .map_or(0, |stack| ModUtils::get_component_level(host, stack))
}

fn crystal_stack(host: &dyn Host, roll: i32) -> Option<ItemStack> {
    let id = content::crystal_id(content::crystal_id_for_roll(roll));
    let key = utils::resolve_item_key(host, &id)?;
    Some(ItemStack::of(key))
}

/// Estado de um tick de producao; o `run` devolve os campos ao fim do tick.
struct Tick<'a> {
    host: &'a mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    compact: bool,
    items: &'a mut [Option<ItemStack>],
    handler: RestrictedItemStackHandler,
    rng: LegacyRandom,
    energy: i32,
    progress: i32,
    max_progress: i32,
    active: bool,
    status: i32,
    verify: i32,
    structure: i32,
    last_component_level: i32,
    render_item: String,
    render_dirty: bool,
    machine_level: i32,
    changed: bool,
}

impl Tick<'_> {
    fn slot(&self, slot: usize) -> Option<&ItemStack> {
        self.items.get(slot).and_then(Option::as_ref)
    }

    fn set_slot(&mut self, slot: usize, stack: Option<ItemStack>) {
        if let Some(cell) = self.items.get_mut(slot) {
            *cell = stack;
        }
    }

    fn fuel_slot(&self) -> usize {
        if self.compact {
            menu::COMPACT_FUEL_SLOT
        } else {
            menu::MINER_FUEL_SLOT
        }
    }

    fn has_output_space(&self) -> bool {
        menu::OUTPUT_SLOTS
            .iter()
            .any(|&index| self.items.get(index).is_none_or(Option::is_none))
    }

    fn has_late_output(&self) -> bool {
        [7usize, 8]
            .iter()
            .any(|&index| self.items.get(index).is_some_and(Option::is_some))
    }

    fn has_ores_in_data_core(&self) -> bool {
        let Some(core) = self.slot(menu::COMPACT_DATA_CORE_SLOT) else {
            return false;
        };
        keys::keys(&*self.host).data_core == Some(core.item())
            && data_core::complete_count(core) > 0
    }

    /// `verifySolidFuel`: queima combustivel do slot de fuel enquanto couber no buffer.
    fn verify_solid_fuel(&mut self) -> bool {
        let slot = self.fuel_slot();
        let Some(stack) = self.slot(slot) else {
            return false;
        };
        let Some(burn_time) = self.host.item_burn_time(stack.item()) else {
            return false;
        };
        let burn_time = burn_time * FUEL_MULTIPLIER;
        if burn_time <= 1 {
            return false;
        }
        let mut changed = false;
        loop {
            if ENERGY_CAPACITY - self.energy < burn_time {
                break;
            }
            let Some(count) = self.slot(slot).map(ItemStack::count) else {
                break;
            };
            if count == 0 {
                break;
            }
            self.energy += burn_time;
            if count <= 1 {
                self.set_slot(slot, None);
            } else if let Some(fuel) = self.items.get_mut(slot).and_then(Option::as_mut) {
                let _ = fuel.set_count(count - 1);
            }
            changed = true;
        }
        changed
    }

    /// `getEnergyCost`: `max((nivel+1) * 100 * (max(speed,2) + nivel) + strength*10, 1)`.
    fn energy_cost(&self) -> i32 {
        let base = (self.machine_level + 1) * ENERGY_PER_OPERATION_BASE;
        let speed = ModUtils::get_speed(&*self.host, &*self.items, &menu::UPGRADE_SLOTS, &self.handler)
            .max(2)
            + self.machine_level;
        let strength =
            ModUtils::get_strength(&*self.host, &*self.items, &menu::UPGRADE_SLOTS, &self.handler) * 10;
        (base * speed + strength).max(1)
    }

    /// `setMaxProgress`/`getMaxProgress`.
    fn compute_max_progress(&self) -> i32 {
        let speed = ModUtils::get_speed(&*self.host, &*self.items, &menu::UPGRADE_SLOTS, &self.handler);
        let ancestral = self.slot(menu::COMPONENT_SLOT).is_some_and(|stack| {
            utils::resolve_item_key(&*self.host, infinity_nexus_core::content::ANCESTRAL_COMPONENT)
                == Some(stack.item())
        });
        if ancestral && speed == 16 {
            return 1;
        }
        let duration = if self.compact {
            120
        } else if self.structure == 0 {
            240
        } else {
            120
        };
        (duration / (self.machine_level + 1 + speed).max(1)).max(1)
    }

    /// `setActive`: guarda `active` e acerta o `lit` do bloco.
    fn set_active(&mut self, active: bool) {
        self.active = active;
        let target = if active {
            9 + self.machine_level
        } else {
            self.machine_level
        }
        .clamp(0, 17)
        .to_string();
        if self
            .level
            .block_property(&*self.host, self.pos, "lit")
            .as_deref()
            != Some(target.as_str())
        {
            self.host.set_block_property(self.pos, "lit", &target);
        }
    }

    /// `addOutput`: junta nos slots de saida existentes e depois ocupa os vazios.
    /// Devolve `true` se todo o monte coube.
    fn add_output(&mut self, output: ItemStack) -> bool {
        let mut remaining = output.count();
        if remaining == 0 {
            return false;
        }
        for &index in &menu::OUTPUT_SLOTS {
            if remaining == 0 {
                break;
            }
            let Some(existing) = self.items.get_mut(index).and_then(Option::as_mut) else {
                continue;
            };
            if !utils::is_same_item_same_components(existing, &output) {
                continue;
            }
            let max = utils::effective_max_stack_size(&*self.host, existing).clamp(1, 64);
            if existing.count() >= max {
                continue;
            }
            let moved = remaining.min(max - existing.count());
            if moved == 0 || existing.grow(moved).is_err() {
                continue;
            }
            self.changed = true;
            remaining -= moved;
        }
        for &index in &menu::OUTPUT_SLOTS {
            if remaining == 0 {
                break;
            }
            if self.items.get(index).is_some_and(Option::is_some) {
                continue;
            }
            let max = utils::effective_max_stack_size(&*self.host, &output).clamp(1, 64);
            let moved = remaining.min(max);
            let Some(placed) = utils::copy_with_count(&output, moved) else {
                break;
            };
            self.set_slot(index, Some(placed));
            self.changed = true;
            remaining -= moved;
        }
        remaining == 0
    }

    /// `getPickaxe` + fortuna: encantamentos do slot de picareta/livro (miner: 14, compact: 15).
    fn pickaxe_stack(&self) -> Option<&ItemStack> {
        let slot = if self.compact {
            menu::COMPACT_FORTUNE_SLOT
        } else {
            menu::MINER_FORTUNE_SLOT
        };
        self.slot(slot)
    }

    fn pickaxe_fortune(&self) -> i32 {
        self.pickaxe_stack().map_or(0, recipes::pickaxe_fortune)
    }

    /// `hasSilkTouch`: so vale com `miner_can_be_use_silk_touch` ligado na config.
    fn has_silk_touch(&self) -> bool {
        config::silk_touch_enabled()
            && self
                .pickaxe_stack()
                .is_some_and(recipes::pickaxe_silk_touch)
    }

    /// Sorteio dos cristais (`crystalChance <= machineLevel + 1`).
    fn roll_crystals(&mut self) {
        let machine_level = self.machine_level;
        let bound = 100 * machine_level.max(1);
        let crystal_chance = self.rng.next_int_bound(bound).unwrap_or(0);
        if crystal_chance > machine_level + 1 {
            return;
        }
        let limit = if self.compact {
            crystal_chance.min(8)
        } else {
            crystal_chance
        };
        for roll in 1..=limit {
            let value = if self.compact { roll } else { roll.min(8) };
            let Some(crystal) = crystal_stack(&*self.host, value) else {
                continue;
            };
            self.add_output(crystal);
        }
    }

    /// `useComponent`: gasta um uso do componente do slot 13.
    fn use_component(&mut self) {
        let mut component = self
            .items
            .get_mut(menu::COMPONENT_SLOT)
            .and_then(|cell| cell.take());
        if component.is_none() {
            return;
        }
        ModUtils::use_component(&mut *self.host, &mut component, self.level, self.pos);
        let stack = component.filter(|stack| stack.count() > 0);
        self.set_slot(menu::COMPONENT_SLOT, stack);
        self.changed = true;
    }

    fn play_break_sound(&mut self, pitch: f32) {
        if ModUtils::get_muffler(&*self.host, &*self.items, &menu::UPGRADE_SLOTS, &self.handler) <= 0 {
            SoundUtils::play_sound(
                &mut *self.host,
                self.level,
                self.pos,
                SoundSource::Blocks,
                SOUND_BREAK,
                0.1,
                pitch,
            );
        }
    }

    fn set_render_item(&mut self, id: &str) {
        if self.render_item != id {
            self.render_item.clear();
            self.render_item.push_str(id);
            self.render_dirty = true;
        }
    }

    fn play_particles(&mut self) {
        let Some(key) = PORTAL_PARTICLE.get().copied() else {
            return;
        };
        let options = ParticleOptions::simple(key);
        let at = [
            f64::from(self.pos[0]) + 0.5,
            f64::from(self.pos[1]) + 1.0,
            f64::from(self.pos[2]) + 0.5,
        ];
        let _ = self.level.send_particles(
            &mut *self.host,
            &options,
            None,
            at,
            [0.0; 3],
            PORTAL_PARTICLE_SPEED,
            PORTAL_PARTICLES,
        );
    }

    /// `getOutputItem`: sorteia um bloco da caixa abaixo do minerador e resolve a receita.
    fn miner_output(&mut self, fortune: i32) -> Option<ItemStack> {
        let level_match = if self.machine_level == 8 {
            7
        } else {
            self.machine_level
        };
        let radio = level_match / 2 + 1;
        let start_x = self.pos[0] - radio;
        let start_y = self.pos[1] - ((level_match + 4) / 2 * 2);
        let start_z = self.pos[2] - radio;
        let end_x = self.pos[0] + radio;
        let end_y = self.pos[1] - 2;
        let end_z = self.pos[2] + radio;
        let x = start_x + self.rng.next_int_bound(end_x - start_x + 1).unwrap_or(0);
        let y = start_y + self.rng.next_int_bound(end_y - start_y + 1).unwrap_or(0);
        let z = start_z + self.rng.next_int_bound(end_z - start_z + 1).unwrap_or(0);
        let state = self.level.block_state(&*self.host, [x, y, z])?;
        let name = self.host.block_state_string(state)?;
        let id = recipes::block_id_of(&name);
        if matches!(
            id,
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
        ) {
            return None;
        }
        self.set_render_item(id);
        let recipe = recipes::find_for_block(&*self.host, state, self.machine_level + 1)?;
        if self.has_silk_touch() {
            if let Some(output) = recipes::block_item_stack(&*self.host, state) {
                return Some(output);
            }
        }
        let mut output = recipes::resolve_output(&*self.host, &recipe)?;
        recipes::apply_fortune(&recipe, &mut output, fortune, &mut self.rng);
        Some(output)
    }

    /// `MinerBlockEntity.craft`.
    fn craft_miner(&mut self) -> bool {
        let fortune = self.pickaxe_fortune();
        if let Some(output) = self.miner_output(fortune) {
            if !self.add_output(output) {
                return false;
            }
        }
        self.roll_crystals();
        self.use_component();
        self.play_break_sound(1.0);
        true
    }

    /// `CompactMinerBlockEntity.craft`.
    fn craft_compact(&mut self) -> bool {
        let Some(core) = self.slot(menu::COMPACT_DATA_CORE_SLOT).cloned() else {
            return false;
        };
        if keys::keys(&*self.host).data_core != Some(core.item()) {
            return false;
        }
        let Some(ore_name) = data_core::select_random_complete(&core, &mut self.rng) else {
            return false;
        };
        let recipe = recipes::find_by_ore_name(&*self.host, &ore_name, self.machine_level + 1);
        let silk = self.has_silk_touch();
        let Some(mut output) = recipe.as_ref().and_then(|recipe| {
            let silk_output = if silk {
                recipes::silk_touch_output(&*self.host, recipe)
            } else {
                None
            };
            silk_output.or_else(|| recipes::resolve_output(&*self.host, recipe))
        }) else {
            return false;
        };
        let fortune = self.pickaxe_fortune();
        let allows_fortune = recipe.as_ref().is_none_or(|recipe| recipe.fortune);
        if allows_fortune && fortune > 0 {
            let clamped = fortune.min(recipes::MAX_FORTUNE_LEVEL);
            let bonus = self.rng.next_int_bound(clamped + 1).unwrap_or(0);
            if bonus > 0 {
                let _ = output.grow(bonus as u32);
            }
        }
        let machine_bonus = self.machine_level / 3;
        if machine_bonus > 0 && self.rng.next_float() < 0.3 {
            let _ = output.grow(machine_bonus as u32);
        }
        let max = utils::effective_max_stack_size(&*self.host, &output).clamp(1, 64);
        if output.count() > max {
            let _ = output.set_count(max);
        }
        if !self.add_output(output) {
            return false;
        }
        self.roll_crystals();
        self.use_component();
        self.play_break_sound(0.8);
        true
    }

    /// Alvo (coordenadas e dimensao) gravado na linking tool do slot 15.
    fn link_coords(&self) -> Option<LinkTarget> {
        let stack = self.slot(menu::MINER_LINK_SLOT)?;
        if keys::keys(&*self.host).linking_tool != Some(stack.item()) {
            return None;
        }
        utils::effective_component(&*self.host, stack, &LINKINGTOOL_COORDS_COMPONENT)
    }

    /// `pushOutputsToLink`: empurra os slots de saida para o inventario linkado (ou
    /// solta a propria linking tool quando o alvo e o proprio minerador). Nao linka
    /// quando a dimensao do alvo e diferente da dimensao do minerador.
    fn push_outputs_to_link(&mut self) {
        let Some(target) = self.link_coords() else {
            return;
        };
        let Some(dimension) = self.level.dimension().id(&*self.host) else {
            return;
        };
        if target.dimension != dimension {
            return;
        }
        if target.pos == self.pos {
            let Some(link) = self.slot(menu::MINER_LINK_SLOT).cloned() else {
                return;
            };
            let count = link.count();
            let drop = utils::copy_with_count(&link, 1);
            if count <= 1 {
                self.set_slot(menu::MINER_LINK_SLOT, None);
            } else if let Some(stack) = self
                .items
                .get_mut(menu::MINER_LINK_SLOT)
                .and_then(Option::as_mut)
            {
                let _ = stack.set_count(count - 1);
            }
            if let Some(drop) = drop {
                let at = [
                    f64::from(self.pos[0]) + 0.5,
                    f64::from(self.pos[1]) + 1.0,
                    f64::from(self.pos[2]) + 0.5,
                ];
                let _ = self
                    .level
                    .spawn_item(&mut *self.host, at[0], at[1], at[2], drop, 10);
            }
            self.changed = true;
            return;
        }
        let Some(capability) =
            self.level
                .capability(&mut *self.host, &ITEMS, target.pos, None)
        else {
            return;
        };
        for &index in &menu::OUTPUT_SLOTS {
            let Some(stack) = self.slot(index).cloned() else {
                continue;
            };
            let amount = stack.count();
            if amount == 0 {
                continue;
            }
            let resource = ItemResource::of(&stack);
            let inserted = self.host.transaction(|host, tx| -> Result<u32, ()> {
                let moved = capability.insert_any(host, tx, &resource, amount);
                if moved == 0 {
                    Err(())
                } else {
                    Ok(moved)
                }
            });
            let Ok(moved) = inserted else {
                continue;
            };
            let moved = moved.min(amount);
            if moved >= amount {
                self.set_slot(index, None);
            } else if let Some(existing) = self.items.get_mut(index).and_then(Option::as_mut) {
                let _ = existing.set_count(amount - moved);
            }
            self.changed = true;
        }
    }

    /// `transferOutputsIfNeeded`: esvazia os slots 7/8 para o link e para o pusher.
    fn transfer_outputs_if_needed(&mut self) {
        if !self.has_late_output() {
            return;
        }
        self.push_outputs_to_link();
        if ModUtils::get_pusher(&*self.host, &*self.items, &menu::UPGRADE_SLOTS, &self.handler) {
            ModUtils::eject_items_whe_pusher(
                &mut *self.host,
                self.level,
                self.pos,
                &menu::UPGRADE_SLOTS,
                &menu::OUTPUT_SLOTS,
                &mut *self.items,
                &self.handler,
            );
            self.changed = true;
        }
    }

    /// `tickMachine` dos dois mineradores.
    fn run(&mut self) {
        if self.verify_solid_fuel() {
            self.changed = true;
        }
        let powered = self
            .level
            .best_neighbor_signal(&*self.host, self.pos)
            .unwrap_or(0)
            > 0;
        let component_level = component_level(&*self.host, &*self.items);
        self.machine_level = (component_level - 1).clamp(0, 8);
        let has_component = component_level > 0;

        if !self.compact && component_level != self.last_component_level {
            self.last_component_level = component_level;
            self.verify = MAX_VERIFY;
        }
        if !self.compact && self.verify >= MAX_VERIFY {
            let valid = has_component
                && structure::has_structure(
                    &mut *self.host,
                    self.level,
                    self.pos,
                    component_level,
                    Some(&mut *self.items),
                    false,
                );
            self.structure = if valid { 1 } else { 0 };
            self.verify = 0;
        }
        if !self.compact {
            self.verify += 1;
        }
        let has_structure = self.structure > 0;
        if !self.compact && has_structure {
            self.play_particles();
        }
        let has_energy = self.energy >= self.energy_cost();
        let mut has_output = self.has_output_space();
        let has_ores = self.compact && self.has_ores_in_data_core();

        let mut status = 0;
        if powered {
            status |= 1;
        }
        if has_component {
            status |= 2;
        }
        if has_energy {
            status |= 4;
        }
        if !self.compact && has_structure {
            status |= 8;
        }
        if has_output {
            status |= 0x10;
        }
        if has_ores {
            status |= 0x20;
        }

        if !self.compact
            && !has_output
            && !powered
            && has_component
            && has_energy
            && has_structure
            && self.has_late_output()
        {
            self.transfer_outputs_if_needed();
            has_output = self.has_output_space();
            if has_output {
                status |= 0x10;
            }
        }

        let can_work = !powered
            && has_component
            && has_output
            && has_energy
            && if self.compact {
                has_ores
            } else {
                has_structure
            };
        if !can_work {
            self.progress = 0;
            self.set_active(false);
            self.status = status;
            return;
        }
        status |= 0x20;
        self.max_progress = self.compute_max_progress();
        if self.progress >= self.max_progress {
            let crafted = if self.compact {
                self.craft_compact()
            } else {
                self.craft_miner()
            };
            if crafted {
                self.progress = 0;
                let cost = self.energy_cost();
                self.energy = (self.energy - cost).max(0);
                if !self.compact {
                    self.transfer_outputs_if_needed();
                }
                self.set_active(true);
                self.status = status | 0x40;
            } else {
                self.set_active(false);
                self.status = status;
            }
        } else {
            self.progress += 1;
            self.set_active(true);
            self.status = status | 0x40;
        }
    }
}

fn tick_machine(
    host: &mut dyn ServerHost,
    pos: [i32; 3],
    compact: bool,
    nbt: &mut Compound,
    items: &mut [Option<ItemStack>],
    data: &mut [i32],
) -> bool {
    let Some(level) = host.level(host.dimension()) else {
        return false;
    };
    let rng = level
        .random(&*host)
        .unwrap_or_else(|| LegacyRandom::new(0));
    let initial_rng_state = rng.state();
    let slots = items.len();
    let mut tick = Tick {
        host: &mut *host,
        level,
        pos,
        compact,
        items: &mut *items,
        handler: RestrictedItemStackHandler::new(slots),
        rng,
        energy: get_i32(nbt, KEY_ENERGY),
        progress: get_i32(nbt, KEY_PROGRESS),
        max_progress: get_i32(nbt, KEY_MAX_PROGRESS),
        active: get_bool(nbt, KEY_ACTIVE),
        status: get_i32(nbt, KEY_STATUS),
        verify: get_i32(nbt, KEY_VERIFY),
        structure: get_i32(nbt, KEY_STRUCTURE),
        last_component_level: get_i32(nbt, KEY_LAST_COMPONENT_LEVEL),
        render_item: get_string(nbt, KEY_RENDER_ITEM).unwrap_or_default(),
        render_dirty: false,
        machine_level: 0,
        changed: false,
    };
    tick.run();
    let Tick {
        host,
        level,
        items,
        rng,
        energy,
        progress,
        max_progress,
        active,
        status,
        verify,
        structure,
        last_component_level,
        render_item,
        render_dirty,
        changed,
        handler,
        ..
    } = tick;
    infinity_nexus_core::release_handler(handler);

    if rng.state() != initial_rng_state {
        let _ = level.set_random(&mut *host, rng);
    }

    let mut dirty = changed;
    set_i32(nbt, KEY_ENERGY, energy, &mut dirty);
    set_i32(nbt, KEY_PROGRESS, progress, &mut dirty);
    set_i32(nbt, KEY_MAX_PROGRESS, max_progress, &mut dirty);
    set_bool(nbt, KEY_ACTIVE, active, &mut dirty);
    set_i32(nbt, KEY_STATUS, status, &mut dirty);
    set_i32(nbt, KEY_VERIFY, verify, &mut dirty);
    set_i32(nbt, KEY_STRUCTURE, structure, &mut dirty);
    set_i32(nbt, KEY_LAST_COMPONENT_LEVEL, last_component_level, &mut dirty);

    let mut render_changed = false;
    if compact {
        let ores = compact_render_ores(&*host, items.get(menu::COMPACT_DATA_CORE_SLOT).and_then(Option::as_ref));
        if set_string_list(nbt, KEY_RENDER_ORES, &ores) {
            dirty = true;
            render_changed = true;
        }
    } else if render_dirty {
        let _ = set_string(nbt, KEY_RENDER_ITEM, &render_item);
        dirty = true;
        render_changed = true;
    }
    if render_changed {
        host.block_entity_sync(pos);
    }

    let coords = if compact {
        None
    } else {
        items
            .get(menu::MINER_LINK_SLOT)
            .and_then(Option::as_ref)
            .filter(|stack| keys::keys(&*host).linking_tool == Some(stack.item()))
            .and_then(|stack| {
                utils::effective_component(&*host, stack, &LINKINGTOOL_COORDS_COMPONENT)
            })
    };
    let [link_x, link_y, link_z] = coords.map_or([0, 0, 0], |target| target.pos);
    let values = [
        progress,
        max_progress,
        menu::encode_lo(energy),
        menu::encode_hi(energy),
        menu::encode_lo(ENERGY_CAPACITY),
        menu::encode_hi(ENERGY_CAPACITY),
        status,
        if active { 1 } else { 0 },
        link_x,
        link_y,
        link_z,
    ];
    for (index, value) in values.into_iter().enumerate() {
        if index >= data.len() {
            break;
        }
        if data[index] != value {
            data[index] = value;
            dirty = true;
        }
    }
    dirty
}

fn draw_item_model(
    draw: &mut dyn BlockEntityDrawContext,
    stack: &ItemStack,
    scale: f32,
    rotation: f32,
) {
    draw.push();
    draw.translate([0.5, ITEM_DRAW_HEIGHT, 0.5]);
    draw.scale([scale, scale, scale]);
    draw.rotate_about([0.0, -1.0, 0.0], rotation, [0.0, 0.0, 0.0]);
    let _ = draw.item(stack, ItemDisplayContext::Fixed, None, 0);
    draw.pop();
}

fn draw_miner_render(host: &dyn ClientHost, draw: &mut dyn BlockEntityDrawContext, id: &str) {
    let Some(item_key) = utils::resolve_item_key(host, id) else {
        return;
    };
    let item = ItemStack::of(item_key);
    let glass_id = content::clear_glass_id("white");
    let glass = utils::resolve_item_key(host, &glass_id).map(ItemStack::of);
    let rotation = draw.animation_time() * ROTATION_DEGREES_PER_TICK;
    draw_item_model(draw, &item, ITEM_DRAW_SCALE, rotation as f32);
    if let Some(glass) = glass {
        draw_item_model(draw, &glass, GLASS_DRAW_SCALE, rotation as f32);
    }
}

fn draw_compact_render(host: &dyn ClientHost, draw: &mut dyn BlockEntityDrawContext, ids: &[String]) {
    let spacing = 0.2_f32 - 0.2_f32 / 15.0;
    let start = spacing;
    for (index, id) in ids.iter().take(COMPACT_RENDER_LIMIT).enumerate() {
        let Some(item_key) = utils::resolve_item_key(host, id) else {
            continue;
        };
        let stack = ItemStack::of(item_key);
        let row = index / 4;
        let col = index % 4;
        let x = start + col as f32 * spacing;
        let z = start + row as f32 * spacing;
        draw.push();
        draw.translate([x, COMPACT_DRAW_Y, z]);
        draw.rotate_about([1.0, 0.0, 0.0], 90.0, [0.0, 0.0, 0.0]);
        draw.scale([0.25, 0.25, 0.25]);
        let _ = draw.item(&stack, ItemDisplayContext::Fixed, None, 0);
        draw.pop();
    }
}

/// Part do block entity dos mineradores (um por tipo: `miner` e `compact_miner`).
pub struct MinerPart {
    compact: bool,
}

impl MinerPart {
    pub const fn new(compact: bool) -> Self {
        Self { compact }
    }
}

#[mod_api::horizon_part]
impl BlockPart for MinerPart {}

#[mod_api::horizon_part]
impl BlockEntityPart for MinerPart {
    fn block_entity(
        &self,
        _level: LevelSide,
        _event: &mut BlockEntityEvent<'_>,
    ) -> Option<Compound> {
        Some(initial_nbt())
    }

    fn block_entity_ticks(&self, _host: &dyn Host, event: &mut BlockEntityTicksEvent<'_>) {
        event.ticks = true;
    }

    fn block_entity_tick(&self, host: &mut dyn ServerHost, event: &mut BlockEntityTickEvent<'_>) {
        let pos = event.pos;
        let entity = &mut *event.entity;
        let slots = menu::slot_count(self.compact);
        if entity.items.len() != slots {
            entity.items.resize(slots, None);
        }
        let data_len = menu::data_slot_count(self.compact);
        if entity.data.len() != data_len {
            entity.data.resize(data_len, 0);
        }
        let changed = tick_machine(
            host,
            pos,
            self.compact,
            &mut entity.nbt,
            &mut entity.items,
            &mut entity.data,
        );
        *event.reply = if changed {
            BlockEntityTickReply::Changed
        } else {
            BlockEntityTickReply::Unchanged
        };
    }

    fn block_entity_update_tag(
        &self,
        event: &mut BlockEntityUpdateTagEvent<'_>,
    ) -> Option<Compound> {
        Some(event.entity.nbt.clone())
    }

    fn block_entity_submit(&self, host: &dyn ClientHost, event: &mut BlockEntitySubmitEvent<'_>) {
        if self.compact {
            let ids = get_string_list(&event.entity.nbt, KEY_RENDER_ORES);
            if ids.is_empty() {
                return;
            }
            draw_compact_render(host, &mut *event.draw, &ids);
        } else {
            let Some(id) = get_string(&event.entity.nbt, KEY_RENDER_ITEM) else {
                return;
            };
            if id.is_empty() {
                return;
            }
            draw_miner_render(host, &mut *event.draw, &id);
        }
    }

    fn screen(&self, _host: &dyn Host, _event: &mut ScreenEvent<'_>) -> Option<Screen> {
        Some(menu::screen(self.compact))
    }

    fn screen_draw(&self, host: &dyn ClientHost, event: &mut ScreenDrawEvent<'_>) {
        menu::draw_screen(
            self.compact,
            host,
            event.data,
            &mut *event.draw,
            event.origin,
        );
    }

    fn screen_click(&self, _host: &dyn ClientHost, event: &mut ScreenClickEvent<'_>) -> Option<i32> {
        menu::screen_click(self.compact, event.at, event.right)
    }

    fn screen_tooltip(&self, host: &dyn ClientHost, event: &mut ScreenTooltipEvent<'_>) {
        menu::screen_tooltip(self.compact, host, event.data, event.at, &mut *event.lines);
    }

    /// Botao "A" do GuiMiner (`makeStructure`): valida a distancia, atualiza a
    /// estrutura consumindo o slot 17 e marca `verify = 15`.
    fn menu_button(&self, host: &mut dyn ServerHost, event: &mut MenuButtonEvent<'_>) {
        if self.compact || event.context.id != menu::BUTTON_ASSEMBLE {
            return;
        }
        let pos = event.context.pos;
        if let Some(player) = host.player(event.context.player) {
            if let Some(at) = player.entity().position(&*host) {
                let dx = at[0] - (f64::from(pos[0]) + 0.5);
                let dy = at[1] - (f64::from(pos[1]) + 0.5);
                let dz = at[2] - (f64::from(pos[2]) + 0.5);
                if dx * dx + dy * dy + dz * dz > 64.0 {
                    return;
                }
            }
        }
        let Some(level) = host.level(host.dimension()) else {
            return;
        };
        let entity = &mut *event.entity;
        let slots = menu::slot_count(false);
        if entity.items.len() != slots {
            entity.items.resize(slots, None);
        }
        let component_level = component_level(&*host, &entity.items);
        if component_level <= 0 {
            return;
        }
        let placed = structure::has_structure(
            host,
            level,
            pos,
            component_level,
            Some(&mut entity.items),
            true,
        );
        let mut changed = false;
        set_i32(
            &mut entity.nbt,
            KEY_STRUCTURE,
            if placed { 1 } else { 0 },
            &mut changed,
        );
        set_i32(&mut entity.nbt, KEY_VERIFY, MAX_VERIFY, &mut changed);
    }

    fn can_place_item(&self, event: &mut CanPlaceItemEvent<'_>) -> Option<bool> {
        let keys = keys::cached()?;
        let slot = event.slot as usize;
        if slot >= menu::slot_count(self.compact) {
            return Some(false);
        }
        Some(menu::slot_accepts(keys, self.compact, slot, event.stack))
    }
}
