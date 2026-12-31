//! Tick de selecao/processamento de receitas (Fase 9.6).
//!
//! Porte de `MultiblockRecipeController.tick`, `resolveActiveRecipe`,
//! `findRecipe`, `startRecipe`, `reset` e do trecho de conclusao
//! (`completeRecipe` em laco de `threads`, sons `processing`/`finish`, escolha
//! da proxima receita). Reusa o planejamento/commit puro da 9.4
//! (`processing.rs`) e o estado ativo/NBT da 9.5 (`recipe_state.rs`).
//!
//! O nucleo [`tick`] e' puro/injetavel: recebe a fonte de receitas
//! ([`TickRecipes`]), os storages de fluido/energia/recurso ([`TickFluidStorage`],
//! [`TickEnergyStorage`], [`TickResourceStorages`]), o consumo de entidades
//! (`EntityConsumption`) e o ambiente de planejamento (`PlanEnvironment`).
//! Assim ele roda nos testes sem `RecipesHost`/mundo e a producao liga os
//! adaptadores do `Host` real em [`tick_server`].
//!
//! Contratos e ligacao de producao:
//! - Fluido/energia/recursos do BE (9.11-9.17) vivem em
//!   `state::Runtime::storage` ([`crate::storage_controller::StorageRuntime`]).
//!   [`tick_server`] e [`refresh_info_status_server`] os expoem ao nucleo puro
//!   por [`RuntimeFluidStorage`], [`RuntimeEnergyStorage`] e
//!   [`RuntimeResourceStorages`]; [`NoStorage`] fica so para testes/pontos sem
//!   mundo. Receita que pede storage ausente (definicao sem a capability) fica
//!   bloqueada por `hasStorageFor`/`canCompleteRecipe`, como no Java sem
//!   capability ligada, e nao "some" com itens.
//! - Entidades como insumo usam [`crate::entity_scan::WorldEntityConsumption`]
//!   (9.9): o scan roda sobre `Host` + `LevelRef`, acha as entidades vivas na
//!   area (`findEntityInputs`), e o descarte e' enfileirado durante o tick puro
//!   e executado no fim do `tick_server` (depois do spawn das saidas, como no
//!   Java). `infoStatus` usa o mesmo scan sem descartar nada.
//! - `owner.stopMotions()`/`ensureMotionsStarted()` sao registrados como
//!   [`MotionIntent`] no [`TickOutcome`] (o tick puro nao toca o host) e
//!   aplicados em [`tick_server`] via `HostMotionLifecycleHost`; a chamada a
//!   `recipeType() == null` do Java e' inalcancavel aqui porque o retorno
//!   antecipado `!definition.mtype.is_recipe()` cobre o mesmo caso.
//! - `tag_members` de tags de entidade continua vazio na producao (o Horizon
//!   nao expoe membros de tag; mesmo fallback da 9.4): para o plano, seletor
//!   `Tag` usa `entity_type_in_tag` na hora de casar candidatos (9.9); para
//!   `activeEntityTypes`/`refreshActiveEntityTypes`, o seletor `Tag` nao tem
//!   como enumerar membros e fica vazio, enquanto `Direct` usa
//!   `entity_type_exists`.

use std::collections::BTreeMap;
use std::sync::Arc;

use mod_api::{
    FluidResource, FluidStack, Host, ItemStack, LegacyRandom, LevelRef, RandomSource, ServerHost,
    SoundSource, SpawnReason, StructureRotation,
};

use infinity_nexus_core::utils::SoundUtils;

use crate::components::StoredResource;
use crate::definitions::types::{
    upgrade_math, ItemSlotRole, MultiblockDefinition, UpgradeBonus, UpgradeModifier,
};
use crate::processing::{
    self, CompleteRequest, EnergySnapshot, EntityConsumption, FluidTankSnapshot, HostOutputFactory,
    PlanEnergyStorage, PlanEnvironment, PlanFluidStorage, PlanOutputState, PlanRequest,
    PlannedEntity, RecipeInventory, ResourceStorage, ResourceStorageSet,
};
use crate::query::{BlockQuery, HostWorld};
use crate::recipe_state::{self, RecipeRuntime};
use crate::recipes::{
    self, EntityOutput, EntityTypeSelector, FluidOutput, ItemOutput, MultiblockRecipe,
    MultiblockRecipeInput, ResolvedIngredients,
};
use crate::state::{self, UpgradeRuntime};
use crate::storage::{MultiblockEnergyStorage, MultiblockFluidHandler, MultiblockResourceStorage};

/// Intervalo (ticks) do som de processamento (`PROCESSING_SOUND_INTERVAL`).
pub const PROCESSING_SOUND_INTERVAL: i32 = 20;

/// Lado efeito de motions pedido pelo tick de receita
/// (`owner.stopMotions()` / `owner.ensureMotionsStarted(serverLevel, definition)`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MotionIntent {
    #[default]
    None,
    Stop,
    EnsureStarted,
}

/// Resultado de um tick de receita.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickOutcome {
    /// O BE precisa ser marcado sujo/persistido (`owner.setChanged()` ou
    /// mutacao de inventario/storage/energia/fluidos/recursos).
    pub changed: bool,
    /// `syncClientState()` (`sendBlockUpdated` com `UPDATE_CLIENTS`): a lista
    /// `activeEntityTypes` mudou. Na producao vira `runtime.pending_sync`.
    pub sync: bool,
    /// Sons de maquina a tocar depois do tick, na ordem (`processing` ou
    /// `finish`), como ids de som completos.
    pub sounds: Vec<String>,
    /// `stopMotions`/`ensureMotionsStarted` a aplicar com host no fim do tick.
    pub motion: MotionIntent,
}

/// Dados de mundo/estrutura do tick de receita.
pub struct TickRequest<'a> {
    pub host: &'a dyn Host,
    /// `owner.serverLevel() != null`.
    pub level_available: bool,
    pub dimension: &'a str,
    pub definition: Option<&'a MultiblockDefinition>,
    pub formed: bool,
    pub controller_pos: [i32; 3],
    pub origin: [i32; 3],
    pub rotation: StructureRotation,
    pub members: &'a [[i32; 3]],
    /// Leitura de blocos para `refreshUpgrades` (`MultiblockUpgradeController`).
    pub query: &'a dyn BlockQuery,
}

/// Fonte de receitas do tick. Na producao usa o indice do `RecipesHost`
/// (`recipes::get`/`for_definition_id`); nos testes, um mapa em memoria.
pub trait TickRecipes {
    /// Receita ativa pelo id (`ResourceKey<Recipe>` do Java). No indice real
    /// so contem receitas do tipo `infinity_nexus_multiblock:multiblock`.
    fn get(&self, id: &str) -> Option<Arc<MultiblockRecipe>>;
    /// Receitas ativas de uma definicao na ordem do `RecipeManager`
    /// (`byType(RECIPE_TYPE)` filtrado por `recipe.definition == id`).
    fn for_definition(&self, definition_id: &str) -> Vec<Arc<MultiblockRecipe>>;
    /// Ingredientes resolvidos da receita (`MultiblockRecipe.matches`).
    fn resolve(&self, recipe: &MultiblockRecipe) -> ResolvedIngredients;
}

/// Adaptador de producao de [`TickRecipes`] sobre o `Host`/indice de receitas.
pub struct HostTickRecipes<'a> {
    host: &'a dyn Host,
}

impl<'a> HostTickRecipes<'a> {
    pub fn new(host: &'a dyn Host) -> Self {
        Self { host }
    }
}

impl TickRecipes for HostTickRecipes<'_> {
    fn get(&self, id: &str) -> Option<Arc<MultiblockRecipe>> {
        recipes::get(self.host, id)
    }

    fn for_definition(&self, definition_id: &str) -> Vec<Arc<MultiblockRecipe>> {
        recipes::for_definition_id(self.host, definition_id)
    }

    fn resolve(&self, recipe: &MultiblockRecipe) -> ResolvedIngredients {
        recipe.resolve_ingredients(self.host)
    }
}

// ---------------------------------------------------------------------------
// Storages injetaveis do tick
// ---------------------------------------------------------------------------

/// Tanques de fluido do BE (`owner.fluidHandler`).
pub trait TickFluidStorage {
    /// Todos os tanques na ordem do handler (vazio quando nao ha handler).
    fn tanks(&self) -> Vec<FluidTankSnapshot>;
    /// `fluidHandler.set(index, resource, amount)`. Devolve `true` quando o
    /// handler notificou `onChanged` (o `set` do fluido notifica sempre).
    fn set_tank(
        &mut self,
        index: usize,
        resource: Option<&FluidResource>,
        amount: i32,
    ) -> bool;
}

/// Storage de energia do BE (`owner.energyStorage`).
pub trait TickEnergyStorage {
    /// `None` = sem storage de energia (`energyStorage == null`).
    fn energy(&self) -> Option<EnergySnapshot>;
    /// `energyStorage.set(amount)`. Devolve `true` quando o valor mudou e o
    /// callback `onChanged` foi disparado.
    fn set_energy(&mut self, amount: i32) -> bool;
}

/// Mapa `kind -> MultiblockResourceStorage` do BE (`owner.resourceStorages`).
pub trait TickResourceStorages {
    /// Kinds presentes, na ordem de insercao (`LinkedHashMap`).
    fn kinds(&self) -> Vec<String>;
    /// Snapshot somente-leitura do storage `kind`, capturando tambem
    /// `accepts`/`space` para os `probe_ids` (ids de recurso das saidas da
    /// receita que esta sendo planejada). `None` quando o kind nao existe.
    fn view(&self, kind: &str, probe_ids: &[String]) -> Option<ResourceStorageSnapshot>;
    /// Acesso mutavel para extracao/insercao (`completeRecipe`/commit).
    fn storage_mut(&mut self, kind: &str) -> Option<&mut dyn ResourceStorage>;
}

/// Tanque capturado de um storage de recurso.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceTankSnapshot {
    pub tank: String,
    pub capacity: i64,
    pub id: String,
    pub amount: i64,
    pub accepts: Vec<bool>,
    pub space: Vec<i64>,
}

/// Snapshot imutavel de um `MultiblockResourceStorage` que implementa
/// [`ResourceStorage`] para o planejamento puro. Operacoes mutaveis devolvem
/// 0; as mutacoes reais vao pelo storage vivo em `storage_mut`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceStorageSnapshot {
    kind: String,
    per_resource_space: bool,
    requires_space_to_start: bool,
    probe_ids: Vec<String>,
    tanks: Vec<ResourceTankSnapshot>,
}

impl ResourceStorageSnapshot {
    /// Captura o estado atual de `storage` e as respostas de
    /// `accepts`/`space` para `probe_ids`.
    pub fn capture(storage: &dyn ResourceStorage, probe_ids: &[String]) -> Self {
        let per_resource_space = storage.per_resource_space();
        let requires_space_to_start = storage.requires_space_to_start();
        let mut tanks = Vec::with_capacity(storage.size());
        for index in 0..storage.size() {
            let accepts = probe_ids
                .iter()
                .map(|id| storage.accepts(index, id))
                .collect();
            let space = if per_resource_space {
                probe_ids
                    .iter()
                    .map(|id| storage.space(index, id).max(0))
                    .collect()
            } else {
                Vec::new()
            };
            tanks.push(ResourceTankSnapshot {
                tank: storage.tank_id(index),
                capacity: storage.capacity(index),
                id: storage.resource_id(index),
                amount: storage.amount(index),
                accepts,
                space,
            });
        }
        Self {
            kind: storage.kind().to_string(),
            per_resource_space,
            requires_space_to_start,
            probe_ids: probe_ids.to_vec(),
            tanks,
        }
    }

    fn probe_index(&self, resource_id: &str) -> Option<usize> {
        self.probe_ids.iter().position(|id| id == resource_id)
    }
}

impl ResourceStorage for ResourceStorageSnapshot {
    fn kind(&self) -> &str {
        &self.kind
    }

    fn size(&self) -> usize {
        self.tanks.len()
    }

    fn tank_id(&self, index: usize) -> String {
        self.tanks
            .get(index)
            .map(|tank| tank.tank.clone())
            .unwrap_or_default()
    }

    fn capacity(&self, index: usize) -> i64 {
        self.tanks.get(index).map(|tank| tank.capacity).unwrap_or(0)
    }

    fn amount(&self, index: usize) -> i64 {
        self.tanks.get(index).map(|tank| tank.amount).unwrap_or(0)
    }

    fn resource_id(&self, index: usize) -> String {
        self.tanks
            .get(index)
            .map(|tank| tank.id.clone())
            .unwrap_or_default()
    }

    fn accepts(&self, index: usize, resource_id: &str) -> bool {
        let Some(tank) = self.tanks.get(index) else {
            return false;
        };
        let Some(probe) = self.probe_index(resource_id) else {
            return false;
        };
        tank.accepts.get(probe).copied().unwrap_or(false)
    }

    fn space(&self, index: usize, resource_id: &str) -> i64 {
        let Some(tank) = self.tanks.get(index) else {
            return 0;
        };
        if !self.per_resource_space {
            return tank.capacity.saturating_sub(tank.amount).max(0);
        }
        let Some(probe) = self.probe_index(resource_id) else {
            return 0;
        };
        tank.space.get(probe).copied().unwrap_or(0).max(0)
    }

    fn per_resource_space(&self) -> bool {
        self.per_resource_space
    }

    fn requires_space_to_start(&self) -> bool {
        self.requires_space_to_start
    }

    fn insert(&mut self, _index: usize, _resource_id: &str, _amount: i64, _simulate: bool) -> i64 {
        0
    }

    fn extract(
        &mut self,
        _index: usize,
        _resource_id: &str,
        _amount: i64,
        _simulate: bool,
    ) -> i64 {
        0
    }

    fn snapshot(&self) -> Vec<StoredResource> {
        self.tanks
            .iter()
            .map(|tank| StoredResource {
                kind: self.kind.clone(),
                tank: tank.tank.clone(),
                id: if tank.amount > 0 {
                    tank.id.clone()
                } else {
                    String::new()
                },
                amount: tank.amount,
            })
            .collect()
    }
}

/// Storage vazio: usado em testes/pontos sem mundo. Implementa as tres
/// interfaces de storage (definicao sem capability bloqueia a receita).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoStorage;

impl TickFluidStorage for NoStorage {
    fn tanks(&self) -> Vec<FluidTankSnapshot> {
        Vec::new()
    }

    fn set_tank(
        &mut self,
        _index: usize,
        _resource: Option<&FluidResource>,
        _amount: i32,
    ) -> bool {
        false
    }
}

impl TickEnergyStorage for NoStorage {
    fn energy(&self) -> Option<EnergySnapshot> {
        None
    }

    fn set_energy(&mut self, _amount: i32) -> bool {
        false
    }
}

impl TickResourceStorages for NoStorage {
    fn kinds(&self) -> Vec<String> {
        Vec::new()
    }

    fn view(&self, _kind: &str, _probe_ids: &[String]) -> Option<ResourceStorageSnapshot> {
        None
    }

    fn storage_mut(&mut self, _kind: &str) -> Option<&mut dyn ResourceStorage> {
        None
    }
}

/// Adaptador de producao de [`TickFluidStorage`] sobre o
/// `runtime.storage.fluid_handler` (9.12/9.15). Sem handler = lista vazia.
pub(crate) struct RuntimeFluidStorage {
    handler: Option<MultiblockFluidHandler>,
}

impl RuntimeFluidStorage {
    pub(crate) fn new(handler: Option<MultiblockFluidHandler>) -> Self {
        Self { handler }
    }
}

impl TickFluidStorage for RuntimeFluidStorage {
    fn tanks(&self) -> Vec<FluidTankSnapshot> {
        let Some(handler) = &self.handler else {
            return Vec::new();
        };
        (0..handler.size())
            .map(|index| {
                FluidTankSnapshot::new(handler.resource(index), handler.amount_as_int(index))
            })
            .collect()
    }

    fn set_tank(
        &mut self,
        index: usize,
        resource: Option<&FluidResource>,
        amount: i32,
    ) -> bool {
        let Some(handler) = &self.handler else {
            return false;
        };
        handler.set(index, resource, amount);
        // `MultiblockFluidHandler.set` (FluidStacksResourceHandler) sempre
        // chama `onChanged` depois de gravar um indice valido.
        true
    }
}

/// Adaptador de producao de [`TickEnergyStorage`] sobre
/// `runtime.storage.energy_storage` (9.11/9.15). `None` = definicao sem
/// `energy` (`energyStorage == null` no Java).
pub(crate) struct RuntimeEnergyStorage<'a> {
    storage: Option<&'a mut MultiblockEnergyStorage>,
}

impl<'a> RuntimeEnergyStorage<'a> {
    pub(crate) fn new(storage: Option<&'a mut MultiblockEnergyStorage>) -> Self {
        Self { storage }
    }
}

impl TickEnergyStorage for RuntimeEnergyStorage<'_> {
    fn energy(&self) -> Option<EnergySnapshot> {
        self.storage.as_ref().map(|storage| EnergySnapshot {
            amount: storage.amount_as_long(),
            capacity: storage.capacity_as_long(),
        })
    }

    fn set_energy(&mut self, amount: i32) -> bool {
        self.storage
            .as_mut()
            .is_some_and(|storage| storage.set(amount))
    }
}

/// Adaptador de producao de [`TickResourceStorages`] sobre
/// `runtime.storage.resource_storages` (9.13/9.15; ordem deterministica por
/// kind, como documentado na 9.15).
pub(crate) struct RuntimeResourceStorages<'a> {
    storages: &'a mut BTreeMap<String, MultiblockResourceStorage>,
}

impl<'a> RuntimeResourceStorages<'a> {
    pub(crate) fn new(storages: &'a mut BTreeMap<String, MultiblockResourceStorage>) -> Self {
        Self { storages }
    }
}

impl TickResourceStorages for RuntimeResourceStorages<'_> {
    fn kinds(&self) -> Vec<String> {
        self.storages.keys().cloned().collect()
    }

    fn view(&self, kind: &str, probe_ids: &[String]) -> Option<ResourceStorageSnapshot> {
        let storage = self.storages.get(kind)?;
        Some(ResourceStorageSnapshot::capture(
            storage as &dyn ResourceStorage,
            probe_ids,
        ))
    }

    fn storage_mut(&mut self, kind: &str) -> Option<&mut dyn ResourceStorage> {
        self.storages
            .get_mut(kind)
            .map(|storage| storage as &mut dyn ResourceStorage)
    }
}

/// Envolve o storage de fluidos e registra `mutated` somente quando o
/// adaptador interno informa que o callback `onChanged` disparou.
struct TrackingFluids<'a> {
    inner: &'a mut dyn TickFluidStorage,
    mutated: bool,
}

impl TickFluidStorage for TrackingFluids<'_> {
    fn tanks(&self) -> Vec<FluidTankSnapshot> {
        self.inner.tanks()
    }

    fn set_tank(
        &mut self,
        index: usize,
        resource: Option<&FluidResource>,
        amount: i32,
    ) -> bool {
        let fired = self.inner.set_tank(index, resource, amount);
        self.mutated |= fired;
        fired
    }
}

impl PlanFluidStorage for TrackingFluids<'_> {
    fn set_tank(
        &mut self,
        index: usize,
        resource: Option<&FluidResource>,
        amount: i32,
    ) -> bool {
        TickFluidStorage::set_tank(self, index, resource, amount)
    }
}

/// Envolve o storage de energia e registra `mutated` somente quando o
/// `set` realmente mudou a energia (e disparou o callback do Java).
struct TrackingEnergy<'a> {
    inner: &'a mut dyn TickEnergyStorage,
    mutated: bool,
}

impl TickEnergyStorage for TrackingEnergy<'_> {
    fn energy(&self) -> Option<EnergySnapshot> {
        self.inner.energy()
    }

    fn set_energy(&mut self, amount: i32) -> bool {
        let fired = self.inner.set_energy(amount);
        self.mutated |= fired;
        fired
    }
}

impl PlanEnergyStorage for TrackingEnergy<'_> {
    fn set_energy(&mut self, amount: i32) -> bool {
        TickEnergyStorage::set_energy(self, amount)
    }
}

/// Pass-through que expoe um `&mut dyn TickResourceStorages` tambem como
/// `ResourceStorageSet` (o tick nao infere mais mudanca por acesso mutavel:
/// os efeitos reais vem dos retornos de `extract`/`insert` em
/// `complete_recipe_with_effects`).
struct ResourceSetAdapter<'a> {
    inner: &'a mut dyn TickResourceStorages,
}

impl TickResourceStorages for ResourceSetAdapter<'_> {
    fn kinds(&self) -> Vec<String> {
        self.inner.kinds()
    }

    fn view(&self, kind: &str, probe_ids: &[String]) -> Option<ResourceStorageSnapshot> {
        self.inner.view(kind, probe_ids)
    }

    fn storage_mut(&mut self, kind: &str) -> Option<&mut dyn ResourceStorage> {
        self.inner.storage_mut(kind)
    }
}

impl ResourceStorageSet for ResourceSetAdapter<'_> {
    fn storage_mut(&mut self, kind: &str) -> Option<&mut dyn ResourceStorage> {
        TickResourceStorages::storage_mut(self, kind)
    }
}

/// Envolve o inventario e registra `mutated` pelo retorno de callback de
/// `set`/`remove` (paridade com `MultiblockItemHandler`).
struct TrackingInventory<'a> {
    inner: &'a mut dyn RecipeInventory,
    mutated: bool,
}

impl RecipeInventory for TrackingInventory<'_> {
    fn get(&self, slot: usize) -> Option<ItemStack> {
        self.inner.get(slot)
    }

    fn set(&mut self, slot: usize, stack: Option<ItemStack>) -> bool {
        let fired = self.inner.set(slot, stack);
        self.mutated |= fired;
        fired
    }

    fn remove(&mut self, slot: usize, count: i32) -> bool {
        let fired = self.inner.remove(slot, count);
        self.mutated |= fired;
        fired
    }
}

/// Inventario do BE em fatia (`&mut [Option<ItemStack>]`) para o tick real.
struct SliceInventory<'a> {
    slots: &'a mut [Option<ItemStack>],
}

impl<'a> SliceInventory<'a> {
    fn new(slots: &'a mut [Option<ItemStack>]) -> Self {
        Self { slots }
    }
}

impl RecipeInventory for SliceInventory<'_> {
    fn get(&self, slot: usize) -> Option<ItemStack> {
        self.slots.get(slot).and_then(|stack| stack.clone())
    }

    /// `setItem` num slot valido sempre dispara o callback; slot fora do
    /// backing de 54 slots e' ignorado (guarda segura equivalente ao indice
    /// fora da faixa do `MultiblockItemHandler` configurado).
    fn set(&mut self, slot: usize, stack: Option<ItemStack>) -> bool {
        let Some(target) = self.slots.get_mut(slot) else {
            return false;
        };
        *target = stack;
        true
    }
}

// ---------------------------------------------------------------------------
// Estado de saida capturado para planOutputs/completeRecipe
// ---------------------------------------------------------------------------

fn probe_ids_for_kind(recipe: &MultiblockRecipe, kind: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for output in recipe.resource_outputs() {
        if output.kind == kind && !ids.iter().any(|id| id == &output.id) {
            ids.push(output.id.clone());
        }
    }
    ids
}

struct OutputStateData {
    output_items: Vec<Option<ItemStack>>,
    fluid_tanks: Vec<FluidTankSnapshot>,
    energy: Option<EnergySnapshot>,
    resource_snapshots: Vec<ResourceStorageSnapshot>,
}

impl OutputStateData {
    fn capture(
        recipe: &MultiblockRecipe,
        output_slots: &[usize],
        inventory: &dyn RecipeInventory,
        fluids: &dyn TickFluidStorage,
        energy: &dyn TickEnergyStorage,
        resources: &dyn TickResourceStorages,
    ) -> Self {
        let output_items = output_slots
            .iter()
            .map(|&slot| inventory.get(slot))
            .collect();
        let fluid_tanks = fluids.tanks();
        let energy = energy.energy();
        let mut resource_snapshots = Vec::new();
        for kind in resources.kinds() {
            let probes = probe_ids_for_kind(recipe, &kind);
            if let Some(snapshot) = resources.view(&kind, &probes) {
                resource_snapshots.push(snapshot);
            }
        }
        Self {
            output_items,
            fluid_tanks,
            energy,
            resource_snapshots,
        }
    }

