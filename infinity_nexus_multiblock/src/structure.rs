//! Validacao, invalidacao e ciclo de vida da estrutura do multiblock
//! (NeoForge: `MultiblockStructureController`, `MultiblockTickController`,
//! `MultiblockLifecycleController`, `MultiblockPersistenceController` e
//! `MultiblockDefinitionController`).
//!
//! O mesmo nucleo de validacao roda em dois contextos:
//! - `neighbor_changed_v2` (so `LevelWriteHost`): o NBT do BE nao pode ser
//!   escrito na hora; as mudancas ficam em `Runtime::pending_nbt` /
//!   `Runtime::pending_changed` / `Runtime::pending_sync` e sao aplicadas no
//!   proximo `block_entity_tick` / `block_entity_tick_post`.
//! - `block_entity_tick` (`ServerHost` + `ModBlockEntityView`): o NBT do BE e'
//!   escrito direto em `event.entity.nbt` (resposta `Changed`), e mudancas de
//!   propriedade do bloco usam `set_block_property_with(..., 3)` para manter o
//!   BE (nunca `set_block`, que recria o BE).

use std::collections::HashSet;

use infinity_nexus_core::utils::compound_get;
use mod_api::{
    BlockEntityClientTickEvent, BlockEntityRef, BlockEntityTickPostEvent,
    BlockEntityUpdateTagEvent, ClientHost, Compound, Host, HostSide, ItemStack, LevelRandomHost,
    LevelRef, LevelWriteHost, NeighborChangedV2Event, OnChunkUnloadedEvent,
    PreRemoveSideEffectsEvent, ServerHost,
};

use crate::assembly;
use crate::client_cache;
use crate::content;
use crate::controller;
use crate::motion_controller::{CaptureContext, MotionController};
use crate::query::{BlockQuery, HostWorld, LevelWorld};
use crate::recipe_state;
use crate::saved_data;
use crate::state::{self, PendingNbt, Runtime};

const UPDATE_CLIENTS_NEIGHBORS: i32 = 3;

/// Resultado da validacao da estrutura (escritas no host aplicadas pelo
/// chamador depois de soltar o `BlockQuery`).
#[derive(Clone, Debug, Default)]
pub struct ValidationOutcome {
    pub nbt_changed: bool,
    pub configured_changed: bool,
    pub state_changed: bool,
    pub formed_state: bool,
    pub processing_changed: bool,
    pub send_block_updated: bool,
    pub set_changed: bool,
    pub capabilities_changed: bool,
    pub evicted: Vec<[i32; 3]>,
    /// `stopMotions` dentro de `invalidate` mudou o estado persistido
    /// (`MotionsActive`/`MotionEntities`): `owner.setChanged()`.
    pub motion_changed: bool,
    /// UUIDs que devem receber `requestReturn` (com host, ou stash sem host).
    pub motion_returns: Vec<u128>,
    /// Invalidacoes de capability que o Java aplica DEPOIS de escrever o
    /// estado do bloco (`formed`/`processing`): membros antigos/novos no fim
    /// de `validate()` e `previousMembers` no fim de `invalidate()`.
    pub post_state_invalidations: Vec<[i32; 3]>,
}

/// Resultado de `invalidate` (escritas no host aplicadas pelo chamador).
#[derive(Clone, Debug, Default)]
struct InvalidateOutcome {
    nbt_changed: bool,
    state_formed_changed: bool,
    processing_changed: bool,
    send_block_updated: bool,
    motion_changed: bool,
    motion_returns: Vec<u128>,
    /// `previousMembers` + controlador (fim de `invalidate()`): o chamador
    /// invalida depois de escrever `formed`/`processing`.
    invalidations: Vec<[i32; 3]>,
}

fn state_flag(query: &dyn BlockQuery, state: mod_api::BlockState, key: &str) -> bool {
    query.state_property(state, key).as_deref() == Some("true")
}

fn state_property(query: &dyn BlockQuery, state: mod_api::BlockState, key: &str) -> Option<String> {
    query.state_property(state, key)
}

/// `motionKeysFor(definition)` = `motions().keysFor(definition)`: as chaves
/// ativas das partes moveis (vazio quando inativo).
fn active_motion_keys(
    runtime: &Runtime,
    definition: &crate::definitions::types::MultiblockDefinition,
) -> HashSet<char> {
    runtime
        .motions
        .keys_for(Some(definition))
        .into_iter()
        .collect()
}

/// Diferenca dos campos persistidos da receita (9.5) entre o NBT cru e o de
/// trabalho: compara as chaves do `MultiblockRecipeController.save`, para
/// canonicalizar tambem chaves ausentes/tipos errados. O snapshot gravado e'
/// o do NBT de trabalho (ja normalizado pelo `save_to_nbt`/`reset_in_nbt`).
fn recipe_diff(raw: &Compound, working: &Compound) -> Option<recipe_state::RecipeSnapshot> {
    const KEYS: [&str; 5] = [
        recipe_state::KEY_PROGRESS,
        recipe_state::KEY_MAX_PROGRESS,
        recipe_state::KEY_RECIPE,
        recipe_state::KEY_ACTIVE_ENTITIES,
        recipe_state::KEY_UPGRADES,
    ];
    let changed = KEYS
        .iter()
        .any(|key| compound_get(raw, key) != compound_get(working, key));
    if !changed {
        return None;
    }
    // O NBT de trabalho so recebe campos de receita via `write_snapshot` /
    // `reset_in_nbt` (que sempre escrevem `Progress`).
    if compound_get(working, recipe_state::KEY_PROGRESS).is_none() {
        return None;
    }
    Some(recipe_state::read_snapshot(working, |_| true))
}

/// Diferenca dos campos persistidos entre o NBT cru e o NBT de trabalho.
fn pending_diff(raw: &Compound, working: &Compound) -> PendingNbt {
    let formed_raw = state::formed(raw);
    let formed_now = state::formed(working);
    let rotation_raw = state::rotation(raw);
    let rotation_now = state::rotation(working);
    let origin_raw = state::origin(raw);
    let origin_now = state::origin(working);
    let members_raw = state::members(raw);
    let members_now = state::members(working);
    PendingNbt {
        formed: if formed_raw != formed_now {
            Some(formed_now)
        } else {
            None
        },
        rotation: if rotation_raw != rotation_now {
            Some(rotation_now)
        } else {
            None
        },
        origin: if origin_raw != origin_now {
            Some(origin_now)
        } else {
            None
        },
        members: if members_raw != members_now {
            Some(members_now)
        } else {
            None
        },
        recipe: recipe_diff(raw, working),
        motions: {
            let raw_motions = MotionController::nbt_state(raw);
            let working_motions = MotionController::nbt_state(working);
            if raw_motions != working_motions {
                Some(working_motions)
            } else {
                None
            }
        },
    }
}

// ---------------------------------------------------------------------------
// Nucleo: validacao e invalidacao (sem escritas no host)
// ---------------------------------------------------------------------------

/// `MultiblockStructureController.validate` (nucleo). Atualiza `nbt`
/// (campos persistidos), `runtime` (upgrades/estado validado) e o saved data;
/// devolve o que o host precisa escrever (propriedade `formed`, sync etc.).
fn validate_core(
    query: &dyn BlockQuery,
    nbt: &mut Compound,
    runtime: &mut Runtime,
    pos: [i32; 3],
    state: mod_api::BlockState,
) -> ValidationOutcome {
    let mut out = ValidationOutcome::default();
    // `ensureConfigured` devolve true na primeira configuracao (BE novo ou
    // recem-carregado, receita lida do NBT) e quando a definicao mudou de fato
    // (ex.: reload do registro). O Java nao reseta a receita aqui: isso e'
    // regra de `MultiblockRecipeController.tick()`.
    out.configured_changed = state::ensure_configured(nbt, runtime, query.host(), pos);

    let Some(definition) = state::definition(nbt) else {
        if crate::definitions::registry::is_resolving() {
            // A resolucao incremental ainda nao publicou as definicoes: adia
            // a validacao para nao invalidar/desregistrar estruturas a toa.
            runtime.structure_validated = false;
            return out;
        }
        let inv = invalidate_core(query, nbt, runtime, pos, state);
        out.nbt_changed = inv.nbt_changed;
        out.state_changed = inv.state_formed_changed;
        out.formed_state = false;
        out.processing_changed = inv.processing_changed;
        out.send_block_updated = inv.send_block_updated;
        out.motion_changed = inv.motion_changed;
        out.motion_returns = inv.motion_returns;
        out.post_state_invalidations = inv.invalidations;
        out.set_changed = inv.nbt_changed || inv.motion_changed;
        runtime.structure_validated = true;
        return out;
    };

    let new_rotation = state::rotation_from_state_query(query, state);
    let ignored = active_motion_keys(runtime, definition.as_ref());
    let mut matched = definition.matches(query, pos, new_rotation, state.block(), &ignored);
    let mut new_members = if matched {
        definition.members(pos, new_rotation)
    } else {
        Vec::new()
    };

    if matched {
        let registration =
            saved_data::register_dim(query.dimension(), pos, &new_members, definition.priority);
        if !registration.accepted {
            matched = false;
            new_members = Vec::new();
        } else {
            out.evicted = registration.evicted;
        }
    }
    if !matched {
        saved_data::unregister_controller_dim(query.dimension(), pos);
    }
    // `Members` pode ter milhares de posicoes (ex.: 11137 no reactor): compara
    // sem alocar e so decodifica a lista anterior quando ela muda (para a fila
    // de invalidacao).
    let members_changed = !state::members_equal(nbt, &new_members);
    let previous_members = if members_changed {
        state::members(nbt)
    } else {
        Vec::new()
    };

    let new_origin = definition.origin(pos, new_rotation);
    let formed_before = state::formed(nbt);
    let rotation_before = state::rotation(nbt);
    let origin_before = state::origin(nbt);
    let changed = formed_before != matched;
    let mut data_changed = changed
        || rotation_before != new_rotation
        || origin_before != new_origin
        || members_changed;

    out.nbt_changed |= state::set_formed(nbt, matched);
    out.nbt_changed |= state::set_rotation(nbt, new_rotation);
    out.nbt_changed |= state::set_origin(nbt, new_origin);
    out.nbt_changed |= state::set_members(nbt, &new_members);

    let previous_counts = runtime.upgrades.counts.clone();
    state::refresh_upgrades(
        query,
        runtime,
        if matched {
            Some(definition.as_ref())
        } else {
            None
        },
        new_rotation,
        pos,
    );
    if previous_counts != runtime.upgrades.counts {
        // Java: resetRecipe(); dataChanged = true (antes das capabilities).
        let (_, recipe_changed) = recipe_state::reset_in_nbt(nbt, &mut runtime.recipe);
        out.nbt_changed |= recipe_changed;
        data_changed = true;
    }

    // O reset da receita quando `!matched` ou definicao sem receita e' feito
    // por `recipe().tick()` (`recipe_tick::tick_server`), na ordem do Java.

    // MultiblockCapabilityController.update (9.18); a invalidacao das
    // posicoes afetadas no Horizon fica na 9.19.
    let previous_capabilities = runtime.capabilities.snapshot();
    runtime.capabilities.update(
        query,
        &definition,
        new_origin,
        new_rotation,
        matched,
        &runtime.storage.resource_storages,
    );
    let capabilities_changed = runtime.capabilities.changed_from(&previous_capabilities);
    out.capabilities_changed = capabilities_changed;
    if capabilities_changed {
        // Uniao das portas/tanques antigos e novos (Java:
        // `owner.invalidateCapabilities(invalidated)`).
        let invalidated = runtime
            .capabilities
            .changed_invalidation_positions(&previous_capabilities);
        state::queue_invalidations(runtime, invalidated);
    }
    if members_changed {
        // Java: `if (membersChanged) { invalidateCapabilities(previousMembers);
        // invalidateCapabilities(newMembers); }` DEPOIS de escrever o estado
        // `formed`/`sendBlockUpdated`/`setChanged` do bloco.
        out.post_state_invalidations.extend(previous_members.iter().copied());
        out.post_state_invalidations.extend(new_members.iter().copied());
    }

    let current_formed = state_flag(query, state, "formed");
    let state_changed = current_formed != matched;
    out.state_changed = state_changed;
    out.formed_state = matched;
    out.send_block_updated = state_changed || data_changed;
    out.set_changed = data_changed;
    runtime.structure_validated = true;
    out
}

/// `MultiblockStructureController.invalidate` (nucleo).
fn invalidate_core(
    query: &dyn BlockQuery,
    nbt: &mut Compound,
    runtime: &mut Runtime,
    pos: [i32; 3],
    state: mod_api::BlockState,
) -> InvalidateOutcome {
    let mut out = InvalidateOutcome::default();
    let dimension = query.dimension();
    // previousMembers: owner.members + savedData.getMembers(pos) nao presentes;
    // o controlador entra no fim. Todas as posicoes sao invalidadas no fim do
    // `invalidate` do Java.
    let owner_members = state::members(nbt);
    let saved_members = saved_data::get_members_dim(dimension, pos);
    out.invalidations = crate::capability_controller::removal_invalidation_positions(
        &owner_members,
        &saved_members,
        pos,
    );
    saved_data::unregister_controller_dim(dimension, pos);
    out.nbt_changed |= state::set_members(nbt, &[]);
    // refreshUpgrades(null), clearCapabilityPorts, stopMotions, resetRecipe.
    runtime.upgrades = state::UpgradeRuntime::default();
    runtime.capabilities.clear();
    // stopMotions(): limpa o mapa/active e devolve as entidades (com host,
    // `requestReturn` restaura as partes; sem host, o chamador adia).
    let stopped = runtime.motions.stop(None);
    out.motion_changed = stopped.changed;
    out.motion_returns = stopped.returning;
    if stopped.changed {
        out.nbt_changed |= runtime.motions.save_to_nbt(nbt);
    }
    let (_, recipe_changed) = recipe_state::reset_in_nbt(nbt, &mut runtime.recipe);
    out.nbt_changed |= recipe_changed;

    if state::formed(nbt) {
        out.nbt_changed |= state::set_formed(nbt, false);
        out.state_formed_changed = true;
        out.send_block_updated = true;
    }
    // updateProcessingState: apos o reset a receita ativa e' None, entao
    // isProcessing() e' false e a propriedade `processing` cai para false.
    if state_flag(query, state, "processing") {
        out.processing_changed = true;
        out.send_block_updated = true;
    }
    out
}

// ---------------------------------------------------------------------------
// Caminho do tick do servidor (`block_entity_tick` / `block_entity_tick_post`)
// ---------------------------------------------------------------------------

