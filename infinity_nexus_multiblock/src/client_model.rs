//! Modelo/estado do controlador no cliente (porte de
//! `ControllerBlockStateModel`, `ControllerSpecialRenderer`,
//! `MultiblockModelResolver` e `ClientMultiblockModelData` do Java).
//!
//! O que o SDK do Horizon permite hoje:
//! - tipo de definicao de blockstate (`register_block_state_models` +
//!   `instantiate_block_state_definition`): escolhe o modelo idle/active/building
//!   por estado (`building`/`processing`) e aplica a rotacao horizontal do
//!   `facing` (o JSON do Java 26.4.1 usa um `type` por variante de facing; aqui
//!   o arquivo tem um unico `neoforge:definition_type` e o plano distribui o
//!   modelo para todos os estados).
//! - renderer especial do item (`minecraft:special`): devolve o modelo idle
//!   customizado da definicao quando resolvivel, senao o modelo idle padrao.
//! - `MultiblockModelResolver`: le e valida a cadeia de modelos (`models/<path>.json`
//!   e `parent`) pelos recursos do cliente, com cache e limpeza no stitch do
//!   atlas de blocos.
//!
//! - block entity no mundo (`block_entity_submit`): o bloco nao desenha modelo
//!   estatico (blockstate aponta para `controller_empty`); `ControllerPart`
//!   desenha o modelo da definicao do BE (`model.resolve(visual)`) ou o
//!   fallback idle/active/building, girado pelo `facing`, usando `ModelRef`s
//!   standalone resolvidos em `model_baking_completed` (`Definition` do NBT
//!   sincronizado + `building`/`processing` do estado do bloco).
//!
//! Fallbacks e lacunas de API documentadas (sem API no Horizon):
//! - `standalone_models` (`ModelEvent.RegisterStandalone`, contrato v2) roda
//!   uma unica vez no startup do cliente e recebe apenas `RegistrationContext`
//!   (mods, registries, settings, instance_dir; **sem leitura de resources**) —
//!   nao da' para descobrir os modelos de definicoes de datapack (os JSONs sao
//!   lidos no reload de data packs do servidor). `RenderAssets::model` so
//!   resolve ids **registrados como standalone** (`ModelError::UnknownModel`
//!   para qualquer outro), e o `modify_baking_result` (que teria o catalogo
//!   `BakedModels`) e' explicitamente **native-only** (nao existe em wasm).
//!   `StandaloneModelForm::Rotated/Combined` so derivam ids conhecidos no
//!   startup. Por isso os ids ficam em `STANDALONE_MODELS` (constante fixa:
//!   os 3 padrao do controlador + todo modelo citado pelas definicoes
//!   embarcadas, travado por teste) e definicoes novas de datapack com outros
//!   modelos caem no fallback visual por estado (`builtin_model_id`).
//! - Sobrescritas de textura por slot (`ControllerBlockStateModel.bakePart` /
//!   `TextureSlots.Resolver`): `ModelRef`/`BlockEntityDrawContext::model` nao
//!   aceita slot->textura; `TerrainModelOptions::uv_shift` so troca UM sprite
//!   de origem por destino (sem mascara para multiplos slots e so no mundo);
//!   `SpecialModelPart`/`SpecialModelRenderer` nao tem campo de textura (so
//!   modelo + transform + tints + stack aninhado); `RegisterModelLoaders`/
//!   `bake_model_loader` so gera quads para um modelo cujo JSON de pack declara
//!   `loader` (nao da' para injetar modelos por definicao). As sobrescritas sao
//!   ignoradas no mundo e no item; o modelo escolhido (idle/active/building)
//!   continua correto.
//! - `ClientMultiblockModelData.requestRefresh` nao tem
//!   `requestModelDataUpdate`/`setSectionDirtyWithNeighbors`; o fallback e'
//!   incrementar o epoch global de conjuntos de modelos, invalidando o cache do
//!   preview (`preview_render`). O logout limpa o cache de JSON dos modelos
//!   (`MultiblockModelResolver`) e o epoch, mas mantem os `ModelRef` do bake
//!   atual (os handles so mudam num reload bem-sucedido, onde
//!   `model_baking_completed` os substitui; limpar no logout quebraria o
//!   render ao reentrar no mundo sem reload de resources).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use mod_api::{
    BlockStateModelPick, ClientHost, Identifier, ItemStack, ModelRef, PackType,
    SpecialModelPart, SpecialModelRenderer, StandaloneModelsEvent, Tag, TextureAtlas,
};

use crate::components;
use crate::definitions::registry;
use crate::definitions::types::{
    MultiblockDefinition, MultiblockModel, MultiblockTextures, TextureState,
};

/// Tipo de blockstate (`ControllerBlockStateModel.Unbaked.MODEL_CODEC`).
pub const MODEL_TYPE_ID: &str = "infinity_nexus_multiblock:controller";
/// Tipo do renderer especial do item (`ControllerSpecialRenderer.Unbaked`).
pub const SPECIAL_RENDERER_ID: &str = "infinity_nexus_multiblock:controller";

/// `ControllerSpecialRenderer.MODEL_ID` (`block/multiblock_controller`).
pub const CONTROLLER_IDLE_MODEL: &str = "infinity_nexus_multiblock:block/multiblock_controller";
pub const CONTROLLER_ACTIVE_MODEL: &str = "infinity_nexus_multiblock:block/multiblock_controller_on";
pub const CONTROLLER_BUILDING_MODEL: &str =
    "infinity_nexus_multiblock:block/multiblock_controller_building";
/// Modelo vazio usado pelo blockstate estatico do controlador: a geometria do
/// bloco no mundo vem de `block_entity_submit` (modelo da definicao/fallback).
pub const CONTROLLER_EMPTY_MODEL: &str = "infinity_nexus_multiblock:block/controller_empty";

/// Ids registrados no hook `standalone_models` (ModelEvent.RegisterStandalone):
/// os modelos padrao do controlador e os modelos citados pelas definicoes
/// embarcadas (`steam_generator`, `model_test`). Sao fixos no startup porque o
/// hook roda uma unica vez antes dos recursos carregarem; definicoes de
/// datapack com outros modelos usam o fallback visual.
pub const STANDALONE_MODELS: &[&str] = &[
    CONTROLLER_IDLE_MODEL,
    CONTROLLER_ACTIVE_MODEL,
    CONTROLLER_BUILDING_MODEL,
    "infinity_nexus_multiblock:block/steam_generator",
    "minecraft:block/furnace",
    "minecraft:block/furnace_on",
    "minecraft:block/crafting_table",
];

/// `ModelEvent.RegisterStandalone`: coleta os ids dos modelos sem blockstate.
pub fn register_standalone_models(event: &mut StandaloneModelsEvent<'_>) {
    for id in STANDALONE_MODELS {
        if !event.models.iter().any(|existing| existing == id) {
            event.models.push((*id).to_string());
        }
    }
}

/// `ModelRef` dos modelos standalone resolvidos no ultimo
/// `model_baking_completed` (invalido no proximo bake; trocado inteiro la).
static MODEL_REFS: LazyLock<Mutex<HashMap<String, ModelRef>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Handle do modelo standalone registrado/resolvido neste load de recursos.
pub fn standalone_model_ref(id: &str) -> Option<ModelRef> {
    MODEL_REFS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(id)
        .copied()
}

/// Modelo padrao do controlador para o estado visual (o `base` do
/// `ControllerBlockStateModel.part`: `idlePart`/`activePart`/`buildingPart`).
pub fn builtin_model_id(visual: TextureState) -> &'static str {
    match visual {
        TextureState::Idle => CONTROLLER_IDLE_MODEL,
        TextureState::Active => CONTROLLER_ACTIVE_MODEL,
        TextureState::Building => CONTROLLER_BUILDING_MODEL,
    }
}

/// Escolhe o id do modelo a desenhar no mundo: o modelo da definicao para o
/// estado visual (`MultiblockModel.resolve`, logo active cai no idle e
/// building cai em active/idle) quando disponivel; senao o `base` padrao do
/// estado visual; e, se nem o padrao do estado estiver registrado, o idle do
/// controlador. `available` diz quais ids standalone foram resolvidos no bake
/// atual (ou, nos testes, quais sao conhecidos).
pub fn definition_model_id<'a>(
    definition: Option<&'a MultiblockDefinition>,
    visual: TextureState,
    mut available: impl FnMut(&str) -> bool,
) -> &'a str {
    if let Some(definition) = definition {
        if let Some(id) = definition.model.resolve(visual) {
            if available(id) {
                return id;
            }
        }
    }
    let fallback = builtin_model_id(visual);
    if available(fallback) {
        return fallback;
    }
    CONTROLLER_IDLE_MODEL
}