    fn with_state<R>(&self, output_slots: &[usize], f: impl FnOnce(&PlanOutputState<'_>) -> R) -> R {
        let views: Vec<&dyn ResourceStorage> = self
            .resource_snapshots
            .iter()
            .map(|snapshot| snapshot as &dyn ResourceStorage)
            .collect();
        let state = PlanOutputState {
            output_slots,
            output_items: &self.output_items,
            fluid_tanks: &self.fluid_tanks,
            energy: self.energy,
            resource_storages: &views,
        };
        f(&state)
    }
}

fn build_recipe_input(
    inventory: &dyn RecipeInventory,
    input_slots: &[usize],
    fluids: &dyn TickFluidStorage,
    resources: &dyn TickResourceStorages,
) -> MultiblockRecipeInput {
    let items = input_slots
        .iter()
        .map(|&slot| inventory.get(slot))
        .collect();
    let fluids = fluids
        .tanks()
        .iter()
        .map(|tank| {
            if tank.amount <= 0 {
                return None;
            }
            let resource = tank.resource.as_ref()?;
            if resource.to_stack(1).key().is_none() {
                return None;
            }
            Some(resource.to_stack(tank.amount as u32))
        })
        .collect();
    let mut resources_stored = Vec::new();
    for kind in resources.kinds() {
        if let Some(view) = resources.view(&kind, &[]) {
            resources_stored.extend(view.snapshot());
        }
    }
    MultiblockRecipeInput::new(items, fluids, resources_stored)
}

fn bonus_for(
    upgrades: &UpgradeRuntime,
    definition: &MultiblockDefinition,
    modifier: UpgradeModifier,
) -> UpgradeBonus {
    if definition.upgrades.is_empty() || upgrades.counts.is_empty() {
        return UpgradeBonus::IDENTITY;
    }
    upgrade_math::combine(&definition.upgrades, modifier, &upgrades.counts)
}

fn has_storage_for_recipe(
    recipe: &MultiblockRecipe,
    energy_present: bool,
    resource_kinds: &[String],
) -> bool {
    recipe.has_storage_for(energy_present, |kind| {
        resource_kinds.iter().any(|existing| existing == kind)
    })
}

// ---------------------------------------------------------------------------
// infoStatus / recipeAvailability (Fase 9.8)
// ---------------------------------------------------------------------------

/// `MultiblockRecipeController.recipeAvailability` puro/injetavel: devolve
/// `[recipeStatus, dimensionStatus]`.
///
/// Percorre as receitas da definicao na ordem do indice (`byType(RECIPE_TYPE)`
/// filtrado por `recipe.definition == definition.id`), ignorando as que nao
/// aceitam a dimensao atual. Na primeira receita com storage de energia/recurso
/// suficiente, insumos casando (com o bonus de eficiencia) e inputs de
/// entidade satisfeitos devolve `[1, 1]`; senao `[0, 1]` se alguma receita
/// aceita a dimensao, ou `[0, 0]`.
#[allow(clippy::too_many_arguments)]
fn recipe_availability<E: EntityConsumption>(
    request: &TickRequest<'_>,
    definition: &MultiblockDefinition,
    upgrades: &UpgradeRuntime,
    inventory: &dyn RecipeInventory,
    fluids: &dyn TickFluidStorage,
    energy: &dyn TickEnergyStorage,
    resources: &dyn TickResourceStorages,
    recipes: &dyn TickRecipes,
    entities: &mut E,
) -> [i32; 2] {
    let input_slots = processing::slot_indices(Some(definition), ItemSlotRole::Input);
    let input = build_recipe_input(inventory, &input_slots, fluids, resources);
    let efficiency = bonus_for(upgrades, definition, UpgradeModifier::Efficiency);
    let energy_present = energy.energy().is_some();
    let resource_kinds = resources.kinds();
    let mut dimension = false;
    for recipe in recipes.for_definition(&definition.id) {
        if recipe.definition != definition.id {
            continue;
        }
        if !recipe.matches_dimension(request.dimension) {
            continue;
        }
        dimension = true;
        if !has_storage_for_recipe(&recipe, energy_present, &resource_kinds) {
            continue;
        }
        let resolved = recipes.resolve(&recipe);
        if !recipe.matches_resolved(
            &resolved,
            request.host,
            &input,
            request.dimension,
            false,
            efficiency,
        ) {
            continue;
        }
        if entities.find_entity_inputs(&recipe).is_some() {
            return [1, 1];
        }
    }
    [0, i32::from(dimension)]
}

/// `MultiblockRecipeController.infoStatus` (Fase 9.8), puro/injetavel.
///
/// Devolve `[recipeStatus, buildStatus, dimensionStatus]`:
/// - recipe: `0` indisponivel, `1` disponivel, `2` definicao nao-receita;
/// - build: `0` nao formado, `1` formado (`owner.isFormed()`);
/// - dimension: `0` nenhuma receita aceita a dimensao, `1` alguma aceita,
///   `2` definicao nao-receita.
///
/// Sem `serverLevel` (`level_available == false`) devolve `[0, 0, 0]` sem
/// tocar no cache. Com `gameTime` disponivel, o resultado e' cacheado por game
/// time (`cached_info_status`/`last_info_status_game_time`), como no Java;
/// sem game time (fallback de query), recalcula e atualiza o status cacheado
/// sem fixar a chave de tempo.
///
/// `[API]` O Java sempre le `level.getGameTime()`; quando o host/query nao
/// disponibiliza o tempo (`None`), este fallback recalcula a cada chamada e
/// preserva a chave cacheada sem explicitar a diferenca (testes
/// `info_status_caches_per_game_time_and_handles_missing_game_time`).
#[allow(clippy::too_many_arguments)]
pub fn info_status<E: EntityConsumption>(
    request: &TickRequest<'_>,
    runtime: &mut RecipeRuntime,
    upgrades: &UpgradeRuntime,
    inventory: &dyn RecipeInventory,
    fluids: &dyn TickFluidStorage,
    energy: &dyn TickEnergyStorage,
    resources: &dyn TickResourceStorages,
    recipes: &dyn TickRecipes,
    entities: &mut E,
) -> [i32; 3] {
    if !request.level_available {
        return [0, 0, 0];
    }
    let game_time = request.query.game_time();
    if let Some(game_time) = game_time {
        if game_time == runtime.last_info_status_game_time {
            return runtime.cached_info_status;
        }
        // Java grava `lastInfoStatusGameTime = gameTime` ANTES de calcular o
        // status (MultiblockRecipeController.java L195).
        runtime.last_info_status_game_time = game_time;
    }
    let (recipe_status, dimension_status) = match request.definition {
        None => (0, 0),
        Some(definition) if !definition.mtype.is_recipe() => (2, 2),
        Some(definition) => {
            let availability = recipe_availability(
                request,
                definition,
                upgrades,
                inventory,
                fluids,
                energy,
                resources,
                recipes,
                entities,
            );
            (availability[0], availability[1])
        }
    };
    let status = [
        recipe_status,
        if request.formed { 1 } else { 0 },
        dimension_status,
    ];
    runtime.cached_info_status = status;
    status
}

// ---------------------------------------------------------------------------
// Nucleo puro do tick
// ---------------------------------------------------------------------------

fn reset_recipe(runtime: &mut RecipeRuntime, outcome: &mut TickOutcome) {
    let had_entity_types = !runtime.active_entity_types.is_empty();
    let reset_occurred = recipe_state::reset(runtime);
    if reset_occurred {
        outcome.changed = true;
        // refreshActiveEntityTypes() dentro de reset() ve a lista virar vazia.
        if had_entity_types {
            outcome.sync = true;
        }
    }
}

fn refresh_entity_types<F, T>(
    runtime: &mut RecipeRuntime,
    entity_exists: &F,
    tag_members: &T,
    outcome: &mut TickOutcome,
) where
    F: Fn(&str) -> bool,
    T: Fn(&str) -> Vec<String>,
{
    if recipe_state::refresh_active_entity_types(
        runtime,
        |id| entity_exists(id),
        |tag| tag_members(tag),
    ) {
        outcome.sync = true;
    }
}

fn resolve_active_recipe<F, T>(
    request: &TickRequest<'_>,
    definition: &MultiblockDefinition,
    runtime: &mut RecipeRuntime,
    upgrades: &mut UpgradeRuntime,
    recipes: &dyn TickRecipes,
    entity_exists: &F,
    tag_members: &T,
    outcome: &mut TickOutcome,
) where
    F: Fn(&str) -> bool,
    T: Fn(&str) -> Vec<String>,
{
    let Some(recipe_id) = runtime.active_recipe_id.clone() else {
        reset_recipe(runtime, outcome);
        return;
    };
    if !definition.mtype.is_recipe() {
        reset_recipe(runtime, outcome);
        return;
    }
    let Some(recipe) = recipes.get(&recipe_id) else {
        reset_recipe(runtime, outcome);
        return;
    };
    if recipe.definition != definition.id || !recipe.matches_dimension(request.dimension) {
        reset_recipe(runtime, outcome);
        return;
    }
    runtime.active_recipe = Some(recipe.clone());
    if runtime.max_progress <= 0 {
        state::refresh_upgrades_into(
            request.query,
            upgrades,
            Some(definition),
            request.rotation,
            request.controller_pos,
        );
        let speed = bonus_for(upgrades, definition, UpgradeModifier::Speed);
        runtime.max_progress = upgrade_math::effective_ticks(recipe.time, speed);
    }
    refresh_entity_types(runtime, entity_exists, tag_members, outcome);
}

fn start_recipe<F, T>(
    request: &TickRequest<'_>,
    definition: &MultiblockDefinition,
    recipe: Arc<MultiblockRecipe>,
    runtime: &mut RecipeRuntime,
    upgrades: &mut UpgradeRuntime,
    entity_exists: &F,
    tag_members: &T,
    outcome: &mut TickOutcome,
) where
    F: Fn(&str) -> bool,
    T: Fn(&str) -> Vec<String>,
{
    runtime.active_recipe = Some(recipe.clone());
    runtime.active_recipe_id = Some(recipe.id.clone());
    state::refresh_upgrades_into(
        request.query,
        upgrades,
        Some(definition),
        request.rotation,
        request.controller_pos,
    );
    let speed = bonus_for(upgrades, definition, UpgradeModifier::Speed);
    runtime.max_progress = upgrade_math::effective_ticks(recipe.time, speed);
    runtime.progress = 0;
    let thread_bonus = bonus_for(upgrades, definition, UpgradeModifier::Thread);
    let threads = upgrade_math::threads(thread_bonus);
    runtime.active_threads = std::cmp::max(1, std::cmp::min(upgrade_math::MAX_THREADS, threads));
    let energy_bonus = bonus_for(upgrades, definition, UpgradeModifier::Energy);
    let per_craft = upgrade_math::effective_energy(i64::from(recipe.energy()), energy_bonus);
    runtime.active_energy_total = per_craft.wrapping_mul(i64::from(runtime.active_threads));
    refresh_entity_types(runtime, entity_exists, tag_members, outcome);
    // owner.ensureMotionsStarted(serverLevel, definition).
    outcome.motion = MotionIntent::EnsureStarted;
    outcome.changed = true;
}

fn find_recipe<E: EntityConsumption>(
    request: &TickRequest<'_>,
    definition: &MultiblockDefinition,
    input: &MultiblockRecipeInput,
    output_slots: &[usize],
    inventory: &dyn RecipeInventory,
    fluids: &dyn TickFluidStorage,
    energy: &dyn TickEnergyStorage,
    resources: &dyn TickResourceStorages,
    recipes: &dyn TickRecipes,
    output_bonus: UpgradeBonus,
    efficiency: UpgradeBonus,
    progress: i32,
    max_progress: i32,
    active_energy_total: i64,
    entities: &mut E,
    env: &mut dyn PlanEnvironment,
) -> Option<Arc<MultiblockRecipe>> {
    let candidates = recipes.for_definition(&definition.id);
    let energy_present = energy.energy().is_some();
    let resource_kinds = resources.kinds();
    let mut fallback: Option<Arc<MultiblockRecipe>> = None;
    for recipe in candidates {
        if recipe.definition != definition.id {
            continue;
        }
        if !has_storage_for_recipe(&recipe, energy_present, &resource_kinds) {
            continue;
        }
        let resolved = recipes.resolve(&recipe);
        if !recipe.matches_resolved(
            &resolved,
            request.host,
            input,
            request.dimension,
            false,
            efficiency,
        ) {
            continue;
        }
        if entities.find_entity_inputs(&recipe).is_none() {
            continue;
        }
        let plan_request = PlanRequest {
            recipe: &recipe,
            resolved: &resolved,
            input,
            definition: Some(definition),
            output_bonus,
            efficiency,
            roll_chance: false,
            progress,
            max_progress,
            active_energy_total,
        };
        let data = OutputStateData::capture(
            &recipe,
            output_slots,
            inventory,
            fluids,
            energy,
            resources,
        );
        let can_complete = data.with_state(output_slots, |state| {
            processing::can_complete_recipe(request.host, &plan_request, state, env)
        });
        if can_complete {
            return Some(recipe);
        }
        let requires_space = recipe.requires_space_to_start(|kind| {
            resources
                .view(kind, &[])
                .map(|storage| storage.requires_space_to_start())
        });
        if requires_space {
            continue;
        }
        if fallback.is_none() {
            fallback = Some(recipe);
        }
    }
    fallback
}

/// `MultiblockRecipeController.tick` puro/injetavel. Devolve o que o BE deve
/// fazer com o resultado (`changed`, `sync`, `sounds`) sem escrever no host.
///
/// `outcome.changed` segue apenas os `setChanged()` explicitos do Java
/// (`startRecipe` sempre, `reset` quando resetou, progresso no ramo linha 420,
/// bonus de energia com `energyCost == 0`) e os callbacks reais de storage
/// (inventario/fluido/energia); o ramo de conclusao sem proxima receita nao
/// chama `setChanged` por si so, salvo callbacks durante o commit/consumo.
/// Nao ha diff amplo de runtime nem rastreamento por acesso mutavel.
#[allow(clippy::too_many_arguments)]
pub fn tick<F, T, E>(
    request: &TickRequest<'_>,
    runtime: &mut RecipeRuntime,
    upgrades: &mut UpgradeRuntime,
    inventory: &mut dyn RecipeInventory,
    fluids: &mut dyn TickFluidStorage,
    energy: &mut dyn TickEnergyStorage,
    resources: &mut dyn TickResourceStorages,
    recipes: &dyn TickRecipes,
    entity_exists: F,
    tag_members: T,
    entities: &mut E,
    env: &mut dyn PlanEnvironment,
) -> TickOutcome
where
    F: Fn(&str) -> bool,
    T: Fn(&str) -> Vec<String>,
    E: EntityConsumption,
{
    let mut outcome = TickOutcome::default();
    if !request.level_available {
        return outcome;
    }
    let Some(definition) = request.definition else {
        reset_recipe(runtime, &mut outcome);
        return outcome;
    };
    if !definition.mtype.is_recipe() || !request.formed {
        reset_recipe(runtime, &mut outcome);
        return outcome;
    }

    let input_slots = processing::slot_indices(Some(definition), ItemSlotRole::Input);
    let output_slots = processing::slot_indices(Some(definition), ItemSlotRole::Output);

    let mut tracked_inventory = TrackingInventory {
        inner: inventory,
        mutated: false,
    };
    let mut tracked_fluids = TrackingFluids {
        inner: fluids,
        mutated: false,
    };
    let mut tracked_energy = TrackingEnergy {
        inner: energy,
        mutated: false,
    };
    let mut tracked_resources = ResourceSetAdapter { inner: resources };

    if runtime.active_recipe.is_none() && runtime.active_recipe_id.is_some() {
        resolve_active_recipe(
            request,
            definition,
            runtime,
            upgrades,
            recipes,
            &entity_exists,
            &tag_members,
            &mut outcome,
        );
    }

    let input = build_recipe_input(
        &tracked_inventory,
        &input_slots,
        &tracked_fluids,
        &tracked_resources,
    );

    if runtime.active_recipe.is_none() {
        if runtime.progress != 0
            || runtime.max_progress != 0
            || !runtime.active_entity_types.is_empty()
        {
            reset_recipe(runtime, &mut outcome);
        }
        let output_bonus = bonus_for(upgrades, definition, UpgradeModifier::Output);
        let efficiency = bonus_for(upgrades, definition, UpgradeModifier::Efficiency);
        let found = find_recipe(
            request,
            definition,
            &input,
            &output_slots,
            &tracked_inventory,
            &tracked_fluids,
            &tracked_energy,
            &tracked_resources,
            recipes,
            output_bonus,
            efficiency,
            runtime.progress,
            runtime.max_progress,
            runtime.active_energy_total,
            entities,
            env,
        );
        if let Some(recipe) = found {
            start_recipe(
                request,
                definition,
                recipe,
                runtime,
                upgrades,
                &entity_exists,
                &tag_members,
                &mut outcome,
            );
        } else {
            // Sem receita encontrada: `owner.stopMotions()`.
            outcome.motion = MotionIntent::Stop;
        }
    } else {
        let recipe = runtime
            .active_recipe
            .clone()
            .expect("active recipe checked above");
        // owner.ensureMotionsStarted(serverLevel, definition).
        outcome.motion = MotionIntent::EnsureStarted;
        let efficiency = bonus_for(upgrades, definition, UpgradeModifier::Efficiency);
        let output_bonus = bonus_for(upgrades, definition, UpgradeModifier::Output);
        let resource_kinds = tracked_resources.kinds();
        let energy_present = tracked_energy.energy().is_some();
        let invalid = runtime.max_progress <= 0
            || runtime.progress < 0
            || runtime.progress >= runtime.max_progress
            || !has_storage_for_recipe(&recipe, energy_present, &resource_kinds)
            || {
                let resolved = recipes.resolve(&recipe);
                !recipe.matches_resolved(
                    &resolved,
                    request.host,
                    &input,
                    request.dimension,
                    false,
                    efficiency,
                )
            }
            || entities.find_entity_inputs(&recipe).is_none();
        if invalid {
            reset_recipe(runtime, &mut outcome);
        } else {
            let resolved = recipes.resolve(&recipe);
            let plan_request = PlanRequest {
                recipe: &recipe,
                resolved: &resolved,
                input: &input,
                definition: Some(definition),
                output_bonus,
                efficiency,
                roll_chance: false,
                progress: runtime.progress,
                max_progress: runtime.max_progress,
                active_energy_total: runtime.active_energy_total,
            };
            let data = OutputStateData::capture(
                &recipe,
                &output_slots,
                &tracked_inventory,
                &tracked_fluids,
                &tracked_energy,
                &tracked_resources,
            );
            let can_complete = data.with_state(&output_slots, |state| {
                processing::can_complete_recipe(request.host, &plan_request, state, env)
            });
            if can_complete {
                let energy_cost = processing::energy_cost(
                    &recipe,
                    runtime.progress,
                    runtime.active_energy_total,
                    runtime.max_progress,
                );
                let mut energy_blocked = false;
                if energy_cost > 0 {
                    match tracked_energy.energy() {
                        None => energy_blocked = true,
                        Some(snapshot) if snapshot.amount < energy_cost => energy_blocked = true,
                        Some(snapshot) => {
                            let remaining = (snapshot.amount - energy_cost)
                                .min(i64::from(i32::MAX))
                                as i32;
                            TickEnergyStorage::set_energy(&mut tracked_energy, remaining);
                        }
                    }
                }
                if !energy_blocked {
                    runtime.progress = runtime.progress.wrapping_add(1);
                    if runtime.progress >= runtime.max_progress {
                        let max_threads =
                            upgrade_math::threads(bonus_for(upgrades, definition, UpgradeModifier::Thread));
                        let threads = std::cmp::max(1, runtime.active_threads.min(max_threads));
                        let mut completed = false;
                        for _ in 0..threads {
                            let resolved = recipes.resolve(&recipe);
                            let complete_request = CompleteRequest {
                                recipe: &recipe,
                                resolved: &resolved,
                                definition: Some(definition),
                                input_slots: &input_slots,
                                output_slots: &output_slots,
                                output_bonus,
                                efficiency,
                                progress: runtime.progress,
                                max_progress: runtime.max_progress,
                                active_energy_total: runtime.active_energy_total,
                            };
                            let data = OutputStateData::capture(
                                &recipe,
                                &output_slots,
                                &tracked_inventory,
                                &tracked_fluids,
                                &tracked_energy,
                                &tracked_resources,
                            );
                            let has_energy = tracked_energy.energy().is_some();
                            let (ok, effects) = data.with_state(&output_slots, |state| {
                                let energy_target: Option<&mut dyn PlanEnergyStorage> = if has_energy {
                                    Some(&mut tracked_energy)
                                } else {
                                    None
                                };
                                processing::complete_recipe_with_effects(
                                    request.host,
                                    &complete_request,
                                    state,
                                    &mut tracked_inventory,
                                    Some(&mut tracked_fluids),
                                    energy_target,
                                    &mut tracked_resources,
                                    entities,
                                    env,
                                )
                            });
                            if effects.changed() {
                                outcome.changed = true;
                            }
                            if !ok {
                                break;
                            }
                            completed = true;
                        }
                        runtime.progress = 0;
                        runtime.max_progress = 0;
                        runtime.active_recipe = None;
                        runtime.active_recipe_id = None;
                        runtime.active_threads = 1;
                        runtime.active_energy_total = 0;
                        refresh_entity_types(
                            runtime,
                            &entity_exists,
                            &tag_members,
                            &mut outcome,
                        );
                        if completed {
                            if let Some(sound) = &definition.sounds.finish {
                                outcome.sounds.push(sound.clone());
                            }
                        }
                        let next_input = build_recipe_input(
                            &tracked_inventory,
                            &input_slots,
                            &tracked_fluids,
                            &tracked_resources,
                        );
                        let next_output_bonus =
                            bonus_for(upgrades, definition, UpgradeModifier::Output);
                        let next_efficiency =
                            bonus_for(upgrades, definition, UpgradeModifier::Efficiency);
                        let next = find_recipe(
                            request,
                            definition,
                            &next_input,
                            &output_slots,
                            &tracked_inventory,
                            &tracked_fluids,
                            &tracked_energy,
                            &tracked_resources,
                            recipes,
                            next_output_bonus,
                            next_efficiency,
                            runtime.progress,
                            runtime.max_progress,
                            runtime.active_energy_total,
                            entities,
                            env,
                        );
                        if let Some(next_recipe) = next {
                            start_recipe(
                                request,
                                definition,
                                next_recipe,
                                runtime,
                                upgrades,
                                &entity_exists,
                                &tag_members,
                                &mut outcome,
                            );
                        } else {
                            // Sem proxima receita: `owner.stopMotions()`.
                            outcome.motion = MotionIntent::Stop;
                        }
                    } else {
                        if (runtime.progress - 1) % PROCESSING_SOUND_INTERVAL == 0 {
                            if let Some(sound) = &definition.sounds.processing {
                                outcome.sounds.push(sound.clone());
                            }
                        }
                        outcome.changed = true;
                    }
                }
            }
        }
    }

    // Callbacks de inventario/fluido/energia (inclui a deducao de energia do
    // tick e o commit de `completeRecipe`): exatamente onde o Java dispara
    // `setChanged`/`onCapabilityChanged`, sem diff amplo do runtime.
    if tracked_inventory.mutated || tracked_fluids.mutated || tracked_energy.mutated {
        outcome.changed = true;
    }
    outcome
}

// ---------------------------------------------------------------------------
// Producao: ambiente sobre o Host + orquestracao do server tick
// ---------------------------------------------------------------------------

struct HostPlanEnvironment<'a> {
    host: &'a dyn Host,
    level: Option<LevelRef>,
    definition: Option<&'a MultiblockDefinition>,
    formed: bool,
    controller_pos: [i32; 3],
    origin: [i32; 3],
    rotation: StructureRotation,
    members: &'a [[i32; 3]],
    rng: LegacyRandom,
    spawned: Vec<PlannedEntity>,
}

