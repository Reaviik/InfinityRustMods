//! Recursos de addons de referencia (NeoForge: `ManaStorage`/`ManaResourceType`
//! do Botania, `EssentiaStorage`/`EssentiaResourceType`/`EssentiaBackend` do
//! Thaumaturge e `MekanismChemicalStorage`/`MekanismResourceType` do Mekanism).
//!
//! O Horizon nao expoe os registros/capabilities desses mods (P3-7 `[API]`):
//! nao ha `ManaItem`, registry de quimicos/aspectos, tags de quimico, tanque
//! `BasicChemicalTank`, backend `ThaumaturgeEssentiaBackend` nem codec NBT de
//! `ChemicalStack`. Este modulo porta o comportamento observavel dos addons
//! como backends locais injetaveis, com os mesmos contratos/defaults:
//!
//! - **Mana** ([`ManaResourceType`]/[`ManaStorageBackend`]): tanque unico
//!   `"mana"`, capacidade default `1_000_000` limitada a `1..=i32::MAX`,
//!   `resourceId` sempre `"mana"`, NBT `"Mana"` long, display transladavel
//!   com fallback `"Mana"`, cor `0xFF4FD7FF`, drain/fill de container por uma
//!   ponte [`ManaItemBridge`] injetavel (default identidade = sem capability);
//! - **Essentia** ([`EssentiaResourceType`]/[`EssentiaStorageBackend`]/
//!   [`EssentiaBackend`]): tanque logico `"jars"`/`i32::MAX`, mapas
//!   `acquired`/`display` em NBT, `per_resource_space`/`requires_space_to_start`
//!   verdadeiros, `allows_port` sempre falso, backend injetavel (default
//!   [`NoopEssentiaBackend`], equivalente ao `NoopEssentiaBackend` quando o
//!   Thaumaturge nao esta presente);
//! - **Mekanism chemical** ([`MekanismResourceType`]/[`MekanismChemicalBackend`]):
//!   tanques multiplos com filtros `#tag`/id, limites `max_receive`/
//!   `max_extract` apenas metadata, NBT `"TankN"` no formato
//!   `ChemicalStack.CODEC` (`{id, amount}`), sem clamp de capacidade no `set`,
//!   registry injetavel [`ChemicalRegistry`] (default vazio).
//!
//! Os tipos construidos aqui ([`builtin_resource_types`]) sao registrados por
//! padrao no registro de producao (`MultiblockAddons`); em `cfg(test)` o
//! registro continua com os tipos genericos de teste
//! (`chemical`/`essentia`/`gas`/`mana`), e os tipos locais sao exercitados por
//! construcao direta.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use mod_api::serde_json::{Map, Number, Value};
use mod_api::{BlockState, Compound, Identifier, ItemStack, StructureRotation, Tag, Text};

use infinity_nexus_core::utils::compound_get;

use crate::addons::{
    MultiblockAddons, MultiblockResourceType, ResourceIngredientCodec, ResourceOutputCodec,
};
use crate::components::StoredResource;
use crate::definitions::parse::parse_port_selector;
use crate::definitions::registry::registry_snapshot;
use crate::definitions::types::{MultiblockDefinition, PortSelector, ResourceTankInfo};
use crate::query::BlockQuery;
use crate::recipes::{
    decode_resource_amount, decode_resource_id_field, opt_chance, read_string, RecipeIngredient,
    RecipeOutput, ResourceIngredient, ResourceOutput,
};
use crate::storage::{
    saturated_i32, ResourceChangeCallback, ResourceFilter, ResourceStorageBackend,
    ResourceStorageHooks, ResourceTankConfig, MultiblockResourceStorage,
};

type JsonObject = Map<String, Value>;

// ---------------------------------------------------------------------------
// Ajudantes de JSON/NBT (semantica do Gson e do NbtOps do Minecraft)
// ---------------------------------------------------------------------------

/// Parte baixa de 64 bits do inteiro obtido truncando um `f64` para zero
/// (o `BigDecimal.longValue()` do `LazilyParsedNumber` quando o numero JSON
/// tem parte decimal/expoente). `NaN`/infinito nao existem no JSON do
/// `serde_json` e viram 0.
fn f64_trunc_low_bits(value: f64) -> u64 {
    if !value.is_finite() {
        return 0;
    }
    let truncated = value.trunc();
    if truncated == 0.0 {
        return 0;
    }
    let negative = truncated < 0.0;
    let abs = truncated.abs();
    let bits = abs.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i32 - 1023;
    let mantissa = (bits & ((1u64 << 52) - 1)) | (1u64 << 52);
    let shift = exponent - 52;
    let magnitude = if shift >= 64 {
        0
    } else if shift >= 0 {
        ((u128::from(mantissa)) << (shift as u32)) as u64
    } else {
        let right = (-shift) as u32;
        if right >= 64 {
            0
        } else {
            mantissa >> right
        }
    };
    if negative {
        magnitude.wrapping_neg()
    } else {
        magnitude
    }
}

/// `LazilyParsedNumber.longValue()`/`BigDecimal.longValue()` sobre um numero
/// JSON do `serde_json` (inteiros exatos com wrap de 64 bits; decimais
/// truncados para zero antes do wrap).
fn gson_number_as_i64(number: &Number) -> Option<i64> {
    if let Some(value) = number.as_i64() {
        return Some(value);
    }
    if let Some(value) = number.as_u64() {
        return Some(value as i64);
    }
    number
        .as_f64()
        .map(|value| f64_trunc_low_bits(value) as i64)
}

/// `LazilyParsedNumber.intValue()`/`BigDecimal.intValue()` (parte baixa de
/// 32 bits do truncamento para zero).
fn gson_number_as_i32(number: &Number) -> Option<i32> {
    gson_number_as_i64(number).map(|value| value as i32)
}

/// `JsonPrimitive.getAsString()` para primitivos JSON (`String`/`Number`/
/// `Bool`); `None` para `null`/objetos/arrays. O `serde_json` nao preserva o
/// lexema original de numeros decimais, entao usa a representacao canonica.
fn gson_primitive_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// `JsonPrimitive.getAsLong()` de um primitivo JSON: numero via
/// `gson_number_as_i64`, string via `Long.parseLong` estrito (sem trim);
/// boolean/nao-primitivo -> `None` (o Java lanca).
fn gson_get_as_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => gson_number_as_i64(number),
        Value::String(text) => text.parse::<i64>().ok(),
        _ => None,
    }
}

/// `JsonPrimitive.getAsInt()`: numero via `gson_number_as_i32`, string via
/// `Integer.parseInt` estrito; boolean/nao-primitivo -> `None`.
fn gson_get_as_i32(value: &Value) -> Option<i32> {
    match value {
        Value::Number(number) => gson_number_as_i32(number),
        Value::String(text) => text.parse::<i32>().ok(),
        _ => None,
    }
}

/// `NumericTag.intValue()` (`Codec.INT` sobre `NbtOps`): `Byte`/`Short`/`Int`
/// alargam, `Long` pega os 32 bits baixos, `Float`/`Double` usam
/// `(int) Math.floor(valor)` (com saturacao como no cast Java).
fn nbt_number_i32(tag: &Tag) -> Option<i32> {
    match tag {
        Tag::Byte(value) => Some(i32::from(*value)),
        Tag::Short(value) => Some(i32::from(*value)),
        Tag::Int(value) => Some(*value),
        Tag::Long(value) => Some(*value as i32),
        Tag::Float(bits) => Some(f32::from_bits(*bits).floor() as i32),
        Tag::Double(bits) => Some(f64::from_bits(*bits).floor() as i32),
        _ => None,
    }
}

/// `NumericTag.longValue()` (`Codec.LONG` sobre `NbtOps`): `Byte`/`Short`/
/// `Int` alargam, `Long` direto, `Float`/`Double` usam
/// `(long) Math.floor(valor)`.
fn nbt_number_i64(tag: &Tag) -> Option<i64> {
    match tag {
        Tag::Byte(value) => Some(i64::from(*value)),
        Tag::Short(value) => Some(i64::from(*value)),
        Tag::Int(value) => Some(i64::from(*value)),
        Tag::Long(value) => Some(*value),
        Tag::Float(bits) => Some(f32::from_bits(*bits).floor() as i64),
        Tag::Double(bits) => Some(f64::from_bits(*bits).floor() as i64),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Mana (Botania addon)
// ---------------------------------------------------------------------------

pub const MANA_KIND: &str = "mana";
pub const MANA_RESOURCE_ID: &str = "mana";
pub const MANA_TANK_ID: &str = "mana";
pub const MANA_DEFAULT_CAPACITY: i64 = 1_000_000;
pub const MANA_COLOR: u32 = 0xFF4F_D7FF;

/// Estado de mana que uma pilha de item expoe via capability `ManaItem`
/// (`getMana`/`getMaxMana`/`addMana`). No Horizon nao ha capability de mana
/// no SDK (P3-7 `[API]`), entao o backend recebe uma ponte injetavel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ManaItemState {
    pub mana: i32,
    pub max_mana: i32,
}

/// Equivalente local do `ManaItem` do Botania: `state(stack) == None` simula
/// item sem a capability (`getCapability` devolve null).
pub trait ManaItemBridge: Send + Sync {
    fn state(&self, stack: &ItemStack) -> Option<ManaItemState>;
    fn add_mana(&self, stack: &mut ItemStack, delta: i32);
}

/// Ponte padrao: nenhum item tem capability de mana (drain/fill devolvem a
/// pilha original, como o Java quando `getCapability` e' null).
pub struct NoManaItemBridge;

impl ManaItemBridge for NoManaItemBridge {
    fn state(&self, _stack: &ItemStack) -> Option<ManaItemState> {
        None
    }

    fn add_mana(&self, _stack: &mut ItemStack, _delta: i32) {}
}

fn mana_tank_object(config: Option<&Value>) -> Option<&JsonObject> {
    let Some(Value::Object(object)) = config else {
        return None;
    };
    if object.contains_key("capacity") {
        return Some(object);
    }
    match object.get("tanks") {
        Some(Value::Array(tanks)) => match tanks.first() {
            Some(Value::Object(first)) => Some(first),
            _ => None,
        },
        _ => Some(object),
    }
}

fn mana_clamp_capacity(capacity: i64) -> i64 {
    if capacity < 1 {
        1
    } else {
        capacity.min(i64::from(i32::MAX))
    }
}

fn mana_parse_limit(tank: Option<&JsonObject>, key: &str, fallback: i64) -> i64 {
    let Some(tank) = tank else {
        return fallback;
    };
    let Some(value) = tank.get(key) else {
        return fallback;
    };
    if value.is_null() {
        return fallback;
    }
    // O Java lanca `NumberFormatException`/`UnsupportedOperationException` em
    // valor nao numerico; aqui o fallback defensivo e' 0 (documentado em
    // `todolist.md` P3-7 `[API]`/fallback).
    gson_get_as_i64(value).unwrap_or(0).max(0)
}

fn mana_parse_port(tank: Option<&JsonObject>) -> Option<PortSelector> {
    let tank = tank?;
    let value = tank.get("port")?;
    if !matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_)) {
        return None;
    }
    let text = gson_primitive_string(value)?;
    let snapshot = registry_snapshot();
    parse_port_selector(&text, &snapshot)
}

/// `ManaStorage.parseCapacity(JsonElement)`: `tankObject(config)` com
/// `capacity` (default `1_000_000`) limitada a `1..=i32::MAX`. Valor presente
/// porem invalido lanca no Java; aqui cai no default defensivamente.
pub fn parse_mana_capacity(config: Option<&Value>) -> i64 {
    let tank = mana_tank_object(config);
    let Some(tank) = tank else {
        return MANA_DEFAULT_CAPACITY;
    };
    let Some(value) = tank.get("capacity") else {
        return MANA_DEFAULT_CAPACITY;
    };
    gson_get_as_i64(value)
        .map(mana_clamp_capacity)
        .unwrap_or(MANA_DEFAULT_CAPACITY)
}

/// Metadata do tanque unico do Mana (equivalente ao construtor Java:
/// capacidade + `max_receive`/`max_extract` + `port`).
pub fn mana_tank_config(config: Option<&Value>) -> ResourceTankConfig {
    let tank = mana_tank_object(config);
    let capacity = parse_mana_capacity(config);
    let max_receive = mana_parse_limit(tank, "max_receive", capacity);
    let max_extract = mana_parse_limit(tank, "max_extract", capacity);
    let port = mana_parse_port(tank);
    ResourceTankConfig {
        id: MANA_TANK_ID.to_string(),
        capacity,
        max_receive,
        max_extract,
        filter: Vec::new(),
        port,
    }
}

/// `ManaStorage.describe(config)`: sempre um tanque `("mana", capacidade)`.
pub fn describe_mana_tanks(config: Option<&Value>) -> Vec<ResourceTankInfo> {
    vec![ResourceTankInfo::new(
        MANA_TANK_ID,
        parse_mana_capacity(config),
    )]
}

pub fn mana_display_name() -> Text {
    Text::translate_with_fallback(
        "resource.infinity_nexus_multiblock_botania_addon.mana",
        "Mana",
        Vec::new(),
    )
}

pub fn mana_validate_resource_id(id: &str) -> Result<String, String> {
    if id.trim().is_empty() || id == MANA_RESOURCE_ID {
        Ok(MANA_RESOURCE_ID.to_string())
    } else {
        Err(format!("Unknown mana resource id: {id}"))
    }
}

pub fn mana_hooks() -> ResourceStorageHooks {
    ResourceStorageHooks::default()
        .with_resource_resolver(|id| mana_validate_resource_id(id).ok())
        .with_display_name(|_| mana_display_name())
        .with_color(|_| MANA_COLOR)
}

/// `ManaStorage` local (um tanque `"mana"`, capacidade limitada, NBT
/// `"Mana"` long e drain/fill via [`ManaItemBridge`]).
pub struct ManaStorageBackend {
    capacity: i64,
    max_receive: i64,
    max_extract: i64,
    port: Option<PortSelector>,
    amount: Mutex<i64>,
    on_changed: ResourceChangeCallback,
    bridge: Arc<dyn ManaItemBridge>,
}

impl ManaStorageBackend {
    pub fn new(
        config: Option<&Value>,
        on_changed: ResourceChangeCallback,
        bridge: Arc<dyn ManaItemBridge>,
    ) -> Self {
        let tank = mana_tank_config(config);
        Self {
            capacity: tank.capacity,
            max_receive: tank.max_receive,
            max_extract: tank.max_extract,
            port: tank.port,
            amount: Mutex::new(0),
            on_changed,
            bridge,
        }
    }

    pub fn capacity(&self) -> i64 {
        self.capacity
    }

    pub fn max_receive(&self) -> i64 {
        self.max_receive
    }

    pub fn max_extract(&self) -> i64 {
        self.max_extract
    }

    pub fn port(&self) -> Option<&PortSelector> {
        self.port.as_ref()
    }

    fn amount_lock(&self) -> std::sync::MutexGuard<'_, i64> {
        self.amount
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn current_amount(&self) -> i64 {
        *self.amount_lock()
    }

    /// `ManaStorage.set`: limita a `0..=capacity` e notifica so se mudou.
    pub fn set_amount(&self, index: usize, amount: i64) -> bool {
        if index != 0 {
            return false;
        }
        let clamped = amount.max(0).min(self.capacity);
        let changed = {
            let mut guard = self.amount_lock();
            if *guard == clamped {
                false
            } else {
                *guard = clamped;
                true
            }
        };
        if changed {
            self.on_changed.call();
        }
        changed
    }
}

impl ResourceStorageBackend for ManaStorageBackend {
    fn amount(&self, _index: usize) -> i64 {
        self.current_amount()
    }

    fn resource_id(&self, _index: usize) -> String {
        MANA_RESOURCE_ID.to_string()
    }

    fn accepts(&self, index: usize, resource_id: &str) -> bool {
        index == 0 && (resource_id.is_empty() || resource_id == MANA_RESOURCE_ID)
    }

    fn insert(&self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
        if !self.accepts(index, resource_id) || amount <= 0 {
            return 0;
        }
        let current = self.current_amount();
        let moved = amount.min((self.capacity - current).max(0));
        if moved > 0 && !simulate {
            self.set_amount(0, current + moved);
        }
        moved
    }

    fn extract(&self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
        if index != 0
            || amount <= 0
            || (!resource_id.is_empty() && resource_id != MANA_RESOURCE_ID)
        {
            return 0;
        }
        let current = self.current_amount();
        let moved = amount.min(current);
        if moved > 0 && !simulate {
            self.set_amount(0, current - moved);
        }
        moved
    }

    fn set(&self, index: usize, _resource_id: &str, amount: i64) -> bool {
        self.set_amount(index, amount)
    }

    fn allows_port(
        &self,
        _index: usize,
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

    fn snapshot(&self, _kind: &str, _tanks: &[ResourceTankConfig]) -> Vec<StoredResource> {
        let amount = self.current_amount();
        vec![
            StoredResource::new(MANA_KIND, MANA_TANK_ID, MANA_RESOURCE_ID, amount)
                .expect("mana kind/tank are non-blank and amount is clamped >= 0"),
        ]
    }

    fn restore(&self, stored: &[StoredResource], _tanks: &[ResourceTankConfig]) {
        for resource in stored {
            if resource.tank == MANA_TANK_ID {
                self.set_amount(0, resource.amount);
                return;
            }
        }
    }

    fn serialize(&self, output: &mut Compound) {
        output.insert("Mana".into(), Tag::Long(self.current_amount()));
    }

    fn deserialize(&self, input: &Compound) {
        // `Codec.LONG` sobre NbtOps: qualquer tag numerica via
        // `NumericTag.longValue()`; ausente/invalida -> 0.
        let amount = compound_get(input, "Mana")
            .and_then(nbt_number_i64)
            .unwrap_or(0);
        self.set_amount(0, amount);
    }

    fn display_name(&self, _index: usize, _hooks: &ResourceStorageHooks) -> Option<Text> {
        Some(mana_display_name())
    }

    fn color(&self, _index: usize, _hooks: &ResourceStorageHooks) -> Option<u32> {
        Some(MANA_COLOR)
    }

    fn drain_container(&self, index: usize, stack: ItemStack) -> ItemStack {
        if index != 0 {
            return stack;
        }
        // Ordem do Java: copia primeiro, consulta a capability na copia e so
        // entao decide; sem capability ou sem mana a devolver retorna a pilha
        // original.
        let mut result = stack.clone();
        let Some(state) = self.bridge.state(&result) else {
            return stack;
        };
        let current = self.current_amount();
        let space = (self.capacity - current).clamp(0, i64::from(i32::MAX)) as i32;
        let moved = space.min(state.mana);
        if moved <= 0 {
            return stack;
        }
        self.bridge.add_mana(&mut result, -moved);
        let current = self.current_amount();
        self.set_amount(0, current + i64::from(moved));
        result
    }

    fn fill_container(&self, index: usize, stack: ItemStack) -> ItemStack {
        if index != 0 || self.current_amount() <= 0 {
            return stack;
        }
        let mut result = stack.clone();
        let Some(state) = self.bridge.state(&result) else {
            return stack;
        };
        // `Math.max(0, maxMana - mana)` no Java tem a subtracao em `int`
        // (wrapping); reproduzimos com `wrapping_sub`.
        let space = state.max_mana.wrapping_sub(state.mana).max(0);
        let moved = self.current_amount().min(i64::from(space)) as i32;
        if moved <= 0 {
            return stack;
        }
        self.bridge.add_mana(&mut result, moved);
        let current = self.current_amount();
        self.set_amount(0, current - i64::from(moved));
        result
    }
}

/// Constroi o `MultiblockResourceStorage` de Mana a partir da config.
pub fn mana_storage(
    config: Option<&Value>,
    on_changed: ResourceChangeCallback,
    bridge: Arc<dyn ManaItemBridge>,
) -> MultiblockResourceStorage {
    let backend = Arc::new(ManaStorageBackend::new(config, on_changed.clone(), bridge));
    MultiblockResourceStorage::with_backend(
        MANA_KIND,
        vec![mana_tank_config(config)],
        on_changed,
        mana_hooks(),
        backend,
    )
}

/// Codec de ingrediente do Mana: `Resource.codec("mana", "id", false)` com
/// `xmap` que troca id vazio por `"mana"` no decode; o encode e' identidade
/// (um id `"mana"` nao vazio e' escrito normalmente).
struct ManaIngredientCodec;

impl ResourceIngredientCodec for ManaIngredientCodec {
    fn decode(&self, input: &JsonObject, what: &str) -> Result<RecipeIngredient, String> {
        let id = decode_resource_id_field(input, "id", false, what)?;
        let amount = decode_resource_amount(input, what)?;
        if MultiblockAddons::get(MANA_KIND).is_none() {
            return Err(format!(
                "{what}: Unknown resource recipe input kind: {MANA_KIND}"
            ));
        }
        if !id.is_empty() {
            mana_validate_resource_id(&id).map_err(|message| format!("{what}: {message}"))?;
        }
        let id = if id.is_empty() {
            MANA_RESOURCE_ID.to_string()
        } else {
            id
        };
        Ok(RecipeIngredient::Resource(ResourceIngredient {
            kind: MANA_KIND.to_string(),
            id,
            amount,
        }))
    }