/// `MultiblockTickController.serverTick` + persistencia pendente.
/// Retorna `true` se o NBT do BE mudou (a resposta do tick deve ser `Changed`).
pub fn server_tick(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    nbt: &mut Compound,
    runtime: &mut Runtime,
    items: &mut [Option<mod_api::ItemStack>],
    reply: &mut bool,
) {
    let dimension = host.dimension();
    // Devolucoes de motions adiadas por hooks sem `ServerHost` (9.46): este e'
    // um ponto com level/host para aplicar `requestReturn` imediatamente.
    let _ = crate::motion_entity::drain_stashed_motion_returns(host);

    // Aplica escritas de NBT adiadas pelo hook de nivel. O `sendBlockUpdated`
    // correspondente foi marcado em `pending_sync` pelo proprio hook.
    if !runtime.pending_nbt.is_empty() {
        let applied = runtime.pending_nbt.apply(nbt);
        runtime.pending_nbt = PendingNbt::default();
        if applied {
            *reply = true;
            runtime.pending_changed = false;
        }
    }

    // Fallback do backing fixo de 54 slots: itens fora do tamanho logico do
    // `MultiblockItemHandler` nao existem no Java e sao limpos antes do tick.
    if state::clear_excess_item_slots(runtime, items) {
        *reply = true;
    }

    // ensureConfigured
    if state::ensure_configured(nbt, runtime, Some(&*host), pos) {
        // definicao mudou (ex.: reload): a forma pode ter mudado.
        runtime.pending_sync = true;
    }
    // Java: `ensureConfigured()` invalida as portas antigas na hora quando o
    // level esta aberto (`invalidateCapabilityPorts`), antes do resto do tick.
    let _ = state::flush_runtime_invalidations(host, level, runtime);
    // `replaceInventory` preserva ate `min(anterior, novo)` slots; o
    // excedente e' descartado aqui, antes da receita/validacao do tick.
    if state::clear_excess_item_slots(runtime, items) {
        *reply = true;
    }
    // `MultiblockSlotController.sanitizeSlotLocks` (9.22): trava so vale para
    // slot INPUT existente cujo filtro aceita o item travado e, com item no
    // slot, casa o stack atual. Roda com o inventario do BE ja configurado;
    // `syncSlotState` marca `pending_changed`/`pending_sync` no runtime.
    if state::sanitize_slot_locks(runtime, items, &*host) {
        *reply = true;
    }
    // `MultiblockSlotController.sanitizeFluidSlots` (9.23): escolhas de tanque
    // de slots FLUID que ainda existem e chaves drenadas de slots
    // FLUID/RESOURCE que ainda contem item. Nao marca sync; o reply do tick e'
    // atualizado quando o mapa muda.
    if state::sanitize_fluid_slots(runtime, Some(&*items)) {
        *reply = true;
    }

    let game_time = level.game_time(&*host).unwrap_or(0);

    // capabilitySyncPending: reenvia a cada 5 ticks.
    if runtime.capability_sync_pending && game_time % 5 == 0 {
        runtime.capability_sync_pending = false;
        runtime.pending_sync = true;
    }

    if !assembly::is_assembling(dimension, pos)
        && (!runtime.structure_validated || game_time % 20 == 0)
    {
        validate_now(host, level, pos, nbt, runtime, reply);
    }

    // recipe().tick(): selecao/processamento/conclusao de receita (9.6).
    crate::recipe_tick::tick_server(host, level, pos, nbt, runtime, items, reply);
    // motions().tickStorage(): definicoes `storage` formadas iniciam as
    // motions e ajustam a velocidade por `fillRatio`; nao formadas param
    // (`stop` + `requestReturn`). (9.46)
    if let Some(definition) = state::definition(nbt) {
        let definition_ref = definition.as_ref();
        let fill = runtime.storage.fill_ratio(Some(definition_ref), &*items);
        let origin = state::origin(nbt);
        let rotation = state::rotation(nbt);
        let definition_id = state::definition_id(nbt);
        let formed = state::formed(nbt);
        let context = CaptureContext {
            origin,
            rotation,
            controller_pos: pos,
            definition_id: definition_id.as_deref(),
            definition: definition_ref,
        };
        let outcome = {
            let mut lifecycle = crate::motion_entity::HostMotionLifecycleHost::new(host, level);
            runtime
                .motions
                .tick_storage(&mut lifecycle, &context, formed, fill)
        };
        if outcome.changed {
            *reply = true;
        }
    }
    // Tick das entidades de motion registradas roda aqui como fallback do
    // `general_entity_tick` (nao despachado para wasm): animacao, dano,
    // retorno ao controller ausente.
    crate::motion_entity::tick_controller_motions(host, level, pos, nbt, runtime, reply);
    assembly::tick(host, level, pos, nbt, runtime, reply);

    // updateBuildingState
    let building = assembly::is_assembling(dimension, pos);
    if let Some(state_now) = level.block_state(&*host, pos) {
        let current = {
            let query = HostWorld::from_host(&*host, level);
            state_property(&query, state_now, "building")
        };
        if let Some(current) = current {
            let want = if building { "true" } else { "false" };
            if current != want {
                let _ = host.set_block_property_with(
                    pos,
                    "building",
                    want,
                    UPDATE_CLIENTS_NEIGHBORS,
                );
                runtime.pending_sync = true;
            }
        }
    }

    // updateProcessingState: `formed && activeRecipe != null` (o tick de
    // receita acima ja atualizou `runtime.recipe`).
    let processing = runtime.recipe.is_processing(state::formed(nbt));
    if let Some(state_now) = level.block_state(&*host, pos) {
        let current = {
            let query = HostWorld::from_host(&*host, level);
            state_property(&query, state_now, "processing")
        };
        if let Some(current) = current {
            let want = if processing { "true" } else { "false" };
            if current != want {
                let _ = host.set_block_property_with(
                    pos,
                    "processing",
                    want,
                    UPDATE_CLIENTS_NEIGHBORS,
                );
                runtime.pending_sync = true;
            }
        }
    }

    // `MultiblockControllerBlockEntity.serverTick`: `worldItems.serverTick()`
    // roda depois do ticker (que termina em `updateProcessingState`). O
    // snapshot devolvido vira `WorldItemSyncPayload` para os jogadores que
    // rastreiam o chunk do controlador.
    {
        let formed = state::formed(nbt);
        let processing = runtime.recipe.is_processing(formed);
        let definition = state::definition(nbt);
        let inventory_size = state::inventory_size(runtime);
        let snapshot = runtime.world_items.server_tick(
            definition.as_deref(),
            formed,
            processing,
            runtime.recipe.progress,
            runtime.recipe.max_progress,
            inventory_size,
            &*items,
        );
        if let Some(snapshot) = snapshot {
            crate::network::send_world_item_sync(host, level, pos, &snapshot);
        }
    }

    // infoStatus() para os data slots do menu: calculado depois de
    // receita/assembly/estados, com o estado final deste tick (formado,
    // inventario, upgrades, definicao) e cacheado por game time como no Java.
    crate::recipe_tick::refresh_info_status_server(
        &*host,
        level,
        pos,
        nbt,
        runtime,
        items,
    );

    // Invalidacoes de capability enfileiradas por `ensureConfigured`,
    // validacao/`invalidate` de controladores expulsos (9.19).
    let _ = state::flush_runtime_invalidations(host, level, runtime);
    let _ = state::flush_all_stashed_invalidations(host);
}

/// Bloco de validacao do `serverTick` e tambem chamado por
/// `MultiblockAssemblyController.tick` (`this.owner.validateStructure()`
/// depois de limpar o job).
pub(crate) fn validate_now(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    nbt: &mut Compound,
    runtime: &mut Runtime,
    reply: &mut bool,
) {
    let dimension = host.dimension();
    let Some(state_now) = level.block_state(&*host, pos) else {
        return;
    };
    // Java `validate()`: `ensureConfigured()` roda ANTES de qualquer
    // validacao/invalidacao de controladores expulsos; `configure` invalida as
    // portas antigas na hora (`invalidateCapabilityPorts`). Fazemos o configure
    // com o host aqui e aplicamos a fila antes de `validate_core`, mantendo a
    // ordem do Java (configure -> expulsos -> capabilities -> estado).
    let configured_changed = state::ensure_configured(nbt, runtime, Some(&*host), pos);
    let _ = state::flush_runtime_invalidations(host, level, runtime);
    let mut outcome = {
        let query = HostWorld::from_host(&*host, level);
        validate_core(&query, nbt, runtime, pos, state_now)
    };
    outcome.configured_changed |= configured_changed;
    for uuid in &outcome.motion_returns {
        crate::motion_entity::request_motion_return_host(host, level, *uuid);
    }
    if outcome.configured_changed {
        runtime.pending_sync = true;
    }
    for evicted in &outcome.evicted {
        if *evicted != pos {
            invalidate_at_tick(host, level, *evicted, dimension);
        }
    }
    // Java invalida as capabilities das portas (configure/`changedFrom`)
    // ANTES de trocar o estado `formed`/`processing` do bloco; o Horizon
    // registra a geracao no ponto de commit, entao aplicar aqui mantem a
    // ordem do Java. As invalidacoes de membros (`membersChanged`) e o
    // `invalidate()` (definicao nula) ficam para DEPOIS das escritas de estado,
    // como no Java.
    let _ = state::flush_runtime_invalidations(host, level, runtime);
    if outcome.state_changed {
        let value = if outcome.formed_state { "true" } else { "false" };
        let _ = host.set_block_property_with(pos, "formed", value, UPDATE_CLIENTS_NEIGHBORS);
    }
    if outcome.processing_changed {
        let _ = host.set_block_property_with(pos, "processing", "false", UPDATE_CLIENTS_NEIGHBORS);
    }
    if !outcome.post_state_invalidations.is_empty() {
        state::queue_invalidations(runtime, outcome.post_state_invalidations.iter().copied());
        let _ = state::flush_runtime_invalidations(host, level, runtime);
    }
    if outcome.send_block_updated {
        runtime.pending_sync = true;
    }
    if outcome.nbt_changed || outcome.set_changed || outcome.motion_changed {
        *reply = true;
    }
}

/// `invalidate()` de outro controlador durante o tick do servidor. O alvo nao
/// esta fora do mundo (so o dono do tick esta), entao o NBT e' gravado pelo
/// handle com `replace_data_quiet` (que roda `setChanged`).
fn invalidate_at_tick(
    host: &mut dyn ServerHost,
    level: LevelRef,
    target: [i32; 3],
    dimension: &str,
) {
    let Some(state) = level.block_state(&*host, target) else {
        return;
    };
    let is_controller = {
        let query = HostWorld::from_host(&*host, level);
        query.block_is(state.block(), content::CONTROLLER)
    };
    if !is_controller {
        return;
    }
    let Some(entity) = host.block_entity_identity(level, target) else {
        return;
    };
    let Some(raw) = entity.data(&*host) else {
        return;
    };
    let mut runtime = state::load(dimension, target);
    let mut working = raw.clone();
    runtime.pending_nbt.apply(&mut working);
    let outcome = {
        let query = HostWorld::from_host(&*host, level);
        invalidate_core(&query, &mut working, &mut runtime, target, state)
    };
    for uuid in &outcome.motion_returns {
        crate::motion_entity::request_motion_return_host(host, level, *uuid);
    }
    let diff = pending_diff(&raw, &working);
    if diff.is_empty() {
        runtime.pending_nbt = PendingNbt::default();
    } else {
        let payload = working.clone();
        match entity.replace_data_quiet(&mut *host, payload) {
            Ok(_) => {
                runtime.pending_nbt = PendingNbt::default();
                runtime.pending_changed = false;
            }
            Err(_) => {
                runtime.pending_nbt = diff;
                runtime.pending_sync = true;
            }
        }
    }
    if outcome.state_formed_changed {
        let _ = host.set_block_property_with(target, "formed", "false", UPDATE_CLIENTS_NEIGHBORS);
    }
    if outcome.processing_changed {
        let _ =
            host.set_block_property_with(target, "processing", "false", UPDATE_CLIENTS_NEIGHBORS);
    }
    if outcome.send_block_updated || outcome.processing_changed {
        let _ = level.send_block_updated(host, target);
    }
    if !outcome.invalidations.is_empty() {
        state::queue_invalidations(&mut runtime, outcome.invalidations.iter().copied());
    }
    let _ = state::flush_runtime_invalidations(host, level, &mut runtime);
    state::store(dimension, target, runtime);
}

/// `MultiblockStructureController.invalidate()` para um controlador que nao e'
/// o dono do tick/hook atual (ex.: quebra de bloco membro em `break_block`).
pub(crate) fn invalidate_structure_server(
    host: &mut dyn ServerHost,
    level: LevelRef,
    target: [i32; 3],
    dimension: &str,
) {
    invalidate_at_tick(host, level, target, dimension);
}

/// Hook `block_entity_tick_post`: aplica o shape atualizado e o
/// `sendBlockUpdated`/`setChanged` adiados do hook de nivel ou do tick.
///
/// Equivalencia com Java: `capabilitySyncPending` (setado por
/// `onCapabilityChanged`/`setChanged`) e' drenado em `server_tick` para
/// `pending_sync`, que aqui chama `sync_shape` + `sendBlockUpdated` (e
/// `set_changed`, se `pending_changed`). Java so chama `sendBlockUpdated`;
/// como `sync_shape` reescreve a propriedade `controller_shape` com o mesmo
/// valor e `send_block_updated` e' idempotente, o efeito observavel e' o mesmo,
/// e o shape e' reaplicado caso o bloco tenha sido alterado.
pub fn block_entity_tick_post(
    host: &mut dyn ServerHost,
    event: &mut BlockEntityTickPostEvent<'_>,
) {
    if event.block != content::CONTROLLER {
        return;
    }
    let _ = crate::motion_entity::drain_stashed_motion_returns(host);
    let dimension = host.dimension();
    let Some(pos) = event.entity.position(&*host) else {
        return;
    };
    let mut runtime = state::load(dimension, pos);
    if !runtime.pending_sync
        && !runtime.pending_changed
        && runtime.pending_invalidations.is_empty()
    {
        return;
    }
    let pending_sync = runtime.pending_sync;
    let pending_changed = runtime.pending_changed;
    runtime.pending_sync = false;
    runtime.pending_changed = false;
    if let Some(level) = host.level(dimension) {
        let _ = state::flush_runtime_invalidations(host, level, &mut runtime);
        let _ = state::flush_all_stashed_invalidations(host);
        state::store(dimension, pos, runtime);

        let data = event.entity.data(&*host);
        if let Some(data) = data {
            if pending_sync {
                controller::sync_shape(host, level, pos, event.entity, &data);
            }
            if pending_changed {
                let _ = event.entity.set_changed(host);
            }
            if pending_sync {
                let _ = level.send_block_updated(host, pos);
            }
        }
    } else {
        state::store(dimension, pos, runtime);
    }
}