impl PlanEnvironment for HostPlanEnvironment<'_> {
    fn server_level_available(&self) -> bool {
        self.level.is_some()
    }

    fn next_float(&mut self) -> f32 {
        self.rng.next_float()
    }

    fn next_double(&mut self) -> f64 {
        self.rng.next_double()
    }

    fn item_template(&mut self, output: &ItemOutput) -> Option<ItemStack> {
        HostOutputFactory::new(self.host, None).item_template(output)
    }

    fn fluid_template(&mut self, output: &FluidOutput) -> Option<FluidStack> {
        HostOutputFactory::new(self.host, None).fluid_template(output)
    }

    fn entity_registry_available(&self) -> bool {
        self.level.is_some()
    }

    fn pick_entity_type(&mut self, selector: &EntityTypeSelector) -> Option<String> {
        let host = self.host;
        let rng = &mut self.rng;
        processing::pick_entity_type_from_host(host, selector, |_| Vec::new(), |bound| {
            let Ok(bound) = i32::try_from(bound) else {
                return 0;
            };
            rng.next_int_bound(bound).unwrap_or(0) as usize
        })
    }

    fn resolve_spawn_pos(&self, output: &EntityOutput) -> Option<[i32; 3]> {
        let context = processing::EntityWorldContext {
            host: self.host,
            level: self.level,
            definition: self.definition,
            formed: self.formed,
            controller_pos: self.controller_pos,
            origin: self.origin,
            rotation: self.rotation,
            members: self.members,
        };
        processing::resolve_entity_spawn_pos(&context, output)
    }

    fn spawn_entity(&mut self, entity: &PlannedEntity) {
        self.spawned.push(entity.clone());
    }
}

/// `playMachineSound` do Java (`MultiblockRecipeController`): toca cada som do
/// `TickOutcome` no centro do bloco controlador, `SoundSource.BLOCKS`, volume
/// 1.0 e pitch 1.0. O `SoundEvent.createVariableRangeEvent(soundId)` do Java
/// vira o proprio identifier canonico no `play_sound` do Horizon.
pub(crate) fn play_machine_sounds(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    sounds: &[String],
) {
    for sound in sounds {
        SoundUtils::play_sound(host, level, pos, SoundSource::Blocks, sound, 1.0, 1.0);
    }
}

/// `recipe().tick()` no servidor: monta os adaptadores do `Host`/BE, roda o
/// tick puro, toca os sons e grava/atualiza o NBT/`reply`/`pending_sync`.
///
/// O ticker do controlador (chamado por `structure::server_tick`) passa o NBT
/// do BE, o runtime em memoria e os itens do BE (`&mut [Option<ItemStack>]`).
///
/// `reply` reproduz o `setChanged` Java: `outcome.changed` (gatilhos explicitos
/// de `startRecipe`/progresso/`reset` e callbacks reais de storage) grava o
/// snapshot de receita e marca `reply`; `outcome.sync` liga `pending_sync`
/// (sync de capability a cada 5 ticks no `structure::service_tick`). O
/// controlador ainda sincroniza o NBT canonico a cada tick via
/// `persistence::save_into_nbt` (sem `save` de BE no Horizon, P6-1), que
/// devolve diff real e soma em `Changed`; a gravacao duplicada de receita
/// quando `outcome.changed` nao gera diff adicional.
pub(crate) fn tick_server(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    nbt: &mut mod_api::Compound,
    runtime: &mut state::Runtime,
    items: &mut [Option<ItemStack>],
    reply: &mut bool,
) {
    let definition = state::definition(nbt);
    let formed = state::formed(nbt);
    let origin = state::origin(nbt);
    let rotation = state::rotation(nbt);
    let members = state::members(nbt);
    let dimension = host.dimension();

    let initial_rng = level
        .random(&*host)
        .unwrap_or_else(|| LegacyRandom::new(0));
    let initial_rng_state = initial_rng.state();

    let (outcome, rng, spawned, discarded) = {
        let host_ref: &dyn Host = &*host;
        let query = HostWorld::from_host(host_ref, level);
        let recipes = HostTickRecipes::new(host_ref);
        let request = TickRequest {
            host: host_ref,
            level_available: true,
            dimension,
            definition: definition.as_deref(),
            formed,
            controller_pos: pos,
            origin,
            rotation,
            members: &members,
            query: &query,
        };
        let mut inventory = SliceInventory::new(items);
        // Fluido/energia/recursos do BE (9.11-9.17) ligados ao nucleo puro.
        let state::Runtime {
            recipe,
            upgrades,
            storage,
            ..
        } = &mut *runtime;
        let mut fluids = RuntimeFluidStorage::new(storage.fluid_handler.clone());
        let mut energy = RuntimeEnergyStorage::new(storage.energy_storage.as_mut());
        let mut resources = RuntimeResourceStorages::new(&mut storage.resource_storages);
        let context = processing::EntityWorldContext {
            host: host_ref,
            level: Some(level),
            definition: definition.as_deref(),
            formed,
            controller_pos: pos,
            origin,
            rotation,
            members: &members,
        };
        let world = crate::entity_scan::HostEntityWorld::new(host_ref, level);
        let mut entities = crate::entity_scan::WorldEntityConsumption::new(context, world);
        let mut env = HostPlanEnvironment {
            host: host_ref,
            level: Some(level),
            definition: definition.as_deref(),
            formed,
            controller_pos: pos,
            origin,
            rotation,
            members: &members,
            rng: initial_rng,
            spawned: Vec::new(),
        };
        let outcome = tick(
            &request,
            recipe,
            upgrades,
            &mut inventory,
            &mut fluids,
            &mut energy,
            &mut resources,
            &recipes,
            |id| host_ref.entity_type_exists(id),
            |_| Vec::new(),
            &mut entities,
            &mut env,
        );
        let discarded = entities.take_discarded();
        let HostPlanEnvironment { rng, spawned, .. } = env;
        (outcome, rng, spawned, discarded)
    };

    if rng.state() != initial_rng_state {
        let _ = level.set_random(&mut *host, rng);
    }

    for entity in spawned {
        let spawn_pos = [
            f64::from(entity.spawn_pos[0]) + 0.5,
            f64::from(entity.spawn_pos[1]),
            f64::from(entity.spawn_pos[2]) + 0.5,
        ];
        let _ = level.spawn_mob(
            &mut *host,
            &entity.entity_type,
            spawn_pos,
            SpawnReason::Spawner,
        );
    }

    // `completeRecipe` no Java roda `commitOutputPlan` (que ja spawnou as
    // saidas acima) e so entao descarta as entidades consumidas.
    for entity in discarded {
        let _ = entity.discard(&mut *host);
    }

    play_machine_sounds(host, level, pos, &outcome.sounds);

    match outcome.motion {
        MotionIntent::None => {}
        MotionIntent::Stop => {
            let stopped = {
                let mut lifecycle = crate::motion_entity::HostMotionLifecycleHost::new(host, level);
                runtime.motions.stop(Some(&mut lifecycle))
            };
            if stopped.changed {
                *reply = true;
            }
        }
        MotionIntent::EnsureStarted => {
            if let Some(definition) = definition.as_deref() {
                let origin = state::origin(nbt);
                let rotation = state::rotation(nbt);
                let definition_id = state::definition_id(nbt);
                let context = crate::motion_controller::CaptureContext {
                    origin,
                    rotation,
                    controller_pos: pos,
                    definition_id: definition_id.as_deref(),
                    definition,
                };
                let started = {
                    let mut lifecycle =
                        crate::motion_entity::HostMotionLifecycleHost::new(host, level);
                    runtime.motions.ensure_started(&mut lifecycle, &context)
                };
                if started.changed {
                    *reply = true;
                }
            }
        }
    }

    if outcome.changed {
        recipe_state::save_to_nbt(nbt, &runtime.recipe);
        *reply = true;
    }
    if outcome.sync {
        runtime.pending_sync = true;
    }
}

