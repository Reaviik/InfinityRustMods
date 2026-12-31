//! Registro de addons de recursos (NeoForge: `MultiblockAddons`,
//! `MultiblockResourceType`, `JeiResourceBridge`, `MultiblockClientAddons`,
//! `ResourceListRenderer`; Fase 9H/9.48).
//!
//! No Java cada addon (Mekanism, Botania, Thaumaturge) registra um
//! `MultiblockResourceType` em `MultiblockAddons` e o codigo base so fala com
//! a interface. Aqui o registro e' global em processo (`OnceLock<RwLock<...>>`),
//! com as mesmas regras:
//!
//! - `register(type)`: id `[a-z][a-z0-9_]*` (senao panic com
//!   `Invalid multiblock resource kind: ...`), `putIfAbsent` e panic com
//!   `Duplicate multiblock resource kind: ...` se ja existir outra instancia
//!   com o mesmo id (a mesma instancia registrada de novo e' idempotente);
//! - `get`/`has`: tolerantes a id desconhecido/vazio;
//! - `all`: copia ordenada por `id`;
//! - `register_jei_bridge`/`jei_bridge` e
//!   `MultiblockClientAddons.register_resource_list_renderer`/`resource_list_renderer`:
//!   `put` que sobrescreve, sem validacao de id.
//!
//! Diferencas do Horizon (documentadas em `todolist.md` 9.48):
//!
//! - mods wasm separados nao compartilham memoria: o registro vale para o
//!   proprio processo/mod (um addon Rust futuro so consegue registrar tipos no
//!   mesmo `.hmod`); nao ha registro cruzado entre `.hmod`s e nao ha API do
//!   SDK/Horizon para um registro global de addons entre `.hmod`s (P3-6
//!   `[API]`);
//! - `ingredientCodec`/`outputCodec` sao os traits locais
//!   [`ResourceIngredientCodec`]/[`ResourceOutputCodec`], equivalentes aos
//!   `MapCodec` do DFU (o parser consome `"type"`, chama o codec do tipo
//!   registrado e, para tipo desconhecido, cai no codec canonico
//!   [`CanonicalResourceIngredientCodec`]/[`CanonicalResourceOutputCodec`] com
//!   os campos/validacoes do `Resource.codec` do Java; o `Ok` de
//!   `validateResourceId` e' ignorado no codec canonico, como no construtor
//!   Java, e codecs de addon fazem `xmap`/campos proprios como Mana/Essentia);
//! - `displayName` devolve `mod_api::Text` (o `Component` do Java): chave,
//!   fallback e estilos ficam intactos ate a UI; na fronteira de desenho o SDK
//!   recebe `&str`/`String` e o tooltip local achata com `.plain()` (P3-6
//!   `[API]`: estilos ricos do `Component` se perdem no desenho);
//! - `createStorage` devolve o `MultiblockResourceStorage` generico concreto;
//!   o contrato da interface Java fica em
//!   [`crate::storage::ResourceStorageContract`] (com os defaults), mas nao
//!   ha como devolver um backend arbitrario do addon nem compartilhar objeto
//!   de storage entre `.hmod`s (P3-6 `[API]`);
//! - `JeiResourceBridge`/`ResourceListRenderer` recebem tipos locais
//!   gravadores no lugar das APIs do JEI/`GuiGraphicsExtractor` (JEI fora de
//!   escopo; o renderer de lista local ja e' chamado pela screen);
//! - `ResourceStorageHooks` (validacao/nome/cor) e' montado a partir do tipo
//!   registrado por [`hooks_for_resource_type`].
//!
//! Em build de producao o registro nasce com os tipos locais de addon de
//! [`crate::addon_resources::builtin_resource_types`] (`mana`, `essentia`,
//! `chemical`). Em builds de teste (`cfg(test)`) o registro nasce com quatro
//! tipos genericos (`chemical`, `essentia`, `mana`, `gas`) para os testes
//! existentes que constroem definicoes manualmente: validam qualquer
//! `Identifier`, nome = id cru e cor branca (`0xFFFFFFFF`), reproduzindo o
//! fallback anterior; os tipos locais sao exercitados por construcao direta.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock, RwLock};

use mod_api::serde_json::{Map, Value};
use mod_api::Text;

type JsonObject = Map<String, Value>;

use crate::callbacks::SharedCallback;
use crate::definitions::types::{MultiblockDefinition, ResourceTankInfo};
use crate::recipes::{
    RecipeIngredient, RecipeOutput, ResourceIngredient, ResourceOutput,
};
use crate::storage::{
    MultiblockResourceStorage, ResourceStorageHooks, ResourceTankConfig,
};

pub use crate::recipes::{CanonicalResourceIngredientCodec, CanonicalResourceOutputCodec};

// ---------------------------------------------------------------------------
// Codecs de recurso (equivalente local a MapCodec do DFU)
// ---------------------------------------------------------------------------

/// Equivalente local ao `MapCodec<? extends MultiblockRecipeIngredient>` de
/// `MultiblockResourceType.ingredientCodec()`.
///
/// O dispatch do parser consome o campo `"type"` antes de chamar o codec,
/// entao `decode` recebe o objeto sem precisar do `kind` e devolve o
/// `ResourceIngredient` ja validado/normalizado (como o construtor de
/// `Resource` no Java). `encode` devolve os campos do recurso (sem `"type"`),
/// omitindo campos opcionais iguais ao default como o DFU.
pub trait ResourceIngredientCodec: Send + Sync {
    fn decode(
        &self,
        input: &JsonObject,
        what: &str,
    ) -> Result<RecipeIngredient, String>;

    fn encode(&self, ingredient: &RecipeIngredient) -> JsonObject;
}

/// Equivalente local ao `MapCodec<? extends MultiblockRecipeOutput>` de
/// `MultiblockResourceType.outputCodec()`.
pub trait ResourceOutputCodec: Send + Sync {
    fn decode(&self, input: &JsonObject, what: &str) -> Result<RecipeOutput, String>;

    fn encode(&self, output: &RecipeOutput) -> JsonObject;
}

// ---------------------------------------------------------------------------
// MultiblockResourceType
// ---------------------------------------------------------------------------

/// `MultiblockResourceType` (`api/addon/MultiblockResourceType.java`).
pub trait MultiblockResourceType: Send + Sync {
    /// Id do tipo (`[a-z][a-z0-9_]*`).
    fn id(&self) -> &str;

    /// `createStorage(definition, config, onChanged)`: storage do kind para a
    /// definicao (tanques, filtros/portas, hooks e callback de mudanca).
    fn create_storage(
        &self,
        definition: &MultiblockDefinition,
        config: Option<&Value>,
        on_changed: SharedCallback,
    ) -> MultiblockResourceStorage;

    /// `describeTanks(config)`: tanques validos da configuracao
    /// (`capabilities.<kind>`).
    fn describe_tanks(&self, config: Option<&Value>) -> Vec<ResourceTankInfo>;

    /// `ingredientCodec()`: codec dos ingredientes de receita do kind. O
    /// default e' o codec canonico `Resource.codec(id)` (`id` + `amount`).
    fn ingredient_codec(&self) -> Arc<dyn ResourceIngredientCodec> {
        Arc::new(CanonicalResourceIngredientCodec::new(self.id()))
    }

    /// `outputCodec()`: codec das saidas de receita do kind. O default e' o
    /// codec canonico `Resource.codec(id)` (`id` + `amount` + `tank` +
    /// `chance`).
    fn output_codec(&self) -> Arc<dyn ResourceOutputCodec> {
        Arc::new(CanonicalResourceOutputCodec::new(self.id()))
    }

    /// `validateResourceId(resourceId)`: `Ok(id_canonico)` ou a mensagem de
    /// erro do `DataResult` (o Java usa `error().get().message()`).
    fn validate_resource_id(&self, id: &str) -> Result<String, String>;

    /// `displayName(resourceId)` devolvendo `Component` (`mod_api::Text`: a
    /// chave de traducao/fallback/estilos ficam intactos ate a UI).
    fn display_name(&self, id: &str) -> Text;