/// Modelo a desenhar no mundo para a definicao/estado visual: o modelo da
/// definicao quando registrado (standalone) e resolvido neste load; senao o
/// modelo padrao do estado visual (idle/active/building), como
/// `ControllerBlockStateModel.part` cai no `base`.
pub fn definition_model_ref(
    definition: Option<&MultiblockDefinition>,
    visual: TextureState,
) -> Option<ModelRef> {
    let id = definition_model_id(definition, visual, |id| standalone_model_ref(id).is_some());
    standalone_model_ref(id)
}

/// Modelo ausente do vanilla (`ModelBakery.MISSING_MODEL_LOCATION`).
const MISSING_MODEL_ID: &str = "minecraft:builtin/missing";

/// Epoch global do conjunto de modelos do cliente (chave do cache do preview);
/// incrementa em `model_baking_completed`, recarga de recursos e
/// `request_refresh`.
static MODEL_SET_EPOCH: AtomicU64 = AtomicU64::new(0);

pub fn model_set_epoch() -> u64 {
    MODEL_SET_EPOCH.load(Ordering::Acquire)
}

pub fn bump_model_set_epoch() {
    MODEL_SET_EPOCH.fetch_add(1, Ordering::AcqRel);
}

/// `ClientMultiblockModelData.requestRefresh` (fallback): sem
/// `requestModelDataUpdate`/`setSectionDirtyWithNeighbors` no SDK, invalida o
/// epoch do conjunto de modelos usado pelo preview.
pub fn request_refresh() {
    bump_model_set_epoch();
}

/// So dispara o refresh quando a definicao configurada mudou (`setDefinitionId`
/// do Java so chama `requestRefresh` quando o id muda).
pub fn request_refresh_for_change(changed: bool) -> bool {
    if changed {
        request_refresh();
    }
    changed
}

/// `InfinityNexusMultiblockClient.onTextureAtlasStitched`: so o atlas de blocos
/// limpa o cache de modelos.
pub fn atlas_clears_model_cache(atlas: TextureAtlas) -> bool {
    matches!(atlas, TextureAtlas::Blocks)
}

/// Hook `texture_atlas_stitched`: no atlas de blocos limpa o cache de modelos
/// e invalida o epoch (o cache do preview usa modelos/texturas).
pub fn on_texture_atlas_stitched(atlas: TextureAtlas) {
    if atlas_clears_model_cache(atlas) {
        clear_model_cache();
        bump_model_set_epoch();
    }
}

/// `ClientMultiblockEvents.onDefinitionsChanged`: no Java `levelExtractor.allChanged()`
/// reconstroi as secoes; sem equivalente no SDK, o fallback invalida o epoch
/// dos modelos (o preview e o renderer especial usam a definicao atual).
/// Como o Java, nao refresca quando `MultiblockDefinitions.all()` esta vazio.
/// (O Java tambem ignora quando `minecraft.level == null`; sem `ClientLevel`
/// no SDK nao ha secoes para invalidar, e o epoch avancar sem mundo aberto nao
/// prejudica o cache do preview, que comeca vazio no proximo mundo.)
pub fn on_definitions_changed() {
    let has_definitions = !registry::snapshot().definitions.is_empty();
    refresh_for_definitions_changed(has_definitions);
}

/// Parte pura de `on_definitions_changed`: incrementa o epoch so quando ha
/// definicoes carregadas (testavel sem tocar no registro global).
pub fn refresh_for_definitions_changed(has_definitions: bool) -> bool {
    if has_definitions {
        bump_model_set_epoch();
    }
    has_definitions
}

/// `ControllerBlockStateModel.visualState`.
pub fn visual_state(building: bool, processing: bool) -> TextureState {
    if building {
        TextureState::Building
    } else if processing {
        TextureState::Active
    } else {
        TextureState::Idle
    }
}

/// `ControllerSpecialRenderer.ControllerAppearance`.
#[derive(Clone, Debug, PartialEq)]
pub struct ControllerAppearance {
    pub model: MultiblockModel,
    pub textures: MultiblockTextures,
}

const EMPTY_TEXTURE_SET: crate::definitions::types::TextureSet = crate::definitions::types::TextureSet {
    front: None,
    back: None,
    left: None,
    right: None,
    top: None,
    bottom: None,
    side: None,
    particle: None,
    all: None,
};

impl ControllerAppearance {
    pub const EMPTY: Self = Self {
        model: MultiblockModel {
            idle: None,
            active: None,
            building: None,
        },
        textures: MultiblockTextures {
            idle: EMPTY_TEXTURE_SET,
            active: None,
            building: None,
        },
    };

    pub fn from_definition(definition: &MultiblockDefinition) -> Self {
        Self {
            model: definition.model.clone(),
            textures: definition.textures.clone(),
        }
    }

    /// `ControllerSpecialRenderer.extractArgument`: componente
    /// `multiblock_definition` -> definicao registrada -> modelo/texturas.
    /// Sem componente ou definicao desconhecida devolve `EMPTY`.
    pub fn for_stack(stack: &ItemStack) -> Self {
        Self::for_stack_with(stack, |id| registry::get(id))
    }

    pub fn for_stack_with(
        stack: &ItemStack,
        lookup: impl FnOnce(&str) -> Option<Arc<MultiblockDefinition>>,
    ) -> Self {
        let Some(id) = components::definition_of(stack) else {
            return Self::EMPTY;
        };
        match lookup(&id) {
            Some(definition) => Self::from_definition(&definition),
            None => Self::EMPTY,
        }
    }

    pub fn idle_model_id(&self) -> Option<&str> {
        self.model.resolve(TextureState::Idle)
    }

    pub fn idle_textures(&self) -> BTreeMap<String, String> {
        self.textures.resolve(TextureState::Idle)
    }
}

/// `ControllerSpecialRenderer.part`: escolhe o modelo idle customizado se
/// resolvivel (senao cai no modelo idle padrao do mod). Sobrescritas de
/// textura nao sao representaveis em `SpecialModelPart`; o fallback mantem o
/// modelo escolhido.
pub fn idle_part_model(
    appearance: &ControllerAppearance,
    resolvable: impl FnOnce(&str) -> bool,
) -> String {
    match appearance.model.resolve(TextureState::Idle) {
        Some(model_id) if resolvable(model_id) => model_id.to_string(),
        _ => CONTROLLER_IDLE_MODEL.to_string(),
    }
}

/// `ControllerBlockStateModel.Unbaked`: variante `model` (com `x`/`y`/`z` em
/// quartos de volta e `uvlock`) mais `active_model`/`building_model` opcionais.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariantModel {
    pub model: String,
    pub turns: [u8; 3],
    pub uvlock: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerBlockStateConfig {
    pub model: VariantModel,
    pub active_model: Option<String>,
    pub building_model: Option<String>,
}

fn field_string(tag: &Tag, key: &str) -> Result<Option<String>, String> {
    match tag.get(key) {
        None => Ok(None),
        Some(Tag::String(text)) => Ok(Some(text.to_string_lossy())),
        Some(_) => Err(format!("field \"{key}\" must be a string")),
    }
}

fn field_i64(tag: &Tag, key: &str) -> Result<Option<i64>, String> {
    match tag.get(key) {
        None => Ok(None),
        Some(Tag::Byte(value)) => Ok(Some(i64::from(*value))),
        Some(Tag::Short(value)) => Ok(Some(i64::from(*value))),
        Some(Tag::Int(value)) => Ok(Some(i64::from(*value))),
        Some(Tag::Long(value)) => Ok(Some(*value)),
        Some(_) => Err(format!("field \"{key}\" must be an integer")),
    }
}

fn field_bool(tag: &Tag, key: &str) -> Result<Option<bool>, String> {
    match tag.get(key) {
        None => Ok(None),
        Some(Tag::Byte(value)) if *value == 0 || *value == 1 => Ok(Some(*value != 0)),
        Some(Tag::Int(value)) if *value == 0 || *value == 1 => Ok(Some(*value != 0)),
        Some(_) => Err(format!("field \"{key}\" must be a boolean")),
    }
}

