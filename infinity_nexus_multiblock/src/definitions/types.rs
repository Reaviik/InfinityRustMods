//! Modelo de dados das definicoes de multiblock (NeoForge: pacote `api`).
//!
//! As regras de validacao e construcao ficam em `parse.rs` / `layout.rs`;
//! aqui ficam os tipos e os algoritmos puros (padrao, upgrade math, motions,
//! texturas, modelo e forma).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use mod_api::{
    BlockKey, BlockState, Direction, FluidKey, Host, ItemKey, ItemStack, StructureRotation,
    TagKey,
};

use crate::query::BlockQuery;

pub use mod_api::serde_json;
pub type JsonObject = serde_json::Map<String, serde_json::Value>;

pub const CURRENT_SCHEMA_VERSION: i32 = 2;

// ---------------------------------------------------------------------------
// Tipo
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MultiblockType {
    Recipe,
    Storage,
    RecipeExample,
    StorageExample,
}

impl MultiblockType {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "recipe" => Some(Self::Recipe),
            "storage" => Some(Self::Storage),
            "recipe_exemple" => Some(Self::RecipeExample),
            "storage_exemple" => Some(Self::StorageExample),
            _ => None,
        }
    }

    pub fn serialized_name(self) -> &'static str {
        match self {
            Self::Recipe => "recipe",
            Self::Storage => "storage",
            Self::RecipeExample => "recipe_exemple",
            Self::StorageExample => "storage_exemple",
        }
    }

    pub fn is_recipe(self) -> bool {
        matches!(self, Self::Recipe | Self::RecipeExample)
    }

    pub fn is_storage(self) -> bool {
        matches!(self, Self::Storage | Self::StorageExample)
    }

    pub fn is_example(self) -> bool {
        matches!(self, Self::RecipeExample | Self::StorageExample)
    }

    pub fn is_example_serialized_name(name: &str) -> bool {
        name == "recipe_exemple" || name == "storage_exemple"
    }
}

// ---------------------------------------------------------------------------
// Rotacao / direcoes
// ---------------------------------------------------------------------------

pub const ROTATIONS: [StructureRotation; 4] = [
    StructureRotation::None,
    StructureRotation::Clockwise90,
    StructureRotation::Clockwise180,
    StructureRotation::Counterclockwise90,
];

pub fn rotation_index(rotation: StructureRotation) -> usize {
    match rotation {
        StructureRotation::None => 0,
        StructureRotation::Clockwise90 => 1,
        StructureRotation::Clockwise180 => 2,
        StructureRotation::Counterclockwise90 => 3,
        _ => 0,
    }
}

/// `BlockPos.rotate(Rotation)` no plano horizontal.
pub fn rotate_offset(offset: [i32; 3], rotation: StructureRotation) -> [i32; 3] {
    let [x, y, z] = offset;
    match rotation {
        StructureRotation::None => [x, y, z],
        StructureRotation::Clockwise90 => [-z, y, x],
        StructureRotation::Clockwise180 => [-x, y, -z],
        StructureRotation::Counterclockwise90 => [z, y, -x],
        _ => [x, y, z],
    }
}

/// Conjunto de faces (BitSet de 6 direcoes, ordem `Direction::ALL`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FaceSet(pub u8);

impl FaceSet {
    pub const EMPTY: Self = Self(0);
    pub const ALL: Self = Self(0b0011_1111);

    pub fn contains(self, direction: Direction) -> bool {
        if let Some(index) = Direction::ALL.iter().position(|d| *d == direction) {
            (self.0 & (1u8 << index)) != 0
        } else {
            false
        }
    }

    pub fn from_directions(directions: &[Direction]) -> Self {
        let mut bits = 0u8;
        for direction in directions {
            if let Some(index) = Direction::ALL.iter().position(|d| d == direction) {
                bits |= 1u8 << index;
            }
        }
        Self(bits)
    }
}

