//! Receitas de crafting do controlador geradas a partir das definicoes
//! (`ControllerRecipePack.java` + `api/MultiblockControllerRecipe.java`).
//!
//! O Java adiciona um data pack embutido cujos arquivos
//! `data/<ns>/recipe/controller/<path>.json` sao receitas shaped que produzem
//! o item `multiblock_controller` com o componente `multiblock_definition`
//! apontando para a definicao. As definicoes vem do jar do mod (aqui os JSONs
//! embutidos em `data/infinity_nexus_multiblock/multiblock/`) e, no Java,
//! tambem de `<gameDir>/kubejs/data/**` (sem API de filesystem no wasm; ver
//! `builtin_definitions`).
//!
//! No Horizon o equivalente ao `AddPackFindersEvent` e' o hook
//! `data_pack_files`: cada receita gerada entra como
//! `recipe/<namespace>:controller/<path>` (o formato de overlay do hook).
//! `generate_recipes` (receitas a partir de definicoes resolvidas) e' reusado
//! no reload/`datapack_sync` via [`generate_recipes_from_registry`],
//! [`controller_recipe_keys`] (chaves antigas/novas como no
//! `MultiblockDataReloader`), [`sync_generated_recipes`] e
//! [`reload_controller_recipes`] (que tambem calcula as chaves obsoletas de
//! `staleControllerRecipes`). O Horizon nao expoe um `RecipeManager` mutavel:
//! o reload apenas regenera, loga os avisos e confere quais ids gerados ja
//! estao em `minecraft:crafting`; os ausentes e obsoletos (definicoes de data
//! packs do mundo/removidas) entram no proximo carregamento de data pack, e
//! `data_pack_files` contribui so as definicoes embutidas do mod (KubeJS nao
//! tem filesystem no wasm).
//!
//! Paridade de JSON (P4-4): o Gson do Java preserva a ordem de insercao dos
//! objetos JSON e o `Map.copyOf(key)` de `MultiblockControllerRecipe` tem
//! ordem de iteracao nao especificada; o `serde_json` deste crate usa
//! `BTreeMap` (chaves ordenadas). A ordem das chaves de um objeto JSON nao
//! tem efeito no `RecipeManager`/codec: os bytes gerados de `key` saem
//! ordenados (canonico) e sao semanticamente iguais aos do Java (mesmos
//! valores, mesmo `pattern`, mesmo `result`). A unica diferenca observavel e'
//! a ordem da mensagem quando `recipe.key` tem mais de uma entrada invalida
//! (relatada na ordem ordenada, nao na ordem do arquivo) e o escape HTML do
//! Gson (`<`, `>`, `&`, `=`, `'`, U+2028/2029 viram `\uXXXX`); o JSON
//! parseado e' identico. O parser/gerador abaixo espelha o Java nos
//! comprimentos de `String` (UTF-16: `length()`/`charAt`) e na validacao
//! numerica de `schema_version`.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use mod_api::serde_json::{Map, Value};
use mod_api::{Host, Identifier};

use crate::definitions::parse;
use crate::definitions::registry;
use crate::definitions::types::{JsonObject, CURRENT_SCHEMA_VERSION};

pub const PACK_ID: &str = "infinity_nexus_multiblock:controller_recipes";
pub const PACK_NAME: &str = "Infinity Nexus Multiblock Controller Recipes";
pub const RECIPE_DIRECTORY: &str = "recipe";
pub const CONTROLLER_ITEM_ID: &str = "infinity_nexus_multiblock:multiblock_controller";
pub const DEFINITION_COMPONENT_ID: &str = "infinity_nexus_multiblock:multiblock_definition";

/// `MultiblockControllerRecipe`: padrao de ate 3x3 e mapa de simbolo ->
/// ingrediente (item ou `#tag`, ja normalizado com `trim`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerRecipe {
    pub pattern: Vec<String>,
    pub key: BTreeMap<char, String>,
}

impl ControllerRecipe {
    /// `MultiblockControllerRecipe.parse`. As mensagens de aviso sao
    /// exatamente as do Java e na mesma ordem de validacao; `None` para
    /// `null`/ausente sem aviso (o campo `recipe` e' opcional).
    pub fn parse(element: Option<&Value>, warning: &mut dyn FnMut(String)) -> Option<Self> {
        let Some(element) = element else {
            return None;
        };
        if element.is_null() {
            return None;
        }
        let Some(recipe) = element.as_object() else {
            warning("recipe must be an object".to_string());
            return None;
        };

        let Some(pattern_value) = recipe.get("pattern") else {
            warning("recipe.pattern must be an array".to_string());
            return None;
        };
        let Some(pattern_array) = pattern_value.as_array() else {
            warning("recipe.pattern must be an array".to_string());
            return None;
        };

        let mut pattern: Vec<String> = Vec::with_capacity(pattern_array.len());
        for row in pattern_array {
            let Some(row) = row.as_str() else {
                warning("recipe.pattern rows must be strings".to_string());
                return None;
            };
            pattern.push(row.to_string());
        }
        if pattern.is_empty() || pattern.len() > 3 {
            warning("recipe.pattern must contain between 1 and 3 rows".to_string());
            return None;
        }

        // Java usa `String.length()`/`charAt` (unidades UTF-16), nao pontos de
        // codigo Unicode.
        let width = pattern[0].encode_utf16().count();
        if !(1..=3).contains(&width) {
            warning("recipe.pattern rows must contain between 1 and 3 characters".to_string());
            return None;
        }

        let mut used_symbols: Vec<char> = Vec::new();
        for row in &pattern {
            if row.encode_utf16().count() != width {
                warning("recipe.pattern rows must have the same width".to_string());
                return None;
            }
            for symbol in row.chars() {
                if symbol != ' ' && !used_symbols.contains(&symbol) {
                    used_symbols.push(symbol);
                }
            }
        }
        if used_symbols.is_empty() {
            warning("recipe.pattern must contain at least one ingredient".to_string());
            return None;
        }

        let Some(key_value) = recipe.get("key") else {
            warning("recipe.key must be an object".to_string());
            return None;
        };
        let Some(key_object) = key_value.as_object() else {
            warning("recipe.key must be an object".to_string());
            return None;
        };

        let mut key: BTreeMap<char, String> = BTreeMap::new();
        for (symbol_text, value) in key_object {
            // `symbolText.length() != 1 || charAt(0) == ' '` no Java: um
            // surrogate par (ex.: emoji) tem length 2 e e' invalido.
            let mut chars = symbol_text.chars();
            let symbol = chars.next();
            let is_single = matches!((symbol, chars.next()), (Some(_), None));
            if !is_single || symbol == Some(' ') || symbol_text.encode_utf16().count() != 1 {
                warning(format!(
                    "recipe.key contains an invalid symbol '{symbol_text}'"
                ));
                return None;
            }
            let symbol = symbol.expect("single character");
            let Some(value) = value.as_str() else {
                warning(format!(
                    "recipe ingredient for '{symbol_text}' must be a string"
                ));
                return None;
            };
            let ingredient = trim_java(value);
            if !is_valid_ingredient(&ingredient) {
                warning(format!(
                    "recipe ingredient '{ingredient}' is not an item or tag id"
                ));
                return None;
            }
            key.insert(symbol, ingredient.to_string());
        }

        let key_symbols: HashSet<char> = key.keys().copied().collect();
        let used_set: HashSet<char> = used_symbols.iter().copied().collect();
        if key_symbols != used_set {
            warning("recipe.key symbols must match the symbols used by recipe.pattern".to_string());
            return None;
        }

        Some(Self { pattern, key })
    }
}

/// `String.trim` do Java: remove caracteres `<= ' '` das pontas.
fn trim_java(value: &str) -> &str {
    value.trim_matches(|c: char| (c as u32) <= 0x20)
}

/// `MultiblockControllerRecipe.isValidIngredient`: `#` opcional, nao vazio e
/// identificador valido (sem namespace usa `minecraft`). O `Identifier` do
/// Horizon aceita path vazio em `from_parts`, entao exigimos path nao vazio
/// como o `Identifier.tryParse` do Java.
fn is_valid_ingredient(value: &str) -> bool {
    let text = value.strip_prefix('#').unwrap_or(value);
    !text.is_empty()
        && Identifier::parse(text)
            .map(|id| !id.path().is_empty())
            .unwrap_or(false)
}

/// `MultiblockControllerRecipe.isValidIngredient` exposto para testes.
pub fn is_valid_ingredient_id(value: &str) -> bool {
    is_valid_ingredient(value)
}

/// `ControllerRecipePack.isCurrentSchema`: `schema_version` numerico cujo
/// `getAsInt` (intValue do Number do Gson) e' `CURRENT_SCHEMA_VERSION`.
pub fn is_current_schema(json: &JsonObject) -> bool {
    let Some(Value::Number(number)) = json.get("schema_version") else {
        return false;
    };
    let value = number
        .as_i64()
        .map(|value| value as i32)
        .or_else(|| number.as_f64().map(|value| value as i32));
    value == Some(CURRENT_SCHEMA_VERSION)
}

