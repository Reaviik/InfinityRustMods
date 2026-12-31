//! Processamento de receitas de multiblock (Fase 9.4).
//!
//! Porte de `MultiblockRecipeController.planOutputs`, `insertItemPlan`,
//! `insertFluidPlan`, `commitOutputPlan`, `completeRecipe`,
//! `canCompleteRecipe` e dos helpers de energia/area/entidades do Java.
//! Como o runtime de storage/energia/receita ativa ainda entra nas tarefas
//! 9.5-9.17, o motor aqui e' puro: recebe snapshots e callbacks injetados
//! (`ResourceStorage`, `PlanEnvironment`) e devolve um `OutputPlan` ou muta
//! os buffers fornecidos na mesma ordem do Java.
//!
//! Fallbacks documentados:
//! - `planOutputs` do Java le `serverLevel`/`definition` do BE; aqui
//!   `PlanRequest.definition` e' `Option` e `PlanEnvironment::server_level_available`
//!   reproduz as guardas.
//! - Componentes JSON de saidas de item/fluido nao tem conversor publico
//!   JSON->NBT/Components na API de mods do Horizon. `HostOutputFactory` aceita
//!   um `ComponentJsonDecoder` injetado; sem decoder, o patch e' ignorado com
//!   `log::warn!` (nunca em silencio).
//! - `MultiblockRecipeController.plant` usa o `RecipeManager` do Java; o
//!   matching aqui usa os ingredientes ja resolvidos (`ResolvedIngredients`).

use std::collections::HashMap;

use mod_api::serde_json::Value;
use mod_api::{
    Compound, FluidResource, FluidStack, Host, HostBlockStates, Identifier, ItemStack, LevelRef,
    StructureRotation, Tag,
};

use crate::components::StoredResource;
use crate::definitions::parse::{parse_port_selector, RegistrySnapshot};
use crate::definitions::registry;
use crate::definitions::types::{
    rotate_offset, upgrade_math, FluidFilter, ItemSlotRole, MultiblockDefinition, PortSelector,
    UpgradeBonus,
};
use crate::query::{BlockQuery, HostWorld};
use crate::recipes::{
    EntityOutput, EntityTypeSelector, FluidOutput, ItemOutput, MultiblockRecipe,
    MultiblockRecipeInput, RecipeOutput, ResolvedIngredients,
};

pub const DEFAULT_MAX_STACK: u32 = 64;

// ---------------------------------------------------------------------------
// Slots e energia (MultiblockSlotController / MultiblockRecipeController)
// ---------------------------------------------------------------------------

/// `MultiblockSlotController.slotIndices`: indices (no inventario do BE) dos
/// slots da definicao com o papel pedido; sem definicao/`item_slots` vazio,
/// nenhum indice (mesmo comportamento do Java, que nao usa os slots padrao de
/// storage aqui).
pub fn slot_indices(
    definition: Option<&MultiblockDefinition>,
    role: ItemSlotRole,
) -> Vec<usize> {
    let Some(definition) = definition else {
        return Vec::new();
    };
    definition
        .item_slots
        .iter()
        .enumerate()
        .filter_map(|(index, slot)| (slot.role == role).then_some(index))
        .collect()
}

fn energy_total_and_duration(
    recipe: &MultiblockRecipe,
    active_energy_total: i64,
    max_progress: i32,
) -> (i64, i64) {
    let total = if active_energy_total > 0 {
        active_energy_total
    } else {
        i64::from(recipe.energy())
    };
    let duration = if max_progress > 0 {
        i64::from(max_progress)
    } else {
        i64::from(recipe.time.max(1))
    };
    (total, duration)
}

/// `MultiblockRecipeController.energyCost`: custo de energia do tick atual,
/// com multiplicacao/divisao em `long` e overflow envolvendo como no Java
/// (`wrapping_*`).
pub fn energy_cost(
    recipe: &MultiblockRecipe,
    progress: i32,
    active_energy_total: i64,
    max_progress: i32,
) -> i64 {
    let (total, duration) = energy_total_and_duration(recipe, active_energy_total, max_progress);
    let consumed_before = total.wrapping_mul(i64::from(progress)) / duration;
    let consumed_after = total.wrapping_mul(i64::from(progress) + 1) / duration;
    consumed_after.wrapping_sub(consumed_before)
}

/// `MultiblockRecipeController.remainingEnergyCost`: energia que ainda falta
/// para concluir a receita no progresso atual (usada por `planOutputs` para
/// reservar o custo restante antes de inserir saidas de energia).
pub fn remaining_energy_cost(
    recipe: &MultiblockRecipe,
    progress: i32,
    active_energy_total: i64,
    max_progress: i32,
) -> i64 {
    let (total, duration) = energy_total_and_duration(recipe, active_energy_total, max_progress);
    let clamped_progress = i64::from(progress).min(duration);
    let consumed = total.wrapping_mul(clamped_progress) / duration;
    total.wrapping_sub(consumed).max(0)
}

// ---------------------------------------------------------------------------
// Storage de recursos (MultiblockResourceStorage)
// ---------------------------------------------------------------------------

/// Contrato de storage de recurso de addon, espelhando
/// `MultiblockResourceStorage.java`. `insert`/`extract` devolvem a quantidade
/// efetivamente movida; `simulate` nao deve alterar o storage.
pub trait ResourceStorage {
    fn kind(&self) -> &str;
    fn size(&self) -> usize;
    fn tank_id(&self, index: usize) -> String;
    fn capacity(&self, index: usize) -> i64;
    fn amount(&self, index: usize) -> i64;
    fn resource_id(&self, index: usize) -> String;
    fn accepts(&self, index: usize, resource_id: &str) -> bool;

    /// `MultiblockResourceStorage.space`: por padrao o espaco total livre do
    /// tanque (o `ResourceTankState` so usa `space(index, id)` diretamente
    /// quando `per_resource_space()` e' true).
    fn space(&self, index: usize, resource_id: &str) -> i64 {
        let _ = resource_id;
        self.capacity(index)
            .saturating_sub(self.amount(index))
            .max(0)
    }

    fn per_resource_space(&self) -> bool {
        false
    }

    fn requires_space_to_start(&self) -> bool {
        false
    }

