//! Receitas de multiblock (NeoForge: `ModRecipes`/`MultiblockRecipe`), lidas dos
//! arquivos `data/infinity_nexus_multiblock/recipe/**.json`.
//!
//! O tipo e o serializer bruto sao registrados para o jogo aceitar os arquivos
//! com `"type": "infinity_nexus_multiblock:multiblock"`. Este modulo le o JSON
//! para os mesmos tipos do Java (`MultiblockRecipe`, `MultiblockRecipeIngredient`,
//! `MultiblockRecipeOutput` e `EntityTypeSelector`), mantem um indice das
//! receitas carregadas por id/definicao e faz o matching de insumos (itens,
//! fluidos, recursos, dimensao e energia/armazenamento) como no Java; o
//! processamento fica nas tarefas seguintes.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use mod_api::serde_json::{Map, Value};
use mod_api::{
    FluidKey, FluidStack, Host, Identifier, Ingredient, ItemKey, ItemStack, Recipe, ServerHost,
};

use crate::addons::{ResourceIngredientCodec, ResourceOutputCodec};
use crate::components::StoredResource;
use crate::definitions::registry;
use crate::definitions::types::{upgrade_math, MultiblockDefinition, MultiblockType, UpgradeBonus};

pub const RECIPE_TYPE: &str = "infinity_nexus_multiblock:multiblock";

type JsonObject = Map<String, Value>;

// ---------------------------------------------------------------------------
// Modelo
// ---------------------------------------------------------------------------

/// Receita de multiblock ja normalizada (campos legados resolvidos).
#[derive(Clone, Debug, PartialEq)]
pub struct MultiblockRecipe {
    /// Id da receita (`<namespace>:<path>`, caminho em `data/<ns>/recipe/`).
    pub id: String,
    /// Id da definicao (`MultiblockRecipe.definition`).
    pub definition: String,
    /// Duracao em ticks (`1..=i32::MAX`, padrao 100).
    pub time: i32,
    /// Entradas tipadas, na ordem do arquivo (ja com legados resolvidos).
    pub inputs: Vec<RecipeIngredient>,
    /// Saidas tipadas, na ordem do arquivo (ja com legados resolvidos).
    pub outputs: Vec<RecipeOutput>,
    /// Dimensoes permitidas; vazio libera todas (`matchesDimension`).
    pub dimensions: Vec<String>,
}

impl MultiblockRecipe {
    /// `MultiblockRecipe.matchesDimension`.
    pub fn matches_dimension(&self, dimension: &str) -> bool {
        self.dimensions.is_empty() || self.dimensions.iter().any(|allowed| allowed == dimension)
    }

    /// `MultiblockRecipe.energy`: soma dos inputs de energia, saturada em
    /// `i32::MAX` como no Java.
    pub fn energy(&self) -> i32 {
        let mut total = 0i64;
        for input in &self.inputs {
            if let RecipeIngredient::Energy(amount) = input {
                total += *amount as i64;
                if total >= i32::MAX as i64 {
                    return i32::MAX;
                }
            }
        }
        total as i32
    }

    /// Inputs de item, na ordem da receita (`itemInputs`).
    pub fn item_inputs(&self) -> impl Iterator<Item = &ItemIngredient> {
        self.inputs.iter().filter_map(|input| match input {
            RecipeIngredient::Item(item) => Some(item),
            _ => None,
        })
    }

    /// Inputs de fluido, na ordem da receita (`fluidInputs`).
    pub fn fluid_inputs(&self) -> impl Iterator<Item = &FluidIngredient> {
        self.inputs.iter().filter_map(|input| match input {
            RecipeIngredient::Fluid(fluid) => Some(fluid),
            _ => None,
        })
    }

    /// Inputs de entidade, na ordem da receita (`entityInputs`).
    pub fn entity_inputs(&self) -> impl Iterator<Item = &EntityIngredient> {
        self.inputs.iter().filter_map(|input| match input {
            RecipeIngredient::Entity(entity) => Some(entity),
            _ => None,
        })
    }

    /// Inputs de recurso de addon, na ordem da receita (`resourceInputs`).
    pub fn resource_inputs(&self) -> impl Iterator<Item = &ResourceIngredient> {
        self.inputs.iter().filter_map(|input| match input {
            RecipeIngredient::Resource(resource) => Some(resource),
            _ => None,
        })
    }

    /// Saidas de recurso de addon, na ordem da receita (`resourceOutputs`).
    pub fn resource_outputs(&self) -> impl Iterator<Item = &ResourceOutput> {
        self.outputs.iter().filter_map(|output| match output {
            RecipeOutput::Resource(resource) => Some(resource),
            _ => None,
        })
    }
}

/// `MultiblockRecipeIngredient` (sealed interface do Java).
#[derive(Clone, Debug, PartialEq)]
pub enum RecipeIngredient {
    Item(ItemIngredient),
    Fluid(FluidIngredient),
    Entity(EntityIngredient),
    Energy(i32),
    Resource(ResourceIngredient),
}

impl RecipeIngredient {
    /// `typeId()` do ingrediente (`item`, `fluid`, `entity`, `energy` ou o
    /// kind do recurso de addon).
    pub fn type_id(&self) -> &str {
        match self {
            Self::Item(_) => "item",
            Self::Fluid(_) => "fluid",
            Self::Entity(_) => "entity",
            Self::Energy(_) => "energy",
            Self::Resource(resource) => &resource.kind,
        }
    }
}

/// `MultiblockRecipeIngredient.Item`: `ingredient` do NeoForge + `count` 1..99.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemIngredient {
    pub ingredient: ItemIngredientSpec,
    pub count: i32,
}

/// Ingrediente de item: os formatos simples viram id/tag normalizados; JSON
/// composto (lista, objeto com components, etc.) fica cru para resolution no
/// host (`Host::recipe_ingredient`).
#[derive(Clone, Debug, PartialEq)]
pub enum ItemIngredientSpec {
    Item(String),
    Tag(String),
    Raw(Value),
}

/// `MultiblockRecipeIngredient.Fluid`: `SizedFluidIngredient` (ingredient + amount).
#[derive(Clone, Debug, PartialEq)]
pub struct FluidIngredient {
    pub ingredient: FluidIngredientSpec,
    pub amount: i32,
}

/// Ingrediente de fluido: id/tag normalizados ou JSON cru.
#[derive(Clone, Debug, PartialEq)]
pub enum FluidIngredientSpec {
    Id(String),
    Tag(String),
    Raw(Value),
}

/// `MultiblockRecipeIngredient.Entity` / `MultiblockRecipeOutput.Entity`.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityIngredient {
    pub selector: EntityTypeSelector,
    pub spawn: String,
    pub count: i32,
}

/// `EntityTypeSelector`: exatamente um de `Direct` (`id`) ou `Tag` (`tag`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntityTypeSelector {
    Direct(String),
    Tag(String),
}

impl EntityTypeSelector {
    pub fn direct(&self) -> Option<&str> {
        match self {
            Self::Direct(id) => Some(id),
            Self::Tag(_) => None,
        }
    }

    pub fn tag(&self) -> Option<&str> {
        match self {
            Self::Tag(tag) => Some(tag),
            Self::Direct(_) => None,
        }
    }
}

/// Recurso de addon: o `type` do JSON e o `kind`; o codec base usa `id` + `amount`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceIngredient {
    pub kind: String,
    pub id: String,
    pub amount: i32,
}

/// `MultiblockRecipeOutput` (sealed interface do Java).
#[derive(Clone, Debug, PartialEq)]
pub enum RecipeOutput {
    Item(ItemOutput),
    Fluid(FluidOutput),
    Entity(EntityOutput),
    Energy(EnergyOutput),
    Resource(ResourceOutput),
}

impl RecipeOutput {
    /// `typeId()` da saida.
    pub fn type_id(&self) -> &str {
        match self {
            Self::Item(_) => "item",
            Self::Fluid(_) => "fluid",
            Self::Entity(_) => "entity",
            Self::Energy(_) => "energy",
            Self::Resource(resource) => &resource.kind,
        }
    }

    /// `chance()` (0.0..=1.0, padrao 1.0).
    pub fn chance(&self) -> f32 {
        match self {
            Self::Item(item) => item.chance,
            Self::Fluid(fluid) => fluid.chance,
            Self::Entity(entity) => entity.chance,
            Self::Energy(energy) => energy.chance,
            Self::Resource(resource) => resource.chance,
        }
    }
}

/// `MultiblockRecipeOutput.Item` (`ItemStackTemplate` + `chance` +
/// `copy_input_components`).
#[derive(Clone, Debug, PartialEq)]
pub struct ItemOutput {
    pub id: String,
    pub count: i32,
    /// Patch de data components cru (objeto JSON), quando presente.
    pub components: Option<Value>,
    pub chance: f32,
    /// `copy_input_components` (opcional no codec, padrao `false`).
    pub copy_input_components: bool,
}

/// `MultiblockRecipeOutput.Fluid` (`FluidStackTemplate` + `chance`).
#[derive(Clone, Debug, PartialEq)]
pub struct FluidOutput {
    pub id: String,
    pub amount: i32,
    /// Patch de data components cru (objeto JSON), quando presente.
    pub components: Option<Value>,
    pub chance: f32,
}

/// `MultiblockRecipeOutput.Entity`.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityOutput {
    pub selector: EntityTypeSelector,
    pub spawn: String,
    pub count: i32,
    pub chance: f32,
}

/// `MultiblockRecipeOutput.Energy`.
#[derive(Clone, Debug, PartialEq)]
pub struct EnergyOutput {
    pub amount: i32,
    pub chance: f32,
}

/// `MultiblockRecipeOutput.Resource` (recurso de addon).
#[derive(Clone, Debug, PartialEq)]
pub struct ResourceOutput {
    pub kind: String,
    pub id: String,
    pub amount: i32,
    pub tank: String,
    pub chance: f32,
}

// ---------------------------------------------------------------------------
// Codec canonico de recurso (`MultiblockRecipeIngredient.Resource.codec` /
// `MultiblockRecipeOutput.Resource.codec`)
// ---------------------------------------------------------------------------

/// `MultiblockRecipeIngredient.Resource.codec(resourceKind, idField, idRequired)`.
///
/// Decodifica os campos do objeto (o `"type"` ja foi consumido pelo dispatch):
/// `idField` (string obrigatoria ou opcional com default `""`) e `amount`
/// (`intRange(1, i32::MAX)`). A validacao do kind/id segue o construtor Java:
/// kind nao em branco e registrado em [`crate::addons::MultiblockAddons`], e id
/// nao vazio validado por `validateResourceId` (o valor `Ok` do `DataResult`
/// e' ignorado, como no Java; o id original permanece). `encode` devolve os
/// mesmos campos, omitindo o id opcional quando vazio (default do
/// `OptionalFieldCodec`).
#[derive(Clone, Debug)]
pub struct CanonicalResourceIngredientCodec {
    kind: String,
    id_field: String,
    id_required: bool,
}

impl CanonicalResourceIngredientCodec {
    pub fn new(kind: impl Into<String>) -> Self {
        Self::with_fields(kind, "id", true)
    }

    pub fn with_fields(
        kind: impl Into<String>,
        id_field: impl Into<String>,
        id_required: bool,
    ) -> Self {
        Self {
            kind: kind.into(),
            id_field: id_field.into(),
            id_required,
        }
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    pub fn id_field(&self) -> &str {
        &self.id_field
    }

    pub fn id_required(&self) -> bool {
        self.id_required
    }
}

impl ResourceIngredientCodec for CanonicalResourceIngredientCodec {
    fn decode(&self, input: &JsonObject, what: &str) -> Result<RecipeIngredient, String> {
        // O `RecordCodecBuilder` do Java decodifica todos os campos antes de
        // chamar o construtor do record (`id` e depois `amount` com range).
        let id = decode_resource_id_field(input, &self.id_field, self.id_required, what)?;
        let amount = decode_resource_amount(input, what)?;
        if self.kind.trim().is_empty() {
            return Err(format!(
                "{what}: Resource recipe input kind cannot be blank"
            ));
        }
        let type_ = crate::addons::MultiblockAddons::get(&self.kind).ok_or_else(|| {
            format!("{what}: Unknown resource recipe input kind: {}", self.kind)
        })?;
        if !id.is_empty() {
            type_
                .validate_resource_id(&id)
                .map_err(|message| format!("{what}: {message}"))?;
        }
        // O `Ok` de `validateResourceId` e' ignorado pelo construtor Java: o
        // id continua o original (normalizacoes vem do codec do addon, ex.:
        // o `xmap` do Mana).
        Ok(RecipeIngredient::Resource(ResourceIngredient {
            kind: self.kind.clone(),
            id,
            amount,
        }))
    }

    fn encode(&self, ingredient: &RecipeIngredient) -> JsonObject {
        let mut out = JsonObject::new();
        let RecipeIngredient::Resource(resource) = ingredient else {
            return out;
        };
        if self.id_required || !resource.id.is_empty() {
            out.insert(self.id_field.clone(), Value::String(resource.id.clone()));
        }
        out.insert("amount".to_string(), Value::from(resource.amount));
        out
    }
}

/// `MultiblockRecipeOutput.Resource.codec(resourceKind, idField, idRequired)`.
///
/// Campos `idField`, `amount`, `tank` (opcional default `""`, trim) e `chance`
/// (opcional default `1.0`, 0..=1). Ordem do Java: decode dos campos (range de
/// `amount`/`chance` e tipo de `tank`), depois o construtor valida kind (nao
/// em branco e registrado), amount, id (se nao vazio), tank trim e chance. No
/// encode omite `idField` opcional vazio, `tank` vazio e `chance == 1.0`
/// (defaults do `OptionalFieldCodec`).
#[derive(Clone, Debug)]
pub struct CanonicalResourceOutputCodec {
    kind: String,
    id_field: String,
    id_required: bool,
}

impl CanonicalResourceOutputCodec {
    pub fn new(kind: impl Into<String>) -> Self {
        Self::with_fields(kind, "id", true)
    }

    pub fn with_fields(
        kind: impl Into<String>,
        id_field: impl Into<String>,
        id_required: bool,
    ) -> Self {
        Self {
            kind: kind.into(),
            id_field: id_field.into(),
            id_required,
        }
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    pub fn id_field(&self) -> &str {
        &self.id_field
    }

    pub fn id_required(&self) -> bool {
        self.id_required
    }
}

impl ResourceOutputCodec for CanonicalResourceOutputCodec {
    fn decode(&self, input: &JsonObject, what: &str) -> Result<RecipeOutput, String> {
        // Ordem do `RecordCodecBuilder` do Java: decode de `id`, `amount`
        // (range 1..MAX), `tank` (string opcional) e `chance` (floatRange
        // 0..=1 opcional), antes do construtor validar kind/id.
        let id = decode_resource_id_field(input, &self.id_field, self.id_required, what)?;
        let amount = decode_resource_amount(input, what)?;
        let tank = match input.get("tank") {
            None => String::new(),
            Some(value) => read_string(value, &format!("{what}.tank"))?
                .trim()
                .to_string(),
        };
        let chance = opt_chance(input, what)?;
        if self.kind.trim().is_empty() {
            return Err(format!(
                "{what}: Resource recipe output kind cannot be blank"
            ));
        }
        let type_ = crate::addons::MultiblockAddons::get(&self.kind).ok_or_else(|| {
            format!("{what}: Unknown resource recipe output kind: {}", self.kind)
        })?;
        if !id.is_empty() {
            type_
                .validate_resource_id(&id)
                .map_err(|message| format!("{what}: {message}"))?;
        }
        Ok(RecipeOutput::Resource(ResourceOutput {
            kind: self.kind.clone(),
            id,
            amount,
            tank,
            chance,
        }))
    }