// ---------------------------------------------------------------------------
// Hook de nivel (`neighbor_changed_v2`) — escritas adiadas
// ---------------------------------------------------------------------------

/// `MultiblockStructureController.onNeighborChanged` via `LevelWriteHost`.
pub fn on_neighbor_changed(level: &mut dyn LevelWriteHost, event: &mut NeighborChangedV2Event) {
    let dimension = event.dimension.key().id();
    let pos = [event.pos.x, event.pos.y, event.pos.z];
    if assembly::is_assembling(dimension, pos) {
        return;
    }
    let game_time = {
        let query = LevelWorld::from_write(&*level, dimension);
        query.game_time()
    };
    let Some(game_time) = game_time else {
        return;
    };
    let raw = {
        let query = LevelWorld::from_write(&*level, dimension);
        query.block_entity_data_at(pos)
    };
    let Some(raw) = raw else {
        return;
    };
    let mut runtime = state::load(dimension, pos);
    if runtime.last_validation_tick == game_time {
        return;
    }
    runtime.last_validation_tick = game_time;

    let mut working = raw.clone();
    runtime.pending_nbt.apply(&mut working);

    let outcome = {
        let query = LevelWorld::from_write(&*level, dimension);
        validate_core(&query, &mut working, &mut runtime, pos, event.state)
    };
    if !outcome.motion_returns.is_empty() {
        crate::motion_entity::stash_motion_returns(dimension, outcome.motion_returns.iter().copied());
    }

    for evicted in &outcome.evicted {
        if *evicted != pos {
            invalidate_deferred(level, dimension, *evicted);
        }
    }

    if outcome.state_changed {
        let value = if outcome.formed_state { "true" } else { "false" };
        let _ = level.set_block_property(pos, "formed", value, UPDATE_CLIENTS_NEIGHBORS);
    }
    if outcome.processing_changed {
        let _ = level.set_block_property(pos, "processing", "false", UPDATE_CLIENTS_NEIGHBORS);
    }
    // Sem `ServerHost` no hook: as invalidacoes pre-estado ja ficaram em
    // `runtime.pending_invalidations` via `state::configure`/validate_core;
    // as de pos-estado (membros) entram agora na mesma fila, para o proximo
    // ponto com host.
    if !outcome.post_state_invalidations.is_empty() {
        state::queue_invalidations(&mut runtime, outcome.post_state_invalidations.iter().copied());
    }

    runtime.pending_nbt = pending_diff(&raw, &working);
    if outcome.set_changed || outcome.nbt_changed || outcome.motion_changed {
        runtime.pending_changed = true;
    }
    if outcome.send_block_updated || outcome.processing_changed || outcome.configured_changed {
        runtime.pending_sync = true;
    }
    state::store(dimension, pos, runtime);
}

/// `invalidateStructure()` de um controlador expulso, ainda no hook de nivel
/// (sem escrita de NBT do BE: adia para o proximo tick do alvo).
fn invalidate_deferred(level: &mut dyn LevelWriteHost, dimension: &str, target: [i32; 3]) {
    let prepared = {
        let query = LevelWorld::from_write(&*level, dimension);
        let Some(state) = query.block_state(target) else {
            return;
        };
        if !query.block_is(state.block(), content::CONTROLLER) {
            return;
        }
        let Some(raw) = query.block_entity_data_at(target) else {
            return;
        };
        Some((state, raw))
    };
    let Some((state, raw)) = prepared else {
        return;
    };

    let mut runtime = state::load(dimension, target);
    let mut working = raw.clone();
    runtime.pending_nbt.apply(&mut working);
    let outcome = {
        let query = LevelWorld::from_write(&*level, dimension);
        invalidate_core(&query, &mut working, &mut runtime, target, state)
    };
    if !outcome.motion_returns.is_empty() {
        crate::motion_entity::stash_motion_returns(dimension, outcome.motion_returns.iter().copied());
    }
    if outcome.state_formed_changed {
        let _ = level.set_block_property(target, "formed", "false", UPDATE_CLIENTS_NEIGHBORS);
    }
    if outcome.processing_changed {
        let _ =
            level.set_block_property(target, "processing", "false", UPDATE_CLIENTS_NEIGHBORS);
    }
    if !outcome.invalidations.is_empty() {
        state::queue_invalidations(&mut runtime, outcome.invalidations.iter().copied());
    }
    runtime.pending_nbt = pending_diff(&raw, &working);
    if outcome.nbt_changed || outcome.motion_changed {
        runtime.pending_changed = true;
    }
    if outcome.send_block_updated || outcome.processing_changed || !runtime.pending_nbt.is_empty() {
        runtime.pending_sync = true;
    }
    state::store(dimension, target, runtime);
}

// ---------------------------------------------------------------------------
// Ciclo de vida / persistencia
// ---------------------------------------------------------------------------

/// `MultiblockLifecycleController.updateClientCache`: `formed && !members.empty`
/// registra no cache do cliente, senao remove.
pub fn update_client_cache(dimension: &str, pos: [i32; 3], data: &Compound) {
    let members = state::members(data);
    if state::formed(data) && !members.is_empty() {
        client_cache::track(dimension, pos, &members);
    } else {
        client_cache::remove_controller(dimension, pos);
    }
}

/// `ClientMultiblockModelData.requestRefresh`: sem
/// `requestModelDataUpdate`/`setSectionDirtyWithNeighbors` no SDK do Horizon,
/// delega para o epoch global de modelos do cliente (`client_model`).
fn request_refresh() {
    crate::client_model::request_refresh();
}

/// `block_entity_on_load` no servidor: `persistence.load` + `ensureConfigured`
/// + publicacao da forma do bloco.
pub fn on_load_server(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    entity: BlockEntityRef,
) {
    let dimension = host.dimension();
    // BE novo (ou recarregado): runtime efemero zerado.
    state::reset(dimension, pos);
    let Some(data) = entity.data(&*host) else {
        return;
    };
    let mut runtime = Runtime::default();
    // `MultiblockPersistenceController.load`: estrutura (Definition/Formed/
    // Rotation/Origin/Members), receita, motions (9E), slots (`MenuLayout`,
    // `SlotLocks`, `FluidSlotTanks`, `DrainedFluidSlots`), `PendingResources`/
    // `resources` e menuLayout do Java.
    crate::persistence::load_before_configure(&data, &mut runtime, &*host);
    // `ensureConfigured()`: configura storages e aplica pendingResources.
    let _ = state::ensure_configured(&data, &mut runtime, Some(&*host), pos);
    // `invalidateCapabilityPorts` do `ensureConfigured` roda na hora quando o
    // level esta aberto, ANTES do sanitize e de energia/fluidos (Java:
    // `ensureConfigured(); slots().sanitize(); ...energy/fluid...`).
    let _ = state::flush_runtime_invalidations(host, level, &mut runtime);
    // `slots().sanitize()` do load: precisa dos itens do BE. `BlockEntityRef::item_slot`
    // le os slots do container; quando o host nao tem backend de itens do BE
    // (ex.: `FakeHost` nos testes nativos) o sanitize fica para o proximo tick,
    // que recebe a slice `entity.items`.
    if let Some(items) = read_entity_items(&*host, entity) {
        state::sanitize_slot_locks(&mut runtime, &items, &*host);
        // `slots().sanitize()`: `sanitizeSlotLocks` seguido de `sanitizeFluidSlots`.
        state::sanitize_fluid_slots(&mut runtime, Some(&items));
    }
    // Energia/fluidos com storage configurado (ou pendentes sem storage).
    crate::persistence::load_after_configure(&data, &mut runtime, &*host);
    state::store(dimension, pos, runtime);
    controller::sync_shape(host, level, pos, entity, &data);
}

/// Le os `DEFAULT_SLOTS` slots de item do BE via `BlockEntityRef::item_slot`.
/// `None` quando o backend de itens do BE nao existe (ex.: `FakeHost`).
pub(crate) fn read_entity_items(
    host: &dyn Host,
    entity: BlockEntityRef,
) -> Option<Vec<Option<ItemStack>>> {
    let mut items = Vec::with_capacity(crate::menu::DEFAULT_SLOTS);
    for slot in 0..crate::menu::DEFAULT_SLOTS {
        match entity.item_slot(host, slot as u32) {
            Ok(stack) => items.push(stack),
            Err(_) => return None,
        }
    }
    Some(items)
}

/// `block_entity_on_load` / `block_entity_data_received` no cliente: so o
/// cache do cliente, a definicao configurada local e o refresh (renderer) —
/// nunca toca o runtime do servidor.
pub fn on_client_data(host: &dyn ClientHost, entity: BlockEntityRef, pos: [i32; 3]) {
    let dimension = host.dimension();
    if let Some(data) = entity.data(host) {
        let changed = state::ensure_configured_client(dimension, pos, &data);
        client_load_world_items(dimension, pos, &data);
        update_client_cache(dimension, pos, &data);
        if changed {
            request_refresh();
        }
    }
}

/// `MultiblockPersistenceController.load` no cliente para `worldItems().load`:
/// a carga so acontece no load/data sync do BE (nao em `client_tick`).
fn client_load_world_items(dimension: &str, pos: [i32; 3], nbt: &Compound) {
    let formed = state::formed(nbt);
    let snapshot = crate::recipe_state::read_snapshot(nbt, |_| true);
    crate::world_item_controller::client_load(
        dimension,
        pos,
        nbt,
        formed,
        snapshot.progress,
        snapshot.max_progress,
    );
}

/// `MultiblockTickController.clientTick`: no cliente so roda `ensureConfigured`.
pub fn client_tick(host: &dyn ClientHost, event: &mut BlockEntityClientTickEvent<'_>) {
    let dimension = host.dimension();
    state::ensure_configured_client(dimension, event.pos, &event.entity.nbt);
}

/// Hook `block_entity_on_load` (ambos os lados).
pub fn on_load(host: HostSide<'_>, event: &mut mod_api::BlockEntityOnLoadEvent) {
    match host {
        HostSide::Server(host) => {
            on_load_server(host, event.level, event.pos, event.entity);
        }
        HostSide::Client(host) => {
            on_client_data(host, event.entity, event.pos);
        }
    }
}

/// Hook `block_entity_data_received` (cliente): `persistence.load` -> `afterLoad`.
pub fn on_data_received(
    host: &dyn ClientHost,
    event: &mut mod_api::BlockEntityDataReceivedEvent<'_>,
) {
    let Some(pos) = event.entity.position(host) else {
        return;
    };
    let dimension = host.dimension();
    let changed = state::ensure_configured_client(dimension, pos, event.tag);
    client_load_world_items(dimension, pos, event.tag);
    update_client_cache(dimension, pos, event.tag);
    if changed {
        request_refresh();
    }
}

/// Hook `on_chunk_unloaded`: libera cache do cliente / runtime do servidor.
///
/// No servidor, antes de descartar o runtime, invalida no level as
/// capabilities das portas atuais (inclusive o controlador) e as que estavam
/// na fila do runtime. Posicoes que o Horizon recusar (ex.: o proprio chunk
/// que sai, cuja geracao de capability e' avancada pelo engine;
/// `capability_generations.rs`) sao descartadas — o runtime sera' resetado e
/// nao ha' o que tentar de novo. Isso cobre portas em chunks vizinhos ainda
/// carregados que possam ter a capability cacheada.
pub fn on_chunk_unloaded(host: HostSide<'_>, event: &mut OnChunkUnloadedEvent<'_>) {
    match host {
        HostSide::Server(host) => {
            let dimension = host.dimension();
            let pos = event.pos;
            let mut runtime = state::load(dimension, pos);
            if let Some(level) = host.level(dimension) {
                let _ = state::invalidate_runtime_for_unload(&mut runtime, pos, |target| {
                    level.invalidate_capabilities(&mut *host, target)
                });
            }
            state::clear_removed_resources(dimension, pos);
            state::reset(dimension, pos);
            assembly::reset(dimension, pos);
        }
        HostSide::Client(host) => {
            let dimension = host.dimension();
            client_cache::remove_controller(dimension, event.pos);
            state::reset_client(dimension, event.pos);
        }
    }
}

/// Hook `pre_remove_side_effects`: `stopMotions` (com as devolucoes adiadas no
/// stash, pois o hook so recebe `LevelRandomHost`) + `unregisterController` no
/// saved data + invalidacao de capabilities adiada.
///
/// Paridade Java (`MultiblockLifecycleController.preRemoveSideEffects`):
/// `previousMembers` = `owner.members` (lidos do NBT do BE no evento,
/// `event.entity.data_view().nbt()`) + `savedData.getMembers(pos)` sem
/// duplicar; `unregisterController`; `invalidateCapabilities(previousMembers)`
/// no fim (sem forcar o controlador na lista). **`[API]`**: o hook
/// `LevelRandomHost` nao carrega a dimensao nem `ServerHost`/`LevelRef`, entao
/// a invalidacao fica no stash por dimensao ate o proximo ponto com host (e,
/// quando o runtime da posicao nao existe em nenhuma dimensao, as dimensoes
/// vem do saved data).
pub fn pre_remove_side_effects(
    level: &mut dyn LevelRandomHost,
    event: &mut PreRemoveSideEffectsEvent<'_>,
) {
    if level.is_client_side() {
        return;
    }
    let pos = [event.pos.x, event.pos.y, event.pos.z];
    let owner_members = state::members(event.entity.data_view().nbt());
    assembly::reset_everywhere(pos);
    let dimensions = state::dimensions_at(pos);
    if dimensions.is_empty() {
        // Sem runtime carregado para identificar a dimensao: usa as dimensoes
        // registradas no saved data para os membros e guarda as invalidacoes
        // (serao aplicadas no proximo ponto com ServerHost).
        let registrations = saved_data::controller_members_everywhere(pos);
        for (dimension, saved_members) in registrations {
            let mut positions = owner_members.clone();
            for member in saved_members {
                if !positions.contains(&member) {
                    positions.push(member);
                }
            }
            state::stash_invalidations(&dimension, positions);
        }
        saved_data::unregister_controller_everywhere(pos);
        return;
    }
    for dimension in dimensions {
        // `preRemoveSideEffects`: `stopMotions()` primeiro; sem `ServerHost`
        // no hook, as devolucoes ficam no stash para o proximo dreno.
        let mut runtime = state::load(&dimension, pos);
        let stopped = runtime.motions.stop(None);
        if !stopped.returning.is_empty() {
            crate::motion_entity::stash_motion_returns(&dimension, stopped.returning);
        }
        // `previousMembers` = owner.members + saved data members (sem
        // duplicar), na ordem do Java.
        let mut positions = owner_members.clone();
        for member in saved_data::get_members_dim(&dimension, pos) {
            if !positions.contains(&member) {
                positions.push(member);
            }
        }
        state::stash_invalidations(&dimension, positions);
        saved_data::unregister_controller_dim(&dimension, pos);
        // No Horizon o `pre_remove_side_effects` roda antes do `block_drops`
        // no break do jogador; preserva o snapshot de recursos para o drop
        // antes de zerar o runtime.
        let resources = runtime.storage.resource_snapshot();
        state::stash_removed_resources(&dimension, pos, resources);
        state::reset(&dimension, pos);
    }
}