    /// `color(resourceId)` ARGB.
    fn color(&self, id: &str) -> u32;
}

/// `ResourceStorageHooks` a partir de um tipo registrado: validacao/normalizacao
/// canonica via `validate_resource_id` (`Ok(id)` vira o id resolvido, `Err`
/// invalida), nome via `display_name` e cor via `color`.
pub fn hooks_for_resource_type(type_: Arc<dyn MultiblockResourceType>) -> ResourceStorageHooks {
    let resolver = Arc::clone(&type_);
    let display = Arc::clone(&type_);
    let color = type_;
    ResourceStorageHooks::default()
        .with_resource_resolver(move |id| resolver.validate_resource_id(id).ok())
        .with_display_name(move |id| display.display_name(id))
        .with_color(move |id| color.color(id))
}

// ---------------------------------------------------------------------------
// Configuracao generica de tanques (fallback de describeTanks/createStorage)
// ---------------------------------------------------------------------------

fn json_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn json_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value.trunc() as i64)),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Le `ResourceTankInfo` de `capabilities.<kind>` (array direto ou objeto
/// `{ "tanks": [...] }`), pulando entradas invalidas como
/// `storage::parse_resource_tanks`. Equivalente ao `describeTanks` dos addons
/// (Mekanism/Mana) quando so id/capacidade importam.
pub fn describe_tanks_from_config(config: Option<&Value>) -> Vec<ResourceTankInfo> {
    let array = match config {
        Some(Value::Array(entries)) => Some(entries.as_slice()),
        Some(Value::Object(object)) => object
            .get("tanks")
            .and_then(Value::as_array)
            .map(Vec::as_slice),
        _ => None,
    };
    let Some(array) = array else {
        return Vec::new();
    };
    let mut tanks = Vec::new();
    for element in array {
        let Value::Object(object) = element else {
            continue;
        };
        let Some(id) = object.get("id").and_then(json_text) else {
            continue;
        };
        if id.trim().is_empty() {
            continue;
        }
        let capacity = object.get("capacity").and_then(json_i64).unwrap_or(0);
        if capacity < 1 {
            continue;
        }
        tanks.push(ResourceTankInfo::new(id, capacity));
    }
    tanks
}

/// Constroi o `MultiblockResourceStorage` generico de um kind: tanques de
/// `parse_resource_tanks(config)` (com filtros/portas) ou, se a config nao
/// render tanques, os `ResourceTankInfo` da definicao (limites = capacidade).
pub(crate) fn build_generic_storage(
    kind: &str,
    config: Option<&Value>,
    definition_tanks: &[ResourceTankInfo],
    on_changed: SharedCallback,
    hooks: ResourceStorageHooks,
) -> MultiblockResourceStorage {
    let snapshot = crate::definitions::registry::registry_snapshot();
    let parsed = crate::storage::parse_resource_tanks(config, &snapshot);
    if !parsed.is_empty() || definition_tanks.is_empty() {
        return MultiblockResourceStorage::with_callback(
            kind.to_string(),
            parsed,
            on_changed,
            hooks,
        );
    }
    let fallback = definition_tanks
        .iter()
        .map(|tank| ResourceTankConfig {
            id: tank.id.clone(),
            capacity: tank.capacity,
            max_receive: tank.capacity,
            max_extract: tank.capacity,
            filter: Vec::new(),
            port: None,
        })
        .collect();
    MultiblockResourceStorage::with_callback(kind.to_string(), fallback, on_changed, hooks)
}

// ---------------------------------------------------------------------------
// MultiblockAddons
// ---------------------------------------------------------------------------

type TypeMap = BTreeMap<String, Arc<dyn MultiblockResourceType>>;
type BridgeMap = BTreeMap<String, Arc<dyn JeiResourceBridge>>;

static TYPES: OnceLock<RwLock<TypeMap>> = OnceLock::new();
static JEI_BRIDGES: OnceLock<RwLock<BridgeMap>> = OnceLock::new();

fn types() -> &'static RwLock<TypeMap> {
    TYPES.get_or_init(|| {
        #[cfg(test)]
        {
            RwLock::new(test_default_types())
        }
        #[cfg(not(test))]
        {
            RwLock::new(crate::addon_resources::builtin_resource_types())
        }
    })
}

fn bridges() -> &'static RwLock<BridgeMap> {
    JEI_BRIDGES.get_or_init(|| RwLock::new(BTreeMap::new()))
}

fn read_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn write_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `id.matches("[a-z][a-z0-9_]*")` do Java (ASCII).
pub fn is_valid_resource_kind(id: &str) -> bool {
    let mut chars = id.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
}

/// `MultiblockAddons`: registro global de tipos de recurso e pontes JEI.
pub struct MultiblockAddons;

impl MultiblockAddons {
    /// `registerJeiBridge(kind, bridge)`: `put` que sobrescreve.
    pub fn register_jei_bridge(kind: &str, bridge: Arc<dyn JeiResourceBridge>) {
        write_lock(bridges()).insert(kind.to_string(), bridge);
    }

    /// `jeiBridge(kind)`; id desconhecido/vazio devolve `None`.
    pub fn jei_bridge(kind: &str) -> Option<Arc<dyn JeiResourceBridge>> {
        read_lock(bridges()).get(kind).cloned()
    }

    /// `register(type)`: valida o id e usa `putIfAbsent`.
    ///
    /// Panics (como as excecoes do Java):
    /// - `Invalid multiblock resource kind: {id}` se o id nao casar
    ///   `[a-z][a-z0-9_]*`;
    /// - `Duplicate multiblock resource kind: {id}` se ja houver outra
    ///   instancia com o mesmo id (a mesma instancia e' idempotente).
    pub fn register(type_: Arc<dyn MultiblockResourceType>) {
        let id = type_.id().to_string();
        if !is_valid_resource_kind(&id) {
            panic!("Invalid multiblock resource kind: {id}");
        }
        let mut map = write_lock(types());
        if let Some(previous) = map.get(&id) {
            if !Arc::ptr_eq(previous, &type_) {
                panic!("Duplicate multiblock resource kind: {id}");
            }
            return;
        }
        map.insert(id, type_);
    }

    /// `get(id)`; id desconhecido/vazio devolve `None`.
    pub fn get(id: &str) -> Option<Arc<dyn MultiblockResourceType>> {
        read_lock(types()).get(id).cloned()
    }

    /// `has(id)`.
    pub fn has(id: &str) -> bool {
        read_lock(types()).contains_key(id)
    }

    /// `all()`: copia ordenada por `id`.
    pub fn all() -> Vec<Arc<dyn MultiblockResourceType>> {
        let mut list: Vec<_> = read_lock(types()).values().cloned().collect();
        list.sort_by(|a, b| a.id().cmp(b.id()));
        list
    }
}

/// Dispatch de `MultiblockRecipeIngredient.MAP_CODEC`: tipo registrado usa
/// `type.ingredientCodec()`; tipo desconhecido cai no codec canonico
/// `Resource.codec(kind)` (que valida o kind no construtor).
pub fn ingredient_codec_for(kind: &str) -> Arc<dyn ResourceIngredientCodec> {
    match MultiblockAddons::get(kind) {
        Some(type_) => type_.ingredient_codec(),
        None => Arc::new(CanonicalResourceIngredientCodec::new(kind)),
    }
}

/// Dispatch de `MultiblockRecipeOutput.MAP_CODEC`: equivalente ao de inputs.
pub fn output_codec_for(kind: &str) -> Arc<dyn ResourceOutputCodec> {
    match MultiblockAddons::get(kind) {
        Some(type_) => type_.output_codec(),
        None => Arc::new(CanonicalResourceOutputCodec::new(kind)),
    }
}

// ---------------------------------------------------------------------------
// JeiResourceBridge (adaptacao local sem as APIs do JEI)
// ---------------------------------------------------------------------------

/// Chamada de recurso registrada por uma ponte JEI/um slot local.
#[derive(Clone, Debug, PartialEq)]
pub enum JeiResourceCall {
    Input(ResourceIngredient),
    Output(ResourceOutput),
}

