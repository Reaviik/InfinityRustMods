//! Estado de runtime do controlador de multiblock (NeoForge:
//! `MultiblockControllerBase`, `MultiblockPersistenceController`,
//! `MultiblockDefinitionController` e `MultiblockUpgradeController`).
//!
//! Os campos persistidos ficam no `Compound` do block entity (`Definition`,
//! `Formed`, `Rotation`, `Origin`, `Members`). Os campos efemeros do runtime
//! (`structureValidated`, `lastValidationTick`, `capabilitySyncPending`,
//! `configuredDefinition` e os contadores de upgrade) ficam num mapa global
//! por `(dimensao, pos)`, no lado do servidor: recriados no load do chunk como
//! no Java e sem sujar o chunk a cada tick.
//!
//! `[API]` P3-5 (backing fixo de 54 slots): o container do BE no Horizon tem
//! 54 slots fixos (`BlockEntityRef::item_slot`/`set_item_slot`, declarados em
//! `lib.rs` via `ModContainer`, limite do save-format do motor). O Java troca
//! `ItemStack[]` em `MultiblockSlotController.replaceInventory` e aceita
//! `item_slots`/`inventorySize` arbitrarios. Aqui o runtime guarda o layout
//! logico completo (`Runtime::item_slots`, `inventory_size`) para replicar
//! `MultiblockItemHandler`/regras/filtros, mas so os slots `0..54` existem no
//! host: slots logicos `>=54` nao sao expostos pela capability (`item_handler_size`
//! limita a 54), nao aparecem no menu/rede (`screen_layout_for` trunca em 54) e
//! `clear_excess_item_slots` limpa do host qualquer stack alem do tamanho
//! logico (como a copia `min(anterior, novo)` do Java). Como nao ha API de
//! container de BE redimensionavel/maior (`BlockEntityDataView::item_slots` e'
//! somente leitura; `ModContainer::MAX_SLOTS` so vale na declaracao estatica
//! do bloco), definicoes com mais de 54 slots logicos perdem acesso aos slots
//! `>=54` (com `log::warn!` na configuracao e ao descartar stacks). API
//! necessaria: container de BE redimensionavel (ou declaracao dinamica de
//! `ModContainer` por BE) para igualar o `replaceInventory` do Java.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use mod_api::{
    BlockState, Compound, Direction, Host, HostBlockStates, ItemStack, LevelRef, ServerHost,
    StructureMirror, StructureRotation, Tag,
};

use infinity_nexus_core::utils::{
    compound_get, compound_remove, copy_with_count, effective_max_stack_size, tag_as_bool,
};

use crate::definitions::layout::{MultiblockMenuLayout, SlotPlacement};
use crate::definitions::registry;
use crate::definitions::types::{
    parse_direction, upgrade_math, ItemSlot, ItemSlotRole, MultiblockDefinition, SlotLock,
    UpgradeBonus, UpgradeModifier,
};
use crate::query::BlockQuery;
use crate::recipe_state::{self, RecipeRuntime, RecipeSnapshot};

pub const KEY_DEFINITION: &str = "Definition";
pub const KEY_FORMED: &str = "Formed";
pub const KEY_ROTATION: &str = "Rotation";
pub const KEY_ORIGIN: &str = "Origin";
pub const KEY_MEMBERS: &str = "Members";

// ---------------------------------------------------------------------------
// NBT
// ---------------------------------------------------------------------------

pub fn get_string(nbt: &Compound, key: &str) -> Option<String> {
    match compound_get(nbt, key) {
        Some(Tag::String(value)) => Some(value.to_string_lossy()),
        _ => None,
    }
}

pub fn get_bool(nbt: &Compound, key: &str) -> bool {
    compound_get(nbt, key).and_then(tag_as_bool).unwrap_or(false)
}

pub fn set_string(nbt: &mut Compound, key: &str, value: &str) -> bool {
    if get_string(nbt, key).as_deref() == Some(value) {
        return false;
    }
    nbt.insert(key.into(), Tag::String(value.into()));
    true
}

pub fn set_bool(nbt: &mut Compound, key: &str, value: bool) -> bool {
    if matches!(compound_get(nbt, key), Some(Tag::Byte(_))) && get_bool(nbt, key) == value {
        return false;
    }
    nbt.insert(key.into(), Tag::Byte(if value { 1 } else { 0 }));
    true
}

fn tag_i32(tag: &Tag) -> Option<i32> {
    match tag {
        Tag::Int(value) => Some(*value),
        Tag::Short(value) => Some(i32::from(*value)),
        Tag::Byte(value) => Some(i32::from(*value)),
        Tag::Long(value) => i32::try_from(*value).ok(),
        _ => None,
    }
}

/// Le um `BlockPos` de NBT: `IntArray [x,y,z]` (formato que escrevemos), lista
/// de 3 numeros ou compound `{x,y,z}` (tolerante a formatos antigos).
pub fn read_block_pos(tag: &Tag) -> Option<[i32; 3]> {
    match tag {
        Tag::IntArray(values) if values.len() >= 3 => Some([values[0], values[1], values[2]]),
        Tag::List(values) if values.len() >= 3 => Some([
            tag_i32(&values[0])?,
            tag_i32(&values[1])?,
            tag_i32(&values[2])?,
        ]),
        Tag::Compound(values) => {
            let x = compound_get(values, "x").and_then(tag_i32)?;
            let y = compound_get(values, "y").and_then(tag_i32)?;
            let z = compound_get(values, "z").and_then(tag_i32)?;
            Some([x, y, z])
        }
        _ => None,
    }
}

pub fn definition_id(nbt: &Compound) -> Option<String> {
    get_string(nbt, KEY_DEFINITION)
}

pub fn set_definition_id_key(nbt: &mut Compound, value: Option<&str>) -> bool {
    match value {
        Some(value) => set_string(nbt, KEY_DEFINITION, value),
        None => compound_remove(nbt, KEY_DEFINITION).is_some(),
    }
}

pub fn formed(nbt: &Compound) -> bool {
    get_bool(nbt, KEY_FORMED)
}

pub fn set_formed(nbt: &mut Compound, value: bool) -> bool {
    set_bool(nbt, KEY_FORMED, value)
}

pub fn origin(nbt: &Compound) -> [i32; 3] {
    compound_get(nbt, KEY_ORIGIN)
        .and_then(read_block_pos)
        .unwrap_or([0, 0, 0])
}

pub fn set_origin(nbt: &mut Compound, value: [i32; 3]) -> bool {
    if matches!(
        compound_get(nbt, KEY_ORIGIN),
        Some(Tag::IntArray(values)) if values.as_slice() == value.as_slice()
    ) {
        return false;
    }
    nbt.insert(KEY_ORIGIN.into(), Tag::IntArray(value.to_vec()));
    true
}

/// `BlockPos.CODEC` do Java: `Codec.INT_STREAM` de tamanho fixo 3 (`IntArray`
/// ou lista de 3 numeros); qualquer outra forma invalida a entrada.
fn read_member_pos(tag: &Tag) -> Option<[i32; 3]> {
    match tag {
        Tag::IntArray(values) if values.len() == 3 => Some([values[0], values[1], values[2]]),
        Tag::List(values) if values.len() == 3 => Some([
            tag_i32(&values[0])?,
            tag_i32(&values[1])?,
            tag_i32(&values[2])?,
        ]),
        _ => None,
    }
}

/// `Members` como `BlockPos.CODEC.listOf()` do Java: se a lista contiver
/// qualquer entrada invalida o codec falha inteiro e o load do Java usa a
/// lista vazia. Chave ausente/nao-lista tambem equivale a vazia.
pub fn members(nbt: &Compound) -> Vec<[i32; 3]> {
    match compound_get(nbt, KEY_MEMBERS) {
        Some(Tag::List(entries)) => {
            let mut members = Vec::with_capacity(entries.len());
            for entry in entries {
                match read_member_pos(entry) {
                    Some(position) => members.push(position),
                    None => return Vec::new(),
                }
            }
            members
        }
        _ => Vec::new(),
    }
}

/// Forma canonica de `Members` na serializacao do Java: `List` de
/// `IntArray[x,y,z]` (cada posicao com exatamente 3 ints).
pub(crate) fn members_canonical(nbt: &Compound) -> bool {
    matches!(
        compound_get(nbt, KEY_MEMBERS),
        Some(Tag::List(entries))
            if entries
                .iter()
                .all(|entry| matches!(entry, Tag::IntArray(values) if values.len() == 3))
    )
}

/// Compara `Members` com `value` sem alocar (mesma semantica de
/// `members(nbt) == value`, inclusive lista invalida equivalendo a vazia).
/// Usado no tick/validacao de estruturas grandes (o reactor tem 11137
/// posicoes) para nao decodificar a lista inteira so para descobrir que nada
/// mudou.
pub fn members_equal(nbt: &Compound, value: &[[i32; 3]]) -> bool {
    let Some(Tag::List(entries)) = compound_get(nbt, KEY_MEMBERS) else {
        return value.is_empty();
    };
    if entries
        .iter()
        .any(|entry| read_member_pos(entry).is_none())
    {
        return value.is_empty();
    }
    entries.len() == value.len()
        && entries
            .iter()
            .zip(value)
            .all(|(entry, expected)| read_member_pos(entry) == Some(*expected))
}

pub fn set_members(nbt: &mut Compound, value: &[[i32; 3]]) -> bool {
    if members_canonical(nbt) && members_equal(nbt, value) {
        return false;
    }
    let list = value
        .iter()
        .map(|position| Tag::IntArray(position.to_vec()))
        .collect();
    nbt.insert(KEY_MEMBERS.into(), Tag::List(list));
    true
}

// ---------------------------------------------------------------------------
// Rotacao
// ---------------------------------------------------------------------------

/// Nomes serializados do `Rotation.CODEC` do Java 26.4.1
/// (`Rotation.getSerializedName()`): `none`, `clockwise_90`, `180`,
/// `counterclockwise_90`.
pub fn rotation_name(rotation: StructureRotation) -> &'static str {
    match rotation {
        StructureRotation::Clockwise90 => "clockwise_90",
        StructureRotation::Clockwise180 => "180",
        StructureRotation::Counterclockwise90 => "counterclockwise_90",
        _ => "none",
    }
}

/// Le os nomes canonicos do Java (`none`, `clockwise_90`, `180`,
/// `counterclockwise_90`) e, por tolerancia a NBT antigo/legado, os nomes
/// maiusculos do enum e aliases (`NONE`, `CLOCKWISE_180`, `CW90`, `CW180`,
/// `CCW90`). Nome desconhecido vira `None` (como `orElse(Rotation.NONE)`).
pub fn rotation_from_name(value: &str) -> StructureRotation {
    match value.trim().to_ascii_lowercase().as_str() {
        "clockwise_90" | "cw90" => StructureRotation::Clockwise90,
        "clockwise_180" | "180" | "cw180" => StructureRotation::Clockwise180,
        "counterclockwise_90" | "counter_clockwise_90" | "ccw90" => {
            StructureRotation::Counterclockwise90
        }
        _ => StructureRotation::None,
    }
}

pub fn rotation(nbt: &Compound) -> StructureRotation {
    get_string(nbt, KEY_ROTATION)
        .map(|value| rotation_from_name(&value))
        .unwrap_or(StructureRotation::None)
}

pub fn set_rotation(nbt: &mut Compound, value: StructureRotation) -> bool {
    let name = rotation_name(value);
    if get_string(nbt, KEY_ROTATION).as_deref() == Some(name) {
        return false;
    }
    nbt.insert(KEY_ROTATION.into(), Tag::String(name.into()));
    true
}

/// `MultiblockControllerBlock.rotationFromFacing`.
pub fn rotation_from_facing(facing: Direction) -> StructureRotation {
    match facing {
        Direction::North => StructureRotation::Clockwise180,
        Direction::East => StructureRotation::Counterclockwise90,
        Direction::South => StructureRotation::None,
        Direction::West => StructureRotation::Clockwise90,
        _ => StructureRotation::None,
    }
}

/// `MultiblockControllerBlock.modelRotation`.
pub fn model_rotation(facing: Direction) -> StructureRotation {
    match facing {
        Direction::East => StructureRotation::Clockwise90,
        Direction::South => StructureRotation::Clockwise180,
        Direction::West => StructureRotation::Counterclockwise90,
        _ => StructureRotation::None,
    }
}

/// `MultiblockControllerBlock.inverseRotation`.
pub fn inverse_rotation(rotation: StructureRotation) -> StructureRotation {
    match rotation {
        StructureRotation::Clockwise90 => StructureRotation::Counterclockwise90,
        StructureRotation::Clockwise180 => StructureRotation::Clockwise180,
        StructureRotation::Counterclockwise90 => StructureRotation::Clockwise90,
        _ => StructureRotation::None,
    }
}

/// Valor da propriedade `facing` para uma direcao.
pub fn direction_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Down => "down",
        Direction::Up => "up",
        Direction::North => "north",
        Direction::South => "south",
        Direction::West => "west",
        Direction::East => "east",
    }
}

/// `Direction.fromYaw` para as direcoes horizontais (yaw 0=S, 90=W, 180=N,
/// 270/-90=E), como `Entity.getDirection()`.
pub fn horizontal_from_yaw(yaw: f32) -> Direction {
    let quadrant = ((yaw / 90.0 + 0.5).floor() as i32) & 3;
    match quadrant {
        0 => Direction::South,
        1 => Direction::West,
        2 => Direction::North,
        _ => Direction::East,
    }
}

/// `StructureRotation.rotate(Direction)`.
pub fn rotate_direction(facing: Direction, rotation: StructureRotation) -> Direction {
    match rotation {
        StructureRotation::Clockwise90 => match facing {
            Direction::North => Direction::East,
            Direction::East => Direction::South,
            Direction::South => Direction::West,
            Direction::West => Direction::North,
            _ => facing,
        },
        StructureRotation::Clockwise180 => match facing {
            Direction::North => Direction::South,
            Direction::South => Direction::North,
            Direction::East => Direction::West,
            Direction::West => Direction::East,
            _ => facing,
        },
        StructureRotation::Counterclockwise90 => match facing {
            Direction::North => Direction::West,
            Direction::West => Direction::South,
            Direction::South => Direction::East,
            Direction::East => Direction::North,
            _ => facing,
        },
        _ => facing,
    }
}

/// `StructureMirror.mirror(Direction)`: `LeftRight` troca norte/sul e
/// `FrontBack` troca leste/oeste (como documentado no SDK).
pub fn mirror_direction(facing: Direction, mirror: StructureMirror) -> Direction {
    match mirror {
        StructureMirror::LeftRight => match facing {
            Direction::North => Direction::South,
            Direction::South => Direction::North,
            _ => facing,
        },
        StructureMirror::FrontBack => match facing {
            Direction::East => Direction::West,
            Direction::West => Direction::East,
            _ => facing,
        },
        _ => facing,
    }
}

/// `state.getValue(booleanProperty)` com o metadata do host.
pub fn flag_from_state(host: &dyn Host, state: BlockState, key: &str) -> bool {
    let metadata = host.block_states();
    matches!(state.property(&metadata, key), Ok(Some("true")))
}

/// `state.getValue(FACING)` (default NORTH como no bloco).
pub fn facing_from_state(host: &dyn Host, state: BlockState) -> Direction {
    let metadata = host.block_states();
    match state.property(&metadata, "facing").ok().flatten() {
        Some(value) => parse_direction(value).unwrap_or(Direction::North),
        None => Direction::North,
    }
}

/// `state.getValue(FACING)` via [`BlockQuery`] (validacao no hook de nivel).
pub fn facing_from_state_query(query: &dyn BlockQuery, state: BlockState) -> Direction {
    match query.state_property(state, "facing") {
        Some(value) => parse_direction(&value).unwrap_or(Direction::North),
        None => Direction::North,
    }
}

pub fn facing_at(host: &dyn Host, level: LevelRef, pos: [i32; 3]) -> Direction {
    match level.block_state(host, pos) {
        Some(state) => facing_from_state(host, state),
        None => Direction::North,
    }
}

/// `MultiblockControllerBlock.rotationFromState`.
pub fn rotation_from_state(host: &dyn Host, state: BlockState) -> StructureRotation {
    rotation_from_facing(facing_from_state(host, state))
}

/// `MultiblockControllerBlock.rotationFromState` via [`BlockQuery`].
pub fn rotation_from_state_query(query: &dyn BlockQuery, state: BlockState) -> StructureRotation {
    rotation_from_facing(facing_from_state_query(query, state))
}

// ---------------------------------------------------------------------------
// Runtime (servidor)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpgradeRuntime {
    pub members: Vec<[i32; 3]>,
    pub counts: Vec<i32>,
}

/// Campos persistidos do controlador calculados sem acesso de escrita ao BE
/// (no hook `neighbor_changed_v2` so ha `LevelWriteHost`): aplicados ao NBT do
/// BE no proximo `block_entity_tick`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PendingNbt {
    pub formed: Option<bool>,
    pub rotation: Option<StructureRotation>,
    pub origin: Option<[i32; 3]>,
    pub members: Option<Vec<[i32; 3]>>,
    /// Campos persistidos da receita (9.5) adiados junto com os da estrutura.
    pub recipe: Option<RecipeSnapshot>,
    /// Estado persistido de motions (`MotionsActive`/`MotionEntities`) adiado
    /// pelo hook de nivel (9.46).
    pub motions: Option<crate::motion_controller::MotionNbtState>,
}

impl PendingNbt {
    pub fn is_empty(&self) -> bool {
        self.formed.is_none()
            && self.rotation.is_none()
            && self.origin.is_none()
            && self.members.is_none()
            && self.recipe.is_none()
            && self.motions.is_none()
    }

    pub fn merge(&mut self, other: &PendingNbt) {
        if other.formed.is_some() {
            self.formed = other.formed;
        }
        if other.rotation.is_some() {
            self.rotation = other.rotation;
        }
        if other.origin.is_some() {
            self.origin = other.origin;
        }
        if other.members.is_some() {
            self.members = other.members.clone();
        }
        if other.recipe.is_some() {
            self.recipe = other.recipe.clone();
        }
        if other.motions.is_some() {
            self.motions = other.motions.clone();
        }
    }

    /// Aplica os campos presentes ao NBT; retorna `true` se algum mudou.
    pub fn apply(&self, nbt: &mut Compound) -> bool {
        let mut changed = false;
        if let Some(formed) = self.formed {
            changed |= set_formed(nbt, formed);
        }
        if let Some(rotation) = self.rotation {
            changed |= set_rotation(nbt, rotation);
        }
        if let Some(origin) = self.origin {
            changed |= set_origin(nbt, origin);
        }
        if let Some(members) = &self.members {
            changed |= set_members(nbt, members);
        }
        if let Some(recipe) = &self.recipe {
            changed |= recipe_state::write_snapshot(nbt, recipe);
        }
        if let Some(motions) = &self.motions {
            changed |= crate::motion_controller::MotionController::apply_nbt_state(nbt, motions);
        }
        changed
    }
}

#[derive(Clone, Debug)]
pub struct Runtime {
    pub structure_validated: bool,
    pub last_validation_tick: i64,
    pub capability_sync_pending: bool,
    /// `configuredDefinition` do Java: `None` = null; senao `(id, geracao)`.
    pub configured: Option<(String, u64)>,
    pub upgrades: UpgradeRuntime,
    /// Estado ativo da receita (`MultiblockRecipeController`, Fase 9.5).
    pub recipe: RecipeRuntime,
    /// Escritas de NBT adiadas do hook de nivel para o proximo tick do BE.
    pub pending_nbt: PendingNbt,
    /// `sendBlockUpdated`/`setChanged` adiados (quando nao houve escrita de estado).
    pub pending_sync: bool,
    /// `setChanged` adiado do hook de nivel (nao ha handle do BE para chama-lo la).
    pub pending_changed: bool,
    /// Storages (energia/fluidos/recursos), pendings e sinal de capability
    /// alterada (`MultiblockStorageController`, Fase 9B, 9.15).
    pub storage: crate::storage_controller::StorageRuntime,
    /// Portas/tanques das capabilities (`MultiblockCapabilityController`, 9.18).
    pub capabilities: crate::capability_controller::CapabilityState,
    /// `menuLayout` do Java (9.17/9.21): derivado da definicao no `configure`
    /// e persistido em `MenuLayout`.
    pub menu_layout: crate::definitions::layout::MultiblockMenuLayout,
    /// `MultiblockItemHandler` logico criado por `replaceInventory` (9.21):
    /// vazio enquanto o inventario ainda e' o `RestrictedItemStackHandler(54)`
    /// base (`slots_configured == false`).
    pub item_slots: Vec<ItemSlot>,
    /// `inputSlots`/`outputSlots` do Java (`slotIndices(definition, role)`):
    /// indices apenas dos `ItemSlot` da definicao (vazio para definicoes com
    /// armazenamento padrao).
    pub input_slots: Vec<usize>,
    pub output_slots: Vec<usize>,
    /// `inventory instanceof MultiblockItemHandler` do Java.
    pub slots_configured: bool,
    /// `slotLocks` do Java (`LinkedHashMap` chave -> `SlotLock`, preservando a
    /// ordem de insercao). Persistido em `SlotLocks` (9.17/9.22).
    pub slot_locks: Vec<(String, crate::definitions::types::SlotLock)>,
    /// `fluidSlotTanks` do Java (`LinkedHashMap` chave do slot -> id do
    /// tanque). Persistido em `FluidSlotTanks` (9.17/9.23).
    pub fluid_slot_tanks: Vec<(String, String)>,
    /// `drainedFluidSlots` do Java (`Set` iterado como lista). Persistido em
    /// `DrainedFluidSlots` (9.17/9.23).
    pub drained_fluid_slots: Vec<String>,
    /// Posicoes cujas capabilities foram alteradas e precisam de
    /// `level.invalidate_capabilities(host, pos)` no proximo ponto com
    /// `ServerHost` (9.19). Em hooks sem host (`neighbor_changed_v2`,
    /// `invalidate_deferred`) a fila fica aqui ate o proximo tick do BE.
    pub pending_invalidations: BTreeSet<[i32; 3]>,
    /// Estado do `MultiblockMotionController` (9.42): entidades de motion
    /// registradas, `active` e `activeKeys`. Persistido em 9E (`MotionsActive`/
    /// `MotionEntities`).
    pub motions: crate::motion_controller::MotionController,
    /// `MultiblockWorldItemController` do servidor (P0-2): `WorldItemsEnabled`,
    /// ultimo snapshot sincronizado e campos de cliente espelhados do BE.
    pub world_items: crate::world_item_controller::WorldItemController,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            structure_validated: false,
            last_validation_tick: -1,
            capability_sync_pending: false,
            configured: None,
            upgrades: UpgradeRuntime::default(),
            recipe: RecipeRuntime::default(),
            pending_nbt: PendingNbt::default(),
            pending_sync: false,
            pending_changed: false,
            storage: crate::storage_controller::StorageRuntime::default(),
            capabilities: crate::capability_controller::CapabilityState::default(),
            menu_layout: crate::menu::layout_for(None),
            item_slots: Vec::new(),
            input_slots: Vec::new(),
            output_slots: Vec::new(),
            slots_configured: false,
            slot_locks: Vec::new(),
            fluid_slot_tanks: Vec::new(),
            drained_fluid_slots: Vec::new(),
            pending_invalidations: BTreeSet::new(),
            motions: crate::motion_controller::MotionController::new(),
            world_items: crate::world_item_controller::WorldItemController::new(),
        }
    }
}