    fn insert(&mut self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64;
    fn extract(&mut self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64;

    /// Snapshot dos recursos (usado por `createRecipeInput`/`completeRecipe`).
    fn snapshot(&self) -> Vec<StoredResource>;

    /// `MultiblockResourceStorage.indexOf`: indice do tanque com esse id ou -1.
    fn index_of(&self, tank_id: &str) -> i32 {
        for index in 0..self.size() {
            if self.tank_id(index) == tank_id {
                return index as i32;
            }
        }
        -1
    }
}

// ---------------------------------------------------------------------------
// Estado de saida e plano
// ---------------------------------------------------------------------------

/// Snapshot de um tanque do `fluidHandler` (todo o handler, nao so os de
/// saida: `planOutputs` trabalha numa copia do array inteiro e o commit grava
/// todos os indices de volta).
#[derive(Clone, Debug, PartialEq)]
pub struct FluidTankSnapshot {
    pub resource: Option<FluidResource>,
    pub amount: i32,
}

impl FluidTankSnapshot {
    pub fn empty() -> Self {
        Self {
            resource: None,
            amount: 0,
        }
    }

    pub fn new(resource: Option<FluidResource>, amount: i32) -> Self {
        Self { resource, amount }
    }

    /// Snapshot a partir de uma pilha (`FluidStack`) ou vazio.
    pub fn from_stack(stack: Option<&FluidStack>) -> Self {
        match stack {
            Some(stack) if stack.amount > 0 && stack.key().is_some() => Self {
                resource: Some(FluidResource::of(stack)),
                amount: i32::try_from(stack.amount).unwrap_or(i32::MAX),
            },
            _ => Self::empty(),
        }
    }
}

/// Snapshot do storage de energia (o storage em si entra na 9.11).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnergySnapshot {
    pub amount: i64,
    pub capacity: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedEntity {
    pub entity_type: String,
    pub spawn_pos: [i32; 3],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedResource {
    pub kind: String,
    pub tank: String,
    pub id: String,
    pub amount: i32,
}

/// Resultado de `planOutputs` (antes de qualquer consumo/commit).
#[derive(Clone, Debug, PartialEq)]
pub struct OutputPlan {
    /// Itens por slot de saida, na ordem de `output_slots`.
    pub items: Vec<Option<ItemStack>>,
    /// Recursos por tanque do fluid handler (copia do snapshot com inputs
    /// subtraidos e saidas inseridas).
    pub resources: Vec<Option<FluidResource>>,
    /// Quantidades por tanque do fluid handler.
    pub amounts: Vec<i32>,
    /// Energia final (int do Java, saturada em `i32::MAX`).
    pub energy: i32,
    pub entities: Vec<PlannedEntity>,
    pub planned_resources: Vec<PlannedResource>,
}

// ---------------------------------------------------------------------------
// Ambiente injetavel do planejamento
// ---------------------------------------------------------------------------

/// Fonte de aleatoriedade e operacoes externas de `planOutputs`.
///
/// A ordem das chamadas de RNG e' a do Java:
/// 1. chance (`next_float`, so com `roll_chance` e `chance < 1.0`);
/// 2. `scale_output` (`next_double`, so com `roll_chance`, base > 0 e fracao
///    acima de epsilon);
/// 3. `pick_entity_type` para cada entidade inteira e para o extra (quando
///    `scale_output` rolou extra).
pub trait PlanEnvironment {
    /// `ServerLevel serverLevel != null`.
    fn server_level_available(&self) -> bool;
    fn next_float(&mut self) -> f32;
    fn next_double(&mut self) -> f64;

    /// `ItemStackTemplate.create()`: pilha modelo da saida de item.
    fn item_template(&mut self, output: &ItemOutput) -> Option<ItemStack>;
    /// `FluidStackTemplate.create()`: pilha modelo da saida de fluido.
    fn fluid_template(&mut self, output: &FluidOutput) -> Option<FluidStack>;

    /// `entityTypeRegistry() != null`.
    fn entity_registry_available(&self) -> bool;
    /// `EntityTypeSelector.pick(registry, random)`: escolhe o tipo; `None`
    /// quando o seletor nao resolve.
    fn pick_entity_type(&mut self, selector: &EntityTypeSelector) -> Option<String>;

    /// `resolveSpawnPos(output)`: devolve o bloco-base do spawn (o plano
    /// aplica `.above()`, isto e, `y + 1`, como o Java).
    fn resolve_spawn_pos(&self, output: &EntityOutput) -> Option<[i32; 3]>;

    /// `EntityType.spawn(serverLevel, spawnPos, SPAWNER)` no commit.
    fn spawn_entity(&mut self, entity: &PlannedEntity);
}

/// Request de `planOutputs` (dados da receita, entrada atual e bonus).
#[derive(Clone, Copy)]
pub struct PlanRequest<'a> {
    pub recipe: &'a MultiblockRecipe,
    pub resolved: &'a ResolvedIngredients,
    pub input: &'a MultiblockRecipeInput,
    pub definition: Option<&'a MultiblockDefinition>,
    pub output_bonus: UpgradeBonus,
    pub efficiency: UpgradeBonus,
    pub roll_chance: bool,
    /// Estado do processamento ativo usado por `remainingEnergyCost`.
    pub progress: i32,
    pub max_progress: i32,
    pub active_energy_total: i64,
}

/// Snapshot do estado de saida/storages do controlador.
pub struct PlanOutputState<'a> {
    pub output_slots: &'a [usize],
    /// Itens atuais dos slots de saida, alinhados a `output_slots`.
    pub output_items: &'a [Option<ItemStack>],
    /// Todos os tanques do fluid handler (vazio quando ausente).
    pub fluid_tanks: &'a [FluidTankSnapshot],
    /// Energia atual/capacidade; `None` quando nao ha storage de energia.
    pub energy: Option<EnergySnapshot>,
    /// Storages de recurso na ordem do `LinkedHashMap` do Java.
    pub resource_storages: &'a [&'a dyn ResourceStorage],
}

// ---------------------------------------------------------------------------
// Insercao de itens/fluidos simulada (insertItemPlan / insertFluidPlan)
// ---------------------------------------------------------------------------

/// `MultiblockRecipeController.insertItemPlan`.
///
/// `items` tem o tamanho de `output_slots` (indice i = slot de saida i).
/// Diferente do Java (que faz `definition.itemSlots().get(...)` sem guarda),
/// indice de slot ausente retorna `false` em vez de lancar excecao.
pub fn insert_item_plan(
    host: &dyn Host,
    definition: &MultiblockDefinition,
    output_slots: &[usize],
    items: &mut [Option<ItemStack>],
    result: &ItemStack,
) -> bool {
    if items.len() != output_slots.len() {
        return false;
    }
    let mut remaining = i64::from(result.count());
    if remaining <= 0 {
        return false;
    }
    let max_stack = host
        .max_stack_size(result.item())
        .unwrap_or(DEFAULT_MAX_STACK);
    for index in 0..output_slots.len() {
        let Some(item_slot) = definition.item_slots.get(output_slots[index]) else {
            return false;
        };
        if !item_slot.accepts(host, result) {
            continue;
        }
        let limit = i64::from(item_slot.limit).min(i64::from(max_stack));
        match items[index].as_mut() {
            None => {
                let moved = remaining.min(limit);
                if moved <= 0 {
                    continue;
                }
                let mut placed = result.clone();
                if placed.set_count(moved as u32).is_err() {
                    return false;
                }
                items[index] = Some(placed);
                remaining -= moved;
            }
            Some(current)
                if current.same_item(result) && current.same_components(result) =>
            {
                let space = limit - i64::from(current.count());
                let moved = remaining.min(space);
                if moved <= 0 {
                    continue;
                }
                let mut merged = current.clone();
                if merged.grow(moved as u32).is_err() {
                    return false;
                }
                items[index] = Some(merged);
                remaining -= moved;
            }
            Some(_) => {}
        }
        if remaining <= 0 {
            return true;
        }
    }
    remaining <= 0
}

