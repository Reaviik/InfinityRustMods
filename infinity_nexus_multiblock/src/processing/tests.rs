use super::*;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;

use mod_api::prelude::{BlockStatesHost, EntitiesHost, ItemsHost};
use mod_api::serde_json::json;
use mod_api::testing::FakeHost;
use mod_api::{FluidKey, ItemKey, StructureRotation, Tag};

use crate::definitions::types::{
    CapabilityPorts, FaceSet, FluidFilter, FluidTank, ItemFilter, ItemSlot, ItemSlotRole,
    MultiblockModel, MultiblockPattern, MultiblockShape, MultiblockSounds, MultiblockTextures,
    MultiblockType, PatternCell,
};
use crate::recipes::{
    EnergyOutput, EntityIngredient, EntityOutput, FluidIngredient, FluidIngredientSpec,
    FluidOutput, ItemIngredient, ItemIngredientSpec, ItemOutput, RecipeIngredient, RecipeOutput,
    ResourceIngredient, ResourceOutput, ResolvedFluidIngredient, ResolvedItemIngredient,
};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn test_host(items: &[&str], fluids: &[&str]) -> FakeHost {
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

fn with_component(mut stack: ItemStack, id: &str, value: Tag) -> ItemStack {
    let mut patch = Compound::new();
    patch.insert(id.into(), value);
    stack
        .apply_components(&patch)
        .expect("valid component patch");
    stack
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

fn fluid_tank(capacity: i32, filter: Option<FluidFilter>) -> FluidTank {
    FluidTank {
        id: String::new(),
        capacity,
        max_receive: capacity,
        max_extract: capacity,
        filter,
        port: None,
    }
}

fn pattern_cell(x: i32, y: i32, z: i32, symbol: char) -> PatternCell {
    PatternCell {
        x,
        y,
        z,
        symbol,
        matcher: None,
        anchor: false,
    }
}

fn new_recipe(inputs: Vec<RecipeIngredient>, outputs: Vec<RecipeOutput>) -> MultiblockRecipe {
    MultiblockRecipe {
        id: "infinity_nexus_multiblock:test".to_string(),
        definition: "infinity_nexus_multiblock:test".to_string(),
        time: 100,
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

fn entity_input(selector: EntityTypeSelector, spawn: &str, count: i32) -> RecipeIngredient {
    RecipeIngredient::Entity(EntityIngredient {
        selector,
        spawn: spawn.to_string(),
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

fn entity_output(selector: EntityTypeSelector, spawn: &str, count: i32) -> RecipeOutput {
    RecipeOutput::Entity(EntityOutput {
        selector,
        spawn: spawn.to_string(),
        count,
        chance: 1.0,
    })
}

fn resolved_item_keys(keys: Vec<ItemKey>) -> ResolvedItemIngredient {
    ResolvedItemIngredient::Keys(keys.into())
}

fn resolved_fluid_keys(keys: Vec<FluidKey>) -> ResolvedFluidIngredient {
    ResolvedFluidIngredient::Keys(keys)
}

fn new_resolved(
    item: Vec<ResolvedItemIngredient>,
    fluid: Vec<ResolvedFluidIngredient>,
) -> ResolvedIngredients {
    ResolvedIngredients { item, fluid }
}

type SharedLog = Rc<RefCell<Vec<String>>>;

fn push_event(events: &Option<SharedLog>, label: String) {
    if let Some(events) = events {
        events.borrow_mut().push(label);
    }
}

// ---------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------

struct FakeEnv {
    server_level: bool,
    registry_available: bool,
    floats: VecDeque<f32>,
    doubles: VecDeque<f64>,
    item_templates: HashMap<String, ItemStack>,
    fluid_templates: HashMap<String, FluidStack>,
    picks: VecDeque<Option<String>>,
    spawn_pos: Option<[i32; 3]>,
    spawned: Vec<PlannedEntity>,
    float_calls: usize,
    double_calls: usize,
    item_template_calls: usize,
    fluid_template_calls: usize,
    pick_calls: usize,
    spawn_pos_calls: Cell<usize>,
    events: Option<SharedLog>,
}

impl FakeEnv {
    fn new() -> Self {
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
            float_calls: 0,
            double_calls: 0,
            item_template_calls: 0,
            fluid_template_calls: 0,
            pick_calls: 0,
            spawn_pos_calls: Cell::new(0),
            events: None,
        }
    }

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

    fn with_events(mut self, events: SharedLog) -> Self {
        self.events = Some(events);
        self
    }
}

impl PlanEnvironment for FakeEnv {
    fn server_level_available(&self) -> bool {
        self.server_level
    }

    fn next_float(&mut self) -> f32 {
        self.float_calls += 1;
        self.floats.pop_front().unwrap_or(0.0)
    }

    fn next_double(&mut self) -> f64 {
        self.double_calls += 1;
        self.doubles.pop_front().unwrap_or(0.0)
    }

    fn item_template(&mut self, output: &ItemOutput) -> Option<ItemStack> {
        self.item_template_calls += 1;
        self.item_templates.get(&output.id).cloned()
    }

    fn fluid_template(&mut self, output: &FluidOutput) -> Option<FluidStack> {
        self.fluid_template_calls += 1;
        self.fluid_templates.get(&output.id).cloned()
    }

    fn entity_registry_available(&self) -> bool {
        self.registry_available
    }

    fn pick_entity_type(&mut self, _selector: &EntityTypeSelector) -> Option<String> {
        self.pick_calls += 1;
        self.picks
            .pop_front()
            .unwrap_or_else(|| Some("minecraft:pig".to_string()))
    }

    fn resolve_spawn_pos(&self, _output: &EntityOutput) -> Option<[i32; 3]> {
        self.spawn_pos_calls.set(self.spawn_pos_calls.get() + 1);
        self.spawn_pos
    }

    fn spawn_entity(&mut self, entity: &PlannedEntity) {
        push_event(
            &self.events,
            format!("spawn:{}", entity.entity_type),
        );
        self.spawned.push(entity.clone());
    }
}

#[derive(Clone, Debug)]
struct FakeTank {
    id: String,
    capacity: i64,
    amount: i64,
    resource: String,
    accepted: Option<String>,
}

impl FakeTank {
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

struct FakeStorage {
    kind: String,
    tanks: Vec<FakeTank>,
    per_resource: bool,
    requires_space: bool,
    extract_limit: Option<i64>,
    extract_blocked: bool,
    inserts: Vec<(usize, String, i64, bool)>,
    extracts: Vec<(usize, String, i64, bool)>,
    events: Option<SharedLog>,
}

impl FakeStorage {
    fn new(kind: &str, tanks: Vec<FakeTank>) -> Self {
        Self {
            kind: kind.to_string(),
            tanks,
            per_resource: false,
            requires_space: false,
            extract_limit: None,
            extract_blocked: false,
            inserts: Vec::new(),
            extracts: Vec::new(),
            events: None,
        }
    }

    fn per_resource(mut self) -> Self {
        self.per_resource = true;
        self
    }

    fn requires_space(mut self) -> Self {
        self.requires_space = true;
        self
    }

    fn extract_limit(mut self, limit: i64) -> Self {
        self.extract_limit = Some(limit);
        self
    }

    fn extract_blocked(mut self) -> Self {
        self.extract_blocked = true;
        self
    }

    fn with_events(mut self, events: SharedLog) -> Self {
        self.events = Some(events);
        self
    }
}

impl ResourceStorage for FakeStorage {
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
            .map_or(true, |accepted| accepted == resource_id)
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
        push_event(
            &self.events,
            format!("insert:{}:{index}", self.kind),
        );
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
        push_event(
            &self.events,
            format!("extract:{}:{index}", self.kind),
        );
        if self.extract_blocked {
            return 0;
        }
        let cap = self.extract_limit.unwrap_or(i64::MAX);
        let tank = &mut self.tanks[index];
        if tank.resource != resource_id {
            return 0;
        }
        let moved = amount.min(tank.amount).min(cap).max(0);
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

struct FakeStorageSet {
    storages: Vec<FakeStorage>,
}

impl FakeStorageSet {
    fn new(storages: Vec<FakeStorage>) -> Self {
        Self { storages }
    }

    fn get(&self, kind: &str) -> Option<&FakeStorage> {
        self.storages.iter().find(|storage| storage.kind == kind)
    }
}

impl ResourceStorageSet for FakeStorageSet {
    fn storage_mut(&mut self, kind: &str) -> Option<&mut dyn ResourceStorage> {
        self.storages
            .iter_mut()
            .find(|storage| storage.kind == kind)
            .map(|storage| storage as &mut dyn ResourceStorage)
    }
}

struct FakeInventory {
    slots: Vec<Option<ItemStack>>,
    events: Option<SharedLog>,
    notify: bool,
}

impl FakeInventory {
    fn new(slots: Vec<Option<ItemStack>>) -> Self {
        Self {
            slots,
            events: None,
            notify: true,
        }
    }

    fn with_events(mut self, events: SharedLog) -> Self {
        self.events = Some(events);
        self
    }

    fn silent(mut self) -> Self {
        self.notify = false;
        self
    }
}

impl RecipeInventory for FakeInventory {
    fn get(&self, slot: usize) -> Option<ItemStack> {
        self.slots.get(slot).cloned().flatten()
    }

    fn set(&mut self, slot: usize, stack: Option<ItemStack>) -> bool {
        push_event(&self.events, format!("item:{slot}"));
        if slot >= self.slots.len() {
            self.slots.resize(slot + 1, None);
        }
        self.slots[slot] = stack;
        self.notify
    }

    fn remove(&mut self, slot: usize, count: i32) -> bool {
        let Some(stack) = self.get(slot) else {
            return false;
        };
        if count <= 0 {
            return self.notify;
        }
        self.set(slot, stack.shrink(count as u32));
        self.notify
    }
}

struct FakeFluidStorage {
    tanks: Vec<(Option<FluidResource>, i32)>,
    calls: Vec<(usize, Option<FluidResource>, i32)>,
    events: Option<SharedLog>,
    notify: bool,
}

impl Default for FakeFluidStorage {
    fn default() -> Self {
        Self {
            tanks: Vec::new(),
            calls: Vec::new(),
            events: None,
            notify: true,
        }
    }
}

impl FakeFluidStorage {
    fn with_events(mut self, events: SharedLog) -> Self {
        self.events = Some(events);
        self
    }

    fn silent(mut self) -> Self {
        self.notify = false;
        self
    }
}

impl PlanFluidStorage for FakeFluidStorage {
    fn set_tank(
        &mut self,
        index: usize,
        resource: Option<&FluidResource>,
        amount: i32,
    ) -> bool {
        push_event(&self.events, format!("fluid:{index}"));
        let resource = resource.cloned();
        self.calls.push((index, resource.clone(), amount));
        if index >= self.tanks.len() {
            self.tanks.resize(index + 1, (None, 0));
        }
        self.tanks[index] = (resource, amount);
        self.notify
    }
}

struct FakeEnergyStorage {
    value: Option<i32>,
    calls: Vec<i32>,
    events: Option<SharedLog>,
    notify: bool,
}

impl Default for FakeEnergyStorage {
    fn default() -> Self {
        Self {
            value: None,
            calls: Vec::new(),
            events: None,
            notify: true,
        }
    }
}

impl FakeEnergyStorage {
    fn with_events(mut self, events: SharedLog) -> Self {
        self.events = Some(events);
        self
    }

    fn silent(mut self) -> Self {
        self.notify = false;
        self
    }
}

impl PlanEnergyStorage for FakeEnergyStorage {
    fn set_energy(&mut self, amount: i32) -> bool {
        push_event(&self.events, "energy".to_string());
        let changed = self.value != Some(amount);
        self.value = Some(amount);
        self.calls.push(amount);
        self.notify && changed
    }
}

struct FakeEntities {
    result: Option<Vec<String>>,
    calls: usize,
    discarded: Vec<String>,
    events: Option<SharedLog>,
}

impl FakeEntities {
    fn new(result: Option<Vec<String>>) -> Self {
        Self {
            result,
            calls: 0,
            discarded: Vec::new(),
            events: None,
        }
    }

    fn with_events(mut self, events: SharedLog) -> Self {
        self.events = Some(events);
        self
    }
}

impl EntityConsumption for FakeEntities {
    type Entity = String;

    fn find_entity_inputs(&mut self, _recipe: &MultiblockRecipe) -> Option<Vec<String>> {
        self.calls += 1;
        self.result.clone()
    }

    fn discard_entity(&mut self, entity: String) {
        push_event(&self.events, format!("discard:{entity}"));
        self.discarded.push(entity);
    }
}

struct TestDecoder {
    result: Result<Compound, String>,
    calls: Cell<usize>,
}

impl TestDecoder {
    fn ok(patch: Compound) -> Self {
        Self {
            result: Ok(patch),
            calls: Cell::new(0),
        }
    }

    fn err(message: &str) -> Self {
        Self {
            result: Err(message.to_string()),
            calls: Cell::new(0),
        }
    }
}

impl ComponentJsonDecoder for TestDecoder {
    fn decode_components(&self, _value: &Value) -> Result<Compound, String> {
        self.calls.set(self.calls.get() + 1);
        self.result.clone()
    }
}

#[derive(Default)]
struct FakeSpawnWorld {
    air: HashSet<[i32; 3]>,
    solid: HashSet<[i32; 3]>,
    replaceable: HashSet<[i32; 3]>,
    non_replaceable: HashSet<[i32; 3]>,
}

impl FakeSpawnWorld {
    fn air(mut self, pos: [i32; 3]) -> Self {
        self.air.insert(pos);
        self
    }

    fn solid(mut self, pos: [i32; 3]) -> Self {
        self.solid.insert(pos);
        self
    }

    fn replaceable(mut self, pos: [i32; 3]) -> Self {
        self.replaceable.insert(pos);
        self
    }

    fn non_replaceable(mut self, pos: [i32; 3]) -> Self {
        self.non_replaceable.insert(pos);
        self
    }
}

impl SpawnWorld for FakeSpawnWorld {
    fn is_air(&self, pos: [i32; 3]) -> Option<bool> {
        if self.air.contains(&pos) {
            Some(true)
        } else if self.solid.contains(&pos) {
            Some(false)
        } else {
            None
        }
    }

    fn replaceable(&self, pos: [i32; 3]) -> Option<bool> {
        if self.replaceable.contains(&pos) {
            Some(true)
        } else if self.non_replaceable.contains(&pos) {
            Some(false)
        } else {
            None
        }
    }
}

struct FakeSelectorWorld {
    expected: Option<(char, [i32; 3])>,
    calls: RefCell<Vec<(char, [i32; 3], StructureRotation)>>,
}

impl FakeSelectorWorld {
    fn matching(cell: char, pos: [i32; 3]) -> Self {
        Self {
            expected: Some((cell, pos)),
            calls: RefCell::new(Vec::new()),
        }
    }

    fn never() -> Self {
        Self {
            expected: None,
            calls: RefCell::new(Vec::new()),
        }
    }
}

impl SelectorWorld for FakeSelectorWorld {
    fn cell_matches(
        &self,
        _selector: &PortSelector,
        cell_symbol: char,
        pos: [i32; 3],
        rotation: StructureRotation,
    ) -> bool {
        self.calls.borrow_mut().push((cell_symbol, pos, rotation));
        self.expected == Some((cell_symbol, pos))
    }
}

// ---------------------------------------------------------------------------
// Slots, energia e storage
// ---------------------------------------------------------------------------

#[test]
fn slot_indices_filters_by_role_and_handles_none() {
    let mut definition = base_definition();
    definition.item_slots = vec![
        slot(ItemSlotRole::Input, 64, None),
        slot(ItemSlotRole::Output, 64, None),
        slot(ItemSlotRole::Fuel, 64, None),
        slot(ItemSlotRole::Output, 16, None),
        slot(ItemSlotRole::Upgrade, 1, None),
    ];

    assert_eq!(
        slot_indices(Some(&definition), ItemSlotRole::Output),
        vec![1, 3]
    );
    assert_eq!(
        slot_indices(Some(&definition), ItemSlotRole::Input),
        vec![0]
    );
    assert_eq!(
        slot_indices(Some(&definition), ItemSlotRole::Fuel),
        vec![2]
    );
    assert_eq!(
        slot_indices(Some(&definition), ItemSlotRole::Upgrade),
        vec![4]
    );
    assert!(slot_indices(Some(&definition), ItemSlotRole::Component).is_empty());
    assert!(slot_indices(None, ItemSlotRole::Output).is_empty());
}

#[test]
fn energy_cost_and_remaining_match_java_long_math() {
    let recipe = new_recipe(vec![RecipeIngredient::Energy(400)], Vec::new());
    assert_eq!(energy_cost(&recipe, 0, 0, 0), 4);
    assert_eq!(energy_cost(&recipe, 50, 0, 0), 4);
    // active_energy_total/max_progress tem precedencia sobre recipe.energy/time.
    assert_eq!(energy_cost(&recipe, 0, 800, 200), 4);
    assert_eq!(energy_cost(&recipe, 99, 800, 200), 4);

    // time <= 0 usa duracao 1 (max(1, time)).
    let instant = new_recipe(vec![RecipeIngredient::Energy(10)], Vec::new());
    let instant = MultiblockRecipe {
        time: 0,
        ..instant
    };
    assert_eq!(energy_cost(&instant, 0, 0, 0), 10);

    // Overflow de long envolve como no Java: Long.MAX_VALUE * 2 == -2.
    let wrapping = energy_cost(&recipe, 1, i64::MAX, 3);
    assert_eq!(wrapping, -3_074_457_345_618_258_602);
    assert_eq!(
        remaining_energy_cost(&recipe, 1, i64::MAX, 3),
        6_148_914_691_236_517_205
    );

    assert_eq!(remaining_energy_cost(&recipe, 0, 0, 0), 400);
    assert_eq!(remaining_energy_cost(&recipe, 25, 0, 0), 300);
    assert_eq!(remaining_energy_cost(&recipe, 200, 0, 0), 0);
    assert_eq!(remaining_energy_cost(&recipe, 1, 0, 2), 200);
    assert_eq!(remaining_energy_cost(&recipe, 80, 0, 100), 80);
}

struct MinimalStorage {
    tanks: Vec<String>,
    capacity: i64,
    amount: i64,
}

impl ResourceStorage for MinimalStorage {
    fn kind(&self) -> &str {
        "chemical"
    }

    fn size(&self) -> usize {
        self.tanks.len()
    }

    fn tank_id(&self, index: usize) -> String {
        self.tanks[index].clone()
    }

    fn capacity(&self, index: usize) -> i64 {
        let _ = index;
        self.capacity
    }

    fn amount(&self, index: usize) -> i64 {
        let _ = index;
        self.amount
    }

    fn resource_id(&self, index: usize) -> String {
        let _ = index;
        "h".to_string()
    }

    fn accepts(&self, index: usize, resource_id: &str) -> bool {
        let _ = (index, resource_id);
        true
    }

    fn insert(&mut self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
        let _ = (index, resource_id, amount, simulate);
        0
    }

    fn extract(&mut self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
        let _ = (index, resource_id, amount, simulate);
        0
    }

    fn snapshot(&self) -> Vec<StoredResource> {
        Vec::new()
    }
}

#[test]
fn resource_storage_default_helpers_match_interface() {
    let storage = MinimalStorage {
        tanks: vec!["T1".to_string(), "T2".to_string()],
        capacity: 100,
        amount: 30,
    };
    assert_eq!(storage.kind(), "chemical");
    assert_eq!(storage.size(), 2);
    assert_eq!(storage.tank_id(1), "T2");
    assert_eq!(storage.capacity(0), 100);
    assert_eq!(storage.amount(1), 30);
    assert_eq!(storage.resource_id(0), "h");
    assert!(storage.accepts(0, "qualquer"));
    assert_eq!(storage.space(0, "h"), 70);
    assert_eq!(storage.space(1, "outro"), 70);
    assert!(!storage.per_resource_space());
    assert!(!storage.requires_space_to_start());
    assert_eq!(storage.index_of("T1"), 0);
    assert_eq!(storage.index_of("T2"), 1);
    assert_eq!(storage.index_of("missing"), -1);

    // FakeStorage sobrescreve space para o modo por recurso e aceitacao por tanque.
    let fake = FakeStorage::new(
        "chemical",
        vec![
            FakeTank::new("A", 50).filled("h", 20).accepting("h"),
            FakeTank::new("B", 80),
        ],
    )
    .per_resource()
    .requires_space();
    assert!(fake.accepts(0, "h"));
    assert!(!fake.accepts(0, "o2"));
    assert!(fake.accepts(1, "qualquer"));
    assert_eq!(fake.space(0, "h"), 30);
    assert_eq!(fake.space(0, "o2"), 50);
    assert!(fake.per_resource_space());
    assert!(fake.requires_space_to_start());
    assert_eq!(fake.snapshot().len(), 2);
    assert_eq!(fake.snapshot()[0].amount, 20);
    assert_eq!(fake.snapshot()[1].id, "");
}

#[test]
fn fluid_tank_snapshot_clamps_and_rejects_empty_stacks() {
    let host = test_host(&[], &["minecraft:water"]);
    let water = fluid_stack(&host, "minecraft:water", 50);
    assert_eq!(
        FluidTankSnapshot::from_stack(Some(&water)),
        FluidTankSnapshot {
            resource: Some(FluidResource::of(&water)),
            amount: 50,
        }
    );
    let zero = fluid_stack(&host, "minecraft:water", 0);
    assert_eq!(FluidTankSnapshot::from_stack(Some(&zero)), FluidTankSnapshot::empty());
    assert_eq!(FluidTankSnapshot::from_stack(None), FluidTankSnapshot::empty());
    let huge = fluid_stack(&host, "minecraft:water", u32::MAX);
    assert_eq!(
        FluidTankSnapshot::from_stack(Some(&huge)),
        FluidTankSnapshot {
            resource: Some(FluidResource::of(&huge)),
            amount: i32::MAX,
        }
    );
    assert_eq!(
        FluidTankSnapshot::new(None, 7),
        FluidTankSnapshot {
            resource: None,
            amount: 7,
        }
    );
    assert_eq!(FluidTankSnapshot::empty(), FluidTankSnapshot::new(None, 0));
}

// ---------------------------------------------------------------------------
// insertItemPlan / insertFluidPlan
// ---------------------------------------------------------------------------

#[test]
fn insert_item_plan_respects_filters_limits_and_merges() {
    let mut host = test_host(
        &[
            "minecraft:iron_ingot",
            "minecraft:gold_ingot",
            "minecraft:stick",
        ],
        &[],
    );
    host.registries
        .item_component("minecraft:stick", "minecraft:max_stack_size", Tag::Int(16));

    let gold_filter = Some(ItemFilter::Item {
        id: "minecraft:gold_ingot".to_string(),
        key: None,
    });
    let mut definition = base_definition();
    definition.item_slots = vec![
        slot(ItemSlotRole::Output, 10, None),
        slot(ItemSlotRole::Output, 64, gold_filter),
    ];
    let output_slots = [0usize, 1];

    // Filtro: ferro enche o slot 0 ate o limite 10 e nao entra no slot 1 (ouro).
    let iron = item_stack(&host, "minecraft:iron_ingot", 14);
    let mut items = vec![None, None];
    assert!(!insert_item_plan(&host, &definition, &output_slots, &mut items, &iron));
    assert_eq!(items[0].as_ref().map(ItemStack::count), Some(10));
    assert!(items[1].is_none());

    // Cabe inteiro no slot 0.
    let mut items = vec![None, None];
    let iron7 = item_stack(&host, "minecraft:iron_ingot", 7);
    assert!(insert_item_plan(&host, &definition, &output_slots, &mut items, &iron7));
    assert_eq!(items[0].as_ref().map(ItemStack::count), Some(7));
    assert!(items[1].is_none());

    // Ouro pula o slot 0 (limite 10 ja cheio? nao: items vazio -> entra no slot 0
    // porque filtro None aceita tudo), entao usamos slot 0 cheio com ferro.
    let mut items = vec![Some(item_stack(&host, "minecraft:iron_ingot", 10)), None];
    let gold5 = item_stack(&host, "minecraft:gold_ingot", 5);
    assert!(insert_item_plan(&host, &definition, &output_slots, &mut items, &gold5));
    assert_eq!(items[1].as_ref().map(ItemStack::count), Some(5));

    // Mescla no mesmo item/componentes ate o limite e transborda para o proximo.
    let mut merge_definition = base_definition();
    merge_definition.item_slots = vec![
        slot(ItemSlotRole::Output, 10, None),
        slot(ItemSlotRole::Output, 10, None),
    ];
    let mut items = vec![
        Some(item_stack(&host, "minecraft:iron_ingot", 6)),
        Some(item_stack(&host, "minecraft:iron_ingot", 5)),
    ];
    let iron9 = item_stack(&host, "minecraft:iron_ingot", 9);
    assert!(insert_item_plan(
        &host,
        &merge_definition,
        &output_slots,
        &mut items,
        &iron9
    ));
    assert_eq!(items[0].as_ref().map(ItemStack::count), Some(10));
    assert_eq!(items[1].as_ref().map(ItemStack::count), Some(10));

    // Item diferente no slot nao e mesclado: vai para o proximo slot.
    let mut items = vec![Some(item_stack(&host, "minecraft:gold_ingot", 3)), None];
    let iron4 = item_stack(&host, "minecraft:iron_ingot", 4);
    assert!(insert_item_plan(
        &host,
        &merge_definition,
        &output_slots,
        &mut items,
        &iron4
    ));
    assert_eq!(
        items[0].as_ref().map(|stack| stack.item()),
        Some(item_key(&host, "minecraft:gold_ingot"))
    );
    assert_eq!(items[0].as_ref().map(ItemStack::count), Some(3));
    assert_eq!(
        items[1].as_ref().map(|stack| stack.item()),
        Some(item_key(&host, "minecraft:iron_ingot"))
    );
    assert_eq!(items[1].as_ref().map(ItemStack::count), Some(4));

    // Limite efetivo = min(slot.limit, host.max_stack_size).
    let mut stick_definition = base_definition();
    stick_definition.item_slots = vec![slot(ItemSlotRole::Output, 64, None)];
    let stick = item_stack(&host, "minecraft:stick", 20);
    let mut items = vec![None];
    assert!(!insert_item_plan(
        &host,
        &stick_definition,
        &[0],
        &mut items,
        &stick
    ));
    assert_eq!(items[0].as_ref().map(ItemStack::count), Some(16));

    // Tamanhos divergentes, slot ausente na definicao e slot que nao aceita.
    let mut items = vec![None];
    assert!(!insert_item_plan(
        &host,
        &merge_definition,
        &output_slots,
        &mut items,
        &iron4
    ));
    let mut items = vec![None];
    assert!(!insert_item_plan(&host, &definition, &[99], &mut items, &iron4));
    let mut items = vec![Some(item_stack(&host, "minecraft:iron_ingot", 10))];
    assert!(!insert_item_plan(
        &host,
        &definition,
        &[0],
        &mut items,
        &gold5
    ));
}

#[test]
fn insert_fluid_plan_checks_filters_space_and_size_quirk() {
    let host = test_host(&[], &["minecraft:water", "minecraft:lava"]);
    let water = fluid_stack(&host, "minecraft:water", 80);
    let lava = fluid_stack(&host, "minecraft:lava", 50);
    let water_resource = FluidResource::of(&water);
    let lava_resource = FluidResource::of(&lava);

    let mut definition = base_definition();
    definition.fluid_tanks = vec![
        fluid_tank(100, None),
        fluid_tank(
            50,
            Some(FluidFilter::Fluid {
                id: "minecraft:lava".to_string(),
                key: Some(fluid_key(&host, "minecraft:lava")),
            }),
        ),
    ];

    let mut resources = vec![None, None];
    let mut amounts = vec![0, 0];
    assert!(insert_fluid_plan(
        &host,
        &definition,
        &mut resources,
        &mut amounts,
        &water
    ));
    assert_eq!(resources[0], Some(water_resource.clone()));
    assert_eq!(resources[1], None);
    assert_eq!(amounts, vec![80, 0]);

    // Capacidade do tanque 0 (100) e insuficiente; tanque 1 filtra lava.
    let water120 = fluid_stack(&host, "minecraft:water", 120);
    let mut resources = vec![None, None];
    let mut amounts = vec![0, 0];
    assert!(!insert_fluid_plan(
        &host,
        &definition,
        &mut resources,
        &mut amounts,
        &water120
    ));
    assert_eq!(amounts, vec![100, 0]);

    // Tanques ja preenchidos com o mesmo recurso: espaco divide entre eles.
    let mut resources = vec![Some(lava_resource.clone()), Some(lava_resource.clone())];
    let mut amounts = vec![60, 10];
    assert!(insert_fluid_plan(
        &host,
        &definition,
        &mut resources,
        &mut amounts,
        &lava
    ));
    assert_eq!(amounts, vec![100, 20]);

    // Conteudo diferente no tanque nao e misturado.
    let mut single = base_definition();
    single.fluid_tanks = vec![fluid_tank(100, None)];
    let mut resources = vec![Some(water_resource.clone())];
    let mut amounts = vec![60];
    let lava20 = fluid_stack(&host, "minecraft:lava", 20);
    assert!(!insert_fluid_plan(
        &host,
        &single,
        &mut resources,
        &mut amounts,
        &lava20
    ));
    assert_eq!(resources[0], Some(water_resource.clone()));
    assert_eq!(amounts, vec![60]);

    // Quantidade zero e rejeitada (isEmpty do Java).
    let zero = FluidStack::new(fluid_key(&host, "minecraft:water"), 0);
    let mut resources = vec![None, None];
    let mut amounts = vec![0, 0];
    assert!(!insert_fluid_plan(
        &host,
        &definition,
        &mut resources,
        &mut amounts,
        &zero
    ));

    // Quirk do Java: arrays do tamanho do handler precisam bater com fluid_tanks.
    let mut resources = vec![None, None];
    let mut amounts = vec![0, 0];
    assert!(!insert_fluid_plan(
        &host,
        &single,
        &mut resources,
        &mut amounts,
        &water
    ));
    let mut resources = vec![None];
    let mut amounts = vec![0, 0];
    assert!(!insert_fluid_plan(
        &host,
        &definition,
        &mut resources,
        &mut amounts,
        &water
    ));
}

// ---------------------------------------------------------------------------
// HostOutputFactory / componentes JSON
// ---------------------------------------------------------------------------

#[test]
fn host_output_factory_builds_templates_and_handles_invalid_ids() {
    let host = test_host(&["minecraft:iron_ingot"], &["minecraft:water"]);
    let factory = HostOutputFactory::new(&host, None);

    let item = factory
        .item_template(&ItemOutput {
            id: "minecraft:iron_ingot".to_string(),
            count: 5,
            components: None,
            chance: 1.0,
            copy_input_components: false,
        })
        .expect("item template");
    assert_eq!(item.item(), item_key(&host, "minecraft:iron_ingot"));
    assert_eq!(item.count(), 5);

    assert!(factory
        .item_template(&ItemOutput {
            id: "minecraft:iron_ingot".to_string(),
            count: 0,
            components: None,
            chance: 1.0,
            copy_input_components: false,
        })
        .is_none());
    assert!(factory
        .item_template(&ItemOutput {
            id: "minecraft:iron_ingot".to_string(),
            count: -3,
            components: None,
            chance: 1.0,
            copy_input_components: false,
        })
        .is_none());
    assert!(factory
        .item_template(&ItemOutput {
            id: "bad id".to_string(),
            count: 1,
            components: None,
            chance: 1.0,
            copy_input_components: false,
        })
        .is_none());
    assert!(factory
        .item_template(&ItemOutput {
            id: "minecraft:unknown".to_string(),
            count: 1,
            components: None,
            chance: 1.0,
            copy_input_components: false,
        })
        .is_none());

    // Sem decoder, componentes JSON sao ignorados com warn (nao falham).
    let with_components = factory
        .item_template(&ItemOutput {
            id: "minecraft:iron_ingot".to_string(),
            count: 2,
            components: Some(json!({"minecraft:custom_name": "x"})),
            chance: 1.0,
            copy_input_components: false,
        })
        .expect("components ignored without decoder");
    assert_eq!(with_components.count(), 2);
    assert!(with_components.components().is_none());

    let fluid = factory
        .fluid_template(&FluidOutput {
            id: "minecraft:water".to_string(),
            amount: 25,
            components: None,
            chance: 1.0,
        })
        .expect("fluid template");
    assert_eq!(fluid.key(), Some(fluid_key(&host, "minecraft:water")));
    assert_eq!(fluid.amount, 25);
    assert!(fluid.components.is_none());

    let zero = factory
        .fluid_template(&FluidOutput {
            id: "minecraft:water".to_string(),
            amount: 0,
            components: None,
            chance: 1.0,
        })
        .expect("zero amount fluid template");
    assert_eq!(zero.amount, 0);
    assert!(factory
        .fluid_template(&FluidOutput {
            id: "minecraft:water".to_string(),
            amount: -1,
            components: None,
            chance: 1.0,
        })
        .is_none());
    assert!(factory
        .fluid_template(&FluidOutput {
            id: "minecraft:unknown".to_string(),
            amount: 5,
            components: None,
            chance: 1.0,
        })
        .is_none());

    let fluid_with_components = factory
        .fluid_template(&FluidOutput {
            id: "minecraft:water".to_string(),
            amount: 7,
            components: Some(json!({"x": 1})),
            chance: 1.0,
        })
        .expect("components ignored without decoder");
    assert_eq!(fluid_with_components.amount, 7);
    assert!(fluid_with_components.components.is_none());
}

#[test]
fn host_output_factory_applies_or_rejects_decoded_components() {
    let host = test_host(&["minecraft:iron_ingot"], &["minecraft:water"]);
    let item_output = ItemOutput {
        id: "minecraft:iron_ingot".to_string(),
        count: 3,
        components: Some(json!({"minecraft:custom_name": "x"})),
        chance: 1.0,
        copy_input_components: false,
    };
    let fluid_output = FluidOutput {
        id: "minecraft:water".to_string(),
        amount: 10,
        components: Some(json!({"x": 1})),
        chance: 1.0,
    };

    let ok = TestDecoder::ok(Compound::new());
    let factory = HostOutputFactory::new(&host, Some(&ok));
    let item = factory
        .item_template(&item_output)
        .expect("decoded item output");
    assert_eq!(item.count(), 3);
    assert_eq!(ok.calls.get(), 1);
    let fluid = factory
        .fluid_template(&fluid_output)
        .expect("decoded fluid output");
    assert_eq!(fluid.amount, 10);
    assert!(fluid.components.is_some());
    assert_eq!(ok.calls.get(), 2);

    let err = TestDecoder::err("formato invalido");
    let factory = HostOutputFactory::new(&host, Some(&err));
    assert!(factory.item_template(&item_output).is_none());
    assert_eq!(err.calls.get(), 1);
    assert!(factory.fluid_template(&fluid_output).is_none());
    assert_eq!(err.calls.get(), 2);
}

// ---------------------------------------------------------------------------
// planOutputs
// ---------------------------------------------------------------------------

#[test]
fn plan_outputs_guards_server_level_and_definition() {
    let host = test_host(&[], &[]);
    let recipe = new_recipe(Vec::new(), Vec::new());
    let resolved = ResolvedIngredients::default();
    let input = MultiblockRecipeInput::default();
    let definition = base_definition();
    let output_slots: [usize; 0] = [];
    let output_items: [Option<ItemStack>; 0] = [];
    let fluid_tanks: [FluidTankSnapshot; 0] = [];
    let resource_storages: [&dyn ResourceStorage; 0] = [];
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &resource_storages,
    };

    let mut env = FakeEnv::new();
    env.server_level = false;
    let request = PlanRequest {
        recipe: &recipe,
        resolved: &resolved,
        input: &input,
        definition: Some(&definition),
        output_bonus: UpgradeBonus::IDENTITY,
        efficiency: UpgradeBonus::IDENTITY,
        roll_chance: true,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };
    assert!(plan_outputs(&host, &request, &state, &mut env).is_none());

    let mut env = FakeEnv::new();
    let request_without_definition = PlanRequest {
        definition: None,
        ..request
    };
    assert!(plan_outputs(&host, &request_without_definition, &state, &mut env).is_none());
}

#[test]
fn plan_outputs_item_outputs_scale_extra_and_roll_chance() {
    let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
    let mut definition = base_definition();
    definition.item_slots = vec![
        slot(ItemSlotRole::Output, 64, None),
        slot(ItemSlotRole::Output, 64, None),
    ];
    let input = MultiblockRecipeInput::default();
    let resolved = ResolvedIngredients::default();
    let output_slots = [0usize, 1usize];
    let output_items: [Option<ItemStack>; 2] = [None, None];
    let fluid_tanks: [FluidTankSnapshot; 0] = [];
    let resource_storages: [&dyn ResourceStorage; 0] = [];

    let base = |outputs: Vec<RecipeOutput>| new_recipe(Vec::new(), outputs);
    let base_recipe = base(vec![item_output("minecraft:iron_ingot", 2)]);

    // Sem bonus: whole 2, fracao 0 -> nem next_double nem extra.
    let mut env = FakeEnv::new().item_template(&host, "minecraft:iron_ingot", 2);
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &resource_storages,
    };
    let request = PlanRequest {
        recipe: &base_recipe,
        resolved: &resolved,
        input: &input,
        definition: Some(&definition),
        output_bonus: UpgradeBonus::IDENTITY,
        efficiency: UpgradeBonus::IDENTITY,
        roll_chance: true,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };
    let plan = plan_outputs(&host, &request, &state, &mut env).expect("plan");
    assert_eq!(plan.items[0].as_ref().map(ItemStack::count), Some(2));
    assert!(plan.items[1].is_none());
    assert_eq!(env.double_calls, 0);
    assert_eq!(env.item_template_calls, 1);

    // Bonus 1.25: base 2 -> 2.5, whole 2, fracao .5; double .25 < .5 -> extra +1.
    let mut env = FakeEnv::new()
        .item_template(&host, "minecraft:iron_ingot", 2)
        .with_events(Rc::new(RefCell::new(Vec::new())));
    env.doubles.push_back(0.25);
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &resource_storages,
    };
    let request = PlanRequest {
        output_bonus: UpgradeBonus::new(1.25, 0.0),
        ..request
    };
    let plan = plan_outputs(&host, &request, &state, &mut env).expect("plan extra");
    assert_eq!(plan.items[0].as_ref().map(ItemStack::count), Some(3));
    assert!(plan.items[1].is_none());
    assert_eq!(env.double_calls, 1);
    // template base + template extra (pilha fresca de 1).
    assert_eq!(env.item_template_calls, 2);

    // Extra negado pelo RNG: nao cria template extra.
    let mut env = FakeEnv::new().item_template(&host, "minecraft:iron_ingot", 2);
    env.doubles.push_back(0.75);
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &resource_storages,
    };
    let plan = plan_outputs(&host, &request, &state, &mut env).expect("plan no extra");
    assert_eq!(plan.items[0].as_ref().map(ItemStack::count), Some(2));
    assert_eq!(env.double_calls, 1);
    assert_eq!(env.item_template_calls, 1);

    // Chance: cada saida com chance < 1 consome next_float; saida pulada nao
    // consulta template nem consome RNG de scale.
    let mut chance_recipe = new_recipe(
        Vec::new(),
        vec![
            RecipeOutput::Item(ItemOutput {
                id: "minecraft:iron_ingot".to_string(),
                count: 1,
                components: None,
                chance: 0.5,
                copy_input_components: false,
            }),
            RecipeOutput::Item(ItemOutput {
                id: "minecraft:gold_ingot".to_string(),
                count: 1,
                components: None,
                chance: 0.5,
                copy_input_components: false,
            }),
        ],
    );
    chance_recipe.time = 100;
    let single_slot = [0usize];
    let one_item: [Option<ItemStack>; 1] = [None];
    let mut env = FakeEnv::new()
        .item_template(&host, "minecraft:iron_ingot", 1)
        .item_template(&host, "minecraft:gold_ingot", 1);
    env.floats.push_back(0.25);
    env.floats.push_back(0.75);
    let state = PlanOutputState {
        output_slots: &single_slot,
        output_items: &one_item,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &resource_storages,
    };
    let request = PlanRequest {
        recipe: &chance_recipe,
        resolved: &resolved,
        input: &input,
        definition: Some(&definition),
        output_bonus: UpgradeBonus::IDENTITY,
        efficiency: UpgradeBonus::IDENTITY,
        roll_chance: true,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };
    let plan = plan_outputs(&host, &request, &state, &mut env).expect("chance plan");
    assert_eq!(env.float_calls, 2);
    assert_eq!(env.item_template_calls, 1);
    assert_eq!(
        plan.items[0].as_ref().map(|stack| stack.item()),
        Some(item_key(&host, "minecraft:iron_ingot"))
    );
    assert_eq!(plan.items[0].as_ref().map(ItemStack::count), Some(1));

    // Template ausente falha o plano.
    let mut env = FakeEnv::new();
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &resource_storages,
    };
    let request = PlanRequest {
        recipe: &base_recipe,
        resolved: &resolved,
        input: &input,
        definition: Some(&definition),
        output_bonus: UpgradeBonus::IDENTITY,
        efficiency: UpgradeBonus::IDENTITY,
        roll_chance: true,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };
    assert!(plan_outputs(&host, &request, &state, &mut env).is_none());
}

#[test]
fn plan_outputs_copy_input_components_uses_first_matching_stack_and_merges() {
    let host = test_host(
        &["minecraft:iron_ingot", "minecraft:gold_ingot", "minecraft:stone"],
        &[],
    );
    let mut definition = base_definition();
    definition.item_slots = vec![slot(ItemSlotRole::Output, 64, None)];
    let output_slots = [0usize];
    let output_items: [Option<ItemStack>; 1] = [None];
    let fluid_tanks: [FluidTankSnapshot; 0] = [];
    let resource_storages: [&dyn ResourceStorage; 0] = [];

    let iron = item_key(&host, "minecraft:iron_ingot");
    let gold = item_key(&host, "minecraft:gold_ingot");
    let stone = item_key(&host, "minecraft:stone");
    let copy_output = RecipeOutput::Item(ItemOutput {
        id: "minecraft:stone".to_string(),
        count: 1,
        components: None,
        chance: 1.0,
        copy_input_components: true,
    });
    let recipe = new_recipe(vec![item_input("minecraft:iron_ingot", 1)], vec![copy_output]);
    let resolved = new_resolved(vec![resolved_item_keys(vec![iron])], Vec::new());

    // Stack anterior nao correspondente (ouro) e' ignorado; copia do primeiro
    // ferro, incluindo componentes e dano numerico.
    let non_matching = with_component(
        item_stack(&host, "minecraft:gold_ingot", 1),
        "minecraft:max_stack_size",
        Tag::Int(8),
    );
    let source = with_component(
        with_component(
            with_component(
                item_stack(&host, "minecraft:iron_ingot", 2),
                "minecraft:max_stack_size",
                Tag::Int(16),
            ),
            "minecraft:max_damage",
            Tag::Int(250),
        ),
        "minecraft:damage",
        Tag::Int(7),
    );
    let input = MultiblockRecipeInput::new(
        vec![Some(non_matching), None, Some(source)],
        Vec::new(),
        Vec::new(),
    );
    // Template com override proprio que precisa sobreviver ao merge.
    let template = with_component(
        item_stack(&host, "minecraft:stone", 1),
        "minecraft:enchantment_glint_override",
        Tag::Byte(1),
    );
    let mut env = FakeEnv::new();
    env.item_templates.insert("minecraft:stone".to_string(), template);
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &resource_storages,
    };
    let request = PlanRequest {
        recipe: &recipe,
        resolved: &resolved,
        input: &input,
        definition: Some(&definition),
        output_bonus: UpgradeBonus::IDENTITY,
        efficiency: UpgradeBonus::IDENTITY,
        roll_chance: true,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };
    let plan = plan_outputs(&host, &request, &state, &mut env).expect("copy plan");
    let output = plan.items[0].as_ref().expect("output stack");
    assert_eq!(output.item(), stone);
    assert_eq!(output.count(), 1);
    assert_eq!(output.damage_component(), Some(7));
    let patch = output
        .components()
        .expect("merged patch")
        .as_nbt();
    assert_eq!(
        patch.get(&"minecraft:max_stack_size".into()),
        Some(&Tag::Int(16))
    );
    assert_eq!(
        patch.get(&"minecraft:max_damage".into()),
        Some(&Tag::Int(250))
    );
    assert_eq!(
        patch.get(&"minecraft:enchantment_glint_override".into()),
        Some(&Tag::Byte(1))
    );
    assert_eq!(
        patch.get(&"minecraft:damage".into()),
        None,
        "dano numerico fica no campo do stack, nao no patch"
    );
    assert_eq!(env.item_template_calls, 1);

    // Dano sem outros componentes tambem e' copiado.
    let mut damage_only = item_stack(&host, "minecraft:iron_ingot", 1);
    damage_only.set_damage(9);
    let damage_input = MultiblockRecipeInput::new(
        vec![Some(damage_only)],
        Vec::new(),
        Vec::new(),
    );
    let mut env = FakeEnv::new().item_template(&host, "minecraft:stone", 1);
    let plan = plan_outputs(
        &host,
        &PlanRequest {
            input: &damage_input,
            ..request
        },
        &state,
        &mut env,
    )
    .expect("damage-only copy");
    assert_eq!(plan.items[0].as_ref().and_then(ItemStack::damage_component), Some(9));

    // Marcador de remocao (`!minecraft:damage`) tambem e' copiado e limpa o
    // dano do template.
    let mut removal_source = item_stack(&host, "minecraft:iron_ingot", 1);
    removal_source.clear_damage();
    let removal_input = MultiblockRecipeInput::new(
        vec![Some(removal_source)],
        Vec::new(),
        Vec::new(),
    );
    let mut damaged_template = item_stack(&host, "minecraft:stone", 1);
    damaged_template.set_damage(5);
    let mut env = FakeEnv::new();
    env.item_templates.insert("minecraft:stone".to_string(), damaged_template);
    let plan = plan_outputs(
        &host,
        &PlanRequest {
            input: &removal_input,
            ..request
        },
        &state,
        &mut env,
    )
    .expect("removal copy");
    let output = plan.items[0].as_ref().expect("output stack");
    assert_eq!(output.damage_component(), None);
    assert!(output.components().is_some_and(|components| components
        .as_nbt()
        .contains_key(&"!minecraft:damage".into())));

    // Nenhum stack de entrada corresponde ao primeiro ingrediente -> plano falha
    // antes de consultar o template.
    let mismatched_input = MultiblockRecipeInput::new(
        vec![Some(with_component(
            item_stack(&host, "minecraft:gold_ingot", 1),
            "minecraft:max_stack_size",
            Tag::Int(8),
        ))],
        Vec::new(),
        Vec::new(),
    );
    let mut env = FakeEnv::new().item_template(&host, "minecraft:stone", 1);
    assert!(plan_outputs(
        &host,
        &PlanRequest {
            input: &mismatched_input,
            ..request
        },
        &state,
        &mut env,
    )
    .is_none());
    assert_eq!(env.item_template_calls, 0);

    // Receita sem input de item com `copy_input_components` (defensivo: o
    // parser ja rejeita): primeiroItemInputStack retorna null.
    let energy_only = new_recipe(
        vec![RecipeIngredient::Energy(1)],
        vec![RecipeOutput::Item(ItemOutput {
            id: "minecraft:stone".to_string(),
            count: 1,
            components: None,
            chance: 1.0,
            copy_input_components: true,
        })],
    );
    let empty_resolved = ResolvedIngredients::default();
    let empty_input = MultiblockRecipeInput::default();
    let mut env = FakeEnv::new().item_template(&host, "minecraft:stone", 1);
    let energy_state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: Some(EnergySnapshot {
            amount: 100,
            capacity: 100,
        }),
        resource_storages: &resource_storages,
    };
    assert!(plan_outputs(
        &host,
        &PlanRequest {
            recipe: &energy_only,
            resolved: &empty_resolved,
            input: &empty_input,
            ..request
        },
        &energy_state,
        &mut env,
    )
    .is_none());
    assert_eq!(env.item_template_calls, 0);

    // Saida extra (bonus fracionario) tambem recebe os componentes copiados.
    let mut extra_definition = base_definition();
    extra_definition.item_slots = vec![
        slot(ItemSlotRole::Output, 1, None),
        slot(ItemSlotRole::Output, 1, None),
    ];
    let extra_slots = [0usize, 1usize];
    let extra_items: [Option<ItemStack>; 2] = [None, None];
    let extra_source = with_component(
        item_stack(&host, "minecraft:iron_ingot", 1),
        "minecraft:max_damage",
        Tag::Int(111),
    );
    let extra_input = MultiblockRecipeInput::new(
        vec![Some(extra_source)],
        Vec::new(),
        Vec::new(),
    );
    let extra_recipe = new_recipe(
        vec![item_input("minecraft:iron_ingot", 1)],
        vec![RecipeOutput::Item(ItemOutput {
            id: "minecraft:stone".to_string(),
            count: 1,
            components: None,
            chance: 1.0,
            copy_input_components: true,
        })],
    );
    let extra_resolved = new_resolved(vec![resolved_item_keys(vec![iron])], Vec::new());
    let mut env = FakeEnv::new().item_template(&host, "minecraft:stone", 1);
    env.doubles.push_back(0.1);
    let extra_state = PlanOutputState {
        output_slots: &extra_slots,
        output_items: &extra_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &resource_storages,
    };
    let plan = plan_outputs(
        &host,
        &PlanRequest {
            recipe: &extra_recipe,
            resolved: &extra_resolved,
            input: &extra_input,
            definition: Some(&extra_definition),
            output_bonus: UpgradeBonus::new(1.25, 0.0),
            efficiency: UpgradeBonus::IDENTITY,
            roll_chance: true,
            progress: 0,
            max_progress: 0,
            active_energy_total: 0,
        },
        &extra_state,
        &mut env,
    )
    .expect("extra copy plan");
    assert_eq!(env.double_calls, 1);
    assert_eq!(env.item_template_calls, 2);
    for slot_index in 0..2 {
        let output = plan.items[slot_index]
            .as_ref()
            .expect("base and extra stacks");
        assert_eq!(output.count(), 1);
        assert_eq!(
            output
                .components()
                .and_then(|components| components.as_nbt().get(&"minecraft:max_damage".into())),
            Some(&Tag::Int(111))
        );
    }
    // `gold` so foi resolvido para o host; sem uso direto aqui.
    let _ = gold;
}

#[test]
fn plan_outputs_fluid_inputs_subtracted_and_outputs_inserted() {
    let host = test_host(&[], &["minecraft:water", "minecraft:lava"]);
    let water_key = fluid_key(&host, "minecraft:water");
    let water = fluid_stack(&host, "minecraft:water", 80);
    let lava = fluid_stack(&host, "minecraft:lava", 50);

    let mut definition = base_definition();
    definition.fluid_tanks = vec![fluid_tank(100, None), fluid_tank(100, None)];

    let recipe = new_recipe(
        vec![fluid_input("minecraft:water", 30)],
        vec![fluid_output("minecraft:lava", 50)],
    );
    let resolved = new_resolved(Vec::new(), vec![resolved_fluid_keys(vec![water_key])]);
    let input = MultiblockRecipeInput::with_items_and_fluids(Vec::new(), vec![Some(water.clone())]);
    let output_slots: [usize; 0] = [];
    let output_items: [Option<ItemStack>; 0] = [];
    let fluid_tanks = [
        FluidTankSnapshot::from_stack(Some(&water)),
        FluidTankSnapshot::empty(),
    ];
    let resource_storages: [&dyn ResourceStorage; 0] = [];
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &resource_storages,
    };
    let mut env = FakeEnv::new().fluid_template(&host, "minecraft:lava", 50);
    let request = PlanRequest {
        recipe: &recipe,
        resolved: &resolved,
        input: &input,
        definition: Some(&definition),
        output_bonus: UpgradeBonus::IDENTITY,
        efficiency: UpgradeBonus::new(0.5, 0.0),
        roll_chance: true,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };
    let plan = plan_outputs(&host, &request, &state, &mut env).expect("fluid plan");
    // 30 * 0.5 = 15 consumidos do tanque 0; lava vai para o tanque 1.
    assert_eq!(plan.amounts, vec![65, 50]);
    assert_eq!(
        plan.resources,
        vec![
            Some(FluidResource::of(&water)),
            Some(FluidResource::of(&lava)),
        ]
    );
    assert_eq!(env.double_calls, 0);

    // Input insuficiente: matchFluidTanks devolve -1 e o plano falha.
    let short_input =
        MultiblockRecipeInput::with_items_and_fluids(Vec::new(), vec![Some(fluid_stack(
            &host,
            "minecraft:water",
            10,
        ))]);
    let request = PlanRequest {
        input: &short_input,
        ..request
    };
    assert!(plan_outputs(&host, &request, &state, &mut env).is_none());

    // Saida de fluido com bonus fracionario: extra de 1 unidade em copia trial.
    let mut extra_definition = base_definition();
    extra_definition.fluid_tanks = vec![fluid_tank(100, None)];
    let extra_recipe = new_recipe(Vec::new(), vec![fluid_output("minecraft:lava", 1)]);
    let empty_input = MultiblockRecipeInput::default();
    let empty_tanks = [FluidTankSnapshot::empty()];
    let extra_state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &empty_tanks,
        energy: None,
        resource_storages: &resource_storages,
    };
    let mut env = FakeEnv::new().fluid_template(&host, "minecraft:lava", 1);
    env.doubles.push_back(0.1);
    let request = PlanRequest {
        recipe: &extra_recipe,
        resolved: &new_resolved(Vec::new(), Vec::new()),
        input: &empty_input,
        definition: Some(&extra_definition),
        output_bonus: UpgradeBonus::new(1.5, 0.0),
        efficiency: UpgradeBonus::IDENTITY,
        roll_chance: true,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };
    let plan = plan_outputs(&host, &request, &extra_state, &mut env).expect("fluid extra");
    assert_eq!(plan.amounts, vec![2]);
    assert_eq!(env.double_calls, 1);
}