/// Enfileira uma posicao para `invalidate_capabilities` (idempotente).
pub fn queue_invalidation(runtime: &mut Runtime, pos: [i32; 3]) {
    runtime.pending_invalidations.insert(pos);
}

/// Enfileira varias posicoes para `invalidate_capabilities`.
pub fn queue_invalidations(
    runtime: &mut Runtime,
    positions: impl IntoIterator<Item = [i32; 3]>,
) {
    runtime.pending_invalidations.extend(positions);
}

/// Retira a fila de invalidacoes do runtime (usado no `server_tick` e nos
/// testes para inspecionar/consumir a fila).
pub fn take_invalidations(runtime: &mut Runtime) -> Vec<[i32; 3]> {
    std::mem::take(&mut runtime.pending_invalidations)
        .into_iter()
        .collect()
}

/// Converte o sinal `onCapabilityChanged` acumulado nos storages em
/// `pending_changed` + `capability_sync_pending` (o `setChanged()` +
/// `capabilitySyncPending = true` do Java). Devolve `true` se havia sinal.
///
/// `Runtime` so existe no servidor (o cliente usa os caches proprios em
/// `client_cache`), entao os callbacks de storage sempre marcam flags de
/// servidor. Pontos de dreno: `store` (em todo tick via `ensure_configured`,
/// `set_definition_id`, `configure`), drenando no maximo uma vez por tick.
pub fn drain_storage_changes(runtime: &mut Runtime) -> bool {
    if runtime.storage.take_capability_changed() {
        runtime.pending_changed = true;
        runtime.capability_sync_pending = true;
        true
    } else {
        false
    }
}

type StateKey = (String, [i32; 3]);

static RUNTIMES: Mutex<Option<HashMap<StateKey, Runtime>>> = Mutex::new(None);

/// Serializa os testes que dependem/mexem na geracao global do registro
/// (`configure` compara `registry::generation()`).
#[cfg(test)]
pub(crate) static REGISTRY_TEST_LOCK: Mutex<()> = Mutex::new(());

/// `resourceSnapshot` de controladores removidos, guardado entre
/// `pre_remove_side_effects` (que zera o runtime) e o `block_drops` do mesmo
/// break (que roda depois no Horizon). Consumido por
/// [`take_removed_resources`].
static REMOVED_RESOURCES: Mutex<Option<HashMap<StateKey, Vec<crate::components::StoredResource>>>> =
    Mutex::new(None);

/// Invalidacoes de capability de hooks sem `ServerHost`/runtime
/// (`pre_remove_side_effects`, `break_block` sem BE) guardadas por dimensao
/// ate o proximo ponto com `ServerHost` (9.19).
static PENDING_INVALIDATIONS: Mutex<Option<HashMap<String, BTreeSet<[i32; 3]>>>> =
    Mutex::new(None);

fn with_map<R>(f: impl FnOnce(&mut HashMap<StateKey, Runtime>) -> R) -> R {
    let mut guard = RUNTIMES.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    f(map)
}

pub fn load(dimension: &str, pos: [i32; 3]) -> Runtime {
    with_map(|map| map.get(&(dimension.to_string(), pos)).cloned()).unwrap_or_default()
}

pub fn store(dimension: &str, pos: [i32; 3], mut runtime: Runtime) {
    // Qualquer storage alterado desde o ultimo dreno vira `pending_changed` +
    // `capability_sync_pending` ao persistir o runtime (o callback e' o
    // `onCapabilityChanged` do Java).
    drain_storage_changes(&mut runtime);
    with_map(|map| {
        map.insert((dimension.to_string(), pos), runtime);
    });
}

/// `setRemoved`/`onChunkUnloaded`: o BE recarregado comeca com runtime zerado.
pub fn reset(dimension: &str, pos: [i32; 3]) {
    with_map(|map| {
        map.remove(&(dimension.to_string(), pos));
    });
}

pub fn clear() {
    with_map(|map| map.clear());
    if let Some(map) = REMOVED_RESOURCES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
    {
        map.clear();
    }
    if let Some(map) = PENDING_INVALIDATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
    {
        map.clear();
    }
    crate::motion_entity::clear_stashed_motion_returns();
    clear_client();
    crate::assembly::clear();
}

// ---------------------------------------------------------------------------
// Invalidacao de capabilities (9.19)
// ---------------------------------------------------------------------------

/// Guarda posicoes a invalidar quando o hook nao tem `ServerHost` (a
/// dimensao identifica o nivel que sera invalidado depois).
pub fn stash_invalidations(
    dimension: &str,
    positions: impl IntoIterator<Item = [i32; 3]>,
) {
    let mut guard = PENDING_INVALIDATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    let entry = map
        .entry(dimension.to_string())
        .or_insert_with(BTreeSet::new);
    entry.extend(positions);
    if entry.is_empty() {
        map.remove(dimension);
    }
}

/// Retira as invalidacoes pendentes de uma dimensao (ordem deterministica).
pub fn take_stashed_invalidations(dimension: &str) -> Vec<[i32; 3]> {
    let mut guard = PENDING_INVALIDATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard
        .as_mut()
        .and_then(|map| map.remove(dimension))
        .map(|set| set.into_iter().collect())
        .unwrap_or_default()
}

/// Retira todas as invalidacoes pendentes (dimensao -> posicoes), para
/// drenar em qualquer ponto em que haja `ServerHost` (ex.: `break_block`,
/// `scheduled_task`, `server_tick`).
pub fn take_all_stashed_invalidations() -> Vec<(String, Vec<[i32; 3]>)> {
    let mut guard = PENDING_INVALIDATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard
        .as_mut()
        .map(|map| {
            map.drain()
                .map(|(dimension, set)| (dimension, set.into_iter().collect()))
                .collect()
        })
        .unwrap_or_default()
}

/// Descarta invalidacoes pendentes de uma posicao/dimensao (ex.: chunk
/// descarregado sem chance de flush).
pub fn clear_stashed_invalidations(dimension: &str, pos: [i32; 3]) {
    let mut guard = PENDING_INVALIDATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(map) = guard.as_mut() {
        if let Some(set) = map.get_mut(dimension) {
            set.remove(&pos);
            if set.is_empty() {
                map.remove(dimension);
            }
        }
    }
}

/// Aplica `invalidate` a cada posicao e separa as aceitas (`true`) das que
/// falharam (`false`, ordem preservada). Base comun dos flushes de invalidacao
/// e testavel sem um `ServerHost` real.
fn partition_invalidations(
    positions: impl IntoIterator<Item = [i32; 3]>,
    mut invalidate: impl FnMut([i32; 3]) -> bool,
) -> (usize, Vec<[i32; 3]>) {
    let mut applied = 0;
    let mut failed = Vec::new();
    for pos in positions {
        if invalidate(pos) {
            applied += 1;
        } else {
            failed.push(pos);
        }
    }
    (applied, failed)
}

/// Núcleo testável de [`flush_runtime_invalidations`]: consome a fila do
/// runtime, aplica `invalidate` e devolve para a fila apenas as posicoes que
/// falharam (ordem preservada).
fn flush_runtime_invalidations_with(
    runtime: &mut Runtime,
    mut invalidate: impl FnMut([i32; 3]) -> bool,
) -> usize {
    if runtime.pending_invalidations.is_empty() {
        return 0;
    }
    let pending: Vec<[i32; 3]> = std::mem::take(&mut runtime.pending_invalidations)
        .into_iter()
        .collect();
    let (applied, failed) = partition_invalidations(pending, &mut invalidate);
    runtime.pending_invalidations.extend(failed);
    applied
}

/// Aplica `level.invalidate_capabilities(host, pos)` para a fila do runtime.
/// Posicoes para as quais o Horizon respondeu `false` (level fora do lugar,
/// stale, cliente, posicao nao carregada) permanecem na fila para nova
/// tentativa no proximo ponto com host; a fila e' limpa quando o runtime e'
/// resetado. Devolve quantas posicoes foram aplicadas.
pub fn flush_runtime_invalidations(
    host: &mut dyn ServerHost,
    level: LevelRef,
    runtime: &mut Runtime,
) -> usize {
    flush_runtime_invalidations_with(runtime, |pos| level.invalidate_capabilities(host, pos))
}

/// Invalidacao de descarte do runtime (chunk descarregado): aplica a fila
/// pendente + as portas atuais (`invalidation_positions`) uma unica vez e
/// descarta as falhas, porque o runtime sera' resetado e as posicoes do chunk
/// descarregado ja tem a geracao de capability avancada pelo engine; nao ha
/// motivo para reter posicoes invalidas no stash. Devolve quantas posicoes
/// aceitas.
pub fn invalidate_runtime_for_unload(
    runtime: &mut Runtime,
    controller_pos: [i32; 3],
    mut invalidate: impl FnMut([i32; 3]) -> bool,
) -> usize {
    let mut positions: BTreeSet<[i32; 3]> = std::mem::take(&mut runtime.pending_invalidations);
    positions.extend(runtime.capabilities.invalidation_positions(controller_pos));
    let mut applied = 0;
    for pos in positions {
        if invalidate(pos) {
            applied += 1;
        }
    }
    applied
}

/// Aplica uma lista de posicoes de uma dimensao no nivel informado. As que
/// falharem voltam para o stash daquela dimensao (retry no proximo flush).
/// Devolve quantas foram aplicadas.
pub fn flush_invalidation_positions(
    host: &mut dyn ServerHost,
    level: LevelRef,
    dimension: &str,
    positions: impl IntoIterator<Item = [i32; 3]>,
) -> usize {
    let (applied, failed) =
        partition_invalidations(positions, |pos| level.invalidate_capabilities(host, pos));
    if !failed.is_empty() {
        stash_invalidations(dimension, failed);
    }
    applied
}

/// Drena todas as invalidacoes de hooks sem host (`PENDING_INVALIDATIONS`):
/// cada dimensao usa o `LevelRef` correspondente; dimensoes sem nivel aberto
/// (ou posicoes que falharam) ficam guardadas para uma proxima tentativa.
/// Devolve quantas posicoes foram invalidadas.
pub fn flush_all_stashed_invalidations(host: &mut dyn ServerHost) -> usize {
    let pending = take_all_stashed_invalidations();
    let mut applied = 0;
    for (dimension, positions) in pending {
        match host.level(&dimension) {
            Some(level) => {
                let (dimension_applied, failed) = partition_invalidations(positions, |pos| {
                    level.invalidate_capabilities(host, pos)
                });
                applied += dimension_applied;
                if !failed.is_empty() {
                    stash_invalidations(&dimension, failed);
                }
            }
            None => stash_invalidations(&dimension, positions),
        }
    }
    applied
}

/// Guarda o `resourceSnapshot` de um BE removido para o `block_drops` logo em
/// seguida (`pre_remove_side_effects` zera o runtime antes do hook de drops no
/// break do jogador no Horizon). Snapshots vazios nao sao guardados.
pub fn stash_removed_resources(
    dimension: &str,
    pos: [i32; 3],
    resources: Vec<crate::components::StoredResource>,
) {
    if resources.is_empty() {
        return;
    }
    let key = (dimension.to_string(), pos);
    let mut guard = REMOVED_RESOURCES.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .get_or_insert_with(HashMap::new)
        .insert(key, resources);
}

/// Retira o snapshot guardado por [`stash_removed_resources`].
pub fn take_removed_resources(
    dimension: &str,
    pos: [i32; 3],
) -> Vec<crate::components::StoredResource> {
    let key = (dimension.to_string(), pos);
    let mut guard = REMOVED_RESOURCES.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .as_mut()
        .and_then(|map| map.remove(&key))
        .unwrap_or_default()
}

/// Descarta um snapshot pendente (novo BE colocado na mesma posicao ou chunk
/// descarregado sem `block_drops`).
pub fn clear_removed_resources(dimension: &str, pos: [i32; 3]) {
    let key = (dimension.to_string(), pos);
    let mut guard = REMOVED_RESOURCES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = guard.as_mut() {
        map.remove(&key);
    }
}

// ---------------------------------------------------------------------------
// Configuracao no cliente
// ---------------------------------------------------------------------------

/// `MultiblockDefinitionController.configuredDefinition` no lado cliente.
/// Fica separado do runtime do servidor porque no singleplayer os dois lados
/// dividem o mesmo processo/wasm: o tick do cliente nao pode mexer no runtime
/// que o servidor usa na mesma posicao.
static CLIENT_CONFIGURED: Mutex<Option<HashMap<StateKey, (String, u64)>>> = Mutex::new(None);

fn with_client<R>(f: impl FnOnce(&mut HashMap<StateKey, (String, u64)>) -> R) -> R {
    let mut guard = CLIENT_CONFIGURED
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    f(map)
}

/// `MultiblockDefinitionController.ensureConfigured` no cliente: registra a
/// definicao configurada (e a geracao do registro) sem tocar no runtime do
/// servidor. O restante de `configure` (slots/storage/capabilities/upgrades)
/// esta' coberto pelos stubs deferidos. Retorna `true` quando a definicao
/// configurada mudou (equivale ao `setDefinitionId` que dispara
/// `ClientMultiblockModelData.requestRefresh`).
pub fn ensure_configured_client(dimension: &str, pos: [i32; 3], nbt: &Compound) -> bool {
    let Some(definition) = definition(nbt) else {
        return false;
    };
    let generation = registry::generation();
    let key = (dimension.to_string(), pos);
    with_client(|map| {
        let already = map
            .get(&key)
            .is_some_and(|(id, configured_generation)| {
                *id == definition.id && *configured_generation == generation
            });
        if !already {
            map.insert(key, (definition.id.clone(), generation));
        }
        !already
    })
}

/// `setRemoved`/chunk unload do BE no cliente: a instancia e' descartada, a
/// proxima comeca sem definicao configurada.
pub fn reset_client(dimension: &str, pos: [i32; 3]) {
    let key = (dimension.to_string(), pos);
    with_client(|map| {
        map.remove(&key);
    });
    crate::world_item_controller::reset_client(dimension, pos);
    crate::entity_scan::reset_client_area_entity_counts(dimension, pos);
}

pub fn clear_client() {
    let mut guard = CLIENT_CONFIGURED
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    *guard = None;
    crate::world_item_controller::clear_client();
    crate::entity_scan::clear_client_area_entity_counts();
}

/// Dimensoes que tem runtime carregado nesta posicao (usado por hooks sem
/// dimensao, como `pre_remove_side_effects`).
pub fn dimensions_at(pos: [i32; 3]) -> Vec<String> {
    with_map(|map| {
        map.keys()
            .filter(|(_, stored)| *stored == pos)
            .map(|(dimension, _)| dimension.clone())
            .collect()
    })
}

/// Copia apenas o estado de capabilities do runtime em `(dimension, pos)`
/// (`None` quando nao ha runtime armazenado nessa chave). Evita clonar o
/// runtime inteiro nas consultas de presenca de capability (P3-1).
pub fn capability_state(
    dimension: &str,
    pos: [i32; 3],
) -> Option<crate::capability_controller::CapabilityState> {
    with_map(|map| {
        map.get(&(dimension.to_string(), pos))
            .map(|runtime| runtime.capabilities.clone())
    })
}

// ---------------------------------------------------------------------------
// Definicao configurada
// ---------------------------------------------------------------------------

/// `MultiblockDefinitions.get(definitionId)` (o `definition()` do BE).
pub fn definition(nbt: &Compound) -> Option<Arc<MultiblockDefinition>> {
    definition_id(nbt).and_then(|identifier| registry::get(&identifier))
}

/// `MultiblockSlotController.defaultInventorySlots(size)`: slots de
/// armazenamento padrao (papel `Storage`, limite 64, todas as faces) usados
/// quando a definicao nao declara `item_slots`.
pub fn default_inventory_slots(size: usize) -> Vec<ItemSlot> {
    let role = ItemSlotRole::Storage;
    (0..size)
        .map(|index| ItemSlot {
            id: format!("slot_{index}"),
            role,
            filter: None,
            limit: 64,
            insert_faces: role.default_insert_faces(),
            extract_faces: role.default_extract_faces(),
            position: None,
        })
        .collect()
}

/// `MultiblockSlotController.replaceInventory`: `definition.itemSlots()` se
/// nao vazio, senao `defaultInventorySlots(definition.inventorySize())`.
pub fn configured_item_slots(definition: &MultiblockDefinition) -> Vec<ItemSlot> {
    if definition.item_slots.is_empty() {
        let size = (definition.inventory_rows.max(0) as usize).saturating_mul(9);
        default_inventory_slots(size)
    } else {
        definition.item_slots.clone()
    }
}

/// Fallback Horizon para o backing fixo de 54 slots do BE: depois de
/// `replaceInventory` (ou de qualquer tick) os slots do host alem do tamanho
/// logico do `MultiblockItemHandler` sao limpos (o Java simplesmente nao os
/// possui). Preserva os primeiros `min(anterior, novo)` slots, como a copia do
/// Java. Retorna `true` se removeu algum stack.
///
/// `[API]` P3-5: quando o tamanho logico diminui (por exemplo 60 -> 27), o
/// host so tem 54 slots; os stacks em `novo..54` sao descartados aqui, como
/// `replaceInventory` descartaria `novo..anterior` no array Java. Um aviso e'
/// logado com a quantidade descartada para nao haver perda silenciosa.
pub fn clear_excess_item_slots(
    runtime: &Runtime,
    items: &mut [Option<mod_api::ItemStack>],
) -> bool {
    let keep = if runtime.slots_configured {
        runtime.item_slots.len().min(items.len())
    } else {
        items.len()
    };
    let mut discarded = 0usize;
    for slot in items.iter_mut().skip(keep) {
        if slot.take().is_some() {
            discarded += 1;
        }
    }
    if discarded > 0 {
        log::warn!(
            "Discarded {discarded} item stack(s) beyond the configured logical inventory size ({keep} of {} slots); Horizon block entities have a fixed 54-slot backing",
            items.len()
        );
    }
    discarded > 0
}

// ---------------------------------------------------------------------------
// Slot locks (MultiblockSlotController, 9.22)
// ---------------------------------------------------------------------------

/// Tamanho logico do inventario do BE (`inventory.getContainerSize()`):
/// `MultiblockItemHandler` depois do `configure`, ou o
/// `RestrictedItemStackHandler(54)` base antes dele.
pub fn inventory_size(runtime: &Runtime) -> usize {
    if runtime.slots_configured {
        runtime.item_slots.len()
    } else {
        crate::menu::DEFAULT_SLOTS
    }
}

/// `MultiblockSlotController.placementAt`: procura o `SlotPlacement` do layout
/// cujo `index` e' `slot_index` (indice negativo nao existe).
pub fn placement_at(layout: &MultiblockMenuLayout, slot_index: i32) -> Option<&SlotPlacement> {
    if slot_index < 0 {
        return None;
    }
    layout
        .slots
        .iter()
        .find(|placement| placement.index == slot_index)
}

/// `lockKey(placement)`: id em branco usa `#<indice>`.
pub fn lock_key(placement: &SlotPlacement) -> String {
    if placement.id.trim().is_empty() {
        format!("#{}", placement.index)
    } else {
        placement.id.clone()
    }
}

/// `slotLockAt` sobre um layout e mapa de travas (cliente/servidor).
pub fn slot_lock_in<'a>(
    layout: &MultiblockMenuLayout,
    locks: &'a [(String, SlotLock)],
    slot_index: i32,
) -> Option<&'a SlotLock> {
    let placement = placement_at(layout, slot_index)?;
    let key = lock_key(placement);
    locks
        .iter()
        .find(|(existing, _)| *existing == key)
        .map(|(_, lock)| lock)
}

/// `MultiblockSlotController.slotLockAt(slotIndex)`.
pub fn slot_lock_at(runtime: &Runtime, slot_index: i32) -> Option<&SlotLock> {
    slot_lock_in(&runtime.menu_layout, &runtime.slot_locks, slot_index)
}

/// `slotLockAllows(slotIndex, stack)`: sem trava, ou a trava casa o stack.
pub fn slot_locks_allow(
    layout: &MultiblockMenuLayout,
    locks: &[(String, SlotLock)],
    slot_index: i32,
    stack: &ItemStack,
) -> bool {
    slot_lock_in(layout, locks, slot_index).is_none_or(|lock| lock.matches(stack))
}

/// `MultiblockSlotController.slotLockAllows` no runtime.
pub fn slot_lock_allows(runtime: &Runtime, slot_index: i32, stack: &ItemStack) -> bool {
    slot_locks_allow(&runtime.menu_layout, &runtime.slot_locks, slot_index, stack)
}