/// Entrada registrada em [`JeiRecipeSlotBuilder`]/[`JeiRecipeLayoutBuilder`].
#[derive(Clone, Debug, PartialEq)]
pub struct JeiResourceEntry {
    pub call: JeiResourceCall,
    /// Dimensoes do `addInput/addOutput(slot, ..., width, height)`; `None`
    /// quando a chamada sem tamanho foi usada.
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub invisible: bool,
}

/// Substituto local de `IRecipeSlotBuilder`: grava o que a ponte adicionar
/// (o JEI nao existe no SDK do Horizon; o JEI fica para uma integracao
/// futura).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JeiRecipeSlotBuilder {
    entries: Vec<JeiResourceEntry>,
}

impl JeiRecipeSlotBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[JeiResourceEntry] {
        &self.entries
    }

    pub fn add_input(&mut self, input: &ResourceIngredient) {
        self.entries.push(JeiResourceEntry {
            call: JeiResourceCall::Input(input.clone()),
            width: None,
            height: None,
            invisible: false,
        });
    }

    pub fn add_input_with_size(
        &mut self,
        input: &ResourceIngredient,
        width: i32,
        height: i32,
    ) {
        self.entries.push(JeiResourceEntry {
            call: JeiResourceCall::Input(input.clone()),
            width: Some(width),
            height: Some(height),
            invisible: false,
        });
    }

    pub fn add_output(&mut self, output: &ResourceOutput) {
        self.entries.push(JeiResourceEntry {
            call: JeiResourceCall::Output(output.clone()),
            width: None,
            height: None,
            invisible: false,
        });
    }

    pub fn add_output_with_size(
        &mut self,
        output: &ResourceOutput,
        width: i32,
        height: i32,
    ) {
        self.entries.push(JeiResourceEntry {
            call: JeiResourceCall::Output(output.clone()),
            width: Some(width),
            height: Some(height),
            invisible: false,
        });
    }
}

/// Substituto local de `IRecipeLayoutBuilder`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JeiRecipeLayoutBuilder {
    entries: Vec<JeiResourceEntry>,
}

impl JeiRecipeLayoutBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[JeiResourceEntry] {
        &self.entries
    }

    pub fn add_invisible_input(&mut self, input: &ResourceIngredient) {
        self.entries.push(JeiResourceEntry {
            call: JeiResourceCall::Input(input.clone()),
            width: None,
            height: None,
            invisible: true,
        });
    }

    pub fn add_invisible_output(&mut self, output: &ResourceOutput) {
        self.entries.push(JeiResourceEntry {
            call: JeiResourceCall::Output(output.clone()),
            width: None,
            height: None,
            invisible: true,
        });
    }
}

/// `JeiResourceBridge` (`api/addon/JeiResourceBridge.java`) adaptada aos
/// construtores locais [`JeiRecipeSlotBuilder`]/[`JeiRecipeLayoutBuilder`].
///
/// As sobrecargas com `width`/`height` do Java viram `add_input_sized`/
/// `add_output_sized`, com o mesmo default delegando para as versoes sem
/// tamanho.
pub trait JeiResourceBridge: Send + Sync {
    fn add_input(&self, slot: &mut JeiRecipeSlotBuilder, input: &ResourceIngredient);

    fn add_output(&self, slot: &mut JeiRecipeSlotBuilder, output: &ResourceOutput);

    fn add_input_sized(
        &self,
        slot: &mut JeiRecipeSlotBuilder,
        input: &ResourceIngredient,
        width: i32,
        height: i32,
    ) {
        let _ = (width, height);
        self.add_input(slot, input);
    }

    fn add_output_sized(
        &self,
        slot: &mut JeiRecipeSlotBuilder,
        output: &ResourceOutput,
        width: i32,
        height: i32,
    ) {
        let _ = (width, height);
        self.add_output(slot, output);
    }

    fn add_invisible_input(
        &self,
        builder: &mut JeiRecipeLayoutBuilder,
        input: &ResourceIngredient,
    );

    fn add_invisible_output(
        &self,
        builder: &mut JeiRecipeLayoutBuilder,
        output: &ResourceOutput,
    );
}

// ---------------------------------------------------------------------------
// MultiblockClientAddons / ResourceListRenderer
// ---------------------------------------------------------------------------

/// `ResourceListRenderer` (`api/addon/client/ResourceListRenderer.java`).
pub trait ResourceListRenderer: Send + Sync {
    /// `renderIcon(graphics, x, y, size, resourceId, amount)`. Chamado sempre
    /// que ha um renderer registrado para o kind (mesmo com `size <= 0`, como
    /// o Java).
    fn render_icon(
        &self,
        draw: &mut dyn mod_api::DrawContext,
        x: i32,
        y: i32,
        size: i32,
        resource_id: &str,
        amount: i64,
    );
}

type RendererMap = BTreeMap<String, Arc<dyn ResourceListRenderer>>;

static RESOURCE_LIST_RENDERERS: OnceLock<RwLock<RendererMap>> = OnceLock::new();

fn renderers() -> &'static RwLock<RendererMap> {
    RESOURCE_LIST_RENDERERS.get_or_init(|| RwLock::new(BTreeMap::new()))
}

/// `MultiblockClientAddons`: registro de renderers de lista de recursos.
pub struct MultiblockClientAddons;

impl MultiblockClientAddons {
    /// `registerResourceListRenderer(kind, renderer)`: `put` que sobrescreve.
    pub fn register_resource_list_renderer(kind: &str, renderer: Arc<dyn ResourceListRenderer>) {
        write_lock(renderers()).insert(kind.to_string(), renderer);
    }

    /// `resourceListRenderer(kind)`; id desconhecido/vazio devolve `None`.
    pub fn resource_list_renderer(kind: &str) -> Option<Arc<dyn ResourceListRenderer>> {
        read_lock(renderers()).get(kind).cloned()
    }
}

// ---------------------------------------------------------------------------
// Tipos genericos de teste (chemical/essentia/mana/gas)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod test_defaults {
    use super::*;

    /// Tipo generico dos testes existentes: aceita qualquer `Identifier`,
    /// nome = id cru, cor branca e tanques da config (ou fallback da
    /// definicao).
    struct GenericTestResourceType {
        id: String,
    }

    impl MultiblockResourceType for GenericTestResourceType {
        fn id(&self) -> &str {
            &self.id
        }

        fn create_storage(
            &self,
            definition: &MultiblockDefinition,
            config: Option<&Value>,
            on_changed: SharedCallback,
        ) -> MultiblockResourceStorage {
            let hooks = ResourceStorageHooks::default()
                .with_resource_validator(|id| mod_api::Identifier::parse(id).is_ok())
                .with_display_name(|id| Text::literal(id))
                .with_color(|_| 0xFFFF_FFFF);
            build_generic_storage(
                &self.id,
                config,
                definition.resource_tanks(&self.id),
                on_changed,
                hooks,
            )
        }

        fn describe_tanks(&self, config: Option<&Value>) -> Vec<ResourceTankInfo> {
            describe_tanks_from_config(config)
        }

        fn validate_resource_id(&self, id: &str) -> Result<String, String> {
            if mod_api::Identifier::parse(id).is_ok() {
                Ok(id.to_string())
            } else {
                Err(format!("Invalid resource id: {id}"))
            }
        }

        fn display_name(&self, id: &str) -> Text {
            Text::literal(id)
        }

        fn color(&self, _id: &str) -> u32 {
            0xFFFF_FFFF
        }
    }

    pub(super) fn default_types() -> BTreeMap<String, Arc<dyn MultiblockResourceType>> {
        let mut map: BTreeMap<String, Arc<dyn MultiblockResourceType>> = BTreeMap::new();
        for kind in ["chemical", "essentia", "gas", "mana"] {
            let type_: Arc<dyn MultiblockResourceType> = Arc::new(GenericTestResourceType {
                id: kind.to_string(),
            });
            map.insert(kind.to_string(), type_);
        }
        map
    }
}