#[test]
fn plan_outputs_energy_reserves_remaining_and_applies_capacity() {
    let host = test_host(&[], &[]);
    let definition = base_definition();
    let recipe = new_recipe(
        vec![RecipeIngredient::Energy(400)],
        vec![energy_output(150)],
    );
    let resolved = ResolvedIngredients::default();
    let input = MultiblockRecipeInput::default();
    let output_slots: [usize; 0] = [];
    let output_items: [Option<ItemStack>; 0] = [];
    let fluid_tanks: [FluidTankSnapshot; 0] = [];
    let resource_storages: [&dyn ResourceStorage; 0] = [];
    let mut env = FakeEnv::new();

    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: Some(EnergySnapshot {
            amount: 300,
            capacity: 500,
        }),
        resource_storages: &resource_storages,
    };
    let request = PlanRequest {
        recipe: &recipe,
        resolved: &resolved,
        input: &input,
        definition: Some(&definition),
        output_bonus: UpgradeBonus::IDENTITY,
        efficiency: UpgradeBonus::IDENTITY,
        roll_chance: true,
        progress: 50,
        max_progress: 0,
        active_energy_total: 0,
    };
    let plan = plan_outputs(&host, &request, &state, &mut env).expect("energy plan");
    // remaining = 400 - 400*50/100 = 200; 300-200=100; +150=250.
    assert_eq!(plan.energy, 250);

    // Somar saida estoura a capacidade -> None (400 - 200 + 150 = 350 > 300).
    let state_full = PlanOutputState {
        energy: Some(EnergySnapshot {
            amount: 400,
            capacity: 300,
        }),
        ..state
    };
    assert!(plan_outputs(&host, &request, &state_full, &mut env).is_none());

    // Sem storage de energia, qualquer saida de energia falha.
    let no_storage = PlanOutputState {
        energy: None,
        ..state
    };
    assert!(plan_outputs(&host, &request, &no_storage, &mut env).is_none());

    // Ativa saturada em i32::MAX.
    let huge_output = new_recipe(
        vec![RecipeIngredient::Energy(400)],
        vec![energy_output(1_200_000_000)],
    );
    let huge_state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: Some(EnergySnapshot {
            amount: 1_000_000_000,
            capacity: 3_000_000_000,
        }),
        resource_storages: &resource_storages,
    };
    let request_huge = PlanRequest {
        recipe: &huge_output,
        progress: 100,
        ..request
    };
    let plan = plan_outputs(&host, &request_huge, &huge_state, &mut env).expect("huge energy");
    assert_eq!(plan.energy, i32::MAX);

    // active_energy_total/max_progress substituem recipe.energy/time.
    let no_energy_recipe = new_recipe(Vec::new(), vec![energy_output(30)]);
    let override_state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: Some(EnergySnapshot {
            amount: 120,
            capacity: 200,
        }),
        resource_storages: &resource_storages,
    };
    let request_override = PlanRequest {
        recipe: &no_energy_recipe,
        resolved: &resolved,
        input: &input,
        definition: Some(&definition),
        output_bonus: UpgradeBonus::IDENTITY,
        efficiency: UpgradeBonus::IDENTITY,
        roll_chance: true,
        progress: 5,
        max_progress: 10,
        active_energy_total: 100,
    };
    let plan = plan_outputs(&host, &request_override, &override_state, &mut env)
        .expect("active override");
    // remaining = 100 - 100*5/10 = 50; 120-50=70; +30=100.
    assert_eq!(plan.energy, 100);

    // Extra de energia: +1 se couber, silenciosamente ignorado se nao couber.
    let extra_recipe = new_recipe(Vec::new(), vec![energy_output(1)]);
    let mut extra_env = FakeEnv::new();
    extra_env.doubles.push_back(0.1);
    let extra_request = PlanRequest {
        recipe: &extra_recipe,
        resolved: &resolved,
        input: &input,
        definition: Some(&definition),
        output_bonus: UpgradeBonus::new(1.5, 0.0),
        efficiency: UpgradeBonus::IDENTITY,
        roll_chance: true,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };
    let fits = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: Some(EnergySnapshot {
            amount: 0,
            capacity: 2,
        }),
        resource_storages: &resource_storages,
    };
    let plan =
        plan_outputs(&host, &extra_request, &fits, &mut extra_env).expect("energy extra fits");
    assert_eq!(plan.energy, 2);

    let mut extra_env = FakeEnv::new();
    extra_env.doubles.push_back(0.1);
    let tight = PlanOutputState {
        energy: Some(EnergySnapshot {
            amount: 0,
            capacity: 1,
        }),
        ..fits
    };
    let plan =
        plan_outputs(&host, &extra_request, &tight, &mut extra_env).expect("energy extra tight");
    assert_eq!(plan.energy, 1);
}