/// `ControllerRecipePack.createRecipeJson`: receita shaped 3x3 (ou menor)
/// com o resultado sendo o controlador + componente de definicao.
pub fn create_recipe_json(definition_id: &str, recipe: &ControllerRecipe) -> Value {
    let mut root = Map::new();
    root.insert(
        "type".to_string(),
        Value::String("minecraft:crafting_shaped".to_string()),
    );
    root.insert("category".to_string(), Value::String("misc".to_string()));
    root.insert(
        "pattern".to_string(),
        Value::Array(
            recipe
                .pattern
                .iter()
                .map(|row| Value::String(row.clone()))
                .collect(),
        ),
    );
    let mut key = Map::new();
    for (symbol, ingredient) in &recipe.key {
        key.insert(symbol.to_string(), Value::String(ingredient.clone()));
    }
    root.insert("key".to_string(), Value::Object(key));

    let mut components = Map::new();
    components.insert(
        DEFINITION_COMPONENT_ID.to_string(),
        Value::String(definition_id.to_string()),
    );
    let mut result = Map::new();
    result.insert(
        "id".to_string(),
        Value::String(CONTROLLER_ITEM_ID.to_string()),
    );
    result.insert("count".to_string(), Value::from(1));
    result.insert("components".to_string(), Value::Object(components));
    root.insert("result".to_string(), Value::Object(result));
    Value::Object(root)
}

/// Id do recurso da receita gerada (`Identifier.fromNamespaceAndPath(ns,
/// "recipe/controller/<path>.json")` do Java).
pub fn recipe_resource_id(definition_id: &Identifier) -> String {
    format!(
        "{}:{}/controller/{}.json",
        definition_id.namespace(),
        RECIPE_DIRECTORY,
        definition_id.path()
    )
}

/// Id da receita no `RecipeManager`/`ResourceKey<Recipe<?>>` do Java
/// (`Identifier.fromNamespaceAndPath(ns, "controller/<path>")`), sem o
/// diretorio `recipe/` nem `.json`.
pub fn controller_recipe_id(definition_id: &Identifier) -> String {
    format!(
        "{}:controller/{}",
        definition_id.namespace(),
        definition_id.path()
    )
}

/// Converte um id de recurso `ns:recipe/controller/<path>.json` no id de
/// receita do `RecipeManager` (`ns:controller/<path>`).
pub fn recipe_id_from_resource_id(resource_id: &str) -> Option<String> {
    let id = Identifier::parse(resource_id).ok()?;
    let path = id.path();
    let rest = path
        .strip_prefix("recipe/")?
        .strip_prefix("controller/")?
        .strip_suffix(".json")?;
    if rest.is_empty() || id.namespace().is_empty() {
        return None;
    }
    Some(format!("{}:controller/{rest}", id.namespace()))
}

/// Caminho de overlay do Horizon (`data_pack_files`) para um id de recurso
/// `ns:recipe/controller/<path>.json`: `recipe/ns:controller/<path>`.
pub fn overlay_path(resource_id: &str) -> Option<String> {
    let id = Identifier::parse(resource_id).ok()?;
    let path = id.path();
    let rest = path.strip_prefix("recipe/")?.strip_suffix(".json")?;
    if rest.is_empty() || id.namespace().is_empty() || !id.namespace().bytes().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-' | b'.')
    }) {
        return None;
    }
    Some(format!("recipe/{}:{rest}", id.namespace()))
}

/// `ControllerRecipePack.addRecipe`: exige `pattern` na raiz, schema atual e
/// `recipe` valido. Receitas geradas entram em `recipes` pelo id de recurso.
pub fn add_recipe(
    recipes: &mut BTreeMap<String, Vec<u8>>,
    id: &Identifier,
    json: &JsonObject,
) {
    if !json.contains_key("pattern") {
        return;
    }
    if !is_current_schema(json) {
        if json.contains_key("recipe") {
            log::warn!("Skipping controller recipe for {id}: unsupported schema_version");
        }
        return;
    }
    let recipe = ControllerRecipe::parse(json.get("recipe"), &mut |message| {
        log::warn!("Invalid controller recipe in {id}: {message}");
    });
    let Some(recipe) = recipe else {
        return;
    };
    let value = create_recipe_json(&id.to_string(), &recipe);
    match mod_api::serde_json::to_vec_pretty(&value) {
        Ok(bytes) => {
            recipes.insert(recipe_resource_id(id), bytes);
        }
        Err(error) => {
            log::error!("Failed to generate a controller recipe for {id}: {error}");
        }
    }
}

fn log_generated(recipes: &BTreeMap<String, Vec<u8>>) {
    if !recipes.is_empty() {
        log::debug!("Generated {} controller recipes", recipes.len());
    }
}

fn generate_recipes_from_iter<'a>(
    resolved_definitions: impl IntoIterator<Item = (&'a str, &'a JsonObject)>,
) -> BTreeMap<String, Vec<u8>> {
    let mut parsed: Vec<(Identifier, &JsonObject)> = Vec::new();
    for (id_text, json) in resolved_definitions {
        match Identifier::parse(id_text) {
            Ok(id) if !id.path().is_empty() => parsed.push((id, json)),
            _ => log::error!(
                "Failed to generate a controller recipe for {id_text}: invalid definition id"
            ),
        }
    }
    parsed.sort_by(|left, right| left.0.cmp(&right.0));
    let mut recipes = BTreeMap::new();
    for (id, json) in parsed {
        add_recipe(&mut recipes, &id, json);
    }
    log_generated(&recipes);
    recipes
}

/// `ControllerRecipePack.generateRecipes(Map<Identifier, JsonObject>)`:
/// receitas para definicoes ja resolvidas, em ordem de `Identifier` (o
/// `sorted()` do Java), chaveadas pelo id do recurso (string do `Identifier`).
pub fn generate_recipes(
    resolved_definitions: &BTreeMap<String, JsonObject>,
) -> BTreeMap<String, Vec<u8>> {
    generate_recipes_from_iter(
        resolved_definitions
            .iter()
            .map(|(id, json)| (id.as_str(), json)),
    )
}

/// `ControllerRecipePack.generateRecipes` sobre as definicoes resolvidas
/// atualmente publicadas no registro (o `MultiblockDefinitionLoader.resolvedFiles()`
/// passado ao `reloadRecipes` do `MultiblockDataReloader`).
pub fn generate_recipes_from_registry() -> BTreeMap<String, Vec<u8>> {
    let resolved = registry::resolved_files();
    generate_recipes_from_iter(
        resolved
            .iter()
            .map(|(id, json)| (id.as_str(), json.as_ref())),
    )
}

fn controller_recipe_keys_iter<'a>(
    definitions: impl IntoIterator<Item = (&'a str, &'a JsonObject)>,
) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for (id_text, json) in definitions {
        if !json.contains_key("recipe") {
            continue;
        }
        if let Ok(id) = Identifier::parse(id_text) {
            if !id.path().is_empty() && !id.namespace().is_empty() {
                keys.insert(controller_recipe_id(&id));
            }
        }
    }
    keys
}

/// `MultiblockDataReloader.controllerRecipeKeys`: ids de receita do
/// controlador (`ns:controller/<path>`) para as definicoes que declaram
/// `recipe` (mesmo que a receita seja invalida, como `json.has("recipe")`).
pub fn controller_recipe_keys(definitions: &BTreeMap<String, JsonObject>) -> BTreeSet<String> {
    controller_recipe_keys_iter(
        definitions
            .iter()
            .map(|(id, json)| (id.as_str(), json)),
    )
}

/// Como [`controller_recipe_keys`], sobre as definicoes resolvidas do registro.
pub fn controller_recipe_keys_from_registry() -> BTreeSet<String> {
    let resolved = registry::resolved_files();
    controller_recipe_keys_iter(
        resolved
            .iter()
            .map(|(id, json)| (id.as_str(), json.as_ref())),
    )
}

/// `staleControllerRecipes` do `MultiblockDataReloader.reload`: a uniao das
/// chaves das definicoes resolvidas antes e depois do reload (o Java remove
/// todas do `RecipeMap` e re-adiciona as receitas geradas).
pub fn stale_controller_recipe_keys(
    previous_resolved: &BTreeMap<String, JsonObject>,
    next_resolved: &BTreeMap<String, JsonObject>,
) -> BTreeSet<String> {
    let mut stale = controller_recipe_keys(previous_resolved);
    stale.extend(controller_recipe_keys(next_resolved));
    stale
}

/// Resultado do equivalente wasm de `MultiblockDataReloader.reloadRecipes`
/// para as receitas de controlador geradas: o Java as injeta no
/// `RecipeManager`; no Horizon nao ha `RecipeManager` mutavel, entao o reload
/// so gera, loga os avisos e confere quais ids gerados ja estao nas receitas
/// de crafting do motor (`Host::recipes_of_type("minecraft:crafting")`). As
/// ausentes entram no proximo carregamento de data pack (via
/// `data_pack_files`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControllerRecipeSync {
    /// Receitas geradas para as definicoes resolvidas atuais.
    pub generated: usize,
    /// Ids gerados que ja aparecem nas receitas de crafting do host.
    pub loaded: usize,
    /// Ids gerados que ainda nao estao no motor (entram no proximo load).
    pub missing: usize,
}