fn put_ordered_lock(locks: &mut Vec<(String, SlotLock)>, key: String, lock: SlotLock) {
    if let Some((_, existing)) = locks.iter_mut().find(|(existing, _)| *existing == key) {
        *existing = lock;
    } else {
        locks.push((key, lock));
    }
}

/// `MultiblockSlotController.setSlotLocked(slotIndex, locked)`.
///
/// `items` sao os stacks do inventario do BE (`entity.items`). Retorna `true`
/// para um pedido valido (inclusive no-op), `false` quando o slot nao e' de
/// entrada/inexistente ou quando o filtro do slot recusa o item atual. Marca
/// `pending_changed` + `pending_sync` no runtime quando o mapa muda
/// (`syncSlotState`: `setChanged` + `sendBlockUpdated` no servidor).
pub fn set_slot_locked(
    runtime: &mut Runtime,
    items: &[Option<ItemStack>],
    host: &dyn Host,
    slot_index: i32,
    locked: bool,
) -> bool {
    let Some(placement) = placement_at(&runtime.menu_layout, slot_index) else {
        return false;
    };
    let container_size = inventory_size(runtime);
    if placement.role != ItemSlotRole::Input
        || usize::try_from(slot_index).map_or(true, |index| index >= container_size)
    {
        return false;
    }
    let key = lock_key(placement);
    if !locked {
        let before = runtime.slot_locks.len();
        runtime.slot_locks.retain(|(existing, _)| *existing != key);
        if runtime.slot_locks.len() != before {
            runtime.pending_changed = true;
            runtime.pending_sync = true;
        }
        return true;
    }
    let current = usize::try_from(slot_index)
        .ok()
        .filter(|index| *index < container_size)
        .and_then(|index| items.get(index))
        .and_then(|stack| stack.as_ref());
    if let (Some(current), Some(filter)) = (current, placement.filter.as_ref()) {
        if !filter.matches(host, current) {
            return false;
        }
    }
    let lock = SlotLock::new(placement.id.clone(), slot_index, current.cloned());
    let existing = runtime
        .slot_locks
        .iter()
        .find(|(existing, _)| *existing == key)
        .map(|(_, lock)| lock);
    if existing == Some(&lock) {
        return true;
    }
    put_ordered_lock(&mut runtime.slot_locks, key, lock);
    runtime.pending_changed = true;
    runtime.pending_sync = true;
    true
}

/// `MultiblockSlotController.sanitizeSlotLocks`: percorre os slots `INPUT`
/// do layout em ordem, mantem apenas travas cujo slot ainda e entrada e cujo
/// item (quando houver) passa no filtro e casa o stack atual; normaliza cada
/// `SlotLock` para `(placement.id, placement.index, stack)`. Substitui o mapa
/// (na ordem do layout) apenas se o conteudo mudar (comparacao de mapa ignora
/// a ordem). Retorna `true` se mudou.
pub fn sanitize_slot_locks(
    runtime: &mut Runtime,
    items: &[Option<ItemStack>],
    host: &dyn Host,
) -> bool {
    if runtime.slot_locks.is_empty() {
        return false;
    }
    let container_size = inventory_size(runtime);
    let mut sanitized: Vec<(String, SlotLock)> = Vec::new();
    for placement in &runtime.menu_layout.slots {
        if placement.role != ItemSlotRole::Input {
            continue;
        }
        let key = lock_key(placement);
        let Some((_, lock)) = runtime
            .slot_locks
            .iter()
            .find(|(existing, _)| *existing == key)
        else {
            continue;
        };
        let current = usize::try_from(placement.index)
            .ok()
            .filter(|index| *index < container_size)
            .and_then(|index| items.get(index))
            .and_then(|stack| stack.as_ref());
        match lock.stack() {
            None => {
                if current.is_some() {
                    continue;
                }
            }
            Some(locked) => {
                if let Some(filter) = placement.filter.as_ref() {
                    if !filter.matches(host, locked) {
                        continue;
                    }
                }
                if let Some(current) = current {
                    if !lock.matches(current) {
                        continue;
                    }
                }
            }
        }
        sanitized.push((
            key,
            SlotLock::new(placement.id.clone(), placement.index, lock.stack().cloned()),
        ));
    }
    let unchanged = sanitized.len() == runtime.slot_locks.len()
        && sanitized.iter().all(|(key, lock)| {
            runtime.slot_locks.iter().any(|(existing_key, existing_lock)| {
                existing_key == key && existing_lock == lock
            })
        });
    if unchanged {
        return false;
    }
    runtime.slot_locks = sanitized;
    runtime.pending_changed = true;
    runtime.pending_sync = true;
    true
}

// ---------------------------------------------------------------------------
// Slots de fluido e recurso (MultiblockSlotController, 9.23)
// ---------------------------------------------------------------------------

fn put_ordered_pair(pairs: &mut Vec<(String, String)>, key: String, value: String) {
    if let Some((_, existing)) = pairs.iter_mut().find(|(existing, _)| *existing == key) {
        *existing = value;
    } else {
        pairs.push((key, value));
    }
}

fn push_unique(list: &mut Vec<String>, key: String) {
    if !list.iter().any(|existing| *existing == key) {
        list.push(key);
    }
}

fn same_pairs(left: &[(String, String)], right: &[(String, String)]) -> bool {
    left.len() == right.len()
        && left.iter().all(|(key, value)| {
            right.iter().any(|(existing_key, existing_value)| {
                existing_key == key && existing_value == value
            })
        })
}

fn same_string_set(left: &[String], right: &[String]) -> bool {
    left.len() == right.len() && left.iter().all(|key| right.iter().any(|other| other == key))
}

/// Nucleo puro de `MultiblockSlotController.fluidSlotTankIndex(slotIndex)`:
/// indice do tanque escolhido para o slot FLUID, ou -1 quando o slot nao e'
/// FLUID, nao existe, ou nao ha handler/tanques. Usado pelo runtime do
/// servidor e pelo cache de fluidos do cliente (9.25).
pub fn fluid_slot_tank_index_in(
    layout: &MultiblockMenuLayout,
    handler: Option<&crate::storage::MultiblockFluidHandler>,
    slot_tanks: &[(String, String)],
    slot_index: i32,
) -> i32 {
    let Some(placement) = placement_at(layout, slot_index) else {
        return -1;
    };
    if placement.role != ItemSlotRole::Fluid {
        return -1;
    }
    let Some(handler) = handler else {
        return -1;
    };
    if handler.size() == 0 {
        return -1;
    }
    let key = lock_key(placement);
    if let Some((_, tank_id)) = slot_tanks.iter().find(|(existing, _)| *existing == key) {
        let index = handler.index_of(tank_id);
        if index >= 0 {
            return index;
        }
    }
    0
}

/// `MultiblockSlotController.fluidSlotTankIndex(slotIndex)` no runtime do
/// servidor.
pub fn fluid_slot_tank_index(runtime: &Runtime, slot_index: i32) -> i32 {
    fluid_slot_tank_index_in(
        &runtime.menu_layout,
        runtime.storage.fluid_handler(),
        &runtime.fluid_slot_tanks,
        slot_index,
    )
}

/// `MultiblockSlotController.setFluidSlotTank(slotIndex, tankIndex)`.
///
/// Retorna `false` para slot nao FLUID, inexistente ou indice de tanque fora
/// dos limites; `true` inclusive no no-op (mesmo id ja guardado). Quando o id
/// muda, grava preservando a ordem de insercao e marca `pending_changed` +
/// `pending_sync` (`syncSlotState`: `setChanged` + `sendBlockUpdated`).
pub fn set_fluid_slot_tank(runtime: &mut Runtime, slot_index: i32, tank_index: i32) -> bool {
    let Some(placement) = placement_at(&runtime.menu_layout, slot_index) else {
        return false;
    };
    if placement.role != ItemSlotRole::Fluid {
        return false;
    }
    let Some(handler) = runtime.storage.fluid_handler().cloned() else {
        return false;
    };
    if tank_index < 0 || tank_index as usize >= handler.size() {
        return false;
    }
    let Some(tank) = handler.tanks().get(tank_index as usize) else {
        // Java lancaria IndexOutOfBounds se `tanks` e `stacks` divergissem
        // depois de um `deserialize`; tratamos como pedido invalido.
        return false;
    };
    let tank_id = tank.id.clone();
    let key = lock_key(placement);
    let previous = runtime
        .fluid_slot_tanks
        .iter()
        .find(|(existing, _)| *existing == key)
        .map(|(_, id)| id.clone());
    if previous.as_deref() == Some(tank_id.as_str()) {
        return true;
    }
    put_ordered_pair(&mut runtime.fluid_slot_tanks, key, tank_id);
    runtime.pending_changed = true;
    runtime.pending_sync = true;
    true
}

/// `MultiblockSlotController.cycleFluidSlotTank(slotIndex)`: passa para o
/// proximo tanque em `(atual + 1) % size`.
pub fn cycle_fluid_slot_tank(runtime: &mut Runtime, slot_index: i32) -> bool {
    let tank_index = fluid_slot_tank_index(runtime, slot_index);
    if tank_index < 0 {
        return false;
    }
    let Some(handler) = runtime.storage.fluid_handler().cloned() else {
        return false;
    };
    let size = handler.size();
    if size == 0 {
        return false;
    }
    let next = ((tank_index as usize + 1) % size) as i32;
    set_fluid_slot_tank(runtime, slot_index, next)
}

/// `ResourceSlotTarget(kind, index)` de `MultiblockSlotController.resourceSlotTarget`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceSlotTarget {
    pub kind: String,
    pub index: i32,
}

/// `MultiblockSlotController.resourceSlotTarget(placement)`: apenas slots
/// `RESOURCE` cujo id e' `<kind>:<tank>` (primeiro `:`, com os dois lados nao
/// vazios) e cujo kind/tanque existem nos storages de recurso do runtime.
pub fn resource_slot_target(
    runtime: &Runtime,
    placement: &SlotPlacement,
) -> Option<ResourceSlotTarget> {
    if placement.role != ItemSlotRole::Resource {
        return None;
    }
    let id = placement.id.as_str();
    let separator = id.find(':')?;
    if separator == 0 || separator + 1 >= id.len() {
        return None;
    }
    let kind = &id[..separator];
    let tank = &id[separator + 1..];
    let storage = runtime.storage.resource_storages.get(kind)?;
    let index = storage.index_of(tank);
    if index < 0 {
        return None;
    }
    Some(ResourceSlotTarget {
        kind: kind.to_string(),
        index,
    })
}

/// `MultiblockSlotController.resourceSlotIndex(slotIndex)`.
pub fn resource_slot_index(runtime: &Runtime, slot_index: i32) -> i32 {
    let Some(placement) = placement_at(&runtime.menu_layout, slot_index) else {
        return -1;
    };
    resource_slot_target(runtime, placement).map_or(-1, |target| target.index)
}

/// `MultiblockSlotController.fluidSlotAccepts(slotIndex, stack)`: o
/// `ItemSlot` da definicao aceita o stack, a trava do slot permite e a
/// contagem cabe em `min(limit, maxStackSize)`.
pub fn fluid_slot_accepts(
    runtime: &Runtime,
    host: &dyn Host,
    slot_index: i32,
    stack: &ItemStack,
) -> bool {
    let Some((configuration_id, _)) = runtime.configured.as_ref() else {
        return false;
    };
    let Some(definition) = registry::get(configuration_id) else {
        return false;
    };
    let Ok(index) = usize::try_from(slot_index) else {
        return false;
    };
    let Some(item_slot) = definition.item_slots.get(index) else {
        return false;
    };
    if !item_slot.accepts(host, stack) || !slot_lock_allows(runtime, slot_index, stack) {
        return false;
    }
    if item_slot.limit < 0 {
        return false;
    }
    let max_stack = effective_max_stack_size(host, stack);
    let limit = (item_slot.limit as u32).min(max_stack);
    stack.count() <= limit
}

/// `MultiblockSlotController.sanitizeFluidSlots`: mantem apenas escolhas de
/// tanque de slots `FLUID` cujo tanque ainda existe no handler, e chaves em
/// `drainedFluidSlots` de slots `FLUID`/`RESOURCE` do layout cujo slot ainda
/// tem item (quando a slice de itens existe). Reconstroi ambos na ordem do
/// layout e substitui apenas o que mudou na comparacao (ordem ignorada).
///
/// `items == None` (ex.: `state::configure`, sem a slice do BE) mantem a
/// chave drenada se o indice do slot estiver dentro do container
/// (fallback conservador; o tick/`on_load` refaz com os itens).
///
/// Nao marca `pending_changed`/`pending_sync` (Java: os chamadores decidem o
/// reply).
pub fn sanitize_fluid_slots(runtime: &mut Runtime, items: Option<&[Option<ItemStack>]>) -> bool {
    if runtime.menu_layout.slots.is_empty() {
        if runtime.fluid_slot_tanks.is_empty() && runtime.drained_fluid_slots.is_empty() {
            return false;
        }
        runtime.fluid_slot_tanks.clear();
        runtime.drained_fluid_slots.clear();
        return true;
    }
    let container_size = inventory_size(runtime);
    let handler = runtime.storage.fluid_handler().cloned();
    let mut tanks: Vec<(String, String)> = Vec::new();
    let mut drained: Vec<String> = Vec::new();
    for placement in &runtime.menu_layout.slots {
        if placement.role != ItemSlotRole::Fluid && placement.role != ItemSlotRole::Resource {
            continue;
        }
        let key = lock_key(placement);
        if placement.role == ItemSlotRole::Fluid {
            if let Some((_, tank_id)) = runtime
                .fluid_slot_tanks
                .iter()
                .find(|(existing, _)| *existing == key)
            {
                if let Some(handler) = handler.as_ref() {
                    if handler.index_of(tank_id) >= 0 {
                        put_ordered_pair(&mut tanks, key.clone(), tank_id.clone());
                    }
                }
            }
        }
        if runtime.drained_fluid_slots.iter().any(|existing| *existing == key) {
            let in_range = usize::try_from(placement.index)
                .is_ok_and(|index| index < container_size);
            let kept = match items {
                Some(items) => {
                    in_range
                        && usize::try_from(placement.index)
                            .ok()
                            .and_then(|index| items.get(index))
                            .is_some_and(Option::is_some)
                }
                None => in_range,
            };
            if kept {
                push_unique(&mut drained, key);
            }
        }
    }
    let tanks_changed = !same_pairs(&tanks, &runtime.fluid_slot_tanks);
    let drained_changed = !same_string_set(&drained, &runtime.drained_fluid_slots);
    if tanks_changed {
        runtime.fluid_slot_tanks = tanks;
    }
    if drained_changed {
        runtime.drained_fluid_slots = drained;
    }
    tanks_changed || drained_changed
}

/// `MultiblockSlotController.drainResourceSlot`: pede ao storage de recurso
/// do alvo que drene a pilha do slot; se o hook devolver uma pilha diferente,
/// grava no slot, marca a chave como drenada e `pending_changed`.
pub fn drain_resource_slot(
    runtime: &mut Runtime,
    items: &mut [Option<ItemStack>],
    slot_index: i32,
    target: &ResourceSlotTarget,
) -> bool {
    let Some(placement) = placement_at(&runtime.menu_layout, slot_index) else {
        return false;
    };
    let key = lock_key(placement);
    let Ok(index) = usize::try_from(slot_index) else {
        return false;
    };
    let Some(stack) = items.get(index).and_then(|slot| slot.as_ref()).cloned() else {
        return false;
    };
    let drained = {
        let Some(storage) = runtime.storage.resource_storages.get(&target.kind) else {
            return false;
        };
        let Some(tank_index) = usize::try_from(target.index)
            .ok()
            .filter(|index| *index < storage.size())
        else {
            return false;
        };
        storage.drain_container(tank_index, stack.clone())
    };
    if drained == stack {
        return false;
    }
    if let Some(slot) = items.get_mut(index) {
        *slot = Some(drained);
    }
    push_unique(&mut runtime.drained_fluid_slots, key);
    runtime.pending_changed = true;
    true
}

/// `MultiblockSlotController.onResourceSlotPlaced` (lado servidor): limpa a
/// chave drenada e drena o slot de recurso. Retorna `true` se o slot mudou.
///
/// **`[API]` (P2-6)**: chamavel, mas nao ligado ao clique real do menu (o
/// Horizon nao expoe hook de `Slot.setByPlayer` de menu de BE); o caminho
/// ligado e' o shift-click (`menu_quick_move`/`quick_move_special`).
pub fn on_resource_slot_placed(
    runtime: &mut Runtime,
    items: &mut [Option<ItemStack>],
    slot_index: i32,
) -> bool {
    let Some(placement) = placement_at(&runtime.menu_layout, slot_index) else {
        return false;
    };
    let Some(target) = resource_slot_target(runtime, placement) else {
        return false;
    };
    let key = lock_key(placement);
    runtime
        .drained_fluid_slots
        .retain(|existing| *existing != key);
    drain_resource_slot(runtime, items, slot_index, &target)
}

/// `MultiblockSlotController.onResourceSlotTaken` (lado servidor): devolve
/// `(pilha_devolvida, sobra_para_soltar_no_mundo)`.
///
/// Se a chave estava drenada, apenas remove/reaplica a chave e marca
/// `pending_changed`, devolvendo `removed` intacta. Senao, tenta preencher
/// uma unidade via `fillContainer`; se o hook mudar a pilha, a unidade
/// preenchida e' devolvida e `count - 1` sobras ficam no slot (ou no
/// `sobra_para_soltar_no_mundo` quando o slot nao existe na slice).
///
/// **`[API]` (P2-6)**: chamavel, mas nao ligado ao clique real (`Slot.remove`
/// de menu de BE sem hook com retorno/cursor); o caminho ligado e' o
/// shift-click (`controller::quick_move_special`).
pub fn on_resource_slot_taken(
    runtime: &mut Runtime,
    items: &mut [Option<ItemStack>],
    slot_index: i32,
    removed: ItemStack,
) -> (ItemStack, Option<ItemStack>) {
    let Some(placement) = placement_at(&runtime.menu_layout, slot_index) else {
        return (removed, None);
    };
    let key = lock_key(placement);
    let target = resource_slot_target(runtime, placement);
    if let Some(position) = runtime
        .drained_fluid_slots
        .iter()
        .position(|existing| *existing == key)
    {
        runtime.drained_fluid_slots.remove(position);
        let container_size = inventory_size(runtime);
        let slot_in_range = usize::try_from(slot_index).is_ok_and(|index| index < container_size);
        let still_non_empty = slot_in_range
            && usize::try_from(slot_index)
                .ok()
                .and_then(|index| items.get(index))
                .is_some_and(Option::is_some);
        if still_non_empty {
            runtime.drained_fluid_slots.push(key);
        }
        runtime.pending_changed = true;
        return (removed, None);
    }
    let Some(target) = target else {
        return (removed, None);
    };
    let Some(single) = copy_with_count(&removed, 1) else {
        return (removed, None);
    };
    let filled = {
        let Some(storage) = runtime.storage.resource_storages.get(&target.kind) else {
            return (removed, None);
        };
        let Some(tank_index) = usize::try_from(target.index)
            .ok()
            .filter(|index| *index < storage.size())
        else {
            return (removed, None);
        };
        storage.fill_container(tank_index, single.clone())
    };
    if filled == single {
        return (removed, None);
    }
    let mut overflow = None;
    let remaining = removed.count().saturating_sub(1);
    if remaining > 0 {
        if let Some(remainder) = copy_with_count(&removed, remaining) {
            match usize::try_from(slot_index)
                .ok()
                .and_then(|index| items.get_mut(index))
            {
                Some(slot) => {
                    *slot = Some(remainder.clone());
                    if slot.as_ref() != Some(&remainder) {
                        overflow = Some(remainder);
                    }
                }
                None => overflow = Some(remainder),
            }
        }
    }
    runtime.pending_changed = true;
    (filled, overflow)
}

/// `MultiblockSlotController.onFluidSlotTaken(slotIndex, removed)` sobre uma
/// fatia de slots do container (usado pelo quick-move, onde o BE saiu do
/// mundo e os slots vivem em `items`). O enchimento de uma unidade e' feito
/// por `fill(tank_index, removed)` (no controller real,
/// `capability_providers::fill_fluid_container`), que devolve o stack
/// preenchido apenas se algo mudou. Retorna `(devolvido, sobra_para_soltar)`
/// como [`on_resource_slot_taken`]; para `removed.count() == 1` (o caso do
/// quick-move) a sobra e' sempre `None`.
pub fn on_fluid_slot_taken_in(
    runtime: &mut Runtime,
    items: &mut [Option<ItemStack>],
    slot_index: i32,
    removed: ItemStack,
    fill: impl FnOnce(usize, &ItemStack) -> Option<ItemStack>,
) -> (ItemStack, Option<ItemStack>) {
    let Some(placement) = placement_at(&runtime.menu_layout, slot_index) else {
        return (removed, None);
    };
    if placement.role != ItemSlotRole::Fluid || removed.count() == 0 {
        return (removed, None);
    }
    let key = lock_key(placement);
    if let Some(position) = runtime
        .drained_fluid_slots
        .iter()
        .position(|existing| *existing == key)
    {
        runtime.drained_fluid_slots.remove(position);
        let container_size = inventory_size(runtime);
        let slot_in_range = usize::try_from(slot_index).is_ok_and(|index| index < container_size);
        let still_non_empty = slot_in_range
            && usize::try_from(slot_index)
                .ok()
                .and_then(|index| items.get(index))
                .is_some_and(Option::is_some);
        if still_non_empty {
            runtime.drained_fluid_slots.push(key);
        }
        runtime.pending_changed = true;
        return (removed, None);
    }
    let tank_index = fluid_slot_tank_index(runtime, slot_index);
    if tank_index < 0 {
        return (removed, None);
    }
    let Some(filled) = fill(tank_index as usize, &removed) else {
        return (removed, None);
    };
    let mut overflow = None;
    let remaining = removed.count().saturating_sub(1);
    if remaining > 0 {
        if let Some(remainder) = copy_with_count(&removed, remaining) {
            match usize::try_from(slot_index)
                .ok()
                .and_then(|index| items.get_mut(index))
            {
                Some(slot) => {
                    *slot = Some(remainder.clone());
                    if slot.as_ref() != Some(&remainder) {
                        overflow = Some(remainder);
                    }
                }
                None => overflow = Some(remainder),
            }
        }
    }
    runtime.pending_changed = true;
    (filled, overflow)
}