#[test]
fn plan_outputs_resources_subtract_inputs_reserve_and_validate_tanks() {
    let host = test_host(&[], &[]);
    let definition = base_definition();
    let resolved = ResolvedIngredients::default();
    let output_slots: [usize; 0] = [];
    let output_items: [Option<ItemStack>; 0] = [];
    let fluid_tanks: [FluidTankSnapshot; 0] = [];

    let storage = FakeStorage::new(
        "chemical",
        vec![
            FakeTank::new("T1", 100).filled("h", 100),
            FakeTank::new("T2", 100),
        ],
    );
    let resource_storages: [&dyn ResourceStorage; 1] = [&storage];
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &resource_storages,
    };

    let recipe = new_recipe(
        vec![resource_input("chemical", "h", 40)],
        vec![
            resource_output("chemical", "o2", 30, ""),
            resource_output("chemical", "h", 10, "T2"),
        ],
    );
    let input = MultiblockRecipeInput::new(
        Vec::new(),
        Vec::new(),
        vec![StoredResource::new("chemical", "T1", "h", 100).unwrap()],
    );
    let mut env = FakeEnv::new();
    let request = PlanRequest {
        recipe: &recipe,
        resolved: &resolved,
        input: &input,
        definition: Some(&definition),
        output_bonus: UpgradeBonus::IDENTITY,
        efficiency: UpgradeBonus::IDENTITY,
        roll_chance: true,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };
    let plan = plan_outputs(&host, &request, &state, &mut env).expect("resource plan");
    assert_eq!(
        plan.planned_resources,
        vec![
            PlannedResource {
                kind: "chemical".to_string(),
                tank: "T1".to_string(),
                id: "o2".to_string(),
                amount: 30,
            },
            PlannedResource {
                kind: "chemical".to_string(),
                tank: "T2".to_string(),
                id: "h".to_string(),
                amount: 10,
            },
        ]
    );
    // O plano nao muta os storages reais.
    assert_eq!(storage.amount(0), 100);
    assert_eq!(storage.amount(1), 0);

    // Tank explicito inexistente, que nao aceita ou sem espaco -> None.
    let missing_tank = new_recipe(
        Vec::new(),
        vec![resource_output("chemical", "x", 10, "NOPE")],
    );
    let request_missing = PlanRequest {
        recipe: &missing_tank,
        input: &MultiblockRecipeInput::default(),
        ..request
    };
    assert!(plan_outputs(&host, &request_missing, &state, &mut env).is_none());

    let filtered_storage = FakeStorage::new(
        "chemical",
        vec![FakeTank::new("T1", 100).accepting("h")],
    );
    let filtered: [&dyn ResourceStorage; 1] = [&filtered_storage];
    let filtered_state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &filtered,
    };
    let rejected = new_recipe(
        Vec::new(),
        vec![resource_output("chemical", "o2", 10, "T1")],
    );
    let request_rejected = PlanRequest {
        recipe: &rejected,
        input: &MultiblockRecipeInput::default(),
        ..request
    };
    assert!(plan_outputs(&host, &request_rejected, &filtered_state, &mut env).is_none());

    let small_storage = FakeStorage::new(
        "chemical",
        vec![FakeTank::new("T1", 50).filled("h", 40)],
    );
    let small: [&dyn ResourceStorage; 1] = [&small_storage];
    let small_state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &small,
    };
    let too_much = new_recipe(
        Vec::new(),
        vec![resource_output("chemical", "x", 20, "")],
    );
    let request_too_much = PlanRequest {
        recipe: &too_much,
        input: &MultiblockRecipeInput::default(),
        ..request
    };
    assert!(plan_outputs(&host, &request_too_much, &small_state, &mut env).is_none());

    // Kind sem storage e input de recurso faltando -> None antes das saidas.
    let missing_kind = new_recipe(
        Vec::new(),
        vec![resource_output("gas", "x", 10, "")],
    );
    let request_missing_kind = PlanRequest {
        recipe: &missing_kind,
        input: &MultiblockRecipeInput::default(),
        ..request
    };
    assert!(plan_outputs(&host, &request_missing_kind, &state, &mut env).is_none());

    let missing_input = new_recipe(
        vec![resource_input("chemical", "h", 101)],
        Vec::new(),
    );
    let request_missing_input = PlanRequest {
        recipe: &missing_input,
        input: &input,
        ..request
    };
    assert!(plan_outputs(&host, &request_missing_input, &state, &mut env).is_none());

    // perResourceSpace: o espaco planejado e por id de recurso.
    let shared_storage = FakeStorage::new("chemical", vec![FakeTank::new("T1", 100)])
        .per_resource();
    let shared: [&dyn ResourceStorage; 1] = [&shared_storage];
    let shared_state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &shared,
    };
    let shared_fail = new_recipe(
        Vec::new(),
        vec![
            resource_output("chemical", "h", 60, ""),
            resource_output("chemical", "h", 50, ""),
        ],
    );
    let request_shared_fail = PlanRequest {
        recipe: &shared_fail,
        input: &MultiblockRecipeInput::default(),
        ..request
    };
    assert!(plan_outputs(&host, &request_shared_fail, &shared_state, &mut env).is_none());

    let shared_ok = new_recipe(
        Vec::new(),
        vec![
            resource_output("chemical", "h", 60, ""),
            resource_output("chemical", "h", 40, ""),
        ],
    );
    let request_shared_ok = PlanRequest {
        recipe: &shared_ok,
        input: &MultiblockRecipeInput::default(),
        ..request
    };
    let plan = plan_outputs(&host, &request_shared_ok, &shared_state, &mut env)
        .expect("shared per-resource space");
    assert_eq!(plan.planned_resources.len(), 2);
    assert_eq!(plan.planned_resources[0].amount, 60);
    assert_eq!(plan.planned_resources[1].amount, 40);

    // Extra de recurso: +1 quando sobra espaco; tank "" pula o T1 cheio e usa T2.
    let extra_recipe = new_recipe(
        Vec::new(),
        vec![resource_output("chemical", "h", 1, "")],
    );
    let mut extra_env = FakeEnv::new();
    extra_env.doubles.push_back(0.1);
    let extra_request = PlanRequest {
        recipe: &extra_recipe,
        input: &MultiblockRecipeInput::default(),
        output_bonus: UpgradeBonus::new(1.5, 0.0),
        ..request
    };
    let plan = plan_outputs(&host, &extra_request, &state, &mut extra_env)
        .expect("resource extra first accepting");
    assert_eq!(plan.planned_resources[0].amount, 2);
    assert_eq!(plan.planned_resources[0].tank, "T2");
    let mut extra_env = FakeEnv::new();
    extra_env.doubles.push_back(0.1);
    let extra_named = new_recipe(
        Vec::new(),
        vec![resource_output("chemical", "h", 1, "T2")],
    );
    let request_extra_named = PlanRequest {
        recipe: &extra_named,
        ..extra_request
    };
    let plan = plan_outputs(&host, &request_extra_named, &state, &mut extra_env)
        .expect("resource extra named");
    assert_eq!(plan.planned_resources[0].amount, 2);
    assert_eq!(plan.planned_resources[0].tank, "T2");

    // Sem espaco em nenhum tanque aceito: falha antes do RNG de extra.
    let full_storage =
        FakeStorage::new("chemical", vec![FakeTank::new("T1", 100).filled("h", 100)]);
    let full: [&dyn ResourceStorage; 1] = [&full_storage];
    let full_state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &full,
    };
    let mut extra_env = FakeEnv::new();
    extra_env.doubles.push_back(0.1);
    assert!(plan_outputs(&host, &extra_request, &full_state, &mut extra_env).is_none());
    assert_eq!(extra_env.double_calls, 1);
}

