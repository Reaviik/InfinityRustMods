//! Block entity do controlador de multiblock (NeoForge:
//! `MultiblockControllerBlockEntity`) e helpers de runtime compartilhados
//! pelas etapas de estrutura, montagem, menu e eventos.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mod_api::{
    BlockEntityClientTickEvent, BlockEntityClientTicksEvent, BlockEntityDataReceivedEvent,
    BlockEntityEvent, BlockEntityOnLoadEvent, BlockEntityPart, BlockEntityRef,
    BlockEntityRenderBoundingBoxEvent, BlockEntityShapes, BlockEntitySubmitEvent,
    BlockEntityTickEvent, BlockEntityTickPostEvent, BlockEntityTickReply,
    BlockEntityTicksEvent, BlockEntityUpdateTagEvent, BlockPart,
    CanPlaceItemEvent, CloneItemStackEvent, Compound, Direction, Flow, Host, HostBlockStates,
    HostSide, HostTransaction, Identifier,
    InteractionResult, ItemNameEvent, ItemPart, ItemResource, ItemStack, LevelHost,
    LevelRandomHost, LevelRef, LevelSide, LevelWriteHost, MenuQuickMoveEvent, MirrorEvent,
    NeighborChangedV2Event, OnChunkUnloadedEvent,
    PlacementContext, PlacementSource, PlayerRef, PreRemoveSideEffectsEvent,
    RenderTooltipPreEvent, RotateEvent, Screen, ScreenClickEvent, ScreenDrawV2Event, ScreenEvent,
    ScreenMouseButtonPressedPreEvent, ScreenMouseButtonReleasedPreEvent,
    ScreenMouseScrolledPreEvent, ScreenRenderForegroundEvent, ScreenTooltipEvent, ServerHost,
    SetPlacedByEvent, SoundSource,
    StateForPlacementEvent, StructureRotation, Text, UseItemOnEvent, UseWithoutItemEvent,
    WorldgenHost,
};

use mod_api::ClientHost;

use crate::components;
use crate::content;
use crate::definitions::layout::MultiblockMenuLayout;
use crate::definitions::registry;
use crate::definitions::types::{ItemSlotRole, MultiblockDefinition};
use crate::menu;
use crate::query::HostWorld;
use crate::screen;
use crate::state::{self, Runtime};
use infinity_nexus_core::utils::{copy_with_count, effective_max_stack_size};

/// Clique no pin de trava ja consumido (o `mouse_released` seguinte tambem e'
/// cancelado, como no `ToolkitScreen`).
static PIN_CLICK_CONSUMED: AtomicBool = AtomicBool::new(false);
/// Tooltip de pin desenhado no foreground nesta moldura: o tooltip de item do
/// engine sob o cursor e' cancelado (`render_tooltip_pre`).
static OVERLAY_TOOLTIP_ACTIVE: AtomicBool = AtomicBool::new(false);

pub struct ControllerPart;

impl ControllerPart {
    pub const fn new() -> Self {
        Self
    }
}

impl Default for ControllerPart {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Helpers de runtime / definicao
// ---------------------------------------------------------------------------

/// `new MultiblockControllerBlockEntity` (campos persistidos com os defaults
/// do Java; `Definition` fica ausente). Inclui os campos de receita que o
/// `MultiblockRecipeController.save` sempre escreve (`Progress=0`,
/// `MaxProgress=0`, `ActiveEntities=[]`, `Upgrades{Threads=1, EnergyTotal=0}`;
/// sem `Recipe`) e os de slots que `MultiblockSlotController.save` sempre
/// escreve (`MenuLayout` padrao, `SlotLocks=[]`, `FluidSlotTanks={}`,
/// `DrainedFluidSlots=[]`).
pub fn initial_nbt() -> Compound {
    let mut nbt = Compound::new();
    state::set_formed(&mut nbt, false);
    state::set_rotation(&mut nbt, StructureRotation::None);
    state::set_origin(&mut nbt, [0, 0, 0]);
    state::set_members(&mut nbt, &[]);
    crate::recipe_state::save_to_nbt(&mut nbt, &crate::recipe_state::RecipeRuntime::default());
    crate::world_item_controller::save_to_nbt(
        &mut nbt,
        &crate::world_item_controller::WorldItemController::default(),
    );
    crate::persistence::write_slots(&mut nbt, &Runtime::default(), None);
    nbt
}

pub fn definition_of(nbt: &Compound) -> Option<Arc<MultiblockDefinition>> {
    state::definition(nbt)
}

/// `MultiblockControllerBlockEntity.ensureConfigured`
/// (`MultiblockDefinitionController.ensureConfigured`).
pub fn ensure_configured(host: &mut dyn ServerHost, pos: [i32; 3], nbt: &Compound) -> bool {
    let dimension = host.dimension();
    ensure_configured_in_dimension(host, dimension, pos, nbt)
}

/// `ensureConfigured` numa dimensao explicita: usado por hooks sem o contexto
/// de nivel trocado, como o `menu_extra_data` (que recebe o jogador e resolve a
/// dimensao por `player_dimension`).
pub fn ensure_configured_in_dimension(
    host: &mut dyn ServerHost,
    dimension: &str,
    pos: [i32; 3],
    nbt: &Compound,
) -> bool {
    let mut runtime = state::load(dimension, pos);
    let changed = state::ensure_configured(nbt, &mut runtime, Some(&*host), pos);
    // `MultiblockDefinitionController.configure` invalida as portas antigas
    // na hora quando o level esta aberto (`invalidateCapabilityPorts`). O
    // hook ja tem `ServerHost`: aplica ja' nesta dimensao, sem esperar o
    // proximo tick. Se o level nao estiver aberto, a fila fica no runtime
    // para retry no proximo ponto com host.
    if let Some(level) = host.level(dimension) {
        let _ = state::flush_runtime_invalidations(host, level, &mut runtime);
    }
    // `ensureConfigured` sempre chama `applyPending`; grava mesmo quando so
    // aplicou pendentes (o store tambem drena o sinal de capability mudada).
    state::store(dimension, pos, runtime);
    changed
}

/// Layout do menu que o controlador em `pos` vai abrir no servidor: le o NBT
/// do BE, garante a configuracao (como o `menu_extra_data`) e devolve o
/// `menuLayout` do runtime. Usado antes do `player.open_menu` para o hook
/// `screen` (que o servidor consulta em `native_hidden_slots`) esconder
/// exatamente os slots fora do layout.
pub fn opening_menu_layout(
    host: &mut dyn ServerHost,
    dimension: &str,
    pos: [i32; 3],
) -> Option<MultiblockMenuLayout> {
    let level = host.level(dimension)?;
    let entity = host.block_entity(level, pos)?;
    let nbt = entity.data(&*host)?;
    ensure_configured_in_dimension(host, dimension, pos, &nbt);
    Some(state::load(dimension, pos).menu_layout)
}

/// `MultiblockDefinitionController.configure(definition)` chamado
/// explicitamente (fora do `ensureConfigured`).
pub fn configure(
    host: &mut dyn ServerHost,
    pos: [i32; 3],
    runtime: &mut Runtime,
    definition: Option<&MultiblockDefinition>,
) {
    state::configure(Some(&*host), runtime, definition, pos);
    // `invalidateCapabilityPorts` roda na hora quando o level existe.
    let dimension = host.dimension();
    if let Some(level) = host.level(dimension) {
        let _ = state::flush_runtime_invalidations(host, level, runtime);
    }
}

/// `MultiblockDefinitionController.setDefinitionId`.
///
/// Retorna `true` quando o id mudou. O `replace_data_quiet` faz o
/// `setChanged` e o `block_entity_sync` faz o `sendBlockUpdated`.
pub fn set_definition_id(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    entity: BlockEntityRef,
    new_id: Option<&str>,
) -> bool {
    let dimension = host.dimension();
    let Some(mut data) = entity.data(&*host) else {
        return false;
    };
    if state::definition_id(&data).as_deref() == new_id {
        return false;
    }
    let mut runtime = state::load(dimension, pos);
    // `setDefinitionId` Java: `stopMotions()` antes de trocar o
    // `definitionId`; com level aberto, `requestReturn` restaura as partes.
    {
        let mut lifecycle = crate::motion_entity::HostMotionLifecycleHost::new(host, level);
        let _ = runtime.motions.stop(Some(&mut lifecycle));
    }
    if !state::set_definition_id(&mut data, &mut runtime, new_id, Some(&*host), pos) {
        return false;
    }
    // `MultiblockDefinitionController.configure` chama `invalidateCapabilityPorts`
    // antes de `clearCapabilityPorts`: aplica ja' com o level aberto (e nao so
    // no proximo tick) as portas antigas enfileiradas por `state::configure`.
    let _ = state::flush_runtime_invalidations(host, level, &mut runtime);
    runtime.motions.save_to_nbt(&mut data);
    state::store(dimension, pos, runtime);
    crate::assembly::reset(dimension, pos);
    let _ = entity.replace_data_quiet(&mut *host, data.clone());
    host.block_entity_sync(pos);
    sync_shape(host, level, pos, entity, &data);
    true
}

/// `BlockEntity.setChanged` via o handle guardado pelo `entity`.
pub fn mark_changed(host: &mut dyn ServerHost, entity: BlockEntityRef) {
    let _ = entity.set_changed(host);
}

/// Publica a forma do bloco (`MultiblockControllerBlock.controllerShape`):
/// `definition.shape` rotacionada por `modelRotation(facing)`, ou `None`
/// (cubo padrao declarado pelo bloco) quando nao ha definicao/forma.
pub fn sync_shape(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    entity: BlockEntityRef,
    data: &Compound,
) {
    let definition = state::definition(data);
    let facing = state::facing_at(&*host, level, pos);
    let shapes = match definition {
        Some(definition) if !definition.shape.is_empty() => {
            let boxes = definition
                .shape
                .rotated_boxes(state::model_rotation(facing));
            if boxes.is_empty() || boxes.len() > BlockEntityShapes::MAX_BOXES {
                None
            } else {
                Some(BlockEntityShapes::new(boxes.clone(), boxes))
            }
        }
        _ => None,
    };
    let _ = entity.set_shapes(host, shapes);
}

/// Atualiza a forma a partir do estado lido do bloco (quando nao ha handle).
pub fn sync_shape_at(host: &mut dyn ServerHost, pos: [i32; 3]) {
    let dimension = host.dimension();
    let Some(level) = host.level(dimension) else {
        return;
    };
    let Some(entity) = host.block_entity_identity(level, pos) else {
        return;
    };
    let Some(data) = entity.data(&*host) else {
        return;
    };
    sync_shape(host, level, pos, entity, &data);
}

/// `modelRotation` a partir do estado atual (usado no tick).
pub fn model_rotation_at(host: &dyn Host, level: LevelRef, pos: [i32; 3]) -> StructureRotation {
    state::model_rotation(state::facing_at(host, level, pos))
}

pub fn facing_at(host: &dyn Host, level: LevelRef, pos: [i32; 3]) -> Direction {
    state::facing_at(host, level, pos)
}

/// Leitura do compound salvo do BE no mundo (identidade quando o BE esta fora
/// do mundo, ex. durante o proprio tick).
pub fn data_at(host: &dyn Host, level: LevelRef, pos: [i32; 3]) -> Option<Compound> {
    // `block_entity` e nao `block_entity_identity`: durante o proprio tick do
    // BE o handle de identidade existe mas `data` ja devolve `None`, entao o
    // resultado observavel e' identico e o `FakeHost` dos testes o implementa.
    host.block_entity(level, pos)
        .and_then(|entity| entity.data(host))
}

pub fn handle_at(host: &dyn Host, level: LevelRef, pos: [i32; 3]) -> Option<BlockEntityRef> {
    host.block_entity_identity(level, pos)
}

pub fn parse_identifier(value: &str) -> Option<Identifier> {
    Identifier::parse(value).ok()
}

/// `MultiblockControllerBlockEntity.resourceSnapshot()`
/// (`MultiblockStorageController.resourceSnapshot`): snapshot dos
/// `resourceStorages` do runtime do BE em `(dimension, pos)` (somente
/// recursos; energia/fluidos nao entram). Sem runtime/storages devolve vazio.
pub fn resource_snapshot(dimension: &str, pos: [i32; 3]) -> Vec<components::StoredResource> {
    state::load(dimension, pos).storage.resource_snapshot()
}

/// Slot efetivo do `MultiblockItemHandler` (`MultiblockSlotController.replaceInventory`):
/// `None` = sem definicao carregada (inventario base de 54 slots, aceita tudo);
/// `Some(None)` = slot padrao de storage (`defaultInventorySlots`); `Some(Some)`
/// = `ItemSlot` da definicao.
enum EffectiveSlot<'a> {
    Base,
    DefaultStorage,
    Definition(&'a crate::definitions::types::ItemSlot),
}

fn effective_item_slot<'a>(
    definition: Option<&'a MultiblockDefinition>,
    slot: u32,
) -> Option<EffectiveSlot<'a>> {
    let Some(definition) = definition else {
        return (slot < menu::DEFAULT_SLOTS as u32).then_some(EffectiveSlot::Base);
    };
    if definition.item_slots.is_empty() {
        let size = (definition.inventory_rows.max(0) as u32).saturating_mul(9);
        return (slot < size).then_some(EffectiveSlot::DefaultStorage);
    }
    definition
        .item_slots
        .get(slot as usize)
        .map(EffectiveSlot::Definition)
}