/// `MultiblockRecipeController.insertFluidPlan`.
///
/// Quirk do Java preservado: `resources`/`amounts` tem o tamanho do
/// `fluidHandler`, mas a checagem inicial compara com `definition.fluid_tanks.len()`;
/// quando diferem, a insercao falha.
pub fn insert_fluid_plan(
    host: &dyn Host,
    definition: &MultiblockDefinition,
    resources: &mut [Option<FluidResource>],
    amounts: &mut [i32],
    result: &FluidStack,
) -> bool {
    if result.amount == 0 || result.key().is_none() {
        return false;
    }
    if resources.len() != definition.fluid_tanks.len() || amounts.len() != resources.len() {
        return false;
    }
    let resource = FluidResource::of(result);
    let mut remaining = i64::from(result.amount);
    for index in 0..resources.len() {
        let Some(tank) = definition.fluid_tanks.get(index) else {
            return false;
        };
        let accepted = match &tank.filter {
            None => true,
            // Filtro de fluido resolvido compara a chave direto, sem pedir o
            // id textual ao host (`FluidFilter.matches` faz o mesmo via
            // `host.fluid_key(fluid_id)`).
            Some(FluidFilter::Fluid {
                key: Some(wanted), ..
            }) => result.key() == Some(*wanted),
            Some(_) => {
                let Some(key) = result.key() else {
                    continue;
                };
                tank.accepts(host, &key.id(host))
            }
        };
        if !accepted {
            continue;
        }
        if let Some(existing) = &resources[index] {
            if !existing.matches(result) {
                continue;
            }
        }
        let space = i64::from(tank.capacity) - i64::from(amounts[index]);
        let moved = space.max(0).min(remaining);
        if moved <= 0 {
            continue;
        }
        resources[index] = Some(resource.clone());
        amounts[index] = amounts[index].wrapping_add(moved as i32);
        remaining -= moved;
        if remaining <= 0 {
            return true;
        }
    }
    remaining <= 0
}

// ---------------------------------------------------------------------------
// Fábrica de saidas com fallback de componentes JSON
// ---------------------------------------------------------------------------

/// Decodificador injetavel do patch de data components em JSON para NBT.
/// A API publica do Horizon nao expoe esse conversor (o `horizon_core::json_nbt`
/// nao e' reexportado e `horizon-core` nao e' dependencia direta do addon).
pub trait ComponentJsonDecoder {
    fn decode_components(&self, value: &Value) -> Result<Compound, String>;
}

/// Constroi pilhas-template de saidas de item/fluido a partir do `Host` e,
/// opcionalmente, de um decodificador de componentes JSON injetado.
pub struct HostOutputFactory<'a> {
    host: &'a dyn Host,
    decoder: Option<&'a dyn ComponentJsonDecoder>,
}

impl<'a> HostOutputFactory<'a> {
    pub fn new(host: &'a dyn Host, decoder: Option<&'a dyn ComponentJsonDecoder>) -> Self {
        Self { host, decoder }
    }

    pub fn item_template(&self, output: &ItemOutput) -> Option<ItemStack> {
        let identifier = Identifier::parse(&output.id).ok()?;
        let item = self.host.item_key(&identifier)?;
        let count = u32::try_from(output.count).ok().filter(|count| *count > 0)?;
        let mut stack = ItemStack::new(item, count)?;
        if let Some(components) = &output.components {
            match self.decoder {
                None => {
                    log::warn!(
                        "Item output {} has JSON components but no decoder is available; components ignored",
                        output.id
                    );
                }
                Some(decoder) => {
                    let patch = match decoder.decode_components(components) {
                        Ok(patch) => patch,
                        Err(error) => {
                            log::warn!(
                                "Failed to decode components of item output {}: {error}",
                                output.id
                            );
                            return None;
                        }
                    };
                    if let Err(error) = stack.apply_components(&patch) {
                        log::warn!(
                            "Failed to apply components of item output {}: {error:?}",
                            output.id
                        );
                        return None;
                    }
                }
            }
        }
        Some(stack)
    }

    pub fn fluid_template(&self, output: &FluidOutput) -> Option<FluidStack> {
        let key = self.host.fluid_key(&output.id)?;
        let amount = u32::try_from(output.amount).ok()?;
        let mut stack = FluidStack::new(key, amount);
        if let Some(components) = &output.components {
            match self.decoder {
                None => {
                    log::warn!(
                        "Fluid output {} has JSON components but no decoder is available; components ignored",
                        output.id
                    );
                }
                Some(decoder) => match decoder.decode_components(components) {
                    Ok(patch) => {
                        stack.components = Some(Box::new(mod_api::Components::from(patch)));
                    }
                    Err(error) => {
                        log::warn!(
                            "Failed to decode components of fluid output {}: {error}",
                            output.id
                        );
                        return None;
                    }
                },
            }
        }
        Some(stack)
    }
}

// ---------------------------------------------------------------------------
// Planejamento (MultiblockRecipeController.planOutputs)
// ---------------------------------------------------------------------------

struct ResourceTankState<'a> {
    tank: String,
    capacity: i64,
    id: String,
    amount: i64,
    storage: &'a dyn ResourceStorage,
    index: usize,
    planned: HashMap<String, i64>,
}

impl<'a> ResourceTankState<'a> {
    fn accepts(&self, resource_id: &str) -> bool {
        self.storage.accepts(self.index, resource_id)
    }

    fn space(&self, resource_id: &str) -> i64 {
        if !self.storage.per_resource_space() {
            return self.capacity.wrapping_sub(self.amount).max(0);
        }
        let planned = self.planned.get(resource_id).copied().unwrap_or(0);
        self.storage
            .space(self.index, resource_id)
            .wrapping_sub(planned)
            .max(0)
    }

    fn reserve(&mut self, resource_id: &str, output_amount: i64) {
        let entry = self.planned.entry(resource_id.to_string()).or_insert(0);
        *entry = entry.wrapping_add(output_amount);
        self.id = resource_id.to_string();
        self.amount = self.amount.wrapping_add(output_amount);
    }
}

fn find_resource_tank<'s, 'a>(
    states: &'s mut [ResourceTankState<'a>],
    tank_id: &str,
) -> Option<&'s mut ResourceTankState<'a>> {
    states.iter_mut().find(|state| state.tank == tank_id)
}

fn above(pos: [i32; 3]) -> [i32; 3] {
    [pos[0], pos[1].wrapping_add(1), pos[2]]
}

/// `MultiblockRecipeController.firstItemInputStack`: primeiro stack nao vazio
/// de `input.items` que passa no primeiro ingrediente de item da receita.
/// `None` sem input de item ou sem stack correspondente.
fn first_item_input_stack(
    recipe: &MultiblockRecipe,
    resolved: &ResolvedIngredients,
    host: &dyn Host,
    input: &MultiblockRecipeInput,
) -> Option<ItemStack> {
    if recipe.item_inputs().next().is_none() {
        return None;
    }
    let first_ingredient = resolved.items().first()?;
    input
        .items
        .iter()
        .flatten()
        .find(|stack| first_ingredient.test(host, stack))
        .cloned()
}

/// `createItemOutput`: template da saida de item e, quando
/// `copy_input_components` esta ligado e ha `copySource` nao vazio, aplica o
/// patch de componentes do stack de entrada.
fn create_item_output(
    env: &mut dyn PlanEnvironment,
    output: &ItemOutput,
    copy_source: Option<&ItemStack>,
) -> Option<ItemStack> {
    let mut stack = env.item_template(output)?;
    if output.copy_input_components {
        if let Some(source) = copy_source.filter(|source| source.count() > 0) {
            // O patch do Java (`getComponentsPatch`) inclui tambem o dano
            // numerico, que no SDK fica fora de `components()`.
            let mut patch = source
                .components()
                .map(|components| components.as_nbt().clone())
                .unwrap_or_default();
            if let Some(damage) = source.damage_component() {
                let tag = i32::try_from(damage)
                    .map_or_else(|_| Tag::Long(i64::from(damage)), Tag::Int);
                patch.insert("minecraft:damage".into(), tag);
            }
            if let Err(error) = stack.apply_components(&patch) {
                log::warn!(
                    "Failed to copy components of input stack to item output {}: {error}",
                    output.id
                );
                return None;
            }
        }
    }
    Some(stack)
}