#[test]
fn plan_outputs_entity_outputs_respect_order_registry_and_extra() {
    let host = test_host(&[], &[]);
    let definition = base_definition();
    let resolved = ResolvedIngredients::default();
    let input = MultiblockRecipeInput::default();
    let output_slots: [usize; 0] = [];
    let output_items: [Option<ItemStack>; 0] = [];
    let fluid_tanks: [FluidTankSnapshot; 0] = [];
    let resource_storages: [&dyn ResourceStorage; 0] = [];
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &resource_storages,
    };

    let recipe = new_recipe(
        Vec::new(),
        vec![entity_output(
            EntityTypeSelector::Direct("minecraft:pig".to_string()),
            "",
            1,
        )],
    );
    let request = PlanRequest {
        recipe: &recipe,
        resolved: &resolved,
        input: &input,
        definition: Some(&definition),
        output_bonus: UpgradeBonus::IDENTITY,
        efficiency: UpgradeBonus::IDENTITY,
        roll_chance: true,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };

    let mut env = FakeEnv::new();
    env.spawn_pos = Some([1, 2, 3]);
    env.picks.push_back(Some("minecraft:pig".to_string()));
    let plan = plan_outputs(&host, &request, &state, &mut env).expect("entity plan");
    assert_eq!(
        plan.entities,
        vec![PlannedEntity {
            entity_type: "minecraft:pig".to_string(),
            spawn_pos: [1, 3, 3],
        }]
    );
    assert_eq!(env.pick_calls, 1);
    assert_eq!(env.spawn_pos_calls.get(), 1);
    assert_eq!(env.double_calls, 0);

    // Spawn invalido falha antes de registry/scale (sem consumir RNG).
    let mut env = FakeEnv::new();
    env.spawn_pos = None;
    assert!(plan_outputs(&host, &request, &state, &mut env).is_none());
    assert_eq!(env.spawn_pos_calls.get(), 1);
    assert_eq!(env.pick_calls, 0);
    assert_eq!(env.double_calls, 0);

    // Registro indisponivel falha antes de scale.
    let mut env = FakeEnv::new();
    env.registry_available = false;
    assert!(plan_outputs(&host, &request, &state, &mut env).is_none());
    assert_eq!(env.double_calls, 0);
    assert_eq!(env.pick_calls, 0);

    // Seletor sem tipo para uma unidade inteira falha.
    let mut env = FakeEnv::new();
    env.picks.push_back(None);
    assert!(plan_outputs(&host, &request, &state, &mut env).is_none());

    // Quantidade 2: dois picks na ordem.
    let two = new_recipe(
        Vec::new(),
        vec![entity_output(
            EntityTypeSelector::Direct("minecraft:pig".to_string()),
            "",
            2,
        )],
    );
    let request_two = PlanRequest {
        recipe: &two,
        ..request
    };
    let mut env = FakeEnv::new();
    env.picks.push_back(Some("minecraft:cow".to_string()));
    env.picks.push_back(Some("minecraft:sheep".to_string()));
    let plan = plan_outputs(&host, &request_two, &state, &mut env).expect("two entities");
    assert_eq!(plan.entities.len(), 2);
    assert_eq!(plan.entities[0].entity_type, "minecraft:cow");
    assert_eq!(plan.entities[1].entity_type, "minecraft:sheep");
    assert_eq!(env.pick_calls, 2);

    // Bonus fracionario com extra: um pick extra opcional; se falhar, mantem o whole.
    let request_extra = PlanRequest {
        output_bonus: UpgradeBonus::new(1.5, 0.0),
        ..request
    };
    let mut env = FakeEnv::new();
    env.doubles.push_back(0.1);
    env.picks.push_back(Some("minecraft:pig".to_string()));
    env.picks.push_back(Some("minecraft:cow".to_string()));
    let plan = plan_outputs(&host, &request_extra, &state, &mut env).expect("entity extra");
    assert_eq!(plan.entities.len(), 2);
    assert_eq!(env.double_calls, 1);
    assert_eq!(env.pick_calls, 2);

    let mut env = FakeEnv::new();
    env.doubles.push_back(0.1);
    env.picks.push_back(Some("minecraft:pig".to_string()));
    env.picks.push_back(None);
    let plan = plan_outputs(&host, &request_extra, &state, &mut env).expect("entity extra skip");
    assert_eq!(plan.entities.len(), 1);
    assert_eq!(env.pick_calls, 2);

    // Chance 0 pula a saida antes de resolver spawn/registry/scale.
    let never = new_recipe(
        Vec::new(),
        vec![RecipeOutput::Entity(EntityOutput {
            selector: EntityTypeSelector::Direct("minecraft:pig".to_string()),
            spawn: String::new(),
            count: 1,
            chance: 0.0,
        })],
    );
    let request_never = PlanRequest {
        recipe: &never,
        ..request
    };
    let mut env = FakeEnv::new();
    let plan = plan_outputs(&host, &request_never, &state, &mut env).expect("chance zero");
    assert!(plan.entities.is_empty());
    assert_eq!(env.spawn_pos_calls.get(), 0);
    assert_eq!(env.pick_calls, 0);
    assert_eq!(env.float_calls, 1);
}

