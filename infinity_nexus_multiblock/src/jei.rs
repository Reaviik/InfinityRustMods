//! Integracao de visualizacao de receitas/estruturas (NeoForge/JEI:
//! `MultiblockJeiPlugin`, `MultiblockJeiCategory`, `MultiblockStructureCategory`,
//! `MultiblockRecipeTransferInfo`/`Handler`; Fase 9H/9.52).
//!
//! O Horizon nao expoe API de JEI. O equivalente possivel e' o painel nativo
//! de receitas do cliente (`RecipesClientHost::panel_items`/`panel_style`/
//! `panel_recipes`) mais o hook servidor `MenuPart::menu_transfer` chamado por
//! `transfer_recipe_id`. As categorias, identificadores, catalisadores,
//! estruturas e regras de transferencia seguem o Java; as limitacoes estao
//! documentadas em `todolist.md` (9.52).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use mod_api::serde_json::{Map as JsonMap, Number as JsonNumber, Value as JsonValue};
use mod_api::{
    ClientHost, Compound, FluidKey, FluidStack, Host, HostTransaction, Identifier, ItemStack,
    MenuTransferEvent, PanelEvent, PanelEventEvent, PanelStyle, RecipeLayout, RecipeResult,
    RecipeTransferResult, RecipeView, RecipeWell, ServerHost, Stack, Tag, Text, WellIcon,
};

use crate::addons::MultiblockAddons;
use crate::components;
use crate::content;
use crate::definitions::layout::{MultiblockMenuLayout, SlotPlacement};
use crate::definitions::registry;
use crate::definitions::types::{
    ItemSlotRole, MultiblockDefinition, SlotLock, DEFAULT_ENERGY_COLOR,
};
use crate::recipes::EntityTypeSelector;
use crate::menu;
use crate::preview::{MultiblockStructureData, StructureMaterial};
use crate::query::{BlockQuery, HostWorld};
use crate::recipes::{
    self, ItemIngredient, MultiblockRecipe, RecipeIndex, RecipeIngredient, RecipeOutput,
    ResolvedIngredients, ResolvedItemIngredient,
};
use crate::state;

pub const PLUGIN_UID: &str = "infinity_nexus_multiblock:jei";
/// `MultiblockJeiPlugin.RECIPE_TYPE` (id do tipo JEI, nao o tipo de receita do jogo).
pub const JEI_RECIPE_TYPE: &str = "infinity_nexus_multiblock:multiblock_crafting";
/// `MultiblockJeiPlugin.STRUCTURE_TYPE`.
pub const JEI_STRUCTURE_TYPE: &str = "infinity_nexus_multiblock:multiblock_structure";

pub const CATEGORY_WIDTH: i32 = 176;
pub const CATEGORY_HEIGHT: i32 = 104;
pub const HEADER_HEIGHT: i32 = 18;
pub const SLOT_SIZE: i32 = 18;
pub const CONTROLLER_SLOT: &str = "controller";
pub const STRUCTURE_MAX_MATERIALS: usize = 15;
pub const STRUCTURE_PER_ROW: usize = 8;
pub const STRUCTURE_SCENE: i32 = 124;

const MAX_PANEL_ITEMS: usize = 8192;
const MAX_PANEL_RECIPES: usize = 256;
const MAX_PANEL_TABS: usize = 64;
const MAX_RESULTS: usize = 12;
const MAX_RECIPE_SLOTS: usize = 81;

// ---------------------------------------------------------------------------
// Catalogo JEI (equivalente a MultiblockJeiPlugin)
// ---------------------------------------------------------------------------

/// `MultiblockJeiRecipe`: receita de processamento associada a definicao.
#[derive(Clone, Debug)]
pub struct MultiblockJeiRecipe {
    pub definition: Arc<MultiblockDefinition>,
    pub recipe: Arc<MultiblockRecipe>,
    /// Id da receita (`<namespace>:<path>`), como `Identifier`.
    pub id: String,
}

impl MultiblockJeiRecipe {
    pub fn new(
        definition: Arc<MultiblockDefinition>,
        recipe: Arc<MultiblockRecipe>,
    ) -> Self {
        let id = recipe.id.clone();
        Self {
            definition,
            recipe,
            id,
        }
    }

    /// `MultiblockJeiCategory.getIdentifier`: `<recipeNs>:<recipePath>/<defNs>/<defPath>`.
    pub fn category_identifier(&self) -> Option<Identifier> {
        recipe_identifier(&self.id, &self.definition.id)
    }

    pub fn recipe_identifier(&self) -> Option<Identifier> {
        Identifier::parse(&self.id).ok()
    }
}

/// `MultiblockJeiCategory.getIdentifier(recipe)`.
pub fn recipe_identifier(recipe_id: &str, definition_id: &str) -> Option<Identifier> {
    if recipe_id.is_empty() || definition_id.is_empty() {
        return None;
    }
    let recipe = Identifier::parse(recipe_id).ok()?;
    let definition = Identifier::parse(definition_id).ok()?;
    if recipe.path().is_empty() || definition.path().is_empty() {
        return None;
    }
    Identifier::from_parts(
        recipe.namespace(),
        &format!(
            "{}/{}/{}",
            recipe.path(),
            definition.namespace(),
            definition.path()
        ),
    )
    .ok()
}

/// `MultiblockStructureCategory.getIdentifier(structure)`.
pub fn structure_identifier(definition_id: &str) -> Option<Identifier> {
    if definition_id.is_empty() {
        return None;
    }
    let definition = Identifier::parse(definition_id).ok()?;
    if definition.path().is_empty() {
        return None;
    }
    Identifier::from_parts(
        content::MOD_ID,
        &format!(
            "multiblock_structure/{}/{}",
            definition.namespace(),
            definition.path()
        ),
    )
    .ok()
}

/// `collectRecipes()`: receitas `MultiblockRecipe` com definicao carregada de
/// tipo receita, agrupadas por definicao na ordem da primeira ocorrencia
/// (preservando a ordem das receitas dentro do grupo).
pub fn collect_recipes_from_index(
    index: &RecipeIndex,
    definitions: &[Arc<MultiblockDefinition>],
) -> Vec<MultiblockJeiRecipe> {
    let lookup: BTreeMap<&str, &Arc<MultiblockDefinition>> = definitions
        .iter()
        .map(|definition| (definition.id.as_str(), definition))
        .collect();
    let mut order: Vec<String> = Vec::new();
    let mut grouped: BTreeMap<String, Vec<MultiblockJeiRecipe>> = BTreeMap::new();
    for recipe in index.all() {
        let Some(definition) = lookup.get(recipe.definition.as_str()) else {
            continue;
        };
        if !definition.mtype.is_recipe() {
            continue;
        }
        let id = definition.id.clone();
        let entry = grouped.entry(id.clone()).or_default();
        if entry.is_empty() {
            order.push(id);
        }
        entry.push(MultiblockJeiRecipe::new(Arc::clone(definition), Arc::clone(recipe)));
    }
    let mut out = Vec::new();
    for id in order {
        if let Some(mut group) = grouped.remove(&id) {
            out.append(&mut group);
        }
    }
    out
}

/// `MultiblockJeiPlugin.collectRecipes()` no host atual.
pub fn collect_recipes(host: &dyn Host) -> Vec<MultiblockJeiRecipe> {
    let definitions = registry::all();
    let index = recipes::index(host);
    collect_recipes_from_index(&index, &definitions)
}

/// `collectStructures()` sobre um `BlockQuery` e definicoes dadas: todas as
/// definicoes cujo `MultiblockStructureData.create` tem controlador nao vazio.
pub fn collect_structures_with(
    query: &dyn BlockQuery,
    definitions: &[Arc<MultiblockDefinition>],
) -> Vec<MultiblockStructureData> {
    let mut structures = Vec::new();
    for definition in definitions {
        let structure = MultiblockStructureData::create(query, definition);
        if structure.controller().is_some() {
            structures.push(structure);
        }
    }
    structures
}

/// `collectStructures()` no host atual (precisa de nivel carregado).
pub fn collect_structures(host: &dyn Host) -> Vec<MultiblockStructureData> {
    let definitions = registry::all();
    let Some(level) = host.level(host.dimension()) else {
        return Vec::new();
    };
    let world = HostWorld::new(host, level, host.dimension());
    collect_structures_with(&world, &definitions)
}

pub fn structure_for_definition(
    host: &dyn Host,
    definition: &MultiblockDefinition,
) -> Option<MultiblockStructureData> {
    let level = host.level(host.dimension())?;
    let world = HostWorld::new(host, level, host.dimension());
    let structure = MultiblockStructureData::create(&world, definition);
    if structure.controller().is_some() {
        Some(structure)
    } else {
        None
    }
}

/// `ModBlocks.controllerWithDefinition` como `Stack` do painel nativo.
pub fn stack_from_item(stack: &ItemStack) -> Stack {
    Stack {
        item: stack.item(),
        count: stack.count(),
        components: components_json(stack),
    }
}

/// `MultiblockJeiPlugin.registerItemSubtypes`: assinatura do controller pelo
/// componente `multiblock_definition` (None para controller puro).
pub fn controller_definition(stack: &ItemStack) -> Option<String> {
    components::definition_of(stack)
}

/// Catalisadores de receita (`RECIPE_TYPE`): controller com cada definicao.
pub fn recipe_catalysts(host: &dyn Host) -> Vec<Stack> {
    registry::all()
        .into_iter()
        .filter_map(|definition| content::controller_stack(host, Some(&definition.id)))
        .map(|stack| stack_from_item(&stack))
        .take(MAX_PANEL_ITEMS)
        .collect()
}

/// `RecipeType` do JEI para o item focado (`ControllerRecipeLookupPlugin`):
/// `[RECIPE_TYPE se houver receitas, STRUCTURE_TYPE se houver estrutura]`.
pub fn lookup_types_for_focus(host: &dyn Host, stack: &ItemStack) -> Vec<&'static str> {
    let Some(definition_id) = controller_definition(stack) else {
        return Vec::new();
    };
    let Some(definition) = registry::get(&definition_id) else {
        return Vec::new();
    };
    let mut types = Vec::new();
    if definition.mtype.is_recipe()
        && !recipes::index(host)
            .for_definition(&definition)
            .is_empty()
    {
        types.push(JEI_RECIPE_TYPE);
    }
    if structure_for_definition(host, &definition).is_some() {
        types.push(JEI_STRUCTURE_TYPE);
    }
    types
}

// ---------------------------------------------------------------------------
// Conversao de stacks/componentes
// ---------------------------------------------------------------------------

fn tag_to_json(tag: &Tag) -> JsonValue {
    match tag {
        Tag::End => JsonValue::Null,
        Tag::Byte(value) => JsonValue::Number(JsonNumber::from(*value)),
        Tag::Short(value) => JsonValue::Number(JsonNumber::from(*value)),
        Tag::Int(value) => JsonValue::Number(JsonNumber::from(*value)),
        Tag::Long(value) => JsonValue::Number(JsonNumber::from(*value)),
        Tag::Float(bits) => JsonNumber::from_f64(f64::from(f32::from_bits(*bits)))
            .map(JsonValue::Number)
            .unwrap_or(JsonValue::Null),
        Tag::Double(bits) => JsonNumber::from_f64(f64::from_bits(*bits))
            .map(JsonValue::Number)
            .unwrap_or(JsonValue::Null),
        Tag::ByteArray(values) => JsonValue::Array(
            values
                .iter()
                .map(|value| JsonValue::Number(JsonNumber::from(*value)))
                .collect(),
        ),
        Tag::String(text) => JsonValue::String(text.to_string_lossy()),
        Tag::List(values) => JsonValue::Array(values.iter().map(tag_to_json).collect()),
        Tag::Compound(values) => {
            let mut object = JsonMap::new();
            for (key, value) in values {
                object.insert(key.to_string_lossy(), tag_to_json(value));
            }
            JsonValue::Object(object)
        }
        Tag::IntArray(values) => JsonValue::Array(
            values
                .iter()
                .map(|value| JsonValue::Number(JsonNumber::from(*value)))
                .collect(),
        ),
        Tag::LongArray(values) => JsonValue::Array(
            values
                .iter()
                .map(|value| JsonValue::Number(JsonNumber::from(*value)))
                .collect(),
        ),
    }
}

fn json_to_tag(value: &JsonValue, depth: usize) -> Option<Tag> {
    if depth > 64 {
        return None;
    }
    match value {
        JsonValue::Null => Some(Tag::End),
        JsonValue::Bool(flag) => Some(Tag::Byte(i8::from(*flag))),
        JsonValue::Number(number) => {
            if let Some(value) = number.as_i64() {
                if let Ok(value) = i32::try_from(value) {
                    Some(Tag::Int(value))
                } else {
                    Some(Tag::Long(value))
                }
            } else {
                Some(Tag::Double(number.as_f64()?.to_bits()))
            }
        }
        JsonValue::String(text) => Some(Tag::String(text.as_str().into())),
        JsonValue::Array(values) => {
            let mut out = Vec::with_capacity(values.len());
            for value in values {
                out.push(json_to_tag(value, depth + 1)?);
            }
            Some(Tag::List(out))
        }
        JsonValue::Object(values) => {
            let mut compound = Compound::new();
            for (key, value) in values {
                compound.insert(key.as_str().into(), json_to_tag(value, depth + 1)?);
            }
            Some(Tag::Compound(compound))
        }
    }
}

fn components_json(stack: &ItemStack) -> String {
    let Some(components) = stack.components() else {
        return String::new();
    };
    if components.as_nbt().is_empty() {
        return String::new();
    }
    let value = tag_to_json(&Tag::Compound(components.as_nbt().clone()));
    mod_api::serde_json::to_string(&value).unwrap_or_default()
}

fn apply_output_components(mut stack: ItemStack, patch: Option<&JsonValue>) -> ItemStack {
    let Some(JsonValue::Object(values)) = patch else {
        return stack;
    };
    let mut compound = Compound::new();
    for (key, value) in values {
        if let Some(tag) = json_to_tag(value, 0) {
            compound.insert(key.as_str().into(), tag);
        }
    }
    let _ = stack.apply_components(&compound);
    stack
}

fn output_item_stack(host: &dyn Host, id: &str, count: i32, components: Option<&JsonValue>) -> Option<ItemStack> {
    let identifier = Identifier::parse(id).ok()?;
    let item = host.item_key(&identifier)?;
    let count = u32::try_from(count).ok()?;
    let stack = ItemStack::new(item, count)?;
    Some(apply_output_components(stack, components))
}

fn fluid_key_by_id(host: &dyn Host, id: &str) -> Option<FluidKey> {
    host.fluid_key(id)
}