/// `MultiblockItemHandler.canPlaceItem` (sem `host`; filtros pelo cache de
/// `keys`, limite pelo `ItemSlot.limit`/cache de max stack, lock stub sempre
/// liberado).
pub fn can_place_item(event: &CanPlaceItemEvent<'_>) -> bool {
    let stack = event.stack;
    if stack.count() == 0 {
        return false;
    }
    let definition = state::definition(&event.entity.nbt);
    let slot = match effective_item_slot(definition.as_deref(), event.slot) {
        Some(slot) => slot,
        None => return false,
    };
    let item = stack.item();
    let (limit, accepts) = match slot {
        EffectiveSlot::Base => (64.min(crate::keys::max_stack(item)), true),
        EffectiveSlot::DefaultStorage => (64.min(crate::keys::max_stack(item)), true),
        EffectiveSlot::Definition(definition) => {
            let accepts = definition
                .filter
                .as_ref()
                .map_or(true, |filter| crate::keys::filter_matches(filter, item));
            (
                (definition.limit.max(0) as u32).min(crate::keys::max_stack(item)),
                accepts,
            )
        }
    };
    if !accepts {
        return false;
    }
    // `slotLockAllows(index, stack)`: `CanPlaceItemEvent` nao traz host nem
    // dimensao, entao consulta os runtimes carregados em `pos` (registrados no
    // load/tick do BE). Sem runtime carregado na posicao nao ha trava aplicavel
    // (fallback documentado; em jogo o runtime do BE esta sempre presente).
    let slot_index = i32::try_from(event.slot).unwrap_or(i32::MAX);
    let pos = [event.pos.x, event.pos.y, event.pos.z];
    for dimension in state::dimensions_at(pos) {
        let runtime = state::load(&dimension, pos);
        if !state::slot_lock_allows(&runtime, slot_index, stack) {
            return false;
        }
    }
    if stack.count() > limit {
        return false;
    }
    match event
        .entity
        .items
        .get(event.slot as usize)
        .and_then(|current| current.as_ref())
    {
        None => true,
        Some(current) => {
            if !current.is_stackable_with(stack) {
                true
            } else {
                current.count() as u64 + stack.count() as u64 <= limit as u64
            }
        }
    }
}

/// Regra de `MultiblockControllerBlock.tryExport`: criativo, fora do
/// espectador (`is_spectator` ausente/`None` conta como espectador para nao
/// exportar as cegas) e com o uso secundario (shift) ativo.
fn try_export_gate(
    creative: Option<bool>,
    spectator: Option<bool>,
    secondary: Option<bool>,
) -> bool {
    creative == Some(true) && spectator == Some(false) && secondary == Some(true)
}

/// `MultiblockControllerBlock.tryExport`: em criativo, fora do espectador e com
/// o uso secundario (shift) ativo, consome o clique e chama `exportStructure`
/// no BE controlador em `pos` (sem BE/outro BE ainda consome o clique, como no
/// Java).
fn try_export(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    dimension: &str,
    pos: [i32; 3],
) -> bool {
    let creative = player.is_creative(&*host);
    if creative != Some(true) {
        return false;
    }
    let spectator = player.is_spectator(&*host);
    let secondary = player.is_secondary_use_active(&*host);
    if !try_export_gate(creative, spectator, secondary) {
        return false;
    }
    if let Some(entity) = controller_entity_at(&*host, dimension, pos) {
        if crate::network::is_controller_entity(&*host, entity) {
            export_structure(host, dimension, pos, player);
        }
    }
    true
}

/// `MultiblockControllerBlock.export(Player)`: exporta via
/// `MultiblockStructureExporter.export`, envia `MultiblockExportPayload`
/// (`network::send_export`), mostra a mensagem de overlay e toca
/// `minecraft:note_block.pling` no centro do bloco do jogador. Em erro do
/// exportador (ou do envio do payload), loga e mostra `export_failed`.
pub(crate) fn export_structure(
    host: &mut dyn ServerHost,
    dimension: &str,
    pos: [i32; 3],
    player: PlayerRef,
) {
    let Some(level) = host.level(dimension) else {
        log::error!(
            "Failed to export multiblock structure at {pos:?}: dimension {dimension} unavailable"
        );
        let _ = player.action_bar(host, export_failed_text());
        return;
    };
    let result = {
        let query = HostWorld::new(&*host, level, dimension);
        crate::exporter::export(&query, pos)
    };
    match result {
        Ok(result) => {
            if let Err(error) = crate::network::send_export(host, player, &result.json) {
                log::error!(
                    "Failed to export multiblock structure at {pos:?}: {error:?}"
                );
                let _ = player.action_bar(host, export_failed_text());
                return;
            }
            let _ = player.action_bar(host, export_result_text(&result));
            let player_block = player.entity().block_position(&*host);
            let _ = level.play_sound(
                host,
                "minecraft:note_block.pling",
                export_sound_position(player_block, pos),
                SoundSource::Players,
                0.8,
                1.2,
            );
        }
        Err(error) => {
            log::error!("Failed to export multiblock structure at {pos:?}: {error}");
            let _ = player.action_bar(host, export_failed_text());
        }
    }
}

/// Texto de overlay de `MultiblockControllerBlock.export`.
fn export_result_text(result: &crate::exporter::ExportResult) -> Text {
    if result.truncated {
        Text::translate_with_fallback(
            "message.infinity_nexus_multiblock.exported_truncated",
            "Exported %s blocks to the clipboard (limit: %s; structure truncated)",
            vec![
                Text::literal(result.scanned.to_string()),
                Text::literal(result.limit.to_string()),
            ],
        )
    } else {
        Text::translate_with_fallback(
            "message.infinity_nexus_multiblock.exported",
            "Exported %s connected blocks to the clipboard",
            vec![Text::literal(result.scanned.to_string())],
        )
    }
}

fn export_failed_text() -> Text {
    Text::translate_with_fallback(
        "message.infinity_nexus_multiblock.export_failed",
        "Could not export the multiblock structure",
        Vec::new(),
    )
}

/// Posicao do som de `playSound`: centro do bloco do jogador; sem posicao do
/// jogador, centro do controlador.
fn export_sound_position(player_block: Option<[i32; 3]>, controller_pos: [i32; 3]) -> [f64; 3] {
    let block = player_block.unwrap_or(controller_pos);
    [
        f64::from(block[0]) + 0.5,
        f64::from(block[1]) + 0.5,
        f64::from(block[2]) + 0.5,
    ]
}

fn not_formed_text() -> Text {
    Text::translate_with_fallback(
        "message.infinity_nexus_multiblock.not_formed",
        "This multiblock is not formed",
        Vec::new(),
    )
}

/// Carrega runtime + NBT do BE e chama `assembly::try_assemble`, guardando o
/// runtime de volta (contrato de `crate::assembly::try_assemble`).
fn try_assemble_at(
    host: &mut dyn ServerHost,
    dimension: &str,
    pos: [i32; 3],
    entity: BlockEntityRef,
    player: PlayerRef,
) {
    let Some(nbt) = entity.data(&*host) else {
        return;
    };
    let mut runtime = state::load(dimension, pos);
    let _ = crate::assembly::try_assemble(host, pos, &nbt, &mut runtime, player);
    state::store(dimension, pos, runtime);
}

fn controller_entity_at(
    host: &dyn ServerHost,
    dimension: &str,
    pos: [i32; 3],
) -> Option<BlockEntityRef> {
    let level = host.level(dimension)?;
    host.block_entity_identity(level, pos)
}

fn click_dimension(click: &mod_api::BlockClick<'_>) -> String {
    click.dimension.key().id().to_string()
}

/// `UseOnContext.getHorizontalDirection(): Direction`: para jogador usa o yaw
/// (`Entity.getDirection()`), para fontes direcionais a propria direcao.
fn placement_horizontal_direction(context: &PlacementContext) -> Direction {
    match context.source {
        PlacementSource::Player { yaw, .. } => state::horizontal_from_yaw(yaw),
        PlacementSource::Directional { direction } => match direction {
            Direction::North | Direction::South | Direction::West | Direction::East => direction,
            _ => Direction::North,
        },
        _ => state::horizontal_from_yaw(context.yaw),
    }
}

#[mod_api::horizon_part]
impl BlockPart for ControllerPart {
    /// `MultiblockControllerBlock.getStateForPlacement`: `FACING` e' a direcao
    /// horizontal do contexto invertida; `FORMED`/`PROCESSING`/`BUILDING` false.
    fn state_for_placement(
        &self,
        level: &dyn LevelHost,
        event: &mut StateForPlacementEvent<'_>,
    ) -> Option<Option<mod_api::BlockState>> {
        let facing = placement_horizontal_direction(event.context).opposite();
        let mut state = level
            .state_with_property(event.state, "facing", state::direction_name(facing))
            .unwrap_or(event.state);
        for key in ["formed", "processing", "building"] {
            if let Some(next) = level.state_with_property(state, key, "false") {
                state = next;
            }
        }
        Some(Some(state))
    }

    /// `MultiblockControllerBlock.rotate`: rotaciona `FACING`.
    fn rotate(&self, context: &dyn WorldgenHost, event: &mut RotateEvent<'_>) {
        let Some(facing) = context
            .state_property(event.state, "facing")
            .and_then(|value| crate::definitions::types::parse_direction(&value))
        else {
            return;
        };
        let rotated = state::rotate_direction(facing, event.rotation);
        if let Some(next) = context.state_with_property(
            event.state,
            "facing",
            state::direction_name(rotated),
        ) {
            *event.rotated = next;
        }
    }

    /// `MultiblockControllerBlock.mirror`: espelha `FACING`.
    fn mirror(&self, context: &dyn WorldgenHost, event: &mut MirrorEvent<'_>) {
        let Some(facing) = context
            .state_property(event.state, "facing")
            .and_then(|value| crate::definitions::types::parse_direction(&value))
        else {
            return;
        };
        let mirrored = state::mirror_direction(facing, event.mirror);
        if let Some(next) = context.state_with_property(
            event.state,
            "facing",
            state::direction_name(mirrored),
        ) {
            *event.mirrored = next;
        }
    }

    /// `MultiblockControllerBlock.setPlacedBy`: aplica `multiblock_definition` ao
    /// BE e `restoreResources` se o componente de recursos existir.
    fn set_placed_by(&self, host: &mut dyn ServerHost, event: &mut SetPlacedByEvent<'_>) {
        let Some(stack) = event.stack else {
            return;
        };
        let Some(entity) = host.block_entity_identity(event.level, event.pos) else {
            return;
        };
        let dimension = host.dimension();
        // Um BE novo na mesma posicao descarta snapshot pendente de um break
        // anterior que nao chegou a rodar `block_drops`.
        state::clear_removed_resources(dimension, event.pos);
        if let Some(definition_id) = components::definition_of(stack) {
            let _ = set_definition_id(
                host,
                event.level,
                event.pos,
                entity,
                Some(definition_id.as_str()),
            );
        }
        let resources = components::resources_of(stack);
        if !resources.is_empty() {
            let runtime = state::load(dimension, event.pos);
            runtime.storage.restore_resources(&resources);
            state::store(dimension, event.pos, runtime);
        }
    }

    /// `MultiblockControllerBlock.getCloneItemStack`: controlador com
    /// `multiblock_definition` e `multiblock_resources` (se o snapshot nao for
    /// vazio) quando o BE tem definicao; senao controlador puro.
    fn clone_item_stack(
        &self,
        host: &dyn Host,
        event: &mut CloneItemStackEvent<'_>,
    ) -> Option<ItemStack> {
        let item = content::controller_item_key(host)?;
        let mut stack = ItemStack::of(item);
        let dimension = event.dimension.key().id().to_string();
        let pos = [event.pos.x, event.pos.y, event.pos.z];
        let data = host
            .level(&dimension)
            .and_then(|level| host.block_entity_identity(level, pos))
            .and_then(|entity| entity.data(host));
        if let Some(data) = data {
            if let Some(definition_id) = state::definition_id(&data) {
                stack = components::with_definition(stack, definition_id);
                let resources = resource_snapshot(&dimension, pos);
                if !resources.is_empty() {
                    components::set_resources(&mut stack, resources);
                }
            }
        }
        Some(stack)
    }