/// `MultiblockRecipeController.planOutputs`.
///
/// Recebe os snapshots de entrada/saida e o ambiente (RNG, templates,
/// entidades) e devolve o plano sem mutar nenhum storage. Retorna `None` nas
/// mesmas condicoes do Java: sem `serverLevel`/definicao, input de
/// item/fluido/entidade/recurso insuficiente, falta de espaco/aceitacao para
/// qualquer saida, saida de energia sem storage/capacidade, spawn/registro de
/// entidade invalido, etc.
pub fn plan_outputs(
    host: &dyn Host,
    request: &PlanRequest<'_>,
    state: &PlanOutputState<'_>,
    env: &mut dyn PlanEnvironment,
) -> Option<OutputPlan> {
    if !env.server_level_available() {
        return None;
    }
    let definition = request.definition?;
    let recipe = request.recipe;

    let mut items: Vec<Option<ItemStack>> = (0..state.output_slots.len())
        .map(|index| state.output_items.get(index).cloned().flatten())
        .collect();
    let mut resources: Vec<Option<FluidResource>> = state
        .fluid_tanks
        .iter()
        .map(|tank| tank.resource.clone())
        .collect();
    let mut amounts: Vec<i32> = state.fluid_tanks.iter().map(|tank| tank.amount).collect();

    let energy_storage_present = state.energy.is_some();
    let mut energy_capacity = 0i64;
    let mut energy = 0i64;
    if let Some(snapshot) = state.energy {
        energy_capacity = snapshot.capacity;
        let remaining = remaining_energy_cost(
            recipe,
            request.progress,
            request.active_energy_total,
            request.max_progress,
        );
        energy = snapshot.amount.wrapping_sub(remaining).max(0);
    }

    // Fluidos: usa o snapshot da entrada para casar os tanques e subtrai do
    // array copiado do handler (que sera devolvido no plano e commitado).
    let matched_tanks =
        recipe.match_fluid_tanks_resolved(request.resolved, &request.input.fluids, request.efficiency);
    let fluid_inputs: Vec<_> = recipe.fluid_inputs().collect();
    for (index, tank) in matched_tanks.iter().copied().enumerate() {
        if tank < 0 {
            return None;
        }
        let tank = tank as usize;
        if tank >= amounts.len() {
            return None;
        }
        let fluid_input = fluid_inputs.get(index)?;
        let scaled = upgrade_math::scaled_input(fluid_input.amount, request.efficiency);
        amounts[tank] = amounts[tank].wrapping_sub(scaled);
        if amounts[tank] <= 0 {
            amounts[tank] = 0;
            resources[tank] = None;
        }
    }

    // Recursos: estados por kind na ordem recebida; o mapa do Java e'
    // LinkedHashMap, mas aqui so fazemos lookup por kind.
    let mut resource_states: HashMap<String, Vec<ResourceTankState<'_>>> = HashMap::new();
    for storage in state.resource_storages {
        let mut states = Vec::with_capacity(storage.size());
        for index in 0..storage.size() {
            states.push(ResourceTankState {
                tank: storage.tank_id(index),
                capacity: storage.capacity(index),
                id: storage.resource_id(index),
                amount: storage.amount(index),
                storage: *storage,
                index,
                planned: HashMap::new(),
            });
        }
        resource_states.insert(storage.kind().to_string(), states);
    }

    let resource_inputs = recipe.find_resource_inputs(&request.input.resources, request.efficiency)?;
    for allocation in resource_inputs {
        let states = resource_states.get_mut(&allocation.kind)?;
        let state = find_resource_tank(states, &allocation.tank)?;
        let needed = i64::from(allocation.amount);
        if state.amount < needed {
            return None;
        }
        state.amount -= needed;
        if state.amount <= 0 {
            state.amount = 0;
            state.id.clear();
        }
    }

    let mut planned_resources = Vec::new();
    let mut entities = Vec::new();
    // `copySource` resolvido uma unica vez, na primeira saida de item que pede
    // `copy_input_components` (como o Java).
    let mut copy_source: Option<ItemStack> = None;
    let mut copy_source_resolved = false;

    for output in &recipe.outputs {
        if request.roll_chance
            && output.chance() < 1.0
            && env.next_float() >= output.chance()
        {
            continue;
        }
        match output {
            RecipeOutput::Item(item_output) => {
                if item_output.copy_input_components && !copy_source_resolved {
                    copy_source = first_item_input_stack(recipe, request.resolved, host, request.input);
                    copy_source_resolved = true;
                }
                if item_output.copy_input_components && copy_source.is_none() {
                    return None;
                }
                let mut stack =
                    create_item_output(env, item_output, copy_source.as_ref())?;
                let base_count = i32::try_from(stack.count()).unwrap_or(i32::MAX);
                let scaled = upgrade_math::scale_output(
                    base_count,
                    request.output_bonus,
                    request.roll_chance,
                    || env.next_double(),
                );
                if scaled.whole <= 0 {
                    return None;
                }
                stack.set_count(scaled.whole as u32).ok()?;
                if !insert_item_plan(host, definition, state.output_slots, &mut items, &stack) {
                    return None;
                }
                if scaled.extra {
                    let mut extra =
                        create_item_output(env, item_output, copy_source.as_ref())?;
                    extra.set_count(1).ok()?;
                    let mut trial = items.clone();
                    if insert_item_plan(host, definition, state.output_slots, &mut trial, &extra) {
                        items = trial;
                    }
                }
            }
            RecipeOutput::Fluid(fluid_output) => {
                let fluid_stack = env.fluid_template(fluid_output)?;
                let base_amount = i32::try_from(fluid_stack.amount).unwrap_or(i32::MAX);
                let scaled = upgrade_math::scale_output(
                    base_amount,
                    request.output_bonus,
                    request.roll_chance,
                    || env.next_double(),
                );
                let mut scaled_stack = fluid_stack.clone();
                scaled_stack.amount = u32::try_from(scaled.whole).unwrap_or(0);
                if !insert_fluid_plan(
                    host,
                    definition,
                    &mut resources,
                    &mut amounts,
                    &scaled_stack,
                ) {
                    return None;
                }
                if scaled.extra {
                    let mut trial_resources = resources.clone();
                    let mut trial_amounts = amounts.clone();
                    let mut extra = fluid_stack.clone();
                    extra.amount = 1;
                    if insert_fluid_plan(
                        host,
                        definition,
                        &mut trial_resources,
                        &mut trial_amounts,
                        &extra,
                    ) {
                        resources = trial_resources;
                        amounts = trial_amounts;
                    }
                }
            }
            RecipeOutput::Energy(energy_output) => {
                let scaled = upgrade_math::scale_output(
                    energy_output.amount,
                    request.output_bonus,
                    request.roll_chance,
                    || env.next_double(),
                );
                let whole = i64::from(scaled.whole);
                if !energy_storage_present || energy.wrapping_add(whole) > energy_capacity {
                    return None;
                }
                energy = energy.wrapping_add(whole);
                if scaled.extra && energy.wrapping_add(1) <= energy_capacity {
                    energy = energy.wrapping_add(1);
                }
            }
            RecipeOutput::Resource(resource_output) => {
                let states = resource_states.get_mut(&resource_output.kind)?;
                let scaled = upgrade_math::scale_output(
                    resource_output.amount,
                    request.output_bonus,
                    request.roll_chance,
                    || env.next_double(),
                );
                let amount = i64::from(scaled.whole);
                let target_index = if !resource_output.tank.is_empty() {
                    states
                        .iter()
                        .position(|state| state.tank == resource_output.tank)
                } else {
                    states.iter().position(|state| {
                        state.accepts(&resource_output.id) && state.space(&resource_output.id) >= amount
                    })
                };
                let Some(target_index) = target_index else {
                    return None;
                };
                let target = &mut states[target_index];
                if !target.accepts(&resource_output.id)
                    || target.space(&resource_output.id) < amount
                {
                    return None;
                }
                target.reserve(&resource_output.id, amount);
                let mut produced = scaled.whole;
                if scaled.extra && target.space(&resource_output.id) >= 1 {
                    target.reserve(&resource_output.id, 1);
                    produced = produced.wrapping_add(1);
                }
                planned_resources.push(PlannedResource {
                    kind: resource_output.kind.clone(),
                    tank: target.tank.clone(),
                    id: resource_output.id.clone(),
                    amount: produced,
                });
            }
            RecipeOutput::Entity(entity_output) => {
                // Ordem do Java: resolve o spawn antes do registry e ambos
                // antes do scale_output (que pode consumir RNG).
                let spawn_pos = env.resolve_spawn_pos(entity_output);
                let registry_available = env.entity_registry_available();
                let (Some(spawn_pos), true) = (spawn_pos, registry_available) else {
                    return None;
                };
                let scaled = upgrade_math::scale_output(
                    entity_output.count,
                    request.output_bonus,
                    request.roll_chance,
                    || env.next_double(),
                );
                for _ in 0..scaled.whole {
                    let Some(entity_type) = env.pick_entity_type(&entity_output.selector) else {
                        return None;
                    };
                    entities.push(PlannedEntity {
                        entity_type,
                        spawn_pos: above(spawn_pos),
                    });
                }
                if scaled.extra {
                    if let Some(entity_type) = env.pick_entity_type(&entity_output.selector) {
                        entities.push(PlannedEntity {
                            entity_type,
                            spawn_pos: above(spawn_pos),
                        });
                    }
                }
            }
        }
    }

    Some(OutputPlan {
        items,
        resources,
        amounts,
        energy: energy.min(i64::from(i32::MAX)) as i32,
        entities,
        planned_resources,
    })
}