    fn encode(&self, output: &RecipeOutput) -> JsonObject {
        let mut out = JsonObject::new();
        let RecipeOutput::Resource(resource) = output else {
            return out;
        };
        if self.id_required || !resource.id.is_empty() {
            out.insert(self.id_field.clone(), Value::String(resource.id.clone()));
        }
        out.insert("amount".to_string(), Value::from(resource.amount));
        if !resource.tank.is_empty() {
            out.insert("tank".to_string(), Value::String(resource.tank.clone()));
        }
        if resource.chance != 1.0 {
            out.insert("chance".to_string(), Value::from(resource.chance));
        }
        out
    }
}

pub(crate) fn decode_resource_id_field(
    input: &JsonObject,
    field: &str,
    required: bool,
    what: &str,
) -> Result<String, String> {
    match input.get(field) {
        Some(value) => read_string(value, &format!("{what}.{field}")),
        None if required => Err(format!("{what}: missing field '{field}'")),
        None => Ok(String::new()),
    }
}

pub(crate) fn decode_resource_amount(input: &JsonObject, what: &str) -> Result<i32, String> {
    read_i32_range(
        required_field(input, "amount", what)?,
        &format!("{what}.amount"),
        1,
        i32::MAX,
    )
}

// ---------------------------------------------------------------------------
// Parse
// ---------------------------------------------------------------------------

/// Le o JSON de uma receita (`data/<ns>/recipe/<path>.json`). O campo `type`,
/// quando presente, precisa ser [`RECIPE_TYPE`]; o `id` e o id do arquivo.
pub fn parse_recipe(id: &str, value: &Value) -> Result<MultiblockRecipe, String> {
    parse_recipe_inner(id, value)
        .map_err(|message| format!("Invalid multiblock recipe {id}: {message}"))
}

/// Le uma receita a partir do texto JSON do arquivo.
pub fn parse_recipe_json(id: &str, text: &str) -> Result<MultiblockRecipe, String> {
    let value: Value = mod_api::serde_json::from_str(text)
        .map_err(|error| format!("Failed to parse multiblock recipe {id}: {error}"))?;
    parse_recipe(id, &value)
}

/// Le uma receita ja entregue pelo registro do jogo (`Host::recipes_of_type`).
pub fn parse_host_recipe(recipe: &Recipe) -> Result<MultiblockRecipe, String> {
    parse_recipe(&recipe.id, recipe.json.as_ref())
}

fn parse_recipe_inner(id: &str, value: &Value) -> Result<MultiblockRecipe, String> {
    let obj = read_object(value, "recipe")?;

    if let Some(kind) = obj.get("type") {
        let kind = read_string(kind, "recipe.type")?;
        if kind != RECIPE_TYPE {
            return Err(format!(
                "Unexpected recipe type '{kind}' (expected {RECIPE_TYPE})"
            ));
        }
    }

    let definition = read_identifier(
        required_field(obj, "definition", "recipe")?,
        "definition",
    )?;
    let time = match obj.get("time") {
        None => 100,
        Some(value) => read_i32_range(value, "time", 1, i32::MAX)?,
    };
    let dimensions = match obj.get("dimensions") {
        None => Vec::new(),
        Some(value) => {
            let list = read_array(value, "dimensions")?;
            let mut dimensions = Vec::with_capacity(list.len());
            for (index, entry) in list.iter().enumerate() {
                dimensions.push(read_identifier(entry, &format!("dimensions[{index}]"))?);
            }
            dimensions
        }
    };

    let mut inputs = Vec::new();
    if let Some(value) = obj.get("inputs") {
        let list = read_array(value, "inputs")?;
        for (index, entry) in list.iter().enumerate() {
            inputs.push(parse_ingredient(entry, &format!("inputs[{index}]"))?);
        }
    }
    let mut outputs = Vec::new();
    if let Some(value) = obj.get("outputs") {
        let list = read_array(value, "outputs")?;
        for (index, entry) in list.iter().enumerate() {
            outputs.push(parse_output(entry, &format!("outputs[{index}]"))?);
        }
    }

    // Campos legados do codec (`RecipeFields.toRecipe`): so entram quando
    // `inputs`/`outputs` resolvidos ficam vazios, mas sao decodificados sempre
    // (como no DFU, um legado malformado invalida a receita).
    let mut legacy_items = Vec::new();
    if let Some(value) = obj.get("ingredients") {
        let list = read_array(value, "ingredients")?;
        for (index, entry) in list.iter().enumerate() {
            legacy_items.push(ItemIngredient {
                ingredient: parse_item_ingredient_spec(
                    entry,
                    &format!("ingredients[{index}]"),
                )?,
                count: 1,
            });
        }
    }
    let mut legacy_fluids = Vec::new();
    if let Some(value) = obj.get("fluid_ingredients") {
        let list = read_array(value, "fluid_ingredients")?;
        for (index, entry) in list.iter().enumerate() {
            legacy_fluids.push(parse_fluid_ingredient_value(
                entry,
                &format!("fluid_ingredients[{index}]"),
            )?);
        }
    }
    let legacy_output = match obj.get("output") {
        None => None,
        Some(value) => Some(parse_output(value, "output")?),
    };
    let legacy_energy = match obj.get("energy") {
        None => 0,
        Some(value) => read_i32_range(value, "energy", 0, i32::MAX)?,
    };
    let legacy_result = match obj.get("result") {
        None => None,
        Some(value) => Some(parse_item_template(value, "result")?),
    };

    if inputs.is_empty() {
        for item in legacy_items {
            inputs.push(RecipeIngredient::Item(item));
        }
        for fluid in legacy_fluids {
            inputs.push(RecipeIngredient::Fluid(fluid));
        }
        if legacy_energy > 0 {
            inputs.push(RecipeIngredient::Energy(legacy_energy));
        }
    }
    if outputs.is_empty() {
        if let Some(output) = legacy_output {
            outputs.push(output);
        }
        if let Some(result) = legacy_result {
            outputs.push(RecipeOutput::Item(ItemOutput {
                chance: 1.0,
                ..result
            }));
        }
    }

    if inputs.is_empty() {
        return Err("Recipe needs at least one input".to_string());
    }
    if outputs.is_empty() {
        return Err("Recipe needs at least one output".to_string());
    }
    // Construtor compacto do `MultiblockRecipe` no Java: sem input de item,
    // qualquer saida de item com `copy_input_components` invalida a receita.
    let has_item_input = inputs
        .iter()
        .any(|input| matches!(input, RecipeIngredient::Item(_)));
    if !has_item_input
        && outputs
            .iter()
            .any(|output| matches!(output, RecipeOutput::Item(item) if item.copy_input_components))
    {
        return Err("Recipe output copy_input_components requires an item input".to_string());
    }

    Ok(MultiblockRecipe {
        id: id.to_string(),
        definition,
        time,
        inputs,
        outputs,
        dimensions,
    })
}

fn parse_ingredient(value: &Value, what: &str) -> Result<RecipeIngredient, String> {
    let obj = read_object(value, what)?;
    let kind = read_string(required_field(obj, "type", what)?, &format!("{what}.type"))?;
    match kind.as_str() {
        "item" => {
            let ingredient = parse_item_ingredient_spec(
                required_field(obj, "ingredient", what)?,
                &format!("{what}.ingredient"),
            )?;
            let count = opt_int_range(obj, "count", what, 1, 1, 99)?;
            Ok(RecipeIngredient::Item(ItemIngredient { ingredient, count }))
        }
        "fluid" => Ok(RecipeIngredient::Fluid(parse_fluid_ingredient(obj, what)?)),
        "entity" => {
            let (selector, spawn, count) = parse_entity_fields(obj, what, true)?;
            Ok(RecipeIngredient::Entity(EntityIngredient {
                selector,
                spawn,
                count,
            }))
        }
        "energy" => {
            let amount = read_i32_range(
                required_field(obj, "amount", what)?,
                &format!("{what}.amount"),
                1,
                i32::MAX,
            )?;
            Ok(RecipeIngredient::Energy(amount))
        }
        _ => {
            validate_resource_kind(&kind, what)?;
            crate::addons::ingredient_codec_for(&kind).decode(obj, what)
        }
    }
}

fn parse_fluid_ingredient_value(value: &Value, what: &str) -> Result<FluidIngredient, String> {
    let obj = read_object(value, what)?;
    parse_fluid_ingredient(obj, what)
}

fn parse_fluid_ingredient(obj: &JsonObject, what: &str) -> Result<FluidIngredient, String> {
    let ingredient = parse_fluid_ingredient_spec(
        required_field(obj, "ingredient", what)?,
        &format!("{what}.ingredient"),
    )?;
    let amount = read_i32_range(
        required_field(obj, "amount", what)?,
        &format!("{what}.amount"),
        1,
        i32::MAX,
    )?;
    Ok(FluidIngredient { ingredient, amount })
}

fn parse_output(value: &Value, what: &str) -> Result<RecipeOutput, String> {
    let obj = read_object(value, what)?;
    let kind = read_string(required_field(obj, "type", what)?, &format!("{what}.type"))?;
    match kind.as_str() {
        "item" => Ok(RecipeOutput::Item(parse_item_output(obj, what)?)),
        "fluid" => {
            let id = read_identifier(
                required_field(obj, "id", what)?,
                &format!("{what}.id"),
            )?;
            let amount = read_i32_range(
                required_field(obj, "amount", what)?,
                &format!("{what}.amount"),
                1,
                i32::MAX,
            )?;
            let components = parse_components(obj, what)?;
            let chance = opt_chance(obj, what)?;
            Ok(RecipeOutput::Fluid(FluidOutput {
                id,
                amount,
                components,
                chance,
            }))
        }
        "entity" => {
            let (selector, spawn, count) = parse_entity_fields(obj, what, false)?;
            let chance = opt_chance(obj, what)?;
            Ok(RecipeOutput::Entity(EntityOutput {
                selector,
                spawn,
                count,
                chance,
            }))
        }
        "energy" => {
            let amount = read_i32_range(
                required_field(obj, "amount", what)?,
                &format!("{what}.amount"),
                1,
                i32::MAX,
            )?;
            let chance = opt_chance(obj, what)?;
            Ok(RecipeOutput::Energy(EnergyOutput { amount, chance }))
        }
        _ => {
            validate_resource_kind(&kind, what)?;
            crate::addons::output_codec_for(&kind).decode(obj, what)
        }
    }
}

fn parse_item_output(obj: &JsonObject, what: &str) -> Result<ItemOutput, String> {
    let mut output = parse_item_template_fields(obj, what)?;
    output.chance = opt_chance(obj, what)?;
    output.copy_input_components = match obj.get("copy_input_components") {
        None => false,
        Some(value) => read_bool(value, &format!("{what}.copy_input_components"))?,
    };
    Ok(output)
}

fn read_bool(value: &Value, what: &str) -> Result<bool, String> {
    match value {
        Value::Bool(value) => Ok(*value),
        _ => Err(format!("{what}: expected boolean")),
    }
}

fn parse_item_template(value: &Value, what: &str) -> Result<ItemOutput, String> {
    let obj = read_object(value, what)?;
    parse_item_template_fields(obj, what)
}

fn parse_item_template_fields(obj: &JsonObject, what: &str) -> Result<ItemOutput, String> {
    let id = read_identifier(required_field(obj, "id", what)?, &format!("{what}.id"))?;
    let count = opt_int_range(obj, "count", what, 1, 1, 99)?;
    let components = parse_components(obj, what)?;
    Ok(ItemOutput {
        id,
        count,
        components,
        chance: 1.0,
        copy_input_components: false,
    })
}

fn parse_components(obj: &JsonObject, what: &str) -> Result<Option<Value>, String> {
    match obj.get("components") {
        None => Ok(None),
        Some(value @ Value::Object(_)) => Ok(Some(value.clone())),
        Some(_) => Err(format!("{what}.components: expected object")),
    }
}

fn parse_entity_fields(
    obj: &JsonObject,
    what: &str,
    input: bool,
) -> Result<(EntityTypeSelector, String, i32), String> {
    let direct = match obj.get("id") {
        None => None,
        Some(value) => Some(read_identifier(value, &format!("{what}.id"))?),
    };
    let tag = match obj.get("tag") {
        None => None,
        Some(value) => Some(parse_entity_tag(value, &format!("{what}.tag"))?),
    };
    let selector = match (direct, tag) {
        (Some(id), None) => EntityTypeSelector::Direct(id),
        (None, Some(tag)) => EntityTypeSelector::Tag(tag),
        (Some(_), Some(_)) => {
            return Err(format!(
                "{what}: entity must define exactly one of 'id' or 'tag'"
            ));
        }
        (None, None) => {
            return Err(format!(
                "{what}: entity must define exactly one of 'id' or 'tag'"
            ));
        }
    };
    let spawn = match obj.get("spawn") {
        None => String::new(),
        Some(value) => read_string(value, &format!("{what}.spawn"))?
            .trim()
            .to_string(),
    };
    if !spawn.is_empty() && !valid_selector_syntax(&spawn) {
        let label = if input { "input" } else { "spawn" };
        return Err(format!("Invalid entity {label} selector: {spawn}"));
    }
    let count = opt_int_range(obj, "count", what, 1, 1, 99)?;
    Ok((selector, spawn, count))
}

fn parse_entity_tag(value: &Value, what: &str) -> Result<String, String> {
    let text = read_string(value, what)?;
    let tag = text.strip_prefix('#').unwrap_or(&text);
    read_identifier_text(tag, what)
}

fn parse_item_ingredient_spec(value: &Value, what: &str) -> Result<ItemIngredientSpec, String> {
    match value {
        Value::String(text) => {
            if let Some(tag) = text.strip_prefix('#') {
                Ok(ItemIngredientSpec::Tag(read_identifier_text(tag, what)?))
            } else {
                Ok(ItemIngredientSpec::Item(read_identifier_text(text, what)?))
            }
        }
        Value::Array(_) | Value::Object(_) => Ok(ItemIngredientSpec::Raw(value.clone())),
        _ => Err(format!(
            "{what}: expected item ingredient (string, object or list)"
        )),
    }
}

fn parse_fluid_ingredient_spec(value: &Value, what: &str) -> Result<FluidIngredientSpec, String> {
    match value {
        Value::String(text) => {
            if let Some(tag) = text.strip_prefix('#') {
                Ok(FluidIngredientSpec::Tag(read_identifier_text(tag, what)?))
            } else {
                Ok(FluidIngredientSpec::Id(read_identifier_text(text, what)?))
            }
        }
        Value::Array(_) | Value::Object(_) => Ok(FluidIngredientSpec::Raw(value.clone())),
        _ => Err(format!(
            "{what}: expected fluid ingredient (string, object or list)"
        )),
    }
}

/// Valida a sintaxe do kind de recurso (id `[a-z0-9_]`). Os campos do codec
/// canonico (`id`, `amount`, `tank`, `chance`) sao decodificados antes do
/// lookup no registro, como no DFU do Java (kind desconhecido cai no
/// `Resource.codec` e o ctor lanca `Unknown resource recipe ... kind`).
fn validate_resource_kind(kind: &str, what: &str) -> Result<(), String> {
    if kind.trim().is_empty() {
        return Err(format!("{what}: resource kind cannot be blank"));
    }
    let mut chars = kind.chars();
    let first = chars.next().unwrap_or_default();
    if !first.is_ascii_lowercase()
        || !chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
    {
        return Err(format!("{what}: invalid resource kind '{kind}'"));
    }
    Ok(())
}

/// Checa a sintaxe de `PortSelector.parse`: vazio e tratado pelo chamador;
/// um simbolo de 1 char, `#tag` ou identifier de bloco. A existencia do bloco
/// no registro e' validada depois, no matching/definicao.
fn valid_selector_syntax(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    if text.encode_utf16().count() == 1 {
        return text != " ";
    }
    match text.strip_prefix('#') {
        Some(tag) => Identifier::parse(tag).is_ok(),
        None => Identifier::parse(text).is_ok(),
    }
}

// ---------------------------------------------------------------------------
// Helpers JSON (Codec do DFU sobre JsonOps)
// ---------------------------------------------------------------------------

fn read_object<'a>(value: &'a Value, what: &str) -> Result<&'a JsonObject, String> {
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(format!("{what}: expected object")),
    }
}

fn read_array<'a>(value: &'a Value, what: &str) -> Result<&'a Vec<Value>, String> {
    match value {
        Value::Array(list) => Ok(list),
        _ => Err(format!("{what}: expected list")),
    }
}

pub(crate) fn read_string(value: &Value, what: &str) -> Result<String, String> {
    match value {
        Value::String(text) => Ok(text.clone()),
        _ => Err(format!("{what}: expected string")),
    }
}

fn read_i32(value: &Value, what: &str) -> Result<i32, String> {
    match value {
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                return i32::try_from(int).map_err(|_| format!("{what}: int out of range"));
            }
            if let Some(uint) = number.as_u64() {
                return i32::try_from(uint).map_err(|_| format!("{what}: int out of range"));
            }
            Err(format!("{what}: expected int"))
        }
        _ => Err(format!("{what}: expected int")),
    }
}

fn read_i32_range(value: &Value, what: &str, min: i32, max: i32) -> Result<i32, String> {
    let parsed = read_i32(value, what)?;
    if parsed < min || parsed > max {
        return Err(format!(
            "{what}: value {parsed} outside range {min}..{max}"
        ));
    }
    Ok(parsed)
}

fn read_identifier(value: &Value, what: &str) -> Result<String, String> {
    let text = read_string(value, what)?;
    read_identifier_text(&text, what)
}

fn read_identifier_text(text: &str, what: &str) -> Result<String, String> {
    Identifier::parse(text)
        .map(|id| id.to_string())
        .map_err(|_| format!("{what}: Not a valid resource location: {text}"))
}

fn required_field<'a>(obj: &'a JsonObject, key: &str, what: &str) -> Result<&'a Value, String> {
    obj.get(key)
        .ok_or_else(|| format!("{what}: missing field '{key}'"))
}

fn opt_int_range(
    obj: &JsonObject,
    key: &str,
    what: &str,
    default: i32,
    min: i32,
    max: i32,
) -> Result<i32, String> {
    match obj.get(key) {
        None => Ok(default),
        Some(value) => read_i32_range(value, &format!("{what}.{key}"), min, max),
    }
}

pub(crate) fn opt_chance(obj: &JsonObject, what: &str) -> Result<f32, String> {
    let Some(value) = obj.get("chance") else {
        return Ok(1.0);
    };
    let chance = match value {
        Value::Number(number) => number
            .as_f64()
            .ok_or_else(|| format!("{what}.chance: expected number"))?,
        _ => return Err(format!("{what}.chance: expected number")),
    };
    if !chance.is_finite() || !(0.0..=1.0).contains(&chance) {
        return Err(format!("{what}.chance: chance must be between 0 and 1"));
    }
    Ok(chance as f32)
}

// ---------------------------------------------------------------------------
// Indice de receitas carregadas (equivalente ao filtro de
// `MultiblockDataReloader.reloadRecipes`/`pruneUnresolvedRecipes`)
// ---------------------------------------------------------------------------

/// Snapshot indexado das receitas do tipo [`RECIPE_TYPE`] cuja definicao esta
/// carregada agora. Receitas com definicao ausente ficam em `unresolved` (o
/// Horizon nao expoe API para remove-las do `RecipeManager`; ignorar no indice
/// e o equivalente possivel).
#[derive(Clone, Debug, Default)]
pub struct RecipeIndex {
    generation: u64,
    all: Vec<Arc<MultiblockRecipe>>,
    by_id: BTreeMap<String, Arc<MultiblockRecipe>>,
    by_definition: BTreeMap<String, Vec<Arc<MultiblockRecipe>>>,
    unresolved: Vec<String>,
}