#[test]
fn plan_outputs_preserves_order_and_merges_existing_item_fluid_energy() {
    let host = test_host(&["minecraft:iron_ingot"], &["minecraft:water"]);
    let water = fluid_stack(&host, "minecraft:water", 5);
    let mut definition = base_definition();
    definition.item_slots = vec![slot(ItemSlotRole::Output, 64, None)];
    definition.fluid_tanks = vec![fluid_tank(100, None)];

    let recipe = new_recipe(
        vec![RecipeIngredient::Energy(100)],
        vec![
            item_output("minecraft:iron_ingot", 3),
            fluid_output("minecraft:water", 5),
            energy_output(10),
        ],
    );
    let resolved = ResolvedIngredients::default();
    let input = MultiblockRecipeInput::default();
    let output_slots = [0usize];
    let output_items = [Some(item_stack(&host, "minecraft:iron_ingot", 5))];
    let fluid_tanks = [FluidTankSnapshot::new(Some(FluidResource::of(&water)), 10)];
    let resource_storages: [&dyn ResourceStorage; 0] = [];
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: Some(EnergySnapshot {
            amount: 200,
            capacity: 500,
        }),
        resource_storages: &resource_storages,
    };
    let mut env = FakeEnv::new()
        .item_template(&host, "minecraft:iron_ingot", 3)
        .fluid_template(&host, "minecraft:water", 5);
    let request = PlanRequest {
        recipe: &recipe,
        resolved: &resolved,
        input: &input,
        definition: Some(&definition),
        output_bonus: UpgradeBonus::IDENTITY,
        efficiency: UpgradeBonus::IDENTITY,
        roll_chance: true,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };
    let plan = plan_outputs(&host, &request, &state, &mut env).expect("mixed plan");
    assert_eq!(plan.items[0].as_ref().map(ItemStack::count), Some(8));
    assert_eq!(plan.amounts, vec![15]);
    // remaining = 100 - 0 = 100; 200 - 100 = 100; +10 = 110.
    assert_eq!(plan.energy, 110);
    assert_eq!(env.item_template_calls, 1);
    assert_eq!(env.fluid_template_calls, 1);
    assert_eq!(env.double_calls, 0);

    // Falha posterior (energia nao cabe) nao devolve plano parcial.
    let failing = new_recipe(
        vec![RecipeIngredient::Energy(100)],
        vec![
            item_output("minecraft:iron_ingot", 3),
            fluid_output("minecraft:water", 5),
            energy_output(1000),
        ],
    );
    let request_fail = PlanRequest {
        recipe: &failing,
        ..request
    };
    let mut env = FakeEnv::new()
        .item_template(&host, "minecraft:iron_ingot", 3)
        .fluid_template(&host, "minecraft:water", 5);
    assert!(plan_outputs(&host, &request_fail, &state, &mut env).is_none());
    assert_eq!(env.item_template_calls, 1);
    assert_eq!(env.fluid_template_calls, 1);
}

#[test]
fn can_complete_recipe_disables_chance_and_extra_rolls() {
    let host = test_host(&["minecraft:iron_ingot"], &[]);
    let mut definition = base_definition();
    definition.item_slots = vec![slot(ItemSlotRole::Output, 64, None)];
    let recipe = new_recipe(
        Vec::new(),
        vec![
            RecipeOutput::Item(ItemOutput {
                id: "minecraft:iron_ingot".to_string(),
                count: 2,
                components: None,
                chance: 0.5,
                copy_input_components: false,
            }),
            entity_output(
                EntityTypeSelector::Direct("minecraft:pig".to_string()),
                "",
                1,
            ),
        ],
    );
    let resolved = ResolvedIngredients::default();
    let input = MultiblockRecipeInput::default();
    let output_slots = [0usize];
    let output_items: [Option<ItemStack>; 1] = [None];
    let fluid_tanks: [FluidTankSnapshot; 0] = [];
    let resource_storages: [&dyn ResourceStorage; 0] = [];
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &resource_storages,
    };
    let request = PlanRequest {
        recipe: &recipe,
        resolved: &resolved,
        input: &input,
        definition: Some(&definition),
        output_bonus: UpgradeBonus::new(1.25, 0.0),
        efficiency: UpgradeBonus::IDENTITY,
        roll_chance: true,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };

    let mut env = FakeEnv::new()
        .item_template(&host, "minecraft:iron_ingot", 2);
    env.floats.push_back(0.99);
    env.doubles.push_back(0.99);
    env.picks.push_back(Some("minecraft:pig".to_string()));
    assert!(can_complete_recipe(&host, &request, &state, &mut env));
    assert_eq!(env.float_calls, 0);
    assert_eq!(env.double_calls, 0);
    assert_eq!(env.item_template_calls, 1);
    assert_eq!(env.pick_calls, 1);

    // Mesmo request com roll_chance=true consome chance/scale como o Java.
    let mut env = FakeEnv::new()
        .item_template(&host, "minecraft:iron_ingot", 2)
        .item_template(&host, "minecraft:iron_ingot", 2);
    env.floats.push_back(0.99);
    env.doubles.push_back(0.99);
    env.picks.push_back(Some("minecraft:pig".to_string()));
    let plan = plan_outputs(&host, &request, &state, &mut env).expect("rolled plan");
    assert_eq!(env.float_calls, 1);
    assert_eq!(env.item_template_calls, 0);
    assert_eq!(env.double_calls, 1);
    assert_eq!(env.pick_calls, 1);
    assert_eq!(plan.entities.len(), 1);
    assert!(plan.items[0].is_none());

    // Sem espaco no slot de saida, canCompleteRecipe devolve false.
    let mut tight = base_definition();
    tight.item_slots = vec![slot(ItemSlotRole::Output, 1, None)];
    let tight_request = PlanRequest {
        definition: Some(&tight),
        ..request
    };
    let mut env = FakeEnv::new()
        .item_template(&host, "minecraft:iron_ingot", 2);
    env.picks.push_back(Some("minecraft:pig".to_string()));
    assert!(!can_complete_recipe(&host, &tight_request, &state, &mut env));
}

// ---------------------------------------------------------------------------
// commitOutputPlan / completeRecipe / createRecipeInput
// ---------------------------------------------------------------------------

#[test]
fn commit_output_plan_applies_in_java_order_and_skips_missing_targets() {
    let host = test_host(&["minecraft:iron_ingot"], &["minecraft:water"]);
    let water = fluid_stack(&host, "minecraft:water", 1);
    let water_resource = FluidResource::of(&water);
    let events = Rc::new(RefCell::new(Vec::new()));

    let plan = OutputPlan {
        items: vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 3)),
            None,
        ],
        resources: vec![Some(water_resource.clone()), None],
        amounts: vec![10, 20],
        energy: 123,
        entities: vec![PlannedEntity {
            entity_type: "minecraft:pig".to_string(),
            spawn_pos: [7, 8, 9],
        }],
        planned_resources: vec![
            PlannedResource {
                kind: "chemical".to_string(),
                tank: "T1".to_string(),
                id: "h".to_string(),
                amount: 10,
            },
            PlannedResource {
                kind: "missing".to_string(),
                tank: "T1".to_string(),
                id: "h".to_string(),
                amount: 5,
            },
            PlannedResource {
                kind: "chemical".to_string(),
                tank: "NOPE".to_string(),
                id: "h".to_string(),
                amount: 5,
            },
            PlannedResource {
                kind: "chemical".to_string(),
                tank: "T1".to_string(),
                id: "h".to_string(),
                amount: 7,
            },
        ],
    };
    let output_slots = [2usize, 5];
    let mut inventory = FakeInventory::new(vec![None; 6]).with_events(events.clone());
    let mut fluid_storage = FakeFluidStorage::default().with_events(events.clone());
    let mut energy_storage = FakeEnergyStorage::default().with_events(events.clone());
    let mut storages = FakeStorageSet::new(vec![
        FakeStorage::new("chemical", vec![FakeTank::new("T1", 100)])
            .with_events(events.clone()),
    ]);
    let mut env = FakeEnv::new().with_events(events.clone());

    commit_output_plan(
        &plan,
        &output_slots,
        &mut inventory,
        Some(&mut fluid_storage),
        Some(&mut energy_storage),
        &mut storages,
        &mut env,
    );

    assert_eq!(
        *events.borrow(),
        vec![
            "item:2",
            "item:5",
            "fluid:0",
            "fluid:1",
            "energy",
            "insert:chemical:0",
            "insert:chemical:0",
            "spawn:minecraft:pig",
        ]
    );
    assert_eq!(
        inventory.slots[2].as_ref().map(ItemStack::count),
        Some(3)
    );
    assert!(inventory.slots[5].is_none());
    assert_eq!(
        fluid_storage.calls,
        vec![(0, Some(water_resource), 10), (1, None, 20)]
    );
    assert_eq!(energy_storage.value, Some(123));
    assert_eq!(energy_storage.calls, vec![123]);
    let chemical = storages.get("chemical").expect("chemical storage");
    assert_eq!(chemical.amount(0), 17);
    assert_eq!(chemical.resource_id(0), "h");
    assert_eq!(chemical.inserts.len(), 2);
    assert!(chemical.inserts.iter().all(|call| !call.3));
    assert_eq!(env.spawned, plan.entities);

    // Sem fluid/energy storage no commit: apenas itens/recursos/entidades.
    let events2 = Rc::new(RefCell::new(Vec::new()));
    let mut inventory = FakeInventory::new(vec![None; 6]).with_events(events2.clone());
    let mut storages = FakeStorageSet::new(vec![
        FakeStorage::new("chemical", vec![FakeTank::new("T1", 100)])
            .with_events(events2.clone()),
    ]);
    let mut env = FakeEnv::new().with_events(events2.clone());
    let mut simple_plan = plan.clone();
    simple_plan.planned_resources.clear();
    simple_plan.entities.clear();
    commit_output_plan(
        &simple_plan,
        &output_slots,
        &mut inventory,
        None,
        None,
        &mut storages,
        &mut env,
    );
    assert_eq!(*events2.borrow(), vec!["item:2", "item:5"]);
}