/// `MultiblockRecipeController.canCompleteRecipe`: chama `planOutputs` com
/// `rollChance = false` (sem sorteio de chance/extra; o resto do plano e o
/// mesmo, inclusive picks de entidade).
pub fn can_complete_recipe(
    host: &dyn Host,
    request: &PlanRequest<'_>,
    state: &PlanOutputState<'_>,
    env: &mut dyn PlanEnvironment,
) -> bool {
    let request = PlanRequest {
        roll_chance: false,
        ..*request
    };
    plan_outputs(host, &request, state, env).is_some()
}

// ---------------------------------------------------------------------------
// Commit e conclusao da receita (commitOutputPlan / completeRecipe)
// ---------------------------------------------------------------------------

/// Efeitos observaveis das mutacoes de `commit_output_plan`/`complete_recipe`.
///
/// Cada campo corresponde ao callback que o Java dispara ao mutar o storage
/// (`setChanged()`/`onCapabilityChanged`): e' a partir daqui que o tick decide
/// `outcome.changed`, sem snapshot/diff amplo do runtime.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcessingEffects {
    pub item_changed: bool,
    pub fluid_changed: bool,
    pub energy_changed: bool,
    pub resource_changed: bool,
}

impl ProcessingEffects {
    /// `true` se qualquer storage notificou mudanca (equivale ao `setChanged`
    /// disparado pelos callbacks do BE no Java).
    pub fn changed(&self) -> bool {
        self.item_changed || self.fluid_changed || self.energy_changed || self.resource_changed
    }

    /// Acumula os efeitos de outra operacao (OR por campo).
    pub fn merge(&mut self, other: ProcessingEffects) {
        self.item_changed |= other.item_changed;
        self.fluid_changed |= other.fluid_changed;
        self.energy_changed |= other.energy_changed;
        self.resource_changed |= other.resource_changed;
    }
}

/// Inventario mutavel do controlador no contrato do Java
/// (`Container`/`ItemStacks`): leitura por slot, escrita e `removeItem`.
///
/// `set`/`remove` devolvem `true` quando o callback de mudanca do inventario
/// foi disparado (`MultiblockItemHandler`/`RestrictedItemStackHandler`
/// chamam `onContentsChanged` -> `setChanged`).
pub trait RecipeInventory {
    fn get(&self, slot: usize) -> Option<ItemStack>;
    /// `inventory.setItem(slot, stack)`. `true` se o callback foi chamado.
    fn set(&mut self, slot: usize, stack: Option<ItemStack>) -> bool;

    /// `inventory.removeItem(slot, count)`: reduz `count` da pilha do slot,
    /// esvaziando quando a contagem chega a zero.
    ///
    /// Paridade com `RestrictedItemStackHandler.removeItem`: slot fora da
    /// faixa/vazio nao notifica; slot valido com pilha nao vazia sempre
    /// notifica, inclusive `count == 0` (o Java chama `onContentsChanged`
    /// mesmo sem alterar a contagem). `count < 0` e' guarda segura (o Java
    /// lançaria em `ItemStack.shrink`).
    fn remove(&mut self, slot: usize, count: i32) -> bool {
        let Some(stack) = self.get(slot) else {
            return false;
        };
        if count <= 0 {
            return true;
        }
        self.set(slot, stack.shrink(count as u32));
        true
    }
}

/// Alvo do `fluidHandler.set(index, resource, amount)` no commit. Devolve
/// `true` se o handler notificou `onChanged` (o `set` do fluido notifica
/// sempre, mesmo valor igual).
pub trait PlanFluidStorage {
    fn set_tank(&mut self, index: usize, resource: Option<&FluidResource>, amount: i32) -> bool;
}

/// Alvo do `energyStorage.set(amount)` no commit. Devolve `true` se a energia
/// realmente mudou e o callback foi chamado (o `SimpleEnergyHandler` nao
/// notifica valores iguais).
pub trait PlanEnergyStorage {
    fn set_energy(&mut self, amount: i32) -> bool;
}

/// Mapa `kind -> MultiblockResourceStorage` mutavel para commit/extracao.
/// A ordem e' a do `LinkedHashMap` do Java; a busca por kind e' direta.
pub trait ResourceStorageSet {
    fn storage_mut(&mut self, kind: &str) -> Option<&mut dyn ResourceStorage>;
}

/// `commitOutputPlan`: grava itens/fluidos/energia/recurso e spawna as
/// entidades planejadas, na mesma ordem do Java. Sem rollback.
///
/// Variante que acumula em `effects` os callbacks de mudanca disparados.
/// Guardas seguras em relacao ao Java: indice ausente em `plan.items`/
/// `plan.resources` vira `None`/vazio em vez de lancar; `insert` de recurso
/// com storage/tanque inexistente e' ignorado como no Java.
#[allow(clippy::too_many_arguments)]
pub fn commit_output_plan_with_effects(
    plan: &OutputPlan,
    output_slots: &[usize],
    inventory: &mut dyn RecipeInventory,
    fluid_storage: Option<&mut dyn PlanFluidStorage>,
    energy_storage: Option<&mut dyn PlanEnergyStorage>,
    resource_storages: &mut dyn ResourceStorageSet,
    env: &mut dyn PlanEnvironment,
    effects: &mut ProcessingEffects,
) {
    for (index, &slot) in output_slots.iter().enumerate() {
        let stack = plan.items.get(index).cloned().flatten();
        if inventory.set(slot, stack) {
            effects.item_changed = true;
        }
    }
    if let Some(fluid) = fluid_storage {
        for (index, &amount) in plan.amounts.iter().enumerate() {
            let resource = plan.resources.get(index).and_then(|resource| resource.as_ref());
            if fluid.set_tank(index, resource, amount) {
                effects.fluid_changed = true;
            }
        }
    }
    if let Some(energy) = energy_storage {
        if energy.set_energy(plan.energy) {
            effects.energy_changed = true;
        }
    }
    for resource in &plan.planned_resources {
        let Some(storage) = resource_storages.storage_mut(&resource.kind) else {
            continue;
        };
        let index = storage.index_of(&resource.tank);
        if index < 0 {
            continue;
        }
        let moved = storage.insert(
            index as usize,
            &resource.id,
            i64::from(resource.amount),
            false,
        );
        if moved > 0 {
            effects.resource_changed = true;
        }
    }
    for entity in &plan.entities {
        env.spawn_entity(entity);
    }
}