impl RecipeIndex {
    /// Geracao de definicoes usada para filtrar este indice.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Receitas ativas na ordem dos arquivos do data pack.
    pub fn all(&self) -> &[Arc<MultiblockRecipe>] {
        &self.all
    }

    pub fn len(&self) -> usize {
        self.all.len()
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Receita ativa pelo id (`<namespace>:<path>`).
    pub fn get(&self, id: &str) -> Option<&Arc<MultiblockRecipe>> {
        self.by_id.get(id)
    }

    /// Receitas ativas ligadas a uma definicao, na ordem dos arquivos (equivale
    /// a filtrar `RecipeManager.recipeMap().byType(MULTIBLOCK_TYPE)` por
    /// `recipe.definition == definitionId`).
    pub fn for_definition_id(&self, definition_id: &str) -> &[Arc<MultiblockRecipe>] {
        self.by_definition
            .get(definition_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Receitas de processamento para o tipo da definicao: vazio quando a
    /// definicao nao e de receita (`!MultiblockType.isRecipe()`, como
    /// `MultiblockRecipeController.recipeType()` devolvendo null).
    pub fn for_definition_type(
        &self,
        definition_id: &str,
        mtype: MultiblockType,
    ) -> &[Arc<MultiblockRecipe>] {
        if !mtype.is_recipe() {
            return &[];
        }
        self.for_definition_id(definition_id)
    }

    /// Como [`Self::for_definition_type`], usando o tipo e o id da definicao.
    pub fn for_definition(&self, definition: &MultiblockDefinition) -> &[Arc<MultiblockRecipe>] {
        self.for_definition_type(&definition.id, definition.mtype)
    }

    /// Ids de receitas ignoradas por a definicao nao estar carregada.
    pub fn unresolved_ids(&self) -> &[String] {
        &self.unresolved
    }

    pub fn unresolved_count(&self) -> usize {
        self.unresolved.len()
    }
}

struct CachedRecipes {
    /// Receitas validas lidas do host (inclui as ainda sem definicao).
    parsed: Vec<Arc<MultiblockRecipe>>,
    index: Arc<RecipeIndex>,
}

thread_local! {
    static CACHE: RefCell<Option<CachedRecipes>> = const { RefCell::new(None) };
}

/// Filtra as receitas parseadas contra as definicoes carregadas. Separado para
/// permitir testes sem tocar no registro global de definicoes.
fn build_index_with(
    parsed: &[Arc<MultiblockRecipe>],
    generation: u64,
    is_loaded: impl Fn(&str) -> bool,
) -> RecipeIndex {
    let mut index = RecipeIndex {
        generation,
        ..RecipeIndex::default()
    };
    for recipe in parsed {
        if !is_loaded(&recipe.definition) {
            log::debug!(
                "Skipped multiblock recipe {} because definition {} is not loaded",
                recipe.id,
                recipe.definition
            );
            index.unresolved.push(recipe.id.clone());
            continue;
        }
        let recipe = Arc::clone(recipe);
        index.all.push(Arc::clone(&recipe));
        index
            .by_definition
            .entry(recipe.definition.clone())
            .or_default()
            .push(Arc::clone(&recipe));
        index.by_id.insert(recipe.id.clone(), recipe);
    }
    index
}

fn build_index(parsed: &[Arc<MultiblockRecipe>], generation: u64) -> RecipeIndex {
    build_index_with(parsed, generation, |definition_id| {
        registry::get(definition_id).is_some()
    })
}

/// Indice de teste com filtro de definicoes injetado (sem tocar no registro
/// global).
#[cfg(test)]
pub(crate) fn test_index(
    parsed: &[Arc<MultiblockRecipe>],
    generation: u64,
    is_loaded: impl Fn(&str) -> bool,
) -> RecipeIndex {
    build_index_with(parsed, generation, is_loaded)
}

/// Le e parseia as receitas do tipo no host; receitas invalidas sao logadas e
/// ignoradas (como em `MultiblockDataReloader.reloadRecipes`, que loga
/// `Failed to read multiblock recipe`).
fn load_parsed(host: &dyn Host) -> Vec<Arc<MultiblockRecipe>> {
    let recipes = host.recipes_of_type(RECIPE_TYPE);
    let mut parsed = Vec::with_capacity(recipes.len());
    for recipe in recipes.iter() {
        match parse_host_recipe(recipe) {
            Ok(recipe) => parsed.push(Arc::new(recipe)),
            Err(error) => log::error!(
                "Failed to read multiblock recipe {}: {}",
                recipe.id,
                error
            ),
        }
    }
    parsed
}

/// Indice atual, carregando do host na primeira vez ou quando o cache foi
/// limpo, e refiltrando quando a geracao de definicoes mudou.
fn cached_index(host: &dyn Host) -> Arc<RecipeIndex> {
    let generation = registry::generation();
    CACHE.with(|cell| {
        let mut cell = cell.borrow_mut();
        if let Some(cached) = cell.as_mut() {
            if cached.index.generation() == generation {
                return Arc::clone(&cached.index);
            }
            let next = Arc::new(build_index(&cached.parsed, generation));
            cached.index = Arc::clone(&next);
            return next;
        }
        let parsed = load_parsed(host);
        let index = Arc::new(build_index(&parsed, generation));
        *cell = Some(CachedRecipes {
            parsed,
            index: Arc::clone(&index),
        });
        index
    })
}

/// Limpa o cache do indice e o de ingredientes resolvidos. Chamado no reload
/// das definicoes/receitas, em `tags_updated` e na publicacao de definicoes.
pub fn clear_cache() {
    CACHE.with(|cell| *cell.borrow_mut() = None);
    clear_ingredient_cache();
}

#[cfg(test)]
pub(crate) fn seed_cache_for_test() {
    CACHE.with(|cell| {
        *cell.borrow_mut() = Some(CachedRecipes {
            parsed: Vec::new(),
            index: Arc::new(RecipeIndex::default()),
        });
    });
}

/// Semeia o cache de receitas com receitas parseadas (testes de integracao do
/// `tick_server` que precisam do `HostTickRecipes` sem backend de receitas no
/// `FakeHost`). O filtro de definicoes carregadas e' relaxado (`|_| true`):
/// o teste controla o registro global via `with_structure_definitions`.
#[cfg(test)]
pub(crate) fn seed_cache_for_test_with(parsed: Vec<Arc<MultiblockRecipe>>) {
    CACHE.with(|cell| {
        let index = build_index_with(&parsed, registry::generation(), |_| true);
        *cell.borrow_mut() = Some(CachedRecipes {
            parsed,
            index: Arc::new(index),
        });
    });
}

#[cfg(test)]
pub(crate) fn cache_is_loaded_for_test() -> bool {
    CACHE.with(|cell| cell.borrow().is_some())
}

/// `recipes_received` do cliente (NeoForge: `RecipesReceivedEvent`): o
/// servidor mandou receitas (ou avisou, com lista vazia, que parou de mandar
/// e a janela voltou para as proprias). O cache so precisa ser refeito quando
/// o tipo `multiblock` esta na lista ou a lista esta vazia.
pub fn recipes_received_invalidates(recipe_types: &[String]) -> bool {
    recipe_types.is_empty() || recipe_types.iter().any(|kind| kind == RECIPE_TYPE)
}

/// Forca uma nova leitura das receitas do host e devolve o indice atualizado.
pub fn refresh(host: &dyn Host) -> Arc<RecipeIndex> {
    clear_cache();
    cached_index(host)
}

/// Indice atual das receitas do tipo (carrega sob demanda do host).
pub fn index(host: &dyn Host) -> Arc<RecipeIndex> {
    cached_index(host)
}

/// Todas as receitas ativas (definicoes carregadas), na ordem dos arquivos.
pub fn all(host: &dyn Host) -> Vec<Arc<MultiblockRecipe>> {
    cached_index(host).all().to_vec()
}

/// Receita ativa pelo id.
pub fn get(host: &dyn Host, id: &str) -> Option<Arc<MultiblockRecipe>> {
    cached_index(host).by_id.get(id).cloned()
}

/// Receitas ativas de uma definicao (ver [`RecipeIndex::for_definition`]).
pub fn for_definition(
    host: &dyn Host,
    definition: &MultiblockDefinition,
) -> Vec<Arc<MultiblockRecipe>> {
    cached_index(host).for_definition(definition).to_vec()
}

/// Receitas ativas de uma definicao pelo id, sem checar o tipo.
pub fn for_definition_id(host: &dyn Host, definition_id: &str) -> Vec<Arc<MultiblockRecipe>> {
    cached_index(host).for_definition_id(definition_id).to_vec()
}

/// `MultiblockDataReloader.pruneUnresolvedRecipes`: no Java remove do
/// `RecipeManager` as receitas do tipo cuja definicao nao esta carregada. No
/// Horizon as receitas vivem no data pack do motor e nao ha API para
/// reescrever o `RecipeManager`; o indice e' relido do host e as receitas sem
/// definicao ficam fora dele. Devolve quantas foram filtradas.
pub fn prune_unresolved_recipes(host: &dyn ServerHost) -> usize {
    let index = refresh(host);
    let removed = index.unresolved_count();
    if removed > 0 {
        log::debug!(
            "Removed {} multiblock recipes without a loaded definition",
            removed
        );
    }
    removed
}

// ---------------------------------------------------------------------------
// Matching de insumos (MultiblockRecipe.java / MultiblockRecipeInput.java)
// ---------------------------------------------------------------------------

/// Entrada de receita (`MultiblockRecipeInput`): pilhas de itens (slots),
/// tanques de fluido e recursos de addon. `None` representa a pilha vazia do
/// Java (`ItemStack.EMPTY`/`FluidStack.EMPTY`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MultiblockRecipeInput {
    pub items: Vec<Option<ItemStack>>,
    pub fluids: Vec<Option<FluidStack>>,
    pub resources: Vec<StoredResource>,
}

impl MultiblockRecipeInput {
    pub fn new(
        items: Vec<Option<ItemStack>>,
        fluids: Vec<Option<FluidStack>>,
        resources: Vec<StoredResource>,
    ) -> Self {
        Self {
            items,
            fluids,
            resources,
        }
    }

    /// `MultiblockRecipeInput(items, fluids)` do Java (sem recursos).
    pub fn with_items_and_fluids(
        items: Vec<Option<ItemStack>>,
        fluids: Vec<Option<FluidStack>>,
    ) -> Self {
        Self {
            items,
            fluids,
            resources: Vec::new(),
        }
    }

    /// `MultiblockRecipeInput.isEmpty`: nenhum item ou fluido nao vazio e
    /// nenhum recurso com `amount > 0` e `id` nao vazio.
    pub fn is_empty(&self) -> bool {
        let items_empty = self.items.iter().all(Option::is_none);
        let fluids_empty = self
            .fluids
            .iter()
            .all(|fluid| fluid.as_ref().is_none_or(fluid_stack_is_empty));
        let resources_empty = self
            .resources
            .iter()
            .all(|resource| resource.amount <= 0 || resource.id.is_empty());
        items_empty && fluids_empty && resources_empty
    }
}

fn fluid_stack_is_empty(stack: &FluidStack) -> bool {
    stack.amount == 0 || stack.key().is_none()
}

/// Alocacao de itens (`MultiblockRecipe.ItemAllocation`): `count` itens do
/// slot `slot` (slot nao negativo, `count >= 1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemAllocation {
    pub slot: usize,
    pub count: i32,
}

impl ItemAllocation {
    pub fn new(slot: usize, count: i32) -> Option<Self> {
        (count >= 1).then_some(Self { slot, count })
    }
}

/// Alocacao de recurso de addon (`MultiblockRecipe.ResourceAllocation`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceAllocation {
    pub kind: String,
    pub tank: String,
    pub id: String,
    pub amount: i32,
}

impl ResourceAllocation {
    pub fn new(
        kind: impl Into<String>,
        tank: impl Into<String>,
        id: impl Into<String>,
        amount: i32,
    ) -> Option<Self> {
        (amount >= 1).then(|| Self {
            kind: kind.into(),
            tank: tank.into(),
            id: id.into(),
            amount,
        })
    }
}

/// Ingrediente de item resolvido no load/reload atual. Itens e tags viram a
/// lista exata de chaves; ingredientes compostos/custom ficam com o
/// `Ingredient` do host (`Ingredient::test`, como `Ingredient.test` no Java).
/// `Missing` nunca casa (id/tag/JSON ausente ou invalido no host).
#[derive(Clone, Debug, PartialEq)]
pub enum ResolvedItemIngredient {
    Keys(Arc<[ItemKey]>),
    Predicate(Ingredient),
    Missing,
}

impl ResolvedItemIngredient {
    pub fn is_missing(&self) -> bool {
        matches!(self, Self::Missing)
    }

    /// `Ingredient.test(stack)`: `Keys` compara a chave do item; `Predicate`
    /// consulta o host (`Ingredient::test`).
    pub fn test(&self, host: &dyn Host, stack: &ItemStack) -> bool {
        match self {
            Self::Keys(keys) => keys.contains(&stack.item()),
            Self::Predicate(ingredient) => ingredient.test(host, stack),
            Self::Missing => false,
        }
    }
}

/// Ingrediente de fluido resolvido: as chaves aceitas (o `amount` continua no
/// `FluidIngredient` da receita, como no `SizedFluidIngredient` do Java).
#[derive(Clone, Debug, PartialEq)]
pub enum ResolvedFluidIngredient {
    Keys(Vec<FluidKey>),
    Missing,
}

impl ResolvedFluidIngredient {
    pub fn is_missing(&self) -> bool {
        matches!(self, Self::Missing)
    }

    /// `FluidIngredient.test(stack)`.
    pub fn test(&self, stack: &FluidStack) -> bool {
        match self {
            Self::Keys(keys) => stack.key().is_some_and(|key| keys.contains(&key)),
            Self::Missing => false,
        }
    }
}

/// Ingredientes resolvidos de uma receita, alinhados aos `item_inputs()` e
/// `fluid_inputs()` na ordem da receita.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolvedIngredients {
    pub item: Vec<ResolvedItemIngredient>,
    pub fluid: Vec<ResolvedFluidIngredient>,
}

impl ResolvedIngredients {
    pub fn is_empty(&self) -> bool {
        self.item.is_empty() && self.fluid.is_empty()
    }

    pub fn items(&self) -> &[ResolvedItemIngredient] {
        &self.item
    }

    pub fn fluids(&self) -> &[ResolvedFluidIngredient] {
        &self.fluid
    }
}

/// Ponto de resolucao dos ingredientes da receita. O host do jogo usa
/// [`HostIngredientResolver`] (parser de receita do proprio motor, o mesmo do
/// codec de `Ingredient`/`FluidIngredient`); testes podem injetar outro
/// resolvedor sem `RecipesHost`.
pub trait IngredientResolver {
    fn resolve_item(&self, spec: &ItemIngredientSpec) -> ResolvedItemIngredient;
    fn resolve_fluid(&self, spec: &FluidIngredientSpec) -> ResolvedFluidIngredient;
}

/// Resolvedor de producao: usa `Host::recipe_ingredient` e
/// `Host::recipe_fluid_ingredient` e `Ingredient::item_keys` para obter a
/// lista exata de itens; ingredientes nao enumeraveis (components/custom)
/// ficam como `Predicate(Ingredient)`.
pub struct HostIngredientResolver<'a> {
    host: &'a dyn Host,
}

impl<'a> HostIngredientResolver<'a> {
    pub fn new(host: &'a dyn Host) -> Self {
        Self { host }
    }
}

fn item_spec_json(spec: &ItemIngredientSpec) -> Value {
    match spec {
        ItemIngredientSpec::Item(id) => Value::String(id.clone()),
        ItemIngredientSpec::Tag(tag) => Value::String(format!("#{tag}")),
        ItemIngredientSpec::Raw(value) => value.clone(),
    }
}

fn fluid_spec_json(spec: &FluidIngredientSpec) -> Value {
    match spec {
        FluidIngredientSpec::Id(id) => Value::String(id.clone()),
        FluidIngredientSpec::Tag(tag) => Value::String(format!("#{tag}")),
        FluidIngredientSpec::Raw(value) => value.clone(),
    }
}

impl IngredientResolver for HostIngredientResolver<'_> {
    fn resolve_item(&self, spec: &ItemIngredientSpec) -> ResolvedItemIngredient {
        let value = item_spec_json(spec);
        let Ok(json) = mod_api::serde_json::to_string(&value) else {
            return ResolvedItemIngredient::Missing;
        };
        match self.host.recipe_ingredient(&json) {
            Ok(Some(ingredient)) => match ingredient.item_keys(self.host) {
                Ok(keys) => ResolvedItemIngredient::Keys(keys),
                Err(_) => ResolvedItemIngredient::Predicate(ingredient),
            },
            Ok(None) => ResolvedItemIngredient::Missing,
            Err(error) => {
                log::debug!("Failed to resolve multiblock item ingredient {json}: {error:?}");
                ResolvedItemIngredient::Missing
            }
        }
    }

    fn resolve_fluid(&self, spec: &FluidIngredientSpec) -> ResolvedFluidIngredient {
        let value = fluid_spec_json(spec);
        let Ok(json) = mod_api::serde_json::to_string(&value) else {
            return ResolvedFluidIngredient::Missing;
        };
        match self.host.recipe_fluid_ingredient(&json) {
            Ok(Some(ingredient)) => ResolvedFluidIngredient::Keys(ingredient.fluids().to_vec()),
            Ok(None) => ResolvedFluidIngredient::Missing,
            Err(error) => {
                log::debug!("Failed to resolve multiblock fluid ingredient {json}: {error:?}");
                ResolvedFluidIngredient::Missing
            }
        }
    }
}