#[test]
fn complete_recipe_happy_path_consumes_commits_and_discards_in_order() {
    let host = test_host(
        &["minecraft:iron_ingot", "minecraft:gold_ingot"],
        &["minecraft:water", "minecraft:lava"],
    );
    let iron = item_key(&host, "minecraft:iron_ingot");
    let water = fluid_key(&host, "minecraft:water");
    let water_resource_stack = fluid_stack(&host, "minecraft:water", 1);
    let lava_resource_stack = fluid_stack(&host, "minecraft:lava", 1);

    let mut definition = base_definition();
    definition.item_slots = vec![
        slot(ItemSlotRole::Input, 64, None),
        slot(ItemSlotRole::Output, 64, None),
    ];
    definition.fluid_tanks = vec![fluid_tank(100, None), fluid_tank(100, None)];

    let recipe = new_recipe(
        vec![
            item_input("minecraft:iron_ingot", 5),
            fluid_input("minecraft:water", 30),
            RecipeIngredient::Energy(100),
            resource_input("chemical", "h", 40),
            entity_input(
                EntityTypeSelector::Direct("minecraft:zombie".to_string()),
                "",
                1,
            ),
        ],
        vec![
            item_output("minecraft:gold_ingot", 3),
            fluid_output("minecraft:lava", 20),
            energy_output(10),
            resource_output("chemical", "o2", 15, ""),
            entity_output(
                EntityTypeSelector::Direct("minecraft:pig".to_string()),
                "",
                1,
            ),
        ],
    );
    let resolved = new_resolved(
        vec![resolved_item_keys(vec![iron])],
        vec![resolved_fluid_keys(vec![water])],
    );

    let events = Rc::new(RefCell::new(Vec::new()));
    let input_slots = [0usize];
    let output_slots = [1usize];
    let output_items: [Option<ItemStack>; 1] = [None];
    let fluid_tanks = [
        FluidTankSnapshot::new(
            Some(FluidResource::of(&fluid_stack(&host, "minecraft:water", 1))),
            100,
        ),
        FluidTankSnapshot::empty(),
    ];
    let state_chemical = FakeStorage::new(
        "chemical",
        vec![
            FakeTank::new("T1", 100).filled("h", 60).accepting("h"),
            FakeTank::new("T2", 100).accepting("o2"),
        ],
    );
    let state_storages: [&dyn ResourceStorage; 1] = [&state_chemical];
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: Some(EnergySnapshot {
            amount: 500,
            capacity: 1000,
        }),
        resource_storages: &state_storages,
    };

    let request = CompleteRequest {
        recipe: &recipe,
        resolved: &resolved,
        definition: Some(&definition),
        input_slots: &input_slots,
        output_slots: &output_slots,
        output_bonus: UpgradeBonus::IDENTITY,
        efficiency: UpgradeBonus::IDENTITY,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };

    let mut inventory = FakeInventory::new(vec![
        Some(item_stack(&host, "minecraft:iron_ingot", 10)),
        None,
    ])
    .with_events(events.clone());
    let mut fluid_storage = FakeFluidStorage::default().with_events(events.clone());
    let mut energy_storage = FakeEnergyStorage::default().with_events(events.clone());
    let mut actual_storages = FakeStorageSet::new(vec![FakeStorage::new(
        "chemical",
        vec![
            FakeTank::new("T1", 100).filled("h", 60).accepting("h"),
            FakeTank::new("T2", 100).accepting("o2"),
        ],
    )
    .with_events(events.clone())]);
    let mut entities = FakeEntities::new(Some(vec!["zombie-1".to_string()]))
        .with_events(events.clone());
    let mut env = FakeEnv::new()
        .item_template(&host, "minecraft:gold_ingot", 3)
        .fluid_template(&host, "minecraft:lava", 20)
        .with_events(events.clone());
    env.spawn_pos = Some([2, 3, 4]);
    env.picks.push_back(Some("minecraft:pig".to_string()));

    let (completed, effects) = complete_recipe_with_effects(
        &host,
        &request,
        &state,
        &mut inventory,
        Some(&mut fluid_storage),
        Some(&mut energy_storage),
        &mut actual_storages,
        &mut entities,
        &mut env,
    );
    assert!(completed);
    assert_eq!(
        effects,
        ProcessingEffects {
            item_changed: true,
            fluid_changed: true,
            energy_changed: true,
            resource_changed: true,
        }
    );
    assert_eq!(
        *events.borrow(),
        vec![
            "item:0",
            "extract:chemical:0",
            "item:1",
            "fluid:0",
            "fluid:1",
            "energy",
            "insert:chemical:1",
            "spawn:minecraft:pig",
            "discard:zombie-1",
        ]
    );

    // Item consumido e saida inserida.
    assert_eq!(
        inventory.slots[0].as_ref().map(|stack| (stack.item(), stack.count())),
        Some((item_key(&host, "minecraft:iron_ingot"), 5))
    );
    assert_eq!(
        inventory.slots[1].as_ref().map(|stack| (stack.item(), stack.count())),
        Some((item_key(&host, "minecraft:gold_ingot"), 3))
    );

    let expected_water = FluidResource::of(&water_resource_stack);
    let expected_lava = FluidResource::of(&lava_resource_stack);
    assert_eq!(
        fluid_storage.calls,
        vec![
            (0, Some(expected_water), 70),
            (1, Some(expected_lava), 20),
        ]
    );
    assert_eq!(energy_storage.value, Some(410));

    // Recurso consumido (h 60 - 40) e produzido (o2 15 no tanque T2).
    let chemical = actual_storages.get("chemical").expect("chemical");
    assert_eq!(chemical.amount(0), 20);
    assert_eq!(chemical.resource_id(0), "h");
    assert_eq!(chemical.amount(1), 15);
    assert_eq!(chemical.resource_id(1), "o2");
    assert_eq!(
        actual_storages.storages[0].extracts,
        vec![(0, "h".to_string(), 40, false)]
    );

    assert_eq!(
        env.spawned,
        vec![PlannedEntity {
            entity_type: "minecraft:pig".to_string(),
            spawn_pos: [2, 4, 4],
        }]
    );
    assert_eq!(entities.calls, 1);
    assert_eq!(entities.discarded, vec!["zombie-1".to_string()]);
    assert_eq!(env.float_calls, 0);
    assert_eq!(env.double_calls, 0);
    assert_eq!(env.item_template_calls, 1);
    assert_eq!(env.fluid_template_calls, 1);
    assert_eq!(env.pick_calls, 1);
}

#[test]
fn complete_recipe_guards_server_and_missing_item_or_fluid_inputs() {
    let host = test_host(&["minecraft:iron_ingot"], &["minecraft:water"]);
    let iron = item_key(&host, "minecraft:iron_ingot");
    let water = fluid_key(&host, "minecraft:water");

    let mut definition = base_definition();
    definition.item_slots = vec![
        slot(ItemSlotRole::Input, 64, None),
        slot(ItemSlotRole::Output, 64, None),
    ];
    definition.fluid_tanks = vec![fluid_tank(100, None)];
    let input_slots = [0usize];
    let output_slots = [1usize];
    let output_items: [Option<ItemStack>; 1] = [None];
    let fluid_tanks: [FluidTankSnapshot; 0] = [];
    let state_storages: [&dyn ResourceStorage; 0] = [];
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &state_storages,
    };

    // Guarda de serverLevel: nao consome nada nem consulta entidades.
    let empty_recipe = new_recipe(Vec::new(), Vec::new());
    let empty_resolved = ResolvedIngredients::default();
    let request = CompleteRequest {
        recipe: &empty_recipe,
        resolved: &empty_resolved,
        definition: Some(&definition),
        input_slots: &input_slots,
        output_slots: &output_slots,
        output_bonus: UpgradeBonus::IDENTITY,
        efficiency: UpgradeBonus::IDENTITY,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };
    let mut inventory = FakeInventory::new(vec![
        Some(item_stack(&host, "minecraft:iron_ingot", 10)),
        None,
    ]);
    let mut storages = FakeStorageSet::new(Vec::new());
    let mut entities = FakeEntities::new(Some(Vec::new()));
    let mut env = FakeEnv::new();
    env.server_level = false;
    assert!(!complete_recipe(
        &host,
        &request,
        &state,
        &mut inventory,
        None,
        None,
        &mut storages,
        &mut entities,
        &mut env,
    ));
    assert_eq!(entities.calls, 0);
    assert_eq!(
        inventory.slots[0].as_ref().map(ItemStack::count),
        Some(10)
    );

    // Item insuficiente: falha antes de entidades/consumo.
    let item_recipe = new_recipe(
        vec![item_input("minecraft:iron_ingot", 5)],
        Vec::new(),
    );
    let item_resolved = new_resolved(vec![resolved_item_keys(vec![iron])], Vec::new());
    let request_item = CompleteRequest {
        recipe: &item_recipe,
        resolved: &item_resolved,
        ..request
    };
    let mut inventory = FakeInventory::new(vec![
        Some(item_stack(&host, "minecraft:iron_ingot", 3)),
        None,
    ]);
    let mut entities = FakeEntities::new(Some(Vec::new()));
    let mut env = FakeEnv::new();
    assert!(!complete_recipe(
        &host,
        &request_item,
        &state,
        &mut inventory,
        None,
        None,
        &mut storages,
        &mut entities,
        &mut env,
    ));
    assert_eq!(entities.calls, 0);
    assert_eq!(
        inventory.slots[0].as_ref().map(ItemStack::count),
        Some(3)
    );

    // Fluido insuficiente: matchFluidTanks devolve -1.
    let fluid_recipe = new_recipe(
        vec![fluid_input("minecraft:water", 30)],
        Vec::new(),
    );
    let fluid_resolved = new_resolved(Vec::new(), vec![resolved_fluid_keys(vec![water])]);
    let request_fluid = CompleteRequest {
        recipe: &fluid_recipe,
        resolved: &fluid_resolved,
        ..request
    };
    let empty_tanks = [FluidTankSnapshot::empty()];
    let fluid_state = PlanOutputState {
        fluid_tanks: &empty_tanks,
        ..state
    };
    let mut inventory = FakeInventory::new(vec![None, None]);
    let mut entities = FakeEntities::new(Some(Vec::new()));
    let mut env = FakeEnv::new();
    assert!(!complete_recipe(
        &host,
        &request_fluid,
        &fluid_state,
        &mut inventory,
        None,
        None,
        &mut storages,
        &mut entities,
        &mut env,
    ));
    assert_eq!(entities.calls, 0);
    assert!(inventory.slots.iter().all(Option::is_none));
}

#[test]
fn complete_recipe_requires_entities_and_resources_before_planning() {
    let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
    let iron = item_key(&host, "minecraft:iron_ingot");
    let mut definition = base_definition();
    definition.item_slots = vec![
        slot(ItemSlotRole::Input, 64, None),
        slot(ItemSlotRole::Output, 64, None),
    ];
    let input_slots = [0usize];
    let output_slots = [1usize];
    let output_items: [Option<ItemStack>; 1] = [None];
    let fluid_tanks: [FluidTankSnapshot; 0] = [];

    // Entidade indisponivel: false antes de consultar recursos.
    let entity_recipe = new_recipe(
        vec![
            item_input("minecraft:iron_ingot", 5),
            resource_input("chemical", "h", 10),
            entity_input(
                EntityTypeSelector::Direct("minecraft:zombie".to_string()),
                "",
                1,
            ),
        ],
        Vec::new(),
    );
    let entity_resolved = new_resolved(vec![resolved_item_keys(vec![iron])], Vec::new());
    let state_storage = FakeStorage::new(
        "chemical",
        vec![FakeTank::new("T1", 100).filled("h", 20)],
    );
    let state_storages: [&dyn ResourceStorage; 1] = [&state_storage];
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &state_storages,
    };
    let request = CompleteRequest {
        recipe: &entity_recipe,
        resolved: &entity_resolved,
        definition: Some(&definition),
        input_slots: &input_slots,
        output_slots: &output_slots,
        output_bonus: UpgradeBonus::IDENTITY,
        efficiency: UpgradeBonus::IDENTITY,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };
    let mut inventory = FakeInventory::new(vec![
        Some(item_stack(&host, "minecraft:iron_ingot", 10)),
        None,
    ]);
    let mut storages = FakeStorageSet::new(Vec::new());
    let mut entities = FakeEntities::new(None);
    let mut env = FakeEnv::new();
    assert!(!complete_recipe(
        &host,
        &request,
        &state,
        &mut inventory,
        None,
        None,
        &mut storages,
        &mut entities,
        &mut env,
    ));
    assert_eq!(entities.calls, 1);
    assert_eq!(
        inventory.slots[0].as_ref().map(ItemStack::count),
        Some(10)
    );
    assert!(storages.get("chemical").is_none());

    // Recurso faltando (inventario de estado vazio): false sem remover itens.
    let resource_recipe = new_recipe(
        vec![
            item_input("minecraft:iron_ingot", 5),
            resource_input("chemical", "h", 10),
        ],
        Vec::new(),
    );
    let empty_storage = FakeStorage::new("chemical", vec![FakeTank::new("T1", 100)]);
    let empty_storages: [&dyn ResourceStorage; 1] = [&empty_storage];
    let empty_state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &empty_storages,
    };
    let request_resource = CompleteRequest {
        recipe: &resource_recipe,
        resolved: &entity_resolved,
        ..request
    };
    let mut inventory = FakeInventory::new(vec![
        Some(item_stack(&host, "minecraft:iron_ingot", 10)),
        None,
    ]);
    let mut entities = FakeEntities::new(Some(Vec::new()));
    let mut env = FakeEnv::new();
    assert!(!complete_recipe(
        &host,
        &request_resource,
        &empty_state,
        &mut inventory,
        None,
        None,
        &mut storages,
        &mut entities,
        &mut env,
    ));
    assert_eq!(entities.calls, 1);
    assert_eq!(
        inventory.slots[0].as_ref().map(ItemStack::count),
        Some(10)
    );

    // Plano falha (saida nao cabe no slot limite 3): nada e consumido.
    let mut tight_definition = base_definition();
    tight_definition.item_slots = vec![
        slot(ItemSlotRole::Input, 64, None),
        slot(ItemSlotRole::Output, 3, None),
    ];
    let plan_recipe = new_recipe(
        vec![item_input("minecraft:iron_ingot", 5)],
        vec![item_output("minecraft:gold_ingot", 5)],
    );
    let plan_resolved = new_resolved(vec![resolved_item_keys(vec![iron])], Vec::new());
    let empty_storages: [&dyn ResourceStorage; 0] = [];
    let plan_state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &empty_storages,
    };
    let request_plan = CompleteRequest {
        recipe: &plan_recipe,
        resolved: &plan_resolved,
        definition: Some(&tight_definition),
        ..request
    };
    let mut inventory = FakeInventory::new(vec![
        Some(item_stack(&host, "minecraft:iron_ingot", 10)),
        None,
    ]);
    let mut entities = FakeEntities::new(Some(Vec::new()));
    let mut env = FakeEnv::new().item_template(&host, "minecraft:gold_ingot", 5);
    assert!(!complete_recipe(
        &host,
        &request_plan,
        &plan_state,
        &mut inventory,
        None,
        None,
        &mut storages,
        &mut entities,
        &mut env,
    ));
    assert_eq!(env.item_template_calls, 1);
    assert_eq!(entities.calls, 1);
    assert!(entities.discarded.is_empty());
    assert_eq!(
        inventory.slots[0].as_ref().map(ItemStack::count),
        Some(10)
    );
    assert!(inventory.slots[1].is_none());
}

