//! Fase 9B, 9.15: porte de `MultiblockStorageController.java`.
//!
//! O Java guarda os campos de storage no proprio block entity
//! (`energyStorage`, `fluidHandler`, `resourceStorages`, `pendingEnergy`,
//! `pendingFluid`, `pendingResources`) e o `MultiblockStorageController` so
//! opera esses campos. Aqui o estado vive em [`StorageRuntime`], embutido no
//! [`crate::state::Runtime`] do BE (mapa global por dimensao/posicao, como o
//! restante do runtime efemero).
//!
//! Paridade com o Java:
//!
//! - `configure(definition, changed)`:
//!   - energia: sem `definition.energy()` -> zera `energy_storage` e
//!     `pending_energy`; senao recria quando `changed || energyStorage == null`,
//!     preservando `min(energia_anterior, capacity)` via `set` (o que dispara
//!     `onCapabilityChanged` quando o valor copiado e' > 0, como no Java);
//!   - fluidos: sem `fluid_tanks` -> zera `fluid_handler` e `pending_fluid`;
//!     senao recria quando `changed || fluidHandler == null` e copia o conteudo
//!     com `copyFluids` (indice a indice ate `min(size)`, pula vazio/amount
//!     <= 0/invalido no destino, limita a capacidade do destino);
//!   - recursos (`configureResourceStorages`): remove storages/pendentes de
//!     kinds ausentes na definicao; mantem o storage existente quando
//!     `sameTanks` (mesmo tamanho, `tankId` e capacidade por indice); senao
//!     cria o storage do kind via `createStorage(definition, config, callback)`
//!     e restaura o `snapshot()` do anterior se existia.
//! - `applyPending()`: guarda `getLevel() == null` (aqui `host == None`);
//!   aplica `pending_energy` e `pending_fluid` somente se o storage
//!   correspondente existe (e limpa o pendente), e cada entrada de
//!   `pending_resources` cujo storage existe (removendo so essas entradas;
//!   kinds sem storage continuam pendentes). Energia/fluido desserializam
//!   direto (sem callback); o storage de recurso desserializa via `set`, que
//!   notifica `onChanged` quando o tanque muda (como documentado na 9.13).
//! - `MultiblockDefinitionController.configure(null)` NAO limpa
//!   `energyStorage`/`fluidHandler`/`pendingEnergy`/`pendingFluid` no Java:
//!   limpa apenas `resourceStorages`/`pendingResources` (alem de upgrades/
//!   `structureValidated`, tratados em `state::configure`). Aqui isso e'
//!   [`StorageRuntime::clear_resources`].
//!
//! Fallbacks/adaptacoes documentadas:
//!
//! - `configureResourceStorages` usa `MultiblockAddons.get(kind)` e
//!   `type.createStorage(definition, config, onChanged)` (9.48). Kind sem tipo
//!   registrado e' pulado (`continue`, sem storage). O fallback dos tipos de
//!   teste (`chemical`/`mana`/`gas`) e o storage generico criado a partir de
//!   `definition.resource_configs[kind]` com `parse_resource_tanks` + o
//!   `RegistrySnapshot` global (`registry::registry_snapshot()`), ou os
//!   `ResourceTankInfo` da definicao (limites = capacidade) se a config nao
//!   render tanques.
//! - `onCapabilityChanged` no Java e' `setChanged()` + `capabilitySyncPending =
//!   true` (somente com `level != null && !level.isClientSide()`). Os storages
//!   Rust recebem callbacks `Send + Sync + 'static` e podem ser chamados sem
//!   um `Runtime` em maos (inclusive por handles de capability da 9.19). O
//!   callback compartilha um `Arc<AtomicBool>` (`capability_changed`) que e'
//!   drenado por [`crate::state::drain_storage_changes`] para
//!   `pending_changed`/`capability_sync_pending`, preservando o efeito do
//!   `onCapabilityChanged` sem callback silencioso.
//! - `applyPending` de fluidos precisa de um `&dyn Host` para resolver o
//!   registro de fluidos no `deserialize`. O hook `neighbor_changed_v2` so
//!   expoe `LevelWriteHost` (sem `Host`), entao `configure` aceita
//!   `host: Option<&dyn Host>`: a parte de energia/recursos roda normalmente e
//!   a troca do handler de fluidos que precisaria de `copyFluids` fica adiada
//!   em `pending_fluid_tanks` e e' concluida no proximo `apply_pending` com
//!   host (ou antes de um `configure` com host). O conteudo do handler antigo
//!   e' congelado (`copyToList()`) no instante do primeiro `configure` sem
//!   host, para que mutacoes externas posteriores no handler antigo nao
//!   alterem a copia (no Java `copyFluids` roda dentro do proprio
//!   `configure`). Varios `configure` sem host encadeiam estagios
//!   (`PendingFluidTanks`), aplicados em ordem com `apply_pending`/configure
//!   com host usando a saida de um como fonte do proximo. Quando ainda nao ha
//!   handler antigo (nada a copiar), o handler novo e' criado na hora sem host.
//! - `fillRatio(definition, items)` (9.16): media 0..1 entre as categorias
//!   existentes, na ordem do Java: inventario (limite 64 por slot, ou
//!   `ItemSlot.limit` quando `index < itemSlots.size`; categoria so entra se a
//!   capacidade somada > 0), energia (`amount/capacity` se `capacity > 0`),
//!   fluidos (tanques com `capacity > 0`), recursos (tanques de todos os
//!   storages com `capacity > 0`). Sem categorias devolve 0.0.
//! - `resourceSnapshot()`/`restoreResources(...)` (9.16): `resourceSnapshot`
//!   concatena `snapshot()` de todos os `resourceStorages` (somente recursos;
//!   energia/fluidos nao entram); `restoreResources` agrupa por `kind`
//!   preservando a ordem de primeira aparicao (como o `LinkedHashMap` do
//!   Java) e restaura so os kinds que tem storage (chamando
//!   `MultiblockResourceStorage::restore`, que notifica `onChanged` via
//!   `set`). Adaptacao: `resource_storages` e' `BTreeMap` (ordem por kind),
//!   enquanto o `HashMap` do Java nao define ordem de iteracao; o snapshot
//!   sai deterministico por kind.
//! - O `StorageController` do Java muta os campos do owner por referencia;
//!   aqui `Runtime` e' clonado no `load` e regravado no `store`, entao o
//!   `Runtime` carregado e' a fonte de verdade e os storages `Clone`
//!   (energia por valor; fluidos/recursos por `Arc`) mantem o comportamento
//!   documentado na 9.11–9.13. Os getters publicos restantes do Java ficam
//!   nas etapas de UI/capabilities.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use mod_api::{Compound, FluidResource, FluidStack, Host, ItemStack};

use crate::components::StoredResource;
use crate::definitions::types::{FluidTank, MultiblockDefinition, ResourceTankInfo};
use crate::storage::{
    MultiblockEnergyStorage, MultiblockFluidHandler, MultiblockResourceStorage,
};

/// Callback `Runnable onChanged` compartilhado por fluidos/recursos.
type ChangeCallback = crate::callbacks::SharedCallback;

/// Troca(s) do handler de fluidos adiada por falta de `Host` no `configure`
/// (hook `neighbor_changed_v2`).
///
/// Como no Java a copia acontece dentro do proprio `configure`, o conteudo do
/// handler antigo e' congelado no instante do primeiro `configure` sem host
/// (`copyToList()`), para que mutacoes externas posteriores no handler antigo
/// nao vazem para a copia no `applyPending`. Cada `configure` sem host
/// enquanto ha pendencia empilha um novo estagio; o `applyPending` aplica os
/// estagios em ordem, usando a saida de um como fonte do proximo (equivalente
/// a uma sequencia de `configure` no Java).
#[derive(Clone, Debug)]
pub struct PendingFluidTanks {
    /// Conteudo do handler antigo no primeiro `configure` sem host.
    initial_contents: Vec<Option<FluidStack>>,
    /// Tanques de cada troca pendente, em ordem.
    tank_stages: Vec<Vec<FluidTank>>,
}