/// `MultiblockDefinitionController.configure(@Nullable MultiblockDefinition)`:
/// `None` = `configure(null)`.
///
/// `host` e' `None` no hook `neighbor_changed_v2` (que so recebe
/// `LevelWriteHost`); a parte de fluidos que depende de `Host` fica adiada
/// para o proximo `apply_pending` com host (ver `storage_controller`).
/// Retorna `true` quando a definicao configurada mudou (`changed` do Java).
pub fn configure(
    host: Option<&dyn Host>,
    runtime: &mut Runtime,
    definition: Option<&MultiblockDefinition>,
    controller_pos: [i32; 3],
) -> bool {
    let Some(definition) = definition else {
        // configure(null): limpa resourceStorages/pendingResources e as
        // capability ports (clearCapabilityPorts); energia, fluidos e seus
        // pendings ficam intactos (como o Java).
        // `MultiblockDefinitionController.invalidateCapabilityPorts`: as portas
        // atuais (inclusive o proprio controlador) sao invalidadas antes do
        // clear.
        let invalidated = runtime
            .capabilities
            .invalidation_positions(controller_pos);
        queue_invalidations(runtime, invalidated);
        runtime.storage.clear_resources();
        runtime.capabilities.clear();
        runtime.configured = None;
        runtime.upgrades = UpgradeRuntime::default();
        runtime.structure_validated = false;
        return false;
    };
    let generation = registry::generation();
    let changed = match &runtime.configured {
        Some((configured_id, configured_generation)) => {
            configured_id != &definition.id || *configured_generation != generation
        }
        None => true,
    };
    if changed {
        let invalidated = runtime
            .capabilities
            .invalidation_positions(controller_pos);
        queue_invalidations(runtime, invalidated);
        runtime.capabilities.clear();
        runtime.upgrades = UpgradeRuntime::default();
        runtime.structure_validated = false;
    }
    runtime.configured = Some((definition.id.clone(), generation));
    // `MultiblockSlotController.configure`:
    // `menuLayout = MultiblockMenuLayout.create(definition)`
    // (fallback documentado no `menu::layout_for` quando o gui custom e' invalido).
    runtime.menu_layout = crate::menu::layout_for(Some(definition));
    runtime.input_slots =
        crate::processing::slot_indices(Some(definition), ItemSlotRole::Input);
    runtime.output_slots =
        crate::processing::slot_indices(Some(definition), ItemSlotRole::Output);
    // `needsItemHandler`: `!(inventory instanceof MultiblockItemHandler)
    // || inventory.getContainerSize() != definition.inventorySize() || changed`.
    let old_size = if runtime.slots_configured {
        runtime.item_slots.len()
    } else {
        crate::menu::DEFAULT_SLOTS
    };
    let new_size = definition.inventory_size().max(0) as usize;
    if !runtime.slots_configured || old_size != new_size || changed {
        // `replaceInventory`: os stacks ja existentes no host ficam nos
        // primeiros `min(anterior, novo)` slots; o excedente e' limpo no
        // proximo ponto com a slice de itens (`clear_excess_item_slots`).
        runtime.item_slots = configured_item_slots(definition);
        runtime.slots_configured = true;
        if runtime.item_slots.len() > crate::menu::DEFAULT_SLOTS {
            log::warn!(
                "Definition '{}' configures {} logical item slots, but Horizon block entities have a fixed {}-slot backing; slots >= {} are unreachable (no resizable block-entity container API) [API P3-5]",
                definition.id,
                runtime.item_slots.len(),
                crate::menu::DEFAULT_SLOTS,
                crate::menu::DEFAULT_SLOTS
            );
        }
    }
    runtime.storage.configure(host, definition, changed);
    // `MultiblockDefinitionController.configure`: slots().sanitizeFluidSlots()
    // depois de configurar os storages e antes de applyPending. Sem a slice de
    // itens aqui (o host do BE nao e' lido no configure), o fallback mantem
    // chaves drenadas cujo indice ainda cabe no container; tick/on_load
    // refinam com os itens reais.
    let _ = sanitize_fluid_slots(runtime, None);
    runtime.storage.apply_pending(host);
    drain_storage_changes(runtime);
    changed
}

/// `MultiblockDefinitionController.ensureConfigured`: configura quando a
/// definicao atual difere da configurada e SEMPRE chama `applyPending`.
/// Retorna `true` quando reconfigurou.
pub fn ensure_configured(
    nbt: &Compound,
    runtime: &mut Runtime,
    host: Option<&dyn Host>,
    controller_pos: [i32; 3],
) -> bool {
    let mut configured_now = false;
    if let Some(definition) = definition(nbt) {
        let generation = registry::generation();
        let already = runtime.configured.as_ref().is_some_and(
            |(configured_id, configured_generation)| {
                *configured_id == definition.id && *configured_generation == generation
            },
        );
        if !already {
            configure(host, runtime, Some(&definition), controller_pos);
            configured_now = true;
        }
    }
    runtime.storage.apply_pending(host);
    drain_storage_changes(runtime);
    configured_now
}

/// `MultiblockDefinitionController.setDefinitionId` (sem `stopMotions`,
/// `assembly().reset()` e o `sendBlockUpdated`, que ficam no chamador).
/// Retorna `true` quando o id mudou.
pub fn set_definition_id(
    nbt: &mut Compound,
    runtime: &mut Runtime,
    new_id: Option<&str>,
    host: Option<&dyn Host>,
    controller_pos: [i32; 3],
) -> bool {
    if definition_id(nbt).as_deref() == new_id {
        return false;
    }
    // `setDefinitionId` Java: `stopMotions()` antes de atribuir o novo id.
    // No caminho com `ServerHost` (`controller::set_definition_id`) o stop ja
    // foi feito com `requestReturn`; aqui (sem host) o mapa e' limpo e o
    // estado persistido e' canonicalizado no NBT de trabalho.
    if runtime.motions.stop(None).changed {
        runtime.motions.save_to_nbt(nbt);
    }
    set_definition_id_key(nbt, new_id);
    // `MultiblockDefinitionController.setDefinitionId`:
    // `this.owner.worldItems().markSyncPending()`. O Java NAO reseta a receita
    // ao trocar a definicao: `MultiblockRecipeController.tick()` reseta so
    // quando a definicao e' nula/sem receita/desformada, tipo de receita nulo
    // ou a receita ativa deixa de casar.
    runtime.world_items.mark_sync_pending();
    if let Some(id) = new_id {
        if let Some(definition) = registry::get(id) {
            configure(host, runtime, Some(&definition), controller_pos);
        }
    }
    drain_storage_changes(runtime);
    true
}

// ---------------------------------------------------------------------------
// Upgrades
// ---------------------------------------------------------------------------

/// `MultiblockUpgradeController.refresh` (nucleo): atualiza `upgrades` sem
/// tocar no restante do runtime. Usado pela validacao e pelo tick de receita
/// (`MultiblockRecipeController.startRecipe`/`resolveActiveRecipe`).
pub fn refresh_upgrades_into(
    query: &dyn BlockQuery,
    upgrades: &mut UpgradeRuntime,
    definition: Option<&MultiblockDefinition>,
    rotation: StructureRotation,
    controller_pos: [i32; 3],
) {
    let Some(definition) = definition else {
        *upgrades = UpgradeRuntime::default();
        return;
    };
    if definition.upgrades.is_empty() {
        *upgrades = UpgradeRuntime::default();
        return;
    }
    let positions = definition.upgrade_members(controller_pos, rotation);
    let mut counts = vec![0i32; definition.upgrades.len()];
    for position in &positions {
        let Some(state) = query.block_state(*position) else {
            continue;
        };
        for (index, upgrade) in definition.upgrades.iter().enumerate() {
            if upgrade.matcher.matches(query, state, rotation) {
                counts[index] += 1;
            }
        }
    }
    *upgrades = UpgradeRuntime {
        members: positions,
        counts,
    };
}

/// `MultiblockUpgradeController.refresh` sobre o runtime completo.
pub fn refresh_upgrades(
    query: &dyn BlockQuery,
    runtime: &mut Runtime,
    definition: Option<&MultiblockDefinition>,
    rotation: StructureRotation,
    controller_pos: [i32; 3],
) {
    refresh_upgrades_into(
        query,
        &mut runtime.upgrades,
        definition,
        rotation,
        controller_pos,
    );
}

/// `MultiblockUpgradeController.bonus`.
pub fn bonus(
    runtime: &Runtime,
    definition: Option<&MultiblockDefinition>,
    modifier: UpgradeModifier,
) -> UpgradeBonus {
    let Some(definition) = definition else {
        return UpgradeBonus::IDENTITY;
    };
    if definition.upgrades.is_empty() || runtime.upgrades.counts.is_empty() {
        return UpgradeBonus::IDENTITY;
    }
    upgrade_math::combine(&definition.upgrades, modifier, &runtime.upgrades.counts)
}

/// `MultiblockControllerBlockEntity.motionDamage`: dano final de uma motion
/// apos os boosters de `damage` (consumido pela entidade de motion na 9E).
pub fn motion_damage(
    runtime: &Runtime,
    definition: Option<&MultiblockDefinition>,
    base: f32,
) -> f32 {
    let Some(definition) = definition else {
        return base;
    };
    if definition.upgrades.is_empty() {
        return base;
    }
    upgrade_math::scaled_damage(
        base,
        bonus(runtime, Some(definition), UpgradeModifier::Damage),
    )
}

/// `MultiblockControllerBlockEntity.boosterDisplayData` (11 ints).
pub fn booster_display_data(
    runtime: &Runtime,
    definition: Option<&MultiblockDefinition>,
) -> [i32; 11] {
    let output = bonus(runtime, definition, UpgradeModifier::Output);
    let speed = bonus(runtime, definition, UpgradeModifier::Speed);
    let energy = bonus(runtime, definition, UpgradeModifier::Energy);
    let efficiency = bonus(runtime, definition, UpgradeModifier::Efficiency);
    let damage = bonus(runtime, definition, UpgradeModifier::Damage);
    let threads =
        upgrade_math::threads(bonus(runtime, definition, UpgradeModifier::Thread)).max(1);
    [
        permille(output.multiplier),
        permille(output.flat),
        permille(speed.multiplier),
        permille(speed.flat),
        permille(energy.multiplier),
        permille(energy.flat),
        permille(efficiency.multiplier),
        permille(efficiency.flat),
        threads,
        permille(damage.multiplier),
        permille(damage.flat),
    ]
}