/// Atualiza `cached_info_status` do runtime (`infoStatus()` do Java) no fim do
/// `serverTick`, depois de receita/assembly/estados, para `menu::server_data`
/// publicar os 16 data slots com o status real.
///
/// Usa os mesmos adaptadores do [`tick_server`] sobre `runtime.storage`
/// (9.11-9.17); o scan de entidades e' o real (9.9), apenas consultado
/// (nenhuma entidade e' descartada no `infoStatus`).
pub(crate) fn refresh_info_status_server(
    host: &dyn Host,
    level: LevelRef,
    pos: [i32; 3],
    nbt: &mod_api::Compound,
    runtime: &mut state::Runtime,
    items: &mut [Option<ItemStack>],
) {
    let definition = state::definition(nbt);
    let formed = state::formed(nbt);
    let origin = state::origin(nbt);
    let rotation = state::rotation(nbt);
    let members = state::members(nbt);
    let dimension = host.dimension();
    let query = HostWorld::from_host(host, level);
    let recipes = HostTickRecipes::new(host);
    let request = TickRequest {
        host,
        level_available: true,
        dimension,
        definition: definition.as_deref(),
        formed,
        controller_pos: pos,
        origin,
        rotation,
        members: &members,
        query: &query,
    };
    let mut inventory = SliceInventory::new(items);
    let state::Runtime {
        recipe,
        upgrades,
        storage,
        ..
    } = &mut *runtime;
    let mut fluids = RuntimeFluidStorage::new(storage.fluid_handler.clone());
    let mut energy = RuntimeEnergyStorage::new(storage.energy_storage.as_mut());
    let mut resources = RuntimeResourceStorages::new(&mut storage.resource_storages);
    let context = processing::EntityWorldContext {
        host,
        level: Some(level),
        definition: definition.as_deref(),
        formed,
        controller_pos: pos,
        origin,
        rotation,
        members: &members,
    };
    let world = crate::entity_scan::HostEntityWorld::new(host, level);
    let mut entities = crate::entity_scan::WorldEntityConsumption::new(context, world);
    let _ = info_status(
        &request,
        recipe,
        upgrades,
        &mut inventory,
        &mut fluids,
        &mut energy,
        &mut resources,
        &recipes,
        &mut entities,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::{BTreeMap, HashMap, VecDeque};

    use mod_api::prelude::{BlockStatesHost, EntitiesHost, ItemsHost};
    use mod_api::testing::FakeHost;
    use mod_api::{
        BlockKey, BlockState, Compound, FluidKey, Identifier, ItemKey,
    };

    use crate::definitions::types::{
        BlockMatcher, CapabilityPorts, FaceSet, FluidTank, ItemFilter, ItemSlot, MatcherKind,
        MultiblockModel, MultiblockPattern, MultiblockShape, MultiblockSounds,
        MultiblockTextures, MultiblockType, MultiblockUpgrade, UpgradeCell,
        UpgradeMode,
    };
    use crate::recipes::{
        EnergyOutput, EntityIngredient, EntityOutput, FluidIngredient, FluidIngredientSpec,
        FluidOutput, ItemIngredient, ItemIngredientSpec, ItemOutput, RecipeIngredient,
        RecipeOutput, ResolvedFluidIngredient, ResolvedItemIngredient, ResourceIngredient,
        ResourceOutput,
    };

    // -----------------------------------------------------------------------
    // Host, definicoes, receitas e resolvedores
    // -----------------------------------------------------------------------

    fn test_host(items: &[&str], fluids: &[&str]) -> FakeHost {
        // `test_block_state` instala as partes da thread (com o bloco de teste);
        // precisa rodar antes de `resolve_items`, que publica a tabela de itens
        // nessas mesmas partes.
        let _ = test_block_state();
        let mut host = FakeHost::new();
        host.registries
            .resolve_items(
                items
                    .iter()
                    .map(|id| Identifier::parse(id).expect("valid item id")),
            )
            .expect("resolve fake items");
        host.registries
            .resolve_fluids(fluids.iter().copied())
            .expect("resolve fake fluids");
        host
    }

    fn item_key(host: &FakeHost, id: &str) -> ItemKey {
        host.item_key(&Identifier::parse(id).expect("valid item id"))
            .expect("resolved fake item")
    }

    fn fluid_key(host: &FakeHost, id: &str) -> FluidKey {
        host.fluid_key(id).expect("resolved fake fluid")
    }

    fn item_stack(host: &FakeHost, id: &str, count: u32) -> ItemStack {
        ItemStack::new(item_key(host, id), count).expect("nonzero item stack")
    }

    fn fluid_stack(host: &FakeHost, id: &str, amount: u32) -> FluidStack {
        FluidStack::new(fluid_key(host, id), amount)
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

    fn io_definition() -> MultiblockDefinition {
        let mut definition = base_definition();
        definition.item_slots = vec![
            slot(ItemSlotRole::Input, 64, None),
            slot(ItemSlotRole::Output, 64, None),
        ];
        definition
    }

    fn slot(role: ItemSlotRole, limit: i32, filter: Option<ItemFilter>) -> ItemSlot {
        ItemSlot {
            id: String::new(),
            role,
            limit,
            filter,
            insert_faces: FaceSet::ALL,
            extract_faces: FaceSet::ALL,
            position: None,
        }
    }

    fn recipe(
        id: &str,
        definition: &str,
        time: i32,
        inputs: Vec<RecipeIngredient>,
        outputs: Vec<RecipeOutput>,
    ) -> MultiblockRecipe {
        MultiblockRecipe {
            id: id.to_string(),
            definition: definition.to_string(),
            time,
            inputs,
            outputs,
            dimensions: Vec::new(),
        }
    }

    fn item_input(id: &str, count: i32) -> RecipeIngredient {
        RecipeIngredient::Item(ItemIngredient {
            ingredient: ItemIngredientSpec::Item(id.to_string()),
            count,
        })
    }

    fn fluid_input(id: &str, amount: i32) -> RecipeIngredient {
        RecipeIngredient::Fluid(FluidIngredient {
            ingredient: FluidIngredientSpec::Id(id.to_string()),
            amount,
        })
    }

    fn resource_input(kind: &str, id: &str, amount: i32) -> RecipeIngredient {
        RecipeIngredient::Resource(ResourceIngredient {
            kind: kind.to_string(),
            id: id.to_string(),
            amount,
        })
    }

    fn entity_input(selector: EntityTypeSelector, count: i32) -> RecipeIngredient {
        RecipeIngredient::Entity(EntityIngredient {
            selector,
            spawn: String::new(),
            count,
        })
    }

    fn item_output(id: &str, count: i32) -> RecipeOutput {
        RecipeOutput::Item(ItemOutput {
            id: id.to_string(),
            count,
            components: None,
            chance: 1.0,
            copy_input_components: false,
        })
    }

    fn fluid_output(id: &str, amount: i32) -> RecipeOutput {
        RecipeOutput::Fluid(FluidOutput {
            id: id.to_string(),
            amount,
            components: None,
            chance: 1.0,
        })
    }

    fn energy_output(amount: i32) -> RecipeOutput {
        RecipeOutput::Energy(EnergyOutput {
            amount,
            chance: 1.0,
        })
    }

    fn resource_output(kind: &str, id: &str, amount: i32, tank: &str) -> RecipeOutput {
        RecipeOutput::Resource(ResourceOutput {
            kind: kind.to_string(),
            id: id.to_string(),
            amount,
            tank: tank.to_string(),
            chance: 1.0,
        })
    }

    fn entity_output(selector: EntityTypeSelector, count: i32) -> RecipeOutput {
        RecipeOutput::Entity(EntityOutput {
            selector,
            spawn: String::new(),
            count,
            chance: 1.0,
        })
    }

    fn resolved_items(host: &FakeHost, ids: &[&str]) -> ResolvedIngredients {
        ResolvedIngredients {
            item: vec![ResolvedItemIngredient::Keys(
                ids.iter()
                    .map(|id| item_key(host, id))
                    .collect::<Vec<_>>()
                    .into(),
            )],
            fluid: Vec::new(),
        }
    }

    fn resolved_fluids(host: &FakeHost, ids: &[&str]) -> ResolvedIngredients {
        ResolvedIngredients {
            item: Vec::new(),
            fluid: vec![ResolvedFluidIngredient::Keys(
                ids.iter().map(|id| fluid_key(host, id)).collect(),
            )],
        }
    }

    fn active_runtime(recipe: &MultiblockRecipe, progress: i32, max_progress: i32) -> RecipeRuntime {
        RecipeRuntime {
            progress,
            max_progress,
            active_recipe_id: Some(recipe.id.clone()),
            active_recipe: Some(Arc::new(recipe.clone())),
            active_threads: 1,
            active_energy_total: 0,
            active_entity_types: Vec::new(),
            area_entity_counts: Vec::new(),
            last_area_entity_scan: recipe_state::INITIAL_AREA_ENTITY_SCAN,
            cached_info_status: [0, 0, 0],
            last_info_status_game_time: -1,
        }
    }

    fn speed_upgrade(factor: f64, max_blocks: i32) -> MultiblockUpgrade {
        stone_upgrade(UpgradeModifier::Speed, factor, max_blocks)
    }

    fn thread_upgrade(factor: f64, max_blocks: i32) -> MultiblockUpgrade {
        stone_upgrade(UpgradeModifier::Thread, factor, max_blocks)
    }

    fn energy_upgrade(factor: f64, max_blocks: i32) -> MultiblockUpgrade {
        stone_upgrade(UpgradeModifier::Energy, factor, max_blocks)
    }

    fn stone_upgrade(
        modifier: UpgradeModifier,
        factor: f64,
        max_blocks: i32,
    ) -> MultiblockUpgrade {
        modifier_upgrade(modifier, UpgradeMode::Additive, factor, max_blocks)
    }

    fn modifier_upgrade(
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

    fn with_upgrades(
        mut definition: MultiblockDefinition,
        upgrades: Vec<MultiblockUpgrade>,
    ) -> MultiblockDefinition {
        definition.pattern.upgrade_cells = vec![UpgradeCell {
            x: 0,
            y: 1,
            z: 0,
            symbol: 'U',
        }];
        definition.upgrades = upgrades;
        definition
    }

    fn decode_shipped_definition(name: &str, text: &str) -> MultiblockDefinition {
        use crate::definitions::parse::{decode_and_create, RegistrySnapshot};
        use std::collections::HashSet;
        use mod_api::serde_json::Value;

        let value: Value = mod_api::serde_json::from_str(text).expect("valid definition JSON");
        let raw = value.as_object().expect("definition object").clone();
        let id = Identifier::parse(
            raw.get("id")
                .and_then(Value::as_str)
                .expect("definition id"),
        )
        .expect("valid definition id");
        let mut blocks = HashSet::new();
        if let Some(Value::Object(pattern)) = raw.get("pattern") {
            if let Some(Value::Object(matchers)) = pattern.get("matchers") {
                for matcher in matchers.values() {
                    match matcher {
                        Value::String(text) if !text.starts_with('#') && text.contains(':') => {
                            blocks.insert(text.clone());
                        }
                        Value::Object(obj) => {
                            if let Some(Value::String(block)) = obj.get("block") {
                                blocks.insert(block.clone());
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        if let Some(Value::Object(upgrades)) = raw.get("upgrades") {
            if let Some(Value::Array(boosters)) = upgrades.get("boosters") {
                for booster in boosters {
                    let Some(matcher) = booster.get("matcher") else {
                        continue;
                    };
                    match matcher {
                        Value::String(text) if !text.starts_with('#') && text.contains(':') => {
                            blocks.insert(text.clone());
                        }
                        Value::Object(obj) => {
                            if let Some(Value::String(block)) = obj.get("block") {
                                blocks.insert(block.clone());
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        let snapshot = RegistrySnapshot {
            blocks,
            ..Default::default()
        };
        decode_and_create(&id, &raw, &snapshot).unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    // -----------------------------------------------------------------------
    // Receitas em memoria e fakes de mundo/storage
    // -----------------------------------------------------------------------

    #[derive(Default)]
    struct TestRecipes {
        by_id: HashMap<String, Arc<MultiblockRecipe>>,
        by_definition: HashMap<String, Vec<Arc<MultiblockRecipe>>>,
        resolved: HashMap<String, ResolvedIngredients>,
    }

    impl TestRecipes {
        fn add(&mut self, recipe: MultiblockRecipe, resolved: ResolvedIngredients) {
            let recipe = Arc::new(recipe);
            self.by_definition
                .entry(recipe.definition.clone())
                .or_default()
                .push(Arc::clone(&recipe));
            self.resolved.insert(recipe.id.clone(), resolved);
            self.by_id.insert(recipe.id.clone(), recipe);
        }
    }

    impl TickRecipes for TestRecipes {
        fn get(&self, id: &str) -> Option<Arc<MultiblockRecipe>> {
            self.by_id.get(id).cloned()
        }

        fn for_definition(&self, definition_id: &str) -> Vec<Arc<MultiblockRecipe>> {
            self.by_definition
                .get(definition_id)
                .cloned()
                .unwrap_or_default()
        }

        fn resolve(&self, recipe: &MultiblockRecipe) -> ResolvedIngredients {
            self.resolved.get(&recipe.id).cloned().unwrap_or_default()
        }
    }

    #[derive(Default)]
    struct TestInventory {
        slots: Vec<Option<ItemStack>>,
        set_calls: usize,
    }

    impl TestInventory {
        fn new(slots: Vec<Option<ItemStack>>) -> Self {
            Self {
                slots,
                set_calls: 0,
            }
        }
    }

    impl RecipeInventory for TestInventory {
        fn get(&self, slot: usize) -> Option<ItemStack> {
            self.slots.get(slot).cloned().flatten()
        }

        fn set(&mut self, slot: usize, stack: Option<ItemStack>) -> bool {
            self.set_calls += 1;
            if slot >= self.slots.len() {
                self.slots.resize(slot + 1, None);
            }
            self.slots[slot] = stack;
            true
        }
    }

    struct TestFluids {
        tanks: Vec<(Option<FluidResource>, i32)>,
        set_calls: Vec<(usize, Option<FluidResource>, i32)>,
        notify: bool,
    }

    impl Default for TestFluids {
        fn default() -> Self {
            Self {
                tanks: Vec::new(),
                set_calls: Vec::new(),
                notify: true,
            }
        }
    }

    impl TestFluids {
        fn with_tank(resource: Option<FluidResource>, amount: i32) -> Self {
            Self {
                tanks: vec![(resource, amount)],
                set_calls: Vec::new(),
                notify: true,
            }
        }
    }

    impl TickFluidStorage for TestFluids {
        fn tanks(&self) -> Vec<FluidTankSnapshot> {
            self.tanks
                .iter()
                .map(|(resource, amount)| FluidTankSnapshot::new(resource.clone(), *amount))
                .collect()
        }

        fn set_tank(
            &mut self,
            index: usize,
            resource: Option<&FluidResource>,
            amount: i32,
        ) -> bool {
            self.set_calls.push((index, resource.cloned(), amount));
            if index >= self.tanks.len() {
                self.tanks.resize(index + 1, (None, 0));
            }
            self.tanks[index] = (resource.cloned(), amount);
            // `MultiblockFluidHandler.set` notifica sempre (mesmo valor igual),
            // a menos que o fake seja criado com `without_notify`.
            self.notify
        }
    }

    #[derive(Default)]
    struct TestEnergy {
        present: bool,
        amount: i64,
        capacity: i64,
        set_calls: Vec<i32>,
    }

    impl TestEnergy {
        fn new(amount: i64, capacity: i64) -> Self {
            Self {
                present: true,
                amount,
                capacity,
                set_calls: Vec::new(),
            }
        }
    }

    impl TickEnergyStorage for TestEnergy {
        fn energy(&self) -> Option<EnergySnapshot> {
            self.present.then_some(EnergySnapshot {
                amount: self.amount,
                capacity: self.capacity,
            })
        }

        fn set_energy(&mut self, amount: i32) -> bool {
            self.set_calls.push(amount);
            let changed = self.present && self.amount != i64::from(amount);
            self.amount = i64::from(amount);
            changed
        }
    }

    #[derive(Clone, Debug)]
    struct TestTank {
        id: String,
        capacity: i64,
        amount: i64,
        resource: String,
        accepted: Option<String>,
    }

    impl TestTank {
        fn new(id: &str, capacity: i64) -> Self {
            Self {
                id: id.to_string(),
                capacity,
                amount: 0,
                resource: String::new(),
                accepted: None,
            }
        }

        fn filled(mut self, resource: &str, amount: i64) -> Self {
            self.resource = resource.to_string();
            self.amount = amount;
            self
        }

        fn accepting(mut self, resource: &str) -> Self {
            self.accepted = Some(resource.to_string());
            self
        }
    }

    struct TestStorage {
        kind: String,
        tanks: Vec<TestTank>,
        per_resource: bool,
        requires_space: bool,
        inserts: Vec<(usize, String, i64, bool)>,
        extracts: Vec<(usize, String, i64, bool)>,
    }

    impl TestStorage {
        fn new(kind: &str, tanks: Vec<TestTank>) -> Self {
            Self {
                kind: kind.to_string(),
                tanks,
                per_resource: false,
                requires_space: false,
                inserts: Vec::new(),
                extracts: Vec::new(),
            }
        }

        fn requires_space(mut self) -> Self {
            self.requires_space = true;
            self
        }
    }

    impl ResourceStorage for TestStorage {
        fn kind(&self) -> &str {
            &self.kind
        }

        fn size(&self) -> usize {
            self.tanks.len()
        }

        fn tank_id(&self, index: usize) -> String {
            self.tanks[index].id.clone()
        }

        fn capacity(&self, index: usize) -> i64 {
            self.tanks[index].capacity
        }

        fn amount(&self, index: usize) -> i64 {
            self.tanks[index].amount
        }

        fn resource_id(&self, index: usize) -> String {
            self.tanks[index].resource.clone()
        }

        fn accepts(&self, index: usize, resource_id: &str) -> bool {
            self.tanks[index]
                .accepted
                .as_deref()
                .is_none_or(|accepted| accepted == resource_id)
        }

        fn space(&self, index: usize, resource_id: &str) -> i64 {
            let tank = &self.tanks[index];
            if tank.resource == resource_id || tank.resource.is_empty() {
                (tank.capacity - tank.amount).max(0)
            } else {
                tank.capacity.max(0)
            }
        }

        fn per_resource_space(&self) -> bool {
            self.per_resource
        }

        fn requires_space_to_start(&self) -> bool {
            self.requires_space
        }

        fn insert(&mut self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
            self.inserts
                .push((index, resource_id.to_string(), amount, simulate));
            if simulate {
                return amount;
            }
            let tank = &mut self.tanks[index];
            let moved = amount.min((tank.capacity - tank.amount).max(0)).max(0);
            if moved > 0 {
                tank.resource = resource_id.to_string();
                tank.amount += moved;
            }
            moved
        }

        fn extract(&mut self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
            self.extracts
                .push((index, resource_id.to_string(), amount, simulate));
            let tank = &mut self.tanks[index];
            if tank.resource != resource_id {
                return 0;
            }
            let moved = amount.min(tank.amount).max(0);
            if !simulate && moved > 0 {
                tank.amount -= moved;
                if tank.amount == 0 {
                    tank.resource.clear();
                }
            }
            moved
        }

        fn snapshot(&self) -> Vec<StoredResource> {
            self.tanks
                .iter()
                .map(|tank| StoredResource {
                    kind: self.kind.clone(),
                    tank: tank.id.clone(),
                    id: if tank.amount > 0 {
                        tank.resource.clone()
                    } else {
                        String::new()
                    },
                    amount: tank.amount,
                })
                .collect()
        }
    }

    #[derive(Default)]
    struct TestResources {
        storages: Vec<TestStorage>,
    }

    impl TestResources {
        fn with(storage: TestStorage) -> Self {
            Self {
                storages: vec![storage],
            }
        }
    }

    impl TickResourceStorages for TestResources {
        fn kinds(&self) -> Vec<String> {
            self.storages
                .iter()
                .map(|storage| storage.kind.clone())
                .collect()
        }

        fn view(&self, kind: &str, probe_ids: &[String]) -> Option<ResourceStorageSnapshot> {
            self.storages
                .iter()
                .find(|storage| storage.kind == kind)
                .map(|storage| ResourceStorageSnapshot::capture(storage, probe_ids))
        }

        fn storage_mut(&mut self, kind: &str) -> Option<&mut dyn ResourceStorage> {
            self.storages
                .iter_mut()
                .find(|storage| storage.kind == kind)
                .map(|storage| storage as &mut dyn ResourceStorage)
        }
    }

    /// Fake de entidades: por padrao aceita qualquer receita; `none()` aceita
    /// receitas sem input de entidade e recusa as que exigem entidade (como
    /// `UnavailableEntityInputs`); `fail_after(n)` aceita as `n` primeiras
    /// chamadas e falha depois.
    struct TestEntities {
        result: Option<Vec<String>>,
        fail_after: Option<usize>,
        calls: usize,
        discarded: Vec<String>,
    }

    impl TestEntities {
        fn some(entities: Vec<String>) -> Self {
            Self {
                result: Some(entities),
                fail_after: None,
                calls: 0,
                discarded: Vec::new(),
            }
        }

        fn none() -> Self {
            Self {
                result: None,
                fail_after: None,
                calls: 0,
                discarded: Vec::new(),
            }
        }

        fn fail_after(fail_after: usize) -> Self {
            Self {
                result: Some(Vec::new()),
                fail_after: Some(fail_after),
                calls: 0,
                discarded: Vec::new(),
            }
        }
    }

    impl Default for TestEntities {
        fn default() -> Self {
            Self::some(Vec::new())
        }
    }

    impl EntityConsumption for TestEntities {
        type Entity = String;

        fn find_entity_inputs(&mut self, recipe: &MultiblockRecipe) -> Option<Vec<String>> {
            self.calls += 1;
            if let Some(limit) = self.fail_after {
                if self.calls > limit {
                    return None;
                }
            }
            match &self.result {
                Some(found) => Some(found.clone()),
                // `none()`: receitas sem input de entidade passam; as que exigem
                // entidade falham (como `UnavailableEntityInputs`).
                None => recipe.entity_inputs().next().is_none().then(Vec::new),
            }
        }

        fn discard_entity(&mut self, entity: String) {
            self.discarded.push(entity);
        }
    }

    struct TestEnv {
        server_level: bool,
        registry_available: bool,
        floats: VecDeque<f32>,
        doubles: VecDeque<f64>,
        item_templates: HashMap<String, ItemStack>,
        fluid_templates: HashMap<String, FluidStack>,
        picks: VecDeque<Option<String>>,
        spawn_pos: Option<[i32; 3]>,
        spawned: Vec<PlannedEntity>,
    }

    impl Default for TestEnv {
        fn default() -> Self {
            Self {
                server_level: true,
                registry_available: true,
                floats: VecDeque::new(),
                doubles: VecDeque::new(),
                item_templates: HashMap::new(),
                fluid_templates: HashMap::new(),
                picks: VecDeque::new(),
                spawn_pos: Some([4, 5, 6]),
                spawned: Vec::new(),
            }
        }
    }

    impl TestEnv {
        fn item_template(mut self, host: &FakeHost, id: &str, count: u32) -> Self {
            self.item_templates
                .insert(id.to_string(), item_stack(host, id, count));
            self
        }

        fn fluid_template(mut self, host: &FakeHost, id: &str, amount: u32) -> Self {
            self.fluid_templates
                .insert(id.to_string(), fluid_stack(host, id, amount));
            self
        }
    }

    impl PlanEnvironment for TestEnv {
        fn server_level_available(&self) -> bool {
            self.server_level
        }

        fn next_float(&mut self) -> f32 {
            self.floats.pop_front().unwrap_or(0.0)
        }

        fn next_double(&mut self) -> f64 {
            self.doubles.pop_front().unwrap_or(0.0)
        }

        fn item_template(&mut self, output: &ItemOutput) -> Option<ItemStack> {
            self.item_templates.get(&output.id).cloned()
        }

        fn fluid_template(&mut self, output: &FluidOutput) -> Option<FluidStack> {
            self.fluid_templates.get(&output.id).cloned()
        }

        fn entity_registry_available(&self) -> bool {
            self.registry_available
        }

        fn pick_entity_type(&mut self, _selector: &EntityTypeSelector) -> Option<String> {
            self.picks
                .pop_front()
                .unwrap_or_else(|| Some("minecraft:pig".to_string()))
        }

        fn resolve_spawn_pos(&self, _output: &EntityOutput) -> Option<[i32; 3]> {
            self.spawn_pos
        }

        fn spawn_entity(&mut self, entity: &PlannedEntity) {
            self.spawned.push(entity.clone());
        }
    }

    /// `BlockState` real para os upgrades (`parts_installation` + tabela de
    /// teste), igual ao fixture de `structure.rs`.
    fn test_block_state() -> BlockState {
        use horizon_mod_runtime::block_definitions::BlockDefinition;
        // As partes de teste sao thread-local: cada thread de teste instala a
        // sua uma unica vez (instalar de novo apagaria a tabela de itens).
        thread_local! {
            static STATE: std::cell::OnceCell<BlockState> = const { std::cell::OnceCell::new() };
        }
        STATE.with(|state| {
            *state.get_or_init(|| {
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
            })
        })
    }

    struct TestQuery {
        dimension: String,
        state: Option<BlockState>,
        matching_block: Option<String>,
        /// Quando `Some`, `block_state` so devolve `state` nessas posicoes
        /// (para contar upgrades por celula/rotacao).
        positions: Option<Vec<[i32; 3]>>,
        /// `level.getGameTime()` devolvido pela query.
        game_time: Option<i64>,
    }

    impl TestQuery {
        fn empty() -> Self {
            Self {
                dimension: "minecraft:overworld".to_string(),
                state: None,
                matching_block: None,
                positions: None,
                game_time: Some(0),
            }
        }

        fn matching(block_id: &str) -> Self {
            Self {
                dimension: "minecraft:overworld".to_string(),
                state: Some(test_block_state()),
                matching_block: Some(block_id.to_string()),
                positions: None,
                game_time: Some(0),
            }
        }

        fn matching_at(block_id: &str, positions: Vec<[i32; 3]>) -> Self {
            Self {
                dimension: "minecraft:overworld".to_string(),
                state: Some(test_block_state()),
                matching_block: Some(block_id.to_string()),
                positions: Some(positions),
                game_time: Some(0),
            }
        }

        fn with_game_time(mut self, game_time: Option<i64>) -> Self {
            self.game_time = game_time;
            self
        }
    }

    impl BlockQuery for TestQuery {
        fn block_state(&self, pos: [i32; 3]) -> Option<BlockState> {
            match &self.positions {
                Some(positions) if !positions.contains(&pos) => None,
                _ => self.state,
            }
        }

        fn block_state_id(&self, _name: &str) -> Option<BlockState> {
            self.state
        }

        fn block_state_default(&self, _block: BlockKey) -> Option<BlockState> {
            self.state
        }

        fn block_in_tag(&self, _block: BlockKey, _tag: &str) -> Option<bool> {
            Some(false)
        }

        fn block_name(&self, _block: BlockKey) -> Option<String> {
            self.matching_block.clone()
        }

        fn block_is(&self, _block: BlockKey, id: &str) -> bool {
            self.matching_block.as_deref() == Some(id)
        }

        fn state_property(&self, _state: BlockState, _key: &str) -> Option<String> {
            None
        }

        fn state_with_property(
            &self,
            state: BlockState,
            _key: &str,
            _value: &str,
        ) -> Option<BlockState> {
            Some(state)
        }

        fn rotated(
            &self,
            state: BlockState,
            _pos: [i32; 3],
            _rotation: StructureRotation,
        ) -> Option<BlockState> {
            Some(state)
        }

        fn replaceable(&self, _state: BlockState) -> Option<bool> {
            Some(false)
        }

        fn block_entity_data_at(&self, _pos: [i32; 3]) -> Option<Compound> {
            None
        }

        fn is_loaded(&self, _pos: [i32; 3]) -> bool {
            true
        }

        fn game_time(&self) -> Option<i64> {
            self.game_time
        }

        fn dimension(&self) -> &str {
            &self.dimension
        }
    }

    struct RequestSpec<'a> {
        host: &'a dyn Host,
        dimension: &'a str,
        definition: Option<&'a MultiblockDefinition>,
        formed: bool,
        level_available: bool,
        query: &'a dyn BlockQuery,
        members: &'a [[i32; 3]],
    }

    impl RequestSpec<'_> {
        fn request(&self) -> TickRequest<'_> {
            TickRequest {
                host: self.host,
                level_available: self.level_available,
                dimension: self.dimension,
                definition: self.definition,
                formed: self.formed,
                controller_pos: [0, 0, 0],
                origin: [0, 0, 0],
                rotation: StructureRotation::None,
                members: self.members,
                query: self.query,
            }
        }
    }

    fn spec<'a>(
        host: &'a dyn Host,
        definition: Option<&'a MultiblockDefinition>,
        query: &'a dyn BlockQuery,
    ) -> RequestSpec<'a> {
        RequestSpec {
            host,
            dimension: "minecraft:overworld",
            definition,
            formed: true,
            level_available: true,
            query,
            members: &[],
        }
    }

    struct Parts {
        inventory: TestInventory,
        fluids: TestFluids,
        energy: TestEnergy,
        resources: TestResources,
        entities: TestEntities,
        env: TestEnv,
    }

    impl Default for Parts {
        fn default() -> Self {
            Self {
                inventory: TestInventory::default(),
                fluids: TestFluids::default(),
                energy: TestEnergy::default(),
                resources: TestResources::default(),
                entities: TestEntities::default(),
                env: TestEnv::default(),
            }
        }
    }

    fn run_tick(
        world: &RequestSpec<'_>,
        runtime: &mut RecipeRuntime,
        upgrades: &mut UpgradeRuntime,
        recipes: &dyn TickRecipes,
        parts: &mut Parts,
    ) -> TickOutcome {
        run_tick_with(
            world,
            runtime,
            upgrades,
            recipes,
            parts,
            |_| true,
            |_| Vec::new(),
        )
    }

    fn run_tick_with<F, T>(
        world: &RequestSpec<'_>,
        runtime: &mut RecipeRuntime,
        upgrades: &mut UpgradeRuntime,
        recipes: &dyn TickRecipes,
        parts: &mut Parts,
        entity_exists: F,
        tag_members: T,
    ) -> TickOutcome
    where
        F: Fn(&str) -> bool,
        T: Fn(&str) -> Vec<String>,
    {
        let request = world.request();
        tick(
            &request,
            runtime,
            upgrades,
            &mut parts.inventory,
            &mut parts.fluids,
            &mut parts.energy,
            &mut parts.resources,
            recipes,
            entity_exists,
            tag_members,
            &mut parts.entities,
            &mut parts.env,
        )
    }

    fn run_info_status(
        world: &RequestSpec<'_>,
        runtime: &mut RecipeRuntime,
        upgrades: &UpgradeRuntime,
        recipes: &dyn TickRecipes,
        parts: &mut Parts,
    ) -> [i32; 3] {
        let request = world.request();
        info_status(
            &request,
            runtime,
            upgrades,
            &parts.inventory,
            &parts.fluids,
            &parts.energy,
            &parts.resources,
            recipes,
            &mut parts.entities,
        )
    }

    // -----------------------------------------------------------------------
    // Guardas e resolucao da receita ativa
    // -----------------------------------------------------------------------

    #[test]
    fn guards_match_java_reset_rules() {
        let host = test_host(&["minecraft:iron_ingot"], &[]);
        let mut definition = base_definition();
        let query = TestQuery::empty();
        let recipes = TestRecipes::default();

        let stale = || RecipeRuntime {
            progress: 3,
            max_progress: 10,
            active_recipe_id: Some("infinity_nexus_multiblock:recipe_a".into()),
            active_recipe: None,
            active_threads: 1,
            active_energy_total: 0,
            active_entity_types: vec!["minecraft:pig".into()],
            area_entity_counts: Vec::new(),
            last_area_entity_scan: recipe_state::INITIAL_AREA_ENTITY_SCAN,
            cached_info_status: [0, 0, 0],
            last_info_status_game_time: -1,
        };

        // Sem serverLevel: retorno imediato, nada e' resetado.
        let mut runtime = stale();
        let mut upgrades = UpgradeRuntime::default();
        let mut parts = Parts::default();
        let mut world = spec(&host, Some(&definition), &query);
        world.level_available = false;
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(outcome, TickOutcome::default());
        assert_eq!(runtime, stale());

        // Sem definicao: reset (changed + sync porque havia active_entity_types).
        let mut runtime = stale();
        let world = spec(&host, None, &query);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(
            outcome,
            TickOutcome {
                changed: true,
                sync: true,
                sounds: Vec::new(),
                motion: MotionIntent::None,
            }
        );
        assert_eq!(runtime, RecipeRuntime::default());

        // Tipo nao-receita: reset.
        definition.mtype = MultiblockType::Storage;
        let mut runtime = stale();
        let world = spec(&host, Some(&definition), &query);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert!(outcome.changed && outcome.sync);
        assert_eq!(runtime, RecipeRuntime::default());
        definition.mtype = MultiblockType::Recipe;

        // Estrutura nao formada: reset.
        let mut runtime = stale();
        let mut world = spec(&host, Some(&definition), &query);
        world.formed = false;
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert!(outcome.changed && outcome.sync);
        assert_eq!(runtime, RecipeRuntime::default());

        // Ja limpo: reset() nao marca changed (quirk do Java).
        let mut runtime = RecipeRuntime::default();
        let world = spec(&host, None, &query);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(outcome, TickOutcome::default());
        assert_eq!(runtime, RecipeRuntime::default());
    }

    #[test]
    fn resolve_active_recipe_handles_valid_unknown_dimension_and_definition() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let definition = io_definition();
        let query = TestQuery::empty();
        let resolved = resolved_items(&host, &["minecraft:iron_ingot"]);
        let recipe_a = recipe(
            "infinity_nexus_multiblock:recipe_a",
            &definition.id,
            20,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(recipe_a.clone(), resolved.clone());

        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut upgrades = UpgradeRuntime::default();

        // Valido com maxProgress == 0: preenche maxProgress (time 20) e segue
        // para o processamento no mesmo tick.
        let mut runtime = RecipeRuntime {
            active_recipe_id: Some(recipe_a.id.clone()),
            ..RecipeRuntime::default()
        };
        let world = spec(&host, Some(&definition), &query);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert!(runtime.active_recipe.is_some());
        assert_eq!(runtime.active_recipe_id.as_deref(), Some(recipe_a.id.as_str()));
        assert_eq!(runtime.max_progress, 20);
        assert_eq!(runtime.progress, 1);
        assert!(outcome.changed);
        assert!(!outcome.sync);
        assert!(outcome.sounds.is_empty());

        // Resolve com maxProgress ja preenchido e saida bloqueada: nao chama
        // refreshUpgrades, preserva maxProgress e nao marca changed.
        let definition = with_upgrades(io_definition(), vec![speed_upgrade(0.5, 1)]);
        let query = TestQuery::matching("minecraft:stone");
        let mut recipes = TestRecipes::default();
        recipes.add(recipe_a.clone(), resolved.clone());
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            Some(item_stack(&host, "minecraft:gold_ingot", 64)),
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut upgrades = UpgradeRuntime::default();
        let mut runtime = RecipeRuntime {
            progress: 0,
            max_progress: 7,
            active_recipe_id: Some(recipe_a.id.clone()),
            ..RecipeRuntime::default()
        };
        let world = spec(&host, Some(&definition), &query);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert!(runtime.active_recipe.is_some());
        assert_eq!(runtime.max_progress, 7);
        assert!(upgrades.counts.is_empty(), "resolve com maxProgress > 0 nao refresca upgrades");
        assert_eq!(
            outcome,
            TickOutcome {
                motion: MotionIntent::EnsureStarted,
                ..Default::default()
            }
        );

        // Resolve com maxProgress == 0 refresca upgrades e aplica speed.
        let mut runtime = RecipeRuntime {
            active_recipe_id: Some(recipe_a.id.clone()),
            ..RecipeRuntime::default()
        };
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            Some(item_stack(&host, "minecraft:gold_ingot", 64)),
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut upgrades = UpgradeRuntime::default();
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime.max_progress, 10, "20 ticks com speed 0.5 = 10");
        assert_eq!(upgrades.counts, vec![1]);
        assert_eq!(runtime.progress, 0);
        // Java: resolveActiveRecipe nao chama setChanged; como
        // canCompleteRecipe falha (saida cheia), o tick retorna antes da
        // linha 420 (`owner.setChanged()`).
        assert!(!outcome.changed, "resolve + canComplete false nao chama setChanged");
        assert!(!outcome.sync);

        // Receita desconhecida: reset (e sem receita disponivel fica limpo).
        let mut parts = Parts::default();
        let mut upgrades = UpgradeRuntime::default();
        let mut runtime = RecipeRuntime {
            progress: 4,
            max_progress: 10,
            active_recipe_id: Some("infinity_nexus_multiblock:missing".into()),
            active_recipe: None,
            active_threads: 1,
            active_energy_total: 0,
            active_entity_types: vec!["minecraft:pig".into()],
            area_entity_counts: Vec::new(),
            last_area_entity_scan: recipe_state::INITIAL_AREA_ENTITY_SCAN,
            cached_info_status: [0, 0, 0],
            last_info_status_game_time: -1,
        };
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert!(outcome.changed && outcome.sync);
        assert_eq!(runtime, RecipeRuntime::default());

        // Dimensao incompativel: reset e findRecipe tambem descarta.
        let mut nether_recipe = recipe_a.clone();
        nether_recipe.dimensions = vec!["minecraft:the_nether".into()];
        let mut recipes = TestRecipes::default();
        recipes.add(nether_recipe.clone(), resolved.clone());
        let mut runtime = active_runtime(&nether_recipe, 4, 10);
        runtime.active_recipe = None;
        let query = TestQuery::empty();
        let world = spec(&host, Some(&definition), &query);
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert!(outcome.changed);
        assert_eq!(runtime, RecipeRuntime::default());

        // Definicao diferente no indice: reset.
        let foreign_recipe = recipe(
            "infinity_nexus_multiblock:foreign",
            "infinity_nexus_multiblock:other",
            20,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(foreign_recipe.clone(), resolved.clone());
        let mut runtime = active_runtime(&foreign_recipe, 0, 5);
        runtime.active_recipe = None;
        let world = spec(&host, Some(&definition), &query);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert!(outcome.changed);
        assert_eq!(runtime, RecipeRuntime::default());
    }

    #[test]
    fn resolve_active_recipe_syncs_entity_types_and_applies_speed_upgrade() {
        let host = test_host(&["minecraft:iron_ingot"], &[]);
        let definition = with_upgrades(io_definition(), vec![speed_upgrade(0.5, 1)]);
        definition_has_entity_recipe(&host, &definition);
        let query = TestQuery::matching("minecraft:stone");
        let resolved = resolved_items(&host, &["minecraft:iron_ingot"]);
        let entity_recipe = recipe(
            "infinity_nexus_multiblock:entity_recipe",
            &definition.id,
            20,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![entity_output(
                EntityTypeSelector::Direct("minecraft:cow".into()),
                1,
            )],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(entity_recipe.clone(), resolved);

        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.env.picks.push_back(Some("minecraft:cow".into()));
        let mut runtime = RecipeRuntime {
            active_recipe_id: Some(entity_recipe.id.clone()),
            ..RecipeRuntime::default()
        };
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);
        let outcome = run_tick_with(
            &world,
            &mut runtime,
            &mut upgrades,
            &recipes,
            &mut parts,
            |id| id == "minecraft:cow",
            |_| Vec::new(),
        );
        assert_eq!(runtime.active_recipe_id.as_deref(), Some(entity_recipe.id.as_str()));
        assert_eq!(runtime.max_progress, 10);
        assert_eq!(runtime.progress, 1);
        assert_eq!(runtime.active_entity_types, vec!["minecraft:cow"]);
        assert_eq!(upgrades.counts, vec![1]);
        assert!(outcome.changed);
        assert!(outcome.sync, "refreshActiveEntityTypes mudou a lista");
    }

    // Helper apenas para deixar claro que a definicao do teste nao carrega
    // receitas embutidas (o indice e' injetado em TestRecipes).
    fn definition_has_entity_recipe(_host: &FakeHost, definition: &MultiblockDefinition) {
        assert!(definition.upgrades.len() == 1);
    }

    // -----------------------------------------------------------------------
    // Inicio da receita, progresso, energia e sons
    // -----------------------------------------------------------------------

    #[test]
    fn start_recipe_computes_ticks_threads_energy_and_refreshes_upgrades() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let definition = with_upgrades(
            io_definition(),
            vec![
                speed_upgrade(0.5, 1),
                thread_upgrade(1.0, 1),
                energy_upgrade(0.5, 1),
            ],
        );
        let query = TestQuery::matching("minecraft:stone");
        let recipe_a = recipe(
            "infinity_nexus_multiblock:recipe_a",
            &definition.id,
            20,
            vec![
                item_input("minecraft:iron_ingot", 1),
                RecipeIngredient::Energy(100),
            ],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let resolved = resolved_items(&host, &["minecraft:iron_ingot"]);
        let mut recipes = TestRecipes::default();
        recipes.add(recipe_a.clone(), resolved);

        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.energy = TestEnergy::new(1000, 1000);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = RecipeRuntime::default();
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);

        assert_eq!(runtime.active_recipe_id.as_deref(), Some(recipe_a.id.as_str()));
        assert_eq!(runtime.progress, 0);
        assert_eq!(runtime.max_progress, 10);
        assert_eq!(runtime.active_threads, 2);
        assert_eq!(runtime.active_energy_total, 100);
        assert_eq!(upgrades.counts, vec![1, 1, 1]);
        assert_eq!(upgrades.members.len(), 1);
        assert_eq!(
            outcome,
            TickOutcome {
                changed: true,
                sync: false,
                sounds: Vec::new(),
                motion: MotionIntent::EnsureStarted,
            }
        );
        assert_eq!(parts.energy.amount, 1000, "iniciar receita nao cobra energia");
    }

    #[test]
    fn start_recipe_syncs_entity_types_with_registry_and_tag_members() {
        let host = test_host(&["minecraft:iron_ingot"], &[]);
        let definition = io_definition();
        let query = TestQuery::empty();
        let resolved = resolved_items(&host, &["minecraft:iron_ingot"]);
        let tag_recipe = recipe(
            "infinity_nexus_multiblock:tag_recipe",
            &definition.id,
            5,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![entity_output(
                EntityTypeSelector::Tag("test:cows".into()),
                1,
            )],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(tag_recipe.clone(), resolved);

        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        let mut runtime = RecipeRuntime::default();
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);
        let outcome = run_tick_with(
            &world,
            &mut runtime,
            &mut upgrades,
            &recipes,
            &mut parts,
            |id| id == "minecraft:cow",
            |tag| {
                if tag == "test:cows" {
                    vec!["minecraft:cow".into(), "minecraft:ghost".into()]
                } else {
                    Vec::new()
                }
            },
        );
        assert_eq!(runtime.active_entity_types, vec!["minecraft:cow"]);
        assert!(outcome.changed);
        assert!(outcome.sync);

        // Id fora do registro: lista continua vazia e nao dispara sync.
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        let mut runtime = RecipeRuntime::default();
        let mut upgrades = UpgradeRuntime::default();
        let outcome = run_tick_with(
            &world,
            &mut runtime,
            &mut upgrades,
            &recipes,
            &mut parts,
            |_| false,
            |tag| {
                if tag == "test:cows" {
                    vec!["minecraft:cow".into()]
                } else {
                    Vec::new()
                }
            },
        );
        assert!(runtime.active_entity_types.is_empty());
        assert!(outcome.changed);
        assert!(!outcome.sync);
    }

    #[test]
    fn processing_advances_progress_and_plays_sound_every_20_ticks() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let mut definition = io_definition();
        definition.sounds.processing = Some("test:processing".into());
        let query = TestQuery::empty();
        let recipe_a = recipe(
            "infinity_nexus_multiblock:recipe_a",
            &definition.id,
            100,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let resolved = resolved_items(&host, &["minecraft:iron_ingot"]);
        let mut recipes = TestRecipes::default();
        recipes.add(recipe_a.clone(), resolved);
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = active_runtime(&recipe_a, 0, 100);
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);

        // progress 0 -> 1: (1 - 1) % 20 == 0 toca o som.
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime.progress, 1);
        assert_eq!(outcome.sounds, vec!["test:processing"]);
        assert!(outcome.changed);

        // progress 1 -> 2: sem som.
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime.progress, 2);
        assert!(outcome.sounds.is_empty());
        assert!(outcome.changed);

        // progress 20 -> 21: som de novo.
        runtime.progress = 20;
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime.progress, 21);
        assert_eq!(outcome.sounds, vec!["test:processing"]);
        assert!(outcome.changed);
    }

    #[test]
    fn energy_is_deducted_per_tick_and_blocks_when_insufficient_or_missing() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let definition = io_definition();
        let query = TestQuery::empty();
        let energy_recipe = recipe(
            "infinity_nexus_multiblock:energy_recipe",
            &definition.id,
            10,
            vec![
                item_input("minecraft:iron_ingot", 1),
                RecipeIngredient::Energy(100),
            ],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let resolved = resolved_items(&host, &["minecraft:iron_ingot"]);
        let mut recipes = TestRecipes::default();
        recipes.add(energy_recipe.clone(), resolved.clone());
        let world = spec(&host, Some(&definition), &query);

        // 10 ticks * (100 / 10) = 100 de energia; completa no 10o tick.
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.energy = TestEnergy::new(100, 1000);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = active_runtime(&energy_recipe, 0, 10);
        runtime.active_energy_total = 100;
        let mut upgrades = UpgradeRuntime::default();
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime.progress, 1);
        assert_eq!(parts.energy.amount, 90);
        assert_eq!(parts.energy.set_calls, vec![90]);
        assert!(outcome.changed);

        for _ in 0..9 {
            run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        }
        assert_eq!(parts.energy.amount, 0);
        assert_eq!(*parts.energy.set_calls.last().unwrap(), 0);
        assert_eq!(runtime, RecipeRuntime::default(), "sem proxima receita");
        assert_eq!(
            parts.inventory.slots[0].as_ref().map(|stack| stack.item()),
            None,
            "insumo consumido"
        );
        assert_eq!(
            parts.inventory.slots[1]
                .as_ref()
                .map(|stack| (stack.item(), stack.count())),
            Some((item_key(&host, "minecraft:gold_ingot"), 1))
        );

        // Energia insuficiente: retorna sem avancar, sem resetar e sem set.
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.energy = TestEnergy::new(9, 1000);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = active_runtime(&energy_recipe, 0, 10);
        runtime.active_energy_total = 100;
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime.progress, 0);
        assert_eq!(runtime.active_recipe_id.as_deref(), Some(energy_recipe.id.as_str()));
        assert_eq!(parts.energy.amount, 9);
        assert!(parts.energy.set_calls.is_empty());
        assert_eq!(
            outcome,
            TickOutcome {
                motion: MotionIntent::EnsureStarted,
                ..Default::default()
            }
        );

        // Sem storage de energia: hasStorageFor derruba a receita ativa (reset).
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        let mut runtime = active_runtime(&energy_recipe, 0, 10);
        runtime.active_energy_total = 100;
        runtime.active_entity_types = vec!["minecraft:pig".into()];
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert!(outcome.changed && outcome.sync);

        // Receita sem input de energia, mas com activeEnergyTotal > 0 e sem
        // storage: energyCost > 0 bloqueia sem resetar (como o Java).
        let plain_recipe = recipe(
            "infinity_nexus_multiblock:plain_recipe",
            &definition.id,
            10,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(plain_recipe.clone(), resolved.clone());
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = active_runtime(&plain_recipe, 0, 10);
        runtime.active_energy_total = 50;
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime.progress, 0);
        assert_eq!(runtime.active_recipe_id.as_deref(), Some(plain_recipe.id.as_str()));
        assert_eq!(
            outcome,
            TickOutcome {
                motion: MotionIntent::EnsureStarted,
                ..Default::default()
            }
        );

        // Energia acima de i32::MAX: o set satura em Integer.MAX_VALUE.
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.energy = TestEnergy::new(i64::from(i32::MAX) + 50, i64::from(i32::MAX) + 100);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut recipes = TestRecipes::default();
        recipes.add(energy_recipe.clone(), resolved);
        let mut runtime = active_runtime(&energy_recipe, 0, 10);
        runtime.active_energy_total = 100;
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime.progress, 1);
        assert_eq!(parts.energy.set_calls, vec![i32::MAX]);
        assert_eq!(parts.energy.amount, i64::from(i32::MAX));
        assert!(outcome.changed);
    }

    #[test]
    fn active_recipe_invalid_state_resets() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let definition = io_definition();
        let query = TestQuery::empty();
        let resolved = resolved_items(&host, &["minecraft:iron_ingot"]);
        let item_recipe = recipe(
            "infinity_nexus_multiblock:item_recipe",
            &definition.id,
            10,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(item_recipe.clone(), resolved.clone());
        let world = spec(&host, Some(&definition), &query);
        let mut upgrades = UpgradeRuntime::default();

        let make_parts = || {
            let mut parts = Parts::default();
            parts.inventory = TestInventory::new(vec![
                Some(item_stack(&host, "minecraft:iron_ingot", 1)),
                None,
            ]);
            parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
            parts
        };

        // maxProgress <= 0
        let mut parts = make_parts();
        let mut runtime = active_runtime(&item_recipe, 0, 0);
        runtime.active_entity_types = vec!["minecraft:pig".into()];
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert!(outcome.changed && outcome.sync);

        // progress < 0
        let mut parts = make_parts();
        let mut runtime = active_runtime(&item_recipe, -1, 10);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert!(outcome.changed);
        assert!(!outcome.sync);

        // progress >= maxProgress
        let mut parts = make_parts();
        let mut runtime = active_runtime(&item_recipe, 10, 10);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert!(outcome.changed);

        // Insumo consumido/insuficiente: o slot de entrada tem outra pilha.
        let mut parts = make_parts();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:gold_ingot", 1)),
            None,
        ]);
        let mut runtime = active_runtime(&item_recipe, 0, 10);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert!(outcome.changed);

        // Storage de recurso ausente
        let resource_recipe = recipe(
            "infinity_nexus_multiblock:resource_recipe",
            &definition.id,
            10,
            vec![
                item_input("minecraft:iron_ingot", 1),
                resource_input("chemical", "hydrogen", 1),
            ],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let mut recipes_with_resource = TestRecipes::default();
        recipes_with_resource.add(resource_recipe.clone(), resolved.clone());
        let mut parts = make_parts();
        let mut runtime = active_runtime(&resource_recipe, 0, 10);
        let outcome = run_tick(
            &world,
            &mut runtime,
            &mut upgrades,
            &recipes_with_resource,
            &mut parts,
        );
        assert_eq!(runtime, RecipeRuntime::default());
        assert!(outcome.changed);

        // Storage de energia ausente
        let energy_recipe = recipe(
            "infinity_nexus_multiblock:energy_recipe",
            &definition.id,
            10,
            vec![
                item_input("minecraft:iron_ingot", 1),
                RecipeIngredient::Energy(50),
            ],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let mut recipes_with_energy = TestRecipes::default();
        recipes_with_energy.add(energy_recipe.clone(), resolved.clone());
        let mut parts = make_parts();
        let mut runtime = active_runtime(&energy_recipe, 0, 10);
        let outcome = run_tick(
            &world,
            &mut runtime,
            &mut upgrades,
            &recipes_with_energy,
            &mut parts,
        );
        assert_eq!(runtime, RecipeRuntime::default());
        assert!(outcome.changed);

        // Entidade como insumo indisponivel
        let entity_in_recipe = recipe(
            "infinity_nexus_multiblock:entity_in_recipe",
            &definition.id,
            10,
            vec![
                item_input("minecraft:iron_ingot", 1),
                entity_input(EntityTypeSelector::Direct("minecraft:pig".into()), 1),
            ],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let mut recipes_with_entity = TestRecipes::default();
        recipes_with_entity.add(entity_in_recipe.clone(), resolved);
        let mut parts = make_parts();
        parts.entities = TestEntities::none();
        let mut runtime = active_runtime(&entity_in_recipe, 0, 10);
        let outcome = run_tick(
            &world,
            &mut runtime,
            &mut upgrades,
            &recipes_with_entity,
            &mut parts,
        );
        assert_eq!(runtime, RecipeRuntime::default());
        assert!(outcome.changed);

        // Dimensao incompativel na receita ativa
        let mut nether_recipe = item_recipe.clone();
        nether_recipe.dimensions = vec!["minecraft:the_nether".into()];
        let mut parts = make_parts();
        let mut runtime = active_runtime(&nether_recipe, 0, 10);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert!(outcome.changed);
    }

    #[test]
    fn can_complete_false_stops_progress_without_reset() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let definition = io_definition();
        let query = TestQuery::empty();
        let recipe_a = recipe(
            "infinity_nexus_multiblock:recipe_a",
            &definition.id,
            10,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let resolved = resolved_items(&host, &["minecraft:iron_ingot"]);
        let mut recipes = TestRecipes::default();
        recipes.add(recipe_a.clone(), resolved);
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            Some(item_stack(&host, "minecraft:gold_ingot", 64)),
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = active_runtime(&recipe_a, 0, 10);
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);

        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime.progress, 0);
        assert_eq!(runtime.active_recipe_id.as_deref(), Some(recipe_a.id.as_str()));
        assert_eq!(
            outcome,
            TickOutcome {
                motion: MotionIntent::EnsureStarted,
                ..Default::default()
            }
        );
        assert_eq!(parts.inventory.set_calls, 0);
    }

    // -----------------------------------------------------------------------
    // Conclusao da receita e proxima receita
    // -----------------------------------------------------------------------

    #[test]
    fn completion_consumes_inputs_produces_outputs_and_clears_state() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let mut definition = io_definition();
        definition.sounds.finish = Some("test:finish".into());
        let query = TestQuery::empty();
        let recipe_a = recipe(
            "infinity_nexus_multiblock:recipe_a",
            &definition.id,
            1,
            vec![item_input("minecraft:iron_ingot", 2)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let resolved = resolved_items(&host, &["minecraft:iron_ingot"]);
        let mut recipes = TestRecipes::default();
        recipes.add(recipe_a.clone(), resolved);
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 2)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = active_runtime(&recipe_a, 0, 1);
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);

        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert_eq!(parts.inventory.slots[0], None);
        assert_eq!(
            parts.inventory.slots[1]
                .as_ref()
                .map(|stack| (stack.item(), stack.count())),
            Some((item_key(&host, "minecraft:gold_ingot"), 1))
        );
        assert_eq!(outcome.sounds, vec!["test:finish"]);
        assert!(outcome.changed);
        assert!(!outcome.sync);
    }

    #[test]
    fn completion_thread_loop_stops_on_first_failure_and_crafts_successes() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let mut definition = with_upgrades(io_definition(), vec![thread_upgrade(1.0, 1)]);
        definition.sounds.finish = Some("test:finish".into());
        let query = TestQuery::matching("minecraft:stone");
        let recipe_a = recipe(
            "infinity_nexus_multiblock:recipe_a",
            &definition.id,
            1,
            vec![item_input("minecraft:iron_ingot", 2)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let resolved = resolved_items(&host, &["minecraft:iron_ingot"]);
        let mut recipes = TestRecipes::default();
        recipes.add(recipe_a.clone(), resolved);
        let world = spec(&host, Some(&definition), &query);

        // 2 threads (bonus additive 1.0), 4 ferros: dois crafts completos.
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 4)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = active_runtime(&recipe_a, 0, 1);
        runtime.active_threads = 2;
        let mut upgrades = UpgradeRuntime {
            members: Vec::new(),
            counts: vec![1],
        };
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert_eq!(parts.inventory.slots[0], None);
        assert_eq!(
            parts.inventory.slots[1]
                .as_ref()
                .map(|stack| (stack.item(), stack.count())),
            Some((item_key(&host, "minecraft:gold_ingot"), 2))
        );
        assert_eq!(outcome.sounds, vec!["test:finish"]);
        assert!(
            outcome.changed,
            "cada craft do laco consome item de entrada e dispara callback"
        );

        // 3 threads (bonus additive 2.0), 2 ferros: so o primeiro craft cabe;
        // o segundo falha e o laco para (finish toca uma vez).
        let mut definition = with_upgrades(io_definition(), vec![thread_upgrade(2.0, 1)]);
        definition.sounds.finish = Some("test:finish".into());
        let world = spec(&host, Some(&definition), &query);
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 2)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = active_runtime(&recipe_a, 0, 1);
        runtime.active_threads = 3;
        let mut upgrades = UpgradeRuntime {
            members: Vec::new(),
            counts: vec![1],
        };
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert_eq!(
            parts.inventory.slots[1]
                .as_ref()
                .map(|stack| stack.count()),
            Some(1)
        );
        assert_eq!(outcome.sounds, vec!["test:finish"]);
        assert!(
            outcome.changed,
            "craft parcial bem-sucedido antes da falha ja notificou mudanca"
        );
    }

    #[test]
    fn completion_finds_and_starts_next_recipe_or_stops() {
        let host = test_host(
            &[
                "minecraft:iron_ingot",
                "minecraft:diamond",
                "minecraft:gold_ingot",
                "minecraft:emerald",
            ],
            &[],
        );
        let mut definition = base_definition();
        definition.item_slots = vec![
            slot(ItemSlotRole::Input, 64, None),
            slot(ItemSlotRole::Input, 64, None),
            slot(ItemSlotRole::Output, 64, None),
        ];
        definition.sounds.finish = Some("test:finish".into());
        let query = TestQuery::empty();
        let recipe_a = recipe(
            "infinity_nexus_multiblock:recipe_a",
            &definition.id,
            1,
            vec![item_input("minecraft:iron_ingot", 2)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let recipe_b = recipe(
            "infinity_nexus_multiblock:recipe_b",
            &definition.id,
            5,
            vec![item_input("minecraft:diamond", 1)],
            vec![item_output("minecraft:emerald", 1)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(
            recipe_a.clone(),
            resolved_items(&host, &["minecraft:iron_ingot"]),
        );
        recipes.add(
            recipe_b.clone(),
            resolved_items(&host, &["minecraft:diamond"]),
        );
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 2)),
            Some(item_stack(&host, "minecraft:diamond", 1)),
            None,
        ]);
        parts.env = TestEnv::default()
            .item_template(&host, "minecraft:gold_ingot", 1)
            .item_template(&host, "minecraft:emerald", 1);
        let mut runtime = active_runtime(&recipe_a, 0, 1);
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);

        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(
            runtime.active_recipe_id.as_deref(),
            Some(recipe_b.id.as_str()),
            "depois de A consumir o ferro, B comeca"
        );
        assert_eq!(
            runtime.active_recipe.as_ref().map(|active| active.id.as_str()),
            Some(recipe_b.id.as_str())
        );
        assert_eq!(runtime.progress, 0);
        assert_eq!(runtime.max_progress, 5);
        assert_eq!(runtime.active_threads, 1);
        assert_eq!(runtime.active_energy_total, 0);
        assert_eq!(parts.inventory.slots[0], None);
        assert_eq!(
            parts.inventory.slots[2]
                .as_ref()
                .map(|stack| (stack.item(), stack.count())),
            Some((item_key(&host, "minecraft:gold_ingot"), 1))
        );
        assert_eq!(outcome.sounds, vec!["test:finish"]);
        assert!(outcome.changed);

        // Sem proxima receita: estado zerado.
        let mut recipes_only_a = TestRecipes::default();
        recipes_only_a.add(
            recipe_a.clone(),
            resolved_items(&host, &["minecraft:iron_ingot"]),
        );
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 2)),
            None,
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = active_runtime(&recipe_a, 0, 1);
        let mut upgrades = UpgradeRuntime::default();
        let outcome = run_tick(
            &world,
            &mut runtime,
            &mut upgrades,
            &recipes_only_a,
            &mut parts,
        );
        assert_eq!(runtime, RecipeRuntime::default());
        assert_eq!(outcome.sounds, vec!["test:finish"]);
    }

    #[test]
    fn completion_finish_sound_only_plays_when_a_craft_succeeds() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let mut definition = io_definition();
        definition.sounds.finish = Some("test:finish".into());
        let query = TestQuery::empty();
        let recipe_a = recipe(
            "infinity_nexus_multiblock:recipe_a",
            &definition.id,
            1,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let resolved = resolved_items(&host, &["minecraft:iron_ingot"]);
        let mut recipes = TestRecipes::default();
        recipes.add(recipe_a.clone(), resolved);
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        // 1a chamada: checks de validade/canComplete; 2a (completeRecipe) falha.
        parts.entities = TestEntities::fail_after(1);
        let mut runtime = active_runtime(&recipe_a, 0, 1);
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);

        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        // Java: conclusao sem proxima receita e sem nenhum callback de storage
        // nao chama setChanged (limpa campos manualmente e retorna).
        assert!(
            !outcome.changed,
            "conclusao sem proxima receita sem mutacoes nao chama setChanged"
        );
        assert!(
            outcome.sounds.is_empty(),
            "sem craft completo nao toca finish"
        );
        assert_eq!(
            parts.inventory.slots[0]
                .as_ref()
                .map(|stack| stack.count()),
            Some(1),
            "nada foi consumido quando completeRecipe falha"
        );
        assert_eq!(parts.inventory.slots[1], None);
    }

    #[test]
    fn completion_spawns_entity_output_syncs_and_clears_entity_types() {
        let host = test_host(&["minecraft:iron_ingot"], &[]);
        let mut definition = io_definition();
        definition.sounds.finish = Some("test:finish".into());
        let query = TestQuery::empty();
        let recipe_a = recipe(
            "infinity_nexus_multiblock:recipe_a",
            &definition.id,
            1,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![entity_output(
                EntityTypeSelector::Direct("minecraft:cow".into()),
                1,
            )],
        );
        let resolved = resolved_items(&host, &["minecraft:iron_ingot"]);
        let mut recipes = TestRecipes::default();
        recipes.add(recipe_a.clone(), resolved);
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.env.picks.push_back(Some("minecraft:cow".into()));
        parts.env.picks.push_back(Some("minecraft:cow".into()));
        let mut runtime = active_runtime(&recipe_a, 0, 1);
        runtime.active_entity_types = vec!["minecraft:cow".into()];
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);

        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert!(outcome.changed);
        assert!(outcome.sync, "activeEntityTypes [cow] -> [] dispara sync");
        assert_eq!(outcome.sounds, vec!["test:finish"]);
        assert_eq!(
            parts.env.spawned,
            vec![PlannedEntity {
                entity_type: "minecraft:cow".to_string(),
                spawn_pos: [4, 6, 6],
            }]
        );
    }

    #[test]
    fn saved_progress_resolves_recipe_and_completes_on_next_tick() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let definition = io_definition();
        let query = TestQuery::empty();
        let recipe_a = recipe(
            "infinity_nexus_multiblock:recipe_a",
            &definition.id,
            100,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let resolved = resolved_items(&host, &["minecraft:iron_ingot"]);
        let mut recipes = TestRecipes::default();
        recipes.add(recipe_a.clone(), resolved);
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        // Runtime carregado do NBT: activeRecipe em memoria e' None.
        let mut runtime = RecipeRuntime {
            progress: 4,
            max_progress: 5,
            active_recipe_id: Some(recipe_a.id.clone()),
            active_recipe: None,
            active_threads: 1,
            active_energy_total: 0,
            active_entity_types: Vec::new(),
            area_entity_counts: Vec::new(),
            last_area_entity_scan: recipe_state::INITIAL_AREA_ENTITY_SCAN,
            cached_info_status: [0, 0, 0],
            last_info_status_game_time: -1,
        };
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);

        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert!(runtime.active_recipe.is_none());
        assert_eq!(runtime, RecipeRuntime::default());
        assert_eq!(parts.inventory.slots[0], None);
        assert_eq!(
            parts.inventory.slots[1]
                .as_ref()
                .map(|stack| stack.item()),
            Some(item_key(&host, "minecraft:gold_ingot"))
        );
        assert!(outcome.changed);
    }

    // -----------------------------------------------------------------------
    // Fluidos, recursos e storage
    // -----------------------------------------------------------------------

    #[test]
    fn fluid_input_is_consumed_and_committed_through_tick() {
        let host = test_host(&["minecraft:iron_ingot"], &["minecraft:water"]);
        let mut definition = base_definition();
        definition.item_slots = vec![slot(ItemSlotRole::Output, 64, None)];
        let query = TestQuery::empty();
        let recipe_a = recipe(
            "infinity_nexus_multiblock:fluid_recipe",
            &definition.id,
            1,
            vec![fluid_input("minecraft:water", 10)],
            vec![item_output("minecraft:iron_ingot", 1)],
        );
        let resolved = resolved_fluids(&host, &["minecraft:water"]);
        let mut recipes = TestRecipes::default();
        recipes.add(recipe_a.clone(), resolved);
        let water = FluidResource::of(&fluid_stack(&host, "minecraft:water", 10));
        let mut parts = Parts::default();
        parts.fluids = TestFluids::with_tank(Some(water), 10);
        parts.env = TestEnv::default().item_template(&host, "minecraft:iron_ingot", 1);
        let mut runtime = active_runtime(&recipe_a, 0, 1);
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);

        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert_eq!(parts.fluids.tanks, vec![(None, 0)]);
        assert_eq!(parts.fluids.set_calls, vec![(0, None, 0)]);
        assert_eq!(
            parts.inventory.slots[0]
                .as_ref()
                .map(|stack| stack.item()),
            Some(item_key(&host, "minecraft:iron_ingot"))
        );
        assert!(outcome.changed);
    }

    #[test]
    fn resource_input_extracted_and_output_inserted_through_tick() {
        let host = test_host(&[], &[]);
        let mut definition = base_definition();
        definition.sounds.finish = Some("test:finish".into());
        let query = TestQuery::empty();
        let recipe_a = recipe(
            "infinity_nexus_multiblock:resource_recipe",
            &definition.id,
            1,
            vec![resource_input("chemical", "hydrogen", 2)],
            vec![resource_output("chemical", "oxygen", 3, "t2")],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(recipe_a.clone(), ResolvedIngredients::default());
        let mut parts = Parts::default();
        parts.resources = TestResources::with(TestStorage::new(
            "chemical",
            vec![
                TestTank::new("t1", 10)
                    .filled("hydrogen", 2)
                    .accepting("hydrogen"),
                TestTank::new("t2", 10).accepting("oxygen"),
            ],
        ));
        let mut runtime = active_runtime(&recipe_a, 0, 1);
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);

        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        let storage = &parts.resources.storages[0];
        assert_eq!(storage.extracts, vec![(0, "hydrogen".to_string(), 2, false)]);
        assert_eq!(storage.inserts, vec![(1, "oxygen".to_string(), 3, false)]);
        assert_eq!(storage.tanks[0].amount, 0);
        assert!(storage.tanks[0].resource.is_empty());
        assert_eq!(storage.tanks[1].amount, 3);
        assert_eq!(storage.tanks[1].resource, "oxygen");
        assert_eq!(outcome.sounds, vec!["test:finish"]);
        assert!(outcome.changed);
        // A receita so usa recursos: nenhum callback de item/fluido/energia.
        assert_eq!(parts.inventory.set_calls, 0);
        assert!(parts.fluids.set_calls.is_empty());
        assert!(parts.energy.set_calls.is_empty());
    }

    #[test]
    fn fluid_only_completion_uses_fluid_callback_for_changed() {
        let host = test_host(&[], &["minecraft:water", "minecraft:lava"]);
        let mut definition = base_definition();
        definition.fluid_tanks = vec![
            FluidTank {
                id: String::new(),
                capacity: 100,
                max_receive: 100,
                max_extract: 100,
                filter: None,
                port: None,
            },
            FluidTank {
                id: String::new(),
                capacity: 100,
                max_receive: 100,
                max_extract: 100,
                filter: None,
                port: None,
            },
        ];
        let query = TestQuery::empty();
        let recipe_a = recipe(
            "infinity_nexus_multiblock:fluid_only_recipe",
            &definition.id,
            1,
            vec![fluid_input("minecraft:water", 10)],
            vec![fluid_output("minecraft:lava", 5)],
        );
        let resolved = resolved_fluids(&host, &["minecraft:water"]);
        let mut recipes = TestRecipes::default();
        recipes.add(recipe_a.clone(), resolved);
        let water = FluidResource::of(&fluid_stack(&host, "minecraft:water", 1));
        let lava_stack = fluid_stack(&host, "minecraft:lava", 1);
        let lava = FluidResource::of(&lava_stack);
        let world = spec(&host, Some(&definition), &query);

        // Callback disparado: `changed` vem do set do tanque.
        let mut parts = Parts::default();
        parts.fluids = TestFluids {
            tanks: vec![(Some(water.clone()), 10), (None, 0)],
            set_calls: Vec::new(),
            notify: true,
        };
        parts.env = TestEnv::default().fluid_template(&host, "minecraft:lava", 5);
        let mut runtime = active_runtime(&recipe_a, 0, 1);
        let mut upgrades = UpgradeRuntime::default();
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        // O input esvazia o tanque 0; a saida de lava entra nele primeiro.
        assert_eq!(parts.fluids.tanks, vec![(Some(lava.clone()), 5), (None, 0)]);
        assert_eq!(
            parts.fluids.set_calls,
            vec![(0, Some(lava.clone()), 5), (1, None, 0)]
        );
        assert_eq!(parts.inventory.set_calls, 0);
        assert!(parts.energy.set_calls.is_empty());
        assert!(outcome.changed, "set do fluido notificou mudanca");

        // Sem callback (notify=false): `changed` fica falso (Java nao tem
        // setChanged explicito nesse caminho de conclusao).
        let mut parts = Parts::default();
        parts.fluids = TestFluids {
            tanks: vec![(Some(water), 10), (None, 0)],
            set_calls: Vec::new(),
            notify: false,
        };
        parts.env = TestEnv::default().fluid_template(&host, "minecraft:lava", 5);
        let mut runtime = active_runtime(&recipe_a, 0, 1);
        let mut upgrades = UpgradeRuntime::default();
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert_eq!(parts.fluids.tanks, vec![(Some(lava), 5), (None, 0)]);
        assert!(
            !outcome.changed,
            "conclusao sem callback de storage nao chama setChanged"
        );
    }

    #[test]
    fn energy_only_completion_uses_energy_callback_for_changed() {
        let host = test_host(&[], &[]);
        let definition = base_definition();
        let query = TestQuery::empty();
        let recipe_a = recipe(
            "infinity_nexus_multiblock:energy_only_recipe",
            &definition.id,
            1,
            vec![RecipeIngredient::Energy(10)],
            vec![energy_output(5)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(recipe_a.clone(), ResolvedIngredients::default());
        let mut parts = Parts::default();
        parts.energy = TestEnergy::new(100, 1000);
        let mut runtime = active_runtime(&recipe_a, 0, 1);
        runtime.active_energy_total = 10;
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);

        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        // A receita conclui (100 - 10 = 90, commit soma 5 -> 95) e a mesma
        // receita e' encontrada de novo no estado final (energia ainda sobra).
        assert_eq!(runtime.progress, 0);
        assert_eq!(runtime.max_progress, 1);
        assert_eq!(
            runtime.active_recipe_id.as_deref(),
            Some(recipe_a.id.as_str())
        );
        assert_eq!(runtime.active_energy_total, 10);
        // 100 - 10 (custo por tick) = 90; commit soma a saida 5 -> 95.
        assert_eq!(parts.energy.set_calls, vec![90, 95]);
        assert_eq!(parts.energy.amount, 95);
        assert_eq!(parts.inventory.set_calls, 0);
        assert!(parts.fluids.set_calls.is_empty());
        assert!(outcome.changed);

        // Igualdade nao dispara callback (SimpleEnergyHandler.set).
        let mut energy = TestEnergy::new(50, 100);
        assert!(!energy.set_energy(50));
        assert!(energy.set_energy(40));
        assert!(!energy.set_energy(40));
        assert_eq!(energy.set_calls, vec![50, 40, 40]);
    }

    struct ProbeStorage {
        per_resource: bool,
        requires_space: bool,
    }

    impl ResourceStorage for ProbeStorage {
        fn kind(&self) -> &str {
            "probe"
        }

        fn size(&self) -> usize {
            2
        }

        fn tank_id(&self, index: usize) -> String {
            match index {
                0 => "t0".to_string(),
                _ => "t1".to_string(),
            }
        }

        fn capacity(&self, index: usize) -> i64 {
            if index == 0 {
                10
            } else {
                5
            }
        }

        fn amount(&self, index: usize) -> i64 {
            if index == 0 {
                4
            } else {
                0
            }
        }

        fn resource_id(&self, index: usize) -> String {
            if index == 0 {
                "a".to_string()
            } else {
                "stale".to_string()
            }
        }

        fn accepts(&self, index: usize, resource_id: &str) -> bool {
            index == 0 && resource_id == "a"
        }

        fn space(&self, index: usize, resource_id: &str) -> i64 {
            if index != 0 {
                return 0;
            }
            match resource_id {
                "a" => 7,
                "b" => 2,
                _ => -1,
            }
        }

        fn per_resource_space(&self) -> bool {
            self.per_resource
        }

        fn requires_space_to_start(&self) -> bool {
            self.requires_space
        }

        fn insert(&mut self, _: usize, _: &str, _: i64, _: bool) -> i64 {
            0
        }

        fn extract(&mut self, _: usize, _: &str, _: i64, _: bool) -> i64 {
            0
        }

        fn snapshot(&self) -> Vec<StoredResource> {
            Vec::new()
        }
    }

    #[test]
    fn resource_storage_snapshot_captures_probes_spaces_and_normalizes_snapshot() {
        let storage = ProbeStorage {
            per_resource: true,
            requires_space: true,
        };
        let probes = vec!["a".to_string(), "b".to_string()];
        let mut snapshot = ResourceStorageSnapshot::capture(&storage, &probes);
        assert_eq!(snapshot.kind(), "probe");
        assert!(snapshot.per_resource_space());
        assert!(snapshot.requires_space_to_start());
        assert_eq!(snapshot.size(), 2);
        assert_eq!(snapshot.tank_id(0), "t0");
        assert_eq!(snapshot.capacity(0), 10);
        assert_eq!(snapshot.amount(0), 4);
        assert_eq!(snapshot.resource_id(0), "a");
        assert_eq!(snapshot.resource_id(1), "stale");
        assert!(snapshot.accepts(0, "a"));
        assert!(!snapshot.accepts(0, "b"));
        assert!(!snapshot.accepts(0, "unknown"));
        assert_eq!(snapshot.space(0, "a"), 7);
        assert_eq!(snapshot.space(0, "b"), 2);
        assert_eq!(snapshot.space(0, "unknown"), 0, "space negativo vira 0");
        assert_eq!(snapshot.space(1, "a"), 0);
        // Fora dos limites.
        assert_eq!(snapshot.tank_id(9), "");
        assert_eq!(snapshot.capacity(9), 0);
        assert_eq!(snapshot.amount(9), 0);
        assert_eq!(snapshot.resource_id(9), "");
        assert!(!snapshot.accepts(9, "a"));
        assert_eq!(snapshot.space(9, "a"), 0);
        // Mutacoes no snapshot sao no-op (quem muta e' o storage vivo).
        assert_eq!(snapshot.insert(0, "a", 1, false), 0);
        assert_eq!(snapshot.extract(0, "a", 1, false), 0);
        assert_eq!(
            snapshot.snapshot(),
            vec![
                StoredResource {
                    kind: "probe".to_string(),
                    tank: "t0".to_string(),
                    id: "a".to_string(),
                    amount: 4,
                },
                StoredResource {
                    kind: "probe".to_string(),
                    tank: "t1".to_string(),
                    id: String::new(),
                    amount: 0,
                },
            ]
        );

        // Sem per_resource_space: space usa capacidade - quantidade e aceita
        // qualquer id; probes vazios nao afetam accepts.
        let storage = ProbeStorage {
            per_resource: false,
            requires_space: false,
        };
        let snapshot = ResourceStorageSnapshot::capture(&storage, &[]);
        assert!(!snapshot.per_resource_space());
        assert!(!snapshot.requires_space_to_start());
        assert_eq!(snapshot.space(0, "a"), 6);
        assert_eq!(snapshot.space(0, "anything"), 6);
        assert!(!snapshot.accepts(0, "a"));
    }

    #[test]
    fn no_storage_is_empty_and_blocks_energy_or_resource_recipes() {
        let mut fluids = NoStorage;
        let mut energy = NoStorage;
        let mut resources = NoStorage;
        assert!(fluids.tanks().is_empty());
        fluids.set_tank(0, None, 0);
        assert_eq!(energy.energy(), None);
        energy.set_energy(0);
        assert!(resources.kinds().is_empty());
        assert!(resources.view("chemical", &[]).is_none());
        assert!(resources.storage_mut("chemical").is_none());

        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let definition = io_definition();
        let query = TestQuery::empty();
        let resolved = resolved_items(&host, &["minecraft:iron_ingot"]);
        let energy_recipe = recipe(
            "infinity_nexus_multiblock:energy_recipe",
            &definition.id,
            10,
            vec![
                item_input("minecraft:iron_ingot", 1),
                RecipeIngredient::Energy(50),
            ],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(energy_recipe, resolved.clone());
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = RecipeRuntime::default();
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert_eq!(
            outcome,
            TickOutcome {
                motion: MotionIntent::Stop,
                ..Default::default()
            }
        );
    }

    // -----------------------------------------------------------------------
    // Busca de receita (ordem, storage, entidade, fallback/requiresSpace)
    // -----------------------------------------------------------------------

    #[test]
    fn find_recipe_skips_incompatible_candidates_and_selects_first_complete() {
        let host = test_host(
            &[
                "minecraft:iron_ingot",
                "minecraft:diamond",
                "minecraft:gold_ingot",
                "minecraft:emerald",
            ],
            &[],
        );
        let definition = io_definition();
        let query = TestQuery::empty();
        let resolved_iron = resolved_items(&host, &["minecraft:iron_ingot"]);
        let resolved_diamond = resolved_items(&host, &["minecraft:diamond"]);

        let needs_diamond = recipe(
            "infinity_nexus_multiblock:needs_diamond",
            &definition.id,
            11,
            vec![item_input("minecraft:diamond", 1)],
            vec![item_output("minecraft:emerald", 1)],
        );
        let needs_energy = recipe(
            "infinity_nexus_multiblock:needs_energy",
            &definition.id,
            12,
            vec![
                item_input("minecraft:iron_ingot", 1),
                RecipeIngredient::Energy(50),
            ],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let needs_chemical = recipe(
            "infinity_nexus_multiblock:needs_chemical",
            &definition.id,
            13,
            vec![
                item_input("minecraft:iron_ingot", 1),
                resource_input("chemical", "hydrogen", 1),
            ],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let needs_entity = recipe(
            "infinity_nexus_multiblock:needs_entity",
            &definition.id,
            14,
            vec![
                item_input("minecraft:iron_ingot", 1),
                entity_input(EntityTypeSelector::Direct("minecraft:pig".into()), 1),
            ],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let mut wrong_dimension = recipe(
            "infinity_nexus_multiblock:wrong_dimension",
            &definition.id,
            15,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        wrong_dimension.dimensions = vec!["minecraft:the_nether".into()];
        let good = recipe(
            "infinity_nexus_multiblock:good",
            &definition.id,
            16,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );

        let mut recipes = TestRecipes::default();
        recipes.add(needs_diamond, resolved_diamond);
        recipes.add(needs_energy, resolved_iron.clone());
        recipes.add(needs_chemical, resolved_iron.clone());
        recipes.add(needs_entity, resolved_iron.clone());
        recipes.add(wrong_dimension, resolved_iron.clone());
        recipes.add(good.clone(), resolved_iron);

        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        parts.entities = TestEntities::none();
        let mut runtime = RecipeRuntime::default();
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime.active_recipe_id.as_deref(), Some(good.id.as_str()));
        assert_eq!(runtime.max_progress, 16);
        assert!(outcome.changed);
        assert!(!outcome.sync);
    }

    #[test]
    fn find_recipe_prefers_first_complete_and_uses_fallback_with_requires_space() {
        let host = test_host(
            &["minecraft:iron_ingot", "minecraft:gold_ingot", "minecraft:emerald"],
            &[],
        );
        let definition = io_definition();
        let query = TestQuery::empty();
        let resolved_iron = resolved_items(&host, &["minecraft:iron_ingot"]);
        let first = recipe(
            "infinity_nexus_multiblock:first",
            &definition.id,
            11,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let second = recipe(
            "infinity_nexus_multiblock:second",
            &definition.id,
            12,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:emerald", 1)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(first.clone(), resolved_iron.clone());
        recipes.add(second.clone(), resolved_iron.clone());

        // Ambos completaveis: o primeiro da ordem vence.
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.env = TestEnv::default()
            .item_template(&host, "minecraft:gold_ingot", 1)
            .item_template(&host, "minecraft:emerald", 1);
        let mut runtime = RecipeRuntime::default();
        let mut upgrades = UpgradeRuntime::default();
        let world = spec(&host, Some(&definition), &query);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime.active_recipe_id.as_deref(), Some(first.id.as_str()));
        assert_eq!(runtime.max_progress, 11);
        assert!(outcome.changed);

        // Saida cheia: canComplete false. A receita com saida de recurso em
        // storage `requires_space_to_start` e' ignorada; as demais viram
        // fallback, mantendo a primeira.
        let space_needed = recipe(
            "infinity_nexus_multiblock:space_needed",
            &definition.id,
            13,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![
                item_output("minecraft:gold_ingot", 1),
                resource_output("chemical", "oxygen", 1, "t2"),
            ],
        );
        let fallback_1 = recipe(
            "infinity_nexus_multiblock:fallback_1",
            &definition.id,
            14,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let fallback_2 = recipe(
            "infinity_nexus_multiblock:fallback_2",
            &definition.id,
            15,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(space_needed, resolved_iron.clone());
        recipes.add(fallback_1.clone(), resolved_iron.clone());
        recipes.add(fallback_2, resolved_iron);
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            Some(item_stack(&host, "minecraft:gold_ingot", 64)),
        ]);
        parts.resources = TestResources::with(
            TestStorage::new("chemical", vec![TestTank::new("t2", 10).accepting("oxygen")])
                .requires_space(),
        );
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = RecipeRuntime::default();
        let mut upgrades = UpgradeRuntime::default();
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(
            runtime.active_recipe_id.as_deref(),
            Some(fallback_1.id.as_str())
        );
        assert_eq!(runtime.max_progress, 14);
        assert!(outcome.changed);
    }

    #[test]
    fn no_active_recipe_resets_stale_fields_or_stays_clean() {
        let host = test_host(&["minecraft:iron_ingot"], &[]);
        let definition = io_definition();
        let query = TestQuery::empty();
        let recipes = TestRecipes::default();
        let world = spec(&host, Some(&definition), &query);

        // Limpo e sem receita: nada muda.
        let mut parts = Parts::default();
        let mut runtime = RecipeRuntime::default();
        let mut upgrades = UpgradeRuntime::default();
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(
            outcome,
            TickOutcome {
                motion: MotionIntent::Stop,
                ..Default::default()
            }
        );
        assert_eq!(runtime, RecipeRuntime::default());

        // progress/maxProgress/activeEntityTypes obsoletos: reset sem sync
        // quando so havia progresso.
        let mut runtime = RecipeRuntime {
            progress: 5,
            max_progress: 10,
            ..RecipeRuntime::default()
        };
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert!(outcome.changed);
        assert!(!outcome.sync);

        // Lista de entidades obsoleta sem progresso: reset + sync.
        let mut runtime = RecipeRuntime {
            active_entity_types: vec!["minecraft:pig".into()],
            ..RecipeRuntime::default()
        };
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert!(outcome.changed);
        assert!(outcome.sync);
    }

    // -----------------------------------------------------------------------
    // Boosters (9.7): refresh/contagem e valores aplicados no tick
    // -----------------------------------------------------------------------

    #[test]
    fn refresh_upgrades_counts_members_with_rotation_and_respects_matcher() {
        let mut definition = base_definition();
        definition.pattern.anchor_offset = [1, 0, 0];
        definition.pattern.upgrade_cells = vec![
            UpgradeCell {
                x: 0,
                y: 1,
                z: 0,
                symbol: 'U',
            },
            UpgradeCell {
                x: 1,
                y: 2,
                z: 0,
                symbol: 'U',
            },
        ];
        definition.upgrades = vec![
            modifier_upgrade(UpgradeModifier::Speed, UpgradeMode::Additive, 0.5, 1),
            modifier_upgrade(UpgradeModifier::Energy, UpgradeMode::Additive, 0.25, 5),
            MultiblockUpgrade {
                matcher: BlockMatcher {
                    kind: MatcherKind::Block {
                        block_id: "minecraft:dirt".to_string(),
                    },
                },
                modifier: UpgradeModifier::Output,
                mode: UpgradeMode::Additive,
                factor: 1.0,
                max_blocks: 5,
            },
        ];
        let controller = [10, 64, 10];

        // Sem rotacao: origem = [9,64,10]; celulas em [9,65,10] e [10,66,10].
        let query = TestQuery::matching_at("minecraft:stone", vec![[9, 65, 10], [10, 66, 10]]);
        let mut upgrades = UpgradeRuntime::default();
        state::refresh_upgrades_into(
            &query,
            &mut upgrades,
            Some(&definition),
            StructureRotation::None,
            controller,
        );
        assert_eq!(upgrades.members, vec![[9, 65, 10], [10, 66, 10]]);
        assert_eq!(upgrades.counts, vec![2, 2, 0]);
        // max_blocks=1 limita speed a 1 bloco: (1 - 0.5) = 0.5, e nao 0.
        assert_eq!(
            upgrade_math::combine(
                &definition.upgrades,
                UpgradeModifier::Speed,
                &upgrades.counts
            ),
            UpgradeBonus {
                multiplier: 0.5,
                flat: 0.0
            }
        );
        // Energy: 2 blocos * 0.25 = 0.5 de reducao.
        assert_eq!(
            upgrade_math::combine(
                &definition.upgrades,
                UpgradeModifier::Energy,
                &upgrades.counts
            ),
            UpgradeBonus {
                multiplier: 0.5,
                flat: 0.0
            }
        );
        // Matcher de dirt nao casa com stone: fica identidade.
        assert_eq!(
            upgrade_math::combine(
                &definition.upgrades,
                UpgradeModifier::Output,
                &upgrades.counts
            ),
            UpgradeBonus::IDENTITY
        );

        // Clockwise90: origem = [10,64,9]; celula [0,1,0] -> [10,65,9] e
        // celula [1,2,0] -> [0,2,1] rotacionada -> [10,66,10].
        let rotated = TestQuery::matching_at("minecraft:stone", vec![[10, 65, 9], [10, 66, 10]]);
        state::refresh_upgrades_into(
            &rotated,
            &mut upgrades,
            Some(&definition),
            StructureRotation::Clockwise90,
            controller,
        );
        assert_eq!(upgrades.members, vec![[10, 65, 9], [10, 66, 10]]);
        assert_eq!(upgrades.counts, vec![2, 2, 0]);

        // Apenas uma celula com estado: counts por upgrade (sem cap aqui).
        let one = TestQuery::matching_at("minecraft:stone", vec![[10, 65, 9]]);
        state::refresh_upgrades_into(
            &one,
            &mut upgrades,
            Some(&definition),
            StructureRotation::Clockwise90,
            controller,
        );
        assert_eq!(upgrades.members, vec![[10, 65, 9], [10, 66, 10]]);
        assert_eq!(upgrades.counts, vec![1, 1, 0]);

        // Nenhuma posicao com estado: membros calculados, counts zerados.
        let none = TestQuery::matching_at("minecraft:stone", Vec::new());
        state::refresh_upgrades_into(
            &none,
            &mut upgrades,
            Some(&definition),
            StructureRotation::Clockwise90,
            controller,
        );
        assert_eq!(upgrades.members, vec![[10, 65, 9], [10, 66, 10]]);
        assert_eq!(upgrades.counts, vec![0, 0, 0]);

        // Demais rotacoes dos membros.
        for (rotation, expected) in [
            (
                StructureRotation::Clockwise180,
                vec![[11, 65, 10], [10, 66, 10]],
            ),
            (
                StructureRotation::Counterclockwise90,
                vec![[10, 65, 11], [10, 66, 10]],
            ),
        ] {
            state::refresh_upgrades_into(
                &none,
                &mut upgrades,
                Some(&definition),
                rotation,
                controller,
            );
            assert_eq!(upgrades.members, expected);
            assert_eq!(upgrades.counts, vec![0, 0, 0]);
        }

        // Sem celulas de upgrade: membros vazios e counts zerados.
        definition.pattern.upgrade_cells.clear();
        state::refresh_upgrades_into(
            &query,
            &mut upgrades,
            Some(&definition),
            StructureRotation::None,
            controller,
        );
        assert!(upgrades.members.is_empty());
        assert_eq!(upgrades.counts, vec![0, 0, 0]);
    }

    #[test]
    fn tick_applies_rotated_upgrade_cells_from_controller_position() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let mut definition = io_definition();
        definition.pattern.anchor_offset = [1, 0, 0];
        definition.pattern.upgrade_cells = vec![UpgradeCell {
            x: 1,
            y: 2,
            z: 0,
            symbol: 'U',
        }];
        definition.upgrades = vec![speed_upgrade(0.5, 1)];
        let recipe_a = recipe(
            "infinity_nexus_multiblock:rotated_upgrade_recipe",
            &definition.id,
            20,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(
            recipe_a.clone(),
            resolved_items(&host, &["minecraft:iron_ingot"]),
        );

        // Clockwise90 com controlador em [10,64,10]: origem [10,64,9] e a
        // celula [1,2,0] rotacionada vira [0,2,1] -> [10,66,10].
        let query = TestQuery::matching_at("minecraft:stone", vec![[10, 66, 10]]);
        let request = TickRequest {
            host: &host,
            level_available: true,
            dimension: "minecraft:overworld",
            definition: Some(&definition),
            formed: true,
            controller_pos: [10, 64, 10],
            origin: [10, 64, 9],
            rotation: StructureRotation::Clockwise90,
            members: &[],
            query: &query,
        };

        // Inicio de receita: startRecipe chama refreshUpgrades com posicao e
        // rotacao do request.
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = RecipeRuntime::default();
        let mut upgrades = UpgradeRuntime::default();
        let outcome = tick(
            &request,
            &mut runtime,
            &mut upgrades,
            &mut parts.inventory,
            &mut parts.fluids,
            &mut parts.energy,
            &mut parts.resources,
            &recipes,
            |_| true,
            |_| Vec::new(),
            &mut parts.entities,
            &mut parts.env,
        );
        assert_eq!(
            runtime.active_recipe_id.as_deref(),
            Some(recipe_a.id.as_str())
        );
        assert_eq!(runtime.max_progress, 10, "20 ticks com speed 0.5");
        assert_eq!(upgrades.members, vec![[10, 66, 10]]);
        assert_eq!(upgrades.counts, vec![1]);
        assert!(outcome.changed);

        // Resolucao de receita ativa (maxProgress <= 0): mesmo refresh.
        let mut runtime = RecipeRuntime {
            active_recipe_id: Some(recipe_a.id.clone()),
            ..RecipeRuntime::default()
        };
        let mut upgrades = UpgradeRuntime::default();
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let outcome = tick(
            &request,
            &mut runtime,
            &mut upgrades,
            &mut parts.inventory,
            &mut parts.fluids,
            &mut parts.energy,
            &mut parts.resources,
            &recipes,
            |_| true,
            |_| Vec::new(),
            &mut parts.entities,
            &mut parts.env,
        );
        assert_eq!(runtime.max_progress, 10);
        assert_eq!(runtime.progress, 1);
        assert_eq!(upgrades.members, vec![[10, 66, 10]]);
        assert_eq!(upgrades.counts, vec![1]);
        assert!(outcome.changed);

        // Estado presente apenas na posicao sem rotacao ([9,65,10]) nao conta.
        let wrong = TestQuery::matching_at("minecraft:stone", vec![[9, 65, 10]]);
        let wrong_request = TickRequest {
            query: &wrong,
            ..request
        };
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = RecipeRuntime::default();
        let mut upgrades = UpgradeRuntime::default();
        tick(
            &wrong_request,
            &mut runtime,
            &mut upgrades,
            &mut parts.inventory,
            &mut parts.fluids,
            &mut parts.energy,
            &mut parts.resources,
            &recipes,
            |_| true,
            |_| Vec::new(),
            &mut parts.entities,
            &mut parts.env,
        );
        assert_eq!(
            runtime.active_recipe_id.as_deref(),
            Some(recipe_a.id.as_str())
        );
        assert_eq!(runtime.max_progress, 20, "sem upgrade valido, tempo cheio");
        assert_eq!(upgrades.members, vec![[10, 66, 10]]);
        assert_eq!(upgrades.counts, vec![0]);
    }

    #[test]
    fn efficiency_upgrade_reduces_item_inputs_and_blocks_without_booster() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let definition = with_upgrades(
            io_definition(),
            vec![modifier_upgrade(
                UpgradeModifier::Efficiency,
                UpgradeMode::Additive,
                0.5,
                1,
            )],
        );
        let query = TestQuery::matching("minecraft:stone");
        let recipe_a = recipe(
            "infinity_nexus_multiblock:efficiency_recipe",
            &definition.id,
            1,
            vec![item_input("minecraft:iron_ingot", 3)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(
            recipe_a.clone(),
            resolved_items(&host, &["minecraft:iron_ingot"]),
        );
        let world = spec(&host, Some(&definition), &query);

        // Sem booster (counts zerados): precisa de 3 ferros; com 2 nao inicia.
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 2)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = RecipeRuntime::default();
        let mut upgrades = UpgradeRuntime::default();
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert_eq!(
            parts.inventory.slots[0].as_ref().map(|stack| stack.count()),
            Some(2)
        );
        assert_eq!(
            outcome,
            TickOutcome {
                motion: MotionIntent::Stop,
                ..Default::default()
            }
        );

        // Com efficiency 0.5 (1 bloco): scaled_input(3, 0.5) = ceil(1.5) = 2.
        let mut upgrades = UpgradeRuntime::default();
        state::refresh_upgrades_into(
            &query,
            &mut upgrades,
            Some(&definition),
            StructureRotation::None,
            [0, 0, 0],
        );
        assert_eq!(upgrades.counts, vec![1]);
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 2)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = RecipeRuntime::default();
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(
            runtime.active_recipe_id.as_deref(),
            Some(recipe_a.id.as_str())
        );
        assert_eq!(runtime.max_progress, 1);
        assert_eq!(
            parts.inventory.slots[0].as_ref().map(|stack| stack.count()),
            Some(2),
            "iniciar nao consome"
        );
        assert!(outcome.changed);

        // Conclui consumindo 2 (e nao 3) e produz 1 ouro.
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert_eq!(parts.inventory.slots[0], None);
        assert_eq!(
            parts.inventory.slots[1]
                .as_ref()
                .map(|stack| (stack.item(), stack.count())),
            Some((item_key(&host, "minecraft:gold_ingot"), 1))
        );
        assert!(outcome.changed);
    }

    #[test]
    fn efficiency_upgrade_reduces_fluid_and_resource_inputs() {
        let host = test_host(&[], &["minecraft:water"]);
        let definition = with_upgrades(
            base_definition(),
            vec![modifier_upgrade(
                UpgradeModifier::Efficiency,
                UpgradeMode::Additive,
                0.5,
                1,
            )],
        );
        let query = TestQuery::matching("minecraft:stone");
        let recipe_a = recipe(
            "infinity_nexus_multiblock:fluid_resource_efficiency",
            &definition.id,
            1,
            vec![
                fluid_input("minecraft:water", 100),
                resource_input("chemical", "hydrogen", 100),
            ],
            vec![resource_output("chemical", "oxygen", 10, "t2")],
        );
        let resolved = ResolvedIngredients {
            item: Vec::new(),
            fluid: vec![ResolvedFluidIngredient::Keys(vec![fluid_key(
                &host,
                "minecraft:water",
            )])],
        };
        let mut recipes = TestRecipes::default();
        recipes.add(recipe_a.clone(), resolved);
        let world = spec(&host, Some(&definition), &query);

        let mut upgrades = UpgradeRuntime::default();
        state::refresh_upgrades_into(
            &query,
            &mut upgrades,
            Some(&definition),
            StructureRotation::None,
            [0, 0, 0],
        );
        assert_eq!(upgrades.counts, vec![1]);
        let water = FluidResource::of(&fluid_stack(&host, "minecraft:water", 100));
        let mut parts = Parts::default();
        // Fluido: 100 (SizedFluidIngredient exige >= 100 cru); efficiency 0.5
        // consome 50.
        parts.fluids = TestFluids::with_tank(Some(water.clone()), 100);
        // Recurso: 50 disponivel; sem efficiency (100) nao casaria, com 0.5
        // scaled_input(100, 0.5) = 50.
        parts.resources = TestResources::with(TestStorage::new(
            "chemical",
            vec![
                TestTank::new("t1", 200)
                    .filled("hydrogen", 50)
                    .accepting("hydrogen"),
                TestTank::new("t2", 50).accepting("oxygen"),
            ],
        ));
        let mut runtime = RecipeRuntime::default();
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(
            runtime.active_recipe_id.as_deref(),
            Some(recipe_a.id.as_str())
        );
        assert_eq!(runtime.max_progress, 1);
        assert_eq!(parts.fluids.tanks[0].1, 100, "iniciar nao consome");
        assert_eq!(parts.resources.storages[0].tanks[0].amount, 50);
        assert!(outcome.changed);

        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert_eq!(parts.fluids.tanks, vec![(Some(water), 50)]);
        assert_eq!(parts.fluids.set_calls.len(), 1);
        assert_eq!(parts.fluids.set_calls[0].0, 0);
        assert_eq!(parts.fluids.set_calls[0].2, 50);
        let storage = &parts.resources.storages[0];
        assert_eq!(storage.extracts, vec![(0, "hydrogen".to_string(), 50, false)]);
        assert_eq!(storage.inserts, vec![(1, "oxygen".to_string(), 10, false)]);
        assert_eq!(storage.tanks[0].amount, 0);
        assert!(storage.tanks[0].resource.is_empty());
        assert_eq!(storage.tanks[1].amount, 10);
        assert_eq!(storage.tanks[1].resource, "oxygen");
        assert!(outcome.changed);
    }

    fn run_output_bonus_ticks(
        host: &FakeHost,
        definition: &MultiblockDefinition,
        recipe: &MultiblockRecipe,
        query: &TestQuery,
        doubles: Vec<f64>,
    ) -> (Option<u32>, Vec<f64>, RecipeRuntime) {
        let mut recipes = TestRecipes::default();
        recipes.add(
            recipe.clone(),
            resolved_items(host, &["minecraft:iron_ingot"]),
        );
        let world = spec(host, Some(definition), query);
        let mut upgrades = UpgradeRuntime::default();
        state::refresh_upgrades_into(
            query,
            &mut upgrades,
            Some(definition),
            StructureRotation::None,
            [0, 0, 0],
        );
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        let mut env = TestEnv::default().item_template(host, "minecraft:gold_ingot", 1);
        env.doubles = doubles.into();
        parts.env = env;
        let mut runtime = RecipeRuntime::default();
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(
            runtime.active_recipe_id.as_deref(),
            Some(recipe.id.as_str())
        );
        assert!(outcome.changed);
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert!(outcome.changed);
        let gold = parts.inventory.slots[1]
            .as_ref()
            .map(|stack| stack.count());
        let leftover = std::mem::take(&mut parts.env.doubles).into_iter().collect();
        (gold, leftover, runtime)
    }

    #[test]
    fn output_bonus_scales_outputs_and_rolls_extra_on_completion() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let query = TestQuery::matching("minecraft:stone");
        let recipe_a = recipe(
            "infinity_nexus_multiblock:output_bonus_recipe",
            "infinity_nexus_multiblock:test",
            1,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );

        // Additive 0.5 -> 1.5: 1 ouro vira 1 + chance de 1 extra (fracao 0.5).
        let definition = with_upgrades(
            io_definition(),
            vec![modifier_upgrade(
                UpgradeModifier::Output,
                UpgradeMode::Additive,
                0.5,
                1,
            )],
        );
        let (gold, leftover, runtime) =
            run_output_bonus_ticks(&host, &definition, &recipe_a, &query, vec![0.4]);
        assert_eq!(gold, Some(2), "0.4 < 0.5 rola o extra");
        assert!(leftover.is_empty(), "next_double consumido no roll extra");
        assert_eq!(runtime, RecipeRuntime::default());

        let (gold, leftover, runtime) =
            run_output_bonus_ticks(&host, &definition, &recipe_a, &query, vec![0.6]);
        assert_eq!(gold, Some(1), "0.6 >= 0.5 nao rola o extra");
        assert!(leftover.is_empty(), "next_double ainda e' consumido");
        assert_eq!(runtime, RecipeRuntime::default());

        // Additive 1.0 + Flat 1.0 -> mult 2, flat 1: 1*2+1 = 3 exato.
        let definition = with_upgrades(
            io_definition(),
            vec![
                modifier_upgrade(UpgradeModifier::Output, UpgradeMode::Additive, 1.0, 1),
                modifier_upgrade(UpgradeModifier::Output, UpgradeMode::Flat, 1.0, 1),
            ],
        );
        let (gold, leftover, runtime) =
            run_output_bonus_ticks(&host, &definition, &recipe_a, &query, vec![0.0]);
        assert_eq!(gold, Some(3), "1 * 2 + 1 = 3");
        assert_eq!(leftover, vec![0.0], "fracao zero nao consome next_double");
        assert_eq!(runtime, RecipeRuntime::default());
    }

    #[test]
    fn speed_energy_and_thread_boosters_apply_combined_modes_in_tick() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let definition = with_upgrades(
            io_definition(),
            vec![
                modifier_upgrade(UpgradeModifier::Speed, UpgradeMode::Additive, 0.5, 1),
                modifier_upgrade(UpgradeModifier::Speed, UpgradeMode::Multiplicative, 0.5, 1),
                modifier_upgrade(UpgradeModifier::Energy, UpgradeMode::Additive, 0.25, 1),
                modifier_upgrade(UpgradeModifier::Energy, UpgradeMode::Flat, 10.0, 1),
                modifier_upgrade(UpgradeModifier::Thread, UpgradeMode::Additive, 1.0, 1),
            ],
        );
        let query = TestQuery::matching("minecraft:stone");
        let recipe_a = recipe(
            "infinity_nexus_multiblock:combined_boosters_recipe",
            &definition.id,
            20,
            vec![
                item_input("minecraft:iron_ingot", 1),
                RecipeIngredient::Energy(100),
            ],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(
            recipe_a.clone(),
            resolved_items(&host, &["minecraft:iron_ingot"]),
        );
        let world = spec(&host, Some(&definition), &query);

        let mut upgrades = UpgradeRuntime::default();
        state::refresh_upgrades_into(
            &query,
            &mut upgrades,
            Some(&definition),
            StructureRotation::None,
            [0, 0, 0],
        );
        assert_eq!(upgrades.counts, vec![1, 1, 1, 1, 1]);

        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 2)),
            None,
        ]);
        parts.energy = TestEnergy::new(1000, 1000);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = RecipeRuntime::default();

        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(
            runtime.active_recipe_id.as_deref(),
            Some(recipe_a.id.as_str())
        );
        // Speed: (1 - 0.5) * (1 - 0.5) = 0.25 -> 20 * 0.25 = 5 ticks.
        assert_eq!(runtime.max_progress, 5);
        // Thread: 1 + floor(1.0) = 2.
        assert_eq!(runtime.active_threads, 2);
        // Energy: ceil(100 * 0.75 - 10) = 65 por craft; x2 threads = 130.
        assert_eq!(runtime.active_energy_total, 130);
        assert_eq!(runtime.progress, 0);
        assert_eq!(parts.energy.amount, 1000, "iniciar nao cobra energia");
        assert_eq!(
            parts.inventory.slots[0].as_ref().map(|stack| stack.count()),
            Some(2),
            "iniciar nao consome insumos"
        );
        assert!(outcome.changed);

        // 5 ticks ativos, 26 de energia por tick (130 / 5).
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime.progress, 1);
        assert_eq!(parts.energy.amount, 974);
        assert_eq!(runtime.active_recipe_id.as_deref(), Some(recipe_a.id.as_str()));
        assert!(outcome.changed);

        for _ in 0..4 {
            run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        }
        assert_eq!(runtime, RecipeRuntime::default());
        assert_eq!(parts.energy.amount, 870);
        // 5 ticks de 26 + commit de cada um dos 2 crafts (sem saída de
        // energia, o commit regrava o saldo atual 870 como no Java).
        assert_eq!(
            parts.energy.set_calls,
            vec![974, 948, 922, 896, 870, 870, 870]
        );
        assert_eq!(parts.inventory.slots[0], None);
        // 2 threads -> 2 crafts no tick de conclusao.
        assert_eq!(
            parts.inventory.slots[1]
                .as_ref()
                .map(|stack| (stack.item(), stack.count())),
            Some((item_key(&host, "minecraft:gold_ingot"), 2))
        );
    }

    #[test]
    fn thread_booster_clamps_to_max_threads_and_crafts_full_count() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let definition = with_upgrades(
            io_definition(),
            vec![modifier_upgrade(
                UpgradeModifier::Thread,
                UpgradeMode::Additive,
                1000.0,
                1,
            )],
        );
        let query = TestQuery::matching("minecraft:stone");
        let recipe_a = recipe(
            "infinity_nexus_multiblock:thread_clamp_recipe",
            &definition.id,
            1,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:gold_ingot", 1)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(
            recipe_a.clone(),
            resolved_items(&host, &["minecraft:iron_ingot"]),
        );
        let world = spec(&host, Some(&definition), &query);
        let mut upgrades = UpgradeRuntime::default();
        state::refresh_upgrades_into(
            &query,
            &mut upgrades,
            Some(&definition),
            StructureRotation::None,
            [0, 0, 0],
        );
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 64)),
            None,
        ]);
        parts.env = TestEnv::default().item_template(&host, "minecraft:gold_ingot", 1);
        let mut runtime = RecipeRuntime::default();
        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(
            runtime.active_recipe_id.as_deref(),
            Some(recipe_a.id.as_str())
        );
        assert_eq!(runtime.max_progress, 1);
        assert_eq!(runtime.active_threads, upgrade_math::MAX_THREADS);
        assert_eq!(runtime.active_energy_total, 0);
        assert_eq!(
            parts.inventory.slots[0].as_ref().map(|stack| stack.count()),
            Some(64)
        );
        assert!(outcome.changed);

        let outcome = run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
        assert_eq!(runtime, RecipeRuntime::default());
        assert_eq!(parts.inventory.slots[0], None);
        assert_eq!(
            parts.inventory.slots[1]
                .as_ref()
                .map(|stack| (stack.item(), stack.count())),
            Some((item_key(&host, "minecraft:gold_ingot"), 64))
        );
        assert!(outcome.changed);
    }

    /// `MultiblockGameTests.assertUpgradeCounting` + `assertUpgradeOutput`.
    #[test]
    fn java_steam_generator_upgrade_output_scenario_matches_exactly() {
        let host = test_host(&["minecraft:coal"], &[]);
        let definition = decode_shipped_definition(
            "steam_generator",
            include_str!("../data/infinity_nexus_multiblock/multiblock/steam_generator.json"),
        );
        assert_eq!(
            definition.upgrades.len(),
            1,
            "steam_generator must load one upgrade"
        );
        assert_eq!(definition.pattern.upgrade_key, Some('U'));

        let controller = [0, 0, 0];
        let members = definition.upgrade_members(controller, StructureRotation::None);
        assert_eq!(
            members.len(),
            4,
            "steam_generator must expose four upgrade cells"
        );

        let mut query = TestQuery::matching_at("minecraft:gold_block", members);
        query.dimension = "minecraft:the_nether".to_string();
        let mut upgrades = UpgradeRuntime::default();
        state::refresh_upgrades_into(
            &query,
            &mut upgrades,
            Some(&definition),
            StructureRotation::None,
            controller,
        );
        assert_eq!(
            upgrades.counts,
            vec![4],
            "steam_generator gold boosters were not counted"
        );

        let recipe = crate::recipes::parse_recipe_json(
            "infinity_nexus_multiblock:steam_generator",
            include_str!("../data/infinity_nexus_multiblock/recipe/steam_generator.json"),
        )
        .expect("shipped steam generator recipe");
        let coal = item_key(&host, "minecraft:coal");
        let mut recipes = TestRecipes::default();
        recipes.add(
            recipe,
            ResolvedIngredients {
                item: vec![ResolvedItemIngredient::Keys(vec![coal].into())],
                fluid: Vec::new(),
            },
        );

        let world = RequestSpec {
            host: &host,
            dimension: "minecraft:the_nether",
            definition: Some(&definition),
            formed: true,
            level_available: true,
            query: &query,
            members: &[],
        };

        let mut parts = Parts::default();
        parts.energy = TestEnergy::new(0, 100_000);
        parts.inventory = TestInventory::new(vec![None]);
        let mut runtime = RecipeRuntime::default();

        assert_eq!(
            run_info_status(&world, &mut runtime, &upgrades, &recipes, &mut parts),
            [0, 1, 1],
            "steam_generator info status must report no recipe without inputs"
        );

        parts.inventory.slots[0] = Some(item_stack(&host, "minecraft:coal", 2));
        let initial_energy = parts.energy.amount;
        let mut started = false;
        for tick in 0..80 {
            run_tick(&world, &mut runtime, &mut upgrades, &recipes, &mut parts);
            let processing = runtime.active_recipe_id.is_some();
            if processing {
                started = true;
            } else if started && parts.inventory.slots[0].is_some() {
                panic!(
                    "steam_generator stopped processing while another recipe was \
                     available at tick {tick}"
                );
            }
        }
        assert!(started, "steam_generator never entered the processing state");
        let energy = parts.energy.amount - initial_energy;
        assert_eq!(
            energy, 1200,
            "steam_generator with four gold boosters produced {energy} FE instead \
             of 1200; counts={:?}",
            upgrades.counts
        );
        assert!(
            parts.inventory.slots[0].is_none(),
            "both coal inputs should be consumed"
        );
    }

    // -----------------------------------------------------------------------
    // infoStatus / recipeAvailability (9.8)
    // -----------------------------------------------------------------------

    #[test]
    fn info_status_without_level_returns_zeros_and_preserves_cache() {
        let host = test_host(&["minecraft:iron_ingot"], &[]);
        let definition = io_definition();
        let query = TestQuery::empty().with_game_time(Some(10));
        let recipes = TestRecipes::default();
        let mut parts = Parts::default();
        let mut runtime = RecipeRuntime {
            cached_info_status: [1, 1, 1],
            last_info_status_game_time: 5,
            ..RecipeRuntime::default()
        };
        let mut world = spec(&host, Some(&definition), &query);
        world.level_available = false;
        let status = run_info_status(
            &world,
            &mut runtime,
            &UpgradeRuntime::default(),
            &recipes,
            &mut parts,
        );
        assert_eq!(status, [0, 0, 0]);
        assert_eq!(runtime.cached_info_status, [1, 1, 1]);
        assert_eq!(runtime.last_info_status_game_time, 5);
    }

    #[test]
    fn info_status_handles_missing_non_recipe_and_build_flag() {
        let host = test_host(&[], &[]);
        let recipes = TestRecipes::default();
        let upgrades = UpgradeRuntime::default();
        let mut parts = Parts::default();
        let mut runtime = RecipeRuntime::default();

        // Sem definicao (com level): recipe=0, dimension=0, build=formado.
        let query = TestQuery::empty().with_game_time(Some(1));
        let world = spec(&host, None, &query);
        assert_eq!(
            run_info_status(&world, &mut runtime, &upgrades, &recipes, &mut parts),
            [0, 1, 0]
        );
        assert_eq!(runtime.cached_info_status, [0, 1, 0]);
        assert_eq!(runtime.last_info_status_game_time, 1);

        // Tipo nao-receita, nao formado: recipe=2, build=0, dimension=2.
        let mut definition = base_definition();
        definition.mtype = MultiblockType::Storage;
        let query2 = TestQuery::empty().with_game_time(Some(2));
        let mut world = spec(&host, Some(&definition), &query2);
        world.formed = false;
        assert_eq!(
            run_info_status(&world, &mut runtime, &upgrades, &recipes, &mut parts),
            [2, 0, 2]
        );
        assert_eq!(runtime.cached_info_status, [2, 0, 2]);
        assert_eq!(runtime.last_info_status_game_time, 2);

        // Mesmo tipo, formado, novo game time: build passa a 1.
        let query3 = TestQuery::empty().with_game_time(Some(3));
        let world = spec(&host, Some(&definition), &query3);
        assert_eq!(
            run_info_status(&world, &mut runtime, &upgrades, &recipes, &mut parts),
            [2, 1, 2]
        );
        assert_eq!(runtime.cached_info_status, [2, 1, 2]);
        assert_eq!(runtime.last_info_status_game_time, 3);
    }

    #[test]
    fn info_status_recipe_checks_dimension_and_inputs() {
        let host = test_host(&["minecraft:iron_ingot"], &[]);
        let definition = io_definition();
        let mut nether_recipe = recipe(
            "infinity_nexus_multiblock:nether",
            &definition.id,
            20,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:iron_ingot", 1)],
        );
        nether_recipe.dimensions = vec!["minecraft:the_nether".into()];
        let mut recipes = TestRecipes::default();
        recipes.add(
            nether_recipe,
            resolved_items(&host, &["minecraft:iron_ingot"]),
        );
        let upgrades = UpgradeRuntime::default();
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);

        // Dimensao errada: nenhuma receita casa a dimensao -> dimension=0.
        let query = TestQuery::empty().with_game_time(Some(1));
        let mut world = spec(&host, Some(&definition), &query);
        world.dimension = "minecraft:overworld";
        let mut runtime = RecipeRuntime::default();
        assert_eq!(
            run_info_status(&world, &mut runtime, &upgrades, &recipes, &mut parts),
            [0, 1, 0]
        );

        // Dimensao certa, sem insumo: dimension=1, recipe=0.
        let mut parts_without_input = Parts::default();
        let query = TestQuery::empty().with_game_time(Some(1));
        let mut world = spec(&host, Some(&definition), &query);
        world.dimension = "minecraft:the_nether";
        let mut runtime = RecipeRuntime::default();
        assert_eq!(
            run_info_status(
                &world,
                &mut runtime,
                &upgrades,
                &recipes,
                &mut parts_without_input
            ),
            [0, 1, 1]
        );

        // Dimensao certa e insumo presente: receita disponivel.
        let query = TestQuery::empty().with_game_time(Some(2));
        let mut world = spec(&host, Some(&definition), &query);
        world.dimension = "minecraft:the_nether";
        let mut runtime = RecipeRuntime::default();
        assert_eq!(
            run_info_status(&world, &mut runtime, &upgrades, &recipes, &mut parts),
            [1, 1, 1]
        );

        // Sem receitas para a definicao: dimension=0.
        let query = TestQuery::empty().with_game_time(Some(3));
        let world = spec(&host, Some(&definition), &query);
        let mut runtime = RecipeRuntime::default();
        assert_eq!(
            run_info_status(
                &world,
                &mut runtime,
                &upgrades,
                &TestRecipes::default(),
                &mut parts
            ),
            [0, 1, 0]
        );
    }

    #[test]
    fn info_status_availability_checks_energy_resource_fluid_and_entities() {
        let host = test_host(&["minecraft:iron_ingot"], &["minecraft:water"]);
        let upgrades = UpgradeRuntime::default();

        // Energia: sem storage de energia fica indisponivel; com storage, ok.
        let definition = io_definition();
        let energy_recipe = recipe(
            "infinity_nexus_multiblock:info_energy",
            &definition.id,
            20,
            vec![
                item_input("minecraft:iron_ingot", 1),
                RecipeIngredient::Energy(100),
            ],
            vec![item_output("minecraft:iron_ingot", 1)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(
            energy_recipe,
            resolved_items(&host, &["minecraft:iron_ingot"]),
        );
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        let query = TestQuery::empty().with_game_time(Some(1));
        let world = spec(&host, Some(&definition), &query);
        let mut runtime = RecipeRuntime::default();
        assert_eq!(
            run_info_status(&world, &mut runtime, &upgrades, &recipes, &mut parts),
            [0, 1, 1]
        );
        parts.energy = TestEnergy::new(1000, 1000);
        let mut runtime = RecipeRuntime::default();
        assert_eq!(
            run_info_status(&world, &mut runtime, &upgrades, &recipes, &mut parts),
            [1, 1, 1]
        );

        // Recurso: sem o kind fica indisponivel; com tanque contendo o insumo, ok.
        let definition = base_definition();
        let resource_recipe = recipe(
            "infinity_nexus_multiblock:info_resource",
            &definition.id,
            20,
            vec![resource_input("chemical", "hydrogen", 2)],
            vec![],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(resource_recipe, ResolvedIngredients::default());
        let mut parts = Parts::default();
        let world = spec(&host, Some(&definition), &query);
        let mut runtime = RecipeRuntime::default();
        assert_eq!(
            run_info_status(&world, &mut runtime, &upgrades, &recipes, &mut parts),
            [0, 1, 1]
        );
        parts.resources = TestResources::with(TestStorage::new(
            "chemical",
            vec![TestTank::new("t1", 10)
                .filled("hydrogen", 2)
                .accepting("hydrogen")],
        ));
        let mut runtime = RecipeRuntime::default();
        assert_eq!(
            run_info_status(&world, &mut runtime, &upgrades, &recipes, &mut parts),
            [1, 1, 1]
        );

        // Fluido: sem tanque fica indisponivel; com o fluido suficiente, ok.
        let fluid_recipe = recipe(
            "infinity_nexus_multiblock:info_fluid",
            &definition.id,
            20,
            vec![fluid_input("minecraft:water", 10)],
            vec![],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(
            fluid_recipe,
            resolved_fluids(&host, &["minecraft:water"]),
        );
        let mut parts = Parts::default();
        let world = spec(&host, Some(&definition), &query);
        let mut runtime = RecipeRuntime::default();
        assert_eq!(
            run_info_status(&world, &mut runtime, &upgrades, &recipes, &mut parts),
            [0, 1, 1]
        );
        let water = FluidResource::of(&fluid_stack(&host, "minecraft:water", 10));
        parts.fluids = TestFluids::with_tank(Some(water), 10);
        let mut runtime = RecipeRuntime::default();
        assert_eq!(
            run_info_status(&world, &mut runtime, &upgrades, &recipes, &mut parts),
            [1, 1, 1]
        );

        // Entidade: sem entidade encontrada fica indisponivel; com entidade, ok.
        let entity_recipe = recipe(
            "infinity_nexus_multiblock:info_entity",
            &definition.id,
            20,
            vec![entity_input(
                EntityTypeSelector::Direct("minecraft:pig".into()),
                1,
            )],
            vec![],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(entity_recipe, ResolvedIngredients::default());
        let mut parts = Parts::default();
        parts.entities = TestEntities::none();
        let world = spec(&host, Some(&definition), &query);
        let mut runtime = RecipeRuntime::default();
        assert_eq!(
            run_info_status(&world, &mut runtime, &upgrades, &recipes, &mut parts),
            [0, 1, 1]
        );
        parts.entities = TestEntities::some(vec!["minecraft:pig".into()]);
        let mut runtime = RecipeRuntime::default();
        assert_eq!(
            run_info_status(&world, &mut runtime, &upgrades, &recipes, &mut parts),
            [1, 1, 1]
        );
    }

    #[test]
    fn info_status_availability_applies_efficiency_bonus() {
        let host = test_host(&["minecraft:iron_ingot"], &[]);
        let definition = with_upgrades(
            io_definition(),
            vec![modifier_upgrade(
                UpgradeModifier::Efficiency,
                UpgradeMode::Additive,
                0.5,
                1,
            )],
        );
        let recipe_a = recipe(
            "infinity_nexus_multiblock:info_efficiency",
            &definition.id,
            20,
            vec![item_input("minecraft:iron_ingot", 3)],
            vec![item_output("minecraft:iron_ingot", 1)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(
            recipe_a,
            resolved_items(&host, &["minecraft:iron_ingot"]),
        );
        let query = TestQuery::empty().with_game_time(Some(1));
        let world = spec(&host, Some(&definition), &query);
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 2)),
            None,
        ]);

        // Sem booster: precisa de 3 ferros, ha 2 -> indisponivel.
        let mut runtime = RecipeRuntime::default();
        assert_eq!(
            run_info_status(
                &world,
                &mut runtime,
                &UpgradeRuntime::default(),
                &recipes,
                &mut parts
            ),
            [0, 1, 1]
        );

        // Efficiency 0.5 (1 bloco): scaled_input(3, 0.5) = 2 -> disponivel.
        let upgrades = UpgradeRuntime {
            members: Vec::new(),
            counts: vec![1],
        };
        let mut runtime = RecipeRuntime::default();
        assert_eq!(
            run_info_status(&world, &mut runtime, &upgrades, &recipes, &mut parts),
            [1, 1, 1]
        );
    }

    #[test]
    fn info_status_caches_per_game_time_and_handles_missing_game_time() {
        let host = test_host(&["minecraft:iron_ingot"], &[]);
        let definition = io_definition();
        let recipe_a = recipe(
            "infinity_nexus_multiblock:info_cache",
            &definition.id,
            20,
            vec![item_input("minecraft:iron_ingot", 1)],
            vec![item_output("minecraft:iron_ingot", 1)],
        );
        let mut recipes = TestRecipes::default();
        recipes.add(
            recipe_a,
            resolved_items(&host, &["minecraft:iron_ingot"]),
        );
        let upgrades = UpgradeRuntime::default();
        let mut parts = Parts::default();
        parts.inventory = TestInventory::new(vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 1)),
            None,
        ]);
        let mut runtime = RecipeRuntime::default();

        // gameTime 5: disponivel e cacheado.
        let query5 = TestQuery::empty().with_game_time(Some(5));
        let world5 = spec(&host, Some(&definition), &query5);
        assert_eq!(
            run_info_status(&world5, &mut runtime, &upgrades, &recipes, &mut parts),
            [1, 1, 1]
        );
        assert_eq!(runtime.cached_info_status, [1, 1, 1]);
        assert_eq!(runtime.last_info_status_game_time, 5);

        // Mesmo gameTime: devolve o cache mesmo depois de remover o insumo.
        parts.inventory.slots[0] = None;
        assert_eq!(
            run_info_status(&world5, &mut runtime, &upgrades, &recipes, &mut parts),
            [1, 1, 1]
        );
        assert_eq!(runtime.last_info_status_game_time, 5);

        // GameTime seguinte: recalcula e enxerga a falta de insumo.
        let query6 = TestQuery::empty().with_game_time(Some(6));
        let world6 = spec(&host, Some(&definition), &query6);
        assert_eq!(
            run_info_status(&world6, &mut runtime, &upgrades, &recipes, &mut parts),
            [0, 1, 1]
        );
        assert_eq!(runtime.cached_info_status, [0, 1, 1]);
        assert_eq!(runtime.last_info_status_game_time, 6);

        // Sem gameTime: recalcula sempre, atualiza o status cacheado mas nao
        // fixa chave de tempo.
        let mut runtime = RecipeRuntime::default();
        let query_none = TestQuery::empty().with_game_time(None);
        let world_none = spec(&host, Some(&definition), &query_none);
        assert_eq!(
            run_info_status(&world_none, &mut runtime, &upgrades, &recipes, &mut parts),
            [0, 1, 1]
        );
        assert_eq!(runtime.cached_info_status, [0, 1, 1]);
        assert_eq!(runtime.last_info_status_game_time, -1);
        parts.inventory.slots[0] = Some(item_stack(&host, "minecraft:iron_ingot", 1));
        assert_eq!(
            run_info_status(&world_none, &mut runtime, &upgrades, &recipes, &mut parts),
            [1, 1, 1]
        );
        assert_eq!(runtime.cached_info_status, [1, 1, 1]);
        assert_eq!(runtime.last_info_status_game_time, -1);
    }

    // -----------------------------------------------------------------------
    // Adaptadores internos
    // -----------------------------------------------------------------------

    #[test]
    fn slice_inventory_reads_and_writes_within_bounds() {
        let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
        let mut slots = vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 2)),
            None,
        ];
        {
            let mut inventory = SliceInventory::new(&mut slots);
            assert_eq!(
                inventory.get(0).map(|stack| stack.count()),
                Some(2)
            );
            assert_eq!(inventory.get(1), None);
            assert_eq!(inventory.get(5), None);
            // Slot valido sempre dispara callback; fora da faixa nao.
            assert!(inventory.set(0, None));
            assert!(inventory.set(
                1,
                Some(item_stack(&host, "minecraft:gold_ingot", 3)),
            ));
            // Indice fora da fatia e' ignorado sem panic.
            assert!(!inventory.set(5, Some(item_stack(&host, "minecraft:gold_ingot", 1))));

            // `remove` herdado (`RestrictedItemStackHandler.removeItem`):
            // slot valido e nao vazio notifica sempre, inclusive count 0;
            // vazio/fora da faixa nao notifica.
            assert!(inventory.remove(1, 0));
            assert_eq!(
                inventory.get(1).map(|stack| stack.count()),
                Some(3),
                "count 0 notifica sem alterar"
            );
            assert!(inventory.remove(1, 2));
            assert_eq!(inventory.get(1).map(|stack| stack.count()), Some(1));
            assert!(inventory.remove(1, 5));
            assert_eq!(inventory.get(1), None);
            assert!(!inventory.remove(1, 1), "slot vazio nao notifica");
            assert!(!inventory.remove(5, 1), "slot fora da faixa nao notifica");
        }
        assert_eq!(slots[0], None);
        assert_eq!(slots[1], None);
        assert_eq!(slots.len(), 2);
    }

    #[test]
    fn resource_set_adapter_passthrough_and_effects_from_moved_amounts() {
        let mut resources = TestResources::with(TestStorage::new(
            "chemical",
            vec![TestTank::new("t1", 10).accepting("oxygen")],
        ));
        {
            let mut adapter = ResourceSetAdapter {
                inner: &mut resources,
            };
            assert_eq!(TickResourceStorages::kinds(&adapter), vec!["chemical"]);
            let probe = vec!["oxygen".to_string()];
            assert_eq!(
                TickResourceStorages::view(&adapter, "chemical", &probe)
                    .expect("view passthrough")
                    .capacity(0),
                10
            );
            assert!(TickResourceStorages::view(&adapter, "missing", &probe).is_none());
            // `ResourceStorageSet::storage_mut` delega ao `storage_mut` do
            // `TickResourceStorages` (mesmo tank mutavel).
            assert_eq!(
                ResourceStorageSet::storage_mut(&mut adapter, "chemical")
                    .expect("storage mut passthrough")
                    .insert(0, "oxygen", 4, false),
                4
            );
        }
        assert_eq!(resources.storages[0].tanks[0].amount, 4);

        // `commit_output_plan_with_effects`: efeito de recurso so liga com
        // `moved > 0` (capacidade livre > 0 vs tanque cheio/inexistente).
        let plan_with = |amount: i32, tank: &str| processing::OutputPlan {
            items: Vec::new(),
            resources: Vec::new(),
            amounts: Vec::new(),
            energy: 0,
            entities: Vec::new(),
            planned_resources: vec![processing::PlannedResource {
                kind: "chemical".to_string(),
                tank: tank.to_string(),
                id: "oxygen".to_string(),
                amount,
            }],
        };
        let mut inventory = TestInventory::default();
        let mut env = TestEnv::default();

        let mut full = TestResources::with(TestStorage::new(
            "chemical",
            vec![TestTank::new("t1", 10).filled("oxygen", 10)],
        ));
        let mut effects = processing::ProcessingEffects::default();
        {
            let mut adapter = ResourceSetAdapter { inner: &mut full };
            processing::commit_output_plan_with_effects(
                &plan_with(5, "t1"),
                &[],
                &mut inventory,
                None,
                None,
                &mut adapter,
                &mut env,
                &mut effects,
            );
        }
        assert!(!effects.resource_changed, "tanque cheio move 0");
        assert!(!effects.changed());
        assert_eq!(full.storages[0].tanks[0].amount, 10);

        let mut roomy = TestResources::with(TestStorage::new(
            "chemical",
            vec![TestTank::new("t1", 10)],
        ));
        let mut effects = processing::ProcessingEffects::default();
        {
            let mut adapter = ResourceSetAdapter { inner: &mut roomy };
            processing::commit_output_plan_with_effects(
                &plan_with(5, "t1"),
                &[],
                &mut inventory,
                None,
                None,
                &mut adapter,
                &mut env,
                &mut effects,
            );
        }
        assert!(effects.resource_changed);
        assert!(effects.changed());
        assert_eq!(
            effects,
            processing::ProcessingEffects {
                resource_changed: true,
                ..Default::default()
            }
        );
        assert_eq!(roomy.storages[0].tanks[0].amount, 5);
        assert!(!effects.item_changed && !effects.fluid_changed && !effects.energy_changed);
        assert_eq!(inventory.set_calls, 0);
    }

    #[test]
    fn machine_sounds_play_at_block_center_with_blocks_source() {
        let host = test_host(&[], &[]);
        let mut host = host;
        let level = host.level("minecraft:overworld").expect("level fake");
        play_machine_sounds(
            &mut host,
            level,
            [4, 5, 6],
            &[
                "test:processing".to_string(),
                "test:finish".to_string(),
            ],
        );
        assert_eq!(host.sounds.len(), 2);
        let first = &host.sounds[0];
        assert_eq!(first.sound, "test:processing");
        assert_eq!(first.at, [4.5, 5.5, 6.5]);
        assert_eq!(first.source, SoundSource::Blocks);
        assert_eq!((first.volume, first.pitch), (1.0, 1.0));
        let second = &host.sounds[1];
        assert_eq!(second.sound, "test:finish");
        assert_eq!(second.at, [4.5, 5.5, 6.5]);
        assert_eq!(second.source, SoundSource::Blocks);
        assert_eq!((second.volume, second.pitch), (1.0, 1.0));

        // Lista vazia nao toca nada.
        play_machine_sounds(&mut host, level, [0, 0, 0], &[]);
        assert_eq!(host.sounds.len(), 2);
    }

    // -----------------------------------------------------------------------
    // Adaptadores de producao sobre runtime.storage (fluido/energia/recurso)
    // -----------------------------------------------------------------------

    #[test]
    fn runtime_energy_adapter_snapshots_and_sets_storage() {
        let mut storage = MultiblockEnergyStorage::new("energy", 1000, 100, 50);
        {
            let mut adapter = RuntimeEnergyStorage::new(Some(&mut storage));
            assert_eq!(
                adapter.energy(),
                Some(EnergySnapshot {
                    amount: 0,
                    capacity: 1000
                })
            );
            assert!(adapter.set_energy(250), "mudanca real dispara callback");
            assert!(
                !adapter.set_energy(250),
                "valor igual nao dispara callback (SimpleEnergyHandler)"
            );
            assert_eq!(
                adapter.energy(),
                Some(EnergySnapshot {
                    amount: 250,
                    capacity: 1000
                })
            );
        }
        assert_eq!(storage.amount(), 250);

        // Sem energia na definicao (`energyStorage == null`): None e set no-op.
        let mut missing = RuntimeEnergyStorage::new(None);
        assert_eq!(missing.energy(), None);
        assert!(!missing.set_energy(99));
        assert_eq!(missing.energy(), None);
    }

    #[test]
    fn runtime_fluid_adapter_reads_tanks_and_writes_stacks() {
        let host = test_host(&[], &["minecraft:water"]);
        let tank = crate::definitions::types::FluidTank {
            id: "tank".to_string(),
            capacity: 1000,
            max_receive: 1000,
            max_extract: 1000,
            filter: None,
            port: None,
        };
        let handler = MultiblockFluidHandler::new(vec![tank], || {});
        let water = FluidResource::of(&fluid_stack(&host, "minecraft:water", 1));

        let mut adapter = RuntimeFluidStorage::new(Some(handler.clone()));
        assert_eq!(adapter.tanks(), vec![FluidTankSnapshot::empty()]);
        adapter.set_tank(0, Some(&water), 400);
        let tanks = adapter.tanks();
        assert_eq!(tanks.len(), 1);
        assert_eq!(tanks[0].resource, Some(water.clone()));
        assert_eq!(tanks[0].amount, 400);
        assert_eq!(handler.amount_as_int(0), 400);

        adapter.set_tank(0, None, 0);
        assert_eq!(adapter.tanks(), vec![FluidTankSnapshot::empty()]);
        assert_eq!(handler.amount_as_int(0), 0);

        // Sem handler: lista vazia e escrita ignorada.
        let mut empty = RuntimeFluidStorage::new(None);
        assert!(empty.tanks().is_empty());
        empty.set_tank(0, Some(&water), 10);
        assert!(empty.tanks().is_empty());
    }

    #[test]
    fn runtime_resource_adapter_exposes_kinds_views_and_mutation() {
        let tank = crate::storage::ResourceTankConfig {
            id: "tank".to_string(),
            capacity: 1000,
            max_receive: 1000,
            max_extract: 1000,
            filter: Vec::new(),
            port: None,
        };
        let mut storages = BTreeMap::new();
        storages.insert(
            "chemical".to_string(),
            MultiblockResourceStorage::new("chemical", vec![tank], || {}),
        );

        let mut adapter = RuntimeResourceStorages::new(&mut storages);
        assert_eq!(adapter.kinds(), vec!["chemical".to_string()]);
        let probe = vec!["minecraft:hydrogen".to_string()];
        let snapshot = adapter.view("chemical", &probe).expect("storage view");
        assert_eq!(snapshot.kind(), "chemical");
        assert_eq!(snapshot.capacity(0), 1000);
        assert_eq!(snapshot.amount(0), 0);
        assert!(snapshot.accepts(0, "minecraft:hydrogen"));
        assert_eq!(snapshot.space(0, "minecraft:hydrogen"), 1000);

        let inserted = adapter
            .storage_mut("chemical")
            .expect("storage mut")
            .insert(0, "minecraft:hydrogen", 40, false);
        assert_eq!(inserted, 40);
        let snapshot = adapter.view("chemical", &probe).expect("storage view");
        assert_eq!(snapshot.amount(0), 40);
        assert_eq!(snapshot.resource_id(0), "minecraft:hydrogen");
        assert_eq!(snapshot.space(0, "minecraft:hydrogen"), 960);

        assert!(adapter.view("mana", &probe).is_none());
        assert!(adapter.storage_mut("mana").is_none());
    }
}