    fn encode(&self, ingredient: &RecipeIngredient) -> JsonObject {
        let mut out = JsonObject::new();
        let RecipeIngredient::Resource(resource) = ingredient else {
            return out;
        };
        if !resource.id.is_empty() {
            out.insert("id".to_string(), Value::String(resource.id.clone()));
        }
        out.insert("amount".to_string(), Value::from(resource.amount));
        out
    }
}

struct ManaOutputCodec;

impl ResourceOutputCodec for ManaOutputCodec {
    fn decode(&self, input: &JsonObject, what: &str) -> Result<RecipeOutput, String> {
        let id = decode_resource_id_field(input, "id", false, what)?;
        let amount = decode_resource_amount(input, what)?;
        let tank = match input.get("tank") {
            None => String::new(),
            Some(value) => read_string(value, &format!("{what}.tank"))?
                .trim()
                .to_string(),
        };
        let chance = opt_chance(input, what)?;
        if MultiblockAddons::get(MANA_KIND).is_none() {
            return Err(format!(
                "{what}: Unknown resource recipe output kind: {MANA_KIND}"
            ));
        }
        if !id.is_empty() {
            mana_validate_resource_id(&id).map_err(|message| format!("{what}: {message}"))?;
        }
        let id = if id.is_empty() {
            MANA_RESOURCE_ID.to_string()
        } else {
            id
        };
        Ok(RecipeOutput::Resource(ResourceOutput {
            kind: MANA_KIND.to_string(),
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
        if !resource.id.is_empty() {
            out.insert("id".to_string(), Value::String(resource.id.clone()));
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

/// `ManaResourceType` local: tanque Mana, codecs com id opcional normalizado
/// para `"mana"`, validacao/cor/nome constantes.
pub struct ManaResourceType {
    bridge: Arc<dyn ManaItemBridge>,
}

impl ManaResourceType {
    pub fn new() -> Self {
        Self {
            bridge: Arc::new(NoManaItemBridge),
        }
    }

    pub fn with_bridge(bridge: Arc<dyn ManaItemBridge>) -> Self {
        Self { bridge }
    }
}

impl Default for ManaResourceType {
    fn default() -> Self {
        Self::new()
    }
}

impl MultiblockResourceType for ManaResourceType {
    fn id(&self) -> &str {
        MANA_KIND
    }

    fn create_storage(
        &self,
        _definition: &MultiblockDefinition,
        config: Option<&Value>,
        on_changed: ResourceChangeCallback,
    ) -> MultiblockResourceStorage {
        mana_storage(config, on_changed, Arc::clone(&self.bridge))
    }

    fn describe_tanks(&self, config: Option<&Value>) -> Vec<ResourceTankInfo> {
        describe_mana_tanks(config)
    }

    fn ingredient_codec(&self) -> Arc<dyn ResourceIngredientCodec> {
        Arc::new(ManaIngredientCodec)
    }

    fn output_codec(&self) -> Arc<dyn ResourceOutputCodec> {
        Arc::new(ManaOutputCodec)
    }

    fn validate_resource_id(&self, id: &str) -> Result<String, String> {
        mana_validate_resource_id(id)
    }

    fn display_name(&self, _id: &str) -> Text {
        mana_display_name()
    }

    fn color(&self, _id: &str) -> u32 {
        MANA_COLOR
    }
}

// ---------------------------------------------------------------------------
// Essentia (Thaumaturge addon)
// ---------------------------------------------------------------------------

pub const ESSENTIA_KIND: &str = "essentia";
pub const ESSENTIA_DEFAULT_TANK: &str = "jars";
pub const ESSENTIA_DEFAULT_RANGE: i32 = 12;
pub const ESSENTIA_INTERNAL_CAPACITY: i64 = i32::MAX as i64;

/// `EssentiaBackend.AspectAmount`: id de aspecto nao vazio e quantidade > 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EssentiaAspectAmount {
    pub id: String,
    pub amount: i32,
}

impl EssentiaAspectAmount {
    pub fn new(id: impl Into<String>, amount: i32) -> Result<Self, String> {
        let id = id.into();
        if id.trim().is_empty() {
            return Err("Essentia aspect id cannot be blank".to_string());
        }
        if amount <= 0 {
            return Err("Essentia amount must be positive".to_string());
        }
        Ok(Self { id, amount })
    }
}

/// Equivalente local da interface `EssentiaBackend` do addon Thaumaturge.
pub trait EssentiaBackend: Send + Sync {
    fn server_side(&self) -> bool;
    fn snapshot(&self) -> Vec<EssentiaAspectAmount>;
    fn extract(&self, id: &str, amount: i64, simulate: bool) -> i64;
    fn insert(&self, id: &str, amount: i64, simulate: bool) -> i64;

    fn space(&self, _id: &str) -> i64 {
        0
    }

    fn color(&self, _id: &str) -> u32;

    fn acquired(&self) -> BTreeMap<String, i32>;
    fn restore_acquired(&self, acquired: BTreeMap<String, i32>);

    fn amount(&self, id: &str) -> i64 {
        self.snapshot()
            .into_iter()
            .filter(|aspect| aspect.id == id)
            .map(|aspect| i64::from(aspect.amount))
            .sum()
    }

    fn total(&self) -> i64 {
        self.snapshot()
            .into_iter()
            .map(|aspect| i64::from(aspect.amount))
            .sum()
    }

    fn dominant(&self) -> String {
        let mut best: Option<EssentiaAspectAmount> = None;
        for aspect in self.snapshot() {
            if best
                .as_ref()
                .is_none_or(|current| aspect.amount > current.amount)
            {
                best = Some(aspect);
            }
        }
        best.map(|aspect| aspect.id).unwrap_or_default()
    }

    fn invalidate(&self) {}
}

/// `NoopEssentiaBackend`: usado quando o Thaumaturge nao esta disponivel
/// (`serverSide = false`, sem estoque, cor branca).
pub struct NoopEssentiaBackend;

impl EssentiaBackend for NoopEssentiaBackend {
    fn server_side(&self) -> bool {
        false
    }

    fn snapshot(&self) -> Vec<EssentiaAspectAmount> {
        Vec::new()
    }

    fn extract(&self, _id: &str, _amount: i64, _simulate: bool) -> i64 {
        0
    }

    fn insert(&self, _id: &str, _amount: i64, _simulate: bool) -> i64 {
        0
    }

    fn color(&self, _id: &str) -> u32 {
        0xFFFF_FFFF
    }

    fn acquired(&self) -> BTreeMap<String, i32> {
        BTreeMap::new()
    }

    fn restore_acquired(&self, _acquired: BTreeMap<String, i32>) {}
}

/// Backend local em memoria para testes/integracoes (equivalente de referencia
/// ao `ThaumaturgeEssentiaBackend` sem acesso ao mundo/rede de aspectos).
pub struct MemoryEssentiaBackend {
    server_side: bool,
    contents: Mutex<BTreeMap<String, i32>>,
    acquired: Mutex<BTreeMap<String, i32>>,
    color: u32,
    space_limit: Option<i64>,
}

impl MemoryEssentiaBackend {
    pub fn new(server_side: bool) -> Self {
        Self {
            server_side,
            contents: Mutex::new(BTreeMap::new()),
            acquired: Mutex::new(BTreeMap::new()),
            color: 0xFFFF_FFFF,
            space_limit: None,
        }
    }

    pub fn with_color(mut self, color: u32) -> Self {
        self.color = color;
        self
    }

    pub fn with_space_limit(mut self, space_limit: i64) -> Self {
        self.space_limit = Some(space_limit.max(0));
        self
    }

    pub fn set_contents(&self, entries: &[(&str, i32)]) {
        let mut guard = self
            .contents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.clear();
        for (id, amount) in entries {
            if !id.trim().is_empty() && *amount > 0 {
                guard.insert((*id).to_string(), *amount);
            }
        }
    }

    pub fn content(&self, id: &str) -> i32 {
        self.contents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .copied()
            .unwrap_or(0)
    }
}

impl EssentiaBackend for MemoryEssentiaBackend {
    fn server_side(&self) -> bool {
        self.server_side
    }

    fn snapshot(&self) -> Vec<EssentiaAspectAmount> {
        self.contents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(_, amount)| **amount > 0)
            .filter_map(|(id, amount)| EssentiaAspectAmount::new(id.clone(), *amount).ok())
            .collect()
    }

    fn extract(&self, id: &str, amount: i64, simulate: bool) -> i64 {
        if amount <= 0 {
            return 0;
        }
        let mut guard = self
            .contents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = guard.get(id).copied().unwrap_or(0);
        let moved = amount.min(i64::from(current));
        if moved > 0 && !simulate {
            let remaining = current - moved as i32;
            if remaining > 0 {
                guard.insert(id.to_string(), remaining);
            } else {
                guard.remove(id);
            }
        }
        moved
    }

    fn insert(&self, id: &str, amount: i64, simulate: bool) -> i64 {
        if amount <= 0 || id.trim().is_empty() {
            return 0;
        }
        let available = self.space(id);
        let moved = amount.min(available);
        if moved > 0 && !simulate {
            let mut guard = self
                .contents
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let current = i64::from(guard.get(id).copied().unwrap_or(0));
            guard.insert(id.to_string(), (current + moved) as i32);
        }
        moved
    }

    fn space(&self, id: &str) -> i64 {
        if let Some(limit) = self.space_limit {
            let current = i64::from(self.content(id));
            return (limit - current).max(0);
        }
        i64::from(i32::MAX) - i64::from(self.content(id))
    }

    fn color(&self, _id: &str) -> u32 {
        self.color
    }

    fn acquired(&self) -> BTreeMap<String, i32> {
        self.acquired
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn restore_acquired(&self, acquired: BTreeMap<String, i32>) {
        let mut guard = self
            .acquired
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.clear();
        for (id, amount) in acquired {
            if !id.trim().is_empty() && amount > 0 {
                guard.insert(id, amount);
            }
        }
    }
}

/// `EssentiaStorage.range(JsonElement config)`: objeto com `range` primitivo
/// limitado a `1..=32` (erro de parse -> 12), senao 12.
pub fn essentia_range(config: Option<&Value>) -> i32 {
    let Some(Value::Object(object)) = config else {
        return ESSENTIA_DEFAULT_RANGE;
    };
    let Some(value) = object.get("range") else {
        return ESSENTIA_DEFAULT_RANGE;
    };
    // `object.get("range").isJsonPrimitive()` + `getAsInt()` dentro de
    // try/catch: primitivos (String/Number/Bool) usam a semantica do Gson
    // (string estrita sem trim, numero com truncamento/wrap do BigDecimal);
    // boolean e strings invalidas lancam no Java e caem no default.
    if !matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_)) {
        return ESSENTIA_DEFAULT_RANGE;
    }
    match gson_get_as_i32(value) {
        Some(value) => value.clamp(1, 32),
        None => ESSENTIA_DEFAULT_RANGE,
    }
}

pub fn essentia_tank_config() -> ResourceTankConfig {
    ResourceTankConfig {
        id: ESSENTIA_DEFAULT_TANK.to_string(),
        capacity: ESSENTIA_INTERNAL_CAPACITY,
        max_receive: ESSENTIA_INTERNAL_CAPACITY,
        max_extract: ESSENTIA_INTERNAL_CAPACITY,
        filter: Vec::new(),
        port: None,
    }
}

/// `EssentiaStorage.describe(config)`: sempre `("jars", i32::MAX)`.
pub fn describe_essentia_tanks(_config: Option<&Value>) -> Vec<ResourceTankInfo> {
    vec![ResourceTankInfo::new(
        ESSENTIA_DEFAULT_TANK,
        ESSENTIA_INTERNAL_CAPACITY,
    )]
}

fn normalize_essentia_id(id: &str) -> Option<String> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return None;
    }
    let location = Identifier::parse(trimmed).ok()?;
    if location.namespace() != "thaumaturge" {
        return None;
    }
    Some(location.to_string())
}

pub fn essentia_display_name(id: &str) -> Text {
    match Identifier::parse(id) {
        Ok(location) => Text::translate(format!("aspect.thaumaturge.{}", location.path()), Vec::new()),
        Err(_) => Text::literal(id),
    }
}

pub fn essentia_validate_resource_id(
    id: &str,
    aspect_exists: &(dyn Fn(&str) -> bool + Send + Sync),
) -> Result<String, String> {
    let Some(normalized) = normalize_essentia_id(id) else {
        return Err("Essentia id must be thaumaturge:<aspect>".to_string());
    };
    if !aspect_exists(&normalized) {
        return Err(format!("Unknown Thaumaturge aspect {normalized}"));
    }
    Ok(normalized)
}

pub fn essentia_hooks(aspect_exists: Arc<dyn Fn(&str) -> bool + Send + Sync>) -> ResourceStorageHooks {
    ResourceStorageHooks::default()
        .with_resource_resolver(move |id| {
            essentia_validate_resource_id(id, aspect_exists.as_ref()).ok()
        })
        .with_display_name(essentia_display_name)
        .with_color(|_| 0xFFFF_FFFF)
}

fn essentia_map_to_compound(map: &BTreeMap<String, i32>) -> Compound {
    let mut compound = Compound::new();
    for (id, amount) in map {
        compound.insert(id.as_str().into(), Tag::Int(*amount));
    }
    compound
}

fn essentia_read_amount_map(input: &Compound, key: &str) -> BTreeMap<String, i32> {
    let Some(Tag::Compound(entries)) = compound_get(input, key) else {
        return BTreeMap::new();
    };
    let mut result = BTreeMap::new();
    for (name, tag) in entries {
        // `Codec.unboundedMap(STRING, INT)` sobre NbtOps: qualquer tag
        // numerica via `NumericTag.intValue()` (Long com wrap de 32 bits,
        // Float/Double com floor); uma entrada invalida invalida o mapa
        // inteiro (`orElse(Map.of())`).
        let Some(amount) = nbt_number_i32(tag) else {
            return BTreeMap::new();
        };
        result.insert(name.to_string_lossy(), amount);
    }
    result
}

/// `EssentiaStorage` local sobre um [`EssentiaBackend`] injetavel.
pub struct EssentiaStorageBackend {
    backend: Arc<dyn EssentiaBackend>,
    on_changed: ResourceChangeCallback,
    display: Mutex<BTreeMap<String, i32>>,
}

impl EssentiaStorageBackend {
    pub fn new(backend: Arc<dyn EssentiaBackend>, on_changed: ResourceChangeCallback) -> Self {
        Self {
            backend,
            on_changed,
            display: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn backend(&self) -> &Arc<dyn EssentiaBackend> {
        &self.backend
    }

    fn display_lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, i32>> {
        self.display
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn to_stored(entries: &[(String, i32)]) -> Vec<StoredResource> {
        entries
            .iter()
            .filter(|(_, amount)| *amount > 0)
            .map(|(id, amount)| {
                StoredResource::new(
                    ESSENTIA_KIND,
                    ESSENTIA_DEFAULT_TANK,
                    id.clone(),
                    i64::from(*amount),
                )
                .expect("essentia kind/tank are non-blank and amount is positive")
            })
            .collect()
    }
}

impl ResourceStorageBackend for EssentiaStorageBackend {
    fn amount(&self, _index: usize) -> i64 {
        let mut total: i64 = 0;
        for resource in self.snapshot(ESSENTIA_KIND, &[]) {
            total = total.saturating_add(resource.amount);
        }
        total.min(ESSENTIA_INTERNAL_CAPACITY)
    }

    fn resource_id(&self, _index: usize) -> String {
        let mut dominant = String::new();
        let mut best: i64 = 0;
        for resource in self.snapshot(ESSENTIA_KIND, &[]) {
            if resource.amount > best {
                best = resource.amount;
                dominant = resource.id;
            }
        }
        dominant
    }

    fn accepts(&self, _index: usize, _resource_id: &str) -> bool {
        true
    }

    fn space(&self, _index: usize, resource_id: &str) -> Option<i64> {
        if resource_id.trim().is_empty() {
            return Some(0);
        }
        Some(self.backend.space(resource_id))
    }

    fn per_resource_space(&self) -> bool {
        true
    }

    fn requires_space_to_start(&self) -> bool {
        true
    }

    fn insert(&self, _index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
        if amount <= 0 {
            return 0;
        }
        let moved = self.backend.insert(resource_id, amount, simulate);
        if moved > 0 && !simulate {
            self.on_changed.call();
        }
        moved
    }

    fn extract(&self, _index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
        if amount <= 0 {
            return 0;
        }
        let moved = self.backend.extract(resource_id, amount, simulate);
        if moved > 0 && !simulate {
            self.on_changed.call();
        }
        moved
    }

    fn set(&self, _index: usize, _resource_id: &str, _amount: i64) -> bool {
        false
    }

    fn allows_port(
        &self,
        _index: usize,
        _query: &dyn BlockQuery,
        _symbol: char,
        _state: BlockState,
        _rotation: StructureRotation,
    ) -> bool {
        false
    }

    fn snapshot(&self, _kind: &str, _tanks: &[ResourceTankConfig]) -> Vec<StoredResource> {
        let aspects = self.backend.snapshot();
        if self.backend.server_side() {
            let mut next: Vec<(String, i32)> = Vec::new();
            for aspect in aspects {
                if let Some(existing) = next
                    .iter_mut()
                    .find(|(id, _)| *id == aspect.id)
                {
                    existing.1 = aspect.amount;
                } else {
                    next.push((aspect.id, aspect.amount));
                }
            }
            *self.display_lock() = next.iter().cloned().collect();
            Self::to_stored(&next)
        } else {
            let entries: Vec<(String, i32)> = self
                .display_lock()
                .iter()
                .map(|(id, amount)| (id.clone(), *amount))
                .collect();
            Self::to_stored(&entries)
        }
    }

    fn restore(&self, _stored: &[StoredResource], _tanks: &[ResourceTankConfig]) {}

    fn serialize(&self, output: &mut Compound) {
        let acquired = self.backend.acquired();
        if !acquired.is_empty() {
            output.insert(
                "acquired".into(),
                Tag::Compound(essentia_map_to_compound(&acquired)),
            );
        }
        let display = self.display_lock().clone();
        if !display.is_empty() {
            output.insert(
                "display".into(),
                Tag::Compound(essentia_map_to_compound(&display)),
            );
        }
    }

    fn deserialize(&self, input: &Compound) {
        let acquired = essentia_read_amount_map(input, "acquired");
        self.backend.restore_acquired(acquired);
        let display = essentia_read_amount_map(input, "display");
        *self.display_lock() = display;
    }

    fn color(&self, index: usize, _hooks: &ResourceStorageHooks) -> Option<u32> {
        let dominant = self.resource_id(index);
        if dominant.trim().is_empty() {
            Some(0xFFFF_FFFF)
        } else {
            Some(self.backend.color(&dominant))
        }
    }
}

/// Tipos de erro do decode de aspecto/quantidade do Essentia.
fn essentia_decode_aspect(input: &JsonObject) -> Result<String, String> {
    let Some(value) = input.get("aspect") else {
        return Err("Missing essentia aspect".to_string());
    };
    let Value::String(text) = value else {
        return Err("Essentia aspect must be a string".to_string());
    };
    normalize_essentia_id(text).ok_or_else(|| "Essentia aspect must be thaumaturge:<aspect>".to_string())
}

fn essentia_decode_amount(input: &JsonObject) -> Result<i32, String> {
    // `readAmount` usa `JsonOps.getNumberValue` (so numero JSON, nao string)
    // e `Number.intValue()` (LazilyParsedNumber: truncamento/wrap); ausente
    // ou nao numerico -> 0.
    let amount = match input.get("amount") {
        Some(Value::Number(number)) => gson_number_as_i32(number).unwrap_or(0),
        _ => 0,
    };
    if amount <= 0 {
        return Err("Essentia amount must be positive".to_string());
    }
    Ok(amount)
}

pub struct EssentiaIngredientCodec {
    aspect_exists: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

impl ResourceIngredientCodec for EssentiaIngredientCodec {
    fn decode(&self, input: &JsonObject, _what: &str) -> Result<RecipeIngredient, String> {
        let id = essentia_decode_aspect(input)?;
        let amount = essentia_decode_amount(input)?;
        if !(self.aspect_exists)(&id) {
            return Err(format!("Unknown Thaumaturge aspect {id}"));
        }
        if MultiblockAddons::get(ESSENTIA_KIND).is_none() {
            return Err(format!(
                "Unknown resource recipe input kind: {ESSENTIA_KIND}"
            ));
        }
        Ok(RecipeIngredient::Resource(ResourceIngredient {
            kind: ESSENTIA_KIND.to_string(),
            id,
            amount,
        }))
    }

    fn encode(&self, ingredient: &RecipeIngredient) -> JsonObject {
        let mut out = JsonObject::new();
        let RecipeIngredient::Resource(resource) = ingredient else {
            return out;
        };
        out.insert("aspect".to_string(), Value::String(resource.id.clone()));
        out.insert("amount".to_string(), Value::from(resource.amount));
        out
    }
}

pub struct EssentiaOutputCodec {
    aspect_exists: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

impl ResourceOutputCodec for EssentiaOutputCodec {
    fn decode(&self, input: &JsonObject, _what: &str) -> Result<RecipeOutput, String> {
        let id = essentia_decode_aspect(input)?;
        let amount = essentia_decode_amount(input)?;
        if !(self.aspect_exists)(&id) {
            return Err(format!("Unknown Thaumaturge aspect {id}"));
        }
        let tank = match input.get("tank") {
            None => String::new(),
            Some(Value::String(text)) => text.trim().to_string(),
            Some(_) => return Err("Essentia output tank must be a string".to_string()),
        };
        // `readFloat`: so numero JSON (`JsonOps.getNumberValue`), senao 1.0;
        // `Number.floatValue()` pode virar infinito em numero enorme e o
        // range `0..=1` rejeita como no Java.
        let chance = match input.get("chance") {
            None => 1.0_f32,
            Some(Value::Number(number)) => number.as_f64().map_or(1.0, |value| value as f32),
            Some(_) => 1.0,
        };
        if !(0.0..=1.0).contains(&chance) {
            return Err("Essentia output chance must be between 0 and 1".to_string());
        }
        if MultiblockAddons::get(ESSENTIA_KIND).is_none() {
            return Err(format!(
                "Unknown resource recipe output kind: {ESSENTIA_KIND}"
            ));
        }
        Ok(RecipeOutput::Resource(ResourceOutput {
            kind: ESSENTIA_KIND.to_string(),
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
        out.insert("aspect".to_string(), Value::String(resource.id.clone()));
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

pub type EssentiaBackendFactory =
    Arc<dyn Fn(i32, ResourceChangeCallback) -> Arc<dyn EssentiaBackend> + Send + Sync>;

/// `EssentiaResourceType` local com backend e registro de aspectos injetaveis.
pub struct EssentiaResourceType {
    aspect_exists: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    backend_factory: EssentiaBackendFactory,
}

impl EssentiaResourceType {
    pub fn new() -> Self {
        Self {
            aspect_exists: Arc::new(|_| true),
            backend_factory: Arc::new(|_, _| Arc::new(NoopEssentiaBackend)),
        }
    }

    pub fn with_aspect_exists(
        mut self,
        aspect_exists: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    ) -> Self {
        self.aspect_exists = aspect_exists;
        self
    }

    pub fn with_backend_factory(mut self, factory: EssentiaBackendFactory) -> Self {
        self.backend_factory = factory;
        self
    }
}

impl Default for EssentiaResourceType {
    fn default() -> Self {
        Self::new()
    }
}

impl MultiblockResourceType for EssentiaResourceType {
    fn id(&self) -> &str {
        ESSENTIA_KIND
    }

    fn create_storage(
        &self,
        _definition: &MultiblockDefinition,
        config: Option<&Value>,
        on_changed: ResourceChangeCallback,
    ) -> MultiblockResourceStorage {
        let range = essentia_range(config);
        let backend = (self.backend_factory)(range, on_changed.clone());
        let storage_backend = Arc::new(EssentiaStorageBackend::new(backend, on_changed.clone()));
        MultiblockResourceStorage::with_backend(
            ESSENTIA_KIND,
            vec![essentia_tank_config()],
            on_changed,
            essentia_hooks(Arc::clone(&self.aspect_exists)),
            storage_backend,
        )
    }

    fn describe_tanks(&self, config: Option<&Value>) -> Vec<ResourceTankInfo> {
        describe_essentia_tanks(config)
    }

    fn ingredient_codec(&self) -> Arc<dyn ResourceIngredientCodec> {
        Arc::new(EssentiaIngredientCodec {
            aspect_exists: Arc::clone(&self.aspect_exists),
        })
    }

    fn output_codec(&self) -> Arc<dyn ResourceOutputCodec> {
        Arc::new(EssentiaOutputCodec {
            aspect_exists: Arc::clone(&self.aspect_exists),
        })
    }

    fn validate_resource_id(&self, id: &str) -> Result<String, String> {
        essentia_validate_resource_id(id, self.aspect_exists.as_ref())
    }

    fn display_name(&self, id: &str) -> Text {
        essentia_display_name(id)
    }

    fn color(&self, _id: &str) -> u32 {
        0xFFFF_FFFF
    }
}

// ---------------------------------------------------------------------------
// Mekanism chemical (Mekanism addon)
// ---------------------------------------------------------------------------

pub const CHEMICAL_KIND: &str = "chemical";
pub const CHEMICAL_WHITE: u32 = 0xFFFF_FFFF;

/// Equivalente local do registro `MekanismAPI.CHEMICAL_REGISTRY` + tags de
/// quimico (`TagKey<Chemical>`). O Horizon nao expoe o registro do Mekanism
/// (P3-7 `[API]`), entao os ids/tags/nomes/cores vem de uma implementacao
/// injetavel; o default e' vazio (todo id e' desconhecido).
pub trait ChemicalRegistry: Send + Sync {
    /// `CHEMICAL_REGISTRY.containsKey(key)` (id canonico `ns:path`).
    fn contains(&self, id: &str) -> bool;

    /// `resource.typeHolder().is(tag)` para filtros `#tag`.
    fn in_tag(&self, _tag: &str, _id: &str) -> bool {
        false
    }

    /// `chemical.getTextComponent()`.
    fn display_name(&self, _id: &str) -> Option<Text> {
        None
    }

    /// `chemical.getTint()`.
    fn tint(&self, _id: &str) -> Option<u32> {
        None
    }
}

/// Registro vazio (sem o Mekanism/`Chemical` registry, todo id e' desconhecido).
#[derive(Clone, Copy, Debug, Default)]
pub struct EmptyChemicalRegistry;

impl ChemicalRegistry for EmptyChemicalRegistry {
    fn contains(&self, _id: &str) -> bool {
        false
    }
}

#[derive(Clone, Debug)]
struct MemoryChemicalEntry {
    display_name: Text,
    tint: u32,
    tags: Vec<String>,
}

/// Registro em memoria para testes/integracoes locais (equivalente de
/// referencia ao registro do Mekanism com alguns quimicos/tags).
#[derive(Clone, Debug, Default)]
pub struct MemoryChemicalRegistry {
    entries: BTreeMap<String, MemoryChemicalEntry>,
}

impl MemoryChemicalRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(
        mut self,
        id: &str,
        display_name: Text,
        tint: u32,
        tags: &[&str],
    ) -> Self {
        if let Some(key) = chemical_parse_id(id) {
            let tags = tags
                .iter()
                .filter_map(|tag| chemical_parse_id(tag))
                .collect();
            self.entries.insert(
                key,
                MemoryChemicalEntry {
                    display_name,
                    tint,
                    tags,
                },
            );
        }
        self
    }
}

impl ChemicalRegistry for MemoryChemicalRegistry {
    fn contains(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    fn in_tag(&self, tag: &str, id: &str) -> bool {
        self.entries
            .get(id)
            .is_some_and(|entry| entry.tags.iter().any(|candidate| candidate == tag))
    }

    fn display_name(&self, id: &str) -> Option<Text> {
        self.entries.get(id).map(|entry| entry.display_name.clone())
    }

    fn tint(&self, id: &str) -> Option<u32> {
        self.entries.get(id).map(|entry| entry.tint)
    }
}

/// `MekanismChemicals.parseId`: `null`/vazio -> `None`, `Identifier.parse`
/// (default `minecraft:`); invalido -> `None`. Nao faz trim antes de parsear
/// (como o Java: `isBlank` decide vazio, `Identifier.parse` recebe o texto).
pub fn chemical_parse_id(id: &str) -> Option<String> {
    if id.trim().is_empty() {
        return None;
    }
    Identifier::parse(id).ok().map(|parsed| parsed.to_string())
}

/// `MekanismChemicals.chemical(id)`: id canonico presente no registro
/// (`Identifier` parseado + `CHEMICAL_REGISTRY.containsKey`).
fn chemical_lookup_id(registry: &dyn ChemicalRegistry, id: &str) -> Option<String> {
    chemical_parse_id(id).filter(|parsed| registry.contains(parsed))
}

/// `MekanismChemicals.resource(id)`/`id(resource)`: id canonico registrado ou
/// string vazia (`ChemicalResource.EMPTY`). `ChemicalResource.of` mapeia a
/// chave `mekanism:empty` para o `EMPTY` mesmo que esteja no registro.
fn chemical_resource_id(registry: &dyn ChemicalRegistry, id: &str) -> String {
    match chemical_lookup_id(registry, id) {
        Some(canonical) if canonical != "mekanism:empty" => canonical,
        _ => String::new(),
    }
}

/// `MekanismResourceType.validateResourceId`: sucesso devolve o id original
/// (nao o canonico), como o `DataResult.success(resourceId)` do Java.
pub fn chemical_validate_resource_id(
    registry: &dyn ChemicalRegistry,
    id: &str,
) -> Result<String, String> {
    let Some(parsed) = chemical_parse_id(id) else {
        return Err(format!("Invalid chemical id: {id}"));
    };
    if !registry.contains(&parsed) {
        return Err(format!("Unknown chemical: {id}"));
    }
    Ok(id.to_string())
}

/// `MekanismResourceType.displayName`: `Component.empty()` se quimico
/// desconhecido/vazio, senao o componente do registro (`chemical()`).
pub fn chemical_display_name(registry: &dyn ChemicalRegistry, id: &str) -> Text {
    let Some(canonical) = chemical_lookup_id(registry, id) else {
        return Text::default();
    };
    registry.display_name(&canonical).unwrap_or_default()
}

/// `MekanismResourceType.color`: branco para desconhecido/vazio, senao o tint
/// do registro (`chemical()`).
pub fn chemical_color(registry: &dyn ChemicalRegistry, id: &str) -> u32 {
    let Some(canonical) = chemical_lookup_id(registry, id) else {
        return CHEMICAL_WHITE;
    };
    registry.tint(&canonical).unwrap_or(CHEMICAL_WHITE)
}

pub fn chemical_hooks(registry: Arc<dyn ChemicalRegistry>) -> ResourceStorageHooks {
    let resolver_registry = Arc::clone(&registry);
    let display_registry = Arc::clone(&registry);
    let color_registry = registry;
    ResourceStorageHooks::default()
        .with_resource_resolver(move |id| {
            chemical_validate_resource_id(resolver_registry.as_ref(), id).ok()
        })
        .with_display_name(move |id| chemical_display_name(display_registry.as_ref(), id))
        .with_color(move |id| chemical_color(color_registry.as_ref(), id))
}

fn mekanism_add_filter(filters: &mut Vec<ResourceFilter>, element: &Value) {
    // `addFilter`: so primitivos JSON; `getAsString().trim()`; vazio ignora;
    // `#tag`/id passam por `MekanismChemicals.parseId` (invalido ignora).
    let Some(text) = gson_primitive_string(element) else {
        return;
    };
    let value = text.trim();
    if value.is_empty() {
        return;
    }
    if let Some(tag) = value.strip_prefix('#') {
        if let Some(id) = chemical_parse_id(tag) {
            filters.push(ResourceFilter::Tag(id));
        }
        return;
    }
    if let Some(id) = chemical_parse_id(value) {
        filters.push(ResourceFilter::Id(id));
    }
}

fn parse_mekanism_filters(filter: Option<&Value>) -> Vec<ResourceFilter> {
    let Some(filter) = filter else {
        return Vec::new();
    };
    if filter.is_null() {
        return Vec::new();
    }
    let mut filters = Vec::new();
    match filter {
        Value::Array(entries) => {
            for entry in entries {
                mekanism_add_filter(&mut filters, entry);
            }
        }
        other => mekanism_add_filter(&mut filters, other),
    }
    filters
}

/// `MekanismChemicalStorage.parseConfig`: array de tanques ou objeto com
/// `"tanks"` array; ignora nao-objetos, `id` vazio e `capacity < 1`; o id
/// guardado e' o texto cru (sem trim, so a validacao de vazio faz trim);
/// `capacity`/limites via `getAsLong` do Gson; `max_receive`/`max_extract`
/// default = capacidade e limitados a `>= 0`; `filter` reproduz o
/// `parseFilter`/`addFilter` do Java (primitivos, ids/tags normalizados por
/// `MekanismChemicals.parseId`); o `MekanismChemicalStorage` nao le `port`
/// (o `allowsPort` sempre permite).
///
/// Onde o Java lanca em valor invalido, o parser defensivamente descarta o
/// tanque (capacidade/id nao primitivo) ou usa 0 nos limites.
pub fn parse_mekanism_config(config: Option<&Value>) -> Vec<ResourceTankConfig> {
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
        let id = match object.get("id") {
            None => String::new(),
            Some(value) => match gson_primitive_string(value) {
                Some(id) => id,
                None => continue,
            },
        };
        if id.trim().is_empty() {
            continue;
        }
        let capacity = match object.get("capacity") {
            None => 0,
            Some(value) => match gson_get_as_i64(value) {
                Some(capacity) => capacity,
                None => continue,
            },
        };
        if capacity < 1 {
            continue;
        }
        let max_receive = match object.get("max_receive") {
            None => capacity,
            Some(value) => gson_get_as_i64(value).unwrap_or(0).max(0),
        };
        let max_extract = match object.get("max_extract") {
            None => capacity,
            Some(value) => gson_get_as_i64(value).unwrap_or(0).max(0),
        };
        let filter = parse_mekanism_filters(object.get("filter"));
        tanks.push(ResourceTankConfig {
            id,
            capacity,
            max_receive,
            max_extract,
            filter,
            port: None,
        });
    }
    tanks
}

/// `MekanismChemicalStorage.describe`: tanques validos `(id, capacity)`.
pub fn describe_mekanism_tanks(config: Option<&Value>) -> Vec<ResourceTankInfo> {
    parse_mekanism_config(config)
        .into_iter()
        .map(|tank| ResourceTankInfo::new(tank.id, tank.capacity))
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ChemicalTankState {
    resource_id: String,
    amount: i64,
}

fn parse_chemical_nbt_entry(
    registry: &dyn ChemicalRegistry,
    tag: &Tag,
) -> Option<(String, i64)> {
    // `ChemicalStack.CODEC`: `{id: Chemical.CODEC (registry holder por
    // Identifier/string, rejeita mekanism:empty), amount: POSITIVE_INT (tag
    // numerico via Number.intValue())}`. Qualquer falha vira
    // `ChemicalStack.EMPTY` no `deserialize`.
    let Tag::Compound(compound) = tag else {
        return None;
    };
    let id = match compound_get(compound, "id") {
        Some(Tag::String(text)) => text.to_string().ok()?,
        _ => return None,
    };
    let canonical = chemical_parse_id(&id)?;
    if canonical == "mekanism:empty" || !registry.contains(&canonical) {
        return None;
    }
    let amount = nbt_number_i32(compound_get(compound, "amount")?)?;
    if amount <= 0 {
        return None;
    }
    Some((canonical, i64::from(amount)))
}

/// `MekanismChemicalStorage` local: tanques multiplos sobre um
/// [`ChemicalRegistry`] injetavel. Cada tanque reproduz o
/// `BasicChemicalTank`/`BasicResourceContainer` com filtro no `insert` e
/// `accepts`, `set` sem clamp de capacidade (id desconhecido ou amount<=0
/// limpa), notificacao so quando o stack muda e `max_receive`/`max_extract`
/// como metadata (aplicados por `MekanismChemicalHandler`, nao aqui).
pub struct MekanismChemicalBackend {
    tanks: Vec<ResourceTankConfig>,
    state: Mutex<Vec<ChemicalTankState>>,
    on_changed: ResourceChangeCallback,
    registry: Arc<dyn ChemicalRegistry>,
}

impl MekanismChemicalBackend {
    pub fn new(
        config: Option<&Value>,
        on_changed: ResourceChangeCallback,
        registry: Arc<dyn ChemicalRegistry>,
    ) -> Self {
        let tanks = parse_mekanism_config(config);
        Self::with_tanks(tanks, on_changed, registry)
    }

    pub fn with_tanks(
        tanks: Vec<ResourceTankConfig>,
        on_changed: ResourceChangeCallback,
        registry: Arc<dyn ChemicalRegistry>,
    ) -> Self {
        let state = vec![ChemicalTankState::default(); tanks.len()];
        Self {
            tanks,
            state: Mutex::new(state),
            on_changed,
            registry,
        }
    }

    fn state_lock(&self) -> std::sync::MutexGuard<'_, Vec<ChemicalTankState>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn filter_accepts(&self, tank: &ResourceTankConfig, canonical: &str) -> bool {
        if tank.filter.is_empty() {
            return true;
        }
        tank.filter.iter().any(|filter| match filter {
            ResourceFilter::Id(id) => id == canonical,
            ResourceFilter::Tag(tag) => self.registry.in_tag(tag, canonical),
        })
    }

    fn tank_scoped_resource(&self, index: usize) -> String {
        self.state_lock()
            .get(index)
            .map(|state| state.resource_id.clone())
            .unwrap_or_default()
    }
}

impl ResourceStorageBackend for MekanismChemicalBackend {
    fn amount(&self, index: usize) -> i64 {
        self.state_lock()
            .get(index)
            .map(|state| state.amount)
            .unwrap_or(0)
    }

    fn resource_id(&self, index: usize) -> String {
        self.tank_scoped_resource(index)
    }

    fn accepts(&self, index: usize, resource_id: &str) -> bool {
        let Some(tank) = self.tanks.get(index) else {
            return false;
        };
        let canonical = chemical_resource_id(self.registry.as_ref(), resource_id);
        !canonical.is_empty() && self.filter_accepts(tank, &canonical)
    }

    fn insert(&self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
        if index >= self.tanks.len() || amount <= 0 {
            return 0;
        }
        let canonical = chemical_resource_id(self.registry.as_ref(), resource_id);
        if canonical.is_empty() {
            return 0;
        }
        let limit = amount.min(i64::from(i32::MAX));
        if limit <= 0 {
            return 0;
        }
        let moved = {
            let mut states = self.state_lock();
            let state = &mut states[index];
            if !state.resource_id.is_empty() && state.resource_id != canonical {
                return 0;
            }
            let current = state.amount;
            let capacity = if self.filter_accepts(&self.tanks[index], &canonical) {
                self.tanks[index].capacity
            } else {
                0
            };
            let space = saturated_i32(capacity - current);
            if space <= 0 {
                return 0;
            }
            let moved = limit.min(i64::from(space));
            if moved <= 0 {
                return 0;
            }
            if !simulate {
                state.resource_id = canonical;
                state.amount = current + moved;
            }
            moved
        };
        if !simulate {
            self.on_changed.call();
        }
        moved
    }

    fn extract(&self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
        if index >= self.tanks.len() || amount <= 0 {
            return 0;
        }
        let canonical = chemical_resource_id(self.registry.as_ref(), resource_id);
        if canonical.is_empty() {
            return 0;
        }
        let limit = amount.min(i64::from(i32::MAX));
        let moved = {
            let mut states = self.state_lock();
            let state = &mut states[index];
            // `LargeResourceStack.matches(resource)` + recurso atual nao vazio
            // (`isCurrentValidForExtraction` com `canExtract` sempre true).
            if state.resource_id.is_empty() || state.resource_id != canonical {
                return 0;
            }
            let current = state.amount;
            let moved = limit.min(i64::from(saturated_i32(current)));
            if moved <= 0 {
                return 0;
            }
            if !simulate {
                let remaining = current - moved;
                if remaining == 0 {
                    state.resource_id.clear();
                    state.amount = 0;
                } else {
                    state.amount = remaining;
                }
            }
            moved
        };
        if !simulate {
            self.on_changed.call();
        }
        moved
    }

    fn set(&self, index: usize, resource_id: &str, amount: i64) -> bool {
        if index >= self.tanks.len() {
            return false;
        }
        let (new_id, new_amount) = if amount <= 0 {
            (String::new(), 0)
        } else {
            let canonical = chemical_resource_id(self.registry.as_ref(), resource_id);
            if canonical.is_empty() {
                (String::new(), 0)
            } else {
                (canonical, amount)
            }
        };
        let changed = {
            let mut states = self.state_lock();
            let state = &mut states[index];
            if state.resource_id == new_id && state.amount == new_amount {
                false
            } else {
                state.resource_id = new_id;
                state.amount = new_amount;
                true
            }
        };
        if changed {
            self.on_changed.call();
        }
        changed
    }

    fn allows_port(
        &self,
        _index: usize,
        _query: &dyn BlockQuery,
        _symbol: char,
        _state: BlockState,
        _rotation: StructureRotation,
    ) -> bool {
        true
    }

    fn snapshot(&self, kind: &str, tanks: &[ResourceTankConfig]) -> Vec<StoredResource> {
        let states = self.state_lock();
        tanks
            .iter()
            .zip(states.iter())
            .map(|(tank, state)| {
                StoredResource::new(
                    kind,
                    tank.id.clone(),
                    state.resource_id.clone(),
                    state.amount.max(0),
                )
                .expect("chemical kind/tank validated at storage construction")
            })
            .collect()
    }

    fn restore(&self, stored: &[StoredResource], _tanks: &[ResourceTankConfig]) {
        for resource in stored {
            let Some(index) = self
                .tanks
                .iter()
                .position(|tank| tank.id == resource.tank)
            else {
                continue;
            };
            self.set(index, &resource.id, resource.amount);
        }
    }

    fn serialize(&self, output: &mut Compound) {
        let states = self.state_lock();
        for (index, state) in states.iter().enumerate() {
            if state.resource_id.is_empty() || state.amount <= 0 {
                continue;
            }
            let amount = state.amount.min(i64::from(i32::MAX)) as i32;
            if amount <= 0 {
                continue;
            }
            let entry = Tag::compound([
                ("id", Tag::String(state.resource_id.as_str().into())),
                ("amount", Tag::Int(amount)),
            ]);
            let key = format!("Tank{index}");
            output.insert(key.as_str().into(), entry);
        }
    }

    fn deserialize(&self, input: &Compound) {
        for index in 0..self.tanks.len() {
            let key = format!("Tank{index}");
            let entry = match compound_get(input, &key) {
                Some(tag) => parse_chemical_nbt_entry(self.registry.as_ref(), tag),
                None => None,
            };
            match entry {
                Some((id, amount)) => {
                    self.set(index, &id, amount);
                }
                None => {
                    self.set(index, "", 0);
                }
            }
        }
    }

    fn display_name(&self, index: usize, _hooks: &ResourceStorageHooks) -> Option<Text> {
        let id = self.tank_scoped_resource(index);
        if id.is_empty() {
            return Some(Text::default());
        }
        Some(chemical_display_name(self.registry.as_ref(), &id))
    }

    fn color(&self, index: usize, _hooks: &ResourceStorageHooks) -> Option<u32> {
        let id = self.tank_scoped_resource(index);
        if id.is_empty() {
            return Some(CHEMICAL_WHITE);
        }
        Some(chemical_color(self.registry.as_ref(), &id))
    }
}

pub fn mekanism_storage(
    config: Option<&Value>,
    on_changed: ResourceChangeCallback,
    registry: Arc<dyn ChemicalRegistry>,
) -> MultiblockResourceStorage {
    let tanks = parse_mekanism_config(config);
    let backend = Arc::new(MekanismChemicalBackend::with_tanks(
        tanks.clone(),
        on_changed.clone(),
        Arc::clone(&registry),
    ));
    MultiblockResourceStorage::with_backend(
        CHEMICAL_KIND,
        tanks,
        on_changed,
        chemical_hooks(registry),
        backend,
    )
}

pub struct MekanismIngredientCodec {
    registry: Arc<dyn ChemicalRegistry>,
}

impl ResourceIngredientCodec for MekanismIngredientCodec {
    fn decode(&self, input: &JsonObject, what: &str) -> Result<RecipeIngredient, String> {
        let id = decode_resource_id_field(input, "chemical", true, what)?;
        let amount = decode_resource_amount(input, what)?;
        if MultiblockAddons::get(CHEMICAL_KIND).is_none() {
            return Err(format!(
                "{what}: Unknown resource recipe input kind: {CHEMICAL_KIND}"
            ));
        }
        if !id.is_empty() {
            chemical_validate_resource_id(self.registry.as_ref(), &id)
                .map_err(|message| format!("{what}: {message}"))?;
        }
        Ok(RecipeIngredient::Resource(ResourceIngredient {
            kind: CHEMICAL_KIND.to_string(),
            id,
            amount,
        }))
    }

    fn encode(&self, ingredient: &RecipeIngredient) -> JsonObject {
        let mut out = JsonObject::new();
        let RecipeIngredient::Resource(resource) = ingredient else {
            return out;
        };
        out.insert(
            "chemical".to_string(),
            Value::String(resource.id.clone()),
        );
        out.insert("amount".to_string(), Value::from(resource.amount));
        out
    }
}

pub struct MekanismOutputCodec {
    registry: Arc<dyn ChemicalRegistry>,
}

impl ResourceOutputCodec for MekanismOutputCodec {
    fn decode(&self, input: &JsonObject, what: &str) -> Result<RecipeOutput, String> {
        let id = decode_resource_id_field(input, "chemical", true, what)?;
        let amount = decode_resource_amount(input, what)?;
        let tank = match input.get("tank") {
            None => String::new(),
            Some(value) => read_string(value, &format!("{what}.tank"))?
                .trim()
                .to_string(),
        };
        let chance = opt_chance(input, what)?;
        if MultiblockAddons::get(CHEMICAL_KIND).is_none() {
            return Err(format!(
                "{what}: Unknown resource recipe output kind: {CHEMICAL_KIND}"
            ));
        }
        if !id.is_empty() {
            chemical_validate_resource_id(self.registry.as_ref(), &id)
                .map_err(|message| format!("{what}: {message}"))?;
        }
        Ok(RecipeOutput::Resource(ResourceOutput {
            kind: CHEMICAL_KIND.to_string(),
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
        out.insert(
            "chemical".to_string(),
            Value::String(resource.id.clone()),
        );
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

/// `MekanismResourceType` local: codecs com campo `"chemical"` obrigatorio,
/// validacao/nome/cor sobre um [`ChemicalRegistry`] injetavel (default vazio).
pub struct MekanismResourceType {
    registry: Arc<dyn ChemicalRegistry>,
}

impl MekanismResourceType {
    pub fn new() -> Self {
        Self {
            registry: Arc::new(EmptyChemicalRegistry),
        }
    }

    pub fn with_registry(registry: Arc<dyn ChemicalRegistry>) -> Self {
        Self { registry }
    }
}

impl Default for MekanismResourceType {
    fn default() -> Self {
        Self::new()
    }
}

impl MultiblockResourceType for MekanismResourceType {
    fn id(&self) -> &str {
        CHEMICAL_KIND
    }

    fn create_storage(
        &self,
        _definition: &MultiblockDefinition,
        config: Option<&Value>,
        on_changed: ResourceChangeCallback,
    ) -> MultiblockResourceStorage {
        mekanism_storage(config, on_changed, Arc::clone(&self.registry))
    }

    fn describe_tanks(&self, config: Option<&Value>) -> Vec<ResourceTankInfo> {
        describe_mekanism_tanks(config)
    }

    fn ingredient_codec(&self) -> Arc<dyn ResourceIngredientCodec> {
        Arc::new(MekanismIngredientCodec {
            registry: Arc::clone(&self.registry),
        })
    }

    fn output_codec(&self) -> Arc<dyn ResourceOutputCodec> {
        Arc::new(MekanismOutputCodec {
            registry: Arc::clone(&self.registry),
        })
    }

    fn validate_resource_id(&self, id: &str) -> Result<String, String> {
        chemical_validate_resource_id(self.registry.as_ref(), id)
    }

    fn display_name(&self, id: &str) -> Text {
        chemical_display_name(self.registry.as_ref(), id)
    }

    fn color(&self, id: &str) -> u32 {
        chemical_color(self.registry.as_ref(), id)
    }
}

/// Tipos de recurso de addon locais registrados no registro de producao
/// (`MultiblockAddons`); em `cfg(test)` o registro usa os tipos genericos de
/// teste e estes tipos sao construidos diretamente.
pub fn builtin_resource_types() -> BTreeMap<String, Arc<dyn MultiblockResourceType>> {
    let mut map: BTreeMap<String, Arc<dyn MultiblockResourceType>> = BTreeMap::new();
    map.insert(MANA_KIND.to_string(), Arc::new(ManaResourceType::new()));
    map.insert(
        ESSENTIA_KIND.to_string(),
        Arc::new(EssentiaResourceType::new()),
    );
    map.insert(
        CHEMICAL_KIND.to_string(),
        Arc::new(MekanismResourceType::new()),
    );
    map
}

#[cfg(test)]
mod test_support {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use mod_api::prelude::ItemsHost;
    use mod_api::testing::FakeHost;

    use crate::definitions::types::{
        BlockMatcher, CapabilityPorts, MultiblockModel, MultiblockPattern, MultiblockShape,
        MultiblockSounds, MultiblockTextures, MultiblockType,
    };

    pub fn json_object(value: Value) -> JsonObject {
        match value {
            Value::Object(map) => map,
            other => panic!("expected JSON object, got {other:?}"),
        }
    }

    pub fn counter() -> (Arc<AtomicUsize>, ResourceChangeCallback) {
        let count = Arc::new(AtomicUsize::new(0));
        let sink = Arc::clone(&count);
        let callback: ResourceChangeCallback = Arc::new(move || {
            sink.fetch_add(1, Ordering::SeqCst);
        });
        (count, callback)
    }

    pub fn count(counter: &Arc<AtomicUsize>) -> usize {
        counter.load(Ordering::SeqCst)
    }

    pub fn noop_callback() -> ResourceChangeCallback {
        Arc::new(|| {})
    }

    pub fn stored(kind: &str, tank: &str, id: &str, amount: i64) -> StoredResource {
        StoredResource::new(kind, tank, id, amount).expect("valid StoredResource")
    }

    pub fn base_definition() -> MultiblockDefinition {
        MultiblockDefinition {
            id: "infinity_nexus_multiblock:addon_resources_test".to_string(),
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

    pub fn test_stack(id: &str, count: u32) -> ItemStack {
        let mut host = FakeHost::new();
        let identifier = Identifier::parse(id).expect("valid item id");
        host.registries
            .resolve_items([identifier.clone()])
            .expect("resolve fake item");
        let key = host.item_key(&identifier).expect("fake item key");
        ItemStack::new(key, count).expect("nonzero stack")
    }

    pub fn block_state() -> BlockState {
        use horizon_mod_runtime::block_definitions::BlockDefinition;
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

    pub struct TestBlockQuery {
        pub tag: bool,
    }

    impl BlockQuery for TestBlockQuery {
        fn block_state(&self, _pos: [i32; 3]) -> Option<BlockState> {
            Some(block_state())
        }

        fn block_state_id(&self, _name: &str) -> Option<BlockState> {
            Some(block_state())
        }

        fn block_state_default(&self, _block: mod_api::BlockKey) -> Option<BlockState> {
            Some(block_state())
        }

        fn block_in_tag(&self, _block: mod_api::BlockKey, _tag: &str) -> Option<bool> {
            Some(self.tag)
        }

        fn block_name(&self, _block: mod_api::BlockKey) -> Option<String> {
            Some("minecraft:stone".to_string())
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
            _state: BlockState,
            _pos: [i32; 3],
            _rotation: StructureRotation,
        ) -> Option<BlockState> {
            None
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

    pub fn port_symbol(port: Option<&PortSelector>) -> Option<char> {
        port.and_then(PortSelector::symbol)
    }

    pub fn port_tag(port: Option<&PortSelector>) -> Option<String> {
        port.and_then(PortSelector::matcher)
            .and_then(BlockMatcher::tag_id)
            .map(str::to_string)
    }
}

#[cfg(test)]
mod helper_tests {
    use super::*;
    use mod_api::serde_json::json;

    #[test]
    fn gson_and_nbt_number_helpers_match_java_semantics() {
        assert_eq!(f64_trunc_low_bits(f64::NAN), 0);
        assert_eq!(f64_trunc_low_bits(f64::INFINITY), 0);
        assert_eq!(f64_trunc_low_bits(-2.9), (-2i64) as u64);
        assert_eq!(f64_trunc_low_bits(0.9), 0);
        assert_eq!(gson_number_as_i64(&Number::from(42)), Some(42));
        assert_eq!(
            gson_number_as_i64(&Number::from_f64(2.9).expect("finite")),
            Some(2)
        );
        assert_eq!(
            gson_number_as_i32(&Number::from_f64(4_294_967_297.0).expect("finite")),
            Some(1)
        );
        assert_eq!(
            gson_get_as_i64(&Value::String(" 7".into())),
            None
        );
        assert_eq!(gson_get_as_i64(&Value::String("7".into())), Some(7));
        assert_eq!(gson_get_as_i64(&Value::Bool(true)), None);
        assert_eq!(gson_get_as_i64(&Value::Null), None);
        assert_eq!(gson_get_as_i32(&Value::String("7".into())), Some(7));
        assert_eq!(gson_primitive_string(&Value::from(7)), Some("7".to_string()));
        assert_eq!(
            gson_primitive_string(&Value::Bool(false)),
            Some("false".to_string())
        );
        assert_eq!(gson_primitive_string(&Value::Null), None);
        assert_eq!(gson_primitive_string(&json!({})), None);

        assert_eq!(nbt_number_i32(&Tag::Byte(-2)), Some(-2));
        assert_eq!(nbt_number_i32(&Tag::Short(300)), Some(300));
        assert_eq!(nbt_number_i32(&Tag::Int(42)), Some(42));
        assert_eq!(nbt_number_i32(&Tag::Long(0x1_0000_0001)), Some(1));
        assert_eq!(nbt_number_i32(&Tag::Float(1.9f32.to_bits())), Some(1));
        assert_eq!(nbt_number_i32(&Tag::Double((-1.1f64).to_bits())), Some(-2));
        assert_eq!(
            nbt_number_i32(&Tag::Float(f32::INFINITY.to_bits())),
            Some(i32::MAX)
        );
        assert_eq!(nbt_number_i32(&Tag::String("1".into())), None);
        assert_eq!(nbt_number_i64(&Tag::Long(i64::MIN)), Some(i64::MIN));
        assert_eq!(nbt_number_i64(&Tag::Int(-5)), Some(-5));
        assert_eq!(nbt_number_i64(&Tag::Double(2.9f64.to_bits())), Some(2));
        assert_eq!(
            nbt_number_i64(&Tag::Float(f32::INFINITY.to_bits())),
            Some(i64::MAX)
        );
        assert_eq!(nbt_number_i64(&Tag::Compound(Compound::new())), None);
    }
}

#[cfg(test)]
mod mana_tests {
    use super::test_support::*;
    use super::*;
    use std::sync::Mutex;

    use mod_api::serde_json::json;

    struct TestManaBridge {
        state: Mutex<Option<ManaItemState>>,
        calls: Mutex<Vec<i32>>,
    }

    impl TestManaBridge {
        fn new(state: Option<ManaItemState>) -> Self {
            Self {
                state: Mutex::new(state),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn state(&self) -> Option<ManaItemState> {
            *self.state.lock().unwrap()
        }

        fn calls(&self) -> Vec<i32> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl ManaItemBridge for TestManaBridge {
        fn state(&self, _stack: &ItemStack) -> Option<ManaItemState> {
            *self.state.lock().unwrap()
        }

        fn add_mana(&self, stack: &mut ItemStack, delta: i32) {
            self.calls.lock().unwrap().push(delta);
            if let Some(state) = self.state.lock().unwrap().as_mut() {
                state.mana = state.mana.wrapping_add(delta);
            }
            stack.set_damage(7);
        }
    }

    #[test]
    fn mana_config_parses_capacity_limits_and_port_like_java() {
        assert_eq!(parse_mana_capacity(None), MANA_DEFAULT_CAPACITY);
        assert_eq!(
            parse_mana_capacity(Some(&json!([{"capacity": 5}]))),
            MANA_DEFAULT_CAPACITY
        );
        assert_eq!(
            parse_mana_capacity(Some(&Value::Null)),
            MANA_DEFAULT_CAPACITY
        );
        assert_eq!(parse_mana_capacity(Some(&json!({}))), MANA_DEFAULT_CAPACITY);
        assert_eq!(
            parse_mana_capacity(Some(&json!({"capacity": 1234}))),
            1234
        );
        assert_eq!(
            parse_mana_capacity(Some(&json!({"capacity": "250"}))),
            250
        );
        assert_eq!(parse_mana_capacity(Some(&json!({"capacity": 10.9}))), 10);
        assert_eq!(parse_mana_capacity(Some(&json!({"capacity": 0}))), 1);
        assert_eq!(parse_mana_capacity(Some(&json!({"capacity": -50}))), 1);
        assert_eq!(
            parse_mana_capacity(Some(&json!({"capacity": 5_000_000_000_i64}))),
            i64::from(i32::MAX)
        );
        assert_eq!(
            parse_mana_capacity(Some(&json!({"capacity": "bad"}))),
            MANA_DEFAULT_CAPACITY
        );
        assert_eq!(
            parse_mana_capacity(Some(&json!({"capacity": true}))),
            MANA_DEFAULT_CAPACITY
        );
        assert_eq!(
            parse_mana_capacity(Some(&json!({"capacity": null}))),
            MANA_DEFAULT_CAPACITY
        );
        // `capacity` no objeto tem prioridade sobre `tanks`.
        assert_eq!(
            parse_mana_capacity(Some(
                &json!({"capacity": 100, "tanks": [{"capacity": 999}]})
            )),
            100
        );
        // Sem `capacity`, usa o primeiro objeto de `tanks`.
        assert_eq!(
            parse_mana_capacity(Some(
                &json!({"tanks": [{"capacity": 42}, {"capacity": 99}]})
            )),
            42
        );
        assert_eq!(
            parse_mana_capacity(Some(&json!({"tanks": []}))),
            MANA_DEFAULT_CAPACITY
        );
        assert_eq!(
            parse_mana_capacity(Some(&json!({"tanks": [7]}))),
            MANA_DEFAULT_CAPACITY
        );
        // `tanks` nao-array cai no objeto externo.
        assert_eq!(
            parse_mana_capacity(Some(&json!({"tanks": "bad", "capacity": 77}))),
            77
        );

        let config = json!({
            "capacity": 100,
            "max_receive": -5,
            "max_extract": "7",
            "port": "n"
        });
        let tank = mana_tank_config(Some(&config));
        assert_eq!(tank.id, MANA_TANK_ID);
        assert_eq!(tank.capacity, 100);
        assert_eq!(tank.max_receive, 0);
        assert_eq!(tank.max_extract, 7);
        assert!(tank.filter.is_empty());
        assert_eq!(port_symbol(tank.port.as_ref()), Some('n'));
        assert_eq!(
            describe_mana_tanks(Some(&config)),
            vec![ResourceTankInfo::new("mana", 100)]
        );

        let default_tank = mana_tank_config(None);
        assert_eq!(default_tank.capacity, MANA_DEFAULT_CAPACITY);
        assert_eq!(default_tank.max_receive, MANA_DEFAULT_CAPACITY);
        assert_eq!(default_tank.max_extract, MANA_DEFAULT_CAPACITY);
        assert!(default_tank.port.is_none());

        // Limite null/ausente usa fallback; bool/string invalida vira 0
        // (defensivo), string valida nao aceita espacos.
        let tank = mana_tank_config(Some(
            &json!({"capacity": 50, "max_receive": null, "max_extract": " 7"}),
        ));
        assert_eq!(tank.max_receive, 50);
        assert_eq!(tank.max_extract, 0);
        let tank = mana_tank_config(Some(
            &json!({"capacity": 50, "max_receive": true, "max_extract": null}),
        ));
        assert_eq!(tank.max_receive, 0);
        assert_eq!(tank.max_extract, 50);

        assert_eq!(
            port_tag(
                mana_tank_config(Some(&json!({"port": "#logs"})))
                    .port
                    .as_ref()
            ),
            Some("minecraft:logs".to_string())
        );
        assert_eq!(
            port_symbol(mana_tank_config(Some(&json!({"port": 7}))).port.as_ref()),
            Some('7')
        );
        assert!(mana_tank_config(Some(&json!({"port": true}))).port.is_none());
        assert!(mana_tank_config(Some(&json!({"port": null}))).port.is_none());
        assert!(mana_tank_config(Some(&json!({"port": {"x": 1}}))).port.is_none());
        assert!(mana_tank_config(Some(&json!({"port": "  "}))).port.is_none());
        let nested = mana_tank_config(Some(
            &json!({"tanks": [{"capacity": 10, "port": "s"}]}),
        ));
        assert_eq!(port_symbol(nested.port.as_ref()), Some('s'));
    }

    #[test]
    fn mana_names_ids_and_hooks_match_java() {
        assert_eq!(mana_validate_resource_id("  "), Ok("mana".to_string()));
        assert_eq!(mana_validate_resource_id("mana"), Ok("mana".to_string()));
        assert_eq!(
            mana_validate_resource_id("mana "),
            Err("Unknown mana resource id: mana ".to_string())
        );
        assert_eq!(
            mana_validate_resource_id("botania:mana"),
            Err("Unknown mana resource id: botania:mana".to_string())
        );

        let name = mana_display_name();
        assert_eq!(
            name,
            Text::translate_with_fallback(
                "resource.infinity_nexus_multiblock_botania_addon.mana",
                "Mana",
                Vec::new()
            )
        );
        assert_eq!(name.plain(), "Mana");

        let hooks = mana_hooks();
        let resolver = hooks.resource_resolver.as_ref().expect("resolver");
        assert_eq!(resolver("  ").as_deref(), Some("mana"));
        assert_eq!(resolver("mana").as_deref(), Some("mana"));
        assert_eq!(resolver("x"), None);
        assert_eq!(
            (hooks.display_name.as_ref().expect("display"))("anything"),
            name
        );
        assert_eq!(
            (hooks.color.as_ref().expect("color"))("anything"),
            MANA_COLOR
        );

        let type_ = ManaResourceType::new();
        assert_eq!(type_.id(), MANA_KIND);
        assert_eq!(
            type_.describe_tanks(Some(&json!({"capacity": 10}))),
            vec![ResourceTankInfo::new(MANA_TANK_ID, 10)]
        );
        assert_eq!(
            type_.validate_resource_id(""),
            Ok(MANA_RESOURCE_ID.to_string())
        );
        assert_eq!(type_.display_name("x"), name);
        assert_eq!(type_.color("x"), MANA_COLOR);

        let type_hooks =
            crate::addons::hooks_for_resource_type(Arc::new(ManaResourceType::new()));
        let resolver = type_hooks.resource_resolver.as_ref().expect("resolver");
        assert_eq!(resolver("").as_deref(), Some("mana"));
        assert_eq!(resolver("x"), None);
        assert_eq!(
            (type_hooks.color.as_ref().expect("color"))("x"),
            MANA_COLOR
        );
        assert_eq!(
            (type_hooks.display_name.as_ref().expect("display"))("x"),
            name
        );
    }

    #[test]
    fn mana_storage_set_insert_extract_snapshot_restore_nbt_and_callbacks() {
        let (counter, callback) = counter();
        let storage = mana_storage(
            Some(&json!({"capacity": 100})),
            callback,
            Arc::new(NoManaItemBridge),
        );
        assert_eq!(storage.kind(), MANA_KIND);
        assert_eq!(storage.size(), 1);
        assert_eq!(storage.tank_id(0), MANA_TANK_ID);
        assert_eq!(storage.capacity(0), 100);
        assert_eq!(storage.max_receive(0), 100);
        assert_eq!(storage.max_extract(0), 100);
        assert_eq!(storage.index_of(MANA_TANK_ID), 0);
        assert_eq!(storage.index_of("x"), -1);
        assert_eq!(storage.amount(0), 0);
        assert_eq!(storage.resource_id(0), MANA_RESOURCE_ID);
        assert_eq!(storage.space(0, "whatever"), 100);
        assert!(!storage.per_resource_space());
        assert!(!storage.requires_space_to_start());
        assert!(storage.accepts(0, ""));
        assert!(storage.accepts(0, MANA_RESOURCE_ID));
        assert!(!storage.accepts(0, "other"));
        assert!(!storage.accepts(1, MANA_RESOURCE_ID));

        assert_eq!(storage.insert(0, MANA_RESOURCE_ID, 30, true), 30);
        assert_eq!(storage.amount(0), 0);
        assert_eq!(count(&counter), 0);
        assert_eq!(storage.insert(0, "", 30, false), 30);
        assert_eq!(storage.amount(0), 30);
        assert_eq!(count(&counter), 1);
        assert_eq!(storage.insert(0, "other", 10, false), 0);
        assert_eq!(storage.insert(0, MANA_RESOURCE_ID, 0, false), 0);
        assert_eq!(storage.insert(0, MANA_RESOURCE_ID, -5, false), 0);
        assert_eq!(storage.insert(0, MANA_RESOURCE_ID, 500, false), 70);
        assert_eq!(storage.amount(0), 100);
        assert_eq!(count(&counter), 2);

        assert_eq!(storage.extract(0, MANA_RESOURCE_ID, 20, true), 20);
        assert_eq!(storage.amount(0), 100);
        assert_eq!(count(&counter), 2);
        assert_eq!(storage.extract(0, "other", 20, false), 0);
        assert_eq!(storage.extract(0, "", 20, false), 20);
        assert_eq!(storage.amount(0), 80);
        assert_eq!(count(&counter), 3);
        assert_eq!(storage.extract(0, MANA_RESOURCE_ID, 0, false), 0);
        assert_eq!(storage.extract(0, MANA_RESOURCE_ID, -1, false), 0);
        assert_eq!(storage.extract(1, MANA_RESOURCE_ID, 5, false), 0);

        assert!(!storage.set(1, MANA_RESOURCE_ID, 5));
        assert!(storage.set(0, "anything", 150));
        assert_eq!(storage.amount(0), 100);
        assert_eq!(count(&counter), 4);
        assert!(!storage.set(0, MANA_RESOURCE_ID, 100));
        assert!(storage.set(0, MANA_RESOURCE_ID, -10));
        assert_eq!(storage.amount(0), 0);
        assert_eq!(count(&counter), 5);
        assert!(storage.set(0, "", 50));
        assert_eq!(count(&counter), 6);

        let snap = storage.snapshot();
        assert_eq!(snap, vec![stored("mana", "mana", "mana", 50)]);
        storage.restore(&[
            stored("mana", "other", "x", 99),
            stored("mana", "mana", "ignored", 55),
            stored("mana", "mana", "mana", 9),
        ]);
        assert_eq!(storage.amount(0), 55);
        storage.restore(&[stored("mana", "mana", "x", 500)]);
        assert_eq!(storage.amount(0), 100);
        assert!(storage.set(0, "", 0));

        let mut out = Compound::new();
        storage.serialize(&mut out);
        assert_eq!(compound_get(&out, "Mana"), Some(&Tag::Long(0)));
        assert!(storage.set(0, "", 42));
        out.clear();
        storage.serialize(&mut out);
        assert_eq!(compound_get(&out, "Mana"), Some(&Tag::Long(42)));

        let cases: Vec<(Tag, i64)> = vec![
            (Tag::Byte(7), 7),
            (Tag::Short(8), 8),
            (Tag::Int(9), 9),
            (Tag::Long(10), 10),
            (Tag::Float(1.9f32.to_bits()), 1),
            (Tag::Double(2.9f64.to_bits()), 2),
            (Tag::Float(500.0f32.to_bits()), 100),
            (Tag::Double((-3.0f64).to_bits()), 0),
            (Tag::Long(-5), 0),
            (Tag::Int(i32::MAX), 100),
        ];
        for (tag, expected) in cases {
            let mut input = Compound::new();
            input.insert("Mana".into(), tag);
            storage.deserialize(&input);
            assert_eq!(storage.amount(0), expected);
        }
        assert!(storage.set(0, "", 42));
        let mut input = Compound::new();
        storage.deserialize(&input);
        assert_eq!(storage.amount(0), 0);
        assert!(storage.set(0, "", 42));
        input.insert("Mana".into(), Tag::String("not".into()));
        storage.deserialize(&input);
        assert_eq!(storage.amount(0), 0);
        let before = count(&counter);
        storage.deserialize(&input);
        assert_eq!(count(&counter), before);

        assert_eq!(storage.snapshot(), vec![stored("mana", "mana", "", 0)]);
        assert_eq!(storage.display_name(0), mana_display_name());
        assert_eq!(storage.display_name(5), mana_display_name());
        assert_eq!(storage.color(0), MANA_COLOR);
        assert_eq!(storage.color(5), MANA_COLOR);
    }

    #[test]
    fn mana_backend_config_and_unchanged_set_do_not_notify() {
        let (counter, callback) = counter();
        let backend = ManaStorageBackend::new(
            Some(&json!({
                "capacity": 20,
                "max_receive": 5,
                "max_extract": 4,
                "port": "n"
            })),
            callback,
            Arc::new(NoManaItemBridge),
        );
        assert_eq!(backend.capacity(), 20);
        assert_eq!(backend.max_receive(), 5);
        assert_eq!(backend.max_extract(), 4);
        assert_eq!(port_symbol(backend.port()), Some('n'));
        assert_eq!(backend.current_amount(), 0);
        assert!(!backend.set_amount(1, 10));
        assert!(backend.set_amount(0, 5));
        assert_eq!(backend.current_amount(), 5);
        assert_eq!(count(&counter), 1);
        assert!(!backend.set_amount(0, 5));
        assert_eq!(count(&counter), 1);
        assert!(backend.set_amount(0, 50));
        assert_eq!(backend.current_amount(), 20);
        assert_eq!(count(&counter), 2);
        assert!(!backend.set(0, "x", 20));
        assert_eq!(count(&counter), 2);
        assert_eq!(backend.amount(0), 20);
        assert_eq!(backend.resource_id(7), MANA_RESOURCE_ID);
    }

    #[test]
    fn mana_drain_and_fill_container_follow_java_bridge_and_clamps() {
        let stack = test_stack("minecraft:diamond", 1);
        let bridge = Arc::new(TestManaBridge::new(Some(ManaItemState {
            mana: 50,
            max_mana: 100,
        })));
        let (_, callback) = counter();
        let storage = mana_storage(
            Some(&json!({"capacity": 100})),
            callback,
            bridge.clone(),
        );

        // Tanque vazio: fill_container devolve a pilha original sem consultar a ponte.
        let out = storage.fill_container(0, stack.clone());
        assert_eq!(out, stack);
        assert!(bridge.calls().is_empty());

        // Indice != 0 nao drena.
        let out = storage.drain_container(1, stack.clone());
        assert_eq!(out, stack);
        assert!(bridge.calls().is_empty());

        // Drain: copia primeiro; ponte altera a copia; original intacto.
        let out = storage.drain_container(0, stack.clone());
        assert_eq!(out.damage(), 7);
        assert_eq!(stack.damage(), 0);
        assert_eq!(storage.amount(0), 50);
        assert_eq!(bridge.state().map(|state| state.mana), Some(0));
        assert_eq!(bridge.calls(), vec![-50]);
        // Sem mana na ponte: devolve original e nao chama addMana.
        let out = storage.drain_container(0, stack.clone());
        assert_eq!(out, stack);
        assert_eq!(bridge.calls().len(), 1);

        // Fill: move ate o espaco do item; tanque perde o movido.
        let out = storage.fill_container(0, stack.clone());
        assert_eq!(out.damage(), 7);
        assert_eq!(stack.damage(), 0);
        assert_eq!(storage.amount(0), 0);
        assert_eq!(bridge.state().map(|state| state.mana), Some(50));
        assert_eq!(bridge.calls(), vec![-50, 50]);

        // Tanque vazio de novo: fill devolve original.
        let out = storage.fill_container(0, stack.clone());
        assert_eq!(out, stack);
        assert_eq!(bridge.calls().len(), 2);

        // Item cheio: espaco 0, nada move.
        assert!(storage.set(0, "mana", 20));
        *bridge.state.lock().unwrap() = Some(ManaItemState {
            mana: 100,
            max_mana: 100,
        });
        let out = storage.fill_container(0, stack.clone());
        assert_eq!(out, stack);
        assert_eq!(storage.amount(0), 20);
        assert_eq!(bridge.calls().len(), 2);

        // Tanque cheio: drain sem espaco.
        assert!(storage.set(0, "mana", 100));
        *bridge.state.lock().unwrap() = Some(ManaItemState {
            mana: 50,
            max_mana: 100,
        });
        let out = storage.drain_container(0, stack.clone());
        assert_eq!(out, stack);
        assert_eq!(storage.amount(0), 100);
        assert_eq!(bridge.calls().len(), 2);

        // `maxMana - mana` em int: overflow faz wrap e sobe para i32::MAX.
        assert!(storage.set(0, "mana", 30));
        *bridge.state.lock().unwrap() = Some(ManaItemState {
            mana: 1,
            max_mana: i32::MIN,
        });
        let out = storage.fill_container(0, stack.clone());
        assert_eq!(out.damage(), 7);
        assert_eq!(storage.amount(0), 0);
        assert_eq!(bridge.state().map(|state| state.mana), Some(31));

        // Sem capability (ponte default): drain/fill devolvem a pilha original.
        let (_, callback) = counter();
        let storage = mana_storage(None, callback, Arc::new(NoManaItemBridge));
        assert!(storage.set(0, "mana", 50));
        assert_eq!(storage.drain_container(0, stack.clone()), stack);
        assert_eq!(storage.fill_container(0, stack.clone()), stack);
    }

    #[test]
    fn mana_allows_port_honors_selector_and_defaults_to_any() {
        let state = block_state();
        let query = TestBlockQuery { tag: true };
        let storage = mana_storage(
            Some(&json!({"port": "n"})),
            noop_callback(),
            Arc::new(NoManaItemBridge),
        );
        assert!(storage.allows_port(0, &query, 'n', state, StructureRotation::None));
        assert!(!storage.allows_port(0, &query, 'x', state, StructureRotation::None));

        let storage = mana_storage(
            Some(&json!({"port": "#logs"})),
            noop_callback(),
            Arc::new(NoManaItemBridge),
        );
        assert!(storage.allows_port(
            0,
            &TestBlockQuery { tag: true },
            'n',
            state,
            StructureRotation::None
        ));
        assert!(!storage.allows_port(
            0,
            &TestBlockQuery { tag: false },
            'n',
            state,
            StructureRotation::None
        ));

        let storage = mana_storage(None, noop_callback(), Arc::new(NoManaItemBridge));
        assert!(storage.allows_port(0, &query, 'x', state, StructureRotation::None));
        assert!(storage.allows_port(5, &query, 'x', state, StructureRotation::None));
    }

    #[test]
    fn mana_codecs_xmap_id_validate_and_encode_fields() {
        let input = ManaIngredientCodec;
        let decoded = input
            .decode(&json_object(json!({"amount": 5})), "test")
            .expect("empty id becomes mana");
        assert_eq!(
            decoded,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: MANA_KIND.into(),
                id: MANA_RESOURCE_ID.into(),
                amount: 5,
            })
        );
        let encoded = input.encode(&decoded);
        // O decode troca id vazio por "mana"; o encode e' identidade e escreve
        // o id ja' normalizado (como o xmap Java).
        assert_eq!(encoded.len(), 2);
        assert_eq!(encoded.get("id"), Some(&Value::String("mana".into())));
        assert_eq!(encoded.get("amount"), Some(&Value::from(5)));

        let explicit = input
            .decode(
                &json_object(json!({"id": "mana", "amount": 2})),
                "test",
            )
            .expect("explicit mana id");
        assert_eq!(
            explicit,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: MANA_KIND.into(),
                id: MANA_RESOURCE_ID.into(),
                amount: 2,
            })
        );
        assert_eq!(
            input.encode(&explicit).get("id"),
            Some(&Value::String(MANA_RESOURCE_ID.into()))
        );

        // Id so com espacos passa no validador mas nao e' trocado pelo xmap
        // (o xmap so troca id vazio, como o Java).
        let blank = input
            .decode(&json_object(json!({"id": "  ", "amount": 1})), "test")
            .expect("blank validates as mana");
        assert_eq!(
            blank,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: MANA_KIND.into(),
                id: "  ".into(),
                amount: 1,
            })
        );

        assert_eq!(
            input
                .decode(
                    &json_object(json!({"id": "botania:mana", "amount": 2})),
                    "test"
                )
                .unwrap_err(),
            "test: Unknown mana resource id: botania:mana"
        );
        assert_eq!(
            input
                .decode(&json_object(json!({"id": "mana"})), "test")
                .unwrap_err(),
            "test: missing field 'amount'"
        );
        let err = input
            .decode(&json_object(json!({"amount": 0})), "test")
            .unwrap_err();
        assert!(err.contains("test.amount"), "{err}");
        assert_eq!(
            input
                .decode(&json_object(json!({"id": 5, "amount": 1})), "test")
                .unwrap_err(),
            "test.id: expected string"
        );

        let output = ManaOutputCodec;
        let default_output = output
            .decode(&json_object(json!({"amount": 4})), "test")
            .expect("mana output");
        assert_eq!(
            default_output,
            RecipeOutput::Resource(ResourceOutput {
                kind: MANA_KIND.into(),
                id: MANA_RESOURCE_ID.into(),
                amount: 4,
                tank: String::new(),
                chance: 1.0,
            })
        );
        let encoded = output.encode(&default_output);
        // O decode troca id vazio por "mana"; o encode e' identidade e escreve
        // o id ja' normalizado (como o xmap Java).
        assert_eq!(encoded.len(), 2);
        assert_eq!(encoded.get("id"), Some(&Value::String("mana".into())));
        assert_eq!(encoded.get("amount"), Some(&Value::from(4)));

        let full = output
            .decode(
                &json_object(json!({
                    "amount": 4,
                    "tank": "  main  ",
                    "chance": 0.25
                })),
                "test",
            )
            .expect("full mana output");
        assert_eq!(
            full,
            RecipeOutput::Resource(ResourceOutput {
                kind: MANA_KIND.into(),
                id: MANA_RESOURCE_ID.into(),
                amount: 4,
                tank: "main".into(),
                chance: 0.25,
            })
        );
        let encoded = output.encode(&full);
        assert_eq!(encoded.get("tank"), Some(&Value::String("main".into())));
        assert_eq!(
            encoded.get("chance").and_then(Value::as_f64),
            Some(0.25)
        );
        assert_eq!(
            output
                .decode(&json_object(json!({"amount": 4, "tank": 5})), "test")
                .unwrap_err(),
            "test.tank: expected string"
        );
        assert_eq!(
            output
                .decode(
                    &json_object(json!({"amount": 4, "chance": 2.0})),
                    "test"
                )
                .unwrap_err(),
            "test.chance: chance must be between 0 and 1"
        );
        assert_eq!(
            output
                .decode(
                    &json_object(json!({"id": "bad:mana", "amount": 4})),
                    "test"
                )
                .unwrap_err(),
            "test: Unknown mana resource id: bad:mana"
        );
        assert!(input.encode(&RecipeIngredient::Energy(1)).is_empty());
        assert!(output
            .encode(&RecipeOutput::Energy(crate::recipes::EnergyOutput {
                amount: 1,
                chance: 1.0,
            }))
            .is_empty());
    }

    #[test]
    fn mana_resource_type_create_storage_uses_bridge_and_codecs() {
        let bridge = Arc::new(TestManaBridge::new(Some(ManaItemState {
            mana: 10,
            max_mana: 20,
        })));
        let type_ = ManaResourceType::with_bridge(bridge.clone());
        let storage = type_.create_storage(
            &base_definition(),
            Some(&json!({"capacity": 30})),
            noop_callback(),
        );
        assert_eq!(storage.size(), 1);
        assert_eq!(storage.capacity(0), 30);
        let stack = test_stack("minecraft:diamond", 1);
        let out = storage.drain_container(0, stack.clone());
        assert_eq!(out.damage(), 7);
        assert_eq!(storage.amount(0), 10);
        assert_eq!(bridge.calls(), vec![-10]);

        let input = type_.ingredient_codec();
        let decoded = input
            .decode(&json_object(json!({"amount": 1})), "test")
            .expect("mana input");
        assert_eq!(
            decoded,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: MANA_KIND.into(),
                id: MANA_RESOURCE_ID.into(),
                amount: 1,
            })
        );
        let output = type_.output_codec();
        let decoded = output
            .decode(&json_object(json!({"amount": 1})), "test")
            .expect("mana output");
        assert_eq!(
            decoded,
            RecipeOutput::Resource(ResourceOutput {
                kind: MANA_KIND.into(),
                id: MANA_RESOURCE_ID.into(),
                amount: 1,
                tank: String::new(),
                chance: 1.0,
            })
        );
    }
}

#[cfg(test)]
mod essentia_tests {
    use super::test_support::*;
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    use mod_api::serde_json::json;

    struct ScriptedEssentiaBackend {
        aspects: Mutex<Vec<EssentiaAspectAmount>>,
        server_side: AtomicBool,
        color: u32,
        acquired: Mutex<BTreeMap<String, i32>>,
        restore_calls: Mutex<Vec<BTreeMap<String, i32>>>,
        insert_moved: Mutex<i64>,
        extract_moved: Mutex<i64>,
    }

    impl ScriptedEssentiaBackend {
        fn new(server_side: bool, aspects: &[(&str, i32)]) -> Self {
            let backend = Self {
                aspects: Mutex::new(Vec::new()),
                server_side: AtomicBool::new(server_side),
                color: 0x0012_3456,
                acquired: Mutex::new(BTreeMap::new()),
                restore_calls: Mutex::new(Vec::new()),
                insert_moved: Mutex::new(0),
                extract_moved: Mutex::new(0),
            };
            backend.set_aspects(aspects);
            backend
        }

        fn set_aspects(&self, aspects: &[(&str, i32)]) {
            *self.aspects.lock().unwrap() = aspects
                .iter()
                .map(|(id, amount)| EssentiaAspectAmount {
                    id: (*id).to_string(),
                    amount: *amount,
                })
                .collect();
        }

        fn set_server_side(&self, value: bool) {
            self.server_side.store(value, Ordering::SeqCst);
        }

        fn set_acquired(&self, acquired: BTreeMap<String, i32>) {
            *self.acquired.lock().unwrap() = acquired;
        }

        fn set_moved(&self, insert: i64, extract: i64) {
            *self.insert_moved.lock().unwrap() = insert;
            *self.extract_moved.lock().unwrap() = extract;
        }

        fn restore_calls(&self) -> Vec<BTreeMap<String, i32>> {
            self.restore_calls.lock().unwrap().clone()
        }
    }

    impl EssentiaBackend for ScriptedEssentiaBackend {
        fn server_side(&self) -> bool {
            self.server_side.load(Ordering::SeqCst)
        }

        fn snapshot(&self) -> Vec<EssentiaAspectAmount> {
            self.aspects.lock().unwrap().clone()
        }

        fn extract(&self, _id: &str, _amount: i64, _simulate: bool) -> i64 {
            *self.extract_moved.lock().unwrap()
        }

        fn insert(&self, _id: &str, _amount: i64, _simulate: bool) -> i64 {
            *self.insert_moved.lock().unwrap()
        }

        fn color(&self, _id: &str) -> u32 {
            self.color
        }

        fn acquired(&self) -> BTreeMap<String, i32> {
            self.acquired.lock().unwrap().clone()
        }

        fn restore_acquired(&self, acquired: BTreeMap<String, i32>) {
            self.restore_calls.lock().unwrap().push(acquired.clone());
            *self.acquired.lock().unwrap() = acquired;
        }
    }

    #[test]
    fn essentia_backend_defaults_noop_and_memory_match_java() {
        let noop = NoopEssentiaBackend;
        assert!(!noop.server_side());
        assert!(noop.snapshot().is_empty());
        assert_eq!(noop.extract("x", 10, false), 0);
        assert_eq!(noop.insert("x", 10, false), 0);
        assert_eq!(noop.color("x"), 0xFFFF_FFFF);
        assert!(noop.acquired().is_empty());
        noop.restore_acquired(BTreeMap::from([("a".to_string(), 1)]));
        assert!(noop.acquired().is_empty());
        assert_eq!(noop.amount("a"), 0);
        assert_eq!(noop.total(), 0);
        assert_eq!(noop.dominant(), "");
        assert_eq!(noop.space("a"), 0);
        noop.invalidate();

        let scripted = ScriptedEssentiaBackend::new(true, &[("a", 5), ("b", 5), ("a", 3)]);
        assert_eq!(scripted.amount("a"), 8);
        assert_eq!(scripted.amount("missing"), 0);
        assert_eq!(scripted.total(), 13);
        // Empate mantem o primeiro aspecto.
        assert_eq!(scripted.dominant(), "a");
        assert_eq!(scripted.space("a"), 0);
        scripted.set_aspects(&[("b", 5), ("a", 5)]);
        assert_eq!(scripted.dominant(), "b");
        scripted.set_aspects(&[]);
        assert_eq!(scripted.total(), 0);
        assert_eq!(scripted.dominant(), "");

        let memory = MemoryEssentiaBackend::new(true)
            .with_color(0x1122_3344)
            .with_space_limit(30);
        memory.set_contents(&[("ignis", 10), ("aqua", 5), ("", 7), ("zero", 0)]);
        assert!(memory.server_side());
        assert_eq!(
            memory.snapshot(),
            vec![
                EssentiaAspectAmount::new("aqua", 5).unwrap(),
                EssentiaAspectAmount::new("ignis", 10).unwrap(),
            ]
        );
        assert_eq!(memory.content("ignis"), 10);
        assert_eq!(memory.content("missing"), 0);
        assert_eq!(memory.amount("ignis"), 10);
        assert_eq!(memory.total(), 15);
        assert_eq!(memory.dominant(), "ignis");
        assert_eq!(memory.space("ignis"), 20);
        assert_eq!(memory.space("new"), 30);
        assert_eq!(memory.color("x"), 0x1122_3344);
        assert_eq!(memory.insert("ignis", 0, false), 0);
        assert_eq!(memory.insert("ignis", -5, false), 0);
        assert_eq!(memory.insert("  ", 5, false), 0);
        assert_eq!(memory.insert("ignis", 50, true), 20);
        assert_eq!(memory.content("ignis"), 10);
        assert_eq!(memory.insert("ignis", 50, false), 20);
        assert_eq!(memory.content("ignis"), 30);
        assert_eq!(memory.insert("ignis", 1, false), 0);
        assert_eq!(memory.extract("aqua", 0, false), 0);
        assert_eq!(memory.extract("aqua", -1, false), 0);
        assert_eq!(memory.extract("aqua", 3, true), 3);
        assert_eq!(memory.content("aqua"), 5);
        assert_eq!(memory.extract("aqua", 3, false), 3);
        assert_eq!(memory.content("aqua"), 2);
        assert_eq!(memory.extract("aqua", 10, false), 2);
        assert_eq!(memory.content("aqua"), 0);
        assert!(!memory.snapshot().iter().any(|aspect| aspect.id == "aqua"));
        assert_eq!(memory.extract("missing", 10, false), 0);

        memory.restore_acquired(BTreeMap::from([
            ("ignis".to_string(), 4),
            (String::new(), 9),
            ("neg".to_string(), -1),
        ]));
        assert_eq!(
            memory.acquired(),
            BTreeMap::from([("ignis".to_string(), 4)])
        );
        memory.restore_acquired(BTreeMap::new());
        assert!(memory.acquired().is_empty());

        let unlimited = MemoryEssentiaBackend::new(false);
        assert!(!unlimited.server_side());
        assert_eq!(unlimited.space("ignis"), i64::from(i32::MAX));
        unlimited.set_contents(&[("ignis", 10)]);
        assert_eq!(unlimited.space("ignis"), i64::from(i32::MAX) - 10);
    }

    #[test]
    fn essentia_range_and_tank_config_match_java() {
        assert_eq!(essentia_range(None), ESSENTIA_DEFAULT_RANGE);
        assert_eq!(essentia_range(Some(&Value::Null)), 12);
        assert_eq!(essentia_range(Some(&json!([]))), 12);
        assert_eq!(essentia_range(Some(&json!("x"))), 12);
        assert_eq!(essentia_range(Some(&json!({}))), 12);
        assert_eq!(essentia_range(Some(&json!({"range": null}))), 12);
        assert_eq!(essentia_range(Some(&json!({"range": {}}))), 12);
        assert_eq!(essentia_range(Some(&json!({"range": [5]}))), 12);
        assert_eq!(essentia_range(Some(&json!({"range": 0}))), 1);
        assert_eq!(essentia_range(Some(&json!({"range": -4}))), 1);
        assert_eq!(essentia_range(Some(&json!({"range": 1}))), 1);
        assert_eq!(essentia_range(Some(&json!({"range": 33}))), 32);
        assert_eq!(essentia_range(Some(&json!({"range": 7}))), 7);
        assert_eq!(essentia_range(Some(&json!({"range": 12.9}))), 12);
        assert_eq!(essentia_range(Some(&json!({"range": "20"}))), 20);
        assert_eq!(essentia_range(Some(&json!({"range": " 20"}))), 12);
        assert_eq!(essentia_range(Some(&json!({"range": "bad"}))), 12);
        assert_eq!(essentia_range(Some(&json!({"range": true}))), 12);
        // Inteiro JSON grande usa o `intValue()` do LazilyParsedNumber (wrap).
        assert_eq!(essentia_range(Some(&json!({"range": 4294967299_i64}))), 3);
        assert_eq!(essentia_range(Some(&json!({"range": 4294967296_i64}))), 1);

        let tank = essentia_tank_config();
        assert_eq!(tank.id, ESSENTIA_DEFAULT_TANK);
        assert_eq!(tank.capacity, ESSENTIA_INTERNAL_CAPACITY);
        assert_eq!(tank.max_receive, ESSENTIA_INTERNAL_CAPACITY);
        assert_eq!(tank.max_extract, ESSENTIA_INTERNAL_CAPACITY);
        assert!(tank.filter.is_empty());
        assert!(tank.port.is_none());
        let info = vec![ResourceTankInfo::new("jars", i64::from(i32::MAX))];
        assert_eq!(describe_essentia_tanks(None), info);
        assert_eq!(describe_essentia_tanks(Some(&json!({"range": 99}))), info);
    }

    #[test]
    fn essentia_ids_display_names_hooks_and_aspect_amount_match_java() {
        let exists = |id: &str| id == "thaumaturge:ignis";
        assert_eq!(
            essentia_validate_resource_id(" thaumaturge:ignis ", &exists),
            Ok("thaumaturge:ignis".to_string())
        );
        assert_eq!(
            essentia_validate_resource_id("ignis", &exists),
            Err("Essentia id must be thaumaturge:<aspect>".to_string())
        );
        assert_eq!(
            essentia_validate_resource_id("", &exists),
            Err("Essentia id must be thaumaturge:<aspect>".to_string())
        );
        assert_eq!(
            essentia_validate_resource_id("THAUMATURGE:ignis", &exists),
            Err("Essentia id must be thaumaturge:<aspect>".to_string())
        );
        assert_eq!(
            essentia_validate_resource_id("thaumaturge:Ignis", &exists),
            Err("Essentia id must be thaumaturge:<aspect>".to_string())
        );
        // `Identifier.tryParse("thaumaturge:")` aceita path vazio no Java
        // (isValidPath("") == true); a validacao de aspecto desconhecido
        // decide o erro.
        assert_eq!(
            essentia_validate_resource_id("thaumaturge:", &exists),
            Err("Unknown Thaumaturge aspect thaumaturge:".to_string())
        );
        assert_eq!(
            essentia_validate_resource_id("thaumaturge:tutamen", &exists),
            Err("Unknown Thaumaturge aspect thaumaturge:tutamen".to_string())
        );
        assert_eq!(
            essentia_validate_resource_id("thaumaturge:ignis", &|_: &str| true),
            Ok("thaumaturge:ignis".to_string())
        );

        assert_eq!(
            essentia_display_name("thaumaturge:ignis"),
            Text::translate("aspect.thaumaturge.ignis", Vec::new())
        );
        // Sem namespace o parse usa `minecraft:`, mas a chave usa so o path.
        assert_eq!(
            essentia_display_name("ignis"),
            Text::translate("aspect.thaumaturge.ignis", Vec::new())
        );
        let literal = essentia_display_name("not a valid id");
        assert_eq!(literal, Text::literal("not a valid id"));
        assert_eq!(literal.plain(), "not a valid id");

        let hooks = essentia_hooks(Arc::new(exists));
        let resolver = hooks.resource_resolver.as_ref().expect("resolver");
        assert_eq!(
            resolver(" thaumaturge:ignis "),
            Some("thaumaturge:ignis".to_string())
        );
        assert_eq!(resolver("thaumaturge:tutamen"), None);
        assert_eq!(
            (hooks.display_name.as_ref().expect("display"))("thaumaturge:ignis"),
            Text::translate("aspect.thaumaturge.ignis", Vec::new())
        );
        assert_eq!(
            (hooks.color.as_ref().expect("color"))("anything"),
            0xFFFF_FFFF
        );

        assert_eq!(
            EssentiaAspectAmount::new("", 1),
            Err("Essentia aspect id cannot be blank".to_string())
        );
        assert_eq!(
            EssentiaAspectAmount::new("   ", 1),
            Err("Essentia aspect id cannot be blank".to_string())
        );
        assert_eq!(
            EssentiaAspectAmount::new("thaumaturge:ignis", 0),
            Err("Essentia amount must be positive".to_string())
        );
        assert_eq!(
            EssentiaAspectAmount::new("thaumaturge:ignis", -3),
            Err("Essentia amount must be positive".to_string())
        );
        assert_eq!(
            EssentiaAspectAmount::new(" ig ", 4),
            Ok(EssentiaAspectAmount {
                id: " ig ".to_string(),
                amount: 4,
            })
        );
    }

    #[test]
    fn essentia_storage_server_client_snapshot_callbacks_and_nbt() {
        let (counter, callback) = counter();
        let backend = Arc::new(ScriptedEssentiaBackend::new(
            true,
            &[("z", 3), ("zero", 0), ("a", 1), ("z", 7)],
        ));
        let dyn_backend: Arc<dyn EssentiaBackend> = backend.clone();
        let storage_backend = Arc::new(EssentiaStorageBackend::new(dyn_backend, callback.clone()));
        let storage = MultiblockResourceStorage::with_backend(
            ESSENTIA_KIND,
            vec![essentia_tank_config()],
            callback,
            essentia_hooks(Arc::new(|_: &str| true)),
            storage_backend,
        );

        // Servidor: dedup mantem a posicao do primeiro e o ultimo valor; <=0 filtrado.
        assert_eq!(
            storage.snapshot(),
            vec![
                stored("essentia", "jars", "z", 7),
                stored("essentia", "jars", "a", 1),
            ]
        );
        // Cliente: usa o mapa `display` (BTreeMap ordenado) e filtra <=0.
        backend.set_server_side(false);
        assert_eq!(
            storage.snapshot(),
            vec![
                stored("essentia", "jars", "a", 1),
                stored("essentia", "jars", "z", 7),
            ]
        );
        assert_eq!(storage.resource_id(0), "z");
        assert_eq!(storage.amount(0), 8);
        assert_eq!(
            storage.display_name(0),
            Text::translate("aspect.thaumaturge.z", Vec::new())
        );
        assert_eq!(storage.color(0), 0x0012_3456);

        // Callbacks do backend de addon: so moved > 0 e !simulate.
        backend.set_moved(5, 2);
        assert_eq!(storage.insert(0, "thaumaturge:ignis", 10, true), 5);
        assert_eq!(count(&counter), 0);
        assert_eq!(storage.insert(0, "thaumaturge:ignis", 0, false), 0);
        assert_eq!(storage.insert(0, "thaumaturge:ignis", -1, false), 0);
        assert_eq!(count(&counter), 0);
        assert_eq!(storage.insert(0, "thaumaturge:ignis", 10, false), 5);
        assert_eq!(count(&counter), 1);
        assert_eq!(storage.extract(0, "thaumaturge:ignis", 10, true), 2);
        assert_eq!(count(&counter), 1);
        assert_eq!(storage.extract(0, "thaumaturge:ignis", 10, false), 2);
        assert_eq!(count(&counter), 2);
        assert_eq!(storage.extract(0, "thaumaturge:ignis", 0, false), 0);
        assert_eq!(storage.extract(0, "thaumaturge:ignis", -1, false), 0);
        assert_eq!(count(&counter), 2);
        backend.set_moved(0, 0);
        assert_eq!(storage.insert(0, "thaumaturge:ignis", 10, false), 0);
        assert_eq!(storage.extract(0, "thaumaturge:ignis", 10, false), 0);
        assert_eq!(count(&counter), 2);

        // set sempre false; space por recurso; allows_port sempre false.
        assert!(!storage.set(0, "thaumaturge:ignis", 99));
        assert_eq!(count(&counter), 2);
        assert_eq!(storage.space(0, ""), 0);
        assert_eq!(storage.space(0, "   "), 0);
        assert_eq!(storage.space(0, "thaumaturge:ignis"), 0);
        assert!(storage.per_resource_space());
        assert!(storage.requires_space_to_start());
        assert!(storage.accepts(0, "anything"));
        assert!(storage.accepts(7, ""));
        let state = block_state();
        let query = TestBlockQuery { tag: true };
        assert!(!storage.allows_port(0, &query, 'n', state, StructureRotation::None));
        assert!(!storage.allows_port(9, &query, 'x', state, StructureRotation::None));

        // Serialize: `display` (preenchido pelo snapshot de servidor) e `acquired`.
        let mut out = Compound::new();
        storage.serialize(&mut out);
        assert!(compound_get(&out, "acquired").is_none());
        let Some(Tag::Compound(display)) = compound_get(&out, "display") else {
            panic!("display missing");
        };
        assert_eq!(compound_get(display, "a"), Some(&Tag::Int(1)));
        assert_eq!(compound_get(display, "zero"), Some(&Tag::Int(0)));
        assert_eq!(compound_get(display, "z"), Some(&Tag::Int(7)));
        backend.set_acquired(BTreeMap::from([("thaumaturge:ignis".to_string(), 3)]));
        let mut out = Compound::new();
        storage.serialize(&mut out);
        let Some(Tag::Compound(acquired)) = compound_get(&out, "acquired") else {
            panic!("acquired missing");
        };
        assert_eq!(
            compound_get(acquired, "thaumaturge:ignis"),
            Some(&Tag::Int(3))
        );

        // restore e' no-op no backend Essentia.
        storage.restore(&[stored("essentia", "jars", "thaumaturge:ignis", 9)]);
        assert!(backend.restore_calls().is_empty());
        assert_eq!(storage.amount(0), 8);

        // Deserialize converte NBT numerico e substitui acquired/display.
        let input = Tag::compound([
            (
                "acquired",
                Tag::compound([
                    ("thaumaturge:ignis", Tag::Long(0x1_0000_0004)),
                    ("thaumaturge:aqua", Tag::Double(2.9f64.to_bits())),
                    ("ignored-by-hooks?", Tag::Byte(1)),
                ]),
            ),
            (
                "display",
                Tag::compound([("x", Tag::Short(3))]),
            ),
        ]);
        let Tag::Compound(input) = input else {
            unreachable!()
        };
        storage.deserialize(&input);
        assert_eq!(
            backend.acquired(),
            BTreeMap::from([
                ("ignored-by-hooks?".to_string(), 1),
                ("thaumaturge:aqua".to_string(), 2),
                ("thaumaturge:ignis".to_string(), 4),
            ])
        );
        assert_eq!(backend.restore_calls(), vec![backend.acquired()]);
        assert_eq!(
            storage.snapshot(),
            vec![stored("essentia", "jars", "x", 3)]
        );

        // Mapa invalido (entrada nao numerica) invalida o mapa inteiro.
        let bad = Tag::compound([
            (
                "acquired",
                Tag::compound([("thaumaturge:ignis", Tag::String("bad".into()))]),
            ),
            (
                "display",
                Tag::compound([
                    ("thaumaturge:ignis", Tag::Int(4)),
                    ("bad", Tag::String("bad".into())),
                ]),
            ),
        ]);
        let Tag::Compound(bad) = bad else {
            unreachable!()
        };
        storage.deserialize(&bad);
        assert!(backend.acquired().is_empty());
        assert_eq!(backend.restore_calls().last(), Some(&BTreeMap::new()));
        assert!(storage.snapshot().is_empty());
        let mut out = Compound::new();
        storage.serialize(&mut out);
        assert!(out.is_empty());

        // Chaves ausentes/nao-compound viram mapas vazios.
        backend.set_acquired(BTreeMap::from([("thaumaturge:ignis".to_string(), 3)]));
        let missing = Compound::new();
        storage.deserialize(&missing);
        assert!(backend.acquired().is_empty());
        let non_compound = Tag::compound([
            ("acquired", Tag::Int(1)),
            ("display", Tag::Int(2)),
        ]);
        let Tag::Compound(non_compound) = non_compound else {
            unreachable!()
        };
        storage.deserialize(&non_compound);
        assert!(backend.acquired().is_empty());
        assert!(storage.snapshot().is_empty());
    }

    #[test]
    fn essentia_storage_memory_contract_display_nbt_and_saturation() {
        let (counter, callback) = counter();
        let memory = Arc::new(
            MemoryEssentiaBackend::new(true)
                .with_color(0x1122_3344)
                .with_space_limit(100),
        );
        memory.set_contents(&[("thaumaturge:ignis", 40), ("thaumaturge:aqua", 10)]);
        let factory_backend: Arc<dyn EssentiaBackend> = memory.clone();
        let type_ = EssentiaResourceType::new().with_backend_factory(Arc::new(
            move |_range, _callback| factory_backend.clone(),
        ));
        let storage =
            type_.create_storage(&base_definition(), Some(&json!({"range": 20})), callback);

        assert_eq!(storage.kind(), ESSENTIA_KIND);
        assert_eq!(storage.size(), 1);
        assert_eq!(storage.tank_id(0), ESSENTIA_DEFAULT_TANK);
        assert_eq!(storage.capacity(0), i64::from(i32::MAX));
        assert_eq!(storage.max_receive(0), i64::from(i32::MAX));
        assert_eq!(storage.max_extract(0), i64::from(i32::MAX));
        assert_eq!(storage.index_of(ESSENTIA_DEFAULT_TANK), 0);
        assert_eq!(storage.index_of("x"), -1);
        assert_eq!(storage.amount(0), 50);
        assert_eq!(storage.resource_id(0), "thaumaturge:ignis");
        assert_eq!(storage.space(0, "thaumaturge:ignis"), 60);
        assert_eq!(storage.space(0, "thaumaturge:aqua"), 90);
        assert_eq!(storage.space(0, "  "), 0);
        assert!(storage.accepts(0, "ignored"));
        assert!(storage.per_resource_space());
        assert!(storage.requires_space_to_start());
        assert!(!storage.set(0, "thaumaturge:ignis", 5));
        assert_eq!(storage.amount(0), 50);
        assert_eq!(count(&counter), 0);
        assert_eq!(
            storage.display_name(0),
            Text::translate("aspect.thaumaturge.ignis", Vec::new())
        );
        assert_eq!(storage.color(0), 0x1122_3344);
        let state = block_state();
        assert!(!storage.allows_port(
            0,
            &TestBlockQuery { tag: true },
            'n',
            state,
            StructureRotation::None
        ));

        assert_eq!(storage.insert(0, "thaumaturge:ignis", 100, true), 60);
        assert_eq!(storage.amount(0), 50);
        assert_eq!(count(&counter), 0);
        assert_eq!(storage.insert(0, "thaumaturge:ignis", 100, false), 60);
        assert_eq!(memory.content("thaumaturge:ignis"), 100);
        assert_eq!(storage.amount(0), 110);
        assert_eq!(count(&counter), 1);
        assert_eq!(storage.insert(0, "thaumaturge:ignis", 5, false), 0);
        assert_eq!(count(&counter), 1);
        assert_eq!(storage.extract(0, "thaumaturge:aqua", 5, true), 5);
        assert_eq!(memory.content("thaumaturge:aqua"), 10);
        assert_eq!(count(&counter), 1);
        assert_eq!(storage.extract(0, "thaumaturge:aqua", 5, false), 5);
        assert_eq!(memory.content("thaumaturge:aqua"), 5);
        assert_eq!(count(&counter), 2);
        assert_eq!(storage.extract(0, "thaumaturge:aqua", 50, false), 5);
        assert_eq!(memory.content("thaumaturge:aqua"), 0);
        assert_eq!(count(&counter), 3);
        assert_eq!(storage.extract(0, "thaumaturge:ignis", 100, false), 100);
        assert_eq!(storage.amount(0), 0);
        assert_eq!(storage.resource_id(0), "");
        assert_eq!(storage.color(0), 0xFFFF_FFFF);
        assert_eq!(storage.display_name(0), Text::default());
        assert_eq!(count(&counter), 4);

        storage.restore(&[stored("essentia", "jars", "thaumaturge:ignis", 9)]);
        assert_eq!(storage.amount(0), 0);
        assert_eq!(count(&counter), 4);

        let mut out = Compound::new();
        storage.serialize(&mut out);
        assert!(out.is_empty());

        memory.restore_acquired(BTreeMap::from([("thaumaturge:ignis".to_string(), 3)]));
        memory.set_contents(&[("thaumaturge:ignis", 40), ("thaumaturge:aqua", 10)]);
        assert_eq!(
            storage.snapshot(),
            vec![
                stored("essentia", "jars", "thaumaturge:aqua", 10),
                stored("essentia", "jars", "thaumaturge:ignis", 40),
            ]
        );
        let mut out = Compound::new();
        storage.serialize(&mut out);
        let Some(Tag::Compound(acquired_map)) = compound_get(&out, "acquired") else {
            panic!("acquired missing");
        };
        assert_eq!(
            compound_get(acquired_map, "thaumaturge:ignis"),
            Some(&Tag::Int(3))
        );
        let Some(Tag::Compound(display_map)) = compound_get(&out, "display") else {
            panic!("display missing");
        };
        assert_eq!(
            compound_get(display_map, "thaumaturge:aqua"),
            Some(&Tag::Int(10))
        );
        assert_eq!(
            compound_get(display_map, "thaumaturge:ignis"),
            Some(&Tag::Int(40))
        );

        let input = Tag::compound([
            (
                "acquired",
                Tag::compound([
                    ("thaumaturge:ignis", Tag::Long(0x1_0000_0003)),
                    ("thaumaturge:aqua", Tag::Double(2.9f64.to_bits())),
                    ("", Tag::Int(5)),
                ]),
            ),
            (
                "display",
                Tag::compound([("thaumaturge:ignis", Tag::Short(9))]),
            ),
        ]);
        let Tag::Compound(input) = input else {
            unreachable!()
        };
        storage.deserialize(&input);
        assert_eq!(
            memory.acquired(),
            BTreeMap::from([
                ("thaumaturge:aqua".to_string(), 2),
                ("thaumaturge:ignis".to_string(), 3),
            ])
        );
        let mut out = Compound::new();
        storage.serialize(&mut out);
        let Some(Tag::Compound(display_map)) = compound_get(&out, "display") else {
            panic!("display missing");
        };
        assert_eq!(
            compound_get(display_map, "thaumaturge:ignis"),
            Some(&Tag::Int(9))
        );
        assert!(compound_get(display_map, "thaumaturge:aqua").is_none());

        let bad = Tag::compound([
            (
                "acquired",
                Tag::compound([("thaumaturge:ignis", Tag::String("bad".into()))]),
            ),
            (
                "display",
                Tag::compound([
                    ("thaumaturge:ignis", Tag::Int(4)),
                    ("bad", Tag::String("bad".into())),
                ]),
            ),
        ]);
        let Tag::Compound(bad) = bad else {
            unreachable!()
        };
        storage.deserialize(&bad);
        assert!(memory.acquired().is_empty());
        let mut out = Compound::new();
        storage.serialize(&mut out);
        assert!(out.is_empty());

        // `amount()` satura em i32::MAX e `resource_id()` pega o primeiro
        // maximo positivo (desempate pela ordem do snapshot).
        let sat = Arc::new(MemoryEssentiaBackend::new(true));
        sat.set_contents(&[("thaumaturge:a", i32::MAX), ("thaumaturge:b", i32::MAX)]);
        let sat_backend = EssentiaStorageBackend::new(sat, noop_callback());
        let sat_storage = MultiblockResourceStorage::with_backend(
            ESSENTIA_KIND,
            vec![essentia_tank_config()],
            noop_callback(),
            essentia_hooks(Arc::new(|_: &str| true)),
            Arc::new(sat_backend),
        );
        assert_eq!(sat_storage.amount(0), i64::from(i32::MAX));
        assert_eq!(sat_storage.resource_id(0), "thaumaturge:a");

        // Lado cliente: snapshot le o mapa display restaurado por deserialize.
        let client = Arc::new(MemoryEssentiaBackend::new(false));
        let client_backend = Arc::new(EssentiaStorageBackend::new(
            client as Arc<dyn EssentiaBackend>,
            noop_callback(),
        ));
        let client_storage = MultiblockResourceStorage::with_backend(
            ESSENTIA_KIND,
            vec![essentia_tank_config()],
            noop_callback(),
            essentia_hooks(Arc::new(|_: &str| true)),
            client_backend,
        );
        assert!(client_storage.snapshot().is_empty());
        let input = Tag::compound([(
            "display",
            Tag::compound([
                ("thaumaturge:ignis", Tag::Int(12)),
                ("zero", Tag::Int(0)),
            ]),
        )]);
        let Tag::Compound(input) = input else {
            unreachable!()
        };
        client_storage.deserialize(&input);
        assert_eq!(
            client_storage.snapshot(),
            vec![stored("essentia", "jars", "thaumaturge:ignis", 12)]
        );
        assert_eq!(client_storage.amount(0), 12);
        assert_eq!(client_storage.resource_id(0), "thaumaturge:ignis");
    }

    #[test]
    fn essentia_codecs_match_java_errors_fields_and_encode() {
        let exists: Arc<dyn Fn(&str) -> bool + Send + Sync> =
            Arc::new(|id: &str| id == "thaumaturge:ignis");
        let input = EssentiaIngredientCodec {
            aspect_exists: Arc::clone(&exists),
        };
        let output = EssentiaOutputCodec {
            aspect_exists: Arc::clone(&exists),
        };

        assert_eq!(
            input.decode(&json_object(json!({})), "test").unwrap_err(),
            "Missing essentia aspect"
        );
        assert_eq!(
            input
                .decode(&json_object(json!({"aspect": 1})), "test")
                .unwrap_err(),
            "Essentia aspect must be a string"
        );
        assert_eq!(
            input
                .decode(&json_object(json!({"aspect": null})), "test")
                .unwrap_err(),
            "Essentia aspect must be a string"
        );
        assert_eq!(
            input
                .decode(&json_object(json!({"aspect": "ignis"})), "test")
                .unwrap_err(),
            "Essentia aspect must be thaumaturge:<aspect>"
        );
        assert_eq!(
            input
                .decode(&json_object(json!({"aspect": "thaumaturge:Ignis"})), "test")
                .unwrap_err(),
            "Essentia aspect must be thaumaturge:<aspect>"
        );
        assert_eq!(
            input
                .decode(&json_object(json!({"aspect": "  "})), "test")
                .unwrap_err(),
            "Essentia aspect must be thaumaturge:<aspect>"
        );
        assert_eq!(
            input
                .decode(
                    &json_object(json!({"aspect": " thaumaturge:ignis "})),
                    "test"
                )
                .unwrap_err(),
            "Essentia amount must be positive"
        );
        for amount in [
            json!(0),
            json!(-1),
            json!("5"),
            json!(true),
            json!(null),
            json!({}),
        ] {
            let err = input
                .decode(
                    &json_object(json!({"aspect": "thaumaturge:ignis", "amount": amount})),
                    "test",
                )
                .unwrap_err();
            assert_eq!(err, "Essentia amount must be positive", "amount {amount}");
        }
        let decoded = input
            .decode(
                &json_object(json!({"aspect": " thaumaturge:ignis ", "amount": 5})),
                "test",
            )
            .expect("valid essentia input");
        assert_eq!(
            decoded,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: ESSENTIA_KIND.into(),
                id: "thaumaturge:ignis".into(),
                amount: 5,
            })
        );
        // `Number.intValue()`: trunca decimais e faz wrap de 32 bits.
        let decoded_float = input
            .decode(
                &json_object(json!({"aspect": "thaumaturge:ignis", "amount": 2.9})),
                "test",
            )
            .expect("float truncates to 2");
        assert_eq!(
            decoded_float,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: ESSENTIA_KIND.into(),
                id: "thaumaturge:ignis".into(),
                amount: 2,
            })
        );
        let decoded_wrap = input
            .decode(
                &json_object(json!({"aspect": "thaumaturge:ignis", "amount": 4294967297_i64})),
                "test",
            )
            .expect("int wrap to 1");
        assert_eq!(
            decoded_wrap,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: ESSENTIA_KIND.into(),
                id: "thaumaturge:ignis".into(),
                amount: 1,
            })
        );
        assert_eq!(
            input
                .decode(
                    &json_object(json!({"aspect": "thaumaturge:tutamen", "amount": 5})),
                    "test"
                )
                .unwrap_err(),
            "Unknown Thaumaturge aspect thaumaturge:tutamen"
        );
        let encoded = input.encode(&decoded_wrap);
        assert_eq!(encoded.len(), 2);
        assert_eq!(
            encoded.get("aspect"),
            Some(&Value::String("thaumaturge:ignis".into()))
        );
        assert_eq!(encoded.get("amount"), Some(&Value::from(1)));
        assert!(input.encode(&RecipeIngredient::Energy(5)).is_empty());

        // Saida: mesmas checagens de aspecto/quantidade antes de tank/chance.
        assert_eq!(
            output
                .decode(
                    &json_object(json!({
                        "aspect": "thaumaturge:tutamen",
                        "amount": 5,
                        "tank": 5
                    })),
                    "test"
                )
                .unwrap_err(),
            "Unknown Thaumaturge aspect thaumaturge:tutamen"
        );
        assert_eq!(
            output
                .decode(
                    &json_object(json!({
                        "aspect": "thaumaturge:ignis",
                        "amount": 5,
                        "tank": 5
                    })),
                    "test"
                )
                .unwrap_err(),
            "Essentia output tank must be a string"
        );
        let out = output
            .decode(
                &json_object(json!({"aspect": "thaumaturge:ignis", "amount": 5})),
                "test",
            )
            .expect("default output");
        assert_eq!(
            out,
            RecipeOutput::Resource(ResourceOutput {
                kind: ESSENTIA_KIND.into(),
                id: "thaumaturge:ignis".into(),
                amount: 5,
                tank: String::new(),
                chance: 1.0,
            })
        );
        let out = output
            .decode(
                &json_object(json!({
                    "aspect": "thaumaturge:ignis",
                    "amount": 5,
                    "tank": "  main  ",
                    "chance": 0.25
                })),
                "test",
            )
            .expect("full output");
        assert_eq!(
            out,
            RecipeOutput::Resource(ResourceOutput {
                kind: ESSENTIA_KIND.into(),
                id: "thaumaturge:ignis".into(),
                amount: 5,
                tank: "main".into(),
                chance: 0.25,
            })
        );
        // Chance nao numerica cai no default 1.0 (`JsonOps.getNumberValue`).
        let out = output
            .decode(
                &json_object(json!({
                    "aspect": "thaumaturge:ignis",
                    "amount": 5,
                    "chance": "0.5"
                })),
                "test",
            )
            .expect("string chance defaults to 1");
        assert_eq!(
            out,
            RecipeOutput::Resource(ResourceOutput {
                kind: ESSENTIA_KIND.into(),
                id: "thaumaturge:ignis".into(),
                amount: 5,
                tank: String::new(),
                chance: 1.0,
            })
        );
        let out = output
            .decode(
                &json_object(json!({
                    "aspect": "thaumaturge:ignis",
                    "amount": 5,
                    "chance": 0
                })),
                "test",
            )
            .expect("zero chance allowed");
        let RecipeOutput::Resource(resource) = out else {
            panic!("expected resource output");
        };
        assert_eq!(resource.chance, 0.0);
        for chance in [json!(-0.1), json!(1.5), json!(1e300)] {
            assert_eq!(
                output
                    .decode(
                        &json_object(json!({
                            "aspect": "thaumaturge:ignis",
                            "amount": 5,
                            "chance": chance
                        })),
                        "test"
                    )
                    .unwrap_err(),
                "Essentia output chance must be between 0 and 1",
                "chance {chance}"
            );
        }

        let encoded = output.encode(&RecipeOutput::Resource(ResourceOutput {
            kind: ESSENTIA_KIND.into(),
            id: "thaumaturge:ignis".into(),
            amount: 5,
            tank: String::new(),
            chance: 1.0,
        }));
        assert_eq!(encoded.len(), 2);
        assert_eq!(
            encoded.get("aspect"),
            Some(&Value::String("thaumaturge:ignis".into()))
        );
        assert_eq!(encoded.get("amount"), Some(&Value::from(5)));
        let encoded = output.encode(&RecipeOutput::Resource(ResourceOutput {
            kind: ESSENTIA_KIND.into(),
            id: "thaumaturge:ignis".into(),
            amount: 5,
            tank: "main".into(),
            chance: 0.25,
        }));
        assert_eq!(encoded.len(), 4);
        assert_eq!(encoded.get("tank"), Some(&Value::String("main".into())));
        assert_eq!(encoded.get("chance").and_then(Value::as_f64), Some(0.25));
        assert!(output
            .encode(&RecipeOutput::Energy(crate::recipes::EnergyOutput {
                amount: 1,
                chance: 1.0,
            }))
            .is_empty());
    }

    #[test]
    fn essentia_resource_type_delegates_and_factory_receives_range() {
        let default_type = EssentiaResourceType::new();
        assert_eq!(default_type.id(), ESSENTIA_KIND);
        assert_eq!(
            default_type.describe_tanks(None),
            vec![ResourceTankInfo::new("jars", i64::from(i32::MAX))]
        );
        assert_eq!(
            default_type.validate_resource_id("thaumaturge:ignis"),
            Ok("thaumaturge:ignis".to_string())
        );
        assert_eq!(
            default_type.display_name("thaumaturge:ignis"),
            Text::translate("aspect.thaumaturge.ignis", Vec::new())
        );
        assert_eq!(default_type.color("thaumaturge:ignis"), 0xFFFF_FFFF);
        let decoded = default_type
            .ingredient_codec()
            .decode(
                &json_object(json!({"aspect": "thaumaturge:anything", "amount": 3})),
                "test",
            )
            .expect("default aspect exists");
        assert_eq!(
            decoded,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: ESSENTIA_KIND.into(),
                id: "thaumaturge:anything".into(),
                amount: 3,
            })
        );
        let decoded = default_type
            .output_codec()
            .decode(
                &json_object(json!({"aspect": "thaumaturge:anything", "amount": 3})),
                "test",
            )
            .expect("default output");
        assert_eq!(
            decoded,
            RecipeOutput::Resource(ResourceOutput {
                kind: ESSENTIA_KIND.into(),
                id: "thaumaturge:anything".into(),
                amount: 3,
                tank: String::new(),
                chance: 1.0,
            })
        );

        let seen_ranges = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen_ranges);
        let type_ = EssentiaResourceType::new()
            .with_aspect_exists(Arc::new(|id: &str| id == "thaumaturge:ignis"))
            .with_backend_factory(Arc::new(move |range, _callback| {
                recorded.lock().unwrap().push(range);
                Arc::new(NoopEssentiaBackend)
            }));
        assert_eq!(
            type_.validate_resource_id("thaumaturge:ignis"),
            Ok("thaumaturge:ignis".to_string())
        );
        assert_eq!(
            type_.validate_resource_id("thaumaturge:tutamen"),
            Err("Unknown Thaumaturge aspect thaumaturge:tutamen".to_string())
        );
        assert_eq!(
            type_
                .ingredient_codec()
                .decode(
                    &json_object(json!({"aspect": "thaumaturge:tutamen", "amount": 1})),
                    "test"
                )
                .unwrap_err(),
            "Unknown Thaumaturge aspect thaumaturge:tutamen"
        );
        assert_eq!(
            type_
                .output_codec()
                .decode(
                    &json_object(json!({"aspect": "thaumaturge:tutamen", "amount": 1})),
                    "test"
                )
                .unwrap_err(),
            "Unknown Thaumaturge aspect thaumaturge:tutamen"
        );

        let (counter, callback) = counter();
        let storage =
            type_.create_storage(&base_definition(), Some(&json!({"range": 20})), callback.clone());
        assert_eq!(*seen_ranges.lock().unwrap(), vec![20]);
        assert_eq!(storage.size(), 1);
        assert_eq!(storage.tank_id(0), ESSENTIA_DEFAULT_TANK);
        assert!(!storage.set(0, "thaumaturge:ignis", 5));
        assert!(!storage.allows_port(
            0,
            &TestBlockQuery { tag: true },
            'n',
            block_state(),
            StructureRotation::None
        ));
        assert!(storage.snapshot().is_empty());
        assert_eq!(count(&counter), 0);
        let _ = type_.create_storage(&base_definition(), None, callback);
        assert_eq!(*seen_ranges.lock().unwrap(), vec![20, 12]);
    }
}

#[cfg(test)]
mod mekanism_tests {
    use super::test_support::*;
    use super::*;

    use mod_api::serde_json::json;

    fn test_registry() -> Arc<dyn ChemicalRegistry> {
        Arc::new(
            MemoryChemicalRegistry::new()
                .add(
                    "mekanism:hydrogen",
                    Text::literal("Hydrogen"),
                    0xFF00_FF00,
                    &["mekanism:gases"],
                )
                .add(
                    "mekanism:oxygen",
                    Text::literal("Oxygen"),
                    0xFF00_00FF,
                    &["mekanism:gases"],
                )
                .add("mekanism:empty", Text::literal("Empty"), 0x0000_0000, &[])
                .add(
                    "minecraft:water",
                    Text::literal("Water"),
                    0xFF00_00AA,
                    &["minecraft:water"],
                ),
        )
    }

    fn storage_config() -> Value {
        json!([
            {
                "id": "tank_a",
                "capacity": 100,
                "max_receive": 10,
                "max_extract": 20,
                "filter": ["mekanism:hydrogen", "#mekanism:gases"]
            },
            {"id": "tank_b", "capacity": 50},
            {"id": "tank_c", "capacity": 10, "filter": "mekanism:oxygen"},
            {"id": "tank_d", "capacity": 5, "filter": "mekanism:hydrogen"}
        ])
    }

    #[test]
    fn chemical_ids_registry_lookup_and_hooks_match_java() {
        assert_eq!(
            chemical_parse_id("mekanism:hydrogen"),
            Some("mekanism:hydrogen".to_string())
        );
        assert_eq!(chemical_parse_id("water"), Some("minecraft:water".to_string()));
        assert_eq!(chemical_parse_id(""), None);
        assert_eq!(chemical_parse_id("   "), None);
        assert_eq!(chemical_parse_id(" mekanism:hydrogen"), None);
        assert_eq!(chemical_parse_id("mekanism:hydrogen "), None);
        assert_eq!(chemical_parse_id("!!"), None);

        let registry = test_registry();
        assert!(registry.contains("mekanism:hydrogen"));
        assert!(!registry.contains("hydrogen"));
        assert!(!registry.contains("mekanism:nope"));
        assert!(registry.in_tag("mekanism:gases", "mekanism:oxygen"));
        assert!(!registry.in_tag("mekanism:gases", "minecraft:water"));
        assert!(!registry.in_tag("mekanism:gases", "missing"));
        assert_eq!(
            registry.display_name("mekanism:hydrogen"),
            Some(Text::literal("Hydrogen"))
        );
        assert_eq!(registry.display_name("missing"), None);
        assert_eq!(registry.tint("mekanism:oxygen"), Some(0xFF00_00FF));
        assert_eq!(registry.tint("missing"), None);
        // `add` ignora ids invalidos.
        let filtered = MemoryChemicalRegistry::new().add("!!", Text::literal("Bad"), 1, &[]);
        assert!(!filtered.contains("!!"));

        let empty = EmptyChemicalRegistry;
        assert!(!empty.contains("mekanism:hydrogen"));
        assert!(!empty.in_tag("mekanism:gases", "mekanism:hydrogen"));
        assert_eq!(empty.display_name("mekanism:hydrogen"), None);
        assert_eq!(empty.tint("mekanism:hydrogen"), None);

        assert_eq!(
            chemical_validate_resource_id(registry.as_ref(), "mekanism:hydrogen"),
            Ok("mekanism:hydrogen".to_string())
        );
        // Sucesso devolve o id original, nao o canonico.
        assert_eq!(
            chemical_validate_resource_id(registry.as_ref(), "water"),
            Ok("water".to_string())
        );
        // `mekanism:empty` esta no registro: validate/display/color aceitam,
        // so o resource id do storage o rejeita.
        assert_eq!(
            chemical_validate_resource_id(registry.as_ref(), "mekanism:empty"),
            Ok("mekanism:empty".to_string())
        );
        assert_eq!(
            chemical_validate_resource_id(registry.as_ref(), "!!"),
            Err("Invalid chemical id: !!".to_string())
        );
        assert_eq!(
            chemical_validate_resource_id(registry.as_ref(), "mekanism:nope"),
            Err("Unknown chemical: mekanism:nope".to_string())
        );
        assert_eq!(
            chemical_validate_resource_id(registry.as_ref(), "hydrogen"),
            Err("Unknown chemical: hydrogen".to_string())
        );
        assert_eq!(
            chemical_validate_resource_id(registry.as_ref(), ""),
            Err("Invalid chemical id: ".to_string())
        );

        assert_eq!(
            chemical_display_name(registry.as_ref(), "mekanism:hydrogen"),
            Text::literal("Hydrogen")
        );
        assert_eq!(
            chemical_display_name(registry.as_ref(), "mekanism:empty"),
            Text::literal("Empty")
        );
        assert_eq!(
            chemical_display_name(registry.as_ref(), "unknown"),
            Text::default()
        );
        assert_eq!(chemical_display_name(registry.as_ref(), ""), Text::default());
        assert_eq!(
            chemical_color(registry.as_ref(), "mekanism:oxygen"),
            0xFF00_00FF
        );
        assert_eq!(
            chemical_color(registry.as_ref(), "mekanism:empty"),
            0x0000_0000
        );
        assert_eq!(chemical_color(registry.as_ref(), "unknown"), CHEMICAL_WHITE);
        assert_eq!(chemical_color(registry.as_ref(), ""), CHEMICAL_WHITE);

        let hooks = chemical_hooks(registry.clone());
        let resolver = hooks.resource_resolver.as_ref().expect("resolver");
        assert_eq!(
            resolver("mekanism:hydrogen").as_deref(),
            Some("mekanism:hydrogen")
        );
        assert_eq!(resolver("water").as_deref(), Some("water"));
        assert_eq!(resolver("hydrogen"), None);
        assert_eq!(resolver("mekanism:nope"), None);
        assert_eq!(
            (hooks.display_name.as_ref().expect("display"))("mekanism:hydrogen"),
            Text::literal("Hydrogen")
        );
        assert_eq!(
            (hooks.color.as_ref().expect("color"))("mekanism:oxygen"),
            0xFF00_00FF
        );
        assert_eq!(
            (hooks.color.as_ref().expect("color"))("unknown"),
            CHEMICAL_WHITE
        );
    }

    #[test]
    fn mekanism_config_parses_tanks_capacity_limits_filters_and_ignores_port() {
        assert!(parse_mekanism_config(None).is_empty());
        assert!(parse_mekanism_config(Some(&Value::Null)).is_empty());
        assert!(parse_mekanism_config(Some(&json!({}))).is_empty());
        assert!(parse_mekanism_config(Some(&json!({"tanks": "bad"}))).is_empty());
        assert!(parse_mekanism_config(Some(&json!([
            5,
            "x",
            null,
            {},
            {"id": "  ", "capacity": 10}
        ])))
        .is_empty());

        let config = json!([
            {"id": " mekanism:hydrogen ", "capacity": 100},
            {
                "id": "mekanism:oxygen",
                "capacity": "50",
                "max_receive": -5,
                "max_extract": "7",
                "port": "n"
            },
            {
                "id": "mekanism:water",
                "capacity": 42.9,
                "filter": [
                    " mekanism:hydrogen ",
                    "#mekanism:gases",
                    "",
                    "   ",
                    7,
                    true,
                    null,
                    {},
                    [],
                    "#",
                    "#bad tag"
                ]
            },
            {"id": 12, "capacity": 10, "filter": "mekanism:oxygen"},
            {"id": "mekanism:skipped1", "capacity": 0},
            {"id": "mekanism:skipped2", "capacity": -1},
            {"id": "mekanism:skipped3", "capacity": "bad"},
            {"id": "mekanism:skipped4", "capacity": " 10"},
            {"id": "mekanism:skipped5", "capacity": true},
            {"id": "mekanism:skipped6"},
            {"id": {}, "capacity": 10},
            {
                "id": "mekanism:limits",
                "capacity": 20,
                "max_receive": null,
                "max_extract": false
            }
        ]);
        let tanks = parse_mekanism_config(Some(&config));
        assert_eq!(tanks.len(), 5);

        // Id cru (sem trim) e' guardado como veio.
        assert_eq!(tanks[0].id, " mekanism:hydrogen ");
        assert_eq!(tanks[0].capacity, 100);
        assert_eq!(tanks[0].max_receive, 100);
        assert_eq!(tanks[0].max_extract, 100);
        assert!(tanks[0].filter.is_empty());
        assert!(tanks[0].port.is_none());

        assert_eq!(tanks[1].id, "mekanism:oxygen");
        assert_eq!(tanks[1].capacity, 50);
        assert_eq!(tanks[1].max_receive, 0);
        assert_eq!(tanks[1].max_extract, 7);
        assert!(tanks[1].port.is_none());
        assert!(tanks[1].filter.is_empty());

        assert_eq!(tanks[2].id, "mekanism:water");
        assert_eq!(tanks[2].capacity, 42);
        assert_eq!(
            tanks[2].filter,
            vec![
                ResourceFilter::Id("mekanism:hydrogen".to_string()),
                ResourceFilter::Tag("mekanism:gases".to_string()),
                ResourceFilter::Id("minecraft:7".to_string()),
                ResourceFilter::Id("minecraft:true".to_string()),
            ]
        );

        assert_eq!(tanks[3].id, "12");
        assert_eq!(tanks[3].capacity, 10);
        assert_eq!(
            tanks[3].filter,
            vec![ResourceFilter::Id("mekanism:oxygen".to_string())]
        );

        assert_eq!(tanks[4].id, "mekanism:limits");
        assert_eq!(tanks[4].capacity, 20);
        assert_eq!(tanks[4].max_receive, 0);
        assert_eq!(tanks[4].max_extract, 0);
        assert!(tanks[4].filter.is_empty());

        assert_eq!(
            describe_mekanism_tanks(Some(&config)),
            vec![
                ResourceTankInfo::new(" mekanism:hydrogen ", 100),
                ResourceTankInfo::new("mekanism:oxygen", 50),
                ResourceTankInfo::new("mekanism:water", 42),
                ResourceTankInfo::new("12", 10),
                ResourceTankInfo::new("mekanism:limits", 20),
            ]
        );
        assert!(describe_mekanism_tanks(None).is_empty());

        // Objeto com `"tanks"` e filtro unico string vazia -> sem filtro.
        let object = parse_mekanism_config(Some(&json!({
            "tanks": [{"id": "mekanism:hydrogen", "capacity": 100, "filter": "  "}]
        })));
        assert_eq!(object.len(), 1);
        assert_eq!(object[0].id, "mekanism:hydrogen");
        assert_eq!(object[0].capacity, 100);
        assert!(object[0].filter.is_empty());
    }

    #[test]
    fn mekanism_storage_metadata_filters_insert_extract_and_callbacks() {
        let registry = test_registry();
        let (counter, callback) = counter();
        let storage = mekanism_storage(Some(&storage_config()), callback, registry.clone());
        assert_eq!(storage.kind(), CHEMICAL_KIND);
        assert_eq!(storage.size(), 4);
        assert_eq!(storage.tank_id(0), "tank_a");
        assert_eq!(storage.tank_id(1), "tank_b");
        assert_eq!(storage.tank_id(2), "tank_c");
        assert_eq!(storage.tank_id(3), "tank_d");
        assert_eq!(storage.index_of("tank_c"), 2);
        assert_eq!(storage.index_of("missing"), -1);
        assert_eq!(storage.capacity(0), 100);
        assert_eq!(storage.max_receive(0), 10);
        assert_eq!(storage.max_extract(0), 20);
        assert!(!storage.per_resource_space());
        assert!(!storage.requires_space_to_start());
        for index in 0..4 {
            assert_eq!(storage.amount(index), 0);
            assert_eq!(storage.resource_id(index), "");
        }
        assert_eq!(storage.amount(99), 0);
        assert_eq!(storage.resource_id(99), "");

        assert!(storage.accepts(0, "mekanism:hydrogen"));
        assert!(storage.accepts(0, "mekanism:oxygen"));
        assert!(!storage.accepts(0, "minecraft:water"));
        assert!(!storage.accepts(0, "mekanism:empty"));
        assert!(!storage.accepts(0, "hydrogen"));
        assert!(!storage.accepts(0, "unknown"));
        assert!(!storage.accepts(0, ""));
        assert!(!storage.accepts(99, "mekanism:hydrogen"));
        assert!(storage.accepts(1, "minecraft:water"));
        assert!(storage.accepts(2, "mekanism:oxygen"));
        assert!(!storage.accepts(2, "mekanism:hydrogen"));
        assert!(!storage.accepts(3, "mekanism:oxygen"));

        assert_eq!(storage.insert(99, "mekanism:hydrogen", 10, false), 0);
        assert_eq!(storage.insert(0, "mekanism:hydrogen", 0, false), 0);
        assert_eq!(storage.insert(0, "mekanism:hydrogen", -5, false), 0);
        assert_eq!(storage.insert(0, "unknown", 10, false), 0);
        assert_eq!(storage.insert(0, "mekanism:empty", 10, false), 0);
        assert_eq!(storage.insert(3, "mekanism:oxygen", 1, false), 0);
        assert_eq!(count(&counter), 0);
        assert_eq!(storage.insert(0, "mekanism:hydrogen", 150, true), 100);
        assert_eq!(storage.amount(0), 0);
        assert_eq!(storage.resource_id(0), "");
        assert_eq!(count(&counter), 0);
        assert_eq!(storage.insert(0, "mekanism:hydrogen", 150, false), 100);
        assert_eq!(storage.amount(0), 100);
        assert_eq!(storage.resource_id(0), "mekanism:hydrogen");
        assert_eq!(count(&counter), 1);
        assert_eq!(storage.insert(0, "mekanism:hydrogen", 1, false), 0);
        assert_eq!(storage.insert(0, "mekanism:oxygen", 1, false), 0);
        assert_eq!(count(&counter), 1);

        assert_eq!(storage.extract(0, "mekanism:oxygen", 10, false), 0);
        assert_eq!(storage.extract(0, "unknown", 10, false), 0);
        assert_eq!(storage.extract(0, "mekanism:hydrogen", 0, false), 0);
        assert_eq!(storage.extract(0, "mekanism:hydrogen", -1, false), 0);
        assert_eq!(storage.extract(1, "mekanism:hydrogen", 10, false), 0);
        assert_eq!(storage.extract(99, "mekanism:hydrogen", 10, false), 0);
        assert_eq!(count(&counter), 1);
        assert_eq!(storage.extract(0, "mekanism:hydrogen", 30, true), 30);
        assert_eq!(storage.amount(0), 100);
        assert_eq!(count(&counter), 1);
        assert_eq!(storage.extract(0, "mekanism:hydrogen", 30, false), 30);
        assert_eq!(storage.amount(0), 70);
        assert_eq!(count(&counter), 2);
        assert_eq!(storage.extract(0, "mekanism:hydrogen", 1000, false), 70);
        assert_eq!(storage.amount(0), 0);
        assert_eq!(storage.resource_id(0), "");
        assert_eq!(count(&counter), 3);
        assert_eq!(storage.extract(0, "mekanism:hydrogen", 1, false), 0);
        assert_eq!(count(&counter), 3);

        // Pedido maior que i32::MAX e' limitado a i32::MAX (int do Java).
        let (big_counter, big_callback) = super::test_support::counter();
        let big = mekanism_storage(
            Some(&json!([{"id": "big", "capacity": 5_000_000_000_i64}])),
            big_callback,
            registry,
        );
        assert_eq!(
            big.insert(0, "mekanism:oxygen", 6_000_000_000_i64, false),
            i64::from(i32::MAX)
        );
        assert_eq!(big.amount(0), i64::from(i32::MAX));
        assert_eq!(count(&big_counter), 1);
        assert_eq!(big.insert(0, "mekanism:oxygen", 10, false), 10);
        assert_eq!(big.amount(0), i64::from(i32::MAX) + 10);
        assert_eq!(count(&big_counter), 2);
        assert_eq!(big.extract(0, "mekanism:oxygen", 5, false), 5);
        assert_eq!(big.amount(0), i64::from(i32::MAX) + 5);
        assert_eq!(count(&big_counter), 3);
    }

    #[test]
    fn mekanism_storage_set_snapshot_restore_nbt_display_color_and_port() {
        let registry = test_registry();
        let (counter, callback) = counter();
        let storage = mekanism_storage(Some(&storage_config()), callback, registry.clone());

        assert!(!storage.set(99, "mekanism:hydrogen", 10));
        assert_eq!(count(&counter), 0);
        // `set` nao limita a capacidade nem consulta o filtro do tanque.
        assert!(storage.set(0, "mekanism:hydrogen", 500));
        assert_eq!(storage.amount(0), 500);
        assert_eq!(storage.resource_id(0), "mekanism:hydrogen");
        assert_eq!(count(&counter), 1);
        assert!(!storage.set(0, "mekanism:hydrogen", 500));
        assert_eq!(count(&counter), 1);
        assert!(storage.set(0, "mekanism:oxygen", 25));
        assert_eq!(storage.resource_id(0), "mekanism:oxygen");
        assert_eq!(count(&counter), 2);
        // Id desconhecido/empty ou amount <= 0 limpa o tanque.
        assert!(storage.set(0, "mekanism:unknown", 10));
        assert_eq!(storage.amount(0), 0);
        assert_eq!(storage.resource_id(0), "");
        assert_eq!(count(&counter), 3);
        assert!(!storage.set(0, "mekanism:unknown", 10));
        assert_eq!(count(&counter), 3);
        assert!(storage.set(1, "minecraft:water", 12));
        assert_eq!(storage.resource_id(1), "minecraft:water");
        assert!(storage.set(1, "mekanism:empty", 5));
        assert_eq!(storage.amount(1), 0);
        assert_eq!(storage.resource_id(1), "");
        assert_eq!(count(&counter), 5);
        assert!(storage.set(2, "mekanism:oxygen", 7));
        assert!(storage.set(2, "mekanism:oxygen", -3));
        assert_eq!(storage.amount(2), 0);
        assert_eq!(count(&counter), 7);
        // `set` aceita id fora do filtro do tanque.
        assert!(storage.set(3, "mekanism:oxygen", 7));
        assert_eq!(storage.resource_id(3), "mekanism:oxygen");
        assert_eq!(storage.amount(3), 7);
        assert_eq!(count(&counter), 8);

        assert_eq!(
            storage.snapshot(),
            vec![
                stored("chemical", "tank_a", "", 0),
                stored("chemical", "tank_b", "", 0),
                stored("chemical", "tank_c", "", 0),
                stored("chemical", "tank_d", "mekanism:oxygen", 7),
            ]
        );
        assert!(storage.set(0, "mekanism:hydrogen", 30));
        assert!(storage.set(2, "mekanism:oxygen", 7));
        assert_eq!(
            storage.snapshot(),
            vec![
                stored("chemical", "tank_a", "mekanism:hydrogen", 30),
                stored("chemical", "tank_b", "", 0),
                stored("chemical", "tank_c", "mekanism:oxygen", 7),
                stored("chemical", "tank_d", "mekanism:oxygen", 7),
            ]
        );
        let before = count(&counter);
        // `restore` casa por tank id e reusa `set`; tanque inexistente ignora.
        storage.restore(&[
            stored("chemical", "missing", "mekanism:hydrogen", 5),
            stored("chemical", "tank_b", "minecraft:water", 12),
            stored("chemical", "tank_a", "mekanism:unknown", 9),
            stored("chemical", "tank_a", "mekanism:hydrogen", 4),
        ]);
        assert_eq!(storage.amount(0), 4);
        assert_eq!(storage.resource_id(0), "mekanism:hydrogen");
        assert_eq!(storage.amount(1), 12);
        assert_eq!(storage.resource_id(1), "minecraft:water");
        assert_eq!(count(&counter), before + 3);

        let mut out = Compound::new();
        storage.serialize(&mut out);
        let Some(Tag::Compound(tank0)) = compound_get(&out, "Tank0") else {
            panic!("Tank0 missing");
        };
        assert_eq!(
            compound_get(tank0, "id"),
            Some(&Tag::String("mekanism:hydrogen".into()))
        );
        assert_eq!(compound_get(tank0, "amount"), Some(&Tag::Int(4)));
        for index in 1..4 {
            assert!(compound_get(&out, &format!("Tank{index}")).is_some());
        }
        // Tanque vazio e' omitido.
        assert!(storage.set(0, "", 0));
        let mut out = Compound::new();
        storage.serialize(&mut out);
        assert!(compound_get(&out, "Tank0").is_none());
        assert!(compound_get(&out, "Tank1").is_some());

        // Deserialize: le `TankN` com tags numericas variadas e valida id.
        let (deser_counter, deser_callback) = super::test_support::counter();
        let deser = mekanism_storage(Some(&storage_config()), deser_callback, registry.clone());
        let input = Tag::compound([
            (
                "Tank0",
                Tag::compound([
                    ("id", Tag::String("mekanism:oxygen".into())),
                    ("amount", Tag::Long(0x1_0000_0005)),
                ]),
            ),
            (
                "Tank1",
                Tag::compound([
                    ("id", Tag::String("minecraft:water".into())),
                    ("amount", Tag::Double(2.9f64.to_bits())),
                ]),
            ),
            (
                "Tank2",
                Tag::compound([
                    ("id", Tag::String("water".into())),
                    ("amount", Tag::Byte(7)),
                ]),
            ),
            (
                "Tank3",
                Tag::compound([
                    ("id", Tag::String("mekanism:hydrogen".into())),
                    ("amount", Tag::Float(1.9f32.to_bits())),
                ]),
            ),
        ]);
        let Tag::Compound(input) = input else {
            unreachable!()
        };
        deser.deserialize(&input);
        assert_eq!(deser.amount(0), 5);
        assert_eq!(deser.resource_id(0), "mekanism:oxygen");
        assert_eq!(deser.amount(1), 2);
        assert_eq!(deser.resource_id(1), "minecraft:water");
        assert_eq!(deser.amount(2), 7);
        // Id de entrada nao canonico resolve para o canonico do registro.
        assert_eq!(deser.resource_id(2), "minecraft:water");
        assert_eq!(deser.amount(3), 1);
        assert_eq!(deser.resource_id(3), "mekanism:hydrogen");
        assert_eq!(count(&deser_counter), 4);

        assert_eq!(deser.display_name(0), Text::literal("Oxygen"));
        assert_eq!(deser.color(0), 0xFF00_00FF);
        assert_eq!(deser.display_name(1), Text::literal("Water"));
        assert_eq!(deser.color(1), 0xFF00_00AA);
        assert_eq!(deser.display_name(2), Text::literal("Water"));
        assert_eq!(deser.color(2), 0xFF00_00AA);
        assert_eq!(deser.display_name(3), Text::literal("Hydrogen"));
        assert_eq!(deser.color(3), 0xFF00_FF00);

        // Entradas invalidas limpam o tanque (id desconhecido/empty,
        // quantidade <= 0, tag nao numerica).
        let invalid = Tag::compound([
            (
                "Tank0",
                Tag::compound([
                    ("id", Tag::String("mekanism:unknown".into())),
                    ("amount", Tag::Int(5)),
                ]),
            ),
            (
                "Tank1",
                Tag::compound([
                    ("id", Tag::String("mekanism:empty".into())),
                    ("amount", Tag::Int(5)),
                ]),
            ),
            (
                "Tank2",
                Tag::compound([
                    ("id", Tag::String("mekanism:oxygen".into())),
                    ("amount", Tag::Int(0)),
                ]),
            ),
            (
                "Tank3",
                Tag::compound([
                    ("id", Tag::String("mekanism:hydrogen".into())),
                    ("amount", Tag::String("5".into())),
                ]),
            ),
        ]);
        let Tag::Compound(invalid) = invalid else {
            unreachable!()
        };
        deser.deserialize(&invalid);
        for index in 0..4 {
            assert_eq!(deser.amount(index), 0);
            assert_eq!(deser.resource_id(index), "");
            assert_eq!(deser.display_name(index), Text::default());
            assert_eq!(deser.color(index), CHEMICAL_WHITE);
        }
        assert_eq!(count(&deser_counter), 8);
        // Nada mudou: set vira no-op e nao notifica.
        deser.deserialize(&Compound::new());
        assert_eq!(count(&deser_counter), 8);

        let mixed = Tag::compound([
            ("Tank0", Tag::Int(1)),
            (
                "Tank1",
                Tag::compound([
                    ("id", Tag::String("mekanism:hydrogen".into())),
                    ("amount", Tag::Double((-0.5f64).to_bits())),
                ]),
            ),
            (
                "Tank2",
                Tag::compound([
                    ("id", Tag::String(" hydrogen".into())),
                    ("amount", Tag::Int(3)),
                ]),
            ),
            (
                "Tank3",
                Tag::compound([
                    ("id", Tag::String("mekanism:hydrogen".into())),
                    ("amount", Tag::Int(3)),
                ]),
            ),
        ]);
        let Tag::Compound(mixed) = mixed else {
            unreachable!()
        };
        deser.deserialize(&mixed);
        assert_eq!(deser.amount(0), 0);
        assert_eq!(deser.amount(1), 0);
        assert_eq!(deser.amount(2), 0);
        assert_eq!(deser.amount(3), 3);
        assert_eq!(deser.resource_id(3), "mekanism:hydrogen");
        assert_eq!(count(&deser_counter), 9);
        assert_eq!(deser.display_name(3), Text::literal("Hydrogen"));
        assert_eq!(deser.color(3), 0xFF00_FF00);
        assert_eq!(deser.display_name(0), Text::default());
        assert_eq!(deser.color(0), CHEMICAL_WHITE);
        // Indices fora da faixa caem no default do backend.
        assert_eq!(deser.display_name(99), Text::default());
        assert_eq!(deser.color(99), CHEMICAL_WHITE);
        let state = block_state();
        for index in [0, 3, 99] {
            assert!(deser.allows_port(
                index,
                &TestBlockQuery { tag: true },
                'n',
                state,
                StructureRotation::None
            ));
            assert!(deser.allows_port(
                index,
                &TestBlockQuery { tag: false },
                'x',
                state,
                StructureRotation::None
            ));
        }

        // Serialize limita amount > i32::MAX a i32::MAX (Int).
        let (clamp_counter, clamp_callback) = super::test_support::counter();
        let clamp = mekanism_storage(
            Some(&json!([{"id": "big", "capacity": 5_000_000_000_i64}])),
            clamp_callback,
            registry.clone(),
        );
        assert!(clamp.set(0, "mekanism:hydrogen", 5_000_000_000_i64));
        let mut out = Compound::new();
        clamp.serialize(&mut out);
        let Some(Tag::Compound(big)) = compound_get(&out, "Tank0") else {
            panic!("Tank0 missing");
        };
        assert_eq!(compound_get(big, "id"), Some(&Tag::String("mekanism:hydrogen".into())));
        assert_eq!(compound_get(big, "amount"), Some(&Tag::Int(i32::MAX)));
        assert_eq!(count(&clamp_counter), 1);

        // Backend direto: defaults espaco/per_resource e display/color.
        let (direct_counter, direct_callback) = super::test_support::counter();
        let direct = MekanismChemicalBackend::new(
            Some(&json!([{"id": "only", "capacity": 10}])),
            direct_callback,
            registry,
        );
        assert!(!direct.per_resource_space());
        assert!(!direct.requires_space_to_start());
        assert_eq!(direct.space(0, "mekanism:hydrogen"), None);
        assert_eq!(direct.space(99, "x"), None);
        assert_eq!(direct.insert(0, "mekanism:hydrogen", 4, false), 4);
        assert_eq!(direct.amount(0), 4);
        let hooks = ResourceStorageHooks::default();
        assert_eq!(
            direct.display_name(0, &hooks),
            Some(Text::literal("Hydrogen"))
        );
        assert_eq!(direct.color(0, &hooks), Some(0xFF00_FF00));
        assert_eq!(direct.display_name(99, &hooks), Some(Text::default()));
        assert_eq!(direct.color(99, &hooks), Some(CHEMICAL_WHITE));
        assert!(!direct.set(1, "mekanism:hydrogen", 1));
        assert_eq!(count(&direct_counter), 1);
    }

    #[test]
    fn mekanism_codecs_require_chemical_validate_registry_and_encode() {
        let registry = test_registry();
        let input = MekanismIngredientCodec {
            registry: Arc::clone(&registry),
        };
        let output = MekanismOutputCodec {
            registry: Arc::clone(&registry),
        };

        let decoded = input
            .decode(
                &json_object(json!({"chemical": "mekanism:hydrogen", "amount": 5})),
                "test",
            )
            .expect("valid chemical input");
        assert_eq!(
            decoded,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: CHEMICAL_KIND.into(),
                id: "mekanism:hydrogen".into(),
                amount: 5,
            })
        );
        // Sucesso preserva o id original (`water`, nao `minecraft:water`).
        let decoded = input
            .decode(
                &json_object(json!({"chemical": "water", "amount": 5})),
                "test",
            )
            .expect("non-canonical input id preserved");
        assert_eq!(
            decoded,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: CHEMICAL_KIND.into(),
                id: "water".into(),
                amount: 5,
            })
        );
        // Id vazio e' aceito pelo construtor Resource (pula validate).
        let decoded = input
            .decode(
                &json_object(json!({"chemical": "", "amount": 5})),
                "test",
            )
            .expect("empty id accepted");
        assert_eq!(
            decoded,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: CHEMICAL_KIND.into(),
                id: String::new(),
                amount: 5,
            })
        );
        // `mekanism:empty` esta no registro e validate aceita.
        let decoded = input
            .decode(
                &json_object(json!({"chemical": "mekanism:empty", "amount": 5})),
                "test",
            )
            .expect("empty chemical id validates");
        assert_eq!(
            decoded,
            RecipeIngredient::Resource(ResourceIngredient {
                kind: CHEMICAL_KIND.into(),
                id: "mekanism:empty".into(),
                amount: 5,
            })
        );