/// Estado de storage do controlador (`MultiblockControllerBlockEntity` +
/// `MultiblockStorageController`).
#[derive(Clone)]
pub struct StorageRuntime {
    /// `energyStorage` do Java.
    pub energy_storage: Option<MultiblockEnergyStorage>,
    /// `fluidHandler` do Java.
    pub fluid_handler: Option<MultiblockFluidHandler>,
    /// `resourceStorages` do Java (kind -> storage).
    pub resource_storages: BTreeMap<String, MultiblockResourceStorage>,
    /// `pendingEnergy` do Java (compound `{energy: int}`); carregado pela
    /// persistencia (9.17) e aplicado por [`Self::apply_pending`].
    pub pending_energy: Option<Compound>,
    /// `pendingFluid` do Java (compound `{stacks: [...]}`).
    pub pending_fluid: Option<Compound>,
    /// `pendingResources` do Java (kind -> compound `Tank*`).
    pub pending_resources: BTreeMap<String, Compound>,
    /// Tanques de fluido cuja troca em `configure` ficou adiada por falta de
    /// `Host` (`neighbor_changed_v2`), com o snapshot do handler antigo
    /// capturado no `configure`; ver docs do modulo.
    pub pending_fluid_tanks: Option<PendingFluidTanks>,
    /// Sinal compartilhado por todos os callbacks `onCapabilityChanged`.
    capability_changed: Arc<AtomicBool>,
}

impl Default for StorageRuntime {
    fn default() -> Self {
        Self {
            energy_storage: None,
            fluid_handler: None,
            resource_storages: BTreeMap::new(),
            pending_energy: None,
            pending_fluid: None,
            pending_resources: BTreeMap::new(),
            pending_fluid_tanks: None,
            capability_changed: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl std::fmt::Debug for StorageRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageRuntime")
            .field("energy_storage", &self.energy_storage)
            .field("fluid_handler", &self.fluid_handler)
            .field("resource_storages", &self.resource_storages)
            .field("pending_energy", &self.pending_energy.is_some())
            .field("pending_fluid", &self.pending_fluid.is_some())
            .field(
                "pending_resources",
                &self.pending_resources.keys().collect::<Vec<_>>(),
            )
            .field(
                "pending_fluid_tanks",
                &self
                    .pending_fluid_tanks
                    .as_ref()
                    .map(|pending| pending.tank_stages.len()),
            )
            .finish()
    }
}

impl StorageRuntime {
    /// `MultiblockStorageController.configure(definition, changed)` (o Java so
    /// chama com definicao nao nula; `configure(null)` e' tratado por
    /// [`Self::clear_resources`] em `state::configure`).
    ///
    /// `host` e' `None` quando o chamador nao tem `Host` (hook
    /// `neighbor_changed_v2`): a troca do handler de fluidos com conteudo a
    /// copiar fica adiada em `pending_fluid_tanks`.
    pub fn configure(
        &mut self,
        host: Option<&dyn Host>,
        definition: &MultiblockDefinition,
        changed: bool,
    ) {
        self.configure_energy(definition, changed);
        self.configure_fluids(host, definition, changed);
        self.configure_resource_storages(definition);
    }

    fn configure_energy(&mut self, definition: &MultiblockDefinition, changed: bool) {
        let Some(energy) = definition.energy.as_ref() else {
            self.energy_storage = None;
            self.pending_energy = None;
            return;
        };
        if !changed && self.energy_storage.is_some() {
            return;
        }
        let stored = self
            .energy_storage
            .as_ref()
            .map_or(0, MultiblockEnergyStorage::amount_as_long);
        let signal = Arc::clone(&self.capability_changed);
        let mut replacement = MultiblockEnergyStorage::with_on_changed(
            energy.id.clone(),
            energy.capacity,
            energy.max_receive,
            energy.max_extract,
            move |_previous| {
                signal.store(true, Ordering::Release);
            },
        );
        // `(int) Math.min(stored, capacity)`: stored >= 0 e capacity >= 0, logo
        // o resultado cabe em i32.
        let copied = stored.min(i64::from(energy.capacity)) as i32;
        replacement.set(copied);
        self.energy_storage = Some(replacement);
    }

    fn configure_fluids(
        &mut self,
        host: Option<&dyn Host>,
        definition: &MultiblockDefinition,
        changed: bool,
    ) {
        if definition.fluid_tanks.is_empty() {
            self.fluid_handler = None;
            self.pending_fluid = None;
            self.pending_fluid_tanks = None;
            return;
        }
        let needs_replacement =
            changed || self.fluid_handler.is_none() || self.pending_fluid_tanks.is_some();
        if !needs_replacement {
            return;
        }
        if let Some(host) = host {
            // Um `configure` com host no Java ja teria aplicado a troca
            // anterior; conclui a pendencia para copiar do handler
            // intermediario (equivalente ao handler atual do Java).
            self.flush_pending_fluids(host);
            match &self.fluid_handler {
                Some(_) => self.replace_fluid_handler(host, definition.fluid_tanks.clone()),
                None => {
                    // Nada a copiar: nao precisa de host para criar o handler vazio.
                    let handler = self.new_fluid_handler(definition.fluid_tanks.clone());
                    self.fluid_handler = Some(handler);
                }
            }
            return;
        }
        // Sem `Host` para validar filtros no `copyFluids`: adia preservando o
        // conteudo do handler antigo no instante do configure.
        match &self.fluid_handler {
            Some(old) => match &mut self.pending_fluid_tanks {
                Some(pending) => pending.tank_stages.push(definition.fluid_tanks.clone()),
                None => {
                    self.pending_fluid_tanks = Some(PendingFluidTanks {
                        initial_contents: old.copy_to_list(),
                        tank_stages: vec![definition.fluid_tanks.clone()],
                    });
                }
            },
            None => {
                // Nada a copiar: nao precisa de host para criar o handler vazio.
                if let Some(pending) = &mut self.pending_fluid_tanks {
                    pending.tank_stages.push(definition.fluid_tanks.clone());
                } else {
                    let handler = self.new_fluid_handler(definition.fluid_tanks.clone());
                    self.fluid_handler = Some(handler);
                }
            }
        }
    }

    fn replace_fluid_handler(&mut self, host: &dyn Host, tanks: Vec<FluidTank>) {
        let replacement = self.new_fluid_handler(tanks);
        if let Some(old) = self.fluid_handler.as_ref() {
            copy_fluids(host, old, &replacement);
        }
        self.fluid_handler = Some(replacement);
        self.pending_fluid_tanks = None;
    }

    /// Aplica as trocas de fluido pendentes usando o snapshot capturado no
    /// `configure` (e a saida do estagio anterior para estagios encadeados).
    fn flush_pending_fluids(&mut self, host: &dyn Host) {
        let Some(pending) = self.pending_fluid_tanks.take() else {
            return;
        };
        let mut contents = pending.initial_contents;
        for tanks in pending.tank_stages {
            let replacement = self.new_fluid_handler(tanks);
            copy_fluid_contents(host, &contents, &replacement);
            contents = replacement.copy_to_list();
            self.fluid_handler = Some(replacement);
        }
    }

    fn configure_resource_storages(&mut self, definition: &MultiblockDefinition) {
        let kinds: Vec<String> = definition
            .resource_kinds()
            .into_iter()
            .map(str::to_string)
            .collect();
        self.resource_storages.retain(|kind, _| kinds.contains(kind));
        self.pending_resources.retain(|kind, _| kinds.contains(kind));
        if kinds.is_empty() {
            return;
        }
        for kind in kinds {
            let Some(type_) = crate::addons::MultiblockAddons::get(&kind) else {
                // `MultiblockAddons.get(kind) == null` -> `continue`.
                continue;
            };
            let tanks = definition.resource_tanks(&kind);
            if let Some(existing) = self.resource_storages.get(&kind) {
                if same_tanks(existing, tanks) {
                    continue;
                }
            }
            let storage = type_.create_storage(
                definition,
                definition.resource_configs.get(&kind),
                self.change_callback(),
            );
            if let Some(existing) = self.resource_storages.get(&kind) {
                storage.restore(&existing.snapshot());
            }
            self.resource_storages.insert(kind, storage);
        }
    }

    /// `MultiblockDefinitionController.configure(null)`: limpa apenas
    /// `resourceStorages` e `pendingResources` (energia/fluidos e seus
    /// pendentes ficam intactos, como no Java).
    pub fn clear_resources(&mut self) {
        self.resource_storages.clear();
        self.pending_resources.clear();
    }