/// Resumo do reload de receitas de controlador
/// (`MultiblockDataReloader.reloadRecipes`): o [`ControllerRecipeSync`] mais as
/// chaves de controlador obsoletas que o Java remove do `RecipeMap` ao trocar
/// as receitas pelos ids antigos+novos (`staleControllerRecipes`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControllerReloadReport {
    pub sync: ControllerRecipeSync,
    /// Chaves de controlador (ids `ns:controller/<path>`) que existiam antes
    /// ou depois do reload e nao sao mais geradas (definicao removida ou sem
    /// `recipe`). O Java as remove do `RecipeMap`.
    pub stale: usize,
    /// Quantas dessas chaves obsoletas ainda aparecem no motor. Como o
    /// `RecipeManager` do Horizon e' somente leitura, elas so desaparecem no
    /// proximo carregamento de data pack (ou nunca, se nao houver override).
    pub stale_in_engine: usize,
}

const CRAFTING_RECIPE_TYPE: &str = "minecraft:crafting";

/// Conta as receitas geradas presentes/ausentes no conjunto de ids de receita
/// do motor (parte pura de [`sync_generated_recipes`]).
pub fn count_controller_recipe_sync(
    generated: &BTreeMap<String, Vec<u8>>,
    engine_ids: &BTreeSet<String>,
) -> ControllerRecipeSync {
    let mut loaded = 0usize;
    let mut missing = 0usize;
    for resource_id in generated.keys() {
        let Some(recipe_id) = recipe_id_from_resource_id(resource_id) else {
            missing += 1;
            continue;
        };
        if engine_ids.contains(&recipe_id) {
            loaded += 1;
        } else {
            missing += 1;
        }
    }
    ControllerRecipeSync {
        generated: generated.len(),
        loaded,
        missing,
    }
}

fn generated_controller_recipe_ids(generated: &BTreeMap<String, Vec<u8>>) -> BTreeSet<String> {
    generated
        .keys()
        .filter_map(|resource_id| recipe_id_from_resource_id(resource_id))
        .collect()
}

/// Parte pura de [`reload_controller_recipes`]: conta geradas/presentes e as
/// chaves obsoletas (`staleControllerRecipes` menos as regeneradas) que ainda
/// estao no motor.
pub fn plan_controller_reload(
    generated: &BTreeMap<String, Vec<u8>>,
    previous_resolved: &BTreeMap<String, JsonObject>,
    next_resolved: &BTreeMap<String, JsonObject>,
    engine_ids: &BTreeSet<String>,
) -> ControllerReloadReport {
    let stale_keys = stale_controller_recipe_keys(previous_resolved, next_resolved);
    let generated_ids = generated_controller_recipe_ids(generated);
    let stale_only: Vec<&String> = stale_keys
        .iter()
        .filter(|key| !generated_ids.contains(*key))
        .collect();
    let stale_in_engine = stale_only
        .iter()
        .filter(|key| engine_ids.contains(key.as_str()))
        .count();
    ControllerReloadReport {
        sync: count_controller_recipe_sync(generated, engine_ids),
        stale: stale_only.len(),
        stale_in_engine,
    }
}

fn log_controller_reload(report: &ControllerReloadReport) {
    if report.sync.missing > 0 {
        log::debug!(
            "Generated controller recipes not in the recipe manager yet ({} of {}); they enter on the next data load",
            report.sync.missing,
            report.sync.generated
        );
    }
    if report.stale_in_engine > 0 {
        log::debug!(
            "Stale controller recipes remain in the recipe manager ({} of {}); Horizon's recipe table cannot be changed at runtime",
            report.stale_in_engine,
            report.stale
        );
    }
}

/// Gera as receitas de controlador a partir do registro resolvido e confere
/// a presenca delas nas receitas de crafting do host. Nao altera o
/// `RecipeManager` (sem API mutavel no Horizon); ver [`ControllerRecipeSync`].
pub fn sync_generated_recipes(host: &dyn Host) -> ControllerRecipeSync {
    let generated = generate_recipes_from_registry();
    let engine = host.recipes_of_type(CRAFTING_RECIPE_TYPE);
    let engine_ids: BTreeSet<String> = engine
        .iter()
        .map(|recipe| recipe.id.clone())
        .collect();
    let sync = count_controller_recipe_sync(&generated, &engine_ids);
    log_controller_reload(&ControllerReloadReport {
        sync,
        stale: 0,
        stale_in_engine: 0,
    });
    sync
}

/// Equivalente Horizon de `MultiblockDataReloader.reloadRecipes` para as
/// receitas de controlador ao publicar definicoes resolvidas: regenera a
/// partir de `next_resolved`, compara as chaves obsoletas da uniao
/// antes/depois com as receitas de crafting do host e loga avisos. O
/// `RecipeManager` nao e' reescrito: as receitas ausentes/stale so mudam no
/// motor no proximo carregamento de data pack.
pub fn reload_controller_recipes(
    host: &dyn Host,
    previous_resolved: &BTreeMap<String, JsonObject>,
    next_resolved: &BTreeMap<String, JsonObject>,
) -> ControllerReloadReport {
    let generated = generate_recipes(next_resolved);
    let engine = host.recipes_of_type(CRAFTING_RECIPE_TYPE);
    let engine_ids: BTreeSet<String> = engine
        .iter()
        .map(|recipe| recipe.id.clone())
        .collect();
    let report = plan_controller_reload(
        &generated,
        previous_resolved,
        next_resolved,
        &engine_ids,
    );
    log_controller_reload(&report);
    report
}

/// `ControllerRecipePack.definitionId`: caminho relativo
/// `data/<ns>/multiblock/<path>.json` -> id (namespace e path validos, path
/// nao vazio). `None` para outros caminhos/ids invalidos, sem log como no
/// Java.
pub fn definition_id_from_relative_path(relative_path: &str) -> Option<Identifier> {
    let rest = relative_path.strip_prefix("data/")?;
    let rest = rest.strip_suffix(".json")?;
    let (namespace, remainder) = rest.split_once('/')?;
    if namespace.is_empty() {
        return None;
    }
    let definition_path = remainder.strip_prefix("multiblock/")?;
    if definition_path.is_empty() || namespace == ".." {
        return None;
    }
    let id = Identifier::from_parts(namespace, definition_path).ok()?;
    if id.namespace().is_empty() || id.path().is_empty() {
        return None;
    }
    Some(id)
}

/// Definicoes do proprio mod, embutidas como o `visitContent("data", ...)`
/// do `ControllerRecipePack.readModDefinitions` le o jar. O KubeJS
/// (`<gameDir>/kubejs/data/**`) nao tem equivalente no wasm (sem API de
/// filesystem), entao essas definicoes ficam de fora; ver 9.50.
pub fn builtin_definitions() -> BTreeMap<Identifier, JsonObject> {
    const FILES: [&str; 10] = [
        "astrolabo",
        "fabrica_de_voxel_cube",
        "fluid_test",
        "fussion_reactor",
        "hephaestus_altar",
        "model_test",
        "obsidian_furnace",
        "steam_generator",
        "teste_render",
        "teste_size",
    ];
    let mut files = BTreeMap::new();
    for name in FILES {
        let text = match name {
            "astrolabo" => include_str!("../data/infinity_nexus_multiblock/multiblock/astrolabo.json"),
            "fabrica_de_voxel_cube" => {
                include_str!("../data/infinity_nexus_multiblock/multiblock/fabrica_de_voxel_cube.json")
            }
            "fluid_test" => {
                include_str!("../data/infinity_nexus_multiblock/multiblock/fluid_test.json")
            }
            "fussion_reactor" => {
                include_str!("../data/infinity_nexus_multiblock/multiblock/fussion_reactor.json")
            }
            "hephaestus_altar" => {
                include_str!("../data/infinity_nexus_multiblock/multiblock/hephaestus_altar.json")
            }
            "model_test" => {
                include_str!("../data/infinity_nexus_multiblock/multiblock/model_test.json")
            }
            "obsidian_furnace" => {
                include_str!("../data/infinity_nexus_multiblock/multiblock/obsidian_furnace.json")
            }
            "steam_generator" => {
                include_str!("../data/infinity_nexus_multiblock/multiblock/steam_generator.json")
            }
            "teste_render" => {
                include_str!("../data/infinity_nexus_multiblock/multiblock/teste_render.json")
            }
            "teste_size" => {
                include_str!("../data/infinity_nexus_multiblock/multiblock/teste_size.json")
            }
            _ => continue,
        };
        let relative = format!("data/infinity_nexus_multiblock/multiblock/{name}.json");
        let Some(id) = definition_id_from_relative_path(&relative) else {
            log::warn!("Ignoring builtin multiblock definition path {relative}");
            continue;
        };
        let value: Value = match mod_api::serde_json::from_str(text) {
            Ok(value) => value,
            Err(error) => {
                log::error!("Failed to read multiblock definition {id}: {error}");
                continue;
            }
        };
        let Value::Object(json) = value else {
            log::warn!("Multiblock definition {id} is not a JSON object");
            continue;
        };
        files.insert(id, json);
    }
    files
}

