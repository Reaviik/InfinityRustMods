//! Preview de estrutura (9.37): porte de `MultiblockStructureData`,
//! `MultiblockPreview` e da parte pura de `MultiblockDiorama`.
//!
//! O Java le os registros do jogo (`BuiltInRegistries.BLOCK`/`ITEM`) e monta
//! as celulas/materiais da definicao para o preview da JEI. Aqui o mesmo
//! calculo passa por [`BlockQuery`], entao roda tanto no cliente real quanto
//! em testes com um mundo falso. O `MultiblockPreview` e' um widget de tela
//! (camadas, giro, visao de boosters, tooltips e cliques); o `MultiblockDiorama`
//! fornece os limites/escala/estado animado que o desenho 3D consome.
//!
//! Limitacoes documentadas:
//! - No Java `MultiblockPreview`/`MultiblockDiorama`/`MultiblockStructureData`
//!   so' sao usados pela categoria JEI (`MultiblockStructureCategory`), que
//!   esta' fora de escopo; aqui a parte pura (estrutura, camadas, giro,
//!   boosters, tooltips, cliques, bounds/escala/estado animado) existe e e'
//!   testada, sem render 3D real de modelos no diorama (mesma lacuna de
//!   tessellacao de P2-2: sem `BlockState -> BlockStateId`/quads assados). O
//!   preview do mundo em `preview_render.rs` e' o caminho ativo.
//! - `ItemStack` do Horizon nao tem estado vazio (`NonZeroU32`), entao o
//!   controlador ausente e' `None` em [`MultiblockStructureData::controller`]
//!   (equivalente ao `ItemStack.EMPTY` do Java).
//! - O listener de toggle (`setToggleListener`) e' representado pelo retorno de
//!   [`MultiblockPreview::click`]: o chamador compara [`MultiblockPreview::booster_view`]
//!   apos um `Toggled` para atualizar os slots de materiais.
//! - O relogio da animacao (`System.currentTimeMillis`) nao existe no wasm:
//!   [`animation_time`] recebe o tempo em milissegundos (o chamador usa
//!   `ClientHost::millis()`, equivalente ao `System.currentTimeMillis` Java).
//! - A tela do Java (identidade do `Screen` no mapa `hovered`) vira um
//!   `screen_id` opaco escolhido pelo chamador.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use mod_api::text::{Text, TextStyle};
use mod_api::{BlockKey, BlockState, ItemKey, ItemStack, StructureRotation};

use crate::assembly;
use crate::components;
use crate::content;
use crate::definitions::types::{
    BlockMatcher, MatcherKind, MultiblockDefinition, MultiblockPattern, UpgradeModifier,
};
use crate::query::BlockQuery;

// ---------------------------------------------------------------------------
// MultiblockStructureData
// ---------------------------------------------------------------------------

/// `MultiblockStructureData.Cell`.
#[derive(Clone, Debug)]
pub struct StructureCell {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub anchor: bool,
    pub states: Vec<BlockState>,
    pub stacks: Vec<ItemStack>,
}

impl StructureCell {
    pub fn layer(&self) -> i32 {
        self.y
    }
}

/// `MultiblockStructureData.Material`. `description` e' o `Component` do Java
/// (`#tag` literal ou `gui.infinity_nexus_multiblock.jei.booster.<modifier>`).
#[derive(Clone, Debug)]
pub struct StructureMaterial {
    pub stacks: Vec<ItemStack>,
    pub count: i32,
    pub description: Option<Text>,
}

/// `MultiblockStructureData`.
#[derive(Clone, Debug)]
pub struct MultiblockStructureData {
    pub definition: MultiblockDefinition,
    pub cells: Vec<StructureCell>,
    pub booster_cells: Vec<StructureCell>,
    pub structure_materials: Vec<StructureMaterial>,
    pub booster_materials: Vec<StructureMaterial>,
    /// `ItemStack.EMPTY` do Java representado por `None`.
    pub controller: Option<ItemStack>,
}

impl MultiblockStructureData {
    /// `create(MultiblockDefinition)`: usa o bloco controlador do mod.
    pub fn create(query: &dyn BlockQuery, definition: &MultiblockDefinition) -> Self {
        let controller = query.block_key(content::CONTROLLER);
        Self::create_with_controller(query, definition, controller)
    }

    /// `create(MultiblockDefinition, @Nullable Block)`: `controller_block`
    /// `None` equivale ao `block == null` do Java (stack vazio e sem estados).
    pub fn create_with_controller(
        query: &dyn BlockQuery,
        definition: &MultiblockDefinition,
        controller_block: Option<BlockKey>,
    ) -> Self {
        let mut cells: Vec<StructureCell> = Vec::new();
        let mut materials: Vec<(MaterialKey, MaterialBuilder)> = Vec::new();
        let controller = controller_stack(query, controller_block, &definition.id);
        let controller_states = controller_states(query, controller_block);

        for cell in &definition.pattern.cells {
            if cell.anchor {
                let controller_stacks = match &controller {
                    Some(stack) => vec![stack.clone()],
                    None => Vec::new(),
                };
                cells.push(StructureCell {
                    x: cell.x,
                    y: cell.y,
                    z: cell.z,
                    anchor: true,
                    states: controller_states.clone(),
                    stacks: controller_stacks,
                });
                continue;
            }

            let Some(matcher) = cell.matcher.as_ref() else {
                // Celula sem matcher nunca aparece numa definicao valida; o
                // Java manteria a celula vazia (sem estados/pilhas).
                cells.push(StructureCell {
                    x: cell.x,
                    y: cell.y,
                    z: cell.z,
                    anchor: false,
                    states: Vec::new(),
                    stacks: Vec::new(),
                });
                continue;
            };
            let display = matcher_display(query, matcher);
            let mut states = display.states;
            let mut stacks = display.stacks;
            if states.is_empty() && stacks.is_empty() {
                if let Some(representative) =
                    assembly::representative_state(query, matcher, StructureRotation::None)
                {
                    states = vec![representative];
                    stacks = item_stacks_for_block(query, representative.block());
                }
            }

            cells.push(StructureCell {
                x: cell.x,
                y: cell.y,
                z: cell.z,
                anchor: false,
                states: states.clone(),
                stacks: stacks.clone(),
            });

            let material_stacks = if stacks.is_empty() {
                item_stacks_for_states(query, &states)
            } else {
                stacks
            };
            let resolved = if material_stacks.is_empty() {
                barrier_stack(query).into_iter().collect()
            } else {
                material_stacks
            };
            let key = material_key(query, matcher, &states, &resolved);
            let description = matcher_description(matcher);
            let index = match materials.iter().position(|(existing, _)| *existing == key) {
                Some(index) => index,
                None => {
                    materials.push((
                        key,
                        MaterialBuilder {
                            stacks: resolved,
                            description,
                            count: 0,
                        },
                    ));
                    materials.len() - 1
                }
            };
            materials[index].1.count += 1;
        }

        let structure_materials = materials
            .into_iter()
            .map(|(_, builder)| StructureMaterial {
                stacks: builder.stacks,
                count: builder.count,
                description: builder.description,
            })
            .collect();

        let mut booster_cells = Vec::new();
        if let Some(anchor) = cells.iter().find(|cell| cell.anchor) {
            booster_cells.push(anchor.clone());
        }
        let upgrades = &definition.upgrades;
        let upgrade_cells = &definition.pattern.upgrade_cells;
        if !upgrades.is_empty() {
            for (index, upgrade_cell) in upgrade_cells.iter().enumerate() {
                let matcher = &upgrades[index % upgrades.len()].matcher;
                booster_cells.push(display_cell(query, upgrade_cell.x, upgrade_cell.y, upgrade_cell.z, matcher));
            }
        }

        let mut booster_materials = Vec::new();
        if !upgrades.is_empty() {
            let mut boosters: Vec<(MaterialKey, MaterialBuilder)> = Vec::new();
            for upgrade in upgrades {
                let matcher = &upgrade.matcher;
                let display = matcher_display(query, matcher);
                let mut states = display.states;
                let mut stacks = display.stacks;
                if states.is_empty() && stacks.is_empty() {
                    if let Some(representative) =
                        assembly::representative_state(query, matcher, StructureRotation::None)
                    {
                        states = vec![representative];
                        stacks = item_stacks_for_block(query, representative.block());
                    }
                }
                let mut resolved = if stacks.is_empty() {
                    item_stacks_for_states(query, &states)
                } else {
                    stacks
                };
                if resolved.is_empty() {
                    resolved = barrier_stack(query).into_iter().collect();
                }
                let key = material_key(query, matcher, &states, &resolved);
                let existing = boosters.iter().position(|(existing, _)| *existing == key);
                match existing {
                    None => boosters.push((
                        key,
                        MaterialBuilder {
                            stacks: resolved,
                            description: Some(modifier_description(upgrade.modifier)),
                            count: upgrade.max_blocks,
                        },
                    )),
                    Some(index) => {
                        let builder = &mut boosters[index].1;
                        builder.count = builder.count.max(upgrade.max_blocks);
                    }
                }
            }
            booster_materials = boosters
                .into_iter()
                .map(|(_, builder)| StructureMaterial {
                    stacks: builder.stacks,
                    count: builder.count,
                    description: builder.description,
                })
                .collect();
        }

        Self {
            definition: definition.clone(),
            cells,
            booster_cells,
            structure_materials,
            booster_materials,
            controller,
        }
    }

    /// `hasBoosters`: upgrades nao vazios e celulas de upgrade no pattern.
    pub fn has_boosters(&self) -> bool {
        !self.definition.upgrades.is_empty()
            && !self.definition.pattern.upgrade_cells.is_empty()
    }

    pub fn controller(&self) -> Option<&ItemStack> {
        self.controller.as_ref()
    }

    /// Celulas da visao normal ou de boosters (`viewCells`).
    pub fn view_cells(&self, booster_view: bool) -> &[StructureCell] {
        if booster_view {
            &self.booster_cells
        } else {
            &self.cells
        }
    }
}