    /// `MultiblockControllerBlock.useItemOn`.
    fn use_item_on(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseItemOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = *event.click;
        let dimension = click_dimension(&click);
        if let Some(stack) = click.stack {
            crate::keys::remember_stack(&*host, stack);
        }
        let player = host.player(click.player);
        if let Some(player) = player {
            if try_export(host, player, &dimension, click.pos) {
                return Some(InteractionResult::Success);
            }
        }
        let secondary = player
            .and_then(|player| player.is_secondary_use_active(&*host))
            .unwrap_or(false);
        let formed = state::flag_from_state(&*host, event.state, "formed");
        if !formed && !secondary {
            if let Some(player) = player {
                if let Some(entity) = controller_entity_at(&*host, &dimension, click.pos) {
                    try_assemble_at(host, &dimension, click.pos, entity, player);
                }
            }
            return Some(InteractionResult::Success);
        }
        Some(InteractionResult::TryWithEmptyHand)
    }

    /// `MultiblockControllerBlock.useWithoutItem`.
    fn use_without_item(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseWithoutItemEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = *event.click;
        let dimension = click_dimension(&click);
        if let Some(stack) = click.stack {
            crate::keys::remember_stack(&*host, stack);
        }
        let Some(player) = host.player(click.player) else {
            return Some(InteractionResult::Success);
        };
        if try_export(host, player, &dimension, click.pos) {
            return Some(InteractionResult::Success);
        }
        let formed = state::flag_from_state(&*host, event.state, "formed");
        if !formed {
            if player.is_secondary_use_active(&*host) == Some(true) {
                let _ = player.action_bar(host, not_formed_text());
            } else if let Some(entity) = controller_entity_at(&*host, &dimension, click.pos) {
                try_assemble_at(host, &dimension, click.pos, entity, player);
            } else {
                let _ = player.action_bar(host, not_formed_text());
            }
            return Some(InteractionResult::Success);
        }
        if let Some(entity) = controller_entity_at(&*host, &dimension, click.pos) {
            let layout = opening_menu_layout(&mut *host, &dimension, click.pos)
                .unwrap_or_else(|| crate::menu::layout_for(None));
            crate::menu::set_server_opening_layout(Some(layout));
            let opened = player.open_menu(host, entity);
            crate::menu::set_server_opening_layout(None);
            if matches!(opened, Ok(true)) {
                crate::network::record_menu_session(&*host, player, click.pos);
            }
        }
        Some(InteractionResult::Success)
    }

    fn neighbor_changed_v2(
        &self,
        level: &mut dyn LevelWriteHost,
        event: &mut NeighborChangedV2Event,
    ) {
        crate::structure::on_neighbor_changed(level, event);
    }
}

#[mod_api::horizon_part]
impl BlockEntityPart for ControllerPart {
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

    fn can_place_item(&self, event: &mut CanPlaceItemEvent<'_>) -> Option<bool> {
        Some(can_place_item(event))
    }

    /// `MultiblockScreen` do controlador: o `Screen` devolvido aqui e' o layout
    /// fixo da abertura (posicoes dos slots, ocultacao dos slots fora do
    /// layout, tamanho e inventario do jogador). Como o hook recebe so o bloco,
    /// o layout do controlador especifico e' guardado antes: no cliente pelo
    /// clique direito (`menu::set_client_opening_layout`) e no servidor em
    /// volta de `player.open_menu` (`menu::set_server_opening_layout`), para o
    /// `native_hidden_slots` esconder os mesmos slots no menu do servidor.
    fn screen(&self, _host: &dyn Host, event: &mut ScreenEvent<'_>) -> Option<Screen> {
        if event.block == content::CONTROLLER {
            let layout = menu::opening_screen_layout().unwrap_or_else(|| menu::layout_for(None));
            Some(menu::screen_layout_for(&layout))
        } else {
            None
        }
    }

    /// `MultiblockScreen.extractBackground`/`extractLabels`: desenha fundo,
    /// slots, barras/botoes e labels na origem da tela.
    fn screen_draw_v2(&self, host: &dyn ClientHost, event: &mut ScreenDrawV2Event<'_>) {
        if event.block != content::CONTROLLER {
            return;
        }
        let pos = event.pos.or_else(|| host.screen_pos());
        let definition = menu::definition_at(host, pos);
        // Layout do servidor (`menu_extra_data`) quando veio na abertura;
        // senao o derivado do NBT sincronizado (sync de definicao com a tela
        // aberta so altera o layout nesse fallback, como antes do 9.30).
        let layout = menu::client_layout_for(definition.as_deref());
        // No Java cada abertura cria uma `MultiblockScreen` nova (mapas de
        // pagina/preview vazios); aqui o layout pode mudar com a tela aberta
        // (sync de definicao), entao limpa os caches quando os elementos mudam.
        if menu::client_layout()
            .is_some_and(|previous| screen::layout_changed(&previous, &layout))
        {
            screen::reset_entity_view_caches();
        }
        if let Some(pos) = pos {
            // O menu do cliente usa a posicao sentinela do BE copiado; a
            // predicao de `menu_slot_rules` e o desenho de ghosts/pins precsam
            // do layout e dos locks lidos aqui da posicao real (`screen_pos`).
            menu::set_client_layout(layout.clone());
            menu::set_client_slot_locks(menu::slot_locks_at(host, pos));
            menu::set_client_fluids(menu::client_fluid_state_at(
                host,
                pos,
                definition.as_deref(),
            ));
            menu::set_client_storages(menu::client_storage_state_at(
                host,
                pos,
                definition.as_deref(),
            ));
        }
        let has_boosters = definition
            .as_ref()
            .is_some_and(|definition| !definition.upgrades.is_empty());
        let has_world_items = definition
            .as_ref()
            .is_some_and(|definition| !definition.world_items.is_empty());
        let world_items_enabled = if has_world_items {
            pos.map(|pos| client_world_items_enabled(host, pos))
                .unwrap_or(true)
        } else {
            true
        };
        screen::draw_screen(
            host,
            &mut *event.draw,
            event.origin,
            &layout,
            event.data,
            has_boosters,
            has_world_items,
            world_items_enabled,
        );
    }

    /// `MultiblockScreen.mouseClicked` nao usa `screen_click`/ids de botao de
    /// menu (o `MultiblockMenu` do Java nao sobrescreve `clickMenuButton`);
    /// os cliques de booster/pin/barra sao tratados em `screen_mouse_pressed`
    /// via payloads. Devolver `Some` aqui mandaria `ContainerButtonClick` e
    /// consumiria o press, comportamento que o Java nao tem.
    fn screen_click(&self, _host: &dyn ClientHost, _event: &mut ScreenClickEvent<'_>) -> Option<i32> {
        None
    }

    /// `MultiblockScreen.extractCustomTooltips`: linhas de info/booster/
    /// progresso/seta sob o mouse, com traducoes e formatacao do Java.
    fn screen_tooltip(&self, host: &dyn ClientHost, event: &mut ScreenTooltipEvent<'_>) {
        if event.block != content::CONTROLLER {
            return;
        }
        let pos = host.screen_pos();
        let definition = menu::definition_at(host, pos);
        let layout = menu::client_layout_for(definition.as_deref());
        let has_world_items = definition
            .as_ref()
            .is_some_and(|definition| !definition.world_items.is_empty());
        // `extractCustomTooltips` testa o botao de world items primeiro, com o
        // mouse absoluto; `event.at` e' local a origem da tela, entao a origem
        // sai de `cursor - at` (mesma convencao de `pointer_local`).
        let cursor = host.cursor();
        let origin = [cursor[0] - event.at[0], cursor[1] - event.at[1]];
        // `extractCustomTooltips` recebe `graphics.mouseX()/mouseY()` ints;
        // `event.at` e' local float a origem da tela, entao o ponto local
        // inteiro sai do cursor menos a origem reconstruida.
        let local_i32 = screen::local_mouse_i32(cursor, origin);
        if has_world_items
            && screen::world_items_toggle_at(
                layout.width,
                has_world_items,
                origin,
                screen::window_gui_width(host),
                cursor,
            )
        {
            let enabled = pos
                .map(|pos| client_world_items_enabled(host, pos))
                .unwrap_or(true);
            event.lines.clear();
            event
                .lines
                .extend(screen::world_items_toggle_tooltip_lines(host, enabled));
            return;
        }
        // `extractCustomTooltips`: pin de trava e pin de fluido tem prioridade
        // e retornam antes dos elementos (`extractSlotLockOverlays` desenha o
        // tooltip no foreground).
        if screen::pin_slot_at_i32(&layout, local_i32).is_some() {
            return;
        }
        let fluids = menu::client_fluids();
        let fluids_size = fluids.as_ref().map_or(0, |state| state.handler.size());
        if screen::fluid_pin_slot_at_i32(&layout, fluids_size, local_i32).is_some() {
            return;
        }
        let has_boosters = definition
            .as_ref()
            .is_some_and(|definition| !definition.upgrades.is_empty());
        if let Some(lines) = screen::tooltip_lines(
            host,
            &layout,
            [local_i32[0] as f32, local_i32[1] as f32],
            event.data,
            has_boosters,
        ) {
            event.lines.clear();
            event.lines.extend(lines);
        }
    }