/// `ControllerRecipePack.buildRecipes` sobre um conjunto de arquivos crus:
/// ordena por `Identifier`, ignora templates, resolve `extends`/`family` e
/// gera as receitas. Erros por arquivo sao logados e pulados, como no Java.
pub fn build_recipes_from_files(
    files: &BTreeMap<Identifier, JsonObject>,
) -> BTreeMap<String, Vec<u8>> {
    let mut owned: Vec<Identifier> = files.keys().cloned().collect();
    owned.sort();
    let mut resolved: BTreeMap<Identifier, JsonObject> = BTreeMap::new();
    let mut recipes: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for id in owned {
        let Some(original) = files.get(&id) else {
            continue;
        };
        match parse::is_template(original) {
            Err(message) => {
                log::error!("Failed to generate a controller recipe for {id}: {message}");
                continue;
            }
            Ok(true) => continue,
            Ok(false) => {}
        }
        match parse::resolve_files(&id, files, &mut resolved, &mut HashSet::new()) {
            Ok(json) => add_recipe(&mut recipes, &id, &json),
            Err(message) => {
                log::error!("Failed to generate a controller recipe for {id}: {message}");
            }
        }
    }
    log_generated(&recipes);
    recipes
}

/// `ControllerRecipePack.buildRecipes`: definicoes embutidas do mod (KubeJS
/// ausente no wasm, documentado em [`builtin_definitions`]).
pub fn build_recipes() -> BTreeMap<String, Vec<u8>> {
    build_recipes_from_files(&builtin_definitions())
}