    /// `MultiblockStorageController.applyPending()`. `host == None` equivale a
    /// `getLevel() == null` (retorna sem tocar nos pendentes).
    ///
    /// Retorna `true` quando algum pendente foi aplicado/removido.
    pub fn apply_pending(&mut self, host: Option<&dyn Host>) -> bool {
        let Some(host) = host else {
            return false;
        };
        let mut applied = false;

        // Conclui uma troca de handler de fluidos adiada por falta de host no
        // `configure` (hook `neighbor_changed_v2`).
        if self.pending_fluid_tanks.is_some() {
            self.flush_pending_fluids(host);
            applied = true;
        }

        if self.energy_storage.is_some() {
            if let Some(pending) = self.pending_energy.take() {
                if let Some(storage) = self.energy_storage.as_mut() {
                    storage.deserialize(&pending);
                }
                applied = true;
            }
        }

        if self.fluid_handler.is_some() {
            if let Some(pending) = self.pending_fluid.take() {
                if let Some(handler) = self.fluid_handler.as_ref() {
                    handler.deserialize(host, &pending);
                }
                applied = true;
            }
        }

        let pending_kinds: Vec<String> = self.pending_resources.keys().cloned().collect();
        for kind in pending_kinds {
            let Some(pending) = self.pending_resources.get(&kind).cloned() else {
                continue;
            };
            let Some(storage) = self.resource_storages.get(&kind) else {
                // Sem storage do kind: mantem o pendente para um configure
                // futuro (Java: `if (storage == null) continue;`).
                continue;
            };
            storage.deserialize(&pending);
            self.pending_resources.remove(&kind);
            applied = true;
        }
        applied
    }

    fn change_callback(&self) -> ChangeCallback {
        let signal = Arc::clone(&self.capability_changed);
        Arc::new(move || {
            signal.store(true, Ordering::Release);
        })
    }

    fn new_fluid_handler(&self, tanks: Vec<FluidTank>) -> MultiblockFluidHandler {
        MultiblockFluidHandler::with_callback(tanks, self.change_callback())
    }

    /// `energyStorage()` (o `get_mut` fica para os adaptadores/9.16+).
    pub fn energy_storage(&self) -> Option<&MultiblockEnergyStorage> {
        self.energy_storage.as_ref()
    }

    pub fn energy_storage_mut(&mut self) -> Option<&mut MultiblockEnergyStorage> {
        self.energy_storage.as_mut()
    }

    /// `fluidHandler()`.
    pub fn fluid_handler(&self) -> Option<&MultiblockFluidHandler> {
        self.fluid_handler.as_ref()
    }

    /// `resourceStorage(kind)` (`None`/vazio para kind ausente).
    pub fn resource_storage(&self, kind: &str) -> Option<&MultiblockResourceStorage> {
        self.resource_storages.get(kind)
    }

    /// `resourceStorages()` (mapa de kinds ativos).
    pub fn resource_storages(&self) -> &BTreeMap<String, MultiblockResourceStorage> {
        &self.resource_storages
    }

    /// `MultiblockStorageController.fillRatio()`: preenchimento medio (0 a 1)
    /// entre as categorias de armazenamento que existem na definicao (itens,
    /// energia, fluidos e recursos de addons). `items` e' a slice de itens do
    /// BE (`inventory.getContainerSize()`/`getItem(index)` do Java).
    pub fn fill_ratio(
        &self,
        definition: Option<&MultiblockDefinition>,
        items: &[Option<ItemStack>],
    ) -> f64 {
        let mut total = 0.0_f64;
        let mut categories = 0_u32;

        // Inventario: `limit` = 64 por padrao, ou `ItemSlot.limit` quando a
        // definicao tem um slot naquele indice.
        if !items.is_empty() {
            let mut used = 0.0_f64;
            let mut capacity = 0.0_f64;
            for (index, item) in items.iter().enumerate() {
                let limit = definition
                    .and_then(|definition| definition.item_slots.get(index))
                    .map_or(64, |slot| slot.limit);
                let limit = f64::from(limit);
                let count = item.as_ref().map_or(0, ItemStack::count);
                capacity += limit;
                used += limit.min(f64::from(count));
            }
            if capacity > 0.0 {
                total += used / capacity;
                categories += 1;
            }
        }

        if let Some(energy) = self.energy_storage.as_ref() {
            let capacity = energy.capacity_as_long();
            if capacity > 0 {
                total += energy.amount_as_long() as f64 / capacity as f64;
                categories += 1;
            }
        }

        if let Some(handler) = self.fluid_handler.as_ref() {
            let mut used = 0.0_f64;
            let mut capacity = 0.0_f64;
            for index in 0..handler.size() {
                let tank_capacity = handler.tank(index).capacity;
                if tank_capacity <= 0 {
                    continue;
                }
                capacity += f64::from(tank_capacity);
                used += handler.amount_as_long(index) as f64;
            }
            if capacity > 0.0 {
                total += used / capacity;
                categories += 1;
            }
        }

        if !self.resource_storages.is_empty() {
            let mut used = 0.0_f64;
            let mut capacity = 0.0_f64;
            for storage in self.resource_storages.values() {
                for index in 0..storage.size() {
                    let tank_capacity = storage.capacity(index);
                    if tank_capacity <= 0 {
                        continue;
                    }
                    capacity += tank_capacity as f64;
                    used += storage.amount(index) as f64;
                }
            }
            if capacity > 0.0 {
                total += used / capacity;
                categories += 1;
            }
        }

        if categories == 0 {
            0.0
        } else {
            total / f64::from(categories)
        }
    }

    /// `MultiblockStorageController.resourceSnapshot()`: concatena o
    /// `snapshot()` de todos os `resourceStorages` (um `StoredResource` por
    /// tanque, inclusive vazios). Somente recursos; energia/fluidos nao entram.
    pub fn resource_snapshot(&self) -> Vec<StoredResource> {
        let mut stored = Vec::new();
        for storage in self.resource_storages.values() {
            stored.extend(storage.snapshot());
        }
        stored
    }

    /// `MultiblockStorageController.restoreResources(stored)`: agrupa por
    /// `kind` na ordem de primeira aparicao (`LinkedHashMap` do Java) e
    /// restaura cada grupo no storage existente daquele kind; kinds sem
    /// storage sao ignorados e lista vazia e' no-op.
    pub fn restore_resources(&self, stored: &[StoredResource]) {
        if stored.is_empty() {
            return;
        }
        let mut by_kind: Vec<(&str, Vec<StoredResource>)> = Vec::new();
        for resource in stored {
            match by_kind
                .iter_mut()
                .find(|(kind, _)| *kind == resource.kind.as_str())
            {
                Some((_, group)) => group.push(resource.clone()),
                None => by_kind.push((resource.kind.as_str(), vec![resource.clone()])),
            }
        }
        for (kind, group) in by_kind {
            if let Some(storage) = self.resource_storages.get(kind) {
                storage.restore(&group);
            }
        }
    }

    /// Drena o sinal dos callbacks `onCapabilityChanged` (usado por
    /// `state::drain_storage_changes`).
    pub fn take_capability_changed(&self) -> bool {
        self.capability_changed.swap(false, Ordering::AcqRel)
    }

    /// Le o sinal compartilhado sem drena-lo (captura para rollback).
    pub fn capability_changed_pending(&self) -> bool {
        self.capability_changed.load(Ordering::Acquire)
    }