        assert_eq!(
            input.decode(&json_object(json!({"amount": 5})), "test").unwrap_err(),
            "test: missing field 'chemical'"
        );
        assert_eq!(
            input
                .decode(&json_object(json!({"chemical": 5, "amount": 5})), "test")
                .unwrap_err(),
            "test.chemical: expected string"
        );
        assert_eq!(
            input
                .decode(&json_object(json!({"chemical": "mekanism:hydrogen"})), "test")
                .unwrap_err(),
            "test: missing field 'amount'"
        );
        assert!(input
            .decode(
                &json_object(json!({"chemical": "mekanism:hydrogen", "amount": 0})),
                "test"
            )
            .unwrap_err()
            .contains("test.amount"));
        assert_eq!(
            input
                .decode(
                    &json_object(json!({"chemical": "mekanism:hydrogen", "amount": "5"})),
                    "test"
                )
                .unwrap_err(),
            "test.amount: expected int"
        );
        assert_eq!(
            input
                .decode(
                    &json_object(json!({"chemical": "mekanism:hydrogen", "amount": 2.5})),
                    "test"
                )
                .unwrap_err(),
            "test.amount: expected int"
        );
        assert_eq!(
            input
                .decode(
                    &json_object(json!({"chemical": "mekanism:hydrogen", "amount": 5_000_000_000_i64})),
                    "test"
                )
                .unwrap_err(),
            "test.amount: int out of range"
        );
        assert_eq!(
            input
                .decode(
                    &json_object(json!({"chemical": "mekanism:unknown", "amount": 5})),
                    "test"
                )
                .unwrap_err(),
            "test: Unknown chemical: mekanism:unknown"
        );
        assert_eq!(
            input
                .decode(&json_object(json!({"chemical": "!!", "amount": 5})), "test")
                .unwrap_err(),
            "test: Invalid chemical id: !!"
        );
        assert_eq!(
            input
                .decode(
                    &json_object(json!({"chemical": "hydrogen", "amount": 5})),
                    "test"
                )
                .unwrap_err(),
            "test: Unknown chemical: hydrogen"
        );