pub fn parse_direction(value: &str) -> Option<Direction> {
    match value {
        "down" => Some(Direction::Down),
        "up" => Some(Direction::Up),
        "north" => Some(Direction::North),
        "south" => Some(Direction::South),
        "west" => Some(Direction::West),
        "east" => Some(Direction::East),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Matchers de bloco
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum MatcherKind {
    Block {
        block_id: String,
    },
    Tag {
        tag_id: String,
    },
    BlockState {
        block_id: String,
        properties: Vec<(String, String)>,
        cache: Arc<Mutex<Option<Option<[BlockState; 4]>>>>,
    },
    TagState {
        tag_id: String,
        properties: Vec<(String, String)>,
        cache: Arc<Mutex<HashMap<BlockKey, Option<[BlockState; 4]>>>>,
    },
}

#[derive(Clone, Debug)]
pub struct BlockMatcher {
    pub kind: MatcherKind,
}

impl BlockMatcher {
    pub fn block_id(&self) -> Option<&str> {
        match &self.kind {
            MatcherKind::Block { block_id } => Some(block_id),
            _ => None,
        }
    }

    pub fn tag_id(&self) -> Option<&str> {
        match &self.kind {
            MatcherKind::Tag { tag_id } | MatcherKind::TagState { tag_id, .. } => Some(tag_id),
            _ => None,
        }
    }

    pub fn matches(
        &self,
        query: &dyn BlockQuery,
        state: BlockState,
        rotation: StructureRotation,
    ) -> bool {
        let index = rotation_index(rotation);
        match &self.kind {
            MatcherKind::Block { block_id } => block_matches(query, state.block(), block_id),
            MatcherKind::Tag { tag_id } => query.block_in_tag(state.block(), tag_id) == Some(true),
            MatcherKind::BlockState {
                block_id,
                properties,
                cache,
            } => {
                if !block_matches(query, state.block(), block_id) {
                    return false;
                }
                if properties.is_empty() {
                    return true;
                }
                let expected = {
                    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                    *guard.get_or_insert_with(|| {
                        let base = build_state(query, block_id, properties)?;
                        Some(rotate_states(query, base))
                    })
                };
                match expected {
                    Some(rotated) => {
                        state_matches_properties(query, state, rotated[index], properties)
                    }
                    None => false,
                }
            }
            MatcherKind::TagState {
                tag_id,
                properties,
                cache,
            } => {
                if query.block_in_tag(state.block(), tag_id) != Some(true) {
                    return false;
                }
                let expected = {
                    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
                    *guard
                        .entry(state.block())
                        .or_insert_with(|| compute_tag_states(query, state.block(), properties))
                };
                match expected {
                    Some(rotated) => {
                        state_matches_properties(query, state, rotated[index], properties)
                    }
                    None => false,
                }
            }
        }
    }
}

fn block_matches(query: &dyn BlockQuery, block: BlockKey, expected_id: &str) -> bool {
    query.block_is(block, expected_id)
}

fn state_matches_properties(
    query: &dyn BlockQuery,
    state: BlockState,
    expected: BlockState,
    properties: &[(String, String)],
) -> bool {
    if state.block() != expected.block() {
        return false;
    }
    if properties.is_empty() {
        return true;
    }
    for (name, _) in properties {
        let actual = query.state_property(state, name);
        let wanted = query.state_property(expected, name);
        match (actual, wanted) {
            (Some(a), Some(b)) if a == b => {}
            _ => return false,
        }
    }
    true
}

fn compute_tag_states(
    query: &dyn BlockQuery,
    block: BlockKey,
    properties: &[(String, String)],
) -> Option<[BlockState; 4]> {
    let block_id = query.block_name(block)?;
    let base = build_state(query, &block_id, properties)?;
    Some(rotate_states(query, base))
}

fn rotate_states(query: &dyn BlockQuery, base: BlockState) -> [BlockState; 4] {
    let mut out = [base; 4];
    for (index, rotation) in ROTATIONS.iter().enumerate() {
        out[index] = query.rotated(base, [0, 0, 0], *rotation).unwrap_or(base);
    }
    out
}

/// Monta o estado `block_id[k=v,...]` a partir do estado padrao do bloco.
pub fn build_state(
    query: &dyn BlockQuery,
    block_id: &str,
    properties: &[(String, String)],
) -> Option<BlockState> {
    if properties.is_empty() {
        let key = query.block_key(block_id)?;
        return query.block_state_default(key);
    }
    let mut text = String::with_capacity(block_id.len() + properties.len() * 12);
    text.push_str(block_id);
    text.push('[');
    for (index, (name, value)) in properties.iter().enumerate() {
        if index > 0 {
            text.push(',');
        }
        text.push_str(name);
        text.push('=');
        text.push_str(value);
    }
    text.push(']');
    query.block_state_id(&text)
}

// ---------------------------------------------------------------------------
// Filtros de item/fluido
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum ItemFilter {
    Item { id: String, key: Option<ItemKey> },
    Tag { id: String, key: Option<TagKey> },
}

impl ItemFilter {
    pub fn serialize(&self) -> String {
        match self {
            Self::Item { id, .. } => id.clone(),
            Self::Tag { id, .. } => format!("#{id}"),
        }
    }

    pub fn matches(&self, host: &dyn Host, stack: &ItemStack) -> bool {
        match self {
            Self::Item { id, key } => {
                let wanted = key.or_else(|| {
                    mod_api::Identifier::parse(id)
                        .ok()
                        .and_then(|identifier| host.item_key(&identifier))
                });
                match wanted {
                    Some(item) => stack.item() == item,
                    None => false,
                }
            }
            Self::Tag { id, key } => {
                let tag = key.or_else(|| host.tags().key(&identifier_or_minecraft(id)));
                match tag {
                    Some(tag) => host.tags().is_in_tag(stack.item(), tag) == Some(true),
                    None => false,
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum FluidFilter {
    Fluid { id: String, key: Option<FluidKey> },
    Tag { id: String },
}

impl FluidFilter {
    pub fn matches(&self, host: &dyn Host, fluid_id: &str) -> bool {
        match self {
            Self::Fluid { id, key } => match key {
                Some(fluid) => host.fluid_key(fluid_id) == Some(*fluid),
                None => normalize_fluid_id(fluid_id) == *id,
            },
            Self::Tag { id } => host.fluid_in_tag(fluid_id, id) == Some(true),
        }
    }
}

pub fn normalize_fluid_id(text: &str) -> String {
    match text.split_once(':') {
        Some((namespace, path)) if !namespace.is_empty() && namespace != "minecraft" => {
            format!("{namespace}:{path}")
        }
        Some((_, path)) => format!("minecraft:{path}"),
        None => format!("minecraft:{text}"),
    }
}

fn identifier_or_minecraft(text: &str) -> mod_api::Identifier {
    mod_api::Identifier::parse(text)
        .unwrap_or_else(|_| mod_api::Identifier::parse("minecraft:air").expect("valid id"))
}

// ---------------------------------------------------------------------------
// Portas de capability
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum PortSelector {
    Symbol(char),
    Matcher(BlockMatcher),
}

impl PortSelector {
    pub fn symbol(&self) -> Option<char> {
        match self {
            Self::Symbol(symbol) => Some(*symbol),
            Self::Matcher(_) => None,
        }
    }

    pub fn matcher(&self) -> Option<&BlockMatcher> {
        match self {
            Self::Symbol(_) => None,
            Self::Matcher(matcher) => Some(matcher),
        }
    }

    pub fn matches(
        &self,
        query: &dyn BlockQuery,
        cell_symbol: char,
        state: BlockState,
        rotation: StructureRotation,
    ) -> bool {
        match self {
            Self::Symbol(symbol) => *symbol == cell_symbol,
            Self::Matcher(matcher) => matcher.matches(query, state, rotation),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct CapabilityPorts {
    pub item: Option<Vec<PortSelector>>,
    pub energy: Option<Vec<PortSelector>>,
    pub fluid: Option<Vec<PortSelector>>,
    pub resources: BTreeMap<String, Vec<PortSelector>>,
}

impl CapabilityPorts {
    pub fn all() -> Self {
        Self::default()
    }

    pub fn selectors(&self, kind: &str) -> Option<&[PortSelector]> {
        match kind {
            "item" => self.item.as_deref(),
            "energy" => self.energy.as_deref(),
            "fluid" => self.fluid.as_deref(),
            other => self.resources.get(other).map(Vec::as_slice),
        }
    }

    pub fn is_defined(&self, kind: &str) -> bool {
        self.selectors(kind).is_some()
    }

    pub fn resource_kinds(&self) -> Vec<&str> {
        self.resources.keys().map(String::as_str).collect()
    }

    pub fn allows(
        &self,
        kind: &str,
        query: &dyn BlockQuery,
        cell_symbol: char,
        state: BlockState,
        rotation: StructureRotation,
    ) -> bool {
        let Some(selectors) = self.selectors(kind) else {
            return true;
        };
        selectors
            .iter()
            .any(|selector| selector.matches(query, cell_symbol, state, rotation))
    }
}

// ---------------------------------------------------------------------------
// Slots, tanques, energia e recursos
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ItemSlotRole {
    Input,
    Output,
    Fuel,
    Upgrade,
    Component,
    Storage,
    Fluid,
    Resource,
}

impl ItemSlotRole {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "input" => Some(Self::Input),
            "output" => Some(Self::Output),
            "fuel" => Some(Self::Fuel),
            "upgrade" => Some(Self::Upgrade),
            "component" => Some(Self::Component),
            "storage" => Some(Self::Storage),
            "fluid" => Some(Self::Fluid),
            "resource" => Some(Self::Resource),
            _ => None,
        }
    }

    pub fn serialized_name(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Output => "output",
            Self::Fuel => "fuel",
            Self::Upgrade => "upgrade",
            Self::Component => "component",
            Self::Storage => "storage",
            Self::Fluid => "fluid",
            Self::Resource => "resource",
        }
    }

    pub fn default_insert_faces(self) -> FaceSet {
        match self {
            Self::Output | Self::Fluid | Self::Resource => FaceSet::EMPTY,
            _ => FaceSet::ALL,
        }
    }

    pub fn default_extract_faces(self) -> FaceSet {
        match self {
            Self::Output | Self::Storage => FaceSet::ALL,
            _ => FaceSet::EMPTY,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotPosition {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug)]
pub struct ItemSlot {
    pub id: String,
    pub role: ItemSlotRole,
    pub filter: Option<ItemFilter>,
    pub limit: i32,
    pub insert_faces: FaceSet,
    pub extract_faces: FaceSet,
    pub position: Option<SlotPosition>,
}

impl ItemSlot {
    pub fn accepts(&self, host: &dyn Host, stack: &ItemStack) -> bool {
        match &self.filter {
            Some(filter) => filter.matches(host, stack),
            None => true,
        }
    }

    pub fn can_insert_from(&self, direction: Option<Direction>) -> bool {
        direction.is_some_and(|direction| self.insert_faces.contains(direction))
    }

    pub fn can_extract_to(&self, direction: Option<Direction>) -> bool {
        direction.is_some_and(|direction| self.extract_faces.contains(direction))
    }
}

/// `SlotLock` (`api/SlotLock.java`): trava um slot de entrada ao item/componentes
/// da pilha guardada. `stack` e' normalizado para contagem 1 (`None` =
/// `ItemStack.EMPTY`); `slot_id` em branco usa a chave `#slot_index`.
#[derive(Clone, Debug)]
pub struct SlotLock {
    slot_id: String,
    slot_index: i32,
    stack: Option<ItemStack>,
}

impl SlotLock {
    /// `new SlotLock(slotId, slotIndex, stack)`: `slotIndex >= -1` e a pilha
    /// vira contagem 1 (ou vazia). A mensagem de panic e' a do record Java.
    pub fn new(slot_id: impl Into<String>, slot_index: i32, stack: Option<ItemStack>) -> Self {
        assert!(
            slot_index >= -1,
            "slotIndex cannot be less than -1"
        );
        // `stack.isEmpty() ? ItemStack.EMPTY : stack.copyWithCount(1)`: uma
        // pilha vazia (contagem 0) vira `None`, nunca panic.
        let stack = stack.and_then(|mut stack| {
            if stack.count() == 0 {
                return None;
            }
            stack.set_count(1).ok()?;
            Some(stack)
        });
        Self {
            slot_id: slot_id.into(),
            slot_index,
            stack,
        }
    }

    pub fn slot_id(&self) -> &str {
        &self.slot_id
    }

    pub fn slot_index(&self) -> i32 {
        self.slot_index
    }

    /// Pilha travada (`None` = `ItemStack.EMPTY`), sempre com contagem 1.
    pub fn stack(&self) -> Option<&ItemStack> {
        self.stack.as_ref()
    }

    /// `matches(candidate)`: exige trava e candidato nao vazios e o mesmo
    /// item/componentes (`ItemStack.isSameItemSameComponents`). O candidato
    /// Rust e' sempre nao vazio (`&ItemStack`); candidato vazio e' `None` e
    /// nunca casa.
    pub fn matches(&self, candidate: &ItemStack) -> bool {
        self.stack
            .as_ref()
            .is_some_and(|locked| locked.is_stackable_with(candidate))
    }

    /// `key()`: `slot_id` se nao for em branco, senao `#slot_index`.
    pub fn key(&self) -> String {
        if self.slot_id.trim().is_empty() {
            format!("#{}", self.slot_index)
        } else {
            self.slot_id.clone()
        }
    }
}

impl PartialEq for SlotLock {
    /// Igual ao `equals` do Java: ignora a contagem (compara item/componentes).
    fn eq(&self, other: &Self) -> bool {
        self.slot_index == other.slot_index
            && self.slot_id == other.slot_id
            && match (&self.stack, &other.stack) {
                (None, None) => true,
                (Some(left), Some(right)) => left.is_stackable_with(right),
                _ => false,
            }
    }
}

impl Eq for SlotLock {}

#[derive(Clone, Debug)]
pub struct FluidTank {
    pub id: String,
    pub capacity: i32,
    pub max_receive: i32,
    pub max_extract: i32,
    pub filter: Option<FluidFilter>,
    pub port: Option<PortSelector>,
}

impl FluidTank {
    pub fn accepts(&self, host: &dyn Host, fluid_id: &str) -> bool {
        match &self.filter {
            Some(filter) => filter.matches(host, fluid_id),
            None => true,
        }
    }

    pub fn allows_port(
        &self,
        query: &dyn BlockQuery,
        symbol: char,
        state: BlockState,
        rotation: StructureRotation,
    ) -> bool {
        match &self.port {
            Some(port) => port.matches(query, symbol, state, rotation),
            None => true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct EnergyCapability {
    pub id: String,
    pub capacity: i32,
    pub max_receive: i32,
    pub max_extract: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceTankInfo {
    pub id: String,
    pub capacity: i64,
}

impl ResourceTankInfo {
    /// `new ResourceTankInfo(id, capacity)`: `id` nao vazio e `capacity >= 1`
    /// (panic com as mensagens do record Java).
    pub fn new(id: impl Into<String>, capacity: i64) -> Self {
        let id = id.into();
        assert!(!id.trim().is_empty(), "Resource tank id cannot be blank");
        assert!(capacity >= 1, "Resource tank capacity must be at least 1");
        Self { id, capacity }
    }
}

// ---------------------------------------------------------------------------
// GUI
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuiElementType {
    Title,
    Text,
    PlayerInventory,
    Slot,
    EnergyBar,
    FluidBar,
    ResourceBar,
    ResourceList,
    ProgressBar,
    Arrow,
    Entity,
    BoosterButton,
    InfoButton,
}

impl GuiElementType {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "title" => Some(Self::Title),
            "text" => Some(Self::Text),
            "player_inventory" => Some(Self::PlayerInventory),
            "slot" => Some(Self::Slot),
            "energy_bar" => Some(Self::EnergyBar),
            "fluid_bar" => Some(Self::FluidBar),
            "resource_bar" | "chemical_bar" => Some(Self::ResourceBar),
            "resource_list" => Some(Self::ResourceList),
            "progress_bar" => Some(Self::ProgressBar),
            "arrow" => Some(Self::Arrow),
            "entity" => Some(Self::Entity),
            "booster_button" => Some(Self::BoosterButton),
            "info_button" => Some(Self::InfoButton),
            _ => None,
        }
    }

    pub fn serialized_name(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Text => "text",
            Self::PlayerInventory => "player_inventory",
            Self::Slot => "slot",
            Self::EnergyBar => "energy_bar",
            Self::FluidBar => "fluid_bar",
            Self::ResourceBar => "resource_bar",
            Self::ResourceList => "resource_list",
            Self::ProgressBar => "progress_bar",
            Self::Arrow => "arrow",
            Self::Entity => "entity",
            Self::BoosterButton => "booster_button",
            Self::InfoButton => "info_button",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuiDirection {
    Up,
    Down,
    Left,
    Right,
}

impl GuiDirection {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            _ => None,
        }
    }

    pub fn serialized_name(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

pub const DEFAULT_TEXT_COLOR: i32 = 0xFF40_4040u32 as i32;
pub const DEFAULT_ENERGY_COLOR: i32 = 0xFFFF_0000u32 as i32;
pub const DEFAULT_PROGRESS_COLOR: i32 = 0xFF00_AA00u32 as i32;
pub const DEFAULT_BOOSTER_COLOR: i32 = 0xFFFF_C107u32 as i32;
pub const DEFAULT_INFO_COLOR: i32 = 0xFF55_FF55u32 as i32;
pub const BOOSTER_BUTTON_SIZE: i32 = 8;
pub const INFO_BUTTON_SIZE: i32 = 8;
pub const ENTITY_CELL_SIZE: i32 = 18;
pub const RESOURCE_LIST_CELL_SIZE: i32 = 18;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuiElement {
    pub kind: GuiElementType,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub text: String,
    pub slot: String,
    pub capability: String,
    pub color: i32,
    pub shadow: bool,
    pub direction: GuiDirection,
    pub u: i32,
    pub v: i32,
}

impl GuiElement {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        kind: GuiElementType,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        text: impl Into<String>,
        slot: impl Into<String>,
        capability: impl Into<String>,
        color: i32,
        shadow: bool,
        direction: GuiDirection,
        u: i32,
        v: i32,
    ) -> Self {
        let mut color = color;
        if (color as u32) >> 24 == 0 {
            color |= 0xFF00_0000u32 as i32;
        }
        Self {
            kind,
            x,
            y,
            width,
            height,
            text: text.into(),
            slot: slot.into(),
            capability: capability.into(),
            color,
            shadow,
            direction,
            u,
            v,
        }
    }

    pub fn default_color(kind: GuiElementType) -> i32 {
        match kind {
            GuiElementType::EnergyBar => DEFAULT_ENERGY_COLOR,
            GuiElementType::ProgressBar => DEFAULT_PROGRESS_COLOR,
            GuiElementType::BoosterButton => DEFAULT_BOOSTER_COLOR,
            GuiElementType::InfoButton => DEFAULT_INFO_COLOR,
            _ => DEFAULT_TEXT_COLOR,
        }
    }

    pub fn default_width(kind: GuiElementType) -> i32 {
        match kind {
            GuiElementType::BoosterButton | GuiElementType::InfoButton => 8,
            _ => 16,
        }
    }

    pub fn default_height(kind: GuiElementType) -> i32 {
        match kind {
            GuiElementType::BoosterButton | GuiElementType::InfoButton => 8,
            _ => 16,
        }
    }

    pub fn default_text(kind: GuiElementType) -> &'static str {
        match kind {
            GuiElementType::BoosterButton => "B",
            GuiElementType::InfoButton => "I",
            _ => "",
        }
    }

    pub fn title(x: i32, y: i32, text: impl Into<String>, color: i32, shadow: bool) -> Self {
        Self::new(
            GuiElementType::Title,
            x,
            y,
            0,
            0,
            text,
            "",
            "",
            color,
            shadow,
            GuiDirection::Up,
            -1,
            -1,
        )
    }

    pub fn text(x: i32, y: i32, text: impl Into<String>, color: i32, shadow: bool) -> Self {
        Self::new(
            GuiElementType::Text,
            x,
            y,
            0,
            0,
            text,
            "",
            "",
            color,
            shadow,
            GuiDirection::Up,
            -1,
            -1,
        )
    }

    pub fn player_inventory(x: i32, y: i32, text: impl Into<String>) -> Self {
        Self::new(
            GuiElementType::PlayerInventory,
            x,
            y,
            0,
            0,
            text,
            "",
            "",
            DEFAULT_TEXT_COLOR,
            false,
            GuiDirection::Up,
            -1,
            -1,
        )
    }

    pub fn slot(slot: impl Into<String>, x: i32, y: i32) -> Self {
        Self::new(
            GuiElementType::Slot,
            x,
            y,
            18,
            18,
            "",
            slot,
            "",
            DEFAULT_TEXT_COLOR,
            false,
            GuiDirection::Up,
            -1,
            -1,
        )
    }

    pub fn energy_bar(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        capability: impl Into<String>,
        direction: GuiDirection,
        color: i32,
    ) -> Self {
        Self::new(
            GuiElementType::EnergyBar,
            x,
            y,
            width,
            height,
            "",
            "",
            capability,
            color,
            false,
            direction,
            -1,
            -1,
        )
    }

    pub fn fluid_bar(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        capability: impl Into<String>,
    ) -> Self {
        Self::new(
            GuiElementType::FluidBar,
            x,
            y,
            width,
            height,
            "",
            "",
            capability,
            DEFAULT_TEXT_COLOR,
            false,
            GuiDirection::Up,
            -1,
            -1,
        )
    }

    pub fn resource_bar(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        kind: impl Into<String>,
        tank: impl Into<String>,
    ) -> Self {
        Self::new(
            GuiElementType::ResourceBar,
            x,
            y,
            width,
            height,
            "",
            tank,
            kind,
            DEFAULT_TEXT_COLOR,
            false,
            GuiDirection::Up,
            -1,
            -1,
        )
    }

    pub fn progress_bar(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        direction: GuiDirection,
        color: i32,
    ) -> Self {
        Self::new(
            GuiElementType::ProgressBar,
            x,
            y,
            width,
            height,
            "",
            "",
            "",
            color,
            false,
            direction,
            -1,
            -1,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn arrow(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        u: i32,
        v: i32,
        direction: GuiDirection,
    ) -> Self {
        Self::new(
            GuiElementType::Arrow,
            x,
            y,
            width,
            height,
            "",
            "",
            "",
            DEFAULT_TEXT_COLOR,
            false,
            direction,
            u,
            v,
        )
    }

    pub fn entity(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self::new(
            GuiElementType::Entity,
            x,
            y,
            width,
            height,
            "",
            "",
            "",
            DEFAULT_TEXT_COLOR,
            false,
            GuiDirection::Up,
            -1,
            -1,
        )
    }

    pub fn resource_list(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        kind: impl Into<String>,
    ) -> Self {
        Self::new(
            GuiElementType::ResourceList,
            x,
            y,
            width,
            height,
            "",
            "",
            kind,
            DEFAULT_TEXT_COLOR,
            false,
            GuiDirection::Up,
            -1,
            -1,
        )
    }

    pub fn booster_button(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        text: impl Into<String>,
    ) -> Self {
        Self::new(
            GuiElementType::BoosterButton,
            x,
            y,
            width,
            height,
            text,
            "",
            "",
            DEFAULT_BOOSTER_COLOR,
            false,
            GuiDirection::Up,
            -1,
            -1,
        )
    }

    pub fn info_button(x: i32, y: i32, width: i32, height: i32, text: impl Into<String>) -> Self {
        Self::new(
            GuiElementType::InfoButton,
            x,
            y,
            width,
            height,
            text,
            "",
            "",
            DEFAULT_INFO_COLOR,
            false,
            GuiDirection::Up,
            -1,
            -1,
        )
    }
}

#[derive(Clone, Debug)]
pub struct MultiblockGui {
    pub texture: Option<String>,
    pub width: i32,
    pub height: i32,
    pub texture_width: i32,
    pub texture_height: i32,
    pub elements: Vec<GuiElement>,
}

// ---------------------------------------------------------------------------
// Sons, texturas, modelo e forma
// ---------------------------------------------------------------------------

/// `MultiblockSounds` (`api/MultiblockSounds.java`): sons de maquina opcionais
/// da definicao (`processing` a cada 20 ticks de progresso e `finish` ao
/// concluir ao menos um craft). No Java os componentes sao `Optional<Identifier>`;
/// aqui `Option<String>` com o identifier canonico.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MultiblockSounds {
    pub processing: Option<String>,
    pub finish: Option<String>,
}

impl MultiblockSounds {
    /// `MultiblockSounds.EMPTY`.
    pub const EMPTY: Self = Self {
        processing: None,
        finish: None,
    };

    /// `MultiblockSounds.isEmpty`.
    pub fn is_empty(&self) -> bool {
        self.processing.is_none() && self.finish.is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureState {
    Idle,
    Active,
    Building,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextureSet {
    pub front: Option<String>,
    pub back: Option<String>,
    pub left: Option<String>,
    pub right: Option<String>,
    pub top: Option<String>,
    pub bottom: Option<String>,
    pub side: Option<String>,
    pub particle: Option<String>,
    pub all: Option<String>,
}

impl TextureSet {
    pub fn is_empty(&self) -> bool {
        self.front.is_none()
            && self.back.is_none()
            && self.left.is_none()
            && self.right.is_none()
            && self.top.is_none()
            && self.bottom.is_none()
            && self.side.is_none()
            && self.particle.is_none()
            && self.all.is_none()
    }

    pub fn as_map(&self) -> BTreeMap<String, String> {
        let mut textures = BTreeMap::new();
        if let Some(value) = &self.all {
            textures.insert("all".to_string(), value.clone());
        }
        if let Some(value) = &self.front {
            textures.insert("front".to_string(), value.clone());
        }
        if let Some(value) = &self.top {
            textures.insert("top".to_string(), value.clone());
        }
        if let Some(value) = &self.bottom {
            textures.insert("bottom".to_string(), value.clone());
        }
        if let Some(value) = &self.particle {
            textures.insert("particle".to_string(), value.clone());
        }
        if let Some(value) = &self.side {
            textures.insert("side".to_string(), value.clone());
        }
        let back = self.back.clone().or_else(|| self.side.clone());
        let left = self.left.clone().or_else(|| self.side.clone());
        let right = self.right.clone().or_else(|| self.side.clone());
        if let Some(value) = back {
            textures.insert("back".to_string(), value.clone());
            textures.insert("south".to_string(), value);
        }
        if let Some(value) = left {
            textures.insert("left".to_string(), value.clone());
            textures.insert("west".to_string(), value);
        }
        if let Some(value) = right {
            textures.insert("right".to_string(), value.clone());
            textures.insert("east".to_string(), value);
        }
        if let Some(value) = &self.front {
            textures.insert("north".to_string(), value.clone());
        }
        if let Some(value) = &self.top {
            textures.insert("up".to_string(), value.clone());
        }
        if let Some(value) = &self.bottom {
            textures.insert("down".to_string(), value.clone());
        }
        textures
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MultiblockTextures {
    pub idle: TextureSet,
    pub active: Option<TextureSet>,
    pub building: Option<TextureSet>,
}

impl MultiblockTextures {
    pub fn is_empty(&self) -> bool {
        self.idle.is_empty()
            && self.active.as_ref().map(TextureSet::is_empty).unwrap_or(true)
            && self.building.as_ref().map(TextureSet::is_empty).unwrap_or(true)
    }

    pub fn resolve(&self, state: TextureState) -> BTreeMap<String, String> {
        if self.is_empty() {
            return BTreeMap::new();
        }
        let mut textures = self.idle.as_map();
        if state != TextureState::Idle {
            if let Some(active) = &self.active {
                textures.extend(active.as_map());
            }
        }
        if state == TextureState::Building {
            if let Some(building) = &self.building {
                textures.extend(building.as_map());
            }
        }
        if !textures.contains_key("particle") {
            if let Some(front) = textures.get("front").cloned() {
                textures.insert("particle".to_string(), front);
            } else if let Some(all) = textures.get("all").cloned() {
                textures.insert("particle".to_string(), all);
            }
        }
        textures
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MultiblockModel {
    pub idle: Option<String>,
    pub active: Option<String>,
    pub building: Option<String>,
}

impl MultiblockModel {
    pub fn is_empty(&self) -> bool {
        self.idle.is_none() && self.active.is_none() && self.building.is_none()
    }

    pub fn resolve(&self, state: TextureState) -> Option<&str> {
        match state {
            TextureState::Idle => self.idle.as_deref(),
            TextureState::Active => self.active.as_deref().or(self.idle.as_deref()),
            TextureState::Building => self
                .building
                .as_deref()
                .or(self.active.as_deref())
                .or(self.idle.as_deref()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeBox {
    pub min_x: f64,
    pub min_y: f64,
    pub min_z: f64,
    pub max_x: f64,
    pub max_y: f64,
    pub max_z: f64,
}

fn rotate_box(shape: &ShapeBox, rotation: StructureRotation) -> [f64; 6] {
    let min_x = shape.min_x / 16.0;
    let min_y = shape.min_y / 16.0;
    let min_z = shape.min_z / 16.0;
    let max_x = shape.max_x / 16.0;
    let max_y = shape.max_y / 16.0;
    let max_z = shape.max_z / 16.0;
    match rotation {
        StructureRotation::None => [min_x, min_y, min_z, max_x, max_y, max_z],
        StructureRotation::Clockwise90 => [1.0 - max_z, min_y, min_x, 1.0 - min_z, max_y, max_x],
        StructureRotation::Clockwise180 => {
            [1.0 - max_x, min_y, 1.0 - max_z, 1.0 - min_x, max_y, 1.0 - min_z]
        }
        StructureRotation::Counterclockwise90 => {
            [min_z, min_y, 1.0 - max_x, max_z, max_y, 1.0 - min_x]
        }
        _ => [min_x, min_y, min_z, max_x, max_y, max_z],
    }
}

#[derive(Clone, Debug, Default)]
pub struct MultiblockShape {
    pub boxes: Vec<ShapeBox>,
}

impl MultiblockShape {
    pub fn is_empty(&self) -> bool {
        self.boxes.is_empty()
    }

    /// Caixas normalizadas (0..1) rotacionadas, como `VoxelShape` do Java.
    /// Sem caixas, o cubo cheio em todas as rotacoes.
    pub fn rotated_boxes(&self, rotation: StructureRotation) -> Vec<[f64; 6]> {
        if self.boxes.is_empty() {
            return vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]];
        }
        self.boxes
            .iter()
            .map(|b| rotate_box(b, rotation))
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Upgrades
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpgradeModifier {
    Output,
    Speed,
    Energy,
    Efficiency,
    Thread,
    Damage,
}

impl UpgradeModifier {
    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "output" => Some(Self::Output),
            "speed" => Some(Self::Speed),
            "energy" => Some(Self::Energy),
            "efficiency" => Some(Self::Efficiency),
            "thread" => Some(Self::Thread),
            "damage" => Some(Self::Damage),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Output => "output",
            Self::Speed => "speed",
            Self::Energy => "energy",
            Self::Efficiency => "efficiency",
            Self::Thread => "thread",
            Self::Damage => "damage",
        }
    }

    pub fn increases(self) -> bool {
        matches!(self, Self::Output | Self::Thread | Self::Damage)
    }

    pub fn value_field(self) -> &'static str {
        match self {
            Self::Output => "output",
            Self::Thread => "thread",
            Self::Speed => "tick_cost",
            Self::Energy => "energy_cost",
            Self::Efficiency => "input_cost",
            Self::Damage => "damage",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpgradeMode {
    Additive,
    Multiplicative,
    Flat,
}

impl UpgradeMode {
    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "additive" => Some(Self::Additive),
            "multiplicative" => Some(Self::Multiplicative),
            "flat" => Some(Self::Flat),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Additive => "additive",
            Self::Multiplicative => "multiplicative",
            Self::Flat => "flat",
        }
    }
}

#[derive(Clone, Debug)]
pub struct MultiblockUpgrade {
    pub matcher: BlockMatcher,
    pub modifier: UpgradeModifier,
    pub mode: UpgradeMode,
    pub factor: f64,
    pub max_blocks: i32,
}

impl MultiblockUpgrade {
    /// `Math.min(Math.max(0, blocks), max_blocks)`.
    pub fn counted(&self, blocks: i32) -> i32 {
        blocks.max(0).min(self.max_blocks)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UpgradeBonus {
    pub multiplier: f64,
    pub flat: f64,
}

impl UpgradeBonus {
    pub const IDENTITY: Self = Self {
        multiplier: 1.0,
        flat: 0.0,
    };

    pub fn new(multiplier: f64, flat: f64) -> Self {
        let mut multiplier = multiplier;
        let mut flat = flat;
        if !multiplier.is_finite() {
            multiplier = 1.0;
        }
        if !flat.is_finite() {
            flat = 0.0;
        }
        multiplier = multiplier.max(0.0);
        Self { multiplier, flat }
    }

    pub fn is_identity(self) -> bool {
        (self.multiplier - 1.0).abs() < 1.0e-9 && self.flat.abs() < 1.0e-9
    }
}

pub mod upgrade_math {
    use super::{MultiblockUpgrade, UpgradeBonus, UpgradeModifier};

    pub const MAX_THREADS: i32 = 64;
    const EPSILON: f64 = 1.0e-9;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ScaledAmount {
        pub whole: i32,
        pub extra: bool,
    }

    pub fn combine(
        upgrades: &[MultiblockUpgrade],
        modifier: UpgradeModifier,
        counts: &[i32],
    ) -> UpgradeBonus {
        if upgrades.is_empty() || counts.is_empty() {
            return UpgradeBonus::IDENTITY;
        }
        let mut additive = 0.0f64;
        let mut multiplicative = 1.0f64;
        let mut flat = 0.0f64;
        let limit = upgrades.len().min(counts.len());
        for index in 0..limit {
            let upgrade = &upgrades[index];
            if upgrade.modifier != modifier {
                continue;
            }
            let count = upgrade.counted(counts[index]);
            if count <= 0 {
                continue;
            }
            let factor = upgrade.factor;
            match upgrade.mode {
                super::UpgradeMode::Additive => additive += f64::from(count) * factor,
                super::UpgradeMode::Multiplicative => {
                    let base = if modifier.increases() {
                        1.0 + factor
                    } else {
                        (1.0 - factor).max(0.0)
                    };
                    multiplicative *= base.powf(f64::from(count));
                }
                super::UpgradeMode::Flat => flat += f64::from(count) * factor,
            }
        }
        let multiplier = if modifier.increases() {
            (1.0 + additive) * multiplicative
        } else {
            ((1.0 - additive) * multiplicative).clamp(0.0, 1.0)
        };
        UpgradeBonus::new(multiplier, flat)
    }

    pub fn scale_output(
        base: i32,
        bonus: UpgradeBonus,
        roll_extra: bool,
        mut next_double: impl FnMut() -> f64,
    ) -> ScaledAmount {
        if base <= 0 {
            return ScaledAmount {
                whole: 0,
                extra: false,
            };
        }
        let exact = f64::from(base) * bonus.multiplier + bonus.flat;
        let capped = (exact + EPSILON).floor().min(f64::from(i32::MAX));
        let whole = (capped.max(1.0)) as i32;
        let fraction = (exact - f64::from(whole)).max(0.0);
        let extra = roll_extra && fraction > EPSILON && next_double() < fraction;
        ScaledAmount { whole, extra }
    }

    pub fn effective_ticks(time: i32, bonus: UpgradeBonus) -> i32 {
        if time <= 0 {
            return 0;
        }
        let exact = f64::from(time) * bonus.multiplier - bonus.flat;
        ((exact - EPSILON).ceil() as i32).max(1)
    }

    pub fn effective_energy(energy: i64, bonus: UpgradeBonus) -> i64 {
        if energy <= 0 {
            return 0;
        }
        let exact = energy as f64 * bonus.multiplier - bonus.flat;
        ((exact - EPSILON).ceil() as i64).max(1)
    }

    pub fn scaled_damage(base: f32, bonus: UpgradeBonus) -> f32 {
        if base <= 0.0 {
            return 0.0;
        }
        let exact = f64::from(base) * bonus.multiplier + bonus.flat;
        if !exact.is_finite() {
            return base;
        }
        exact.max(0.0) as f32
    }

    pub fn threads(bonus: UpgradeBonus) -> i32 {
        let extra = (bonus.multiplier - 1.0) + bonus.flat;
        // O cast saturante + `wrapping_add` reproduz o `(int)` + overflow de
        // `int` do Java (um bonus absurdo vira `i32::MIN` e o chamador faz
        // `max(1, min(MAX_THREADS, ...))`), sem panic em debug.
        let count = (extra + EPSILON).floor().max(0.0) as i32;
        count.wrapping_add(1).min(MAX_THREADS)
    }

    pub fn scaled_input(base: i32, efficiency: UpgradeBonus) -> i32 {
        if base <= 0 {
            return 0;
        }
        let exact = f64::from(base) * efficiency.multiplier - efficiency.flat;
        ((exact - EPSILON).ceil() as i32).max(1)
    }
}

// ---------------------------------------------------------------------------
// Partes moveis (motions)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Easing {
    Linear,
    Step,
    EaseIn,
    EaseOut,
    EaseInOut,
}

impl Easing {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "linear" => Some(Self::Linear),
            "step" => Some(Self::Step),
            "ease_in" => Some(Self::EaseIn),
            "ease_out" => Some(Self::EaseOut),
            "ease_in_out" => Some(Self::EaseInOut),
            _ => None,
        }
    }

    pub fn serialized_name(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Step => "step",
            Self::EaseIn => "ease_in",
            Self::EaseOut => "ease_out",
            Self::EaseInOut => "ease_in_out",
        }
    }

    pub fn apply(self, value: f32) -> f32 {
        let t = value.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::Step => {
                if t < 1.0 {
                    0.0
                } else {
                    1.0
                }
            }
            Self::EaseIn => t * t,
            Self::EaseOut => 1.0 - (1.0 - t) * (1.0 - t),
            Self::EaseInOut => {
                if t < 0.5 {
                    2.0 * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(2) / 2.0
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Keyframe {
    pub time: i32,
    pub offset: [f64; 3],
    pub rotation: [f64; 3],
    pub easing: Option<Easing>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MotionAnimation {
    pub loop_: bool,
    pub duration: i32,
    pub keyframes: Vec<Keyframe>,
    pub easing: Easing,
    pub pivot: Option<[f64; 3]>,
    pub fill_speed: bool,
}

impl MotionAnimation {
    pub fn none() -> Self {
        Self {
            loop_: false,
            duration: 0,
            keyframes: Vec::new(),
            easing: Easing::Linear,
            pivot: None,
            fill_speed: false,
        }
    }

    pub fn speed_factor(&self, fill: f64) -> f64 {
        if self.fill_speed {
            1.0 + fill.clamp(0.0, 1.0)
        } else {
            1.0
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub offset: [f64; 3],
    pub rotation: [f64; 3],
    pub pivot: [f64; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct MultiblockMotion {
    pub id: String,
    pub keys: Vec<char>,
    pub preserve_nbt: bool,
    pub damage_entities: bool,
    pub damage: f32,
    pub damage_interval: i32,
    pub damage_source: String,
    pub animation: MotionAnimation,
}

impl MultiblockMotion {
    pub fn has_key(&self, symbol: char) -> bool {
        self.keys.contains(&symbol)
    }

    pub fn sample(&self, elapsed_ticks: f64, size_x: i32, size_y: i32, size_z: i32) -> Transform {
        let pivot = self.animation.pivot.unwrap_or([
            f64::from(size_x) / 2.0,
            f64::from(size_y) / 2.0,
            f64::from(size_z) / 2.0,
        ]);
        let frames = &self.animation.keyframes;
        let duration = self.animation.duration;
        let zero = Transform {
            offset: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0],
            pivot,
        };
        if duration <= 0 || frames.is_empty() {
            return zero;
        }
        let duration_f = f64::from(duration);
        let elapsed = if self.animation.loop_ {
            let rem = elapsed_ticks % duration_f;
            (rem + duration_f) % duration_f
        } else {
            elapsed_ticks.min(duration_f)
        };
        let mut previous = &frames[0];
        let mut next: Option<&Keyframe> = None;
        for frame in &frames[1..] {
            if elapsed < f64::from(frame.time) {
                next = Some(frame);
                break;
            }
            previous = frame;
        }
        let Some(next) = next else {
            return Transform {
                offset: previous.offset,
                rotation: previous.rotation,
                pivot,
            };
        };
        let span = next.time - previous.time;
        let t = if span <= 0 {
            1.0f32
        } else {
            // Java: `(float) (elapsed - previous.time) / span` (float / int).
            ((elapsed - f64::from(previous.time)) as f32) / (span as f32)
        };
        let easing = next.easing.unwrap_or(self.animation.easing);
        let eased = easing.apply(t);
        Transform {
            offset: lerp3(previous.offset, next.offset, eased),
            rotation: lerp3(previous.rotation, next.rotation, eased),
            pivot,
        }
    }
}

fn lerp3(from: [f64; 3], to: [f64; 3], delta: f32) -> [f64; 3] {
    let d = f64::from(delta);
    [
        from[0] + (to[0] - from[0]) * d,
        from[1] + (to[1] - from[1]) * d,
        from[2] + (to[2] - from[2]) * d,
    ]
}

// ---------------------------------------------------------------------------
// Itens no mundo (world_items)
// ---------------------------------------------------------------------------

/// `MultiblockWorldItem.MAX_ENTRIES`.
pub const MAX_WORLD_ITEMS: usize = 32;

/// `ItemDisplayContext` do Minecraft (nomes do `StringRepresentable.CODEC`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemDisplayContext {
    None,
    ThirdPersonLeftHand,
    ThirdPersonRightHand,
    FirstPersonLeftHand,
    FirstPersonRightHand,
    Head,
    Gui,
    Ground,
    Fixed,
    OnShelf,
}

impl ItemDisplayContext {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "none" => Some(Self::None),
            "third_person_left_hand" => Some(Self::ThirdPersonLeftHand),
            "third_person_right_hand" => Some(Self::ThirdPersonRightHand),
            "first_person_left_hand" => Some(Self::FirstPersonLeftHand),
            "first_person_right_hand" => Some(Self::FirstPersonRightHand),
            "head" => Some(Self::Head),
            "gui" => Some(Self::Gui),
            "ground" => Some(Self::Ground),
            "fixed" => Some(Self::Fixed),
            "on_shelf" => Some(Self::OnShelf),
            _ => None,
        }
    }

    pub fn serialized_name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ThirdPersonLeftHand => "third_person_left_hand",
            Self::ThirdPersonRightHand => "third_person_right_hand",
            Self::FirstPersonLeftHand => "first_person_left_hand",
            Self::FirstPersonRightHand => "first_person_right_hand",
            Self::Head => "head",
            Self::Gui => "gui",
            Self::Ground => "ground",
            Self::Fixed => "fixed",
            Self::OnShelf => "on_shelf",
        }
    }
}

/// `MultiblockWorldItem.Transform`: offset/rotation (graus)/scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldItemTransform {
    pub offset: [f64; 3],
    pub rotation: [f64; 3],
    pub scale: [f64; 3],
}

impl WorldItemTransform {
    pub fn identity() -> Self {
        Self {
            offset: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
        }
    }
}

/// `MultiblockWorldItem.Sample`: transformacao final para o renderer, com o
/// `pivot` relativo ao centro do item.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldItemSample {
    pub offset: [f64; 3],
    pub rotation: [f64; 3],
    pub scale: [f64; 3],
    pub pivot: [f64; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorldItemIdleKeyframe {
    pub time: i32,
    pub offset: [f64; 3],
    pub rotation: [f64; 3],
    pub scale: [f64; 3],
    pub easing: Option<Easing>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorldItemIdleAnimation {
    pub loop_: bool,
    pub duration: i32,
    pub easing: Easing,
    pub keyframes: Vec<WorldItemIdleKeyframe>,
}

impl WorldItemIdleAnimation {
    /// `IdleAnimation.NONE`.
    pub fn none() -> Self {
        Self {
            loop_: false,
            duration: 0,
            easing: Easing::Linear,
            keyframes: Vec::new(),
        }
    }

    pub fn sample(&self, elapsed_ticks: f64) -> WorldItemTransform {
        if self.duration <= 0 || self.keyframes.is_empty() {
            return WorldItemTransform::identity();
        }
        let duration = f64::from(self.duration);
        let elapsed = if self.loop_ {
            ((elapsed_ticks % duration) + duration) % duration
        } else {
            elapsed_ticks.clamp(0.0, duration)
        };
        let frames = &self.keyframes;
        let mut previous = &frames[0];
        let mut next: Option<&WorldItemIdleKeyframe> = None;
        for frame in &frames[1..] {
            if elapsed < f64::from(frame.time) {
                next = Some(frame);
                break;
            }
            previous = frame;
        }
        let Some(next) = next else {
            return WorldItemTransform {
                offset: previous.offset,
                rotation: previous.rotation,
                scale: previous.scale,
            };
        };
        let span = next.time - previous.time;
        let t = if span <= 0 {
            1.0f32
        } else {
            ((elapsed - f64::from(previous.time)) / f64::from(span)) as f32
        };
        let eased = next.easing.unwrap_or(self.easing).apply(t);
        WorldItemTransform {
            offset: lerp3(previous.offset, next.offset, eased),
            rotation: lerp3(previous.rotation, next.rotation, eased),
            scale: lerp3(previous.scale, next.scale, eased),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorldItemCraftingKeyframe {
    pub progress: f32,
    pub offset: [f64; 3],
    pub rotation: [f64; 3],
    pub scale: [f64; 3],
    pub easing: Option<Easing>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorldItemCraftingAnimation {
    pub easing: Easing,
    pub keyframes: Vec<WorldItemCraftingKeyframe>,
}

impl WorldItemCraftingAnimation {
    /// `CraftingAnimation.NONE`.
    pub fn none() -> Self {
        Self {
            easing: Easing::Linear,
            keyframes: Vec::new(),
        }
    }

    pub fn sample(&self, progress: f32) -> WorldItemTransform {
        if self.keyframes.is_empty() {
            return WorldItemTransform::identity();
        }
        let clamped = progress.clamp(0.0, 1.0);
        let frames = &self.keyframes;
        let mut previous = &frames[0];
        if clamped <= previous.progress {
            return WorldItemTransform {
                offset: previous.offset,
                rotation: previous.rotation,
                scale: previous.scale,
            };
        }
        for next in &frames[1..] {
            if clamped < next.progress {
                let span = next.progress - previous.progress;
                let t = if span <= 0.0 {
                    1.0f32
                } else {
                    (clamped - previous.progress) / span
                };
                let eased = next.easing.unwrap_or(self.easing).apply(t);
                return WorldItemTransform {
                    offset: lerp3(previous.offset, next.offset, eased),
                    rotation: lerp3(previous.rotation, next.rotation, eased),
                    scale: lerp3(previous.scale, next.scale, eased),
                };
            }
            previous = next;
        }
        WorldItemTransform {
            offset: previous.offset,
            rotation: previous.rotation,
            scale: previous.scale,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MultiblockWorldItem {
    pub id: String,
    pub slot: String,
    pub render_type: ItemDisplayContext,
    pub pos: [f64; 3],
    pub size: [f64; 3],
    pub rotation: [f64; 3],
    pub spin: [f64; 3],
    pub pivot: Option<[f64; 3]>,
    pub idle: Option<WorldItemIdleAnimation>,
    pub crafting: Option<WorldItemCraftingAnimation>,
}

impl MultiblockWorldItem {
    pub fn has_crafting_animation(&self) -> bool {
        self.crafting.is_some()
    }

    /// `MultiblockWorldItem.evaluate`.
    pub fn evaluate(
        &self,
        elapsed_ticks: f64,
        crafting_progress: f32,
        processing: bool,
        formed: bool,
    ) -> WorldItemSample {
        let mut animation = WorldItemTransform::identity();
        if processing {
            if let Some(crafting) = &self.crafting {
                animation = crafting.sample(crafting_progress);
            }
        } else if formed {
            if let Some(idle) = &self.idle {
                animation = idle.sample(elapsed_ticks);
            }
        }
        let spin_x = (self.spin[0] * elapsed_ticks) % 360.0;
        let spin_y = (self.spin[1] * elapsed_ticks) % 360.0;
        let spin_z = (self.spin[2] * elapsed_ticks) % 360.0;
        WorldItemSample {
            offset: [
                self.pos[0] + animation.offset[0],
                self.pos[1] + animation.offset[1],
                self.pos[2] + animation.offset[2],
            ],
            rotation: [
                self.rotation[0] + animation.rotation[0] + spin_x,
                self.rotation[1] + animation.rotation[1] + spin_y,
                self.rotation[2] + animation.rotation[2] + spin_z,
            ],
            scale: [
                self.size[0] * animation.scale[0],
                self.size[1] * animation.scale[1],
                self.size[2] * animation.scale[2],
            ],
            pivot: self.pivot.unwrap_or([0.0, 0.0, 0.0]),
        }
    }
}

// ---------------------------------------------------------------------------
// Pattern
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct PatternCell {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub symbol: char,
    pub matcher: Option<BlockMatcher>,
    pub anchor: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpgradeCell {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub symbol: char,
}

#[derive(Clone, Debug)]
pub struct MultiblockPattern {
    pub cells: Vec<PatternCell>,
    pub upgrade_cells: Vec<UpgradeCell>,
    pub anchor_offset: [i32; 3],
    pub anchor: char,
    pub upgrade_key: Option<char>,
    pub size_x: i32,
    pub size_y: i32,
    pub size_z: i32,
}

impl MultiblockPattern {
    pub fn has_upgrade_key(&self) -> bool {
        self.upgrade_key.is_some()
    }

    pub fn upgrade_key(&self) -> char {
        self.upgrade_key.unwrap_or('\0')
    }

    pub fn has_structural_symbol(&self, symbol: char) -> bool {
        self.cells
            .iter()
            .any(|cell| !cell.anchor && cell.symbol == symbol)
    }

    pub fn origin(&self, controller_pos: [i32; 3], rotation: StructureRotation) -> [i32; 3] {
        let rotated = rotate_offset(self.anchor_offset, rotation);
        [
            controller_pos[0] - rotated[0],
            controller_pos[1] - rotated[1],
            controller_pos[2] - rotated[2],
        ]
    }

    pub fn anchor_pos(&self, controller_pos: [i32; 3], rotation: StructureRotation) -> [i32; 3] {
        let origin = self.origin(controller_pos, rotation);
        let rotated = rotate_offset(self.anchor_offset, rotation);
        [
            origin[0] + rotated[0],
            origin[1] + rotated[1],
            origin[2] + rotated[2],
        ]
    }

    pub fn members(&self, controller_pos: [i32; 3], rotation: StructureRotation) -> Vec<[i32; 3]> {
        let origin = self.origin(controller_pos, rotation);
        let mut members = Vec::with_capacity(self.cells.len().saturating_sub(1));
        for cell in &self.cells {
            if cell.anchor {
                continue;
            }
            let offset = rotate_offset([cell.x, cell.y, cell.z], rotation);
            members.push([origin[0] + offset[0], origin[1] + offset[1], origin[2] + offset[2]]);
        }
        members
    }

    pub fn upgrade_members(
        &self,
        controller_pos: [i32; 3],
        rotation: StructureRotation,
    ) -> Vec<[i32; 3]> {
        if self.upgrade_cells.is_empty() {
            return Vec::new();
        }
        let origin = self.origin(controller_pos, rotation);
        let mut positions = Vec::with_capacity(self.upgrade_cells.len());
        for cell in &self.upgrade_cells {
            let offset = rotate_offset([cell.x, cell.y, cell.z], rotation);
            positions.push([origin[0] + offset[0], origin[1] + offset[1], origin[2] + offset[2]]);
        }
        positions
    }

    pub fn matches(
        &self,
        query: &dyn BlockQuery,
        origin: [i32; 3],
        rotation: StructureRotation,
        ignored_symbols: &HashSet<char>,
    ) -> bool {
        for cell in &self.cells {
            if cell.anchor || ignored_symbols.contains(&cell.symbol) {
                continue;
            }
            let offset = rotate_offset([cell.x, cell.y, cell.z], rotation);
            let pos = [origin[0] + offset[0], origin[1] + offset[1], origin[2] + offset[2]];
            let Some(state) = query.block_state(pos) else {
                return false;
            };
            let Some(matcher) = &cell.matcher else {
                return false;
            };
            if !matcher.matches(query, state, rotation) {
                return false;
            }
        }
        true
    }
}

// ---------------------------------------------------------------------------
// Definicao
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct MultiblockDefinition {
    pub id: String,
    pub schema_version: i32,
    pub mtype: MultiblockType,
    pub priority: i32,
    pub tier: i32,
    pub pattern: MultiblockPattern,
    pub upgrades: Vec<MultiblockUpgrade>,
    pub motions: Vec<MultiblockMotion>,
    pub world_items: Vec<MultiblockWorldItem>,
    pub inventory_rows: i32,
    pub item_slots: Vec<ItemSlot>,
    pub energy: Option<EnergyCapability>,
    pub fluid_tanks: Vec<FluidTank>,
    pub gui: Option<MultiblockGui>,
    pub sounds: MultiblockSounds,
    pub textures: MultiblockTextures,
    pub model: MultiblockModel,
    pub shape: MultiblockShape,
    pub capability_ports: CapabilityPorts,
    pub resource_configs: BTreeMap<String, serde_json::Value>,
    pub resource_tanks: BTreeMap<String, Vec<ResourceTankInfo>>,
    /// Bloco `recipe` cru da definicao, quando presente (o `ControllerRecipePack` le).
    pub recipe: Option<serde_json::Value>,
}

impl MultiblockDefinition {
    pub fn display_translation_key(&self) -> String {
        let (namespace, path) = self.id.split_once(':').unwrap_or(("minecraft", &self.id));
        format!("multiblock.{namespace}.{path}")
    }

    pub fn fallback_name(&self) -> String {
        let (_, path) = self.id.split_once(':').unwrap_or(("minecraft", &self.id));
        fallback_name(path)
    }

    pub fn motion_keys(&self) -> HashSet<char> {
        let mut keys = HashSet::new();
        for motion in &self.motions {
            keys.extend(motion.keys.iter().copied());
        }
        keys
    }

    pub fn has_crafting_world_items(&self) -> bool {
        self.world_items
            .iter()
            .any(MultiblockWorldItem::has_crafting_animation)
    }

    /// `MultiblockDefinition.itemSlotIndex(id)`: id do slot de item ou -1.
    /// Sem `item_slots`, o inventario padrao usa `slot_0..slot_N`.
    pub fn item_slot_index(&self, id: &str) -> i32 {
        if id.trim().is_empty() {
            return -1;
        }
        if self.item_slots.is_empty() {
            let size = self.inventory_size();
            for index in 0..size {
                if format!("slot_{index}") == id {
                    return index;
                }
            }
            return -1;
        }
        for (index, slot) in self.item_slots.iter().enumerate() {
            if slot.id == id {
                return index as i32;
            }
        }
        -1
    }

    pub fn upgrade_key(&self) -> Option<char> {
        self.pattern.upgrade_key
    }

    pub fn inventory_size(&self) -> i32 {
        if self.item_slots.is_empty() {
            self.inventory_rows * 9
        } else {
            self.item_slots.len() as i32
        }
    }

    pub fn resource_tanks(&self, kind: &str) -> &[ResourceTankInfo] {
        self.resource_tanks
            .get(kind)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn resource_kinds(&self) -> Vec<&str> {
        self.resource_tanks.keys().map(String::as_str).collect()
    }

    pub fn origin(&self, controller_pos: [i32; 3], rotation: StructureRotation) -> [i32; 3] {
        self.pattern.origin(controller_pos, rotation)
    }

    pub fn members(&self, controller_pos: [i32; 3], rotation: StructureRotation) -> Vec<[i32; 3]> {
        self.pattern.members(controller_pos, rotation)
    }

    pub fn upgrade_members(
        &self,
        controller_pos: [i32; 3],
        rotation: StructureRotation,
    ) -> Vec<[i32; 3]> {
        self.pattern.upgrade_members(controller_pos, rotation)
    }

    pub fn matches(
        &self,
        query: &dyn BlockQuery,
        controller_pos: [i32; 3],
        rotation: StructureRotation,
        anchor_block: BlockKey,
        ignored_symbols: &HashSet<char>,
    ) -> bool {
        let origin = self.origin(controller_pos, rotation);
        let anchor_pos = self.pattern.anchor_pos(controller_pos, rotation);
        match query.block_state(anchor_pos) {
            Some(state) if state.block() == anchor_block => {}
            _ => return false,
        }
        self.pattern
            .matches(query, origin, rotation, ignored_symbols)
    }
}

pub fn fallback_name(path: &str) -> String {
    let mut name = String::with_capacity(path.len());
    for word in path.split('_') {
        if word.is_empty() {
            continue;
        }
        if !name.is_empty() {
            name.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            name.extend(first.to_uppercase());
            name.push_str(&chars.as_str().to_lowercase());
        }
    }
    if name.is_empty() {
        path.to_string()
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn assert_bonus(actual: UpgradeBonus, multiplier: f64, flat: f64) {
        assert!(
            (actual.multiplier - multiplier).abs() < 1.0e-9,
            "multiplier {} != {multiplier}",
            actual.multiplier
        );
        assert!(
            (actual.flat - flat).abs() < 1.0e-9,
            "flat {} != {flat}",
            actual.flat
        );
    }

    #[test]
    fn upgrade_bonus_sanitizes_like_java() {
        assert_eq!(
            UpgradeBonus::new(f64::NAN, f64::INFINITY),
            UpgradeBonus {
                multiplier: 1.0,
                flat: 0.0,
            }
        );
        assert_eq!(
            UpgradeBonus::new(f64::NEG_INFINITY, f64::NAN),
            UpgradeBonus {
                multiplier: 1.0,
                flat: 0.0,
            }
        );
        assert_eq!(
            UpgradeBonus::new(-2.0, 3.0),
            UpgradeBonus {
                multiplier: 0.0,
                flat: 3.0,
            }
        );
        assert!(UpgradeBonus::IDENTITY.is_identity());
        assert!(!UpgradeBonus::new(1.0, 0.01).is_identity());
        assert!(!UpgradeBonus::new(0.5, 0.0).is_identity());
    }

    #[test]
    fn counted_caps_negative_and_max_blocks() {
        let boost = upgrade(UpgradeModifier::Output, UpgradeMode::Additive, 0.5, 3);
        assert_eq!(boost.counted(-5), 0);
        assert_eq!(boost.counted(0), 0);
        assert_eq!(boost.counted(2), 2);
        assert_eq!(boost.counted(3), 3);
        assert_eq!(boost.counted(99), 3);
    }

    #[test]
    fn combine_matches_java_for_all_modes_and_modifiers() {
        let upgrades = vec![
            upgrade(UpgradeModifier::Output, UpgradeMode::Additive, 0.5, 3),
            upgrade(UpgradeModifier::Output, UpgradeMode::Multiplicative, 0.5, 5),
            upgrade(UpgradeModifier::Output, UpgradeMode::Flat, 2.0, 2),
            upgrade(UpgradeModifier::Speed, UpgradeMode::Additive, 0.25, 2),
            upgrade(UpgradeModifier::Speed, UpgradeMode::Multiplicative, 0.25, 2),
            upgrade(UpgradeModifier::Speed, UpgradeMode::Flat, 1.0, 1),
            upgrade(UpgradeModifier::Energy, UpgradeMode::Additive, 1.5, 1),
            upgrade(UpgradeModifier::Efficiency, UpgradeMode::Flat, 0.25, 3),
            upgrade(UpgradeModifier::Thread, UpgradeMode::Additive, 1.5, 1),
            upgrade(UpgradeModifier::Damage, UpgradeMode::Flat, 3.0, 2),
        ];
        let counts = vec![2, 4, 1, 5, 3, 2, 1, 2, 1, 2];

        // Output: additive 2*0.5 = 1; multiplicative 1.5^4 = 5.0625;
        // multiplier (1+1)*5.0625 = 10.125; flat 1*2 = 2.
        assert_bonus(
            upgrade_math::combine(&upgrades, UpgradeModifier::Output, &counts),
            10.125,
            2.0,
        );
        // Speed: additive 2*0.25 = 0.5 (max_blocks 2); multiplicative
        // 0.75^2 = 0.5625 (counted 2); multiplier (1-0.5)*0.5625 = 0.28125;
        // flat 1*1 = 1.
        assert_bonus(
            upgrade_math::combine(&upgrades, UpgradeModifier::Speed, &counts),
            0.28125,
            1.0,
        );
        // Energy: (1 - 1.5) * 1 = -0.5 clampado em 0.
        assert_bonus(
            upgrade_math::combine(&upgrades, UpgradeModifier::Energy, &counts),
            0.0,
            0.0,
        );
        // Efficiency: multiplicador identidade, flat 2*0.25 = 0.5.
        assert_bonus(
            upgrade_math::combine(&upgrades, UpgradeModifier::Efficiency, &counts),
            1.0,
            0.5,
        );
        // Thread: (1 + 1*1.5) = 2.5.
        assert_bonus(
            upgrade_math::combine(&upgrades, UpgradeModifier::Thread, &counts),
            2.5,
            0.0,
        );
        // Damage: multiplicador identidade, flat 2*3 = 6.
        assert_bonus(
            upgrade_math::combine(&upgrades, UpgradeModifier::Damage, &counts),
            1.0,
            6.0,
        );

        // Vazio ou counts vazio devolve identidade; counts menor que upgrades
        // limita o laco (Math.min) e ignorar modificador diferente.
        assert!(upgrade_math::combine(&[], UpgradeModifier::Output, &counts).is_identity());
        assert!(upgrade_math::combine(&upgrades, UpgradeModifier::Output, &[]).is_identity());
        let short = vec![2];
        assert_bonus(
            upgrade_math::combine(&upgrades[..3], UpgradeModifier::Output, &short),
            2.0,
            0.0,
        );
    }

    #[test]
    fn scale_output_matches_java_rounding_and_extra_roll() {
        let identity = UpgradeBonus::IDENTITY;
        let no_rng = || -> f64 { panic!("next_double nao deveria ser chamado") };

        assert_eq!(
            upgrade_math::scale_output(0, identity, true, no_rng),
            upgrade_math::ScaledAmount {
                whole: 0,
                extra: false,
            }
        );
        assert_eq!(
            upgrade_math::scale_output(-3, identity, true, no_rng),
            upgrade_math::ScaledAmount {
                whole: 0,
                extra: false,
            }
        );
        // Inteiro exato: nao chama RNG mesmo com roll_extra.
        assert_eq!(
            upgrade_math::scale_output(3, identity, true, no_rng),
            upgrade_math::ScaledAmount {
                whole: 3,
                extra: false,
            }
        );

        // 3 * 1.5 = 4.5 -> whole 4; fracao 0.5; extra se nextDouble() < 0.5.
        let bonus = UpgradeBonus::new(1.5, 0.0);
        assert_eq!(
            upgrade_math::scale_output(3, bonus, false, no_rng),
            upgrade_math::ScaledAmount {
                whole: 4,
                extra: false,
            }
        );
        assert_eq!(
            upgrade_math::scale_output(3, bonus, true, || 0.49),
            upgrade_math::ScaledAmount {
                whole: 4,
                extra: true,
            }
        );
        assert_eq!(
            upgrade_math::scale_output(3, bonus, true, || 0.5),
            upgrade_math::ScaledAmount {
                whole: 4,
                extra: false,
            }
        );

        // Flat entra na conta: 3 * 1.0 + 2.0 = 5.
        assert_eq!(
            upgrade_math::scale_output(3, UpgradeBonus::new(1.0, 2.0), true, no_rng),
            upgrade_math::ScaledAmount {
                whole: 5,
                extra: false,
            }
        );
        // Fracao <= EPSILON nao rola extra.
        assert_eq!(
            upgrade_math::scale_output(1, UpgradeBonus::new(1.0, 1.0e-10), true, no_rng),
            upgrade_math::ScaledAmount {
                whole: 1,
                extra: false,
            }
        );
        // Bonus zerado ainda garante whole >= 1.
        assert_eq!(
            upgrade_math::scale_output(5, UpgradeBonus::new(0.0, 0.0), true, no_rng),
            upgrade_math::ScaledAmount {
                whole: 1,
                extra: false,
            }
        );
        // Overflow satura em Integer.MAX_VALUE como o Java.
        assert_eq!(
            upgrade_math::scale_output(10, UpgradeBonus::new(1.0e12, 0.0), false, no_rng),
            upgrade_math::ScaledAmount {
                whole: i32::MAX,
                extra: false,
            }
        );
    }

    #[test]
    fn effective_ticks_energy_input_and_damage_match_java() {
        // effectiveTicks: ceil(exact - EPSILON), minimo 1, 0 para time <= 0.
        assert_eq!(upgrade_math::effective_ticks(0, UpgradeBonus::IDENTITY), 0);
        assert_eq!(upgrade_math::effective_ticks(-4, UpgradeBonus::IDENTITY), 0);
        assert_eq!(
            upgrade_math::effective_ticks(10, UpgradeBonus::IDENTITY),
            10
        );
        assert_eq!(
            upgrade_math::effective_ticks(10, UpgradeBonus::new(0.5, 0.0)),
            5
        );
        assert_eq!(
            upgrade_math::effective_ticks(10, UpgradeBonus::new(0.75, 0.0)),
            8
        );
        assert_eq!(
            upgrade_math::effective_ticks(10, UpgradeBonus::new(0.75, 1.0)),
            7
        );
        assert_eq!(
            upgrade_math::effective_ticks(10, UpgradeBonus::new(0.0, 0.0)),
            1
        );

        // effectiveEnergy: mesma regra, em long.
        assert_eq!(upgrade_math::effective_energy(0, UpgradeBonus::IDENTITY), 0);
        assert_eq!(
            upgrade_math::effective_energy(-100, UpgradeBonus::IDENTITY),
            0
        );
        assert_eq!(
            upgrade_math::effective_energy(100, UpgradeBonus::new(0.5, 0.0)),
            50
        );
        assert_eq!(
            upgrade_math::effective_energy(10, UpgradeBonus::new(0.25, 0.0)),
            3
        );
        assert_eq!(
            upgrade_math::effective_energy(10, UpgradeBonus::new(0.75, 1.0)),
            7
        );
        assert_eq!(
            upgrade_math::effective_energy(10, UpgradeBonus::new(0.0, 0.0)),
            1
        );

        // scaledInput: base * efficiency.multiplier - flat, ceil, minimo 1.
        assert_eq!(
            upgrade_math::scaled_input(0, UpgradeBonus::new(0.5, 0.0)),
            0
        );
        assert_eq!(
            upgrade_math::scaled_input(-2, UpgradeBonus::new(0.5, 0.0)),
            0
        );
        assert_eq!(
            upgrade_math::scaled_input(10, UpgradeBonus::new(0.5, 0.0)),
            5
        );
        assert_eq!(
            upgrade_math::scaled_input(10, UpgradeBonus::new(0.5, 1.0)),
            4
        );
        assert_eq!(
            upgrade_math::scaled_input(10, UpgradeBonus::new(0.5, 0.0)),
            5
        );
        assert_eq!(
            upgrade_math::scaled_input(5, UpgradeBonus::new(0.5, 0.0)),
            3
        );
        assert_eq!(
            upgrade_math::scaled_input(3, UpgradeBonus::new(0.0, 0.0)),
            1
        );

        // scaledDamage: base <= 0 -> 0; nao finito devolve a base; clampa >= 0.
        assert_eq!(
            upgrade_math::scaled_damage(0.0, UpgradeBonus::new(2.0, 0.0)),
            0.0
        );
        assert_eq!(
            upgrade_math::scaled_damage(4.0, UpgradeBonus::new(1.5, 2.0)),
            8.0
        );
        assert_eq!(
            upgrade_math::scaled_damage(4.0, UpgradeBonus::new(0.0, 0.0)),
            0.0
        );
        assert_eq!(
            upgrade_math::scaled_damage(
                4.0,
                UpgradeBonus {
                    multiplier: f64::INFINITY,
                    flat: 0.0,
                }
            ),
            4.0
        );
        assert_eq!(
            upgrade_math::scaled_damage(
                4.0,
                UpgradeBonus {
                    multiplier: 1.0,
                    flat: -10.0,
                }
            ),
            0.0
        );
    }

    #[test]
    fn threads_rounds_caps_and_matches_java_int_overflow() {
        assert_eq!(upgrade_math::threads(UpgradeBonus::IDENTITY), 1);
        assert_eq!(upgrade_math::threads(UpgradeBonus::new(0.5, 0.0)), 1);
        assert_eq!(upgrade_math::threads(UpgradeBonus::new(2.0, 0.0)), 2);
        assert_eq!(upgrade_math::threads(UpgradeBonus::new(2.5, 0.0)), 2);
        assert_eq!(upgrade_math::threads(UpgradeBonus::new(3.0, 0.0)), 3);
        assert_eq!(upgrade_math::threads(UpgradeBonus::new(1.0, 2.0)), 3);
        assert_eq!(upgrade_math::threads(UpgradeBonus::new(100.0, 0.0)), 64);
        // Bonus absurdo: `(int)` satura em i32::MAX, `1 +` envolve em debug e
        // release como no Java; o chamador normaliza para 1.
        assert_eq!(
            upgrade_math::threads(UpgradeBonus::new(1.0e300, 0.0)),
            i32::MIN
        );
    }

    #[test]
    fn pattern_upgrade_members_applies_anchor_and_rotation() {
        let pattern = MultiblockPattern {
            cells: vec![PatternCell {
                x: 0,
                y: 0,
                z: 0,
                symbol: 'A',
                matcher: None,
                anchor: true,
            }],
            upgrade_cells: vec![
                UpgradeCell {
                    x: 1,
                    y: 0,
                    z: 0,
                    symbol: 'U',
                },
                UpgradeCell {
                    x: 0,
                    y: 1,
                    z: 2,
                    symbol: 'U',
                },
            ],
            anchor_offset: [2, 1, 0],
            anchor: 'A',
            upgrade_key: Some('U'),
            size_x: 3,
            size_y: 2,
            size_z: 3,
        };
        // Sem rotacao: origem = (10,64,5) - (2,1,0) = (8,63,5).
        assert_eq!(
            pattern.upgrade_members([10, 64, 5], StructureRotation::None),
            vec![[9, 63, 5], [8, 64, 7]]
        );
        // Clockwise90: anchor (2,1,0) -> (0,1,2); origem = (10,63,3);
        // celula (1,0,0) -> (0,0,1); celula (0,1,2) -> (-2,1,0).
        assert_eq!(
            pattern.upgrade_members([10, 64, 5], StructureRotation::Clockwise90),
            vec![[10, 63, 4], [8, 64, 3]]
        );
        // Sem celulas de upgrade nao ha membros.
        let no_upgrades = MultiblockPattern {
            upgrade_cells: Vec::new(),
            ..pattern
        };
        assert!(no_upgrades
            .upgrade_members([10, 64, 5], StructureRotation::Clockwise90)
            .is_empty());
    }
}