fn parse_model_identifier(value: &str, field: &str) -> Result<String, String> {
    Identifier::parse(value)
        .map(|id| id.to_string())
        .map_err(|_| format!("field \"{field}\" is not a valid identifier: {value}"))
}

fn degrees_to_turns(degrees: i64, field: &str) -> Result<u8, String> {
    if degrees % 90 != 0 {
        return Err(format!(
            "field \"{field}\" must be a multiple of 90: {degrees}"
        ));
    }
    Ok((degrees / 90).rem_euclid(4) as u8)
}

fn decode_variant(tag: &Tag) -> Result<VariantModel, String> {
    let raw_model = match tag.get("model") {
        Some(Tag::String(text)) => text.to_string_lossy(),
        Some(_) => return Err("field \"model\" must be a string or an object".into()),
        None => return Err("missing \"model\"".into()),
    };
    let model = parse_model_identifier(&raw_model, "model")?;
    let x = field_i64(tag, "x")?.unwrap_or(0);
    let y = field_i64(tag, "y")?.unwrap_or(0);
    let z = field_i64(tag, "z")?.unwrap_or(0);
    let uvlock = field_bool(tag, "uvlock")?.unwrap_or(false);
    Ok(VariantModel {
        model,
        turns: [
            degrees_to_turns(x, "x")?,
            degrees_to_turns(y, "y")?,
            degrees_to_turns(z, "z")?,
        ],
        uvlock,
    })
}

/// Decodifica o JSON do blockstate (`neoforge:definition_type` + campos do
/// `ControllerBlockStateModel.Unbaked`). Aceita o formato achatado do Java
/// (`"model": "id"` com `x`/`y`/`z`/`uvlock` no topo) e o aninhado
/// (`"model": {"model": "id", ...}`).
pub fn decode_blockstate_config(config: &Tag) -> Result<ControllerBlockStateConfig, String> {
    let model_tag = config
        .get("model")
        .ok_or_else(|| "missing \"model\"".to_string())?;
    let model = match model_tag {
        Tag::String(_) => decode_variant(config)?,
        Tag::Compound(_) => decode_variant(model_tag)?,
        _ => return Err("field \"model\" must be a string or an object".into()),
    };
    let active_model = match field_string(config, "active_model")? {
        Some(text) => Some(parse_model_identifier(&text, "active_model")?),
        None => None,
    };
    let building_model = match field_string(config, "building_model")? {
        Some(text) => Some(parse_model_identifier(&text, "building_model")?),
        None => None,
    };
    Ok(ControllerBlockStateConfig {
        model,
        active_model,
        building_model,
    })
}

fn is_true(properties: &BTreeMap<String, String>, key: &str) -> bool {
    properties
        .get(key)
        .is_some_and(|value| value == "true")
}

/// Rotacao horizontal do `facing` em quartos de volta (norte=0, leste=1,
/// sul=2, oeste=3). O Java 26.4.1 usa variantes por facing no JSON; aqui o
/// plano aplica o giro do estado sobre a rotacao base da variante.
fn facing_turns(properties: &BTreeMap<String, String>) -> u8 {
    match properties.get("facing").map(String::as_str) {
        Some("east") => 1,
        Some("south") => 2,
        Some("west") => 3,
        _ => 0,
    }
}

/// `facing` em graus no sentido das variantes `y` do blockstate Java
/// (norte=0, leste=90, sul=180, oeste=270). No `rotate_about` do Horizon o
/// angulo sobre +Y tem o sentido oposto (positivo leva leste para norte),
/// entao `block_entity_submit` gira por `-facing_degrees(...)`.
pub fn facing_degrees(facing: Option<&str>) -> f32 {
    match facing {
        Some("east") => 90.0,
        Some("south") => 180.0,
        Some("west") => 270.0,
        _ => 0.0,
    }
}

/// Monta os picks do blockstate do controlador para todos os estados: idle,
/// active (`processing=true`) ou building (`building=true`, com fallback para
/// `active_model` e depois o modelo base), com `turns = [x, y + facing, z]`.
pub fn plan_blockstate_picks(
    config: &Tag,
    states: &[BTreeMap<String, String>],
) -> Result<Vec<BlockStateModelPick>, String> {
    if states.is_empty() {
        return Err("block has no states".into());
    }
    let decoded = decode_blockstate_config(config)?;
    let mut picks = Vec::with_capacity(states.len());
    for (index, properties) in states.iter().enumerate() {
        let visual = visual_state(
            is_true(properties, "building"),
            is_true(properties, "processing"),
        );
        let model = match visual {
            TextureState::Idle => decoded.model.model.as_str(),
            TextureState::Active => decoded
                .active_model
                .as_deref()
                .unwrap_or(decoded.model.model.as_str()),
            TextureState::Building => decoded
                .building_model
                .as_deref()
                .or(decoded.active_model.as_deref())
                .unwrap_or(decoded.model.model.as_str()),
        };
        let facing = facing_turns(properties);
        let state = u32::try_from(index).map_err(|_| "too many block states".to_string())?;
        picks.push(BlockStateModelPick::Model {
            state,
            model: model.to_string(),
            turns: [
                decoded.model.turns[0],
                (decoded.model.turns[1] + facing) % 4,
                decoded.model.turns[2],
            ],
            uvlock: decoded.model.uvlock,
        });
    }
    Ok(picks)
}

/// Picks do blockstate do controlador sem geometria estatica: valida o
/// arquivo (mesmo `decode_blockstate_config`) e aponta todos os estados para
/// `controller_empty`; o modelo da definicao/estado visual e' desenhado por
/// `block_entity_submit`.
pub fn plan_blockstate_picks_empty(
    config: &Tag,
    states: &[BTreeMap<String, String>],
) -> Result<Vec<BlockStateModelPick>, String> {
    if states.is_empty() {
        return Err("block has no states".into());
    }
    let _ = decode_blockstate_config(config)?;
    let mut picks = Vec::with_capacity(states.len());
    for index in 0..states.len() {
        let state = u32::try_from(index).map_err(|_| "too many block states".to_string())?;
        picks.push(BlockStateModelPick::Model {
            state,
            model: CONTROLLER_EMPTY_MODEL.to_string(),
            turns: [0, 0, 0],
            uvlock: false,
        });
    }
    Ok(picks)
}

/// `MultiblockModelResolver.ResolvedModel`: cadeia carregada a partir da raiz.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedModel {
    pub root: String,
    pub dependencies: Vec<String>,
}

/// `MultiblockModelResolver`: cache `model id -> Option<ResolvedModel>` e
/// leitura da cadeia de `models/<path>.json` seguindo `parent`.
#[derive(Debug, Default)]
pub struct ModelResolver {
    cache: HashMap<String, Option<ResolvedModel>>,
}

impl ModelResolver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }

    pub fn resolve(
        &mut self,
        root: &str,
        fetch: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
    ) -> Option<ResolvedModel> {
        let Some(root_id) = canonical_identifier(root) else {
            log::warn!("Unable to resolve multiblock controller model {root}");
            return None;
        };
        if let Some(cached) = self.cache.get(&root_id) {
            return cached.clone();
        }
        let resolved = if root_id == MISSING_MODEL_ID {
            log::warn!("Multiblock controller model {root_id} resolved to the missing model");
            None
        } else {
            match load_model_chain(&root_id, fetch) {
                Some(dependencies) => Some(ResolvedModel {
                    root: root_id.clone(),
                    dependencies,
                }),
                None => {
                    log::warn!("Unable to resolve multiblock controller model {root_id}");
                    None
                }
            }
        };
        self.cache.insert(root_id, resolved.clone());
        resolved
    }

    pub fn clear(&mut self) {
        self.cache.clear();
        log::debug!("Cleared multiblock controller model cache");
    }
}

fn canonical_identifier(text: &str) -> Option<String> {
    Identifier::parse(text).ok().map(|id| id.to_string())
}

fn model_resource(id: &str) -> Option<String> {
    let identifier = Identifier::parse(id).ok()?;
    let path = format!("models/{}.json", identifier.path());
    Identifier::from_parts(identifier.namespace(), &path)
        .ok()
        .map(|id| id.to_string())
}