/// `Math.round(value * 1000)` limitado a `i32` (`0` para nao finitos).
pub fn permille(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let rounded = (value * 1000.0 + 0.5).floor();
    rounded.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;

    use mod_api::testing::FakeHost;
    use mod_api::BlockKey;

    use crate::definitions::types::ItemFilter;

    use crate::definitions::types::{
        BlockMatcher, CapabilityPorts, EnergyCapability, FaceSet, FluidTank, MatcherKind,
        MultiblockModel, MultiblockPattern, MultiblockShape, MultiblockSounds, MultiblockTextures,
        MultiblockType, MultiblockUpgrade, ResourceTankInfo, UpgradeCell, UpgradeMode,
    };
    use crate::query::BlockQuery;

    fn upgrade(
        modifier: UpgradeModifier,
        mode: UpgradeMode,
        factor: f64,
        max_blocks: i32,
    ) -> MultiblockUpgrade {
        MultiblockUpgrade {
            matcher: BlockMatcher {
                kind: MatcherKind::Block {
                    block_id: "minecraft:stone".to_string(),
                },
            },
            modifier,
            mode,
            factor,
            max_blocks,
        }
    }

    fn definition_with_upgrades(upgrades: Vec<MultiblockUpgrade>) -> MultiblockDefinition {
        MultiblockDefinition {
            id: "infinity_nexus_multiblock:test".to_string(),
            schema_version: 1,
            mtype: MultiblockType::Recipe,
            priority: 0,
            tier: 0,
            pattern: MultiblockPattern {
                cells: Vec::new(),
                upgrade_cells: vec![UpgradeCell {
                    x: 0,
                    y: 1,
                    z: 0,
                    symbol: 'U',
                }],
                anchor_offset: [0, 0, 0],
                anchor: 'A',
                upgrade_key: None,
                size_x: 0,
                size_y: 0,
                size_z: 0,
            },
            upgrades,
            motions: Vec::new(),
            world_items: Vec::new(),
            inventory_rows: 1,
            item_slots: Vec::new(),
            energy: None,
            fluid_tanks: Vec::new(),
            gui: None,
            sounds: MultiblockSounds::default(),
            textures: MultiblockTextures::default(),
            model: MultiblockModel::default(),
            shape: MultiblockShape::default(),
            capability_ports: CapabilityPorts::default(),
            resource_configs: BTreeMap::new(),
            resource_tanks: BTreeMap::new(),
            recipe: None,
        }
    }

    #[test]
    fn rotation_codec_round_trip() {
        // Nomes serializados do `Rotation.CODEC` do Java 26.4.1.
        for (value, name) in [
            (StructureRotation::None, "none"),
            (StructureRotation::Clockwise90, "clockwise_90"),
            (StructureRotation::Clockwise180, "180"),
            (StructureRotation::Counterclockwise90, "counterclockwise_90"),
        ] {
            let mut nbt = Compound::new();
            assert!(set_rotation(&mut nbt, value));
            assert!(!set_rotation(&mut nbt, value));
            assert_eq!(rotation(&nbt), value);
            assert_eq!(
                get_string(&nbt, KEY_ROTATION).as_deref(),
                Some(name),
                "nome serializado do Java para {value:?}"
            );
        }
        // Leitura canonica e tolerante (legado maiusculo/aliases).
        for (text, expected) in [
            ("none", StructureRotation::None),
            ("clockwise_90", StructureRotation::Clockwise90),
            ("180", StructureRotation::Clockwise180),
            ("counterclockwise_90", StructureRotation::Counterclockwise90),
            ("NONE", StructureRotation::None),
            ("CLOCKWISE_90", StructureRotation::Clockwise90),
            ("CLOCKWISE_180", StructureRotation::Clockwise180),
            ("CW90", StructureRotation::Clockwise90),
            ("CW180", StructureRotation::Clockwise180),
            ("CCW90", StructureRotation::Counterclockwise90),
            ("bogus", StructureRotation::None),
        ] {
            let mut nbt = Compound::new();
            nbt.insert(KEY_ROTATION.into(), Tag::String(text.into()));
            assert_eq!(rotation(&nbt), expected, "rotation '{text}'");
        }
        // NBT legado maiusculo e' regravado no nome canonico do Java.
        let mut legacy = Compound::new();
        legacy.insert(KEY_ROTATION.into(), Tag::String("CLOCKWISE_180".into()));
        let value = rotation(&legacy);
        assert_eq!(value, StructureRotation::Clockwise180);
        assert!(set_rotation(&mut legacy, value));
        assert_eq!(
            get_string(&legacy, KEY_ROTATION).as_deref(),
            Some("180")
        );
        assert!(!set_rotation(&mut legacy, value));
    }

    #[test]
    fn facing_rotation_tables_match_java() {
        assert_eq!(
            rotation_from_facing(Direction::North),
            StructureRotation::Clockwise180
        );
        assert_eq!(
            rotation_from_facing(Direction::East),
            StructureRotation::Counterclockwise90
        );
        assert_eq!(rotation_from_facing(Direction::South), StructureRotation::None);
        assert_eq!(
            rotation_from_facing(Direction::West),
            StructureRotation::Clockwise90
        );
        assert_eq!(model_rotation(Direction::North), StructureRotation::None);
        assert_eq!(model_rotation(Direction::East), StructureRotation::Clockwise90);
        assert_eq!(model_rotation(Direction::South), StructureRotation::Clockwise180);
        assert_eq!(
            model_rotation(Direction::West),
            StructureRotation::Counterclockwise90
        );
        assert_eq!(
            inverse_rotation(StructureRotation::Clockwise90),
            StructureRotation::Counterclockwise90
        );
        assert_eq!(
            inverse_rotation(StructureRotation::Counterclockwise90),
            StructureRotation::Clockwise90
        );
        assert_eq!(
            inverse_rotation(StructureRotation::Clockwise180),
            StructureRotation::Clockwise180
        );
        assert_eq!(inverse_rotation(StructureRotation::None), StructureRotation::None);
    }

    #[test]
    fn placement_rotation_and_mirror_tables_match_java() {
        assert_eq!(horizontal_from_yaw(0.0), Direction::South);
        assert_eq!(horizontal_from_yaw(90.0), Direction::West);
        assert_eq!(horizontal_from_yaw(180.0), Direction::North);
        assert_eq!(horizontal_from_yaw(-90.0), Direction::East);
        assert_eq!(
            rotate_direction(Direction::North, StructureRotation::Clockwise90),
            Direction::East
        );
        assert_eq!(
            rotate_direction(Direction::North, StructureRotation::Clockwise180),
            Direction::South
        );
        assert_eq!(
            rotate_direction(Direction::North, StructureRotation::Counterclockwise90),
            Direction::West
        );
        assert_eq!(
            rotate_direction(Direction::Up, StructureRotation::Clockwise90),
            Direction::Up
        );
        assert_eq!(
            mirror_direction(Direction::North, StructureMirror::LeftRight),
            Direction::South
        );
        assert_eq!(
            mirror_direction(Direction::East, StructureMirror::LeftRight),
            Direction::East
        );
        assert_eq!(
            mirror_direction(Direction::East, StructureMirror::FrontBack),
            Direction::West
        );
        assert_eq!(
            mirror_direction(Direction::North, StructureMirror::FrontBack),
            Direction::North
        );
    }

    #[test]
    fn persisted_fields_round_trip() {
        let mut nbt = Compound::new();
        assert_eq!(definition_id(&nbt), None);
        assert!(!formed(&nbt));
        assert_eq!(origin(&nbt), [0, 0, 0]);
        assert!(members(&nbt).is_empty());

        assert!(set_definition_id_key(&mut nbt, Some("infinity_nexus_multiblock:steam_generator")));
        assert!(!set_definition_id_key(&mut nbt, Some("infinity_nexus_multiblock:steam_generator")));
        assert!(set_formed(&mut nbt, true));
        assert!(!set_formed(&mut nbt, true));
        assert!(set_origin(&mut nbt, [10, 64, -5]));
        assert!(!set_origin(&mut nbt, [10, 64, -5]));
        assert!(set_members(&mut nbt, &[[1, 2, 3], [-4, 5, -6]]));
        assert!(!set_members(&mut nbt, &[[1, 2, 3], [-4, 5, -6]]));
        assert!(members_equal(&nbt, &[[1, 2, 3], [-4, 5, -6]]));
        assert!(!members_equal(&nbt, &[[1, 2, 3]]));
        // Lista com qualquer entrada invalida falha inteira no codec do Java
        // (`BlockPos.CODEC.listOf()`): equivale a lista vazia.
        let mut malformed = Compound::new();
        malformed.insert(
            KEY_MEMBERS.into(),
            Tag::List(vec![Tag::IntArray(vec![1, 2, 3]), Tag::Int(9)]),
        );
        assert!(members(&malformed).is_empty());
        assert!(!members_equal(&malformed, &[[1, 2, 3]]));
        assert!(members_equal(&malformed, &[]));
        assert!(!members_canonical(&malformed));
        // `IntArray` com tamanho diferente de 3 tambem invalida a entrada.
        let mut wrong_len = Compound::new();
        wrong_len.insert(
            KEY_MEMBERS.into(),
            Tag::List(vec![Tag::IntArray(vec![1, 2, 3, 4])]),
        );
        assert!(members(&wrong_len).is_empty());
        // Forma tolerada pelo codec (lista de 3 numeros) le, mas o save
        // canonico regrava como `IntArray`.
        let mut list_form = Compound::new();
        list_form.insert(
            KEY_MEMBERS.into(),
            Tag::List(vec![Tag::List(vec![
                Tag::Int(1),
                Tag::Int(2),
                Tag::Int(3),
            ])]),
        );
        assert_eq!(members(&list_form), vec![[1, 2, 3]]);
        assert!(!members_canonical(&list_form));
        assert!(set_members(&mut list_form, &[[1, 2, 3]]));
        assert!(members_canonical(&list_form));
        let mut absent = Compound::new();
        assert!(members_equal(&absent, &[]));
        assert!(!members_equal(&absent, &[[1, 2, 3]]));
        assert!(set_members(&mut absent, &[]));
        assert!(!set_members(&mut absent, &[]));

        assert_eq!(
            definition_id(&nbt).as_deref(),
            Some("infinity_nexus_multiblock:steam_generator")
        );
        assert!(formed(&nbt));
        assert_eq!(origin(&nbt), [10, 64, -5]);
        assert_eq!(members(&nbt), vec![[1, 2, 3], [-4, 5, -6]]);

        assert!(set_definition_id_key(&mut nbt, None));
        assert_eq!(definition_id(&nbt), None);
    }

    #[test]
    fn block_pos_parsers_are_tolerant() {
        assert_eq!(
            read_block_pos(&Tag::IntArray(vec![1, 2, 3])),
            Some([1, 2, 3])
        );
        assert_eq!(
            read_block_pos(&Tag::List(vec![Tag::Int(4), Tag::Int(5), Tag::Int(6)])),
            Some([4, 5, 6])
        );
        assert_eq!(
            read_block_pos(&Tag::compound([
                ("x", Tag::Int(7)),
                ("y", Tag::Int(8)),
                ("z", Tag::Int(9)),
            ])),
            Some([7, 8, 9])
        );
        assert_eq!(read_block_pos(&Tag::IntArray(vec![1, 2])), None);
    }

    #[test]
    fn permille_matches_java_math_round_clamped() {
        assert_eq!(permille(1.0), 1000);
        assert_eq!(permille(0.0), 0);
        assert_eq!(permille(1.2344), 1234);
        assert_eq!(permille(1.2345), 1235);
        assert_eq!(permille(f64::NAN), 0);
        assert_eq!(permille(f64::INFINITY), 0);
        assert_eq!(permille(-1.5), -1500);
        assert_eq!(permille(f64::MAX), i32::MAX);
        assert_eq!(permille(f64::MIN), i32::MIN);
    }

    #[test]
    fn booster_display_defaults_are_identity() {
        let runtime = Runtime::default();
        assert_eq!(
            booster_display_data(&runtime, None),
            [1000, 0, 1000, 0, 1000, 0, 1000, 0, 1, 1000, 0]
        );
        assert_eq!(
            bonus(&runtime, None, UpgradeModifier::Output),
            UpgradeBonus::IDENTITY
        );
    }

    #[test]
    fn bonus_combines_runtime_counts_and_booster_display_matches_java() {
        let definition = definition_with_upgrades(vec![
            upgrade(UpgradeModifier::Output, UpgradeMode::Additive, 0.25, 3),
            upgrade(UpgradeModifier::Output, UpgradeMode::Flat, 0.5, 2),
            upgrade(UpgradeModifier::Speed, UpgradeMode::Additive, 0.5, 2),
            upgrade(UpgradeModifier::Speed, UpgradeMode::Multiplicative, 0.5, 2),
            upgrade(UpgradeModifier::Energy, UpgradeMode::Additive, 0.25, 2),
            upgrade(UpgradeModifier::Energy, UpgradeMode::Flat, 10.0, 1),
            upgrade(
                UpgradeModifier::Efficiency,
                UpgradeMode::Multiplicative,
                0.5,
                1,
            ),
            upgrade(UpgradeModifier::Efficiency, UpgradeMode::Flat, 2.0, 2),
            upgrade(UpgradeModifier::Thread, UpgradeMode::Additive, 2.5, 1),
            upgrade(UpgradeModifier::Damage, UpgradeMode::Additive, 0.5, 2),
            upgrade(UpgradeModifier::Damage, UpgradeMode::Flat, 3.0, 2),
        ]);
        let runtime = Runtime {
            upgrades: UpgradeRuntime {
                members: vec![[0, 1, 0]],
                counts: vec![2, 1, 1, 2, 1, 1, 1, 2, 1, 1, 1],
            },
            ..Runtime::default()
        };

        // Output: additive 2*0.25 = 0.5 -> mult 1.5; flat 1*0.5 = 0.5.
        assert_eq!(
            bonus(&runtime, Some(&definition), UpgradeModifier::Output),
            UpgradeBonus {
                multiplier: 1.5,
                flat: 0.5
            }
        );
        // Speed: additive 1*0.5 -> 0.5; multiplicative 0.5^2 = 0.25;
        // (1 - 0.5) * 0.25 = 0.125.
        assert_eq!(
            bonus(&runtime, Some(&definition), UpgradeModifier::Speed),
            UpgradeBonus {
                multiplier: 0.125,
                flat: 0.0
            }
        );
        // Energy: (1 - 0.25) = 0.75; flat 10.
        assert_eq!(
            bonus(&runtime, Some(&definition), UpgradeModifier::Energy),
            UpgradeBonus {
                multiplier: 0.75,
                flat: 10.0
            }
        );
        // Efficiency: 0.5^1 = 0.5; flat 2*2 = 4.
        assert_eq!(
            bonus(&runtime, Some(&definition), UpgradeModifier::Efficiency),
            UpgradeBonus {
                multiplier: 0.5,
                flat: 4.0
            }
        );
        // Thread: 1 + 1*2.5 = 3.5.
        assert_eq!(
            bonus(&runtime, Some(&definition), UpgradeModifier::Thread),
            UpgradeBonus {
                multiplier: 3.5,
                flat: 0.0
            }
        );
        // Damage: 1 + 0.5 = 1.5; flat 3.
        assert_eq!(
            bonus(&runtime, Some(&definition), UpgradeModifier::Damage),
            UpgradeBonus {
                multiplier: 1.5,
                flat: 3.0
            }
        );

        assert_eq!(
            booster_display_data(&runtime, Some(&definition)),
            [
                1500, 500, // output mult/flat
                125, 0, // speed
                750, 10000, // energy
                500, 4000, // efficiency
                3, // threads (1 + floor(2.5))
                1500, 3000, // damage
            ]
        );

        // Sem upgrades na definicao ou sem counts no runtime: identidade.
        let no_upgrades = definition_with_upgrades(Vec::new());
        assert_eq!(
            bonus(&runtime, Some(&no_upgrades), UpgradeModifier::Output),
            UpgradeBonus::IDENTITY
        );
        let empty_counts = Runtime {
            upgrades: UpgradeRuntime {
                members: runtime.upgrades.members.clone(),
                counts: Vec::new(),
            },
            ..Runtime::default()
        };
        assert_eq!(
            bonus(&empty_counts, Some(&definition), UpgradeModifier::Output),
            UpgradeBonus::IDENTITY
        );

        // Thread cap 64 e overflow do `1 + (int)` normalizado para 1.
        let mut thread_definition =
            definition_with_upgrades(vec![upgrade(
                UpgradeModifier::Thread,
                UpgradeMode::Additive,
                100.0,
                1,
            )]);
        let thread_runtime = Runtime {
            upgrades: UpgradeRuntime {
                members: vec![[0, 1, 0]],
                counts: vec![1],
            },
            ..Runtime::default()
        };
        assert_eq!(
            booster_display_data(&thread_runtime, Some(&thread_definition))[8],
            64
        );
        thread_definition.upgrades[0].factor = 1.0e300;
        assert_eq!(
            booster_display_data(&thread_runtime, Some(&thread_definition))[8],
            1
        );
    }

    struct NoBlocks;

    impl BlockQuery for NoBlocks {
        fn block_state(&self, _pos: [i32; 3]) -> Option<BlockState> {
            None
        }

        fn block_state_id(&self, _name: &str) -> Option<BlockState> {
            None
        }

        fn block_state_default(&self, _block: BlockKey) -> Option<BlockState> {
            None
        }

        fn block_in_tag(&self, _block: BlockKey, _tag: &str) -> Option<bool> {
            None
        }

        fn block_name(&self, _block: BlockKey) -> Option<String> {
            None
        }

        fn state_property(&self, _state: BlockState, _key: &str) -> Option<String> {
            None
        }

        fn state_with_property(
            &self,
            _state: BlockState,
            _key: &str,
            _value: &str,
        ) -> Option<BlockState> {
            None
        }

        fn rotated(
            &self,
            _state: BlockState,
            _pos: [i32; 3],
            _rotation: StructureRotation,
        ) -> Option<BlockState> {
            None
        }

        fn replaceable(&self, _state: BlockState) -> Option<bool> {
            None
        }

        fn block_entity_data_at(&self, _pos: [i32; 3]) -> Option<Compound> {
            None
        }

        fn is_loaded(&self, _pos: [i32; 3]) -> bool {
            true
        }

        fn game_time(&self) -> Option<i64> {
            Some(0)
        }

        fn dimension(&self) -> &str {
            "minecraft:overworld"
        }
    }

    #[test]
    fn motion_damage_applies_damage_bonus_and_bails_without_definition_or_upgrades() {
        let definition = definition_with_upgrades(vec![
            upgrade(UpgradeModifier::Damage, UpgradeMode::Additive, 0.5, 2),
            upgrade(UpgradeModifier::Damage, UpgradeMode::Flat, 1.0, 2),
        ]);
        let runtime = Runtime {
            upgrades: UpgradeRuntime {
                members: vec![[0, 1, 0]],
                counts: vec![1, 1],
            },
            ..Runtime::default()
        };
        // (1 + 0.5) * 4 + 1 = 7.
        assert_eq!(motion_damage(&runtime, Some(&definition), 4.0), 7.0);
        // Sem definicao/upgrades devolve a base crua (mesmo <= 0).
        assert_eq!(motion_damage(&runtime, None, 4.0), 4.0);
        assert_eq!(motion_damage(&runtime, None, -2.0), -2.0);
        let no_upgrades = definition_with_upgrades(Vec::new());
        assert_eq!(motion_damage(&runtime, Some(&no_upgrades), 0.0), 0.0);
        assert_eq!(motion_damage(&runtime, Some(&no_upgrades), -2.0), -2.0);
        // Com upgrades mas counts vazios, `scaledDamage` zera base <= 0.
        let empty_counts = Runtime::default();
        assert_eq!(motion_damage(&empty_counts, Some(&definition), 4.0), 4.0);
        assert_eq!(motion_damage(&empty_counts, Some(&definition), 0.0), 0.0);
        // Counts zero tambem sao identidade.
        let zero_runtime = Runtime {
            upgrades: UpgradeRuntime {
                members: vec![[0, 1, 0]],
                counts: vec![0, 0],
            },
            ..Runtime::default()
        };
        assert_eq!(motion_damage(&zero_runtime, Some(&definition), 4.0), 4.0);
    }

    #[test]
    fn refresh_upgrades_resets_without_definition_or_upgrades_and_clears_stale_state() {
        let query = NoBlocks;
        let mut runtime = Runtime {
            upgrades: UpgradeRuntime {
                members: vec![[1, 2, 3]],
                counts: vec![5, 6],
            },
            ..Runtime::default()
        };
        // Sem definicao (level nulo/definicao ausente): reset.
        refresh_upgrades(&query, &mut runtime, None, StructureRotation::None, [0, 0, 0]);
        assert_eq!(runtime.upgrades, UpgradeRuntime::default());

        // Definicao sem upgrades: reset mesmo com celulas de upgrade.
        let empty = definition_with_upgrades(Vec::new());
        runtime.upgrades = UpgradeRuntime {
            members: vec![[9, 9, 9]],
            counts: vec![3],
        };
        refresh_upgrades(
            &query,
            &mut runtime,
            Some(&empty),
            StructureRotation::None,
            [0, 0, 0],
        );
        assert_eq!(runtime.upgrades, UpgradeRuntime::default());

        // Definicao com upgrades: guarda os membros e zera counts quando a
        // query nao devolve estado em nenhuma celula.
        let definition = definition_with_upgrades(vec![
            upgrade(UpgradeModifier::Output, UpgradeMode::Additive, 0.5, 2),
            upgrade(UpgradeModifier::Speed, UpgradeMode::Additive, 0.25, 1),
        ]);
        runtime.upgrades = UpgradeRuntime {
            members: vec![[9, 9, 9]],
            counts: vec![3, 3],
        };
        refresh_upgrades(
            &query,
            &mut runtime,
            Some(&definition),
            StructureRotation::None,
            [10, 64, 5],
        );
        assert_eq!(runtime.upgrades.members, vec![[10, 65, 5]]);
        assert_eq!(runtime.upgrades.counts, vec![0, 0]);
        assert_eq!(
            bonus(&runtime, Some(&definition), UpgradeModifier::Output),
            UpgradeBonus::IDENTITY
        );
    }

    #[test]
    fn pending_nbt_merges_and_applies_recipe_snapshot() {
        use crate::recipe_state::{self, RecipeSnapshot};

        let mut nbt = Compound::new();
        let snapshot = RecipeSnapshot {
            progress: 7,
            max_progress: 20,
            active_recipe_id: Some("infinity_nexus_multiblock:test_recipe".into()),
            active_threads: 2,
            active_energy_total: 450,
            active_entity_types: vec!["minecraft:pig".into()],
        };
        let mut pending = PendingNbt::default();
        assert!(pending.is_empty());
        pending.merge(&PendingNbt {
            recipe: Some(snapshot.clone()),
            ..Default::default()
        });
        assert!(!pending.is_empty());
        assert!(pending.apply(&mut nbt));
        assert_eq!(recipe_state::read_snapshot(&nbt, |_| true), snapshot);
        assert!(!pending.apply(&mut nbt));

        // Merge com `recipe: None` preserva o pendente; `Some` substitui.
        pending.merge(&PendingNbt {
            origin: Some([1, 2, 3]),
            ..Default::default()
        });
        assert_eq!(pending.recipe, Some(snapshot));
        pending.merge(&PendingNbt {
            recipe: Some(RecipeSnapshot::default()),
            ..Default::default()
        });
        assert_eq!(pending.recipe, Some(RecipeSnapshot::default()));
        assert!(pending.apply(&mut nbt));
        assert_eq!(
            recipe_state::read_snapshot(&nbt, |_| true),
            RecipeSnapshot::default()
        );
        assert_eq!(origin(&nbt), [1, 2, 3]);
    }

    #[test]
    fn pending_nbt_merges_and_applies_motion_state() {
        use crate::motion_controller::{MotionController, MotionNbtState};

        let uuid = 0xaaaa_bbbb_cccc_dddd_eeee_ffff_0000_1111u128;
        let state = MotionNbtState {
            active: true,
            entities: vec![("arm".to_string(), uuid)],
        };
        let mut nbt = Compound::new();
        let mut pending = PendingNbt::default();
        pending.merge(&PendingNbt {
            motions: Some(state.clone()),
            ..Default::default()
        });
        assert!(!pending.is_empty());
        assert!(pending.apply(&mut nbt));
        assert_eq!(MotionController::nbt_state(&nbt), state);
        assert!(!pending.apply(&mut nbt));

        // Merge com `motions: None` preserva; `Some` substitui.
        pending.merge(&PendingNbt {
            origin: Some([4, 5, 6]),
            ..Default::default()
        });
        assert_eq!(pending.motions, Some(state));
        let stopped = MotionNbtState::default();
        pending.merge(&PendingNbt {
            motions: Some(stopped.clone()),
            ..Default::default()
        });
        assert_eq!(pending.motions, Some(stopped));
    }

    #[test]
    fn set_definition_id_stops_motions_before_assigning_new_id() {
        use crate::motion_controller::{MotionController, MotionNbtState};

        let uuid = 0x1234_5678_9abc_def0_0fed_cba9_8765_4321u128;
        let mut nbt = Compound::new();
        set_definition_id_key(&mut nbt, Some("infinity_nexus_multiblock:old"));
        let mut runtime = Runtime::default();
        runtime.motions.set_active(true, None);
        runtime.motions.track_entity("arm", uuid);
        assert!(runtime.motions.save_to_nbt(&mut nbt));

        assert!(set_definition_id(&mut nbt, &mut runtime, None, None, [0, 0, 0]));
        assert_eq!(definition_id(&nbt), None);
        assert_eq!(MotionController::nbt_state(&nbt), MotionNbtState::default());
        assert!(runtime.motions.motion_entities().is_empty());
        assert!(!runtime.motions.is_active());
    }

    #[test]
    fn set_definition_id_preserves_recipe_on_change_and_same_id() {
        use crate::recipe_state::{self, RecipeRuntime};

        let mut nbt = Compound::new();
        assert!(set_definition_id_key(
            &mut nbt,
            Some("infinity_nexus_multiblock:old")
        ));
        let mut runtime = Runtime::default();
        runtime.recipe = RecipeRuntime {
            progress: 13,
            max_progress: 40,
            active_recipe_id: Some("infinity_nexus_multiblock:test_recipe".into()),
            active_recipe: None,
            active_threads: 3,
            active_energy_total: 900,
            active_entity_types: vec!["minecraft:pig".into()],
            area_entity_counts: Vec::new(),
            last_area_entity_scan: recipe_state::INITIAL_AREA_ENTITY_SCAN,
            cached_info_status: [0, 0, 0],
            last_info_status_game_time: -1,
        };
        recipe_state::save_to_nbt(&mut nbt, &runtime.recipe);

        let before = runtime.recipe.clone();
        assert!(set_definition_id(&mut nbt, &mut runtime, None, None, [0, 0, 0]));
        assert_eq!(definition_id(&nbt), None);
        // Java `setDefinitionId` nao reseta a receita; o reset fica no tick da
        // receita quando a definicao/tipo deixam de valer.
        assert_eq!(runtime.recipe, before);
        assert_eq!(
            recipe_state::read_snapshot(&nbt, |_| true),
            before.snapshot()
        );

        // Mesmo id: retorna false e nao altera a receita.
        runtime.recipe.progress = 5;
        recipe_state::write_snapshot(&mut nbt, &runtime.recipe.snapshot());
        assert!(!set_definition_id(&mut nbt, &mut runtime, None, None, [0, 0, 0]));
        assert_eq!(runtime.recipe.progress, 5);
        assert_eq!(recipe_state::read_snapshot(&nbt, |_| true).progress, 5);
    }

    fn storage_definition() -> MultiblockDefinition {
        let mut definition = definition_with_upgrades(Vec::new());
        definition.energy = Some(EnergyCapability {
            id: "energy".to_string(),
            capacity: 1000,
            max_receive: 200,
            max_extract: 50,
        });
        definition.fluid_tanks = vec![FluidTank {
            id: "tank".to_string(),
            capacity: 500,
            max_receive: 500,
            max_extract: 500,
            filter: None,
            port: None,
        }];
        definition.resource_configs.insert(
            "chemical".to_string(),
            mod_api::serde_json::json!([{ "id": "gas", "capacity": 100 }]),
        );
        definition
            .resource_tanks
            .insert("chemical".to_string(), vec![ResourceTankInfo::new("gas", 100)]);
        definition
    }

    fn fluid_host() -> FakeHost {
        let mut host = FakeHost::new();
        host.registries
            .resolve_fluids(["minecraft:water"])
            .expect("resolve fake fluids");
        host
    }

    #[test]
    fn configure_storage_changed_reset_and_null_semantics() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let host = fluid_host();
        let definition = storage_definition();
        let mut runtime = Runtime::default();

        // Primeira configuracao: changed = true, storages criados.
        assert!(configure(Some(&host), &mut runtime, Some(&definition), [0, 0, 0]));
        assert!(runtime.storage.energy_storage().is_some());
        assert!(runtime.storage.fluid_handler().is_some());
        assert!(runtime.storage.resource_storage("chemical").is_some());
        assert!(runtime
            .configured
            .as_ref()
            .is_some_and(|(id, _)| id == &definition.id));

        // Estado de upgrades/estrutura e' preservado quando changed = false.
        runtime.structure_validated = true;
        runtime.upgrades = UpgradeRuntime {
            members: vec![[1, 2, 3]],
            counts: vec![2],
        };
        assert_eq!(
            runtime.storage.energy_storage_mut().unwrap().receive(100),
            100
        );
        assert!(!configure(Some(&host), &mut runtime, Some(&definition), [0, 0, 0]));
        assert_eq!(runtime.storage.energy_storage().unwrap().amount(), 100);
        assert!(runtime.structure_validated);
        assert_eq!(runtime.upgrades.counts, vec![2]);

        // Geracao do registro diferente equivale a definicao recriada.
        if let Some((_, generation)) = runtime.configured.as_mut() {
            *generation = generation.wrapping_add(1);
        }
        assert!(configure(Some(&host), &mut runtime, Some(&definition), [0, 0, 0]));
        // Rebuild preserva a energia limitada a capacidade.
        assert_eq!(runtime.storage.energy_storage().unwrap().amount(), 100);
        assert!(!runtime.structure_validated);
        assert_eq!(runtime.upgrades, UpgradeRuntime::default());

        // configure(null): limpa so recursos e pendings de recurso; energia,
        // fluidos, pendings e upgrades sao resetados como no Java.
        runtime.structure_validated = true;
        runtime.upgrades = UpgradeRuntime {
            members: vec![[4, 5, 6]],
            counts: vec![1],
        };
        runtime.storage.pending_energy = Some(Compound::new());
        runtime.storage.pending_fluid = Some(Compound::new());
        runtime
            .storage
            .pending_resources
            .insert("chemical".to_string(), Compound::new());
        assert!(!configure(Some(&host), &mut runtime, None, [0, 0, 0]));
        assert!(runtime.storage.energy_storage().is_some());
        assert!(runtime.storage.fluid_handler().is_some());
        assert!(runtime.storage.pending_energy.is_some());
        assert!(runtime.storage.pending_fluid.is_some());
        assert!(runtime.storage.resource_storage("chemical").is_none());
        assert!(runtime.storage.pending_resources.is_empty());
        assert!(runtime.configured.is_none());
        assert!(!runtime.structure_validated);
        assert_eq!(runtime.upgrades, UpgradeRuntime::default());
    }

    #[test]
    fn ensure_configured_applies_pending_and_set_definition_id_configures() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let host = fluid_host();
        let definition = storage_definition();
        let original = registry::all()
            .into_iter()
            .map(|definition| (definition.id.clone(), (*definition).clone()))
            .collect::<BTreeMap<_, _>>();
        let mut replaced = original.clone();
        replaced.insert(definition.id.clone(), definition.clone());
        registry::replace_all(replaced);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut nbt = Compound::new();
            set_definition_id_key(&mut nbt, Some(&definition.id));
            let mut runtime = Runtime::default();

            // Primeira chamada configura os storages.
            assert!(ensure_configured(&nbt, &mut runtime, Some(&host), [0, 0, 0]));
            let energy = runtime.storage.energy_storage().expect("energy storage");
            assert_eq!(energy.capacity(), 1000);

            // Ja configurado: retorna false, mas SEMPRE aplica pendentes.
            let mut pending = Compound::new();
            pending.insert("energy".into(), Tag::Int(77));
            runtime.storage.pending_energy = Some(pending);
            assert!(!ensure_configured(&nbt, &mut runtime, Some(&host), [0, 0, 0]));
            assert_eq!(runtime.storage.energy_storage().unwrap().amount(), 77);
            assert!(runtime.storage.pending_energy.is_none());

            // Sem host (level nulo): nao aplica pendentes.
            let mut pending = Compound::new();
            pending.insert("energy".into(), Tag::Int(88));
            runtime.storage.pending_energy = Some(pending);
            assert!(!ensure_configured(&nbt, &mut runtime, None, [0, 0, 0]));
            assert_eq!(runtime.storage.energy_storage().unwrap().amount(), 77);
            assert!(runtime.storage.pending_energy.is_some());

            // setDefinitionId configura quando o id existe no registro.
            let mut fresh_nbt = Compound::new();
            let mut fresh = Runtime::default();
            assert!(set_definition_id(
                &mut fresh_nbt,
                &mut fresh,
                Some(&definition.id),
                Some(&host),
                [0, 0, 0]
            ));
            assert!(fresh.storage.energy_storage().is_some());
            assert!(fresh
                .configured
                .as_ref()
                .is_some_and(|(id, _)| id == &definition.id));
            // Mesmo id de novo: retorna false e nao mexe.
            assert!(!set_definition_id(
                &mut fresh_nbt,
                &mut fresh,
                Some(&definition.id),
                Some(&host),
                [0, 0, 0]
            ));
        }));
        registry::replace_all(original);
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
    }

    #[test]
    fn store_drains_storage_callback_into_pending_flags() {
        let host = fluid_host();
        let definition = storage_definition();
        let dimension = "minecraft:overworld";
        let pos = [4321, 64, -4321];
        let mut runtime = Runtime::default();
        assert!(configure(Some(&host), &mut runtime, Some(&definition), [0, 0, 0]));
        assert_eq!(
            runtime.storage.energy_storage_mut().unwrap().receive(40),
            40
        );
        // O callback de `onCapabilityChanged` liga o sinal no storage.
        store(dimension, pos, runtime);
        let mut loaded = load(dimension, pos);
        assert!(loaded.pending_changed);
        assert!(loaded.capability_sync_pending);
        assert!(!loaded.storage.take_capability_changed());

        // Sem novas mudancas o store nao religa os flags.
        loaded.pending_changed = false;
        loaded.capability_sync_pending = false;
        store(dimension, pos, loaded);
        let reloaded = load(dimension, pos);
        assert!(!reloaded.pending_changed);
        assert!(!reloaded.capability_sync_pending);
        reset(dimension, pos);
    }

    #[test]
    fn removed_resources_stash_is_kept_across_reset_until_taken() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dimension = "minecraft:overworld";
        let pos = [4322, 64, -4322];
        let entries = vec![
            crate::components::StoredResource::new("chemical", "gas", "mekanism:oxygen", 40)
                .expect("valid stored resource"),
        ];
        // Snapshot vazio nao guarda nada.
        stash_removed_resources(dimension, pos, Vec::new());
        assert!(take_removed_resources(dimension, pos).is_empty());

        // `reset` (chamado no pre_remove) preserva o snapshot guardado.
        stash_removed_resources(dimension, pos, entries.clone());
        reset(dimension, pos);
        assert_eq!(take_removed_resources(dimension, pos), entries);
        // Consumido uma vez, nao fica para tras.
        assert!(take_removed_resources(dimension, pos).is_empty());

        // `clear_removed_resources` descarta um pendente nao consumido.
        stash_removed_resources(dimension, pos, entries);
        clear_removed_resources(dimension, pos);
        assert!(take_removed_resources(dimension, pos).is_empty());
    }

    #[test]
    fn partition_invalidations_counts_applied_and_keeps_failed_order() {
        let (applied, failed) = partition_invalidations(
            [[1, 0, 0], [2, 0, 0], [3, 0, 0], [4, 0, 0]],
            |pos| pos[0] % 2 == 0,
        );
        assert_eq!(applied, 2);
        assert_eq!(failed, vec![[1, 0, 0], [3, 0, 0]]);
        // Tudo aceito: nenhum falha; nada a invalidar: tudo falha.
        assert_eq!(
            partition_invalidations([[7, 0, 0]], |_| true),
            (1, Vec::new())
        );
        assert_eq!(
            partition_invalidations([[7, 0, 0], [8, 0, 0]], |_| false),
            (0, vec![[7, 0, 0], [8, 0, 0]])
        );
    }

    #[test]
    fn flush_runtime_invalidations_with_keeps_only_failed_positions_for_retry() {
        let mut runtime = Runtime::default();
        queue_invalidations(&mut runtime, [[3, 0, 0], [1, 0, 0], [2, 0, 0]]);
        let mut seen = Vec::new();
        let applied = flush_runtime_invalidations_with(&mut runtime, |pos| {
            seen.push(pos);
            pos != [2, 0, 0]
        });
        assert_eq!(seen, vec![[1, 0, 0], [2, 0, 0], [3, 0, 0]]);
        assert_eq!(applied, 2);
        assert_eq!(
            runtime.pending_invalidations.iter().copied().collect::<Vec<_>>(),
            vec![[2, 0, 0]]
        );

        // Segunda tentativa aceita a posicao que falhou e esvazia a fila.
        let applied = flush_runtime_invalidations_with(&mut runtime, |pos| {
            seen.push(pos);
            pos == [2, 0, 0]
        });
        assert_eq!(applied, 1);
        assert!(runtime.pending_invalidations.is_empty());
        assert_eq!(seen, vec![[1, 0, 0], [2, 0, 0], [3, 0, 0], [2, 0, 0]]);

        // Fila vazia e' no-op.
        let mut calls = 0;
        assert_eq!(
            flush_runtime_invalidations_with(&mut runtime, |_| {
                calls += 1;
                true
            }),
            0
        );
        assert_eq!(calls, 0);
    }

    #[test]
    fn invalidate_runtime_for_unload_applies_pending_and_ports_once_discarding_failures() {
        let mut runtime = Runtime::default();
        runtime
            .capabilities
            .set_ports_for_test([[2, 0, 0]], [[3, 0, 0]], [[4, 0, 0]], []);
        queue_invalidation(&mut runtime, [1, 0, 0]);
        queue_invalidation(&mut runtime, [2, 0, 0]); // ja e' porta de item
        let controller = [0, 0, 0];
        let mut seen = Vec::new();
        let applied = invalidate_runtime_for_unload(&mut runtime, controller, |pos| {
            seen.push(pos);
            pos != [3, 0, 0]
        });
        // Ordem deterministica (BTreeSet): controlador, pendente, portas.
        assert_eq!(
            seen,
            vec![[0, 0, 0], [1, 0, 0], [2, 0, 0], [3, 0, 0], [4, 0, 0]]
        );
        assert_eq!(applied, 4);
        // Falha descartada e fila consumida (runtime sera' resetado).
        assert!(runtime.pending_invalidations.is_empty());

        // Sem portas/fila, o proprio controlador ainda e' invalidado.
        let mut empty = Runtime::default();
        let mut seen = Vec::new();
        let applied = invalidate_runtime_for_unload(&mut empty, [9, 0, 0], |pos| {
            seen.push(pos);
            true
        });
        assert_eq!(seen, vec![[9, 0, 0]]);
        assert_eq!(applied, 1);
    }

    #[test]
    fn configure_builds_default_and_explicit_item_slots_and_indices() {
        let host = fluid_host();
        let mut default_definition = definition_with_upgrades(Vec::new());
        default_definition.id = "infinity_nexus_multiblock:slots_default".to_string();
        default_definition.inventory_rows = 3;
        default_definition.item_slots = Vec::new();
        let mut runtime = Runtime::default();
        assert!(!runtime.slots_configured);
        assert!(runtime.item_slots.is_empty());
        assert!(configure(
            Some(&host),
            &mut runtime,
            Some(&default_definition),
            [0, 0, 0]
        ));
        assert!(runtime.slots_configured);
        // Sem item_slots: defaultInventorySlots(inventory_rows * 9).
        assert_eq!(runtime.item_slots.len(), 27);
        for (index, slot) in runtime.item_slots.iter().enumerate() {
            assert_eq!(slot.id, format!("slot_{index}"));
            assert_eq!(slot.role, ItemSlotRole::Storage);
            assert!(slot.filter.is_none());
            assert_eq!(slot.limit, 64);
            assert_eq!(slot.insert_faces, FaceSet::ALL);
            assert_eq!(slot.extract_faces, FaceSet::ALL);
            assert!(slot.position.is_none());
        }
        // slotIndices so percorre definition.itemSlots (vazio nos defaults).
        assert!(runtime.input_slots.is_empty());
        assert!(runtime.output_slots.is_empty());
        assert_eq!(runtime.menu_layout.slots.len(), 27);

        // Definicao com item_slots explicitos: tamanho = item_slots.len() e
        // indices de entrada/saida por papel.
        let mut explicit = definition_with_upgrades(Vec::new());
        explicit.id = "infinity_nexus_multiblock:slots_explicit".to_string();
        explicit.inventory_rows = 3;
        explicit.item_slots = vec![
            ItemSlot {
                id: "in".to_string(),
                role: ItemSlotRole::Input,
                filter: None,
                limit: 16,
                insert_faces: FaceSet::from_directions(&[Direction::North]),
                extract_faces: FaceSet::EMPTY,
                position: None,
            },
            ItemSlot {
                id: "out".to_string(),
                role: ItemSlotRole::Output,
                filter: None,
                limit: 64,
                insert_faces: FaceSet::EMPTY,
                extract_faces: FaceSet::from_directions(&[Direction::South]),
                position: None,
            },
            ItemSlot {
                id: "fuel".to_string(),
                role: ItemSlotRole::Fuel,
                filter: None,
                limit: 8,
                insert_faces: FaceSet::ALL,
                extract_faces: FaceSet::EMPTY,
                position: None,
            },
            ItemSlot {
                id: "in2".to_string(),
                role: ItemSlotRole::Input,
                filter: None,
                limit: 1,
                insert_faces: FaceSet::ALL,
                extract_faces: FaceSet::EMPTY,
                position: None,
            },
        ];
        let mut runtime = Runtime::default();
        assert!(configure(Some(&host), &mut runtime, Some(&explicit), [0, 0, 0]));
        assert_eq!(runtime.item_slots.len(), 4);
        assert_eq!(runtime.item_slots[0].id, "in");
        assert_eq!(runtime.item_slots[0].limit, 16);
        assert_eq!(runtime.input_slots, vec![0, 3]);
        assert_eq!(runtime.output_slots, vec![1]);
        assert_eq!(runtime.menu_layout.slots.len(), 4);
    }

    #[test]
    fn configure_replaces_slots_on_change_or_size_change_and_null_keeps_them() {
        let host = fluid_host();
        let mut first = definition_with_upgrades(Vec::new());
        first.id = "infinity_nexus_multiblock:slots_first".to_string();
        first.inventory_rows = 2;
        let mut second = definition_with_upgrades(Vec::new());
        second.id = "infinity_nexus_multiblock:slots_second".to_string();
        second.inventory_rows = 1;
        let mut runtime = Runtime::default();
        assert!(configure(Some(&host), &mut runtime, Some(&first), [0, 0, 0]));
        assert_eq!(runtime.item_slots.len(), 18);

        // Mesma definicao e mesmo tamanho: nao substitui o handler.
        runtime.item_slots[0].limit = 7;
        assert!(!configure(Some(&host), &mut runtime, Some(&first), [0, 0, 0]));
        assert_eq!(runtime.item_slots.len(), 18);
        assert_eq!(runtime.item_slots[0].limit, 7);

        // Mesmo id, tamanho diferente (changed=false): substitui.
        let mut resized = first.clone();
        resized.inventory_rows = 3;
        assert!(!configure(Some(&host), &mut runtime, Some(&resized), [0, 0, 0]));
        assert_eq!(runtime.item_slots.len(), 27);
        assert_eq!(runtime.item_slots[0].limit, 64);

        // Definicao diferente (changed=true): substitui pelo novo tamanho.
        assert!(configure(Some(&host), &mut runtime, Some(&second), [0, 0, 0]));
        assert_eq!(runtime.item_slots.len(), 9);
        assert_eq!(runtime.menu_layout.slots.len(), 9);

        // configure(null) retorna antes do slot controller: nao mexe nos slots.
        assert!(!configure(Some(&host), &mut runtime, None, [0, 0, 0]));
        assert!(runtime.slots_configured);
        assert_eq!(runtime.item_slots.len(), 9);
        assert_eq!(runtime.menu_layout.slots.len(), 9);
    }

    #[test]
    fn clear_excess_item_slots_truncates_only_after_configure() {
        use mod_api::prelude::ItemsHost;

        let mut host = fluid_host();
        let diamond = mod_api::Identifier::parse("minecraft:diamond").expect("item id");
        host.registries
            .resolve_items([diamond.clone()])
            .expect("resolve item");
        let key = host.item_key(&diamond).expect("item key");
        let stack = || mod_api::ItemStack::new(key, 3).expect("stack");

        // Antes de configurar: os 54 slots do backing cru ficam intactos.
        let raw = Runtime::default();
        let mut items = vec![None; 54];
        items[0] = Some(stack());
        items[9] = Some(stack());
        items[53] = Some(stack());
        assert!(!clear_excess_item_slots(&raw, &mut items));
        assert!(items[0].is_some() && items[9].is_some() && items[53].is_some());

        // 1 linha (9 slots): preserva 0..9 e limpa 9..54.
        let mut definition = definition_with_upgrades(Vec::new());
        definition.id = "infinity_nexus_multiblock:slots_clear".to_string();
        definition.inventory_rows = 1;
        let mut runtime = Runtime::default();
        assert!(configure(Some(&host), &mut runtime, Some(&definition), [0, 0, 0]));
        assert!(clear_excess_item_slots(&runtime, &mut items));
        assert!(items[0].is_some());
        assert!(items[1..].iter().all(Option::is_none));
        assert!(!clear_excess_item_slots(&runtime, &mut items));

        // 3 linhas (27 slots) no mesmo id: tamanho mudou, substitui e limpa 27..54.
        definition.inventory_rows = 3;
        assert!(!configure(Some(&host), &mut runtime, Some(&definition), [0, 0, 0]));
        assert_eq!(runtime.item_slots.len(), 27);
        for slot in items.iter_mut().take(54) {
            *slot = Some(stack());
        }
        assert!(clear_excess_item_slots(&runtime, &mut items));
        assert!(items[..27].iter().all(Option::is_some));
        assert!(items[27..].iter().all(Option::is_none));
    }

    #[test]
    fn logical_item_slots_over_fixed_backing_configure_and_migrate() {
        use mod_api::prelude::ItemsHost;

        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut host = fluid_host();
        let diamond = mod_api::Identifier::parse("minecraft:diamond").expect("item id");
        host.registries
            .resolve_items([diamond.clone()])
            .expect("resolve item");
        let key = host.item_key(&diamond).expect("item key");
        let stack = || mod_api::ItemStack::new(key, 3).expect("stack");

        let mut definition = definition_with_upgrades(Vec::new());
        definition.id = "infinity_nexus_multiblock:slots_over_54".to_string();
        definition.inventory_rows = 1;
        definition.item_slots = Vec::new();

        let mut runtime = Runtime::default();
        // 9 slots logicos: 9..54 do host sao limpos.
        assert!(configure(Some(&host), &mut runtime, Some(&definition), [0, 0, 0]));
        assert_eq!(inventory_size(&runtime), 9);
        assert_eq!(runtime.menu_layout.slots.len(), 9);
        assert_eq!(runtime.menu_layout.inventory_slot_count, 9);
        let mut items = vec![None; 54];
        for slot in &mut items {
            *slot = Some(stack());
        }
        assert!(clear_excess_item_slots(&runtime, &mut items));
        assert!(items[..9].iter().all(Option::is_some));
        assert!(items[9..].iter().all(Option::is_none));

        // 60 slots explicitos: o runtime/layout logistico mantem 60 slots (como
        // definition.itemSlots()), mas o host so tem 54 posicoes.
        definition.item_slots = default_inventory_slots(60);
        assert_eq!(definition.inventory_size(), 60);
        assert!(!configure(Some(&host), &mut runtime, Some(&definition), [0, 0, 0]));
        assert_eq!(runtime.item_slots.len(), 60);
        assert_eq!(inventory_size(&runtime), 60);
        assert_eq!(runtime.menu_layout.slots.len(), 60);
        assert_eq!(runtime.menu_layout.inventory_slot_count, 60);
        for slot in &mut items {
            *slot = Some(stack());
        }
        // 60 > 54: os 54 slots do host cabem no tamanho logico; nada e' limpo.
        assert!(!clear_excess_item_slots(&runtime, &mut items));
        assert!(items.iter().all(Option::is_some));

        // 27 slots (item_slots explicito) no mesmo id: limpa 27..54.
        definition.item_slots = default_inventory_slots(27);
        assert!(!configure(Some(&host), &mut runtime, Some(&definition), [0, 0, 0]));
        assert_eq!(runtime.item_slots.len(), 27);
        assert_eq!(inventory_size(&runtime), 27);
        assert_eq!(runtime.menu_layout.slots.len(), 27);
        assert!(clear_excess_item_slots(&runtime, &mut items));
        assert!(items[..27].iter().all(Option::is_some));
        assert!(items[27..].iter().all(Option::is_none));

        // 4 slots explicitos: preserva 0..4 e limpa 4..54.
        definition.item_slots = default_inventory_slots(4);
        assert!(!configure(Some(&host), &mut runtime, Some(&definition), [0, 0, 0]));
        assert_eq!(runtime.item_slots.len(), 4);
        assert_eq!(inventory_size(&runtime), 4);
        assert_eq!(runtime.menu_layout.slots.len(), 4);
        for slot in &mut items {
            *slot = Some(stack());
        }
        assert!(clear_excess_item_slots(&runtime, &mut items));
        assert!(items[..4].iter().all(Option::is_some));
        assert!(items[4..].iter().all(Option::is_none));
        assert!(!clear_excess_item_slots(&runtime, &mut items));
    }

    #[test]
    fn flush_all_stashed_invalidations_restashes_dimensions_without_open_level() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut host = fluid_host();
        let dimension = "test:state_stash_missing_level";
        let _ = take_stashed_invalidations(dimension);
        // O FakeHost so abre `minecraft:overworld`; uma dimensao sem nivel
        // aberto (`host.level` = None) nao chama invalidate e volta ao stash.
        stash_invalidations(dimension, [[5, 0, 0], [1, 0, 0]]);
        assert_eq!(flush_all_stashed_invalidations(&mut host), 0);
        assert_eq!(
            take_stashed_invalidations(dimension),
            vec![[1, 0, 0], [5, 0, 0]]
        );
    }

    /// Host minimo multi-dimensao para `flush_all_stashed_invalidations`:
    /// `EntitiesHost::level` mapeia nome -> `LevelRef` dos niveis abertos e
    /// `LevelsBackendMut` registra `(level, pos)` e recusa posicoes em
    /// `reject` (retornando `false`, o que forca o retry no stash).
    struct MultiDimensionInvalidationHost {
        levels: Vec<(&'static str, LevelRef)>,
        events: Vec<(LevelRef, [i32; 3])>,
        reject: Vec<[i32; 3]>,
    }

    impl mod_api::Host for MultiDimensionInvalidationHost {
        fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
            None
        }
    }

    impl mod_api::ServerHost for MultiDimensionInvalidationHost {
        fn backend_mut(&mut self) -> Option<mod_api::BackendMutRef<'_>> {
            use mod_api::__private::game::BackendMutRefOf;
            Some(mod_api::BackendMutRef::of(self))
        }
    }

    impl mod_api::prelude::ConfigHost for MultiDimensionInvalidationHost {
        fn dimension(&self) -> &'static str {
            "minecraft:overworld"
        }
    }

    impl mod_api::prelude::EntitiesHost for MultiDimensionInvalidationHost {
        fn level(&self, dimension: &str) -> Option<LevelRef> {
            self.levels
                .iter()
                .find(|(id, _)| *id == dimension)
                .map(|(_, level)| *level)
        }
    }

    mod_api::impl_host_areas!(MultiDimensionInvalidationHost, except(config, entities));
    mod_api::impl_server_host_areas!(MultiDimensionInvalidationHost);
    mod_api::impl_backend_mut_areas!(MultiDimensionInvalidationHost, except(levels));
    impl mod_api::prelude::LevelsBackendMut for MultiDimensionInvalidationHost {
        fn level_invalidate_capabilities(
            &mut self,
            level: LevelRef,
            pos: [i32; 3],
        ) -> bool {
            self.events.push((level, pos));
            !self.reject.contains(&pos)
        }
    }
    impl mod_api::BackendMut for MultiDimensionInvalidationHost {}

    #[test]
    fn flush_all_stashed_invalidations_drains_per_dimension_retries_and_keeps_closed() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        clear();
        let overworld = mod_api::testing::FakeLevel::new("minecraft:overworld").level();
        let nether = mod_api::testing::FakeLevel::new("minecraft:the_nether").level();
        let closed_dimension = "test:state_stash_closed_dimension";

        // Overworld: 2 aceitas + 1 recusada; nether: 1 aceita; dimensao sem
        // nivel aberto: 2 guardadas para o proximo flush.
        stash_invalidations("minecraft:overworld", [[2, 0, 0], [1, 0, 0], [9, 0, 0]]);
        stash_invalidations("minecraft:the_nether", [[4, 0, 0]]);
        stash_invalidations(closed_dimension, [[7, 5, 0], [3, 5, 0]]);

        let mut host = MultiDimensionInvalidationHost {
            levels: vec![
                ("minecraft:overworld", overworld),
                ("minecraft:the_nether", nether),
            ],
            events: Vec::new(),
            reject: vec![[9, 0, 0]],
        };
        // Duplicatas de stash tambem deduplicam (BTreeSet) e saem ordenadas.
        stash_invalidations("minecraft:the_nether", [[4, 0, 0]]);
        assert_eq!(flush_all_stashed_invalidations(&mut host), 3);
        let overworld_events: Vec<[i32; 3]> = host
            .events
            .iter()
            .filter(|(level, _)| *level == overworld)
            .map(|(_, pos)| *pos)
            .collect();
        assert_eq!(overworld_events, vec![[1, 0, 0], [2, 0, 0], [9, 0, 0]]);
        let nether_events: Vec<[i32; 3]> = host
            .events
            .iter()
            .filter(|(level, _)| *level == nether)
            .map(|(_, pos)| *pos)
            .collect();
        assert_eq!(nether_events, vec![[4, 0, 0]]);

        // A recusada [9,0,0] voltou para o stash do overworld; retry aceita.
        // O nether fecha: o que estiver no stash do nether ficaria guardado.
        host.reject.clear();
        host.levels.retain(|(id, _)| *id != "minecraft:the_nether");
        host.events.clear();
        assert_eq!(flush_all_stashed_invalidations(&mut host), 1);
        assert_eq!(host.events, vec![(overworld, [9, 0, 0])]);
        // A dimensao sem nivel aberto continua no stash atraves dos flushes.
        assert_eq!(flush_all_stashed_invalidations(&mut host), 0);
        assert!(host.events.iter().all(|(_, pos)| *pos == [9, 0, 0]));

        // Quando o nivel da dimensao fecha e abre (aqui o `nether` como handle
        // do nome), as duas posicoes sao drenadas em ordem e o stash esvazia.
        host.levels.push((closed_dimension, nether));
        host.events.clear();
        assert_eq!(flush_all_stashed_invalidations(&mut host), 2);
        assert_eq!(host.events, vec![(nether, [3, 5, 0]), (nether, [7, 5, 0])]);
        assert!(take_all_stashed_invalidations().is_empty());

        // Stash do nether sem nivel aberto permanece intacto.
        stash_invalidations("minecraft:the_nether", [[8, 0, 0]]);
        assert_eq!(flush_all_stashed_invalidations(&mut host), 0);
        assert_eq!(
            take_stashed_invalidations("minecraft:the_nether"),
            vec![[8, 0, 0]]
        );
        clear();
    }

    // -----------------------------------------------------------------------
    // Slot locks (9.22)
    // -----------------------------------------------------------------------

    fn lock_layout(entries: &[(&str, ItemSlotRole, Option<ItemFilter>)]) -> MultiblockMenuLayout {
        MultiblockMenuLayout {
            texture: None,
            width: 176,
            height: 166,
            texture_width: 256,
            texture_height: 256,
            elements: Vec::new(),
            slots: entries
                .iter()
                .enumerate()
                .map(|(index, (id, role, filter))| SlotPlacement {
                    id: (*id).to_string(),
                    index: index as i32,
                    x: 8 + (index as i32) * 18,
                    y: 17,
                    limit: 64,
                    role: *role,
                    filter: filter.clone(),
                })
                .collect(),
            player_inventory_x: 8,
            player_inventory_y: 84,
            inventory_slot_count: entries.len() as i32,
        }
    }

    fn resolve_items(host: &mut FakeHost, ids: &[&str]) {
        host.registries
            .resolve_items(
                ids.iter()
                    .map(|id| mod_api::Identifier::parse(id).expect("item id")),
            )
            .expect("resolve items");
    }

    fn item_key(host: &FakeHost, id: &str) -> mod_api::ItemKey {
        use mod_api::prelude::ItemsHost;
        let identifier = mod_api::Identifier::parse(id).expect("item id");
        host.item_key(&identifier).expect("item key")
    }

    fn item_filter(id: &str, key: Option<mod_api::ItemKey>) -> Option<ItemFilter> {
        Some(ItemFilter::Item {
            id: id.to_string(),
            key,
        })
    }

    #[test]
    fn slot_lock_placement_lookup_key_and_allows() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut host = fluid_host();
        resolve_items(&mut host, &["minecraft:diamond", "minecraft:iron_ingot"]);
        let diamond = item_key(&host, "minecraft:diamond");
        let iron = item_key(&host, "minecraft:iron_ingot");
        let layout = lock_layout(&[
            ("", ItemSlotRole::Input, None),
            ("named", ItemSlotRole::Output, None),
            ("Third slot", ItemSlotRole::Input, None),
        ]);

        assert!(placement_at(&layout, -1).is_none());
        assert_eq!(placement_at(&layout, 0).unwrap().role, ItemSlotRole::Input);
        assert_eq!(placement_at(&layout, 2).unwrap().id, "Third slot");
        assert!(placement_at(&layout, 3).is_none());

        // Id em branco usa `#<indice>`; os demais usam o proprio id.
        assert_eq!(lock_key(placement_at(&layout, 0).unwrap()), "#0");
        assert_eq!(lock_key(placement_at(&layout, 1).unwrap()), "named");
        assert_eq!(lock_key(placement_at(&layout, 2).unwrap()), "Third slot");

        let diamond_stack = ItemStack::new(diamond, 2).expect("stack");
        let iron_stack = ItemStack::new(iron, 2).expect("stack");
        let locks = vec![
            ("#0".to_string(), SlotLock::new("", 0, Some(diamond_stack.clone()))),
            ("named".to_string(), SlotLock::new("named", 1, None)),
        ];
        assert_eq!(slot_lock_in(&layout, &locks, -1), None, "indice negativo");
        assert!(slot_lock_in(&layout, &locks, 2).is_none());
        let lock = slot_lock_in(&layout, &locks, 0).expect("trava do slot 0");
        assert_eq!(lock.slot_id(), "");
        assert_eq!(lock.slot_index(), 0);
        assert!(matches!(lock.stack(), Some(stack) if stack.count() == 1));

        // `slotLockAllows`: sem trava libera; com trava exige o mesmo item.
        assert!(slot_locks_allow(&layout, &locks, 2, &iron_stack));
        assert!(slot_locks_allow(&layout, &locks, 0, &diamond_stack));
        assert!(!slot_locks_allow(&layout, &locks, 0, &iron_stack));
        // Trava de pilha vazia nunca casa um candidato nao vazio.
        assert!(!slot_locks_allow(&layout, &locks, 1, &diamond_stack));

        // Runtime: `slot_lock_at`/`slot_lock_allows` usam o layout do runtime.
        let mut runtime = Runtime::default();
        runtime.menu_layout = layout;
        runtime.slot_locks = locks;
        assert!(slot_lock_at(&runtime, 0).is_some());
        assert!(slot_lock_allows(&runtime, 0, &diamond_stack));
        assert!(!slot_lock_allows(&runtime, 0, &iron_stack));
        assert!(slot_lock_allows(&runtime, 2, &iron_stack));
    }

    #[test]
    fn set_slot_locked_rules_noop_and_sync_flags() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut host = fluid_host();
        resolve_items(&mut host, &["minecraft:diamond", "minecraft:iron_ingot"]);
        let diamond = item_key(&host, "minecraft:diamond");
        let iron = item_key(&host, "minecraft:iron_ingot");
        let diamond_stack = ItemStack::new(diamond, 3).expect("stack");
        let iron_stack = ItemStack::new(iron, 3).expect("stack");

        let mut runtime = Runtime::default();
        runtime.menu_layout = lock_layout(&[
            ("", ItemSlotRole::Input, None),
            ("out", ItemSlotRole::Output, None),
            ("filtered", ItemSlotRole::Input, item_filter("minecraft:diamond", Some(diamond))),
            ("deep", ItemSlotRole::Input, None),
        ]);
        let mut items = vec![None; 54];
        items[2] = Some(iron_stack.clone());
        items[3] = Some(diamond_stack.clone());

        // Slot fora do layout/negativo, OUTPUT e filtro recusado: false sem flags.
        assert!(!set_slot_locked(&mut runtime, &items, &host, 99, true));
        assert!(!set_slot_locked(&mut runtime, &items, &host, -1, true));
        assert!(!set_slot_locked(&mut runtime, &items, &host, 1, true));
        assert!(!set_slot_locked(&mut runtime, &items, &host, 2, true));
        assert!(runtime.slot_locks.is_empty());
        assert!(!runtime.pending_changed);
        assert!(!runtime.pending_sync);

        // Travar slot vazio (input 0): chave `#0`, pilha vazia, sync ligado.
        assert!(set_slot_locked(&mut runtime, &items, &host, 0, true));
        assert_eq!(runtime.slot_locks.len(), 1);
        assert_eq!(runtime.slot_locks[0].0, "#0");
        assert_eq!(runtime.slot_locks[0].1.slot_id(), "");
        assert_eq!(runtime.slot_locks[0].1.slot_index(), 0);
        assert!(runtime.slot_locks[0].1.stack().is_none());
        assert!(runtime.pending_changed);
        assert!(runtime.pending_sync);

        // Repetir o mesmo pedido e' no-op valido (true) sem sync.
        runtime.pending_changed = false;
        runtime.pending_sync = false;
        assert!(set_slot_locked(&mut runtime, &items, &host, 0, true));
        assert!(!runtime.pending_changed);
        assert!(!runtime.pending_sync);

        // Travar slot com item normaliza a pilha para contagem 1.
        assert!(set_slot_locked(&mut runtime, &items, &host, 3, true));
        assert!(runtime.pending_changed && runtime.pending_sync);
        let deep = slot_lock_at(&runtime, 3).expect("trava do slot 3");
        assert!(matches!(deep.stack(), Some(stack) if stack.count() == 1));
        runtime.pending_changed = false;
        runtime.pending_sync = false;
        // Mesmo item com contagem diferente nao muda a trava.
        items[3] = Some(ItemStack::new(diamond, 1).expect("stack"));
        assert!(set_slot_locked(&mut runtime, &items, &host, 3, true));
        assert!(!runtime.pending_changed && !runtime.pending_sync);

        // Desligar trava existente remove + sync; desligar ausente e' no-op true.
        assert!(set_slot_locked(&mut runtime, &items, &host, 0, false));
        assert!(runtime.pending_changed && runtime.pending_sync);
        assert!(slot_lock_at(&runtime, 0).is_none());
        assert_eq!(runtime.slot_locks.len(), 1);
        runtime.pending_changed = false;
        runtime.pending_sync = false;
        assert!(set_slot_locked(&mut runtime, &items, &host, 0, false));
        assert!(!runtime.pending_changed && !runtime.pending_sync);

        // Slot filtrado com item valido (diamante) aceita e grava o item.
        items[2] = Some(diamond_stack.clone());
        assert!(set_slot_locked(&mut runtime, &items, &host, 2, true));
        assert_eq!(runtime.slot_locks.len(), 2);
        assert!(runtime.slot_locks.iter().any(|(key, _)| key == "filtered"));
    }

    #[test]
    fn sanitize_slot_locks_rebuilds_in_layout_order() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut host = fluid_host();
        resolve_items(&mut host, &["minecraft:diamond", "minecraft:iron_ingot"]);
        let diamond = item_key(&host, "minecraft:diamond");
        let iron = item_key(&host, "minecraft:iron_ingot");
        let diamond_stack = ItemStack::new(diamond, 4).expect("stack");
        let iron_stack = ItemStack::new(iron, 4).expect("stack");

        let layout = lock_layout(&[
            ("a", ItemSlotRole::Input, None),                       // 0: trava vazia, slot vazio -> fica
            ("b", ItemSlotRole::Output, None),                      // 1: OUTPUT -> sai
            ("c", ItemSlotRole::Input, None),                       // 2: trava diamante, slot diamante -> fica
            ("d", ItemSlotRole::Input, None),                       // 3: trava diamante, slot ferro -> sai
            ("e", ItemSlotRole::Input, item_filter("minecraft:diamond", Some(diamond))), // 4: trava ferro, slot vazio, filtro recusa -> sai
            ("f", ItemSlotRole::Input, None),                       // 5: trava ferro, slot vazio -> fica
        ]);
        let mut runtime = Runtime::default();
        runtime.menu_layout = layout;
        let mut items = vec![None; 54];
        items[2] = Some(diamond_stack.clone());
        items[3] = Some(iron_stack.clone());
        // Fora de ordem e com id/indice antigos para forcar a normalizacao.
        runtime.slot_locks = vec![
            ("f".to_string(), SlotLock::new("old", 9, Some(iron_stack.clone()))),
            ("e".to_string(), SlotLock::new("e", 4, Some(iron_stack.clone()))),
            ("b".to_string(), SlotLock::new("b", 1, Some(diamond_stack.clone()))),
            ("c".to_string(), SlotLock::new("old-c", 7, Some(diamond_stack.clone()))),
            ("d".to_string(), SlotLock::new("d", 3, Some(diamond_stack.clone()))),
            ("a".to_string(), SlotLock::new("a", 0, None)),
        ];

        assert!(sanitize_slot_locks(&mut runtime, &items, &host));
        assert!(runtime.pending_changed && runtime.pending_sync);
        let keys: Vec<&str> = runtime.slot_locks.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, vec!["a", "c", "f"]);
        let c = &runtime.slot_locks[1].1;
        assert_eq!(c.slot_id(), "c");
        assert_eq!(c.slot_index(), 2);
        assert!(matches!(c.stack(), Some(stack) if stack.count() == 1));
        let a = &runtime.slot_locks[0].1;
        assert!(a.stack().is_none());
        assert_eq!(a.slot_id(), "a");

        // Mesmo conteudo (ordem ignorada) nao muda nada, mesmo com pilha do
        // slot mudando de contagem.
        runtime.pending_changed = false;
        runtime.pending_sync = false;
        items[2] = Some(ItemStack::new(diamond, 1).expect("stack"));
        assert!(!sanitize_slot_locks(&mut runtime, &items, &host));
        assert!(!runtime.pending_changed && !runtime.pending_sync);

        // Slot esvaziado mantem a trava de item (o lock guarda o stack).
        items[2] = None;
        assert!(!sanitize_slot_locks(&mut runtime, &items, &host));
        assert_eq!(runtime.slot_locks.len(), 3);

        // Layout vazio sem travas: nao mexe.
        runtime.slot_locks.clear();
        assert!(!sanitize_slot_locks(&mut runtime, &items, &host));
    }

    // -----------------------------------------------------------------------
    // Slots de fluido e recurso (9.23)
    // -----------------------------------------------------------------------

    fn two_tank_definition() -> MultiblockDefinition {
        let mut definition = definition_with_upgrades(Vec::new());
        definition.fluid_tanks = vec![
            FluidTank {
                id: "tank_a".to_string(),
                capacity: 500,
                max_receive: 500,
                max_extract: 500,
                filter: None,
                port: None,
            },
            FluidTank {
                id: "tank_b".to_string(),
                capacity: 500,
                max_receive: 500,
                max_extract: 500,
                filter: None,
                port: None,
            },
        ];
        definition
    }

    fn item_slot(
        id: &str,
        role: ItemSlotRole,
        filter: Option<ItemFilter>,
        limit: i32,
    ) -> crate::definitions::types::ItemSlot {
        crate::definitions::types::ItemSlot {
            id: id.to_string(),
            role,
            filter,
            limit,
            insert_faces: role.default_insert_faces(),
            extract_faces: role.default_extract_faces(),
            position: None,
        }
    }

    fn with_registered<R>(definition: &MultiblockDefinition, f: impl FnOnce() -> R) -> R {
        let original = registry::all()
            .into_iter()
            .map(|definition| (definition.id.clone(), (*definition).clone()))
            .collect::<BTreeMap<_, _>>();
        let mut replaced = original.clone();
        replaced.insert(definition.id.clone(), definition.clone());
        registry::replace_all(replaced);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        registry::replace_all(original);
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    #[test]
    fn fluid_slot_tank_index_set_and_cycle_with_multiple_tanks() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let host = fluid_host();
        let definition = two_tank_definition();
        let mut runtime = Runtime::default();
        runtime.storage.configure(Some(&host), &definition, true);
        runtime.menu_layout = lock_layout(&[
            ("fluid", ItemSlotRole::Fluid, None),
            ("out", ItemSlotRole::Output, None),
        ]);

        assert_eq!(fluid_slot_tank_index(&runtime, -1), -1);
        assert_eq!(fluid_slot_tank_index(&runtime, 99), -1);
        assert_eq!(fluid_slot_tank_index(&runtime, 1), -1);
        assert_eq!(fluid_slot_tank_index(&runtime, 0), 0);

        assert!(set_fluid_slot_tank(&mut runtime, 0, 1));
        assert!(runtime.pending_changed && runtime.pending_sync);
        assert_eq!(
            runtime.fluid_slot_tanks,
            vec![("fluid".to_string(), "tank_b".to_string())]
        );
        assert_eq!(fluid_slot_tank_index(&runtime, 0), 1);

        runtime.pending_changed = false;
        runtime.pending_sync = false;
        assert!(set_fluid_slot_tank(&mut runtime, 0, 1));
        assert!(!runtime.pending_changed && !runtime.pending_sync);
        assert_eq!(runtime.fluid_slot_tanks.len(), 1);

        assert!(!set_fluid_slot_tank(&mut runtime, 0, -1));
        assert!(!set_fluid_slot_tank(&mut runtime, 0, 2));
        assert!(!set_fluid_slot_tank(&mut runtime, 1, 0));
        assert!(!set_fluid_slot_tank(&mut runtime, 9, 0));
        assert!(!runtime.pending_changed && !runtime.pending_sync);

        assert!(cycle_fluid_slot_tank(&mut runtime, 0));
        assert!(runtime.pending_changed && runtime.pending_sync);
        assert_eq!(runtime.fluid_slot_tanks[0].1, "tank_a");
        assert_eq!(fluid_slot_tank_index(&runtime, 0), 0);
        assert!(cycle_fluid_slot_tank(&mut runtime, 0));
        assert_eq!(runtime.fluid_slot_tanks[0].1, "tank_b");
        assert!(!cycle_fluid_slot_tank(&mut runtime, 1));
        assert!(!cycle_fluid_slot_tank(&mut runtime, -1));

        runtime.menu_layout = lock_layout(&[
            ("first", ItemSlotRole::Fluid, None),
            ("second", ItemSlotRole::Fluid, None),
        ]);
        runtime.fluid_slot_tanks.clear();
        assert!(set_fluid_slot_tank(&mut runtime, 0, 0));
        assert!(set_fluid_slot_tank(&mut runtime, 1, 1));
        assert!(set_fluid_slot_tank(&mut runtime, 0, 1));
        assert_eq!(
            runtime.fluid_slot_tanks,
            vec![
                ("first".to_string(), "tank_b".to_string()),
                ("second".to_string(), "tank_b".to_string()),
            ]
        );

        runtime.fluid_slot_tanks = vec![("first".to_string(), "missing".to_string())];
        assert_eq!(fluid_slot_tank_index(&runtime, 0), 0);

        let mut empty = Runtime::default();
        empty.menu_layout = lock_layout(&[("fluid", ItemSlotRole::Fluid, None)]);
        assert_eq!(fluid_slot_tank_index(&empty, 0), -1);
        assert!(!set_fluid_slot_tank(&mut empty, 0, 0));
        assert!(!cycle_fluid_slot_tank(&mut empty, 0));
    }

    #[test]
    fn resource_slot_target_parses_kind_and_tank() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let host = fluid_host();
        let definition = storage_definition();
        let mut runtime = Runtime::default();
        runtime.storage.configure(Some(&host), &definition, true);
        runtime.menu_layout = lock_layout(&[
            ("chemical:gas", ItemSlotRole::Resource, None),
            ("chemical:missing", ItemSlotRole::Resource, None),
            ("unknown:gas", ItemSlotRole::Resource, None),
            (":gas", ItemSlotRole::Resource, None),
            ("chemical:", ItemSlotRole::Resource, None),
            ("chemical", ItemSlotRole::Resource, None),
            ("chemical:gas:extra", ItemSlotRole::Resource, None),
            ("chemical:gas", ItemSlotRole::Input, None),
            ("leading:chemical:gas", ItemSlotRole::Resource, None),
        ]);

        let target = resource_slot_target(
            &runtime,
            placement_at(&runtime.menu_layout, 0).expect("slot 0"),
        )
        .expect("alvo valido");
        assert_eq!(
            target,
            ResourceSlotTarget {
                kind: "chemical".to_string(),
                index: 0,
            }
        );
        assert_eq!(resource_slot_index(&runtime, 0), 0);
        assert_eq!(resource_slot_index(&runtime, -1), -1);
        assert_eq!(resource_slot_index(&runtime, 99), -1);
        for slot in 1..=8 {
            let placement = placement_at(&runtime.menu_layout, slot).expect("slot");
            assert!(
                resource_slot_target(&runtime, placement).is_none(),
                "slot {slot}"
            );
            assert_eq!(resource_slot_index(&runtime, slot), -1);
        }
        assert!(!runtime.pending_changed && !runtime.pending_sync);
    }

    #[test]
    fn fluid_slot_accepts_checks_filter_lock_and_limit() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut host = fluid_host();
        resolve_items(&mut host, &["minecraft:diamond", "minecraft:iron_ingot"]);
        let diamond = item_key(&host, "minecraft:diamond");
        let iron = item_key(&host, "minecraft:iron_ingot");
        let mut definition = definition_with_upgrades(Vec::new());
        definition.item_slots = vec![
            item_slot(
                "fluid_filtered",
                ItemSlotRole::Fluid,
                item_filter("minecraft:diamond", Some(diamond)),
                2,
            ),
            item_slot("fluid_plain", ItemSlotRole::Fluid, None, 64),
            item_slot("fluid_negative", ItemSlotRole::Fluid, None, -1),
        ];
        let mut runtime = Runtime::default();
        with_registered(&definition, || {
            assert!(configure(Some(&host), &mut runtime, Some(&definition), [0, 0, 0]));

            let diamond1 = ItemStack::new(diamond, 1).expect("stack");
            let diamond2 = ItemStack::new(diamond, 2).expect("stack");
            let diamond3 = ItemStack::new(diamond, 3).expect("stack");
            let iron1 = ItemStack::new(iron, 1).expect("stack");
            assert!(fluid_slot_accepts(&runtime, &host, 0, &diamond2));
            assert!(!fluid_slot_accepts(&runtime, &host, 0, &diamond3));
            assert!(!fluid_slot_accepts(&runtime, &host, 0, &iron1));
            assert!(!fluid_slot_accepts(&runtime, &host, -1, &diamond1));
            assert!(!fluid_slot_accepts(&runtime, &host, 3, &diamond1));
            assert!(!fluid_slot_accepts(&runtime, &host, 2, &diamond1));

            let diamond64 = ItemStack::new(diamond, 64).expect("stack");
            let diamond65 = ItemStack::new(diamond, 65).expect("stack");
            assert!(fluid_slot_accepts(&runtime, &host, 1, &diamond64));
            assert!(!fluid_slot_accepts(&runtime, &host, 1, &diamond65));

            runtime.slot_locks = vec![(
                "fluid_plain".to_string(),
                SlotLock::new("fluid_plain", 1, Some(iron1.clone())),
            )];
            assert!(!fluid_slot_accepts(&runtime, &host, 1, &diamond1));
            assert!(fluid_slot_accepts(&runtime, &host, 1, &iron1));

            let unconfigured = Runtime::default();
            assert!(!fluid_slot_accepts(&unconfigured, &host, 0, &diamond1));
        });
    }

    #[test]
    fn on_fluid_slot_taken_in_handles_drained_fill_and_overflow() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut host = fluid_host();
        resolve_items(&mut host, &["minecraft:diamond", "minecraft:water_bucket"]);
        let diamond = item_key(&host, "minecraft:diamond");
        let water_bucket = item_key(&host, "minecraft:water_bucket");
        let definition = two_tank_definition();
        let mut runtime = Runtime::default();
        runtime.storage.configure(Some(&host), &definition, true);
        runtime.menu_layout = lock_layout(&[
            ("fluid", ItemSlotRole::Fluid, None),
            ("out", ItemSlotRole::Output, None),
            ("fluid2", ItemSlotRole::Fluid, None),
        ]);
        let removed = ItemStack::new(diamond, 1).expect("stack");
        let filled = ItemStack::new(water_bucket, 1).expect("stack");

        // Slot nao-FLUID/inexistente: devolve intacto sem chamar fill.
        let calls = std::cell::Cell::new(0usize);
        let mut items = vec![None; 3];
        let (returned, overflow) =
            on_fluid_slot_taken_in(&mut runtime, &mut items, 1, removed.clone(), |_, _| {
                calls.set(calls.get() + 1);
                Some(filled.clone())
            });
        assert_eq!(returned, removed);
        assert!(overflow.is_none());
        assert_eq!(calls.get(), 0);
        assert!(!runtime.pending_changed);
        let (returned, overflow) =
            on_fluid_slot_taken_in(&mut runtime, &mut items, 99, removed.clone(), |_, _| {
                unreachable!()
            });
        assert_eq!(returned, removed);
        assert!(overflow.is_none());

        // fill devolve None: nada muda, sem pending_changed.
        let (returned, overflow) =
            on_fluid_slot_taken_in(&mut runtime, &mut items, 0, removed.clone(), |tank, stack| {
                assert_eq!(tank, 0);
                assert_eq!(stack, &removed);
                None
            });
        assert_eq!(returned, removed);
        assert!(overflow.is_none());
        assert!(!runtime.pending_changed);
        assert!(items.iter().all(Option::is_none));

        // fill transforma a unidade: devolve o preenchido com o slot vazio.
        let (returned, overflow) =
            on_fluid_slot_taken_in(&mut runtime, &mut items, 0, removed.clone(), |tank, stack| {
                assert_eq!(tank, 0);
                assert_eq!(stack, &removed);
                Some(filled.clone())
            });
        assert_eq!(returned, filled);
        assert!(overflow.is_none());
        assert!(runtime.pending_changed);
        assert_eq!(items[0], None);

        // removed com count > 1: `count - 1` volta ao slot.
        runtime.pending_changed = false;
        let bulk = ItemStack::new(diamond, 3).expect("stack");
        let (returned, overflow) =
            on_fluid_slot_taken_in(&mut runtime, &mut items, 0, bulk.clone(), |_, _| {
                Some(filled.clone())
            });
        assert_eq!(returned, filled);
        assert!(overflow.is_none());
        assert_eq!(items[0], Some(ItemStack::new(diamond, 2).expect("stack")));
        assert!(runtime.pending_changed);

        // Slot fora da fatia `items`: a sobra vira overflow.
        runtime.pending_changed = false;
        let mut short_items: Vec<Option<ItemStack>> = Vec::new();
        let (returned, overflow) =
            on_fluid_slot_taken_in(&mut runtime, &mut short_items, 0, bulk.clone(), |_, _| {
                Some(filled.clone())
            });
        assert_eq!(returned, filled);
        assert_eq!(overflow, Some(ItemStack::new(diamond, 2).expect("stack")));
        assert!(runtime.pending_changed);

        // Chave drenada + slot ainda com item: sai e volta sem chamar fill.
        runtime.drained_fluid_slots = vec!["fluid".to_string()];
        runtime.pending_changed = false;
        items[0] = Some(ItemStack::new(diamond, 1).expect("stack"));
        let (returned, overflow) =
            on_fluid_slot_taken_in(&mut runtime, &mut items, 0, removed.clone(), |_, _| {
                unreachable!()
            });
        assert_eq!(returned, removed);
        assert!(overflow.is_none());
        assert_eq!(runtime.drained_fluid_slots, vec!["fluid".to_string()]);
        assert!(runtime.pending_changed);

        // Chave drenada + slot vazio: remove sem re-adicionar.
        runtime.pending_changed = false;
        items[0] = None;
        let (returned, overflow) =
            on_fluid_slot_taken_in(&mut runtime, &mut items, 0, removed.clone(), |_, _| {
                unreachable!()
            });
        assert_eq!(returned, removed);
        assert!(overflow.is_none());
        assert!(runtime.drained_fluid_slots.is_empty());
        assert!(runtime.pending_changed);

        // Tanque mapeado explicitamente: `tank_b` (indice 1).
        runtime.pending_changed = false;
        runtime.fluid_slot_tanks = vec![("fluid2".to_string(), "tank_b".to_string())];
        let mut items2 = vec![None; 3];
        let (returned, overflow) =
            on_fluid_slot_taken_in(&mut runtime, &mut items2, 2, removed.clone(), |tank, _| {
                assert_eq!(tank, 1);
                Some(filled.clone())
            });
        assert_eq!(returned, filled);
        assert!(overflow.is_none());
        assert!(runtime.pending_changed);
    }

    #[test]
    fn on_resource_slot_taken_manages_drained_key_without_fill_hooks() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut host = fluid_host();
        resolve_items(&mut host, &["minecraft:diamond"]);
        let diamond = item_key(&host, "minecraft:diamond");
        let mut runtime = Runtime::default();
        let storage_definition = storage_definition();
        runtime
            .storage
            .configure(Some(&host), &storage_definition, true);
        runtime.menu_layout = lock_layout(&[
            ("chemical:gas", ItemSlotRole::Resource, None),
            ("in", ItemSlotRole::Input, None),
        ]);
        let removed = ItemStack::new(diamond, 1).expect("stack");
        let mut items = vec![None; 2];

        // Sem hooks de `fill_container` o preenchimento e' identidade.
        let (returned, overflow) =
            on_resource_slot_taken(&mut runtime, &mut items, 0, removed.clone());
        assert_eq!(returned, removed);
        assert!(overflow.is_none());
        assert!(!runtime.pending_changed);

        // Slot nao-RESOURCE: identidade sem mexer no estado.
        let (returned, overflow) =
            on_resource_slot_taken(&mut runtime, &mut items, 1, removed.clone());
        assert_eq!(returned, removed);
        assert!(overflow.is_none());

        // Chave drenada: slot com item mantem a chave; vazio remove.
        runtime.drained_fluid_slots = vec!["chemical:gas".to_string()];
        items[0] = Some(removed.clone());
        let (returned, overflow) =
            on_resource_slot_taken(&mut runtime, &mut items, 0, removed.clone());
        assert_eq!(returned, removed);
        assert!(overflow.is_none());
        assert_eq!(
            runtime.drained_fluid_slots,
            vec!["chemical:gas".to_string()]
        );
        assert!(runtime.pending_changed);
        runtime.pending_changed = false;
        items[0] = None;
        let (returned, overflow) =
            on_resource_slot_taken(&mut runtime, &mut items, 0, removed.clone());
        assert_eq!(returned, removed);
        assert!(overflow.is_none());
        assert!(runtime.drained_fluid_slots.is_empty());
        assert!(runtime.pending_changed);
    }

    #[test]
    fn sanitize_fluid_slots_filters_and_preserves_order() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut host = fluid_host();
        resolve_items(&mut host, &["minecraft:diamond"]);
        let diamond = item_key(&host, "minecraft:diamond");
        let stack = ItemStack::new(diamond, 1).expect("stack");
        let definition = two_tank_definition();
        let mut runtime = Runtime::default();
        runtime.storage.configure(Some(&host), &definition, true);
        runtime.menu_layout = lock_layout(&[
            ("fluid", ItemSlotRole::Fluid, None),
            ("out", ItemSlotRole::Output, None),
            ("chemical:gas", ItemSlotRole::Resource, None),
            ("fluid2", ItemSlotRole::Fluid, None),
        ]);
        runtime.fluid_slot_tanks = vec![
            ("fluid".into(), "tank_b".into()),
            ("ghost".into(), "tank_a".into()),
            ("out".into(), "tank_a".into()),
            ("fluid2".into(), "missing".into()),
        ];
        runtime.drained_fluid_slots = vec![
            "ghost".into(),
            "chemical:gas".into(),
            "fluid2".into(),
            "fluid".into(),
            "out".into(),
        ];
        let mut items = vec![None; 54];
        items[0] = Some(stack.clone());
        items[1] = Some(stack.clone());
        items[2] = Some(stack.clone());
        items[3] = None;

        assert!(sanitize_fluid_slots(&mut runtime, Some(&items)));
        assert!(!runtime.pending_changed && !runtime.pending_sync);
        assert_eq!(
            runtime.fluid_slot_tanks,
            vec![("fluid".to_string(), "tank_b".to_string())]
        );
        assert_eq!(
            runtime.drained_fluid_slots,
            vec!["fluid".to_string(), "chemical:gas".to_string()]
        );

        // Mesmo conteudo em outra ordem nao muda (e preserva a ordem atual).
        runtime.drained_fluid_slots = vec!["chemical:gas".into(), "fluid".into()];
        assert!(!sanitize_fluid_slots(&mut runtime, Some(&items)));
        assert_eq!(
            runtime.drained_fluid_slots,
            vec!["chemical:gas".to_string(), "fluid".to_string()]
        );
        assert!(!runtime.pending_changed && !runtime.pending_sync);

        // Sem itens: mantem conservadoramente os indices dentro do container.
        runtime.drained_fluid_slots = vec!["fluid".into(), "chemical:gas".into(), "out".into()];
        assert!(sanitize_fluid_slots(&mut runtime, None));
        assert_eq!(
            runtime.drained_fluid_slots,
            vec!["fluid".to_string(), "chemical:gas".to_string()]
        );
        assert!(!sanitize_fluid_slots(&mut runtime, None));

        let mut sparse = vec![None; 54];
        sparse[2] = Some(stack.clone());
        assert!(sanitize_fluid_slots(&mut runtime, Some(&sparse)));
        assert_eq!(runtime.drained_fluid_slots, vec!["chemical:gas".to_string()]);

        // Indice fora da slice de itens (mas dentro do container logico) sai.
        runtime.menu_layout = lock_layout(&[
            ("fluid", ItemSlotRole::Fluid, None),
            ("chem", ItemSlotRole::Resource, None),
        ]);
        runtime.drained_fluid_slots = vec!["fluid".into(), "chem".into()];
        let short_items = vec![None, Some(stack.clone())];
        assert!(sanitize_fluid_slots(&mut runtime, Some(&short_items)));
        assert_eq!(runtime.drained_fluid_slots, vec!["chem".to_string()]);

        // Layout vazio limpa os dois mapas sem marcar sync.
        runtime.menu_layout = lock_layout(&[]);
        assert!(sanitize_fluid_slots(&mut runtime, None));
        assert!(runtime.fluid_slot_tanks.is_empty());
        assert!(runtime.drained_fluid_slots.is_empty());
        assert!(!runtime.pending_changed && !runtime.pending_sync);
        assert!(!sanitize_fluid_slots(&mut runtime, None));
    }

    struct ResourceHookFixture {
        runtime: Runtime,
        filled: ItemStack,
        empty: ItemStack,
        filled_two: ItemStack,
        empty_two: ItemStack,
        empty_three: ItemStack,
    }

    fn resource_hook_fixture(with_hooks: bool) -> ResourceHookFixture {
        let mut host = fluid_host();
        resolve_items(&mut host, &["minecraft:diamond", "minecraft:iron_ingot"]);
        let filled = item_key(&host, "minecraft:diamond");
        let empty = item_key(&host, "minecraft:iron_ingot");
        let mut hooks = crate::storage::ResourceStorageHooks::default();
        if with_hooks {
            hooks = hooks
                .with_drain_container(move |index, stack| {
                    assert_eq!(index, 0);
                    if stack.item() == filled && stack.count() == 1 {
                        ItemStack::new(empty, 1).expect("drained")
                    } else {
                        stack
                    }
                })
                .with_fill_container(move |index, stack| {
                    assert_eq!(index, 0);
                    if stack.item() == empty && stack.count() == 1 {
                        ItemStack::new(filled, 1).expect("filled")
                    } else {
                        stack
                    }
                });
        }
        let tank = crate::storage::ResourceTankConfig {
            id: "gas".to_string(),
            capacity: 100,
            max_receive: 100,
            max_extract: 100,
            filter: Vec::new(),
            port: None,
        };
        let storage = crate::storage::MultiblockResourceStorage::with_callback(
            "chemical",
            vec![tank],
            std::sync::Arc::new(|| {}),
            hooks,
        );
        let mut runtime = Runtime::default();
        runtime
            .storage
            .resource_storages
            .insert("chemical".to_string(), storage);
        runtime.menu_layout = lock_layout(&[
            ("chemical:gas", ItemSlotRole::Resource, None),
            ("wrong:gas", ItemSlotRole::Resource, None),
        ]);
        ResourceHookFixture {
            runtime,
            filled: ItemStack::new(filled, 1).expect("stack"),
            empty: ItemStack::new(empty, 1).expect("stack"),
            filled_two: ItemStack::new(filled, 2).expect("stack"),
            empty_two: ItemStack::new(empty, 2).expect("stack"),
            empty_three: ItemStack::new(empty, 3).expect("stack"),
        }
    }

    #[test]
    fn resource_slot_placed_drains_and_resets_drained_key() {
        let mut fixture = resource_hook_fixture(true);
        let mut items = vec![None; 54];
        items[0] = Some(fixture.filled.clone());

        fixture.runtime.drained_fluid_slots = vec!["chemical:gas".into()];
        assert!(on_resource_slot_placed(&mut fixture.runtime, &mut items, 0));
        assert_eq!(items[0], Some(fixture.empty.clone()));
        assert_eq!(
            fixture.runtime.drained_fluid_slots,
            vec!["chemical:gas".to_string()]
        );
        assert!(fixture.runtime.pending_changed);
        assert!(!fixture.runtime.pending_sync);

        fixture.runtime.pending_changed = false;
        assert!(!on_resource_slot_placed(&mut fixture.runtime, &mut items, 0));
        assert_eq!(items[0], Some(fixture.empty.clone()));
        assert!(!fixture.runtime.pending_changed);

        // Hook sem efeito remove a chave drenada mas nao marca changed.
        items[0] = Some(fixture.filled_two.clone());
        fixture.runtime.drained_fluid_slots = vec!["chemical:gas".into()];
        fixture.runtime.pending_changed = false;
        assert!(!on_resource_slot_placed(&mut fixture.runtime, &mut items, 0));
        assert_eq!(items[0], Some(fixture.filled_two.clone()));
        assert!(fixture.runtime.drained_fluid_slots.is_empty());
        assert!(!fixture.runtime.pending_changed);

        // Slot com alvo invalido nao limpa a chave drenada (target antes do remove).
        items[1] = Some(fixture.filled.clone());
        fixture.runtime.drained_fluid_slots = vec!["wrong:gas".into()];
        assert!(!on_resource_slot_placed(&mut fixture.runtime, &mut items, 1));
        assert_eq!(
            fixture.runtime.drained_fluid_slots,
            vec!["wrong:gas".to_string()]
        );
        assert_eq!(items[1], Some(fixture.filled.clone()));
        assert!(!on_resource_slot_placed(&mut fixture.runtime, &mut items, -1));
        assert!(!on_resource_slot_placed(&mut fixture.runtime, &mut items, 99));
    }

    #[test]
    fn resource_slot_taken_fills_remaining_drained_and_overflow() {
        let mut fixture = resource_hook_fixture(true);
        let mut items = vec![None; 54];

        // Pilha de 3: preenche 1 e devolve 2 vazios ao slot.
        items[0] = Some(fixture.empty_three.clone());
        let (returned, overflow) = on_resource_slot_taken(
            &mut fixture.runtime,
            &mut items,
            0,
            fixture.empty_three.clone(),
        );
        assert_eq!(returned, fixture.filled);
        assert!(overflow.is_none());
        assert_eq!(items[0], Some(fixture.empty_two.clone()));
        assert!(fixture.runtime.pending_changed);

        // Pilha de 1: nao regrava o slot.
        fixture.runtime.pending_changed = false;
        items[0] = None;
        let (returned, overflow) = on_resource_slot_taken(
            &mut fixture.runtime,
            &mut items,
            0,
            fixture.empty.clone(),
        );
        assert_eq!(returned, fixture.filled);
        assert!(overflow.is_none());
        assert!(items[0].is_none());
        assert!(fixture.runtime.pending_changed);

        // Hook sem efeito devolve a pilha original sem changed.
        fixture.runtime.pending_changed = false;
        let (returned, overflow) = on_resource_slot_taken(
            &mut fixture.runtime,
            &mut items,
            0,
            fixture.filled.clone(),
        );
        assert_eq!(returned, fixture.filled);
        assert!(overflow.is_none());
        assert!(!fixture.runtime.pending_changed);

        // Chave drenada: remove/reaplica sem preencher nem consumir.
        fixture.runtime.drained_fluid_slots = vec!["chemical:gas".into()];
        items[0] = Some(fixture.empty_two.clone());
        fixture.runtime.pending_changed = false;
        let (returned, overflow) = on_resource_slot_taken(
            &mut fixture.runtime,
            &mut items,
            0,
            fixture.empty.clone(),
        );
        assert_eq!(returned, fixture.empty);
        assert!(overflow.is_none());
        assert_eq!(
            fixture.runtime.drained_fluid_slots,
            vec!["chemical:gas".to_string()]
        );
        assert_eq!(items[0], Some(fixture.empty_two.clone()));
        assert!(fixture.runtime.pending_changed);

        // Slot esvaziado nao reaplica a chave drenada.
        items[0] = None;
        fixture.runtime.pending_changed = false;
        let (returned, _) = on_resource_slot_taken(
            &mut fixture.runtime,
            &mut items,
            0,
            fixture.empty.clone(),
        );
        assert_eq!(returned, fixture.empty);
        assert!(fixture.runtime.drained_fluid_slots.is_empty());
        assert!(fixture.runtime.pending_changed);

        // Slot fora da slice: a sobra vai para o overflow do mundo.
        fixture.runtime.drained_fluid_slots.clear();
        fixture.runtime.pending_changed = false;
        let mut no_items: Vec<Option<ItemStack>> = Vec::new();
        let (returned, overflow) = on_resource_slot_taken(
            &mut fixture.runtime,
            &mut no_items,
            0,
            fixture.empty_three.clone(),
        );
        assert_eq!(returned, fixture.filled);
        assert_eq!(overflow, Some(fixture.empty_two.clone()));
        assert!(fixture.runtime.pending_changed);

        // Slot sem placement: devolve intacto sem flags.
        fixture.runtime.pending_changed = false;
        let (returned, overflow) = on_resource_slot_taken(
            &mut fixture.runtime,
            &mut items,
            99,
            fixture.empty.clone(),
        );
        assert_eq!(returned, fixture.empty);
        assert!(overflow.is_none());
        assert!(!fixture.runtime.pending_changed);
    }

    #[test]
    fn resource_slot_default_hooks_leave_stack_unchanged() {
        let mut fixture = resource_hook_fixture(false);
        let mut items = vec![None; 54];
        items[0] = Some(fixture.filled.clone());
        assert!(!on_resource_slot_placed(&mut fixture.runtime, &mut items, 0));
        assert_eq!(items[0], Some(fixture.filled.clone()));
        assert!(!fixture.runtime.pending_changed);
        assert!(fixture.runtime.drained_fluid_slots.is_empty());

        let (returned, overflow) = on_resource_slot_taken(
            &mut fixture.runtime,
            &mut items,
            0,
            fixture.empty_three.clone(),
        );
        assert_eq!(returned, fixture.empty_three);
        assert!(overflow.is_none());
        assert!(!fixture.runtime.pending_changed);
        assert_eq!(items[0], Some(fixture.filled));
    }

    #[test]
    fn configure_sanitizes_fluid_slot_maps_in_layout_order() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let host = fluid_host();
        let mut runtime = Runtime::default();
        runtime.fluid_slot_tanks = vec![("ghost".to_string(), "tank".to_string())];
        runtime.drained_fluid_slots = vec!["ghost".to_string()];
        let definition = storage_definition();
        assert!(configure(Some(&host), &mut runtime, Some(&definition), [0, 0, 0]));
        assert!(runtime.fluid_slot_tanks.is_empty());
        assert!(runtime.drained_fluid_slots.is_empty());

        let mut with_slot = storage_definition();
        with_slot.item_slots = vec![item_slot("input", ItemSlotRole::Fluid, None, 64)];
        let mut runtime = Runtime::default();
        runtime.fluid_slot_tanks = vec![
            ("input".to_string(), "tank".to_string()),
            ("ghost".to_string(), "tank".to_string()),
        ];
        runtime.drained_fluid_slots = vec!["ghost".to_string(), "input".to_string()];
        assert!(configure(Some(&host), &mut runtime, Some(&with_slot), [0, 0, 0]));
        assert_eq!(
            runtime.fluid_slot_tanks,
            vec![("input".to_string(), "tank".to_string())]
        );
        assert_eq!(runtime.drained_fluid_slots, vec!["input".to_string()]);
    }
}