/// `commitOutputPlan`: grava itens/fluidos/energia/recurso e spawna as
/// entidades planejadas, na mesma ordem do Java. Sem rollback.
pub fn commit_output_plan(
    plan: &OutputPlan,
    output_slots: &[usize],
    inventory: &mut dyn RecipeInventory,
    fluid_storage: Option<&mut dyn PlanFluidStorage>,
    energy_storage: Option<&mut dyn PlanEnergyStorage>,
    resource_storages: &mut dyn ResourceStorageSet,
    env: &mut dyn PlanEnvironment,
) {
    let mut effects = ProcessingEffects::default();
    commit_output_plan_with_effects(
        plan,
        output_slots,
        inventory,
        fluid_storage,
        energy_storage,
        resource_storages,
        env,
        &mut effects,
    );
}

/// Consumo de entidades como insumo (`findEntityInputs` + `discard` no fim
/// do `completeRecipe`). O runtime de scan/discard entra nas tarefas de
/// entidades; aqui e' injetado, generico pelo handle de entidade.
pub trait EntityConsumption {
    type Entity;

    /// Entidades que satisfazem os inputs de entidade da receita. `None`
    /// quando falta alguma ou a area/spawn nao resolve. Receita sem inputs de
    /// entidade devolve `Some(Vec::new())` sem tocar no mundo.
    fn find_entity_inputs(&mut self, recipe: &MultiblockRecipe) -> Option<Vec<Self::Entity>>;
    fn discard_entity(&mut self, entity: Self::Entity);
}

/// Provider sem mundo: so atende receitas sem input de entidade.
pub struct UnavailableEntityInputs;

impl EntityConsumption for UnavailableEntityInputs {
    type Entity = ();

    fn find_entity_inputs(&mut self, recipe: &MultiblockRecipe) -> Option<Vec<()>> {
        recipe
            .entity_inputs()
            .next()
            .is_none()
            .then(Vec::new)
    }

    fn discard_entity(&mut self, _: ()) {}
}

/// Dados de entrada do `completeRecipe` (o `createRecipeInput` e' montado
/// internamente a partir do inventario e dos snapshots, como no Java).
#[derive(Clone, Copy)]
pub struct CompleteRequest<'a> {
    pub recipe: &'a MultiblockRecipe,
    pub resolved: &'a ResolvedIngredients,
    pub definition: Option<&'a MultiblockDefinition>,
    pub input_slots: &'a [usize],
    pub output_slots: &'a [usize],
    pub output_bonus: UpgradeBonus,
    pub efficiency: UpgradeBonus,
    pub progress: i32,
    pub max_progress: i32,
    pub active_energy_total: i64,
}

/// `createRecipeInput`: itens dos slots de entrada (na ordem de
/// `input_slots`), fluidos de todos os tanques do handler (vazio quando sem
/// recurso ou quantidade <= 0) e recursos concatenados dos storages na ordem
/// recebida.
pub fn recipe_input_from_state(
    inventory: &dyn RecipeInventory,
    input_slots: &[usize],
    state: &PlanOutputState<'_>,
) -> MultiblockRecipeInput {
    let items = input_slots
        .iter()
        .map(|&slot| inventory.get(slot))
        .collect();
    let fluids = state
        .fluid_tanks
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
    let mut resources = Vec::new();
    for storage in state.resource_storages {
        resources.extend(storage.snapshot());
    }
    MultiblockRecipeInput::new(items, fluids, resources)
}

/// `MultiblockRecipeController.completeRecipe`.
///
/// Mitiga a divergencia do Java em `insertItemPlan`/`resolveSelectorPos`:
/// indices de slot fora da definicao retornam `false` em vez de lancar.
/// Consumo parcial e' intencional como no Java: itens sao removidos antes da
/// extracao de recursos; se um storage de recurso sumiu, o tanque nao existe
/// ou a extracao devolve menos que o pedido, a funcao retorna `false` sem
/// devolver os itens nem as extracoes anteriores.
pub fn complete_recipe<E: EntityConsumption>(
    host: &dyn Host,
    request: &CompleteRequest<'_>,
    state: &PlanOutputState<'_>,
    inventory: &mut dyn RecipeInventory,
    fluid_storage: Option<&mut dyn PlanFluidStorage>,
    energy_storage: Option<&mut dyn PlanEnergyStorage>,
    resource_storages: &mut dyn ResourceStorageSet,
    entities: &mut E,
    env: &mut dyn PlanEnvironment,
) -> bool {
    let (completed, _) = complete_recipe_with_effects(
        host,
        request,
        state,
        inventory,
        fluid_storage,
        energy_storage,
        resource_storages,
        entities,
        env,
    );
    completed
}

/// `MultiblockRecipeController.completeRecipe` devolvendo tambem os efeitos
/// das mutacoes (inclusive em falha parcial: itens removidos/recursos
/// extraidos antes de um `false` ja notificaram o BE no Java).
#[allow(clippy::too_many_arguments)]
pub fn complete_recipe_with_effects<E: EntityConsumption>(
    host: &dyn Host,
    request: &CompleteRequest<'_>,
    state: &PlanOutputState<'_>,
    inventory: &mut dyn RecipeInventory,
    fluid_storage: Option<&mut dyn PlanFluidStorage>,
    energy_storage: Option<&mut dyn PlanEnergyStorage>,
    resource_storages: &mut dyn ResourceStorageSet,
    entities: &mut E,
    env: &mut dyn PlanEnvironment,
) -> (bool, ProcessingEffects) {
    let mut effects = ProcessingEffects::default();
    if !env.server_level_available() {
        return (false, effects);
    }
    let recipe = request.recipe;
    let input = recipe_input_from_state(inventory, request.input_slots, state);

    let Some(item_allocations) = recipe.find_item_inputs_resolved(
        request.resolved,
        host,
        &input.items,
        request.efficiency,
    ) else {
        return (false, effects);
    };
    let matched_tanks =
        recipe.match_fluid_tanks_resolved(request.resolved, &input.fluids, request.efficiency);
    if matched_tanks.iter().any(|&tank| tank < 0) {
        return (false, effects);
    }
    let Some(entity_inputs) = entities.find_entity_inputs(recipe) else {
        return (false, effects);
    };
    let Some(resource_allocations) = recipe.find_resource_inputs(&input.resources, request.efficiency)
    else {
        return (false, effects);
    };

    let plan_request = PlanRequest {
        recipe,
        resolved: request.resolved,
        input: &input,
        definition: request.definition,
        output_bonus: request.output_bonus,
        efficiency: request.efficiency,
        roll_chance: true,
        progress: request.progress,
        max_progress: request.max_progress,
        active_energy_total: request.active_energy_total,
    };
    let Some(plan) = plan_outputs(host, &plan_request, state, env) else {
        return (false, effects);
    };

    for allocation in &item_allocations {
        let Some(&slot) = request.input_slots.get(allocation.slot) else {
            return (false, effects);
        };
        if inventory.remove(slot, allocation.count) {
            effects.item_changed = true;
        }
    }
    for allocation in &resource_allocations {
        let Some(storage) = resource_storages.storage_mut(&allocation.kind) else {
            return (false, effects);
        };
        let index = storage.index_of(&allocation.tank);
        if index < 0 {
            return (false, effects);
        }
        let needed = i64::from(allocation.amount);
        let moved = storage.extract(index as usize, &allocation.id, needed, false);
        if moved > 0 {
            effects.resource_changed = true;
        }
        if moved < needed {
            return (false, effects);
        }
    }

    commit_output_plan_with_effects(
        &plan,
        request.output_slots,
        inventory,
        fluid_storage,
        energy_storage,
        resource_storages,
        env,
        &mut effects,
    );
    for entity in entity_inputs {
        entities.discard_entity(entity);
    }
    (true, effects)
}