/// `MultiblockModelResolver.loadModels`: BFS por `parent`, falhando em modelo
/// ausente, JSON invalido ou `parent` invalido.
fn load_model_chain(
    root_id: &str,
    fetch: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
) -> Option<Vec<String>> {
    let mut queue = VecDeque::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut dependencies = Vec::new();
    queue.push_back(root_id.to_string());
    while let Some(id) = queue.pop_front() {
        if seen.contains(&id) {
            continue;
        }
        let Some(resource) = model_resource(&id) else {
            log::warn!("Failed to parse multiblock controller model {id}: invalid model id");
            return None;
        };
        let Some(bytes) = fetch(&resource) else {
            log::warn!("Multiblock controller model {id} is missing");
            return None;
        };
        let value: mod_api::serde_json::Value = match mod_api::serde_json::from_slice(&bytes) {
            Ok(value) => value,
            Err(error) => {
                log::warn!("Failed to parse multiblock controller model {id}: {error}");
                return None;
            }
        };
        let mod_api::serde_json::Value::Object(object) = value else {
            log::warn!(
                "Failed to parse multiblock controller model {id}: model is not a JSON object"
            );
            return None;
        };
        let mut parent: Option<String> = None;
        if let Some(raw_parent) = object.get("parent") {
            let Some(parent_text) = raw_parent.as_str() else {
                log::warn!(
                    "Failed to parse multiblock controller model {id}: parent must be a string"
                );
                return None;
            };
            let Some(parent_id) = canonical_identifier(parent_text) else {
                log::warn!(
                    "Failed to parse multiblock controller model {id}: invalid parent {parent_text}"
                );
                return None;
            };
            parent = Some(parent_id);
        }
        seen.insert(id.clone());
        dependencies.push(id);
        if let Some(parent) = parent {
            if !seen.contains(&parent) {
                queue.push_back(parent);
            }
        }
    }
    Some(dependencies)
}

static MODEL_RESOLVER: LazyLock<Mutex<ModelResolver>> =
    LazyLock::new(|| Mutex::new(ModelResolver::new()));

/// Resolve o modelo `root` pelo cache global, lendo recursos do cliente pelo
/// `host` (`PackType::ClientResources`).
pub fn resolve_with_host(host: &dyn ClientHost, root: &str) -> Option<ResolvedModel> {
    let mut fetch = |resource: &str| {
        let identifier = Identifier::parse(resource).ok()?;
        host.resource(PackType::ClientResources, &identifier)
    };
    let mut resolver = MODEL_RESOLVER
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    resolver.resolve(root, &mut fetch)
}

/// `MultiblockModelResolver.clearCache`.
pub fn clear_model_cache() {
    let mut resolver = MODEL_RESOLVER
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    resolver.clear();
}

/// Entradas no cache global de JSONs de modelo (para testes/diagnostico).
pub fn model_cache_len() -> usize {
    MODEL_RESOLVER
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .cache_len()
}

/// `ClientPlayerNetworkEvent.LoggingOut`: descarta o cache de JSONs de modelo
/// e invalida o epoch do preview; os `ModelRef` do bake atual continuam
/// validos ate o proximo `model_baking_completed` (reload bem-sucedido), como
/// no Java (handles so trocam no bake).
pub fn on_client_logging_out() {
    clear_model_cache();
    bump_model_set_epoch();
}

/// Hook `model_baking_completed`: resolve e guarda os `ModelRef`s standalone
/// (`RenderAssets::model`) para desenhar no `block_entity_submit`, aquece a
/// resolucao dos modelos do controlador e invalida o epoch do preview.
pub fn on_model_baking_completed(host: &mut dyn ClientHost) {
    let host_ref: &dyn ClientHost = &*host;
    for id in [
        CONTROLLER_IDLE_MODEL,
        CONTROLLER_ACTIVE_MODEL,
        CONTROLLER_BUILDING_MODEL,
    ] {
        let _ = resolve_with_host(host_ref, id);
    }
    let assets = host.render_assets();
    let mut resolved = HashMap::with_capacity(STANDALONE_MODELS.len());
    for id in STANDALONE_MODELS {
        let Ok(identifier) = Identifier::parse(id) else {
            continue;
        };
        if let Ok(model) = assets.model(&identifier) {
            resolved.insert((*id).to_string(), model);
        }
    }
    *MODEL_REFS
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = resolved;
    bump_model_set_epoch();
}

/// Hook `client_resources_reloaded`: os modelos podem ter mudado; o cache e'
/// limpo no stitch do atlas de blocos e o epoch invalida previews antigos.
pub fn on_client_resources_reloaded(_host: &mut dyn ClientHost) {
    bump_model_set_epoch();
}

/// `ControllerSpecialRenderer` (`SpecialModelRenderer` do Horizon): devolve um
/// unico modelo (idle customizado se resolvivel, senao o idle padrao do mod).
pub struct ControllerSpecialRenderer;

impl SpecialModelRenderer for ControllerSpecialRenderer {
    fn extract(
        &self,
        host: &dyn ClientHost,
        stack: &ItemStack,
        _config: &Tag,
    ) -> Result<Vec<SpecialModelPart>, String> {
        let appearance = ControllerAppearance::for_stack(stack);
        let model = idle_part_model(&appearance, |id| resolve_with_host(host, id).is_some());
        Ok(vec![SpecialModelPart::new(model)])
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::{Mutex, MutexGuard};

    use mod_api::prelude::{ItemsHost, ResourcesHost};
    use mod_api::testing::FakeHost;

    /// Serializa os testes que mexem no cache global `MODEL_RESOLVER`.
    static MODEL_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn lock_model_global() -> MutexGuard<'static, ()> {
        MODEL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    use super::*;
    use crate::definitions::types::{
        CapabilityPorts, MultiblockPattern, MultiblockShape, MultiblockSounds, MultiblockType,
        TextureSet,
    };

    /// Host minimo para `resolve_with_host`: responde `PackType::ClientResources`
    /// do mapa e conta leituras (para provar cache hit/miss).
    struct ResourceHost {
        files: HashMap<String, Vec<u8>>,
        reads: Cell<usize>,
    }

    impl ResourceHost {
        fn new(entries: &[(&str, &str)]) -> Self {
            let files = entries
                .iter()
                .map(|(id, body)| ((*id).to_string(), body.as_bytes().to_vec()))
                .collect();
            Self {
                files,
                reads: Cell::new(0),
            }
        }
    }

    impl mod_api::Host for ResourceHost {}
    impl ClientHost for ResourceHost {}
    mod_api::impl_host_areas!(ResourceHost, except(resources));
    mod_api::impl_client_host_areas!(ResourceHost);

    impl ResourcesHost for ResourceHost {
        fn resource(&self, pack_type: PackType, identifier: &Identifier) -> Option<Vec<u8>> {
            if !matches!(pack_type, PackType::ClientResources) {
                return None;
            }
            self.reads.set(self.reads.get() + 1);
            self.files.get(&identifier.to_string()).cloned()
        }

        fn resource_stack(&self, pack_type: PackType, identifier: &Identifier) -> Vec<Vec<u8>> {
            self.resource(pack_type, identifier).into_iter().collect()
        }

        fn list_resources(
            &self,
            _pack_type: PackType,
            _directory: &str,
            _suffix: &str,
        ) -> Vec<Identifier> {
            Vec::new()
        }
    }

    fn test_definition(id: &str, model: MultiblockModel, textures: MultiblockTextures) -> MultiblockDefinition {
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
            inventory_rows: 1,
            item_slots: Vec::new(),
            energy: None,
            fluid_tanks: Vec::new(),
            gui: None,
            sounds: MultiblockSounds::default(),
            textures,
            model,
            shape: MultiblockShape::default(),
            capability_ports: CapabilityPorts::default(),
            resource_configs: BTreeMap::new(),
            resource_tanks: BTreeMap::new(),
            recipe: None,
        }
    }

    fn controller_stack_with_definition(definition: Option<&str>) -> ItemStack {
        let mut host = FakeHost::new();
        let key = Identifier::parse("minecraft:stone").expect("valid item id");
        host.registries
            .resolve_items([key.clone()])
            .expect("resolve fake item");
        let item = host.item_key(&key).expect("resolved item key");
        let stack = ItemStack::of(item);
        match definition {
            Some(id) => components::with_definition(stack, id),
            None => stack,
        }
    }