        let encoded = input.encode(&RecipeIngredient::Resource(ResourceIngredient {
            kind: CHEMICAL_KIND.into(),
            id: "mekanism:hydrogen".into(),
            amount: 7,
        }));
        assert_eq!(encoded.len(), 2);
        assert_eq!(
            encoded.get("chemical"),
            Some(&Value::String("mekanism:hydrogen".into()))
        );
        assert_eq!(encoded.get("amount"), Some(&Value::from(7)));
        let encoded = input.encode(&RecipeIngredient::Resource(ResourceIngredient {
            kind: CHEMICAL_KIND.into(),
            id: String::new(),
            amount: 1,
        }));
        assert_eq!(encoded.get("chemical"), Some(&Value::String(String::new())));
        assert!(input.encode(&RecipeIngredient::Energy(1)).is_empty());

        let decoded = output
            .decode(
                &json_object(json!({"chemical": "mekanism:oxygen", "amount": 3})),
                "test",
            )
            .expect("default output");
        assert_eq!(
            decoded,
            RecipeOutput::Resource(ResourceOutput {
                kind: CHEMICAL_KIND.into(),
                id: "mekanism:oxygen".into(),
                amount: 3,
                tank: String::new(),
                chance: 1.0,
            })
        );
        let decoded = output
            .decode(
                &json_object(json!({
                    "chemical": "mekanism:oxygen",
                    "amount": 3,
                    "tank": "  main  ",
                    "chance": 0.25
                })),
                "test",
            )
            .expect("full output");
        assert_eq!(
            decoded,
            RecipeOutput::Resource(ResourceOutput {
                kind: CHEMICAL_KIND.into(),
                id: "mekanism:oxygen".into(),
                amount: 3,
                tank: "main".into(),
                chance: 0.25,
            })
        );