#[cfg(test)]
use test_defaults::default_types as test_default_types;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use mod_api::serde_json::json;

    use crate::definitions::types::{
        CapabilityPorts, MultiblockModel, MultiblockPattern, MultiblockShape, MultiblockSounds,
        MultiblockTextures, MultiblockType,
    };

    fn base_definition() -> MultiblockDefinition {
        MultiblockDefinition {
            id: "infinity_nexus_multiblock:addons_test".to_string(),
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

    struct NamedType {
        id: String,
        stored: AtomicUsize,
    }

    impl MultiblockResourceType for NamedType {
        fn id(&self) -> &str {
            &self.id
        }

        fn create_storage(
            &self,
            definition: &MultiblockDefinition,
            config: Option<&Value>,
            on_changed: SharedCallback,
        ) -> MultiblockResourceStorage {
            build_generic_storage(
                &self.id,
                config,
                definition.resource_tanks(&self.id),
                on_changed,
                hooks_for_resource_type(Arc::new(Self {
                    id: self.id.clone(),
                    stored: AtomicUsize::new(0),
                })),
            )
        }

        fn describe_tanks(&self, config: Option<&Value>) -> Vec<ResourceTankInfo> {
            describe_tanks_from_config(config)
        }

        fn validate_resource_id(&self, id: &str) -> Result<String, String> {
            self.stored.fetch_add(1, Ordering::SeqCst);
            if id.starts_with("test:") {
                Ok(id.to_string())
            } else {
                Err(format!("Unknown test resource: {id}"))
            }
        }

        fn display_name(&self, id: &str) -> Text {
            Text::literal(format!("Name({id})"))
        }

        fn color(&self, _id: &str) -> u32 {
            0xFF12_3456
        }
    }

    fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
        match payload.downcast_ref::<String>() {
            Some(message) => message.clone(),
            None => match payload.downcast_ref::<&str>() {
                Some(message) => (*message).to_string(),
                None => String::new(),
            },
        }
    }

    #[test]
    fn resource_type_registry_registers_looks_up_sorts_and_rejects_duplicates() {
        // Em testes os tipos genericos chemical/mana/gas nascem registrados.
        assert!(MultiblockAddons::has("chemical"));
        assert!(MultiblockAddons::has("mana"));
        assert!(MultiblockAddons::has("gas"));
        assert_eq!(
            MultiblockAddons::get("chemical").map(|t| t.id().to_string()),
            Some("chemical".to_string())
        );
        assert!(MultiblockAddons::get("missing_kind_xyz").is_none());
        assert!(MultiblockAddons::get("").is_none());
        assert!(!MultiblockAddons::has("missing_kind_xyz"));

        let alpha = Arc::new(NamedType {
            id: "test_addons_alpha".to_string(),
            stored: AtomicUsize::new(0),
        });
        let beta = Arc::new(NamedType {
            id: "test_addons_beta".to_string(),
            stored: AtomicUsize::new(0),
        });
        MultiblockAddons::register(alpha.clone());
        MultiblockAddons::register(beta.clone());
        // Mesma instancia de novo: idempotente.
        MultiblockAddons::register(alpha.clone());
        assert!(MultiblockAddons::has("test_addons_alpha"));
        assert!(Arc::ptr_eq(
            &MultiblockAddons::get("test_addons_alpha").expect("alpha"),
            &(alpha as Arc<dyn MultiblockResourceType>)
        ));

        // Outra instancia com o mesmo id: IllegalStateException.
        let duplicate = Arc::new(NamedType {
            id: "test_addons_alpha".to_string(),
            stored: AtomicUsize::new(0),
        });
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            MultiblockAddons::register(duplicate);
        }))
        .expect_err("duplicate must panic");
        assert_eq!(
            panic_message(error),
            "Duplicate multiblock resource kind: test_addons_alpha"
        );

        // Ids invalidos: IllegalArgumentException.
        for invalid in ["", "Bad", "1bad", "bad-kind", "bad kind", "bad.kind"] {
            let type_: Arc<dyn MultiblockResourceType> = Arc::new(NamedType {
                id: invalid.to_string(),
                stored: AtomicUsize::new(0),
            });
            let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                MultiblockAddons::register(type_);
            }))
            .expect_err("invalid kind must panic");
            assert_eq!(
                panic_message(error),
                format!("Invalid multiblock resource kind: {invalid}")
            );
        }
        assert!(is_valid_resource_kind("a"));
        assert!(is_valid_resource_kind("chemical_2"));
        assert!(is_valid_resource_kind("a_b"));
        assert!(!is_valid_resource_kind("_a"));
        assert!(!is_valid_resource_kind("a-b"));

        // all() e' copia ordenada por id (nunca lock vivo).
        let all = MultiblockAddons::all();
        let ids: Vec<&str> = all.iter().map(|t| t.id()).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(ids, sorted);
        assert!(ids.contains(&"test_addons_alpha"));
        assert!(ids.contains(&"test_addons_beta"));
        assert!(ids.contains(&"chemical"));
        assert!(ids.contains(&"mana"));
        assert!(ids.contains(&"gas"));
    }

    #[derive(Default)]
    struct RecordingBridge {
        tag: &'static str,
    }

    impl JeiResourceBridge for RecordingBridge {
        fn add_input(&self, slot: &mut JeiRecipeSlotBuilder, input: &ResourceIngredient) {
            assert_eq!(self.tag, "first");
            slot.add_input(input);
        }

        fn add_output(&self, slot: &mut JeiRecipeSlotBuilder, output: &ResourceOutput) {
            assert_eq!(self.tag, "first");
            slot.add_output(output);
        }

        fn add_invisible_input(
            &self,
            builder: &mut JeiRecipeLayoutBuilder,
            input: &ResourceIngredient,
        ) {
            assert_eq!(self.tag, "first");
            builder.add_invisible_input(input);
        }

        fn add_invisible_output(
            &self,
            builder: &mut JeiRecipeLayoutBuilder,
            output: &ResourceOutput,
        ) {
            assert_eq!(self.tag, "first");
            builder.add_invisible_output(output);
        }
    }

    #[test]
    fn jei_bridge_registry_overwrites_and_default_sized_calls_delegate() {
        let first: Arc<dyn JeiResourceBridge> = Arc::new(RecordingBridge { tag: "first" });
        MultiblockAddons::register_jei_bridge("test_bridge_kind", first);
        assert!(MultiblockAddons::jei_bridge("test_bridge_kind").is_some());
        assert!(MultiblockAddons::jei_bridge("missing_bridge_kind").is_none());
        assert!(MultiblockAddons::jei_bridge("").is_none());

        let input = ResourceIngredient {
            kind: "chemical".to_string(),
            id: "mekanism:hydrogen".to_string(),
            amount: 10,
        };
        let output = ResourceOutput {
            kind: "chemical".to_string(),
            id: "mekanism:oxygen".to_string(),
            amount: 5,
            tank: "out".to_string(),
            chance: 1.0,
        };
        let bridge = MultiblockAddons::jei_bridge("test_bridge_kind").expect("bridge");
        let mut slot = JeiRecipeSlotBuilder::new();
        bridge.add_input(&mut slot, &input);
        bridge.add_output(&mut slot, &output);
        // Defaults do Java: versoes com width/height chamam as sem tamanho.
        bridge.add_input_sized(&mut slot, &input, 18, 18);
        bridge.add_output_sized(&mut slot, &output, 20, 10);
        let entries = slot.entries();
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].call, JeiResourceCall::Input(input.clone()));
        assert_eq!((entries[0].width, entries[0].height), (None, None));
        assert_eq!(entries[1].call, JeiResourceCall::Output(output.clone()));
        assert_eq!(entries[3].call, JeiResourceCall::Output(output.clone()));
        assert_eq!((entries[3].width, entries[3].height), (None, None));
        assert!(entries.iter().all(|entry| !entry.invisible));

        let mut layout = JeiRecipeLayoutBuilder::new();
        bridge.add_invisible_input(&mut layout, &input);
        bridge.add_invisible_output(&mut layout, &output);
        assert_eq!(layout.entries().len(), 2);
        assert!(layout.entries()[0].invisible);
        assert_eq!(layout.entries()[0].call, JeiResourceCall::Input(input));
        assert_eq!(layout.entries()[1].call, JeiResourceCall::Output(output));

        // Sobrescreve a ponte: a nova e' usada.
        struct Replacement;
        impl JeiResourceBridge for Replacement {
            fn add_input(&self, slot: &mut JeiRecipeSlotBuilder, input: &ResourceIngredient) {
                slot.add_input_with_size(input, 7, 9);
            }
            fn add_output(&self, slot: &mut JeiRecipeSlotBuilder, output: &ResourceOutput) {
                slot.add_output_with_size(output, 8, 10);
            }
            fn add_invisible_input(
                &self,
                _builder: &mut JeiRecipeLayoutBuilder,
                _input: &ResourceIngredient,
            ) {
            }
            fn add_invisible_output(
                &self,
                _builder: &mut JeiRecipeLayoutBuilder,
                _output: &ResourceOutput,
            ) {
            }
        }
        MultiblockAddons::register_jei_bridge("test_bridge_kind", Arc::new(Replacement));
        let replaced = MultiblockAddons::jei_bridge("test_bridge_kind").expect("replaced");
        let mut slot = JeiRecipeSlotBuilder::new();
        let probe = ResourceIngredient {
            kind: "chemical".to_string(),
            id: "mekanism:hydrogen".to_string(),
            amount: 10,
        };
        replaced.add_input(&mut slot, &probe);
        assert_eq!((slot.entries()[0].width, slot.entries()[0].height), (Some(7), Some(9)));
    }

    struct TestRenderer {
        marker: u32,
    }

    impl ResourceListRenderer for TestRenderer {
        fn render_icon(
            &self,
            _draw: &mut dyn mod_api::DrawContext,
            _x: i32,
            _y: i32,
            _size: i32,
            _resource_id: &str,
            _amount: i64,
        ) {
            let _ = self.marker;
        }
    }

    #[test]
    fn client_addons_registers_and_overwrites_resource_list_renderers() {
        assert!(MultiblockClientAddons::resource_list_renderer("test_no_renderer").is_none());
        assert!(MultiblockClientAddons::resource_list_renderer("").is_none());
        MultiblockClientAddons::register_resource_list_renderer(
            "test_renderer_kind",
            Arc::new(TestRenderer { marker: 1 }),
        );
        let first = MultiblockClientAddons::resource_list_renderer("test_renderer_kind");
        assert!(first.is_some());
        let second: Arc<dyn ResourceListRenderer> = Arc::new(TestRenderer { marker: 2 });
        MultiblockClientAddons::register_resource_list_renderer("test_renderer_kind", second.clone());
        let replaced = MultiblockClientAddons::resource_list_renderer("test_renderer_kind")
            .expect("replaced renderer");
        assert!(Arc::ptr_eq(&replaced, &second));
        let _ = first;
    }

    #[test]
    fn describe_tanks_from_config_handles_array_object_and_invalid_entries() {
        let array = json!([
            {"id": "gas", "capacity": 1000},
            {"id": "  ", "capacity": 10},
            {"id": "zero", "capacity": 0},
            {"id": "neg", "capacity": -5},
            {"id": "str", "capacity": "250"},
            {"capacity": 10},
            "not an object",
            {"id": "frac", "capacity": 12.9},
            {"id": "small", "capacity": 0.5},
        ]);
        assert_eq!(
            describe_tanks_from_config(Some(&array)),
            vec![
                ResourceTankInfo::new("gas", 1000),
                ResourceTankInfo::new("str", 250),
                ResourceTankInfo::new("frac", 12),
            ]
        );
        let wrapped = json!({"tanks": [{"id": "pool", "capacity": 500}]});
        assert_eq!(
            describe_tanks_from_config(Some(&wrapped)),
            vec![ResourceTankInfo::new("pool", 500)]
        );
        assert!(describe_tanks_from_config(None).is_empty());
        assert!(describe_tanks_from_config(Some(&json!({"other": []}))).is_empty());
        assert!(describe_tanks_from_config(Some(&json!({}))).is_empty());
    }

    #[test]
    fn hooks_and_generic_storage_follow_type_behavior_and_fallback() {
        let type_: Arc<dyn MultiblockResourceType> = Arc::new(NamedType {
            id: "test_addons_kind".to_string(),
            stored: AtomicUsize::new(0),
        });
        // O contador de validacoes vive na instancia concreta capturada nos
        // hooks; aqui testamos o contrato observavel.
        let hooks = hooks_for_resource_type(Arc::clone(&type_));
        let changed = Arc::new(AtomicUsize::new(0));
        let signal = Arc::clone(&changed);
        let callback: SharedCallback = Arc::new(move || {
            signal.fetch_add(1, Ordering::SeqCst);
        });
        let config = json!([
            {"id": "tank", "capacity": 100},
            {"id": "ignored", "capacity": 0}
        ]);
        let definition = base_definition();
        let storage = build_generic_storage(
            "test_addons_kind",
            Some(&config),
            definition.resource_tanks("test_addons_kind"),
            callback,
            hooks,
        );
        assert_eq!(storage.kind(), "test_addons_kind");
        assert_eq!(storage.size(), 1);
        assert_eq!(storage.capacity(0), 100);
        // Validacao do tipo (so aceita test:*).
        assert_eq!(storage.insert(0, "other:bad", 10, false), 0);
        assert_eq!(storage.amount(0), 0);
        assert_eq!(storage.insert(0, "test:ok", 10, false), 10);
        assert_eq!(storage.amount(0), 10);
        assert!(changed.load(Ordering::SeqCst) >= 1);
        assert_eq!(storage.resource_id(0), "test:ok");
        assert_eq!(storage.display_name(0).plain(), "Name(test:ok)");
        assert_eq!(storage.color(0), 0xFF12_3456);

        // Sem config: fallback para os ResourceTankInfo da definicao.
        let mut definition = base_definition();
        definition
            .resource_tanks
            .insert("test_addons_kind".to_string(), vec![ResourceTankInfo::new("fb", 75)]);
        let changed = Arc::new(AtomicUsize::new(0));
        let signal = Arc::clone(&changed);
        let storage = build_generic_storage(
            "test_addons_kind",
            None,
            definition.resource_tanks("test_addons_kind"),
            Arc::new(move || {
                signal.fetch_add(1, Ordering::SeqCst);
            }),
            ResourceStorageHooks::default(),
        );
        assert_eq!(storage.size(), 1);
        assert_eq!(storage.tank_id(0), "fb");
        assert_eq!(storage.capacity(0), 75);
        assert_eq!(storage.max_receive(0), 75);
        assert_eq!(storage.max_extract(0), 75);
        assert_eq!(storage.insert(0, "test:ok", 5, false), 5);
        assert_eq!(changed.load(Ordering::SeqCst), 1);
        // Sem tipo registrado/hook: default da interface Java (`""` e branco).
        assert_eq!(storage.display_name(0).plain(), "");
        assert_eq!(storage.color(0), 0xFFFF_FFFF);

        // Config valida tem prioridade mesmo com definition_tanks preenchido.
        let with_both = build_generic_storage(
            "test_addons_kind",
            Some(&json!([{"id": "cfg", "capacity": 40}])),
            definition.resource_tanks("test_addons_kind"),
            Arc::new(|| {}),
            ResourceStorageHooks::default(),
        );
        assert_eq!(with_both.tank_id(0), "cfg");
        assert_eq!(with_both.capacity(0), 40);
    }

    #[test]
    fn generic_storage_handles_empty_definition_and_config() {
        let storage = build_generic_storage(
            "test_addons_empty",
            None,
            &[],
            Arc::new(|| {}),
            ResourceStorageHooks::default(),
        );
        assert_eq!(storage.size(), 0);
        assert_eq!(storage.kind(), "test_addons_empty");
        assert!(storage.snapshot().is_empty());
    }

    // -----------------------------------------------------------------------
    // P3-6: codecs de addon, codec canonico e displayName em Text
    // -----------------------------------------------------------------------

    fn json_object(value: Value) -> JsonObject {
        match value {
            Value::Object(map) => map,
            other => panic!("expected JSON object, got {other:?}"),
        }
    }

    struct ManaLikeIngredientCodec {
        inner: CanonicalResourceIngredientCodec,
    }

    impl ResourceIngredientCodec for ManaLikeIngredientCodec {
        fn decode(&self, input: &JsonObject, what: &str) -> Result<RecipeIngredient, String> {
            let mut ingredient = self.inner.decode(input, what)?;
            if let RecipeIngredient::Resource(resource) = &mut ingredient {
                if resource.id.is_empty() {
                    resource.id = "mana:mana".to_string();
                }
            }
            Ok(ingredient)
        }

        fn encode(&self, ingredient: &RecipeIngredient) -> JsonObject {
            let mut normalized = ingredient.clone();
            if let RecipeIngredient::Resource(resource) = &mut normalized {
                if resource.id == "mana:mana" {
                    resource.id.clear();
                }
            }
            self.inner.encode(&normalized)
        }
    }

    struct ManaLikeOutputCodec {
        inner: CanonicalResourceOutputCodec,
    }

    impl ResourceOutputCodec for ManaLikeOutputCodec {
        fn decode(&self, input: &JsonObject, what: &str) -> Result<RecipeOutput, String> {
            let mut output = self.inner.decode(input, what)?;
            if let RecipeOutput::Resource(resource) = &mut output {
                if resource.id.is_empty() {
                    resource.id = "mana:mana".to_string();
                }
            }
            Ok(output)
        }

        fn encode(&self, output: &RecipeOutput) -> JsonObject {
            let mut normalized = output.clone();
            if let RecipeOutput::Resource(resource) = &mut normalized {
                if resource.id == "mana:mana" {
                    resource.id.clear();
                }
            }
            self.inner.encode(&normalized)
        }
    }

    struct ManaLikeType {
        id: String,
    }

    impl MultiblockResourceType for ManaLikeType {
        fn id(&self) -> &str {
            &self.id
        }

        fn create_storage(
            &self,
            definition: &MultiblockDefinition,
            config: Option<&Value>,
            on_changed: SharedCallback,
        ) -> MultiblockResourceStorage {
            build_generic_storage(
                &self.id,
                config,
                definition.resource_tanks(&self.id),
                on_changed,
                hooks_for_resource_type(Arc::new(ManaLikeType {
                    id: self.id.clone(),
                })),
            )
        }

        fn describe_tanks(&self, config: Option<&Value>) -> Vec<ResourceTankInfo> {
            describe_tanks_from_config(config)
        }

        fn ingredient_codec(&self) -> Arc<dyn ResourceIngredientCodec> {
            Arc::new(ManaLikeIngredientCodec {
                inner: CanonicalResourceIngredientCodec::with_fields(&self.id, "id", false),
            })
        }

        fn output_codec(&self) -> Arc<dyn ResourceOutputCodec> {
            Arc::new(ManaLikeOutputCodec {
                inner: CanonicalResourceOutputCodec::with_fields(&self.id, "id", false),
            })
        }

        fn validate_resource_id(&self, id: &str) -> Result<String, String> {
            if id.trim().is_empty() || id == "mana:mana" {
                Ok("mana:mana".to_string())
            } else {
                Err(format!("Unknown mana resource id: {id}"))
            }
        }

        fn display_name(&self, _id: &str) -> Text {
            Text::translate_with_fallback("resource.test_p36_mana.mana", "Mana", Vec::new())
        }

        fn color(&self, _id: &str) -> u32 {
            0x4012_3456
        }
    }

    fn essentia_aspect(input: &JsonObject) -> Result<String, String> {
        let value = input
            .get("aspect")
            .ok_or_else(|| "Missing essentia aspect".to_string())?;
        let text = match value {
            Value::String(text) => text,
            _ => return Err("Essentia aspect must be a string".to_string()),
        };
        let trimmed = text.trim();
        let parsed = if trimmed.is_empty() {
            None
        } else {
            mod_api::Identifier::parse(trimmed).ok()
        };
        match parsed {
            Some(id) if id.namespace() == "thaumaturge" => Ok(id.to_string()),
            _ => Err("Essentia aspect must be thaumaturge:<aspect>".to_string()),
        }
    }

    fn essentia_amount(input: &JsonObject) -> Result<i32, String> {
        let amount = match input.get("amount") {
            Some(Value::Number(number)) => number
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())
                .unwrap_or(0),
            _ => 0,
        };
        if amount <= 0 {
            return Err("Essentia amount must be positive".to_string());
        }
        Ok(amount)
    }

    struct EssentiaIngredientCodec {
        kind: String,
        has_registry: bool,
        known_aspects: &'static [&'static str],
    }

    impl ResourceIngredientCodec for EssentiaIngredientCodec {
        fn decode(&self, input: &JsonObject, what: &str) -> Result<RecipeIngredient, String> {
            let _ = what;
            let id = essentia_aspect(input)?;
            let amount = essentia_amount(input)?;
            if self.has_registry && !self.known_aspects.contains(&id.as_str()) {
                return Err(format!("Unknown Thaumaturge aspect {id}"));
            }
            Ok(RecipeIngredient::Resource(ResourceIngredient {
                kind: self.kind.clone(),
                id,
                amount,
            }))
        }

        fn encode(&self, ingredient: &RecipeIngredient) -> JsonObject {
            let mut out = JsonObject::new();
            if let RecipeIngredient::Resource(resource) = ingredient {
                out.insert("aspect".to_string(), Value::String(resource.id.clone()));
                out.insert("amount".to_string(), Value::from(resource.amount));
            }
            out
        }
    }

    struct EssentiaOutputCodec {
        kind: String,
        has_registry: bool,
        known_aspects: &'static [&'static str],
    }

    impl ResourceOutputCodec for EssentiaOutputCodec {
        fn decode(&self, input: &JsonObject, what: &str) -> Result<RecipeOutput, String> {
            let _ = what;
            let id = essentia_aspect(input)?;
            let amount = essentia_amount(input)?;
            let tank = match input.get("tank") {
                None => String::new(),
                Some(Value::String(text)) => text.trim().to_string(),
                Some(_) => return Err("Essentia output tank must be a string".to_string()),
            };
            let chance = match input.get("chance") {
                None => 1.0,
                Some(Value::Number(number)) => number
                    .as_f64()
                    .filter(|value| value.is_finite())
                    .map_or(1.0, |value| value as f32),
                Some(_) => 1.0,
            };
            if !(0.0..=1.0).contains(&chance) {
                return Err("Essentia output chance must be between 0 and 1".to_string());
            }
            if self.has_registry && !self.known_aspects.contains(&id.as_str()) {
                return Err(format!("Unknown Thaumaturge aspect {id}"));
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
            if let RecipeOutput::Resource(resource) = output {
                out.insert("aspect".to_string(), Value::String(resource.id.clone()));
                out.insert("amount".to_string(), Value::from(resource.amount));
                if !resource.tank.is_empty() {
                    out.insert("tank".to_string(), Value::String(resource.tank.clone()));
                }
                if resource.chance != 1.0 {
                    out.insert("chance".to_string(), Value::from(resource.chance));
                }
            }
            out
        }
    }

    #[test]
    fn canonical_resource_codecs_follow_java_fields_validation_and_omissions() {
        let type_ = Arc::new(NamedType {
            id: "test_p36_canon".to_string(),
            stored: AtomicUsize::new(0),
        });
        MultiblockAddons::register(type_.clone());

        let input = CanonicalResourceIngredientCodec::new("test_p36_canon");
        assert_eq!(input.kind(), "test_p36_canon");
        assert_eq!(input.id_field(), "id");
        assert!(input.id_required());

        let decoded = input
            .decode(
                &json_object(json!({"id": "test:item", "amount": 5})),
                "test",
            )
            .expect("valid input");
        assert_eq!(
            decoded,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: "test_p36_canon".into(),
                id: "test:item".into(),
                amount: 5,
            })
        );
        assert_eq!(type_.stored.load(Ordering::SeqCst), 1);
        let encoded = input.encode(&decoded);
        assert_eq!(
            encoded.get("id"),
            Some(&Value::String("test:item".into()))
        );
        assert_eq!(encoded.get("amount"), Some(&Value::from(5)));
        assert!(!encoded.contains_key("type"));
        assert_eq!(encoded.len(), 2);

        assert_eq!(
            input
                .decode(&json_object(json!({"amount": 5})), "test")
                .unwrap_err(),
            "test: missing field 'id'"
        );
        let err = input
            .decode(
                &json_object(json!({"id": "test:item", "amount": 0})),
                "test",
            )
            .unwrap_err();
        assert!(err.contains("outside range 1..2147483647"), "{err}");
        assert_eq!(
            input
                .decode(
                    &json_object(json!({"id": 7, "amount": 5})),
                    "test",
                )
                .unwrap_err(),
            "test.id: expected string"
        );
        assert_eq!(
            input
                .decode(
                    &json_object(json!({"id": "bad:x", "amount": 5})),
                    "test",
                )
                .unwrap_err(),
            "test: Unknown test resource: bad:x"
        );
        // Id vazio nao chama validateResourceId; o Ok do validador nao troca o id.
        let before = type_.stored.load(Ordering::SeqCst);
        let empty = input
            .decode(&json_object(json!({"id": "", "amount": 2})), "test")
            .expect("empty id skips validation");
        assert_eq!(
            empty,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: "test_p36_canon".into(),
                id: String::new(),
                amount: 2,
            })
        );
        assert_eq!(type_.stored.load(Ordering::SeqCst), before);

        // Kind em branco/desconhecido: validado no "ctor", depois dos campos.
        let blank = CanonicalResourceIngredientCodec::new("");
        assert_eq!(
            blank
                .decode(
                    &json_object(json!({"id": "test:item", "amount": 5})),
                    "test",
                )
                .unwrap_err(),
            "test: Resource recipe input kind cannot be blank"
        );
        assert_eq!(
            blank
                .decode(&json_object(json!({"id": "test:item"})), "test")
                .unwrap_err(),
            "test: missing field 'amount'"
        );
        let unknown = CanonicalResourceIngredientCodec::new("test_p36_missing_kind");
        assert_eq!(
            unknown
                .decode(
                    &json_object(json!({"id": "test:item", "amount": 5})),
                    "test",
                )
                .unwrap_err(),
            "test: Unknown resource recipe input kind: test_p36_missing_kind"
        );

        // idField customizado (ex.: `chemical` do Mekanism), obrigatorio.
        let chemical_type = Arc::new(NamedType {
            id: "test_p36_chem".to_string(),
            stored: AtomicUsize::new(0),
        });
        MultiblockAddons::register(chemical_type);
        let chem_input =
            CanonicalResourceIngredientCodec::with_fields("test_p36_chem", "chemical", true);
        assert_eq!(chem_input.id_field(), "chemical");
        assert_eq!(
            chem_input
                .decode(
                    &json_object(json!({"id": "test:gas", "amount": 5})),
                    "test",
                )
                .unwrap_err(),
            "test: missing field 'chemical'"
        );
        let chem_decoded = chem_input
            .decode(
                &json_object(json!({"chemical": "test:gas", "amount": 5})),
                "test",
            )
            .expect("chemical input");
        assert_eq!(
            chem_decoded,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: "test_p36_chem".into(),
                id: "test:gas".into(),
                amount: 5,
            })
        );
        let chem_encoded = chem_input.encode(&chem_decoded);
        assert_eq!(
            chem_encoded.get("chemical"),
            Some(&Value::String("test:gas".into()))
        );
        assert!(!chem_encoded.contains_key("id"));
        let chem_output =
            CanonicalResourceOutputCodec::with_fields("test_p36_chem", "chemical", true);
        let chem_out = chem_output
            .decode(
                &json_object(json!({"chemical": "test:gas", "amount": 1})),
                "test",
            )
            .expect("chemical output");
        assert_eq!(
            chem_out,
            RecipeOutput::Resource(ResourceOutput {
                kind: "test_p36_chem".into(),
                id: "test:gas".into(),
                amount: 1,
                tank: String::new(),
                chance: 1.0,
            })
        );

        // id opcional: default "" e omitido no encode.
        let opt_input =
            CanonicalResourceIngredientCodec::with_fields("test_p36_canon", "id", false);
        let opt = opt_input
            .decode(&json_object(json!({"amount": 2})), "test")
            .expect("optional id");
        assert_eq!(
            opt,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: "test_p36_canon".into(),
                id: String::new(),
                amount: 2,
            })
        );
        let opt_encoded = opt_input.encode(&opt);
        assert!(!opt_encoded.contains_key("id"));
        assert_eq!(opt_encoded.get("amount"), Some(&Value::from(2)));
        assert_eq!(opt_encoded.len(), 1);
        let opt_output =
            CanonicalResourceOutputCodec::with_fields("test_p36_canon", "id", false);
        let opt_out = opt_output
            .decode(&json_object(json!({"amount": 2})), "test")
            .expect("optional output id");
        assert_eq!(
            opt_out,
            RecipeOutput::Resource(ResourceOutput {
                kind: "test_p36_canon".into(),
                id: String::new(),
                amount: 2,
                tank: String::new(),
                chance: 1.0,
            })
        );
        let opt_out_encoded = opt_output.encode(&opt_out);
        assert!(!opt_out_encoded.contains_key("id"));
        assert_eq!(opt_out_encoded.len(), 1);

        // Output: defaults omitidos, tank com trim, chance preservada.
        let output = CanonicalResourceOutputCodec::new("test_p36_canon");
        let default_out = output
            .decode(
                &json_object(json!({"id": "test:item", "amount": 3})),
                "test",
            )
            .expect("default output");
        assert_eq!(
            default_out,
            RecipeOutput::Resource(ResourceOutput {
                kind: "test_p36_canon".into(),
                id: "test:item".into(),
                amount: 3,
                tank: String::new(),
                chance: 1.0,
            })
        );
        let default_encoded = output.encode(&default_out);
        assert_eq!(default_encoded.len(), 2);
        assert!(!default_encoded.contains_key("tank"));
        assert!(!default_encoded.contains_key("chance"));

        let full_out = output
            .decode(
                &json_object(json!({
                    "id": "test:item",
                    "amount": 3,
                    "tank": "  out  ",
                    "chance": 0.25
                })),
                "test",
            )
            .expect("full output");
        assert_eq!(
            full_out,
            RecipeOutput::Resource(ResourceOutput {
                kind: "test_p36_canon".into(),
                id: "test:item".into(),
                amount: 3,
                tank: "out".into(),
                chance: 0.25,
            })
        );
        let full_encoded = output.encode(&full_out);
        assert_eq!(
            full_encoded.get("tank"),
            Some(&Value::String("out".into()))
        );
        assert_eq!(
            full_encoded
                .get("chance")
                .and_then(Value::as_f64)
                .map(|value| (value * 100.0).round()),
            Some(25.0)
        );
        assert_eq!(
            output
                .decode(
                    &json_object(json!({"id": "test:item", "amount": 3, "tank": 5})),
                    "test",
                )
                .unwrap_err(),
            "test.tank: expected string"
        );
        assert_eq!(
            output
                .decode(
                    &json_object(json!({"id": "test:item", "amount": 3, "chance": 1.5})),
                    "test",
                )
                .unwrap_err(),
            "test.chance: chance must be between 0 and 1"
        );
        let blank_out = CanonicalResourceOutputCodec::new(" ");
        assert_eq!(
            blank_out
                .decode(
                    &json_object(json!({"id": "test:item", "amount": 1})),
                    "test",
                )
                .unwrap_err(),
            "test: Resource recipe output kind cannot be blank"
        );
        let unknown_out = CanonicalResourceOutputCodec::new("test_p36_missing_kind");
        assert_eq!(
            unknown_out
                .decode(
                    &json_object(json!({"id": "test:item", "amount": 1})),
                    "test",
                )
                .unwrap_err(),
            "test: Unknown resource recipe output kind: test_p36_missing_kind"
        );
    }

    #[test]
    fn addon_mana_like_codec_xmaps_id_and_preserves_tank_chance_and_text_name() {
        let mana_id = "test_p36_mana";
        if !MultiblockAddons::has(mana_id) {
            MultiblockAddons::register(Arc::new(ManaLikeType {
                id: mana_id.to_string(),
            }));
        }

        let input = ingredient_codec_for(mana_id);
        let decoded = input
            .decode(&json_object(json!({"amount": 5})), "test")
            .expect("empty id becomes mana:mana");
        assert_eq!(
            decoded,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: mana_id.into(),
                id: "mana:mana".into(),
                amount: 5,
            })
        );
        let encoded = input.encode(&decoded);
        assert!(!encoded.contains_key("id"));
        assert_eq!(encoded.get("amount"), Some(&Value::from(5)));
        assert!(encoded.len() == 1);

        let output = output_codec_for(mana_id);
        let decoded = output
            .decode(
                &json_object(json!({"amount": 4, "tank": " mana ", "chance": 0.5})),
                "test",
            )
            .expect("mana output");
        assert_eq!(
            decoded,
            RecipeOutput::Resource(ResourceOutput {
                kind: mana_id.into(),
                id: "mana:mana".into(),
                amount: 4,
                tank: "mana".into(),
                chance: 0.5,
            })
        );
        assert_eq!(
            input
                .decode(
                    &json_object(json!({"id": "bad:thing", "amount": 5})),
                    "test",
                )
                .unwrap_err(),
            "test: Unknown mana resource id: bad:thing"
        );

        // Tipo desconhecido cai no codec canonico, que valida o kind no ctor.
        let fallback = ingredient_codec_for("test_p36_unknown_kind");
        assert_eq!(
            fallback
                .decode(
                    &json_object(json!({"id": "test:x", "amount": 1})),
                    "test",
                )
                .unwrap_err(),
            "test: Unknown resource recipe input kind: test_p36_unknown_kind"
        );
        let fallback_out = output_codec_for("test_p36_unknown_kind");
        assert_eq!(
            fallback_out
                .decode(
                    &json_object(json!({"id": "test:x", "amount": 1})),
                    "test",
                )
                .unwrap_err(),
            "test: Unknown resource recipe output kind: test_p36_unknown_kind"
        );

        // displayName em Text: chave/fallback preservados ate a UI.
        let type_ = MultiblockAddons::get(mana_id).expect("mana type");
        let name = type_.display_name("mana:mana");
        assert_eq!(name.plain(), "Mana");
        assert_eq!(
            name,
            Text::translate_with_fallback("resource.test_p36_mana.mana", "Mana", Vec::new())
        );
        assert_eq!(type_.color("mana:mana"), 0x4012_3456);
    }

    #[test]
    fn addon_essentia_like_codec_validates_aspect_tank_chance_and_encodes_omissions() {
        let known = &["thaumaturge:ignis", "thaumaturge:aqua"];
        let input = EssentiaIngredientCodec {
            kind: "test_p36_essentia".to_string(),
            has_registry: true,
            known_aspects: known,
        };

        assert_eq!(
            input
                .decode(&json_object(json!({"amount": 2})), "test")
                .unwrap_err(),
            "Missing essentia aspect"
        );
        assert_eq!(
            input
                .decode(&json_object(json!({"aspect": 7, "amount": 2})), "test")
                .unwrap_err(),
            "Essentia aspect must be a string"
        );
        assert_eq!(
            input
                .decode(
                    &json_object(json!({"aspect": "minecraft:ignis", "amount": 2})),
                    "test",
                )
                .unwrap_err(),
            "Essentia aspect must be thaumaturge:<aspect>"
        );
        assert_eq!(
            input
                .decode(
                    &json_object(json!({"aspect": "thaumaturge:ignis"})),
                    "test",
                )
                .unwrap_err(),
            "Essentia amount must be positive"
        );
        assert_eq!(
            input
                .decode(
                    &json_object(json!({"aspect": "thaumaturge:aqua", "amount": 0})),
                    "test",
                )
                .unwrap_err(),
            "Essentia amount must be positive"
        );
        assert_eq!(
            input
                .decode(
                    &json_object(json!({"aspect": "thaumaturge:terra", "amount": 2})),
                    "test",
                )
                .unwrap_err(),
            "Unknown Thaumaturge aspect thaumaturge:terra"
        );
        // Sem registro, aspectExists devolve true (nao rejeita por desconhecido).
        let unregistered = EssentiaIngredientCodec {
            kind: "test_p36_essentia".to_string(),
            has_registry: false,
            known_aspects: &[],
        };
        assert_eq!(
            unregistered
                .decode(
                    &json_object(json!({"aspect": "thaumaturge:aqua", "amount": 2})),
                    "test",
                )
                .expect("unknown aspect allowed without registry"),
            RecipeIngredient::Resource(ResourceIngredient {
                kind: "test_p36_essentia".into(),
                id: "thaumaturge:aqua".into(),
                amount: 2,
            })
        );

        let decoded = input
            .decode(
                &json_object(json!({"aspect": " thaumaturge:ignis ", "amount": 3})),
                "test",
            )
            .expect("essentia input");
        assert_eq!(
            decoded,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: "test_p36_essentia".into(),
                id: "thaumaturge:ignis".into(),
                amount: 3,
            })
        );
        let encoded = input.encode(&decoded);
        assert_eq!(encoded.len(), 2);
        assert_eq!(
            encoded.get("aspect"),
            Some(&Value::String("thaumaturge:ignis".into()))
        );
        assert_eq!(encoded.get("amount"), Some(&Value::from(3)));
        assert!(!encoded.contains_key("type"));

        let output = EssentiaOutputCodec {
            kind: "test_p36_essentia".to_string(),
            has_registry: true,
            known_aspects: known,
        };
        assert_eq!(
            output
                .decode(
                    &json_object(json!({
                        "aspect": "thaumaturge:ignis",
                        "amount": 2,
                        "tank": 5
                    })),
                    "test",
                )
                .unwrap_err(),
            "Essentia output tank must be a string"
        );
        assert_eq!(
            output
                .decode(
                    &json_object(json!({
                        "aspect": "thaumaturge:ignis",
                        "amount": 2,
                        "chance": 1.5
                    })),
                    "test",
                )
                .unwrap_err(),
            "Essentia output chance must be between 0 and 1"
        );
        let default_output = output
            .decode(
                &json_object(json!({
                    "aspect": "thaumaturge:ignis",
                    "amount": 2,
                    "chance": "x"
                })),
                "test",
            )
            .expect("non-number chance defaults to 1.0");
        assert_eq!(
            default_output,
            RecipeOutput::Resource(ResourceOutput {
                kind: "test_p36_essentia".into(),
                id: "thaumaturge:ignis".into(),
                amount: 2,
                tank: String::new(),
                chance: 1.0,
            })
        );
        let default_encoded = output.encode(&default_output);
        assert!(!default_encoded.contains_key("tank"));
        assert!(!default_encoded.contains_key("chance"));

        let full_output = output
            .decode(
                &json_object(json!({
                    "aspect": "thaumaturge:aqua",
                    "amount": 4,
                    "tank": " out ",
                    "chance": 0.5
                })),
                "test",
            )
            .expect("essentia output");
        assert_eq!(
            full_output,
            RecipeOutput::Resource(ResourceOutput {
                kind: "test_p36_essentia".into(),
                id: "thaumaturge:aqua".into(),
                amount: 4,
                tank: "out".into(),
                chance: 0.5,
            })
        );
        let full_encoded = output.encode(&full_output);
        assert_eq!(
            full_encoded.get("tank"),
            Some(&Value::String("out".into()))
        );
        assert!(full_encoded.contains_key("chance"));
        assert_eq!(full_encoded.len(), 4);

        // displayName do Essentia: literal no id invalido, transladavel no valido.
        let valid = Text::translate("aspect.thaumaturge.ignis", Vec::new());
        assert_eq!(valid.plain(), "aspect.thaumaturge.ignis");
        assert_eq!(valid, Text::translate("aspect.thaumaturge.ignis", Vec::new()));
        let invalid = Text::literal("Not An Id");
        assert_eq!(invalid.plain(), "Not An Id");
        assert_ne!(invalid, Text::literal("Not An Id".to_string() + "!"));
    }
}