// ---------------------------------------------------------------------------
// Volume, area e spawn de entidades
// ---------------------------------------------------------------------------

/// Caixa alinhada aos eixos (`AABB` do Java).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Aabb {
    pub fn new(min: [f64; 3], max: [f64; 3]) -> Self {
        Self { min, max }
    }

    pub fn inflate(&self, amount: f64) -> Self {
        Self {
            min: [
                self.min[0] - amount,
                self.min[1] - amount,
                self.min[2] - amount,
            ],
            max: [
                self.max[0] + amount,
                self.max[1] + amount,
                self.max[2] + amount,
            ],
        }
    }
}

/// `MultiblockRecipeController.multiblockVolume`: volume formado pelo bloco
/// controlador e por todos os `members`, com `max + 1` como limite exclusivo.
pub fn multiblock_volume(
    formed: bool,
    controller_pos: [i32; 3],
    members: &[[i32; 3]],
) -> Option<Aabb> {
    if !formed {
        return None;
    }
    let mut min = controller_pos;
    let mut max = controller_pos;
    for member in members {
        min[0] = min[0].min(member[0]);
        min[1] = min[1].min(member[1]);
        min[2] = min[2].min(member[2]);
        max[0] = max[0].max(member[0]);
        max[1] = max[1].max(member[1]);
        max[2] = max[2].max(member[2]);
    }
    Some(Aabb::new(
        [f64::from(min[0]), f64::from(min[1]), f64::from(min[2])],
        [
            f64::from(max[0].wrapping_add(1)),
            f64::from(max[1].wrapping_add(1)),
            f64::from(max[2].wrapping_add(1)),
        ],
    ))
}

/// `MultiblockRecipeController.multiblockBounds` (`volume.inflate(1.0)`).
pub fn multiblock_bounds(
    formed: bool,
    controller_pos: [i32; 3],
    members: &[[i32; 3]],
) -> Option<Aabb> {
    multiblock_volume(formed, controller_pos, members).map(|volume| volume.inflate(1.0))
}

/// Conveniencia: volume a partir do NBT do controlador (`Formed`/`Members`).
pub fn multiblock_volume_from_state(
    nbt: &Compound,
    controller_pos: [i32; 3],
) -> Option<Aabb> {
    multiblock_volume(crate::state::formed(nbt), controller_pos, &crate::state::members(nbt))
}

/// Consultas de bloco usadas por `canSpawnEntityAt`, isoladas para permitir
/// testes sem `BlockState`.
pub trait SpawnWorld {
    /// `level.getBlockState(pos).isAir()`; `None` quando nao ha estado
    /// carregado/consultavel.
    fn is_air(&self, pos: [i32; 3]) -> Option<bool>;
    /// `level.getBlockState(pos).canBeReplaced()`; `None` quando indisponivel.
    fn replaceable(&self, pos: [i32; 3]) -> Option<bool>;
}

/// Implementacao de producao sobre `Host` + `LevelRef`.
pub struct HostSpawnWorld<'a> {
    host: &'a dyn Host,
    level: LevelRef,
}

impl<'a> HostSpawnWorld<'a> {
    pub fn new(host: &'a dyn Host, level: LevelRef) -> Self {
        Self { host, level }
    }
}

impl SpawnWorld for HostSpawnWorld<'_> {
    fn is_air(&self, pos: [i32; 3]) -> Option<bool> {
        let state = self.level.block_state(self.host, pos)?;
        self.host.block_states().is_air(state)
    }

    fn replaceable(&self, pos: [i32; 3]) -> Option<bool> {
        let state = self.level.block_state(self.host, pos)?;
        self.host.block_states().replaceable(state)
    }
}

/// `canSpawnEntityAt`: o piso nao pode ser ar e os dois blocos acima devem
/// ser substituiveis. Estado ausente/indisponivel conta como "nao pode".
///
/// `[API]` O SDK nao expoe `BlockState.isAir`/`canBeReplaced` sobrescreviveis
/// nem garante um `BlockState` carregado para toda posicao; `SpawnWorld`
/// devolve `Option` e aqui `None` (estado ausente/desconhecido) e' tratado de
/// forma conservadora como "nao pode" (o Java sempre tem um `BlockState`).
/// Teste de regressao: `can_spawn_entity_at_checks_floor_and_two_replaceable_blocks`.
pub fn can_spawn_entity_at(world: &dyn SpawnWorld, floor_pos: [i32; 3]) -> bool {
    if world.is_air(floor_pos) != Some(false) {
        return false;
    }
    let spawn_pos = above(floor_pos);
    world.replaceable(spawn_pos) == Some(true)
        && world.replaceable(above(spawn_pos)) == Some(true)
}

/// `findEntitySpawnFloor`: de `startY` ate `min.y`, em x e depois z, devolve
/// o primeiro piso valido.
pub fn find_entity_spawn_floor(
    world: &dyn SpawnWorld,
    min: [i32; 3],
    max: [i32; 3],
    start_y: i32,
) -> Option<[i32; 3]> {
    let mut floor_y = start_y;
    while floor_y >= min[1] {
        for x in min[0]..=max[0] {
            for z in min[2]..=max[2] {
                let floor_pos = [x, floor_y, z];
                if can_spawn_entity_at(world, floor_pos) {
                    return Some(floor_pos);
                }
            }
        }
        match floor_y.checked_sub(1) {
            Some(next) => floor_y = next,
            None => break,
        }
    }
    None
}

fn block_coord(value: f64) -> i32 {
    value.floor() as i32
}

/// `defaultEntitySpawnPos`: procura o piso interno em `maxY - 2` e, se nao
/// houver, tenta de `maxY` para baixo.
pub fn default_entity_spawn_pos(
    server_level_available: bool,
    volume: Option<Aabb>,
    world: &dyn SpawnWorld,
) -> Option<[i32; 3]> {
    if !server_level_available {
        return None;
    }
    let volume = volume?;
    let min = [
        block_coord(volume.min[0]),
        block_coord(volume.min[1]),
        block_coord(volume.min[2]),
    ];
    let max = [
        block_coord(volume.max[0] - 1.0e-4),
        block_coord(volume.max[1] - 1.0e-4),
        block_coord(volume.max[2] - 1.0e-4),
    ];
    find_entity_spawn_floor(world, min, max, max[1].wrapping_sub(2))
        .or_else(|| find_entity_spawn_floor(world, min, max, max[1]))
}