        assert_eq!(
            output.decode(&json_object(json!({"amount": 3})), "test").unwrap_err(),
            "test: missing field 'chemical'"
        );
        assert_eq!(
            output
                .decode(&json_object(json!({"chemical": "mekanism:oxygen", "amount": 3, "tank": 5})), "test")
                .unwrap_err(),
            "test.tank: expected string"
        );
        assert_eq!(
            output
                .decode(&json_object(json!({"chemical": "mekanism:oxygen", "amount": 3, "chance": "0.5"})), "test")
                .unwrap_err(),
            "test.chance: expected number"
        );
        assert_eq!(
            output
                .decode(&json_object(json!({"chemical": "mekanism:oxygen", "amount": 3, "chance": 2.0})), "test")
                .unwrap_err(),
            "test.chance: chance must be between 0 and 1"
        );
        // Ordem do decode: tank/chance antes de validateResourceId.
        assert_eq!(
            output
                .decode(
                    &json_object(json!({"chemical": "mekanism:unknown", "amount": 3, "tank": 5})),
                    "test"
                )
                .unwrap_err(),
            "test.tank: expected string"
        );
        assert_eq!(
            output
                .decode(&json_object(json!({"chemical": "mekanism:unknown", "amount": 3})), "test")
                .unwrap_err(),
            "test: Unknown chemical: mekanism:unknown"
        );
        assert_eq!(
            output
                .decode(&json_object(json!({"chemical": "!!", "amount": 3})), "test")
                .unwrap_err(),
            "test: Invalid chemical id: !!"
        );