    fn config_tag(entries: Vec<(&str, Tag)>) -> Tag {
        Tag::compound(entries)
    }

    fn model_textures() -> MultiblockTextures {
        MultiblockTextures {
            idle: TextureSet {
                front: Some("custom:block/front".into()),
                ..Default::default()
            },
            active: None,
            building: None,
        }
    }

    #[test]
    fn visual_state_prefers_building_then_processing() {
        assert_eq!(visual_state(true, true), TextureState::Building);
        assert_eq!(visual_state(true, false), TextureState::Building);
        assert_eq!(visual_state(false, true), TextureState::Active);
        assert_eq!(visual_state(false, false), TextureState::Idle);
    }

    #[test]
    fn appearance_from_definition_and_empty() {
        let model = MultiblockModel {
            idle: Some("custom:block/idle".into()),
            active: Some("custom:block/active".into()),
            building: None,
        };
        let textures = model_textures();
        let definition = test_definition("test:appearance", model.clone(), textures.clone());
        let appearance = ControllerAppearance::from_definition(&definition);
        assert_eq!(appearance.model, model);
        assert_eq!(appearance.textures, textures);
        assert_eq!(appearance.idle_model_id(), Some("custom:block/idle"));
        assert_eq!(
            appearance.idle_textures().get("front").map(String::as_str),
            Some("custom:block/front")
        );
        assert_eq!(ControllerAppearance::from_definition(&test_definition(
            "test:empty",
            MultiblockModel::default(),
            MultiblockTextures::default(),
        )), ControllerAppearance::EMPTY);
        assert_eq!(ControllerAppearance::EMPTY.idle_model_id(), None);
        assert!(ControllerAppearance::EMPTY.idle_textures().is_empty());
    }

    #[test]
    fn appearance_for_stack_reads_definition_component_and_lookup() {
        let stack = controller_stack_with_definition(Some("test:present"));
        let model = MultiblockModel {
            idle: Some("custom:block/idle".into()),
            ..Default::default()
        };
        let textures = model_textures();
        let definition = Arc::new(test_definition("test:present", model.clone(), textures.clone()));
        let appearance = ControllerAppearance::for_stack_with(&stack, |id| {
            (id == "test:present").then(|| Arc::clone(&definition))
        });
        assert_eq!(appearance.model, model);
        assert_eq!(appearance.textures, textures);

        let missing = ControllerAppearance::for_stack_with(&stack, |_| None);
        assert_eq!(missing, ControllerAppearance::EMPTY);

        let plain = controller_stack_with_definition(None);
        let untouched = ControllerAppearance::for_stack_with(&plain, |_| {
            panic!("sem componente nao deve consultar o registro")
        });
        assert_eq!(untouched, ControllerAppearance::EMPTY);
    }

    #[test]
    fn blockstate_config_decodes_flat_java_form() {
        let tag = config_tag(vec![
            ("neoforge:definition_type", Tag::String(MODEL_TYPE_ID.into())),
            ("model", Tag::String("infinity_nexus_multiblock:block/multiblock_controller".into())),
            ("active_model", Tag::String("infinity_nexus_multiblock:block/multiblock_controller_on".into())),
            ("building_model", Tag::String("infinity_nexus_multiblock:block/multiblock_controller_building".into())),
            ("y", Tag::Int(90)),
            ("x", Tag::Int(180)),
            ("z", Tag::Int(-90)),
            ("uvlock", Tag::Byte(1)),
        ]);
        let decoded = decode_blockstate_config(&tag).expect("valid config");
        assert_eq!(
            decoded,
            ControllerBlockStateConfig {
                model: VariantModel {
                    model: "infinity_nexus_multiblock:block/multiblock_controller".into(),
                    turns: [2, 1, 3],
                    uvlock: true,
                },
                active_model: Some("infinity_nexus_multiblock:block/multiblock_controller_on".into()),
                building_model: Some(
                    "infinity_nexus_multiblock:block/multiblock_controller_building".into()
                ),
            }
        );
    }

    #[test]
    fn blockstate_config_decodes_nested_variant_form_and_defaults() {
        let nested = config_tag(vec![
            (
                "model",
                config_tag(vec![
                    ("model", Tag::String("custom:block/controller".into())),
                    ("y", Tag::Int(270)),
                ]),
            ),
        ]);
        let decoded = decode_blockstate_config(&nested).expect("nested config");
        assert_eq!(decoded.model.model, "custom:block/controller");
        assert_eq!(decoded.model.turns, [0, 3, 0]);
        assert!(!decoded.model.uvlock);
        assert_eq!(decoded.active_model, None);
        assert_eq!(decoded.building_model, None);

        // Identificador sem namespace vira minecraft:<path> como Identifier.CODEC.
        let shorthand = config_tag(vec![("model", Tag::String("block/foo".into()))]);
        let decoded = decode_blockstate_config(&shorthand).expect("shorthand config");
        assert_eq!(decoded.model.model, "minecraft:block/foo");
    }

    #[test]
    fn blockstate_config_rejects_invalid_fields() {
        let missing = config_tag(vec![]);
        assert!(decode_blockstate_config(&missing).is_err());

        let wrong_model_type = config_tag(vec![("model", Tag::Int(1))]);
        assert!(decode_blockstate_config(&wrong_model_type).is_err());

        let invalid_id = config_tag(vec![("model", Tag::String("BAD ID".into()))]);
        assert!(decode_blockstate_config(&invalid_id).is_err());

        let bad_rotation = config_tag(vec![
            ("model", Tag::String("custom:block/controller".into())),
            ("y", Tag::Int(45)),
        ]);
        assert!(decode_blockstate_config(&bad_rotation).is_err());

        let bad_rotation_type = config_tag(vec![
            ("model", Tag::String("custom:block/controller".into())),
            ("x", Tag::String("90".into())),
        ]);
        assert!(decode_blockstate_config(&bad_rotation_type).is_err());

        let bad_uvlock = config_tag(vec![
            ("model", Tag::String("custom:block/controller".into())),
            ("uvlock", Tag::Int(2)),
        ]);
        assert!(decode_blockstate_config(&bad_uvlock).is_err());

        let bad_active = config_tag(vec![
            ("model", Tag::String("custom:block/controller".into())),
            ("active_model", Tag::Int(5)),
        ]);
        assert!(decode_blockstate_config(&bad_active).is_err());

        let invalid_active = config_tag(vec![
            ("model", Tag::String("custom:block/controller".into())),
            ("active_model", Tag::String("*bad*".into())),
        ]);
        assert!(decode_blockstate_config(&invalid_active).is_err());
    }

    fn state_properties(facing: Option<&str>, building: bool, processing: bool) -> BTreeMap<String, String> {
        let mut properties = BTreeMap::new();
        if let Some(facing) = facing {
            properties.insert("facing".to_string(), facing.to_string());
        }
        properties.insert("formed".to_string(), "false".to_string());
        properties.insert("processing".to_string(), processing.to_string());
        properties.insert("building".to_string(), building.to_string());
        properties
    }

    fn base_config(building: Option<&str>, active: Option<&str>) -> Tag {
        let mut entries = vec![
            ("model", Tag::String(CONTROLLER_IDLE_MODEL.into())),
            ("uvlock", Tag::Byte(1)),
            ("y", Tag::Int(90)),
        ];
        if let Some(active) = active {
            entries.push(("active_model", Tag::String(active.into())));
        }
        if let Some(building) = building {
            entries.push(("building_model", Tag::String(building.into())));
        }
        Tag::compound(entries)
    }