    /// Restaura o sinal compartilhado ao valor capturado antes de uma
    /// simulacao descartada.
    pub fn restore_capability_changed(&self, pending: bool) {
        self.capability_changed.store(pending, Ordering::Release);
    }
}

/// `MultiblockStorageController.copyFluids(source, target)`.
fn copy_fluids(host: &dyn Host, source: &MultiblockFluidHandler, target: &MultiblockFluidHandler) {
    let contents = source.copy_to_list();
    copy_fluid_contents(host, &contents, target);
}

/// Nucleo de `copyFluids` a partir de um snapshot `copyToList()` da fonte.
fn copy_fluid_contents(
    host: &dyn Host,
    source: &[Option<FluidStack>],
    target: &MultiblockFluidHandler,
) {
    let count = source.len().min(target.size());
    for index in 0..count {
        let Some(stack) = source[index].as_ref() else {
            continue;
        };
        let amount = i64::from(stack.amount);
        if amount <= 0 {
            continue;
        }
        let resource = FluidResource::of(stack);
        if !target.is_valid(host, index, Some(&resource)) {
            continue;
        }
        let capacity = target.capacity_as_long(host, index, Some(&resource));
        let copied = amount.min(capacity).min(i64::from(i32::MAX)) as i32;
        target.set(index, Some(&resource), copied);
    }
}

/// `MultiblockStorageController.sameTanks(storage, tanks)`.
fn same_tanks(storage: &MultiblockResourceStorage, tanks: &[ResourceTankInfo]) -> bool {
    if storage.size() != tanks.len() {
        return false;
    }
    for (index, tank) in tanks.iter().enumerate() {
        if storage.tank_id(index) != tank.id || storage.capacity(index) != tank.capacity {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use mod_api::prelude::{BlockStatesHost, ItemsHost};
    use mod_api::testing::FakeHost;
    use mod_api::{FluidKey, FluidResource, FluidStack, Host, Identifier, Tag};

    use crate::definitions::types::{
        CapabilityPorts, EnergyCapability, FluidFilter, FluidTank, ItemSlot, ItemSlotRole,
        MultiblockModel, MultiblockPattern, MultiblockShape, MultiblockSounds, MultiblockTextures,
        MultiblockType,
    };
    use crate::storage::ResourceStorageHooks;

    const TEST_FLUIDS: &[&str] = &["minecraft:water", "minecraft:lava"];
    const TEST_ITEMS: &[&str] = &["minecraft:diamond", "minecraft:stick"];

    fn fluid_host() -> FakeHost {
        let mut host = FakeHost::new();
        host.registries
            .resolve_fluids(TEST_FLUIDS.iter().copied())
            .expect("resolve fake fluids");
        host
    }

    fn item_host() -> FakeHost {
        let mut host = fluid_host();
        host.registries
            .resolve_items(
                TEST_ITEMS
                    .iter()
                    .map(|id| Identifier::parse(id).expect("valid item id")),
            )
            .expect("resolve fake items");
        host
    }

    fn item_stack(host: &FakeHost, id: &str, count: u32) -> ItemStack {
        let key = host
            .item_key(&Identifier::parse(id).expect("valid item id"))
            .expect("resolved fake item");
        ItemStack::new(key, count).expect("nonzero item stack")
    }

    fn item_slot(id: &str, limit: i32) -> ItemSlot {
        let role = ItemSlotRole::Input;
        ItemSlot {
            id: id.to_string(),
            role,
            filter: None,
            limit,
            insert_faces: role.default_insert_faces(),
            extract_faces: role.default_extract_faces(),
            position: None,
        }
    }

    fn base_definition() -> MultiblockDefinition {
        MultiblockDefinition {
            id: "infinity_nexus_multiblock:test".to_string(),
            schema_version: 1,
            mtype: MultiblockType::Recipe,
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

    fn energy_definition(capacity: i32, max_receive: i32, max_extract: i32) -> MultiblockDefinition {
        let mut definition = base_definition();
        definition.energy = Some(EnergyCapability {
            id: "energy".to_string(),
            capacity,
            max_receive,
            max_extract,
        });
        definition
    }

    fn fluid_tank(id: &str, capacity: i32, filter: Option<FluidFilter>) -> FluidTank {
        FluidTank {
            id: id.to_string(),
            capacity,
            max_receive: capacity,
            max_extract: capacity,
            filter,
            port: None,
        }
    }

    fn fluid_definition(tanks: Vec<FluidTank>) -> MultiblockDefinition {
        let mut definition = base_definition();
        definition.fluid_tanks = tanks;
        definition
    }

    fn fluid_resource(host: &dyn Host, id: &str, amount: u32) -> FluidResource {
        let key: FluidKey = host.fluid_key(id).expect("resolved fake fluid");
        FluidResource::of(&FluidStack::new(key, amount))
    }

    fn resource_definition(kind: &str, tanks: &[(&str, i64)]) -> MultiblockDefinition {
        let mut definition = base_definition();
        let config = mod_api::serde_json::json!(
            tanks
                .iter()
                .map(|(id, capacity)| mod_api::serde_json::json!({
                    "id": id,
                    "capacity": capacity,
                }))
                .collect::<Vec<_>>()
        );
        definition.resource_configs.insert(kind.to_string(), config);
        definition.resource_tanks.insert(
            kind.to_string(),
            tanks
                .iter()
                .map(|(id, capacity)| ResourceTankInfo::new(*id, *capacity))
                .collect(),
        );
        definition
    }

    #[test]
    fn first_configure_builds_energy_and_clamps_nothing_on_fresh_state() {
        let host = fluid_host();
        let definition = energy_definition(1000, 200, 50);
        let mut storage = StorageRuntime::default();
        storage.configure(Some(&host), &definition, true);

        let energy = storage.energy_storage().expect("energy storage");
        assert_eq!(energy.id(), "energy");
        assert_eq!(energy.capacity(), 1000);
        assert_eq!(energy.max_receive(), 200);
        assert_eq!(energy.max_extract(), 50);
        assert_eq!(energy.amount(), 0);
        // set(0) nao notifica: nenhum callback disparado.
        assert!(!storage.take_capability_changed());
    }

    #[test]
    fn capability_changed_flag_exposes_capture_and_restore_for_rollback() {
        let host = fluid_host();
        let mut storage = StorageRuntime::default();
        let definition = energy_definition(100, 50, 25);
        storage.configure(Some(&host), &definition, true);
        assert!(!storage.capability_changed_pending());
        assert!(!storage.take_capability_changed());

        assert_eq!(storage.energy_storage_mut().unwrap().receive(10), 10);
        assert!(storage.capability_changed_pending());
        let mut clone = storage.clone();
        // Capturar nao drena: o sinal continua visivel para o dono.
        let captured = clone.capability_changed_pending();
        assert!(captured);
        assert!(storage.take_capability_changed());
        assert!(!clone.capability_changed_pending());

        // Simulacao descartada: restaura o sinal compartilhado (o clone e o
        // dono apontam para o mesmo AtomicBool).
        assert!(clone.energy_storage_mut().unwrap().receive(5) > 0);
        assert!(storage.capability_changed_pending());
        clone.restore_capability_changed(captured);
        assert!(storage.capability_changed_pending());
        assert!(storage.take_capability_changed());
        clone.restore_capability_changed(false);
        assert!(!clone.capability_changed_pending());
        assert!(!storage.take_capability_changed());
    }

    #[test]
    fn unchanged_configure_keeps_energy_and_fluid_instances_and_state() {
        let host = fluid_host();
        let mut definition = energy_definition(1000, 200, 50);
        definition.fluid_tanks = vec![fluid_tank("tank", 500, None)];
        let mut storage = StorageRuntime::default();
        storage.configure(Some(&host), &definition, true);
        // max_receive = 200: recebe 200 dos 250 pedidos.
        assert_eq!(storage.energy_storage_mut().unwrap().receive(250), 200);
        let water = fluid_resource(&host, "minecraft:water", 1);
        storage
            .fluid_handler()
            .unwrap()
            .insert(&host, 0, Some(&water), 120);
        storage.take_capability_changed();

        // changed=false: nao recria nada e preserva energia/fluido.
        storage.configure(Some(&host), &definition, false);
        assert_eq!(storage.energy_storage().unwrap().amount(), 200);
        assert_eq!(storage.fluid_handler().unwrap().amount_as_long(0), 120);
        assert!(!storage.take_capability_changed());

        // changed=true: recria preservando energia (limitada a capacidade) e
        // copiando fluidos; o set da copia notifica onCapabilityChanged.
        let mut resized = definition.clone();
        resized.energy.as_mut().unwrap().capacity = 100;
        storage.configure(Some(&host), &resized, true);
        assert_eq!(storage.energy_storage().unwrap().amount(), 100);
        assert_eq!(storage.fluid_handler().unwrap().amount_as_long(0), 120);
    }

    #[test]
    fn changed_energy_preserves_stored_value_clamped_to_new_capacity() {
        let host = fluid_host();
        let mut storage = StorageRuntime::default();
        let mut definition = energy_definition(1000, 200, 50);
        storage.configure(Some(&host), &definition, true);
        assert_eq!(storage.energy_storage_mut().unwrap().receive(400), 200);
        assert_eq!(storage.energy_storage_mut().unwrap().receive(400), 200);
        assert_eq!(storage.energy_storage().unwrap().amount(), 400);
        storage.take_capability_changed();

        // Capacidade maior: preserva o valor inteiro.
        definition.energy.as_mut().unwrap().capacity = 5000;
        storage.configure(Some(&host), &definition, true);
        assert_eq!(storage.energy_storage().unwrap().amount(), 400);
        // `replacement.set(400)` notificou onCapabilityChanged.
        assert!(storage.take_capability_changed());

        // Capacidade menor: limita ao novo maximo.
        definition.energy.as_mut().unwrap().capacity = 150;
        storage.configure(Some(&host), &definition, true);
        assert_eq!(storage.energy_storage().unwrap().amount(), 150);
        assert_eq!(storage.energy_storage().unwrap().capacity(), 150);
        assert!(storage.take_capability_changed());

        // Sem energia na definicao: limpa storage e pendingEnergy.
        storage.pending_energy = Some(Compound::new());
        let mut no_energy = definition.clone();
        no_energy.energy = None;
        storage.configure(Some(&host), &no_energy, true);
        assert!(storage.energy_storage().is_none());
        assert!(storage.pending_energy.is_none());
    }

    #[test]
    fn fluid_configure_without_old_handler_or_tanks() {
        let host = fluid_host();
        let mut storage = StorageRuntime::default();

        // Sem fluid_tanks: handler e pendingFluid nulos.
        storage.pending_fluid = Some(Compound::new());
        let no_fluids = fluid_definition(Vec::new());
        storage.configure(Some(&host), &no_fluids, true);
        assert!(storage.fluid_handler().is_none());
        assert!(storage.pending_fluid.is_none());

        let definition = fluid_definition(vec![
            fluid_tank("input", 1000, None),
            fluid_tank("output", 500, None),
        ]);
        storage.configure(Some(&host), &definition, true);
        let handler = storage.fluid_handler().expect("fluid handler");
        assert_eq!(handler.tanks().len(), 2);
        assert_eq!(handler.tank(0).id, "input");
        assert_eq!(handler.tank(1).capacity, 500);
        assert_eq!(handler.size(), 2);
        assert_eq!(handler.amount_as_long(0), 0);
        assert!(!storage.take_capability_changed());

        // Definicao sem fluidos de novo limpa tambem pendingFluid.
        storage.pending_fluid = Some(Compound::new());
        storage.configure(Some(&host), &no_fluids, true);
        assert!(storage.fluid_handler().is_none());
        assert!(storage.pending_fluid.is_none());
    }

    #[test]
    fn copy_fluids_respects_min_size_empty_amount_filter_and_capacity() {
        let host = fluid_host();
        let mut storage = StorageRuntime::default();
        let source_def = fluid_definition(vec![
            fluid_tank("a", 1000, None),
            fluid_tank("b", 1000, None),
            fluid_tank("c", 1000, None),
        ]);
        storage.configure(Some(&host), &source_def, true);
        let old = storage.fluid_handler().unwrap().clone();
        let water = fluid_resource(&host, "minecraft:water", 1);
        let lava = fluid_resource(&host, "minecraft:lava", 1);
        // 0: agua 600; 1: vazio; 2: lava 700 (> capacity do novo tanque).
        old.insert(&host, 0, Some(&water), 600);
        old.insert(&host, 2, Some(&lava), 700);
        storage.take_capability_changed();

        // Novo destino: 2 tanques; tanque 0 sem filtro (cap 500), tanque 1
        // filtrado para agua (cap 100). Fonte tem 3: copia indices 0..2.
        let target_def = fluid_definition(vec![
            fluid_tank("a", 500, None),
            fluid_tank("b", 100, Some(FluidFilter::Fluid {
                id: "minecraft:water".to_string(),
                key: host.fluid_key("minecraft:water"),
            })),
        ]);
        storage.configure(Some(&host), &target_def, true);
        let new_handler = storage.fluid_handler().unwrap();
        assert_eq!(new_handler.size(), 2);
        // Indice 0: 600 limitado a 500.
        assert_eq!(new_handler.amount_as_long(0), 500);
        assert_eq!(new_handler.resource(0), Some(water));
        // Indice 1: fonte vazia (pulado).
        assert_eq!(new_handler.amount_as_long(1), 0);
        // Index 2 da fonte nao existe no destino (min size).
        assert!(storage.take_capability_changed());

        // Filtro invalido no destino: lava nao e' copiada para tanque filtrado.
        let mut storage = StorageRuntime::default();
        let source_def = fluid_definition(vec![fluid_tank("a", 1000, None)]);
        storage.configure(Some(&host), &source_def, true);
        let old = storage.fluid_handler().unwrap().clone();
        old.insert(&host, 0, Some(&lava), 300);
        storage.take_capability_changed();
        let target_def = fluid_definition(vec![fluid_tank(
            "a",
            1000,
            Some(FluidFilter::Fluid {
                id: "minecraft:water".to_string(),
                key: host.fluid_key("minecraft:water"),
            }),
        )]);
        storage.configure(Some(&host), &target_def, true);
        let new_handler = storage.fluid_handler().unwrap();
        assert_eq!(new_handler.amount_as_long(0), 0);
        assert!(new_handler.resource(0).is_none());
        // Nada copiado: nenhum set/callback.
        assert!(!storage.take_capability_changed());
    }

    #[test]
    fn resource_storages_configure_creates_keeps_recreates_and_removes() {
        let host = fluid_host();
        let mut storage = StorageRuntime::default();
        let definition = resource_definition("chemical", &[("gas", 1000), ("plasma", 500)]);
        storage.configure(Some(&host), &definition, true);
        assert!(storage.energy_storage().is_none());
        assert!(storage.fluid_handler().is_none());
        let chemical = storage.resource_storage("chemical").expect("chemical");
        assert_eq!(chemical.kind(), "chemical");
        assert_eq!(chemical.size(), 2);
        assert_eq!(chemical.tank_id(0), "gas");
        assert_eq!(chemical.capacity(1), 500);
        assert!(!storage.take_capability_changed());

        // sameTanks: changed=false ou true mantem a mesma instancia/estado.
        assert!(chemical.insert(0, "mekanism:oxygen", 400, false) == 400);
        storage.take_capability_changed();
        storage.configure(Some(&host), &definition, false);
        assert_eq!(storage.resource_storage("chemical").unwrap().amount(0), 400);
        storage.configure(Some(&host), &definition, true);
        assert_eq!(storage.resource_storage("chemical").unwrap().amount(0), 400);
        assert_eq!(storage.resource_storage("chemical").unwrap().capacity(0), 1000);

        // Tanques diferentes (capacidade): recria e restaura o snapshot.
        let resized = resource_definition("chemical", &[("gas", 2000), ("plasma", 500)]);
        storage.configure(Some(&host), &resized, true);
        let resized_storage = storage.resource_storage("chemical").unwrap();
        assert_eq!(resized_storage.capacity(0), 2000);
        assert_eq!(resized_storage.resource_id(0), "mekanism:oxygen");
        assert_eq!(resized_storage.amount(0), 400);

        // Tanque removido: snapshot restaura so os ids que continuam.
        let removed = resource_definition("chemical", &[("gas", 2000)]);
        storage.configure(Some(&host), &removed, true);
        let removed_storage = storage.resource_storage("chemical").unwrap();
        assert_eq!(removed_storage.size(), 1);
        assert_eq!(removed_storage.amount(0), 400);

        // Outro kind entra e o antigo sai.
        let other = resource_definition("mana", &[("pool", 750)]);
        storage.configure(Some(&host), &other, true);
        assert!(storage.resource_storage("chemical").is_none());
        assert_eq!(storage.resource_storage("mana").unwrap().capacity(0), 750);
        // `resourceKinds` vazio remove todos.
        storage.configure(Some(&host), &base_definition(), true);
        assert!(storage.resource_storages().is_empty());
    }

    #[test]
    fn resource_tanks_fallback_when_config_has_no_tanks() {
        let host = fluid_host();
        let mut definition = base_definition();
        definition.resource_tanks.insert(
            "mana".to_string(),
            vec![ResourceTankInfo::new("pool", 250)],
        );
        let mut storage = StorageRuntime::default();
        storage.configure(Some(&host), &definition, true);
        let mana = storage.resource_storage("mana").expect("mana storage");
        assert_eq!(mana.size(), 1);
        assert_eq!(mana.tank_id(0), "pool");
        assert_eq!(mana.capacity(0), 250);
        assert_eq!(mana.max_receive(0), 250);
        assert_eq!(mana.max_extract(0), 250);
        assert_eq!(mana.amount(0), 0);
    }

    #[test]
    fn clear_resources_matches_configure_null_and_keeps_energy_fluids_pending() {
        let host = fluid_host();
        let mut definition = energy_definition(1000, 200, 50);
        definition.fluid_tanks = vec![fluid_tank("tank", 500, None)];
        definition.resource_configs.insert(
            "chemical".to_string(),
            mod_api::serde_json::json!([{ "id": "gas", "capacity": 100 }]),
        );
        definition
            .resource_tanks
            .insert("chemical".to_string(), vec![ResourceTankInfo::new("gas", 100)]);
        let mut storage = StorageRuntime::default();
        storage.configure(Some(&host), &definition, true);
        storage.pending_energy = Some(Compound::new());
        storage.pending_fluid = Some(Compound::new());
        storage
            .pending_resources
            .insert("chemical".to_string(), Compound::new());

        storage.clear_resources();
        assert!(storage.resource_storages().is_empty());
        assert!(storage.pending_resources.is_empty());
        assert!(storage.energy_storage().is_some());
        assert!(storage.fluid_handler().is_some());
        assert!(storage.pending_energy.is_some());
        assert!(storage.pending_fluid.is_some());
    }

    #[test]
    fn apply_pending_applies_only_when_level_and_storage_exist() {
        let host = fluid_host();
        let mut definition = energy_definition(1000, 200, 50);
        definition.fluid_tanks = vec![fluid_tank("tank", 500, None)];
        definition.resource_configs.insert(
            "chemical".to_string(),
            mod_api::serde_json::json!([{ "id": "gas", "capacity": 100 }]),
        );
        definition
            .resource_tanks
            .insert("chemical".to_string(), vec![ResourceTankInfo::new("gas", 100)]);
        let mut storage = StorageRuntime::default();
        storage.configure(Some(&host), &definition, true);

        let mut pending_energy = Compound::new();
        pending_energy.insert("energy".into(), Tag::Int(321));
        storage.pending_energy = Some(pending_energy);
        let mut pending_fluid = Compound::new();
        pending_fluid.insert(
            "stacks".into(),
            Tag::List(vec![Tag::Compound(Compound::from_iter([
                ("id".into(), Tag::String("minecraft:water".into())),
                ("amount".into(), Tag::Int(150)),
            ]))]),
        );
        storage.pending_fluid = Some(pending_fluid);
        let mut pending_chemical = Compound::new();
        pending_chemical.insert(
            "Tank0".into(),
            Tag::Compound(Compound::from_iter([
                ("id".into(), Tag::String("mekanism:oxygen".into())),
                ("amount".into(), Tag::Int(40)),
            ])),
        );
        storage
            .pending_resources
            .insert("chemical".to_string(), pending_chemical.clone());
        // Kind sem storage: permanece pendente.
        storage
            .pending_resources
            .insert("mana".to_string(), Compound::new());

        // Sem host (level null): nada muda.
        assert!(!storage.apply_pending(None));
        assert!(storage.pending_energy.is_some());
        assert!(storage.pending_fluid.is_some());
        assert_eq!(storage.pending_resources.len(), 2);
        assert_eq!(storage.energy_storage().unwrap().amount(), 0);

        // Com host: aplica os tres e mantem so o kind sem storage.
        assert!(storage.apply_pending(Some(&host)));
        assert_eq!(storage.energy_storage().unwrap().amount(), 321);
        assert_eq!(storage.fluid_handler().unwrap().amount_as_long(0), 150);
        assert_eq!(storage.resource_storage("chemical").unwrap().amount(0), 40);
        assert_eq!(
            storage
                .resource_storage("chemical")
                .unwrap()
                .resource_id(0),
            "mekanism:oxygen"
        );
        assert!(storage.pending_energy.is_none());
        assert!(storage.pending_fluid.is_none());
        assert_eq!(
            storage.pending_resources.keys().cloned().collect::<Vec<_>>(),
            vec!["mana".to_string()]
        );
        // Energia/fluido `deserialize` nao notificam; o `deserialize` de
        // recurso delega a `set` por tanque, que notifica quando o conteudo
        // muda (9.13), entao o sinal de capability foi ligado pelo recurso.
        assert!(storage.take_capability_changed());
        // Sem pendentes aplicaveis de novo.
        assert!(!storage.apply_pending(Some(&host)));
    }

    #[test]
    fn apply_pending_preserves_pending_when_storage_is_missing() {
        let host = fluid_host();
        let mut storage = StorageRuntime::default();
        let mut pending_energy = Compound::new();
        pending_energy.insert("energy".into(), Tag::Int(10));
        storage.pending_energy = Some(pending_energy);
        storage.pending_fluid = Some(Compound::new());
        storage
            .pending_resources
            .insert("chemical".to_string(), Compound::new());

        assert!(!storage.apply_pending(Some(&host)));
        assert!(storage.pending_energy.is_some());
        assert!(storage.pending_fluid.is_some());
        assert!(storage.pending_resources.contains_key("chemical"));
    }

    #[test]
    fn configure_without_host_defers_fluid_copy_until_apply_pending() {
        let host = fluid_host();
        let mut storage = StorageRuntime::default();
        let first = fluid_definition(vec![fluid_tank("tank", 1000, None)]);
        storage.configure(Some(&host), &first, true);
        let water = fluid_resource(&host, "minecraft:water", 1);
        storage
            .fluid_handler()
            .unwrap()
            .insert(&host, 0, Some(&water), 300);
        storage.take_capability_changed();

        let second = fluid_definition(vec![fluid_tank("tank", 200, None)]);
        // Sem Host: mantem o handler antigo e adia a troca/copia.
        storage.configure(None, &second, true);
        assert_eq!(storage.fluid_handler().unwrap().capacity(0), 1000);
        assert_eq!(storage.fluid_handler().unwrap().amount_as_long(0), 300);
        assert!(storage.pending_fluid_tanks.is_some());
        assert!(!storage.apply_pending(None));

        // Proximo applyPending com host conclui a troca e copia limitado a 200.
        assert!(storage.apply_pending(Some(&host)));
        let handler = storage.fluid_handler().unwrap();
        assert_eq!(handler.capacity(0), 200);
        assert_eq!(handler.amount_as_long(0), 200);
        assert!(storage.pending_fluid_tanks.is_none());
        assert!(storage.take_capability_changed());

        // Sem handler antigo nao ha copia a fazer: cria na hora mesmo sem host.
        let mut fresh = StorageRuntime::default();
        fresh.configure(None, &second, true);
        let handler = fresh.fluid_handler().expect("created without host");
        assert_eq!(handler.capacity(0), 200);
        assert!(fresh.pending_fluid_tanks.is_none());
        assert!(!fresh.take_capability_changed());
    }

    #[test]
    fn configure_without_host_snapshots_old_handler_before_external_mutation() {
        let host = fluid_host();
        let mut storage = StorageRuntime::default();
        let first = fluid_definition(vec![fluid_tank("tank", 1000, None)]);
        storage.configure(Some(&host), &first, true);
        let water = fluid_resource(&host, "minecraft:water", 1);
        storage
            .fluid_handler()
            .unwrap()
            .insert(&host, 0, Some(&water), 300);
        storage.take_capability_changed();

        let second = fluid_definition(vec![fluid_tank("tank", 1000, None)]);
        storage.configure(None, &second, true);
        assert!(storage.pending_fluid_tanks.is_some());

        // Mutacao externa no handler antigo depois do configure: o Java ja
        // teria congelado a copia no configure, entao o applyPending deve
        // copiar os 300 originais (nao os 100 restantes).
        let old = storage.fluid_handler().unwrap().clone();
        assert_eq!(old.extract(0, Some(&water), 200), 200);
        assert_eq!(old.amount_as_long(0), 100);

        assert!(storage.apply_pending(Some(&host)));
        let handler = storage.fluid_handler().unwrap();
        assert_eq!(handler.amount_as_long(0), 300);
        assert_eq!(handler.resource(0), Some(water));
        assert!(storage.pending_fluid_tanks.is_none());
    }

    #[test]
    fn configure_without_host_chains_stages_with_filters() {
        let host = fluid_host();
        let mut storage = StorageRuntime::default();
        let first = fluid_definition(vec![fluid_tank("tank", 1000, None)]);
        storage.configure(Some(&host), &first, true);
        let water = fluid_resource(&host, "minecraft:water", 1);
        storage
            .fluid_handler()
            .unwrap()
            .insert(&host, 0, Some(&water), 300);

        // Estagio 1 (sem host): tanque 0 filtrado para lava -> descarta a agua;
        // tanque novo em indice 1 recebe a agua (mesma fonte, indice 1 vazio).
        let filtered_lava = FluidFilter::Fluid {
            id: "minecraft:lava".to_string(),
            key: host.fluid_key("minecraft:lava"),
        };
        let second = fluid_definition(vec![
            fluid_tank("a", 1000, Some(filtered_lava)),
            fluid_tank("b", 1000, None),
        ]);
        storage.configure(None, &second, true);
        // Estagio 2 (sem host): um unico tanque sem filtro.
        let third = fluid_definition(vec![fluid_tank("only", 1000, None)]);
        storage.configure(None, &third, true);
        assert!(storage.pending_fluid_tanks.is_some());

        assert!(storage.apply_pending(Some(&host)));
        let handler = storage.fluid_handler().unwrap();
        assert_eq!(handler.tanks().len(), 1);
        assert_eq!(handler.tank(0).id, "only");
        // Estagio 1: indice 0 filtrado descartou agua; indice 1 (vazio na
        // fonte, pois a fonte original so tinha indice 0) nada recebeu.
        // Estagio 2 copia indice 0 (vazio) -> tanque final vazio.
        assert_eq!(handler.amount_as_long(0), 0);
        assert!(handler.resource(0).is_none());
    }

    #[test]
    fn configure_with_host_while_pending_copies_from_intermediate_handler() {
        let host = fluid_host();
        let mut storage = StorageRuntime::default();
        let first = fluid_definition(vec![fluid_tank("tank", 1000, None)]);
        storage.configure(Some(&host), &first, true);
        let water = fluid_resource(&host, "minecraft:water", 1);
        storage
            .fluid_handler()
            .unwrap()
            .insert(&host, 0, Some(&water), 300);

        // Estagio pendente limita a 150.
        let second = fluid_definition(vec![fluid_tank("tank", 150, None)]);
        storage.configure(None, &second, true);
        assert!(storage.pending_fluid_tanks.is_some());

        // Configure com host enquanto pendente: aplica o estagio (150) e copia
        // do intermediario para o tanque novo (1000), resultando em 150.
        let third = fluid_definition(vec![fluid_tank("tank", 1000, None)]);
        storage.configure(Some(&host), &third, true);
        assert!(storage.pending_fluid_tanks.is_none());
        let handler = storage.fluid_handler().unwrap();
        assert_eq!(handler.capacity(0), 1000);
        assert_eq!(handler.amount_as_long(0), 150);
    }

    #[test]
    fn configure_without_host_discards_pending_when_tanks_removed() {
        let host = fluid_host();
        let mut storage = StorageRuntime::default();
        let first = fluid_definition(vec![fluid_tank("tank", 1000, None)]);
        storage.configure(Some(&host), &first, true);
        let second = fluid_definition(vec![fluid_tank("tank", 500, None)]);
        storage.configure(None, &second, true);
        assert!(storage.pending_fluid_tanks.is_some());

        let no_fluids = fluid_definition(Vec::new());
        storage.configure(None, &no_fluids, true);
        assert!(storage.fluid_handler().is_none());
        assert!(storage.pending_fluid_tanks.is_none());
        assert!(!storage.apply_pending(Some(&host)));
    }

    #[test]
    fn capability_callback_sets_shared_signal_and_take_clears_it() {
        let host = fluid_host();
        let mut storage = StorageRuntime::default();
        let mut definition = energy_definition(1000, 200, 50);
        definition.fluid_tanks = vec![fluid_tank("tank", 100, None)];
        storage.configure(Some(&host), &definition, true);
        assert!(!storage.take_capability_changed());

        // Clone compartilha o sinal (o Runtime e' clonado no load/store).
        let mut clone = storage.clone();
        assert!(storage.energy_storage_mut().unwrap().receive(50) == 50);
        // Callback do storage mutado no clone? A energia e' por valor, mas o
        // callback aponta para o mesmo Arc<AtomicBool>.
        assert!(storage.take_capability_changed());
        assert!(!clone.take_capability_changed());

        assert!(clone.energy_storage_mut().unwrap().receive(10) == 10);
        assert!(storage.take_capability_changed());

        let water = fluid_resource(&host, "minecraft:water", 1);
        clone
            .fluid_handler()
            .unwrap()
            .insert(&host, 0, Some(&water), 10);
        assert!(storage.take_capability_changed());
    }

    #[test]
    fn same_tanks_checks_size_id_and_capacity() {
        let host = fluid_host();
        let mut storage = StorageRuntime::default();
        let definition = resource_definition("chemical", &[("gas", 100)]);
        storage.configure(Some(&host), &definition, true);
        let existing = storage.resource_storage("chemical").unwrap();
        assert!(same_tanks(
            existing,
            &[ResourceTankInfo::new("gas", 100)]
        ));
        assert!(!same_tanks(
            existing,
            &[ResourceTankInfo::new("gas", 101)]
        ));
        assert!(!same_tanks(
            existing,
            &[ResourceTankInfo::new("other", 100)]
        ));
        assert!(!same_tanks(
            existing,
            &[
                ResourceTankInfo::new("gas", 100),
                ResourceTankInfo::new("plasma", 100)
            ]
        ));
    }

    fn stored(kind: &str, tank: &str, id: &str, amount: i64) -> StoredResource {
        StoredResource::new(kind, tank, id, amount).expect("valid stored resource")
    }

    #[test]
    fn fill_ratio_averages_items_energy_fluids_and_resources() {
        let host = item_host();
        let mut definition = energy_definition(1000, 500, 50);
        definition.fluid_tanks = vec![fluid_tank("tank", 500, None)];
        definition.resource_configs.insert(
            "chemical".to_string(),
            mod_api::serde_json::json!([
                { "id": "gas", "capacity": 100 },
                { "id": "plasma", "capacity": 300 }
            ]),
        );
        definition.resource_tanks.insert(
            "chemical".to_string(),
            vec![
                ResourceTankInfo::new("gas", 100),
                ResourceTankInfo::new("plasma", 300),
            ],
        );
        let mut storage = StorageRuntime::default();
        storage.configure(Some(&host), &definition, true);

        // Itens: 2 slots base (limite 64): 32/128 = 0.25.
        let items = vec![Some(item_stack(&host, "minecraft:diamond", 32)), None];
        // Energia: 500/1000 = 0.5.
        assert_eq!(storage.energy_storage_mut().unwrap().receive(500), 500);
        // Fluido: 250/500 = 0.5.
        let water = fluid_resource(&host, "minecraft:water", 1);
        storage
            .fluid_handler()
            .unwrap()
            .insert(&host, 0, Some(&water), 250);
        // Recursos: 100/400 = 0.25.
        let chemical = storage.resource_storage("chemical").unwrap();
        assert_eq!(chemical.insert(0, "mekanism:oxygen", 100, false), 100);

        let expected = (0.25_f64 + 0.5 + 0.5 + 0.25) / 4.0;
        let ratio = storage.fill_ratio(Some(&definition), &items);
        assert!((ratio - expected).abs() < 1e-12, "ratio = {ratio}");

        // Sem inventario (slice vazia): media so das outras 3 categorias.
        let expected_without_items = (0.5_f64 + 0.5 + 0.25) / 3.0;
        let ratio = storage.fill_ratio(Some(&definition), &[]);
        assert!(
            (ratio - expected_without_items).abs() < 1e-12,
            "ratio = {ratio}"
        );
    }

    #[test]
    fn fill_ratio_item_slot_limits_and_clamping() {
        let host = item_host();
        let mut definition = base_definition();
        definition.item_slots = vec![
            item_slot("a", 10),
            item_slot("b", 20),
            item_slot("c", 5),
        ];
        let storage = StorageRuntime::default();
        let items = vec![
            Some(item_stack(&host, "minecraft:diamond", 50)),
            Some(item_stack(&host, "minecraft:stick", 7)),
            Some(item_stack(&host, "minecraft:diamond", 5)),
            None,
        ];
        // Limites dos 3 slots da definicao + 64 para o 4o slot: usado
        // 10 + 7 + 5 + 0 = 22; capacidade 10 + 20 + 5 + 64 = 99.
        let ratio = storage.fill_ratio(Some(&definition), &items);
        assert!((ratio - 22.0 / 99.0).abs() < 1e-12, "ratio = {ratio}");

        // Sem definicao (ou com item_slots vazio): todos os slots usam 64.
        let ratio = storage.fill_ratio(None, &items);
        assert!((ratio - 62.0 / 256.0).abs() < 1e-12, "ratio = {ratio}");
        let no_slots = base_definition();
        let ratio = storage.fill_ratio(Some(&no_slots), &items);
        assert!((ratio - 62.0 / 256.0).abs() < 1e-12, "ratio = {ratio}");

        // Slice menor que itemSlots: so os slots existentes contam.
        let ratio = storage.fill_ratio(Some(&definition), &items[..1]);
        assert!((ratio - 1.0).abs() < 1e-12, "ratio = {ratio}");
    }

    #[test]
    fn fill_ratio_is_zero_without_categories_or_capacity() {
        let host = fluid_host();
        let storage = StorageRuntime::default();
        assert_eq!(storage.fill_ratio(None, &[]), 0.0);

        // Slot com limite 0: capacidade 0 nao forma categoria.
        let mut zero_slot = base_definition();
        zero_slot.item_slots = vec![item_slot("zero", 0)];
        assert_eq!(storage.fill_ratio(Some(&zero_slot), &[None]), 0.0);

        // Energia com capacidade 0 nao forma categoria.
        let zero_energy = energy_definition(0, 0, 0);
        let mut storage = StorageRuntime::default();
        storage.configure(Some(&host), &zero_energy, true);
        assert!(storage.energy_storage().is_some());
        assert_eq!(storage.fill_ratio(Some(&zero_energy), &[]), 0.0);

        // Energia com capacidade > 0 e vazia: categoria existe, ratio 0.0.
        let positive = energy_definition(100, 100, 10);
        let mut storage = StorageRuntime::default();
        storage.configure(Some(&host), &positive, true);
        assert_eq!(storage.fill_ratio(Some(&positive), &[]), 0.0);

        // Cheia: 1.0.
        assert_eq!(storage.energy_storage_mut().unwrap().receive(100), 100);
        assert_eq!(storage.fill_ratio(Some(&positive), &[]), 1.0);
    }

    #[test]
    fn resource_snapshot_concatenates_all_storages_sorted_by_kind() {
        let host = fluid_host();
        let mut definition = resource_definition("chemical", &[("gas", 1000), ("plasma", 500)]);
        definition.resource_configs.insert(
            "mana".to_string(),
            mod_api::serde_json::json!([{ "id": "pool", "capacity": 200 }]),
        );
        definition
            .resource_tanks
            .insert("mana".to_string(), vec![ResourceTankInfo::new("pool", 200)]);
        let mut storage = StorageRuntime::default();
        storage.configure(Some(&host), &definition, true);
        storage
            .resource_storage("chemical")
            .unwrap()
            .insert(0, "mekanism:oxygen", 400, false);
        storage
            .resource_storage("mana")
            .unwrap()
            .insert(0, "ars_nouveau:source", 150, false);

        assert_eq!(
            storage.resource_snapshot(),
            vec![
                stored("chemical", "gas", "mekanism:oxygen", 400),
                stored("chemical", "plasma", "", 0),
                stored("mana", "pool", "ars_nouveau:source", 150),
            ]
        );
    }

    #[test]
    fn restore_resources_groups_by_kind_and_skips_unknown_kinds() {
        let host = fluid_host();
        let mut definition = resource_definition("chemical", &[("gas", 1000), ("plasma", 500)]);
        definition.resource_configs.insert(
            "mana".to_string(),
            mod_api::serde_json::json!([{ "id": "pool", "capacity": 200 }]),
        );
        definition
            .resource_tanks
            .insert("mana".to_string(), vec![ResourceTankInfo::new("pool", 200)]);
        let mut storage = StorageRuntime::default();
        storage.configure(Some(&host), &definition, true);

        let snapshot = vec![
            stored("mana", "pool", "ars_nouveau:source", 150),
            stored("chemical", "gas", "mekanism:oxygen", 400),
            stored("chemical", "gas", "mekanism:hydrogen", 250),
            stored("unknown", "tank", "x:y", 5),
            stored("chemical", "plasma", "mekanism:chlorine", 9999),
        ];
        storage.restore_resources(&snapshot);
        let chemical = storage.resource_storage("chemical").unwrap();
        // Mesmo tanque repetido: o ultimo `set` vence (ordem preservada).
        assert_eq!(chemical.resource_id(0), "mekanism:hydrogen");
        assert_eq!(chemical.amount(0), 250);
        // 9999 limitado a capacidade do tanque (500).
        assert_eq!(chemical.resource_id(1), "mekanism:chlorine");
        assert_eq!(chemical.amount(1), 500);
        let mana = storage.resource_storage("mana").unwrap();
        assert_eq!(mana.resource_id(0), "ars_nouveau:source");
        assert_eq!(mana.amount(0), 150);
        // `restore` chama `set`, que sinaliza onCapabilityChanged.
        assert!(storage.take_capability_changed());

        // Lista vazia e kinds sem storage: no-op sem notificar.
        storage.restore_resources(&[]);
        storage.restore_resources(&[stored("unknown", "tank", "x:y", 99)]);
        assert!(!storage.take_capability_changed());
        assert_eq!(chemical.amount(0), 250);
        assert_eq!(chemical.amount(1), 500);
    }

    struct CustomStorageType {
        id: &'static str,
        create_calls: std::sync::atomic::AtomicUsize,
    }

    impl crate::addons::MultiblockResourceType for CustomStorageType {
        fn id(&self) -> &str {
            self.id
        }

        fn create_storage(
            &self,
            definition: &MultiblockDefinition,
            config: Option<&mod_api::serde_json::Value>,
            on_changed: crate::callbacks::SharedCallback,
        ) -> MultiblockResourceStorage {
            self.create_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let hooks = ResourceStorageHooks::default()
                .with_resource_validator(|id| id.starts_with("test:"))
                .with_display_name(|id| mod_api::Text::literal(format!("W:{id}")))
                .with_color(|_| 0xFF00_FF00);
            crate::addons::build_generic_storage(
                self.id,
                config,
                definition.resource_tanks(self.id),
                on_changed,
                hooks,
            )
        }

        fn describe_tanks(
            &self,
            config: Option<&mod_api::serde_json::Value>,
        ) -> Vec<ResourceTankInfo> {
            crate::addons::describe_tanks_from_config(config)
        }

        fn validate_resource_id(&self, id: &str) -> Result<String, String> {
            if id.starts_with("test:") {
                Ok(id.to_string())
            } else {
                Err(format!("Invalid custom id: {id}"))
            }
        }

        fn display_name(&self, id: &str) -> mod_api::Text {
            mod_api::Text::literal(format!("W:{id}"))
        }

        fn color(&self, _id: &str) -> u32 {
            0xFF00_FF00
        }
    }

    #[test]
    fn resource_storages_use_registered_type_and_skip_unknown_kind() {
        let host = fluid_host();
        let custom = Arc::new(CustomStorageType {
            id: "test_ctrl_widgets",
            create_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        crate::addons::MultiblockAddons::register(custom.clone());

        let mut definition = resource_definition("test_ctrl_widgets", &[("tank", 250)]);
        definition.resource_configs.insert(
            "unknown_ctrl_kind".to_string(),
            mod_api::serde_json::json!([]),
        );
        definition.resource_tanks.insert(
            "unknown_ctrl_kind".to_string(),
            vec![ResourceTankInfo::new("ghost", 10)],
        );
        let mut storage = StorageRuntime::default();
        storage.configure(Some(&host), &definition, true);

        // Kind sem tipo registrado e' pulado (`continue`).
        assert!(storage.resource_storage("unknown_ctrl_kind").is_none());
        let widgets = storage
            .resource_storage("test_ctrl_widgets")
            .expect("registered kind storage");
        assert_eq!(widgets.size(), 1);
        assert_eq!(widgets.capacity(0), 250);
        assert_eq!(
            custom.create_calls.load(std::sync::atomic::Ordering::SeqCst),
            1
        );

        // Hooks do tipo: validacao, nome e cor.
        assert_eq!(widgets.insert(0, "other:bad", 10, false), 0);
        assert_eq!(widgets.insert(0, "test:fx", 100, false), 100);
        assert_eq!(widgets.display_name(0).plain(), "W:test:fx");
        assert_eq!(widgets.color(0), 0xFF00_FF00);
        // Callback do controlador ligado ao storage criado pelo tipo.
        assert!(storage.take_capability_changed());

        // Mesmos tanques: mantem instancia e estado (nao chama createStorage).
        storage.configure(Some(&host), &definition, true);
        assert_eq!(
            custom.create_calls.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(
            storage.resource_storage("test_ctrl_widgets").unwrap().amount(0),
            100
        );

        // Tanques diferentes: recria pelo tipo e restaura o snapshot.
        let resized = resource_definition("test_ctrl_widgets", &[("tank", 500)]);
        storage.configure(Some(&host), &resized, true);
        assert_eq!(
            custom.create_calls.load(std::sync::atomic::Ordering::SeqCst),
            2
        );
        let resized_storage = storage.resource_storage("test_ctrl_widgets").unwrap();
        assert_eq!(resized_storage.capacity(0), 500);
        assert_eq!(resized_storage.resource_id(0), "test:fx");
        assert_eq!(resized_storage.amount(0), 100);
        assert_eq!(resized_storage.display_name(0).plain(), "W:test:fx");
        assert_eq!(resized_storage.color(0), 0xFF00_FF00);
    }
}