thread_local! {
    /// Ingredientes resolvidos por id de receita no load atual. Limpo junto
    /// com o indice (reload/definicoes) e em `tags_updated`.
    static INGREDIENT_CACHE: RefCell<BTreeMap<String, ResolvedIngredients>> =
        const { RefCell::new(BTreeMap::new()) };
}

/// Limpa so o cache de ingredientes resolvidos.
pub fn clear_ingredient_cache() {
    INGREDIENT_CACHE.with(|cell| cell.borrow_mut().clear());
}

impl MultiblockRecipe {
    /// Resolve itens/fluidos com o resolvedor dado.
    pub fn resolve_ingredients_with(
        &self,
        resolver: &dyn IngredientResolver,
    ) -> ResolvedIngredients {
        let item = self
            .item_inputs()
            .map(|input| resolver.resolve_item(&input.ingredient))
            .collect();
        let fluid = self
            .fluid_inputs()
            .map(|input| resolver.resolve_fluid(&input.ingredient))
            .collect();
        ResolvedIngredients { item, fluid }
    }

    /// Resolve com o resolvedor de producao e guarda no cache por id da
    /// receita (limpo em `clear_cache`/`clear_ingredient_cache`).
    pub fn resolve_ingredients(&self, host: &dyn Host) -> ResolvedIngredients {
        INGREDIENT_CACHE.with(|cell| {
            let cached = cell.borrow().get(&self.id).cloned();
            if let Some(cached) = cached {
                return cached;
            }
            let resolver = HostIngredientResolver::new(host);
            let resolved = self.resolve_ingredients_with(&resolver);
            cell.borrow_mut().insert(self.id.clone(), resolved.clone());
            resolved
        })
    }

    /// `MultiblockRecipe.findItemInputs(items, efficiency)` sobre
    /// ingredientes ja resolvidos.
    pub fn find_item_inputs_resolved(
        &self,
        resolved: &ResolvedIngredients,
        host: &dyn Host,
        items: &[Option<ItemStack>],
        efficiency: UpgradeBonus,
    ) -> Option<Vec<ItemAllocation>> {
        let item_inputs: Vec<&ItemIngredient> = self.item_inputs().collect();
        if resolved.item.len() != item_inputs.len() {
            return None;
        }
        let mut remaining: Vec<i32> = items
            .iter()
            .map(|stack| {
                stack
                    .as_ref()
                    .map_or(0, |stack| i32::try_from(stack.count()).unwrap_or(i32::MAX))
            })
            .collect();
        let mut allocations = Vec::new();
        if Self::find_item_inputs_at(
            &item_inputs,
            &resolved.item,
            host,
            items,
            0,
            &mut remaining,
            &mut allocations,
            efficiency,
        ) {
            Some(allocations)
        } else {
            None
        }
    }

    /// `MultiblockRecipe.findItemInputs(items, efficiency)` usando o cache de
    /// ingredientes resolvidos do host.
    pub fn find_item_inputs(
        &self,
        host: &dyn Host,
        items: &[Option<ItemStack>],
        efficiency: UpgradeBonus,
    ) -> Option<Vec<ItemAllocation>> {
        let resolved = self.resolve_ingredients(host);
        self.find_item_inputs_resolved(&resolved, host, items, efficiency)
    }

    #[allow(clippy::too_many_arguments)]
    fn find_item_inputs_at(
        item_inputs: &[&ItemIngredient],
        resolved: &[ResolvedItemIngredient],
        host: &dyn Host,
        items: &[Option<ItemStack>],
        input_index: usize,
        remaining: &mut [i32],
        allocations: &mut Vec<ItemAllocation>,
        efficiency: UpgradeBonus,
    ) -> bool {
        if input_index >= item_inputs.len() {
            return true;
        }
        let needed = upgrade_math::scaled_input(item_inputs[input_index].count, efficiency);
        Self::find_item_input_count(
            item_inputs,
            resolved,
            host,
            items,
            input_index,
            needed,
            0,
            remaining,
            allocations,
            efficiency,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn find_item_input_count(
        item_inputs: &[&ItemIngredient],
        resolved: &[ResolvedItemIngredient],
        host: &dyn Host,
        items: &[Option<ItemStack>],
        input_index: usize,
        needed: i32,
        start_slot: usize,
        remaining: &mut [i32],
        allocations: &mut Vec<ItemAllocation>,
        efficiency: UpgradeBonus,
    ) -> bool {
        if needed <= 0 {
            return Self::find_item_inputs_at(
                item_inputs,
                resolved,
                host,
                items,
                input_index + 1,
                remaining,
                allocations,
                efficiency,
            );
        }
        let Some(ingredient) = resolved.get(input_index) else {
            return false;
        };
        for slot in start_slot..items.len() {
            let available = remaining[slot];
            let Some(stack) = items[slot].as_ref() else {
                continue;
            };
            if available <= 0 || !ingredient.test(host, stack) {
                continue;
            }
            let max = available.min(needed);
            for amount in (1..=max).rev() {
                remaining[slot] -= amount;
                allocations.push(ItemAllocation { slot, count: amount });
                if Self::find_item_input_count(
                    item_inputs,
                    resolved,
                    host,
                    items,
                    input_index,
                    needed - amount,
                    slot + 1,
                    remaining,
                    allocations,
                    efficiency,
                ) {
                    return true;
                }
                allocations.pop();
                remaining[slot] += amount;
            }
        }
        false
    }

    /// `MultiblockRecipe.matchFluidTanks(fluids, efficiency)` sobre
    /// ingredientes ja resolvidos. Devolve um tanque por input de fluido, na
    /// ordem da receita; `-1` em todos quando nao ha alocacao.
    pub fn match_fluid_tanks_resolved(
        &self,
        resolved: &ResolvedIngredients,
        fluids: &[Option<FluidStack>],
        efficiency: UpgradeBonus,
    ) -> Vec<i32> {
        let fluid_inputs: Vec<&FluidIngredient> = self.fluid_inputs().collect();
        let mut matched_tanks = vec![-1i32; fluid_inputs.len()];
        if resolved.fluid.len() != fluid_inputs.len() {
            return matched_tanks;
        }
        let mut remaining: Vec<i32> = fluids
            .iter()
            .map(|stack| {
                stack.as_ref().map_or(0, |stack| {
                    if fluid_stack_is_empty(stack) {
                        0
                    } else {
                        i32::try_from(stack.amount).unwrap_or(i32::MAX)
                    }
                })
            })
            .collect();
        if Self::match_fluid_tanks_at(
            &fluid_inputs,
            &resolved.fluid,
            fluids,
            0,
            &mut remaining,
            &mut matched_tanks,
            efficiency,
        ) {
            return matched_tanks;
        }
        matched_tanks.fill(-1);
        matched_tanks
    }

    /// `MultiblockRecipe.matchFluidTanks(fluids, efficiency)` usando o cache
    /// de ingredientes resolvidos do host.
    pub fn match_fluid_tanks(
        &self,
        host: &dyn Host,
        fluids: &[Option<FluidStack>],
        efficiency: UpgradeBonus,
    ) -> Vec<i32> {
        let resolved = self.resolve_ingredients(host);
        self.match_fluid_tanks_resolved(&resolved, fluids, efficiency)
    }

    #[allow(clippy::too_many_arguments)]
    fn match_fluid_tanks_at(
        fluid_inputs: &[&FluidIngredient],
        resolved: &[ResolvedFluidIngredient],
        fluids: &[Option<FluidStack>],
        input_index: usize,
        remaining: &mut [i32],
        matched_tanks: &mut [i32],
        efficiency: UpgradeBonus,
    ) -> bool {
        if input_index >= fluid_inputs.len() {
            return true;
        }
        let Some(ingredient) = resolved.get(input_index) else {
            return false;
        };
        let raw_amount = fluid_inputs[input_index].amount;
        let needed = upgrade_math::scaled_input(raw_amount, efficiency);
        for tank in 0..fluids.len() {
            let Some(stack) = fluids[tank].as_ref() else {
                continue;
            };
            if remaining[tank] < needed
                || fluid_stack_is_empty(stack)
                || !ingredient.test(stack)
                || i64::from(stack.amount) < i64::from(raw_amount)
            {
                continue;
            }
            remaining[tank] -= needed;
            matched_tanks[input_index] = tank as i32;
            if Self::match_fluid_tanks_at(
                fluid_inputs,
                resolved,
                fluids,
                input_index + 1,
                remaining,
                matched_tanks,
                efficiency,
            ) {
                return true;
            }
            remaining[tank] += needed;
            matched_tanks[input_index] = -1;
        }
        false
    }

    /// `MultiblockRecipe.findResourceInputs(available, efficiency)`: alocacao
    /// gulosa (sem backtracking), na ordem dos inputs da receita e das pilhas
    /// disponiveis. `None` quando falta algum recurso.
    pub fn find_resource_inputs(
        &self,
        available: &[StoredResource],
        efficiency: UpgradeBonus,
    ) -> Option<Vec<ResourceAllocation>> {
        let required: Vec<&ResourceIngredient> = self.resource_inputs().collect();
        if required.is_empty() {
            return Some(Vec::new());
        }
        let mut stacks: Vec<&StoredResource> = Vec::new();
        let mut remaining: Vec<i64> = Vec::new();
        for stack in available {
            if stack.amount <= 0 || stack.id.is_empty() {
                continue;
            }
            stacks.push(stack);
            remaining.push(stack.amount);
        }
        let mut allocations = Vec::new();
        for input in required {
            let mut needed = i64::from(upgrade_math::scaled_input(input.amount, efficiency));
            for index in 0..stacks.len() {
                if needed <= 0 {
                    break;
                }
                let stack = stacks[index];
                if stack.kind != input.kind || stack.id != input.id {
                    continue;
                }
                let available_amount = remaining[index];
                if available_amount <= 0 {
                    continue;
                }
                let moved = needed.min(available_amount) as i32;
                remaining[index] = available_amount - i64::from(moved);
                allocations.push(ResourceAllocation {
                    kind: input.kind.clone(),
                    tank: stack.tank.clone(),
                    id: stack.id.clone(),
                    amount: moved,
                });
                needed -= i64::from(moved);
            }
            if needed > 0 {
                return None;
            }
        }
        Some(allocations)
    }

    /// `MultiblockRecipe.matches(input, level, efficiency)` sobre
    /// ingredientes ja resolvidos (`client_side` = `level.isClientSide()`).
    pub fn matches_resolved(
        &self,
        resolved: &ResolvedIngredients,
        host: &dyn Host,
        input: &MultiblockRecipeInput,
        dimension: &str,
        client_side: bool,
        efficiency: UpgradeBonus,
    ) -> bool {
        if client_side || self.inputs.is_empty() || !self.matches_dimension(dimension) {
            return false;
        }
        if self
            .find_item_inputs_resolved(resolved, host, &input.items, efficiency)
            .is_none()
        {
            return false;
        }
        let fluid_tanks = self.match_fluid_tanks_resolved(resolved, &input.fluids, efficiency);
        if fluid_tanks.iter().any(|&tank| tank < 0) {
            return false;
        }
        self.find_resource_inputs(&input.resources, efficiency)
            .is_some()
    }

    /// `MultiblockRecipe.matches(input, level, efficiency)`. Resolve os
    /// ingredientes pelo cache do host.
    pub fn matches(
        &self,
        host: &dyn Host,
        input: &MultiblockRecipeInput,
        dimension: &str,
        client_side: bool,
        efficiency: UpgradeBonus,
    ) -> bool {
        let resolved = self.resolve_ingredients(host);
        self.matches_resolved(&resolved, host, input, dimension, client_side, efficiency)
    }

    /// `MultiblockRecipeController.hasEnergyStorageFor`.
    pub fn has_energy_storage_for(&self, has_energy_storage: bool) -> bool {
        self.energy() <= 0 || has_energy_storage
    }

    /// `MultiblockRecipeController.hasStorageFor`: energia (quando a receita
    /// pede) e armazenamento para o kind de cada input e saida de recurso.
    pub fn has_storage_for(
        &self,
        has_energy_storage: bool,
        has_resource_storage: impl Fn(&str) -> bool,
    ) -> bool {
        if !self.has_energy_storage_for(has_energy_storage) {
            return false;
        }
        self.resource_inputs()
            .all(|input| has_resource_storage(&input.kind))
            && self
                .resource_outputs()
                .all(|output| has_resource_storage(&output.kind))
    }

    /// `MultiblockRecipeController.requiresSpaceToStart`: alguma saida de
    /// recurso cujo armazenamento existe e responde `requiresSpaceToStart`.
    /// O callback devolve `None` quando nao ha armazenamento para o kind.
    pub fn requires_space_to_start(
        &self,
        storage_requires_space: impl Fn(&str) -> Option<bool>,
    ) -> bool {
        self.resource_outputs()
            .any(|output| storage_requires_space(&output.kind) == Some(true))
    }

    /// `MultiblockRecipe.isSpecial`: receita sem ingredientes de item.
    pub fn is_special(&self) -> bool {
        self.item_inputs().next().is_none()
    }
}

impl EntityTypeSelector {
    /// `EntityTypeSelector.matches`: `Direct` compara o id exato; `Tag`
    /// consulta a pertinencia do tipo na tag via `in_tag(entity_type, tag)`.
    pub fn matches(&self, entity_type: &str, in_tag: impl Fn(&str, &str) -> bool) -> bool {
        match self {
            Self::Direct(id) => id == entity_type,
            Self::Tag(tag) => in_tag(entity_type, tag),
        }
    }

    /// `EntityTypeSelector.resolve`: `Direct` devolve o proprio tipo; `Tag`
    /// devolve os membros da tag (vazio quando ausente).
    pub fn resolve_types(&self, tag_members: impl FnOnce(&str) -> Vec<String>) -> Vec<String> {
        match self {
            Self::Direct(id) => vec![id.clone()],
            Self::Tag(tag) => tag_members(tag),
        }
    }
}

/// Laco de `MultiblockRecipeController.findEntityInputs` independente de
/// mundo: para cada input de entidade (na ordem da receita), pede a
/// `area_candidates` os candidatos da area daquele input (`None` quando a
/// area nao pode ser resolvida, como spawn invalido ou estrutura nao
/// formada) e escolhe `count` entidades vivas, ainda nao usadas e que casem
/// com o seletor, na ordem devolvida. `T` e a identidade da entidade (ex.:
/// `EntityRef`); `is_alive` e `matches` sao injetados. Devolve `None` quando
/// falta alguma entidade ou a area falha; receita sem inputs de entidade
/// devolve `Some(vec![])` sem chamar os callbacks.
pub fn find_entity_inputs<T, C, A, M>(
    recipe: &MultiblockRecipe,
    mut area_candidates: C,
    mut is_alive: A,
    mut matches: M,
) -> Option<Vec<T>>
where
    T: Clone + Eq + std::hash::Hash,
    C: FnMut(&EntityIngredient) -> Option<Vec<T>>,
    A: FnMut(&T) -> bool,
    M: FnMut(&EntityTypeSelector, &T) -> bool,
{
    let required: Vec<&EntityIngredient> = recipe.entity_inputs().collect();
    if required.is_empty() {
        return Some(Vec::new());
    }
    let mut used: HashSet<T> = HashSet::new();
    let mut matched = Vec::new();
    for input in required {
        let candidates = area_candidates(input)?;
        for _ in 0..input.count {
            let found = candidates
                .iter()
                .find(|candidate| {
                    is_alive(candidate)
                        && !used.contains(*candidate)
                        && matches(&input.selector, candidate)
                })
                .cloned();
            let Some(found) = found else {
                return None;
            };
            used.insert(found.clone());
            matched.push(found);
        }
    }
    Some(matched)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::prelude::{BlockStatesHost, ItemsHost};
    use mod_api::serde_json::json;
    use mod_api::testing::FakeHost;

    fn parse(text: &str) -> MultiblockRecipe {
        parse_recipe_json("infinity_nexus_multiblock:test", text).expect("valid recipe")
    }

    #[test]
    fn parses_all_typed_inputs_and_outputs() {
        let recipe = parse(
            r##"{
              "type": "infinity_nexus_multiblock:multiblock",
              "definition": "infinity_nexus_multiblock:fabrica_de_voxel_cube",
              "time": 100,
              "dimensions": ["minecraft:overworld", "minecraft:the_nether"],
              "inputs": [
                {"type": "item", "ingredient": "minecraft:dirt", "count": 12},
                {"type": "item", "ingredient": "#c:raw_materials/copper"},
                {"type": "fluid", "ingredient": "minecraft:water", "amount": 20},
                {"type": "entity", "id": "minecraft:pig", "spawn": "S", "count": 2},
                {"type": "entity", "tag": "#minecraft:skeletons"},
                {"type": "energy", "amount": 350},
                {"type": "chemical", "id": "mekanism:hydrogen", "amount": 1000}
              ],
              "outputs": [
                {
                  "type": "item", "id": "minecraft:gold_ingot", "count": 2,
                  "components": {"minecraft:custom_name": "Ouro"}, "chance": 0.5
                },
                {
                  "type": "fluid", "id": "minecraft:water", "amount": 500,
                  "components": {"minecraft:custom_name": "Agua"}, "chance": 0.25
                },
                {"type": "entity", "id": "minecraft:cow", "spawn": "S", "count": 3, "chance": 0.75},
                {"type": "energy", "amount": 500, "chance": 1.0},
                {
                  "type": "chemical", "id": "mekanism:oxygen", "amount": 500,
                  "tank": " output ", "chance": 0.1
                }
              ]
            }"##,
        );
        assert_eq!(recipe.id, "infinity_nexus_multiblock:test");
        assert_eq!(
            recipe.definition,
            "infinity_nexus_multiblock:fabrica_de_voxel_cube"
        );
        assert_eq!(recipe.time, 100);
        assert_eq!(
            recipe.dimensions,
            vec![
                "minecraft:overworld".to_string(),
                "minecraft:the_nether".to_string()
            ]
        );
        assert!(recipe.matches_dimension("minecraft:the_nether"));
        assert!(!recipe.matches_dimension("minecraft:the_end"));

        assert_eq!(recipe.inputs.len(), 7);
        assert_eq!(
            recipe.inputs[0],
            RecipeIngredient::Item(ItemIngredient {
                ingredient: ItemIngredientSpec::Item("minecraft:dirt".into()),
                count: 12,
            })
        );
        assert_eq!(
            recipe.inputs[1],
            RecipeIngredient::Item(ItemIngredient {
                ingredient: ItemIngredientSpec::Tag("c:raw_materials/copper".into()),
                count: 1,
            })
        );
        assert_eq!(
            recipe.inputs[2],
            RecipeIngredient::Fluid(FluidIngredient {
                ingredient: FluidIngredientSpec::Id("minecraft:water".into()),
                amount: 20,
            })
        );
        assert_eq!(
            recipe.inputs[3],
            RecipeIngredient::Entity(EntityIngredient {
                selector: EntityTypeSelector::Direct("minecraft:pig".into()),
                spawn: "S".into(),
                count: 2,
            })
        );
        assert_eq!(
            recipe.inputs[4],
            RecipeIngredient::Entity(EntityIngredient {
                selector: EntityTypeSelector::Tag("minecraft:skeletons".into()),
                spawn: String::new(),
                count: 1,
            })
        );
        assert_eq!(recipe.inputs[5], RecipeIngredient::Energy(350));
        assert_eq!(
            recipe.inputs[6],
            RecipeIngredient::Resource(ResourceIngredient {
                kind: "chemical".into(),
                id: "mekanism:hydrogen".into(),
                amount: 1000,
            })
        );
        assert_eq!(recipe.energy(), 350);
        assert_eq!(recipe.item_inputs().count(), 2);
        assert_eq!(recipe.fluid_inputs().count(), 1);
        assert_eq!(recipe.entity_inputs().count(), 2);
        assert_eq!(recipe.resource_inputs().count(), 1);

        assert_eq!(recipe.outputs.len(), 5);
        let output_item = match &recipe.outputs[0] {
            RecipeOutput::Item(item) => item,
            other => panic!("expected item output, got {other:?}"),
        };
        assert_eq!(output_item.id, "minecraft:gold_ingot");
        assert_eq!(output_item.count, 2);
        assert_eq!(
            output_item.components,
            Some(json!({"minecraft:custom_name": "Ouro"}))
        );
        assert_eq!(output_item.chance, 0.5);

        let output_fluid = match &recipe.outputs[1] {
            RecipeOutput::Fluid(fluid) => fluid,
            other => panic!("expected fluid output, got {other:?}"),
        };
        assert_eq!(output_fluid.id, "minecraft:water");
        assert_eq!(output_fluid.amount, 500);
        assert_eq!(
            output_fluid.components,
            Some(json!({"minecraft:custom_name": "Agua"}))
        );
        assert_eq!(output_fluid.chance, 0.25);

        assert_eq!(
            recipe.outputs[2],
            RecipeOutput::Entity(EntityOutput {
                selector: EntityTypeSelector::Direct("minecraft:cow".into()),
                spawn: "S".into(),
                count: 3,
                chance: 0.75,
            })
        );
        assert_eq!(
            recipe.outputs[3],
            RecipeOutput::Energy(EnergyOutput {
                amount: 500,
                chance: 1.0,
            })
        );
        assert_eq!(
            recipe.outputs[4],
            RecipeOutput::Resource(ResourceOutput {
                kind: "chemical".into(),
                id: "mekanism:oxygen".into(),
                amount: 500,
                tank: "output".into(),
                chance: 0.1,
            })
        );
        assert_eq!(recipe.resource_outputs().count(), 1);
        assert_eq!(recipe.outputs[4].chance(), 0.1);
        assert_eq!(recipe.outputs[4].type_id(), "chemical");
    }

    #[test]
    fn parses_defaults_and_raw_ingredients() {
        let recipe = parse(
            r##"{
              "definition": "infinity_nexus_multiblock:obsidian_furnace",
              "inputs": [
                {
                  "type": "item",
                  "ingredient": {
                    "neoforge:ingredient_type": "neoforge:components",
                    "items": "minecraft:diamond_sword",
                    "components": {"minecraft:damage": 10}
                  }
                },
                {"type": "fluid", "ingredient": "#c:water", "amount": 1}
              ],
              "outputs": [{"type": "item", "id": "minecraft:copper_ingot"}]
            }"##,
        );
        assert_eq!(recipe.time, 100);
        assert!(recipe.dimensions.is_empty());
        assert!(recipe.matches_dimension("anything:anywhere"));
        assert_eq!(recipe.energy(), 0);

        match &recipe.inputs[0] {
            RecipeIngredient::Item(item) => {
                assert_eq!(item.count, 1);
                assert!(matches!(item.ingredient, ItemIngredientSpec::Raw(_)));
            }
            other => panic!("expected item, got {other:?}"),
        }
        assert_eq!(
            recipe.inputs[1],
            RecipeIngredient::Fluid(FluidIngredient {
                ingredient: FluidIngredientSpec::Tag("c:water".into()),
                amount: 1,
            })
        );
        assert_eq!(
            recipe.outputs[0],
            RecipeOutput::Item(ItemOutput {
                id: "minecraft:copper_ingot".into(),
                count: 1,
                components: None,
                chance: 1.0,
                copy_input_components: false,
            })
        );
    }