struct MaterialBuilder {
    stacks: Vec<ItemStack>,
    description: Option<Text>,
    count: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum MatcherSignature {
    Block(String),
    Tag(String),
    BlockState(String, Vec<(String, String)>),
    TagState(String, Vec<(String, String)>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum MaterialKey {
    Item(ItemKey),
    Block(BlockKey),
    Matcher(MatcherSignature),
}

pub(crate) fn matcher_signature(matcher: &BlockMatcher) -> MatcherSignature {
    match &matcher.kind {
        MatcherKind::Block { block_id } => MatcherSignature::Block(block_id.clone()),
        MatcherKind::Tag { tag_id } => MatcherSignature::Tag(tag_id.clone()),
        MatcherKind::BlockState {
            block_id,
            properties,
            ..
        } => MatcherSignature::BlockState(block_id.clone(), properties.clone()),
        MatcherKind::TagState {
            tag_id,
            properties,
            ..
        } => MatcherSignature::TagState(tag_id.clone(), properties.clone()),
    }
}

/// `BlockMatcher.Display`: estados, pilhas e descricao resolvidos pelo
/// registro do host.
#[derive(Clone, Debug, Default)]
pub struct MatcherDisplay {
    pub states: Vec<BlockState>,
    pub stacks: Vec<ItemStack>,
    pub description: Option<Text>,
}

/// `BlockMatcher.of`/`tag`/`state`/`TagStateMatcher.display()`. Matchers de
/// tag/tag+estado varrem `query.block_keys()` filtrando por
/// `block_in_tag` (equivalente a `BuiltInRegistries.BLOCK.getTagOrEmpty`).
pub fn matcher_display(query: &dyn BlockQuery, matcher: &BlockMatcher) -> MatcherDisplay {
    match &matcher.kind {
        MatcherKind::Block { block_id } => {
            let Some(block) = query.block_key(block_id) else {
                return MatcherDisplay::default();
            };
            let mut states = Vec::new();
            if let Some(state) = query.block_state_default(block) {
                states.push(state);
            }
            MatcherDisplay {
                states,
                stacks: item_stacks_for_block(query, block),
                description: None,
            }
        }
        MatcherKind::BlockState {
            block_id,
            properties,
            ..
        } => {
            let Some(block) = query.block_key(block_id) else {
                return MatcherDisplay::default();
            };
            let Some(base) = state_with_properties(query, block, properties) else {
                return MatcherDisplay::default();
            };
            MatcherDisplay {
                states: vec![base],
                stacks: item_stacks_for_block(query, base.block()),
                description: None,
            }
        }
        MatcherKind::Tag { tag_id } => {
            let mut states = Vec::new();
            let mut stacks = Vec::new();
            for block in query.block_keys() {
                if query.block_in_tag(block, tag_id) != Some(true) {
                    continue;
                }
                if let Some(state) = query.block_state_default(block) {
                    states.push(state);
                }
                stacks.extend(item_stacks_for_block(query, block));
            }
            MatcherDisplay {
                states,
                stacks,
                description: Some(Text::literal(format!("#{tag_id}"))),
            }
        }
        MatcherKind::TagState {
            tag_id,
            properties,
            ..
        } => {
            let mut states = Vec::new();
            let mut stacks = Vec::new();
            for block in query.block_keys() {
                if query.block_in_tag(block, tag_id) != Some(true) {
                    continue;
                }
                let Some(state) = state_with_properties(query, block, properties) else {
                    continue;
                };
                states.push(state);
                if let Some(stack) = item_stack_for_block(query, block) {
                    if !stacks.iter().any(|existing: &ItemStack| existing.item() == stack.item()) {
                        stacks.push(stack);
                    }
                }
            }
            MatcherDisplay {
                states,
                stacks,
                description: Some(Text::literal(format!("#{tag_id}"))),
            }
        }
    }
}

fn state_with_properties(
    query: &dyn BlockQuery,
    block: BlockKey,
    properties: &[(String, String)],
) -> Option<BlockState> {
    let mut state = query.block_state_default(block)?;
    for (name, value) in properties {
        state = query.state_with_property(state, name, value)?;
    }
    Some(state)
}

fn air_item(query: &dyn BlockQuery) -> Option<ItemKey> {
    query.item_key("minecraft:air")
}

fn barrier_item(query: &dyn BlockQuery) -> Option<ItemKey> {
    query.item_key("minecraft:barrier")
}

fn item_stack_for_block(query: &dyn BlockQuery, block: BlockKey) -> Option<ItemStack> {
    let item = query.block_item(block)?;
    if air_item(query) == Some(item) {
        return None;
    }
    Some(ItemStack::of(item))
}

fn item_stacks_for_block(query: &dyn BlockQuery, block: BlockKey) -> Vec<ItemStack> {
    item_stack_for_block(query, block).into_iter().collect()
}

fn item_stacks_for_states(query: &dyn BlockQuery, states: &[BlockState]) -> Vec<ItemStack> {
    let mut stacks = Vec::new();
    let air = air_item(query);
    for state in states {
        let Some(item) = query.block_item(state.block()) else {
            continue;
        };
        if air == Some(item) {
            continue;
        }
        if !stacks.iter().any(|existing: &ItemStack| existing.item() == item) {
            stacks.push(ItemStack::of(item));
        }
    }
    stacks
}

fn barrier_stack(query: &dyn BlockQuery) -> Option<ItemStack> {
    barrier_item(query).map(ItemStack::of)
}

fn material_key(
    query: &dyn BlockQuery,
    matcher: &BlockMatcher,
    states: &[BlockState],
    stacks: &[ItemStack],
) -> MaterialKey {
    if let Some(stack) = stacks.first() {
        let item = stack.item();
        if air_item(query) != Some(item) && barrier_item(query) != Some(item) {
            return MaterialKey::Item(item);
        }
    }
    if let Some(state) = states.first() {
        return MaterialKey::Block(state.block());
    }
    MaterialKey::Matcher(matcher_signature(matcher))
}

fn matcher_description(matcher: &BlockMatcher) -> Option<Text> {
    match &matcher.kind {
        MatcherKind::Tag { tag_id } | MatcherKind::TagState { tag_id, .. } => {
            Some(Text::literal(format!("#{tag_id}")))
        }
        MatcherKind::Block { .. } | MatcherKind::BlockState { .. } => None,
    }
}

fn modifier_description(modifier: UpgradeModifier) -> Text {
    let key = format!(
        "gui.infinity_nexus_multiblock.jei.booster.{}",
        modifier.id()
    );
    let fallback = match modifier {
        UpgradeModifier::Output => "Output booster",
        UpgradeModifier::Speed => "Speed booster",
        UpgradeModifier::Energy => "Energy booster",
        UpgradeModifier::Efficiency => "Input booster",
        UpgradeModifier::Thread => "Thread booster",
        UpgradeModifier::Damage => "Damage booster",
    };
    Text::translate_with_fallback(key, fallback, Vec::new())
}

fn display_cell(
    query: &dyn BlockQuery,
    x: i32,
    y: i32,
    z: i32,
    matcher: &BlockMatcher,
) -> StructureCell {
    let display = matcher_display(query, matcher);
    let mut states = display.states;
    let mut stacks = display.stacks;
    if states.is_empty() && stacks.is_empty() {
        if let Some(representative) =
            assembly::representative_state(query, matcher, StructureRotation::None)
        {
            states = vec![representative];
            stacks = item_stacks_for_block(query, representative.block());
        }
    }
    StructureCell {
        x,
        y,
        z,
        anchor: false,
        states,
        stacks,
    }
}

pub(crate) fn is_controller_block(query: &dyn BlockQuery, block: BlockKey) -> bool {
    query.block_is(block, content::CONTROLLER)
        || query.block_key(content::CONTROLLER) == Some(block)
}

fn controller_states(query: &dyn BlockQuery, controller_block: Option<BlockKey>) -> Vec<BlockState> {
    let Some(block) = controller_block else {
        return Vec::new();
    };
    if !is_controller_block(query, block) {
        return Vec::new();
    }
    let Some(mut state) = query.block_state_default(block) else {
        return Vec::new();
    };
    for property in ["formed", "processing"] {
        if query.state_property(state, property).is_some() {
            if let Some(updated) = query.state_with_property(state, property, "false") {
                state = updated;
            }
        }
    }
    vec![state]
}

fn controller_stack(
    query: &dyn BlockQuery,
    controller_block: Option<BlockKey>,
    definition_id: &str,
) -> Option<ItemStack> {
    let block = controller_block?;
    let item = query.block_item(block)?;
    if air_item(query) == Some(item) {
        return None;
    }
    let stack = ItemStack::of(item);
    if is_controller_block(query, block) {
        Some(components::with_definition(stack, definition_id))
    } else {
        Some(stack)
    }
}

// ---------------------------------------------------------------------------
// MultiblockPreview
// ---------------------------------------------------------------------------

pub const PREVIEW_BAR: i32 = 14;
pub const ANIMATION_PERIOD_MS: i64 = 36_000;
pub const FRAME_COLOR: u32 = 0xFF8A_6C04;
pub const BACK_COLOR: u32 = 0xFF0B_0B0B;
pub const BAR_BACK_COLOR: u32 = 0xFF15_1515;
pub const TEXT_COLOR: u32 = 0xFFE8_D8A8;
pub const MUTED_COLOR: u32 = 0xFF9A_9A9A;
pub const ARROW_COLOR: u32 = 0xFFD8_C690;
pub const ARROW_HOVER_COLOR: u32 = 0xFFFF_E680;
pub const ARROW_WIDTH: i32 = 16;
pub const TOGGLE_SIZE: i32 = 14;
pub const TOGGLE_MARGIN: i32 = 2;
pub const TOGGLE_BACK_COLOR: u32 = 0xFF1B_1B1B;
pub const TOGGLE_BACK_HOVER_COLOR: u32 = 0xFF3A_3A3A;

const MUTED_TEXT_COLOR: &str = "#9A9A9A";

/// `MultiblockPreview.animationTime()`: milissegundos modulo 36 s divididos
/// por 50 (ticks).
pub fn animation_time(now_millis: i64) -> f32 {
    (now_millis % ANIMATION_PERIOD_MS) as f32 / 50.0
}

/// `Mth.wrapDegrees`.
pub fn wrap_degrees(value: f32) -> f32 {
    let mut wrapped = value % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// Resultado de [`MultiblockPreview::click`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewClick {
    None,
    Toggled { booster_view: bool },
    LayerChanged { layer: i32 },
}

impl PreviewClick {
    pub fn is_consumed(self) -> bool {
        !matches!(self, Self::None)
    }
}

#[derive(Clone)]
struct PreviewInner {
    structure: MultiblockStructureData,
    layer: i32,
    yaw: f32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    booster_view: bool,
    screen: Option<u64>,
}

#[derive(Clone)]
struct HoveredPreview {
    screen: u64,
    preview_id: u64,
    preview: MultiblockPreview,
}

static NEXT_PREVIEW_ID: AtomicU64 = AtomicU64::new(1);
static HOVERED: Mutex<Option<HoveredPreview>> = Mutex::new(None);

/// `MultiblockPreview`. E' um handle clonavel para o estado (o `hovered`
/// estatico do Java guarda uma referencia ao mesmo objeto).
#[derive(Clone)]
pub struct MultiblockPreview {
    id: u64,
    inner: Arc<Mutex<PreviewInner>>,
}

impl MultiblockPreview {
    pub fn new(structure: MultiblockStructureData) -> Self {
        Self {
            id: NEXT_PREVIEW_ID.fetch_add(1, Ordering::Relaxed),
            inner: Arc::new(Mutex::new(PreviewInner {
                structure,
                layer: -1,
                yaw: 0.0,
                x: 0,
                y: 0,
                width: 0,
                height: 0,
                booster_view: false,
                screen: None,
            })),
        }
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, PreviewInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// `MultiblockPreview.hoveredOn(screen)`.
    pub fn hovered_on(screen: u64) -> Option<MultiblockPreview> {
        let guard = HOVERED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard
            .as_ref()
            .filter(|hovered| hovered.screen == screen)
            .map(|hovered| hovered.preview.clone())
    }

    /// `MultiblockPreview.clearHovered(screen)`.
    pub fn clear_hovered(screen: u64) {
        let mut guard = HOVERED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard
            .as_ref()
            .is_some_and(|hovered| hovered.screen == screen)
        {
            *guard = None;
        }
    }

    /// Limpa o hover de qualquer tela (logout/troca de mundo).
    pub fn clear_all_hovered() {
        let mut guard = HOVERED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = None;
    }

    pub fn structure(&self) -> MultiblockStructureData {
        self.inner().structure.clone()
    }

    pub fn definition(&self) -> MultiblockDefinition {
        self.inner().structure.definition.clone()
    }

    pub fn has_boosters(&self) -> bool {
        self.inner().structure.has_boosters()
    }

    pub fn layer(&self) -> i32 {
        self.inner().layer
    }

    pub fn yaw(&self) -> f32 {
        self.inner().yaw
    }

    pub fn booster_view(&self) -> bool {
        self.inner().booster_view
    }

    pub fn screen(&self) -> Option<u64> {
        self.inner().screen
    }

    pub fn bounds(&self) -> (i32, i32, i32, i32) {
        let inner = self.inner();
        (inner.x, inner.y, inner.width, inner.height)
    }

    /// Atualiza a area ocupada e a tela atual e recalcula o hover, como o
    /// inicio de `MultiblockPreview.render`.
    pub fn begin_render(
        &self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        screen_id: u64,
        mouse_x: f64,
        mouse_y: f64,
    ) {
        {
            let mut inner = self.inner();
            inner.x = x;
            inner.y = y;
            inner.width = width;
            inner.height = height;
            inner.screen = Some(screen_id);
        }
        let over = self.over_scene(mouse_x, mouse_y);
        let mut hovered = HOVERED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if over {
            *hovered = Some(HoveredPreview {
                screen: screen_id,
                preview_id: self.id,
                preview: self.clone(),
            });
        } else if hovered
            .as_ref()
            .is_some_and(|hovered| hovered.preview_id == self.id)
        {
            *hovered = None;
        }
    }

    fn scene_bottom(&self, inner: &PreviewInner) -> i32 {
        inner.y + inner.height - PREVIEW_BAR
    }

    /// Fills do quadro/fundo/barra (`render` linhas 91-93).
    pub fn frame_fills(&self) -> Vec<([f32; 4], u32)> {
        let inner = self.inner();
        let scene_bottom = self.scene_bottom(&inner);
        let bar_height = (inner.y + inner.height - 1) - scene_bottom;
        vec![
            (
                [
                    inner.x as f32,
                    inner.y as f32,
                    inner.width as f32,
                    inner.height as f32,
                ],
                FRAME_COLOR,
            ),
            (
                [
                    (inner.x + 1) as f32,
                    (inner.y + 1) as f32,
                    (inner.width - 2) as f32,
                    (scene_bottom - inner.y - 1) as f32,
                ],
                BACK_COLOR,
            ),
            (
                [
                    (inner.x + 1) as f32,
                    scene_bottom as f32,
                    (inner.width - 2) as f32,
                    bar_height as f32,
                ],
                BAR_BACK_COLOR,
            ),
        ]
    }

    pub fn over_scene(&self, mouse_x: f64, mouse_y: f64) -> bool {
        let inner = self.inner();
        let scene_bottom = self.scene_bottom(&inner);
        mouse_x >= f64::from(inner.x)
            && mouse_x < f64::from(inner.x + inner.width)
            && mouse_y >= f64::from(inner.y)
            && mouse_y < f64::from(scene_bottom)
    }

    pub fn over_arrow(&self, mouse_x: f64, mouse_y: f64, right: bool) -> bool {
        let inner = self.inner();
        let ax = if right {
            inner.x + inner.width - ARROW_WIDTH - 2
        } else {
            inner.x + 2
        };
        let top = inner.y + inner.height - PREVIEW_BAR;
        mouse_x >= f64::from(ax)
            && mouse_x < f64::from(ax + ARROW_WIDTH)
            && mouse_y >= f64::from(top)
            && mouse_y < f64::from(inner.y + inner.height)
    }

    pub fn over_toggle(&self, mouse_x: f64, mouse_y: f64) -> bool {
        let inner = self.inner();
        if !inner.structure.has_boosters() {
            return false;
        }
        let bx = inner.x + inner.width - TOGGLE_SIZE - TOGGLE_MARGIN;
        let by = inner.y + TOGGLE_MARGIN;
        mouse_x >= f64::from(bx)
            && mouse_x < f64::from(bx + TOGGLE_SIZE)
            && mouse_y >= f64::from(by)
            && mouse_y < f64::from(by + TOGGLE_SIZE)
    }

    /// `MultiblockPreview.tooltip`: devolve as linhas do tooltip sob o mouse.
    pub fn tooltip(&self, mouse_x: f64, mouse_y: f64) -> Option<Vec<Text>> {
        if self.over_toggle(mouse_x, mouse_y) {
            return self.toggle_tooltip();
        }
        let booster_view = self.inner().booster_view;
        if booster_view {
            if self.over_scene(mouse_x, mouse_y) {
                return Some(vec![muted(Text::translate_with_fallback(
                    "gui.infinity_nexus_multiblock.structure.hint.boosters",
                    "Place boosters in the highlighted cells around the controller",
                    Vec::new(),
                ))]);
            }
            return None;
        }
        if self.over_arrow(mouse_x, mouse_y, false) {
            return Some(vec![Text::translate_with_fallback(
                "gui.infinity_nexus_multiblock.structure.previous",
                "Previous layer",
                Vec::new(),
            )]);
        }
        if self.over_arrow(mouse_x, mouse_y, true) {
            return Some(vec![Text::translate_with_fallback(
                "gui.infinity_nexus_multiblock.structure.next",
                "Next layer",
                Vec::new(),
            )]);
        }
        if self.over_scene(mouse_x, mouse_y) {
            return Some(vec![muted(Text::translate_with_fallback(
                "gui.infinity_nexus_multiblock.structure.hint",
                "Drag to rotate | Scroll for layers",
                Vec::new(),
            ))]);
        }
        None
    }

    /// `MultiblockPreview.toggleTooltip`.
    pub fn toggle_tooltip(&self) -> Option<Vec<Text>> {
        if !self.has_boosters() {
            return None;
        }
        Some(vec![if self.booster_view() {
            Text::translate_with_fallback(
                "gui.infinity_nexus_multiblock.structure.show_structure",
                "Show structure",
                Vec::new(),
            )
        } else {
            Text::translate_with_fallback(
                "gui.infinity_nexus_multiblock.structure.show_boosters",
                "Show boosters",
                Vec::new(),
            )
        }])
    }

    pub fn toggle_size() -> i32 {
        TOGGLE_SIZE
    }

    pub fn toggle_margin() -> i32 {
        TOGGLE_MARGIN
    }

    /// Fills locais (0..14) do botao de toggle; vazio sem boosters.
    pub fn toggle_button_fills(&self, hovered: bool) -> Vec<([f32; 4], u32)> {
        if !self.has_boosters() {
            return Vec::new();
        }
        vec![
            ([0.0, 0.0, 14.0, 14.0], FRAME_COLOR),
            (
                [1.0, 1.0, 12.0, 12.0],
                if hovered {
                    TOGGLE_BACK_HOVER_COLOR
                } else {
                    TOGGLE_BACK_COLOR
                },
            ),
        ]
    }

    /// Texto do botao de toggle (`"S"` na visao de boosters, `"B"` na normal).
    pub fn toggle_label(&self) -> &'static str {
        if self.booster_view() {
            "S"
        } else {
            "B"
        }
    }

    pub fn toggle_label_color(hovered: bool) -> u32 {
        if hovered {
            ARROW_HOVER_COLOR
        } else {
            TEXT_COLOR
        }
    }

    /// Texto e cor da legenda da barra inferior.
    pub fn layer_label(&self) -> Option<(Text, u32)> {
        let inner = self.inner();
        if inner.booster_view {
            return None;
        }
        let count = inner.structure.definition.pattern.size_y;
        if inner.layer == -1 {
            Some((
                Text::translate_with_fallback(
                    "gui.infinity_nexus_multiblock.structure.complete",
                    "Full structure",
                    Vec::new(),
                ),
                MUTED_COLOR,
            ))
        } else {
            Some((
                Text::translate_with_fallback(
                    "gui.infinity_nexus_multiblock.structure.layer",
                    "Layer %s / %s",
                    vec![
                        Text::literal((inner.layer + 1).to_string()),
                        Text::literal(count.to_string()),
                    ],
                ),
                TEXT_COLOR,
            ))
        }
    }

    /// Texto centralizado da barra na visao de boosters.
    pub fn booster_title(&self) -> Option<Text> {
        if !self.booster_view() {
            return None;
        }
        Some(Text::translate_with_fallback(
            "gui.infinity_nexus_multiblock.structure.boosters",
            "Boosters",
            Vec::new(),
        ))
    }

    /// Pips das camadas (`count` quadradinhos 3x3 a 4 px).
    pub fn layer_pips(&self) -> Vec<([f32; 4], u32)> {
        let inner = self.inner();
        if inner.booster_view {
            return Vec::new();
        }
        let count = inner.structure.definition.pattern.size_y;
        if count <= 0 {
            return Vec::new();
        }
        let scene_bottom = self.scene_bottom(&inner);
        let pips_width = count * 4 - 1;
        let px = inner.x + inner.width - 16 - 4 - pips_width;
        let mut pips = Vec::with_capacity(count as usize);
        for index in 0..count {
            let color = if inner.layer == -1 || index <= inner.layer {
                ARROW_HOVER_COLOR
            } else {
                ARROW_COLOR
            };
            pips.push((
                [
                    (px + index * 4) as f32,
                    (scene_bottom + 7 - 1) as f32,
                    3.0,
                    3.0,
                ],
                color,
            ));
        }
        pips
    }

    /// Fills de uma seta (`MultiblockPreview.arrow`), em coordenadas de tela.
    pub fn arrow_fills(ax: i32, top: i32, right: bool, hovered: bool) -> Vec<([f32; 4], u32)> {
        let color = if hovered {
            ARROW_HOVER_COLOR
        } else {
            ARROW_COLOR
        };
        let cy = top + 7;
        let mut fills = Vec::with_capacity(4);
        for index in 0..4 {
            let col = if right { ax + 6 + index } else { ax + 9 - index };
            let y = cy - 3 + index;
            let height = 7 - 2 * index;
            fills.push(([col as f32, y as f32, 1.0, height as f32], color));
        }
        fills
    }

    /// Fills das duas setas da barra (esq/dir) conforme hover do mouse.
    pub fn arrow_fill_parts(&self, mouse_x: f64, mouse_y: f64) -> Vec<([f32; 4], u32)> {
        let (x, width, scene_bottom) = {
            let inner = self.inner();
            if inner.booster_view {
                return Vec::new();
            }
            (
                inner.x,
                inner.width,
                self.scene_bottom(&inner),
            )
        };
        let left_hovered = self.over_arrow(mouse_x, mouse_y, false);
        let right_hovered = self.over_arrow(mouse_x, mouse_y, true);
        let mut fills = Vec::new();
        fills.extend(Self::arrow_fills(x + 2, scene_bottom, false, left_hovered));
        fills.extend(Self::arrow_fills(
            x + width - ARROW_WIDTH - 2,
            scene_bottom,
            true,
            right_hovered,
        ));
        fills
    }

    /// `MultiblockPreview.click`: toggle de boosters ou troca de camada.
    pub fn click(&self, mouse_x: f64, mouse_y: f64) -> PreviewClick {
        if self.over_toggle(mouse_x, mouse_y) {
            let mut inner = self.inner();
            inner.booster_view = !inner.booster_view;
            return PreviewClick::Toggled {
                booster_view: inner.booster_view,
            };
        }
        if self.booster_view() {
            return PreviewClick::None;
        }
        let count = self.inner().structure.definition.pattern.size_y;
        let right = self.over_arrow(mouse_x, mouse_y, true);
        let left = self.over_arrow(mouse_x, mouse_y, false);
        if !right && !left {
            return PreviewClick::None;
        }
        let mut inner = self.inner();
        if right {
            inner.layer = if inner.layer == -1 {
                0
            } else if inner.layer + 1 >= count {
                -1
            } else {
                inner.layer + 1
            };
        } else {
            inner.layer = if inner.layer == -1 {
                count - 1
            } else {
                inner.layer - 1
            };
        }
        PreviewClick::LayerChanged { layer: inner.layer }
    }

    /// `MultiblockPreview.scroll`: rola camadas sobre a cena.
    pub fn scroll(&self, mouse_x: f64, mouse_y: f64, amount: f64) -> bool {
        if self.booster_view() || !self.over_scene(mouse_x, mouse_y) || amount == 0.0 {
            return false;
        }
        let count = self.inner().structure.definition.pattern.size_y;
        let mut inner = self.inner();
        if amount > 0.0 {
            inner.layer = if inner.layer == -1 {
                0
            } else {
                (inner.layer + 1).min(count - 1)
            };
        } else {
            inner.layer = if inner.layer <= 0 { -1 } else { inner.layer - 1 };
        }
        true
    }

    /// `MultiblockPreview.drag`: gira o diorama com o arrasto horizontal.
    pub fn drag(&self, drag_x: f32) {
        let mut inner = self.inner();
        inner.yaw = wrap_degrees(inner.yaw + drag_x * 1.6);
    }

    /// `MultiblockPreview.hoveredOn` para uma tela, sem expor o `preview_id`.
    pub fn is_hovered_on(&self, screen: u64) -> bool {
        Self::hovered_on(screen)
            .is_some_and(|hovered| hovered.id == self.id)
    }

    /// Forca a camada (usado por testes/atalhos; nao existe no Java).
    pub fn set_layer(&self, layer: i32) {
        self.inner().layer = layer;
    }
}

/// Chave estavel da tela para o mapa `hovered` (`MultiblockPreview.screen`).
///
/// O Java guarda a referencia do objeto `Screen`; o SDK do Horizon so expoe
/// `ScreenView` (id/menu/titulo/rect/slots/mouse), sem identidade de instancia.
/// Usamos `id` + tipo de menu (FNV-1a): uma tela nova com o mesmo id/menu
/// substitui a anterior, e `on_screen_closing` limpa o hover antes da proxima
/// abrir. Limitacao documentada em P2-1/P2-3(d): duas telas sobrepostas com o
/// mesmo `id` e `menu` nao podem ser distinguidas por este hook.
pub fn screen_key(screen: &mod_api::ScreenView<'_>) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in screen
        .id
        .as_bytes()
        .iter()
        .chain(b"\0".iter())
        .chain(screen.menu.unwrap_or("").as_bytes().iter())
    {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// `InfinityNexusMultiblockClient.onMouseDragged` (prioridade HIGHEST):
/// botao esquerdo (0) sobre o preview em hover gira o diorama e cancela o
/// arrasto da tela. Evento ja cancelado/outro botao/sem hover nao cancela.
pub fn on_screen_mouse_dragged(
    screen: &mod_api::ScreenView<'_>,
    button: i32,
    delta: [f32; 2],
    cancelled: bool,
) -> bool {
    if cancelled || button != 0 {
        return false;
    }
    let Some(preview) = MultiblockPreview::hovered_on(screen_key(screen)) else {
        return false;
    };
    preview.drag(delta[0]);
    true
}

/// `InfinityNexusMultiblockClient.onScreenClosing`: limpa o hover da tela que
/// esta fechando (somente se for a dona do hover, como `clearHovered`).
pub fn on_screen_closing(screen: &mod_api::ScreenView<'_>) {
    MultiblockPreview::clear_hovered(screen_key(screen));
}

fn muted(text: Text) -> Text {
    let mut style = TextStyle::default();
    style.color = Some(MUTED_TEXT_COLOR.to_string());
    text.with_style(style)
}

// ---------------------------------------------------------------------------
// MultiblockDiorama (modelo)
// ---------------------------------------------------------------------------

pub const DIORAMA_TILT: f32 = 30.0;
const LIGHT: u32 = 0x00F0_00F0;

/// `MultiblockDiorama.Bounds`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DioramaBounds {
    pub min_x: i32,
    pub max_x: i32,
    pub min_y: i32,
    pub max_y: i32,
    pub min_z: i32,
    pub max_z: i32,
}

impl DioramaBounds {
    pub fn of_cells(cells: &[StructureCell]) -> Self {
        if cells.is_empty() {
            return Self {
                min_x: 0,
                max_x: 0,
                min_y: 0,
                max_y: 0,
                min_z: 0,
                max_z: 0,
            };
        }
        let mut bounds = Self {
            min_x: i32::MAX,
            max_x: i32::MIN,
            min_y: i32::MAX,
            max_y: i32::MIN,
            min_z: i32::MAX,
            max_z: i32::MIN,
        };
        for cell in cells {
            bounds.min_x = bounds.min_x.min(cell.x);
            bounds.max_x = bounds.max_x.max(cell.x);
            bounds.min_y = bounds.min_y.min(cell.y);
            bounds.max_y = bounds.max_y.max(cell.y);
            bounds.min_z = bounds.min_z.min(cell.z);
            bounds.max_z = bounds.max_z.max(cell.z);
        }
        bounds
    }

    /// `MultiblockDiorama.bounds`: na visao de boosters usa as celulas de
    /// booster; na normal usa o tamanho do pattern (0..size-1).
    pub fn of_structure(structure: &MultiblockStructureData, booster_view: bool) -> Self {
        if booster_view {
            return Self::of_cells(&structure.booster_cells);
        }
        let pattern = &structure.definition.pattern;
        Self {
            min_x: 0,
            max_x: pattern.size_x - 1,
            min_y: 0,
            max_y: pattern.size_y - 1,
            min_z: 0,
            max_z: pattern.size_z - 1,
        }
    }

    pub fn center_x(self) -> f32 {
        (self.min_x + self.max_x + 1) as f32 / 2.0
    }

    pub fn center_y(self) -> f32 {
        (self.min_y + self.max_y + 1) as f32 / 2.0
    }

    pub fn center_z(self) -> f32 {
        (self.min_z + self.max_z + 1) as f32 / 2.0
    }

    pub fn span_xz(self) -> f32 {
        let size_x = (self.max_x - self.min_x + 1) as f32;
        let size_z = (self.max_z - self.min_z + 1) as f32;
        (size_x * size_x + size_z * size_z).sqrt()
    }

    pub fn tall(self) -> f32 {
        let size_y = (self.max_y - self.min_y + 1) as f32;
        size_y * (std::f32::consts::PI / 6.0).cos()
            + self.span_xz() * (std::f32::consts::PI / 6.0).sin()
    }
}

/// `MultiblockDiorama.draw` (escala): a pose transforma `(x0,y0)`/`(x1,y1)`
/// em `(ax,ay)`/`(bx,by)`; o chamador passa esses cantos ja transformados.
pub fn diorama_scale(bounds: DioramaBounds, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let span = bounds.span_xz();
    let tall = bounds.tall();
    let by_width = (bx - ax) / (span * 1.05);
    let by_height = (by - ay) / (tall * 1.06 + 0.42);
    by_width.min(by_height)
}

/// `shownStack`: pilha animada da celula (`(int)(time / 20) % size`).
pub fn shown_stack(cell: &StructureCell, time: f32) -> Option<&ItemStack> {
    if cell.stacks.is_empty() {
        return None;
    }
    let index = ((time / 20.0) as i32).rem_euclid(cell.stacks.len() as i32) as usize;
    cell.stacks.get(index)
}

/// `MultiblockDiorama.previewState`: escolhe estado/pilha animada e aplica o
/// `facing` horizontal pela borda da celula no pattern.
pub fn preview_state(
    query: &dyn BlockQuery,
    cell: &StructureCell,
    pattern: &MultiblockPattern,
    time: f32,
) -> Option<BlockState> {
    let mut state = if !cell.states.is_empty() {
        let index = ((time / 20.0) as i32).rem_euclid(cell.states.len() as i32) as usize;
        cell.states.get(index).copied()
    } else if !cell.stacks.is_empty() {
        let stack = shown_stack(cell, time)?;
        let block = query.item_block(stack.item())?;
        query.block_state_default(block)
    } else {
        None
    }?;
    if query.state_property(state, "facing").is_some() {
        let facing = if cell.z == pattern.size_z - 1 {
            "south"
        } else if cell.z == 0 {
            "north"
        } else if cell.x == 0 {
            "west"
        } else if cell.x == pattern.size_x - 1 {
            "east"
        } else {
            "south"
        };
        if let Some(rotated) = query.state_with_property(state, "facing", facing) {
            state = rotated;
        }
    }
    Some(state)
}

/// Filtro de camada do loop do diorama: na visao normal com `layer >= 0`,
/// celulas acima da camada sao puladas.
pub fn cell_visible_in_layer(cell_y: i32, layer: i32, booster_view: bool) -> bool {
    booster_view || layer < 0 || cell_y <= layer
}

/// `yaw = time * 0.5 + TILT + state.yaw`.
pub fn diorama_yaw(time: f32, yaw: f32) -> f32 {
    time * 0.5 + DIORAMA_TILT + yaw
}

/// Constante de luz do diorama (`0x00F000F0`), usada no desenho.
pub const fn diorama_light() -> u32 {
    LIGHT
}

/// `MultiblockDiorama.Renderer.textureIsReadyToBlit`: o diorama reaproveita a
/// textura se estrutura/camada/yaw/escala/visao nao mudaram e o tempo avancou
/// menos de 1.0.
#[derive(Clone, Debug, PartialEq)]
pub struct DioramaRenderState {
    pub rendered_structure_id: Option<u64>,
    pub rendered_layer: i32,
    pub rendered_yaw: f32,
    pub rendered_scale: f32,
    pub rendered_time: f32,
    pub rendered_booster_view: bool,
}

impl Default for DioramaRenderState {
    fn default() -> Self {
        Self {
            rendered_structure_id: None,
            rendered_layer: i32::MIN,
            rendered_yaw: f32::NAN,
            rendered_scale: f32::NAN,
            rendered_time: f32::NAN,
            rendered_booster_view: false,
        }
    }
}

/// Estado que o diorama vai renderizar (equivalente ao `Diorama.State`).
#[derive(Clone, Copy, Debug)]
pub struct DioramaFrame {
    pub structure_id: u64,
    pub layer: i32,
    pub time: f32,
    pub yaw: f32,
    pub scale: f32,
    pub booster_view: bool,
}

impl DioramaRenderState {
    pub fn texture_is_ready_to_blit(&self, frame: &DioramaFrame) -> bool {
        self.rendered_structure_id == Some(frame.structure_id)
            && self.rendered_layer == frame.layer
            && self.rendered_yaw == frame.yaw
            && self.rendered_scale == frame.scale
            && self.rendered_booster_view == frame.booster_view
            && (frame.time - self.rendered_time).abs() < 1.0
    }

    /// Marca o frame como renderizado (equivale ao fim de `renderToTexture`).
    pub fn mark_rendered(&mut self, frame: &DioramaFrame) {
        self.rendered_structure_id = Some(frame.structure_id);
        self.rendered_layer = frame.layer;
        self.rendered_yaw = frame.yaw;
        self.rendered_scale = frame.scale;
        self.rendered_time = frame.time;
        self.rendered_booster_view = frame.booster_view;
    }
}

/// Cache de `MultiblockDiorama.Renderer`: limpa os modelos de bloco quando o
/// `BlockStateModelSet` muda e os itens quando a estrutura muda.
#[derive(Default, Debug)]
pub struct DioramaRendererCache {
    pub block_models_generation: Option<u64>,
    pub block_states: HashMap<BlockState, u32>,
    pub item_structure_id: Option<u64>,
    pub item_count: usize,
}

impl DioramaRendererCache {
    /// Prepara o cache para renderizar `structure_id` com a geracao atual do
    /// conjunto de modelos de bloco; devolve se algo foi limpo.
    pub fn prepare(&mut self, structure_id: u64, block_models_generation: u64) -> bool {
        let mut cleared = false;
        if self.item_structure_id != Some(structure_id) {
            self.block_states.clear();
            // Os itens do Java sao um IdentityHashMap; aqui o equivalente e'
            // limpar a contagem/modelos de itens ao trocar de estrutura.
            self.item_count = 0;
            self.item_structure_id = Some(structure_id);
            cleared = true;
        }
        if self.block_models_generation != Some(block_models_generation) {
            self.block_states.clear();
            self.block_models_generation = Some(block_models_generation);
            cleared = true;
        }
        cleared
    }

    pub fn clear(&mut self) {
        self.block_models_generation = None;
        self.block_states.clear();
        self.item_structure_id = None;
        self.item_count = 0;
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use mod_api::prelude::ItemsHost;
    use mod_api::testing::FakeHost;
    use mod_api::{Compound, Identifier};
    use horizon_mod_runtime::block_definitions::BlockDefinition;

    use super::*;
    use crate::definitions::types::{
        MatcherKind, MultiblockModel, MultiblockShape, MultiblockSounds, MultiblockTextures,
        MultiblockType, PatternCell, UpgradeCell, UpgradeMode, MultiblockUpgrade,
    };
    use crate::query::BlockQuery;

    struct Blocks {
        stone: BlockKey,
        planks: BlockKey,
        glass: BlockKey,
        controller: BlockKey,
        stone_state: BlockState,
        planks_state: BlockState,
        glass_state: BlockState,
        controller_state: BlockState,
    }

    fn blocks() -> &'static Blocks {
        use std::sync::OnceLock;
        static BLOCKS: OnceLock<Blocks> = OnceLock::new();
        BLOCKS.get_or_init(|| {
            let names = [
                "minecraft:stone",
                "minecraft:oak_planks",
                "minecraft:glass",
                content::CONTROLLER,
            ];
            let mut input = mod_api::__private::parts_installation::InstalledInput::default();
            for name in names {
                input
                    .registry_keys
                    .blocks
                    .request("infinity_nexus_multiblock", name)
                    .expect("request test block");
            }
            mod_api::__private::parts_installation::install(input);
            let definition = |_: &str| {
                BlockDefinition::new(&[&Default::default()], 0)
                    .map_err(|error| format!("{error:?}"))
            };
            mod_api::__private::resolve_block_keys(names, definition)
                .expect("resolve test blocks");
            let stone = mod_api::__private::block_key("minecraft:stone").expect("stone");
            let planks = mod_api::__private::block_key("minecraft:oak_planks").expect("planks");
            let glass = mod_api::__private::block_key("minecraft:glass").expect("glass");
            let controller =
                mod_api::__private::block_key(content::CONTROLLER).expect("controller");
            let state = |block: BlockKey| mod_api::BlockStateRecord::new(block, 0).into();
            Blocks {
                stone,
                planks,
                glass,
                controller,
                stone_state: state(stone),
                planks_state: state(planks),
                glass_state: state(glass),
                controller_state: state(controller),
            }
        })
    }

    struct PreviewWorld {
        blocks: &'static Blocks,
        items: HashMap<String, ItemKey>,
        block_items: HashMap<BlockKey, String>,
        item_blocks: HashMap<ItemKey, BlockKey>,
        tag_members: HashMap<String, Vec<BlockKey>>,
        block_order: Vec<BlockKey>,
        properties: HashMap<BlockState, Vec<(String, String)>>,
        with_property: HashMap<(BlockState, String, String), BlockState>,
        base_state: HashMap<BlockKey, BlockState>,
        no_registry: bool,
        /// Chamadas a `block_state_default` (para o fallback representativo).
        default_calls: RefCell<usize>,
    }

    impl PreviewWorld {
        fn new() -> Self {
            let blocks = blocks();
            let mut host = FakeHost::new();
            let item_ids = [
                "minecraft:stone",
                "minecraft:oak_planks",
                "minecraft:glass",
                "minecraft:air",
                "minecraft:barrier",
                "infinity_nexus_multiblock:multiblock_controller",
                "minecraft:stick",
            ];
            host.registries
                .resolve_items(
                    item_ids
                        .iter()
                        .map(|id| Identifier::parse(id).expect("item id")),
                )
                .expect("resolve items");
            let mut items = HashMap::new();
            for id in item_ids {
                items.insert(
                    id.to_string(),
                    host.item_key(&Identifier::parse(id).expect("item id"))
                        .expect("item key"),
                );
            }
            let mut block_items = HashMap::new();
            block_items.insert(blocks.stone, "minecraft:stone".to_string());
            block_items.insert(blocks.planks, "minecraft:oak_planks".to_string());
            block_items.insert(blocks.glass, "minecraft:glass".to_string());
            block_items.insert(
                blocks.controller,
                "infinity_nexus_multiblock:multiblock_controller".to_string(),
            );
            let mut item_blocks = HashMap::new();
            item_blocks.insert(items["minecraft:stone"], blocks.stone);
            item_blocks.insert(items["minecraft:oak_planks"], blocks.planks);
            item_blocks.insert(items["minecraft:glass"], blocks.glass);
            item_blocks.insert(
                items["infinity_nexus_multiblock:multiblock_controller"],
                blocks.controller,
            );
            let mut tag_members = HashMap::new();
            tag_members.insert(
                "minecraft:stone_bricks".to_string(),
                vec![blocks.stone, blocks.planks],
            );
            let mut base_state = HashMap::new();
            base_state.insert(blocks.stone, blocks.stone_state);
            base_state.insert(blocks.planks, blocks.planks_state);
            base_state.insert(blocks.glass, blocks.glass_state);
            base_state.insert(blocks.controller, blocks.controller_state);
            let mut properties = HashMap::new();
            properties.insert(
                blocks.controller_state,
                vec![
                    ("facing".to_string(), "north".to_string()),
                    ("formed".to_string(), "true".to_string()),
                    ("processing".to_string(), "true".to_string()),
                ],
            );
            let mut with_property = HashMap::new();
            // Estados sinteticos do controlador: ordinais 1/2/3 distinguem as
            // escritas de `formed`/`processing`.
            let new_state = |block: BlockKey, ordinal: u16| -> BlockState {
                mod_api::BlockStateRecord::new(block, ordinal).into()
            };
            let formed_false = new_state(blocks.controller, 1);
            let processing_false = new_state(blocks.controller, 2);
            let both_false = new_state(blocks.controller, 3);
            with_property.insert(
                (
                    blocks.controller_state,
                    "formed".to_string(),
                    "false".to_string(),
                ),
                formed_false,
            );
            with_property.insert(
                (
                    formed_false,
                    "processing".to_string(),
                    "false".to_string(),
                ),
                both_false,
            );
            with_property.insert(
                (
                    blocks.controller_state,
                    "processing".to_string(),
                    "false".to_string(),
                ),
                processing_false,
            );
            with_property.insert(
                (
                    processing_false,
                    "formed".to_string(),
                    "false".to_string(),
                ),
                both_false,
            );
            properties.insert(
                formed_false,
                vec![
                    ("facing".to_string(), "north".to_string()),
                    ("formed".to_string(), "false".to_string()),
                    ("processing".to_string(), "true".to_string()),
                ],
            );
            properties.insert(
                processing_false,
                vec![
                    ("facing".to_string(), "north".to_string()),
                    ("formed".to_string(), "true".to_string()),
                    ("processing".to_string(), "false".to_string()),
                ],
            );
            properties.insert(
                both_false,
                vec![
                    ("facing".to_string(), "north".to_string()),
                    ("formed".to_string(), "false".to_string()),
                    ("processing".to_string(), "false".to_string()),
                ],
            );
            // `oak_planks` tem `facing` na fixture para exercitar a regra
            // horizontal do `previewState`.
            properties.insert(
                blocks.planks_state,
                vec![("facing".to_string(), "north".to_string())],
            );
            Self {
                blocks,
                items,
                block_items,
                item_blocks,
                tag_members,
                block_order: vec![blocks.stone, blocks.planks, blocks.glass],
                properties,
                with_property,
                base_state,
                no_registry: false,
                default_calls: RefCell::new(0),
            }
        }

        fn with_props(mut self, state: BlockState, props: &[(&str, &str)]) -> Self {
            self.properties.insert(
                state,
                props
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.to_string()))
                    .collect(),
            );
            self
        }

        fn no_registry(mut self) -> Self {
            self.no_registry = true;
            self
        }
    }

    impl BlockQuery for PreviewWorld {
        fn block_state(&self, _pos: [i32; 3]) -> Option<BlockState> {
            None
        }
        fn block_state_id(&self, _name: &str) -> Option<BlockState> {
            None
        }
        fn block_state_default(&self, block: BlockKey) -> Option<BlockState> {
            *self.default_calls.borrow_mut() += 1;
            if self.no_registry {
                return None;
            }
            self.base_state.get(&block).copied()
        }
        fn block_in_tag(&self, block: BlockKey, tag: &str) -> Option<bool> {
            if self.no_registry {
                return None;
            }
            Some(
                self.tag_members
                    .get(tag)
                    .is_some_and(|members| members.contains(&block)),
            )
        }
        fn block_name(&self, block: BlockKey) -> Option<String> {
            if block == self.blocks.controller {
                Some(content::CONTROLLER.to_string())
            } else {
                self.block_items.get(&block).cloned()
            }
        }
        fn block_key(&self, id: &str) -> Option<BlockKey> {
            if self.no_registry {
                return None;
            }
            match id {
                "minecraft:stone" => Some(self.blocks.stone),
                "minecraft:oak_planks" => Some(self.blocks.planks),
                "minecraft:glass" => Some(self.blocks.glass),
                value if value == content::CONTROLLER => Some(self.blocks.controller),
                _ => None,
            }
        }
        fn block_keys(&self) -> Vec<BlockKey> {
            if self.no_registry {
                Vec::new()
            } else {
                self.block_order.clone()
            }
        }
        fn item_key(&self, id: &str) -> Option<ItemKey> {
            self.items.get(id).copied()
        }
        fn block_item(&self, block: BlockKey) -> Option<ItemKey> {
            self.block_items
                .get(&block)
                .and_then(|id| self.items.get(id).copied())
        }
        fn item_block(&self, item: ItemKey) -> Option<BlockKey> {
            self.item_blocks.get(&item).copied()
        }
        fn state_property(&self, state: BlockState, key: &str) -> Option<String> {
            self.properties
                .get(&state)
                .and_then(|props| props.iter().find(|(name, _)| name == key))
                .map(|(_, value)| value.clone())
        }
        fn state_with_property(
            &self,
            state: BlockState,
            key: &str,
            value: &str,
        ) -> Option<BlockState> {
            self.with_property
                .get(&(state, key.to_string(), value.to_string()))
                .copied()
                .or(Some(state))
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
            Some(0)
        }
        fn dimension(&self) -> &str {
            "minecraft:overworld"
        }
    }

    fn matcher_block(block_id: &str) -> BlockMatcher {
        BlockMatcher {
            kind: MatcherKind::Block {
                block_id: block_id.to_string(),
            },
        }
    }

    fn matcher_tag(tag_id: &str) -> BlockMatcher {
        BlockMatcher {
            kind: MatcherKind::Tag {
                tag_id: tag_id.to_string(),
            },
        }
    }

    fn matcher_state(block_id: &str, properties: &[(&str, &str)]) -> BlockMatcher {
        BlockMatcher {
            kind: MatcherKind::BlockState {
                block_id: block_id.to_string(),
                properties: properties
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.to_string()))
                    .collect(),
                cache: Arc::new(Mutex::new(None)),
            },
        }
    }