/// Hook `block_entity_update_tag`: `getUpdateTag = saveCustomOnly` (campos
/// persistidos do controlador + receita + slots + storage). Normaliza os
/// quatro campos da estrutura, os cinco da receita (`Progress`,
/// `MaxProgress`, `Recipe` opcional, `ActiveEntities`, `Upgrades{Threads,
/// EnergyTotal}`) e garante os quatro campos de slots (`MenuLayout`,
/// `SlotLocks`, `FluidSlotTanks`, `DrainedFluidSlots`). Como o hook nao recebe
/// `Host`/runtime, os valores de slots/storage vem do NBT ja sincronizado no
/// tick do servidor (`persistence::save_into_nbt`); `SlotLocks` com item e'
/// resolvido no tick, onde ha `Host` para o codec de `ItemStack`.
pub fn update_tag(event: &mut BlockEntityUpdateTagEvent<'_>) -> Option<Compound> {
    let source = event.entity.data_view().nbt();
    let mut tag = source.clone();
    let formed = state::formed(source);
    state::set_formed(&mut tag, formed);
    state::set_rotation(&mut tag, state::rotation(source));
    state::set_origin(&mut tag, state::origin(source));
    state::set_members(&mut tag, &state::members(source));
    let recipe = recipe_state::read_snapshot(source, |_| true);
    recipe_state::write_snapshot(&mut tag, &recipe);
    crate::persistence::canonicalize_update_tag(source, &mut tag);
    // "Server data" do Jade (9.53): `ControllerDataProvider.appendServerData`
    // anexa `formed`, `assembling` e, so montando, `progress`. Vai apenas no
    // update tag devolvido ao cliente, nunca no NBT persistido (`source`).
    let dimension = event.level.dimension_id();
    let assembling = crate::assembly::is_assembling(dimension, event.pos);
    let progress = assembling.then(|| crate::assembly::progress(dimension, event.pos));
    crate::jade::write_status(&mut tag, formed, assembling, progress);
    Some(tag)
}

#[cfg(test)]
mod tests {
    use super::*;

    use mod_api::prelude::{
        BlockEntitiesBackend, BlockEntitiesBackendMut, BlockEntitiesHost, BlockStatesBackend,
        BlockStatesHost, BlockStatesServerHost, ConfigHost, EntitiesHost, ItemsHost, KeysHost,
        LevelsBackend, LevelsBackendMut, LevelsClientBackend,
    };
    use mod_api::testing::FakeHost;
    use mod_api::{
        BlockEntityError, BlockEntityRef, BlockEntityTypeKey, BlockKey, BlockMetadata, BlockState,
        BlockStateError, BlockStateRecord, ItemKey, ModBlockEntity, Tag,
    };

    use std::collections::HashMap;

    use crate::definitions::types::MultiblockDefinition;
    use crate::recipe_state::{RecipeRuntime, RecipeSnapshot};