fn ingredient_stacks(
    host: &dyn Host,
    resolved: &ResolvedItemIngredient,
    count: i32,
) -> Vec<Stack> {
    let count = u32::try_from(count.max(1)).unwrap_or(1);
    match resolved {
        ResolvedItemIngredient::Keys(keys) => keys
            .iter()
            .filter_map(|key| ItemStack::new(*key, count))
            .map(|stack| stack_from_item(&stack))
            .take(64)
            .collect(),
        ResolvedItemIngredient::Predicate(ingredient) => {
            let mut ids: Vec<String> = ingredient.order.clone();
            let mut extra: Vec<String> = ingredient
                .items
                .iter()
                .filter(|id| !ids.contains(id))
                .cloned()
                .collect();
            extra.sort();
            ids.extend(extra);
            let mut stacks = Vec::new();
            for id in ids {
                let Ok(identifier) = Identifier::parse(&id) else {
                    continue;
                };
                let Some(key) = host.item_key(&identifier) else {
                    continue;
                };
                let Some(stack) = ItemStack::new(key, count) else {
                    continue;
                };
                if ingredient.test(host, &stack) {
                    stacks.push(stack_from_item(&stack));
                    if stacks.len() == 64 {
                        break;
                    }
                }
            }
            stacks
        }
        ResolvedItemIngredient::Missing => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// RecipeView / estrutura
// ---------------------------------------------------------------------------

fn fits(x: i32, y: i32, width: i32, height: i32) -> bool {
    x >= 0
        && y >= 0
        && x + width <= CATEGORY_WIDTH
        && y + height <= CATEGORY_HEIGHT
}

fn grid_dimensions(slot_count: usize, preferred_width: usize) -> (u32, u32) {
    let count = slot_count.clamp(1, MAX_RECIPE_SLOTS);
    let width = preferred_width.clamp(1, 9).min(count);
    let height = count.div_ceil(width).clamp(1, 9);
    (width as u32, height as u32)
}

fn format_time(ticks: i32) -> String {
    // `String.format("%.1f", ticks / 20.0)` do Java arredonda metade para
    // cima (ex.: 45 ticks = 2.25 -> "2.3"); `{:.1}` do Rust usa metade para
    // par (2.2). O valor binario e' o mesmo do double do Java.
    let scaled = (f64::from(ticks) / 20.0) * 10.0;
    let tenths = (scaled + 0.5).floor() as i64;
    let signed = ticks < 0;
    let tenths = tenths.abs();
    if signed {
        format!("-{}.{}", tenths / 10, tenths % 10)
    } else {
        format!("{}.{}", tenths / 10, tenths % 10)
    }
}

fn energy_output_total(recipe: &MultiblockRecipe) -> i64 {
    recipe
        .outputs
        .iter()
        .filter_map(|output| match output {
            RecipeOutput::Energy(energy) => Some(i64::from(energy.amount)),
            _ => None,
        })
        .sum()
}

fn entity_selector_name(selector: &EntityTypeSelector) -> String {
    match selector {
        EntityTypeSelector::Direct(id) => {
            let (_, path) = id.split_once(':').unwrap_or(("minecraft", id.as_str()));
            crate::definitions::types::fallback_name(path)
        }
        EntityTypeSelector::Tag(tag) => format!("#{tag}"),
    }
}

fn chance_percent(chance: f32) -> Option<f32> {
    (chance < 0.999).then(|| (chance * 100.0).round())
}

fn chance_component(chance: f32) -> Option<Text> {
    chance_percent(chance).map(|percent| {
        Text::translate_with_fallback(
            "gui.infinity_nexus_multiblock.jei.chance",
            "Chance: %s%%",
            vec![Text::literal(format!("{percent}"))],
        )
    })
}

fn fallback_translate(_key: &str, fallback: &str, args: &[String]) -> String {
    crate::screen::fill_placeholders(fallback, args)
}

fn client_translate(
    host: &dyn ClientHost,
    key: &str,
    fallback: &str,
    args: &[String],
) -> String {
    let template = host
        .translate(key)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| fallback.to_string());
    crate::screen::fill_placeholders(&template, args)
}

type Translator<'a> = dyn Fn(&str, &str, &[String]) -> String + 'a;

/// Nota de stats da categoria de receita (chaves `gui.infinity_nexus_multiblock.
/// jei.*` do `en_us` com placeholders preenchidos; o painel nativo aceita
/// `note: String`).
pub fn stats_note(definition: &MultiblockDefinition, recipe: &MultiblockRecipe) -> String {
    stats_note_with(definition, recipe, &fallback_translate)
}

fn stats_note_with(
    definition: &MultiblockDefinition,
    recipe: &MultiblockRecipe,
    translate: &Translator<'_>,
) -> String {
    let mut parts = Vec::new();
    parts.push(translate(
        "gui.infinity_nexus_multiblock.jei.time",
        "Time: %ss",
        &[format_time(recipe.time)],
    ));
    let energy = recipe.energy();
    if energy > 0 {
        parts.push(translate(
            "gui.infinity_nexus_multiblock.jei.energy",
            "%s FE",
            &[energy.to_string()],
        ));
    }
    let energy_output = energy_output_total(recipe);
    if energy_output > 0 {
        parts.push(translate(
            "gui.infinity_nexus_multiblock.jei.energy_output",
            "Produces: %s FE",
            &[energy_output.to_string()],
        ));
    }
    let entities: Vec<&crate::recipes::EntityIngredient> = recipe.entity_inputs().collect();
    if !entities.is_empty() {
        let mut names: Vec<String> = Vec::new();
        for input in entities {
            let name = entity_selector_name(&input.selector);
            if !names.contains(&name) {
                names.push(name);
            }
        }
        parts.push(translate(
            "gui.infinity_nexus_multiblock.jei.entity_inputs",
            "Entities: %s",
            &[names.join(", ")],
        ));
    }
    parts.push(translate(
        "gui.infinity_nexus_multiblock.jei.tier",
        "Tier: %s",
        &[definition.tier.to_string()],
    ));
    parts.join(" | ")
}

fn push_well(wells: &mut Vec<RecipeWell>, well: RecipeWell) {
    if wells.len() < RecipeView::MAX_WELLS {
        wells.push(well);
    }
}

fn energy_icon() -> WellIcon {
    WellIcon::Sprite {
        name: "infinity_nexus_multiblock:gui/jei_energy".to_string(),
        tint: DEFAULT_ENERGY_COLOR as u32,
    }
}

fn energy_input_well(amount: i32, capacity: i64) -> RecipeWell {
    let amount_i64 = i64::from(amount.max(0));
    let capacity = capacity.max(amount_i64);
    RecipeWell::new(energy_icon(), amount_i64)
        .with_unit("FE")
        .with_tooltip(vec![
            Text::translate_with_fallback(
                "gui.infinity_nexus_multiblock.energy",
                "Energy",
                Vec::new(),
            ),
            Text::translate_with_fallback(
                "gui.infinity_nexus_multiblock.jei.energy_stored",
                "%s / %s FE",
                vec![
                    Text::literal(amount_i64.to_string()),
                    Text::literal(capacity.to_string()),
                ],
            ),
        ])
}

fn energy_output_well(amount: i64) -> RecipeWell {
    let amount = amount.max(0);
    RecipeWell::new(energy_icon(), amount)
        .with_unit("FE")
        .with_tooltip(vec![Text::translate_with_fallback(
            "gui.infinity_nexus_multiblock.jei.energy_output",
            "Produces: %s FE",
            vec![Text::literal(amount.to_string())],
        )])
}

fn entity_well(
    output: bool,
    selector: &EntityTypeSelector,
    count: i32,
    chance: f32,
) -> RecipeWell {
    let name = entity_selector_name(selector);
    let count_i64 = i64::from(count.max(0));
    let mut tooltip = vec![
        Text::translate_with_fallback(
            if output {
                "gui.infinity_nexus_multiblock.jei.entity_output"
            } else {
                "gui.infinity_nexus_multiblock.jei.entity_input"
            },
            if output {
                "Output entity"
            } else {
                "Input entity"
            },
            Vec::new(),
        ),
        Text::literal(format!("{name} x{}", count.max(0))),
    ];
    if output {
        if let Some(line) = chance_component(chance) {
            tooltip.push(line);
        }
    }
    RecipeWell::new(
        WellIcon::Sprite {
            name: "infinity_nexus_multiblock:gui/jei_entity".to_string(),
            tint: 0xFFFF_FFFF,
        },
        count_i64,
    )
    .with_tooltip(tooltip)
}

fn resource_well(kind: &str, id: &str, amount: i32) -> Option<RecipeWell> {
    if MultiblockAddons::jei_bridge(kind).is_none() {
        return None;
    }
    let (label, tint) = match MultiblockAddons::get(kind) {
        Some(type_) => (type_.display_name(id), type_.color(id)),
        None => (Text::literal(id), 0xFFFF_FFFF),
    };
    let amount_i64 = i64::from(amount.max(0));
    Some(
        RecipeWell::new(
            WellIcon::Sprite {
                name: format!("infinity_nexus_multiblock:gui/jei_resource/{kind}"),
                tint,
            },
            amount_i64,
        )
        .with_tooltip(vec![
            label,
            Text::translate_with_fallback(
                "gui.infinity_nexus_multiblock.jei.amount",
                "Amount: %s",
                vec![Text::literal(amount_i64.to_string())],
            ),
        ]),
    )
}

/// Converte uma receita na visao do painel nativo usando ingredientes ja
/// resolvidos. O layout pixel do Java vira uma grade generica do Horizon com
/// slots de entrada, resultados, fluidos e wells extras.
pub fn recipe_view_with(
    host: &dyn Host,
    definition: &MultiblockDefinition,
    recipe: &MultiblockRecipe,
    resolved: &ResolvedIngredients,
) -> RecipeView {
    recipe_view_with_translate(host, definition, recipe, resolved, &fallback_translate)
}

fn recipe_view_with_translate(
    host: &dyn Host,
    definition: &MultiblockDefinition,
    recipe: &MultiblockRecipe,
    resolved: &ResolvedIngredients,
    translate: &Translator<'_>,
) -> RecipeView {
    let layout = menu::layout_for(Some(definition));
    let item_inputs: Vec<&ItemIngredient> = recipe.item_inputs().collect();
    let ingredient_outputs: Vec<&RecipeOutput> = recipe
        .outputs
        .iter()
        .filter(|output| matches!(output, RecipeOutput::Item(_) | RecipeOutput::Fluid(_)))
        .collect();

    let mut input_slots: Vec<Vec<Stack>> = Vec::new();
    let mut input_index = 0usize;
    let mut output_index = 0usize;
    let mut results: Vec<RecipeResult> = Vec::new();
    let mut fluid_outputs: Vec<FluidStack> = Vec::new();
    let mut extra_inputs: Vec<RecipeWell> = Vec::new();
    let mut extra_outputs: Vec<RecipeWell> = Vec::new();

    let push_output = |output: &RecipeOutput,
                           host: &dyn Host,
                           results: &mut Vec<RecipeResult>,
                           fluid_outputs: &mut Vec<FluidStack>,
                           extra_outputs: &mut Vec<RecipeWell>| {
        match output {
            RecipeOutput::Item(item) => {
                if results.len() >= MAX_RESULTS {
                    return;
                }
                let Some(stack) = output_item_stack(
                    host,
                    &item.id,
                    item.count,
                    item.components.as_ref(),
                ) else {
                    return;
                };
                let mut result = RecipeResult::new(vec![stack_from_item(&stack)]);
                result.chance = chance_percent(item.chance);
                results.push(result);
            }
            RecipeOutput::Fluid(fluid) => {
                let Some(key) = fluid_key_by_id(host, &fluid.id) else {
                    return;
                };
                let amount = u32::try_from(fluid.amount.max(0)).unwrap_or(0);
                let stack = FluidStack::new(key, amount);
                if fluid_outputs.len() < 8 {
                    fluid_outputs.push(stack);
                } else {
                    let mut tooltip = vec![Text::literal(fluid.id.clone())];
                    if let Some(line) = chance_component(fluid.chance) {
                        tooltip.push(line);
                    }
                    push_well(
                        extra_outputs,
                        RecipeWell::new(WellIcon::Fluid(stack), i64::from(amount))
                            .with_unit("mB")
                            .with_tooltip(tooltip),
                    );
                }
            }
            _ => {}
        }
    };

    for placement in &layout.slots {
        let is_input = placement.role == ItemSlotRole::Input;
        let is_output = placement.role == ItemSlotRole::Output;
        let slot_y = placement.y + HEADER_HEIGHT;
        if !fits(placement.x, slot_y, SLOT_SIZE, SLOT_SIZE) {
            if is_input {
                input_index += 1;
            }
            if is_output {
                output_index += 1;
            }
            continue;
        }
        if is_input {
            let slots = if let Some(item_input) = item_inputs.get(input_index) {
                resolved
                    .items()
                    .get(input_index)
                    .map(|ingredient| ingredient_stacks(host, ingredient, item_input.count))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            if input_slots.len() < MAX_RECIPE_SLOTS {
                input_slots.push(slots);
            }
            input_index += 1;
        } else if is_output {
            if let Some(output) = ingredient_outputs.get(output_index) {
                push_output(
                    output,
                    host,
                    &mut results,
                    &mut fluid_outputs,
                    &mut extra_outputs,
                );
            }
            output_index += 1;
        }
    }

    if input_index == 0 {
        for (index, item_input) in item_inputs.iter().enumerate() {
            let x = 8 + (index as i32 % 3) * SLOT_SIZE;
            let y = 17 + HEADER_HEIGHT + (index as i32 / 3) * SLOT_SIZE;
            if !fits(x, y, SLOT_SIZE, SLOT_SIZE) {
                continue;
            }
            if input_slots.len() >= MAX_RECIPE_SLOTS {
                break;
            }
            let slots = resolved
                .items()
                .get(index)
                .map(|ingredient| ingredient_stacks(host, ingredient, item_input.count))
                .unwrap_or_default();
            input_slots.push(slots);
        }
    }

    if output_index == 0 {
        for (index, output) in ingredient_outputs.iter().enumerate() {
            let x = 120 + index as i32 * SLOT_SIZE;
            let y = 35 + HEADER_HEIGHT;
            if index < 3 && fits(x, y, SLOT_SIZE, SLOT_SIZE) {
                push_output(
                    output,
                    host,
                    &mut results,
                    &mut fluid_outputs,
                    &mut extra_outputs,
                );
            }
        }
    }

    let mut fluid_inputs: Vec<FluidStack> = Vec::new();
    for (index, fluid_input) in recipe.fluid_inputs().enumerate() {
        let Some(resolved_fluid) = resolved.fluids().get(index) else {
            continue;
        };
        let crate::recipes::ResolvedFluidIngredient::Keys(keys) = resolved_fluid else {
            continue;
        };
        let Some(key) = keys.first().copied() else {
            continue;
        };
        let amount = u32::try_from(fluid_input.amount.max(0)).unwrap_or(0);
        let stack = FluidStack::new(key, amount);
        if fluid_inputs.len() < 8 {
            fluid_inputs.push(stack);
        } else {
            push_well(
                &mut extra_inputs,
                RecipeWell::new(WellIcon::Fluid(stack), i64::from(amount)).with_unit("mB"),
            );
        }
    }

    let energy_capacity = definition
        .energy
        .as_ref()
        .map(|capability| i64::from(capability.capacity))
        .unwrap_or(0);
    for input in &recipe.inputs {
        match input {
            RecipeIngredient::Energy(amount) if *amount > 0 => {
                push_well(
                    &mut extra_inputs,
                    energy_input_well(
                        *amount,
                        energy_capacity.max(i64::from(*amount)),
                    ),
                );
            }
            RecipeIngredient::Entity(entity) => {
                push_well(
                    &mut extra_inputs,
                    entity_well(false, &entity.selector, entity.count, 1.0),
                );
            }
            RecipeIngredient::Resource(resource) => {
                if let Some(well) = resource_well(&resource.kind, &resource.id, resource.amount) {
                    push_well(&mut extra_inputs, well);
                }
            }
            _ => {}
        }
    }
    for output in &recipe.outputs {
        match output {
            RecipeOutput::Energy(energy) if energy.amount > 0 => {
                push_well(
                    &mut extra_outputs,
                    energy_output_well(i64::from(energy.amount)),
                );
            }
            RecipeOutput::Entity(entity) => {
                push_well(
                    &mut extra_outputs,
                    entity_well(true, &entity.selector, entity.count, entity.chance),
                );
            }
            RecipeOutput::Resource(resource) => {
                if let Some(well) = resource_well(&resource.kind, &resource.id, resource.amount) {
                    push_well(&mut extra_outputs, well);
                }
            }
            _ => {}
        }
    }
    extra_inputs.truncate(RecipeView::MAX_WELLS);
    extra_outputs.truncate(RecipeView::MAX_WELLS);

    let (width, height) = if input_index == 0 {
        grid_dimensions(input_slots.len(), 3)
    } else {
        grid_dimensions(input_slots.len(), 9)
    };
    let mut view = RecipeView::new(RecipeLayout::Grid, input_slots, results);
    view.width = width;
    view.height = height;
    view.fluid_inputs = fluid_inputs;
    view.fluid_outputs = fluid_outputs;
    view.note = stats_note_with(definition, recipe, translate);
    view.action = recipe.item_inputs().next().map(|_| true);
    view.with_extra_wells(extra_inputs, extra_outputs)
}

/// Converte a receita resolvendo os ingredientes no host atual.
pub fn recipe_view(
    host: &dyn Host,
    definition: &MultiblockDefinition,
    recipe: &MultiblockRecipe,
) -> RecipeView {
    let resolved = recipe.resolve_ingredients(host);
    recipe_view_with(host, definition, recipe, &resolved)
}

/// Versao do cliente: usa `ConfigClientHost::translate` na nota de stats.
pub fn recipe_view_client(
    host: &mut dyn ClientHost,
    definition: &MultiblockDefinition,
    recipe: &MultiblockRecipe,
) -> RecipeView {
    let host_client: &dyn ClientHost = &*host;
    let resolved = recipe.resolve_ingredients(host_client);
    let translate = |key: &str, fallback: &str, args: &[String]| {
        client_translate(host_client, key, fallback, args)
    };
    recipe_view_with_translate(host_client, definition, recipe, &resolved, &translate)
}

fn material_slot(material: &StructureMaterial) -> Vec<Stack> {
    let count = u32::try_from(material.count.max(1)).unwrap_or(1);
    material
        .stacks
        .iter()
        .filter_map(|stack| {
            let mut copy = stack.clone();
            copy.set_count(count).ok()?;
            Some(stack_from_item(&copy))
        })
        .take(64)
        .collect()
}

/// Nota textual da estrutura: descricoes dos materiais (e quantidade quando
/// maior que 1), no lugar dos tooltips ricos do JEI.
pub fn structure_note(structure: &MultiblockStructureData) -> String {
    let mut parts = Vec::new();
    let mut materials: Vec<&StructureMaterial> = structure.structure_materials.iter().collect();
    materials.truncate(STRUCTURE_MAX_MATERIALS);
    for material in materials {
        let count = material.count.max(1);
        if let Some(description) = &material.description {
            let text = description.plain();
            if count > 1 {
                parts.push(format!("{text} x{count}"));
            } else {
                parts.push(text);
            }
        } else if count > 1 {
            parts.push(format!("x{count}"));
        }
    }
    parts.join(", ")
}

/// Visao de estrutura: grade de materiais (ate 15, 8 por linha), controller
/// como resultado e nota com descricoes/quantidades. Sem preview 3D/toggle.
pub fn structure_view(structure: &MultiblockStructureData) -> RecipeView {
    let shown = structure
        .structure_materials
        .len()
        .min(STRUCTURE_MAX_MATERIALS);
    let mut slots = Vec::with_capacity(shown);
    for material in structure.structure_materials.iter().take(shown) {
        slots.push(material_slot(material));
    }
    let results = structure
        .controller()
        .map(|stack| vec![RecipeResult::new(vec![stack_from_item(stack)])])
        .unwrap_or_default();
    let (width, height) = grid_dimensions(slots.len(), STRUCTURE_PER_ROW);
    let mut view = RecipeView::new(RecipeLayout::Grid, slots, results);
    view.width = width;
    view.height = height;
    view.note = structure_note(structure);
    view
}

// ---------------------------------------------------------------------------
// Estado do painel do cliente
// ---------------------------------------------------------------------------

static RECIPE_EPOCH: AtomicU64 = AtomicU64::new(1);

/// Chamado quando o cache de receitas e' limpo/recarregado; o painel do
/// cliente reconstroi a pagina na proxima sincronizacao.
pub(crate) fn invalidate_recipe_cache() {
    RECIPE_EPOCH.fetch_add(1, Ordering::AcqRel);
}

fn recipe_epoch() -> u64 {
    RECIPE_EPOCH.load(Ordering::Acquire)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PanelPage {
    Items,
    Definition(String),
    Structures,
}

#[derive(Clone, Debug)]
struct PanelState {
    page: PanelPage,
    last_item_defs: Vec<Option<String>>,
    last_tab_defs: Vec<String>,
    last_recipe_ids: Vec<String>,
    registry_generation: Option<u64>,
    recipe_epoch: u64,
    style_sent: bool,
    dirty: bool,
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            page: PanelPage::Items,
            last_item_defs: Vec::new(),
            last_tab_defs: Vec::new(),
            last_recipe_ids: Vec::new(),
            registry_generation: None,
            recipe_epoch: 0,
            style_sent: false,
            dirty: true,
        }
    }
}

static PANEL_STATE: Mutex<Option<PanelState>> = Mutex::new(None);

fn with_panel_state<R>(f: impl FnOnce(&mut PanelState) -> R) -> R {
    let mut guard = PANEL_STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let state = guard.get_or_insert_with(PanelState::default);
    f(state)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PanelEventOutcome {
    None,
    Refresh,
    Transfer(String),
}

fn handle_panel_event(state: &mut PanelState, event: &PanelEvent) -> PanelEventOutcome {
    match event {
        PanelEvent::Clicked { index, .. } => {
            let Some(entry) = state.last_item_defs.get(*index as usize) else {
                return PanelEventOutcome::None;
            };
            state.page = match entry {
                Some(definition_id) => PanelPage::Definition(definition_id.clone()),
                None => PanelPage::Structures,
            };
            state.dirty = true;
            PanelEventOutcome::Refresh
        }
        PanelEvent::Action(index) => state
            .last_recipe_ids
            .get(*index as usize)
            .cloned()
            .map_or(PanelEventOutcome::None, PanelEventOutcome::Transfer),
        PanelEvent::Tab(index) => {
            let Some(definition_id) = state.last_tab_defs.get(*index as usize) else {
                return PanelEventOutcome::None;
            };
            state.page = PanelPage::Definition(definition_id.clone());
            state.dirty = true;
            PanelEventOutcome::Refresh
        }
        PanelEvent::Back => {
            state.page = PanelPage::Items;
            state.dirty = true;
            PanelEventOutcome::Refresh
        }
        _ => PanelEventOutcome::None,
    }
}

fn panel_items_for(
    host: &dyn Host,
    definitions: &[Arc<MultiblockDefinition>],
) -> (Vec<Option<String>>, Vec<Stack>) {
    let mut ids = Vec::new();
    let mut stacks = Vec::new();
    if let Some(controller) = content::controller_stack(host, None) {
        ids.push(None);
        stacks.push(stack_from_item(&controller));
    }
    for definition in definitions {
        if stacks.len() >= MAX_PANEL_ITEMS {
            break;
        }
        if let Some(controller) = content::controller_stack(host, Some(&definition.id)) {
            ids.push(Some(definition.id.clone()));
            stacks.push(stack_from_item(&controller));
        }
    }
    (ids, stacks)
}

struct PanelSnapshot {
    items: Option<Vec<Option<String>>>,
    tabs: Vec<String>,
    recipe_ids: Vec<String>,
}

fn translated_or(host: &dyn ClientHost, key: &str, fallback: &str) -> String {
    host.translate(key)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

fn send_items_page(
    host: &mut dyn ClientHost,
    definitions: &[Arc<MultiblockDefinition>],
) -> PanelSnapshot {
    let (ids, stacks) = panel_items_for(host, definitions);
    host.panel_items(content::MOD_ID, stacks);
    PanelSnapshot {
        items: Some(ids),
        tabs: Vec::new(),
        recipe_ids: Vec::new(),
    }
}

fn send_empty_panel(host: &mut dyn ClientHost) -> PanelSnapshot {
    host.panel_items(content::MOD_ID, Vec::new());
    PanelSnapshot {
        items: Some(Vec::new()),
        tabs: Vec::new(),
        recipe_ids: Vec::new(),
    }
}

fn definition_tabs(
    host: &dyn Host,
    definitions: &[Arc<MultiblockDefinition>],
) -> (Vec<String>, Vec<Stack>) {
    let mut ids = Vec::new();
    let mut stacks = Vec::new();
    for definition in definitions {
        if stacks.len() >= MAX_PANEL_TABS {
            break;
        }
        if let Some(controller) = content::controller_stack(host, Some(&definition.id)) {
            ids.push(definition.id.clone());
            stacks.push(stack_from_item(&controller));
        }
    }
    (ids, stacks)
}

fn send_structures_page(host: &mut dyn ClientHost) -> PanelSnapshot {
    let structures = collect_structures(host);
    if structures.is_empty() {
        return send_empty_panel(host);
    }
    let mut views = structures
        .iter()
        .take(MAX_PANEL_RECIPES)
        .map(structure_view)
        .collect::<Vec<_>>();
    let title = translated_or(
        host,
        "jei.infinity_nexus_multiblock.multiblock_structure",
        "Multiblock Structures",
    );
    host.panel_recipes(
        content::MOD_ID,
        &title,
        Vec::new(),
        0,
        std::mem::take(&mut views),
    );
    PanelSnapshot {
        items: None,
        tabs: Vec::new(),
        recipe_ids: Vec::new(),
    }
}

fn send_definition_page(
    host: &mut dyn ClientHost,
    definition_id: &str,
    definitions: &[Arc<MultiblockDefinition>],
) -> PanelSnapshot {
    let Some(definition) = registry::get(definition_id) else {
        return send_items_page(host, definitions);
    };
    let (tab_ids, tabs) = definition_tabs(host, definitions);
    let tab = tab_ids
        .iter()
        .position(|id| id == definition_id)
        .unwrap_or(0) as u32;

    if definition.mtype.is_recipe() {
        let recipes = recipes::for_definition(host, &definition);
        if !recipes.is_empty() {
            let mut recipe_ids = Vec::new();
            let mut views = Vec::new();
            for recipe in recipes.into_iter().take(MAX_PANEL_RECIPES) {
                recipe_ids.push(recipe.id.clone());
                views.push(recipe_view_client(host, &definition, &recipe));
            }
            let title = translated_or(
                host,
                "gui.infinity_nexus_multiblock.jei.category",
                "Multiblock Processing",
            );
            host.panel_recipes(content::MOD_ID, &title, tabs, tab, views);
            return PanelSnapshot {
                items: None,
                tabs: tab_ids,
                recipe_ids,
            };
        }
    }

    if let Some(structure) = structure_for_definition(host, &definition) {
        let title = translated_or(
            host,
            "jei.infinity_nexus_multiblock.multiblock_structure",
            "Multiblock Structures",
        );
        host.panel_recipes(content::MOD_ID, &title, tabs, tab, vec![structure_view(&structure)]);
        return PanelSnapshot {
            items: None,
            tabs: tab_ids,
            recipe_ids: Vec::new(),
        };
    }

    if !tabs.is_empty() {
        let title = translated_or(
            host,
            "gui.infinity_nexus_multiblock.jei.category",
            "Multiblock Processing",
        );
        host.panel_recipes(content::MOD_ID, &title, tabs, tab, Vec::new());
        return PanelSnapshot {
            items: None,
            tabs: tab_ids,
            recipe_ids: Vec::new(),
        };
    }
    send_empty_panel(host)
}

/// Envia estilo/itens/receitas ao painel nativo do Horizon. Preservado para
/// quando o Horizon expuser o JEI de verdade (desligado dos hooks em
/// `client_tick`/`panel_event`; ver `[DESATIVADO]` nesses pontos).
#[allow(dead_code)]
fn sync_panel(host: &mut dyn ClientHost) {
    let generation = registry::generation();
    let epoch = recipe_epoch();
    let (needs_sync, page, style_sent) = with_panel_state(|state| {
        let changed = state.registry_generation != Some(generation) || state.recipe_epoch != epoch;
        let needs = state.dirty || changed || !state.style_sent || state.registry_generation.is_none();
        (needs, state.page.clone(), state.style_sent)
    });
    if !needs_sync {
        return;
    }
    if !style_sent {
        host.panel_style(content::MOD_ID, PanelStyle::Viewer);
    }
    let definitions = registry::all();
    let snapshot = match page {
        PanelPage::Items => send_items_page(host, &definitions),
        PanelPage::Definition(definition_id) => {
            send_definition_page(host, &definition_id, &definitions)
        }
        PanelPage::Structures => send_structures_page(host),
    };
    with_panel_state(|state| {
        if let Some(items) = snapshot.items {
            state.last_item_defs = items;
        }
        state.last_tab_defs = snapshot.tabs;
        state.last_recipe_ids = snapshot.recipe_ids;
        state.registry_generation = Some(generation);
        state.recipe_epoch = epoch;
        state.style_sent = true;
        state.dirty = false;
        // Se a pagina apontava para definicao removida, o envio caiu nos itens.
        if matches!(state.page, PanelPage::Definition(ref id) if registry::get(id).is_none()) {
            state.page = PanelPage::Items;
        }
    });
}

/// `Hooks::client_tick_post`: sincroniza o painel no cliente.
///
/// [DESATIVADO por pedido] O painel nativo (`panel_items`/`panel_recipes`)
/// aparecia como uma aba extra no JEI do Horizon, por baixo do JEI padrao,
/// listando os multiblocos/estruturas. O registro/desenho fica preservado
/// (comentado) para quando o Horizon expuser o JEI de verdade:
/// `sync_panel(host);`.
pub fn client_tick(_host: &mut dyn ClientHost) {
    // [DESATIVADO] sync_panel(host);
}

/// `Hooks::recipes_received`: so marca o estado sujo; nunca chama metodos de
/// painel (o hook roda fora do tick/evento de painel).
pub fn on_recipes_received() {
    invalidate_recipe_cache();
    with_panel_state(|state| {
        state.dirty = true;
    });
}

/// `ClientPlayerNetworkEvent.LoggingOut`: limpa o estado local sem chamar o host.
pub fn clear_client() {
    let mut guard = PANEL_STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(PanelState::default());
}

/// Corpo original de `Hooks::panel_event` (preservado para quando o Horizon
/// expuser o JEI de verdade; chamado apenas pelos testes).
#[allow(dead_code)]
fn panel_event_inner(host: &mut dyn ClientHost, event: &mut PanelEventEvent<'_>) {
    if event.mod_id != content::MOD_ID {
        return;
    }
    let outcome = with_panel_state(|state| handle_panel_event(state, event.event));
    match outcome {
        PanelEventOutcome::None => {}
        PanelEventOutcome::Refresh => sync_panel(host),
        PanelEventOutcome::Transfer(recipe_id) => host.transfer_recipe_id(&recipe_id, false),
    }
}

/// `Hooks::panel_event`.
///
/// [DESATIVADO por pedido] junto com `client_tick`: sem painel nativo
/// registrado nao ha eventos/aba extra no JEI. Codigo preservado em
/// `panel_event_inner` (reativar com `panel_event_inner(host, event);`).
pub fn panel_event(_host: &mut dyn ClientHost, _event: &mut PanelEventEvent<'_>) {
    // [DESATIVADO] panel_event_inner(host, event);
}

// ---------------------------------------------------------------------------
// Transferencia de receita (MultiblockRecipeTransferInfo/Handler)
// ---------------------------------------------------------------------------

/// Escrita planejada de transferencia (controller -> BE; player -> inventario).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TransferPlan {
    pub controller_slots: Vec<(u32, Option<ItemStack>)>,
    pub player_slots: Vec<(u32, Option<ItemStack>, bool)>,
    pub moved: bool,
}

#[derive(Clone)]
struct InputCandidate<'a> {
    placement: &'a SlotPlacement,
    slot_index: usize,
    lock: Option<SlotLock>,
}

fn slot_may_place(
    host: &dyn Host,
    placement: &SlotPlacement,
    lock: Option<&SlotLock>,
    stack: &ItemStack,
) -> bool {
    if placement.role == ItemSlotRole::Output {
        return false;
    }
    if let Some(filter) = placement.filter.as_ref() {
        if !filter.matches(host, stack) {
            return false;
        }
    }
    if let Some(lock) = lock {
        if !lock.matches(stack) {
            return false;
        }
    }
    true
}

fn ingredient_accepts_slot(
    host: &dyn Host,
    resolved: &ResolvedItemIngredient,
    candidate: &InputCandidate<'_>,
) -> bool {
    match resolved {
        ResolvedItemIngredient::Keys(keys) => keys.iter().any(|key| {
            let stack = ItemStack::of(*key);
            slot_may_place(host, candidate.placement, candidate.lock.as_ref(), &stack)
        }),
        ResolvedItemIngredient::Predicate(ingredient) => {
            let mut ids: Vec<String> = ingredient.order.clone();
            let mut extra: Vec<String> = ingredient
                .items
                .iter()
                .filter(|id| !ids.contains(id))
                .cloned()
                .collect();
            extra.sort();
            ids.extend(extra);
            ids.iter().any(|id| {
                let Ok(identifier) = Identifier::parse(id) else {
                    return false;
                };
                let Some(key) = host.item_key(&identifier) else {
                    return false;
                };
                let stack = ItemStack::of(key);
                ingredient.test(host, &stack)
                    && slot_may_place(host, candidate.placement, candidate.lock.as_ref(), &stack)
            })
        }
        ResolvedItemIngredient::Missing => false,
    }
}

fn match_input_slots(
    host: &dyn Host,
    recipe: &MultiblockRecipe,
    resolved: &ResolvedIngredients,
    layout: &MultiblockMenuLayout,
    locks: &[(String, SlotLock)],
) -> Option<Vec<usize>> {
    let item_inputs: Vec<&ItemIngredient> = recipe.item_inputs().collect();
    if item_inputs.len() != resolved.items().len() {
        return None;
    }
    let mut available: Vec<InputCandidate<'_>> = Vec::new();
    for placement in layout
        .slots
        .iter()
        .filter(|placement| placement.role == ItemSlotRole::Input)
    {
        let Ok(slot_index) = usize::try_from(placement.index) else {
            return None;
        };
        available.push(InputCandidate {
            placement,
            slot_index,
            lock: state::slot_lock_in(layout, locks, placement.index).cloned(),
        });
    }
    if item_inputs.len() > available.len() {
        return None;
    }
    let mut assignment = vec![0usize; item_inputs.len()];
    let mut used = vec![false; available.len()];
    fn assign(
        host: &dyn Host,
        index: usize,
        resolved: &ResolvedIngredients,
        available: &[InputCandidate<'_>],
        assignment: &mut [usize],
        used: &mut [bool],
    ) -> bool {
        if index >= resolved.items().len() {
            return true;
        }
        let ingredient = &resolved.items()[index];
        for slot_index in 0..available.len() {
            if used[slot_index] || !ingredient_accepts_slot(host, ingredient, &available[slot_index])
            {
                continue;
            }
            used[slot_index] = true;
            assignment[index] = slot_index;
            if assign(host, index + 1, resolved, available, assignment, used) {
                return true;
            }
            used[slot_index] = false;
        }
        false
    }
    if !assign(host, 0, resolved, &available, &mut assignment, &mut used) {
        return None;
    }
    Some(assignment)
}

fn recipe_item_count(input: &ItemIngredient) -> u32 {
    u32::try_from(input.count.max(0)).unwrap_or(0)
}

fn player_stack_matches(host: &dyn Host, resolved: &ResolvedItemIngredient, stack: &ItemStack) -> bool {
    match resolved {
        ResolvedItemIngredient::Keys(keys) => keys.contains(&stack.item()),
        ResolvedItemIngredient::Predicate(ingredient) => ingredient.test(host, stack),
        ResolvedItemIngredient::Missing => false,
    }
}

fn plan_one_set(
    host: &dyn Host,
    recipe: &MultiblockRecipe,
    resolved: &ResolvedIngredients,
    candidates: &[InputCandidate<'_>],
    assignment: &[usize],
    player: &mut BTreeMap<u32, ItemStack>,
    controller: &mut [Option<ItemStack>],
    additional: bool,
) -> Result<bool, RecipeTransferResult> {
    let before_player = player.clone();
    let before_controller = controller.to_vec();
    let result = plan_one_set_inner(
        host,
        recipe,
        resolved,
        candidates,
        assignment,
        player,
        controller,
        additional,
    );
    if let Err(error) = result {
        *player = before_player;
        controller.clone_from_slice(&before_controller);
        return Err(error);
    }
    let changed = *player != before_player || *controller != before_controller;
    Ok(changed)
}

fn plan_one_set_inner(
    host: &dyn Host,
    recipe: &MultiblockRecipe,
    resolved: &ResolvedIngredients,
    candidates: &[InputCandidate<'_>],
    assignment: &[usize],
    player: &mut BTreeMap<u32, ItemStack>,
    controller: &mut [Option<ItemStack>],
    additional: bool,
) -> Result<(), RecipeTransferResult> {
    let item_inputs: Vec<&ItemIngredient> = recipe.item_inputs().collect();
    for (ingredient_index, item_input) in item_inputs.iter().enumerate() {
        let Some(&candidate_index) = assignment.get(ingredient_index) else {
            return Err(RecipeTransferResult::Missing);
        };
        let Some(candidate) = candidates.get(candidate_index) else {
            return Err(RecipeTransferResult::NotIntoMenu);
        };
        let Some(resolved_ingredient) = resolved.items().get(ingredient_index) else {
            return Err(RecipeTransferResult::Missing);
        };
        let slot_index = candidate.slot_index;
        if slot_index >= controller.len() {
            return Err(RecipeTransferResult::NoRoom);
        }
        let needed = recipe_item_count(item_input);
        let existing = controller[slot_index].clone();
        let existing_count = existing.as_ref().map_or(0, ItemStack::count);
        if let Some(existing) = existing.as_ref() {
            if !player_stack_matches(host, resolved_ingredient, existing) {
                return Err(RecipeTransferResult::NoRoom);
            }
            if !slot_may_place(host, candidate.placement, candidate.lock.as_ref(), existing) {
                return Err(RecipeTransferResult::NoRoom);
            }
        }
        let need_add = if additional {
            needed
        } else {
            needed.saturating_sub(existing_count)
        };
        if need_add == 0 {
            continue;
        }
        let available_total: u64 = player
            .values()
            .filter(|source| {
                player_stack_matches(host, resolved_ingredient, source)
                    && slot_may_place(
                        host,
                        candidate.placement,
                        candidate.lock.as_ref(),
                        source,
                    )
            })
            .map(|source| u64::from(source.count()))
            .sum();
        if available_total < u64::from(need_add) {
            return Err(RecipeTransferResult::Missing);
        }
        let mut remaining = need_add;
        let slot_numbers: Vec<u32> = player.keys().copied().collect();
        for slot in slot_numbers {
            if remaining == 0 {
                break;
            }
            let Some(source) = player.get(&slot).cloned() else {
                continue;
            };
            if !player_stack_matches(host, resolved_ingredient, &source) {
                continue;
            }
            if !slot_may_place(host, candidate.placement, candidate.lock.as_ref(), &source) {
                continue;
            }
            let current_target = controller[slot_index].clone();
            let current_count = current_target.as_ref().map_or(0, ItemStack::count);
            let limit = (candidate.placement.limit.max(0) as u32)
                .min(crate::keys::DEFAULT_MAX_STACK)
                .min(infinity_nexus_core::utils::effective_max_stack_size(
                    host, &source,
                ));
            let room = limit.saturating_sub(current_count);
            if room == 0 {
                continue;
            }
            let take = remaining.min(source.count()).min(room);
            if take == 0 {
                continue;
            }
            let changed_target = match current_target {
                Some(mut target) => {
                    if target.count().checked_add(take).is_none() {
                        return Err(RecipeTransferResult::NoRoom);
                    }
                    if target.set_count(target.count() + take).is_err() {
                        return Err(RecipeTransferResult::NoRoom);
                    }
                    target
                }
                None => {
                    let mut target = source.clone();
                    if target.set_count(take).is_err() {
                        return Err(RecipeTransferResult::NoRoom);
                    }
                    target
                }
            };
            controller[slot_index] = Some(changed_target);
            if source.count() == take {
                player.remove(&slot);
            } else {
                let mut left = source;
                if left.set_count(left.count() - take).is_err() {
                    return Err(RecipeTransferResult::Missing);
                }
                player.insert(slot, left);
            }
            remaining -= take;
        }
        if remaining > 0 {
            // O wrapper restaura jogador/controller em qualquer Err. Se havia
            // itens suficientes mas os slots nao comportaram tudo, e' falta de
            // espaco (NoRoom), nao de itens.
            return Err(if available_total >= u64::from(need_add) {
                RecipeTransferResult::NoRoom
            } else {
                RecipeTransferResult::Missing
            });
        }
    }
    Ok(())
}

/// Nucleo puro do `menu_transfer` (plano sem tocar no host).
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_transfer(
    host: &dyn Host,
    recipe: &MultiblockRecipe,
    resolved: &ResolvedIngredients,
    layout: &MultiblockMenuLayout,
    locks: &[(String, SlotLock)],
    player_slots: &[(u32, ItemStack)],
    controller_slots: &[Option<ItemStack>],
    max: bool,
) -> Result<TransferPlan, RecipeTransferResult> {
    let item_inputs: Vec<&ItemIngredient> = recipe.item_inputs().collect();
    if item_inputs.is_empty() {
        return Err(RecipeTransferResult::NotIntoMenu);
    }
    if resolved.items().len() != item_inputs.len() {
        return Err(RecipeTransferResult::Missing);
    }
    let candidates: Vec<InputCandidate<'_>> = layout
        .slots
        .iter()
        .filter(|placement| placement.role == ItemSlotRole::Input)
        .map(|placement| InputCandidate {
            placement,
            slot_index: placement.index.max(0) as usize,
            lock: state::slot_lock_in(layout, locks, placement.index).cloned(),
        })
        .collect();
    if item_inputs.len() > candidates.len() {
        return Err(RecipeTransferResult::NotIntoMenu);
    }
    let assignment = match_input_slots(host, recipe, resolved, layout, locks)
        .ok_or(RecipeTransferResult::NotIntoMenu)?;

    let mut initial_player: BTreeMap<u32, ItemStack> = BTreeMap::new();
    for (slot, stack) in player_slots {
        if *slot < menu::PLAYER_INVENTORY_SIZE as u32 {
            initial_player.insert(*slot, stack.clone());
        }
    }
    let mut sim_player = initial_player.clone();
    let mut initial_controller: Vec<Option<ItemStack>> = controller_slots.to_vec();
    if initial_controller.len() < menu::DEFAULT_SLOTS {
        initial_controller.resize(menu::DEFAULT_SLOTS, None);
    }
    let mut sim_controller = initial_controller.clone();

    let first = plan_one_set(
        host,
        recipe,
        resolved,
        &candidates,
        &assignment,
        &mut sim_player,
        &mut sim_controller,
        false,
    );
    match first {
        Ok(_) => {}
        Err(error) => return Err(error),
    }
    if max {
        loop {
            let mut next_player = sim_player.clone();
            let mut next_controller = sim_controller.clone();
            let attempt = plan_one_set(
                host,
                recipe,
                resolved,
                &candidates,
                &assignment,
                &mut next_player,
                &mut next_controller,
                true,
            );
            match attempt {
                Ok(true) => {
                    sim_player = next_player;
                    sim_controller = next_controller;
                }
                Ok(false) | Err(_) => break,
            }
        }
    }

    let mut controller_writes = Vec::new();
    for (slot, after) in sim_controller.iter().enumerate().take(initial_controller.len()) {
        if initial_controller[slot] != *after {
            controller_writes.push((slot as u32, after.clone()));
        }
    }
    let mut player_writes = Vec::new();
    for (slot, before) in &initial_player {
        let after = sim_player.get(slot).cloned();
        if Some(before) == after.as_ref() {
            continue;
        }
        let same_item = after
            .as_ref()
            .is_some_and(|new_stack| new_stack.item() == before.item());
        player_writes.push((*slot, after, same_item));
    }
    let moved = !controller_writes.is_empty() || !player_writes.is_empty();
    Ok(TransferPlan {
        controller_slots: controller_writes,
        player_slots: player_writes,
        moved,
    })
}

/// Hook servidor `MenuPart::menu_transfer` do controller
/// (`MultiblockJeiPlugin.registerRecipeTransferHandlers`).
pub fn menu_transfer(
    host: &mut dyn ServerHost,
    event: &MenuTransferEvent<'_>,
) -> Option<RecipeTransferResult> {
    if event.menu != crate::MENU_ID {
        return None;
    }
    let definition = menu::definition_at(host, event.pos)?;
    let recipe = recipes::get(host, event.recipe)?;
    if !definition.mtype.is_recipe() || recipe.definition != definition.id {
        return None;
    }
    let item_inputs: Vec<&ItemIngredient> = recipe.item_inputs().collect();
    if item_inputs.is_empty() {
        return Some(RecipeTransferResult::NotIntoMenu);
    }
    let resolved = recipe.resolve_ingredients(host);
    if resolved.items().len() < item_inputs.len() {
        return Some(RecipeTransferResult::Missing);
    }
    let layout = menu::layout_for(Some(&definition));
    let pos = event.pos?;
    let locks = menu::slot_locks_at(host, pos);
    let entity = {
        let level = host.level(host.dimension())?;
        host.block_entity(level, pos)?
    };
    let player = host.player(event.player)?;
    let player_slots = player.inventory_slots(host)?;
    let mut controller_slots = vec![None; menu::DEFAULT_SLOTS];
    {
        let host_ref: &dyn Host = host;
        for (slot, entry) in controller_slots.iter_mut().enumerate() {
            *entry = entity
                .item_slot(host_ref, slot as u32)
                .ok()
                .flatten();
        }
    }
    let plan = match plan_transfer(
        host,
        &recipe,
        &resolved,
        &layout,
        &locks,
        &player_slots,
        &controller_slots,
        event.max,
    ) {
        Ok(plan) => plan,
        Err(result) => return Some(result),
    };
    if event.dry_run {
        return Some(RecipeTransferResult::Moves);
    }
    if !plan.moved {
        return Some(RecipeTransferResult::Moves);
    }
    let applied = host.transaction(|host, tx| -> Result<bool, ()> {
        for (slot, stack) in &plan.controller_slots {
            match entity.set_item_slot(host, tx, *slot, stack.clone()) {
                Ok(true) => {}
                _ => return Err(()),
            }
        }
        for (slot, stack, use_update) in &plan.player_slots {
            match (stack, *use_update) {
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
        Ok(!plan.controller_slots.is_empty())
    });
    match applied {
        Ok(controller_changed) => {
            if controller_changed {
                let _ = entity.set_changed(host);
            }
            Some(RecipeTransferResult::Moves)
        }
        Err(()) => Some(RecipeTransferResult::NoRoom),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::OnceLock;

    use infinity_nexus_core::utils::compound_get;

    use mod_api::prelude::{
        BlockStatesHost, ConfigClientHost, ConfigHost, EntitiesHost, ItemsHost,
        RecipesBackend, RecipesClientHost, RecipesHost,
    };
    use mod_api::testing::FakeHost;
    use mod_api::{
        Backend, BackendRef, BlockKey, BlockState, FluidIngredient, Ingredient,
        IngredientKeysError, ItemKey, LevelRef, Recipe, RecipeBookCategory, RecipeJsonError,
    };
    use mod_api::serde_json::json;

    use crate::definitions::types::{
        BlockMatcher, CapabilityPorts, EnergyCapability, ItemFilter, ItemSlot, MatcherKind,
        MultiblockModel, MultiblockPattern, MultiblockShape, MultiblockSounds, MultiblockTextures,
        MultiblockType, PatternCell,
    };
    use crate::recipes::{
        EnergyOutput, EntityIngredient, EntityOutput, FluidIngredientSpec, FluidOutput,
        ItemIngredientSpec, ItemOutput, RecipeOutput, ResourceIngredient, ResourceOutput,
        ResolvedFluidIngredient,
    };

    fn base_definition(id: &str) -> MultiblockDefinition {
        MultiblockDefinition {
            id: id.to_string(),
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
            inventory_rows: 0,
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

    fn slot(id: &str, role: ItemSlotRole, filter: Option<ItemFilter>, limit: i32) -> ItemSlot {
        ItemSlot {
            id: id.to_string(),
            role,
            filter,
            limit,
            insert_faces: role.default_insert_faces(),
            extract_faces: role.default_extract_faces(),
            position: None,
        }
    }

    fn make_recipe(id: &str, definition: &str) -> Arc<MultiblockRecipe> {
        Arc::new(MultiblockRecipe {
            id: id.to_string(),
            definition: definition.to_string(),
            time: 100,
            inputs: Vec::new(),
            outputs: Vec::new(),
            dimensions: Vec::new(),
        })
    }

    fn item_input_ingredient(id: &str, count: i32) -> RecipeIngredient {
        RecipeIngredient::Item(ItemIngredient {
            ingredient: ItemIngredientSpec::Item(id.to_string()),
            count,
        })
    }

    fn fluid_input_ingredient(id: &str, amount: i32) -> RecipeIngredient {
        RecipeIngredient::Fluid(crate::recipes::FluidIngredient {
            ingredient: FluidIngredientSpec::Id(id.to_string()),
            amount,
        })
    }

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
        ItemsHost::item_key(host, &Identifier::parse(id).expect("valid item id"))
            .expect("resolved item")
    }

    fn item_stack(host: &FakeHost, id: &str, count: u32) -> ItemStack {
        ItemStack::new(item_key(host, id), count).expect("nonzero stack")
    }

    fn fluid_key(host: &FakeHost, id: &str) -> FluidKey {
        BlockStatesHost::fluid_key(host, id).expect("resolved fluid")
    }

    fn resolved_items(host: &FakeHost, ids: &[&str]) -> ResolvedIngredients {
        ResolvedIngredients {
            item: ids
                .iter()
                .map(|id| {
                    ResolvedItemIngredient::Keys(
                        vec![item_key(host, id)].into(),
                    )
                })
                .collect(),
            fluid: Vec::new(),
        }
    }

    #[derive(Clone, Debug)]
    struct PanelCall {
        mod_id: String,
        title: String,
        tabs: Vec<Stack>,
        tab: u32,
        views: Vec<RecipeView>,
    }

    struct JeiHost {
        inner: FakeHost,
        recipes: Vec<Recipe>,
        translations: RefCell<BTreeMap<String, String>>,
        styles: RefCell<Vec<(String, PanelStyle)>>,
        item_panels: RefCell<Vec<(String, Vec<Stack>)>>,
        recipe_panels: RefCell<Vec<PanelCall>>,
        transfers: RefCell<Vec<(String, bool)>>,
    }

    impl JeiHost {
        fn new(items: &[&str], fluids: &[&str], recipes: Vec<Recipe>) -> Self {
            Self {
                inner: test_host(items, fluids),
                recipes,
                translations: RefCell::new(BTreeMap::new()),
                styles: RefCell::new(Vec::new()),
                item_panels: RefCell::new(Vec::new()),
                recipe_panels: RefCell::new(Vec::new()),
                transfers: RefCell::new(Vec::new()),
            }
        }

        fn translate(&self, key: &str, value: &str) {
            self.translations
                .borrow_mut()
                .insert(key.to_string(), value.to_string());
        }
    }

    impl Host for JeiHost {
        fn backend(&self) -> Option<BackendRef<'_>> {
            Some(mod_api::__private::backend_ref(self))
        }
    }

    impl ClientHost for JeiHost {}

    impl Backend for JeiHost {}

    mod_api::impl_host_areas!(
        JeiHost,
        except(block_states, config, entities, items, recipes)
    );
    mod_api::impl_client_host_areas!(JeiHost, except(config, recipes));
    mod_api::impl_backend_areas!(JeiHost, except(recipes));

    impl ConfigHost for JeiHost {
        fn dimension(&self) -> &'static str {
            "minecraft:overworld"
        }
    }

    impl EntitiesHost for JeiHost {
        fn level(&self, _dimension: &str) -> Option<LevelRef> {
            None
        }
    }

    impl ItemsHost for JeiHost {
        fn item_key(&self, id: &Identifier) -> Option<ItemKey> {
            ItemsHost::item_key(&self.inner, id)
        }

        fn max_stack_size(&self, item: ItemKey) -> Option<u32> {
            ItemsHost::max_stack_size(&self.inner, item)
        }

        fn item_default_component(&self, item: ItemKey, component: &str) -> Option<Tag> {
            ItemsHost::item_default_component(&self.inner, item, component)
        }
    }

    impl BlockStatesHost for JeiHost {
        fn fluid_key(&self, id: &str) -> Option<FluidKey> {
            BlockStatesHost::fluid_key(&self.inner, id)
        }
    }

    impl ConfigClientHost for JeiHost {
        fn translate(&self, key: &str) -> Option<String> {
            self.translations.borrow().get(key).cloned()
        }
        fn set_translations(&self, _code: &str, _entries: &[(String, String)]) -> Option<()> {
            None
        }
        fn clear_translations(&self) -> Option<()> {
            None
        }
        fn setting_bool(&self, _key: &str) -> Option<bool> {
            None
        }
        fn setting_choice(&self, _key: &str) -> Option<u32> {
            None
        }
        fn setting_f64(&self, _key: &str) -> Option<f64> {
            None
        }
        fn setting_color(&self, _key: &str) -> Option<u32> {
            None
        }
        fn official_extra_settings(&self) -> Vec<(String, String)> {
            Vec::new()
        }
    }

    impl RecipesHost for JeiHost {
        fn recipes_of_type(&self, kind: &str) -> Arc<[Recipe]> {
            self.recipes
                .iter()
                .filter(|recipe| recipe.kind == kind)
                .cloned()
                .collect::<Vec<_>>()
                .into()
        }

        fn recipe_types(&self) -> Arc<[String]> {
            Vec::new().into()
        }

        fn recipe_ingredient(&self, text: &str) -> Result<Option<Ingredient>, RecipeJsonError> {
            let Ok(value) = mod_api::serde_json::from_str::<JsonValue>(text) else {
                return Err(RecipeJsonError::InvalidJson);
            };
            Ok(match value {
                JsonValue::String(id) => Some(Ingredient::of(vec![id])),
                _ => None,
            })
        }

        fn recipe_fluid_ingredient(
            &self,
            _text: &str,
        ) -> Result<Option<FluidIngredient>, RecipeJsonError> {
            Ok(None)
        }

        fn recipe_result(&self, _text: &str) -> Result<Option<ItemStack>, RecipeJsonError> {
            Ok(None)
        }

        fn known_recipes(&mut self) -> Arc<[i32]> {
            Vec::new().into()
        }

        fn recipe_book_category(&mut self, _kind: &str) -> Option<RecipeBookCategory> {
            None
        }
    }

    impl RecipesBackend for JeiHost {
        fn recipe_ingredient_item_keys(
            &self,
            ingredient: &Ingredient,
        ) -> Result<Arc<[ItemKey]>, IngredientKeysError> {
            let mut keys = Vec::new();
            for id in &ingredient.order {
                let identifier = Identifier::parse(id).map_err(|_| IngredientKeysError::UnknownItem)?;
                let key = ItemsHost::item_key(self, &identifier)
                    .ok_or(IngredientKeysError::UnknownItem)?;
                keys.push(key);
            }
            Ok(keys.into())
        }

        fn recipe_ingredient_test(&self, ingredient: &Ingredient, stack: &ItemStack) -> bool {
            ingredient
                .order
                .iter()
                .chain(ingredient.items.iter())
                .filter_map(|id| Identifier::parse(id).ok())
                .any(|identifier| {
                    ItemsHost::item_key(self, &identifier) == Some(stack.item())
                })
        }
    }

    impl RecipesClientHost for JeiHost {
        fn panel_items(&mut self, mod_id: &str, items: Vec<Stack>) {
            self.item_panels
                .borrow_mut()
                .push((mod_id.to_string(), items));
        }

        fn panel_style(&mut self, mod_id: &str, style: PanelStyle) {
            self.styles.borrow_mut().push((mod_id.to_string(), style));
        }

        fn panel_recipes(
            &mut self,
            mod_id: &str,
            title: &str,
            tabs: Vec<Stack>,
            tab: u32,
            views: Vec<RecipeView>,
        ) {
            self.recipe_panels.borrow_mut().push(PanelCall {
                mod_id: mod_id.to_string(),
                title: title.to_string(),
                tabs,
                tab,
                views,
            });
        }

        fn transfer_recipe_id(&mut self, recipe: &str, max: bool) {
            self.transfers
                .borrow_mut()
                .push((recipe.to_string(), max));
        }
    }

    // -----------------------------------------------------------------------
    // Identificadores, catalogo e componentes
    // -----------------------------------------------------------------------

    #[test]
    fn identifiers_follow_java_category_paths_and_reject_invalid_ids() {
        assert_eq!(
            recipe_identifier("mymod:crush/iron", "infinity_nexus_multiblock:forge")
                .expect("valid category id")
                .to_string(),
            "mymod:crush/iron/infinity_nexus_multiblock/forge"
        );
        assert_eq!(
            recipe_identifier("mymod:crush", "forge").expect("vanilla namespace fallback").to_string(),
            "mymod:crush/minecraft/forge"
        );
        assert!(recipe_identifier("bad id", "test:def").is_none());
        assert!(recipe_identifier("test:recipe", "bad id").is_none());
        assert!(recipe_identifier("", "test:def").is_none());
        assert_eq!(
            structure_identifier("infinity_nexus_multiblock:forge")
                .expect("valid structure id")
                .to_string(),
            "infinity_nexus_multiblock:multiblock_structure/infinity_nexus_multiblock/forge"
        );
        assert_eq!(
            structure_identifier("forge").expect("default namespace").to_string(),
            "infinity_nexus_multiblock:multiblock_structure/minecraft/forge"
        );
        assert!(structure_identifier("Bad Id").is_none());

        let definition = Arc::new(base_definition("test:forge"));
        let recipe = make_recipe("test:crush", "test:forge");
        let jei = MultiblockJeiRecipe::new(Arc::clone(&definition), Arc::clone(&recipe));
        assert_eq!(jei.id, "test:crush");
        assert!(Arc::ptr_eq(&jei.recipe, &recipe));
        assert!(Arc::ptr_eq(&jei.definition, &definition));
        assert_eq!(
            jei.category_identifier().map(|id| id.to_string()),
            Some("test:crush/test/forge".to_string())
        );
        assert_eq!(
            jei.recipe_identifier().map(|id| id.to_string()),
            Some("test:crush".to_string())
        );
    }

    #[test]
    fn collect_recipes_filters_recipe_definitions_and_groups_by_first_definition() {
        let mut forge = base_definition("test:forge");
        forge.mtype = MultiblockType::Recipe;
        let mut storage = base_definition("test:storage");
        storage.mtype = MultiblockType::Storage;
        let mut example = base_definition("test:example");
        example.mtype = MultiblockType::RecipeExample;
        let definitions = vec![Arc::new(forge), Arc::new(storage), Arc::new(example.clone())];

        let r1 = make_recipe("test:b", "test:forge");
        let r2 = make_recipe("test:missing", "test:unknown");
        let r3 = make_recipe("test:a", "test:example");
        let r4 = make_recipe("test:c", "test:forge");
        let r5 = make_recipe("test:d", "test:storage");
        let r6 = make_recipe("test:first", "test:example");
        let parsed = vec![r1.clone(), r2, r3.clone(), r4.clone(), r5, r6.clone()];
        let loaded = |id: &str| id == "test:forge" || id == "test:storage" || id == "test:example";
        let index = recipes::test_index(&parsed, 7, loaded);
        assert_eq!(index.len(), 5);

        let collected = collect_recipes_from_index(&index, &definitions);
        let ids: Vec<&str> = collected.iter().map(|entry| entry.id.as_str()).collect();
        // test:b/test:c primeiro (primeira definicao no indice), depois test:a
        // e test:first (RecipeExample tambem e' is_recipe), storage e missing
        // ficam de fora.
        assert_eq!(ids, vec!["test:b", "test:c", "test:a", "test:first"]);
        assert_eq!(collected[0].definition.id, "test:forge");
        assert_eq!(collected[2].definition.id, "test:example");
        assert_eq!(collected[3].definition.id, "test:example");
        assert!(Arc::ptr_eq(&collected[0].recipe, &r1));
        assert!(Arc::ptr_eq(&collected[1].recipe, &r4));
        assert!(Arc::ptr_eq(&collected[2].recipe, &r3));
        assert!(Arc::ptr_eq(&collected[3].recipe, &r6));

        // Definicao de tipo StorageExample tambem nao e' receita.
        let mut storage_example = base_definition("test:storage_example");
        storage_example.mtype = MultiblockType::StorageExample;
        let parsed2 = vec![make_recipe("test:s", "test:storage_example")];
        let index2 = recipes::test_index(&parsed2, 8, |_| true);
        let none = collect_recipes_from_index(&index2, &[Arc::new(storage_example)]);
        assert!(none.is_empty());
    }

    #[test]
    fn collect_recipes_reads_host_index_and_skips_unloaded_definitions() {
        let recipe_json = json!({
            "type": recipes::RECIPE_TYPE,
            "definition": "test:forge",
            "time": 40,
            "inputs": [{"type": "item", "ingredient": "minecraft:stone", "count": 1}],
            "outputs": [{"type": "energy", "amount": 10}]
        });
        let host = JeiHost::new(
            &[],
            &[],
            vec![
                Recipe::new("test:loaded", recipes::RECIPE_TYPE, Arc::new(recipe_json)),
                Recipe::new(
                    "test:other",
                    recipes::RECIPE_TYPE,
                    Arc::new(json!({
                        "type": recipes::RECIPE_TYPE,
                        "definition": "test:absent",
                        "inputs": [{"type": "item", "ingredient": "minecraft:stone", "count": 1}]
                    })),
                ),
            ],
        );
        let mut forge = base_definition("test:forge");
        forge.tier = 2;
        let original = registry::all();
        let original_map = original
            .into_iter()
            .map(|definition| (definition.id.clone(), (*definition).clone()))
            .collect::<BTreeMap<_, _>>();
        let _guard = state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut replaced = original_map.clone();
        replaced.insert(forge.id.clone(), forge);
        registry::replace_all(replaced);
        recipes::clear_cache();
        let result = collect_recipes(&host);
        recipes::clear_cache();
        registry::replace_all(original_map);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].id, "test:loaded");
        assert_eq!(result[0].recipe.time, 40);
    }

    // -----------------------------------------------------------------------
    // Conversao de stacks/componentes
    // -----------------------------------------------------------------------

    #[test]
    fn components_json_and_stack_from_item_round_trip_definition_component() {
        let host = test_host(
            &["infinity_nexus_multiblock:multiblock_controller", "minecraft:stone"],
            &[],
        );
        let plain = content::controller_stack(&host, None).expect("controller item");
        assert_eq!(components_json(&plain), "");
        let stack = stack_from_item(&plain);
        assert_eq!(stack.count, 1);
        assert_eq!(stack.item, item_key(&host, "infinity_nexus_multiblock:multiblock_controller"));
        assert_eq!(stack.components, "");

        let with_def =
            content::controller_stack(&host, Some("test:forge")).expect("controller with def");
        let components = components_json(&with_def);
        assert!(!components.is_empty());
        assert!(components.contains(components::DEFINITION_COMPONENT_ID));
        let parsed: JsonValue = mod_api::serde_json::from_str(&components).expect("components json");
        let entry = parsed
            .get(components::DEFINITION_COMPONENT_ID)
            .and_then(JsonValue::as_str);
        assert_eq!(entry, Some("test:forge"));
        assert_eq!(controller_definition(&with_def).as_deref(), Some("test:forge"));
        assert_eq!(controller_definition(&plain), None);

        let panel_stack = stack_from_item(&with_def);
        assert_eq!(panel_stack.components, components);
        assert_eq!(panel_stack.item, with_def.item());

        let count3 = ItemStack::new(item_key(&host, "minecraft:stone"), 3).expect("count 3");
        assert_eq!(stack_from_item(&count3).count, 3);
    }

    #[test]
    fn json_and_tag_conversion_handles_primitives_arrays_compounds_and_depth_limit() {
        let value = json!({
            "byte": true,
            "int": 42,
            "long": 4_000_000_000i64,
            "double": 1.5,
            "string": "test:value",
            "array": [false, 2, "x"],
            "object": {"nested": 7}
        });
        let tag = json_to_tag(&value, 0).expect("convertible json");
        let Tag::Compound(compound) = &tag else { panic!("compound expected") };
        assert!(matches!(compound_get(compound, "byte"), Some(Tag::Byte(1))));
        assert!(matches!(compound_get(compound, "int"), Some(Tag::Int(42))));
        assert!(matches!(compound_get(compound, "long"), Some(Tag::Long(4_000_000_000))));
        assert!(matches!(compound_get(compound, "double"), Some(Tag::Double(bits)) if f64::from_bits(*bits) == 1.5));
        assert!(matches!(compound_get(compound, "string"), Some(Tag::String(text)) if text.to_string_lossy() == "test:value"));
        let Some(Tag::List(list)) = compound_get(compound, "array") else { panic!("list expected") };
        assert_eq!(list.len(), 3);
        assert_eq!(list[0], Tag::Byte(0));
        assert_eq!(list[1], Tag::Int(2));
        assert!(matches!(&list[2], Tag::String(text) if text.to_string_lossy() == "x"));
        let Some(Tag::Compound(nested)) = compound_get(compound, "object") else { panic!("nested compound") };
        assert!(matches!(compound_get(nested, "nested"), Some(Tag::Int(7))));

        assert_eq!(json_to_tag(&JsonValue::Null, 0), Some(Tag::End));
        assert_eq!(json_to_tag(&json!(true), 0), Some(Tag::Byte(1)));
        assert_eq!(json_to_tag(&json!(false), 0), Some(Tag::Byte(0)));
        assert_eq!(json_to_tag(&json!(i64::from(i32::MAX) + 1), 0), Some(Tag::Long(i64::from(i32::MAX) + 1)));
        assert_eq!(json_to_tag(&json!(Vec::<i32>::new()), 0), Some(Tag::List(Vec::new())));
        assert_eq!(json_to_tag(&JsonValue::Object(JsonMap::new()), 0), Some(Tag::Compound(Compound::new())));
        assert_eq!(json_to_tag(&json!(1), 65), None);

        // Profundidade > 64 corta no ramo aninhado; 64 ainda vale para folha.
        let mut nested = json!(1);
        for _ in 0..65 {
            nested = JsonValue::Array(vec![nested]);
        }
        assert_eq!(json_to_tag(&nested, 0), None);
        let mut at_limit = json!(1);
        for _ in 0..64 {
            at_limit = JsonValue::Array(vec![at_limit]);
        }
        assert!(json_to_tag(&at_limit, 0).is_some());

        // Roundtrip: Tag -> JSON -> Tag preserva primitivos/compostos/arrays.
        let original = Tag::Compound({
            let mut c = Compound::new();
            c.insert("flag".into(), Tag::Byte(1));
            c.insert("count".into(), Tag::Short(3));
            c.insert("n".into(), Tag::Int(-4));
            c.insert("big".into(), Tag::Long(9_000_000_000));
            c.insert("text".into(), Tag::String("hello".into()));
            c.insert("list".into(), Tag::List(vec![Tag::Int(1), Tag::String("x".into())]));
            c.insert("bytes".into(), Tag::ByteArray(vec![1, 2, 3]));
            c
        });
        let roundtrip = json_to_tag(&tag_to_json(&original), 0).expect("roundtrip");
        let Tag::Compound(rt) = roundtrip else { panic!("compound") };
        // JSON nao preserva a largura do inteiro (Byte/Short viram Int).
        assert_eq!(compound_get(&rt, "flag"), Some(&Tag::Int(1)));
        assert_eq!(compound_get(&rt, "count"), Some(&Tag::Int(3)));
        assert_eq!(compound_get(&rt, "n"), Some(&Tag::Int(-4)));
        assert_eq!(compound_get(&rt, "big"), Some(&Tag::Long(9_000_000_000)));
        assert!(matches!(compound_get(&rt, "text"), Some(Tag::String(s)) if s.to_string_lossy() == "hello"));
        assert!(matches!(compound_get(&rt, "list"), Some(Tag::List(items)) if items == &vec![Tag::Int(1), Tag::String("x".into())]));
        assert!(matches!(compound_get(&rt, "bytes"), Some(Tag::List(items)) if items.len() == 3));
    }

    #[test]
    fn apply_output_components_patches_stack_and_ignores_non_objects() {
        let host = test_host(&["minecraft:stone"], &[]);
        let base = item_stack(&host, "minecraft:stone", 2);
        let patched = apply_output_components(
            base.clone(),
            Some(&json!({"test:flag": true, "test:count": 5, "test:name": "abc"})),
        );
        let components = patched.components().expect("components").as_nbt().clone();
        assert_eq!(compound_get(&components, "test:flag"), Some(&Tag::Byte(1)));
        assert_eq!(compound_get(&components, "test:count"), Some(&Tag::Int(5)));
        assert!(matches!(compound_get(&components, "test:name"), Some(Tag::String(s)) if s.to_string_lossy() == "abc"));
        assert_eq!(patched.count(), 2);

        let unchanged = apply_output_components(base.clone(), None);
        assert_eq!(components_json(&unchanged), "");
        let unchanged_array = apply_output_components(base.clone(), Some(&json!([1, 2])));
        assert_eq!(components_json(&unchanged_array), "");
        // Entrada profunda demais e' ignorada chave a chave sem quebrar as validas.
        let deep = {
            let mut value = json!(1);
            for _ in 0..70 {
                value = JsonValue::Array(vec![value]);
            }
            json!({"test:deep": value, "test:ok": 2})
        };
        let partial = apply_output_components(base, Some(&deep));
        let nbt = partial.components().expect("components").as_nbt().clone();
        assert!(compound_get(&nbt, "test:deep").is_none());
        assert_eq!(compound_get(&nbt, "test:ok"), Some(&Tag::Int(2)));
    }

    // -----------------------------------------------------------------------
    // Estrutura e notas
    // -----------------------------------------------------------------------

    fn sample_structure(host: &FakeHost) -> MultiblockStructureData {
        let mut definition = base_definition("test:struct");
        definition.tier = 3;
        let mut materials = Vec::new();
        for (index, count) in [1, 2, 5].into_iter().enumerate() {
            materials.push(StructureMaterial {
                stacks: vec![item_stack(host, "minecraft:stone", 1)],
                count,
                description: if index == 0 {
                    Some(Text::literal("Stone"))
                } else if index == 1 {
                    Some(Text::literal("Planks"))
                } else {
                    None
                },
            });
        }
        let mut controller =
            content::controller_stack(host, Some("test:struct")).expect("controller");
        controller.set_count(1).expect("count 1");
        MultiblockStructureData {
            definition,
            cells: Vec::new(),
            booster_cells: Vec::new(),
            structure_materials: materials,
            booster_materials: Vec::new(),
            controller: Some(controller),
        }
    }

    #[test]
    fn structure_note_and_view_show_materials_controller_and_grid_layout() {
        let host = test_host(
            &["infinity_nexus_multiblock:multiblock_controller", "minecraft:stone"],
            &[],
        );
        let structure = sample_structure(&host);
        assert_eq!(structure_note(&structure), "Stone, Planks x2, x5");

        let view = structure_view(&structure);
        assert_eq!(view.layout, RecipeLayout::Grid);
        assert_eq!(view.slots.len(), 3);
        assert_eq!((view.width, view.height), (3, 1));
        assert_eq!(view.slots[0].len(), 1);
        assert_eq!(view.slots[0][0].count, 1);
        assert_eq!(view.slots[1][0].count, 2);
        assert_eq!(view.slots[2][0].count, 5);
        assert_eq!(view.results.len(), 1);
        assert_eq!(view.results[0].stacks.len(), 1);
        assert_eq!(view.results[0].stacks[0].item, item_key(&host, "infinity_nexus_multiblock:multiblock_controller"));
        assert!(view.results[0].stacks[0].components.contains("test:struct"));
        assert_eq!(view.note, "Stone, Planks x2, x5");
        assert!(view.fluid_inputs.is_empty());
        assert!(view.action.is_none());
    }

    #[test]
    fn structure_limits_fifteen_materials_eight_per_row_and_handles_missing_controller() {
        let host = test_host(
            &["infinity_nexus_multiblock:multiblock_controller", "minecraft:stone"],
            &[],
        );
        let mut definition = base_definition("test:big");
        let stack = item_stack(&host, "minecraft:stone", 1);
        let materials = (0..20)
            .map(|index| StructureMaterial {
                stacks: vec![stack.clone()],
                count: index + 1,
                description: None,
            })
            .collect::<Vec<_>>();
        let structure = MultiblockStructureData {
            definition,
            cells: Vec::new(),
            booster_cells: Vec::new(),
            structure_materials: materials,
            booster_materials: Vec::new(),
            controller: None,
        };
        let note = structure_note(&structure);
        // 15 materiais entram; o primeiro tem count 1 sem descricao (nada a
        // mostrar), os outros 14 viram x2..x15.
        assert_eq!(note.split(", ").count(), 14);
        assert!(note.starts_with("x2, "));
        assert!(note.ends_with("x15"));
        let view = structure_view(&structure);
        assert_eq!(view.slots.len(), 15);
        assert_eq!((view.width, view.height), (8, 2));
        assert!(view.results.is_empty());

        definition = base_definition("test:empty");
        let empty = MultiblockStructureData {
            definition,
            cells: Vec::new(),
            booster_cells: Vec::new(),
            structure_materials: Vec::new(),
            booster_materials: Vec::new(),
            controller: None,
        };
        assert_eq!(structure_note(&empty), "");
        let view = structure_view(&empty);
        assert!(view.slots.is_empty());
        assert_eq!((view.width, view.height), (1, 1));
        // Material sem stacks nao gera slots vazios; count max(1).
        let no_stacks = MultiblockStructureData {
            definition: base_definition("test:nostack"),
            cells: Vec::new(),
            booster_cells: Vec::new(),
            structure_materials: vec![StructureMaterial {
                stacks: Vec::new(),
                count: 0,
                description: Some(Text::literal("Missing")),
            }],
            booster_materials: Vec::new(),
            controller: None,
        };
        assert_eq!(structure_note(&no_stacks), "Missing");
        let view = structure_view(&no_stacks);
        assert_eq!(view.slots, vec![Vec::new()]);
        // Varias stacks no mesmo material ciclam no slot (limite 64).
        let multi = MultiblockStructureData {
            definition: base_definition("test:multi"),
            cells: Vec::new(),
            booster_cells: Vec::new(),
            structure_materials: vec![StructureMaterial {
                stacks: vec![stack, item_stack(&host, "minecraft:stone", 1)],
                count: 2,
                description: None,
            }],
            booster_materials: Vec::new(),
            controller: None,
        };
        let view = structure_view(&multi);
        assert_eq!(view.slots[0].len(), 2);
        assert_eq!(view.slots[0][1].count, 2);
    }

    #[derive(Clone, Copy)]
    struct BlockIds {
        stone: BlockKey,
        controller: BlockKey,
        stone_state: BlockState,
    }

    fn block_ids() -> &'static BlockIds {
        static IDS: OnceLock<BlockIds> = OnceLock::new();
        IDS.get_or_init(|| {
            use horizon_mod_runtime::block_definitions::BlockDefinition;
            let names = [
                "minecraft:test_jei_stone",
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
            let stone = mod_api::__private::block_key("minecraft:test_jei_stone").expect("stone");
            let controller =
                mod_api::__private::block_key(content::CONTROLLER).expect("controller");
            BlockIds {
                stone,
                controller,
                stone_state: mod_api::BlockStateRecord::new(stone, 0).into(),
            }
        })
    }

    struct TestQuery<'a> {
        host: &'a FakeHost,
        ids: &'static BlockIds,
    }

    impl BlockQuery for TestQuery<'_> {
        fn block_state(&self, pos: [i32; 3]) -> Option<BlockState> {
            (pos == [0, 0, 0]).then_some(self.ids.stone_state)
        }
        fn block_state_id(&self, name: &str) -> Option<BlockState> {
            match name {
                "minecraft:test_jei_stone" => Some(self.ids.stone_state),
                _ => None,
            }
        }
        fn block_state_default(&self, block: BlockKey) -> Option<BlockState> {
            (block == self.ids.stone)
                .then_some(self.ids.stone_state)
                .or_else(|| {
                    (block == self.ids.controller)
                        .then(|| mod_api::BlockStateRecord::new(self.ids.controller, 0).into())
                })
        }
        fn block_in_tag(&self, _block: BlockKey, _tag: &str) -> Option<bool> {
            Some(false)
        }
        fn block_name(&self, block: BlockKey) -> Option<String> {
            if block == self.ids.stone {
                Some("minecraft:test_jei_stone".to_string())
            } else if block == self.ids.controller {
                Some(content::CONTROLLER.to_string())
            } else {
                None
            }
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
            state: BlockState,
            _pos: [i32; 3],
            _rotation: mod_api::StructureRotation,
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
        fn block_key(&self, id: &str) -> Option<BlockKey> {
            match id {
                "minecraft:test_jei_stone" => Some(self.ids.stone),
                content::CONTROLLER => Some(self.ids.controller),
                _ => None,
            }
        }
        fn item_key(&self, id: &str) -> Option<ItemKey> {
            let identifier = Identifier::parse(id).ok()?;
            ItemsHost::item_key(self.host, &identifier)
        }
        fn block_item(&self, block: BlockKey) -> Option<ItemKey> {
            if block == self.ids.controller {
                self.item_key("infinity_nexus_multiblock:multiblock_controller")
            } else if block == self.ids.stone {
                self.item_key("minecraft:stone")
            } else {
                None
            }
        }
        fn dimension(&self) -> &str {
            "minecraft:overworld"
        }
    }

    fn matcher_block(id: &str) -> BlockMatcher {
        BlockMatcher {
            kind: MatcherKind::Block {
                block_id: id.to_string(),
            },
        }
    }

    fn structure_definition(id: &str) -> MultiblockDefinition {
        let mut definition = base_definition(id);
        definition.pattern.cells = vec![
            PatternCell {
                x: 0,
                y: 0,
                z: 0,
                symbol: 'A',
                matcher: None,
                anchor: true,
            },
            PatternCell {
                x: 1,
                y: 0,
                z: 0,
                symbol: 'S',
                matcher: Some(matcher_block("minecraft:test_jei_stone")),
                anchor: false,
            },
        ];
        definition.pattern.size_x = 2;
        definition.pattern.size_y = 1;
        definition.pattern.size_z = 1;
        definition
    }

    #[test]
    fn collect_structures_requires_controller_and_returns_full_structures() {
        let ids = block_ids();
        let host = test_host(
            &[
                "infinity_nexus_multiblock:multiblock_controller",
                "minecraft:stone",
            ],
            &[],
        );
        let query = TestQuery { host: &host, ids };
        let with_controller = Arc::new(structure_definition("test:struct_ok"));
        let mut only_anchor = base_definition("test:struct_anchor_only");
        only_anchor.pattern.cells = vec![PatternCell {
            x: 0,
            y: 0,
            z: 0,
            symbol: 'A',
            matcher: None,
            anchor: true,
        }];
        let only_anchor = Arc::new(only_anchor);
        let structures = collect_structures_with(
            &query,
            &[with_controller.clone(), only_anchor.clone()],
        );
        assert_eq!(structures.len(), 2);
        assert_eq!(structures[0].definition.id, "test:struct_ok");
        assert_eq!(structures[0].structure_materials.len(), 1);
        assert_eq!(structures[0].structure_materials[0].count, 1);
        assert_eq!(structures[0].structure_materials[0].stacks.len(), 1);
        assert!(structures[0].controller().is_some());
        assert_eq!(structures[1].definition.id, "test:struct_anchor_only");
        assert!(structures[1].structure_materials.is_empty());
        // Query sem bloco controlador: nenhuma estrutura entra.
        let base_query = TestQuery { host: &host, ids };
        let empty_query = EmptyControllerQuery {
            inner: &base_query,
        };
        assert!(collect_structures_with(&empty_query, &[with_controller]).is_empty());
    }

    struct EmptyControllerQuery<'a> {
        inner: &'a TestQuery<'a>,
    }

    impl BlockQuery for EmptyControllerQuery<'_> {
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
            self.inner.state_with_property(state, key, value)
        }
        fn rotated(
            &self,
            state: BlockState,
            pos: [i32; 3],
            rotation: mod_api::StructureRotation,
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
        fn block_key(&self, _id: &str) -> Option<BlockKey> {
            None
        }
        fn item_key(&self, id: &str) -> Option<ItemKey> {
            self.inner.item_key(id)
        }
        fn block_item(&self, block: BlockKey) -> Option<ItemKey> {
            self.inner.block_item(block)
        }
        fn dimension(&self) -> &str {
            self.inner.dimension()
        }
    }

    // -----------------------------------------------------------------------
    // Traducoes, notas e catalogo do host
    // -----------------------------------------------------------------------

    #[test]
    fn stats_note_and_translation_helpers_use_fallbacks_and_placeholders() {
        let mut definition = base_definition("test:forge");
        definition.tier = 4;
        let mut recipe = (*make_recipe("test:r", "test:forge")).clone();
        recipe.time = 45;
        recipe.inputs = vec![
            RecipeIngredient::Energy(350),
            RecipeIngredient::Entity(EntityIngredient {
                selector: EntityTypeSelector::Direct("minecraft:iron_golem".into()),
                spawn: String::new(),
                count: 1,
            }),
            RecipeIngredient::Entity(EntityIngredient {
                selector: EntityTypeSelector::Tag("minecraft:skeletons".into()),
                spawn: String::new(),
                count: 1,
            }),
        ];
        recipe.outputs = vec![
            RecipeOutput::Energy(EnergyOutput { amount: 25, chance: 1.0 }),
            RecipeOutput::Energy(EnergyOutput { amount: 10, chance: 1.0 }),
        ];
        let note = stats_note(&definition, &recipe);
        assert_eq!(
            note,
            "Time: 2.3s | 350 FE | Produces: 35 FE | Entities: Iron Golem, #minecraft:skeletons | Tier: 4"
        );

        // Traducao injetada recebe chave/fallback/args e preenche placeholders.
        let translate = |key: &str, fallback: &str, args: &[String]| -> String {
            match key {
                "gui.infinity_nexus_multiblock.jei.time" => format!("Tempo: {}s", args[0]),
                "gui.infinity_nexus_multiblock.jei.tier" => format!("Nivel {}", args[0]),
                _ => format!("[{fallback}:{}]", args.join(",")),
            }
        };
        let translated = stats_note_with(&definition, &recipe, &translate);
        assert_eq!(
            translated,
            "Tempo: 2.3s | [%s FE:350] | [Produces: %s FE:35] | [Entities: %s:Iron Golem, #minecraft:skeletons] | Nivel 4"
        );

        // Espacos duplicados nao aparecem quando nao ha entidades/energia.
        let mut simple = (*make_recipe("test:simple", "test:forge")).clone();
        simple.time = 1;
        let cut = |_key: &str, _fallback: &str, args: &[String]| args.join("|");
        assert_eq!(stats_note_with(&definition, &simple, &cut), "0.1 | 4");
        simple.inputs = vec![RecipeIngredient::Energy(0)];
        assert_eq!(stats_note_with(&definition, &simple, &cut), "0.1 | 4");

        // Tradutor de cliente usa translate e preenche; fallback quando ausente/vazio.
        let client = JeiHost::new(&[], &[], Vec::new());
        assert_eq!(
            client_translate(&client, "test.key", "Fallback %s %s", &["a".into(), "b".into()]),
            "Fallback a b"
        );
        client.translate("test.key", "Custom %s %s");
        assert_eq!(
            client_translate(&client, "test.key", "Fallback", &["x".into(), "y".into()]),
            "Custom x y"
        );
        client.translate("test.empty", "");
        assert_eq!(
            client_translate(&client, "test.empty", "Fallback %s", &["z".into()]),
            "Fallback z"
        );
        assert_eq!(
            fallback_translate("test.key", "Fallback %s %% %s", &["1".into(), "2".into()]),
            "Fallback 1 % 2"
        );
    }

    #[test]
    fn panel_events_switch_pages_tabs_and_emit_transfers() {
        let mut state = PanelState::default();
        assert!(state.dirty);
        state.dirty = false;
        assert_eq!(handle_panel_event(&mut state, &PanelEvent::Clicked { index: 0, right: false }), PanelEventOutcome::None);
        assert_eq!(state.page, PanelPage::Items);
        assert!(!state.dirty);

        state.last_item_defs = vec![None, Some("test:forge".into())];
        state.last_tab_defs = vec!["test:forge".into(), "test:other".into()];
        state.last_recipe_ids = vec!["test:r1".into(), "test:r2".into()];
        state.dirty = false;
        assert_eq!(
            handle_panel_event(&mut state, &PanelEvent::Clicked { index: 0, right: true }),
            PanelEventOutcome::Refresh
        );
        assert_eq!(state.page, PanelPage::Structures);
        assert!(state.dirty);
        assert_eq!(
            handle_panel_event(&mut state, &PanelEvent::Back),
            PanelEventOutcome::Refresh
        );
        assert_eq!(state.page, PanelPage::Items);
        assert_eq!(
            handle_panel_event(&mut state, &PanelEvent::Clicked { index: 1, right: false }),
            PanelEventOutcome::Refresh
        );
        assert_eq!(state.page, PanelPage::Definition("test:forge".into()));
        assert_eq!(
            handle_panel_event(&mut state, &PanelEvent::Action(1)),
            PanelEventOutcome::Transfer("test:r2".into())
        );
        assert_eq!(handle_panel_event(&mut state, &PanelEvent::Action(5)), PanelEventOutcome::None);
        assert_eq!(
            handle_panel_event(&mut state, &PanelEvent::Tab(1)),
            PanelEventOutcome::Refresh
        );
        assert_eq!(state.page, PanelPage::Definition("test:other".into()));
        assert_eq!(handle_panel_event(&mut state, &PanelEvent::Tab(9)), PanelEventOutcome::None);
        for event in [
            PanelEvent::Search("x".into()),
            PanelEvent::Page(2),
            PanelEvent::Key {
                key: "key.keyboard.r".into(),
                stack: Stack { item: ItemStack::of(item_key(&test_host(&["minecraft:stone"], &[]), "minecraft:stone")).item(), count: 1, components: String::new() },
            },
            PanelEvent::SlotClicked { recipe: 0, slot: 0, stack: None, right: false },
        ] {
            assert_eq!(handle_panel_event(&mut state, &event), PanelEventOutcome::None);
        }
    }

    // -----------------------------------------------------------------------
    // RecipeView
    // -----------------------------------------------------------------------

    fn placed_slot(
        id: &str,
        role: ItemSlotRole,
        filter: Option<ItemFilter>,
        limit: i32,
        x: i32,
        y: i32,
    ) -> ItemSlot {
        let mut entry = slot(id, role, filter, limit);
        entry.position = Some(crate::definitions::types::SlotPosition { x, y });
        entry
    }

    #[test]
    fn recipe_view_with_builds_slots_results_components_and_chance() {
        let host = test_host(
            &[
                "minecraft:stone",
                "minecraft:dirt",
                "minecraft:oak_planks",
            ],
            &[],
        );
        let mut definition = base_definition("test:forge");
        definition.mtype = MultiblockType::Recipe;
        definition.item_slots = vec![
            placed_slot("in0", ItemSlotRole::Input, None, 64, 8, 17),
            placed_slot("in1", ItemSlotRole::Input, None, 64, 26, 17),
            placed_slot("out0", ItemSlotRole::Output, None, 64, 120, 17),
            placed_slot("out1", ItemSlotRole::Output, None, 64, 138, 17),
        ];
        let mut recipe = (*make_recipe("test:r", "test:forge")).clone();
        recipe.time = 45;
        recipe.inputs = vec![
            item_input_ingredient("minecraft:stone", 2),
            item_input_ingredient("minecraft:dirt", 1),
        ];
        recipe.outputs = vec![
            RecipeOutput::Item(ItemOutput {
                id: "minecraft:oak_planks".into(),
                count: 4,
                components: Some(json!({"test:tag": "made", "test:flag": true})),
                chance: 0.25,
                copy_input_components: false,
            }),
            RecipeOutput::Item(ItemOutput {
                id: "minecraft:oak_planks".into(),
                count: 1,
                components: None,
                chance: 1.0,
                copy_input_components: false,
            }),
        ];
        let resolved = resolved_items(&host, &["minecraft:stone", "minecraft:dirt"]);
        let view = recipe_view_with(&host, &definition, &recipe, &resolved);
        assert_eq!(view.layout, RecipeLayout::Grid);
        assert_eq!((view.width, view.height), (2, 1));
        assert_eq!(view.slots.len(), 2);
        assert_eq!(view.slots[0].len(), 1);
        assert_eq!(
            view.slots[0][0].item,
            item_key(&host, "minecraft:stone")
        );
        assert_eq!(view.slots[0][0].count, 2);
        assert_eq!(
            view.slots[1][0].item,
            item_key(&host, "minecraft:dirt")
        );
        assert_eq!(view.slots[1][0].count, 1);
        assert_eq!(view.results.len(), 2);
        assert_eq!(view.results[0].chance, Some(25.0));
        assert_eq!(
            view.results[0].stacks[0].item,
            item_key(&host, "minecraft:oak_planks")
        );
        assert_eq!(view.results[0].stacks[0].count, 4);
        let parsed: JsonValue =
            mod_api::serde_json::from_str(&view.results[0].stacks[0].components)
                .expect("components json");
        assert_eq!(parsed.get("test:tag").and_then(JsonValue::as_str), Some("made"));
        // NBT nao tem booleano: `true` vira `Tag::Byte(1)` e volta como 1.
        assert_eq!(parsed.get("test:flag").and_then(JsonValue::as_i64), Some(1));
        assert_eq!(view.results[1].chance, None);
        assert!(view.results[1].stacks[0].components.is_empty());
        assert_eq!(view.note, "Time: 2.3s | Tier: 0");
        assert_eq!(view.action, Some(true));
        assert!(view.fluid_inputs.is_empty());
        assert!(view.fluid_outputs.is_empty());
        assert!(view.extra_inputs.is_empty());
        assert!(view.extra_outputs.is_empty());
    }

    #[test]
    fn recipe_view_without_slots_falls_back_to_three_columns_and_three_outputs() {
        let host = test_host(
            &[
                "minecraft:stone",
                "minecraft:dirt",
                "minecraft:oak_planks",
                "minecraft:glass",
            ],
            &[],
        );
        let mut definition = base_definition("test:fallback");
        definition.inventory_rows = 0;
        let mut recipe = (*make_recipe("test:r", "test:fallback")).clone();
        recipe.inputs = vec![
            item_input_ingredient("minecraft:stone", 1),
            item_input_ingredient("minecraft:dirt", 1),
            item_input_ingredient("minecraft:oak_planks", 1),
            item_input_ingredient("minecraft:glass", 1),
        ];
        recipe.outputs = vec![
            RecipeOutput::Item(ItemOutput {
                id: "minecraft:stone".into(),
                count: 1,
                components: None,
                chance: 1.0,
                copy_input_components: false,
            }),
            RecipeOutput::Item(ItemOutput {
                id: "minecraft:dirt".into(),
                count: 1,
                components: None,
                chance: 1.0,
                copy_input_components: false,
            }),
            RecipeOutput::Item(ItemOutput {
                id: "minecraft:oak_planks".into(),
                count: 1,
                components: None,
                chance: 1.0,
                copy_input_components: false,
            }),
            RecipeOutput::Item(ItemOutput {
                id: "minecraft:glass".into(),
                count: 1,
                components: None,
                chance: 1.0,
                copy_input_components: false,
            }),
        ];
        let resolved = resolved_items(
            &host,
            &[
                "minecraft:stone",
                "minecraft:dirt",
                "minecraft:oak_planks",
                "minecraft:glass",
            ],
        );
        let view = recipe_view_with(&host, &definition, &recipe, &resolved);
        assert_eq!(view.slots.len(), 4);
        assert_eq!((view.width, view.height), (3, 2));
        assert_eq!(view.results.len(), 3);
        assert_eq!(
            view.results[0].stacks[0].item,
            item_key(&host, "minecraft:stone")
        );
        assert_eq!(
            view.results[2].stacks[0].item,
            item_key(&host, "minecraft:oak_planks")
        );
        assert_eq!(view.action, Some(true));

        // Sem a definicao nao ha slots nem fallback de entradas/saidas.
        let empty = recipe_view_with(
            &host,
            &definition,
            &make_recipe("test:empty", "test:fallback"),
            &ResolvedIngredients::default(),
        );
        assert!(empty.slots.is_empty());
        assert!(empty.results.is_empty());
        assert_eq!((empty.width, empty.height), (1, 1));
        assert_eq!(empty.action, None);
    }

    #[test]
    fn recipe_view_clamps_grid_and_handles_predicate_and_missing_ingredients() {
        let host = JeiHost::new(&["minecraft:stone", "minecraft:dirt"], &[], Vec::new());
        let mut definition = base_definition("test:pred");
        definition.item_slots = vec![
            placed_slot("in0", ItemSlotRole::Input, None, 64, 8, 17),
            placed_slot("in1", ItemSlotRole::Input, None, 64, 26, 17),
            placed_slot("in2", ItemSlotRole::Input, None, 64, 44, 17),
            placed_slot("out0", ItemSlotRole::Output, None, 64, 120, 17),
        ];
        let mut recipe = (*make_recipe("test:r", "test:pred")).clone();
        recipe.inputs = vec![
            item_input_ingredient("minecraft:stone", 3),
            item_input_ingredient("minecraft:dirt", 1),
            item_input_ingredient("minecraft:glass", 1),
        ];
        recipe.outputs = vec![RecipeOutput::Item(ItemOutput {
            id: "minecraft:stone".into(),
            count: 1,
            components: None,
            chance: 0.999,
            copy_input_components: false,
        })];
        let resolved = ResolvedIngredients {
            item: vec![
                ResolvedItemIngredient::Predicate(Ingredient::of(vec![
                    "minecraft:dirt".into(),
                    "minecraft:stone".into(),
                    "minecraft:unknown".into(),
                ])),
                ResolvedItemIngredient::Missing,
                ResolvedItemIngredient::Keys(
                    vec![ItemsHost::item_key(
                        &host,
                        &Identifier::parse("minecraft:stone").expect("id"),
                    )
                    .expect("resolved stone")]
                    .into(),
                ),
            ],
            fluid: Vec::new(),
        };
        let view = recipe_view_with(&host, &definition, &recipe, &resolved);
        assert_eq!(view.slots.len(), 3);
        let dirt = ItemsHost::item_key(&host, &Identifier::parse("minecraft:dirt").expect("id"))
            .expect("resolved dirt");
        let stone =
            ItemsHost::item_key(&host, &Identifier::parse("minecraft:stone").expect("id"))
                .expect("resolved stone");
        assert_eq!(view.slots[0].len(), 2);
        assert_eq!(view.slots[0][0].item, dirt);
        assert_eq!(view.slots[0][0].count, 3);
        assert_eq!(view.slots[0][1].item, stone);
        assert_eq!(view.slots[0][1].count, 3);
        assert!(view.slots[1].is_empty());
        assert_eq!(view.slots[2][0].item, stone);
        assert_eq!(view.slots[2][0].count, 1);
        assert_eq!(view.results.len(), 1);
        assert_eq!(view.results[0].chance, None);
        assert_eq!(view.action, Some(true));

        // Saida ausente e' pulada.
        let mut missing_out = recipe.clone();
        missing_out.outputs = vec![RecipeOutput::Item(ItemOutput {
            id: "minecraft:unknown".into(),
            count: 1,
            components: None,
            chance: 1.0,
            copy_input_components: false,
        })];
        let view_missing_out = recipe_view_with(&host, &definition, &missing_out, &resolved);
        assert!(view_missing_out.results.is_empty());

        // Clamps da grade e limites de encaixe.
        assert_eq!(grid_dimensions(0, 3), (1, 1));
        assert_eq!(grid_dimensions(4, 3), (3, 2));
        assert_eq!(grid_dimensions(12, 3), (3, 4));
        assert_eq!(grid_dimensions(100, 9), (9, 9));
        assert_eq!(grid_dimensions(200, 9), (9, 9));
        assert_eq!(grid_dimensions(2, 0), (1, 2));
        assert!(fits(0, 0, SLOT_SIZE, SLOT_SIZE));
        assert!(fits(CATEGORY_WIDTH - SLOT_SIZE, CATEGORY_HEIGHT - SLOT_SIZE, SLOT_SIZE, SLOT_SIZE));
        assert!(!fits(-1, 0, SLOT_SIZE, SLOT_SIZE));
        assert!(!fits(0, -1, SLOT_SIZE, SLOT_SIZE));
        assert!(!fits(CATEGORY_WIDTH - SLOT_SIZE + 1, 0, SLOT_SIZE, SLOT_SIZE));
        assert!(!fits(0, CATEGORY_HEIGHT - SLOT_SIZE + 1, SLOT_SIZE, SLOT_SIZE));

        // Slot fora da area visivel (y+HEADER_HEIGHT > altura) e' pulado; a
        // definicao ainda tem slots de entrada/saida, entao o fallback de 3
        // colunas nao assume.
        let mut clipped_def = base_definition("test:clipped");
        clipped_def.item_slots = vec![
            placed_slot("in0", ItemSlotRole::Input, None, 64, 8, 90),
            placed_slot("out0", ItemSlotRole::Output, None, 64, 120, 90),
        ];
        let clipped = recipe_view_with(&host, &clipped_def, &recipe, &resolved);
        assert!(clipped.slots.is_empty());
        assert!(clipped.results.is_empty());
        assert_eq!((clipped.width, clipped.height), (1, 1));
        assert_eq!(clipped.action, Some(true));

        // Sem nenhum slot de entrada/saida na definicao, o fallback de 3
        // colunas/3 saidas assume.
        let mut no_slots = base_definition("test:noslots");
        no_slots.item_slots = vec![placed_slot(
            "fuel0",
            ItemSlotRole::Fuel,
            None,
            64,
            8,
            17,
        )];
        let fallback = recipe_view_with(&host, &no_slots, &recipe, &resolved);
        assert_eq!(fallback.slots.len(), 3);
        assert_eq!(fallback.results.len(), 1);
        assert_eq!((fallback.width, fallback.height), (3, 1));

        // Traducao de cliente na nota de stats.
        let mut client = JeiHost::new(&["minecraft:stone"], &[], Vec::new());
        client.translate("gui.infinity_nexus_multiblock.jei.time", "Tempo: %ss");
        let mut def_client = base_definition("test:c");
        def_client.tier = 2;
        let rec_client = make_recipe("test:r", "test:c");
        let view_client = recipe_view_client(&mut client, &def_client, &rec_client);
        assert_eq!(view_client.note, "Tempo: 5.0s | Tier: 2");
    }

    struct NoopJeiBridge;

    impl crate::addons::JeiResourceBridge for NoopJeiBridge {
        fn add_input(
            &self,
            _slot: &mut crate::addons::JeiRecipeSlotBuilder,
            _input: &ResourceIngredient,
        ) {
        }

        fn add_output(
            &self,
            _slot: &mut crate::addons::JeiRecipeSlotBuilder,
            _output: &ResourceOutput,
        ) {
        }

        fn add_invisible_input(
            &self,
            _builder: &mut crate::addons::JeiRecipeLayoutBuilder,
            _input: &ResourceIngredient,
        ) {
        }

        fn add_invisible_output(
            &self,
            _builder: &mut crate::addons::JeiRecipeLayoutBuilder,
            _output: &ResourceOutput,
        ) {
        }
    }

    #[test]
    fn recipe_view_fluids_energy_entities_and_resources_fill_wells() {
        let host = JeiHost::new(&["minecraft:stone"], &["minecraft:water"], Vec::new());
        MultiblockAddons::register_jei_bridge("chemical", Arc::new(NoopJeiBridge));
        let mut definition = base_definition("test:rview");
        definition.energy = Some(EnergyCapability {
            id: "energy".into(),
            capacity: 100_000,
            max_receive: 1_000,
            max_extract: 1_000,
        });
        let mut recipe = (*make_recipe("test:r", "test:rview")).clone();
        recipe.inputs = vec![
            RecipeIngredient::Energy(350),
            RecipeIngredient::Entity(EntityIngredient {
                selector: EntityTypeSelector::Direct("minecraft:iron_golem".into()),
                spawn: String::new(),
                count: 1,
            }),
            RecipeIngredient::Resource(ResourceIngredient {
                kind: "chemical".into(),
                id: "chemical:oxygen".into(),
                amount: 500,
            }),
            RecipeIngredient::Resource(ResourceIngredient {
                kind: "gas".into(),
                id: "gas:helium".into(),
                amount: 100,
            }),
        ];
        recipe.outputs = vec![
            RecipeOutput::Energy(EnergyOutput {
                amount: 25,
                chance: 1.0,
            }),
            RecipeOutput::Entity(EntityOutput {
                selector: EntityTypeSelector::Direct("minecraft:iron_golem".into()),
                spawn: String::new(),
                count: 2,
                chance: 0.5,
            }),
            RecipeOutput::Resource(ResourceOutput {
                kind: "chemical".into(),
                id: "chemical:hydrogen".into(),
                amount: 200,
                tank: String::new(),
                chance: 0.75,
            }),
            RecipeOutput::Resource(ResourceOutput {
                kind: "gas".into(),
                id: "gas:helium".into(),
                amount: 50,
                tank: String::new(),
                chance: 1.0,
            }),
        ];
        let resolved = ResolvedIngredients::default();
        let view = recipe_view_with(&host, &definition, &recipe, &resolved);
        assert_eq!(view.action, None);
        assert!(view.results.is_empty());
        assert!(view.slots.is_empty());
        // Sem bridge para "gas", esse recurso nao vira well.
        assert_eq!(view.extra_inputs.len(), 3);
        assert_eq!(view.extra_outputs.len(), 3);

        // Energia de entrada: icone sprite, 350 FE, tooltip com capacidade.
        let energy = &view.extra_inputs[0];
        assert_eq!(energy.amount, 350);
        assert_eq!(energy.unit, "FE");
        match &energy.icon {
            WellIcon::Sprite { name, tint } => {
                assert_eq!(name, "infinity_nexus_multiblock:gui/jei_energy");
                assert_eq!(*tint, DEFAULT_ENERGY_COLOR as u32);
            }
            other => panic!("expected energy sprite, got {other:?}"),
        }
        assert_eq!(energy.tooltip.len(), 2);
        assert_eq!(energy.tooltip[0].plain(), "Energy");
        assert_eq!(energy.tooltip[1].plain(), "350 / 100000 FE");

        // Entidade de entrada.
        let entity_in = &view.extra_inputs[1];
        assert_eq!(entity_in.amount, 1);
        assert_eq!(entity_in.tooltip[0].plain(), "Input entity");
        assert_eq!(entity_in.tooltip[1].plain(), "Iron Golem x1");
        assert_eq!(entity_in.tooltip.len(), 2);

        // Recurso com bridge: nome/cor do tipo registrado.
        let resource_in = &view.extra_inputs[2];
        assert_eq!(resource_in.amount, 500);
        assert_eq!(resource_in.tooltip[0].plain(), "chemical:oxygen");
        assert_eq!(resource_in.tooltip[1].plain(), "Amount: 500");
        match &resource_in.icon {
            WellIcon::Sprite { name, tint } => {
                assert_eq!(name, "infinity_nexus_multiblock:gui/jei_resource/chemical");
                assert_eq!(*tint, 0xFFFF_FFFF);
            }
            other => panic!("expected resource sprite, got {other:?}"),
        }

        // Saidas: energia, entidade com chance e recurso.
        let energy_out = &view.extra_outputs[0];
        assert_eq!(energy_out.amount, 25);
        assert_eq!(energy_out.unit, "FE");
        assert_eq!(energy_out.tooltip[0].plain(), "Produces: 25 FE");
        let entity_out = &view.extra_outputs[1];
        assert_eq!(entity_out.amount, 2);
        assert_eq!(entity_out.tooltip[0].plain(), "Output entity");
        assert_eq!(entity_out.tooltip[1].plain(), "Iron Golem x2");
        // `Text::plain` nao colapsa `%%` (o fallback copia o en_us); o
        // renderizador do jogo resolve o escape.
        assert_eq!(entity_out.tooltip[2].plain(), "Chance: 50%%");
        assert_eq!(entity_out.tooltip.len(), 3);
        let resource_out = &view.extra_outputs[2];
        assert_eq!(resource_out.amount, 200);
        assert_eq!(resource_out.tooltip[0].plain(), "chemical:hydrogen");
        assert_eq!(resource_out.tooltip[1].plain(), "Amount: 200");
    }

    #[test]
    fn recipe_view_caps_fluids_to_eight_and_extra_wells_to_max() {
        let host = JeiHost::new(
            &["minecraft:stone"],
            &["minecraft:water", "minecraft:lava"],
            Vec::new(),
        );
        MultiblockAddons::register_jei_bridge("chemical", Arc::new(NoopJeiBridge));
        let mut definition = base_definition("test:many");
        definition.item_slots = vec![placed_slot(
            "in0",
            ItemSlotRole::Input,
            None,
            64,
            8,
            17,
        )];
        for index in 0..9 {
            definition.item_slots.push(placed_slot(
                &format!("out{index}"),
                ItemSlotRole::Output,
                None,
                64,
                8 + (index as i32) * 18,
                17,
            ));
        }
        let mut recipe = (*make_recipe("test:r", "test:many")).clone();
        recipe.inputs = vec![item_input_ingredient("minecraft:stone", 1)];
        for index in 0..9 {
            recipe.inputs.push(fluid_input_ingredient("minecraft:water", 100 * (index + 1)));
        }
        for index in 0..9 {
            recipe.outputs.push(RecipeOutput::Fluid(FluidOutput {
                id: "minecraft:lava".into(),
                amount: 200 + index,
                components: None,
                chance: if index == 8 { 0.5 } else { 1.0 },
            }));
        }
        let water = host.fluid_key("minecraft:water").expect("water");
        let stone_key = ItemsHost::item_key(&host, &Identifier::parse("minecraft:stone").expect("id"))
            .expect("stone");
        let resolved = ResolvedIngredients {
            item: vec![ResolvedItemIngredient::Keys(vec![stone_key].into())],
            fluid: vec![
                ResolvedFluidIngredient::Keys(vec![water]);
                9
            ],
        };
        let view = recipe_view_with(&host, &definition, &recipe, &resolved);
        assert_eq!(view.slots.len(), 1);
        assert_eq!(view.slots[0][0].item, stone_key);
        assert_eq!(view.action, Some(true));
        assert_eq!(view.fluid_inputs.len(), 8);
        assert_eq!(view.fluid_inputs[0].amount, 100);
        assert_eq!(view.fluid_inputs[7].amount, 800);
        assert_eq!(view.fluid_outputs.len(), 8);
        assert_eq!(view.fluid_outputs[0].amount, 200);
        assert_eq!(view.fluid_outputs[7].amount, 207);
        // 9o fluido de entrada vira well extra.
        assert_eq!(view.extra_inputs.len(), 1);
        assert_eq!(view.extra_inputs[0].amount, 900);
        assert_eq!(view.extra_inputs[0].unit, "mB");
        assert!(matches!(
            &view.extra_inputs[0].icon,
            WellIcon::Fluid(stack) if stack.amount == 900
        ));
        // 9a saida de fluido vira well extra com chance no tooltip.
        assert_eq!(view.extra_outputs.len(), 1);
        assert_eq!(view.extra_outputs[0].amount, 208);
        assert_eq!(view.extra_outputs[0].unit, "mB");
        assert_eq!(view.extra_outputs[0].tooltip[0].plain(), "minecraft:lava");
        assert_eq!(view.extra_outputs[0].tooltip[1].plain(), "Chance: 50%%");

        // Mais de 8 wells extras por lado sao truncados em MAX_WELLS.
        let mut many = (*make_recipe("test:wells", "test:many")).clone();
        many.inputs = vec![RecipeIngredient::Energy(10)];
        many.outputs = vec![RecipeOutput::Energy(EnergyOutput {
            amount: 5,
            chance: 1.0,
        })];
        for index in 0..10 {
            many.inputs.push(RecipeIngredient::Resource(ResourceIngredient {
                kind: "chemical".into(),
                id: format!("chemical:in{index}"),
                amount: 10,
            }));
            many.outputs.push(RecipeOutput::Resource(ResourceOutput {
                kind: "chemical".into(),
                id: format!("chemical:out{index}"),
                amount: 20,
                tank: String::new(),
                chance: 1.0,
            }));
        }
        let full = recipe_view_with(&host, &definition, &many, &ResolvedIngredients::default());
        assert_eq!(full.extra_inputs.len(), RecipeView::MAX_WELLS);
        assert_eq!(full.extra_outputs.len(), RecipeView::MAX_WELLS);
        assert_eq!(full.extra_inputs[0].unit, "FE");
        assert_eq!(full.extra_inputs[1].tooltip[0].plain(), "chemical:in0");
        assert_eq!(full.extra_inputs[7].tooltip[0].plain(), "chemical:in6");
    }

    // -----------------------------------------------------------------------
    // Catalogo, painel nativo e transferencia
    // -----------------------------------------------------------------------

    fn snapshot_registry() -> BTreeMap<String, MultiblockDefinition> {
        registry::all()
            .into_iter()
            .map(|definition| (definition.id.clone(), (*definition).clone()))
            .collect()
    }

    struct TestRegistry {
        original: BTreeMap<String, MultiblockDefinition>,
    }

    impl TestRegistry {
        fn replace(definitions: Vec<MultiblockDefinition>) -> Self {
            let original = snapshot_registry();
            let map = definitions
                .into_iter()
                .map(|definition| (definition.id.clone(), definition))
                .collect();
            registry::replace_all(map);
            recipes::clear_cache();
            Self { original }
        }
    }

    impl Drop for TestRegistry {
        fn drop(&mut self) {
            registry::replace_all(std::mem::take(&mut self.original));
            recipes::clear_cache();
            clear_client();
        }
    }

    fn recipe_json(definition: &str, time: i32, count: i32, energy: i32) -> Arc<JsonValue> {
        Arc::new(json!({
            "type": recipes::RECIPE_TYPE,
            "definition": definition,
            "time": time,
            "inputs": [{"type": "item", "ingredient": "minecraft:stone", "count": count}],
            "outputs": [{"type": "energy", "amount": energy}]
        }))
    }

    #[test]
    fn controller_catalog_tabs_and_lookup_types_use_registry_and_host_recipes() {
        let _guard = state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        clear_client();
        let host = JeiHost::new(
            &[
                "infinity_nexus_multiblock:multiblock_controller",
                "minecraft:stone",
            ],
            &[],
            vec![Recipe::new(
                "test_jei_cat:r",
                recipes::RECIPE_TYPE,
                recipe_json("test_jei_cat:forge", 40, 1, 10),
            )],
        );
        let mut forge = base_definition("test_jei_cat:forge");
        forge.mtype = MultiblockType::Recipe;
        let mut storage = base_definition("test_jei_cat:storage");
        storage.mtype = MultiblockType::Storage;
        let mut empty = base_definition("test_jei_cat:empty");
        empty.mtype = MultiblockType::Recipe;
        let _registry = TestRegistry::replace(vec![forge, storage, empty]);
        let definitions = registry::all();
        assert_eq!(
            definitions
                .iter()
                .map(|definition| definition.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "test_jei_cat:empty",
                "test_jei_cat:forge",
                "test_jei_cat:storage"
            ]
        );

        let plain = content::controller_stack(&host, None).expect("plain controller");
        let forge_stack =
            content::controller_stack(&host, Some("test_jei_cat:forge")).expect("forge controller");
        assert_eq!(controller_definition(&plain), None);
        assert_eq!(
            controller_definition(&forge_stack).as_deref(),
            Some("test_jei_cat:forge")
        );
        assert!(components_json(&forge_stack).contains(components::DEFINITION_COMPONENT_ID));

        let catalysts = recipe_catalysts(&host);
        assert_eq!(catalysts.len(), 3);
        assert!(catalysts[0].components.contains("test_jei_cat:empty"));
        assert!(catalysts[1].components.contains("test_jei_cat:forge"));
        assert!(catalysts[2].components.contains("test_jei_cat:storage"));

        let order = vec![Arc::clone(&definitions[2]), Arc::clone(&definitions[1])];
        let (ids, stacks) = panel_items_for(&host, &order);
        assert_eq!(
            ids,
            vec![
                None,
                Some("test_jei_cat:storage".to_string()),
                Some("test_jei_cat:forge".to_string())
            ]
        );
        assert_eq!(stacks.len(), 3);
        assert!(stacks[0].components.is_empty());
        assert!(stacks[1].components.contains("test_jei_cat:storage"));
        assert!(stacks[2].components.contains("test_jei_cat:forge"));

        let (tab_ids, tab_stacks) = definition_tabs(&host, &order);
        assert_eq!(
            tab_ids,
            vec![
                "test_jei_cat:storage".to_string(),
                "test_jei_cat:forge".to_string()
            ]
        );
        assert_eq!(tab_stacks.len(), 2);
        assert!(tab_stacks[0].components.contains("test_jei_cat:storage"));
        assert!(tab_stacks[1].components.contains("test_jei_cat:forge"));

        // Sem definicoes nao ha abas nem catalogo de receitas; a lista de
        // itens mantem apenas o controller puro.
        assert!(definition_tabs(&host, &[]).0.is_empty());
        let (plain_ids, plain_stacks) = panel_items_for(&host, &[]);
        assert_eq!(plain_ids, vec![None]);
        assert_eq!(plain_stacks.len(), 1);
        {
            let _empty_registry = TestRegistry::replace(Vec::new());
            assert!(recipe_catalysts(&host).is_empty());
        }

        recipes::clear_cache();
        assert_eq!(
            lookup_types_for_focus(&host, &forge_stack),
            vec![JEI_RECIPE_TYPE]
        );
        assert!(lookup_types_for_focus(&host, &plain).is_empty());
        let empty_stack = content::controller_stack(&host, Some("test_jei_cat:empty"))
            .expect("empty controller");
        assert!(lookup_types_for_focus(&host, &empty_stack).is_empty());
        let storage_stack = content::controller_stack(&host, Some("test_jei_cat:storage"))
            .expect("storage controller");
        assert!(lookup_types_for_focus(&host, &storage_stack).is_empty());
        let missing_stack = content::controller_stack(&host, Some("missing:def"))
            .expect("missing definition controller");
        assert!(lookup_types_for_focus(&host, &missing_stack).is_empty());
        let not_controller = ItemStack::new(
            ItemsHost::item_key(&host, &Identifier::parse("minecraft:stone").expect("id"))
                .expect("stone"),
            1,
        )
        .expect("stone stack");
        assert!(lookup_types_for_focus(&host, &not_controller).is_empty());
        recipes::clear_cache();
    }

    fn send_panel_event(host: &mut JeiHost, event: &PanelEvent) {
        let mut wrapped = PanelEventEvent {
            mod_id: content::MOD_ID,
            event,
        };
        panel_event_inner(host, &mut wrapped);
    }

    #[test]
    fn native_panel_hooks_are_disabled_and_do_not_touch_the_host() {
        let _guard = state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        clear_client();
        let mut host = JeiHost::new(
            &[
                "infinity_nexus_multiblock:multiblock_controller",
                "minecraft:stone",
            ],
            &[],
            vec![Recipe::new(
                "test_jei_panel_off:r",
                recipes::RECIPE_TYPE,
                recipe_json("test_jei_panel_off:forge", 20, 1, 5),
            )],
        );
        let mut forge = base_definition("test_jei_panel_off:forge");
        forge.mtype = MultiblockType::Recipe;
        let _registry = TestRegistry::replace(vec![forge]);

        // Hooks publicos: nenhum panel_style/panel_items/panel_recipes.
        client_tick(&mut host);
        assert!(host.styles.borrow().is_empty());
        assert!(host.item_panels.borrow().is_empty());
        assert!(host.recipe_panels.borrow().is_empty());
        let click = PanelEvent::Clicked {
            index: 0,
            right: false,
        };
        send_panel_event_public(&mut host, &click);
        assert!(host.styles.borrow().is_empty());
        assert!(host.item_panels.borrow().is_empty());
        assert!(host.recipe_panels.borrow().is_empty());
        assert!(host.transfers.borrow().is_empty());
        on_recipes_received();
        client_tick(&mut host);
        assert!(host.item_panels.borrow().is_empty());
        assert!(host.recipe_panels.borrow().is_empty());
    }

    fn send_panel_event_public(host: &mut JeiHost, event: &PanelEvent) {
        let mut wrapped = PanelEventEvent {
            mod_id: content::MOD_ID,
            event,
        };
        panel_event(host, &mut wrapped);
    }

    #[test]
    fn panel_sync_uses_native_viewer_style_tracks_epochs_and_events() {
        let _guard = state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        clear_client();
        let mut host = JeiHost::new(
            &[
                "infinity_nexus_multiblock:multiblock_controller",
                "minecraft:stone",
            ],
            &[],
            vec![
                Recipe::new(
                    "test_jei_panel:recipe_a",
                    recipes::RECIPE_TYPE,
                    recipe_json("test_jei_panel:forge", 20, 1, 5),
                ),
                Recipe::new(
                    "test_jei_panel:recipe_b",
                    recipes::RECIPE_TYPE,
                    recipe_json("test_jei_panel:forge", 60, 2, 15),
                ),
            ],
        );
        host.translate("gui.infinity_nexus_multiblock.jei.category", "Categoria Nativa");
        let mut forge = base_definition("test_jei_panel:forge");
        forge.mtype = MultiblockType::Recipe;
        let mut storage = base_definition("test_jei_panel:storage");
        storage.mtype = MultiblockType::Storage;
        let _registry = TestRegistry::replace(vec![forge.clone(), storage]);

        sync_panel(&mut host);
        assert_eq!(host.styles.borrow().len(), 1);
        assert_eq!(host.styles.borrow()[0].0, content::MOD_ID);
        assert_eq!(host.styles.borrow()[0].1, PanelStyle::Viewer);
        assert_eq!(host.item_panels.borrow().len(), 1);
        {
            let panels = host.item_panels.borrow();
            assert_eq!(panels[0].0, content::MOD_ID);
            assert_eq!(panels[0].1.len(), 3);
            assert!(panels[0].1[0].components.is_empty());
            assert!(panels[0].1[1].components.contains("test_jei_panel:forge"));
            assert!(panels[0].1[2].components.contains("test_jei_panel:storage"));
        }
        assert!(host.recipe_panels.borrow().is_empty());

        // Sem mudancas, outro tick nao reenvia nada (codigo preservado:
        // `sync_panel` e' o corpo original de `client_tick`).
        sync_panel(&mut host);
        assert_eq!(host.item_panels.borrow().len(), 1);
        assert_eq!(host.styles.borrow().len(), 1);
        assert!(host.recipe_panels.borrow().is_empty());

        // Evento de outro modulo e evento sem efeito sao ignorados.
        let click_forge = PanelEvent::Clicked {
            index: 1,
            right: false,
        };
        let mut wrong = PanelEventEvent {
            mod_id: "outro_mod",
            event: &click_forge,
        };
        panel_event(&mut host, &mut wrong);
        assert!(host.recipe_panels.borrow().is_empty());
        send_panel_event(&mut host, &PanelEvent::Search("x".into()));
        assert!(host.recipe_panels.borrow().is_empty());

        // Clique no item da definicao forge -> 2 receitas.
        send_panel_event(&mut host, &click_forge);
        assert_eq!(host.recipe_panels.borrow().len(), 1);
        {
            let panels = host.recipe_panels.borrow();
            let call = &panels[0];
            assert_eq!(call.mod_id, content::MOD_ID);
            assert_eq!(call.title, "Categoria Nativa");
            assert_eq!(call.tabs.len(), 2);
            assert_eq!(call.tab, 0);
            assert!(call.tabs[0].components.contains("test_jei_panel:forge"));
            assert!(call.tabs[1].components.contains("test_jei_panel:storage"));
            assert_eq!(call.views.len(), 2);
            assert_eq!(call.views[0].action, Some(true));
            assert_eq!(call.views[1].action, Some(true));
            assert_eq!(
                call.views[0].note,
                "Time: 1.0s | Produces: 5 FE | Tier: 0"
            );
            assert_eq!(
                call.views[1].note,
                "Time: 3.0s | Produces: 15 FE | Tier: 0"
            );
        }

        // Action(1) -> transfer_recipe_id com o id da segunda receita.
        send_panel_event(&mut host, &PanelEvent::Action(1));
        assert_eq!(
            *host.transfers.borrow(),
            vec![("test_jei_panel:recipe_b".to_string(), false)]
        );
        send_panel_event(&mut host, &PanelEvent::Action(9));
        assert_eq!(host.transfers.borrow().len(), 1);

        // Tab(1) -> definicao storage (sem receitas, sem nivel -> painel vazio com abas).
        send_panel_event(&mut host, &PanelEvent::Tab(1));
        assert_eq!(host.recipe_panels.borrow().len(), 2);
        {
            let panels = host.recipe_panels.borrow();
            let call = &panels[1];
            assert_eq!(call.title, "Categoria Nativa");
            assert_eq!(call.tab, 1);
            assert_eq!(call.tabs.len(), 2);
            assert!(call.views.is_empty());
        }

        // Back -> lista de itens.
        send_panel_event(&mut host, &PanelEvent::Back);
        assert_eq!(host.item_panels.borrow().len(), 2);

        // Clique no controller puro (indice 0) -> pagina de estruturas vazia.
        send_panel_event(
            &mut host,
            &PanelEvent::Clicked {
                index: 0,
                right: false,
            },
        );
        assert_eq!(host.item_panels.borrow().len(), 3);
        assert!(host.item_panels.borrow()[2].1.is_empty());
        assert_eq!(host.recipe_panels.borrow().len(), 2);

        send_panel_event(&mut host, &PanelEvent::Back);
        assert_eq!(host.item_panels.borrow().len(), 4);

        // on_recipes_received so marca sujo; o proximo tick sincroniza por epoch.
        let item_calls = host.item_panels.borrow().len();
        let panel_calls = host.recipe_panels.borrow().len();
        let style_calls = host.styles.borrow().len();
        on_recipes_received();
        assert_eq!(host.item_panels.borrow().len(), item_calls);
        assert_eq!(host.recipe_panels.borrow().len(), panel_calls);
        assert_eq!(host.styles.borrow().len(), style_calls);
        sync_panel(&mut host);
        assert_eq!(host.item_panels.borrow().len(), item_calls + 1);
        assert_eq!(host.recipe_panels.borrow().len(), panel_calls);
        assert_eq!(host.styles.borrow().len(), style_calls);

        // Definicao removida: pagina atual cai para a lista de itens e volta ao inicio.
        send_panel_event(
            &mut host,
            &PanelEvent::Clicked {
                index: 2,
                right: false,
            },
        );
        assert_eq!(host.recipe_panels.borrow().len(), panel_calls + 1);
        let only_forge = BTreeMap::from([(forge.id.clone(), forge.clone())]);
        registry::replace_all(only_forge);
        recipes::clear_cache();
        sync_panel(&mut host);
        assert_eq!(host.item_panels.borrow().len(), item_calls + 2);
        assert_eq!(host.item_panels.borrow().last().expect("items").1.len(), 2);
        sync_panel(&mut host);
        assert_eq!(host.item_panels.borrow().len(), item_calls + 2);

        // clear_client nao chama o host; o proximo tick reenvia estilo e itens.
        let items_before_clear = host.item_panels.borrow().len();
        let styles_before_clear = host.styles.borrow().len();
        clear_client();
        assert_eq!(host.item_panels.borrow().len(), items_before_clear);
        assert_eq!(host.styles.borrow().len(), styles_before_clear);
        sync_panel(&mut host);
        assert_eq!(host.styles.borrow().len(), styles_before_clear + 1);
        assert_eq!(host.styles.borrow().last().expect("style").1, PanelStyle::Viewer);
        assert_eq!(host.item_panels.borrow().len(), items_before_clear + 1);
        assert_eq!(host.item_panels.borrow().last().expect("items").1.len(), 2);
    }

    fn input_placement(
        id: &str,
        index: i32,
        limit: i32,
        filter: Option<ItemFilter>,
    ) -> SlotPlacement {
        SlotPlacement {
            id: id.to_string(),
            index,
            x: 0,
            y: 0,
            limit,
            role: ItemSlotRole::Input,
            filter,
        }
    }

    fn menu_layout(slots: Vec<SlotPlacement>) -> MultiblockMenuLayout {
        let inventory_slot_count = slots.len() as i32;
        MultiblockMenuLayout {
            texture: None,
            width: 176,
            height: 166,
            texture_width: 256,
            texture_height: 256,
            elements: Vec::new(),
            slots,
            player_inventory_x: 8,
            player_inventory_y: 84,
            inventory_slot_count,
        }
    }

    #[test]
    fn slot_may_place_and_match_input_slots_handle_filters_locks_and_backtracking() {
        let host = test_host(
            &["minecraft:stone", "minecraft:dirt", "minecraft:oak_planks"],
            &[],
        );
        let stone = item_stack(&host, "minecraft:stone", 5);
        let dirt = item_stack(&host, "minecraft:dirt", 2);

        let free = input_placement("in0", 0, 64, None);
        assert!(slot_may_place(&host, &free, None, &stone));
        assert!(slot_may_place(&host, &free, None, &dirt));

        let mut output = free.clone();
        output.role = ItemSlotRole::Output;
        assert!(!slot_may_place(&host, &output, None, &stone));

        let only_stone = input_placement(
            "in1",
            1,
            64,
            Some(ItemFilter::Item {
                id: "minecraft:stone".into(),
                key: None,
            }),
        );
        assert!(slot_may_place(&host, &only_stone, None, &stone));
        assert!(!slot_may_place(&host, &only_stone, None, &dirt));
        let only_planks = input_placement(
            "in2",
            2,
            64,
            Some(ItemFilter::Item {
                id: "minecraft:oak_planks".into(),
                key: None,
            }),
        );
        assert!(!slot_may_place(&host, &only_planks, None, &stone));
        let unknown_tag = input_placement(
            "in3",
            3,
            64,
            Some(ItemFilter::Tag {
                id: "test:no_such_tag".into(),
                key: None,
            }),
        );
        assert!(!slot_may_place(&host, &unknown_tag, None, &stone));

        let stone_lock = SlotLock::new("in0", 0, Some(stone.clone()));
        assert!(slot_may_place(&host, &free, Some(&stone_lock), &stone));
        assert!(!slot_may_place(&host, &free, Some(&stone_lock), &dirt));
        let empty_lock = SlotLock::new("in0", 0, None);
        assert!(!slot_may_place(&host, &free, Some(&empty_lock), &stone));
        // Lock com id em branco usa a chave `#slot_index` (o placement tambem
        // precisa ter id em branco).
        let indexed_lock = SlotLock::new("", 0, Some(stone.clone()));
        let blank = input_placement("", 0, 64, None);
        assert_eq!(
            state::slot_lock_in(
                &menu_layout(vec![blank]),
                &[("#0".to_string(), indexed_lock)],
                0
            )
            .map(|lock| lock.matches(&stone)),
            Some(true)
        );

        let layout = menu_layout(vec![
            input_placement(
                "dirt_slot",
                0,
                64,
                Some(ItemFilter::Item {
                    id: "minecraft:dirt".into(),
                    key: None,
                }),
            ),
            input_placement(
                "stone_slot",
                1,
                64,
                Some(ItemFilter::Item {
                    id: "minecraft:stone".into(),
                    key: None,
                }),
            ),
        ]);
        let mut recipe = (*make_recipe("test:r", "test:def")).clone();
        recipe.inputs = vec![
            item_input_ingredient("minecraft:stone", 1),
            item_input_ingredient("minecraft:dirt", 1),
        ];
        let resolved = resolved_items(&host, &["minecraft:stone", "minecraft:dirt"]);
        assert_eq!(
            match_input_slots(&host, &recipe, &resolved, &layout, &[]),
            Some(vec![1, 0])
        );

        let free_layout = menu_layout(vec![
            input_placement("a", 0, 64, None),
            input_placement("b", 1, 64, None),
        ]);
        let stone_locks = vec![("a".to_string(), SlotLock::new("a", 0, Some(stone.clone())))];
        assert_eq!(
            match_input_slots(&host, &recipe, &resolved, &free_layout, &stone_locks),
            Some(vec![0, 1])
        );
        let dirt_locks = vec![("a".to_string(), SlotLock::new("a", 0, Some(dirt.clone())))];
        assert_eq!(
            match_input_slots(&host, &recipe, &resolved, &free_layout, &dirt_locks),
            Some(vec![1, 0])
        );

        let mut three_inputs = recipe.clone();
        three_inputs.inputs.push(item_input_ingredient("minecraft:stone", 1));
        let resolved_three =
            resolved_items(&host, &["minecraft:stone", "minecraft:dirt", "minecraft:stone"]);
        assert_eq!(
            match_input_slots(&host, &three_inputs, &resolved_three, &layout, &[]),
            None
        );
        assert_eq!(
            match_input_slots(&host, &recipe, &ResolvedIngredients::default(), &layout, &[]),
            None
        );
        assert_eq!(
            match_input_slots(&host, &recipe, &resolved, &menu_layout(Vec::new()), &[]),
            None
        );
        let impossible = menu_layout(vec![
            input_placement(
                "only_planks",
                0,
                64,
                Some(ItemFilter::Item {
                    id: "minecraft:oak_planks".into(),
                    key: None,
                }),
            ),
            input_placement(
                "only_planks2",
                1,
                64,
                Some(ItemFilter::Item {
                    id: "minecraft:oak_planks".into(),
                    key: None,
                }),
            ),
        ]);
        assert_eq!(
            match_input_slots(&host, &recipe, &resolved, &impossible, &[]),
            None
        );
        let mut output_slot = input_placement(
            "out",
            0,
            64,
            Some(ItemFilter::Item {
                id: "minecraft:stone".into(),
                key: None,
            }),
        );
        output_slot.role = ItemSlotRole::Output;
        let dirt_slot = input_placement(
            "dirt",
            1,
            64,
            Some(ItemFilter::Item {
                id: "minecraft:dirt".into(),
                key: None,
            }),
        );
        assert_eq!(
            match_input_slots(
                &host,
                &recipe,
                &resolved,
                &menu_layout(vec![output_slot, dirt_slot]),
                &[]
            ),
            None
        );
    }

    #[test]
    fn plan_transfer_moves_items_respects_existing_slots_max_and_errors() {
        let host = test_host(
            &["minecraft:stone", "minecraft:dirt", "minecraft:oak_planks"],
            &[],
        );
        let stone = |count| item_stack(&host, "minecraft:stone", count);
        let dirt = |count| item_stack(&host, "minecraft:dirt", count);
        let layout = menu_layout(vec![
            input_placement("in0", 0, 64, None),
            input_placement("in1", 1, 64, None),
        ]);
        let mut recipe = (*make_recipe("test:r", "test:def")).clone();
        recipe.inputs = vec![
            item_input_ingredient("minecraft:stone", 4),
            item_input_ingredient("minecraft:dirt", 2),
        ];
        let resolved = resolved_items(&host, &["minecraft:stone", "minecraft:dirt"]);
        let player_slots = vec![(0u32, stone(6)), (1u32, dirt(2)), (36u32, stone(64))];

        let plan = plan_transfer(
            &host,
            &recipe,
            &resolved,
            &layout,
            &[],
            &player_slots,
            &[],
            false,
        )
        .expect("plan");
        assert!(plan.moved);
        assert_eq!(plan.controller_slots.len(), 2);
        assert_eq!(plan.controller_slots[0].0, 0);
        let controller_stone = plan.controller_slots[0].1.as_ref().expect("controller stone");
        assert_eq!(controller_stone.item(), stone(1).item());
        assert_eq!(controller_stone.count(), 4);
        assert_eq!(plan.controller_slots[1].0, 1);
        let controller_dirt = plan.controller_slots[1].1.as_ref().expect("controller dirt");
        assert_eq!(controller_dirt.item(), dirt(1).item());
        assert_eq!(controller_dirt.count(), 2);
        assert_eq!(plan.player_slots.len(), 2);
        assert_eq!(plan.player_slots[0].0, 0);
        assert_eq!(
            plan.player_slots[0].1.as_ref().expect("left stone").count(),
            2
        );
        assert!(plan.player_slots[0].2);
        assert_eq!(plan.player_slots[1].0, 1);
        assert!(plan.player_slots[1].1.is_none());
        assert!(!plan.player_slots[1].2);

        // Slot do controller ja com parte do item: so completa o que falta.
        let mut controller = vec![None; menu::DEFAULT_SLOTS];
        controller[0] = Some(stone(2));
        let partial = plan_transfer(
            &host,
            &recipe,
            &resolved,
            &layout,
            &[],
            &player_slots,
            &controller,
            false,
        )
        .expect("partial");
        assert_eq!(
            partial.controller_slots[0]
                .1
                .as_ref()
                .expect("stone")
                .count(),
            4
        );
        assert_eq!(
            partial.player_slots[0].1.as_ref().expect("left stone").count(),
            4
        );

        // Item errado no slot do controller -> NoRoom.
        controller[0] = Some(dirt(2));
        assert_eq!(
            plan_transfer(
                &host,
                &recipe,
                &resolved,
                &layout,
                &[],
                &player_slots,
                &controller,
                false
            ),
            Err(RecipeTransferResult::NoRoom)
        );

        // Tudo ja presente no controller: nada a mover.
        controller[0] = Some(stone(4));
        controller[1] = Some(dirt(2));
        let full = plan_transfer(
            &host,
            &recipe,
            &resolved,
            &layout,
            &[],
            &player_slots,
            &controller,
            false,
        )
        .expect("full");
        assert!(!full.moved);
        assert!(full.controller_slots.is_empty());
        assert!(full.player_slots.is_empty());

        // Limite do slot menor que o necessario -> NoRoom se ha itens, Missing se nao.
        let limited_layout = menu_layout(vec![
            input_placement("in0", 0, 2, None),
            input_placement("in1", 1, 64, None),
        ]);
        assert_eq!(
            plan_transfer(
                &host,
                &recipe,
                &resolved,
                &limited_layout,
                &[],
                &player_slots,
                &[],
                false
            ),
            Err(RecipeTransferResult::NoRoom)
        );
        let poor_player = vec![(0u32, stone(1)), (1u32, dirt(2))];
        assert_eq!(
            plan_transfer(
                &host,
                &recipe,
                &resolved,
                &limited_layout,
                &[],
                &poor_player,
                &[],
                false
            ),
            Err(RecipeTransferResult::Missing)
        );

        // Lock no slot 0 (dirt) forca a troca: dirt vai para o 0 e stone para o 1.
        let locks = vec![("in0".to_string(), SlotLock::new("in0", 0, Some(dirt(1))))];
        let locked = plan_transfer(
            &host,
            &recipe,
            &resolved,
            &layout,
            &locks,
            &player_slots,
            &[],
            false,
        )
        .expect("locked");
        assert_eq!(locked.controller_slots[0].0, 0);
        assert_eq!(
            locked.controller_slots[0].1.as_ref().expect("dirt").item(),
            dirt(1).item()
        );
        assert_eq!(
            locked.controller_slots[0].1.as_ref().expect("dirt").count(),
            2
        );
        assert_eq!(locked.controller_slots[1].0, 1);
        assert_eq!(
            locked.controller_slots[1].1.as_ref().expect("stone").item(),
            stone(1).item()
        );
        assert_eq!(
            locked.controller_slots[1].1.as_ref().expect("stone").count(),
            4
        );

        // max=true repete conjuntos enquanto houver itens; slots >= 36 sao ignorados.
        let mut max_recipe = (*make_recipe("test:max", "test:def")).clone();
        max_recipe.inputs = vec![
            item_input_ingredient("minecraft:stone", 2),
            item_input_ingredient("minecraft:dirt", 1),
        ];
        let max_player = vec![(0u32, stone(7)), (1u32, dirt(3)), (37u32, stone(64))];
        let single = plan_transfer(
            &host,
            &max_recipe,
            &resolved,
            &layout,
            &[],
            &max_player,
            &[],
            false,
        )
        .expect("single");
        assert_eq!(
            single.controller_slots[0].1.as_ref().expect("stone").count(),
            2
        );
        assert_eq!(
            single.controller_slots[1].1.as_ref().expect("dirt").count(),
            1
        );
        assert_eq!(
            single.player_slots[0].1.as_ref().expect("stone").count(),
            5
        );
        assert_eq!(
            single.player_slots[1].1.as_ref().expect("dirt").count(),
            2
        );
        let many = plan_transfer(
            &host,
            &max_recipe,
            &resolved,
            &layout,
            &[],
            &max_player,
            &[],
            true,
        )
        .expect("max");
        assert_eq!(
            many.controller_slots[0].1.as_ref().expect("stone").count(),
            6
        );
        assert_eq!(
            many.controller_slots[1].1.as_ref().expect("dirt").count(),
            3
        );
        assert_eq!(many.player_slots.len(), 2);
        assert_eq!(many.player_slots[0].1.as_ref().expect("stone").count(), 1);
        assert!(many.player_slots[1].1.is_none());

        // Sem entradas de item -> NotIntoMenu; resolved curto -> Missing.
        let mut no_items = (*make_recipe("test:noitems", "test:def")).clone();
        no_items.inputs = vec![RecipeIngredient::Energy(10)];
        assert_eq!(
            plan_transfer(
                &host,
                &no_items,
                &ResolvedIngredients::default(),
                &layout,
                &[],
                &player_slots,
                &[],
                false
            ),
            Err(RecipeTransferResult::NotIntoMenu)
        );
        let mut three_inputs = recipe.clone();
        three_inputs.inputs.push(item_input_ingredient("minecraft:stone", 1));
        let resolved_three =
            resolved_items(&host, &["minecraft:stone", "minecraft:dirt", "minecraft:stone"]);
        assert_eq!(
            plan_transfer(
                &host,
                &three_inputs,
                &resolved_three,
                &layout,
                &[],
                &player_slots,
                &[],
                false
            ),
            Err(RecipeTransferResult::NotIntoMenu)
        );
        let short = ResolvedIngredients {
            item: vec![ResolvedItemIngredient::Keys(
                vec![stone(1).item()].into(),
            )],
            fluid: Vec::new(),
        };
        assert_eq!(
            plan_transfer(
                &host,
                &recipe,
                &short,
                &layout,
                &[],
                &player_slots,
                &[],
                false
            ),
            Err(RecipeTransferResult::Missing)
        );
        let impossible = menu_layout(vec![
            input_placement(
                "only_planks",
                0,
                64,
                Some(ItemFilter::Item {
                    id: "minecraft:oak_planks".into(),
                    key: None,
                }),
            ),
            input_placement(
                "only_planks2",
                1,
                64,
                Some(ItemFilter::Item {
                    id: "minecraft:oak_planks".into(),
                    key: None,
                }),
            ),
        ]);
        assert_eq!(
            plan_transfer(
                &host,
                &recipe,
                &resolved,
                &impossible,
                &[],
                &player_slots,
                &[],
                false
            ),
            Err(RecipeTransferResult::NotIntoMenu)
        );
        assert_eq!(
            plan_transfer(&host, &recipe, &resolved, &layout, &[], &[], &[], false),
            Err(RecipeTransferResult::Missing)
        );
    }

    #[test]
    fn plan_one_set_rolls_back_and_supports_additional_sets() {
        let host = test_host(&["minecraft:stone", "minecraft:dirt"], &[]);
        let mut recipe = (*make_recipe("test:r", "test:def")).clone();
        recipe.inputs = vec![
            item_input_ingredient("minecraft:stone", 4),
            item_input_ingredient("minecraft:dirt", 2),
        ];
        let resolved = resolved_items(&host, &["minecraft:stone", "minecraft:dirt"]);
        let slot0 = input_placement("in0", 0, 64, None);
        let slot1 = input_placement("in1", 1, 64, None);
        let candidates = [
            InputCandidate {
                placement: &slot0,
                slot_index: 0,
                lock: None,
            },
            InputCandidate {
                placement: &slot1,
                slot_index: 1,
                lock: None,
            },
        ];
        let assignment = [0usize, 1usize];

        // Falta dirt: o stone movido tem de voltar no rollback.
        let mut player: BTreeMap<u32, ItemStack> = BTreeMap::new();
        player.insert(0, item_stack(&host, "minecraft:stone", 4));
        player.insert(1, item_stack(&host, "minecraft:dirt", 1));
        let before_player = player.clone();
        let mut controller = vec![None; 4];
        let before_controller = controller.clone();
        assert_eq!(
            plan_one_set(
                &host,
                &recipe,
                &resolved,
                &candidates,
                &assignment,
                &mut player,
                &mut controller,
                false
            ),
            Err(RecipeTransferResult::Missing)
        );
        assert_eq!(player, before_player);
        assert_eq!(controller, before_controller);

        // Assignment faltando -> Missing; indice fora das candidatas -> NotIntoMenu.
        assert_eq!(
            plan_one_set(
                &host,
                &recipe,
                &resolved,
                &candidates,
                &[0usize],
                &mut player,
                &mut controller,
                false
            ),
            Err(RecipeTransferResult::Missing)
        );
        let mut player_out: BTreeMap<u32, ItemStack> = BTreeMap::new();
        player_out.insert(0, item_stack(&host, "minecraft:stone", 4));
        player_out.insert(1, item_stack(&host, "minecraft:dirt", 2));
        let mut controller_out = vec![None; 4];
        assert_eq!(
            plan_one_set(
                &host,
                &recipe,
                &resolved,
                &candidates,
                &[0usize, 9usize],
                &mut player_out,
                &mut controller_out,
                false
            ),
            Err(RecipeTransferResult::NotIntoMenu)
        );

        // Controller curto -> NoRoom.
        let mut short_controller = vec![None; 1];
        let mut player_short: BTreeMap<u32, ItemStack> = BTreeMap::new();
        player_short.insert(0, item_stack(&host, "minecraft:stone", 4));
        player_short.insert(1, item_stack(&host, "minecraft:dirt", 2));
        assert_eq!(
            plan_one_set(
                &host,
                &recipe,
                &resolved,
                &candidates,
                &assignment,
                &mut player_short,
                &mut short_controller,
                false
            ),
            Err(RecipeTransferResult::NoRoom)
        );

        // additional=false desconta o que ja esta no controller; true soma um conjunto.
        let mut player_discount: BTreeMap<u32, ItemStack> = BTreeMap::new();
        player_discount.insert(0, item_stack(&host, "minecraft:stone", 5));
        player_discount.insert(1, item_stack(&host, "minecraft:dirt", 3));
        let mut controller_discount = vec![None; 4];
        controller_discount[0] = Some(item_stack(&host, "minecraft:stone", 2));
        assert_eq!(
            plan_one_set(
                &host,
                &recipe,
                &resolved,
                &candidates,
                &assignment,
                &mut player_discount,
                &mut controller_discount,
                false
            ),
            Ok(true)
        );
        assert_eq!(
            controller_discount[0].as_ref().expect("stone").count(),
            4
        );
        assert_eq!(controller_discount[1].as_ref().expect("dirt").count(), 2);
        assert_eq!(player_discount[&0].count(), 3);
        assert_eq!(player_discount[&1].count(), 1);

        let mut player_add: BTreeMap<u32, ItemStack> = BTreeMap::new();
        player_add.insert(0, item_stack(&host, "minecraft:stone", 6));
        player_add.insert(1, item_stack(&host, "minecraft:dirt", 3));
        let mut controller_add = vec![None; 4];
        controller_add[0] = Some(item_stack(&host, "minecraft:stone", 2));
        assert_eq!(
            plan_one_set(
                &host,
                &recipe,
                &resolved,
                &candidates,
                &assignment,
                &mut player_add,
                &mut controller_add,
                true
            ),
            Ok(true)
        );
        assert_eq!(controller_add[0].as_ref().expect("stone").count(), 6);
        assert_eq!(controller_add[1].as_ref().expect("dirt").count(), 2);
        assert_eq!(player_add[&0].count(), 2);
        assert_eq!(player_add[&1].count(), 1);

        // Nada a adicionar -> Ok(false), sem mudancas.
        let mut controller_full = vec![None; 4];
        controller_full[0] = Some(item_stack(&host, "minecraft:stone", 4));
        controller_full[1] = Some(item_stack(&host, "minecraft:dirt", 2));
        let mut player_full: BTreeMap<u32, ItemStack> = BTreeMap::new();
        player_full.insert(0, item_stack(&host, "minecraft:stone", 5));
        player_full.insert(1, item_stack(&host, "minecraft:dirt", 3));
        assert_eq!(
            plan_one_set(
                &host,
                &recipe,
                &resolved,
                &candidates,
                &assignment,
                &mut player_full,
                &mut controller_full,
                false
            ),
            Ok(false)
        );
        assert_eq!(player_full[&0].count(), 5);
        assert_eq!(player_full[&1].count(), 3);
    }

    #[test]
    fn menu_transfer_ignores_other_menus_and_missing_position() {
        let mut host = test_host(&["infinity_nexus_multiblock:multiblock_controller"], &[]);
        let other = MenuTransferEvent {
            player: 0,
            menu: "minecraft:crafting",
            pos: Some([0, 0, 0]),
            recipe: "test:r",
            max: false,
            dry_run: false,
        };
        assert_eq!(menu_transfer(&mut host, &other), None);
        let no_pos = MenuTransferEvent {
            player: 0,
            menu: crate::MENU_ID,
            pos: None,
            recipe: "test:r",
            max: false,
            dry_run: false,
        };
        assert_eq!(menu_transfer(&mut host, &no_pos), None);
        let dry_no_pos = MenuTransferEvent {
            player: 0,
            menu: crate::MENU_ID,
            pos: None,
            recipe: "test:r",
            max: true,
            dry_run: true,
        };
        assert_eq!(menu_transfer(&mut host, &dry_no_pos), None);
        let other_empty = MenuTransferEvent {
            player: 0,
            menu: "",
            pos: Some([1, 2, 3]),
            recipe: "",
            max: true,
            dry_run: true,
        };
        assert_eq!(menu_transfer(&mut host, &other_empty), None);
    }
}