/// `MultiblockRecipeController.resolveSpawnPos`: com seletor resolvido ou
/// spawn nao vazio, devolve o seletor (mesmo `None`); spawn vazio cai no
/// spawn padrao.
pub fn resolve_spawn_pos(
    output: &EntityOutput,
    selected_pos: Option<[i32; 3]>,
    default_spawn: impl FnOnce() -> Option<[i32; 3]>,
) -> Option<[i32; 3]> {
    if selected_pos.is_some() || !output.spawn.is_empty() {
        return selected_pos;
    }
    default_spawn()
}

/// Consulta de `selector.matches(cell.symbol, level.getBlockState(pos),
/// rotation)` isolada para testes (sem `BlockState`).
pub trait SelectorWorld {
    fn cell_matches(
        &self,
        selector: &PortSelector,
        cell_symbol: char,
        pos: [i32; 3],
        rotation: StructureRotation,
    ) -> bool;
}

/// Implementacao de producao sobre um `BlockQuery` (ex.: `HostWorld`).
pub struct HostSelectorWorld<'a> {
    query: &'a dyn BlockQuery,
}

impl<'a> HostSelectorWorld<'a> {
    pub fn new(query: &'a dyn BlockQuery) -> Self {
        Self { query }
    }
}

impl SelectorWorld for HostSelectorWorld<'_> {
    fn cell_matches(
        &self,
        selector: &PortSelector,
        cell_symbol: char,
        pos: [i32; 3],
        rotation: StructureRotation,
    ) -> bool {
        // `PortSelector.matches` de simbolo ignora o BlockState; os demais
        // precisam do estado carregado na posicao.
        if let PortSelector::Symbol(symbol) = selector {
            return *symbol == cell_symbol;
        }
        let Some(state) = self.query.block_state(pos) else {
            return false;
        };
        selector.matches(self.query, cell_symbol, state, rotation)
    }
}

/// `resolveSelectorPos`: parseia o seletor de porta e percorre as celulas
/// do pattern na ordem, com offset rotacionado a partir de `origin`.
#[allow(clippy::too_many_arguments)]
pub fn resolve_selector_pos(
    spawn: &str,
    definition: Option<&MultiblockDefinition>,
    formed: bool,
    level_available: bool,
    origin: [i32; 3],
    rotation: StructureRotation,
    snapshot: &RegistrySnapshot,
    world: &dyn SelectorWorld,
) -> Option<[i32; 3]> {
    let definition = definition?;
    if !formed || !level_available {
        return None;
    }
    let selector = parse_port_selector(spawn, snapshot)?;
    for cell in &definition.pattern.cells {
        let offset = rotate_offset([cell.x, cell.y, cell.z], rotation);
        let pos = [
            origin[0].wrapping_add(offset[0]),
            origin[1].wrapping_add(offset[1]),
            origin[2].wrapping_add(offset[2]),
        ];
        if world.cell_matches(&selector, cell.symbol, pos, rotation) {
            return Some(pos);
        }
    }
    None
}

/// Estado do controlador usado pelos helpers de entidade (volume e seletores
/// de porta). Os campos espelham o que o BE tem a mao no tick.
pub struct EntityWorldContext<'a> {
    pub host: &'a dyn Host,
    pub level: Option<LevelRef>,
    pub definition: Option<&'a MultiblockDefinition>,
    pub formed: bool,
    pub controller_pos: [i32; 3],
    pub origin: [i32; 3],
    pub rotation: StructureRotation,
    pub members: &'a [[i32; 3]],
}

fn resolve_selector_in_context(
    context: &EntityWorldContext<'_>,
    spawn: &str,
) -> Option<[i32; 3]> {
    let level = context.level?;
    let snapshot = registry::registry_snapshot();
    // O nivel ja carrega a dimensao; evita `Host::dimension()` (WorldOnly) para
    // o helper funcionar em contextos de teste sem fase de mundo ativa.
    let query = HostWorld::new(context.host, level, level.dimension_id());
    let world = HostSelectorWorld::new(&query);
    resolve_selector_pos(
        spawn,
        context.definition,
        context.formed,
        true,
        context.origin,
        context.rotation,
        &snapshot,
        &world,
    )
}

/// `resolveSpawnPos` completo sobre o `Host` (seletor da definicao ou spawn
/// padrao no volume formado).
pub fn resolve_entity_spawn_pos(
    context: &EntityWorldContext<'_>,
    output: &EntityOutput,
) -> Option<[i32; 3]> {
    let selected = if output.spawn.is_empty() {
        None
    } else {
        resolve_selector_in_context(context, &output.spawn)
    };
    resolve_spawn_pos(output, selected, || {
        let level = context.level?;
        let volume = multiblock_volume(context.formed, context.controller_pos, context.members);
        let world = HostSpawnWorld::new(context.host, level);
        default_entity_spawn_pos(true, volume, &world)
    })
}

/// `entityInputArea`: com spawn nao vazio, caixa centrada em
/// `(x + 0.5, y, z + 0.5)` com raio 2; sem spawn, `multiblockBounds`.
pub fn entity_input_area(context: &EntityWorldContext<'_>, spawn: &str) -> Option<Aabb> {
    if !spawn.is_empty() {
        let pos = resolve_selector_in_context(context, spawn)?;
        let x = f64::from(pos[0]) + 0.5;
        let y = f64::from(pos[1]);
        let z = f64::from(pos[2]) + 0.5;
        return Some(Aabb::new(
            [x - 2.0, y - 2.0, z - 2.0],
            [x + 2.0, y + 2.0, z + 2.0],
        ));
    }
    let volume = multiblock_volume(context.formed, context.controller_pos, context.members)?;
    Some(volume.inflate(1.0))
}

/// `EntityTypeSelector.pick`: `Direct` devolve o tipo (validado contra o
/// registro, ja que o parse adia a resolucao); `Tag` escolhe um indice
/// aleatorio entre os membros fornecidos por `tag_members`. O Horizon nao
/// expoe a lista de membros de uma tag de entidade (`Tags::entity_type_tags`
/// so lista as tags de um tipo conhecido), entao o chamador injeta a lista;
/// sem ela, `pick` devolve `None` e o plano falha (sem spawn silencioso).
pub fn pick_entity_type_with(
    selector: &EntityTypeSelector,
    entity_type_exists: impl FnOnce(&str) -> bool,
    tag_members: impl FnOnce(&str) -> Vec<String>,
    next_index: impl FnOnce(usize) -> usize,
) -> Option<String> {
    match selector {
        EntityTypeSelector::Direct(id) => entity_type_exists(id).then(|| id.clone()),
        EntityTypeSelector::Tag(tag) => {
            let members = tag_members(tag);
            if members.is_empty() {
                return None;
            }
            let index = next_index(members.len());
            members.get(index).cloned()
        }
    }
}

/// `EntityTypeSelector.pick` sobre o `Host` real: `Direct` usa
/// `EntitiesHost::entity_type_exists`; `Tag` continua dependendo dos membros
/// injetados (o `next_index` deve ser `random.nextInt(len)`).
pub fn pick_entity_type_from_host(
    host: &dyn Host,
    selector: &EntityTypeSelector,
    tag_members: impl FnOnce(&str) -> Vec<String>,
    next_index: impl FnOnce(usize) -> usize,
) -> Option<String> {
    pick_entity_type_with(
        selector,
        |id| host.entity_type_exists(id),
        tag_members,
        next_index,
    )
}

#[cfg(test)]
mod tests;