    fn installed_blocks() -> &'static horizon_mod_runtime::block_definitions::Blocks {
        crate::test_support::installed_blocks().expect("block definitions installed")
    }

    struct StructureBlocks {
        controller: BlockKey,
        stone_state: BlockState,
        controller_default: BlockState,
    }

    fn controller_properties(
        building: &str,
        facing: &str,
        formed: &str,
        processing: &str,
    ) -> std::collections::BTreeMap<String, String> {
        [
            ("building", building),
            ("facing", facing),
            ("formed", formed),
            ("processing", processing),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
    }

    /// Instala `minecraft:stone` e o controlador com as propriedades reais do
    /// bloco (default `facing=south,formed=false,processing=false,building=false`).
    fn install_structure_blocks() -> StructureBlocks {
        use horizon_mod_runtime::block_definitions::BlockDefinition;
        let mut input = mod_api::__private::parts_installation::InstalledInput::default();
        let names = [
            "minecraft:stone",
            "infinity_nexus_multiblock:multiblock_controller",
        ];
        for name in names {
            input
                .registry_keys
                .blocks
                .request("infinity_nexus_multiblock", name)
                .expect("request test block");
        }
        mod_api::__private::parts_installation::install(input);

        let stone_map = std::collections::BTreeMap::new();
        let mut states = Vec::new();
        let mut default_index = 0u16;
        for building in ["false", "true"] {
            for facing in ["north", "south", "west", "east"] {
                for formed in ["false", "true"] {
                    for processing in ["false", "true"] {
                        if building == "false"
                            && facing == "south"
                            && formed == "false"
                            && processing == "false"
                        {
                            default_index = states.len() as u16;
                        }
                        states.push(controller_properties(building, facing, formed, processing));
                    }
                }
            }
        }
        let definition = |name: &str| match name {
            "minecraft:stone" => {
                BlockDefinition::new(&[&stone_map], 0).map_err(|error| format!("{error:?}"))
            }
            "infinity_nexus_multiblock:multiblock_controller" => {
                let refs: Vec<&std::collections::BTreeMap<String, String>> =
                    states.iter().collect();
                BlockDefinition::new(&refs, default_index).map_err(|error| format!("{error:?}"))
            }
            other => Err(format!("unexpected test block {other}")),
        };
        mod_api::__private::resolve_block_keys(names, definition).expect("resolve test blocks");
        let stone = mod_api::__private::block_key("minecraft:stone").expect("stone key");
        let controller =
            mod_api::__private::block_key("infinity_nexus_multiblock:multiblock_controller")
                .expect("controller key");
        StructureBlocks {
            controller,
            stone_state: BlockStateRecord::new(stone, 0).into(),
            controller_default: BlockStateRecord::new(controller, default_index).into(),
        }
    }

    fn controller_state(
        facing: &str,
        formed: bool,
        processing: bool,
    ) -> BlockState {
        let blocks = installed_blocks();
        let state = installed_blocks_controller_default();
        let state = state.with(blocks, "facing", facing).expect("facing");
        let state = state
            .with(blocks, "formed", if formed { "true" } else { "false" })
            .expect("formed");
        state
            .with(blocks, "processing", if processing { "true" } else { "false" })
            .expect("processing")
    }

    fn installed_blocks_controller_default() -> BlockState {
        let state = installed_blocks().of(
            mod_api::__private::block_key("infinity_nexus_multiblock:multiblock_controller")
                .expect("controller key"),
            &[],
        );
        state.expect("controller default").into()
    }

    /// Host de teste que registra a ordem das chamadas de escrita/invalidacao
    /// (`set_block_property_with`, `replace_data_quiet`, `send_block_updated`,
    /// `invalidate_capabilities`) e serve os estados/metadata dos blocos
    /// instalados (`BlockStatesHost` + `BlockStatesBackend`).
    struct RecordingHost {
        inner: FakeHost,
        events: Vec<String>,
        states: HashMap<[i32; 3], BlockState>,
        game_time: i64,
        dimension: &'static str,
    }

    impl RecordingHost {
        fn new(inner: FakeHost) -> Self {
            Self {
                inner,
                events: Vec::new(),
                states: HashMap::new(),
                game_time: 0,
                dimension: "minecraft:overworld",
            }
        }

        fn set_state(&mut self, pos: [i32; 3], state: BlockState) {
            self.states.insert(pos, state);
        }

        fn state_at(&self, pos: [i32; 3]) -> Option<BlockState> {
            if let Some(state) = self.states.get(&pos) {
                return Some(*state);
            }
            let level = self.inner.level.level();
            LevelsBackend::level_block_state(&self.inner, level, pos)
        }

        fn apply_property(&mut self, pos: [i32; 3], key: &str, value: &str) -> bool {
            let Some(current) = self.state_at(pos) else {
                return false;
            };
            let Some(blocks) = crate::test_support::installed_blocks() else {
                return false;
            };
            match current.with(blocks, key, value) {
                Ok(next) if next != current => {
                    self.states.insert(pos, next);
                    true
                }
                _ => false,
            }
        }
    }

    impl mod_api::Host for RecordingHost {
        fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
            use mod_api::__private::game::BackendRefOf;
            Some(mod_api::BackendRef::of(self))
        }
    }

    mod_api::impl_host_areas!(
        RecordingHost,
        except(block_entities, block_states, config, entities, items, keys)
    );

    impl BlockEntitiesHost for RecordingHost {
        fn block_entity(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockEntityRef> {
            BlockEntitiesHost::block_entity(&self.inner, level, pos)
        }

        fn block_entity_identity(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockEntityRef> {
            BlockEntitiesHost::block_entity(&self.inner, level, pos)
        }
    }

    impl BlockStatesHost for RecordingHost {
        fn fluid_key(&self, id: &str) -> Option<mod_api::FluidKey> {
            BlockStatesHost::fluid_key(&self.inner, id)
        }

        fn block_state_id(&self, name: &str) -> Option<BlockState> {
            let blocks = crate::test_support::installed_blocks()?;
            let (block_name, properties) = match name.split_once('[') {
                Some((block, rest)) => (block, Some(rest.strip_suffix(']')?)),
                None => (name, None),
            };
            let block = mod_api::__private::block_key(block_name)?;
            let mut constraints = Vec::new();
            if let Some(properties) = properties {
                for pair in properties.split(',') {
                    if pair.is_empty() {
                        continue;
                    }
                    let (key, value) = pair.split_once('=')?;
                    constraints.push(mod_api::StateConstraint::new(key, value));
                }
            }
            BlockState::of(blocks, block, &constraints).ok()
        }

        fn block_state_string(&self, state: BlockState) -> Option<String> {
            let blocks = crate::test_support::installed_blocks()?;
            let name = blocks.name(state.block()).ok()?;
            let mut out = name.to_string();
            let mut properties = Vec::new();
            blocks
                .visit_properties((&state).into(), &mut |key, value| {
                    properties.push((key.to_string(), value.to_string()));
                })
                .ok()?;
            if !properties.is_empty() {
                out.push('[');
                for (index, (key, value)) in properties.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(key);
                    out.push('=');
                    out.push_str(value);
                }
                out.push(']');
            }
            Some(out)
        }

        fn block_state_default(&self, block: BlockKey) -> Option<BlockState> {
            let blocks = crate::test_support::installed_blocks()?;
            blocks.of(block, &[]).ok().map(Into::into)
        }
    }

    impl ConfigHost for RecordingHost {
        fn dimension(&self) -> &'static str {
            self.dimension
        }
    }

    impl EntitiesHost for RecordingHost {
        fn level(&self, dimension: &str) -> Option<LevelRef> {
            EntitiesHost::level(&self.inner, dimension)
        }
    }

    impl ItemsHost for RecordingHost {
        fn item_key(&self, id: &mod_api::Identifier) -> Option<ItemKey> {
            ItemsHost::item_key(&self.inner, id)
        }

        fn item_default_component(&self, item: ItemKey, component: &str) -> Option<Tag> {
            ItemsHost::item_default_component(&self.inner, item, component)
        }

        fn max_stack_size(&self, item: ItemKey) -> Option<u32> {
            ItemsHost::max_stack_size(&self.inner, item)
        }

        fn max_damage(&self, item: ItemKey) -> Option<u32> {
            ItemsHost::max_damage(&self.inner, item)
        }
    }

    impl KeysHost for RecordingHost {
        fn block_key(&self, id: &str) -> Option<BlockKey> {
            mod_api::__private::block_key(id)
        }
    }

    impl mod_api::ServerHost for RecordingHost {
        fn backend_mut(&mut self) -> Option<mod_api::BackendMutRef<'_>> {
            use mod_api::__private::game::BackendMutRefOf;
            Some(mod_api::BackendMutRef::of(self))
        }
    }

    mod_api::impl_server_host_areas!(RecordingHost, except(block_states));

    impl BlockStatesServerHost for RecordingHost {
        fn set_block_property(&mut self, pos: [i32; 3], key: &str, value: &str) -> bool {
            self.events
                .push(format!("property:{pos:?}:{key}={value}"));
            self.apply_property(pos, key, value)
        }

        fn set_block_property_with(
            &mut self,
            pos: [i32; 3],
            key: &str,
            value: &str,
            flags: i32,
        ) -> bool {
            self.events
                .push(format!("property:{pos:?}:{key}={value}:{flags}"));
            self.apply_property(pos, key, value)
        }
    }

    impl mod_api::Backend for RecordingHost {}
    mod_api::impl_backend_areas!(RecordingHost, except(block_entities, block_states, levels));
    impl LevelsClientBackend for RecordingHost {}

    impl BlockStatesBackend for RecordingHost {
        fn block_metadata_name(&self, block: BlockKey) -> Result<&str, BlockStateError> {
            let blocks =
                crate::test_support::installed_blocks().ok_or(BlockStateError::Unavailable)?;
            blocks.name(block)
        }

        fn block_metadata_property(
            &self,
            state: BlockStateRecord,
            name: &str,
        ) -> Result<Option<&str>, BlockStateError> {
            let blocks =
                crate::test_support::installed_blocks().ok_or(BlockStateError::Unavailable)?;
            blocks.property(state, name)
        }

        fn block_metadata_visit_properties(
            &self,
            state: BlockStateRecord,
            visit: &mut dyn FnMut(&str, &str),
        ) -> Result<(), BlockStateError> {
            let blocks =
                crate::test_support::installed_blocks().ok_or(BlockStateError::Unavailable)?;
            blocks.visit_properties(state, visit)
        }

        fn block_metadata_with(
            &self,
            state: BlockStateRecord,
            name: &str,
            value: &str,
        ) -> Result<BlockStateRecord, BlockStateError> {
            let blocks =
                crate::test_support::installed_blocks().ok_or(BlockStateError::Unavailable)?;
            blocks.with(state, name, value)
        }

        fn block_metadata_of(
            &self,
            block: BlockKey,
            properties: &[mod_api::StateConstraint],
        ) -> Result<BlockStateRecord, BlockStateError> {
            let blocks =
                crate::test_support::installed_blocks().ok_or(BlockStateError::Unavailable)?;
            blocks.of(block, properties)
        }

        fn block_state_replaceable(&self, _state: BlockState) -> Option<bool> {
            Some(false)
        }

        fn block_state_is_air(&self, state: BlockState) -> Option<bool> {
            let blocks = crate::test_support::installed_blocks()?;
            Some(blocks.name(state.block()).ok()? == "minecraft:air")
        }

        fn block_state_rotated(
            &self,
            state: BlockState,
            _pos: [i32; 3],
            _rotation: mod_api::StructureRotation,
        ) -> Option<BlockState> {
            Some(state)
        }
    }

    impl BlockEntitiesBackend for RecordingHost {
        fn block_entity_kind(&self, entity: BlockEntityRef) -> Option<BlockEntityTypeKey> {
            BlockEntitiesBackend::block_entity_kind(&self.inner, entity)
        }

        fn block_entity_data(&self, entity: BlockEntityRef) -> Option<Compound> {
            BlockEntitiesBackend::block_entity_data(&self.inner, entity)
        }
    }

    impl LevelsBackend for RecordingHost {
        fn level_in_place(&self, _level: LevelRef) -> bool {
            true
        }

        fn level_block(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockKey> {
            self.states
                .get(&pos)
                .map(|state| state.block())
                .or_else(|| LevelsBackend::level_block(&self.inner, level, pos))
        }

        fn level_block_state(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockState> {
            self.states
                .get(&pos)
                .copied()
                .or_else(|| LevelsBackend::level_block_state(&self.inner, level, pos))
        }

        fn level_block_property(
            &self,
            level: LevelRef,
            pos: [i32; 3],
            key: &str,
        ) -> Option<String> {
            let state = self
                .states
                .get(&pos)
                .copied()
                .or_else(|| LevelsBackend::level_block_state(&self.inner, level, pos))?;
            let blocks = crate::test_support::installed_blocks()?;
            state
                .property(blocks, key)
                .ok()
                .flatten()
                .map(str::to_string)
        }

        fn level_is_loaded(&self, _level: LevelRef, _pos: [i32; 3]) -> bool {
            true
        }

        fn level_game_time(&self, _level: LevelRef) -> Option<i64> {
            Some(self.game_time)
        }

        fn level_random(&self, _level: LevelRef) -> Option<mod_api::LegacyRandom> {
            Some(mod_api::LegacyRandom::new(0))
        }
    }

    impl mod_api::BackendMut for RecordingHost {}
    mod_api::impl_backend_mut_areas!(RecordingHost, except(block_entities, levels));

    impl BlockEntitiesBackendMut for RecordingHost {
        fn block_entity_merge_data(
            &mut self,
            entity: BlockEntityRef,
            data: Compound,
        ) -> Result<bool, BlockEntityError> {
            let pos = mod_api::__private::game::Fields::fields(&entity).position;
            self.events.push(format!("data_merge:{pos:?}"));
            BlockEntitiesBackendMut::block_entity_merge_data(&mut self.inner, entity, data)
        }

        fn block_entity_replace_data(
            &mut self,
            entity: BlockEntityRef,
            data: Compound,
        ) -> Result<bool, BlockEntityError> {
            let pos = mod_api::__private::game::Fields::fields(&entity).position;
            self.events.push(format!("data_replace:{pos:?}"));
            BlockEntitiesBackendMut::block_entity_replace_data(&mut self.inner, entity, data)
        }

        fn block_entity_merge_data_quiet(
            &mut self,
            entity: BlockEntityRef,
            data: Compound,
        ) -> Result<bool, BlockEntityError> {
            let pos = mod_api::__private::game::Fields::fields(&entity).position;
            self.events.push(format!("data_merge_quiet:{pos:?}"));
            BlockEntitiesBackendMut::block_entity_merge_data_quiet(&mut self.inner, entity, data)
        }

        fn block_entity_replace_data_quiet(
            &mut self,
            entity: BlockEntityRef,
            data: Compound,
        ) -> Result<bool, BlockEntityError> {
            let pos = mod_api::__private::game::Fields::fields(&entity).position;
            self.events.push(format!("data_replace_quiet:{pos:?}"));
            BlockEntitiesBackendMut::block_entity_replace_data_quiet(
                &mut self.inner,
                entity,
                data,
            )
        }
    }

    impl LevelsBackendMut for RecordingHost {
        fn level_invalidate_capabilities(&mut self, _level: LevelRef, pos: [i32; 3]) -> bool {
            self.events
                .push(format!("invalidate_capabilities:{pos:?}"));
            true
        }

        fn level_send_block_updated(&mut self, _level: LevelRef, pos: [i32; 3]) -> bool {
            self.events.push(format!("send_block_updated:{pos:?}"));
            true
        }

        fn level_set_random(&mut self, _level: LevelRef, _random: mod_api::LegacyRandom) -> bool {
            true
        }
    }

    fn structure_definition(id: &str) -> MultiblockDefinition {
        use crate::definitions::types::{
            BlockMatcher, CapabilityPorts, EnergyCapability, MatcherKind, MultiblockModel,
            MultiblockPattern, MultiblockShape, MultiblockSounds, MultiblockTextures,
            MultiblockType, PatternCell, PortSelector,
        };
        let cells = [('A', 0), ('i', 1), ('e', 2)]
            .into_iter()
            .map(|(symbol, x)| PatternCell {
                x,
                y: 0,
                z: 0,
                symbol,
                matcher: (symbol != 'A').then(|| BlockMatcher {
                    kind: MatcherKind::Block {
                        block_id: "minecraft:stone".to_string(),
                    },
                }),
                anchor: symbol == 'A',
            })
            .collect();
        MultiblockDefinition {
            id: id.to_string(),
            schema_version: 1,
            mtype: MultiblockType::Recipe,
            priority: 0,
            tier: 0,
            pattern: MultiblockPattern {
                cells,
                upgrade_cells: Vec::new(),
                anchor_offset: [0, 0, 0],
                anchor: 'A',
                upgrade_key: None,
                size_x: 3,
                size_y: 1,
                size_z: 1,
            },
            upgrades: Vec::new(),
            motions: Vec::new(),
            world_items: Vec::new(),
            inventory_rows: 1,
            item_slots: Vec::new(),
            energy: Some(EnergyCapability {
                id: "infinity_nexus_multiblock:energy".to_string(),
                capacity: 1000,
                max_receive: 100,
                max_extract: 100,
            }),
            fluid_tanks: Vec::new(),
            gui: None,
            sounds: MultiblockSounds::default(),
            textures: MultiblockTextures::default(),
            model: MultiblockModel::default(),
            shape: MultiblockShape::default(),
            capability_ports: CapabilityPorts {
                item: Some(vec![PortSelector::Symbol('i')]),
                energy: Some(vec![PortSelector::Symbol('e')]),
                fluid: Some(Vec::new()),
                resources: std::collections::BTreeMap::new(),
            },
            resource_configs: std::collections::BTreeMap::new(),
            resource_tanks: std::collections::BTreeMap::new(),
            recipe: None,
        }
    }

    fn with_structure_definitions<R>(
        definitions: Vec<MultiblockDefinition>,
        f: impl FnOnce() -> R,
    ) -> R {
        let _guard = state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let original = crate::definitions::registry::all()
            .into_iter()
            .map(|definition| (definition.id.clone(), (*definition).clone()))
            .collect::<std::collections::BTreeMap<_, _>>();
        let replaced = definitions
            .into_iter()
            .map(|definition| (definition.id.clone(), definition))
            .collect::<std::collections::BTreeMap<_, _>>();
        crate::definitions::registry::replace_all(replaced);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        crate::definitions::registry::replace_all(original);
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// Um `BlockState` real sem host: instala as tabelas de teste com o bloco
    /// pedido e resolve o `BlockKey` (o vocab de dependencia nao tem `cfg(test)`,
    /// entao `host.block_state_id` fica indisponivel na fase Packages).
    fn test_block_state() -> mod_api::BlockState {
        use horizon_mod_runtime::block_definitions::BlockDefinition;
        let mut input = mod_api::__private::parts_installation::InstalledInput::default();
        input
            .registry_keys
            .blocks
            .request("infinity_nexus_multiblock", "minecraft:stone")
            .expect("request test block");
        mod_api::__private::parts_installation::install(input);
        let definition = |_: &str| {
            BlockDefinition::new(&[&Default::default()], 0)
                .map_err(|error| format!("{error:?}"))
        };
        mod_api::__private::resolve_block_keys(["minecraft:stone"], definition)
            .expect("resolve test block");
        let block = mod_api::__private::block_key("minecraft:stone").expect("stone key");
        mod_api::BlockStateRecord::new(block, 0).into()
    }

    struct TestQuery {
        dimension: String,
        state: mod_api::BlockState,
        formed_property: bool,
        processing_property: bool,
    }

    impl TestQuery {
        fn new(formed_property: bool, processing_property: bool) -> Self {
            Self {
                dimension: "minecraft:overworld".to_string(),
                state: test_block_state(),
                formed_property,
                processing_property,
            }
        }
    }

    impl BlockQuery for TestQuery {
        fn block_state(&self, _pos: [i32; 3]) -> Option<mod_api::BlockState> {
            Some(self.state)
        }

        fn block_state_id(&self, _name: &str) -> Option<mod_api::BlockState> {
            Some(self.state)
        }

        fn block_state_default(&self, _block: mod_api::BlockKey) -> Option<mod_api::BlockState> {
            Some(self.state)
        }

        fn block_in_tag(&self, _block: mod_api::BlockKey, _tag: &str) -> Option<bool> {
            Some(false)
        }

        fn block_name(&self, _block: mod_api::BlockKey) -> Option<String> {
            None
        }

        fn state_property(&self, _state: mod_api::BlockState, key: &str) -> Option<String> {
            match key {
                "formed" => Some(self.formed_property.to_string()),
                "processing" => Some(self.processing_property.to_string()),
                _ => None,
            }
        }

        fn state_with_property(
            &self,
            state: mod_api::BlockState,
            _key: &str,
            _value: &str,
        ) -> Option<mod_api::BlockState> {
            Some(state)
        }

        fn rotated(
            &self,
            state: mod_api::BlockState,
            _pos: [i32; 3],
            _rotation: mod_api::StructureRotation,
        ) -> Option<mod_api::BlockState> {
            Some(state)
        }

        fn replaceable(&self, _state: mod_api::BlockState) -> Option<bool> {
            Some(false)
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
            &self.dimension
        }
    }

    fn active_recipe_runtime() -> RecipeRuntime {
        let value = mod_api::serde_json::json!({
            "type": "infinity_nexus_multiblock:multiblock",
            "definition": "infinity_nexus_multiblock:test_definition",
            "time": 40,
            "inputs": [
                { "type": "entity", "id": "minecraft:pig", "count": 1 }
            ],
            "outputs": [
                { "type": "entity", "id": "minecraft:cow", "count": 1 }
            ]
        });
        let recipe =
            crate::recipes::parse_recipe("infinity_nexus_multiblock:test_recipe", &value)
                .expect("valid recipe");
        RecipeRuntime {
            progress: 17,
            max_progress: 40,
            active_recipe_id: Some("infinity_nexus_multiblock:test_recipe".to_string()),
            active_recipe: Some(std::sync::Arc::new(recipe)),
            active_threads: 3,
            active_energy_total: 900,
            active_entity_types: vec![
                "minecraft:pig".to_string(),
                "minecraft:cow".to_string(),
            ],
            area_entity_counts: Vec::new(),
            last_area_entity_scan: crate::recipe_state::INITIAL_AREA_ENTITY_SCAN,
            cached_info_status: [0, 0, 0],
            last_info_status_game_time: -1,
        }
    }

    fn assert_recipe_cleared(nbt: &Compound) {
        assert_eq!(
            recipe_state::read_snapshot(nbt, |_| true),
            RecipeSnapshot::default()
        );
        assert_eq!(compound_get(nbt, recipe_state::KEY_PROGRESS), Some(&Tag::Int(0)));
        assert_eq!(
            compound_get(nbt, recipe_state::KEY_MAX_PROGRESS),
            Some(&Tag::Int(0))
        );
        assert!(compound_get(nbt, recipe_state::KEY_RECIPE).is_none());
        assert_eq!(
            compound_get(nbt, recipe_state::KEY_ACTIVE_ENTITIES),
            Some(&Tag::List(Vec::new()))
        );
    }

    #[test]
    fn invalidate_core_resets_recipe_fields_in_nbt_and_runtime() {
        let query = TestQuery::new(true, true);
        let mut runtime = Runtime::default();
        runtime.recipe = active_recipe_runtime();
        let mut nbt = Compound::new();
        state::set_formed(&mut nbt, true);
        state::set_members(&mut nbt, &[[1, 2, 3]]);
        recipe_state::save_to_nbt(&mut nbt, &runtime.recipe);

        let outcome =
            invalidate_core(&query, &mut nbt, &mut runtime, [0, 64, 0], query.state);

        assert!(outcome.nbt_changed);
        assert!(outcome.state_formed_changed);
        assert!(outcome.processing_changed);
        assert!(outcome.send_block_updated);
        assert!(!state::formed(&nbt));
        assert!(state::members(&nbt).is_empty());
        assert_recipe_cleared(&nbt);
        assert_eq!(runtime.recipe, RecipeRuntime::default());
        assert!(runtime.upgrades.counts.is_empty());
    }

    #[test]
    fn invalidate_core_without_active_recipe_is_quiet_on_processing() {
        // NBT ja canonicalizado e receita zerada: so a estrutura muda.
        let query = TestQuery::new(true, false);
        let mut runtime = Runtime::default();
        runtime.recipe.active_threads = 4;
        runtime.recipe.active_energy_total = 99;
        let mut nbt = Compound::new();
        state::set_formed(&mut nbt, true);
        recipe_state::save_to_nbt(&mut nbt, &runtime.recipe);

        let outcome =
            invalidate_core(&query, &mut nbt, &mut runtime, [0, 64, 0], query.state);

        // reset() do Java e' no-op com threads/energia sozinhos (quirk), e o
        // save preserva os valores; processing nunca esteve true.
        assert!(!outcome.processing_changed);
        assert!(outcome.state_formed_changed);
        assert_eq!(runtime.recipe.active_threads, 4);
        assert_eq!(runtime.recipe.active_energy_total, 99);
        assert_eq!(
            recipe_state::read_snapshot(&nbt, |_| true).active_threads,
            4
        );
    }

    #[test]
    fn validate_without_definition_invalidates_and_resets_recipe() {
        let query = TestQuery::new(true, false);
        let mut runtime = Runtime::default();
        runtime.recipe = active_recipe_runtime();
        let mut nbt = Compound::new();
        state::set_formed(&mut nbt, true);
        recipe_state::save_to_nbt(&mut nbt, &runtime.recipe);

        let outcome = validate_core(&query, &mut nbt, &mut runtime, [0, 64, 0], query.state);

        assert!(outcome.nbt_changed);
        assert!(outcome.state_changed);
        assert!(!outcome.formed_state);
        assert!(outcome.set_changed);
        assert!(runtime.structure_validated);
        assert_recipe_cleared(&nbt);
        assert_eq!(runtime.recipe, RecipeRuntime::default());
    }

    #[test]
    fn pending_diff_detects_recipe_reset_and_canonicalization() {
        let raw = {
            let mut nbt = Compound::new();
            state::set_formed(&mut nbt, true);
            let recipe = active_recipe_runtime();
            recipe_state::save_to_nbt(&mut nbt, &recipe);
            // Simula NBT antigo com tipos divergentes.
            nbt.insert(recipe_state::KEY_PROGRESS.into(), Tag::Short(17));
            nbt.insert(
                recipe_state::KEY_UPGRADES.into(),
                Tag::compound([
                    (recipe_state::KEY_THREADS, Tag::Int(3)),
                    (recipe_state::KEY_ENERGY_TOTAL, Tag::Long(900)),
                    ("extra", Tag::Int(1)),
                ]),
            );
            nbt
        };
        let mut working = raw.clone();
        let mut runtime = Runtime::default();
        runtime.recipe = active_recipe_runtime();
        let (reset_occurred, _) = recipe_state::reset_in_nbt(&mut working, &mut runtime.recipe);
        assert!(reset_occurred);

        let diff = pending_diff(&raw, &working);
        assert!(diff.formed.is_none());
        assert_eq!(diff.recipe, Some(RecipeSnapshot::default()));
        let mut applied = raw.clone();
        assert!(diff.apply(&mut applied));
        assert_recipe_cleared(&applied);
        assert!(pending_diff(&applied, &working).is_empty());
        assert!(pending_diff(&raw, &raw).is_empty());
    }

    #[test]
    fn invalidate_core_stops_motions_and_reports_returning_entities() {
        let query = TestQuery::new(true, false);
        let mut runtime = Runtime::default();
        runtime.motions.set_active(true, None);
        runtime.motions.track_entity("arm", 77);
        runtime.motions.track_entity("lift", 88);
        let mut nbt = Compound::new();
        state::set_formed(&mut nbt, true);
        assert!(runtime.motions.save_to_nbt(&mut nbt));

        let outcome =
            invalidate_core(&query, &mut nbt, &mut runtime, [0, 64, 0], query.state);
        assert!(outcome.motion_changed);
        assert_eq!(outcome.motion_returns, vec![77, 88]);
        assert_eq!(
            MotionController::nbt_state(&nbt),
            crate::motion_controller::MotionNbtState::default()
        );
        assert!(runtime.motions.motion_entities().is_empty());
        assert!(!runtime.motions.is_active());

        // Ja sem motions: nao reporta mudanca nem devolucoes.
        let second =
            invalidate_core(&query, &mut nbt, &mut runtime, [0, 64, 0], query.state);
        assert!(!second.motion_changed);
        assert!(second.motion_returns.is_empty());
    }

    #[test]
    fn pending_diff_detects_motion_state_changes() {
        let mut runtime = Runtime::default();
        runtime.motions.set_active(true, None);
        runtime.motions.track_entity("arm", 55);
        let raw = Compound::new();
        let mut working = Compound::new();
        assert!(runtime.motions.save_to_nbt(&mut working));

        let diff = pending_diff(&raw, &working);
        let state = MotionController::nbt_state(&working);
        assert_eq!(diff.motions, Some(state));
        assert!(pending_diff(&working, &working).is_empty());

        let mut applied = raw.clone();
        assert!(diff.apply(&mut applied));
        assert_eq!(MotionController::nbt_state(&applied), MotionController::nbt_state(&working));
        assert!(pending_diff(&applied, &working).is_empty());
    }

    #[test]
    fn pending_diff_ignores_nbt_without_any_recipe_write() {
        let raw = Compound::new();
        assert!(pending_diff(&raw, &raw).is_empty());

        let mut only_structure = Compound::new();
        state::set_formed(&mut only_structure, true);
        let mut working = only_structure.clone();
        state::set_origin(&mut working, [1, 2, 3]);
        let diff = pending_diff(&only_structure, &working);
        assert!(diff.recipe.is_none());
        assert_eq!(diff.origin, Some([1, 2, 3]));
    }

    #[test]
    fn update_tag_normalizes_recipe_fields_and_strips_stale_recipe() {
        let host = FakeHost::new();
        let level = host.level("minecraft:overworld").expect("fake level");
        let mut source = Compound::new();
        state::set_formed(&mut source, true);
        state::set_rotation(&mut source, mod_api::StructureRotation::Clockwise90);
        state::set_origin(&mut source, [4, 5, 6]);
        state::set_members(&mut source, &[[4, 5, 6]]);
        // Receita com chaves ausentes, tipos errados, Recipe invalido e
        // Upgrades com campo extra.
        source.insert(recipe_state::KEY_PROGRESS.into(), Tag::Short(12));
        source.insert(recipe_state::KEY_RECIPE.into(), Tag::String("Bad Id".into()));
        source.insert(
            recipe_state::KEY_UPGRADES.into(),
            Tag::compound([
                (recipe_state::KEY_THREADS, Tag::Int(500)),
                ("extra", Tag::Int(1)),
            ]),
        );
        let mut entity = ModBlockEntity::new(
            "infinity_nexus_multiblock:multiblock_controller".to_string(),
            Default::default(),
        );
        entity.nbt = source;
        let mut event = BlockEntityUpdateTagEvent {
            pos: [0, 64, 0],
            level,
            entity: &entity,
        };

        let tag = update_tag(&mut event).expect("update tag");

        assert_eq!(compound_get(&tag, recipe_state::KEY_PROGRESS), Some(&Tag::Int(12)));
        assert_eq!(
            compound_get(&tag, recipe_state::KEY_MAX_PROGRESS),
            Some(&Tag::Int(0))
        );
        assert!(compound_get(&tag, recipe_state::KEY_RECIPE).is_none());
        assert_eq!(
            compound_get(&tag, recipe_state::KEY_ACTIVE_ENTITIES),
            Some(&Tag::List(Vec::new()))
        );
        match compound_get(&tag, recipe_state::KEY_UPGRADES) {
            Some(Tag::Compound(upgrades)) => {
                assert_eq!(upgrades.len(), 2);
                assert_eq!(
                    compound_get(upgrades, recipe_state::KEY_THREADS),
                    Some(&Tag::Int(crate::definitions::types::upgrade_math::MAX_THREADS))
                );
                assert_eq!(
                    compound_get(upgrades, recipe_state::KEY_ENERGY_TOTAL),
                    Some(&Tag::Long(0))
                );
            }
            other => panic!("expected Upgrades compound, got {other:?}"),
        }
        // Estrutura normalizada tambem presente.
        assert!(state::formed(&tag));
        assert_eq!(state::origin(&tag), [4, 5, 6]);
        assert_eq!(state::members(&tag), vec![[4, 5, 6]]);
    }

    #[test]
    fn update_tag_writes_valid_recipe_and_entity_list() {
        let host = FakeHost::new();
        let level = host.level("minecraft:overworld").expect("fake level");
        let runtime = active_recipe_runtime();
        let mut source = Compound::new();
        recipe_state::save_to_nbt(&mut source, &runtime);
        let mut entity = ModBlockEntity::new(
            "infinity_nexus_multiblock:multiblock_controller".to_string(),
            Default::default(),
        );
        entity.nbt = source;
        let mut event = BlockEntityUpdateTagEvent {
            pos: [0, 64, 0],
            level,
            entity: &entity,
        };

        let tag = update_tag(&mut event).expect("update tag");
        assert_eq!(
            recipe_state::read_snapshot(&tag, |_| true),
            runtime.snapshot()
        );
    }

    #[test]
    fn update_tag_feeds_menu_progress_data_and_client_active_entities() {
        let host = FakeHost::new();
        let level = host.level("minecraft:overworld").expect("fake level");
        let runtime = active_recipe_runtime();
        let mut source = Compound::new();
        recipe_state::save_to_nbt(&mut source, &runtime);
        let mut entity = ModBlockEntity::new(
            "infinity_nexus_multiblock:multiblock_controller".to_string(),
            Default::default(),
        );
        entity.nbt = source;
        let mut event = BlockEntityUpdateTagEvent {
            pos: [0, 64, 0],
            level,
            entity: &entity,
        };
        let tag = update_tag(&mut event).expect("update tag");

        // O BE do cliente carrega o NBT sincronizado (`load`) e o tick do
        // servidor publica progresso/maximo nos data slots do menu.
        let client_runtime = Runtime {
            recipe: recipe_state::load_from_nbt(&tag, |_| true),
            ..Runtime::default()
        };
        let values = crate::menu::server_data(&client_runtime, None);
        assert_eq!(values[crate::menu::DATA_PROGRESS], 17);
        assert_eq!(values[crate::menu::DATA_MAX_PROGRESS], 40);

        // `ActiveEntities` do update tag e' o que o cliente le para
        // `activeEntityTypes()`, filtrando ids que nao existem no registro.
        let entities =
            crate::entity_scan::client_active_entity_types_from_nbt(&tag, |id| {
                id == "minecraft:pig" || id == "minecraft:cow"
            });
        assert_eq!(
            entities,
            vec!["minecraft:pig".to_string(), "minecraft:cow".to_string()]
        );
        let filtered = crate::entity_scan::client_active_entity_types_from_nbt(
            &tag,
            |id| id == "minecraft:pig",
        );
        assert_eq!(filtered, vec!["minecraft:pig".to_string()]);
    }

    #[test]
    fn update_tag_adds_jade_status_without_persisting_it() {
        let host = FakeHost::new();
        let level = host.level("minecraft:overworld").expect("fake level");
        let mut source = Compound::new();
        state::set_formed(&mut source, true);
        let mut entity = ModBlockEntity::new(
            "infinity_nexus_multiblock:multiblock_controller".to_string(),
            Default::default(),
        );
        entity.nbt = source.clone();
        let mut event = BlockEntityUpdateTagEvent {
            pos: [0, 64, 0],
            level,
            entity: &entity,
        };

        let tag = update_tag(&mut event).expect("update tag");
        assert_eq!(
            compound_get(&tag, crate::jade::KEY_FORMED),
            Some(&Tag::Byte(1))
        );
        assert_eq!(
            compound_get(&tag, crate::jade::KEY_ASSEMBLING),
            Some(&Tag::Byte(0))
        );
        assert!(compound_get(&tag, crate::jade::KEY_PROGRESS).is_none());
        let status = crate::jade::status_from_data(&tag).expect("jade status");
        assert_eq!(
            status,
            crate::jade::JadeStatus {
                formed: true,
                assembling: false,
                progress: 0.0
            }
        );
        // As chaves do Jade sao so do update tag do cliente, nao do NBT salvo.
        assert!(compound_get(&source, crate::jade::KEY_FORMED).is_none());
        assert!(compound_get(&source, crate::jade::KEY_ASSEMBLING).is_none());
        assert!(compound_get(&source, crate::jade::KEY_PROGRESS).is_none());
        assert!(compound_get(&entity.nbt, crate::jade::KEY_ASSEMBLING).is_none());
    }

    #[test]
    fn update_tag_publishes_assembly_progress_for_jade() {
        let _guard = state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let host = FakeHost::new();
        let level = host.level("minecraft:overworld").expect("fake level");
        let pos = [9123, 64, 9123];
        let mut source = Compound::new();
        state::set_formed(&mut source, false);
        let mut entity = ModBlockEntity::new(
            "infinity_nexus_multiblock:multiblock_controller".to_string(),
            Default::default(),
        );
        entity.nbt = source;
        let mut event = BlockEntityUpdateTagEvent {
            pos,
            level,
            entity: &entity,
        };

        crate::assembly::test_insert_job_with_progress("minecraft:overworld", pos, 0.5);
        let tag = update_tag(&mut event).expect("update tag");
        assert_eq!(
            compound_get(&tag, crate::jade::KEY_FORMED),
            Some(&Tag::Byte(0))
        );
        assert_eq!(
            compound_get(&tag, crate::jade::KEY_ASSEMBLING),
            Some(&Tag::Byte(1))
        );
        assert_eq!(
            compound_get(&tag, crate::jade::KEY_PROGRESS),
            Some(&Tag::Float(0.5f32.to_bits()))
        );
        let status = crate::jade::status_from_data(&tag).expect("jade status");
        assert_eq!(
            status,
            crate::jade::JadeStatus {
                formed: false,
                assembling: true,
                progress: 0.5
            }
        );

        // Sem job: `assembling=false` e sem `progress` residual.
        crate::assembly::reset("minecraft:overworld", pos);
        let tag = update_tag(&mut event).expect("update tag");
        assert_eq!(
            compound_get(&tag, crate::jade::KEY_ASSEMBLING),
            Some(&Tag::Byte(0))
        );
        assert!(compound_get(&tag, crate::jade::KEY_PROGRESS).is_none());
    }

    /// Host minimo que registra as chamadas de `level.invalidate_capabilities`
    /// (o `FakeHost` nao implementa o backend mutavel de levels).
    struct RecordingUnloadHost {
        level: LevelRef,
        invalidated: Vec<[i32; 3]>,
    }

    impl mod_api::Host for RecordingUnloadHost {
        fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
            None
        }
    }

    impl mod_api::ServerHost for RecordingUnloadHost {
        fn backend_mut(&mut self) -> Option<mod_api::BackendMutRef<'_>> {
            use mod_api::__private::game::BackendMutRefOf;
            Some(mod_api::BackendMutRef::of(self))
        }
    }

    impl mod_api::prelude::ConfigHost for RecordingUnloadHost {
        fn dimension(&self) -> &'static str {
            "minecraft:overworld"
        }
    }

    impl mod_api::prelude::EntitiesHost for RecordingUnloadHost {
        fn level(&self, dimension: &str) -> Option<LevelRef> {
            (dimension == "minecraft:overworld").then_some(self.level)
        }
    }

    mod_api::impl_host_areas!(RecordingUnloadHost, except(config, entities));
    mod_api::impl_server_host_areas!(RecordingUnloadHost);
    mod_api::impl_backend_mut_areas!(RecordingUnloadHost, except(levels));
    impl mod_api::prelude::LevelsBackendMut for RecordingUnloadHost {
        fn level_invalidate_capabilities(
            &mut self,
            _level: LevelRef,
            pos: [i32; 3],
        ) -> bool {
            self.invalidated.push(pos);
            true
        }
    }
    impl mod_api::BackendMut for RecordingUnloadHost {}

    #[test]
    fn on_chunk_unloaded_invalidates_ports_and_pending_before_resetting_runtime() {
        let _guard = state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let dimension = "minecraft:overworld";
        let controller = [7100, 64, 7100];
        let item_port = [7101, 64, 7100];
        let pending = [7102, 64, 7100];
        state::reset(dimension, controller);
        let mut runtime = Runtime::default();
        runtime
            .capabilities
            .set_ports_for_test([item_port], [], [], []);
        state::queue_invalidation(&mut runtime, pending);
        state::store(dimension, controller, runtime);

        let mut fake = FakeHost::new();
        fake.level.set_block(controller, content::CONTROLLER);
        fake.level
            .block_entity(controller)
            .of_type(content::CONTROLLER_ENTITY);
        let level = fake.level.level();
        let handle = mod_api::prelude::BlockEntitiesHost::block_entity(&fake, level, controller)
            .expect("controller handle");
        let mut host = RecordingUnloadHost {
            level,
            invalidated: Vec::new(),
        };
        let entity = ModBlockEntity::default();
        let mut event = OnChunkUnloadedEvent {
            pos: controller,
            block_entity: handle,
            entity: &entity,
        };
        on_chunk_unloaded(HostSide::Server(&mut host), &mut event);

        assert_eq!(host.invalidated, vec![controller, item_port, pending]);
        let after = state::load(dimension, controller);
        assert!(after.pending_invalidations.is_empty());
        assert!(after.capabilities.item_ports().is_empty());
        assert!(after.configured.is_none());
    }

    #[test]
    fn validate_orders_configure_invalidation_then_capability_invalidation_then_state_writes_then_member_invalidations()
    {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let blocks = install_structure_blocks();
        let definition = structure_definition("infinity_nexus_multiblock:p3_8_order");
        with_structure_definitions(vec![definition.clone()], || {
            let dimension = "minecraft:overworld";
            let controller = [100, 64, 100];
            let stale_port = [99, 64, 100];
            let item_port = [101, 64, 100];
            let energy_port = [102, 64, 100];
            saved_data::reset();
            saved_data::set_loaded_for_test(true);
            state::clear();

            let mut fake = FakeHost::new();
            fake.level.set_block(controller, content::CONTROLLER);
            fake.level
                .block_entity(controller)
                .of_type(content::CONTROLLER_ENTITY);
            let level = fake.level.level();

            let mut nbt = Compound::new();
            state::set_definition_id_key(&mut nbt, Some(&definition.id));
            state::set_formed(&mut nbt, false);
            state::set_members(&mut nbt, &[]);
            let mut runtime = Runtime::default();
            // Configuracao antiga (reload/troca de definicao): o configure
            // invalida as portas antigas ANTES da validacao.
            runtime.configured = Some((
                "infinity_nexus_multiblock:old_definition".to_string(),
                0,
            ));
            runtime
                .capabilities
                .set_ports_for_test([stale_port], [], [], []);
            runtime.recipe = active_recipe_runtime();
            recipe_state::save_to_nbt(&mut nbt, &runtime.recipe);
            let recipe_before = recipe_state::read_snapshot(&nbt, |_| true);
            fake.level.block_entity(controller).data = nbt.clone();

            let mut host = RecordingHost::new(fake);
            host.set_state(controller, blocks.controller_default);
            host.set_state(item_port, blocks.stone_state);
            host.set_state(energy_port, blocks.stone_state);

            let mut reply = false;
            validate_now(&mut host, level, controller, &mut nbt, &mut runtime, &mut reply);

            assert_eq!(
                host.events,
                vec![
                    format!("invalidate_capabilities:{stale_port:?}"),
                    format!("invalidate_capabilities:{controller:?}"),
                    format!("invalidate_capabilities:{item_port:?}"),
                    format!("invalidate_capabilities:{energy_port:?}"),
                    format!("property:{controller:?}:formed=true:3"),
                    format!("invalidate_capabilities:{item_port:?}"),
                    format!("invalidate_capabilities:{energy_port:?}"),
                ]
            );
            assert!(state::formed(&nbt));
            assert_eq!(state::members(&nbt), vec![item_port, energy_port]);
            assert_eq!(
                runtime.capabilities.item_ports(),
                &std::collections::BTreeSet::from([item_port])
            );
            assert_eq!(
                runtime.capabilities.energy_ports(),
                &std::collections::BTreeSet::from([energy_port])
            );
            assert_eq!(
                saved_data::get_members_dim(dimension, controller),
                vec![item_port, energy_port]
            );
            // Troca de definicao nao reseta a receita (so upgrade counts mudam
            // ou invalidate/recipe reset do tick).
            assert_eq!(runtime.recipe, active_recipe_runtime());
            assert_eq!(recipe_state::read_snapshot(&nbt, |_| true), recipe_before);
            assert!(runtime.pending_sync);
            assert!(reply);
            state::clear();
            saved_data::reset();
        });
    }

    #[test]
    fn validate_evicted_controller_writes_data_before_state_then_invalidates_after() {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let blocks = install_structure_blocks();
        let definition = structure_definition("infinity_nexus_multiblock:p3_8_evict");
        with_structure_definitions(vec![definition.clone()], || {
            let dimension = "minecraft:overworld";
            // Com mesma prioridade o controlador "maior" perde na disputa
            // (`register` rejeita), entao A fica a direita de B para ser expulso.
            let first = [400, 64, 500];
            let second = [300, 64, 300];
            let shared = [301, 64, 300];
            let other = [302, 64, 300];
            saved_data::reset();
            saved_data::set_loaded_for_test(true);
            state::clear();

            let mut fake = FakeHost::new();
            fake.level.set_block(first, content::CONTROLLER);
            fake.level
                .block_entity(first)
                .of_type(content::CONTROLLER_ENTITY);
            fake.level.set_block(second, content::CONTROLLER);
            fake.level
                .block_entity(second)
                .of_type(content::CONTROLLER_ENTITY);
            let level = fake.level.level();

            let mut first_nbt = Compound::new();
            state::set_definition_id_key(&mut first_nbt, Some(&definition.id));
            state::set_formed(&mut first_nbt, true);
            state::set_members(&mut first_nbt, &[shared]);
            let first_recipe = active_recipe_runtime();
            recipe_state::save_to_nbt(&mut first_nbt, &first_recipe);
            fake.level.block_entity(first).data = first_nbt.clone();
            saved_data::register_dim(dimension, first, &[shared], 0);

            let mut second_nbt = Compound::new();
            state::set_definition_id_key(&mut second_nbt, Some(&definition.id));
            state::set_formed(&mut second_nbt, false);
            state::set_members(&mut second_nbt, &[]);
            fake.level.block_entity(second).data = second_nbt.clone();

            let mut host = RecordingHost::new(fake);
            host.set_state(first, controller_state("south", true, true));
            host.set_state(second, blocks.controller_default);
            host.set_state(shared, blocks.stone_state);
            host.set_state(other, blocks.stone_state);

            let mut runtime = Runtime::default();
            let mut reply = false;
            validate_now(&mut host, level, second, &mut second_nbt, &mut runtime, &mut reply);

            assert_eq!(
                host.events,
                vec![
                    format!("invalidate_capabilities:{second:?}"),
                    format!("data_replace_quiet:{first:?}"),
                    format!("property:{first:?}:formed=false:3"),
                    format!("property:{first:?}:processing=false:3"),
                    format!("send_block_updated:{first:?}"),
                    format!("invalidate_capabilities:{shared:?}"),
                    format!("invalidate_capabilities:{first:?}"),
                    format!("invalidate_capabilities:{shared:?}"),
                    format!("invalidate_capabilities:{other:?}"),
                    format!("property:{second:?}:formed=true:3"),
                    format!("invalidate_capabilities:{shared:?}"),
                    format!("invalidate_capabilities:{other:?}"),
                ]
            );
            assert!(saved_data::get_members_dim(dimension, first).is_empty());
            assert_eq!(
                saved_data::get_members_dim(dimension, second),
                vec![shared, other]
            );
            let first_entity = BlockEntitiesHost::block_entity(&host, level, first)
                .expect("evicted controller handle");
            let first_data = first_entity.data(&host).expect("evicted controller NBT");
            assert!(!state::formed(&first_data));
            assert!(state::members(&first_data).is_empty());
            assert_recipe_cleared(&first_data);
            let first_runtime = state::load(dimension, first);
            assert_eq!(first_runtime.recipe, RecipeRuntime::default());
            assert!(first_runtime.capabilities.item_ports().is_empty());
            assert!(state::formed(&second_nbt));
            assert_eq!(state::members(&second_nbt), vec![shared, other]);
            assert!(reply);
            state::clear();
            saved_data::reset();
        });
    }

    #[test]
    fn validate_without_definition_writes_state_before_post_invalidations() {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let blocks = install_structure_blocks();
        with_structure_definitions(Vec::new(), || {
            let dimension = "minecraft:overworld";
            let controller = [400, 64, 100];
            let member = [401, 64, 100];
            saved_data::reset();
            saved_data::set_loaded_for_test(true);
            state::clear();

            let mut fake = FakeHost::new();
            fake.level.set_block(controller, content::CONTROLLER);
            fake.level
                .block_entity(controller)
                .of_type(content::CONTROLLER_ENTITY);
            let level = fake.level.level();

            let mut nbt = Compound::new();
            state::set_formed(&mut nbt, true);
            state::set_members(&mut nbt, &[member]);
            let mut runtime = Runtime::default();
            runtime.recipe = active_recipe_runtime();
            recipe_state::save_to_nbt(&mut nbt, &runtime.recipe);
            fake.level.block_entity(controller).data = nbt.clone();
            saved_data::register_dim(dimension, controller, &[member], 0);

            let mut host = RecordingHost::new(fake);
            host.set_state(controller, controller_state("south", false, true));
            host.set_state(member, blocks.stone_state);

            let mut reply = false;
            validate_now(&mut host, level, controller, &mut nbt, &mut runtime, &mut reply);

            assert_eq!(
                host.events,
                vec![
                    format!("property:{controller:?}:formed=false:3"),
                    format!("property:{controller:?}:processing=false:3"),
                    format!("invalidate_capabilities:{controller:?}"),
                    format!("invalidate_capabilities:{member:?}"),
                ]
            );
            assert!(!state::formed(&nbt));
            assert!(state::members(&nbt).is_empty());
            assert_recipe_cleared(&nbt);
            assert_eq!(runtime.recipe, RecipeRuntime::default());
            assert!(runtime.capabilities.item_ports().is_empty());
            assert!(runtime.structure_validated);
            assert!(runtime.pending_sync);
            assert!(saved_data::get_members_dim(dimension, controller).is_empty());
            assert!(reply);
            state::clear();
            saved_data::reset();
        });
    }

    #[test]
    fn recipe_tick_server_writes_snapshot_and_reply_on_changed_and_noops_when_unchanged() {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let fake = FakeHost::new();
        let level = fake.level.level();
        let mut host = RecordingHost::new(fake);
        let pos = [12, 64, 30];

        let mut nbt = Compound::new();
        state::set_formed(&mut nbt, false);
        state::set_definition_id_key(&mut nbt, Some("infinity_nexus_multiblock:missing"));
        let mut runtime = Runtime::default();
        runtime.recipe = active_recipe_runtime();
        recipe_state::save_to_nbt(&mut nbt, &runtime.recipe);
        let mut items: Vec<Option<mod_api::ItemStack>> = Vec::new();
        let mut reply = false;

        crate::recipe_tick::tick_server(
            &mut host,
            level,
            pos,
            &mut nbt,
            &mut runtime,
            &mut items,
            &mut reply,
        );

        // `outcome.changed` (reset de receita ativa) grava o snapshot da receita
        // no NBT e marca `reply`.
        assert!(reply);
        assert_eq!(runtime.recipe, RecipeRuntime::default());
        assert_recipe_cleared(&nbt);
        assert_eq!(
            recipe_state::read_snapshot(&nbt, |_| true),
            runtime.recipe.snapshot()
        );

        // Segunda chamada sem nada a mudar: nao altera o NBT nem marca `reply`.
        let before = nbt.clone();
        let mut reply = false;
        crate::recipe_tick::tick_server(
            &mut host,
            level,
            pos,
            &mut nbt,
            &mut runtime,
            &mut items,
            &mut reply,
        );
        assert!(!reply);
        assert_eq!(nbt, before);
        assert_eq!(runtime.recipe, RecipeRuntime::default());
    }

    #[test]
    fn recipe_tick_server_completes_energy_recipe_through_storage_callbacks() {
        use std::sync::Arc;

        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let definition = structure_definition("infinity_nexus_multiblock:tick_server_energy");
        let recipe_json = mod_api::serde_json::json!({
            "type": "infinity_nexus_multiblock:multiblock",
            "definition": definition.id,
            "time": 1,
            "inputs": [{"type": "energy", "amount": 10}],
            "outputs": [{"type": "energy", "amount": 5}]
        });
        let recipe = Arc::new(
            crate::recipes::parse_recipe(
                "infinity_nexus_multiblock:tick_server_energy_recipe",
                &recipe_json,
            )
            .expect("valid energy recipe"),
        );
        let recipe_id = recipe.id.clone();

        with_structure_definitions(vec![definition.clone()], || {
            // Semear depois do `replace_all` acima para casar a geracao do
            // registro (o `cached_index` reconstroi se a geracao mudou).
            crate::recipes::seed_cache_for_test_with(vec![Arc::clone(&recipe)]);
            let fake = FakeHost::new();
            let level = fake.level.level();
            let mut host = RecordingHost::new(fake);
            let pos = [20, 64, 40];

            let mut nbt = Compound::new();
            state::set_definition_id_key(&mut nbt, Some(&definition.id));
            state::set_formed(&mut nbt, true);
            state::set_members(&mut nbt, &[]);
            state::set_origin(&mut nbt, [20, 64, 40]);
            state::set_rotation(&mut nbt, mod_api::StructureRotation::None);

            let mut runtime = Runtime::default();
            runtime.storage.configure(Some(&host), &definition, true);
            assert_eq!(
                runtime
                    .storage
                    .energy_storage_mut()
                    .expect("energy storage")
                    .receive(10),
                10
            );
            runtime.recipe = RecipeRuntime {
                progress: 0,
                max_progress: 1,
                active_recipe_id: Some(recipe_id.clone()),
                active_recipe: Some(Arc::clone(&recipe)),
                active_threads: 1,
                active_energy_total: 10,
                active_entity_types: Vec::new(),
                area_entity_counts: Vec::new(),
                last_area_entity_scan: crate::recipe_state::INITIAL_AREA_ENTITY_SCAN,
                cached_info_status: [0, 0, 0],
                last_info_status_game_time: -1,
            };
            recipe_state::save_to_nbt(&mut nbt, &runtime.recipe);
            let mut items: Vec<Option<mod_api::ItemStack>> = Vec::new();
            let mut reply = false;

            crate::recipe_tick::tick_server(
                &mut host,
                level,
                pos,
                &mut nbt,
                &mut runtime,
                &mut items,
                &mut reply,
            );

            // O custo do tick (100% consumido no progresso 0->1 = 10) zera a
            // energia, o commit soma a saida (5) e a receita e' reencontrada.
            assert_eq!(runtime.storage.energy_storage().unwrap().amount(), 5);
            assert_eq!(runtime.recipe.progress, 0);
            assert_eq!(runtime.recipe.max_progress, 1);
            assert_eq!(
                runtime.recipe.active_recipe_id.as_deref(),
                Some(recipe_id.as_str())
            );
            assert_eq!(runtime.recipe.active_energy_total, 10);
            assert!(reply);
            assert_eq!(
                recipe_state::read_snapshot(&nbt, |_| true),
                runtime.recipe.snapshot()
            );
            assert_eq!(
                recipe_state::read_snapshot(&nbt, |_| true).active_recipe_id.as_deref(),
                Some(recipe_id.as_str())
            );
            assert_eq!(
                compound_get(&nbt, recipe_state::KEY_PROGRESS),
                Some(&Tag::Int(0))
            );
            assert_eq!(
                compound_get(&nbt, recipe_state::KEY_MAX_PROGRESS),
                Some(&Tag::Int(1))
            );
        });

        // O cache de receitas e' thread-local ao teste; limpa para os demais
        // testes desta thread (se houver reuso).
        crate::recipes::clear_cache();
    }

    #[test]
    fn client_load_world_items_copies_formed_progress_and_enabled_from_nbt() {
        let dimension = "infinity_nexus_multiblock:structure_client_load_test";
        let pos = [5, 70, -3];
        state::reset_client(dimension, pos);
        let mut nbt = Compound::new();
        nbt.insert(
            crate::world_item_controller::KEY_WORLD_ITEMS_ENABLED.into(),
            Tag::Byte(0),
        );
        state::set_formed(&mut nbt, true);
        nbt.insert(crate::recipe_state::KEY_PROGRESS.into(), Tag::Int(9));
        nbt.insert(crate::recipe_state::KEY_MAX_PROGRESS.into(), Tag::Int(30));

        client_load_world_items(dimension, pos, &nbt);
        let controller = crate::world_item_controller::client_controller(dimension, pos);
        assert!(!controller.is_enabled());
        assert!(controller.client_formed());
        assert!(!controller.client_processing());
        assert_eq!(controller.client_progress(), 9);
        assert_eq!(controller.client_previous_progress(), 9);
        assert_eq!(controller.client_max_progress(), 30);

        // Reset do cliente (unload/logout) limpa o estado.
        state::reset_client(dimension, pos);
        let cleared = crate::world_item_controller::client_controller(dimension, pos);
        assert!(cleared.is_enabled());
        assert!(!cleared.client_formed());
        assert_eq!(cleared.client_progress(), 0);
    }

    /// P6-1: sem hook `save` de BE, o tick canoniza o NBT via
    /// `persistence::save_into_nbt` por diff. Um tick ocioso nao pode reescrever
    /// nem responder `Changed`; mutacoes reais (world items e storage pendente)
    /// persistem no NBT, e o reload/re-save continua canonico. `update_tag`
    /// preserva todos os campos sincronizados sem alterar o NBT de origem.
    #[test]
    fn controller_tick_does_not_rewrite_unchanged_nbt_and_persists_real_mutations() {
        let _guard = state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let blocks = install_structure_blocks();
        let dimension = "minecraft:overworld";
        let pos = [221, 64, -17];
        state::clear();
        saved_data::reset();
        saved_data::set_loaded_for_test(true);

        let fake = FakeHost::new();
        let mut host = RecordingHost::new(fake);
        host.game_time = 1;
        host.set_state(pos, blocks.controller_default);

        let mut entity = ModBlockEntity::new(
            "infinity_nexus_multiblock:multiblock_controller".to_string(),
            Default::default(),
        );
        entity.nbt = crate::controller::initial_nbt();
        entity.items = vec![None; crate::menu::DEFAULT_SLOTS];
        entity.data = vec![0; crate::menu::DATA_SLOTS];

        fn compound(entries: Vec<(&str, Tag)>) -> Compound {
            entries.into_iter().map(|(key, value)| (key.into(), value)).collect()
        }

        fn tick(
            host: &mut RecordingHost,
            entity: &mut ModBlockEntity,
            pos: [i32; 3],
        ) -> (mod_api::BlockEntityTickReply, Compound) {
            let mut reply = mod_api::BlockEntityTickReply::Unchanged;
            {
                let mut event = mod_api::BlockEntityTickEvent {
                    reply: &mut reply,
                    pos,
                    entity: mod_api::ModBlockEntityView::new(entity),
                };
                <crate::controller::ControllerPart as mod_api::BlockEntityPart>::block_entity_tick(
                    &crate::controller::ControllerPart,
                    host,
                    &mut event,
                );
            }
            (reply, entity.nbt.clone())
        }

        // Primeiro tick so completa a canonicalizacao (`MotionsActive` etc.).
        let (first_reply, first_nbt) = tick(&mut host, &mut entity, pos);
        assert_eq!(first_reply, mod_api::BlockEntityTickReply::Changed);
        assert_eq!(
            compound_get(&first_nbt, crate::motion_controller::KEY_MOTIONS_ACTIVE),
            Some(&Tag::Byte(0))
        );

        // Tick ocioso: nada muda, reply Unchanged e nenhum evento de bloco.
        let events_before = host.events.len();
        let (idle_reply, idle_nbt) = tick(&mut host, &mut entity, pos);
        assert_eq!(idle_reply, mod_api::BlockEntityTickReply::Unchanged);
        assert_eq!(idle_nbt, first_nbt);
        assert_eq!(host.events.len(), events_before);

        // Mutacao real no runtime: persiste no proximo tick e o seguinte fica
        // ocioso de novo.
        let pending_energy = compound(vec![("energy", Tag::Int(42))]);
        let pending_resource = compound(vec![(
            "Tank0",
            Tag::Compound(compound(vec![
                ("id", Tag::String("mekanism:oxygen".into())),
                ("amount", Tag::Int(5)),
            ])),
        )]);
        let mut runtime = state::load(dimension, pos);
        runtime.world_items.enabled = false;
        runtime.storage.pending_energy = Some(pending_energy.clone());
        runtime
            .storage
            .pending_resources
            .insert("chemical".to_string(), pending_resource.clone());
        state::store(dimension, pos, runtime);

        let (mutated_reply, mutated_nbt) = tick(&mut host, &mut entity, pos);
        assert_eq!(mutated_reply, mod_api::BlockEntityTickReply::Changed);
        assert_eq!(
            compound_get(
                &mutated_nbt,
                crate::world_item_controller::KEY_WORLD_ITEMS_ENABLED
            ),
            Some(&Tag::Byte(0))
        );
        assert_eq!(
            compound_get(&mutated_nbt, crate::persistence::KEY_ENERGY),
            Some(&Tag::Compound(pending_energy.clone()))
        );
        match compound_get(&mutated_nbt, crate::persistence::KEY_PENDING_RESOURCES) {
            Some(Tag::Compound(map)) => {
                assert_eq!(
                    compound_get(map, "chemical"),
                    Some(&Tag::Compound(pending_resource.clone()))
                );
            }
            other => panic!("PendingResources: {other:?}"),
        }

        let (after_mutation_reply, after_mutation_nbt) = tick(&mut host, &mut entity, pos);
        assert_eq!(
            after_mutation_reply,
            mod_api::BlockEntityTickReply::Unchanged
        );
        assert_eq!(after_mutation_nbt, mutated_nbt);

        // Simula reload de um BE novo: carrega o runtime do NBT persistido e o
        // primeiro tick nao reescreve o NBT canonico.
        state::reset(dimension, pos);
        let fake = FakeHost::new();
        let reload_level = fake.level.level();
        let mut reload_host = RecordingHost::new(fake);
        reload_host.game_time = 1;
        reload_host.set_state(pos, blocks.controller_default);
        let mut loaded = Runtime::default();
        crate::persistence::load(&mutated_nbt, &mut loaded, &reload_host, pos);
        assert!(!loaded.world_items.is_enabled());
        assert_eq!(loaded.storage.pending_energy.as_ref(), Some(&pending_energy));
        assert_eq!(
            loaded.storage.pending_resources.get("chemical"),
            Some(&pending_resource)
        );
        state::store(dimension, pos, loaded);
        let (reloaded_reply, reloaded_nbt) = tick(&mut reload_host, &mut entity, pos);
        assert_eq!(
            reloaded_reply,
            mod_api::BlockEntityTickReply::Unchanged
        );
        assert_eq!(reloaded_nbt, mutated_nbt);

        // `update_tag` preserva todos os campos sincronizados e nao muta a
        // origem (o `entity.nbt` continua igual).
        let source = reloaded_nbt.clone();
        let mut tag_entity = ModBlockEntity::new(
            "infinity_nexus_multiblock:multiblock_controller".to_string(),
            Default::default(),
        );
        tag_entity.nbt = source.clone();
        let mut event = BlockEntityUpdateTagEvent {
            pos,
            level: reload_level,
            entity: &tag_entity,
        };
        let tag = update_tag(&mut event).expect("update tag");
        for (key, value) in &source {
            assert_eq!(
                tag.get(key),
                Some(value),
                "update_tag perdeu/alterou o campo {key:?}"
            );
        }
        assert_eq!(tag_entity.nbt, source);
        assert_eq!(entity.nbt, source);

        state::clear();
        saved_data::reset();
    }

    struct ServerRemoveLevel;

    impl mod_api::LevelHost for ServerRemoveLevel {}

    impl LevelRandomHost for ServerRemoveLevel {
        fn is_client_side(&self) -> bool {
            false
        }
    }

    fn remove_event_nbt(
        members: &[[i32; 3]],
    ) -> ModBlockEntity {
        let mut nbt = Compound::new();
        state::set_members(&mut nbt, members);
        let mut entity = ModBlockEntity::new(
            content::CONTROLLER_ENTITY.to_string(),
            Default::default(),
        );
        entity.nbt = nbt;
        entity
    }

    #[test]
    fn pre_remove_side_effects_live_runtime_invalidates_and_unregisters_only_its_dimension() {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _guard = state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        install_structure_blocks();
        state::clear();
        saved_data::reset();
        saved_data::set_loaded_for_test(true);

        let dimension = "minecraft:overworld";
        let other_dimension = "minecraft:the_nether";
        let controller = [7200, 64, 7200];
        let owner_member = [7201, 64, 7200];
        let saved_member = [7202, 64, 7200];
        let mut runtime = Runtime::default();
        runtime
            .capabilities
            .set_ports_for_test([saved_member], [], [], []);
        state::store(dimension, controller, runtime);
        saved_data::register_dim(dimension, controller, &[saved_member], 4);
        saved_data::register_dim(other_dimension, controller, &[saved_member], 4);

        let entity = remove_event_nbt(&[owner_member, saved_member]);
        let mut drops = Vec::new();
        let mut event = PreRemoveSideEffectsEvent {
            pos: mod_api::BlockPos::new(controller[0], controller[1], controller[2]),
            state: installed_blocks_controller_default(),
            entity: &entity,
            drops: &mut drops,
        };
        let mut level = ServerRemoveLevel;
        pre_remove_side_effects(&mut level, &mut event);

        // Runtime da dimensao viva foi zerado (ported capabilities limpas,
        // restando so o proprio controlador na lista padrao); a outra
        // dimensao nao foi tocada.
        let reset_runtime = state::load(dimension, controller);
        assert!(reset_runtime.configured.is_none());
        assert_eq!(
            reset_runtime.capabilities.invalidation_positions(controller),
            std::collections::BTreeSet::from([controller])
        );
        // Saved data: so a dimensao do runtime perdeu o controlador.
        assert!(saved_data::get_members_dim(dimension, controller).is_empty());
        assert_eq!(
            saved_data::get_members_dim(other_dimension, controller),
            vec![saved_member]
        );
        // Invalidacoes = owner.members + saved members, sem duplicar (ordem
        // deterministica do stash em BTreeSet).
        let mut expected = vec![owner_member, saved_member];
        expected.sort();
        assert_eq!(
            state::take_stashed_invalidations(dimension),
            expected
        );
        assert!(state::take_stashed_invalidations(other_dimension).is_empty());

        state::clear();
        saved_data::reset();
    }

    #[test]
    fn pre_remove_side_effects_without_runtime_uses_saved_data_dimensions() {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _guard = state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        install_structure_blocks();
        state::clear();
        saved_data::reset();
        saved_data::set_loaded_for_test(true);

        let overworld = "minecraft:overworld";
        let nether = "minecraft:the_nether";
        let controller = [7300, 64, 7300];
        let owner_member = [7301, 64, 7300];
        let overworld_member = [7302, 64, 7300];
        let nether_member = [7303, 64, 7300];
        saved_data::register_dim(overworld, controller, &[overworld_member], 0);
        saved_data::register_dim(nether, controller, &[nether_member], 0);

        let entity = remove_event_nbt(&[owner_member]);
        let mut drops = Vec::new();
        let mut event = PreRemoveSideEffectsEvent {
            pos: mod_api::BlockPos::new(controller[0], controller[1], controller[2]),
            state: installed_blocks_controller_default(),
            entity: &entity,
            drops: &mut drops,
        };
        let mut level = ServerRemoveLevel;
        pre_remove_side_effects(&mut level, &mut event);

        // Sem runtime, o fallback varre as dimensoes do saved data e remove o
        // controlador de todas, guardando as invalidacoes por dimensao.
        assert!(saved_data::controller_members_everywhere(controller).is_empty());
        let mut expected_overworld = vec![owner_member, overworld_member];
        expected_overworld.sort();
        assert_eq!(
            state::take_stashed_invalidations(overworld),
            expected_overworld
        );
        let mut expected_nether = vec![owner_member, nether_member];
        expected_nether.sort();
        assert_eq!(state::take_stashed_invalidations(nether), expected_nether);

        state::clear();
        saved_data::reset();
    }

    #[test]
    fn pre_remove_side_effects_ignores_client_side_level() {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _guard = state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        install_structure_blocks();
        state::clear();
        saved_data::reset();
        saved_data::set_loaded_for_test(true);
        let dimension = "minecraft:overworld";
        let controller = [7400, 64, 7400];
        let member = [7401, 64, 7400];
        saved_data::register_dim(dimension, controller, &[member], 0);

        struct ClientRemoveLevel;
        impl mod_api::LevelHost for ClientRemoveLevel {}
        impl LevelRandomHost for ClientRemoveLevel {
            fn is_client_side(&self) -> bool {
                true
            }
        }
        let entity = remove_event_nbt(&[member]);
        let mut drops = Vec::new();
        let mut event = PreRemoveSideEffectsEvent {
            pos: mod_api::BlockPos::new(controller[0], controller[1], controller[2]),
            state: installed_blocks_controller_default(),
            entity: &entity,
            drops: &mut drops,
        };
        let mut level = ClientRemoveLevel;
        pre_remove_side_effects(&mut level, &mut event);

        assert_eq!(
            saved_data::get_members_dim(dimension, controller),
            vec![member]
        );
        assert!(state::take_stashed_invalidations(dimension).is_empty());

        state::clear();
        saved_data::reset();
    }
}