    /// `MultiblockMenu.quickMoveStack`: shift-click entre os slots do layout e o
    /// inventario do jogador. Slot do container fora do layout e' cancelado sem
    /// mover (no Java nao existe no menu); os slots comuns do layout usam o
    /// roteamento padrao do motor (`Kind::Mod` + `menu_slot_rules`), que move o
    /// stack inteiro como o Java; slots `FLUID`/`RESOURCE` usam o caminho
    /// especial `quickMoveFluidSlot` (`quick_move_special`, ver
    /// `menu::quick_move_action`).
    ///
    /// **`[API]` (P2-6)**: este e' o unico caminho de movimento de itens ligado
    /// aos hooks do Horizon. `MultiblockSlot.setByPlayer`/`remove` (clique
    /// simples, numero, swap, etc.) dependem de hook de slot de menu de BE com
    /// retorno/cursor, que o SDK nao expoe (ver `menu.rs` e `network.rs`);
    /// `on_fluid_slot_placed`/`on_fluid_slot_taken`/`on_resource_slot_*` ficam
    /// chamaveis, e `interact_with_tank` fica sujeito ao `MenuRef` server-side
    /// indisponivel para menu com slots ocultos.
    fn menu_quick_move(
        &self,
        host: &mut dyn ServerHost,
        event: &mut MenuQuickMoveEvent<'_>,
    ) -> Flow {
        let definition = state::definition(&event.entity.nbt);
        let layout = menu::layout_for(definition.as_deref());
        match menu::quick_move_action(&layout, event.container_slots, event.slot) {
            menu::QuickMoveAction::Default => Flow::Continue,
            menu::QuickMoveAction::Ignore => Flow::Cancel,
            menu::QuickMoveAction::FluidResource => {
                if quick_move_special(host, event, &layout) {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
        }
    }

    fn block_entity_tick(&self, host: &mut dyn ServerHost, event: &mut BlockEntityTickEvent<'_>) {
        let mut changed = false;
        {
            let entity = &mut *event.entity;
            if entity.items.len() != menu::DEFAULT_SLOTS {
                entity.items.resize(menu::DEFAULT_SLOTS, None);
                changed = true;
            }
        }
        crate::keys::ensure(&*host);
        let dimension = host.dimension();
        if let Some(level) = host.level(dimension) {
            let pos = event.pos;
            let mut runtime = state::load(dimension, pos);
            if state::clear_excess_item_slots(&runtime, &mut event.entity.items) {
                changed = true;
            }
            crate::keys::remember_items(&*host, &event.entity.items);
            let mut nbt_changed = false;
            {
                let entity = &mut *event.entity;
                crate::structure::server_tick(
                    host,
                    level,
                    pos,
                    &mut entity.nbt,
                    &mut runtime,
                    &mut entity.items,
                    &mut nbt_changed,
                );
                // O Horizon nao tem hook `save` do BE: o NBT e' persistido como
                // esta, entao o `MultiblockPersistenceController.save` e'
                // sincronizado a cada tick (canonico, sem churn: so marca
                // alterado quando algo muda). `Items` fica a cargo do motor.
                nbt_changed |=
                    crate::persistence::save_into_nbt(&mut entity.nbt, &runtime, &*host);
            }
            // Data slots do menu (`ContainerData` do `MultiblockMenu`): progresso,
            // maximo, 11 boosters e 3 de info, publicados a cada tick se mudarem.
            let definition = state::definition(&event.entity.nbt);
            let values = menu::server_data(&runtime, definition.as_deref());
            changed |= menu::apply_server_data(&mut event.entity.data, values);
            if state::clear_excess_item_slots(&runtime, &mut event.entity.items) {
                changed = true;
            }
            state::store(dimension, pos, runtime);
            changed |= nbt_changed;
        } else {
            crate::keys::remember_items(&*host, &event.entity.items);
        }
        *event.reply = if changed {
            BlockEntityTickReply::Changed
        } else {
            BlockEntityTickReply::Unchanged
        };
    }

    fn block_entity_tick_post(
        &self,
        host: &mut dyn ServerHost,
        event: &mut BlockEntityTickPostEvent<'_>,
    ) {
        crate::structure::block_entity_tick_post(host, event);
    }

    fn block_entity_update_tag(
        &self,
        event: &mut BlockEntityUpdateTagEvent<'_>,
    ) -> Option<Compound> {
        crate::structure::update_tag(event)
    }

    fn block_entity_on_load(&self, host: HostSide, event: &mut BlockEntityOnLoadEvent) {
        crate::structure::on_load(host, event);
    }

    fn on_chunk_unloaded(&self, host: HostSide, event: &mut OnChunkUnloadedEvent<'_>) {
        crate::structure::on_chunk_unloaded(host, event);
    }

    fn pre_remove_side_effects(
        &self,
        level: &mut dyn LevelRandomHost,
        event: &mut PreRemoveSideEffectsEvent<'_>,
    ) {
        crate::structure::pre_remove_side_effects(level, event);
    }

    fn block_entity_data_received(
        &self,
        host: &dyn ClientHost,
        event: &mut BlockEntityDataReceivedEvent<'_>,
    ) {
        crate::structure::on_data_received(host, event);
    }

    fn block_entity_client_tick(
        &self,
        host: &mut dyn ClientHost,
        event: &mut BlockEntityClientTickEvent<'_>,
    ) {
        crate::structure::client_tick(host, event);
    }

    fn block_entity_client_ticks(
        &self,
        _host: &dyn ClientHost,
        event: &mut BlockEntityClientTicksEvent<'_>,
    ) {
        event.ticks = true;
    }

    /// `ControllerBlockStateModel.collectParts`/`ControllerBlockStateModel.part`:
    /// desenha no mundo o modelo da definicao para o estado visual
    /// (`building` > `processing` > idle) ou o modelo padrao correspondente,
    /// girado pelo `facing` do estado. O blockstate estatico do bloco aponta
    /// para `controller_empty` (sem geometria).
    fn block_entity_submit(
        &self,
        host: &dyn ClientHost,
        event: &mut BlockEntitySubmitEvent<'_>,
    ) {
        if event.block != content::CONTROLLER {
            return;
        }
        let states = host.block_states();
        let is_true = |name: &str| {
            matches!(event.state.property(&states, name), Ok(Some("true")))
        };
        let visual = crate::client_model::visual_state(is_true("building"), is_true("processing"));
        let definition = state::definition(event.entity.data_view().nbt());
        if let Some(model) =
            crate::client_model::definition_model_ref(definition.as_deref(), visual)
        {
            let facing = event.state.property(&states, "facing").ok().flatten();
            let degrees = crate::client_model::facing_degrees(facing);
            event.draw.push();
            event.draw.rotate_about([0.0, 1.0, 0.0], -degrees, [0.5, 0.5, 0.5]);
            let _ = event.draw.model(model, 0xFFFF_FFFF);
            event.draw.pop();
        }
        // `ControllerWorldItemRenderer` do Java: desenha os itens de
        // `world_items` depois do modelo do controlador, com o proprio gating
        // (`formed`/`enabled`/definicao com itens).
        crate::world_item_render::submit(host, event, definition.as_deref());
    }

    /// `ControllerWorldItemRenderer.getRenderBoundingBox` (NeoForge
    /// `getRenderBoundingBox`): alarga o AABB do bloco conforme a alcance dos
    /// offsets/escalas dos `world_items` e dos keyframes.
    fn block_entity_render_bounding_box(
        &self,
        _host: &dyn ClientHost,
        event: &mut BlockEntityRenderBoundingBoxEvent<'_>,
    ) {
        if event.block != content::CONTROLLER {
            return;
        }
        let definition = state::definition(event.entity.data_view().nbt());
        if let Some(bounds) =
            crate::world_item_render::render_bounding_box(definition.as_deref())
        {
            *event.bounds = bounds;
        }
    }
}

/// `MultiblockControllerItem.getName` + o restante do comportamento do item do
/// controlador (colocar/exportar/clonar) nas proximas etapas.
#[mod_api::horizon_part]
impl ItemPart for ControllerPart {
    fn item_name(&self, host: &dyn Host, event: &mut ItemNameEvent<'_>) {
        crate::keys::remember_stack(host, event.stack);
        let Some(definition_id) = components::definition_of(event.stack) else {
            return;
        };
        if let Some(definition) = registry::get(&definition_id) {
            *event.name = Some(Text::translate_with_fallback(
                definition.display_translation_key(),
                definition.fallback_name(),
                Vec::new(),
            ));
            return;
        }
        // Definicao ainda nao carregada: `Component.translatableWithFallback(key, path)`.
        let (namespace, path) = match Identifier::parse(&definition_id) {
            Ok(identifier) => (
                identifier.namespace().to_string(),
                identifier.path().to_string(),
            ),
            Err(_) => definition_id
                .split_once(':')
                .map(|(namespace, path)| (namespace.to_string(), path.to_string()))
                .unwrap_or_else(|| ("minecraft".to_string(), definition_id.clone())),
        };
        let key = format!("multiblock.{namespace}.{path}");
        *event.name = Some(Text::translate_with_fallback(key, path, Vec::new()));
    }
}

/// Layout do controlador aberto no cliente: o enviado pelo servidor no
/// `menu_extra_data` quando presente; senao a definicao compilada na posicao
/// real (`screen_pos`), ou o cache da tela (fallback de teste/sem posicao).
fn screen_layout_for(host: &dyn ClientHost) -> MultiblockMenuLayout {
    if let Some(layout) = menu::client_server_layout() {
        return layout;
    }
    if let Some(pos) = host.screen_pos() {
        let definition = menu::definition_at(host, Some(pos));
        return menu::layout_for(definition.as_deref());
    }
    menu::client_layout().unwrap_or_else(|| menu::layout_for(None))
}

/// `MultiblockScreen.extractSlots`/`extractSlotLockOverlays`: ghosts
/// (`fakeItem` + `GHOST_FADE_COLOR`) dos slots `INPUT` vazios com trava de
/// item, pins dos slots `INPUT`, pins de fluido (`drawFluidPin`) dos slots
/// `FLUID` quando ha mais de um tanque e tooltip do pin sob o mouse (trava
/// antes de fluido).
pub fn screen_render_foreground(
    host: &dyn ClientHost,
    event: &mut ScreenRenderForegroundEvent<'_>,
) {
    OVERLAY_TOOLTIP_ACTIVE.store(false, Ordering::Relaxed);
    if event.screen.menu != Some(crate::MENU_ID) {
        return;
    }
    let Some(menu_ref) = host.screen_menu() else {
        return;
    };
    let rect = event.screen.rect;
    let origin = [rect[0], rect[1]];
    let mouse = event.screen.mouse;
    // `extractSlotLockOverlays` recebe `graphics.mouseX()/mouseY()` ints.
    let local_i32 = screen::local_mouse_i32(mouse, origin);
    let layout = screen_layout_for(host);
    let locks = menu::client_slot_locks();
    let draw = &mut *event.draw;

    // `extractSlots`: `fakeItem(lock.stack(), slot.x, slot.y)` nos slots
    // `INPUT` vazios com trava de item. O `seed` do `fakeItem` (x + y *
    // imageWidth) nao existe em `DrawContext::item_stack` do Horizon; o
    // restante (posicao/tamanho 16) e' o mesmo.
    let ghosts = screen::ghost_slots(&layout, &locks, |index| {
        matches!(menu_ref.slot(host, index), Some(None))
    });
    for (placement, stack) in &ghosts {
        let [x, y] = screen::slot_item_origin(placement);
        let _ = draw.item_stack(stack, [origin[0] + x, origin[1] + y], 16.0);
    }

    // `extractSlotLockOverlays` (camada seguinte): fade dos ghosts e pins.
    for (placement, _) in &ghosts {
        let [x, y, width, height] = screen::slot_ghost_rect(placement);
        draw.fill(
            [origin[0] + x, origin[1] + y, width, height],
            screen::GHOST_FADE_COLOR,
        );
    }
    for placement in &layout.slots {
        if placement.role != ItemSlotRole::Input {
            continue;
        }
        let Ok(index) = usize::try_from(placement.index) else {
            continue;
        };
        if index >= menu::DEFAULT_SLOTS {
            continue;
        }
        let [x, y, ..] = screen::pin_rect(placement);
        let locked = state::slot_lock_in(&layout, &locks, placement.index).is_some();
        let hovered = screen::pointer_over_pin_i32(local_i32, placement);
        screen::draw_pin(draw, origin[0] + x, origin[1] + y, locked, hovered);
    }

    // `extractSlotLockOverlays`: pins de fluido depois dos pins de trava, so
    // quando o handler tem mais de um tanque (`fluids.size() > 1`).
    let fluids = menu::client_fluids();
    let fluids_size = fluids.as_ref().map_or(0, |state| state.handler.size());
    if fluids_size > 1 {
        for placement in &layout.slots {
            if placement.role != ItemSlotRole::Fluid {
                continue;
            }
            let Ok(index) = usize::try_from(placement.index) else {
                continue;
            };
            if index >= menu::DEFAULT_SLOTS {
                continue;
            }
            let [x, y, ..] = screen::pin_rect(placement);
            let hovered = screen::pointer_over_pin_i32(local_i32, placement);
            screen::draw_fluid_pin(draw, origin[0] + x, origin[1] + y, hovered);
        }
    }

    if let Some(hovered) = screen::pin_slot_at_i32(&layout, local_i32) {
        let lock = state::slot_lock_in(&layout, &locks, hovered.index);
        let lines = screen::pin_tooltip_lines(host, lock);
        let _ = draw.gui_tooltip(&lines, mouse);
        OVERLAY_TOOLTIP_ACTIVE.store(true, Ordering::Relaxed);
        return;
    }
    if let Some(hovered) = screen::fluid_pin_slot_at_i32(&layout, fluids_size, local_i32) {
        let lines = screen::fluid_pin_tooltip_lines(&layout, fluids.as_ref(), hovered.index);
        let _ = draw.gui_tooltip(&lines, mouse);
        OVERLAY_TOOLTIP_ACTIVE.store(true, Ordering::Relaxed);
    }
}

/// Rotacao do controlador sincronizado no cliente (NBT do BE em `pos`), usada
/// pelo destaque local de boosters (`blockEntity.rotation()` no Java).
fn client_controller_rotation_at(
    host: &dyn ClientHost,
    pos: [i32; 3],
) -> mod_api::StructureRotation {
    host.level(host.dimension())
        .and_then(|level| host.block_entity(level, pos))
        .and_then(|entity| entity.data(host))
        .map(|nbt| state::rotation(&nbt))
        .unwrap_or(mod_api::StructureRotation::None)
}

/// `MultiblockControllerBlockEntity.worldItemsEnabled()` no cliente: o
/// controller do cliente carrega `WorldItemsEnabled` do NBT e o sync de world
/// items; sem controller carregado o default do Java e' ligado.
fn client_world_items_enabled(host: &dyn ClientHost, pos: [i32; 3]) -> bool {
    crate::world_item_controller::client_controller(host.dimension(), pos).is_enabled()
}

/// `MultiblockScreen.mouseClicked`: clique esquerdo, nesta ordem, no botao de
/// booster (destaque local via `highlightBoosters` + `RequestBoosterHighlightPayload`),
/// no pin de um slot `INPUT` (`SetSlotLockPayload`), no pin de um slot `FLUID`
/// (`SetFluidSlotTankPayload` com o proximo tanque) e numa barra de fluido com
/// item de fluido/esponja no cursor (`TankInteractPayload`). Todos consomem o
/// clique e o release (o Java retorna `true` no `mouseClicked`).
pub fn screen_mouse_pressed(
    host: &dyn ClientHost,
    event: &mut ScreenMouseButtonPressedPreEvent<'_>,
) -> Flow {
    PIN_CLICK_CONSUMED.store(false, Ordering::Relaxed);
    if event.screen.menu != Some(crate::MENU_ID) || event.button != 0 {
        return Flow::Continue;
    }
    let Some(pos) = host.screen_pos() else {
        return Flow::Continue;
    };
    let rect = event.screen.rect;
    let mouse = event.screen.mouse;
    // `mouseClicked` do Java: pins usam event.x()/y() doubles
    // (`isMouseOverPin`); booster e barra de fluido fazem cast `(int)`.
    let local = [mouse[0] - rect[0], mouse[1] - rect[1]];
    let local_i32 = screen::local_mouse_i32(mouse, [rect[0], rect[1]]);
    let layout = screen_layout_for(host);
    let definition = menu::definition_at(host, Some(pos));
    let has_world_items = definition
        .as_ref()
        .is_some_and(|definition| !definition.world_items.is_empty());
    if has_world_items
        && screen::world_items_toggle_at(
            layout.width,
            true,
            [rect[0], rect[1]],
            screen::window_gui_width(host),
            mouse,
        )
    {
        let enabled = client_world_items_enabled(host, pos);
        crate::network::queue_set_world_items_enabled(pos, !enabled);
        PIN_CLICK_CONSUMED.store(true, Ordering::Relaxed);
        return Flow::Cancel;
    }
    let has_boosters = definition
        .as_ref()
        .is_some_and(|definition| !definition.upgrades.is_empty());
    if screen::booster_button_at(&layout, local_i32, has_boosters).is_some() {
        if let Some(definition) = definition.as_deref()
            && host.level(host.dimension()).is_some()
        {
            let rotation = client_controller_rotation_at(host, pos);
            let now_millis = crate::network::client_now_millis(host);
            crate::highlights::add_booster_for_definition(
                host.dimension(),
                pos,
                definition,
                rotation,
                now_millis,
            );
        }
        crate::network::queue_request_booster_highlight(pos);
        PIN_CLICK_CONSUMED.store(true, Ordering::Relaxed);
        return Flow::Cancel;
    }
    if let Some(placement) = screen::pin_slot_at(&layout, local) {
        let locks = menu::client_slot_locks();
        let locked = state::slot_lock_in(&layout, &locks, placement.index).is_none();
        crate::network::queue_set_slot_lock(pos, placement.index, locked);
        PIN_CLICK_CONSUMED.store(true, Ordering::Relaxed);
        return Flow::Cancel;
    }
    let fluids = menu::client_fluids();
    let fluids_size = fluids.as_ref().map_or(0, |state| state.handler.size());
    if let Some(placement) = screen::fluid_pin_slot_at(&layout, fluids_size, local) {
        if fluids_size > 1 {
            let tank_index =
                menu::client_fluid_slot_tank_index(&layout, fluids.as_ref(), placement.index);
            let next = screen::next_fluid_tank_index(tank_index, fluids_size);
            crate::network::queue_set_fluid_slot_tank(pos, placement.index, next);
        }
        PIN_CLICK_CONSUMED.store(true, Ordering::Relaxed);
        return Flow::Cancel;
    }
    if let Some(element) = screen::fluid_bar_at(&layout, local_i32) {
        // `MultiblockScreen.canInteractWithFluidBar`: le o cursor pelo
        // `screen_menu()` do cliente. O servidor nao consegue ler o mesmo
        // cursor para menu de BE com slots ocultos (ver `network.rs`).
        let carried = host
            .screen_menu()
            .and_then(|menu_ref| menu_ref.carried(host));
        if let Some(Some(stack)) = carried {
            if screen::can_interact_with_fluid_bar(host, &stack) {
                crate::network::queue_tank_interact(pos, element.capability.as_str());
                PIN_CLICK_CONSUMED.store(true, Ordering::Relaxed);
                return Flow::Cancel;
            }
        }
    }
    Flow::Continue
}

/// `MultiblockScreen.mouseReleased`: consome o release do clique consumido
/// (pin, booster ou barra de fluido).
pub fn screen_mouse_released(
    _host: &dyn ClientHost,
    event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
) -> Flow {
    if event.screen.menu == Some(crate::MENU_ID)
        && PIN_CLICK_CONSUMED.swap(false, Ordering::Relaxed)
    {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

/// `MultiblockScreen.mouseScrolled`: com `scrollY != 0`, atualiza as previews
/// de entidade (`entitiesForDisplay().size()`), testa os elementos `ENTITY`
/// na ordem do layout e depois os `RESOURCE_LIST`; avanca/volta uma pagina
/// (`scrollY < 0` avanca) com `floorMod` e consome o scroll (`Cancel`). Um
/// elemento sob o mouse com uma unica pagina para a busca sem consumir
/// (`Continue`), como o `return false` do Java.
pub fn screen_mouse_scrolled(
    host: &dyn ClientHost,
    event: &mut ScreenMouseScrolledPreEvent<'_>,
) -> Flow {
    if event.screen.menu != Some(crate::MENU_ID) || event.scroll[1] == 0.0 {
        return Flow::Continue;
    }
    let scroll_y = event.scroll[1];
    let layout = screen_layout_for(host);
    let previews = screen::refresh_entity_previews(host);
    let origin = [event.screen.rect[0], event.screen.rect[1]];
    let mouse = event.screen.mouse;
    match screen::scroll_entity_elements(origin, mouse, &layout, previews.len(), scroll_y) {
        screen::ScrollOutcome::Consumed => return Flow::Cancel,
        screen::ScrollOutcome::SinglePage => return Flow::Continue,
        screen::ScrollOutcome::NoElement => {}
    }
    let storages = menu::client_storages();
    match screen::scroll_resource_list_elements(
        origin,
        mouse,
        &layout,
        storages.as_ref(),
        scroll_y,
    ) {
        screen::ScrollOutcome::Consumed => Flow::Cancel,
        _ => Flow::Continue,
    }
}

/// `RenderTooltipEvent.Pre`: com o tooltip do pin desenhado no foreground, o
/// tooltip de item do slot sob o cursor nao aparece por cima.
pub fn render_tooltip_pre(
    host: &dyn ClientHost,
    _event: &mut RenderTooltipPreEvent<'_>,
) -> Flow {
    if !OVERLAY_TOOLTIP_ACTIVE.load(Ordering::Relaxed) {
        return Flow::Continue;
    }
    if host
        .current_screen()
        .is_some_and(|screen| screen.menu.as_deref() == Some(crate::MENU_ID))
    {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

// ---------------------------------------------------------------------------
// Quick-move especial de slots FLUID/RESOURCE (9.27)
// ---------------------------------------------------------------------------

/// Snapshot dos storages do runtime para desfazer a parte fisica de uma
/// simulacao descartada (o runtime nao participa do journal do host).
struct StorageRollback {
    fluid: Option<(
        crate::storage::MultiblockFluidHandler,
        Vec<(Option<mod_api::FluidResource>, i32)>,
    )>,
    resources: Vec<(
        crate::storage::MultiblockResourceStorage,
        Vec<crate::components::StoredResource>,
    )>,
    capability_changed: bool,
}

impl StorageRollback {
    fn capture(storage: &crate::storage_controller::StorageRuntime) -> Self {
        let fluid = storage
            .fluid_handler()
            .map(|handler| (handler.clone(), handler.snapshot_tanks()));
        let resources = storage
            .resource_storages
            .values()
            .map(|store| (store.clone(), store.snapshot()))
            .collect();
        Self {
            fluid,
            resources,
            capability_changed: storage.capability_changed_pending(),
        }
    }

    fn restore(self, storage: &crate::storage_controller::StorageRuntime) {
        if let Some((handler, snapshot)) = self.fluid {
            handler.restore_tanks(&snapshot);
        }
        for (store, snapshot) in self.resources {
            store.restore(&snapshot);
        }
        storage.restore_capability_changed(self.capability_changed);
    }
}

#[derive(Clone)]
struct SpecialSimInput {
    dimension: String,
    pos: [i32; 3],
    slot_index: i32,
    slot_limit: u32,
    role: ItemSlotRole,
    selected: usize,
    instabuild: bool,
    air_item: Option<mod_api::ItemKey>,
}

struct SpecialQuickMoveSim<'a> {
    host: &'a mut dyn ServerHost,
    input: SpecialSimInput,
    runtime: Runtime,
    items: Vec<Option<ItemStack>>,
    model: menu::PlayerInventoryModel,
    extra_drops: Vec<ItemStack>,
}

impl menu::QuickMoveSpecialContext for SpecialQuickMoveSim<'_> {
    fn take_unit(&mut self, slot: &mut Option<ItemStack>) -> Option<menu::TakenUnit> {
        let current = slot.clone()?;
        let unit = copy_with_count(&current, 1)?;
        *slot = if current.count() > 1 {
            copy_with_count(&current, current.count() - 1)
        } else {
            None
        };
        if let Ok(index) = usize::try_from(self.input.slot_index) {
            if let Some(entry) = self.items.get_mut(index) {
                *entry = slot.clone();
            }
        }
        let input = self.input.clone();
        let prev_drained = self.runtime.drained_fluid_slots.clone();
        let prev_pending = self.runtime.pending_changed;
        let (returned, overflow) = match input.role {
            ItemSlotRole::Fluid => {
                let host = &mut *self.host;
                let runtime = &mut self.runtime;
                let items = &mut self.items;
                let slot_index = input.slot_index;
                let fill_pos = input.pos;
                let dimension = input.dimension.as_str();
                state::on_fluid_slot_taken_in(
                    runtime,
                    items,
                    slot_index,
                    unit.clone(),
                    |tank_index, removed| {
                        crate::capability_providers::fill_fluid_container(
                            host,
                            dimension,
                            fill_pos,
                            tank_index,
                            removed,
                        )
                    },
                )
            }
            ItemSlotRole::Resource => state::on_resource_slot_taken(
                &mut self.runtime,
                &mut self.items,
                input.slot_index,
                unit.clone(),
            ),
            _ => (unit.clone(), None),
        };
        let runtime_changed = self.runtime.drained_fluid_slots != prev_drained
            || self.runtime.pending_changed != prev_pending;
        if let Some(overflow) = overflow {
            self.extra_drops.push(overflow);
        }
        let transformed = returned != unit;
        Some(menu::TakenUnit {
            stack: returned,
            transformed,
            runtime_changed,
        })
    }

    fn add_to_inventory(&mut self, stack: ItemStack) -> Option<ItemStack> {
        let host_ref: &dyn Host = &*self.host;
        let max = effective_max_stack_size(host_ref, &stack);
        let damaged = stack.is_damaged() && ItemResource::of(&stack).damageable(host_ref);
        let is_air = self.input.air_item.is_some_and(|air| air == stack.item());
        menu::player_inventory_add(
            &mut self.model,
            self.input.selected,
            max,
            self.input.instabuild,
            damaged,
            is_air,
            &stack,
        )
    }

    fn slot_stack_limit(&self, stack: &ItemStack) -> u32 {
        let host_ref: &dyn Host = &*self.host;
        effective_max_stack_size(host_ref, stack).min(self.input.slot_limit)
    }

    fn record_overflow(&mut self, stack: ItemStack) {
        self.extra_drops.push(stack);
    }
}

struct SpecialSimOutcome {
    result: menu::SpecialQuickMoveResult,
    runtime: Runtime,
    model: menu::PlayerInventoryModel,
    extra_drops: Vec<ItemStack>,
}

fn run_special_simulation(
    host: &mut dyn ServerHost,
    input: &SpecialSimInput,
    runtime: Runtime,
    items: Vec<Option<ItemStack>>,
    model: menu::PlayerInventoryModel,
    initial_stack: &ItemStack,
    keep_last_in_slot: bool,
) -> SpecialSimOutcome {
    let mut sim = SpecialQuickMoveSim {
        host,
        input: input.clone(),
        runtime,
        items,
        model,
        extra_drops: Vec::new(),
    };
    let result = menu::simulate_quick_move_special(&mut sim, initial_stack, keep_last_in_slot);
    SpecialSimOutcome {
        result,
        runtime: sim.runtime,
        model: sim.model,
        extra_drops: sim.extra_drops,
    }
}

fn initial_slot_stack(slots: &[(u32, ItemStack)], slot: u32) -> Option<&ItemStack> {
    slots
        .iter()
        .find(|(existing, _)| *existing == slot)
        .map(|(_, stack)| stack)
}

/// Diferencas entre o inventario inicial do jogador e o modelo final do
/// quick-move: `(slot, novo_valor, editar_no_lugar)`. `editar_no_lugar` usa
/// `player_update_inventory_slot` quando o slot ja tinha o mesmo item
/// (sem som/efeito de equipar).
fn player_inventory_writes(
    initial_slots: &[(u32, ItemStack)],
    model: &menu::PlayerInventoryModel,
) -> Vec<(u32, Option<ItemStack>, bool)> {
    let mut writes = Vec::new();
    let slots = (0u32..menu::PLAYER_INVENTORY_SIZE as u32)
        .chain(std::iter::once(menu::PLAYER_OFFHAND_SLOT));
    for slot in slots {
        let before = initial_slot_stack(initial_slots, slot);
        let after = model.slot(slot);
        if before == after {
            continue;
        }
        match after {
            Some(new_stack) => {
                let same_item = before.is_some_and(|old| old.item() == new_stack.item());
                writes.push((slot, Some(new_stack.clone()), same_item));
            }
            None => writes.push((slot, None, false)),
        }
    }
    writes
}

/// `MultiblockMenu.quickMoveStack` para slots `FLUID`/`RESOURCE`
/// (`quickMoveFluidSlot`) no hook `menu_quick_move`.
///
/// O loop do Java e' simulado primeiro sobre o runtime/inventario modelados:
/// - se o slot final fica nao-vazio, o plano e' representavel via Cancel e e'
///   aplicado (inventario do jogador numa transacao, drops, runtime em
///   `state::store`, `event.stack`/`event.entity.items[k]` com o stack final);
/// - se o loop esvaziaria o slot e nenhuma unidade foi transformada, tudo e'
///   desfeito e o hook devolve Continue (o roteamento padrao do motor move o
///   stack cru);
/// - se o loop esvaziaria o slot apos transformar alguma unidade, a simulacao
///   e' refeita com `keep_last_in_slot`: a ultima unidade e' transformada e
///   permanece no slot clicado (fallback documentado; o `settle` do motor nao
///   consegue esvaziar o slot clicado pelo hook porque `event.stack` e' sempre
///   nao-vazio).
///
/// Em qualquer recusa (jogador/menu indisponivel, transacao recusada, drop
/// cancelado) os storages sao restaurados pelo snapshot e o hook devolve
/// Continue sem efeitos colaterais.
fn quick_move_special(
    host: &mut dyn ServerHost,
    event: &mut MenuQuickMoveEvent<'_>,
    layout: &MultiblockMenuLayout,
) -> bool {
    if event.slot >= event.container_slots {
        return false;
    }
    let Ok(slot_index) = i32::try_from(event.slot) else {
        return false;
    };
    let slot_usize = event.slot;
    let Some(placement) = menu::placement_for(layout, event.slot) else {
        return false;
    };
    let role = placement.role;
    if !matches!(role, ItemSlotRole::Fluid | ItemSlotRole::Resource) {
        return false;
    }
    if slot_usize >= event.entity.items.len() {
        return false;
    }
    let initial_stack = event.stack.clone();
    if initial_stack.count() == 0 {
        return false;
    }
    let original_items = event.entity.items.clone();
    let slot_limit = (placement.limit.max(0) as u32).min(crate::keys::DEFAULT_MAX_STACK);

    let Some(player) = host.acting_player() else {
        return false;
    };
    let Some(selected) = player.selected_slot(host) else {
        return false;
    };
    let selected = selected.min(menu::PLAYER_INVENTORY_SIZE - 1);
    let Some(initial_slots) = player.inventory_slots(host) else {
        return false;
    };
    let instabuild = player.is_creative(host).unwrap_or(false);
    let air_item = Identifier::parse("minecraft:air").ok().and_then(|id| {
        let host_ref: &dyn Host = &*host;
        host_ref.item_key(&id)
    });
    let dimension = host.dimension().to_string();
    let pos = event.pos;
    let input = SpecialSimInput {
        dimension: dimension.clone(),
        pos,
        slot_index,
        slot_limit,
        role,
        selected,
        instabuild,
        air_item,
    };
    let initial_model = menu::PlayerInventoryModel::from_slots(&initial_slots);
    let base_runtime = state::load(&dimension, pos);

    let rollback = StorageRollback::capture(&base_runtime.storage);
    let phase1 = run_special_simulation(
        host,
        &input,
        base_runtime.clone(),
        original_items.clone(),
        initial_model.clone(),
        &initial_stack,
        false,
    );
    let chosen = if let Some(final_slot) = phase1.result.slot.clone() {
        let changed = phase1.model != initial_model
            || final_slot != initial_stack
            || !phase1.result.drops.is_empty()
            || !phase1.extra_drops.is_empty()
            || phase1.result.transformed
            || phase1.result.runtime_changed;
        if !changed {
            rollback.restore(&base_runtime.storage);
            return false;
        }
        Some((phase1, rollback))
    } else if !phase1.result.transformed {
        rollback.restore(&base_runtime.storage);
        return false;
    } else {
        rollback.restore(&base_runtime.storage);
        let rollback = StorageRollback::capture(&base_runtime.storage);
        let phase2 = run_special_simulation(
            host,
            &input,
            base_runtime.clone(),
            original_items.clone(),
            initial_model.clone(),
            &initial_stack,
            true,
        );
        let changed = phase2.result.slot.is_some()
            && (phase2.model != initial_model
                || phase2.result.slot != Some(initial_stack.clone())
                || !phase2.result.drops.is_empty()
                || !phase2.extra_drops.is_empty()
                || phase2.result.transformed
                || phase2.result.runtime_changed);
        if !changed {
            rollback.restore(&base_runtime.storage);
            return false;
        }
        Some((phase2, rollback))
    };
    let Some((outcome, rollback)) = chosen else {
        return false;
    };
    let Some(final_stack) = outcome.result.slot.clone() else {
        rollback.restore(&base_runtime.storage);
        return false;
    };
    let mut drops = outcome.result.drops.clone();
    drops.extend(outcome.extra_drops.iter().cloned());
    if drops.len() > 1 {
        rollback.restore(&base_runtime.storage);
        return false;
    }
    let writes = player_inventory_writes(&initial_slots, &outcome.model);
    let applied = host.transaction(|host, _tx| -> Result<(), ()> {
        for (slot, new_stack, use_update) in &writes {
            match (new_stack, *use_update) {
                (Some(stack), true) => {
                    if player
                        .update_inventory_slot(host, *slot, stack.clone())
                        .is_err()
                    {
                        return Err(());
                    }
                }
                (Some(stack), false) => {
                    if player
                        .set_inventory_slot(host, *slot, Some(stack.clone()))
                        .is_err()
                    {
                        return Err(());
                    }
                }
                (None, _) => {
                    if player.set_inventory_slot(host, *slot, None).is_err() {
                        return Err(());
                    }
                }
            }
        }
        for drop_stack in &drops {
            match player.drop_stack(host, drop_stack.clone(), false) {
                Ok(None) => {}
                _ => return Err(()),
            }
        }
        Ok(())
    });
    if applied.is_err() {
        rollback.restore(&base_runtime.storage);
        return false;
    }
    let mut runtime_final = outcome.runtime;
    runtime_final.pending_changed = true;
    state::store(&dimension, pos, runtime_final);
    if let Some(entry) = event.entity.items.get_mut(slot_usize) {
        *entry = Some(final_stack.clone());
    }
    *event.stack = final_stack;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipe_state::{self, RecipeRuntime, RecipeSnapshot};
    use infinity_nexus_core::utils::compound_get;
    use mod_api::Tag;

    #[test]
    fn initial_nbt_writes_canonical_default_recipe_fields() {
        let nbt = initial_nbt();
        assert_eq!(
            recipe_state::read_snapshot(&nbt, |_| true),
            RecipeSnapshot::default()
        );
        assert_eq!(
            RecipeRuntime::default().snapshot(),
            RecipeSnapshot::default()
        );
        assert_eq!(
            compound_get(&nbt, recipe_state::KEY_PROGRESS),
            Some(&Tag::Int(0))
        );
        assert_eq!(
            compound_get(&nbt, recipe_state::KEY_MAX_PROGRESS),
            Some(&Tag::Int(0))
        );
        assert!(compound_get(&nbt, recipe_state::KEY_RECIPE).is_none());
        assert_eq!(
            compound_get(&nbt, recipe_state::KEY_ACTIVE_ENTITIES),
            Some(&Tag::List(Vec::new()))
        );
        match compound_get(&nbt, recipe_state::KEY_UPGRADES) {
            Some(Tag::Compound(upgrades)) => {
                assert_eq!(upgrades.len(), 2);
                assert_eq!(
                    compound_get(upgrades, recipe_state::KEY_THREADS),
                    Some(&Tag::Int(1))
                );
                assert_eq!(
                    compound_get(upgrades, recipe_state::KEY_ENERGY_TOTAL),
                    Some(&Tag::Long(0))
                );
            }
            other => panic!("expected Upgrades compound, got {other:?}"),
        }
    }

    fn controller_item_keys(ids: &[&str]) -> (mod_api::testing::FakeHost, Vec<mod_api::ItemKey>) {
        use mod_api::prelude::ItemsHost;
        let mut host = mod_api::testing::FakeHost::new();
        let identifiers: Vec<_> = ids
            .iter()
            .map(|id| Identifier::parse(id).expect("item id"))
            .collect();
        host.registries
            .resolve_items(identifiers.iter().cloned())
            .expect("resolve items");
        let keys = identifiers
            .iter()
            .map(|id| host.item_key(id).expect("item key"))
            .collect();
        (host, keys)
    }

    #[test]
    fn initial_slot_stack_and_player_inventory_writes_diff_initial_and_model() {
        let (_host, keys) = controller_item_keys(&["minecraft:diamond", "minecraft:stone"]);
        let diamond = keys[0];
        let stone = keys[1];
        let stack = |key, count| ItemStack::new(key, count).expect("stack");

        let a = stack(diamond, 2);
        let b = stack(diamond, 5);
        let slots = vec![(0u32, a.clone()), (40u32, b.clone())];
        assert_eq!(initial_slot_stack(&slots, 0), Some(&a));
        assert_eq!(initial_slot_stack(&slots, 40), Some(&b));
        assert_eq!(initial_slot_stack(&slots, 7), None);

        let initial = vec![
            (3u32, stack(diamond, 10)),
            (5u32, stack(stone, 4)),
            (40u32, stack(diamond, 1)),
        ];
        let mut model = menu::PlayerInventoryModel::from_slots(&initial);
        model.slots[3] = Some(stack(diamond, 15));
        model.slots[5] = None;
        model.slots[7] = Some(stack(diamond, 2));
        model.slots[10] = Some(stack(stone, 1));
        model.offhand = None;
        assert_eq!(
            player_inventory_writes(&initial, &model),
            vec![
                (3, Some(stack(diamond, 15)), true),
                (5, None, false),
                (7, Some(stack(diamond, 2)), false),
                (10, Some(stack(stone, 1)), false),
                (40, None, false),
            ]
        );
        // Modelo igual ao inicial: nenhuma escrita.
        let unchanged = menu::PlayerInventoryModel::from_slots(&initial);
        assert!(player_inventory_writes(&initial, &unchanged).is_empty());
    }

    fn fluid_slot_layout() -> MultiblockMenuLayout {
        MultiblockMenuLayout {
            texture: None,
            width: 176,
            height: 166,
            texture_width: 256,
            texture_height: 256,
            elements: Vec::new(),
            slots: vec![crate::definitions::layout::SlotPlacement {
                id: "fluid".to_string(),
                index: 0,
                x: 8,
                y: 17,
                limit: 64,
                role: ItemSlotRole::Fluid,
                filter: None,
            }],
            player_inventory_x: 8,
            player_inventory_y: 84,
            inventory_slot_count: 1,
        }
    }

    #[test]
    fn special_sim_inventory_helpers_follow_effective_max_air_and_slot_limit() {
        let (mut host, keys) = controller_item_keys(&["minecraft:diamond", "minecraft:air"]);
        let diamond = keys[0];
        let air = keys[1];
        let stack = |key, count| ItemStack::new(key, count).expect("stack");
        let max = effective_max_stack_size(&host, &stack(diamond, 1));
        let input = SpecialSimInput {
            dimension: "minecraft:overworld".to_string(),
            pos: [0, 0, 0],
            slot_index: 0,
            slot_limit: 16,
            role: ItemSlotRole::Fluid,
            selected: 0,
            instabuild: false,
            air_item: Some(air),
        };
        let mut sim = SpecialQuickMoveSim {
            host: &mut host,
            input,
            runtime: Runtime::default(),
            items: vec![None],
            model: menu::PlayerInventoryModel::empty(),
            extra_drops: Vec::new(),
        };
        assert_eq!(
            menu::QuickMoveSpecialContext::slot_stack_limit(&sim, &stack(diamond, 1)),
            max.min(16)
        );
        sim.input.slot_limit = 100;
        assert_eq!(
            menu::QuickMoveSpecialContext::slot_stack_limit(&sim, &stack(diamond, 1)),
            max
        );
        assert_eq!(
            menu::QuickMoveSpecialContext::add_to_inventory(&mut sim, stack(air, 1)),
            None
        );
        assert!(sim.model.slots.iter().all(Option::is_none));
        assert!(sim.model.offhand.is_none());
        assert_eq!(
            menu::QuickMoveSpecialContext::add_to_inventory(&mut sim, stack(diamond, 1)),
            None
        );
        assert_eq!(sim.model.slots[0], Some(stack(diamond, 1)));
        assert!(sim.model.offhand.is_none());
        menu::QuickMoveSpecialContext::record_overflow(&mut sim, stack(diamond, 2));
        menu::QuickMoveSpecialContext::record_overflow(&mut sim, stack(diamond, 3));
        assert_eq!(
            sim.extra_drops,
            vec![stack(diamond, 2), stack(diamond, 3)]
        );
    }

    #[test]
    fn special_sim_take_unit_removes_drained_key_and_marks_runtime_change() {
        let (mut host, keys) = controller_item_keys(&["minecraft:diamond"]);
        let diamond = keys[0];
        let stack = ItemStack::new(diamond, 1).expect("stack");
        let mut runtime = Runtime::default();
        runtime.menu_layout = fluid_slot_layout();
        runtime.drained_fluid_slots = vec!["fluid".to_string()];
        let input = SpecialSimInput {
            dimension: "minecraft:overworld".to_string(),
            pos: [0, 0, 0],
            slot_index: 0,
            slot_limit: 64,
            role: ItemSlotRole::Fluid,
            selected: 0,
            instabuild: false,
            air_item: None,
        };
        let mut sim = SpecialQuickMoveSim {
            host: &mut host,
            input,
            runtime,
            items: vec![None],
            model: menu::PlayerInventoryModel::empty(),
            extra_drops: Vec::new(),
        };
        let mut slot = Some(stack.clone());
        let unit = menu::QuickMoveSpecialContext::take_unit(&mut sim, &mut slot)
            .expect("unit");
        assert_eq!(slot, None);
        assert_eq!(unit.stack, stack);
        assert!(!unit.transformed);
        assert!(unit.runtime_changed);
        assert!(sim.runtime.drained_fluid_slots.is_empty());
        assert!(sim.runtime.pending_changed);
        assert!(sim.items[0].is_none());
        assert!(sim.extra_drops.is_empty());
    }

    #[test]
    fn try_export_gate_requires_creative_non_spectator_and_secondary_use() {
        assert!(try_export_gate(
            Some(true),
            Some(false),
            Some(true)
        ));
        assert!(!try_export_gate(
            Some(false),
            Some(false),
            Some(true)
        ));
        assert!(!try_export_gate(None, Some(false), Some(true)));
        assert!(!try_export_gate(
            Some(true),
            Some(true),
            Some(true)
        ));
        // Sem resposta de `isSpectator`, nao exporta (fallback seguro).
        assert!(!try_export_gate(Some(true), None, Some(true)));
        assert!(!try_export_gate(
            Some(true),
            Some(false),
            Some(false)
        ));
        assert!(!try_export_gate(Some(true), Some(false), None));
    }

    #[test]
    fn export_texts_match_java_overlay_messages() {
        let result = crate::exporter::ExportResult {
            json: "{}".to_string(),
            scanned: 12,
            truncated: false,
            limit: 256,
        };
        assert_eq!(
            export_result_text(&result).plain(),
            "Exported 12 connected blocks to the clipboard"
        );
        let truncated = crate::exporter::ExportResult {
            truncated: true,
            ..result
        };
        assert_eq!(
            export_result_text(&truncated).plain(),
            "Exported 12 blocks to the clipboard (limit: 256; structure truncated)"
        );
        assert_eq!(
            export_failed_text().plain(),
            "Could not export the multiblock structure"
        );
    }

    #[test]
    fn export_sound_position_uses_player_block_center_with_controller_fallback() {
        assert_eq!(
            export_sound_position(Some([10, 64, -5]), [0, 0, 0]),
            [10.5, 64.5, -4.5]
        );
        assert_eq!(
            export_sound_position(None, [2, 70, 3]),
            [2.5, 70.5, 3.5]
        );
    }

    // -----------------------------------------------------------------------
    // P0-5: botao `W` de world items na tela (clique e tooltip)
    // -----------------------------------------------------------------------

    use mod_api::prelude::{
        BlockEntitiesBackend, BlockEntitiesHost, ClientInputClientHost, ClientOptionsClientHost,
        ConfigClientHost, ConfigHost, EntitiesHost, ScreensClientHost,
    };
    use mod_api::testing::FakeHost;
    use mod_api::{BlockEntityTypeKey, ScreenView};

    struct ToggleTestHost {
        inner: FakeHost,
        screen_pos: Option<[i32; 3]>,
        cursor: [f32; 2],
        millis: u64,
        window_size: Option<[u32; 2]>,
        gui_scale: Option<u32>,
    }

    impl ToggleTestHost {
        fn new(pos: [i32; 3], definition_id: &str, cursor: [f32; 2]) -> Self {
            let mut inner = FakeHost::new();
            let entity = inner.level.block_entity(pos);
            let mut nbt = Compound::new();
            nbt.insert(
                crate::state::KEY_DEFINITION.into(),
                Tag::String(definition_id.into()),
            );
            entity.data = nbt;
            Self {
                inner,
                screen_pos: Some(pos),
                cursor,
                millis: 0,
                window_size: Some([1920, 1080]),
                gui_scale: Some(3),
            }
        }
    }

    impl mod_api::Host for ToggleTestHost {
        fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
            use mod_api::__private::game::BackendRefOf;
            Some(mod_api::BackendRef::of(self))
        }
    }
    mod_api::impl_host_areas!(
        ToggleTestHost,
        except(block_entities, config, entities)
    );
    impl ConfigHost for ToggleTestHost {
        fn dimension(&self) -> &'static str {
            "minecraft:overworld"
        }
    }
    impl BlockEntitiesHost for ToggleTestHost {
        fn block_entity(
            &self,
            level: LevelRef,
            pos: [i32; 3],
        ) -> Option<BlockEntityRef> {
            self.inner.block_entity(level, pos)
        }
    }
    impl EntitiesHost for ToggleTestHost {
        fn level(&self, dimension: &str) -> Option<LevelRef> {
            self.inner.level(dimension)
        }
    }
    impl mod_api::ClientHost for ToggleTestHost {}
    mod_api::impl_client_host_areas!(
        ToggleTestHost,
        except(client_input, client_options, config, screens)
    );
    impl ConfigClientHost for ToggleTestHost {
        fn translate(&self, _key: &str) -> Option<String> {
            None
        }
    }
    impl ClientInputClientHost for ToggleTestHost {
        fn cursor(&self) -> [f32; 2] {
            self.cursor
        }
        fn millis(&self) -> u64 {
            self.millis
        }
    }
    impl ClientOptionsClientHost for ToggleTestHost {
        fn gui_scale(&self) -> Option<u32> {
            self.gui_scale
        }
        fn window_size(&self) -> Option<[u32; 2]> {
            self.window_size
        }
    }
    impl ScreensClientHost for ToggleTestHost {
        fn screen_pos(&self) -> Option<[i32; 3]> {
            self.screen_pos
        }
    }
    impl mod_api::Backend for ToggleTestHost {}
    mod_api::impl_backend_areas!(ToggleTestHost, except(block_entities));
    impl BlockEntitiesBackend for ToggleTestHost {
        fn block_entity_kind(&self, entity: BlockEntityRef) -> Option<BlockEntityTypeKey> {
            self.inner.block_entity_kind(entity)
        }
        fn block_entity_data(&self, entity: BlockEntityRef) -> Option<Compound> {
            self.inner.block_entity_data(entity)
        }
    }

    fn toggle_test_definition(id: &str, world_items: bool) -> MultiblockDefinition {
        use crate::definitions::types::{
            CapabilityPorts, ItemDisplayContext, MultiblockModel, MultiblockPattern,
            MultiblockShape, MultiblockSounds, MultiblockTextures, MultiblockType,
            MultiblockWorldItem,
        };
        MultiblockDefinition {
            id: id.to_string(),
            schema_version: 1,
            mtype: MultiblockType::Storage,
            priority: 0,
            tier: 0,
            pattern: MultiblockPattern {
                cells: Vec::new(),
                upgrade_cells: Vec::new(),
                anchor_offset: [0, 0, 0],
                anchor: 'A',
                upgrade_key: None,
                size_x: 0,
                size_y: 0,
                size_z: 0,
            },
            upgrades: Vec::new(),
            motions: Vec::new(),
            world_items: if world_items {
                vec![MultiblockWorldItem {
                    id: "item".to_string(),
                    slot: "slot_0".to_string(),
                    render_type: ItemDisplayContext::None,
                    pos: [0.5, 1.0, 0.5],
                    size: [1.0, 1.0, 1.0],
                    rotation: [0.0, 0.0, 0.0],
                    spin: [0.0, 0.0, 0.0],
                    pivot: None,
                    idle: None,
                    crafting: None,
                }]
            } else {
                Vec::new()
            },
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
            resource_configs: std::collections::BTreeMap::new(),
            resource_tanks: std::collections::BTreeMap::new(),
            recipe: None,
        }
    }

    fn with_toggle_definitions<R>(
        definitions: Vec<MultiblockDefinition>,
        f: impl FnOnce() -> R,
    ) -> R {
        let _guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let original = registry::all()
            .into_iter()
            .map(|definition| (definition.id.clone(), (*definition).clone()))
            .collect::<std::collections::BTreeMap<_, _>>();
        let replaced = definitions
            .into_iter()
            .map(|definition| (definition.id.clone(), definition))
            .collect::<std::collections::BTreeMap<_, _>>();
        registry::replace_all(replaced);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        registry::replace_all(original);
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn screen_view<'a>(rect: [f32; 4], mouse: [f32; 2]) -> ScreenView<'a> {
        mod_api::__private::built::ScreenView {
            id: "inventory",
            menu: Some(crate::MENU_ID),
            title: None,
            rect,
            slots: 0,
            mouse,
            partial_tick: 0.0,
        }
        .into()
    }

    fn booster_click_definition(id: &str) -> MultiblockDefinition {
        use crate::definitions::types::{
            BlockMatcher, MatcherKind, MultiblockUpgrade, UpgradeCell, UpgradeMode, UpgradeModifier,
        };

        let mut definition = toggle_test_definition(id, false);
        definition.pattern.upgrade_cells = vec![
            UpgradeCell {
                x: 1,
                y: 0,
                z: 0,
                symbol: 'U',
            },
            UpgradeCell {
                x: 0,
                y: 2,
                z: -1,
                symbol: 'U',
            },
        ];
        definition.upgrades.push(MultiblockUpgrade {
            matcher: BlockMatcher {
                kind: MatcherKind::Block {
                    block_id: "minecraft:gold_block".to_string(),
                },
            },
            modifier: UpgradeModifier::Speed,
            mode: UpgradeMode::Additive,
            factor: 0.5,
            max_blocks: 4,
        });
        definition
    }

    #[test]
    fn world_items_toggle_click_queues_payload_and_cancels() {
        let _global = crate::network::lock_global_client_test();
        let pos = [91, 64, 91];
        let rect = [10.0f32, 20.0, 176.0, 166.0];
        let window_width = 640;
        let _ = crate::network::pending_set_world_items_enabled();
        crate::network::clear_pending();

        with_toggle_definitions(
            vec![
                toggle_test_definition("toggle_test:world", true),
                toggle_test_definition("toggle_test:plain", false),
            ],
            || {
                let mut host = ToggleTestHost::new(pos, "toggle_test:world", [0.0, 0.0]);
                let layout = screen_layout_for(&host);
                let x = screen::toggle_button_x(0, true, layout.width, rect[0] as i32, Some(window_width));
                let y = rect[1] as i32 + screen::TOGGLE_BUTTON_MARGIN;
                // Mouse absoluto no centro do botao `W`; `window_size/gui_scale`
                // do host dao 1920/3 = 640.
                assert_eq!(screen::window_gui_width(&host), Some(window_width));
                let mouse = [x as f32 + 5.0, y as f32 + 5.0];
                host.cursor = mouse;

                let screen = screen_view(rect, mouse);
                let mut event = ScreenMouseButtonPressedPreEvent {
                    screen: &screen,
                    button: 0,
                    modifiers: 0,
                    cancelled: false,
                };
                // Default do cliente: world items ligado -> alterna para desligado.
                crate::world_item_controller::client_apply_sync(
                    "minecraft:overworld",
                    pos,
                    false,
                    true,
                    false,
                    0,
                    0,
                    [],
                );
                assert_eq!(screen_mouse_pressed(&host, &mut event), Flow::Cancel);
                assert!(PIN_CLICK_CONSUMED.load(Ordering::Relaxed));
                assert_eq!(
                    crate::network::pending_set_world_items_enabled(),
                    Some(crate::network::SetWorldItemsEnabledPayload::new(pos, false))
                );
                crate::network::clear_pending();

                // Estado desligado no cliente -> alterna para ligado.
                crate::world_item_controller::client_apply_sync(
                    "minecraft:overworld",
                    pos,
                    false,
                    false,
                    false,
                    0,
                    0,
                    [],
                );
                let mut event = ScreenMouseButtonPressedPreEvent {
                    screen: &screen,
                    button: 0,
                    modifiers: 0,
                    cancelled: false,
                };
                assert_eq!(screen_mouse_pressed(&host, &mut event), Flow::Cancel);
                assert_eq!(
                    crate::network::pending_set_world_items_enabled(),
                    Some(crate::network::SetWorldItemsEnabledPayload::new(pos, true))
                );
                crate::network::clear_pending();

                // Clique fora do botao: nao consome nem agenda payload.
                let outside = screen_view(rect, [rect[0] + 50.0, rect[1] + 50.0]);
                let mut event = ScreenMouseButtonPressedPreEvent {
                    screen: &outside,
                    button: 0,
                    modifiers: 0,
                    cancelled: false,
                };
                assert_eq!(screen_mouse_pressed(&host, &mut event), Flow::Continue);
                assert!(!PIN_CLICK_CONSUMED.load(Ordering::Relaxed));
                assert_eq!(crate::network::pending_set_world_items_enabled(), None);

                // Sem `world_items` na definicao o botao nao existe.
                let plain = ToggleTestHost::new(pos, "toggle_test:plain", mouse);
                let screen = screen_view(rect, mouse);
                let mut event = ScreenMouseButtonPressedPreEvent {
                    screen: &screen,
                    button: 0,
                    modifiers: 0,
                    cancelled: false,
                };
                assert_eq!(screen_mouse_pressed(&plain, &mut event), Flow::Continue);
                assert_eq!(crate::network::pending_set_world_items_enabled(), None);

                crate::world_item_controller::client_controller_mut(
                    "minecraft:overworld",
                    pos,
                    |controller| *controller = crate::world_item_controller::WorldItemController::default(),
                );
            },
        );
    }

    #[test]
    fn world_items_toggle_tooltip_priority_and_state() {
        let pos = [92, 64, 91];
        let origin = [10.0f32, 20.0];
        let window_width = 640;

        with_toggle_definitions(
            vec![
                toggle_test_definition("toggle_test:world", true),
                toggle_test_definition("toggle_test:plain", false),
            ],
            || {
                let mut host = ToggleTestHost::new(pos, "toggle_test:world", [0.0, 0.0]);
                let layout = screen_layout_for(&host);
                let x = screen::toggle_button_x(
                    0,
                    true,
                    layout.width,
                    origin[0] as i32,
                    Some(window_width),
                );
                let y = origin[1] as i32 + screen::TOGGLE_BUTTON_MARGIN;
                let cursor = [x as f32 + 5.0, y as f32 + 5.0];
                host.cursor = cursor;
                // `event.at` e' local a origem da tela (`cursor - origin`).
                let at = [cursor[0] - origin[0], cursor[1] - origin[1]];

                crate::world_item_controller::client_apply_sync(
                    "minecraft:overworld",
                    pos,
                    false,
                    true,
                    false,
                    0,
                    0,
                    [],
                );
                let mut lines = vec!["stale".to_string()];
                let mut event = ScreenTooltipEvent {
                    block: content::CONTROLLER,
                    data: &[],
                    at,
                    lines: &mut lines,
                };
                ControllerPart.screen_tooltip(&host, &mut event);
                assert_eq!(
                    lines,
                    vec![
                        "World items: ON".to_string(),
                        "Click to toggle displayed items (reduces lag)".to_string()
                    ]
                );

                crate::world_item_controller::client_apply_sync(
                    "minecraft:overworld",
                    pos,
                    false,
                    false,
                    false,
                    0,
                    0,
                    [],
                );
                let mut lines = Vec::new();
                let mut event = ScreenTooltipEvent {
                    block: content::CONTROLLER,
                    data: &[],
                    at,
                    lines: &mut lines,
                };
                ControllerPart.screen_tooltip(&host, &mut event);
                assert_eq!(
                    lines,
                    vec![
                        "World items: OFF".to_string(),
                        "Click to toggle displayed items (reduces lag)".to_string()
                    ]
                );

                // Fora do botao: nao injeta o tooltip do toggle.
                let mut lines = Vec::new();
                let mut event = ScreenTooltipEvent {
                    block: content::CONTROLLER,
                    data: &[],
                    at: [40.0, 40.0],
                    lines: &mut lines,
                };
                host.cursor = [origin[0] + 40.0, origin[1] + 40.0];
                ControllerPart.screen_tooltip(&host, &mut event);
                assert!(lines.is_empty());

                // Sem `world_items`: nenhum botao/tooltip mesmo no ponto.
                let mut plain = ToggleTestHost::new(pos, "toggle_test:plain", cursor);
                plain.cursor = cursor;
                let mut lines = Vec::new();
                let mut event = ScreenTooltipEvent {
                    block: content::CONTROLLER,
                    data: &[],
                    at: [cursor[0] - origin[0], cursor[1] - origin[1]],
                    lines: &mut lines,
                };
                ControllerPart.screen_tooltip(&plain, &mut event);
                assert!(lines.is_empty());

                crate::world_item_controller::client_controller_mut(
                    "minecraft:overworld",
                    pos,
                    |controller| *controller = crate::world_item_controller::WorldItemController::default(),
                );
            },
        );
    }
    #[test]
    fn export_structure_without_level_reports_failed_overlay() {
        use mod_api::prelude::PlayersHost;
        use mod_api::testing::FakeHost;

        let mut host = FakeHost::new();
        host.join(0x3232_0001, 32);
        let player = host.player(0x3232_0001).expect("jogador no fake");
        let controller = [4, 70, -2];
        export_structure(
            &mut host,
            "minecraft:the_end",
            controller,
            player,
        );
        let player = host.players.get(0x3232_0001).expect("jogador");
        assert_eq!(
            player.action_bar.len(),
            1,
            "mensagem de falha no action bar"
        );
        assert_eq!(
            player.action_bar[0].plain(),
            "Could not export the multiblock structure"
        );
        assert!(host.sounds.is_empty());
    }

    #[test]
    fn client_now_millis_uses_host_clock_instead_of_game_time() {
        let mut host = ToggleTestHost::new([0, 0, 0], "infinity_nexus_multiblock:model_test", [0.0, 0.0]);
        host.millis = 123_456;
        assert_eq!(crate::network::client_now_millis(&host), 123_456);
        host.millis = u64::MAX;
        assert_eq!(crate::network::client_now_millis(&host), i64::MAX);
    }

    #[test]
    fn booster_button_click_adds_local_highlight_and_queues_request() {
        use crate::definitions::types::GuiElementType;
        use mod_api::StructureRotation;

        let _global = crate::network::lock_global_client_test();
        let dimension = "minecraft:overworld";
        let pos = [93, 64, 93];
        let rect = [10.0f32, 20.0, 176.0, 166.0];
        let rotation = StructureRotation::Clockwise90;
        let definition = booster_click_definition("booster_test:boost");
        let expected_positions = definition.upgrade_members(pos, rotation);
        crate::network::clear_pending();
        crate::highlights::remove_booster_for_test(dimension, pos);

        with_toggle_definitions(
            vec![
                definition,
                toggle_test_definition("booster_test:plain", false),
            ],
            || {
                let mut host = ToggleTestHost::new(pos, "booster_test:boost", [0.0, 0.0]);
                host.millis = 5_000;
                {
                    let entity = host.inner.level.block_entity(pos);
                    crate::state::set_rotation(&mut entity.data, rotation);
                }
                let layout = screen_layout_for(&host);
                let button = layout
                    .elements
                    .iter()
                    .find(|element| element.kind == GuiElementType::BoosterButton)
                    .expect("botao de booster no layout com upgrades");
                let mouse = [
                    rect[0] + button.x as f32 + button.width as f32 / 2.0,
                    rect[1] + button.y as f32 + button.height as f32 / 2.0,
                ];
                host.cursor = mouse;
                let screen = screen_view(rect, mouse);
                let mut event = ScreenMouseButtonPressedPreEvent {
                    screen: &screen,
                    button: 0,
                    modifiers: 0,
                    cancelled: false,
                };

                assert_eq!(screen_mouse_pressed(&host, &mut event), Flow::Cancel);
                assert!(PIN_CLICK_CONSUMED.load(Ordering::Relaxed));
                assert_eq!(
                    crate::network::pending_request_booster_highlight(),
                    Some(crate::network::RequestBoosterHighlightPayload::new(pos))
                );
                let snapshot = crate::highlights::booster_snapshot();
                let entry = snapshot
                    .iter()
                    .find(|entry| entry.dimension == dimension && entry.controller == pos)
                    .expect("destaque local de booster");
                assert_eq!(entry.positions, expected_positions);
                assert_eq!(
                    entry.expires_at,
                    5_000 + crate::network::BOOSTER_HIGHLIGHT_DURATION_MILLIS
                );

                // Sem upgrades nao ha botao de booster: nao adiciona destaque
                // nem agenda o pedido.
                crate::network::clear_pending();
                crate::highlights::remove_booster_for_test(dimension, pos);
                let plain_pos = [94, 64, 93];
                crate::highlights::remove_booster_for_test(dimension, plain_pos);
                let mut plain = ToggleTestHost::new(plain_pos, "booster_test:plain", mouse);
                plain.cursor = mouse;
                let screen = screen_view(rect, mouse);
                let mut event = ScreenMouseButtonPressedPreEvent {
                    screen: &screen,
                    button: 0,
                    modifiers: 0,
                    cancelled: false,
                };
                assert_eq!(screen_mouse_pressed(&plain, &mut event), Flow::Continue);
                assert!(!PIN_CLICK_CONSUMED.load(Ordering::Relaxed));
                assert_eq!(crate::network::pending_request_booster_highlight(), None);
                assert!(crate::highlights::booster_snapshot().iter().all(
                    |entry| !(entry.dimension == dimension && entry.controller == plain_pos)
                ));
                crate::highlights::remove_booster_for_test(dimension, plain_pos);
            },
        );
        crate::network::clear_pending();
        crate::highlights::remove_booster_for_test(dimension, pos);
    }

    #[test]
    fn screen_click_returns_none_like_java_no_menu_buttons() {
        use crate::definitions::types::GuiElementType;
        let _global = crate::network::lock_global_client_test();
        let pos = [95, 64, 93];
        let rect = [10.0f32, 20.0, 176.0, 166.0];
        with_toggle_definitions(
            vec![booster_click_definition("booster_test:click")],
            || {
                let host = ToggleTestHost::new(pos, "booster_test:click", [0.0, 0.0]);
                let layout = screen_layout_for(&host);
                let mut checked = 0;
                for element in layout
                    .elements
                    .iter()
                    .filter(|element| element.kind == GuiElementType::BoosterButton)
                {
                    let mut event = mod_api::ScreenClickEvent {
                        block: content::CONTROLLER,
                        data: &[],
                        at: [
                            rect[0] + element.x as f32 + element.width as f32 / 2.0,
                            rect[1] + element.y as f32 + element.height as f32 / 2.0,
                        ],
                        right: false,
                    };
                    assert_eq!(ControllerPart.screen_click(&host, &mut event), None);
                    event.right = true;
                    assert_eq!(ControllerPart.screen_click(&host, &mut event), None);
                    checked += 1;
                }
                assert!(checked > 0, "layout de teste tem booster");
            },
        );
    }
}