/// Arquivos `(path, bytes)` para o hook `data_pack_files` do Horizon.
pub fn data_pack_files() -> Vec<(String, Vec<u8>)> {
    build_recipes()
        .into_iter()
        .filter_map(|(resource_id, bytes)| {
            let path = overlay_path(&resource_id)?;
            Some((path, bytes))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use mod_api::prelude::RecipesHost;
    use mod_api::serde_json::json;
    use mod_api::{Backend, BackendRef, FluidIngredient, Ingredient, ItemStack, Recipe, RecipeBookCategory, RecipeJsonError};

    fn parse_with_warnings(value: Value) -> (Option<ControllerRecipe>, Vec<String>) {
        let mut warnings = Vec::new();
        let recipe = ControllerRecipe::parse(Some(&value), &mut |message| {
            warnings.push(message);
        });
        (recipe, warnings)
    }

    fn parse_error(value: Value) -> String {
        let (recipe, warnings) = parse_with_warnings(value);
        assert!(recipe.is_none(), "esperava erro, veio {recipe:?}");
        assert_eq!(warnings.len(), 1, "um aviso por erro: {warnings:?}");
        warnings.into_iter().next().unwrap_or_default()
    }

    fn expect_recipe(value: Value) -> ControllerRecipe {
        let (recipe, warnings) = parse_with_warnings(value);
        assert!(warnings.is_empty(), "avisos inesperados: {warnings:?}");
        recipe.expect("receita valida")
    }

    #[test]
    fn parse_accepts_valid_recipe_and_trims_ingredients() {
        let recipe = expect_recipe(json!({
            "pattern": [" A ", "ABA"],
            "key": {
                "A": "  minecraft:gold_ingot  ",
                "B": "#minecraft:planks"
            }
        }));
        assert_eq!(recipe.pattern, vec![" A ", "ABA"]);
        assert_eq!(recipe.key.len(), 2);
        assert_eq!(recipe.key[&'A'], "minecraft:gold_ingot");
        assert_eq!(recipe.key[&'B'], "#minecraft:planks");

        // 1x1, 3 linhas e espacos internos sao permitidos.
        let small = expect_recipe(json!({ "pattern": ["X"], "key": { "X": "stick" } }));
        assert_eq!(small.pattern, vec!["X"]);
        assert_eq!(small.key[&'X'], "stick");
        let three = expect_recipe(json!({
            "pattern": ["A B", " C ", "D  "],
            "key": {
                "A": "minecraft:stone",
                "B": "minecraft:dirt",
                "C": "minecraft:sand",
                "D": "minecraft:gravel"
            }
        }));
        assert_eq!(three.pattern.len(), 3);
    }

    #[test]
    fn parse_returns_none_for_null_without_warning() {
        let mut warnings = Vec::new();
        assert!(ControllerRecipe::parse(None, &mut |m| warnings.push(m)).is_none());
        assert!(
            ControllerRecipe::parse(Some(&Value::Null), &mut |m| warnings.push(m)).is_none()
        );
        assert!(warnings.is_empty());
    }

    #[test]
    fn parse_reports_exact_java_messages_in_order() {
        assert_eq!(parse_error(json!("x")), "recipe must be an object");
        assert_eq!(parse_error(json!([1, 2])), "recipe must be an object");
        assert_eq!(parse_error(json!({})), "recipe.pattern must be an array");
        assert_eq!(
            parse_error(json!({ "pattern": "ABA" })),
            "recipe.pattern must be an array"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["A", 1] })),
            "recipe.pattern rows must be strings"
        );
        assert_eq!(
            parse_error(json!({ "pattern": [] })),
            "recipe.pattern must contain between 1 and 3 rows"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["A", "A", "A", "A"] })),
            "recipe.pattern must contain between 1 and 3 rows"
        );
        assert_eq!(
            parse_error(json!({ "pattern": [""] })),
            "recipe.pattern rows must contain between 1 and 3 characters"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["ABCD"] })),
            "recipe.pattern rows must contain between 1 and 3 characters"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["AB", "A"] })),
            "recipe.pattern rows must have the same width"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["   ", "  "] })),
            "recipe.pattern rows must have the same width"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["   "] })),
            "recipe.pattern must contain at least one ingredient"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["A"] })),
            "recipe.key must be an object"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["A"], "key": ["x"] })),
            "recipe.key must be an object"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["A"], "key": { "AB": "minecraft:stone" } })),
            "recipe.key contains an invalid symbol 'AB'"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["A"], "key": { " ": "minecraft:stone" } })),
            "recipe.key contains an invalid symbol ' '"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["A"], "key": { "A": 1 } })),
            "recipe ingredient for 'A' must be a string"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["A"], "key": { "A": "" } })),
            "recipe ingredient '' is not an item or tag id"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["A"], "key": { "A": "Bad Id" } })),
            "recipe ingredient 'Bad Id' is not an item or tag id"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["A"], "key": { "A": "#" } })),
            "recipe ingredient '#' is not an item or tag id"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["A"], "key": { "A": "minecraft:" } })),
            "recipe ingredient 'minecraft:' is not an item or tag id"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["A"], "key": {} })),
            "recipe.key symbols must match the symbols used by recipe.pattern"
        );
        assert_eq!(
            parse_error(json!({ "pattern": ["A"], "key": { "A": "minecraft:stone", "B": "minecraft:dirt" } })),
            "recipe.key symbols must match the symbols used by recipe.pattern"
        );
        // Validacao do pattern vem antes da key: pattern invalido + key
        // invalida reporta o pattern.
        assert_eq!(
            parse_error(json!({ "pattern": "nope", "key": 1 })),
            "recipe.pattern must be an array"
        );
    }

    #[test]
    fn ingredient_validity_matches_java() {
        assert!(is_valid_ingredient_id("minecraft:gold_ingot"));
        assert!(is_valid_ingredient_id("#minecraft:planks"));
        assert!(is_valid_ingredient_id("stick"));
        assert!(is_valid_ingredient_id("mymod:item_1"));
        assert!(!is_valid_ingredient_id(""));
        assert!(!is_valid_ingredient_id("#"));
        assert!(!is_valid_ingredient_id("minecraft:"));
        assert!(!is_valid_ingredient_id(":"));
        assert!(!is_valid_ingredient_id("##minecraft:planks"));
        assert!(!is_valid_ingredient_id("Bad Id"));
        assert!(!is_valid_ingredient_id("Minecraft:stone"));
    }

    #[test]
    fn current_schema_requires_numeric_get_as_int_equals_current() {
        assert_eq!(CURRENT_SCHEMA_VERSION, 2);
        assert!(is_current_schema(&json!({ "schema_version": 2 }).as_object().unwrap().clone()));
        assert!(is_current_schema(&json!({ "schema_version": 2.0 }).as_object().unwrap().clone()));
        // Gson getAsInt -> intValue(): 2.9 trunca para 2.
        assert!(is_current_schema(&json!({ "schema_version": 2.9 }).as_object().unwrap().clone()));
        assert!(!is_current_schema(&json!({ "schema_version": 1 }).as_object().unwrap().clone()));
        assert!(!is_current_schema(&json!({ "schema_version": 3 }).as_object().unwrap().clone()));
        assert!(!is_current_schema(&json!({ "schema_version": "2" }).as_object().unwrap().clone()));
        assert!(!is_current_schema(&json!({ "schema_version": true }).as_object().unwrap().clone()));
        assert!(!is_current_schema(&json!({}).as_object().unwrap().clone()));
    }

    #[test]
    fn create_recipe_json_matches_java_shape() {
        let recipe = ControllerRecipe {
            pattern: vec!["ABA".to_string(), "BCB".to_string(), "ABA".to_string()],
            key: BTreeMap::from([
                ('A', "minecraft:gold_ingot".to_string()),
                ('B', "minecraft:ender_pearl".to_string()),
                ('C', "minecraft:redstone_block".to_string()),
            ]),
        };
        let value = create_recipe_json("infinity_nexus_multiblock:fabrica_de_voxel_cube", &recipe);
        assert_eq!(value["type"], "minecraft:crafting_shaped");
        assert_eq!(value["category"], "misc");
        assert_eq!(value["pattern"], json!(["ABA", "BCB", "ABA"]));
        assert_eq!(
            value["key"],
            json!({
                "A": "minecraft:gold_ingot",
                "B": "minecraft:ender_pearl",
                "C": "minecraft:redstone_block"
            })
        );
        assert_eq!(value["result"]["id"], CONTROLLER_ITEM_ID);
        assert_eq!(value["result"]["count"], 1);
        assert_eq!(
            value["result"]["components"][DEFINITION_COMPONENT_ID],
            "infinity_nexus_multiblock:fabrica_de_voxel_cube"
        );
        // Chaves do topo e do result como no Java.
        let root_keys: Vec<&String> = value.as_object().unwrap().keys().collect();
        assert_eq!(root_keys.len(), 5);
        for key in ["type", "category", "pattern", "key", "result"] {
            assert!(value.get(key).is_some(), "chave {key}");
        }
        let result_keys: Vec<&String> = value["result"].as_object().unwrap().keys().collect();
        assert_eq!(result_keys.len(), 3);
        for key in ["id", "count", "components"] {
            assert!(value["result"].get(key).is_some(), "result.{key}");
        }

        // Serializacao pretty (UTF-8, 2 espacos) ida e volta.
        let bytes = mod_api::serde_json::to_vec_pretty(&value).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.contains("\n  \"category\": \"misc\""));
        let reparsed: Value = mod_api::serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reparsed, value);
    }

    #[test]
    fn add_recipe_requires_pattern_and_current_schema() {
        let id = Identifier::parse("infinity_nexus_multiblock:test").unwrap();
        let valid_recipe = json!({
            "pattern": ["A"],
            "key": { "A": "minecraft:stone" }
        });

        // Sem `pattern` na raiz: ignora mesmo com recipe/schema validos.
        let mut recipes = BTreeMap::new();
        add_recipe(
            &mut recipes,
            &id,
            json!({ "schema_version": 2, "recipe": valid_recipe })
                .as_object()
                .unwrap(),
        );
        assert!(recipes.is_empty());

        // Schema antigo/ausente: ignora com ou sem `recipe`.
        for json_value in [
            json!({ "schema_version": 1, "pattern": ["A"], "recipe": valid_recipe }),
            json!({ "pattern": ["A"], "recipe": valid_recipe }),
        ] {
            let mut recipes = BTreeMap::new();
            add_recipe(&mut recipes, &id, json_value.as_object().unwrap());
            assert!(recipes.is_empty());
        }

        // Schema atual sem `recipe`: `parse(null)` e' None, sem receita.
        let mut recipes = BTreeMap::new();
        add_recipe(
            &mut recipes,
            &id,
            json!({ "schema_version": 2, "pattern": ["A"] })
                .as_object()
                .unwrap(),
        );
        assert!(recipes.is_empty());

        // Schema atual com recipe invalida: ignora.
        let mut recipes = BTreeMap::new();
        add_recipe(
            &mut recipes,
            &id,
            json!({ "schema_version": 2, "pattern": ["A"], "recipe": { "pattern": [] } })
                .as_object()
                .unwrap(),
        );
        assert!(recipes.is_empty());

        // Valida: chave = id do recurso `ns:recipe/controller/<path>.json`.
        let mut recipes = BTreeMap::new();
        add_recipe(
            &mut recipes,
            &id,
            json!({ "schema_version": 2, "pattern": ["A"], "recipe": valid_recipe })
                .as_object()
                .unwrap(),
        );
        assert_eq!(
            recipes.keys().collect::<Vec<_>>(),
            vec![&"infinity_nexus_multiblock:recipe/controller/test.json".to_string()]
        );
        let parsed: Value = mod_api::serde_json::from_slice(&recipes.values().next().unwrap()).unwrap();
        assert_eq!(
            parsed["result"]["components"][DEFINITION_COMPONENT_ID],
            "infinity_nexus_multiblock:test"
        );
    }

    #[test]
    fn build_recipes_resolves_extends_templates_and_overrides() {
        let mut files: BTreeMap<Identifier, JsonObject> = BTreeMap::new();
        let id = |text: &str| Identifier::parse(text).unwrap();
        let insert = |files: &mut BTreeMap<Identifier, JsonObject>, name: &str, value: Value| {
            let Value::Object(json) = value else {
                panic!("objeto");
            };
            files.insert(id(name), json);
        };
        insert(
            &mut files,
            "mymod:base",
            json!({
                "schema_version": 2,
                "template": true,
                "pattern": { "anchor": "A", "layers": [] },
                "recipe": {
                    "pattern": ["A"],
                    "key": { "A": "minecraft:stone" }
                }
            }),
        );
        insert(
            &mut files,
            "mymod:child",
            json!({
                "extends": "mymod:base",
                "recipe": {
                    "pattern": ["AB", "BA"],
                    "key": { "A": "minecraft:iron_ingot", "B": "#minecraft:planks" }
                }
            }),
        );
        insert(
            &mut files,
            "mymod:no_recipe",
            json!({
                "extends": "mymod:base"
            }),
        );
        insert(
            &mut files,
            "mymod:old",
            json!({
                "schema_version": 1,
                "pattern": { "anchor": "A", "layers": [] },
                "recipe": { "pattern": ["A"], "key": { "A": "minecraft:stone" } }
            }),
        );
        insert(
            &mut files,
            "mymod:broken",
            json!({
                "extends": "mymod:missing",
                "pattern": { "anchor": "A", "layers": [] }
            }),
        );
        insert(
            &mut files,
            "other:aaa",
            json!({
                "schema_version": 2,
                "pattern": { "anchor": "A", "layers": [] },
                "recipe": { "pattern": ["X"], "key": { "X": "minecraft:apple" } }
            }),
        );

        let recipes = build_recipes_from_files(&files);
        let keys: Vec<&String> = recipes.keys().collect();
        // Ordem de Identifier do Java nao importa no resultado (BTreeMap por
        // string): so child e other:aaa geram receita. mymod:base e' template
        // (pulado antes de resolver), mymod:no_recipe herda recipe do base
        // (o template so e' pulado quando o proprio arquivo e' template),
        // mymod:old e' schema antigo e broken falha ao resolver o pai.
        assert_eq!(
            keys,
            vec![
                &"mymod:recipe/controller/child.json".to_string(),
                &"mymod:recipe/controller/no_recipe.json".to_string(),
                &"other:recipe/controller/aaa.json".to_string(),
            ]
        );

        let child: Value =
            mod_api::serde_json::from_slice(&recipes["mymod:recipe/controller/child.json"]).unwrap();
        assert_eq!(child["pattern"], json!(["AB", "BA"]));
        assert_eq!(
            child["result"]["components"][DEFINITION_COMPONENT_ID],
            "mymod:child"
        );
        assert_eq!(child["key"]["B"], "#minecraft:planks");

        let inherited: Value = mod_api::serde_json::from_slice(
            &recipes["mymod:recipe/controller/no_recipe.json"],
        )
        .unwrap();
        assert_eq!(inherited["pattern"], json!(["A"]));
        assert_eq!(
            inherited["result"]["components"][DEFINITION_COMPONENT_ID],
            "mymod:no_recipe"
        );
    }

    #[test]
    fn generate_recipes_sorts_identifiers_and_skips_invalid() {
        let mut resolved: BTreeMap<String, JsonObject> = BTreeMap::new();
        let entry = |recipe_value: &str| -> JsonObject {
            json!({
                "schema_version": 2,
                "pattern": { "anchor": "A", "layers": [] },
                "recipe": { "pattern": ["A"], "key": { "A": recipe_value } }
            })
            .as_object()
            .unwrap()
            .clone()
        };
        resolved.insert("mymod:zeta".to_string(), entry("minecraft:stone"));
        resolved.insert("mymod:alpha".to_string(), entry("minecraft:dirt"));
        resolved.insert("other:beta".to_string(), entry("minecraft:sand"));
        // Sem `pattern` na raiz: ignorado.
        resolved.insert(
            "mymod:no_pattern".to_string(),
            json!({ "schema_version": 2, "recipe": { "pattern": ["A"], "key": { "A": "minecraft:stone" } } })
                .as_object()
                .unwrap()
                .clone(),
        );
        // Id invalido: logado e ignorado.
        resolved.insert("Bad Id".to_string(), entry("minecraft:stone"));

        let recipes = generate_recipes(&resolved);
        assert_eq!(
            recipes.keys().cloned().collect::<Vec<_>>(),
            vec![
                "mymod:recipe/controller/alpha.json",
                "mymod:recipe/controller/zeta.json",
                "other:recipe/controller/beta.json",
            ]
        );
        for recipe in recipes.values() {
            let value: Value = mod_api::serde_json::from_slice(recipe).unwrap();
            assert_eq!(value["result"]["id"], CONTROLLER_ITEM_ID);
        }
    }

    #[test]
    fn definition_id_parses_only_data_multiblock_json_paths() {
        let id = definition_id_from_relative_path(
            "data/infinity_nexus_multiblock/multiblock/fabrica_de_voxel_cube.json",
        )
        .expect("id valido");
        assert_eq!(id.to_string(), "infinity_nexus_multiblock:fabrica_de_voxel_cube");
        assert_eq!(
            definition_id_from_relative_path("data/mymod/multiblock/nested/deep.json")
                .map(|id| id.to_string())
                .as_deref(),
            Some("mymod:nested/deep")
        );
        for invalid in [
            "assets/mymod/multiblock/x.json",
            "data/mymod/multiblock/x.txt",
            "data/mymod/recipe/x.json",
            "data/mymod/multiblock/.json",
            "data/mymod/multiblock/x.json/more",
            "data//multiblock/x.json",
            "data/Bad/multiblock/x.json",
            "data/mymod/multiblock/Bad Path.json",
            "multiblock/x.json",
        ] {
            assert_eq!(
                definition_id_from_relative_path(invalid),
                None,
                "caminho invalido: {invalid}"
            );
        }
        // `definitionPath` do Java aceita `..` no path? Horizon rejeita `..`
        // como namespace, nao como path; o importante e' nao aceitar namespace.
        assert_eq!(definition_id_from_relative_path("data/../multiblock/x.json"), None);
    }

    #[test]
    fn recipe_resource_id_and_overlay_path_match_java_and_horizon() {
        let id = Identifier::parse("infinity_nexus_multiblock:fabrica_de_voxel_cube").unwrap();
        let resource = recipe_resource_id(&id);
        assert_eq!(
            resource,
            "infinity_nexus_multiblock:recipe/controller/fabrica_de_voxel_cube.json"
        );
        assert_eq!(
            overlay_path(&resource).as_deref(),
            Some("recipe/infinity_nexus_multiblock:controller/fabrica_de_voxel_cube")
        );
        assert_eq!(
            overlay_path("mymod:recipe/controller/nested/deep.json").as_deref(),
            Some("recipe/mymod:controller/nested/deep")
        );
        assert_eq!(overlay_path("mymod:recipe/controller/x.txt"), None);
        assert_eq!(overlay_path("mymod:item/controller/x.json"), None);
        assert_eq!(overlay_path("mymod:recipe/.json"), None);
        assert_eq!(overlay_path("Bad Id:recipe/controller/x.json"), None);
    }

    #[test]
    fn controller_recipe_id_keys_and_stale_union_match_java() {
        let id = Identifier::parse("infinity_nexus_multiblock:fabrica_de_voxel_cube").unwrap();
        assert_eq!(
            controller_recipe_id(&id),
            "infinity_nexus_multiblock:controller/fabrica_de_voxel_cube"
        );
        assert_eq!(
            recipe_id_from_resource_id(
                "infinity_nexus_multiblock:recipe/controller/fabrica_de_voxel_cube.json"
            )
            .as_deref(),
            Some("infinity_nexus_multiblock:controller/fabrica_de_voxel_cube")
        );
        assert_eq!(
            recipe_id_from_resource_id("mymod:recipe/controller/nested/deep.json").as_deref(),
            Some("mymod:controller/nested/deep")
        );
        // Na raiz `recipe` tem que estar no diretorio `controller/`.
        assert_eq!(
            recipe_id_from_resource_id("mymod:recipe/controller.json"),
            None
        );
        assert_eq!(recipe_id_from_resource_id("mymod:controller/x.json"), None);
        assert_eq!(recipe_id_from_resource_id("Bad Id:recipe/controller/x.json"), None);

        let obj = |value: Value| -> JsonObject {
            value.as_object().expect("objeto").clone()
        };
        let mut previous: BTreeMap<String, JsonObject> = BTreeMap::new();
        previous.insert("mymod:old".to_string(), obj(json!({ "recipe": {} })));
        previous.insert("mymod:kept".to_string(), obj(json!({ "recipe": null })));
        previous.insert(
            "mymod:nested/deep".to_string(),
            obj(json!({ "recipe": { "pattern": [] } })),
        );
        // Sem `recipe`: nao entra nas chaves (mesmo com `pattern`).
        previous.insert("mymod:no_recipe".to_string(), obj(json!({ "pattern": [] })));
        // Id invalido e' ignorado.
        previous.insert("Bad Id".to_string(), obj(json!({ "recipe": {} })));

        let keys = controller_recipe_keys(&previous);
        assert_eq!(
            keys.into_iter().collect::<Vec<_>>(),
            vec![
                "mymod:controller/kept".to_string(),
                "mymod:controller/nested/deep".to_string(),
                "mymod:controller/old".to_string(),
            ]
        );

        let mut next: BTreeMap<String, JsonObject> = BTreeMap::new();
        next.insert("mymod:kept".to_string(), obj(json!({ "recipe": {} })));
        next.insert("mymod:added".to_string(), obj(json!({ "recipe": {} })));
        // `old` sumiu: continua no stale (uniao antes/depois, como o Java).
        let stale = stale_controller_recipe_keys(&previous, &next);
        assert_eq!(
            stale.into_iter().collect::<Vec<_>>(),
            vec![
                "mymod:controller/added".to_string(),
                "mymod:controller/kept".to_string(),
                "mymod:controller/nested/deep".to_string(),
                "mymod:controller/old".to_string(),
            ]
        );
    }

    #[test]
    fn count_controller_recipe_sync_reports_loaded_and_missing() {
        let mut resolved: BTreeMap<String, JsonObject> = BTreeMap::new();
        for (id, ingredient) in [
            ("mymod:alpha", "minecraft:stone"),
            ("mymod:beta", "minecraft:dirt"),
            ("mymod:no_recipe", "minecraft:sand"),
        ] {
            let value = if id == "mymod:no_recipe" {
                json!({ "schema_version": 2, "pattern": {} })
            } else {
                json!({
                    "schema_version": 2,
                    "pattern": {},
                    "recipe": { "pattern": ["A"], "key": { "A": ingredient } }
                })
            };
            resolved.insert(
                id.to_string(),
                value.as_object().expect("objeto").clone(),
            );
        }
        let generated = generate_recipes(&resolved);
        assert_eq!(generated.len(), 2);

        let mut engine_ids: BTreeSet<String> = BTreeSet::new();
        engine_ids.insert("mymod:controller/alpha".to_string());
        engine_ids.insert("minecraft:some_other_recipe".to_string());
        let sync = count_controller_recipe_sync(&generated, &engine_ids);
        assert_eq!(
            sync,
            ControllerRecipeSync {
                generated: 2,
                loaded: 1,
                missing: 1,
            }
        );

        // Nenhum gerado no motor: todas pendentes.
        let empty = count_controller_recipe_sync(&generated, &BTreeSet::new());
        assert_eq!(
            empty,
            ControllerRecipeSync {
                generated: 2,
                loaded: 0,
                missing: 2,
            }
        );
    }

    #[test]
    fn builtin_definitions_cover_all_mod_files_and_generate_fabrica_recipe() {
        let dir = std::path::Path::new("data/infinity_nexus_multiblock/multiblock");
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("data dir")
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                    return None;
                }
                Some(path.file_stem()?.to_str()?.to_string())
            })
            .collect();
        names.sort();
        let builtin = builtin_definitions();
        let builtin_names: Vec<String> = builtin
            .keys()
            .map(|id| id.path().to_string())
            .collect();
        assert_eq!(builtin_names, names);

        // Fabrica e' a unica definicao do mod com bloco `recipe` valido.
        let recipes = build_recipes();
        assert_eq!(
            recipes.keys().cloned().collect::<Vec<_>>(),
            vec!["infinity_nexus_multiblock:recipe/controller/fabrica_de_voxel_cube.json"]
        );
        let value: Value = mod_api::serde_json::from_slice(
            &recipes["infinity_nexus_multiblock:recipe/controller/fabrica_de_voxel_cube.json"],
        )
        .unwrap();
        assert_eq!(value["type"], "minecraft:crafting_shaped");
        assert_eq!(value["category"], "misc");
        assert_eq!(value["pattern"], json!(["ABA", "BCB", "ABA"]));
        assert_eq!(
            value["key"],
            json!({
                "A": "minecraft:gold_ingot",
                "B": "minecraft:ender_pearl",
                "C": "minecraft:redstone_block"
            })
        );
        assert_eq!(value["result"]["id"], CONTROLLER_ITEM_ID);
        assert_eq!(value["result"]["count"], 1);
        assert_eq!(
            value["result"]["components"][DEFINITION_COMPONENT_ID],
            "infinity_nexus_multiblock:fabrica_de_voxel_cube"
        );

        let files = data_pack_files();
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0].0,
            "recipe/infinity_nexus_multiblock:controller/fabrica_de_voxel_cube"
        );
        assert_eq!(files[0].1, recipes.values().next().unwrap().clone());

        // Astrolabo tem `pattern` mas nao tem `recipe`: nao gera receita.
        let astro: Value =
            mod_api::serde_json::from_str(include_str!("../data/infinity_nexus_multiblock/multiblock/astrolabo.json"))
                .unwrap();
        assert!(astro.get("pattern").is_some());
        assert!(astro.get("recipe").is_none());
    }

    fn resolved_recipe_entry(ingredient: &str) -> JsonObject {
        json!({
            "schema_version": 2,
            "pattern": { "anchor": "A", "layers": [] },
            "recipe": { "pattern": ["A"], "key": { "A": ingredient } }
        })
        .as_object()
        .expect("objeto")
        .clone()
    }

    fn resolved_without_recipe() -> JsonObject {
        json!({
            "schema_version": 2,
            "pattern": { "anchor": "A", "layers": [] }
        })
        .as_object()
        .expect("objeto")
        .clone()
    }

    #[test]
    fn plan_controller_reload_counts_stale_keys_excluding_regenerated() {
        let mut previous: BTreeMap<String, JsonObject> = BTreeMap::new();
        previous.insert("mymod:kept".to_string(), resolved_recipe_entry("minecraft:stone"));
        previous.insert("mymod:old".to_string(), resolved_recipe_entry("minecraft:stone"));
        previous.insert(
            "mymod:recipe_removed".to_string(),
            resolved_recipe_entry("minecraft:dirt"),
        );

        let mut next: BTreeMap<String, JsonObject> = BTreeMap::new();
        next.insert("mymod:kept".to_string(), resolved_recipe_entry("minecraft:stone"));
        next.insert("mymod:added".to_string(), resolved_recipe_entry("minecraft:dirt"));
        // A definicao continua, mas perdeu `recipe`: a chave antiga e' obsoleta.
        next.insert("mymod:recipe_removed".to_string(), resolved_without_recipe());

        let generated = generate_recipes(&next);
        assert_eq!(generated.len(), 2);

        let mut engine_ids: BTreeSet<String> = BTreeSet::new();
        engine_ids.insert("mymod:controller/kept".to_string());
        engine_ids.insert("mymod:controller/old".to_string());
        engine_ids.insert("mymod:controller/recipe_removed".to_string());
        engine_ids.insert("minecraft:torch".to_string());

        let report = plan_controller_reload(
            &generated,
            &previous,
            &next,
            &engine_ids,
        );
        // kept esta no motor; added ainda falta; old/recipe_removed nao sao
        // geradas (stale) e ambas ainda aparecem no motor.
        assert_eq!(
            report.sync,
            ControllerRecipeSync {
                generated: 2,
                loaded: 1,
                missing: 1,
            }
        );
        assert_eq!(report.stale, 2);
        assert_eq!(report.stale_in_engine, 2);

        // Sem nada obsoleto no motor: stale continua contado, mas nao preso.
        let empty_engine = plan_controller_reload(
            &generated,
            &previous,
            &next,
            &BTreeSet::new(),
        );
        assert_eq!(
            empty_engine.sync,
            ControllerRecipeSync {
                generated: 2,
                loaded: 0,
                missing: 2,
            }
        );
        assert_eq!(empty_engine.stale, 2);
        assert_eq!(empty_engine.stale_in_engine, 0);
    }

    struct RecipeHost {
        recipes: Vec<Recipe>,
    }

    impl Host for RecipeHost {
        fn backend(&self) -> Option<BackendRef<'_>> {
            Some(mod_api::__private::backend_ref(self))
        }
    }

    impl Backend for RecipeHost {}

    mod_api::impl_host_areas!(RecipeHost, except(recipes));
    mod_api::impl_backend_areas!(RecipeHost);

    impl RecipesHost for RecipeHost {
        fn recipes_of_type(&self, kind: &str) -> Arc<[Recipe]> {
            if kind == CRAFTING_RECIPE_TYPE {
                self.recipes.clone().into()
            } else {
                Vec::new().into()
            }
        }

        fn recipe_types(&self) -> Arc<[String]> {
            Vec::new().into()
        }

        fn recipe_ingredient(&self, _json: &str) -> Result<Option<Ingredient>, RecipeJsonError> {
            Ok(None)
        }

        fn recipe_fluid_ingredient(
            &self,
            _json: &str,
        ) -> Result<Option<FluidIngredient>, RecipeJsonError> {
            Ok(None)
        }

        fn recipe_result(&self, _json: &str) -> Result<Option<ItemStack>, RecipeJsonError> {
            Ok(None)
        }

        fn known_recipes(&mut self) -> Arc<[i32]> {
            Vec::new().into()
        }

        fn recipe_book_category(&mut self, _kind: &str) -> Option<RecipeBookCategory> {
            None
        }
    }

    #[test]
    fn reload_controller_recipes_queries_crafting_recipes_from_host() {
        let mut previous: BTreeMap<String, JsonObject> = BTreeMap::new();
        previous.insert("mymod:old".to_string(), resolved_recipe_entry("minecraft:stone"));
        let mut next: BTreeMap<String, JsonObject> = BTreeMap::new();
        next.insert("mymod:new".to_string(), resolved_recipe_entry("minecraft:dirt"));

        let host = RecipeHost {
            recipes: vec![
                Recipe::new(
                    "mymod:controller/old",
                    "minecraft:crafting_shaped",
                    Arc::new(json!({})),
                ),
                Recipe::new(
                    "minecraft:torch",
                    "minecraft:crafting_shaped",
                    Arc::new(json!({})),
                ),
            ],
        };
        let report = reload_controller_recipes(&host, &previous, &next);
        assert_eq!(
            report.sync,
            ControllerRecipeSync {
                generated: 1,
                loaded: 0,
                missing: 1,
            }
        );
        // `old` sumiu das definicoes e ainda esta no motor.
        assert_eq!(report.stale, 1);
        assert_eq!(report.stale_in_engine, 1);

        // Quando o host ja tem a receita gerada, ela conta como carregada.
        let host = RecipeHost {
            recipes: vec![Recipe::new(
                "mymod:controller/new",
                "minecraft:crafting_shaped",
                Arc::new(json!({})),
            )],
        };
        let report = reload_controller_recipes(&host, &previous, &next);
        assert_eq!(
            report.sync,
            ControllerRecipeSync {
                generated: 1,
                loaded: 1,
                missing: 0,
            }
        );
        assert_eq!(report.stale, 1);
        assert_eq!(report.stale_in_engine, 0);
    }

    #[test]
    fn parse_uses_java_utf16_lengths_for_pattern_and_key_symbols() {
        // Emoji ocupa 2 unidades UTF-16 no Java (`"...".length()`), nao 1
        // ponto de codigo: primeira linha tem largura 3, a segunda 2.
        assert_eq!(
            parse_error(json!({
                "pattern": ["\u{1F600}a", "ab"],
                "key": { "a": "minecraft:stone" }
            })),
            "recipe.pattern rows must have the same width"
        );
        // 4 unidades UTF-16 (2 emojis) excede o limite de 3 colunas.
        assert_eq!(
            parse_error(json!({
                "pattern": ["\u{1F600}\u{1F600}"],
                "key": { "a": "minecraft:stone" }
            })),
            "recipe.pattern rows must contain between 1 and 3 characters"
        );
        // Chave com emoji tem length 2 no Java -> simbolo invalido.
        assert_eq!(
            parse_error(json!({
                "pattern": ["A"],
                "key": { "\u{1F600}": "minecraft:stone" }
            })),
            "recipe.key contains an invalid symbol '\u{1F600}'"
        );
        // Chave BMP nao-ASCII tem length 1 e e' valida (>= 3 colunas se
        // necessario; aqui 1x1 com simbolo acentuado).
        let recipe = expect_recipe(json!({
            "pattern": ["\u{00E9}"],
            "key": { "\u{00E9}": "minecraft:stone" }
        }));
        assert_eq!(recipe.key[&'\u{00E9}'], "minecraft:stone");
    }

    #[test]
    fn schema_version_numeric_truncation_matches_gson_get_as_int() {
        let current = |value: Value| -> bool {
            let mut object = JsonObject::new();
            object.insert("schema_version".to_string(), value);
            is_current_schema(&object)
        };
        // Gson LazilyParsedNumber.intValue(): trunca para i32 (baixos 32 bits
        // para inteiros grandes), inclusive negativos.
        assert!(current(json!(2)));
        assert!(current(json!(2.0)));
        assert!(current(json!(2.9999)));
        assert!(!current(json!(-2.9999)));
        assert!(current(json!(2e0)));
        assert!(current(json!(4294967298i64))); // 2^32 + 2 -> 2
        assert!(current(json!(-4294967294i64))); // -2^32 + 2 -> 2
        assert!(!current(json!(0)));
        assert!(!current(json!(-1)));
        assert!(!current(json!(3)));
        assert!(!current(json!(4294967297i64))); // 2^32 + 1 -> 1
        assert!(!current(json!(3.0)));
    }

    #[test]
    fn create_recipe_json_roundtrips_special_symbols_and_unicode_semantically() {
        let recipe = ControllerRecipe {
            pattern: vec!["<A>".to_string(), "&'A".to_string()],
            key: BTreeMap::from([
                ('<', "minecraft:stone".to_string()),
                ('>', "#minecraft:planks".to_string()),
                ('&', "minecraft:apple".to_string()),
                ('\'', "minecraft:dirt".to_string()),
                ('A', "mymod:caf\u{00E9}".to_string()),
            ]),
        };
        let definition_id = "mymod:def_<x>&'";
        let value = create_recipe_json(definition_id, &recipe);
        let bytes = mod_api::serde_json::to_vec_pretty(&value).unwrap();
        // Sem BOM UTF-8.
        assert!(bytes.starts_with(b"{"));
        let reparsed: Value = mod_api::serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reparsed, value);
        assert_eq!(reparsed["pattern"], json!(["<A>", "&'A"]));
        assert_eq!(reparsed["key"]["<"], "minecraft:stone");
        assert_eq!(reparsed["key"]["&"], "minecraft:apple");
        assert_eq!(reparsed["key"]["'" ], "minecraft:dirt");
        assert_eq!(
            reparsed["result"]["components"][DEFINITION_COMPONENT_ID],
            definition_id
        );

        // Passa pelo `add_recipe`/serializacao real do pack e volta a parsear
        // com os mesmos valores (serde_json nao escapa HTML como o Gson, mas
        // o JSON resultante e' semanticamente identico).
        let id = Identifier::parse("mymod:special").unwrap();
        let definition = json!({
            "schema_version": 2,
            "pattern": ["A"],
            "recipe": {
                "pattern": ["<A>", "&'A"],
                "key": {
                    "<": "minecraft:stone",
                    ">": "#minecraft:planks",
                    "&": "minecraft:apple",
                    "'": "minecraft:dirt",
                    "A": "mymod:cafe"
                }
            }
        });
        let mut recipes = BTreeMap::new();
        add_recipe(&mut recipes, &id, definition.as_object().unwrap());
        let generated = &recipes["mymod:recipe/controller/special.json"];
        let generated_value: Value = mod_api::serde_json::from_slice(generated).unwrap();
        assert_eq!(generated_value["pattern"], json!(["<A>", "&'A"]));
        assert_eq!(generated_value["result"]["components"][DEFINITION_COMPONENT_ID], "mymod:special");
        let reparsed_definition: Value = mod_api::serde_json::from_slice(generated).unwrap();
        assert!(reparsed_definition.is_object());
    }

    #[test]
    fn build_recipes_handles_family_overrides_layers_and_reports_errors() {
        let mut files: BTreeMap<Identifier, JsonObject> = BTreeMap::new();
        let id = |text: &str| Identifier::parse(text).unwrap();
        let insert = |files: &mut BTreeMap<Identifier, JsonObject>, name: &str, value: Value| {
            let Value::Object(json) = value else {
                panic!("objeto");
            };
            files.insert(id(name), json);
        };
        insert(
            &mut files,
            "mymod:family_base",
            json!({
                "schema_version": 2,
                "template": true,
                "pattern": { "anchor": "A", "layers": [{ "extra": { "a": 1, "b": 2 } }] },
                "recipe": { "pattern": ["A"], "key": { "A": "minecraft:stone" } }
            }),
        );
        // Herda por `family`, sobrescreve `recipe.pattern` e `recipe.key.A`
        // via `overrides` (merge profundo de objetos; arrays substituem) e
        // faz merge profundo do objeto `pattern.layers` (array substitui).
        insert(
            &mut files,
            "mymod:child",
            json!({
                "family": "mymod:family_base",
                "pattern": { "layers": [{ "extra": { "b": 3, "c": 4 } }] },
                "overrides": {
                    "recipe": { "pattern": ["AA"], "key": { "A": "minecraft:dirt" } }
                }
            }),
        );
        // `extends` + `family` juntos: erro de resolucao, sem receita.
        insert(
            &mut files,
            "mymod:both",
            json!({
                "extends": "mymod:family_base",
                "family": "mymod:family_base",
                "recipe": { "pattern": ["A"], "key": { "A": "minecraft:stone" } }
            }),
        );
        // Chave de heranca dentro de `overrides` e' proibida.
        insert(
            &mut files,
            "mymod:override_template",
            json!({
                "family": "mymod:family_base",
                "overrides": { "template": true }
            }),
        );
        insert(
            &mut files,
            "mymod:cycle_a",
            json!({
                "schema_version": 2,
                "extends": "mymod:cycle_b",
                "recipe": { "pattern": ["A"], "key": { "A": "minecraft:stone" } }
            }),
        );
        insert(
            &mut files,
            "mymod:cycle_b",
            json!({
                "schema_version": 2,
                "extends": "mymod:cycle_a",
                "recipe": { "pattern": ["A"], "key": { "A": "minecraft:stone" } }
            }),
        );
        insert(
            &mut files,
            "mymod:bad_template",
            json!({
                "template": "yes",
                "schema_version": 2,
                "recipe": { "pattern": ["A"], "key": { "A": "minecraft:stone" } }
            }),
        );

        let recipes = build_recipes_from_files(&files);
        assert_eq!(
            recipes.keys().cloned().collect::<Vec<_>>(),
            vec!["mymod:recipe/controller/child.json".to_string()]
        );
        let child: Value =
            mod_api::serde_json::from_slice(&recipes["mymod:recipe/controller/child.json"])
                .unwrap();
        assert_eq!(child["pattern"], json!(["AA"]));
        assert_eq!(child["key"], json!({ "A": "minecraft:dirt" }));
        assert_eq!(
            child["result"]["components"][DEFINITION_COMPONENT_ID],
            "mymod:child"
        );
        // O JSON gerado e' so a receita shaped (nao contem metadata da
        // definicao); a resolucao completa e' conferida direto:
        let mut resolved_cache: BTreeMap<Identifier, JsonObject> = BTreeMap::new();
        let mut resolving: HashSet<Identifier> = HashSet::new();
        let resolved = parse::resolve_files(
            &id("mymod:child"),
            &files,
            &mut resolved_cache,
            &mut resolving,
        )
        .expect("child resolve");
        assert_eq!(resolved["pattern"]["anchor"], "A");
        assert_eq!(
            resolved["pattern"]["layers"][0]["extra"],
            json!({"b": 3, "c": 4})
        );
        assert_eq!(resolved["recipe"]["pattern"], json!(["AA"]));
        assert_eq!(resolved["recipe"]["key"], json!({"A": "minecraft:dirt"}));
        for key in ["family", "extends", "overrides", "template"] {
            assert!(resolved.get(key).is_none(), "chave de heranca {key}");
        }

        // Resolver nao muta os arquivos de entrada (deepCopy do Java).
        assert_eq!(
            files[&id("mymod:family_base")]["recipe"]["pattern"],
            json!(["A"])
        );
        assert_eq!(files[&id("mymod:child")]["pattern"]["layers"][0]["extra"]["b"], 3);
        assert_eq!(
            files[&id("mymod:child")]["overrides"]["recipe"]["pattern"],
            json!(["AA"])
        );
        assert!(files[&id("mymod:child")].get("recipe").is_none());
    }

    #[test]
    fn definition_id_nested_and_dotted_paths_match_java_definition_id() {
        assert_eq!(
            definition_id_from_relative_path("data/mymod/multiblock/a.b.json")
                .map(|id| id.to_string())
                .as_deref(),
            Some("mymod:a.b")
        );
        assert_eq!(
            definition_id_from_relative_path("data/my.mod/multiblock/x.json")
                .map(|id| id.to_string())
                .as_deref(),
            Some("my.mod:x")
        );
        // O sufixo `.json` e' removido do path composto uma unica vez.
        assert_eq!(
            definition_id_from_relative_path("data/mymod/multiblock/a.json/multiblock/b.json")
                .map(|id| id.to_string())
                .as_deref(),
            Some("mymod:a.json/multiblock/b")
        );
        for invalid in [
            "data/mymod/multiblock/x.JSON",
            "data/mymod/multiblock/x.jsonx",
            "data/mymod/multiblock/x.json/more",
            "data/mymod/other/x.json",
            "data/mymod/multiblock",
        ] {
            assert_eq!(
                definition_id_from_relative_path(invalid),
                None,
                "caminho invalido: {invalid}"
            );
        }

        // Ids de recurso/overlay com path aninhado.
        let id = Identifier::parse("mymod:nested/deep").unwrap();
        let resource = recipe_resource_id(&id);
        assert_eq!(resource, "mymod:recipe/controller/nested/deep.json");
        assert_eq!(
            controller_recipe_id(&id),
            "mymod:controller/nested/deep"
        );
        assert_eq!(
            overlay_path(&resource).as_deref(),
            Some("recipe/mymod:controller/nested/deep")
        );
        assert_eq!(
            recipe_id_from_resource_id(&resource).as_deref(),
            Some("mymod:controller/nested/deep")
        );
    }
}