        let encoded = output.encode(&RecipeOutput::Resource(ResourceOutput {
            kind: CHEMICAL_KIND.into(),
            id: "mekanism:oxygen".into(),
            amount: 3,
            tank: String::new(),
            chance: 1.0,
        }));
        assert_eq!(encoded.len(), 2);
        assert_eq!(
            encoded.get("chemical"),
            Some(&Value::String("mekanism:oxygen".into()))
        );
        assert_eq!(encoded.get("amount"), Some(&Value::from(3)));
        let encoded = output.encode(&RecipeOutput::Resource(ResourceOutput {
            kind: CHEMICAL_KIND.into(),
            id: "mekanism:oxygen".into(),
            amount: 3,
            tank: "main".into(),
            chance: 0.25,
        }));
        assert_eq!(encoded.len(), 4);
        assert_eq!(encoded.get("tank"), Some(&Value::String("main".into())));
        assert_eq!(encoded.get("chance").and_then(Value::as_f64), Some(0.25));
        assert!(output
            .encode(&RecipeOutput::Energy(crate::recipes::EnergyOutput {
                amount: 1,
                chance: 1.0,
            }))
            .is_empty());
    }

    #[test]
    fn mekanism_resource_type_empty_registry_and_with_registry() {
        let empty = MekanismResourceType::new();
        assert_eq!(empty.id(), CHEMICAL_KIND);
        assert_eq!(empty.describe_tanks(Some(&storage_config())).len(), 4);
        assert!(empty.describe_tanks(None).is_empty());
        assert_eq!(
            empty.validate_resource_id("mekanism:hydrogen"),
            Err("Unknown chemical: mekanism:hydrogen".to_string())
        );
        assert_eq!(
            empty.validate_resource_id("!!"),
            Err("Invalid chemical id: !!".to_string())
        );
        assert_eq!(empty.display_name("mekanism:hydrogen"), Text::default());
        assert_eq!(empty.color("mekanism:hydrogen"), CHEMICAL_WHITE);

        let (counter, callback) = counter();
        let storage = empty.create_storage(
            &base_definition(),
            Some(&json!([{"id": "t", "capacity": 10}])),
            callback,
        );
        assert_eq!(storage.size(), 1);
        assert!(!storage.accepts(0, "mekanism:hydrogen"));
        assert_eq!(storage.insert(0, "mekanism:hydrogen", 5, false), 0);
        assert!(!storage.set(0, "mekanism:hydrogen", 5));
        assert_eq!(storage.amount(0), 0);
        assert_eq!(storage.display_name(0), Text::default());
        assert_eq!(storage.color(0), CHEMICAL_WHITE);
        assert_eq!(count(&counter), 0);
        assert_eq!(
            empty
                .ingredient_codec()
                .decode(
                    &json_object(json!({"chemical": "mekanism:hydrogen", "amount": 1})),
                    "test"
                )
                .unwrap_err(),
            "test: Unknown chemical: mekanism:hydrogen"
        );
        assert_eq!(
            empty
                .output_codec()
                .decode(
                    &json_object(json!({"chemical": "mekanism:hydrogen", "amount": 1})),
                    "test"
                )
                .unwrap_err(),
            "test: Unknown chemical: mekanism:hydrogen"
        );

        let registry = test_registry();
        let type_ = MekanismResourceType::with_registry(registry);
        assert_eq!(type_.id(), CHEMICAL_KIND);
        assert_eq!(
            type_.validate_resource_id("water"),
            Ok("water".to_string())
        );
        assert_eq!(
            type_.validate_resource_id("mekanism:hydrogen"),
            Ok("mekanism:hydrogen".to_string())
        );
        assert_eq!(
            type_.display_name("mekanism:hydrogen"),
            Text::literal("Hydrogen")
        );
        assert_eq!(type_.color("mekanism:oxygen"), 0xFF00_00FF);
        assert_eq!(
            type_.describe_tanks(Some(&json!({"tanks": [{"id": "a", "capacity": 5}]}))),
            vec![ResourceTankInfo::new("a", 5)]
        );
        let (counter, callback) = super::test_support::counter();
        let storage = type_.create_storage(
            &base_definition(),
            Some(&json!([{"id": "t", "capacity": 20}])),
            callback,
        );
        assert_eq!(storage.insert(0, "mekanism:hydrogen", 8, false), 8);
        assert_eq!(storage.amount(0), 8);
        assert_eq!(storage.display_name(0), Text::literal("Hydrogen"));
        assert_eq!(storage.color(0), 0xFF00_FF00);
        assert_eq!(count(&counter), 1);
        assert_eq!(
            type_
                .ingredient_codec()
                .decode(
                    &json_object(json!({"chemical": "mekanism:oxygen", "amount": 2})),
                    "test"
                )
                .expect("type input"),
            RecipeIngredient::Resource(ResourceIngredient {
                kind: CHEMICAL_KIND.into(),
                id: "mekanism:oxygen".into(),
                amount: 2,
            })
        );
        assert_eq!(
            type_
                .output_codec()
                .decode(
                    &json_object(json!({"chemical": "mekanism:oxygen", "amount": 2})),
                    "test"
                )
                .expect("type output"),
            RecipeOutput::Resource(ResourceOutput {
                kind: CHEMICAL_KIND.into(),
                id: "mekanism:oxygen".into(),
                amount: 2,
                tank: String::new(),
                chance: 1.0,
            })
        );
    }