#[test]
fn complete_recipe_partial_consumption_on_resource_failure_has_no_rollback() {
    let host = test_host(&["minecraft:iron_ingot", "minecraft:gold_ingot"], &[]);
    let iron = item_key(&host, "minecraft:iron_ingot");
    let mut definition = base_definition();
    definition.item_slots = vec![
        slot(ItemSlotRole::Input, 64, None),
        slot(ItemSlotRole::Output, 64, None),
    ];
    let recipe = new_recipe(
        vec![
            item_input("minecraft:iron_ingot", 2),
            resource_input("chemical", "h", 5),
            resource_input("gas", "g", 5),
        ],
        vec![item_output("minecraft:gold_ingot", 1)],
    );
    let resolved = new_resolved(vec![resolved_item_keys(vec![iron])], Vec::new());
    let input_slots = [0usize];
    let output_slots = [1usize];
    let output_items: [Option<ItemStack>; 1] = [None];
    let fluid_tanks: [FluidTankSnapshot; 0] = [];

    let state_chemical = FakeStorage::new(
        "chemical",
        vec![FakeTank::new("T1", 100).filled("h", 5)],
    );
    let state_gas = FakeStorage::new("gas", vec![FakeTank::new("G1", 100).filled("g", 5)]);
    let state_storages: [&dyn ResourceStorage; 2] = [&state_chemical, &state_gas];
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &state_storages,
    };
    let request = CompleteRequest {
        recipe: &recipe,
        resolved: &resolved,
        definition: Some(&definition),
        input_slots: &input_slots,
        output_slots: &output_slots,
        output_bonus: UpgradeBonus::IDENTITY,
        efficiency: UpgradeBonus::IDENTITY,
        progress: 0,
        max_progress: 0,
        active_energy_total: 0,
    };

    // Primeira extracao (chemical) funciona; a segunda (gas) devolve 0: o
    // metodo retorna false sem devolver o item nem a extracao ja feita.
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut inventory = FakeInventory::new(vec![
        Some(item_stack(&host, "minecraft:iron_ingot", 10)),
        None,
    ])
    .with_events(events.clone());
    let mut storages = FakeStorageSet::new(vec![
        FakeStorage::new(
            "chemical",
            vec![FakeTank::new("T1", 100).filled("h", 5)],
        )
        .with_events(events.clone()),
        FakeStorage::new("gas", vec![FakeTank::new("G1", 100).filled("g", 5)])
            .extract_blocked()
            .with_events(events.clone()),
    ]);
    let mut entities =
        FakeEntities::new(Some(vec!["zombie-1".to_string()])).with_events(events.clone());
    let mut env = FakeEnv::new()
        .item_template(&host, "minecraft:gold_ingot", 1)
        .with_events(events.clone());
    let (completed, effects) = complete_recipe_with_effects(
        &host,
        &request,
        &state,
        &mut inventory,
        None,
        None,
        &mut storages,
        &mut entities,
        &mut env,
    );
    assert!(!completed);
    // O item foi removido (callback) e o primeiro recurso extraido (callback);
    // o segundo bloqueado nao notifica.
    assert_eq!(
        effects,
        ProcessingEffects {
            item_changed: true,
            fluid_changed: false,
            energy_changed: false,
            resource_changed: true,
        }
    );
    assert!(effects.changed());
    assert_eq!(
        *events.borrow(),
        vec!["item:0", "extract:chemical:0", "extract:gas:0"]
    );
    assert_eq!(
        inventory.slots[0].as_ref().map(ItemStack::count),
        Some(8)
    );
    assert!(inventory.slots[1].is_none());
    assert_eq!(storages.get("chemical").expect("chemical").amount(0), 0);
    assert_eq!(storages.get("gas").expect("gas").amount(0), 5);
    assert!(env.spawned.is_empty());
    assert!(entities.discarded.is_empty());
    assert_eq!(entities.calls, 1);

    // Storage mutavel ausente na segunda alocacao: mesmo consumo parcial.
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut inventory = FakeInventory::new(vec![
        Some(item_stack(&host, "minecraft:iron_ingot", 10)),
        None,
    ])
    .with_events(events.clone());
    let mut storages = FakeStorageSet::new(vec![FakeStorage::new(
        "chemical",
        vec![FakeTank::new("T1", 100).filled("h", 5)],
    )
    .with_events(events.clone())]);
    let mut entities =
        FakeEntities::new(Some(vec!["zombie-1".to_string()])).with_events(events.clone());
    let mut env = FakeEnv::new()
        .item_template(&host, "minecraft:gold_ingot", 1)
        .with_events(events.clone());
    assert!(!complete_recipe(
        &host,
        &request,
        &state,
        &mut inventory,
        None,
        None,
        &mut storages,
        &mut entities,
        &mut env,
    ));
    assert_eq!(*events.borrow(), vec!["item:0", "extract:chemical:0"]);
    assert_eq!(
        inventory.slots[0].as_ref().map(ItemStack::count),
        Some(8)
    );
    assert!(inventory.slots[1].is_none());
    assert_eq!(storages.get("chemical").expect("chemical").amount(0), 0);
    assert!(env.spawned.is_empty());
    assert!(entities.discarded.is_empty());

    // Extracao devolve menos que o pedido (limite 2 de 5): muta o que extraiu
    // e falha sem rollback.
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut inventory = FakeInventory::new(vec![
        Some(item_stack(&host, "minecraft:iron_ingot", 10)),
        None,
    ])
    .with_events(events.clone());
    let mut storages = FakeStorageSet::new(vec![
        FakeStorage::new(
            "chemical",
            vec![FakeTank::new("T1", 100).filled("h", 5)],
        )
        .with_events(events.clone()),
        FakeStorage::new("gas", vec![FakeTank::new("G1", 100).filled("g", 5)])
            .extract_limit(2)
            .with_events(events.clone()),
    ]);
    let mut entities =
        FakeEntities::new(Some(vec!["zombie-1".to_string()])).with_events(events.clone());
    let mut env = FakeEnv::new()
        .item_template(&host, "minecraft:gold_ingot", 1)
        .with_events(events.clone());
    let (completed, effects) = complete_recipe_with_effects(
        &host,
        &request,
        &state,
        &mut inventory,
        None,
        None,
        &mut storages,
        &mut entities,
        &mut env,
    );
    assert!(!completed);
    assert_eq!(
        effects,
        ProcessingEffects {
            item_changed: true,
            fluid_changed: false,
            energy_changed: false,
            resource_changed: true,
        }
    );
    assert_eq!(
        *events.borrow(),
        vec!["item:0", "extract:chemical:0", "extract:gas:0"]
    );
    assert_eq!(
        inventory.slots[0].as_ref().map(ItemStack::count),
        Some(8)
    );
    assert_eq!(storages.get("chemical").expect("chemical").amount(0), 0);
    assert_eq!(storages.get("gas").expect("gas").amount(0), 3);
    assert!(inventory.slots[1].is_none());
    assert!(env.spawned.is_empty());
    assert!(entities.discarded.is_empty());

    // Nenhum callback disparado (inventario silencioso e primeira extracao
    // bloqueada): falha parcial sem efeitos observaveis.
    let mut inventory = FakeInventory::new(vec![
        Some(item_stack(&host, "minecraft:iron_ingot", 10)),
        None,
    ])
    .silent();
    let mut storages = FakeStorageSet::new(vec![
        FakeStorage::new(
            "chemical",
            vec![FakeTank::new("T1", 100).filled("h", 5)],
        )
        .extract_blocked(),
        FakeStorage::new("gas", vec![FakeTank::new("G1", 100).filled("g", 5)]),
    ]);
    let mut entities = FakeEntities::new(Some(vec!["zombie-1".to_string()]));
    let mut env = FakeEnv::new().item_template(&host, "minecraft:gold_ingot", 1);
    let (completed, effects) = complete_recipe_with_effects(
        &host,
        &request,
        &state,
        &mut inventory,
        None,
        None,
        &mut storages,
        &mut entities,
        &mut env,
    );
    assert!(!completed);
    assert!(!effects.changed());
    assert_eq!(
        inventory.slots[0].as_ref().map(ItemStack::count),
        Some(8)
    );
    assert_eq!(storages.get("chemical").expect("chemical").amount(0), 5);
    assert_eq!(storages.get("gas").expect("gas").amount(0), 5);
}

#[test]
fn commit_output_plan_with_effects_tracks_each_storage_callback() {
    let host = test_host(&["minecraft:gold_ingot"], &["minecraft:water"]);
    let water = FluidResource::of(&fluid_stack(&host, "minecraft:water", 1));
    let plan = OutputPlan {
        items: vec![Some(item_stack(&host, "minecraft:gold_ingot", 1))],
        resources: vec![Some(water.clone())],
        amounts: vec![10],
        energy: 50,
        entities: Vec::new(),
        planned_resources: vec![PlannedResource {
            kind: "chemical".to_string(),
            tank: "T1".to_string(),
            id: "h".to_string(),
            amount: 5,
        }],
    };
    let output_slots = [0usize];

    type Run = fn(
        &OutputPlan,
        &[usize],
        bool,
        bool,
        bool,
        i64,
    ) -> ProcessingEffects;
    let run: Run = |plan, slots, item_on, fluid_on, energy_on, capacity| {
        let mut inventory = FakeInventory::new(vec![None]);
        if !item_on {
            inventory = inventory.silent();
        }
        let mut fluids = FakeFluidStorage::default();
        if !fluid_on {
            fluids = fluids.silent();
        }
        let mut energy = FakeEnergyStorage::default();
        if !energy_on {
            energy = energy.silent();
        }
        let mut storages = FakeStorageSet::new(vec![FakeStorage::new(
            "chemical",
            vec![FakeTank::new("T1", capacity).accepting("h")],
        )]);
        let mut env = FakeEnv::new();
        let mut effects = ProcessingEffects::default();
        commit_output_plan_with_effects(
            plan,
            slots,
            &mut inventory,
            Some(&mut fluids),
            Some(&mut energy),
            &mut storages,
            &mut env,
            &mut effects,
        );
        effects
    };

    // Todos os callbacks disparados.
    assert_eq!(
        run(&plan, &output_slots, true, true, true, 100),
        ProcessingEffects {
            item_changed: true,
            fluid_changed: true,
            energy_changed: true,
            resource_changed: true,
        }
    );
    // Nenhum callback: itens/fluido/energia silenciosos e tanque sem espaco.
    let none = run(&plan, &output_slots, false, false, false, 0);
    assert_eq!(none, ProcessingEffects::default());
    assert!(!none.changed());
    // Cada campo isolado.
    assert_eq!(
        run(&plan, &output_slots, true, false, false, 0).item_changed,
        true
    );
    assert_eq!(
        run(&plan, &output_slots, false, true, false, 0).fluid_changed,
        true
    );
    assert_eq!(
        run(&plan, &output_slots, false, false, true, 0).energy_changed,
        true
    );
    assert_eq!(
        run(&plan, &output_slots, false, false, false, 100).resource_changed,
        true
    );
    // Isolamento exato: apenas o campo esperado ligado.
    assert_eq!(
        run(&plan, &output_slots, true, false, false, 0),
        ProcessingEffects {
            item_changed: true,
            ..Default::default()
        }
    );
    assert_eq!(
        run(&plan, &output_slots, false, true, false, 0),
        ProcessingEffects {
            fluid_changed: true,
            ..Default::default()
        }
    );
    assert_eq!(
        run(&plan, &output_slots, false, false, true, 0),
        ProcessingEffects {
            energy_changed: true,
            ..Default::default()
        }
    );
    assert_eq!(
        run(&plan, &output_slots, false, false, false, 100),
        ProcessingEffects {
            resource_changed: true,
            ..Default::default()
        }
    );
}

#[test]
fn recipe_input_from_state_orders_items_fluids_and_concatenates_resources() {
    let host = test_host(
        &["minecraft:iron_ingot", "minecraft:gold_ingot"],
        &["minecraft:water", "minecraft:lava"],
    );
    let inventory = FakeInventory::new(vec![
        Some(item_stack(&host, "minecraft:iron_ingot", 4)),
        None,
        Some(item_stack(&host, "minecraft:gold_ingot", 2)),
    ]);
    let input_slots = [0usize, 2, 1];
    let water_resource = FluidResource::of(&fluid_stack(&host, "minecraft:water", 1));
    let lava_resource = FluidResource::of(&fluid_stack(&host, "minecraft:lava", 1));
    let fluid_tanks = [
        FluidTankSnapshot::new(Some(water_resource.clone()), 0),
        FluidTankSnapshot::new(Some(water_resource), 50),
        FluidTankSnapshot::new(None, 10),
        FluidTankSnapshot::new(Some(lava_resource), 20),
    ];
    let chemical = FakeStorage::new(
        "chemical",
        vec![
            FakeTank::new("T1", 100).filled("h", 30),
            FakeTank::new("T2", 100),
        ],
    );
    let gas = FakeStorage::new("gas", vec![FakeTank::new("G1", 100).filled("o2", 5)]);
    let resource_storages: [&dyn ResourceStorage; 2] = [&chemical, &gas];
    let output_slots: [usize; 0] = [];
    let output_items: [Option<ItemStack>; 0] = [];
    let state = PlanOutputState {
        output_slots: &output_slots,
        output_items: &output_items,
        fluid_tanks: &fluid_tanks,
        energy: None,
        resource_storages: &resource_storages,
    };

    let input = recipe_input_from_state(&inventory, &input_slots, &state);
    assert_eq!(input.items.len(), 3);
    assert_eq!(
        input.items[0].as_ref().map(|stack| (stack.item(), stack.count())),
        Some((item_key(&host, "minecraft:iron_ingot"), 4))
    );
    assert_eq!(
        input.items[1].as_ref().map(|stack| (stack.item(), stack.count())),
        Some((item_key(&host, "minecraft:gold_ingot"), 2))
    );
    assert!(input.items[2].is_none());

    assert_eq!(input.fluids.len(), 4);
    assert!(input.fluids[0].is_none());
    assert_eq!(
        input.fluids[1]
            .as_ref()
            .map(|stack| (stack.key(), stack.amount)),
        Some((Some(fluid_key(&host, "minecraft:water")), 50))
    );
    assert!(input.fluids[2].is_none());
    assert_eq!(
        input.fluids[3]
            .as_ref()
            .map(|stack| (stack.key(), stack.amount)),
        Some((Some(fluid_key(&host, "minecraft:lava")), 20))
    );

    let mut expected_resources = chemical.snapshot();
    expected_resources.extend(gas.snapshot());
    assert_eq!(input.resources, expected_resources);
    assert_eq!(input.resources.len(), 3);
    assert_eq!(input.resources[0].tank, "T1");
    assert_eq!(input.resources[0].id, "h");
    assert_eq!(input.resources[0].amount, 30);
    assert_eq!(input.resources[1].tank, "T2");
    assert_eq!(input.resources[1].id, "");
    assert_eq!(input.resources[1].amount, 0);
    assert_eq!(input.resources[2].kind, "gas");
    assert_eq!(input.resources[2].id, "o2");
}