    #[test]
    fn plan_picks_selects_visual_model_and_facing_rotation() {
        let config = base_config(Some(CONTROLLER_BUILDING_MODEL), Some(CONTROLLER_ACTIVE_MODEL));
        let states = vec![
            state_properties(Some("north"), false, false),
            state_properties(Some("east"), false, false),
            state_properties(Some("south"), false, true),
            state_properties(Some("west"), true, false),
            state_properties(Some("west"), true, true),
            state_properties(None, false, false),
        ];
        let picks = plan_blockstate_picks(&config, &states).expect("picks");
        assert_eq!(picks.len(), states.len());
        assert_eq!(
            picks[0],
            BlockStateModelPick::Model {
                state: 0,
                model: CONTROLLER_IDLE_MODEL.into(),
                turns: [0, 1, 0],
                uvlock: true,
            }
        );
        assert_eq!(
            picks[1],
            BlockStateModelPick::Model {
                state: 1,
                model: CONTROLLER_IDLE_MODEL.into(),
                turns: [0, 2, 0],
                uvlock: true,
            }
        );
        assert_eq!(
            picks[2],
            BlockStateModelPick::Model {
                state: 2,
                model: CONTROLLER_ACTIVE_MODEL.into(),
                turns: [0, 3, 0],
                uvlock: true,
            }
        );
        // building vence processing e usa o building_model.
        assert_eq!(
            picks[3],
            BlockStateModelPick::Model {
                state: 3,
                model: CONTROLLER_BUILDING_MODEL.into(),
                turns: [0, 0, 0],
                uvlock: true,
            }
        );
        assert_eq!(
            picks[4],
            BlockStateModelPick::Model {
                state: 4,
                model: CONTROLLER_BUILDING_MODEL.into(),
                turns: [0, 0, 0],
                uvlock: true,
            }
        );
        // Sem facing: so a rotacao base da variante.
        assert_eq!(
            picks[5],
            BlockStateModelPick::Model {
                state: 5,
                model: CONTROLLER_IDLE_MODEL.into(),
                turns: [0, 1, 0],
                uvlock: true,
            }
        );
    }

    #[test]
    fn plan_picks_falls_back_when_optional_models_missing() {
        let states = vec![
            state_properties(Some("north"), false, false),
            state_properties(Some("north"), false, true),
            state_properties(Some("north"), true, false),
        ];
        // Sem active/building: tudo usa o modelo base.
        let plain = plan_blockstate_picks(&base_config(None, None), &states).expect("picks");
        for pick in &plain {
            match pick {
                BlockStateModelPick::Model { model, .. } => assert_eq!(model, CONTROLLER_IDLE_MODEL),
                other => panic!("pick inesperado: {other:?}"),
            }
        }
        // Sem building: building cai no active_model.
        let only_active =
            plan_blockstate_picks(&base_config(None, Some(CONTROLLER_ACTIVE_MODEL)), &states)
                .expect("picks");
        match &only_active[2] {
            BlockStateModelPick::Model { model, .. } => assert_eq!(model, CONTROLLER_ACTIVE_MODEL),
            other => panic!("pick inesperado: {other:?}"),
        }
        // Sem active e com building: active cai no base, building usa building.
        let only_building =
            plan_blockstate_picks(&base_config(Some(CONTROLLER_BUILDING_MODEL), None), &states)
                .expect("picks");
        match &only_building[1] {
            BlockStateModelPick::Model { model, .. } => assert_eq!(model, CONTROLLER_IDLE_MODEL),
            other => panic!("pick inesperado: {other:?}"),
        }
        match &only_building[2] {
            BlockStateModelPick::Model { model, .. } => assert_eq!(model, CONTROLLER_BUILDING_MODEL),
            other => panic!("pick inesperado: {other:?}"),
        }
    }

    #[test]
    fn plan_picks_errors_on_empty_states_or_bad_config() {
        let config = base_config(None, None);
        assert!(plan_blockstate_picks(&config, &[]).is_err());
        let bad = config_tag(vec![("model", Tag::String("custom:block/x".into())), ("x", Tag::Int(10))]);
        assert!(plan_blockstate_picks(&bad, &[state_properties(None, false, false)]).is_err());
    }

    fn json_fetch(entries: &[(&str, &str)]) -> impl FnMut(&str) -> Option<Vec<u8>> {
        let map: HashMap<String, Vec<u8>> = entries
            .iter()
            .map(|(resource, body)| ((*resource).to_string(), body.as_bytes().to_vec()))
            .collect();
        move |resource| map.get(resource).cloned()
    }