    #[test]
    fn mekanism_backend_insert_is_thread_safe() {
        let (counter, callback) = counter();
        let storage = mekanism_storage(
            Some(&json!([{"id": "shared", "capacity": 100}])),
            callback,
            test_registry(),
        );
        let mut handles = Vec::new();
        for _ in 0..8 {
            let storage = storage.clone();
            handles.push(std::thread::spawn(move || {
                assert_eq!(storage.insert(0, "mekanism:hydrogen", 1, false), 1);
            }));
        }
        for handle in handles {
            handle.join().expect("thread joined");
        }
        assert_eq!(storage.amount(0), 8);
        assert_eq!(storage.resource_id(0), "mekanism:hydrogen");
        assert_eq!(count(&counter), 8);
    }

    #[test]
    fn builtin_resource_types_registers_the_three_addon_kinds() {
        let types = builtin_resource_types();
        assert_eq!(types.len(), 3);
        let keys: Vec<&str> = types.keys().map(String::as_str).collect();
        assert_eq!(keys, vec![CHEMICAL_KIND, ESSENTIA_KIND, MANA_KIND]);
        assert_eq!(types[CHEMICAL_KIND].id(), CHEMICAL_KIND);
        assert_eq!(types[ESSENTIA_KIND].id(), ESSENTIA_KIND);
        assert_eq!(types[MANA_KIND].id(), MANA_KIND);

        assert_eq!(
            types[MANA_KIND].describe_tanks(Some(&json!({"capacity": 10}))),
            vec![ResourceTankInfo::new("mana", 10)]
        );
        assert_eq!(
            types[MANA_KIND].validate_resource_id(""),
            Ok("mana".to_string())
        );
        assert_eq!(types[MANA_KIND].color("x"), MANA_COLOR);
        assert_eq!(
            types[ESSENTIA_KIND].describe_tanks(None),
            vec![ResourceTankInfo::new("jars", i64::from(i32::MAX))]
        );
        assert_eq!(
            types[ESSENTIA_KIND].validate_resource_id("thaumaturge:ignis"),
            Ok("thaumaturge:ignis".to_string())
        );
        assert_eq!(types[ESSENTIA_KIND].color("x"), 0xFFFF_FFFF);
        assert_eq!(
            types[CHEMICAL_KIND].describe_tanks(Some(&json!([{"id": "hydrogen", "capacity": 100}]))),
            vec![ResourceTankInfo::new("hydrogen", 100)]
        );
        assert_eq!(
            types[CHEMICAL_KIND].validate_resource_id("mekanism:hydrogen"),
            Err("Unknown chemical: mekanism:hydrogen".to_string())
        );
        assert_eq!(types[CHEMICAL_KIND].color("x"), CHEMICAL_WHITE);

        let (counter, callback) = counter();
        let mana = types[MANA_KIND].create_storage(&base_definition(), None, callback.clone());
        assert_eq!(mana.kind(), MANA_KIND);
        assert_eq!(mana.size(), 1);
        assert_eq!(mana.capacity(0), MANA_DEFAULT_CAPACITY);
        assert_eq!(mana.tank_id(0), MANA_TANK_ID);
        let essentia = types[ESSENTIA_KIND].create_storage(&base_definition(), None, callback.clone());
        assert_eq!(essentia.kind(), ESSENTIA_KIND);
        assert_eq!(essentia.size(), 1);
        assert_eq!(essentia.capacity(0), i64::from(i32::MAX));
        assert!(essentia.snapshot().is_empty());
        let chemical = types[CHEMICAL_KIND].create_storage(
            &base_definition(),
            Some(&json!([{"id": "tank", "capacity": 15}])),
            callback,
        );
        assert_eq!(chemical.kind(), CHEMICAL_KIND);
        assert_eq!(chemical.size(), 1);
        assert_eq!(chemical.capacity(0), 15);
        assert!(!chemical.accepts(0, "mekanism:hydrogen"));
        assert_eq!(count(&counter), 0);
    }
}