    #[test]
    fn item_output_copy_input_components_parses_and_validates() {
        // Ausente -> false (padrao do codec).
        let default = parse(
            r#"{
              "definition": "a:b",
              "inputs": [{"type": "item", "ingredient": "minecraft:dirt"}],
              "outputs": [{"type": "item", "id": "minecraft:stone"}]
            }"#,
        );
        match &default.outputs[0] {
            RecipeOutput::Item(item) => assert!(!item.copy_input_components),
            other => panic!("expected item output, got {other:?}"),
        }

        // true/false explicitos.
        let enabled = parse(
            r#"{
              "definition": "a:b",
              "inputs": [{"type": "item", "ingredient": "minecraft:dirt"}],
              "outputs": [{"type": "item", "id": "minecraft:stone", "copy_input_components": true}]
            }"#,
        );
        match &enabled.outputs[0] {
            RecipeOutput::Item(item) => assert!(item.copy_input_components),
            other => panic!("expected item output, got {other:?}"),
        }
        let disabled = parse(
            r#"{
              "definition": "a:b",
              "inputs": [{"type": "item", "ingredient": "minecraft:dirt"}],
              "outputs": [{"type": "item", "id": "minecraft:stone", "copy_input_components": false}]
            }"#,
        );
        match &disabled.outputs[0] {
            RecipeOutput::Item(item) => assert!(!item.copy_input_components),
            other => panic!("expected item output, got {other:?}"),
        }

        // Tipo invalido -> erro de parse.
        let error = parse_recipe_json(
            "infinity_nexus_multiblock:test",
            r#"{
              "definition": "a:b",
              "inputs": [{"type": "item", "ingredient": "minecraft:dirt"}],
              "outputs": [{"type": "item", "id": "minecraft:stone", "copy_input_components": "yes"}]
            }"#,
        )
        .expect_err("string should be rejected");
        assert!(error.contains("expected boolean"), "{error}");

        // Sem input de item, o construtor compacto do Java rejeita a receita.
        let error = parse_recipe_json(
            "infinity_nexus_multiblock:test",
            r#"{
              "definition": "a:b",
              "inputs": [{"type": "fluid", "ingredient": "minecraft:water", "amount": 10}],
              "outputs": [{"type": "item", "id": "minecraft:stone", "copy_input_components": true}]
            }"#,
        )
        .expect_err("copy without item input should be rejected");
        assert!(
            error.contains("copy_input_components requires an item input"),
            "{error}"
        );

        // Com input de item (mesmo junto de fluido/energia), aceita.
        let mixed = parse(
            r#"{
              "definition": "a:b",
              "inputs": [
                {"type": "fluid", "ingredient": "minecraft:water", "amount": 10},
                {"type": "item", "ingredient": "minecraft:dirt"},
                {"type": "energy", "amount": 5}
              ],
              "outputs": [{"type": "item", "id": "minecraft:stone", "copy_input_components": true}]
            }"#,
        );
        match &mixed.outputs[0] {
            RecipeOutput::Item(item) => assert!(item.copy_input_components),
            other => panic!("expected item output, got {other:?}"),
        }
    }

    #[test]
    fn resolves_legacy_fields_like_java() {
        let recipe = parse(
            r##"{
              "definition": "infinity_nexus_multiblock:obsidian_furnace",
              "ingredients": ["minecraft:raw_iron", "#c:ores"],
              "fluid_ingredients": [{"ingredient": "minecraft:water", "amount": 50}],
              "energy": 25,
              "output": {"type": "energy", "amount": 80, "chance": 0.5},
              "result": {"id": "minecraft:iron_ingot", "count": 3}
            }"##,
        );
        assert_eq!(recipe.inputs.len(), 4);
        assert!(matches!(&recipe.inputs[0], RecipeIngredient::Item(item)
            if item.ingredient == ItemIngredientSpec::Item("minecraft:raw_iron".into()) && item.count == 1));
        assert!(matches!(&recipe.inputs[1], RecipeIngredient::Item(item)
            if item.ingredient == ItemIngredientSpec::Tag("c:ores".into())));
        assert_eq!(
            recipe.inputs[2],
            RecipeIngredient::Fluid(FluidIngredient {
                ingredient: FluidIngredientSpec::Id("minecraft:water".into()),
                amount: 50,
            })
        );
        assert_eq!(recipe.inputs[3], RecipeIngredient::Energy(25));
        assert_eq!(recipe.energy(), 25);
        assert_eq!(
            recipe.outputs,
            vec![
                RecipeOutput::Energy(EnergyOutput {
                    amount: 80,
                    chance: 0.5,
                }),
                RecipeOutput::Item(ItemOutput {
                    id: "minecraft:iron_ingot".into(),
                    count: 3,
                    components: None,
                    chance: 1.0,
                    copy_input_components: false,
                }),
            ]
        );
    }

    #[test]
    fn typed_fields_override_legacy_fields() {
        let recipe = parse(
            r#"{
              "definition": "infinity_nexus_multiblock:obsidian_furnace",
              "inputs": [{"type": "item", "ingredient": "minecraft:raw_gold"}],
              "outputs": [{"type": "item", "id": "minecraft:gold_ingot"}],
              "ingredients": ["minecraft:raw_iron"],
              "energy": 10,
              "result": {"id": "minecraft:iron_ingot"}
            }"#,
        );
        assert_eq!(recipe.inputs.len(), 1);
        assert_eq!(recipe.outputs.len(), 1);
        assert_eq!(recipe.energy(), 0);
        assert_eq!(
            recipe.outputs[0],
            RecipeOutput::Item(ItemOutput {
                id: "minecraft:gold_ingot".into(),
                count: 1,
                components: None,
                chance: 1.0,
                copy_input_components: false,
            })
        );
    }

    #[test]
    fn saturates_energy_like_java() {
        let recipe = parse_recipe(
            "infinity_nexus_multiblock:test",
            &json!({
                "definition": "infinity_nexus_multiblock:obsidian_furnace",
                "inputs": [
                    {"type": "energy", "amount": 2_147_483_647i64},
                    {"type": "energy", "amount": 1}
                ],
                "outputs": [{"type": "energy", "amount": 1}]
            }),
        )
        .expect("valid recipe");
        assert_eq!(recipe.energy(), i32::MAX);
    }

    #[test]
    fn accepts_missing_type_like_inner_codec_and_rejects_wrong_type() {
        let inner = r#"{
          "definition": "infinity_nexus_multiblock:fabrica_de_voxel_cube",
          "time": 20,
          "inputs": [{"type": "energy", "amount": 100}],
          "outputs": [{"type": "entity", "id": "minecraft:chicken"}]
        }"#;
        assert!(parse(inner).item_inputs().next().is_none());

        let error = parse_recipe_json(
            "infinity_nexus_multiblock:test",
            r#"{
              "type": "minecraft:crafting_shapeless",
              "definition": "infinity_nexus_multiblock:obsidian_furnace",
              "inputs": [{"type": "energy", "amount": 1}],
              "outputs": [{"type": "energy", "amount": 1}]
            }"#,
        )
        .unwrap_err();
        assert!(error.contains("Unexpected recipe type"), "{error}");
    }

    #[test]
    fn resource_recipe_kinds_use_registry_and_validate_normalize_ids() {
        use std::sync::Arc;

        use crate::addons::{MultiblockAddons, MultiblockResourceType};
        use crate::callbacks::SharedCallback;
        use crate::storage::{MultiblockResourceStorage, ResourceStorageHooks};

        struct RecipeKindType;

        impl MultiblockResourceType for RecipeKindType {
            fn id(&self) -> &str {
                "test_recipe_kind"
            }

            fn create_storage(
                &self,
                _definition: &MultiblockDefinition,
                _config: Option<&Value>,
                on_changed: SharedCallback,
            ) -> MultiblockResourceStorage {
                crate::addons::build_generic_storage(
                    self.id(),
                    None,
                    &[],
                    on_changed,
                    ResourceStorageHooks::default(),
                )
            }

            fn describe_tanks(&self, _config: Option<&Value>) -> Vec<crate::definitions::types::ResourceTankInfo> {
                Vec::new()
            }

            fn validate_resource_id(&self, id: &str) -> Result<String, String> {
                if id == "shortcut" {
                    Ok("test:canonical".to_string())
                } else if id.starts_with("test:") {
                    Ok(id.to_string())
                } else {
                    Err(format!("Unknown test recipe resource id: {id}"))
                }
            }

            fn display_name(&self, id: &str) -> mod_api::Text {
                mod_api::Text::literal(id)
            }

            fn color(&self, _id: &str) -> u32 {
                0xFFFF_FFFF
            }
        }

        MultiblockAddons::register(Arc::new(RecipeKindType));

        // O construtor do record Java ignora o `Ok` de `validateResourceId`:
        // o id continua o original; normalizacao e' responsabilidade do codec
        // do tipo (`xmap`/codec customizado, testado em `addons.rs`).
        let recipe = parse(
            r#"{
              "definition": "infinity_nexus_multiblock:test_kind",
              "time": 10,
              "inputs": [{"type": "test_recipe_kind", "id": "shortcut", "amount": 7}],
              "outputs": [{"type": "test_recipe_kind", "id": "shortcut", "amount": 3,
                           "tank": " out ", "chance": 0.5}]
            }"#,
        );
        assert_eq!(
            recipe.inputs[0],
            RecipeIngredient::Resource(ResourceIngredient {
                kind: "test_recipe_kind".into(),
                id: "shortcut".into(),
                amount: 7,
            })
        );
        assert_eq!(
            recipe.outputs[0],
            RecipeOutput::Resource(ResourceOutput {
                kind: "test_recipe_kind".into(),
                id: "shortcut".into(),
                amount: 3,
                tank: "out".into(),
                chance: 0.5,
            })
        );

        // ID vazio nao e' validado pelo tipo (como no ctor do Java).
        let empty = parse(
            r#"{
              "definition": "infinity_nexus_multiblock:test_kind",
              "inputs": [{"type": "test_recipe_kind", "id": "", "amount": 1}],
              "outputs": [{"type": "test_recipe_kind", "id": "", "amount": 1}]
            }"#,
        );
        assert_eq!(
            empty.inputs[0],
            RecipeIngredient::Resource(ResourceIngredient {
                kind: "test_recipe_kind".into(),
                id: "".into(),
                amount: 1,
            })
        );

        // Erros: tipo desconhecido e id rejeitado (input e output).
        let unknown_input = parse_recipe_json(
            "infinity_nexus_multiblock:test_kind",
            r#"{
              "definition": "infinity_nexus_multiblock:test_kind",
              "inputs": [{"type": "test_recipe_missing_kind", "id": "test:x", "amount": 1}],
              "outputs": [{"type": "energy", "amount": 1}]
            }"#,
        )
        .unwrap_err();
        assert!(
            unknown_input.contains("Unknown resource recipe input kind: test_recipe_missing_kind"),
            "{unknown_input}"
        );
        let unknown_output = parse_recipe_json(
            "infinity_nexus_multiblock:test_kind",
            r#"{
              "definition": "infinity_nexus_multiblock:test_kind",
              "inputs": [{"type": "energy", "amount": 1}],
              "outputs": [{"type": "test_recipe_missing_kind", "id": "test:x", "amount": 1}]
            }"#,
        )
        .unwrap_err();
        assert!(
            unknown_output.contains("Unknown resource recipe output kind: test_recipe_missing_kind"),
            "{unknown_output}"
        );
        let bad_input_id = parse_recipe_json(
            "infinity_nexus_multiblock:test_kind",
            r#"{
              "definition": "infinity_nexus_multiblock:test_kind",
              "inputs": [{"type": "test_recipe_kind", "id": "other:bad", "amount": 1}],
              "outputs": [{"type": "energy", "amount": 1}]
            }"#,
        )
        .unwrap_err();
        assert!(
            bad_input_id.contains("Unknown test recipe resource id: other:bad"),
            "{bad_input_id}"
        );
        let bad_output_id = parse_recipe_json(
            "infinity_nexus_multiblock:test_kind",
            r#"{
              "definition": "infinity_nexus_multiblock:test_kind",
              "inputs": [{"type": "energy", "amount": 1}],
              "outputs": [{"type": "test_recipe_kind", "id": "other:bad", "amount": 1}]
            }"#,
        )
        .unwrap_err();
        assert!(
            bad_output_id.contains("Unknown test recipe resource id: other:bad"),
            "{bad_output_id}"
        );
    }

    #[test]
    fn rejects_invalid_recipes() {
        let cases: &[(&str, &str)] = &[
            (
                r#"{"time": 20, "inputs": [{"type":"energy","amount":1}], "outputs": [{"type":"energy","amount":1}]}"#,
                "missing field 'definition'",
            ),
            (
                r#"{"definition": "Not Valid", "inputs": [{"type":"energy","amount":1}], "outputs": [{"type":"energy","amount":1}]}"#,
                "Not a valid resource location",
            ),
            (
                r#"{"definition": "a:b", "time": 0, "inputs": [{"type":"energy","amount":1}], "outputs": [{"type":"energy","amount":1}]}"#,
                "outside range",
            ),
            (
                r#"{"definition": "a:b", "time": 1.5, "inputs": [{"type":"energy","amount":1}], "outputs": [{"type":"energy","amount":1}]}"#,
                "expected int",
            ),
            (
                r#"{"definition": "a:b", "inputs": [], "outputs": [{"type":"energy","amount":1}]}"#,
                "at least one input",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"energy","amount":1}], "outputs": []}"#,
                "at least one output",
            ),
            (
                r#"{"definition": "a:b", "inputs": [1], "outputs": [{"type":"energy","amount":1}]}"#,
                "expected object",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"item"}], "outputs": [{"type":"energy","amount":1}]}"#,
                "missing field 'ingredient'",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"item","ingredient":"minecraft:dirt","count":100}], "outputs": [{"type":"energy","amount":1}]}"#,
                "outside range",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"item","ingredient":5}], "outputs": [{"type":"energy","amount":1}]}"#,
                "expected item ingredient",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"fluid","ingredient":"minecraft:water"}], "outputs": [{"type":"energy","amount":1}]}"#,
                "missing field 'amount'",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"fluid","ingredient":"minecraft:water","amount":0}], "outputs": [{"type":"energy","amount":1}]}"#,
                "outside range",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"entity"}], "outputs": [{"type":"energy","amount":1}]}"#,
                "exactly one of 'id' or 'tag'",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"entity","id":"minecraft:pig","tag":"minecraft:pigs"}], "outputs": [{"type":"energy","amount":1}]}"#,
                "exactly one of 'id' or 'tag'",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"entity","id":"minecraft:pig","spawn":"bad spawn"}], "outputs": [{"type":"energy","amount":1}]}"#,
                "Invalid entity input selector",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"energy","amount":0}], "outputs": [{"type":"energy","amount":1}]}"#,
                "outside range",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"","amount":1}], "outputs": [{"type":"energy","amount":1}]}"#,
                "resource kind cannot be blank",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"che mical","amount":1}], "outputs": [{"type":"energy","amount":1}]}"#,
                "invalid resource kind",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"chemical","amount":1}], "outputs": [{"type":"energy","amount":1}]}"#,
                "missing field 'id'",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"energy","amount":1}], "outputs": [{"type":"item","id":"minecraft:stone","chance":1.5}]}"#,
                "between 0 and 1",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"energy","amount":1}], "outputs": [{"type":"item","id":"minecraft:stone","count":0}]}"#,
                "outside range",
            ),
            (
                r###"{"definition": "a:b", "inputs": [{"type":"energy","amount":1}], "outputs": [{"type":"entity","id":"minecraft:cow","spawn":"##"}]}"###,
                "Invalid entity spawn selector",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"energy","amount":1}], "outputs": [{"type":"fluid","amount":10}]}"#,
                "missing field 'id'",
            ),
            (
                r#"{"definition": "a:b", "inputs": [{"type":"energy","amount":1}], "outputs": [{"type":"energy","amount":0}]}"#,
                "outside range",
            ),
            (
                r#"{"definition": "a:b", "dimensions": ["Bad Dim"], "inputs": [{"type":"energy","amount":1}], "outputs": [{"type":"energy","amount":1}]}"#,
                "Not a valid resource location",
            ),
            (
                r#"{"definition": "a:b", "energy": -1, "ingredients": ["minecraft:dirt"], "outputs": [{"type":"energy","amount":1}]}"#,
                "outside range",
            ),
        ];
        for (text, expected) in cases {
            let error = parse_recipe_json("infinity_nexus_multiblock:bad", text)
                .expect_err("recipe must be rejected");
            assert!(
                error.contains(expected),
                "expected `{expected}` in `{error}` for {text}"
            );
        }
    }

    #[test]
    fn parses_shipped_recipe_files() {
        let files = [
            (
                "energy",
                include_str!("../data/infinity_nexus_multiblock/recipe/energy.json"),
            ),
            (
                "obsidian_furnace_copper_ingot",
                include_str!(
                    "../data/infinity_nexus_multiblock/recipe/obsidian_furnace_copper_ingot.json"
                ),
            ),
            (
                "obsidian_furnace_gold_ingot",
                include_str!(
                    "../data/infinity_nexus_multiblock/recipe/obsidian_furnace_gold_ingot.json"
                ),
            ),
            (
                "obsidian_furnace_iron_ingot",
                include_str!(
                    "../data/infinity_nexus_multiblock/recipe/obsidian_furnace_iron_ingot.json"
                ),
            ),
            (
                "recipe_1",
                include_str!("../data/infinity_nexus_multiblock/recipe/recipe_1.json"),
            ),
            (
                "steam_generator",
                include_str!("../data/infinity_nexus_multiblock/recipe/steam_generator.json"),
            ),
        ];
        let mut parsed = std::collections::BTreeMap::new();
        for (name, text) in files {
            let id = format!("infinity_nexus_multiblock:{name}");
            parsed.insert(name, parse_recipe_json(&id, text).expect(name));
        }

        let energy = parsed.get("energy").expect("energy.json");
        assert_eq!(energy.definition, "infinity_nexus_multiblock:fussion_reactor");
        assert_eq!(energy.time, 120);
        // Java 26.4.1 nao tem input de energia nesta receita (so' fluido + item).
        assert_eq!(energy.energy(), 0);
        assert_eq!(energy.inputs.len(), 2);
        assert_eq!(energy.outputs.len(), 2);
        assert_eq!(
            energy.inputs[0],
            RecipeIngredient::Fluid(FluidIngredient {
                ingredient: FluidIngredientSpec::Id("minecraft:water".into()),
                amount: 1000,
            })
        );
        assert_eq!(
            energy.inputs[1],
            RecipeIngredient::Item(ItemIngredient {
                ingredient: ItemIngredientSpec::Item("minecraft:redstone".into()),
                count: 1,
            })
        );
        assert!(matches!(
            &energy.outputs[0],
            RecipeOutput::Item(ItemOutput { id, count: 1, chance, .. })
                if id == "minecraft:iron_nugget" && (*chance - 0.3).abs() < f32::EPSILON
        ));
        assert!(matches!(
            &energy.outputs[1],
            RecipeOutput::Energy(EnergyOutput { amount: 1_000_000, .. })
        ));
        // `assertFusionEnergyRecipe`: capacidade da definicao >= 1_000_000.
        let reactor = decode_shipped_multiblock(
            "fussion_reactor",
            include_str!("../data/infinity_nexus_multiblock/multiblock/fussion_reactor.json"),
        );
        let reactor_energy = reactor.energy.as_ref().expect("reactor energy");
        assert!(reactor_energy.capacity >= 1_000_000);

        let recipe_1 = parsed.get("recipe_1").expect("recipe_1.json");
        assert_eq!(
            recipe_1.definition,
            "infinity_nexus_multiblock:fabrica_de_voxel_cube"
        );
        assert_eq!(recipe_1.energy(), 350);
        assert_eq!(recipe_1.inputs.len(), 4);
        assert!(matches!(
            &recipe_1.inputs[0],
            RecipeIngredient::Item(item) if item.count == 12
                && item.ingredient == ItemIngredientSpec::Item("minecraft:dirt".into())
        ));
        assert_eq!(
            recipe_1.inputs[1],
            RecipeIngredient::Fluid(FluidIngredient {
                ingredient: FluidIngredientSpec::Id("minecraft:water".into()),
                amount: 20,
            })
        );
        assert!(matches!(
            &recipe_1.inputs[2],
            RecipeIngredient::Entity(entity)
                if entity.selector == EntityTypeSelector::Direct("minecraft:pig".into())
        ));
        assert_eq!(recipe_1.inputs[3], RecipeIngredient::Energy(350));
        assert_eq!(recipe_1.outputs.len(), 3);
        assert!(matches!(
            &recipe_1.outputs[0],
            RecipeOutput::Entity(EntityOutput { selector, spawn, count: 1, chance })
                if selector == &EntityTypeSelector::Direct("minecraft:cow".into())
                    && spawn == "S"
                    && (*chance - 1.0).abs() < f32::EPSILON
        ));
        assert!(matches!(
            &recipe_1.outputs[1],
            RecipeOutput::Item(ItemOutput { id, count: 1, chance, .. })
                if id == "minecraft:gold_ingot" && (*chance - 1.0).abs() < f32::EPSILON
        ));
        assert!(matches!(
            &recipe_1.outputs[2],
            RecipeOutput::Energy(EnergyOutput { amount: 500, chance })
                if (*chance - 1.0).abs() < f32::EPSILON
        ));

        // `assertMultiblockRecipeLoads`: 12 dirt divididos em 9 slots.
        let dirt_host = test_host(&["minecraft:dirt"], &[]);
        let dirt = item_key(&dirt_host, "minecraft:dirt");
        let mut split_dirt = Vec::new();
        for _ in 0..8 {
            split_dirt.push(Some(item_stack(&dirt_host, "minecraft:dirt", 7)));
        }
        split_dirt.push(Some(item_stack(&dirt_host, "minecraft:dirt", 8)));
        let resolved_dirt = ResolvedIngredients {
            item: recipe_1
                .item_inputs()
                .map(|input| match input.ingredient {
                    ItemIngredientSpec::Item(ref id) if id == "minecraft:dirt" => {
                        resolved_item_keys(vec![dirt])
                    }
                    ItemIngredientSpec::Item(_) => resolved_item_keys(vec![dirt]),
                    _ => ResolvedItemIngredient::Missing,
                })
                .collect(),
            fluid: recipe_1
                .fluid_inputs()
                .map(|_| ResolvedFluidIngredient::Missing)
                .collect(),
        };
        let allocations = recipe_1
            .find_item_inputs_resolved(
                &resolved_dirt,
                &dirt_host,
                &split_dirt,
                UpgradeBonus::IDENTITY,
            )
            .expect("split dirt allocations");
        assert!(allocations.len() >= 2);
        let total: i32 = allocations.iter().map(|allocation| allocation.count).sum();
        assert_eq!(total, 12);

        let steam = parsed.get("steam_generator").expect("steam_generator.json");
        assert_eq!(steam.time, 20);
        assert_eq!(steam.dimensions, vec!["minecraft:the_nether".to_string()]);
        assert!(!steam.matches_dimension("minecraft:overworld"));
        assert!(matches!(
            &steam.inputs[0],
            RecipeIngredient::Item(ItemIngredient {
                ingredient: ItemIngredientSpec::Tag(tag),
                count: 1,
            }) if tag == "minecraft:furnace_minecart_fuel"
        ));
    }

    fn decode_shipped_multiblock(name: &str, text: &str) -> MultiblockDefinition {
        use crate::definitions::parse::{decode_and_create, RegistrySnapshot};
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
        let snapshot = RegistrySnapshot {
            blocks,
            ..Default::default()
        };
        decode_and_create(&id, &raw, &snapshot)
            .unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    /// `MultiblockGameTests.assertEntityOnlyOutputRecipe`.
    #[test]
    fn entity_only_output_recipe_matches_java() {
        let host = FakeHost::new();
        let recipe = parse_recipe_json(
            "infinity_nexus_multiblock:entity_only",
            r#"
            {
              "definition": "infinity_nexus_multiblock:fabrica_de_voxel_cube",
              "time": 20,
              "inputs": [{"type": "energy", "amount": 100}],
              "outputs": [{"type": "entity", "id": "minecraft:chicken"}]
            }
            "#,
        )
        .expect("entity-only output recipe");
        assert_eq!(recipe.item_inputs().count(), 0);
        assert!(matches!(
            recipe.outputs.first(),
            Some(RecipeOutput::Entity(EntityOutput { selector, .. }))
                if selector.direct() == Some("minecraft:chicken")
        ));
        assert!(recipe.matches(
            &host,
            &MultiblockRecipeInput::default(),
            "minecraft:overworld",
            false,
            UpgradeBonus::IDENTITY,
        ));
    }

    fn recipe_entry(id: &str, definition: &str) -> Arc<MultiblockRecipe> {
        let text = format!(
            r#"{{"definition":"{definition}","inputs":[{{"type":"energy","amount":1}}],"outputs":[{{"type":"energy","amount":1}}]}}"#
        );
        Arc::new(parse_recipe_json(id, &text).expect("valid recipe"))
    }

    #[test]
    fn index_filters_unresolved_and_groups_by_definition() {
        let parsed = vec![
            recipe_entry("test:r1", "test:machine_a"),
            recipe_entry("test:r2", "test:machine_a"),
            recipe_entry("test:r3", "test:machine_b"),
            recipe_entry("test:r4", "test:missing"),
        ];
        let index = build_index_with(&parsed, 42, |id| id != "test:missing");
        assert_eq!(index.generation(), 42);
        assert_eq!(index.len(), 3);
        assert!(!index.is_empty());
        assert_eq!(
            index
                .all()
                .iter()
                .map(|recipe| recipe.id.as_str())
                .collect::<Vec<_>>(),
            vec!["test:r1", "test:r2", "test:r3"]
        );
        assert_eq!(
            index.get("test:r2").map(|recipe| recipe.id.as_str()),
            Some("test:r2")
        );
        assert!(index.get("test:r4").is_none());
        assert_eq!(
            index
                .for_definition_id("test:machine_a")
                .iter()
                .map(|recipe| recipe.id.as_str())
                .collect::<Vec<_>>(),
            vec!["test:r1", "test:r2"]
        );
        assert_eq!(index.for_definition_id("test:machine_b").len(), 1);
        assert!(index.for_definition_id("test:missing").is_empty());
        assert_eq!(index.unresolved_count(), 1);
        assert_eq!(
            index
                .unresolved_ids()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["test:r4"]
        );
    }

    #[test]
    fn index_queries_gate_by_definition_type() {
        let parsed = vec![recipe_entry("test:r1", "test:machine")];
        let index = build_index_with(&parsed, 7, |_| true);
        assert_eq!(
            index
                .for_definition_type("test:machine", MultiblockType::Recipe)
                .len(),
            1
        );
        assert_eq!(
            index
                .for_definition_type("test:machine", MultiblockType::RecipeExample)
                .len(),
            1
        );
        assert!(
            index
                .for_definition_type("test:machine", MultiblockType::Storage)
                .is_empty()
        );
        assert!(
            index
                .for_definition_type("test:other", MultiblockType::Recipe)
                .is_empty()
        );
    }

    #[test]
    fn index_rebuilds_filter_when_definitions_publish() {
        let parsed = vec![
            recipe_entry("test:r1", "test:a"),
            recipe_entry("test:r2", "test:b"),
        ];
        let before = build_index_with(&parsed, 1, |_| false);
        assert!(before.is_empty());
        assert_eq!(before.unresolved_count(), 2);

        let after = build_index_with(&parsed, 2, |id| id == "test:a");
        assert_eq!(after.generation(), 2);
        assert_eq!(after.len(), 1);
        assert_eq!(
            after.get("test:r1").map(|recipe| recipe.id.as_str()),
            Some("test:r1")
        );
        assert!(after.get("test:r2").is_none());
        assert_eq!(after.unresolved_count(), 1);
    }

    #[test]
    fn parses_recipe_delivered_by_host() {
        let value = json!({
            "type": RECIPE_TYPE,
            "definition": "infinity_nexus_multiblock:obsidian_furnace",
            "inputs": [{"type": "item", "ingredient": "minecraft:raw_iron"}],
            "outputs": [{"type": "item", "id": "minecraft:iron_ingot"}],
            "time": 40
        });
        let host_recipe = Recipe::new(
            "infinity_nexus_multiblock:from_host",
            RECIPE_TYPE,
            Arc::new(value),
        );
        let parsed = parse_host_recipe(&host_recipe).expect("valid host recipe");
        assert_eq!(parsed.id, "infinity_nexus_multiblock:from_host");
        assert_eq!(parsed.definition, "infinity_nexus_multiblock:obsidian_furnace");
        assert_eq!(parsed.time, 40);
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

    fn recipe_with_inputs(
        inputs: Vec<RecipeIngredient>,
        dimensions: Vec<String>,
    ) -> MultiblockRecipe {
        MultiblockRecipe {
            id: "test:matching".to_string(),
            definition: "test:machine".to_string(),
            time: 100,
            inputs,
            outputs: vec![RecipeOutput::Energy(EnergyOutput {
                amount: 1,
                chance: 1.0,
            })],
            dimensions,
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

    fn resolved_item_keys(keys: Vec<ItemKey>) -> ResolvedItemIngredient {
        ResolvedItemIngredient::Keys(keys.into())
    }

    fn resolved_fluid_keys(keys: Vec<FluidKey>) -> ResolvedFluidIngredient {
        ResolvedFluidIngredient::Keys(keys)
    }

    struct MapResolver {
        items: Vec<(ItemIngredientSpec, ResolvedItemIngredient)>,
        fluids: Vec<(FluidIngredientSpec, ResolvedFluidIngredient)>,
    }

    impl IngredientResolver for MapResolver {
        fn resolve_item(&self, spec: &ItemIngredientSpec) -> ResolvedItemIngredient {
            self.items
                .iter()
                .find(|(candidate, _)| candidate == spec)
                .map_or(ResolvedItemIngredient::Missing, |(_, resolved)| {
                    resolved.clone()
                })
        }

        fn resolve_fluid(&self, spec: &FluidIngredientSpec) -> ResolvedFluidIngredient {
            self.fluids
                .iter()
                .find(|(candidate, _)| candidate == spec)
                .map_or(ResolvedFluidIngredient::Missing, |(_, resolved)| {
                    resolved.clone()
                })
        }
    }

    #[test]
    fn resolves_specs_with_injected_resolver_and_tests_ingredients() {
        let host = test_host(
            &[
                "minecraft:iron_ingot",
                "minecraft:copper_ingot",
                "minecraft:gold_ingot",
            ],
            &["minecraft:water", "minecraft:lava"],
        );
        let recipe = parse(
            r##"{
              "definition": "test:machine",
              "inputs": [
                {"type": "item", "ingredient": "minecraft:iron_ingot", "count": 2},
                {"type": "item", "ingredient": "#c:ingots/copper"},
                {"type": "item", "ingredient": {
                  "neoforge:ingredient_type": "neoforge:components",
                  "items": "minecraft:diamond_sword",
                  "components": {"minecraft:damage": 10}
                }},
                {"type": "fluid", "ingredient": "minecraft:water", "amount": 500},
                {"type": "fluid", "ingredient": "#c:water", "amount": 1000}
              ],
              "outputs": [{"type": "energy", "amount": 1}]
            }"##,
        );

        assert_eq!(
            item_spec_json(&ItemIngredientSpec::Item("minecraft:dirt".into())),
            json!("minecraft:dirt")
        );
        assert_eq!(
            item_spec_json(&ItemIngredientSpec::Tag("c:ores".into())),
            json!("#c:ores")
        );
        let raw = json!({"type": "minecraft:item", "items": ["minecraft:dirt"]});
        assert_eq!(item_spec_json(&ItemIngredientSpec::Raw(raw.clone())), raw);
        assert_eq!(
            fluid_spec_json(&FluidIngredientSpec::Id("minecraft:water".into())),
            json!("minecraft:water")
        );
        assert_eq!(
            fluid_spec_json(&FluidIngredientSpec::Tag("c:water".into())),
            json!("#c:water")
        );
        assert_eq!(
            fluid_spec_json(&FluidIngredientSpec::Raw(raw.clone())),
            raw
        );

        let iron = item_key(&host, "minecraft:iron_ingot");
        let copper = item_key(&host, "minecraft:copper_ingot");
        let water = fluid_key(&host, "minecraft:water");
        let resolver = MapResolver {
            items: vec![
                (
                    ItemIngredientSpec::Item("minecraft:iron_ingot".into()),
                    resolved_item_keys(vec![iron]),
                ),
                (
                    ItemIngredientSpec::Tag("c:ingots/copper".into()),
                    resolved_item_keys(vec![copper]),
                ),
            ],
            fluids: vec![(
                FluidIngredientSpec::Id("minecraft:water".into()),
                resolved_fluid_keys(vec![water]),
            )],
        };
        let resolved = recipe.resolve_ingredients_with(&resolver);
        assert_eq!(resolved.items().len(), 3);
        assert_eq!(resolved.fluids().len(), 2);
        assert!(!resolved.is_empty());

        assert!(resolved.items()[0].test(&host, &item_stack(&host, "minecraft:iron_ingot", 1)));
        assert!(!resolved.items()[0].test(&host, &item_stack(&host, "minecraft:gold_ingot", 1)));
        assert!(resolved.items()[1].test(&host, &item_stack(&host, "minecraft:copper_ingot", 1)));
        assert!(resolved.items()[2].is_missing());
        assert!(!resolved.items()[2].test(&host, &item_stack(&host, "minecraft:gold_ingot", 1)));

        assert!(!resolved.fluids()[0].is_missing());
        assert!(resolved.fluids()[0].test(&fluid_stack(&host, "minecraft:water", 1)));
        assert!(!resolved.fluids()[0].test(&fluid_stack(&host, "minecraft:lava", 1)));
        assert!(resolved.fluids()[1].is_missing());
        assert!(!resolved.fluids()[1].test(&fluid_stack(&host, "minecraft:water", 1)));
    }

    #[test]
    fn recipe_input_is_empty_matches_java() {
        let host = test_host(&["minecraft:iron_ingot"], &["minecraft:water"]);
        assert!(MultiblockRecipeInput::default().is_empty());
        assert!(
            MultiblockRecipeInput::with_items_and_fluids(vec![None, None], vec![None]).is_empty()
        );
        let zero_water = fluid_stack(&host, "minecraft:water", 0);
        assert!(
            MultiblockRecipeInput::with_items_and_fluids(vec![], vec![Some(zero_water)]).is_empty()
        );

        let iron = item_stack(&host, "minecraft:iron_ingot", 1);
        assert!(
            !MultiblockRecipeInput::with_items_and_fluids(vec![Some(iron)], vec![]).is_empty()
        );
        let water = fluid_stack(&host, "minecraft:water", 1);
        assert!(
            !MultiblockRecipeInput::with_items_and_fluids(vec![], vec![Some(water)]).is_empty()
        );

        let zero_resource = StoredResource::new("chemical", "tank", "", 0).unwrap();
        assert!(MultiblockRecipeInput::new(vec![], vec![], vec![zero_resource]).is_empty());
        let empty_id = StoredResource {
            kind: "chemical".into(),
            tank: "tank".into(),
            id: String::new(),
            amount: 5,
        };
        assert!(MultiblockRecipeInput::new(vec![], vec![], vec![empty_id]).is_empty());
        let resource = StoredResource::new("chemical", "tank", "mekanism:hydrogen", 5).unwrap();
        assert!(!MultiblockRecipeInput::new(vec![], vec![], vec![resource]).is_empty());
    }

    #[test]
    fn find_item_inputs_allocates_and_backtracks_like_java() {
        let host = test_host(
            &[
                "minecraft:gold_ingot",
                "minecraft:iron_ingot",
                "minecraft:dirt",
            ],
            &[],
        );
        let gold = item_key(&host, "minecraft:gold_ingot");
        let iron = item_key(&host, "minecraft:iron_ingot");
        let dirt = item_key(&host, "minecraft:dirt");

        // Input 0 pega de ferro ou ouro; input 1 so de ferro. Greedy pegaria 4 de
        // ferro no slot 0, mas o backtracking desce para 2 e completa o input 0
        // com o ouro do slot 1, deixando 2 de ferro para o input 1.
        let back_recipe = recipe_with_inputs(
            vec![
                item_input("minecraft:iron_ingot", 4),
                item_input("minecraft:iron_ingot", 2),
            ],
            vec![],
        );
        let back_resolved = ResolvedIngredients {
            item: vec![
                resolved_item_keys(vec![iron, gold]),
                resolved_item_keys(vec![iron]),
            ],
            fluid: vec![],
        };
        let back_slots = vec![
            Some(item_stack(&host, "minecraft:iron_ingot", 4)),
            Some(item_stack(&host, "minecraft:gold_ingot", 4)),
        ];
        assert_eq!(
            back_recipe.find_item_inputs_resolved(
                &back_resolved,
                &host,
                &back_slots,
                UpgradeBonus::IDENTITY
            ),
            Some(vec![
                ItemAllocation { slot: 0, count: 2 },
                ItemAllocation { slot: 1, count: 2 },
                ItemAllocation { slot: 0, count: 2 },
            ])
        );

        // Ingredientes diferentes: pula slots vazios/errados e divide o ferro
        // entre os slots 2 e 3.
        let split_recipe = recipe_with_inputs(
            vec![
                item_input("minecraft:dirt", 2),
                item_input("minecraft:iron_ingot", 3),
            ],
            vec![],
        );
        let split_resolved = ResolvedIngredients {
            item: vec![
                resolved_item_keys(vec![dirt]),
                resolved_item_keys(vec![iron]),
            ],
            fluid: vec![],
        };
        let split_slots = vec![
            None,
            Some(item_stack(&host, "minecraft:dirt", 5)),
            Some(item_stack(&host, "minecraft:iron_ingot", 2)),
            Some(item_stack(&host, "minecraft:iron_ingot", 4)),
        ];
        assert_eq!(
            split_recipe.find_item_inputs_resolved(
                &split_resolved,
                &host,
                &split_slots,
                UpgradeBonus::IDENTITY
            ),
            Some(vec![
                ItemAllocation { slot: 1, count: 2 },
                ItemAllocation { slot: 2, count: 2 },
                ItemAllocation { slot: 3, count: 1 },
            ])
        );

        // Escala pela eficiencia (2*1.5 = 3, 3*1.5 = 5).
        let scaled_recipe = recipe_with_inputs(
            vec![
                item_input("minecraft:gold_ingot", 2),
                item_input("minecraft:gold_ingot", 3),
            ],
            vec![],
        );
        let scaled_resolved = ResolvedIngredients {
            item: vec![
                resolved_item_keys(vec![gold]),
                resolved_item_keys(vec![gold]),
            ],
            fluid: vec![],
        };
        let few = vec![Some(item_stack(&host, "minecraft:gold_ingot", 4))];
        let enough = vec![Some(item_stack(&host, "minecraft:gold_ingot", 8))];
        let efficiency = UpgradeBonus::new(1.5, 0.0);
        assert_eq!(
            scaled_recipe.find_item_inputs_resolved(
                &scaled_resolved,
                &host,
                &few,
                efficiency
            ),
            None
        );
        assert_eq!(
            scaled_recipe.find_item_inputs_resolved(
                &scaled_resolved,
                &host,
                &enough,
                efficiency
            ),
            Some(vec![
                ItemAllocation { slot: 0, count: 3 },
                ItemAllocation { slot: 0, count: 5 },
            ])
        );

        // Ingrediente ausente nunca casa; receita sem inputs de item consome nada.
        let missing_recipe = recipe_with_inputs(vec![item_input("minecraft:gold_ingot", 1)], vec![]);
        let missing_resolved = ResolvedIngredients {
            item: vec![ResolvedItemIngredient::Missing],
            fluid: vec![],
        };
        assert_eq!(
            missing_recipe.find_item_inputs_resolved(
                &missing_resolved,
                &host,
                &few,
                UpgradeBonus::IDENTITY
            ),
            None
        );
        let energy_only = recipe_with_inputs(vec![RecipeIngredient::Energy(10)], vec![]);
        assert_eq!(
            energy_only.find_item_inputs_resolved(
                &ResolvedIngredients::default(),
                &host,
                &back_slots,
                UpgradeBonus::IDENTITY
            ),
            Some(Vec::new())
        );

        assert_eq!(ItemAllocation::new(0, 0), None);
        assert_eq!(
            ItemAllocation::new(2, 1),
            Some(ItemAllocation { slot: 2, count: 1 })
        );
    }

    #[test]
    fn match_fluid_tanks_backtracks_and_checks_raw_amount() {
        let host = test_host(&[], &["minecraft:water", "minecraft:lava"]);
        let water = fluid_key(&host, "minecraft:water");
        let lava = fluid_key(&host, "minecraft:lava");

        // Input 0 aceita agua ou lava; input 1 so agua. O tanque 0 (agua) serve
        // ao input 0 mas falha no input 1, entao o backtrack usa o tanque 1.
        let recipe = recipe_with_inputs(
            vec![
                fluid_input("minecraft:water", 400),
                fluid_input("minecraft:water", 400),
            ],
            vec![],
        );
        let resolved = ResolvedIngredients {
            item: vec![],
            fluid: vec![
                resolved_fluid_keys(vec![water, lava]),
                resolved_fluid_keys(vec![water]),
            ],
        };
        let tanks = vec![
            Some(fluid_stack(&host, "minecraft:water", 400)),
            Some(fluid_stack(&host, "minecraft:lava", 400)),
        ];
        assert_eq!(
            recipe.match_fluid_tanks_resolved(&resolved, &tanks, UpgradeBonus::IDENTITY),
            vec![1, 0]
        );

        // O mesmo tanque pode atender mais de um input enquanto sobrar volume.
        let reuse_recipe = recipe_with_inputs(
            vec![
                fluid_input("minecraft:water", 400),
                fluid_input("minecraft:water", 200),
            ],
            vec![],
        );
        let reuse_resolved = ResolvedIngredients {
            item: vec![],
            fluid: vec![resolved_fluid_keys(vec![water]), resolved_fluid_keys(vec![water])],
        };
        let one_tank = vec![Some(fluid_stack(&host, "minecraft:water", 600))];
        assert_eq!(
            reuse_recipe.match_fluid_tanks_resolved(
                &reuse_resolved,
                &one_tank,
                UpgradeBonus::IDENTITY
            ),
            vec![0, 0]
        );

        // SizedFluidIngredient.test exige stack.amount >= amount cru da receita,
        // mesmo quando a eficiencia reduz o needed.
        let one = recipe_with_inputs(vec![fluid_input("minecraft:water", 400)], vec![]);
        let one_resolved = ResolvedIngredients {
            item: vec![],
            fluid: vec![resolved_fluid_keys(vec![water])],
        };
        let half = UpgradeBonus::new(0.5, 0.0);
        assert_eq!(
            one.match_fluid_tanks_resolved(
                &one_resolved,
                &[Some(fluid_stack(&host, "minecraft:water", 300))],
                half
            ),
            vec![-1]
        );
        assert_eq!(
            one.match_fluid_tanks_resolved(
                &one_resolved,
                &[Some(fluid_stack(&host, "minecraft:water", 400))],
                half
            ),
            vec![0]
        );

        // Receita sem input de fluido devolve vetor vazio; tanque vazio/ausente
        // ou ingredientes desalinhados devolvem -1.
        let energy_only = recipe_with_inputs(vec![RecipeIngredient::Energy(1)], vec![]);
        assert_eq!(
            energy_only.match_fluid_tanks_resolved(
                &ResolvedIngredients::default(),
                &one_tank,
                UpgradeBonus::IDENTITY
            ),
            Vec::<i32>::new()
        );
        assert_eq!(
            one.match_fluid_tanks_resolved(
                &one_resolved,
                &[None, Some(fluid_stack(&host, "minecraft:water", 0))],
                UpgradeBonus::IDENTITY
            ),
            vec![-1]
        );
        assert_eq!(
            one.match_fluid_tanks_resolved(
                &ResolvedIngredients::default(),
                &one_tank,
                UpgradeBonus::IDENTITY
            ),
            vec![-1]
        );
    }

    #[test]
    fn find_resource_inputs_is_greedy_and_ordered_like_java() {
        let recipe = recipe_with_inputs(
            vec![
                resource_input("chemical", "mekanism:hydrogen", 150),
                resource_input("chemical", "mekanism:oxygen", 50),
            ],
            vec![],
        );
        let available = vec![
            StoredResource::new("chemical", "T1", "mekanism:hydrogen", 100).unwrap(),
            StoredResource::new("gas", "TX", "mekanism:hydrogen", 999).unwrap(),
            StoredResource::new("chemical", "T2", "mekanism:hydrogen", 100).unwrap(),
            StoredResource::new("chemical", "T3", "mekanism:oxygen", 80).unwrap(),
            StoredResource::new("chemical", "T4", "", 0).unwrap(),
            StoredResource {
                kind: "chemical".into(),
                tank: "T5".into(),
                id: String::new(),
                amount: 50,
            },
            StoredResource {
                kind: "chemical".into(),
                tank: "T6".into(),
                id: "mekanism:oxygen".into(),
                amount: -5,
            },
        ];
        assert_eq!(
            recipe.find_resource_inputs(&available, UpgradeBonus::IDENTITY),
            Some(vec![
                ResourceAllocation {
                    kind: "chemical".into(),
                    tank: "T1".into(),
                    id: "mekanism:hydrogen".into(),
                    amount: 100,
                },
                ResourceAllocation {
                    kind: "chemical".into(),
                    tank: "T2".into(),
                    id: "mekanism:hydrogen".into(),
                    amount: 50,
                },
                ResourceAllocation {
                    kind: "chemical".into(),
                    tank: "T3".into(),
                    id: "mekanism:oxygen".into(),
                    amount: 50,
                },
            ])
        );

        // Faltando oxigenio devolve None.
        let no_oxygen = vec![available[0].clone(), available[2].clone()];
        assert_eq!(
            recipe.find_resource_inputs(&no_oxygen, UpgradeBonus::IDENTITY),
            None
        );

        // Escala pela eficiencia: 150*0.5 = 75, 50*0.5 = 25.
        let scaled = recipe
            .find_resource_inputs(&available, UpgradeBonus::new(0.5, 0.0))
            .expect("scaled resources");
        assert_eq!(
            scaled,
            vec![
                ResourceAllocation {
                    kind: "chemical".into(),
                    tank: "T1".into(),
                    id: "mekanism:hydrogen".into(),
                    amount: 75,
                },
                ResourceAllocation {
                    kind: "chemical".into(),
                    tank: "T3".into(),
                    id: "mekanism:oxygen".into(),
                    amount: 25,
                },
            ]
        );

        // Dois inputs do mesmo recurso reaproveitam o que sobrou das pilhas.
        let chain = recipe_with_inputs(
            vec![
                resource_input("chemical", "h", 150),
                resource_input("chemical", "h", 80),
            ],
            vec![],
        );
        let stores = vec![
            StoredResource::new("chemical", "A", "h", 100).unwrap(),
            StoredResource::new("chemical", "B", "h", 100).unwrap(),
            StoredResource::new("chemical", "C", "h", 30).unwrap(),
        ];
        assert_eq!(
            chain.find_resource_inputs(&stores, UpgradeBonus::IDENTITY),
            Some(vec![
                ResourceAllocation {
                    kind: "chemical".into(),
                    tank: "A".into(),
                    id: "h".into(),
                    amount: 100,
                },
                ResourceAllocation {
                    kind: "chemical".into(),
                    tank: "B".into(),
                    id: "h".into(),
                    amount: 50,
                },
                ResourceAllocation {
                    kind: "chemical".into(),
                    tank: "B".into(),
                    id: "h".into(),
                    amount: 50,
                },
                ResourceAllocation {
                    kind: "chemical".into(),
                    tank: "C".into(),
                    id: "h".into(),
                    amount: 30,
                },
            ])
        );

        // Receita sem input de recurso nao aloca nada.
        let item_only = recipe_with_inputs(vec![item_input("minecraft:dirt", 1)], vec![]);
        assert_eq!(
            item_only.find_resource_inputs(&stores, UpgradeBonus::IDENTITY),
            Some(Vec::new())
        );

        assert_eq!(ResourceAllocation::new("chemical", "T1", "x", 0), None);
        assert_eq!(
            ResourceAllocation::new("chemical", "T1", "x", 1),
            Some(ResourceAllocation {
                kind: "chemical".into(),
                tank: "T1".into(),
                id: "x".into(),
                amount: 1,
            })
        );
    }

    #[test]
    fn matches_checks_client_dimension_inputs_and_efficiency() {
        clear_ingredient_cache();
        let host = test_host(
            &["minecraft:iron_ingot", "minecraft:gold_ingot"],
            &["minecraft:water", "minecraft:lava"],
        );
        let iron = item_key(&host, "minecraft:iron_ingot");
        let water = fluid_key(&host, "minecraft:water");
        let recipe = recipe_with_inputs(
            vec![
                item_input("minecraft:iron_ingot", 4),
                fluid_input("minecraft:water", 500),
                resource_input("chemical", "mekanism:hydrogen", 100),
            ],
            vec!["minecraft:overworld".to_string()],
        );
        let resolved = ResolvedIngredients {
            item: vec![resolved_item_keys(vec![iron])],
            fluid: vec![resolved_fluid_keys(vec![water])],
        };
        let input = MultiblockRecipeInput::new(
            vec![Some(item_stack(&host, "minecraft:iron_ingot", 4))],
            vec![Some(fluid_stack(&host, "minecraft:water", 500))],
            vec![StoredResource::new("chemical", "tank", "mekanism:hydrogen", 100).unwrap()],
        );
        assert!(recipe.matches_resolved(
            &resolved,
            &host,
            &input,
            "minecraft:overworld",
            false,
            UpgradeBonus::IDENTITY
        ));
        assert!(!recipe.matches_resolved(
            &resolved,
            &host,
            &input,
            "minecraft:overworld",
            true,
            UpgradeBonus::IDENTITY
        ));
        assert!(!recipe.matches_resolved(
            &resolved,
            &host,
            &input,
            "minecraft:the_nether",
            false,
            UpgradeBonus::IDENTITY
        ));

        let wrong_item = MultiblockRecipeInput::new(
            vec![Some(item_stack(&host, "minecraft:gold_ingot", 4))],
            input.fluids.clone(),
            input.resources.clone(),
        );
        assert!(!recipe.matches_resolved(
            &resolved,
            &host,
            &wrong_item,
            "minecraft:overworld",
            false,
            UpgradeBonus::IDENTITY
        ));
        let low_fluid = MultiblockRecipeInput::new(
            input.items.clone(),
            vec![Some(fluid_stack(&host, "minecraft:water", 499))],
            input.resources.clone(),
        );
        assert!(!recipe.matches_resolved(
            &resolved,
            &host,
            &low_fluid,
            "minecraft:overworld",
            false,
            UpgradeBonus::IDENTITY
        ));
        let wrong_fluid = MultiblockRecipeInput::new(
            input.items.clone(),
            vec![Some(fluid_stack(&host, "minecraft:lava", 500))],
            input.resources.clone(),
        );
        assert!(!recipe.matches_resolved(
            &resolved,
            &host,
            &wrong_fluid,
            "minecraft:overworld",
            false,
            UpgradeBonus::IDENTITY
        ));
        let no_resource = MultiblockRecipeInput::new(
            input.items.clone(),
            input.fluids.clone(),
            Vec::new(),
        );
        assert!(!recipe.matches_resolved(
            &resolved,
            &host,
            &no_resource,
            "minecraft:overworld",
            false,
            UpgradeBonus::IDENTITY
        ));

        let efficiency = UpgradeBonus::new(1.5, 0.0);
        assert!(!recipe.matches_resolved(
            &resolved,
            &host,
            &input,
            "minecraft:overworld",
            false,
            efficiency
        ));
        let scaled_input = MultiblockRecipeInput::new(
            vec![Some(item_stack(&host, "minecraft:iron_ingot", 6))],
            vec![Some(fluid_stack(&host, "minecraft:water", 750))],
            vec![StoredResource::new("chemical", "tank", "mekanism:hydrogen", 150).unwrap()],
        );
        assert!(recipe.matches_resolved(
            &resolved,
            &host,
            &scaled_input,
            "minecraft:overworld",
            false,
            efficiency
        ));

        // Receita sem inputs nunca casa (multiblockRecipe.inputs.isEmpty()).
        let empty_recipe = recipe_with_inputs(vec![], vec![]);
        assert!(!empty_recipe.matches_resolved(
            &ResolvedIngredients::default(),
            &host,
            &input,
            "minecraft:overworld",
            false,
            UpgradeBonus::IDENTITY
        ));

        // Sem restricao de dimensao casa em qualquer dimensao.
        let anywhere = recipe_with_inputs(vec![item_input("minecraft:iron_ingot", 1)], vec![]);
        let anywhere_resolved = ResolvedIngredients {
            item: vec![resolved_item_keys(vec![iron])],
            fluid: vec![],
        };
        let one_iron = MultiblockRecipeInput::with_items_and_fluids(
            vec![Some(item_stack(&host, "minecraft:iron_ingot", 1))],
            vec![],
        );
        assert!(anywhere.matches_resolved(
            &anywhere_resolved,
            &host,
            &one_iron,
            "minecraft:the_end",
            false,
            UpgradeBonus::IDENTITY
        ));

        // `matches` usa o cache de ingredientes resolvidos; receita so de
        // recurso nao chama o parser de ingredientes do host.
        let resource_only =
            recipe_with_inputs(vec![resource_input("chemical", "mekanism:hydrogen", 100)], vec![]);
        let cached = resource_only.resolve_ingredients(&host);
        assert!(cached.is_empty());
        let resource_ok = MultiblockRecipeInput::new(
            vec![],
            vec![],
            vec![StoredResource::new("chemical", "tank", "mekanism:hydrogen", 100).unwrap()],
        );
        assert!(resource_only.matches(
            &host,
            &resource_ok,
            "minecraft:overworld",
            false,
            UpgradeBonus::IDENTITY
        ));
        assert!(!resource_only.matches(
            &host,
            &MultiblockRecipeInput::default(),
            "minecraft:overworld",
            false,
            UpgradeBonus::IDENTITY
        ));
        clear_ingredient_cache();
    }

    #[test]
    fn storage_helpers_follow_controller_rules() {
        let mut recipe = recipe_with_inputs(
            vec![
                RecipeIngredient::Energy(350),
                resource_input("chemical", "mekanism:hydrogen", 100),
            ],
            vec![],
        );
        recipe.outputs = vec![RecipeOutput::Resource(ResourceOutput {
            kind: "gas".into(),
            id: "mekanism:oxygen".into(),
            amount: 50,
            tank: "out".into(),
            chance: 1.0,
        })];
        assert_eq!(recipe.energy(), 350);
        assert!(!recipe.has_energy_storage_for(false));
        assert!(recipe.has_energy_storage_for(true));
        assert!(!recipe.has_storage_for(false, |_| true));
        assert!(!recipe.has_storage_for(true, |kind| kind == "chemical"));
        assert!(recipe.has_storage_for(true, |kind| kind == "chemical" || kind == "gas"));
        assert!(recipe.requires_space_to_start(|kind| {
            if kind == "gas" {
                Some(true)
            } else {
                Some(false)
            }
        }));
        assert!(!recipe.requires_space_to_start(|_| Some(false)));
        assert!(!recipe.requires_space_to_start(|kind| {
            if kind == "chemical" {
                Some(true)
            } else {
                None
            }
        }));
        assert!(!recipe.requires_space_to_start(|_| None));
        assert!(recipe.is_special());

        let plain = recipe_with_inputs(
            vec![resource_input("chemical", "mekanism:hydrogen", 1)],
            vec![],
        );
        assert!(plain.has_energy_storage_for(false));
        assert!(plain.has_storage_for(false, |kind| kind == "chemical"));
        assert!(!plain.has_storage_for(false, |kind| kind != "chemical"));
        assert!(!plain.requires_space_to_start(|_| Some(true)));

        let item_recipe = recipe_with_inputs(vec![item_input("minecraft:dirt", 1)], vec![]);
        assert!(!item_recipe.is_special());
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct TestEntity {
        id: u32,
        kind: &'static str,
    }

    fn entity_recipe(inputs_json: &str) -> MultiblockRecipe {
        let text = format!(
            r#"{{"definition":"test:machine","inputs":{inputs_json},"outputs":[{{"type":"energy","amount":1}}]}}"#
        );
        parse_recipe_json("test:entities", &text).expect("valid entity recipe")
    }

    #[test]
    fn entity_selectors_and_find_entity_inputs_follow_java() {
        let pig = EntityTypeSelector::Direct("minecraft:pig".into());
        assert_eq!(pig.direct(), Some("minecraft:pig"));
        assert_eq!(pig.tag(), None);
        assert!(pig.matches("minecraft:pig", |_, _| false));
        assert!(!pig.matches("minecraft:cow", |_, _| false));

        let skeletons = EntityTypeSelector::Tag("minecraft:skeletons".into());
        assert_eq!(skeletons.tag(), Some("minecraft:skeletons"));
        assert!(skeletons.matches("minecraft:skeleton", |kind, tag| {
            kind == "minecraft:skeleton" && tag == "minecraft:skeletons"
        }));
        assert!(!skeletons.matches("minecraft:zombie", |kind, tag| {
            kind == "minecraft:skeleton" && tag == "minecraft:skeletons"
        }));

        let direct_types = pig.resolve_types(|_| panic!("direct selector must not resolve tags"));
        assert_eq!(direct_types, vec!["minecraft:pig".to_string()]);
        let tag_types = skeletons.resolve_types(|tag| {
            assert_eq!(tag, "minecraft:skeletons");
            vec![
                "minecraft:skeleton".to_string(),
                "minecraft:wither_skeleton".to_string(),
            ]
        });
        assert_eq!(
            tag_types,
            vec![
                "minecraft:skeleton".to_string(),
                "minecraft:wither_skeleton".to_string(),
            ]
        );
        assert!(skeletons.resolve_types(|_| Vec::new()).is_empty());

        // Receita com 2 porcos (spawn S) e 1 esqueleto por tag.
        let recipe = entity_recipe(
            r##"[{"type":"entity","id":"minecraft:pig","spawn":"S","count":2},
                {"type":"entity","tag":"#minecraft:skeletons"}]"##,
        );
        let in_skeleton_tag = |kind: &str, tag: &str| {
            kind == "minecraft:skeleton" && tag == "minecraft:skeletons"
        };
        let matched = find_entity_inputs::<TestEntity, _, _, _>(
            &recipe,
            |input| {
                if input.spawn == "S" {
                    Some(vec![
                        TestEntity {
                            id: 1,
                            kind: "minecraft:pig",
                        },
                        TestEntity {
                            id: 2,
                            kind: "minecraft:pig",
                        },
                        TestEntity {
                            id: 3,
                            kind: "minecraft:cow",
                        },
                        TestEntity {
                            id: 4,
                            kind: "minecraft:pig",
                        },
                    ])
                } else if input.selector == EntityTypeSelector::Tag("minecraft:skeletons".into())
                {
                    Some(vec![
                        TestEntity {
                            id: 3,
                            kind: "minecraft:cow",
                        },
                        TestEntity {
                            id: 5,
                            kind: "minecraft:skeleton",
                        },
                        TestEntity {
                            id: 6,
                            kind: "minecraft:skeleton",
                        },
                    ])
                } else {
                    None
                }
            },
            |entity| entity.id != 2 && entity.id != 6,
            |selector, entity| selector.matches(entity.kind, in_skeleton_tag),
        )
        .expect("all entity inputs present");
        assert_eq!(
            matched.iter().map(|entity| entity.id).collect::<Vec<_>>(),
            vec![1, 4, 5]
        );

        // Entidade ja usada nao pode ser escolhida de novo em outro input.
        let reuse_recipe = entity_recipe(
            r#"[{"type":"entity","id":"minecraft:pig","count":1},
                {"type":"entity","id":"minecraft:pig","count":1}]"#,
        );
        let single_pig = || {
            Some(vec![TestEntity {
                id: 1,
                kind: "minecraft:pig",
            }])
        };
        let reuse = find_entity_inputs::<TestEntity, _, _, _>(
            &reuse_recipe,
            |_| single_pig(),
            |_| true,
            |selector, entity| selector.matches(entity.kind, |_, _| false),
        );
        assert_eq!(reuse, None);

        // Faltam entidades ou a area nao pode ser resolvida: None.
        let two_pigs = entity_recipe(r#"[{"type":"entity","id":"minecraft:pig","count":2}]"#);
        let only_one = find_entity_inputs::<TestEntity, _, _, _>(
            &two_pigs,
            |_| single_pig(),
            |_| true,
            |selector, entity| selector.matches(entity.kind, |_, _| false),
        );
        assert_eq!(only_one, None);
        let no_area = find_entity_inputs::<TestEntity, _, _, _>(
            &two_pigs,
            |_| None,
            |_| true,
            |selector, entity| selector.matches(entity.kind, |_, _| false),
        );
        assert_eq!(no_area, None);

        // Receita sem input de entidade nao chama os callbacks.
        let energy_only = recipe_with_inputs(vec![RecipeIngredient::Energy(1)], vec![]);
        let none = find_entity_inputs::<u32, _, _, _>(
            &energy_only,
            |_| panic!("no area should be queried"),
            |_| panic!("no entity should be checked"),
            |_, _| panic!("no selector should be tested"),
        );
        assert_eq!(none, Some(Vec::new()));
    }

    /// `MultiblockGameTests.assertEntityTagSelector`.
    #[test]
    fn entity_tag_selector_scenario_matches_java() {
        let undead = EntityTypeSelector::Tag("minecraft:undead".into());
        let in_undead = |kind: &str, tag: &str| {
            tag == "minecraft:undead"
                && matches!(kind, "minecraft:zombie" | "minecraft:skeleton")
        };
        assert!(undead.matches("minecraft:zombie", in_undead));
        assert!(undead.matches("minecraft:skeleton", in_undead));
        assert!(!undead.matches("minecraft:pig", in_undead));

        let resolved = undead.resolve_types(|tag| {
            assert_eq!(tag, "minecraft:undead");
            vec![
                "minecraft:zombie".to_string(),
                "minecraft:skeleton".to_string(),
            ]
        });
        assert!(!resolved.is_empty());
        assert!(resolved.contains(&"minecraft:zombie".to_string()));

        // `EntityTypeSelector.pick` com membros da tag: sempre escolhe um
        // membro valido (a tag real e' carregada pelo jogo; o host nao expoe
        // os membros, ver `processing::pick_entity_type_with`).
        let picked = crate::processing::pick_entity_type_with(
            &undead,
            |_| false,
            |_| resolved.clone(),
            |len| 0 % len,
        );
        assert_eq!(picked.as_deref(), Some("minecraft:zombie"));

        // `#infinity_nexus_multiblock:test_chickens` resolve para chicken.
        let tag_text = include_str!(
            "../data/infinity_nexus_multiblock/tags/entity_type/test_chickens.json"
        );
        let tag_json: Value = mod_api::serde_json::from_str(tag_text).expect("tag JSON");
        let members: Vec<String> = tag_json["values"]
            .as_array()
            .expect("values array")
            .iter()
            .filter_map(|value| value.as_str().map(str::to_string))
            .collect();
        let chickens = EntityTypeSelector::Tag("infinity_nexus_multiblock:test_chickens".into());
        let chicken_types = chickens.resolve_types(|tag| {
            assert_eq!(tag, "infinity_nexus_multiblock:test_chickens");
            members.clone()
        });
        assert!(chicken_types.contains(&"minecraft:chicken".to_string()));

        // Decode do JSON de entrada de receita com tag.
        let recipe = entity_recipe(r##"[{"type":"entity","tag":"#minecraft:undead"}]"##);
        assert!(matches!(
            recipe.inputs.first(),
            Some(RecipeIngredient::Entity(EntityIngredient { selector, .. }))
                if selector == &EntityTypeSelector::Tag("minecraft:undead".into())
        ));
        // O codec Rust so' decodifica JSON (nao ha' encoder de saida para
        // definicoes/ingredientes no SDK); o round-trip de entrada JSON e'
        // coberto pelo decode acima + `parse` do mesmo texto.
        let reencoded = parse_recipe_json(
            "test:entities",
            r##"{"definition":"test:machine","inputs":[{"type":"entity","tag":"#minecraft:undead"}],"outputs":[{"type":"energy","amount":1}]}"##,
        )
        .expect("re-parsed entity tag recipe");
        assert_eq!(reencoded.inputs, recipe.inputs);
    }

    #[test]
    fn recipes_received_invalidates_on_our_type_or_empty_list() {
        assert!(recipes_received_invalidates(&[]));
        assert!(recipes_received_invalidates(&[RECIPE_TYPE.to_string()]));
        assert!(recipes_received_invalidates(&[
            "minecraft:crafting".to_string(),
            RECIPE_TYPE.to_string(),
        ]));
        // Lista so com outros tipos: nossas receitas nao mudaram.
        assert!(!recipes_received_invalidates(&["minecraft:crafting".to_string()]));
    }
}