    #[test]
    fn model_resolver_reads_parent_chain_and_caches() {
        let mut resolver = ModelResolver::new();
        let calls = Cell::new(0usize);
        let mut fetch = |resource: &str| {
            calls.set(calls.get() + 1);
            match resource {
                "custom:models/block/child.json" => Some(br#"{"parent":"custom:block/parent"}"#.to_vec()),
                "custom:models/block/parent.json" => Some(br#"{"parent":"custom:block/root"}"#.to_vec()),
                "custom:models/block/root.json" => Some(br#"{"textures":{}}"#.to_vec()),
                _ => None,
            }
        };
        let resolved = resolver.resolve("custom:block/child", &mut fetch).expect("resolved");
        assert_eq!(resolved.root, "custom:block/child");
        assert_eq!(
            resolved.dependencies,
            vec![
                "custom:block/child".to_string(),
                "custom:block/parent".to_string(),
                "custom:block/root".to_string(),
            ]
        );
        assert_eq!(calls.get(), 3);
        // Segunda resolucao vem do cache sem ler recursos.
        let again = resolver.resolve("custom:block/child", &mut fetch).expect("cached");
        assert_eq!(again, resolved);
        assert_eq!(calls.get(), 3);
        assert_eq!(resolver.cache_len(), 1);

        // Limpar o cache forca nova leitura.
        resolver.clear();
        assert_eq!(resolver.cache_len(), 0);
        let refreshed = resolver.resolve("custom:block/child", &mut fetch).expect("reloaded");
        assert_eq!(refreshed, resolved);
        assert_eq!(calls.get(), 6);
    }

    #[test]
    fn model_resolver_caches_failures_for_missing_and_invalid_json() {
        let mut resolver = ModelResolver::new();
        let calls = Cell::new(0usize);
        let mut missing = |resource: &str| {
            calls.set(calls.get() + 1);
            let _ = resource;
            None
        };
        assert!(resolver.resolve("custom:block/missing", &mut missing).is_none());
        assert_eq!(calls.get(), 1);
        assert!(resolver.resolve("custom:block/missing", &mut missing).is_none());
        assert_eq!(calls.get(), 1);
        assert_eq!(resolver.cache_len(), 1);

        let mut invalid = |resource: &str| match resource {
            "custom:models/block/broken.json" => Some(b"{not json".to_vec()),
            _ => None,
        };
        assert!(resolver.resolve("custom:block/broken", &mut invalid).is_none());
        // Cache guarda tambem o resultado vazio (Optional.empty do Java).
        assert!(resolver.resolve("custom:block/broken", &mut invalid).is_none());
        assert_eq!(resolver.cache_len(), 2);
    }

    #[test]
    fn model_resolver_handles_non_object_bad_parent_and_cycles() {
        let mut resolver = ModelResolver::new();
        let mut bad = |resource: &str| match resource {
            "custom:models/block/array.json" => Some(b"[]".to_vec()),
            "custom:models/block/bad_parent.json" => Some(br#"{"parent": 5}"#.to_vec()),
            "custom:models/block/bad_parent_id.json" => Some(br#"{"parent":"BAD"}"#.to_vec()),
            _ => None,
        };
        assert!(resolver.resolve("custom:block/array", &mut bad).is_none());
        assert!(resolver.resolve("custom:block/bad_parent", &mut bad).is_none());
        assert!(resolver.resolve("custom:block/bad_parent_id", &mut bad).is_none());
        // Identificador invalido nem le recursos.
        assert!(resolver.resolve("BAD ID", &mut bad).is_none());

        let mut cycle = |resource: &str| match resource {
            "custom:models/block/a.json" => Some(br#"{"parent":"custom:block/b"}"#.to_vec()),
            "custom:models/block/b.json" => Some(br#"{"parent":"custom:block/a"}"#.to_vec()),
            _ => None,
        };
        let resolved = resolver.resolve("custom:block/a", &mut cycle).expect("cycle ok");
        assert_eq!(resolved.dependencies.len(), 2);

        // Modelo ausente do vanilla resolve para o missing model.
        assert!(resolver.resolve(MISSING_MODEL_ID, &mut cycle).is_none());
    }

    #[test]
    fn model_resolver_default_namespace_resources() {
        let mut resolver = ModelResolver::new();
        let mut fetch = |resource: &str| {
            if resource == "minecraft:models/block/stone.json" {
                Some(br#"{"parent":"minecraft:block/cube"}"#.to_vec())
            } else if resource == "minecraft:models/block/cube.json" {
                Some(br#"{}"#.to_vec())
            } else {
                None
            }
        };
        let resolved = resolver.resolve("block/stone", &mut fetch).expect("resolved");
        assert_eq!(
            resolved.dependencies,
            vec![
                "minecraft:block/stone".to_string(),
                "minecraft:block/cube".to_string()
            ]
        );
    }

    #[test]
    fn idle_part_model_uses_resolvable_custom_model_or_idle_fallback() {
        let custom = ControllerAppearance {
            model: MultiblockModel {
                idle: Some("custom:block/controller".into()),
                ..Default::default()
            },
            textures: MultiblockTextures::default(),
        };
        assert_eq!(
            idle_part_model(&custom, |id| id == "custom:block/controller"),
            "custom:block/controller"
        );
        // Modelo customizado ausente/invalido cai no idle padrao do mod.
        assert_eq!(
            idle_part_model(&custom, |_| false),
            CONTROLLER_IDLE_MODEL
        );
        // Sem modelo customizado (mesmo com texturas) usa o idle padrao.
        let textured = ControllerAppearance {
            model: MultiblockModel::default(),
            textures: model_textures(),
        };
        assert_eq!(
            idle_part_model(&textured, |_| panic!("nao deve resolver sem modelo")),
            CONTROLLER_IDLE_MODEL
        );
        assert_eq!(
            idle_part_model(&ControllerAppearance::EMPTY, |_| false),
            CONTROLLER_IDLE_MODEL
        );
    }

    #[test]
    fn refresh_bumps_epoch_only_when_definition_changes() {
        let before = model_set_epoch();
        assert!(!request_refresh_for_change(false));
        assert_eq!(model_set_epoch(), before);
        assert!(request_refresh_for_change(true));
        let after_change = model_set_epoch();
        assert!(after_change > before);
        request_refresh();
        assert!(model_set_epoch() > after_change);
    }

    #[test]
    fn only_blocks_atlas_clears_model_cache() {
        assert!(atlas_clears_model_cache(TextureAtlas::Blocks));
        assert!(!atlas_clears_model_cache(TextureAtlas::Gui));
    }

    #[test]
    fn facing_degrees_matches_java_blockstate_y_rotation() {
        assert_eq!(facing_degrees(Some("north")), 0.0);
        assert_eq!(facing_degrees(Some("east")), 90.0);
        assert_eq!(facing_degrees(Some("south")), 180.0);
        assert_eq!(facing_degrees(Some("west")), 270.0);
        assert_eq!(facing_degrees(None), 0.0);
    }

    #[test]
    fn empty_picks_point_every_state_at_controller_empty_model() {
        let config = base_config(Some(CONTROLLER_BUILDING_MODEL), Some(CONTROLLER_ACTIVE_MODEL));
        let states = vec![
            state_properties(Some("north"), false, false),
            state_properties(Some("east"), false, false),
            state_properties(Some("south"), false, true),
            state_properties(Some("west"), true, false),
        ];
        let picks = plan_blockstate_picks_empty(&config, &states).expect("picks");
        assert_eq!(picks.len(), states.len());
        for (index, pick) in picks.iter().enumerate() {
            assert_eq!(
                *pick,
                BlockStateModelPick::Model {
                    state: index as u32,
                    model: CONTROLLER_EMPTY_MODEL.into(),
                    turns: [0, 0, 0],
                    uvlock: false,
                }
            );
        }
        assert!(plan_blockstate_picks_empty(&config, &[]).is_err());
        let bad = config_tag(vec![
            ("model", Tag::String("custom:block/x".into())),
            ("x", Tag::Int(10)),
        ]);
        assert!(
            plan_blockstate_picks_empty(&bad, &[state_properties(None, false, false)]).is_err()
        );
    }

    #[test]
    fn standalone_models_registers_defaults_and_bundled_definition_models() {
        let mut models = Vec::new();
        let mut forms: Vec<mod_api::StandaloneModelForm> = Vec::new();
        {
            let mut event = mod_api::StandaloneModelsEvent {
                models: &mut models,
                forms: &mut forms,
            };
            register_standalone_models(&mut event);
        }
        assert!(forms.is_empty());
        assert_eq!(
            models,
            STANDALONE_MODELS
                .iter()
                .map(|id| (*id).to_string())
                .collect::<Vec<_>>()
        );
        for id in [
            CONTROLLER_IDLE_MODEL,
            CONTROLLER_ACTIVE_MODEL,
            CONTROLLER_BUILDING_MODEL,
            "infinity_nexus_multiblock:block/steam_generator",
            "minecraft:block/furnace",
            "minecraft:block/furnace_on",
            "minecraft:block/crafting_table",
        ] {
            assert!(models.iter().any(|existing| existing == id), "{id}");
        }
        // Chamada repetida nao duplica ids.
        {
            let mut event = mod_api::StandaloneModelsEvent {
                models: &mut models,
                forms: &mut forms,
            };
            register_standalone_models(&mut event);
        }
        assert_eq!(models.len(), STANDALONE_MODELS.len());
        let unique: HashSet<&str> = STANDALONE_MODELS.iter().copied().collect();
        assert_eq!(unique.len(), STANDALONE_MODELS.len());
        for id in STANDALONE_MODELS {
            Identifier::parse(id).expect("standalone model id valido");
        }
    }

    #[test]
    fn builtin_model_ids_match_controller_defaults() {
        assert_eq!(
            builtin_model_id(TextureState::Idle),
            CONTROLLER_IDLE_MODEL
        );
        assert_eq!(
            builtin_model_id(TextureState::Active),
            CONTROLLER_ACTIVE_MODEL
        );
        assert_eq!(
            builtin_model_id(TextureState::Building),
            CONTROLLER_BUILDING_MODEL
        );
    }

    #[test]
    fn definition_model_id_prefers_definition_then_visual_fallback() {
        let definition = test_definition(
            "test:models",
            MultiblockModel {
                idle: Some("custom:block/idle".into()),
                active: Some("custom:block/active".into()),
                building: Some("custom:block/building".into()),
            },
            MultiblockTextures::default(),
        );
        let known = |id: &str| {
            matches!(
                id,
                "custom:block/idle"
                    | "custom:block/active"
                    | "custom:block/building"
                    | CONTROLLER_IDLE_MODEL
                    | CONTROLLER_ACTIVE_MODEL
                    | CONTROLLER_BUILDING_MODEL
            )
        };
        assert_eq!(
            definition_model_id(Some(&definition), TextureState::Idle, known),
            "custom:block/idle"
        );
        assert_eq!(
            definition_model_id(Some(&definition), TextureState::Active, known),
            "custom:block/active"
        );
        assert_eq!(
            definition_model_id(Some(&definition), TextureState::Building, known),
            "custom:block/building"
        );

        // Modelo da definicao desconhecido cai no builtin do estado visual.
        let unknown = |id: &str| {
            matches!(
                id,
                CONTROLLER_IDLE_MODEL | CONTROLLER_ACTIVE_MODEL | CONTROLLER_BUILDING_MODEL
            )
        };
        assert_eq!(
            definition_model_id(Some(&definition), TextureState::Idle, unknown),
            CONTROLLER_IDLE_MODEL
        );
        assert_eq!(
            definition_model_id(Some(&definition), TextureState::Active, unknown),
            CONTROLLER_ACTIVE_MODEL
        );
        assert_eq!(
            definition_model_id(Some(&definition), TextureState::Building, unknown),
            CONTROLLER_BUILDING_MODEL
        );

        // Sem idle definido, active/building resolvem pelo fallback do
        // MultiblockModel (active -> idle, building -> active -> idle).
        let only_idle = test_definition(
            "test:only-idle",
            MultiblockModel {
                idle: Some("custom:block/idle".into()),
                ..Default::default()
            },
            MultiblockTextures::default(),
        );
        assert_eq!(
            definition_model_id(Some(&only_idle), TextureState::Active, known),
            "custom:block/idle"
        );
        assert_eq!(
            definition_model_id(Some(&only_idle), TextureState::Building, known),
            "custom:block/idle"
        );

        // Sem definicao usa o builtin do estado.
        assert_eq!(
            definition_model_id(None, TextureState::Idle, known),
            CONTROLLER_IDLE_MODEL
        );
        assert_eq!(
            definition_model_id(None, TextureState::Active, known),
            CONTROLLER_ACTIVE_MODEL
        );
        assert_eq!(
            definition_model_id(None, TextureState::Building, known),
            CONTROLLER_BUILDING_MODEL
        );

        // Estado sem builtin resolvido (ex.: active ausente) cai no idle.
        let only_idle_builtin = |id: &str| id == CONTROLLER_IDLE_MODEL;
        assert_eq!(
            definition_model_id(Some(&definition), TextureState::Active, only_idle_builtin),
            CONTROLLER_IDLE_MODEL
        );
        assert_eq!(
            definition_model_id(Some(&definition), TextureState::Building, only_idle_builtin),
            CONTROLLER_IDLE_MODEL
        );
    }

    #[test]
    fn standalone_models_cover_every_shipped_definition_model() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("data")
            .join("infinity_nexus_multiblock")
            .join("multiblock");
        let mut seen = Vec::new();
        for entry in std::fs::read_dir(&root).expect("multiblock definitions dir") {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("definition json");
            let value: mod_api::serde_json::Value =
                mod_api::serde_json::from_str(&text).expect("valid definition json");
            let Some(model) = value.get("model").and_then(|model| model.as_object()) else {
                continue;
            };
            for key in ["idle", "active", "building"] {
                let Some(raw) = model.get(key).and_then(|id| id.as_str()) else {
                    continue;
                };
                let id = Identifier::parse(raw)
                    .expect("valid model identifier")
                    .to_string();
                assert!(
                    STANDALONE_MODELS.iter().any(|known| *known == id.as_str()),
                    "{}: model.{key} = {id} nao esta em STANDALONE_MODELS",
                    path.display()
                );
                seen.push(id);
            }
        }
        for expected in [
            "infinity_nexus_multiblock:block/steam_generator",
            "minecraft:block/furnace",
            "minecraft:block/furnace_on",
            "minecraft:block/crafting_table",
        ] {
            assert!(
                seen.iter().any(|id| id == expected),
                "modelo embarcado esperado nao foi encontrado na varredura: {expected}"
            );
        }
        // Os modelos padrao do controlador (fallback por estado visual, sem
        // precisar de entrada em definicao) tambem sao standalone registrados.
        for expected in [
            CONTROLLER_IDLE_MODEL,
            CONTROLLER_ACTIVE_MODEL,
            CONTROLLER_BUILDING_MODEL,
        ] {
            assert!(
                STANDALONE_MODELS.iter().any(|id| *id == expected),
                "modelo padrao do controlador fora de STANDALONE_MODELS: {expected}"
            );
        }
    }

    fn seed_model_cache() {
        MODEL_RESOLVER
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .cache
            .insert("test:seeded".to_string(), None);
        assert!(model_cache_len() > 0);
    }

    #[test]
    fn atlas_blocks_clears_model_cache_and_bumps_epoch() {
        let _guard = lock_model_global();
        seed_model_cache();
        let before = model_set_epoch();
        on_texture_atlas_stitched(TextureAtlas::Blocks);
        assert_eq!(model_cache_len(), 0);
        assert!(model_set_epoch() > before);
    }

    #[test]
    fn non_blocks_atlas_keeps_model_cache_and_epoch() {
        let _guard = lock_model_global();
        seed_model_cache();
        let cached = model_cache_len();
        let before = model_set_epoch();
        on_texture_atlas_stitched(TextureAtlas::Gui);
        assert_eq!(model_cache_len(), cached);
        assert_eq!(model_set_epoch(), before);
    }

    #[test]
    fn logout_clears_model_cache_and_bumps_epoch() {
        let _guard = lock_model_global();
        seed_model_cache();
        let before = model_set_epoch();
        on_client_logging_out();
        assert_eq!(model_cache_len(), 0);
        assert!(model_set_epoch() > before);
    }

    #[test]
    fn definitions_changed_refreshes_only_when_definitions_are_loaded() {
        let before = model_set_epoch();
        assert!(!refresh_for_definitions_changed(false));
        assert_eq!(model_set_epoch(), before);
        assert!(refresh_for_definitions_changed(true));
        assert!(model_set_epoch() > before);
    }

    #[test]
    fn client_resources_reloaded_bumps_epoch() {
        let mut host = FakeHost::new();
        let before = model_set_epoch();
        on_client_resources_reloaded(&mut host);
        assert!(model_set_epoch() > before);
    }

    #[test]
    fn resolve_with_host_caches_hits_and_misses_until_clear() {
        let _guard = lock_model_global();
        clear_model_cache();
        let host = ResourceHost::new(&[
            ("custom:models/block/controller.json", r#"{"parent":"custom:block/base"}"#),
            ("custom:models/block/base.json", r#"{"textures":{}}"#),
        ]);
        let resolved = resolve_with_host(&host, "custom:block/controller").expect("resolved");
        assert_eq!(
            resolved.dependencies,
            vec![
                "custom:block/controller".to_string(),
                "custom:block/base".to_string()
            ]
        );
        assert_eq!(host.reads.get(), 2);
        assert_eq!(model_cache_len(), 1);

        // Cache hit: nao le recursos de novo.
        let again = resolve_with_host(&host, "custom:block/controller").expect("cached");
        assert_eq!(again, resolved);
        assert_eq!(host.reads.get(), 2);
        assert_eq!(model_cache_len(), 1);

        // Falha tambem e' cacheada (uma leitura da raiz ausente).
        assert!(resolve_with_host(&host, "custom:block/missing").is_none());
        assert_eq!(host.reads.get(), 3);
        assert_eq!(model_cache_len(), 2);
        assert!(resolve_with_host(&host, "custom:block/missing").is_none());
        assert_eq!(host.reads.get(), 3);

        // Limpar o cache forca nova leitura.
        clear_model_cache();
        assert_eq!(model_cache_len(), 0);
        let reloaded = resolve_with_host(&host, "custom:block/controller").expect("reloaded");
        assert_eq!(reloaded, resolved);
        assert_eq!(host.reads.get(), 5);
        clear_model_cache();
    }

    #[test]
    fn definition_model_id_switches_with_definition() {
        let first = test_definition(
            "test:first",
            MultiblockModel {
                idle: Some("custom:block/first".into()),
                ..Default::default()
            },
            MultiblockTextures::default(),
        );
        let second = test_definition(
            "test:second",
            MultiblockModel {
                idle: Some("custom:block/second".into()),
                ..Default::default()
            },
            MultiblockTextures::default(),
        );
        let known = |id: &str| {
            matches!(
                id,
                "custom:block/first"
                    | "custom:block/second"
                    | CONTROLLER_IDLE_MODEL
                    | CONTROLLER_ACTIVE_MODEL
                    | CONTROLLER_BUILDING_MODEL
            )
        };
        assert_eq!(
            definition_model_id(Some(&first), TextureState::Idle, known),
            "custom:block/first"
        );
        assert_eq!(
            definition_model_id(Some(&second), TextureState::Idle, known),
            "custom:block/second"
        );
        // Trocar para uma definicao sem modelo volta ao builtin do estado.
        let plain = test_definition(
            "test:plain",
            MultiblockModel::default(),
            MultiblockTextures::default(),
        );
        assert_eq!(
            definition_model_id(Some(&plain), TextureState::Idle, known),
            CONTROLLER_IDLE_MODEL
        );
        // building vence processing tambem na escolha do modelo da definicao.
        let building = test_definition(
            "test:building",
            MultiblockModel {
                idle: Some("custom:block/idle".into()),
                active: Some("custom:block/active".into()),
                building: Some("custom:block/building".into()),
            },
            MultiblockTextures::default(),
        );
        let visual = visual_state(true, true);
        assert_eq!(visual, TextureState::Building);
        assert_eq!(
            definition_model_id(
                Some(&building),
                visual,
                |id| matches!(
                    id,
                    "custom:block/idle"
                        | "custom:block/active"
                        | "custom:block/building"
                        | CONTROLLER_IDLE_MODEL
                        | CONTROLLER_ACTIVE_MODEL
                        | CONTROLLER_BUILDING_MODEL
                )
            ),
            "custom:block/building"
        );
    }

    #[test]
    fn special_renderer_extract_without_definition_uses_default_idle_model() {
        let host = ResourceHost::new(&[]);
        let stack = controller_stack_with_definition(None);
        let parts = ControllerSpecialRenderer
            .extract(&host, &stack, &config_tag(Vec::new()))
            .expect("parts");
        assert_eq!(parts, vec![SpecialModelPart::new(CONTROLLER_IDLE_MODEL)]);
        assert_eq!(host.reads.get(), 0, "sem definicao nao le recursos");
    }
}