    fn matcher_tag_state(tag_id: &str, properties: &[(&str, &str)]) -> BlockMatcher {
        BlockMatcher {
            kind: MatcherKind::TagState {
                tag_id: tag_id.to_string(),
                properties: properties
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.to_string()))
                    .collect(),
                cache: Arc::new(Mutex::new(HashMap::new())),
            },
        }
    }

    fn pattern_cell(x: i32, y: i32, z: i32, symbol: char, matcher: Option<BlockMatcher>, anchor: bool) -> PatternCell {
        PatternCell {
            x,
            y,
            z,
            symbol,
            matcher,
            anchor,
        }
    }

    fn definition_with(
        cells: Vec<PatternCell>,
        upgrade_cells: Vec<UpgradeCell>,
        upgrades: Vec<MultiblockUpgrade>,
        size: [i32; 3],
    ) -> MultiblockDefinition {
        MultiblockDefinition {
            id: "test:structure".to_string(),
            schema_version: 1,
            mtype: MultiblockType::Storage,
            priority: 0,
            tier: 0,
            pattern: MultiblockPattern {
                cells,
                upgrade_cells,
                anchor_offset: [0, 0, 0],
                anchor: 'A',
                upgrade_key: None,
                size_x: size[0],
                size_y: size[1],
                size_z: size[2],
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
            capability_ports: Default::default(),
            resource_configs: Default::default(),
            resource_tanks: Default::default(),
            recipe: None,
        }
    }

    fn simple_definition() -> MultiblockDefinition {
        let cells = vec![
            pattern_cell(0, 0, 0, 'A', None, true),
            pattern_cell(1, 0, 0, 'B', Some(matcher_block("minecraft:stone")), false),
            pattern_cell(2, 0, 0, 'B', Some(matcher_block("minecraft:stone")), false),
            pattern_cell(0, 1, 0, 'T', Some(matcher_tag("minecraft:stone_bricks")), false),
            pattern_cell(1, 1, 0, 'C', Some(matcher_block("minecraft:glass")), false),
        ];
        definition_with(cells, Vec::new(), Vec::new(), [3, 2, 1])
    }

    #[test]
    fn structure_data_builds_cells_materials_and_controller_stack() {
        let world = PreviewWorld::new();
        let definition = simple_definition();
        let structure = MultiblockStructureData::create(&world, &definition);

        assert_eq!(structure.cells.len(), 5);
        let anchor = &structure.cells[0];
        assert!(anchor.anchor);
        assert_eq!((anchor.x, anchor.y, anchor.z), (0, 0, 0));
        // Controlador no preview usa o default com `formed=false` e
        // `processing=false` (estado sintetico 3 da fixture).
        let both_false: BlockState =
            mod_api::BlockStateRecord::new(world.blocks.controller, 3).into();
        assert_eq!(anchor.states, vec![both_false]);
        assert_eq!(anchor.layer(), 0);
        let controller = structure.controller().expect("controller stack");
        assert_eq!(controller.count(), 1);
        assert_eq!(
            controller.item(),
            world.items["infinity_nexus_multiblock:multiblock_controller"]
        );
        assert_eq!(
            crate::components::definition_of(controller).as_deref(),
            Some("test:structure")
        );

        // Celulas nao-anchor na ordem do pattern, com display do matcher.
        let stone = &structure.cells[1];
        assert_eq!((stone.x, stone.y, stone.z), (1, 0, 0));
        assert_eq!(stone.states, vec![world.blocks.stone_state]);
        assert_eq!(stone.stacks.len(), 1);
        assert_eq!(stone.stacks[0].item(), world.items["minecraft:stone"]);

        // Matcher de tag: estados/pilhas de todos os blocos da tag, descricao #tag.
        let tag_cell = &structure.cells[3];
        assert_eq!(
            tag_cell.states,
            vec![world.blocks.stone_state, world.blocks.planks_state]
        );
        assert_eq!(
            tag_cell.stacks.iter().map(ItemStack::item).collect::<Vec<_>>(),
            vec![world.items["minecraft:stone"], world.items["minecraft:oak_planks"]]
        );

        // Materiais agregados na ordem de insercao e pela chave do Java: a
        // primeira stack da tag e' stone, entao a celula da tag funde com as
        // celulas de stone (count 2 + 1 = 3) mantendo a descricao do primeiro.
        assert_eq!(structure.structure_materials.len(), 2);
        let stone_material = &structure.structure_materials[0];
        assert_eq!(stone_material.count, 3);
        assert_eq!(stone_material.stacks.len(), 1);
        assert_eq!(stone_material.stacks[0].item(), world.items["minecraft:stone"]);
        assert_eq!(stone_material.description.as_ref().map(Text::plain), None);
        // A glass tem 1 celula nesta definicao: o key cai em Item(glass).
        assert_eq!(structure.structure_materials[1].count, 1);
        assert_eq!(
            structure.structure_materials[1].stacks[0].item(),
            world.items["minecraft:glass"]
        );
        assert!(!structure.has_boosters());
        // Java sempre inclui a celula do controlador em boosterCells; sem
        // upgradeCells/upgrades nao ha materiais de booster.
        assert_eq!(structure.booster_cells.len(), 1);
        assert!(structure.booster_cells[0].anchor);
        assert!(structure.booster_materials.is_empty());
    }

    #[test]
    fn display_states_stacks_and_descriptions_follow_java_rules() {
        let world = PreviewWorld::new().with_props(
            world_planks(&PreviewWorld::new()),
            &[("facing", "west")],
        );
        // Bloco simples: default state + item do bloco; sem descricao.
        let display = matcher_display(&world, &matcher_block("minecraft:stone"));
        assert_eq!(display.states, vec![world.blocks.stone_state]);
        assert_eq!(display.stacks.len(), 1);
        assert_eq!(display.description.as_ref().map(Text::plain), None);

        // Tag: todos os blocos da tag, sem descricao; #tag literal.
        let display = matcher_display(&world, &matcher_tag("minecraft:stone_bricks"));
        assert_eq!(
            display.states,
            vec![world.blocks.stone_state, world.blocks.planks_state]
        );
        assert_eq!(
            display.description.as_ref().map(Text::plain),
            Some("#minecraft:stone_bricks".to_string())
        );

        // Estado especifico: aplica propriedades no estado default.
        let display = matcher_display(
            &world,
            &matcher_state("minecraft:oak_planks", &[("facing", "west")]),
        );
        assert_eq!(display.states.len(), 1);
        assert_eq!(display.stacks.len(), 1);
        assert_eq!(display.description.as_ref().map(Text::plain), None);

        // TagState: so blocos da tag que aceitam as propriedades, pilhas sem
        // duplicar item.
        let all_state_world = PreviewWorld::new();
        // `state_with_property` desta fixture aceita qualquer valor e a orbita
        // cai no estado original (o default e' valido para todos).
        let display =
            matcher_display(&all_state_world, &matcher_tag_state("minecraft:stone_bricks", &[]));
        assert_eq!(
            display.states,
            vec![all_state_world.blocks.stone_state, all_state_world.blocks.planks_state]
        );
        assert_eq!(display.stacks.len(), 2);
        assert_eq!(
            display.description.as_ref().map(Text::plain),
            Some("#minecraft:stone_bricks".to_string())
        );

        // Sem registro: display vazio (fallback para estado representativo).
        let empty_world = PreviewWorld::new().no_registry();
        let display = matcher_display(&empty_world, &matcher_block("minecraft:stone"));
        assert!(display.states.is_empty());
        assert!(display.stacks.is_empty());

        // Matcher de bloco desconhecido: display vazio.
        let display = matcher_display(&world, &matcher_block("minecraft:unknown"));
        assert!(display.states.is_empty());
        assert!(display.stacks.is_empty());
    }

    fn world_planks(world: &PreviewWorld) -> BlockState {
        world.blocks.planks_state
    }

    #[test]
    fn structure_data_falls_back_to_representative_and_barrier() {
        // Sem estado default para o bloco: matcher block nao acha display nem
        // representativo -> material vira barreira (Item(barrier)? Nao: a key
        // ignora barreira e cai no matcher; mas as stacks sao [barrier]).
        let world = PreviewWorld::new().no_registry();
        let definition = definition_with(
            vec![
                pattern_cell(0, 0, 0, 'A', None, true),
                pattern_cell(1, 0, 0, 'B', Some(matcher_block("minecraft:stone")), false),
            ],
            Vec::new(),
            Vec::new(),
            [2, 1, 1],
        );
        let structure = MultiblockStructureData::create_with_controller(&world, &definition, None);
        assert!(structure.controller().is_none());
        let cell = &structure.cells[1];
        assert!(cell.states.is_empty());
        assert!(cell.stacks.is_empty());
        let material = &structure.structure_materials[0];
        assert_eq!(material.count, 1);
        assert_eq!(material.stacks.len(), 1);
        assert_eq!(material.stacks[0].item(), world.items["minecraft:barrier"]);

        // Sem item de barreira (item_key None): material fica sem pilhas, sem panic.
        struct NoItems(PreviewWorld);
        impl BlockQuery for NoItems {
            fn block_state(&self, pos: [i32; 3]) -> Option<BlockState> {
                self.0.block_state(pos)
            }
            fn block_state_id(&self, name: &str) -> Option<BlockState> {
                self.0.block_state_id(name)
            }
            fn block_state_default(&self, block: BlockKey) -> Option<BlockState> {
                self.0.block_state_default(block)
            }
            fn block_in_tag(&self, block: BlockKey, tag: &str) -> Option<bool> {
                self.0.block_in_tag(block, tag)
            }
            fn block_name(&self, block: BlockKey) -> Option<String> {
                self.0.block_name(block)
            }
            fn block_key(&self, id: &str) -> Option<BlockKey> {
                self.0.block_key(id)
            }
            fn block_keys(&self) -> Vec<BlockKey> {
                self.0.block_keys()
            }
            fn item_key(&self, _id: &str) -> Option<ItemKey> {
                // Ar ainda resolve para o filtro; barreira nao.
                None
            }
            fn block_item(&self, _block: BlockKey) -> Option<ItemKey> {
                None
            }
            fn state_property(&self, state: BlockState, key: &str) -> Option<String> {
                self.0.state_property(state, key)
            }
            fn state_with_property(
                &self,
                state: BlockState,
                key: &str,
                value: &str,
            ) -> Option<BlockState> {
                self.0.state_with_property(state, key, value)
            }
            fn rotated(
                &self,
                state: BlockState,
                pos: [i32; 3],
                rotation: StructureRotation,
            ) -> Option<BlockState> {
                self.0.rotated(state, pos, rotation)
            }
            fn replaceable(&self, state: BlockState) -> Option<bool> {
                self.0.replaceable(state)
            }
            fn block_entity_data_at(&self, pos: [i32; 3]) -> Option<Compound> {
                self.0.block_entity_data_at(pos)
            }
            fn is_loaded(&self, pos: [i32; 3]) -> bool {
                self.0.is_loaded(pos)
            }
            fn game_time(&self) -> Option<i64> {
                self.0.game_time()
            }
            fn dimension(&self) -> &str {
                self.0.dimension()
            }
        }
        let no_items = NoItems(PreviewWorld::new().no_registry());
        let structure =
            MultiblockStructureData::create_with_controller(&no_items, &definition, None);
        assert!(structure.structure_materials[0].stacks.is_empty());
        assert!(structure.controller().is_none());
    }

    #[test]
    fn structure_data_booster_cells_and_materials_follow_java() {
        let world = PreviewWorld::new();
        let upgrade = |matcher: BlockMatcher,
                       modifier: UpgradeModifier,
                       max_blocks: i32|
         -> MultiblockUpgrade {
            MultiblockUpgrade {
                matcher,
                modifier,
                mode: UpgradeMode::Additive,
                factor: 1.0,
                max_blocks,
            }
        };
        let definition = definition_with(
            vec![
                pattern_cell(0, 0, 0, 'A', None, true),
                pattern_cell(1, 0, 0, 'B', Some(matcher_block("minecraft:stone")), false),
            ],
            vec![
                UpgradeCell {
                    x: 0,
                    y: -1,
                    z: 0,
                    symbol: 'U',
                },
                UpgradeCell {
                    x: 1,
                    y: -1,
                    z: 0,
                    symbol: 'U',
                },
                UpgradeCell {
                    x: 2,
                    y: -1,
                    z: 0,
                    symbol: 'U',
                },
            ],
            vec![
                upgrade(
                    matcher_block("minecraft:stone"),
                    UpgradeModifier::Speed,
                    4,
                ),
                upgrade(
                    matcher_block("minecraft:oak_planks"),
                    UpgradeModifier::Output,
                    8,
                ),
                // Mesmo item do primeiro: funde no mesmo material com max(4,2)=4,
                // mantendo a descricao do primeiro (Speed).
                upgrade(
                    matcher_block("minecraft:stone"),
                    UpgradeModifier::Energy,
                    2,
                ),
            ],
            [3, 1, 1],
        );
        let structure = MultiblockStructureData::create(&world, &definition);
        assert!(structure.has_boosters());
        // boosterCells = anchor + uma celula por celula de upgrade, ciclo modulo upgrades.
        assert_eq!(structure.booster_cells.len(), 4);
        assert!(structure.booster_cells[0].anchor);
        let first = &structure.booster_cells[1];
        assert_eq!((first.x, first.y, first.z), (0, -1, 0));
        assert_eq!(first.states, vec![world.blocks.stone_state]);
        let second = &structure.booster_cells[2];
        assert_eq!(second.states, vec![world.blocks.planks_state]);
        // Terceira celula usa upgrades[2 % 3] = stone (Energy), ainda stone.
        assert_eq!(
            structure.booster_cells[3].states,
            vec![world.blocks.stone_state]
        );

        // Booster materials: stone (Speed, max 4) e planks (Output, max 8).
        assert_eq!(structure.booster_materials.len(), 2);
        let speed = &structure.booster_materials[0];
        assert_eq!(speed.count, 4);
        assert_eq!(speed.stacks.len(), 1);
        assert_eq!(
            speed.description.as_ref().map(Text::plain),
            Some("Speed booster".to_string())
        );
        assert!(matches!(
            speed.description.as_ref().map(|text| &text.content),
            Some(mod_api::text::TextContent::Translatable { key, .. })
                if key == "gui.infinity_nexus_multiblock.jei.booster.speed"
        ));
        let output = &structure.booster_materials[1];
        assert_eq!(output.count, 8);
        assert_eq!(output.stacks[0].item(), world.items["minecraft:oak_planks"]);
        assert_eq!(
            output.description.as_ref().map(Text::plain),
            Some("Output booster".to_string())
        );
    }

    // `HOVERED` e' global: serializa os testes que o leem/escrevem.
    static HOVER_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn preview_tooltip_layers_clicks_scroll_and_drag_match_java() {
        let _guard = HOVER_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        MultiblockPreview::clear_all_hovered();
        let world = PreviewWorld::new();
        let structure = MultiblockStructureData::create(&world, &simple_definition());
        let preview = MultiblockPreview::new(structure);
        // Area 0..120 x 0..100; barra em y=86..100.
        preview.begin_render(0, 0, 120, 100, 7, 50.0, 50.0);
        assert_eq!(preview.bounds(), (0, 0, 120, 100));
        assert_eq!(preview.screen(), Some(7));
        assert_eq!(preview.layer(), -1);
        assert_eq!(MultiblockPreview::toggle_size(), 14);
        assert_eq!(MultiblockPreview::toggle_margin(), 2);

        // Hover sobre a cena e hoveredOn da mesma tela.
        let hovered = MultiblockPreview::hovered_on(7).expect("hovered");
        assert!(hovered.is_hovered_on(7));
        assert!(!hovered.is_hovered_on(8));
        assert!(MultiblockPreview::hovered_on(8).is_none());
        // Fora da cena tira o hover do mesmo preview.
        preview.begin_render(0, 0, 120, 100, 7, 5.0, 95.0);
        assert!(MultiblockPreview::hovered_on(7).is_none());
        // Outro preview nao limpa o hover do primeiro (regra `hovered == this`).
        preview.begin_render(0, 0, 120, 100, 7, 50.0, 50.0);
        let other = MultiblockPreview::new(MultiblockStructureData::create(&world, &simple_definition()));
        other.begin_render(0, 0, 120, 100, 8, 5.0, 95.0);
        assert!(preview.is_hovered_on(7));
        MultiblockPreview::clear_hovered(8);
        assert!(preview.is_hovered_on(7));
        MultiblockPreview::clear_hovered(7);
        assert!(MultiblockPreview::hovered_on(7).is_none());

        // Tooltips: cena normal -> hint cinza; setas -> previous/next.
        let tip = |preview: &MultiblockPreview, x: f64, y: f64| -> Option<Vec<String>> {
            preview.tooltip(x, y).map(|lines| lines.iter().map(Text::plain).collect())
        };
        assert_eq!(
            tip(&preview, 50.0, 50.0),
            Some(vec!["Drag to rotate | Scroll for layers".to_string()])
        );
        assert_eq!(
            tip(&preview, 5.0, 90.0),
            Some(vec!["Previous layer".to_string()])
        );
        assert_eq!(
            tip(&preview, 115.0, 90.0),
            Some(vec!["Next layer".to_string()])
        );
        // Na barra fora das setas: sem tooltip.
        assert_eq!(tip(&preview, 50.0, 95.0), None);
        // Hint tem cor cinza no estilo (MUTED).
        let hint = preview.tooltip(50.0, 50.0).expect("hint");
        assert_eq!(
            hint[0].style.color.as_deref(),
            Some(MUTED_TEXT_COLOR)
        );

        // Sem boosters nao ha toggle nem tooltip de toggle.
        assert_eq!(preview.toggle_button_fills(true), Vec::new());
        assert!(preview.toggle_tooltip().is_none());
        assert_eq!(preview.toggle_label(), "B");
        assert_eq!(preview.click(110.0, 5.0), PreviewClick::None);

        // Camada comeca em -1: seta direita vai para 0, depois 1; em 1 volta -1.
        assert_eq!(preview.click(115.0, 90.0), PreviewClick::LayerChanged { layer: 0 });
        assert_eq!(
            preview.layer_label().map(|(text, color)| (text.plain(), color)),
            Some(("Layer 1 / 2".to_string(), TEXT_COLOR))
        );
        assert_eq!(preview.click(115.0, 90.0), PreviewClick::LayerChanged { layer: 1 });
        assert_eq!(preview.click(115.0, 90.0), PreviewClick::LayerChanged { layer: -1 });
        // Seta esquerda de -1 vai direto para a ultima camada (sizeY-1=1).
        assert_eq!(preview.click(5.0, 90.0), PreviewClick::LayerChanged { layer: 1 });
        assert_eq!(preview.click(5.0, 90.0), PreviewClick::LayerChanged { layer: 0 });
        assert_eq!(preview.click(50.0, 50.0), PreviewClick::None);

        // Scroll: so sobre a cena e fora da visao de boosters.
        preview.set_layer(-1);
        assert!(!preview.scroll(50.0, 50.0, 0.0));
        assert!(!preview.scroll(50.0, 95.0, 1.0));
        assert!(preview.scroll(50.0, 50.0, 1.0));
        assert_eq!(preview.layer(), 0);
        assert!(preview.scroll(50.0, 50.0, 1.0));
        assert_eq!(preview.layer(), 1);
        // Ja no topo: fica em count-1.
        assert!(preview.scroll(50.0, 50.0, 1.0));
        assert_eq!(preview.layer(), 1);
        assert!(preview.scroll(50.0, 50.0, -1.0));
        assert_eq!(preview.layer(), 0);
        assert!(preview.scroll(50.0, 50.0, -1.0));
        assert_eq!(preview.layer(), -1);

        // Drag gira com wrap em 180 graus.
        preview.drag(100.0);
        assert!((preview.yaw() - 160.0).abs() < 1e-4);
        preview.drag(20.0);
        assert!((preview.yaw() - (-168.0)).abs() < 1e-4);
        assert_eq!(wrap_degrees(180.0), -180.0);
        assert_eq!(wrap_degrees(-180.0), -180.0);
        assert_eq!(wrap_degrees(360.0), 0.0);

        // Fills do quadro/barra e setas/pips.
        let fills = preview.frame_fills();
        assert_eq!(fills[0], ([0.0, 0.0, 120.0, 100.0], FRAME_COLOR));
        assert_eq!(fills[1], ([1.0, 1.0, 118.0, 85.0], BACK_COLOR));
        assert_eq!(fills[2], ([1.0, 86.0, 118.0, 13.0], BAR_BACK_COLOR));
        let arrows = preview.arrow_fill_parts(115.0, 90.0);
        assert_eq!(arrows.len(), 8);
        // Right arrow hovered, left not; first right fill at ax=102 -> col=108.
        assert_eq!(arrows[4].0, [108.0, 90.0, 1.0, 7.0]);
        assert_eq!(arrows[4].1, ARROW_HOVER_COLOR);
        assert_eq!(arrows[0].1, ARROW_COLOR);
        let pips = preview.layer_pips();
        // count=2 -> pipsWidth=7; px = 120-16-4-7 = 93; layer=-1 -> todos ARROW_HOVER.
        assert_eq!(pips.len(), 2);
        assert_eq!(pips[0], ([93.0, 92.0, 3.0, 3.0], ARROW_HOVER_COLOR));
        assert_eq!(pips[1], ([97.0, 92.0, 3.0, 3.0], ARROW_HOVER_COLOR));
        preview.set_layer(0);
        let pips = preview.layer_pips();
        assert_eq!(pips[0].1, ARROW_HOVER_COLOR);
        assert_eq!(pips[1].1, ARROW_COLOR);

        // Label completa (layer=-1) e label da camada.
        preview.set_layer(-1);
        let (complete, color) = preview.layer_label().expect("complete label");
        assert_eq!(complete.plain(), "Full structure");
        assert_eq!(color, MUTED_COLOR);
        assert!(preview.booster_title().is_none());
    }

    fn screen_view<'a>(id: &'static str, menu: Option<&'a str>) -> mod_api::ScreenView<'a> {
        mod_api::__private::built::ScreenView {
            id,
            menu,
            title: None,
            rect: [0.0, 0.0, 176.0, 166.0],
            slots: 0,
            mouse: [0.0, 0.0],
            partial_tick: 0.0,
        }
        .into()
    }

    #[test]
    fn screen_hooks_drag_hovered_preview_and_clear_on_closing() {
        let _guard = HOVER_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        MultiblockPreview::clear_all_hovered();
        let world = PreviewWorld::new();
        let structure = MultiblockStructureData::create(&world, &simple_definition());
        let preview = MultiblockPreview::new(structure);
        let screen = screen_view("inventory", Some("test:preview"));
        let same = screen_view("inventory", Some("test:preview"));
        let other = screen_view("inventory", Some("test:other"));
        assert_eq!(screen_key(&screen), screen_key(&same));
        assert_ne!(screen_key(&screen), screen_key(&other));
        assert_ne!(
            screen_key(&screen),
            screen_key(&screen_view("stats", Some("test:preview")))
        );
        // Campos mutaveis da tela (rect, slots, mouse, partial_tick) nao
        // mudam a chave; duas instancias com mesmo id+menu colidem (limitacao
        // documentada: o SDK nao expoe identidade do objeto Screen).
        let mut resized = screen;
        resized.rect = [10.0, 20.0, 300.0, 250.0];
        resized.slots = 42;
        resized.mouse = [99.0, 77.0];
        resized.partial_tick = 0.5;
        assert_eq!(screen_key(&screen), screen_key(&resized));

        preview.begin_render(0, 0, 120, 100, screen_key(&screen), 50.0, 50.0);
        assert!(preview.is_hovered_on(screen_key(&screen)));
        // Botao direito, evento cancelado ou outra tela nao giram nem cancelam.
        assert!(!on_screen_mouse_dragged(&screen, 1, [10.0, 0.0], false));
        assert!(!on_screen_mouse_dragged(&screen, 0, [10.0, 0.0], true));
        assert!(!on_screen_mouse_dragged(&other, 0, [10.0, 0.0], false));
        assert_eq!(preview.yaw(), 0.0);
        // Botao esquerdo sobre o hover: `drag(delta_x)` (delta_x * 1.6) e cancela.
        assert!(on_screen_mouse_dragged(&screen, 0, [12.5, 0.0], false));
        assert!((preview.yaw() - 20.0).abs() < 1e-4);

        // Fechar outra tela mantem o hover; fechar a dona limpa.
        on_screen_closing(&other);
        assert!(preview.is_hovered_on(screen_key(&screen)));
        on_screen_closing(&screen);
        assert!(MultiblockPreview::hovered_on(screen_key(&screen)).is_none());
        assert!(!on_screen_mouse_dragged(&screen, 0, [10.0, 0.0], false));
    }

    #[test]
    fn preview_booster_view_toggle_and_tooltip() {
        let _guard = HOVER_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        MultiblockPreview::clear_all_hovered();
        let world = PreviewWorld::new();
        let upgrade = MultiblockUpgrade {
            matcher: matcher_block("minecraft:stone"),
            modifier: UpgradeModifier::Speed,
            mode: UpgradeMode::Additive,
            factor: 1.0,
            max_blocks: 4,
        };
        let definition = definition_with(
            vec![
                pattern_cell(0, 0, 0, 'A', None, true),
                pattern_cell(1, 0, 0, 'B', Some(matcher_block("minecraft:stone")), false),
            ],
            vec![UpgradeCell {
                x: 0,
                y: -1,
                z: 0,
                symbol: 'U',
            }],
            vec![upgrade],
            [2, 1, 1],
        );
        let preview = MultiblockPreview::new(MultiblockStructureData::create(&world, &definition));
        preview.begin_render(0, 0, 120, 100, 1, 50.0, 50.0);
        assert!(preview.has_boosters());
        assert_eq!(preview.toggle_label(), "B");
        assert_eq!(preview.toggle_button_fills(false).len(), 2);
        assert_eq!(
            preview.toggle_button_fills(false)[1].1,
            TOGGLE_BACK_COLOR
        );
        assert_eq!(
            preview.toggle_button_fills(true)[1].1,
            TOGGLE_BACK_HOVER_COLOR
        );
        assert_eq!(
            preview
                .toggle_tooltip()
                .map(|lines| lines.iter().map(Text::plain).collect::<Vec<_>>()),
            Some(vec!["Show boosters".to_string()])
        );
        // Toggle em (104..118, 2..16) -> (110, 5).
        assert!(preview.over_toggle(110.0, 5.0));
        assert!(!preview.over_toggle(110.0, 20.0));
        let click = preview.click(110.0, 5.0);
        assert_eq!(click, PreviewClick::Toggled { booster_view: true });
        assert!(preview.booster_view());
        assert_eq!(preview.toggle_label(), "S");
        // Tooltip do toggle em boosterView mostra "show_structure".
        assert_eq!(
            preview
                .tooltip(110.0, 5.0)
                .map(|lines| lines.iter().map(Text::plain).collect::<Vec<_>>()),
            Some(vec!["Show structure".to_string()])
        );
        // Na cena em boosterView: hint.boosters; setas/pips somem.
        assert_eq!(
            preview
                .tooltip(50.0, 50.0)
                .map(|lines| lines.iter().map(Text::plain).collect::<Vec<_>>()),
            Some(vec![
                "Place boosters in the highlighted cells around the controller".to_string()
            ])
        );
        assert!(preview.arrow_fill_parts(115.0, 90.0).is_empty());
        assert!(preview.layer_pips().is_empty());
        assert!(preview.layer_label().is_none());
        assert_eq!(
            preview.booster_title().map(|text| text.plain()),
            Some("Boosters".to_string())
        );
        // Scroll e clique em setas sao ignorados na visao de boosters.
        assert!(!preview.scroll(50.0, 50.0, 1.0));
        assert_eq!(preview.click(115.0, 90.0), PreviewClick::None);
        // Toggle de volta.
        assert_eq!(
            preview.click(110.0, 5.0),
            PreviewClick::Toggled { booster_view: false }
        );
        assert!(!preview.booster_view());
    }

    #[test]
    fn diorama_bounds_scale_and_animated_state_match_java() {
        let world = PreviewWorld::new();
        let cells = vec![
            StructureCell {
                x: 0,
                y: 0,
                z: 0,
                anchor: true,
                states: vec![world.blocks.controller_state],
                stacks: Vec::new(),
            },
            StructureCell {
                x: 2,
                y: 3,
                z: 1,
                anchor: false,
                states: vec![world.blocks.stone_state, world.blocks.planks_state],
                stacks: vec![ItemStack::of(world.items["minecraft:glass"])],
            },
        ];
        let bounds = DioramaBounds::of_cells(&cells);
        assert_eq!(
            bounds,
            DioramaBounds {
                min_x: 0,
                max_x: 2,
                min_y: 0,
                max_y: 3,
                min_z: 0,
                max_z: 1
            }
        );
        assert_eq!(bounds.center_x(), 1.5);
        assert_eq!(bounds.center_y(), 2.0);
        assert_eq!(bounds.center_z(), 1.0);
        let expected_span = (3.0f32 * 3.0 + 2.0 * 2.0).sqrt();
        assert!((bounds.span_xz() - expected_span).abs() < 1e-5);
        let expected_tall = 4.0 * (std::f32::consts::PI / 6.0).cos()
            + expected_span * (std::f32::consts::PI / 6.0).sin();
        assert!((bounds.tall() - expected_tall).abs() < 1e-4);
        // Vazio -> caixa 0..0.
        assert_eq!(DioramaBounds::of_cells(&[]), DioramaBounds {
            min_x: 0,
            max_x: 0,
            min_y: 0,
            max_y: 0,
            min_z: 0,
            max_z: 0
        });

        // Bounds pela estrutura: normal usa o pattern (0..size-1), boosters
        // usam as celulas de boosters.
        let structure = MultiblockStructureData::create(&world, &simple_definition());
        assert_eq!(
            DioramaBounds::of_structure(&structure, false),
            DioramaBounds {
                min_x: 0,
                max_x: 2,
                min_y: 0,
                max_y: 1,
                min_z: 0,
                max_z: 0
            }
        );
        assert_eq!(
            DioramaBounds::of_structure(&structure, true),
            DioramaBounds::of_cells(&structure.booster_cells)
        );

        // Escala: min(espaco/largura, espaco/altura), com os fatores 1.05/1.06/0.42.
        let ax = 10.0;
        let ay = 20.0;
        let bx = 110.0;
        let by = 100.0;
        let scale = diorama_scale(bounds, ax, ay, bx, by);
        let by_width = (bx - ax) / (bounds.span_xz() * 1.05);
        let by_height = (by - ay) / (bounds.tall() * 1.06 + 0.42);
        assert!((scale - by_width.min(by_height)).abs() < 1e-5);

        // previewState: cicla estados com (int)(time/20) % len.
        let pattern = &structure.definition.pattern;
        let cell = &cells[1];
        assert_eq!(
            preview_state(&world, cell, pattern, 0.0),
            Some(world.blocks.stone_state)
        );
        assert_eq!(
            preview_state(&world, cell, pattern, 20.0),
            Some(world.blocks.planks_state)
        );
        assert_eq!(
            preview_state(&world, cell, pattern, 40.0),
            Some(world.blocks.stone_state)
        );
        // Sem estados: usa a pilha -> item_block -> default state do bloco.
        let stack_cell = StructureCell {
            x: 0,
            y: 0,
            z: 0,
            anchor: false,
            states: Vec::new(),
            stacks: vec![ItemStack::of(world.items["minecraft:glass"])],
        };
        assert_eq!(
            preview_state(&world, &stack_cell, pattern, 0.0),
            Some(world.blocks.glass_state)
        );
        // Celula vazia: None.
        let empty_cell = StructureCell {
            x: 0,
            y: 0,
            z: 0,
            anchor: false,
            states: Vec::new(),
            stacks: Vec::new(),
        };
        assert_eq!(preview_state(&world, &empty_cell, pattern, 0.0), None);
        assert!(shown_stack(&empty_cell, 0.0).is_none());
        assert_eq!(
            shown_stack(&stack_cell, 0.0).map(ItemStack::item),
            Some(world.items["minecraft:glass"])
        );

        // Facing horizontal aplicado pela borda da celula: pattern 3x2x1.
        // z=size_z-1=0 -> south; (o ramo z==size_z-1 vem antes de z==0)
        let face_cell = |x: i32, z: i32| StructureCell {
            x,
            y: 0,
            z,
            anchor: false,
            states: vec![world.blocks.planks_state],
            stacks: Vec::new(),
        };
        let pattern_3x1 = MultiblockPattern {
            cells: Vec::new(),
            upgrade_cells: Vec::new(),
            anchor_offset: [0, 0, 0],
            anchor: 'A',
            upgrade_key: None,
            size_x: 3,
            size_y: 1,
            size_z: 1,
        };
        // Este fixture mapeia facing->south para o estado original (sem mapa),
        // entao so verificamos que consulta/invoca sem alterar o estado.
        assert_eq!(
            preview_state(&world, &face_cell(1, 0), &pattern_3x1, 0.0),
            Some(world.blocks.planks_state)
        );
        let pattern_z2 = MultiblockPattern {
            size_x: 3,
            size_y: 1,
            size_z: 2,
            ..pattern_3x1.clone()
        };
        // Para provar o valor escolhido, usa um mundo que registra facing.
        let seen = RefCell::new(Vec::new());
        let probe = ProbeWorld {
            inner: &world,
            seen: &seen,
        };
        // z=1 == size_z-1 -> south
        let _ = preview_state(&probe, &face_cell(1, 1), &pattern_z2, 0.0);
        // z=0 -> north
        let _ = preview_state(&probe, &face_cell(1, 0), &pattern_z2, 0.0);
        // x=0 (z=1 seria south antes; usa meio com z? pattern_z2 tem z 0/1
        // sempre coberto; entao testamos o ramo x via size_z=1: z=0 e size_z-1
        // vem antes de x. O Java tambem testa z primeiro; para testar x=0 com
        // z no meio precisa de size_z>=3.
        let pattern_z3 = MultiblockPattern {
            size_x: 3,
            size_y: 1,
            size_z: 3,
            ..pattern_3x1.clone()
        };
        let _ = preview_state(&probe, &face_cell(0, 1), &pattern_z3, 0.0);
        let _ = preview_state(&probe, &face_cell(2, 1), &pattern_z3, 0.0);
        let _ = preview_state(&probe, &face_cell(1, 1), &pattern_z3, 0.0);
        assert_eq!(
            seen.borrow().as_slice(),
            ["south".to_string(), "north".to_string(), "west".to_string(), "east".to_string(), "south".to_string()]
        );

        // Filtro de camada e yaw.
        assert!(cell_visible_in_layer(3, 2, false) == false);
        assert!(cell_visible_in_layer(2, 2, false));
        assert!(cell_visible_in_layer(3, 2, true));
        assert!(cell_visible_in_layer(3, -1, false));
        assert!((diorama_yaw(10.0, 5.0) - (5.0 + 30.0 + 5.0)).abs() < 1e-5);
        assert_eq!(diorama_light(), LIGHT);
    }

    struct ProbeWorld<'a> {
        inner: &'a PreviewWorld,
        seen: &'a RefCell<Vec<String>>,
    }

    impl BlockQuery for ProbeWorld<'_> {
        fn block_state(&self, pos: [i32; 3]) -> Option<BlockState> {
            self.inner.block_state(pos)
        }
        fn block_state_id(&self, name: &str) -> Option<BlockState> {
            self.inner.block_state_id(name)
        }
        fn block_state_default(&self, block: BlockKey) -> Option<BlockState> {
            self.inner.block_state_default(block)
        }
        fn block_in_tag(&self, block: BlockKey, tag: &str) -> Option<bool> {
            self.inner.block_in_tag(block, tag)
        }
        fn block_name(&self, block: BlockKey) -> Option<String> {
            self.inner.block_name(block)
        }
        fn state_property(&self, state: BlockState, key: &str) -> Option<String> {
            self.inner.state_property(state, key)
        }
        fn state_with_property(
            &self,
            state: BlockState,
            key: &str,
            value: &str,
        ) -> Option<BlockState> {
            if key == "facing" {
                self.seen.borrow_mut().push(value.to_string());
            }
            Some(state)
        }
        fn rotated(
            &self,
            state: BlockState,
            pos: [i32; 3],
            rotation: StructureRotation,
        ) -> Option<BlockState> {
            self.inner.rotated(state, pos, rotation)
        }
        fn replaceable(&self, state: BlockState) -> Option<bool> {
            self.inner.replaceable(state)
        }
        fn block_entity_data_at(&self, pos: [i32; 3]) -> Option<Compound> {
            self.inner.block_entity_data_at(pos)
        }
        fn is_loaded(&self, pos: [i32; 3]) -> bool {
            self.inner.is_loaded(pos)
        }
        fn game_time(&self) -> Option<i64> {
            self.inner.game_time()
        }
        fn item_key(&self, id: &str) -> Option<ItemKey> {
            self.inner.item_key(id)
        }
        fn block_item(&self, block: BlockKey) -> Option<ItemKey> {
            self.inner.block_item(block)
        }
        fn item_block(&self, item: ItemKey) -> Option<BlockKey> {
            self.inner.item_block(item)
        }
        fn block_key(&self, id: &str) -> Option<BlockKey> {
            self.inner.block_key(id)
        }
        fn block_keys(&self) -> Vec<BlockKey> {
            self.inner.block_keys()
        }
        fn dimension(&self) -> &str {
            self.inner.dimension()
        }
    }

    #[test]
    fn diorama_render_cache_invalidates_on_generation_and_structure_changes() {
        let mut cache = DioramaRendererCache::default();
        assert!(cache.prepare(1, 10));
        assert!(!cache.prepare(1, 10));
        cache.block_states.insert(BlockState::from(blocks().stone_state), 1);
        cache.item_count = 3;
        // Mesma estrutura, nova geracao de modelos: limpa so os blocos.
        assert!(cache.prepare(1, 11));
        assert!(!cache.prepare(1, 11));
        assert!(cache.block_states.is_empty());
        assert_eq!(cache.item_count, 3);
        // Nova estrutura: limpa itens e blocos.
        assert!(cache.prepare(2, 11));
        assert_eq!(cache.item_count, 0);
        assert_eq!(cache.item_structure_id, Some(2));
        cache.clear();
        assert_eq!(cache.block_models_generation, None);
        assert_eq!(cache.item_structure_id, None);

        // textureIsReadyToBlit: todos os campos iguais e tempo < 1.0.
        let mut state = DioramaRenderState::default();
        let frame = DioramaFrame {
            structure_id: 7,
            layer: -1,
            time: 12.5,
            yaw: 30.0,
            scale: 1.5,
            booster_view: false,
        };
        assert!(!state.texture_is_ready_to_blit(&frame));
        state.mark_rendered(&frame);
        assert!(state.texture_is_ready_to_blit(&frame));
        let mut close = frame;
        close.time = 13.4;
        assert!(state.texture_is_ready_to_blit(&close));
        close.time = 13.5;
        assert!(!state.texture_is_ready_to_blit(&close));
        let mut changed = frame;
        changed.layer = 0;
        assert!(!state.texture_is_ready_to_blit(&changed));
        changed = frame;
        changed.booster_view = true;
        assert!(!state.texture_is_ready_to_blit(&changed));
        changed = frame;
        changed.structure_id = 8;
        assert!(!state.texture_is_ready_to_blit(&changed));
        changed = frame;
        changed.yaw = 0.0;
        assert!(!state.texture_is_ready_to_blit(&changed));
        changed = frame;
        changed.scale = 2.0;
        assert!(!state.texture_is_ready_to_blit(&changed));
    }

    #[test]
    fn animation_time_wraps_at_period() {
        assert_eq!(animation_time(0), 0.0);
        assert_eq!(animation_time(1_000), 20.0);
        assert_eq!(animation_time(ANIMATION_PERIOD_MS + 1_000), 20.0);
        assert_eq!(animation_time(36_001), 0.02);
    }
}