// ---------------------------------------------------------------------------
// Volume, spawn e seletores de entidade
// ---------------------------------------------------------------------------

#[test]
fn multiblock_volume_and_bounds_follow_formed_members_and_nbt() {
    assert!(multiblock_volume(false, [0, 0, 0], &[[1, 1, 1]]).is_none());
    assert!(multiblock_bounds(false, [0, 0, 0], &[[1, 1, 1]]).is_none());

    let volume = multiblock_volume(
        true,
        [5, 5, 5],
        &[[3, 6, 7], [5, 2, 4]],
    )
    .expect("volume");
    assert_eq!(
        volume,
        Aabb::new([3.0, 2.0, 4.0], [6.0, 7.0, 8.0])
    );
    let bounds = multiblock_bounds(true, [5, 5, 5], &[[3, 6, 7], [5, 2, 4]])
        .expect("bounds");
    assert_eq!(bounds, Aabb::new([2.0, 1.0, 3.0], [7.0, 8.0, 9.0]));
    assert_eq!(
        volume.inflate(1.0),
        Aabb::new([2.0, 1.0, 3.0], [7.0, 8.0, 9.0])
    );

    // Sem membros: so o controlador, max + 1.
    let single = multiblock_volume(true, [1, 2, 3], &[]).expect("single");
    assert_eq!(single, Aabb::new([1.0, 2.0, 3.0], [2.0, 3.0, 4.0]));

    // NBT do controlador: Formed + Members.
    let mut nbt = Compound::new();
    assert!(crate::state::set_formed(&mut nbt, true));
    assert!(crate::state::set_members(&mut nbt, &[[0, 1, 2], [2, 3, 4]]));
    let from_state = multiblock_volume_from_state(&nbt, [1, 1, 1]).expect("from state");
    assert_eq!(
        from_state,
        Aabb::new([0.0, 1.0, 1.0], [3.0, 4.0, 5.0])
    );
    crate::state::set_formed(&mut nbt, false);
    assert!(multiblock_volume_from_state(&nbt, [1, 1, 1]).is_none());
    let empty = Compound::new();
    assert!(multiblock_volume_from_state(&empty, [0, 0, 0]).is_none());
}

fn mark_floor(world: &mut FakeSpawnWorld, pos: [i32; 3]) {
    world.solid.insert(pos);
    world
        .replaceable
        .insert([pos[0], pos[1] + 1, pos[2]]);
    world
        .replaceable
        .insert([pos[0], pos[1] + 2, pos[2]]);
}

#[test]
fn can_spawn_entity_at_checks_floor_and_two_replaceable_blocks() {
    let floor = [0, 10, 0];
    let valid = FakeSpawnWorld::default()
        .solid(floor)
        .replaceable([0, 11, 0])
        .replaceable([0, 12, 0]);
    assert!(can_spawn_entity_at(&valid, floor));

    let air_floor = FakeSpawnWorld::default()
        .air(floor)
        .replaceable([0, 11, 0])
        .replaceable([0, 12, 0]);
    assert!(!can_spawn_entity_at(&air_floor, floor));

    let unknown_floor = FakeSpawnWorld::default()
        .replaceable([0, 11, 0])
        .replaceable([0, 12, 0]);
    assert!(!can_spawn_entity_at(&unknown_floor, floor));

    let missing_headroom = FakeSpawnWorld::default()
        .solid(floor)
        .replaceable([0, 11, 0]);
    assert!(!can_spawn_entity_at(&missing_headroom, floor));

    let blocked_first = FakeSpawnWorld::default()
        .solid(floor)
        .non_replaceable([0, 11, 0])
        .replaceable([0, 12, 0]);
    assert!(!can_spawn_entity_at(&blocked_first, floor));

    let blocked_second = FakeSpawnWorld::default()
        .solid(floor)
        .replaceable([0, 11, 0])
        .non_replaceable([0, 12, 0]);
    assert!(!can_spawn_entity_at(&blocked_second, floor));

    let unknown_headroom = FakeSpawnWorld::default().solid(floor);
    assert!(!can_spawn_entity_at(&unknown_headroom, floor));
}

#[test]
fn find_entity_spawn_floor_scans_y_then_x_then_z() {
    let mut world = FakeSpawnWorld::default();
    mark_floor(&mut world, [1, 10, 0]);
    mark_floor(&mut world, [0, 10, 1]);
    mark_floor(&mut world, [0, 9, 0]);
    let found = find_entity_spawn_floor(&world, [0, 8, 0], [1, 10, 1], 10);
    // y=10, x=0, z=1 vem antes de x=1, z=0.
    assert_eq!(found, Some([0, 10, 1]));

    let empty = FakeSpawnWorld::default();
    assert_eq!(
        find_entity_spawn_floor(&empty, [0, 8, 0], [1, 10, 1], 10),
        None
    );
    assert_eq!(
        find_entity_spawn_floor(&empty, [0, 8, 0], [1, 10, 1], 7),
        None
    );

    // Chegando em i32::MIN sem achar piso, o laco termina sem overflow.
    assert_eq!(
        find_entity_spawn_floor(&empty, [0, i32::MIN, 0], [0, i32::MIN, 0], i32::MIN),
        None
    );
    let mut min_world = FakeSpawnWorld::default();
    mark_floor(&mut min_world, [0, i32::MIN, 0]);
    assert_eq!(
        find_entity_spawn_floor(
            &min_world,
            [0, i32::MIN, 0],
            [0, i32::MIN, 0],
            i32::MIN
        ),
        Some([0, i32::MIN, 0])
    );
}

#[test]
fn default_entity_spawn_pos_tries_max_y_minus_two_then_max_y() {
    let volume = Aabb::new([0.0, 0.0, 0.0], [4.0, 5.0, 4.0]);

    // Piso valido so na camada mais alta: primeira tentativa (maxY-2) falha e
    // a segunda (maxY = 4) acha [0, 4, 0].
    let mut top_only = FakeSpawnWorld::default();
    mark_floor(&mut top_only, [0, 4, 0]);
    assert_eq!(
        default_entity_spawn_pos(true, Some(volume), &top_only),
        Some([0, 4, 0])
    );

    // Piso valido em maxY-2: tem prioridade sobre a camada de cima.
    let mut inner = FakeSpawnWorld::default();
    mark_floor(&mut inner, [0, 2, 0]);
    assert_eq!(
        default_entity_spawn_pos(true, Some(volume), &inner),
        Some([0, 2, 0])
    );

    assert_eq!(default_entity_spawn_pos(false, Some(volume), &inner), None);
    assert_eq!(default_entity_spawn_pos(true, None, &inner), None);
}

#[test]
fn resolve_spawn_pos_prefers_selector_and_falls_back_when_spawn_empty() {
    let output = EntityOutput {
        selector: EntityTypeSelector::Direct("minecraft:pig".to_string()),
        spawn: "S".to_string(),
        count: 1,
        chance: 1.0,
    };
    assert_eq!(
        resolve_spawn_pos(&output, Some([1, 2, 3]), || panic!("default nao deve rodar")),
        Some([1, 2, 3])
    );
    let called = Cell::new(false);
    assert_eq!(
        resolve_spawn_pos(&output, None, || {
            called.set(true);
            Some([9, 9, 9])
        }),
        None
    );
    assert!(!called.get());

    let default_output = EntityOutput {
        spawn: String::new(),
        ..output
    };
    assert_eq!(
        resolve_spawn_pos(&default_output, None, || Some([9, 9, 9])),
        Some([9, 9, 9])
    );
    assert_eq!(resolve_spawn_pos(&default_output, None, || None), None);
}

#[test]
fn resolve_selector_pos_walks_cells_with_rotation_and_guards() {
    let mut definition = base_definition();
    definition.pattern.cells = vec![
        pattern_cell(0, 0, 0, 'A'),
        pattern_cell(1, 0, 2, 'S'),
        pattern_cell(2, 1, 0, 'S'),
    ];
    let snapshot = RegistrySnapshot::default();

    // Sem rotacao: A em [10,20,30], depois S em [11,20,32].
    let world = FakeSelectorWorld::matching('S', [11, 20, 32]);
    let found = resolve_selector_pos(
        "S",
        Some(&definition),
        true,
        true,
        [10, 20, 30],
        StructureRotation::None,
        &snapshot,
        &world,
    );
    assert_eq!(found, Some([11, 20, 32]));
    let calls = world.calls.borrow();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0], ('A', [10, 20, 30], StructureRotation::None));
    assert_eq!(calls[1], ('S', [11, 20, 32], StructureRotation::None));
    drop(calls);

    // Clockwise90: (x,y,z) -> (-z, y, x).
    // S1 (1,0,2) -> [8,20,31]; S2 (2,1,0) -> [10,21,32].
    let world = FakeSelectorWorld::matching('S', [10, 21, 32]);
    let found = resolve_selector_pos(
        "S",
        Some(&definition),
        true,
        true,
        [10, 20, 30],
        StructureRotation::Clockwise90,
        &snapshot,
        &world,
    );
    assert_eq!(found, Some([10, 21, 32]));
    let calls = world.calls.borrow();
    assert_eq!(calls.len(), 3);
    assert_eq!(
        calls[0],
        ('A', [10, 20, 30], StructureRotation::Clockwise90)
    );
    assert_eq!(
        calls[1],
        ('S', [8, 20, 31], StructureRotation::Clockwise90)
    );
    assert_eq!(
        calls[2],
        ('S', [10, 21, 32], StructureRotation::Clockwise90)
    );
    drop(calls);

    // Guardas: sem definicao, nao formado, sem level ou spawn invalido.
    let world = FakeSelectorWorld::never();
    assert!(resolve_selector_pos(
        "S",
        None,
        true,
        true,
        [0, 0, 0],
        StructureRotation::None,
        &snapshot,
        &world
    )
    .is_none());
    assert!(resolve_selector_pos(
        "S",
        Some(&definition),
        false,
        true,
        [0, 0, 0],
        StructureRotation::None,
        &snapshot,
        &world
    )
    .is_none());
    assert!(resolve_selector_pos(
        "S",
        Some(&definition),
        true,
        false,
        [0, 0, 0],
        StructureRotation::None,
        &snapshot,
        &world
    )
    .is_none());
    for spawn in ["", " ", "minecraft:stone"] {
        assert!(resolve_selector_pos(
            spawn,
            Some(&definition),
            true,
            true,
            [0, 0, 0],
            StructureRotation::None,
            &snapshot,
            &world
        )
        .is_none());
    }
    assert!(world.calls.borrow().is_empty());

    // Tag parseia como matcher sem depender do snapshot e percorre as celulas.
    assert!(resolve_selector_pos(
        "#minecraft:stones",
        Some(&definition),
        true,
        true,
        [0, 0, 0],
        StructureRotation::None,
        &snapshot,
        &world
    )
    .is_none());
    assert_eq!(world.calls.borrow().len(), 3);

    // Bloco presente no snapshot parseia como matcher; sem match devolve None.
    let mut snapshot = RegistrySnapshot::default();
    snapshot.blocks.insert("minecraft:stone".to_string());
    let world = FakeSelectorWorld::never();
    assert!(resolve_selector_pos(
        "minecraft:stone",
        Some(&definition),
        true,
        true,
        [0, 0, 0],
        StructureRotation::None,
        &snapshot,
        &world
    )
    .is_none());
    assert_eq!(world.calls.borrow().len(), 3);
}

#[test]
fn entity_input_area_and_spawn_helpers_use_selector_or_volume() {
    let host = test_host(&[], &[]);
    let mut definition = base_definition();
    definition.pattern.cells = vec![pattern_cell(1, 2, 3, 'S')];
    let members = [[11, 21, 31]];
    let level = host.level("minecraft:overworld").expect("fake level");
    let context = EntityWorldContext {
        host: &host,
        level: Some(level),
        definition: Some(&definition),
        formed: true,
        controller_pos: [10, 20, 30],
        origin: [10, 20, 30],
        rotation: StructureRotation::None,
        members: &members,
    };

    // Spawn "S" resolve o unico simbolo S do pattern em [11, 22, 33].
    let area = entity_input_area(&context, "S").expect("area com seletor");
    assert_eq!(
        area,
        Aabb::new([9.5, 20.0, 31.5], [13.5, 24.0, 35.5])
    );
    // Spawn vazio usa multiblockBounds (volume inflado em 1).
    let area = entity_input_area(&context, "").expect("area por volume");
    assert_eq!(area, Aabb::new([9.0, 19.0, 29.0], [13.0, 23.0, 33.0]));
    assert!(entity_input_area(&context, "minecraft:stone").is_none());

    let spawn_output = EntityOutput {
        selector: EntityTypeSelector::Direct("minecraft:pig".to_string()),
        spawn: "S".to_string(),
        count: 1,
        chance: 1.0,
    };
    assert_eq!(
        resolve_entity_spawn_pos(&context, &spawn_output),
        Some([11, 22, 33])
    );
    let invalid_output = EntityOutput {
        spawn: "minecraft:stone".to_string(),
        ..spawn_output.clone()
    };
    assert_eq!(resolve_entity_spawn_pos(&context, &invalid_output), None);

    let unformed = EntityWorldContext {
        formed: false,
        ..context
    };
    assert!(entity_input_area(&unformed, "S").is_none());
    assert!(entity_input_area(&unformed, "").is_none());
    let default_output = EntityOutput {
        spawn: String::new(),
        ..spawn_output
    };
    assert_eq!(resolve_entity_spawn_pos(&unformed, &default_output), None);
}

#[test]
fn pick_entity_type_with_handles_direct_and_tag_and_empty_members() {
    let direct = EntityTypeSelector::Direct("minecraft:pig".to_string());
    let mut checked = String::new();
    let picked = pick_entity_type_with(
        &direct,
        |id| {
            checked = id.to_string();
            true
        },
        |_| Vec::new(),
        |_| 0,
    );
    assert_eq!(picked, Some("minecraft:pig".to_string()));
    assert_eq!(checked, "minecraft:pig");
    assert_eq!(
        pick_entity_type_with(&direct, |_| false, |_| Vec::new(), |_| 0),
        None
    );

    let tag = EntityTypeSelector::Tag("minecraft:skeletons".to_string());
    let picked = pick_entity_type_with(
        &tag,
        |_| false,
        |tag| {
            assert_eq!(tag, "minecraft:skeletons");
            vec![
                "minecraft:skeleton".to_string(),
                "minecraft:wither_skeleton".to_string(),
            ]
        },
        |len| {
            assert_eq!(len, 2);
            1
        },
    );
    assert_eq!(picked, Some("minecraft:wither_skeleton".to_string()));

    // Indice fora dos membros ou lista vazia -> None (next_index nao roda).
    assert_eq!(
        pick_entity_type_with(
            &tag,
            |_| false,
            |_| vec!["minecraft:skeleton".to_string()],
            |_| 5
        ),
        None
    );
    let next_called = Cell::new(false);
    assert_eq!(
        pick_entity_type_with(
            &tag,
            |_| false,
            |_| Vec::new(),
            |_| {
                next_called.set(true);
                0
            }
        ),
        None
    );
    assert!(!next_called.get());

    // Wrapper do Host: ramo Tag nao consulta o host.
    let host = test_host(&[], &[]);
    let picked = pick_entity_type_from_host(
        &host,
        &tag,
        |_| vec!["minecraft:oak_skeleton".to_string()],
        |_| 0,
    );
    assert_eq!(picked, Some("minecraft:oak_skeleton".to_string()));
}

#[test]
fn unavailable_entity_inputs_allows_only_recipes_without_entity_inputs() {
    let mut provider = UnavailableEntityInputs;
    let without_entity = new_recipe(vec![item_input("minecraft:iron_ingot", 1)], Vec::new());
    assert_eq!(
        provider.find_entity_inputs(&without_entity),
        Some(Vec::new())
    );
    provider.discard_entity(());

    let with_entity = new_recipe(
        vec![entity_input(
            EntityTypeSelector::Direct("minecraft:zombie".to_string()),
            "",
            1,
        )],
        Vec::new(),
    );
    assert_eq!(provider.find_entity_inputs(&with_entity), None);
}
