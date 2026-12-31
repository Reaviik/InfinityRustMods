//! Decodificacao e validacao das definicoes de multiblock.
//!
//! Espelha `MultiblockDefinitionLoader` (codecs de `schema_version` a
//! `pattern`/`motions`), `MultiblockPattern.Builder`, `MultiblockDefinition.Builder`,
//! `ItemSlot`/`FluidTank`/`EnergyCapability`/`MultiblockUpgrade`/`MultiblockMotion`
//! e o `MultiblockAddons.get` dos kinds de recurso de `capabilities` (cada
//! kind precisa de um `MultiblockResourceType` registrado; `describeTanks`
//! preenche `definition.resource_tanks`).
//!
//! O `prepare` do reload nao recebe `Host`; por isso o parse usa um
//! [`RegistrySnapshot`] capturado no registro do listener.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use mod_api::{Direction, Host, HostBlockStates, Identifier};

use super::super::config;
use super::layout::MultiblockMenuLayout;
use super::types::*;

pub const DEFAULT_DAMAGE_SOURCE: &str = "minecraft:generic";
const MAX_JSON_INT: i64 = i32::MAX as i64;

/// Fatos de registro usados na validacao das definicoes, capturados no
/// registro do listener (fase Reloading, leituras `Metadata`).
#[derive(Clone, Debug, Default)]
pub struct RegistrySnapshot {
    pub blocks: HashSet<String>,
    /// bloco -> propriedade -> valores legais
    pub block_properties: HashMap<String, HashMap<String, Vec<String>>>,
    pub items: HashSet<String>,
}

#[derive(Default)]
struct CandidateIds {
    blocks: HashSet<String>,
    /// Blocos usados em matchers com `state` (precisam das propriedades).
    blocks_with_state: HashSet<String>,
    items: HashSet<String>,
}

fn add_candidate_id(out: &mut HashSet<String>, text: &str) -> Option<String> {
    if text.starts_with('#') {
        return None;
    }
    let identifier = Identifier::parse(text).ok()?;
    let id = identifier.to_string();
    out.insert(id.clone());
    Some(id)
}

fn collect_matcher_candidate(out: &mut CandidateIds, value: &mod_api::serde_json::Value) {
    match value {
        mod_api::serde_json::Value::String(text) => {
            add_candidate_id(&mut out.blocks, text);
        }
        mod_api::serde_json::Value::Object(map) => {
            if let Some(mod_api::serde_json::Value::String(block)) = map.get("block") {
                if let Some(id) = add_candidate_id(&mut out.blocks, block) {
                    if let Some(mod_api::serde_json::Value::Object(state)) = map.get("state") {
                        if !state.is_empty() {
                            out.blocks_with_state.insert(id);
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

/// Coleta apenas os ids que o parse realmente valida contra o registro
/// (matchers de bloco, filtros de item e portas), em vez de varrer todas as
/// strings do JSON (texturas, nomes de propriedades, cores etc.). Cada id
/// diferente custa uma chamada de host, e o hook tem um orcamento curto.
fn collect_candidate_ids(files: &BTreeMap<String, JsonObject>) -> CandidateIds {
    let mut out = CandidateIds::default();
    for file in files.values() {
        if let Some(mod_api::serde_json::Value::Object(pattern)) = file.get("pattern") {
            if let Some(mod_api::serde_json::Value::Object(matchers)) = pattern.get("matchers") {
                for value in matchers.values() {
                    collect_matcher_candidate(&mut out, value);
                }
            }
        }
        if let Some(mod_api::serde_json::Value::Object(upgrades)) = file.get("upgrades") {
            if let Some(mod_api::serde_json::Value::Array(boosters)) = upgrades.get("boosters") {
                for booster in boosters {
                    if let Some(obj) = booster.as_object() {
                        if let Some(matcher) = obj.get("matcher") {
                            collect_matcher_candidate(&mut out, matcher);
                        }
                    }
                }
            }
        }
        if let Some(mod_api::serde_json::Value::Array(slots)) = file.get("item_slots") {
            for slot in slots {
                if let Some(obj) = slot.as_object() {
                    if let Some(mod_api::serde_json::Value::String(filter)) = obj.get("filter") {
                        add_candidate_id(&mut out.items, filter);
                    }
                }
            }
        }
        if let Some(mod_api::serde_json::Value::Object(capabilities)) = file.get("capabilities") {
            if let Some(mod_api::serde_json::Value::Array(fluids)) = capabilities.get("fluids") {
                for fluid in fluids {
                    if let Some(obj) = fluid.as_object() {
                        if let Some(mod_api::serde_json::Value::String(port)) = obj.get("port") {
                            if port.encode_utf16().count() != 1 {
                                add_candidate_id(&mut out.blocks, port);
                            }
                        }
                    }
                }
            }
        }
        if let Some(mod_api::serde_json::Value::Object(ports)) = file.get("capability_ports") {
            for value in ports.values() {
                if let Some(list) = value.as_array() {
                    for entry in list {
                        if let Some(selector) = entry.as_str() {
                            if selector.encode_utf16().count() != 1 {
                                add_candidate_id(&mut out.blocks, selector);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// Coleta incremental dos fatos de registro usados no parse.
///
/// Cada consulta ao host (`block_key`, `block_states().definition`,
/// `item_key`) e' contada; o hook do wasm tem um orcamento curto (~100 ms de
/// CPU) e uma unica chamada de hook com dezenas de consultas ja estoura. Por
/// isso o trabalho e' fatiado em [`Self::step`], chamado varias vezes (uma
/// por tick agendado) com uma cota pequena de consultas por vez.
pub struct RegistrySnapshotBuilder {
    files: BTreeMap<String, JsonObject>,
    block_ids: Vec<String>,
    state_ids: Vec<String>,
    item_ids: Vec<String>,
    block_pos: usize,
    state_pos: usize,
    item_pos: usize,
    block_keys: HashMap<String, mod_api::BlockKey>,
    blocks: HashSet<String>,
    block_properties: HashMap<String, HashMap<String, Vec<String>>>,
    items: HashSet<String>,
    total_calls: usize,
    done_calls: usize,
}

impl RegistrySnapshotBuilder {
    pub fn new(files: BTreeMap<String, JsonObject>) -> Self {
        let candidates = collect_candidate_ids(&files);
        let mut block_ids: Vec<String> = candidates.blocks.into_iter().collect();
        block_ids.sort();
        let mut state_ids: Vec<String> = candidates
            .blocks_with_state
            .into_iter()
            .filter(|id| block_ids.binary_search(id).is_ok())
            .collect();
        state_ids.sort();
        let mut item_ids: Vec<String> = candidates.items.into_iter().collect();
        item_ids.sort();
        let total_calls = block_ids.len() + state_ids.len() + item_ids.len();
        Self {
            files,
            block_ids,
            state_ids,
            item_ids,
            block_pos: 0,
            state_pos: 0,
            item_pos: 0,
            block_keys: HashMap::new(),
            blocks: HashSet::new(),
            block_properties: HashMap::new(),
            items: HashSet::new(),
            total_calls,
            done_calls: 0,
        }
    }

    pub fn files(&self) -> &BTreeMap<String, JsonObject> {
        &self.files
    }

    pub fn into_files(self) -> BTreeMap<String, JsonObject> {
        self.files
    }

    pub fn total_calls(&self) -> usize {
        self.total_calls
    }

    pub fn done_calls(&self) -> usize {
        self.done_calls
    }

    /// Executa ate `quota` chamadas de host. Retorna `true` quando nao ha mais
    /// nada a consultar.
    pub fn step(&mut self, host: &dyn Host, quota: usize) -> bool {
        let states = host.block_states();
        let mut calls = 0usize;
        while calls < quota {
            if self.block_pos < self.block_ids.len() {
                let id = self.block_ids[self.block_pos].clone();
                self.block_pos += 1;
                if let Some(key) = host.block_key(&id) {
                    self.block_keys.insert(id.clone(), key);
                    self.blocks.insert(id);
                }
                calls += 1;
                self.done_calls += 1;
                continue;
            }
            if self.state_pos < self.state_ids.len() {
                let id = self.state_ids[self.state_pos].clone();
                self.state_pos += 1;
                if let Some(key) = self.block_keys.get(&id).copied() {
                    calls += 1;
                    self.done_calls += 1;
                    if let Some(definition) = states.definition(key) {
                        if !definition.is_empty() {
                            let mut properties = HashMap::with_capacity(definition.len());
                            for property in definition {
                                properties.insert(property.name, property.values);
                            }
                            self.block_properties.insert(id, properties);
                        }
                    }
                }
                continue;
            }
            if self.item_pos < self.item_ids.len() {
                let id = self.item_ids[self.item_pos].clone();
                self.item_pos += 1;
                calls += 1;
                self.done_calls += 1;
                if let Ok(identifier) = Identifier::parse(&id) {
                    if host.item_key(&identifier).is_some() {
                        self.items.insert(id);
                    }
                }
                continue;
            }
            return true;
        }
        self.is_done()
    }

    pub fn is_done(&self) -> bool {
        self.block_pos >= self.block_ids.len()
            && self.state_pos >= self.state_ids.len()
            && self.item_pos >= self.item_ids.len()
    }

    pub fn finish(self) -> RegistrySnapshot {
        RegistrySnapshot {
            blocks: self.blocks,
            block_properties: self.block_properties,
            items: self.items,
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers JSON (Codec do DFU sobre JsonOps)
// ---------------------------------------------------------------------------

type Json = mod_api::serde_json::Value;
type JsonObject = mod_api::serde_json::Map<String, Json>;

fn read_object<'a>(value: &'a Json, what: &str) -> Result<&'a JsonObject, String> {
    match value {
        Json::Object(map) => Ok(map),
        _ => Err(format!("{what}: expected object")),
    }
}

fn read_array<'a>(value: &'a Json, what: &str) -> Result<&'a Vec<Json>, String> {
    match value {
        Json::Array(list) => Ok(list),
        _ => Err(format!("{what}: expected list")),
    }
}

fn read_string(value: &Json, what: &str) -> Result<String, String> {
    match value {
        Json::String(text) => Ok(text.clone()),
        _ => Err(format!("{what}: expected string")),
    }
}

fn read_bool(value: &Json, what: &str) -> Result<bool, String> {
    match value {
        Json::Bool(flag) => Ok(*flag),
        _ => Err(format!("{what}: expected boolean")),
    }
}

fn read_i32(value: &Json, what: &str) -> Result<i32, String> {
    match value {
        Json::Number(number) => {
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

fn read_i32_range(value: &Json, what: &str, min: i32, max: i32) -> Result<i32, String> {
    let parsed = read_i32(value, what)?;
    if parsed < min || parsed > max {
        return Err(format!(
            "{what}: value {parsed} outside range {min}..{max}"
        ));
    }
    Ok(parsed)
}

fn read_f64(value: &Json, what: &str) -> Result<f64, String> {
    match value {
        Json::Number(number) => number
            .as_f64()
            .ok_or_else(|| format!("{what}: expected number")),
        _ => Err(format!("{what}: expected number")),
    }
}

fn read_identifier(value: &Json, what: &str) -> Result<String, String> {
    let text = read_string(value, what)?;
    parse_identifier(&text)
}

fn parse_identifier(text: &str) -> Result<String, String> {
    Identifier::parse(text)
        .map(|id| id.to_string())
        .map_err(|_| format!("Not a valid resource location: {text}"))
}

fn opt_string(obj: &JsonObject, key: &str, what: &str) -> Result<Option<String>, String> {
    match obj.get(key) {
        None => Ok(None),
        Some(value) => Ok(Some(read_string(value, &format!("{what}.{key}"))?)),
    }
}

fn opt_bool(obj: &JsonObject, key: &str, what: &str, default: bool) -> Result<bool, String> {
    match obj.get(key) {
        None => Ok(default),
        Some(value) => read_bool(value, &format!("{what}.{key}")),
    }
}

fn opt_i32(obj: &JsonObject, key: &str, what: &str, default: i32) -> Result<i32, String> {
    match obj.get(key) {
        None => Ok(default),
        Some(value) => read_i32(value, &format!("{what}.{key}")),
    }
}

fn opt_f64(obj: &JsonObject, key: &str, what: &str) -> Result<Option<f64>, String> {
    match obj.get(key) {
        None => Ok(None),
        Some(value) => Ok(Some(read_f64(value, &format!("{what}.{key}"))?)),
    }
}

fn opt_identifier(obj: &JsonObject, key: &str, what: &str) -> Result<Option<String>, String> {
    match obj.get(key) {
        None => Ok(None),
        Some(value) => Ok(Some(read_identifier(value, &format!("{what}.{key}"))?)),
    }
}

fn read_symbol(value: &Json, what: &str) -> Result<char, String> {
    let text = read_string(value, what)?;
    if text.encode_utf16().count() == 1 {
        if let Some(ch) = text.chars().next() {
            return Ok(ch);
        }
    }
    Err(format!("Expected a single character, got '{text}'"))
}

fn read_vec3(value: &Json, what: &str) -> Result<[f64; 3], String> {
    let list = read_array(value, what)?;
    if list.len() != 3 {
        return Err(format!("{what}: expected 3 numbers"));
    }
    Ok([
        read_f64(&list[0], what)?,
        read_f64(&list[1], what)?,
        read_f64(&list[2], what)?,
    ])
}

// ---------------------------------------------------------------------------
// Matchers
// ---------------------------------------------------------------------------

pub fn parse_matcher_string(value: &str, snapshot: &RegistrySnapshot) -> Result<BlockMatcher, String> {
    if let Some(rest) = value.strip_prefix('#') {
        let tag = parse_identifier(rest)?;
        return Ok(BlockMatcher {
            kind: MatcherKind::Tag { tag_id: tag },
        });
    }
    let block_id = parse_identifier(value)?;
    if !snapshot.blocks.contains(&block_id) {
        return Err(format!("Unknown block: {block_id}"));
    }
    Ok(BlockMatcher {
        kind: MatcherKind::Block { block_id },
    })
}

fn decode_matcher_string(value: &Json, snapshot: &RegistrySnapshot, what: &str) -> Result<BlockMatcher, String> {
    let text = read_string(value, what)?;
    parse_matcher_string(&text, snapshot)
}

fn decode_matcher_file(
    obj: &JsonObject,
    what: &str,
) -> Result<(Option<String>, Option<String>, Vec<(String, String)>), String> {
    let block = opt_string(obj, "block", what)?;
    let tag = opt_string(obj, "tag", what)?;
    let state = match obj.get("state") {
        None => Vec::new(),
        Some(value) => {
            let map = read_object(value, &format!("{what}.state"))?;
            let mut pairs = Vec::with_capacity(map.len());
            for (key, entry) in map {
                pairs.push((
                    key.clone(),
                    read_string(entry, &format!("{what}.state.{key}"))?,
                ));
            }
            pairs
        }
    };
    Ok((block, tag, state))
}

pub fn decode_matcher(value: &Json, snapshot: &RegistrySnapshot, what: &str) -> Result<BlockMatcher, String> {
    match value {
        Json::String(_) => decode_matcher_string(value, snapshot, what),
        Json::Object(obj) => {
            let (block, tag, state) = decode_matcher_file(obj, what)?;
            if block.is_some() == tag.is_some() {
                return Err("Matcher objects need exactly one of 'block' or 'tag'".to_string());
            }
            if let Some(raw_tag) = tag {
                let tag_id = raw_tag.strip_prefix('#').unwrap_or(&raw_tag).to_string();
                let tag = parse_identifier(&tag_id)?;
                if state.is_empty() {
                    return Ok(BlockMatcher {
                        kind: MatcherKind::Tag { tag_id: tag },
                    });
                }
                return Ok(BlockMatcher {
                    kind: MatcherKind::TagState {
                        tag_id: tag,
                        properties: state,
                        cache: Arc::new(Mutex::new(HashMap::new())),
                    },
                });
            }
            let block_text = block.unwrap_or_default();
            let block_id = parse_identifier(&block_text)?;
            if !snapshot.blocks.contains(&block_id) {
                return Err(format!("Unknown block: {block_id}"));
            }
            if state.is_empty() {
                return Ok(BlockMatcher {
                    kind: MatcherKind::Block { block_id },
                });
            }
            let properties = snapshot.block_properties.get(&block_id);
            for (name, wanted) in &state {
                let Some(values) = properties.and_then(|map| map.get(name)) else {
                    return Err(format!(
                        "Unknown block state property '{name}' for {block_id}"
                    ));
                };
                if !values.contains(wanted) {
                    return Err(format!(
                        "Invalid value '{wanted}' for block state property '{name}'"
                    ));
                }
            }
            Ok(BlockMatcher {
                kind: MatcherKind::BlockState {
                    block_id,
                    properties: state,
                    cache: Arc::new(Mutex::new(None)),
                },
            })
        }
        _ => Err(format!("{what}: expected string or matcher object")),
    }
}

// ---------------------------------------------------------------------------
// Port selectors
// ---------------------------------------------------------------------------

/// `CapabilityPorts.PortSelector.parse` (codec de porta de tanque de fluido).
pub fn parse_port_selector(value: &str, snapshot: &RegistrySnapshot) -> Option<PortSelector> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    if text.encode_utf16().count() == 1 {
        let symbol = text.chars().next()?;
        return if symbol == ' ' {
            None
        } else {
            Some(PortSelector::Symbol(symbol))
        };
    }
    if let Some(rest) = text.strip_prefix('#') {
        let tag = Identifier::parse(rest).ok()?;
        return Some(PortSelector::Matcher(BlockMatcher {
            kind: MatcherKind::Tag {
                tag_id: tag.to_string(),
            },
        }));
    }
    let id = Identifier::parse(text).ok()?;
    let block_id = id.to_string();
    if snapshot.blocks.contains(&block_id) {
        Some(PortSelector::Matcher(BlockMatcher {
            kind: MatcherKind::Block { block_id },
        }))
    } else {
        None
    }
}

/// `PortsFile.toSelector`: uma string de tamanho 1 vira simbolo; senao matcher.
fn port_file_selector(value: &str, snapshot: &RegistrySnapshot) -> Result<PortSelector, String> {
    if value.encode_utf16().count() == 1 {
        if let Some(symbol) = value.chars().next() {
            if symbol == ' ' {
                return Err("A capability port symbol cannot be a space".to_string());
            }
            return Ok(PortSelector::Symbol(symbol));
        }
    }
    let matcher = parse_matcher_string(value, snapshot)
        .map_err(|message| format!("Invalid capability port '{value}': {message}"))?;
    Ok(PortSelector::Matcher(matcher))
}

// ---------------------------------------------------------------------------
// Filtros
// ---------------------------------------------------------------------------

fn parse_item_filter(value: &str, snapshot: &RegistrySnapshot) -> Result<ItemFilter, String> {
    if let Some(rest) = value.strip_prefix('#') {
        let tag = parse_identifier(rest)?;
        return Ok(ItemFilter::Tag { id: tag, key: None });
    }
    let item_id = parse_identifier(value)?;
    if !snapshot.items.contains(&item_id) {
        return Err(format!("Unknown item: {item_id}"));
    }
    Ok(ItemFilter::Item {
        id: item_id,
        key: None,
    })
}

/// `FluidFilter.CODEC` (`FluidFilter.parse`): `#` vira `TagKey<Fluid>` e o
/// resto passa por `Identifier.read`.
///
/// `[API]` divergencia de load-time: o Java rejeita fluido desconhecido no
/// load (`BuiltInRegistries.FLUID.getOptional` -> `"Unknown fluid: <id>"`).
/// No Horizon `host.fluid_key` e' `WorldOnly` e o `RegistrySnapshot` so
/// carrega blocos/itens (capturados por `Metadata` no listener), entao aqui
/// qualquer identificador valido e' aceito; a comparacao acontece em runtime
/// por id normalizado (`FluidFilter::matches`, campo `key` fica `None`).
/// `#tag` nao precisa do registro no load (o Java tambem so cria a
/// `TagKey`).
fn parse_fluid_filter(value: &str) -> Result<FluidFilter, String> {
    if let Some(rest) = value.strip_prefix('#') {
        let tag = parse_identifier(rest)?;
        return Ok(FluidFilter::Tag { id: tag });
    }
    let fluid_id = parse_identifier(value)?;
    Ok(FluidFilter::Fluid {
        id: fluid_id,
        key: None,
    })
}

// ---------------------------------------------------------------------------
// Arquivos decodificados
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct DecodedFile {
    schema_version: i32,
    id: String,
    mtype: MultiblockType,
    priority: i32,
    tier: i32,
    inventory_rows: i32,
    item_slots: Vec<ItemSlotFile>,
    capabilities: CapabilitiesFile,
    gui: Option<MultiblockGui>,
    sounds: MultiblockSounds,
    textures: MultiblockTextures,
    model: MultiblockModel,
    shape: MultiblockShape,
    capability_ports: Option<PortsFile>,
    upgrades: Option<UpgradesFile>,
    pattern: PatternFile,
}

#[derive(Clone, Debug)]
struct ItemSlotFile {
    id: String,
    role: ItemSlotRole,
    filter: Option<ItemFilter>,
    limit: i32,
    faces: Option<FacesFile>,
    x: Option<i32>,
    y: Option<i32>,
}

#[derive(Clone, Debug, Default)]
struct FacesFile {
    insert: Option<Vec<Direction>>,
    extract: Option<Vec<Direction>>,
}

#[derive(Clone, Debug, Default)]
struct CapabilitiesFile {
    energy: Option<EnergyFile>,
    fluids: Vec<FluidFile>,
}

#[derive(Clone, Debug)]
struct EnergyFile {
    id: String,
    capacity: i32,
    max_receive: i32,
    max_extract: i32,
}

#[derive(Clone, Debug)]
struct FluidFile {
    id: String,
    capacity: i32,
    max_receive: i32,
    max_extract: i32,
    filter: Option<FluidFilter>,
    port: Option<PortSelector>,
}

#[derive(Clone, Debug, Default)]
struct PortsFile {
    item: Option<Vec<String>>,
    energy: Option<Vec<String>>,
    fluid: Option<Vec<String>>,
}

#[derive(Clone, Debug)]
struct UpgradesFile {
    key: char,
    boosters: Vec<UpgradeFile>,
}

#[derive(Clone, Debug)]
struct UpgradeFile {
    matcher: BlockMatcher,
    modifier: String,
    mode: String,
    factor: Option<f64>,
    output: Option<f64>,
    thread: Option<f64>,
    tick_cost: Option<f64>,
    energy_cost: Option<f64>,
    input_cost: Option<f64>,
    damage: Option<f64>,
    max_blocks: i32,
}

#[derive(Clone, Debug)]
struct PatternFile {
    layers: Vec<Vec<String>>,
    anchor: char,
    matchers: BTreeMap<char, BlockMatcher>,
}

// ---------------------------------------------------------------------------
// Decode
// ---------------------------------------------------------------------------

fn decode_item_slot(value: &Json, snapshot: &RegistrySnapshot, what: &str) -> Result<ItemSlotFile, String> {
    let obj = read_object(value, what)?;
    let id = read_string(
        obj.get("id")
            .ok_or_else(|| format!("{what}: missing field 'id'"))?,
        &format!("{what}.id"),
    )?;
    let role_text = read_string(
        obj.get("role")
            .ok_or_else(|| format!("{what}: missing field 'role'"))?,
        &format!("{what}.role"),
    )?;
    let role = ItemSlotRole::parse(&role_text)
        .ok_or_else(|| format!("Unknown item slot role: {role_text}"))?;
    let filter = match obj.get("filter") {
        None => None,
        Some(value) => Some(parse_item_filter(
            &read_string(value, &format!("{what}.filter"))?,
            snapshot,
        )?),
    };
    let limit = match obj.get("limit") {
        None => 64,
        Some(value) => read_i32_range(value, &format!("{what}.limit"), 1, 64)?,
    };
    let faces = match obj.get("faces") {
        None => None,
        Some(value) => {
            let faces_what = format!("{what}.faces");
            let faces_obj = read_object(value, &faces_what)?;
            let insert = match faces_obj.get("insert") {
                None => None,
                Some(list) => Some(decode_direction_list(
                    list,
                    &format!("{faces_what}.insert"),
                )?),
            };
            let extract = match faces_obj.get("extract") {
                None => None,
                Some(list) => Some(decode_direction_list(
                    list,
                    &format!("{faces_what}.extract"),
                )?),
            };
            Some(FacesFile { insert, extract })
        }
    };
    let x = match obj.get("x") {
        None => None,
        Some(value) => Some(read_i32(value, &format!("{what}.x"))?),
    };
    let y = match obj.get("y") {
        None => None,
        Some(value) => Some(read_i32(value, &format!("{what}.y"))?),
    };
    Ok(ItemSlotFile {
        id,
        role,
        filter,
        limit,
        faces,
        x,
        y,
    })
}

fn decode_direction_list(value: &Json, what: &str) -> Result<Vec<Direction>, String> {
    let list = read_array(value, what)?;
    let mut directions = Vec::with_capacity(list.len());
    for entry in list {
        let text = read_string(entry, what)?;
        let direction = parse_direction(&text)
            .ok_or_else(|| format!("Unknown direction: {text}"))?;
        directions.push(direction);
    }
    Ok(directions)
}

fn decode_capabilities(
    value: &Json,
    snapshot: &RegistrySnapshot,
    what: &str,
) -> Result<CapabilitiesFile, String> {
    let obj = read_object(value, what)?;
    let energy = match obj.get("energy") {
        None => None,
        Some(value) => {
            let energy_what = format!("{what}.energy");
            let energy_obj = read_object(value, &energy_what)?;
            let id = read_string(
                energy_obj
                    .get("id")
                    .ok_or_else(|| format!("{energy_what}: missing field 'id'"))?,
                &format!("{energy_what}.id"),
            )?;
            let capacity = read_i32_range(
                energy_obj
                    .get("capacity")
                    .ok_or_else(|| format!("{energy_what}: missing field 'capacity'"))?,
                &format!("{energy_what}.capacity"),
                1,
                i32::MAX,
            )?;
            let max_receive = match energy_obj.get("max_receive") {
                None => 0,
                Some(value) => {
                    read_i32_range(value, &format!("{energy_what}.max_receive"), 0, i32::MAX)?
                }
            };
            let max_extract = match energy_obj.get("max_extract") {
                None => 0,
                Some(value) => {
                    read_i32_range(value, &format!("{energy_what}.max_extract"), 0, i32::MAX)?
                }
            };
            Some(EnergyFile {
                id,
                capacity,
                max_receive,
                max_extract,
            })
        }
    };
    let fluids = match obj.get("fluids") {
        None => Vec::new(),
        Some(value) => {
            let fluids_what = format!("{what}.fluids");
            let list = read_array(value, &fluids_what)?;
            let mut fluids = Vec::with_capacity(list.len());
            for (index, entry) in list.iter().enumerate() {
                let fluid_what = format!("{fluids_what}[{index}]");
                let fluid_obj = read_object(entry, &fluid_what)?;
                let id = read_string(
                    fluid_obj
                        .get("id")
                        .ok_or_else(|| format!("{fluid_what}: missing field 'id'"))?,
                    &format!("{fluid_what}.id"),
                )?;
                let capacity = read_i32_range(
                    fluid_obj
                        .get("capacity")
                        .ok_or_else(|| format!("{fluid_what}: missing field 'capacity'"))?,
                    &format!("{fluid_what}.capacity"),
                    1,
                    i32::MAX,
                )?;
                let max_receive = match fluid_obj.get("max_receive") {
                    None => 0,
                    Some(value) => {
                        read_i32_range(value, &format!("{fluid_what}.max_receive"), 0, i32::MAX)?
                    }
                };
                let max_extract = match fluid_obj.get("max_extract") {
                    None => 0,
                    Some(value) => {
                        read_i32_range(value, &format!("{fluid_what}.max_extract"), 0, i32::MAX)?
                    }
                };
                let filter = match fluid_obj.get("filter") {
                    None => None,
                    Some(value) => Some(parse_fluid_filter(&read_string(
                        value,
                        &format!("{fluid_what}.filter"),
                    )?)?),
                };
                let port = match fluid_obj.get("port") {
                    None => None,
                    Some(value) => {
                        let text = read_string(value, &format!("{fluid_what}.port"))?;
                        let parsed = parse_port_selector(&text, snapshot).ok_or_else(|| {
                            format!(
                                "Invalid port selector '{text}': expected a pattern key, a block id or a block tag"
                            )
                        })?;
                        Some(parsed)
                    }
                };
                fluids.push(FluidFile {
                    id,
                    capacity,
                    max_receive,
                    max_extract,
                    filter,
                    port,
                });
            }
            fluids
        }
    };
    Ok(CapabilitiesFile { energy, fluids })
}

fn decode_color_string(value: &str) -> Result<i32, String> {
    let mut text = value.trim();
    if text.is_empty() {
        return Err("color cannot be empty".to_string());
    }
    let has_0x = text.starts_with("0x") || text.starts_with("0X");
    let mut hex = text.starts_with('#') || has_0x;
    let mut digits: &str;
    if hex {
        digits = if has_0x { &text[2..] } else { &text[1..] };
    } else if is_decimal_integer(text) {
        let parsed: i64 = text
            .parse()
            .map_err(|_| format!("invalid color: {value}"))?;
        return Ok(parsed as i32);
    } else {
        hex = true;
        digits = text;
    }
    let _ = hex;
    let owned;
    if digits.len() == 6 {
        owned = format!("FF{digits}");
        digits = &owned;
    }
    if digits.len() != 8 {
        return Err(format!("color must have 6 or 8 hex digits: {value}"));
    }
    let parsed = i64::from_str_radix(digits, 16)
        .map_err(|_| format!("invalid hex color: {value}"))?;
    let _ = &mut text;
    Ok(parsed as i32)
}

fn is_decimal_integer(text: &str) -> bool {
    let bytes = text.as_bytes();
    let digits = bytes.strip_prefix(b"-").unwrap_or(bytes);
    !digits.is_empty() && digits.iter().all(|b| b.is_ascii_digit())
}

fn decode_gui_element(value: &Json, what: &str) -> Result<GuiElement, String> {
    let obj = read_object(value, what)?;
    let type_text = read_string(
        obj.get("type")
            .ok_or_else(|| format!("{what}: missing field 'type'"))?,
        &format!("{what}.type"),
    )?;
    let kind = GuiElementType::parse(&type_text)
        .ok_or_else(|| format!("Unknown GUI element type: {type_text}"))?;
    let x = opt_i32(obj, "x", what, 0)?;
    let y = opt_i32(obj, "y", what, 0)?;
    let width = match obj.get("width") {
        None => GuiElement::default_width(kind),
        Some(value) => read_i32_range(value, &format!("{what}.width"), 0, 4096)?,
    };
    let height = match obj.get("height") {
        None => GuiElement::default_height(kind),
        Some(value) => read_i32_range(value, &format!("{what}.height"), 0, 4096)?,
    };
    let text = match obj.get("text") {
        None => GuiElement::default_text(kind).to_string(),
        Some(value) => read_string(value, &format!("{what}.text"))?,
    };
    let slot = opt_string(obj, "slot", what)?.unwrap_or_default();
    let capability = opt_string(obj, "capability", what)?.unwrap_or_default();
    let color = match obj.get("color") {
        None => GuiElement::default_color(kind),
        Some(Json::Number(number)) => {
            let int = number
                .as_i64()
                .ok_or_else(|| format!("{what}.color: expected int"))?;
            i32::try_from(int).map_err(|_| format!("{what}.color: int out of range"))?
        }
        Some(Json::String(text)) => decode_color_string(text)?,
        Some(_) => return Err(format!("{what}.color: expected int or string")),
    };
    let shadow = opt_bool(obj, "shadow", what, true)?;
    let direction = match obj.get("direction") {
        None => GuiDirection::Up,
        Some(value) => {
            let text = read_string(value, &format!("{what}.direction"))?;
            GuiDirection::parse(&text)
                .ok_or_else(|| format!("Unknown gui direction: {text}"))?
        }
    };
    let u = opt_i32(obj, "u", what, -1)?;
    let v = opt_i32(obj, "v", what, -1)?;
    Ok(GuiElement::new(
        kind, x, y, width, height, text, slot, capability, color, shadow, direction, u, v,
    ))
}

fn decode_gui(value: &Json, what: &str) -> Result<MultiblockGui, String> {
    let obj = read_object(value, what)?;
    let texture = opt_identifier(obj, "texture", what)?;
    let width = match obj.get("width") {
        None => 176,
        Some(value) => read_i32_range(value, &format!("{what}.width"), 1, 4096)?,
    };
    let height = match obj.get("height") {
        None => 166,
        Some(value) => read_i32_range(value, &format!("{what}.height"), 1, 4096)?,
    };
    let texture_width = match obj.get("texture_width") {
        None => 256,
        Some(value) => read_i32_range(value, &format!("{what}.texture_width"), 1, 4096)?,
    };
    let texture_height = match obj.get("texture_height") {
        None => 256,
        Some(value) => read_i32_range(value, &format!("{what}.texture_height"), 1, 4096)?,
    };
    let elements = match obj.get("elements") {
        None => Vec::new(),
        Some(value) => {
            let list_what = format!("{what}.elements");
            let list = read_array(value, &list_what)?;
            let mut elements = Vec::with_capacity(list.len());
            for (index, entry) in list.iter().enumerate() {
                elements.push(decode_gui_element(entry, &format!("{list_what}[{index}]"))?);
            }
            elements
        }
    };
    Ok(MultiblockGui {
        texture,
        width,
        height,
        texture_width,
        texture_height,
        elements,
    })
}

fn decode_texture_set(obj: &JsonObject, what: &str) -> Result<TextureSet, String> {
    Ok(TextureSet {
        front: opt_identifier(obj, "front", what)?,
        back: opt_identifier(obj, "back", what)?,
        left: opt_identifier(obj, "left", what)?,
        right: opt_identifier(obj, "right", what)?,
        top: opt_identifier(obj, "top", what)?,
        bottom: opt_identifier(obj, "bottom", what)?,
        side: opt_identifier(obj, "side", what)?,
        particle: opt_identifier(obj, "particle", what)?,
        all: opt_identifier(obj, "all", what)?,
    })
}

fn decode_textures(value: &Json, what: &str) -> Result<MultiblockTextures, String> {
    let obj = read_object(value, what)?;
    let idle = decode_texture_set(obj, what)?;
    let active = match obj.get("active") {
        None => None,
        Some(value) => Some(decode_texture_set(
            read_object(value, &format!("{what}.active"))?,
            &format!("{what}.active"),
        )?),
    };
    let building = match obj.get("building") {
        None => None,
        Some(value) => Some(decode_texture_set(
            read_object(value, &format!("{what}.building"))?,
            &format!("{what}.building"),
        )?),
    };
    Ok(MultiblockTextures {
        idle,
        active,
        building,
    })
}

fn decode_model(value: &Json, what: &str) -> Result<MultiblockModel, String> {
    let obj = read_object(value, what)?;
    Ok(MultiblockModel {
        idle: opt_identifier(obj, "idle", what)?,
        active: opt_identifier(obj, "active", what)?,
        building: opt_identifier(obj, "building", what)?,
    })
}

fn decode_shape(value: &Json, what: &str) -> Result<MultiblockShape, String> {
    let list = read_array(value, what)?;
    let mut boxes = Vec::with_capacity(list.len());
    for (index, entry) in list.iter().enumerate() {
        let box_what = format!("{what}[{index}]");
        let values = read_array(entry, &box_what)?;
        if values.len() != 6 {
            return Err(
                "A shape box needs 6 values: [min_x, min_y, min_z, max_x, max_y, max_z]".to_string(),
            );
        }
        let mut numbers = [0.0f64; 6];
        for (slot, item) in values.iter().enumerate() {
            numbers[slot] = read_f64(item, &format!("{box_what}[{slot}]"))?;
        }
        let shape_box = ShapeBox {
            min_x: numbers[0],
            min_y: numbers[1],
            min_z: numbers[2],
            max_x: numbers[3],
            max_y: numbers[4],
            max_z: numbers[5],
        };
        let finite = shape_box.min_x.is_finite()
            && shape_box.min_y.is_finite()
            && shape_box.min_z.is_finite()
            && shape_box.max_x.is_finite()
            && shape_box.max_y.is_finite()
            && shape_box.max_z.is_finite();
        if !finite
            || shape_box.min_x < 0.0
            || shape_box.min_y < 0.0
            || shape_box.min_z < 0.0
            || shape_box.max_x > 16.0
            || shape_box.max_y > 16.0
            || shape_box.max_z > 16.0
            || shape_box.min_x > shape_box.max_x
            || shape_box.min_y > shape_box.max_y
            || shape_box.min_z > shape_box.max_z
        {
            return Err(
                "Shape boxes must be within 0..16 and min must not be greater than max".to_string(),
            );
        }
        boxes.push(shape_box);
    }
    Ok(MultiblockShape { boxes })
}

fn decode_ports_file(value: &Json, what: &str) -> Result<PortsFile, String> {
    let obj = read_object(value, what)?;
    fn list(obj: &JsonObject, key: &str, what: &str) -> Result<Option<Vec<String>>, String> {
        match obj.get(key) {
            None => Ok(None),
            Some(value) => {
                let list_what = format!("{what}.{key}");
                let list = read_array(value, &list_what)?;
                let mut out = Vec::with_capacity(list.len());
                for (index, entry) in list.iter().enumerate() {
                    out.push(read_string(entry, &format!("{list_what}[{index}]"))?);
                }
                Ok(Some(out))
            }
        }
    }
    Ok(PortsFile {
        item: list(obj, "item", what)?,
        energy: list(obj, "energy", what)?,
        fluid: list(obj, "fluid", what)?,
    })
}

fn decode_upgrade(value: &Json, snapshot: &RegistrySnapshot, what: &str) -> Result<UpgradeFile, String> {
    let obj = read_object(value, what)?;
    let matcher = decode_matcher(
        obj.get("matcher")
            .ok_or_else(|| format!("{what}: missing field 'matcher'"))?,
        snapshot,
        &format!("{what}.matcher"),
    )?;
    let modifier = read_string(
        obj.get("modifier")
            .ok_or_else(|| format!("{what}: missing field 'modifier'"))?,
        &format!("{what}.modifier"),
    )?;
    let mode = match obj.get("mode") {
        None => "additive".to_string(),
        Some(value) => read_string(value, &format!("{what}.mode"))?,
    };
    let factor = opt_f64(obj, "factor", what)?;
    let output = opt_f64(obj, "output", what)?;
    let thread = opt_f64(obj, "thread", what)?;
    let tick_cost = opt_f64(obj, "tick_cost", what)?;
    let energy_cost = opt_f64(obj, "energy_cost", what)?;
    let input_cost = opt_f64(obj, "input_cost", what)?;
    let damage = opt_f64(obj, "damage", what)?;
    let max_blocks = read_i32_range(
        obj.get("max_blocks")
            .ok_or_else(|| format!("{what}: missing field 'max_blocks'"))?,
        &format!("{what}.max_blocks"),
        1,
        i32::MAX,
    )?;
    Ok(UpgradeFile {
        matcher,
        modifier,
        mode,
        factor,
        output,
        thread,
        tick_cost,
        energy_cost,
        input_cost,
        damage,
        max_blocks,
    })
}

fn decode_upgrades(value: &Json, snapshot: &RegistrySnapshot, what: &str) -> Result<UpgradesFile, String> {
    let obj = read_object(value, what)?;
    let key = read_symbol(
        obj.get("key")
            .ok_or_else(|| format!("{what}: missing field 'key'"))?,
        &format!("{what}.key"),
    )?;
    let boosters_what = format!("{what}.boosters");
    let list = read_array(
        obj.get("boosters")
            .ok_or_else(|| format!("{what}: missing field 'boosters'"))?,
        &boosters_what,
    )?;
    let mut boosters = Vec::with_capacity(list.len());
    for (index, entry) in list.iter().enumerate() {
        boosters.push(decode_upgrade(
            entry,
            snapshot,
            &format!("{boosters_what}[{index}]"),
        )?);
    }
    Ok(UpgradesFile { key, boosters })
}

fn decode_pattern(value: &Json, snapshot: &RegistrySnapshot, what: &str) -> Result<PatternFile, String> {
    let obj = read_object(value, what)?;
    let layers_what = format!("{what}.layers");
    let layer_list = read_array(
        obj.get("layers")
            .ok_or_else(|| format!("{what}: missing field 'layers'"))?,
        &layers_what,
    )?;
    let mut layers = Vec::with_capacity(layer_list.len());
    for (layer_index, layer_value) in layer_list.iter().enumerate() {
        let rows_what = format!("{layers_what}[{layer_index}]");
        let row_list = read_array(layer_value, &rows_what)?;
        let mut rows = Vec::with_capacity(row_list.len());
        for (row_index, row_value) in row_list.iter().enumerate() {
            rows.push(read_string(row_value, &format!("{rows_what}[{row_index}]"))?);
        }
        layers.push(rows);
    }
    let anchor = match obj.get("anchor") {
        None => 'C',
        Some(value) => read_symbol(value, &format!("{what}.anchor"))?,
    };
    let matchers_what = format!("{what}.matchers");
    let matchers_obj = read_object(
        obj.get("matchers")
            .ok_or_else(|| format!("{what}: missing field 'matchers'"))?,
        &matchers_what,
    )?;
    let mut matchers = BTreeMap::new();
    for (symbol_text, matcher_value) in matchers_obj {
        if symbol_text.encode_utf16().count() != 1 {
            return Err(format!("Expected a single character, got '{symbol_text}'"));
        }
        let Some(symbol) = symbol_text.chars().next() else {
            return Err(format!("Expected a single character, got '{symbol_text}'"));
        };
        let matcher = decode_matcher(
            matcher_value,
            snapshot,
            &format!("{matchers_what}.{symbol_text}"),
        )?;
        matchers.insert(symbol, matcher);
    }
    Ok(PatternFile {
        layers,
        anchor,
        matchers,
    })
}

fn decode_sounds(value: &Json, what: &str) -> Result<MultiblockSounds, String> {
    let obj = read_object(value, what)?;
    Ok(MultiblockSounds {
        processing: opt_identifier(obj, "processing", what)?,
        finish: opt_identifier(obj, "finish", what)?,
    })
}

fn decode_file(raw: &JsonObject, snapshot: &RegistrySnapshot) -> Result<DecodedFile, String> {
    let schema_version = read_i32(
        raw.get("schema_version")
            .ok_or_else(|| "missing field 'schema_version'".to_string())?,
        "schema_version",
    )?;
    let id = read_identifier(
        raw.get("id")
            .ok_or_else(|| "missing field 'id'".to_string())?,
        "id",
    )?;
    let type_text = read_string(
        raw.get("type")
            .ok_or_else(|| "missing field 'type'".to_string())?,
        "type",
    )?;
    let mtype = MultiblockType::parse(&type_text)
        .ok_or_else(|| format!("Unknown multiblock type: {type_text}"))?;
    let priority = opt_i32(raw, "priority", "definition", 0)?;
    let tier = match raw.get("tier") {
        None => 1,
        Some(value) => read_i32_range(value, "tier", 1, i32::MAX)?,
    };
    let inventory_rows = match raw.get("inventory_rows") {
        None => 3,
        Some(value) => read_i32_range(value, "inventory_rows", 1, 6)?,
    };
    let item_slots = match raw.get("item_slots") {
        None => Vec::new(),
        Some(value) => {
            let list = read_array(value, "item_slots")?;
            let mut slots = Vec::with_capacity(list.len());
            for (index, entry) in list.iter().enumerate() {
                slots.push(decode_item_slot(
                    entry,
                    snapshot,
                    &format!("item_slots[{index}]"),
                )?);
            }
            slots
        }
    };
    let capabilities = match raw.get("capabilities") {
        None => CapabilitiesFile::default(),
        Some(value) => decode_capabilities(value, snapshot, "capabilities")?,
    };
    let gui = match raw.get("gui") {
        None => None,
        Some(value) => Some(decode_gui(value, "gui")?),
    };
    let sounds = match raw.get("sounds") {
        None => MultiblockSounds::default(),
        Some(value) => decode_sounds(value, "sounds")?,
    };
    let textures = match raw.get("textures") {
        None => MultiblockTextures::default(),
        Some(value) => decode_textures(value, "textures")?,
    };
    let model = match raw.get("model") {
        None => MultiblockModel::default(),
        Some(value) => decode_model(value, "model")?,
    };
    let shape = match raw.get("shape") {
        None => MultiblockShape::default(),
        Some(value) => decode_shape(value, "shape")?,
    };
    let capability_ports = match raw.get("capability_ports") {
        None => None,
        Some(value) => Some(decode_ports_file(value, "capability_ports")?),
    };
    let upgrades = match raw.get("upgrades") {
        None => None,
        Some(value) => Some(decode_upgrades(value, snapshot, "upgrades")?),
    };
    let pattern = decode_pattern(
        raw.get("pattern")
            .ok_or_else(|| "missing field 'pattern'".to_string())?,
        snapshot,
        "pattern",
    )?;
    Ok(DecodedFile {
        schema_version,
        id,
        mtype,
        priority,
        tier,
        inventory_rows,
        item_slots,
        capabilities,
        gui,
        sounds,
        textures,
        model,
        shape,
        capability_ports,
        upgrades,
        pattern,
    })
}

// ---------------------------------------------------------------------------
// Build: pattern, upgrades, motions, slots, tanks, portas
// ---------------------------------------------------------------------------

fn build_pattern(
    file: &PatternFile,
    upgrade_key: Option<char>,
) -> Result<MultiblockPattern, String> {
    let layers = &file.layers;
    if layers.is_empty() {
        return Err("A multiblock pattern needs at least one layer".to_string());
    }
    let anchor = file.anchor;
    if anchor == ' ' {
        return Err("The anchor symbol cannot be a space".to_string());
    }
    let height = layers[0].len();
    if height == 0 {
        return Err("A multiblock pattern layer needs at least one row".to_string());
    }
    let width = layers[0][0].chars().count();
    if width == 0 {
        return Err("A multiblock pattern row needs at least one column".to_string());
    }
    let mut anchor_count = 0i32;
    let mut anchor_offset = [0i32; 3];
    let mut cells = Vec::new();
    let mut upgrade_cells = Vec::new();

    for (y, layer) in layers.iter().enumerate() {
        if layer.len() != height {
            return Err("All pattern layers must have the same number of rows".to_string());
        }
        for (z, row) in layer.iter().enumerate() {
            let row_chars: Vec<char> = row.chars().collect();
            if row_chars.len() != width {
                return Err("All pattern rows must have the same width".to_string());
            }
            for (x, symbol) in row_chars.into_iter().enumerate() {
                if symbol == ' ' {
                    continue;
                }
                if let Some(upgrade_key) = upgrade_key {
                    if symbol == upgrade_key {
                        if symbol == anchor {
                            return Err("Upgrade key cannot be the anchor".to_string());
                        }
                        if file.matchers.contains_key(&symbol) {
                            return Err("Upgrade key cannot have a matcher".to_string());
                        }
                        upgrade_cells.push(UpgradeCell {
                            x: x as i32,
                            y: y as i32,
                            z: z as i32,
                            symbol,
                        });
                        continue;
                    }
                }
                let is_anchor = symbol == anchor;
                let matcher = file.matchers.get(&symbol).cloned();
                if is_anchor {
                    anchor_count += 1;
                    anchor_offset = [x as i32, y as i32, z as i32];
                } else if matcher.is_none() {
                    return Err(format!(
                        "No matcher registered for pattern symbol '{symbol}'"
                    ));
                }
                cells.push(PatternCell {
                    x: x as i32,
                    y: y as i32,
                    z: z as i32,
                    symbol,
                    matcher,
                    anchor: is_anchor,
                });
            }
        }
    }

    if anchor_count != 1 {
        return Err(format!(
            "A multiblock pattern needs exactly one anchor, found {anchor_count}"
        ));
    }
    if let Some(upgrade_key) = upgrade_key {
        if upgrade_cells.is_empty() {
            return Err(format!(
                "Upgrade key '{upgrade_key}' does not appear in the pattern"
            ));
        }
    }

    Ok(MultiblockPattern {
        cells,
        upgrade_cells,
        anchor_offset,
        anchor,
        upgrade_key,
        size_x: width as i32,
        size_y: layers.len() as i32,
        size_z: height as i32,
    })
}

fn upgrade_value(file: &UpgradeFile, modifier: UpgradeModifier) -> Result<f64, String> {
    let named = match modifier {
        UpgradeModifier::Output => file.output,
        UpgradeModifier::Thread => file.thread,
        UpgradeModifier::Speed => file.tick_cost,
        UpgradeModifier::Energy => file.energy_cost,
        UpgradeModifier::Efficiency => file.input_cost,
        UpgradeModifier::Damage => file.damage,
    };
    named.or(file.factor).ok_or_else(|| {
        format!(
            "Upgrade '{}' needs a '{}' value (legacy 'factor' also accepted)",
            modifier.id(),
            modifier.value_field()
        )
    })
}

fn build_upgrades(upgrades: &UpgradesFile) -> Result<Vec<MultiblockUpgrade>, String> {
    if upgrades.key == ' ' {
        return Err("Upgrade key cannot be a space".to_string());
    }
    if upgrades.boosters.is_empty() {
        return Err("Upgrades need at least one booster".to_string());
    }
    let mut built = Vec::with_capacity(upgrades.boosters.len());
    for booster in &upgrades.boosters {
        let modifier = UpgradeModifier::parse(&booster.modifier)
            .ok_or_else(|| format!("Unknown upgrade modifier '{}'", booster.modifier))?;
        let mode = UpgradeMode::parse(&booster.mode)
            .ok_or_else(|| format!("Unknown upgrade mode '{}'", booster.mode))?;
        let factor = upgrade_value(booster, modifier)?;
        if !modifier.increases() && mode == UpgradeMode::Multiplicative && factor >= 1.0 {
            return Err("Multiplicative downgrade factor must be below 1".to_string());
        }
        if !factor.is_finite() || factor <= 0.0 {
            return Err("factor must be finite and greater than 0".to_string());
        }
        if booster.max_blocks < 1 {
            return Err("max_blocks must be at least 1".to_string());
        }
        built.push(MultiblockUpgrade {
            matcher: booster.matcher.clone(),
            modifier,
            mode,
            factor,
            max_blocks: booster.max_blocks,
        });
    }
    Ok(built)
}

fn decode_motion(value: &Json, what: &str) -> Result<MultiblockMotion, String> {
    let obj = read_object(value, what)?;
    let id = read_string(
        obj.get("id")
            .ok_or_else(|| format!("{what}: missing field 'id'"))?,
        &format!("{what}.id"),
    )?;
    let keys_what = format!("{what}.keys");
    let key_list = read_array(
        obj.get("keys")
            .ok_or_else(|| format!("{what}: missing field 'keys'"))?,
        &keys_what,
    )?;
    let mut keys = Vec::with_capacity(key_list.len());
    for (index, entry) in key_list.iter().enumerate() {
        keys.push(read_symbol(entry, &format!("{keys_what}[{index}]"))?);
    }
    let preserve_nbt = opt_bool(obj, "preserve_nbt", what, false)?;
    let damage_entities = opt_bool(obj, "damage_entities", what, false)?;
    let damage = match obj.get("damage") {
        None => 4.0f32,
        Some(value) => read_f64(value, &format!("{what}.damage"))? as f32,
    };
    let damage_interval = match obj.get("damage_interval") {
        None => 10,
        Some(value) => read_i32_range(value, &format!("{what}.damage_interval"), 1, i32::MAX)?,
    };
    let mut damage_source = match obj.get("damage_source") {
        None => DEFAULT_DAMAGE_SOURCE.to_string(),
        Some(value) => read_string(value, &format!("{what}.damage_source"))?,
    };
    if damage_source.trim().is_empty() {
        damage_source = DEFAULT_DAMAGE_SOURCE.to_string();
    }
    let animation = match obj.get("animation") {
        None => MotionAnimation::none(),
        Some(value) => decode_animation(value, &format!("{what}.animation"))?,
    };
    Ok(MultiblockMotion {
        id,
        keys,
        preserve_nbt,
        damage_entities,
        damage,
        damage_interval,
        damage_source,
        animation,
    })
}

fn decode_animation(value: &Json, what: &str) -> Result<MotionAnimation, String> {
    let obj = read_object(value, what)?;
    let loop_ = opt_bool(obj, "loop", what, true)?;
    let duration = match obj.get("duration") {
        None => 0,
        Some(value) => read_i32_range(value, &format!("{what}.duration"), 0, i32::MAX)?,
    };
    let keyframes = match obj.get("keyframes") {
        None => Vec::new(),
        Some(value) => {
            let list_what = format!("{what}.keyframes");
            let list = read_array(value, &list_what)?;
            let mut frames = Vec::with_capacity(list.len());
            for (index, entry) in list.iter().enumerate() {
                let frame_what = format!("{list_what}[{index}]");
                let frame_obj = read_object(entry, &frame_what)?;
                let time = read_i32(
                    frame_obj
                        .get("time")
                        .ok_or_else(|| format!("{frame_what}: missing field 'time'"))?,
                    &format!("{frame_what}.time"),
                )?;
                let offset = match frame_obj.get("offset") {
                    None => [0.0, 0.0, 0.0],
                    Some(value) => read_vec3(value, &format!("{frame_what}.offset"))?,
                };
                let rotation = match frame_obj.get("rotation") {
                    None => [0.0, 0.0, 0.0],
                    Some(value) => read_vec3(value, &format!("{frame_what}.rotation"))?,
                };
                let easing = match frame_obj.get("easing") {
                    None => None,
                    Some(value) => {
                        let text = read_string(value, &format!("{frame_what}.easing"))?;
                        Some(
                            Easing::parse(&text)
                                .ok_or_else(|| format!("Unknown easing '{text}'"))?,
                        )
                    }
                };
                frames.push(Keyframe {
                    time,
                    offset,
                    rotation,
                    easing,
                });
            }
            frames
        }
    };
    let easing = match obj.get("easing") {
        None => Easing::Linear,
        Some(value) => {
            let text = read_string(value, &format!("{what}.easing"))?;
            Easing::parse(&text).ok_or_else(|| format!("Unknown easing '{text}'"))?
        }
    };
    let pivot = match obj.get("pivot") {
        None => None,
        Some(value) => Some(read_vec3(value, &format!("{what}.pivot"))?),
    };
    let fill_speed = opt_bool(obj, "fill_speed", what, false)?;
    Ok(MotionAnimation {
        loop_,
        duration,
        keyframes,
        easing,
        pivot,
        fill_speed,
    })
}

fn parse_motions(id: &str, raw: &JsonObject) -> Result<Vec<MultiblockMotion>, String> {
    let Some(element) = raw.get("motions") else {
        return Ok(Vec::new());
    };
    let list = read_array(element, "motions")
        .map_err(|message| format!("Invalid motions in multiblock definition {id}: {message}"))?;
    let mut motions = Vec::with_capacity(list.len());
    for (index, entry) in list.iter().enumerate() {
        let motion = decode_motion(entry, &format!("motions[{index}]"))
            .map_err(|message| format!("Invalid motions in multiblock definition {id}: {message}"))?;
        motions.push(motion);
    }
    Ok(motions)
}

fn read_scalar_or_vec3(value: &Json, what: &str) -> Result<[f64; 3], String> {
    if matches!(value, Json::Number(_)) {
        let scalar = read_f64(value, what)?;
        return Ok([scalar, scalar, scalar]);
    }
    read_vec3(value, what)
}

fn decode_world_item_easing(
    obj: &JsonObject,
    key: &str,
    what: &str,
) -> Result<Option<Easing>, String> {
    match obj.get(key) {
        None => Ok(None),
        Some(value) => {
            let text = read_string(value, &format!("{what}.{key}"))?;
            Ok(Some(
                Easing::parse(&text)
                    .ok_or_else(|| format!("Unknown easing '{text}'"))?,
            ))
        }
    }
}

fn decode_world_item_idle(value: &Json, what: &str) -> Result<WorldItemIdleAnimation, String> {
    let obj = read_object(value, what)?;
    let loop_ = opt_bool(obj, "loop", what, true)?;
    let duration = match obj.get("duration") {
        None => 0,
        Some(value) => read_i32(value, &format!("{what}.duration"))?,
    };
    let easing = match obj.get("easing") {
        None => Easing::Linear,
        Some(value) => {
            let text = read_string(value, &format!("{what}.easing"))?;
            Easing::parse(&text).ok_or_else(|| format!("Unknown easing '{text}'"))?
        }
    };
    let keyframes = match obj.get("keyframes") {
        None => Vec::new(),
        Some(value) => {
            let list_what = format!("{what}.keyframes");
            let list = read_array(value, &list_what)?;
            let mut frames = Vec::with_capacity(list.len());
            for (index, entry) in list.iter().enumerate() {
                let frame_what = format!("{list_what}[{index}]");
                let frame_obj = read_object(entry, &frame_what)?;
                let time = read_i32(
                    frame_obj
                        .get("time")
                        .ok_or_else(|| format!("{frame_what}: missing field 'time'"))?,
                    &format!("{frame_what}.time"),
                )?;
                let offset = match frame_obj.get("offset") {
                    None => [0.0, 0.0, 0.0],
                    Some(value) => read_vec3(value, &format!("{frame_what}.offset"))?,
                };
                let rotation = match frame_obj.get("rotation") {
                    None => [0.0, 0.0, 0.0],
                    Some(value) => read_vec3(value, &format!("{frame_what}.rotation"))?,
                };
                let scale = match frame_obj.get("scale") {
                    None => [1.0, 1.0, 1.0],
                    Some(value) => read_scalar_or_vec3(value, &format!("{frame_what}.scale"))?,
                };
                let easing = decode_world_item_easing(frame_obj, "easing", &frame_what)?;
                frames.push(WorldItemIdleKeyframe {
                    time,
                    offset,
                    rotation,
                    scale,
                    easing,
                });
            }
            frames
        }
    };
    Ok(WorldItemIdleAnimation {
        loop_,
        duration,
        easing,
        keyframes,
    })
}

fn decode_world_item_crafting(
    value: &Json,
    what: &str,
) -> Result<WorldItemCraftingAnimation, String> {
    let obj = read_object(value, what)?;
    let easing = match obj.get("easing") {
        None => Easing::Linear,
        Some(value) => {
            let text = read_string(value, &format!("{what}.easing"))?;
            Easing::parse(&text).ok_or_else(|| format!("Unknown easing '{text}'"))?
        }
    };
    let keyframes = match obj.get("keyframes") {
        None => Vec::new(),
        Some(value) => {
            let list_what = format!("{what}.keyframes");
            let list = read_array(value, &list_what)?;
            let mut frames = Vec::with_capacity(list.len());
            for (index, entry) in list.iter().enumerate() {
                let frame_what = format!("{list_what}[{index}]");
                let frame_obj = read_object(entry, &frame_what)?;
                let progress = read_f64(
                    frame_obj
                        .get("progress")
                        .ok_or_else(|| format!("{frame_what}: missing field 'progress'"))?,
                    &format!("{frame_what}.progress"),
                )? as f32;
                let offset = match frame_obj.get("offset") {
                    None => [0.0, 0.0, 0.0],
                    Some(value) => read_vec3(value, &format!("{frame_what}.offset"))?,
                };
                let rotation = match frame_obj.get("rotation") {
                    None => [0.0, 0.0, 0.0],
                    Some(value) => read_vec3(value, &format!("{frame_what}.rotation"))?,
                };
                let scale = match frame_obj.get("scale") {
                    None => [1.0, 1.0, 1.0],
                    Some(value) => read_scalar_or_vec3(value, &format!("{frame_what}.scale"))?,
                };
                let easing = decode_world_item_easing(frame_obj, "easing", &frame_what)?;
                frames.push(WorldItemCraftingKeyframe {
                    progress,
                    offset,
                    rotation,
                    scale,
                    easing,
                });
            }
            frames
        }
    };
    Ok(WorldItemCraftingAnimation { easing, keyframes })
}

fn decode_world_item(value: &Json, what: &str) -> Result<MultiblockWorldItem, String> {
    let obj = read_object(value, what)?;
    let id = read_string(
        obj.get("id")
            .ok_or_else(|| format!("{what}: missing field 'id'"))?,
        &format!("{what}.id"),
    )?;
    let slot = read_string(
        obj.get("slot")
            .ok_or_else(|| format!("{what}: missing field 'slot'"))?,
        &format!("{what}.slot"),
    )?;
    let render_type = match obj.get("render_type") {
        None => ItemDisplayContext::Fixed,
        Some(value) => {
            let text = read_string(value, &format!("{what}.render_type"))?;
            ItemDisplayContext::parse(&text)
                .ok_or_else(|| format!("Unknown display context '{text}'"))?
        }
    };
    let pos = match obj.get("pos") {
        None => [0.0, 0.0, 0.0],
        Some(value) => read_vec3(value, &format!("{what}.pos"))?,
    };
    let size = match obj.get("size") {
        None => [1.0, 1.0, 1.0],
        Some(value) => read_scalar_or_vec3(value, &format!("{what}.size"))?,
    };
    let rotation = match obj.get("rotation") {
        None => [0.0, 0.0, 0.0],
        Some(value) => read_vec3(value, &format!("{what}.rotation"))?,
    };
    let spin = match obj.get("spin") {
        None => [0.0, 0.0, 0.0],
        Some(value) => read_vec3(value, &format!("{what}.spin"))?,
    };
    let pivot = match obj.get("pivot") {
        None => None,
        Some(value) => Some(read_vec3(value, &format!("{what}.pivot"))?),
    };
    let idle = match obj.get("idle") {
        None => None,
        Some(value) => Some(decode_world_item_idle(value, &format!("{what}.idle"))?),
    };
    let crafting = match obj.get("crafting") {
        None => None,
        Some(value) => Some(decode_world_item_crafting(
            value,
            &format!("{what}.crafting"),
        )?),
    };
    Ok(MultiblockWorldItem {
        id,
        slot,
        render_type,
        pos,
        size,
        rotation,
        spin,
        pivot,
        idle,
        crafting,
    })
}

fn parse_world_items(id: &str, raw: &JsonObject) -> Result<Vec<MultiblockWorldItem>, String> {
    let Some(element) = raw.get("world_items") else {
        return Ok(Vec::new());
    };
    let list = read_array(element, "world_items").map_err(|message| {
        format!("Invalid world_items in multiblock definition {id}: {message}")
    })?;
    let mut items = Vec::with_capacity(list.len());
    for (index, entry) in list.iter().enumerate() {
        let item = decode_world_item(entry, &format!("world_items[{index}]")).map_err(
            |message| format!("Invalid world_items in multiblock definition {id}: {message}"),
        )?;
        items.push(item);
    }
    Ok(items)
}

fn to_face_set(directions: &[Direction]) -> FaceSet {
    FaceSet::from_directions(directions)
}

impl ItemSlotFile {
    fn to_slot(&self) -> Result<ItemSlot, String> {
        let position = match (self.x, self.y) {
            (None, None) => None,
            (Some(x), Some(y)) => {
                if x < 0 || y < 0 {
                    return Err("Slot position cannot be negative".to_string());
                }
                Some(SlotPosition { x, y })
            }
            _ => {
                return Err(format!(
                    "Item slot {} must define both x and y",
                    self.id
                ));
            }
        };
        if self.id.trim().is_empty() {
            return Err("Item slot id cannot be blank".to_string());
        }
        if !(1..=64).contains(&self.limit) {
            return Err("Item slot limit must be between 1 and 64".to_string());
        }
        let insert_faces = self
            .faces
            .as_ref()
            .and_then(|faces| faces.insert.as_deref())
            .map(to_face_set)
            .unwrap_or_else(|| self.role.default_insert_faces());
        let extract_faces = self
            .faces
            .as_ref()
            .and_then(|faces| faces.extract.as_deref())
            .map(to_face_set)
            .unwrap_or_else(|| self.role.default_extract_faces());
        Ok(ItemSlot {
            id: self.id.clone(),
            role: self.role,
            filter: self.filter.clone(),
            limit: self.limit,
            insert_faces,
            extract_faces,
            position,
        })
    }
}

impl FluidFile {
    fn to_tank(&self) -> Result<FluidTank, String> {
        if self.id.trim().is_empty() {
            return Err("Fluid tank id cannot be blank".to_string());
        }
        if self.capacity < 1 {
            return Err("Fluid tank capacity must be at least 1".to_string());
        }
        if self.max_receive < 0 || self.max_extract < 0 {
            return Err("Fluid tank transfer limits cannot be negative".to_string());
        }
        Ok(FluidTank {
            id: self.id.clone(),
            capacity: self.capacity,
            max_receive: self.max_receive,
            max_extract: self.max_extract,
            filter: self.filter.clone(),
            port: self.port.clone(),
        })
    }
}

impl EnergyFile {
    fn to_capability(&self) -> Result<EnergyCapability, String> {
        if self.id.trim().is_empty() {
            return Err("Energy capability id cannot be blank".to_string());
        }
        if self.capacity < 1 {
            return Err("Energy capacity must be at least 1".to_string());
        }
        if self.max_receive < 0 || self.max_extract < 0 {
            return Err("Energy transfer limits cannot be negative".to_string());
        }
        Ok(EnergyCapability {
            id: self.id.clone(),
            capacity: self.capacity,
            max_receive: self.max_receive,
            max_extract: self.max_extract,
        })
    }
}

impl PortsFile {
    fn to_ports(&self, snapshot: &RegistrySnapshot) -> Result<CapabilityPorts, String> {
        fn selectors(
            values: &Option<Vec<String>>,
            snapshot: &RegistrySnapshot,
        ) -> Result<Option<Vec<PortSelector>>, String> {
            match values {
                None => Ok(None),
                Some(list) => {
                    let mut out = Vec::with_capacity(list.len());
                    for value in list {
                        out.push(port_file_selector(value, snapshot)?);
                    }
                    Ok(Some(out))
                }
            }
        }
        Ok(CapabilityPorts {
            item: selectors(&self.item, snapshot)?,
            energy: selectors(&self.energy, snapshot)?,
            fluid: selectors(&self.fluid, snapshot)?,
            resources: BTreeMap::new(),
        })
    }
}

fn resource_configs(raw: &JsonObject) -> BTreeMap<String, Json> {
    let mut configs = BTreeMap::new();
    let Some(Json::Object(capabilities)) = raw.get("capabilities") else {
        return configs;
    };
    for (key, value) in capabilities {
        if key == "energy" || key == "fluids" {
            continue;
        }
        configs.insert(key.clone(), value.clone());
    }
    configs
}

fn resource_ports(
    raw: &JsonObject,
    snapshot: &RegistrySnapshot,
) -> Result<BTreeMap<String, Vec<PortSelector>>, String> {
    let mut resources = BTreeMap::new();
    let Some(Json::Object(ports)) = raw.get("capability_ports") else {
        return Ok(resources);
    };
    for (kind, value) in ports {
        if kind == "item" || kind == "energy" || kind == "fluid" {
            continue;
        }
        let Json::Array(list) = value else {
            return Err(format!(
                "capability_ports.{kind} must be an array of selectors"
            ));
        };
        let mut selectors = Vec::with_capacity(list.len());
        for element in list {
            let Json::String(text) = element else {
                return Err(format!(
                    "capability_ports.{kind} selectors must be strings"
                ));
            };
            selectors.push(port_file_selector(text, snapshot)?);
        }
        if kind.trim().is_empty() {
            return Err("Resource port kind cannot be blank".to_string());
        }
        resources.insert(kind.clone(), selectors);
    }
    Ok(resources)
}

// ---------------------------------------------------------------------------
// Builder.build() + createDefinition
// ---------------------------------------------------------------------------

pub(crate) fn validate_motions(
    pattern: &MultiblockPattern,
    motions: &[MultiblockMotion],
) -> Result<(), String> {
    let mut motion_ids: HashSet<String> = HashSet::new();
    let mut used_keys: HashSet<char> = HashSet::new();
    for motion in motions {
        if motion.id.trim().is_empty() {
            return Err("A multiblock motion needs a non-blank id".to_string());
        }
        if !motion_ids.insert(motion.id.clone()) {
            return Err(format!("Duplicate multiblock motion id: {}", motion.id));
        }
        if motion.keys.is_empty() {
            return Err(format!(
                "Multiblock motion '{}' needs at least one key",
                motion.id
            ));
        }
        if motion.damage < 0.0 {
            return Err(format!(
                "Multiblock motion '{}' has a negative damage",
                motion.id
            ));
        }
        if Identifier::parse(&motion.damage_source).is_err() {
            return Err(format!(
                "Multiblock motion '{}' has an invalid damage_source",
                motion.id
            ));
        }
        for &key in &motion.keys {
            if key == pattern.anchor {
                return Err(format!(
                    "Multiblock motion '{}' cannot use the anchor key '{key}'",
                    motion.id
                ));
            }
            if let Some(upgrade_key) = pattern.upgrade_key {
                if key == upgrade_key {
                    return Err(format!(
                        "Multiblock motion '{}' cannot use the upgrade key '{key}'",
                        motion.id
                    ));
                }
            }
            if !pattern.has_structural_symbol(key) {
                return Err(format!(
                    "Multiblock motion '{}' uses key '{key}' that is not part of the pattern",
                    motion.id
                ));
            }
            if !used_keys.insert(key) {
                return Err(format!(
                    "Key '{key}' is used by more than one multiblock motion"
                ));
            }
        }
        let animation = &motion.animation;
        if animation.duration < 0 {
            return Err(format!(
                "Multiblock motion '{}' has a negative animation duration",
                motion.id
            ));
        }
        let mut previous_time = -1;
        for frame in &animation.keyframes {
            if frame.time < 0 || frame.time > animation.duration {
                return Err(format!(
                    "Multiblock motion '{}' has a keyframe outside 0..{}: {}",
                    motion.id, animation.duration, frame.time
                ));
            }
            if frame.time < previous_time {
                return Err(format!(
                    "Multiblock motion '{}' keyframes must be sorted by time",
                    motion.id
                ));
            }
            previous_time = frame.time;
        }
    }
    Ok(())
}

fn require_finite_vec3(label: &str, value: [f64; 3]) -> Result<(), String> {
    if !value.iter().all(|component| component.is_finite()) {
        return Err(format!("{label} must contain finite numbers"));
    }
    Ok(())
}

fn require_positive_vec3(label: &str, value: [f64; 3]) -> Result<(), String> {
    require_finite_vec3(label, value)?;
    if value.iter().any(|component| *component <= 0.0) {
        return Err(format!("{label} must be greater than zero"));
    }
    Ok(())
}

fn validate_idle_animation(id: &str, idle: &WorldItemIdleAnimation) -> Result<(), String> {
    if idle.duration <= 0 {
        return Err(format!(
            "World item '{id}' idle animation needs duration > 0"
        ));
    }
    if idle.keyframes.is_empty() {
        return Err(format!(
            "World item '{id}' idle animation needs at least one keyframe"
        ));
    }
    let mut previous_time = i32::MIN;
    for frame in &idle.keyframes {
        if frame.time < 0 || frame.time > idle.duration {
            return Err(format!(
                "World item '{id}' idle keyframe outside 0..{}: {}",
                idle.duration, frame.time
            ));
        }
        if frame.time < previous_time {
            return Err(format!(
                "World item '{id}' idle keyframes must be sorted by time"
            ));
        }
        require_finite_vec3(&format!("World item '{id}' idle offset"), frame.offset)?;
        require_finite_vec3(&format!("World item '{id}' idle rotation"), frame.rotation)?;
        require_positive_vec3(&format!("World item '{id}' idle scale"), frame.scale)?;
        previous_time = frame.time;
    }
    Ok(())
}

fn validate_crafting_animation(
    id: &str,
    crafting: &WorldItemCraftingAnimation,
) -> Result<(), String> {
    if crafting.keyframes.is_empty() {
        return Err(format!(
            "World item '{id}' crafting animation needs at least one keyframe"
        ));
    }
    let mut previous_progress = f32::NEG_INFINITY;
    for frame in &crafting.keyframes {
        let progress = frame.progress;
        if !progress.is_finite() || !(0.0..=1.0).contains(&progress) {
            return Err(format!(
                "World item '{id}' crafting keyframe progress must be in 0..1: {progress}"
            ));
        }
        if progress < previous_progress {
            return Err(format!(
                "World item '{id}' crafting keyframes must be sorted by progress"
            ));
        }
        require_finite_vec3(&format!("World item '{id}' crafting offset"), frame.offset)?;
        require_finite_vec3(
            &format!("World item '{id}' crafting rotation"),
            frame.rotation,
        )?;
        require_positive_vec3(
            &format!("World item '{id}' crafting scale"),
            frame.scale,
        )?;
        previous_progress = progress;
    }
    Ok(())
}

fn validate_world_items(definition: &MultiblockDefinition) -> Result<(), String> {
    let items = &definition.world_items;
    if items.is_empty() {
        return Ok(());
    }
    if items.len() > MAX_WORLD_ITEMS {
        return Err(format!(
            "A multiblock definition supports at most {MAX_WORLD_ITEMS} world_items entries"
        ));
    }
    let valid_slots: HashSet<String> = if definition.item_slots.is_empty() {
        let size = definition.inventory_rows * 9;
        (0..size).map(|index| format!("slot_{index}")).collect()
    } else {
        definition
            .item_slots
            .iter()
            .map(|slot| slot.id.clone())
            .collect()
    };
    let mut world_item_ids: HashSet<String> = HashSet::new();
    for item in items {
        if item.id.trim().is_empty() {
            return Err("A world item needs a non-blank id".to_string());
        }
        if !world_item_ids.insert(item.id.clone()) {
            return Err(format!("Duplicate world item id: {}", item.id));
        }
        if item.slot.trim().is_empty() || !valid_slots.contains(&item.slot) {
            return Err(format!(
                "World item '{}' references unknown item slot '{}'",
                item.id, item.slot
            ));
        }
        require_finite_vec3(&format!("World item '{}' pos", item.id), item.pos)?;
        require_finite_vec3(&format!("World item '{}' rotation", item.id), item.rotation)?;
        require_finite_vec3(&format!("World item '{}' spin", item.id), item.spin)?;
        if let Some(pivot) = item.pivot {
            require_finite_vec3(&format!("World item '{}' pivot", item.id), pivot)?;
        }
        require_positive_vec3(&format!("World item '{}' size", item.id), item.size)?;
        if let Some(idle) = &item.idle {
            validate_idle_animation(&item.id, idle)?;
        }
        if let Some(crafting) = &item.crafting {
            validate_crafting_animation(&item.id, crafting)?;
        }
    }
    Ok(())
}

fn validate_capability_ports(pattern: &MultiblockPattern, ports: &CapabilityPorts) -> Result<(), String> {
    let mut symbols: HashSet<char> = HashSet::new();
    for cell in &pattern.cells {
        symbols.insert(cell.symbol);
    }
    let lists: [Option<&Vec<PortSelector>>; 3] = [
        ports.item.as_ref(),
        ports.energy.as_ref(),
        ports.fluid.as_ref(),
    ];
    let mut all: Vec<&[PortSelector]> = Vec::new();
    for list in lists.into_iter().flatten() {
        all.push(list.as_slice());
    }
    for list in ports.resources.values() {
        all.push(list.as_slice());
    }
    for selectors in all {
        for selector in selectors {
            if let Some(symbol) = selector.symbol() {
                if !symbols.contains(&symbol) {
                    return Err(format!(
                        "Capability port symbol '{symbol}' is not used by the pattern"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn validate_fluid_ports(definition: &MultiblockDefinition) -> Result<(), String> {
    let mut symbols: HashSet<char> = HashSet::new();
    for cell in &definition.pattern.cells {
        symbols.insert(cell.symbol);
    }
    for tank in &definition.fluid_tanks {
        let Some(selector) = &tank.port else {
            continue;
        };
        let Some(symbol) = selector.symbol() else {
            continue;
        };
        if !symbols.contains(&symbol) {
            return Err(format!(
                "Fluid tank '{}' port key '{symbol}' is not used by the pattern",
                tank.id
            ));
        }
        if let Some(fluid_ports) = &definition.capability_ports.fluid {
            let possible = fluid_ports
                .iter()
                .any(|port| port.symbol().map(|value| value == symbol).unwrap_or(true));
            if !possible {
                return Err(format!(
                    "Fluid tank '{}' port key '{symbol}' is not selected by capability_ports.fluid",
                    tank.id
                ));
            }
        }
    }
    Ok(())
}

fn create_definition(
    file_id: &Identifier,
    file: &DecodedFile,
    raw: &JsonObject,
    snapshot: &RegistrySnapshot,
) -> Result<MultiblockDefinition, String> {
    if file.id != file_id.to_string() {
        return Err(format!(
            "Definition id {} does not match file id {file_id}",
            file.id
        ));
    }
    if file.schema_version != CURRENT_SCHEMA_VERSION {
        return Err(format!("Unsupported schema_version: {}", file.schema_version));
    }

    let pattern = build_pattern(
        &file.pattern,
        file.upgrades.as_ref().map(|upgrades| upgrades.key),
    )?;
    let upgrades = match &file.upgrades {
        Some(upgrades) => build_upgrades(upgrades)?,
        None => Vec::new(),
    };
    let motions = parse_motions(&file_id.to_string(), raw)?;
    let world_items = parse_world_items(&file_id.to_string(), raw)?;

    let mut item_slots = Vec::with_capacity(file.item_slots.len());
    for slot in &file.item_slots {
        item_slots.push(slot.to_slot()?);
    }
    let mut fluid_tanks = Vec::with_capacity(file.capabilities.fluids.len());
    for fluid in &file.capabilities.fluids {
        fluid_tanks.push(fluid.to_tank()?);
    }

    let resource_configs = resource_configs(raw);
    let mut resource_tanks: BTreeMap<String, Vec<ResourceTankInfo>> = BTreeMap::new();
    for (kind, config) in &resource_configs {
        let Some(type_) = crate::addons::MultiblockAddons::get(kind) else {
            return Err(format!(
                "Unknown multiblock resource kind '{kind}': is the addon installed?"
            ));
        };
        resource_tanks.insert(kind.clone(), type_.describe_tanks(Some(config)));
    }
    let resource_ports = resource_ports(raw, snapshot)?;
    let base_ports = match &file.capability_ports {
        Some(ports) => ports.to_ports(snapshot)?,
        None => CapabilityPorts::all(),
    };
    let capability_ports = CapabilityPorts {
        item: base_ports.item,
        energy: base_ports.energy,
        fluid: base_ports.fluid,
        resources: resource_ports,
    };

    let energy = match &file.capabilities.energy {
        Some(energy) => Some(energy.to_capability()?),
        None => None,
    };

    let definition = MultiblockDefinition {
        id: file_id.to_string(),
        schema_version: file.schema_version,
        mtype: file.mtype,
        priority: file.priority,
        tier: file.tier,
        pattern,
        upgrades,
        motions,
        world_items,
        inventory_rows: file.inventory_rows,
        item_slots,
        energy,
        fluid_tanks,
        gui: file.gui.clone(),
        sounds: file.sounds.clone(),
        textures: file.textures.clone(),
        model: file.model.clone(),
        shape: file.shape.clone(),
        capability_ports,
        resource_configs,
        resource_tanks,
        recipe: raw.get("recipe").cloned(),
    };

    // MultiblockDefinition.Builder.build(), na mesma ordem.
    if !definition.upgrades.is_empty() && !definition.pattern.has_upgrade_key() {
        return Err("Multiblock upgrades need an upgrade key in the pattern".to_string());
    }
    if definition.upgrades.is_empty() && definition.pattern.has_upgrade_key() {
        return Err(format!(
            "Upgrade key '{}' is present in the pattern but no boosters were defined",
            definition.pattern.upgrade_key()
        ));
    }
    let mut slot_ids: HashSet<String> = HashSet::new();
    for slot in &definition.item_slots {
        if !slot_ids.insert(slot.id.clone()) {
            return Err(format!("Duplicate item slot id: {}", slot.id));
        }
    }
    let mut tank_ids: HashSet<String> = HashSet::new();
    for tank in &definition.fluid_tanks {
        if !tank_ids.insert(tank.id.clone()) {
            return Err(format!("Duplicate fluid tank id: {}", tank.id));
        }
    }
    if let Some(energy) = &definition.energy {
        if tank_ids.contains(&energy.id) {
            return Err(format!(
                "Energy capability id conflicts with a fluid tank id: {}",
                energy.id
            ));
        }
    }
    for (kind, tanks) in &definition.resource_tanks {
        if !definition.resource_configs.contains_key(kind) {
            return Err(format!("Missing resource config for kind: {kind}"));
        }
        for tank in tanks {
            if !tank_ids.insert(tank.id.clone()) {
                return Err(format!("Duplicate resource tank id: {}", tank.id));
            }
        }
    }
    for kind in definition.resource_configs.keys() {
        if !definition.resource_tanks.contains_key(kind) {
            return Err(format!("Missing resource tanks for kind: {kind}"));
        }
    }
    validate_motions(&definition.pattern, &definition.motions)?;
    validate_world_items(&definition)?;
    validate_capability_ports(&definition.pattern, &definition.capability_ports)?;

    validate_fluid_ports(&definition)?;
    MultiblockMenuLayout::create(Some(&definition))?;
    Ok(definition)
}

// ---------------------------------------------------------------------------
// API publica
// ---------------------------------------------------------------------------

/// Decodifica e cria a definicao. Erros de decode vem prefixados como
/// `Invalid multiblock definition <id>: ...`; os de build ficam com a
/// mensagem original (como no loader Java).
pub fn decode_and_create(
    file_id: &Identifier,
    raw: &JsonObject,
    snapshot: &RegistrySnapshot,
) -> Result<MultiblockDefinition, String> {
    let file = decode_file(raw, snapshot)
        .map_err(|message| format!("Invalid multiblock definition {file_id}: {message}"))?;
    create_definition(file_id, &file, raw, snapshot)
}

/// `MultiblockDefinitionFiles.isTemplate`.
pub fn is_template(file: &JsonObject) -> Result<bool, String> {
    match file.get("template") {
        None => Ok(false),
        Some(Json::Bool(flag)) => Ok(*flag),
        Some(_) => Err("template must be a boolean".to_string()),
    }
}

/// `MultiblockDefinitionFiles.parentId`.
pub fn parent_id(file: &JsonObject) -> Result<Option<Identifier>, String> {
    let extends = file.get("extends");
    let family = file.get("family");
    if extends.is_some() && family.is_some() {
        return Err("Use either extends or family, not both".to_string());
    }
    let parent = match extends.or(family) {
        None => return Ok(None),
        Some(value) => value,
    };
    let text = match parent {
        Json::String(text) => text.clone(),
        _ => {
            return Err(format!(
                "Invalid parent reference: expected string identifier"
            ))
        }
    };
    Identifier::parse(&text)
        .map(Some)
        .map_err(|_| format!("Invalid parent reference: Not a valid resource location: {text}"))
}

/// `MultiblockDefinitionLoader.isExampleDisabled`.
pub fn is_example_disabled(json: &JsonObject) -> bool {
    match json.get("type") {
        Some(Json::String(name)) if MultiblockType::is_example_serialized_name(name) => {
            !config::examples_enabled()
        }
        _ => false,
    }
}

/// Resolve `extends`/`family`/`template`/`overrides` como
/// `MultiblockDefinitionFiles.resolve` (com cache em `resolved`).
pub fn resolve_files(
    id: &Identifier,
    files: &BTreeMap<Identifier, JsonObject>,
    resolved: &mut BTreeMap<Identifier, JsonObject>,
    resolving: &mut HashSet<Identifier>,
) -> Result<JsonObject, String> {
    if let Some(cached) = resolved.get(id) {
        return Ok(cached.clone());
    }
    let Some(file) = files.get(id) else {
        return Err(format!("Unknown parent multiblock: {id}"));
    };
    if !resolving.insert(id.clone()) {
        return Err(format!("Circular extends involving {id}"));
    }
    let outcome = (|| -> Result<JsonObject, String> {
        let mut result = JsonObject::new();
        if let Some(parent) = parent_id(file)? {
            result = resolve_files(&parent, files, resolved, resolving)?;
        }
        apply_layer(&mut result, file)?;
        result.remove("extends");
        result.remove("family");
        result.remove("overrides");
        result.remove("template");
        resolved.insert(id.clone(), result.clone());
        Ok(result)
    })();
    resolving.remove(id);
    outcome
}

fn is_inheritance_key(key: &str) -> bool {
    matches!(key, "extends" | "family" | "overrides" | "template")
}

fn apply_layer(target: &mut JsonObject, layer: &JsonObject) -> Result<(), String> {
    for (key, value) in layer {
        if is_inheritance_key(key) {
            continue;
        }
        merge_json(target, key, value);
    }
    let Some(overrides) = layer.get("overrides") else {
        return Ok(());
    };
    let Json::Object(overrides) = overrides else {
        return Err("overrides must be an object".to_string());
    };
    for (key, value) in overrides {
        if is_inheritance_key(key) {
            return Err(format!("overrides cannot define {key}"));
        }
        merge_json(target, key, value);
    }
    Ok(())
}

fn merge_json(target: &mut JsonObject, key: &str, value: &Json) {
    if let Json::Object(value_obj) = value {
        if let Some(Json::Object(existing)) = target.get(key) {
            let mut merged = existing.clone();
            for (inner_key, inner_value) in value_obj {
                merge_json(&mut merged, inner_key, inner_value);
            }
            target.insert(key.to_string(), Json::Object(merged));
            return;
        }
    }
    target.insert(key.to_string(), value.clone());
}

/// Resolve e decodifica todos os arquivos preparados (o `applyDefinitions` do
/// Java, sem o log). Retorna definicoes e JSONs resolvidos ativos.
pub fn apply_definitions(
    prepared: &BTreeMap<Identifier, JsonObject>,
    snapshot: &RegistrySnapshot,
) -> (BTreeMap<Identifier, MultiblockDefinition>, BTreeMap<Identifier, JsonObject>) {
    // `apply_definitions_with_log` permite o chamador coletar mensagens.
    apply_definitions_with_log(prepared, snapshot, &mut |_| {})
}

pub fn apply_definitions_with_log(
    prepared: &BTreeMap<Identifier, JsonObject>,
    snapshot: &RegistrySnapshot,
    log: &mut dyn FnMut(String),
) -> (BTreeMap<Identifier, MultiblockDefinition>, BTreeMap<Identifier, JsonObject>) {
    let mut referenced_templates: HashSet<Identifier> = HashSet::new();
    for file in prepared.values() {
        if let Ok(Some(parent)) = parent_id(file) {
            referenced_templates.insert(parent);
        }
    }

    let mut resolved: BTreeMap<Identifier, JsonObject> = BTreeMap::new();
    let mut synced: BTreeMap<Identifier, JsonObject> = BTreeMap::new();
    let mut definitions: BTreeMap<Identifier, MultiblockDefinition> = BTreeMap::new();

    for (id, file) in prepared {
        let outcome = (|| -> Result<Option<(MultiblockDefinition, JsonObject)>, String> {
            if is_template(file)? {
                return Ok(None);
            }
            if is_example_disabled(file) {
                return Ok(None);
            }
            let mut resolving = HashSet::new();
            let resolved_file = resolve_files(id, prepared, &mut resolved, &mut resolving)?;
            if !resolved_file.contains_key("pattern") && referenced_templates.contains(id) {
                return Ok(None);
            }
            if is_example_disabled(&resolved_file) {
                return Ok(None);
            }
            let definition = decode_and_create(id, &resolved_file, snapshot)?;
            Ok(Some((definition, resolved_file)))
        })();
        match outcome {
            Ok(Some((definition, resolved_file))) => {
                definitions.insert(id.clone(), definition);
                synced.insert(id.clone(), resolved_file);
            }
            Ok(None) => {}
            Err(message) => {
                log(format!(
                    "Failed to load multiblock definition {id}: {message}"
                ));
            }
        }
    }

    (definitions, synced)
}

/// `MultiblockDefinitionLoader.applyResolved`: arquivos ja resolvidos vindos
/// do servidor (sem resolver extends; pula sem `pattern` ou exemplo desligado).
pub fn apply_resolved_with_log(
    files: &BTreeMap<Identifier, JsonObject>,
    snapshot: &RegistrySnapshot,
    log: &mut dyn FnMut(String),
) -> (BTreeMap<Identifier, MultiblockDefinition>, BTreeMap<Identifier, JsonObject>) {
    let mut definitions: BTreeMap<Identifier, MultiblockDefinition> = BTreeMap::new();
    let mut enabled: BTreeMap<Identifier, JsonObject> = BTreeMap::new();
    for (id, json) in files {
        if !json.contains_key("pattern") {
            continue;
        }
        if is_example_disabled(json) {
            continue;
        }
        match decode_and_create(id, json, snapshot) {
            Ok(definition) => {
                definitions.insert(id.clone(), definition);
                enabled.insert(id.clone(), json.clone());
            }
            Err(message) => {
                log(format!(
                    "Failed to load synced multiblock definition {id}: {message}"
                ));
            }
        }
    }
    (definitions, enabled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use mod_api::serde_json::json;
    use mod_api::StructureRotation;

    use crate::addons::{build_generic_storage, MultiblockAddons, MultiblockResourceType};
    use crate::callbacks::SharedCallback;
    use crate::storage::{MultiblockResourceStorage, ResourceStorageHooks};

    struct FixedType {
        id: &'static str,
        tanks: Vec<ResourceTankInfo>,
    }

    impl MultiblockResourceType for FixedType {
        fn id(&self) -> &str {
            self.id
        }

        fn create_storage(
            &self,
            definition: &MultiblockDefinition,
            config: Option<&Json>,
            on_changed: SharedCallback,
        ) -> MultiblockResourceStorage {
            build_generic_storage(
                self.id,
                config,
                definition.resource_tanks(self.id),
                on_changed,
                ResourceStorageHooks::default(),
            )
        }

        fn describe_tanks(&self, _config: Option<&Json>) -> Vec<ResourceTankInfo> {
            self.tanks.clone()
        }

        fn validate_resource_id(&self, id: &str) -> Result<String, String> {
            Ok(id.to_string())
        }

        fn display_name(&self, id: &str) -> mod_api::Text {
            mod_api::Text::literal(id)
        }

        fn color(&self, _id: &str) -> u32 {
            0xFFFF_FFFF
        }
    }

    fn snapshot() -> RegistrySnapshot {
        RegistrySnapshot {
            blocks: ["minecraft:stone".to_string()].into_iter().collect(),
            block_properties: HashMap::new(),
            items: HashSet::new(),
        }
    }

    fn definition_json(capabilities: Json, gui: Option<Json>) -> JsonObject {
        let mut value = json!({
            "schema_version": 2,
            "id": "infinity_nexus_multiblock:parse_definition_test",
            "type": "storage_exemple",
            "capabilities": capabilities,
            "pattern": {
                "anchor": "C",
                "layers": [["ACA"]],
                "matchers": {"A": "minecraft:stone"}
            }
        });
        if let Some(gui) = gui {
            value["gui"] = gui;
        }
        value.as_object().expect("object").clone()
    }

    fn file_id() -> Identifier {
        Identifier::parse("infinity_nexus_multiblock:parse_definition_test").expect("id")
    }

    #[test]
    fn registered_kind_describes_tanks_and_keeps_them_in_the_definition() {
        let raw = definition_json(
            json!({
                "chemical": [
                    {"id": "gas", "capacity": 1000},
                    {"id": "plasma", "capacity": 500}
                ]
            }),
            None,
        );
        let definition =
            decode_and_create(&file_id(), &raw, &snapshot()).expect("valid definition");
        assert_eq!(
            definition.resource_tanks("chemical"),
            &[
                ResourceTankInfo::new("gas", 1000),
                ResourceTankInfo::new("plasma", 500),
            ]
        );
        assert!(definition.resource_tanks("mana").is_empty());
        assert_eq!(definition.resource_kinds(), vec!["chemical"]);
    }

    #[test]
    fn unknown_resource_kind_reports_the_install_hint() {
        let raw = definition_json(json!({"unknown_parse_kind": []}), None);
        let error = decode_and_create(&file_id(), &raw, &snapshot())
            .expect_err("unknown kind must fail");
        assert_eq!(
            error,
            "Unknown multiblock resource kind 'unknown_parse_kind': is the addon installed?"
        );
    }

    #[test]
    fn duplicate_resource_tank_ids_across_or_within_kinds_are_rejected() {
        let raw = definition_json(
            json!({
                "chemical": [
                    {"id": "gas", "capacity": 1000},
                    {"id": "gas", "capacity": 500}
                ]
            }),
            None,
        );
        let error = decode_and_create(&file_id(), &raw, &snapshot())
            .expect_err("duplicate tank must fail");
        assert_eq!(error, "Duplicate resource tank id: gas");

        let raw = definition_json(
            json!({
                "chemical": [{"id": "shared", "capacity": 1000}],
                "mana": [{"id": "shared", "capacity": 500}]
            }),
            None,
        );
        let error = decode_and_create(&file_id(), &raw, &snapshot())
            .expect_err("duplicate across kinds must fail");
        assert_eq!(error, "Duplicate resource tank id: shared");
    }

    #[test]
    fn custom_registered_type_uses_describe_tanks_and_validates_resource_gui() {
        MultiblockAddons::register(Arc::new(FixedType {
            id: "test_parse_custom",
            tanks: vec![ResourceTankInfo::new("custom_tank", 321)],
        }));
        let raw = definition_json(
            json!({"test_parse_custom": [{"id": "ignored", "capacity": 1}]}),
            Some(json!({
                "elements": [
                    {"type": "resource_bar", "x": 8, "y": 20, "width": 8, "height": 54,
                     "capability": "test_parse_custom", "slot": "custom_tank"},
                    {"type": "resource_list", "x": 20, "y": 20, "width": 36, "height": 36,
                     "capability": "test_parse_custom"},
                    {"type": "player_inventory", "x": 8, "y": 84}
                ]
            })),
        );
        let definition =
            decode_and_create(&file_id(), &raw, &snapshot()).expect("custom kind definition");
        assert_eq!(
            definition.resource_tanks("test_parse_custom"),
            &[ResourceTankInfo::new("custom_tank", 321)]
        );
        let layout = MultiblockMenuLayout::create(Some(&definition)).expect("layout");
        assert!(layout
            .elements
            .iter()
            .any(|element| element.kind == GuiElementType::ResourceBar));
        assert!(layout
            .elements
            .iter()
            .any(|element| element.kind == GuiElementType::ResourceList));

        // GUI com kind nao registrado continua rejeitada pelo layout.
        let bad = definition_json(
            json!({"test_parse_custom": [{"id": "custom_tank", "capacity": 321}]}),
            Some(json!({
                "elements": [
                    {"type": "resource_list", "x": 20, "y": 20, "width": 36, "height": 36,
                     "capability": "unknown_gui_kind"},
                    {"type": "player_inventory", "x": 8, "y": 84}
                ]
            })),
        );
        let error = decode_and_create(&file_id(), &bad, &snapshot())
            .expect_err("unknown gui kind must fail");
        assert_eq!(error, "Unknown resource kind in gui: unknown_gui_kind");
    }

    #[test]
    fn sounds_parse_processing_and_finish_and_reject_invalid_identifiers() {
        let mut raw = definition_json(json!({}), None);
        raw.insert(
            "sounds".to_string(),
            json!({
                "processing": "test:block.processing",
                "finish": "test:block.finish"
            }),
        );
        let definition =
            decode_and_create(&file_id(), &raw, &snapshot()).expect("valid sounds");
        assert_eq!(
            definition.sounds.processing.as_deref(),
            Some("test:block.processing")
        );
        assert_eq!(
            definition.sounds.finish.as_deref(),
            Some("test:block.finish")
        );
        assert!(!definition.sounds.is_empty());

        // Parcial e vazio.
        raw.insert("sounds".to_string(), json!({"finish": "minecraft:ui.button.click"}));
        let definition =
            decode_and_create(&file_id(), &raw, &snapshot()).expect("partial sounds");
        assert_eq!(definition.sounds.processing, None);
        assert_eq!(
            definition.sounds.finish.as_deref(),
            Some("minecraft:ui.button.click")
        );
        raw.insert("sounds".to_string(), json!({}));
        let definition = decode_and_create(&file_id(), &raw, &snapshot()).expect("empty sounds");
        assert!(definition.sounds.is_empty());
        assert_eq!(definition.sounds, MultiblockSounds::EMPTY);
        assert!(MultiblockSounds::default().is_empty());

        // Identifier invalido em cada campo.
        raw.insert("sounds".to_string(), json!({"processing": "Not Valid"}));
        let error = decode_and_create(&file_id(), &raw, &snapshot())
            .expect_err("invalid processing must fail");
        assert!(
            error.contains("Not a valid resource location: Not Valid"),
            "{error}"
        );
        raw.insert("sounds".to_string(), json!({"finish": "Not Valid"}));
        let error = decode_and_create(&file_id(), &raw, &snapshot())
            .expect_err("invalid finish must fail");
        assert!(
            error.contains("Not a valid resource location: Not Valid"),
            "{error}"
        );
        raw.insert("sounds".to_string(), json!({"processing": 5}));
        let error = decode_and_create(&file_id(), &raw, &snapshot())
            .expect_err("non-string processing must fail");
        assert!(error.contains("expected string"), "{error}");
    }

    fn rich_snapshot() -> RegistrySnapshot {
        RegistrySnapshot {
            blocks: ["minecraft:stone".to_string()].into_iter().collect(),
            block_properties: HashMap::from([(
                "minecraft:stone".to_string(),
                HashMap::from([(
                    "facing".to_string(),
                    vec!["north".to_string(), "south".to_string()],
                )]),
            )]),
            items: ["minecraft:coal".to_string()].into_iter().collect(),
        }
    }

    fn rich_definition_json() -> JsonObject {
        let mut raw = definition_json(json!({}), None);
        raw.insert(
            "pattern".to_string(),
            json!({
                "anchor": "C",
                "layers": [["ACA"]],
                "matchers": {"A": "minecraft:stone"}
            }),
        );
        raw
    }

    #[test]
    fn matcher_strings_and_objects_validate_blocks_tags_and_states() {
        let snapshot = rich_snapshot();
        let matcher = parse_matcher_string("minecraft:stone", &snapshot).expect("block");
        assert_eq!(matcher.block_id(), Some("minecraft:stone"));
        let matcher = parse_matcher_string("#minecraft:logs", &snapshot).expect("tag");
        assert_eq!(matcher.tag_id(), Some("minecraft:logs"));
        assert_eq!(
            parse_matcher_string("minecraft:dirt", &snapshot).unwrap_err(),
            "Unknown block: minecraft:dirt"
        );
        assert!(parse_matcher_string("Not Valid", &snapshot).is_err());
        assert!(parse_matcher_string("#Not Valid", &snapshot).is_err());

        let matcher = decode_matcher(
            &json!({"block": "minecraft:stone", "state": {"facing": "north"}}),
            &snapshot,
            "matchers.A",
        )
        .expect("block state");
        match matcher.kind {
            MatcherKind::BlockState {
                block_id,
                properties,
                ..
            } => {
                assert_eq!(block_id, "minecraft:stone");
                assert_eq!(properties, vec![("facing".to_string(), "north".to_string())]);
            }
            other => panic!("expected BlockState, got {other:?}"),
        }

        let matcher = decode_matcher(&json!({"block": "minecraft:stone"}), &snapshot, "m")
            .expect("block object");
        assert_eq!(matcher.block_id(), Some("minecraft:stone"));
        let matcher = decode_matcher(&json!({"tag": "#minecraft:logs"}), &snapshot, "m")
            .expect("tag object");
        assert_eq!(matcher.tag_id(), Some("minecraft:logs"));
        let matcher = decode_matcher(
            &json!({"tag": "minecraft:logs", "state": {"axis": "y"}}),
            &snapshot,
            "m",
        )
        .expect("tag state object");
        match matcher.kind {
            MatcherKind::TagState {
                tag_id, properties, ..
            } => {
                assert_eq!(tag_id, "minecraft:logs");
                assert_eq!(properties, vec![("axis".to_string(), "y".to_string())]);
            }
            other => panic!("expected TagState, got {other:?}"),
        }

        // Erros do codec Java: bloco ou tag exclusivos, state validado.
        for bad in [json!({}), json!({"block": "minecraft:stone", "tag": "minecraft:logs"})] {
            assert_eq!(
                decode_matcher(&bad, &snapshot, "m").unwrap_err(),
                "Matcher objects need exactly one of 'block' or 'tag'"
            );
        }
        assert_eq!(
            decode_matcher(
                &json!({"block": "minecraft:dirt", "state": {"facing": "north"}}),
                &snapshot,
                "m"
            )
            .unwrap_err(),
            "Unknown block: minecraft:dirt"
        );
        assert_eq!(
            decode_matcher(
                &json!({"block": "minecraft:stone", "state": {"axis": "y"}}),
                &snapshot,
                "m"
            )
            .unwrap_err(),
            "Unknown block state property 'axis' for minecraft:stone"
        );
        assert_eq!(
            decode_matcher(
                &json!({"block": "minecraft:stone", "state": {"facing": "east"}}),
                &snapshot,
                "m"
            )
            .unwrap_err(),
            "Invalid value 'east' for block state property 'facing'"
        );
        assert_eq!(
            decode_matcher(&json!(5), &snapshot, "matchers.A").unwrap_err(),
            "matchers.A: expected string or matcher object"
        );
    }

    #[test]
    fn port_selectors_handle_symbols_tags_blocks_and_whitespace() {
        let snapshot = rich_snapshot();
        let symbol = parse_port_selector("A", &snapshot).expect("symbol");
        assert_eq!(symbol.symbol(), Some('A'));
        let symbol = parse_port_selector("é", &snapshot).expect("single utf16 symbol");
        assert_eq!(symbol.symbol(), Some('é'));
        assert!(parse_port_selector("", &snapshot).is_none());
        assert!(parse_port_selector("   ", &snapshot).is_none());
        // Emoji tem 2 unidades UTF-16 e nao e' identificador valido.
        assert!(parse_port_selector("😀", &snapshot).is_none());
        let tag = parse_port_selector(" #minecraft:logs ", &snapshot).expect("tag selector");
        let matcher = tag.matcher().expect("matcher variant");
        assert_eq!(matcher.tag_id(), Some("minecraft:logs"));
        let block = parse_port_selector("minecraft:stone", &snapshot).expect("block selector");
        assert_eq!(
            block.matcher().and_then(BlockMatcher::block_id),
            Some("minecraft:stone")
        );
        assert!(parse_port_selector("minecraft:dirt", &snapshot).is_none());
        assert!(parse_port_selector("Not Valid", &snapshot).is_none());

        let mut raw = rich_definition_json();
        raw.insert(
            "capability_ports".to_string(),
            json!({
                "item": ["A"],
                "energy": ["#test:energy_ports"],
                "fluid": ["minecraft:stone"]
            }),
        );
        let definition = decode_and_create(&file_id(), &raw, &snapshot).expect("ports");
        let item = definition.capability_ports.item.as_ref().expect("item ports");
        assert_eq!(item.len(), 1);
        assert_eq!(item[0].symbol(), Some('A'));
        let energy = definition.capability_ports.energy.as_ref().expect("energy ports");
        assert_eq!(
            energy[0].matcher().and_then(BlockMatcher::tag_id),
            Some("test:energy_ports")
        );
        let fluid = definition.capability_ports.fluid.as_ref().expect("fluid ports");
        assert_eq!(
            fluid[0].matcher().and_then(BlockMatcher::block_id),
            Some("minecraft:stone")
        );

        raw.insert(
            "capability_ports".to_string(),
            json!({"fluid": [" "]}),
        );
        let error = decode_and_create(&file_id(), &raw, &snapshot)
            .expect_err("space symbol must fail");
        assert!(
            error.contains("A capability port symbol cannot be a space"),
            "{error}"
        );
        raw.insert(
            "capability_ports".to_string(),
            json!({"fluid": ["minecraft:dirt"]}),
        );
        let error = decode_and_create(&file_id(), &raw, &snapshot)
            .expect_err("unknown block port must fail");
        assert!(
            error.contains("Invalid capability port 'minecraft:dirt': Unknown block: minecraft:dirt"),
            "{error}"
        );
    }

    #[test]
    fn gui_colors_and_defaults_match_java_codec() {
        let snapshot = rich_snapshot();
        let mut raw = rich_definition_json();
        raw.insert(
            "item_slots".to_string(),
            json!([{"id": "input", "role": "input"}]),
        );
        raw.insert(
            "gui".to_string(),
            json!({
                "width": 200,
                "height": 180,
                "elements": [
                    {"type": "player_inventory"},
                    {"type": "text", "text": "A", "color": "#FF00FF"},
                    {"type": "text", "color": "0x80112233"},
                    {"type": "text", "color": "12345"},
                    {"type": "text", "color": "ABCDEF"},
                    {"type": "text", "color": "FF00FF"},
                    {"type": "text", "color": "-1"},
                    {"type": "text"},
                    {"type": "slot", "slot": "input", "x": 8, "y": 9, "width": 18, "height": 18}
                ]
            }),
        );
        let definition =
            decode_and_create(&file_id(), &raw, &snapshot).expect("gui definition");
        let gui = definition.gui.as_ref().expect("gui");
        assert_eq!(gui.width, 200);
        assert_eq!(gui.height, 180);
        assert_eq!(gui.texture_width, 256);
        assert_eq!(gui.texture_height, 256);
        assert_eq!(gui.texture, None);
        assert_eq!(gui.elements.len(), 9);
        assert_eq!(gui.elements[0].kind, GuiElementType::PlayerInventory);
        let colors: Vec<i32> = gui.elements[1..7].iter().map(|element| element.color).collect();
        assert_eq!(
            colors,
            vec![
                0xFFFF00FFu32 as i32,
                0x80112233u32 as i32,
                // Decimal sem alpha vira opaco no `GuiElement::new`.
                0xFF000000u32 as i32 | 12345,
                0xFFABCDEFu32 as i32,
                0xFFFF00FFu32 as i32,
                -1,
            ]
        );
        let default_text = &gui.elements[7];
        assert_eq!(default_text.kind, GuiElementType::Text);
        assert_eq!(default_text.x, 0);
        assert_eq!(default_text.y, 0);
        assert!(default_text.shadow);
        assert_eq!(default_text.direction, GuiDirection::Up);
        assert_eq!(default_text.u, -1);
        assert_eq!(default_text.v, -1);
        let slot = &gui.elements[8];
        assert_eq!(slot.kind, GuiElementType::Slot);
        assert_eq!(slot.slot, "input");
        assert_eq!((slot.x, slot.y, slot.width, slot.height), (8, 9, 18, 18));

        raw.insert("gui".to_string(), json!({}));
        let definition =
            decode_and_create(&file_id(), &raw, &snapshot).expect("default gui");
        let gui = definition.gui.as_ref().expect("gui");
        assert_eq!(
            (gui.width, gui.height, gui.texture_width, gui.texture_height),
            (176, 166, 256, 256)
        );

        for (element, expected) in [
            (json!({"type": "text", "color": ""}), "color cannot be empty"),
            (
                json!({"type": "text", "color": "#12345"}),
                "color must have 6 or 8 hex digits: #12345",
            ),
            (
                json!({"type": "text", "color": "GGGGGG"}),
                "invalid hex color: GGGGGG",
            ),
            (
                json!({"type": "text", "color": 999999999999i64}),
                "gui.elements[0].color: int out of range",
            ),
            (
                json!({"type": "text", "color": true}),
                "gui.elements[0].color: expected int or string",
            ),
            (json!({"type": "nope"}), "Unknown GUI element type: nope"),
            (
                json!({"type": "text", "direction": "sideways"}),
                "Unknown gui direction: sideways",
            ),
            (
                json!({"color": "#FFFFFF"}),
                "gui.elements[0]: missing field 'type'",
            ),
        ] {
            raw.insert("gui".to_string(), json!({"elements": [element]}));
            let error = decode_and_create(&file_id(), &raw, &snapshot)
                .expect_err("invalid gui element must fail");
            assert!(error.contains(expected), "expected {expected:?} in {error}");
        }
        raw.insert("gui".to_string(), json!({"width": 0}));
        assert!(decode_and_create(&file_id(), &raw, &snapshot).is_err());
    }

    #[test]
    fn definition_files_inheritance_resolves_layers_and_reports_errors() {
        let id = |text: &str| Identifier::parse(text).expect("id");
        let base = id("test:base");
        let child = id("test:child");
        let mut files: BTreeMap<Identifier, JsonObject> = BTreeMap::new();
        files.insert(
            base.clone(),
            json!({
                "schema_version": 2,
                "id": "test:base",
                "type": "storage",
                "template": true,
                "priority": 1,
                "pattern": {
                    "anchor": "C",
                    "layers": [["ACA"]],
                    "matchers": {"A": "minecraft:stone"}
                },
                "gui": {
                    "width": 180,
                    "elements": [
                        {"type": "player_inventory"},
                        {"type": "text", "color": "#112233"}
                    ]
                }
            })
            .as_object()
            .expect("object")
            .clone(),
        );
        files.insert(
            child.clone(),
            json!({
                "extends": "test:base",
                "id": "test:child",
                "priority": 5,
                "overrides": {
                    "pattern": {
                        "matchers": {
                            "A": {"block": "minecraft:stone", "state": {"facing": "north"}}
                        }
                    }
                }
            })
            .as_object()
            .expect("object")
            .clone(),
        );
        assert!(is_template(files.get(&base).expect("base")).expect("template"));
        assert!(!is_template(files.get(&child).expect("child")).expect("template"));
        let mut template_flag = JsonObject::new();
        template_flag.insert("template".to_string(), json!("yes"));
        assert_eq!(
            is_template(&template_flag).unwrap_err(),
            "template must be a boolean"
        );
        assert_eq!(parent_id(files.get(&child).expect("child")).expect("parent"), Some(base.clone()));
        assert_eq!(parent_id(files.get(&base).expect("base")).expect("parent"), None);
        assert_eq!(
            parent_id(json!({"extends": "test:base", "family": "test:base"}).as_object().unwrap())
                .unwrap_err(),
            "Use either extends or family, not both"
        );
        assert_eq!(
            parent_id(json!({"extends": 5}).as_object().unwrap()).unwrap_err(),
            "Invalid parent reference: expected string identifier"
        );
        assert_eq!(
            parent_id(json!({"extends": "Not Valid"}).as_object().unwrap()).unwrap_err(),
            "Invalid parent reference: Not a valid resource location: Not Valid"
        );

        let mut resolved = BTreeMap::new();
        let mut resolving = HashSet::new();
        let result = resolve_files(&child, &files, &mut resolved, &mut resolving)
            .expect("resolved child");
        assert_eq!(result["id"], json!("test:child"));
        assert_eq!(result["priority"], json!(5));
        assert_eq!(result["pattern"]["anchor"], json!("C"));
        assert_eq!(
            result["pattern"]["matchers"]["A"]["state"]["facing"],
            json!("north")
        );
        assert_eq!(result["gui"]["width"], json!(180));
        assert!(result.get("extends").is_none());
        assert!(result.get("overrides").is_none());
        assert!(result.get("template").is_none());
        // O cache devolve o mesmo JSON resolvido.
        assert_eq!(
            resolve_files(&child, &files, &mut resolved, &mut resolving).expect("cached"),
            result
        );

        // `family` e' equivalente a `extends`.
        let family_child = id("test:family_child");
        files.insert(
            family_child.clone(),
            json!({"family": "test:base", "id": "test:family_child"})
                .as_object()
                .unwrap()
                .clone(),
        );
        let family_resolved = resolve_files(&family_child, &files, &mut resolved, &mut resolving)
            .expect("family resolved");
        assert_eq!(family_resolved["gui"]["width"], json!(180));

        // Erros: pai ausente, ciclo, overrides invalidos.
        let orphan = id("test:orphan");
        files.insert(
            orphan.clone(),
            json!({"extends": "test:missing", "id": "test:orphan"})
                .as_object()
                .unwrap()
                .clone(),
        );
        assert_eq!(
            resolve_files(&orphan, &files, &mut BTreeMap::new(), &mut HashSet::new()).unwrap_err(),
            "Unknown parent multiblock: test:missing"
        );
        let cycle_a = id("test:cycle_a");
        let cycle_b = id("test:cycle_b");
        files.insert(
            cycle_a.clone(),
            json!({"extends": "test:cycle_b", "id": "test:cycle_a"})
                .as_object()
                .unwrap()
                .clone(),
        );
        files.insert(
            cycle_b.clone(),
            json!({"extends": "test:cycle_a", "id": "test:cycle_b"})
                .as_object()
                .unwrap()
                .clone(),
        );
        assert_eq!(
            resolve_files(&cycle_a, &files, &mut BTreeMap::new(), &mut HashSet::new())
                .unwrap_err(),
            "Circular extends involving test:cycle_a"
        );
        let bad_overrides = id("test:bad_overrides");
        files.insert(
            bad_overrides.clone(),
            json!({"id": "test:bad_overrides", "overrides": []})
                .as_object()
                .unwrap()
                .clone(),
        );
        assert_eq!(
            resolve_files(
                &bad_overrides,
                &files,
                &mut BTreeMap::new(),
                &mut HashSet::new()
            )
            .unwrap_err(),
            "overrides must be an object"
        );
        let nested_overrides = id("test:nested_overrides");
        files.insert(
            nested_overrides.clone(),
            json!({"id": "test:nested_overrides", "overrides": {"extends": "test:base"}})
                .as_object()
                .unwrap()
                .clone(),
        );
        assert_eq!(
            resolve_files(
                &nested_overrides,
                &files,
                &mut BTreeMap::new(),
                &mut HashSet::new()
            )
            .unwrap_err(),
            "overrides cannot define extends"
        );

        // `apply_definitions_with_log`: template fora, filho resolvido, quebrado logado.
        let broken = id("test:broken");
        let mut prepared = files.clone();
        prepared.insert(
            broken.clone(),
            json!({
                "schema_version": 2,
                "id": "test:broken",
                "type": "storage",
                "pattern": {"anchor": "C", "layers": [["Z"]], "matchers": {}}
            })
            .as_object()
            .unwrap()
            .clone(),
        );
        let mut logs: Vec<String> = Vec::new();
        let (definitions, synced) = apply_definitions_with_log(
            &prepared,
            &rich_snapshot(),
            &mut |line| logs.push(line),
        );
        assert!(definitions.contains_key(&child), "{logs:?}");
        assert!(!definitions.contains_key(&base));
        assert!(definitions.contains_key(&family_child));
        assert!(!definitions.contains_key(&orphan));
        assert!(!definitions.contains_key(&broken));
        assert!(synced.contains_key(&child));
        assert!(!synced.contains_key(&base));
        assert!(
            logs.iter()
                .any(|line| line.contains("Failed to load multiblock definition test:broken:")),
            "{logs:?}"
        );
    }

    #[test]
    fn item_slots_and_fluid_tanks_filters_validate_and_preserve_config() {
        let snapshot = rich_snapshot();
        let mut raw = rich_definition_json();
        raw.insert(
            "item_slots".to_string(),
            json!([
                {
                    "id": "coal",
                    "role": "input",
                    "filter": "minecraft:coal",
                    "limit": 16,
                    "x": 10,
                    "y": 20,
                    "faces": {"insert": ["north", "up"], "extract": ["south"]}
                },
                {"id": "tagged", "role": "output", "filter": "#minecraft:coals"}
            ]),
        );
        raw.insert(
            "capabilities".to_string(),
            json!({
                "energy": {"id": "fe", "capacity": 1000, "max_receive": 100, "max_extract": 50},
                "fluids": [
                    {
                        "id": "water",
                        "capacity": 8000,
                        "max_receive": 50,
                        "max_extract": 25,
                        "filter": "minecraft:water",
                        "port": "A"
                    },
                    {"id": "tagged_fluid", "capacity": 4000, "filter": "#minecraft:water"}
                ]
            }),
        );
        let definition =
            decode_and_create(&file_id(), &raw, &snapshot).expect("valid slots/capabilities");
        assert_eq!(definition.item_slots.len(), 2);
        let coal = &definition.item_slots[0];
        assert_eq!(coal.id, "coal");
        assert_eq!(coal.role, ItemSlotRole::Input);
        assert_eq!(coal.limit, 16);
        assert_eq!(coal.position, Some(SlotPosition { x: 10, y: 20 }));
        assert!(coal.can_insert_from(Some(Direction::North)));
        assert!(coal.can_insert_from(Some(Direction::Up)));
        assert!(!coal.can_insert_from(Some(Direction::South)));
        assert!(!coal.can_insert_from(None));
        assert!(coal.extract_faces.contains(Direction::South));
        assert_eq!(
            coal.filter.as_ref().map(ItemFilter::serialize).as_deref(),
            Some("minecraft:coal")
        );
        let tagged = &definition.item_slots[1];
        assert_eq!(tagged.role, ItemSlotRole::Output);
        assert_eq!(tagged.limit, 64);
        assert_eq!(tagged.position, None);
        assert_eq!(
            tagged.filter.as_ref().map(ItemFilter::serialize).as_deref(),
            Some("#minecraft:coals")
        );
        let energy = definition.energy.as_ref().expect("energy");
        assert_eq!(
            (energy.id.as_str(), energy.capacity, energy.max_receive, energy.max_extract),
            ("fe", 1000, 100, 50)
        );
        assert_eq!(definition.fluid_tanks.len(), 2);
        let water = &definition.fluid_tanks[0];
        assert_eq!(water.id, "water");
        assert_eq!(water.capacity, 8000);
        assert_eq!((water.max_receive, water.max_extract), (50, 25));
        assert_eq!(water.port.as_ref().and_then(PortSelector::symbol), Some('A'));
        assert_eq!(
            water.filter.as_ref().map(|filter| match filter {
                FluidFilter::Fluid { id, .. } => id.as_str(),
                FluidFilter::Tag { id } => id.as_str(),
            }),
            Some("minecraft:water")
        );
        let tagged_fluid = &definition.fluid_tanks[1];
        assert!(matches!(tagged_fluid.filter, Some(FluidFilter::Tag { .. })));

        let expect_error = |raw: &JsonObject, needle: &str| {
            let error = decode_and_create(&file_id(), raw, &snapshot)
                .expect_err("invalid definition must fail");
            assert!(error.contains(needle), "expected {needle:?} in {error}");
        };
        let with_slots = |slots: Json| {
            let mut bad = rich_definition_json();
            bad.insert("item_slots".to_string(), slots);
            bad
        };
        expect_error(
            &with_slots(json!([{"id": "a", "role": "input", "filter": "minecraft:dirt"}])),
            "Unknown item: minecraft:dirt",
        );
        expect_error(
            &with_slots(json!([{"id": "a", "role": "input", "filter": "Not Valid"}])),
            "Not a valid resource location: Not Valid",
        );
        expect_error(
            &with_slots(json!([{"id": "a", "role": "nope"}])),
            "Unknown item slot role: nope",
        );
        expect_error(
            &with_slots(json!([{"id": "a", "role": "input", "limit": 65}])),
            "item_slots[0].limit",
        );
        expect_error(
            &with_slots(json!([{"id": "a", "role": "input", "x": 1}])),
            "Item slot a must define both x and y",
        );
        expect_error(
            &with_slots(json!([{"id": "a", "role": "input", "x": -1, "y": 0}])),
            "Slot position cannot be negative",
        );
        expect_error(
            &with_slots(json!([{"id": " ", "role": "input"}])),
            "Item slot id cannot be blank",
        );
        expect_error(
            &with_slots(json!([{
                "id": "a",
                "role": "input",
                "faces": {"insert": ["sideways"]}
            }])),
            "Unknown direction: sideways",
        );
        let with_capabilities = |capabilities: Json| {
            let mut bad = rich_definition_json();
            bad.insert("capabilities".to_string(), capabilities);
            bad
        };
        expect_error(
            &with_capabilities(json!({
                "fluids": [{"id": "water", "capacity": 1000, "filter": "Not Valid"}]
            })),
            "Not a valid resource location: Not Valid",
        );
        expect_error(
            &with_capabilities(json!({
                "fluids": [{"id": "water", "capacity": 1000, "port": "Not Valid"}]
            })),
            "Invalid port selector 'Not Valid'",
        );
        expect_error(
            &with_capabilities(json!({"fluids": [{"id": " ", "capacity": 1000}]})),
            "Fluid tank id cannot be blank",
        );
        expect_error(
            &with_capabilities(json!({"fluids": [{"id": "water", "capacity": 0}]})),
            "capabilities.fluids[0].capacity",
        );
        expect_error(
            &with_capabilities(json!({"energy": {"id": "fe", "capacity": 0}})),
            "capabilities.energy.capacity",
        );

        // Schema/id tambem sao validados.
        let mut wrong_schema = rich_definition_json();
        wrong_schema.insert("schema_version".to_string(), json!(1));
        expect_error(&wrong_schema, "Unsupported schema_version: 1");
        let mut wrong_id = rich_definition_json();
        wrong_id.insert(
            "id".to_string(),
            json!("infinity_nexus_multiblock:another_id"),
        );
        expect_error(&wrong_id, "does not match file id");
    }

    #[test]
    fn fluid_filters_parse_identifiers_and_defer_registry_lookup() {
        let fluid = |value: &str| match parse_fluid_filter(value) {
            Ok(FluidFilter::Fluid { id, key }) => (id, key),
            other => panic!("expected fluid filter for {value:?}, got {other:?}"),
        };
        let tag = |value: &str| match parse_fluid_filter(value) {
            Ok(FluidFilter::Tag { id }) => id,
            other => panic!("expected tag filter for {value:?}, got {other:?}"),
        };

        assert_eq!(
            fluid("minecraft:water"),
            ("minecraft:water".to_string(), None)
        );
        assert_eq!(fluid("water"), ("minecraft:water".to_string(), None));
        assert_eq!(fluid(":water"), ("minecraft:water".to_string(), None));
        // `[API]`: o Java rejeita fluido desconhecido no load
        // (`BuiltInRegistries.FLUID.getOptional` -> "Unknown fluid: <id>");
        // no Horizon o registro de fluidos nao esta disponivel no load
        // (`fluid_key` e' WorldOnly), entao o id valido fica pendente para
        // runtime com `key = None`.
        assert_eq!(
            fluid("example:unregistered_fluid"),
            ("example:unregistered_fluid".to_string(), None)
        );
        // Como o Java (`Identifier.read("")` -> `minecraft:`), string vazia
        // passa a validacao de caracteres e so falharia no registro de
        // fluidos (adiado acima).
        assert_eq!(fluid(""), ("minecraft:".to_string(), None));

        assert_eq!(tag("#minecraft:water"), "minecraft:water");
        assert_eq!(tag("#example:hot"), "example:hot");
        assert_eq!(tag("#water"), "minecraft:water");
        assert_eq!(tag("#"), "minecraft:");

        for invalid in [
            "Not Valid",
            "#Not Valid",
            "minecraft:Water",
            "a:b:c",
            "..:water",
        ] {
            let error = parse_fluid_filter(invalid).expect_err("invalid identifier must fail");
            let raw = invalid.strip_prefix('#').unwrap_or(invalid);
            assert_eq!(error, format!("Not a valid resource location: {raw}"));
        }
    }

    #[test]
    fn world_items_decode_defaults_and_animations() {
        let mut raw = definition_json(json!({}), None);
        raw.insert(
            "world_items".to_string(),
            json!([
                {
                    "id": "input_core",
                    "slot": "slot_0",
                    "render_type": "fixed",
                    "pos": [0, 0.7, 0.55],
                    "size": 0.5,
                    "rotation": [0, 45, 0],
                    "spin": [0, 0.5, 0],
                    "pivot": [0, 0, 0],
                    "idle": {
                        "loop": true,
                        "duration": 80,
                        "easing": "ease_in_out",
                        "keyframes": [
                            { "time": 0, "offset": [0, 0, 0], "scale": 1.0 },
                            { "time": 40, "offset": [0, 0.08, 0], "scale": 1.08 },
                            { "time": 80, "offset": [0, 0, 0], "scale": 1.0 }
                        ]
                    },
                    "crafting": {
                        "easing": "linear",
                        "keyframes": [
                            { "progress": 0.0, "offset": [0, 0, 0], "rotation": [0, 0, 0], "scale": 1.0 },
                            { "progress": 0.5, "offset": [0, 0.1, 0], "rotation": [0, 180, 0], "scale": 1.1 },
                            { "progress": 1.0, "offset": [0, 0.2, 0], "rotation": [0, 360, 0], "scale": 1.2 }
                        ]
                    }
                },
                { "id": "minimal", "slot": "slot_26" }
            ]),
        );
        let definition =
            decode_and_create(&file_id(), &raw, &snapshot()).expect("valid world items");
        assert_eq!(definition.world_items.len(), 2);
        assert!(definition.has_crafting_world_items());
        assert_eq!(definition.item_slot_index("slot_0"), 0);
        assert_eq!(definition.item_slot_index("slot_26"), 26);
        assert_eq!(definition.item_slot_index("slot_27"), -1);
        assert_eq!(definition.item_slot_index(""), -1);

        let item = &definition.world_items[0];
        assert_eq!(item.size, [0.5, 0.5, 0.5]);
        assert_eq!(item.render_type, ItemDisplayContext::Fixed);
        assert_eq!(item.pivot, Some([0.0, 0.0, 0.0]));
        assert!(item.has_crafting_animation());
        let idle = item.idle.as_ref().expect("idle");
        assert!(idle.loop_);
        assert_eq!(idle.duration, 80);
        assert_eq!(idle.easing, Easing::EaseInOut);
        // idle em t=40 cai exatamente no keyframe 40 (0.08 / 1.08).
        let at_frame = idle.sample(40.0);
        assert!((at_frame.offset[1] - 0.08).abs() < 1e-9);
        assert!((at_frame.scale[0] - 1.08).abs() < 1e-9);
        // idle em t=20: keyframe 0->40 com ease_in_out em t=0.5 => 0.5.
        let sampled = idle.sample(20.0);
        assert!((sampled.offset[1] - 0.04).abs() < 1e-9);
        assert!((sampled.scale[0] - 1.04).abs() < 1e-9);
        // Loop: t=90 equivale a t=10, entre 0 e 40 => ease_in_out(0.25)=0.125.
        let looped = idle.sample(90.0);
        assert!((looped.offset[1] - 0.01).abs() < 1e-9);

        let crafting = item.crafting.as_ref().expect("crafting");
        let mid = crafting.sample(0.5);
        assert!((mid.offset[1] - 0.1).abs() < 1e-9);
        assert!((mid.rotation[1] - 180.0).abs() < 1e-9);
        assert!((mid.scale[0] - 1.1).abs() < 1e-6);

        // evaluate: processando usa crafting; montado e parado usa idle; senao base.
        let processing = item.evaluate(40.0, 0.5, true, true);
        assert!((processing.rotation[1] - (45.0 + 180.0 + 0.5 * 40.0)).abs() < 1e-9);
        assert!((processing.scale[0] - 0.5 * 1.1).abs() < 1e-6);
        let formed_idle = item.evaluate(40.0, 0.5, false, true);
        assert!((formed_idle.offset[1] - (0.7 + 0.08)).abs() < 1e-9);
        assert!((formed_idle.rotation[1] - (45.0 + 0.5 * 40.0)).abs() < 1e-9);
        let idle_only = item.evaluate(40.0, 0.5, false, false);
        assert_eq!(idle_only.offset, [0.0, 0.7, 0.55]);
        assert_eq!(idle_only.scale, [0.5, 0.5, 0.5]);
        assert_eq!(idle_only.pivot, [0.0, 0.0, 0.0]);

        let minimal = &definition.world_items[1];
        assert_eq!(minimal.render_type, ItemDisplayContext::Fixed);
        assert_eq!(minimal.size, [1.0, 1.0, 1.0]);
        assert_eq!(minimal.pos, [0.0, 0.0, 0.0]);
        assert!(minimal.idle.is_none());
        assert!(minimal.crafting.is_none());
        assert!(!definition.world_items[1].has_crafting_animation());
    }

    #[test]
    fn world_items_decode_errors_use_java_prefix() {
        let mut raw = definition_json(json!({}), None);
        raw.insert(
            "world_items".to_string(),
            json!([{ "id": "bad", "slot": "slot_0", "render_type": "sideways" }]),
        );
        let error = decode_and_create(&file_id(), &raw, &snapshot())
            .expect_err("unknown render type must fail");
        assert_eq!(
            error,
            "Invalid world_items in multiblock definition infinity_nexus_multiblock:parse_definition_test: Unknown display context 'sideways'"
        );

        raw.insert(
            "world_items".to_string(),
            json!([{ "id": "bad", "slot": "slot_0", "size": "big" }]),
        );
        let error =
            decode_and_create(&file_id(), &raw, &snapshot()).expect_err("bad size must fail");
        assert!(error.starts_with(
            "Invalid world_items in multiblock definition infinity_nexus_multiblock:parse_definition_test:"
        ));
    }

    #[test]
    fn world_items_validation_matches_builder_rules() {
        fn with_world_items(items: Json) -> JsonObject {
            let mut raw = definition_json(json!({}), None);
            raw.insert("world_items".to_string(), items);
            raw
        }
        let expect_error = |raw: &JsonObject, expected: &str| {
            let error = decode_and_create(&file_id(), raw, &snapshot())
                .expect_err("invalid world item must fail");
            assert_eq!(error, expected);
        };

        expect_error(
            &with_world_items(json!([{ "id": " ", "slot": "slot_0" }])),
            "A world item needs a non-blank id",
        );
        expect_error(
            &with_world_items(json!([
                { "id": "same", "slot": "slot_0" },
                { "id": "same", "slot": "slot_1" }
            ])),
            "Duplicate world item id: same",
        );
        expect_error(
            &with_world_items(json!([{ "id": "item", "slot": "slot_99" }])),
            "World item 'item' references unknown item slot 'slot_99'",
        );
        expect_error(
            &with_world_items(json!([{ "id": "item", "slot": "slot_0", "size": 0 }])),
            "World item 'item' size must be greater than zero",
        );
        expect_error(
            &with_world_items(json!([{
                "id": "item", "slot": "slot_0",
                "idle": { "duration": 0, "keyframes": [] }
            }])),
            "World item 'item' idle animation needs duration > 0",
        );
        expect_error(
            &with_world_items(json!([{
                "id": "item", "slot": "slot_0",
                "idle": { "duration": 10, "keyframes": [] }
            }])),
            "World item 'item' idle animation needs at least one keyframe",
        );
        expect_error(
            &with_world_items(json!([{
                "id": "item", "slot": "slot_0",
                "idle": { "duration": 10, "keyframes": [{"time": 11}] }
            }])),
            "World item 'item' idle keyframe outside 0..10: 11",
        );
        expect_error(
            &with_world_items(json!([{
                "id": "item", "slot": "slot_0",
                "idle": { "duration": 10, "keyframes": [{"time": 5}, {"time": 4}] }
            }])),
            "World item 'item' idle keyframes must be sorted by time",
        );
        expect_error(
            &with_world_items(json!([{
                "id": "item", "slot": "slot_0",
                "crafting": { "keyframes": [] }
            }])),
            "World item 'item' crafting animation needs at least one keyframe",
        );
        expect_error(
            &with_world_items(json!([{
                "id": "item", "slot": "slot_0",
                "crafting": { "keyframes": [{"progress": 1.5}] }
            }])),
            "World item 'item' crafting keyframe progress must be in 0..1: 1.5",
        );
        expect_error(
            &with_world_items(json!([{
                "id": "item", "slot": "slot_0",
                "crafting": { "keyframes": [{"progress": 0.5}, {"progress": 0.4}] }
            }])),
            "World item 'item' crafting keyframes must be sorted by progress",
        );
        let many: Vec<Json> = (0..=32)
            .map(|index| json!({ "id": format!("item_{index}"), "slot": "slot_0" }))
            .collect();
        expect_error(
            &with_world_items(Json::Array(many)),
            "A multiblock definition supports at most 32 world_items entries",
        );
    }

    fn snapshot_for_definition(raw: &JsonObject) -> RegistrySnapshot {
        let mut blocks: HashSet<String> = HashSet::new();
        let mut block_properties: HashMap<String, HashMap<String, Vec<String>>> = HashMap::new();
        if let Some(Json::Object(pattern)) = raw.get("pattern") {
            if let Some(Json::Object(matchers)) = pattern.get("matchers") {
                for matcher in matchers.values() {
                    match matcher {
                        Json::String(text) => {
                            if !text.starts_with('#') && text.contains(':') {
                                blocks.insert(text.clone());
                            }
                        }
                        Json::Object(obj) => {
                            if let Some(Json::String(block)) = obj.get("block") {
                                blocks.insert(block.clone());
                                if let Some(Json::Object(state)) = obj.get("state") {
                                    let properties = block_properties
                                        .entry(block.clone())
                                        .or_default();
                                    for (name, value) in state {
                                        if let Some(text) = value.as_str() {
                                            let entry = properties.entry(name.clone()).or_default();
                                            entry.push(text.to_string());
                                            if !entry.iter().any(|v| v == "true") {
                                                entry.push("true".to_string());
                                            }
                                            if !entry.iter().any(|v| v == "false") {
                                                entry.push("false".to_string());
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        if let Some(Json::Object(upgrades)) = raw.get("upgrades") {
            if let Some(Json::Array(boosters)) = upgrades.get("boosters") {
                for booster in boosters {
                    if let Json::Object(obj) = booster {
                        if let Some(Json::String(text)) = obj.get("matcher") {
                            if !text.starts_with('#') && text.contains(':') {
                                blocks.insert(text.clone());
                            }
                        }
                    }
                }
            }
        }
        RegistrySnapshot {
            blocks,
            block_properties,
            items: HashSet::new(),
        }
    }

    fn decode_shipped_definition(text: &str) -> MultiblockDefinition {
        let value: Json = mod_api::serde_json::from_str(text).expect("valid shipped JSON");
        let raw = value.as_object().expect("definition object").clone();
        let id = Identifier::parse(
            raw.get("id").and_then(Json::as_str).expect("definition id"),
        )
        .expect("valid definition id");
        let snapshot = snapshot_for_definition(&raw);
        decode_and_create(&id, &raw, &snapshot).expect("shipped definition decodes")
    }

    #[test]
    fn booster_and_info_buttons_default_match_java() {
        assert_eq!(BOOSTER_BUTTON_SIZE, 8);
        assert_eq!(INFO_BUTTON_SIZE, 8);
        assert_eq!(DEFAULT_BOOSTER_COLOR, 0xFFFF_C107u32 as i32);
        assert_eq!(DEFAULT_INFO_COLOR, 0xFF55_FF55u32 as i32);

        let booster = decode_gui_element(
            &json!({"type": "booster_button"}),
            "gui.elements[0]",
        )
        .expect("booster_button defaults");
        assert_eq!(booster.kind, GuiElementType::BoosterButton);
        assert_eq!(booster.width, BOOSTER_BUTTON_SIZE);
        assert_eq!(booster.height, BOOSTER_BUTTON_SIZE);
        assert_eq!(booster.text, "B");
        assert_eq!(booster.color, DEFAULT_BOOSTER_COLOR);
        assert_eq!((booster.x, booster.y), (0, 0));
        assert_eq!(booster.direction, GuiDirection::Up);
        assert_eq!((booster.u, booster.v), (-1, -1));

        let info = decode_gui_element(&json!({"type": "info_button"}), "gui.elements[1]")
            .expect("info_button defaults");
        assert_eq!(info.kind, GuiElementType::InfoButton);
        assert_eq!(info.width, INFO_BUTTON_SIZE);
        assert_eq!(info.height, INFO_BUTTON_SIZE);
        assert_eq!(info.text, "I");
        assert_eq!(info.color, DEFAULT_INFO_COLOR);
        assert_eq!((info.x, info.y), (0, 0));
    }

    #[test]
    fn shipped_fabrica_textures_resolve_and_fall_back_like_java() {
        let definition = decode_shipped_definition(include_str!(
            "../../data/infinity_nexus_multiblock/multiblock/fabrica_de_voxel_cube.json"
        ));
        let textures = &definition.textures;
        assert!(!textures.is_empty());

        let stone = "minecraft:block/stone";
        let smooth_stone = "minecraft:block/smooth_stone";
        let oak_planks = "minecraft:block/oak_planks";
        let oak_log = "minecraft:block/oak_log";
        let oak_log_top = "minecraft:block/oak_log_top";

        let idle = textures.resolve(TextureState::Idle);
        assert_eq!(idle.get("front").map(String::as_str), Some(stone));
        assert_eq!(idle.get("side").map(String::as_str), Some(oak_planks));
        assert_eq!(idle.get("left").map(String::as_str), Some(oak_planks));
        assert_eq!(idle.get("right").map(String::as_str), Some(oak_planks));
        assert_eq!(idle.get("back").map(String::as_str), Some(oak_planks));
        assert_eq!(idle.get("north").map(String::as_str), Some(stone));
        assert_eq!(idle.get("west").map(String::as_str), Some(oak_planks));
        assert_eq!(idle.get("east").map(String::as_str), Some(oak_planks));
        assert_eq!(idle.get("south").map(String::as_str), Some(oak_planks));
        assert_eq!(idle.get("top").map(String::as_str), Some(oak_log_top));
        assert_eq!(idle.get("bottom").map(String::as_str), Some(oak_log_top));
        assert_eq!(idle.get("up").map(String::as_str), Some(oak_log_top));
        assert_eq!(idle.get("down").map(String::as_str), Some(oak_log_top));
        assert_eq!(idle.get("particle").map(String::as_str), Some(stone));

        let active = textures.resolve(TextureState::Active);
        assert_eq!(active.get("front").map(String::as_str), Some(smooth_stone));
        assert_eq!(active.get("side").map(String::as_str), Some(oak_log));
        assert_eq!(active.get("left").map(String::as_str), Some(oak_log));
        assert_eq!(active.get("right").map(String::as_str), Some(oak_log));
        assert_eq!(active.get("back").map(String::as_str), Some(oak_log));
        assert_eq!(active.get("north").map(String::as_str), Some(smooth_stone));
        assert_eq!(active.get("west").map(String::as_str), Some(oak_log));
        assert_eq!(active.get("east").map(String::as_str), Some(oak_log));
        assert_eq!(active.get("south").map(String::as_str), Some(oak_log));
        assert_eq!(active.get("particle").map(String::as_str), Some(smooth_stone));

        let building = textures.resolve(TextureState::Building);
        assert_eq!(building.get("front").map(String::as_str), Some(smooth_stone));
        assert_eq!(building.get("side").map(String::as_str), Some(oak_log));

        let front_only = MultiblockTextures {
            idle: TextureSet {
                front: Some("minecraft:block/front_test".to_string()),
                ..TextureSet::default()
            },
            active: None,
            building: None,
        };
        let front_resolved = front_only.resolve(TextureState::Idle);
        assert_eq!(
            front_resolved.get("particle").map(String::as_str),
            Some("minecraft:block/front_test")
        );

        let all_only = MultiblockTextures {
            idle: TextureSet {
                all: Some("minecraft:block/all_test".to_string()),
                ..TextureSet::default()
            },
            active: None,
            building: None,
        };
        let all_resolved = all_only.resolve(TextureState::Idle);
        assert_eq!(
            all_resolved.get("all").map(String::as_str),
            Some("minecraft:block/all_test")
        );
        assert_eq!(
            all_resolved.get("particle").map(String::as_str),
            Some("minecraft:block/all_test")
        );

        let explicit_building = MultiblockTextures {
            idle: TextureSet {
                front: Some(stone.to_string()),
                ..TextureSet::default()
            },
            active: None,
            building: Some(TextureSet {
                front: Some("minecraft:block/building_front_test".to_string()),
                ..TextureSet::default()
            }),
        };
        assert_eq!(
            explicit_building
                .resolve(TextureState::Building)
                .get("front")
                .map(String::as_str),
            Some("minecraft:block/building_front_test")
        );
        assert_eq!(
            explicit_building
                .resolve(TextureState::Idle)
                .get("front")
                .map(String::as_str),
            Some(stone)
        );
        assert_eq!(
            explicit_building
                .resolve(TextureState::Active)
                .get("front")
                .map(String::as_str),
            Some(stone)
        );
    }

    #[test]
    fn shipped_model_test_resolves_and_falls_back_like_java() {
        let definition = decode_shipped_definition(include_str!(
            "../../data/infinity_nexus_multiblock/multiblock/model_test.json"
        ));
        let model = &definition.model;
        assert_eq!(
            model.resolve(TextureState::Idle),
            Some("minecraft:block/furnace")
        );
        assert_eq!(
            model.resolve(TextureState::Active),
            Some("minecraft:block/furnace_on")
        );
        assert_eq!(
            model.resolve(TextureState::Building),
            Some("minecraft:block/crafting_table")
        );

        let idle_only = MultiblockModel {
            idle: Some("minecraft:block/furnace".to_string()),
            active: None,
            building: None,
        };
        assert_eq!(
            idle_only.resolve(TextureState::Active),
            Some("minecraft:block/furnace")
        );
        assert_eq!(
            idle_only.resolve(TextureState::Building),
            Some("minecraft:block/furnace")
        );

        let idle_active = MultiblockModel {
            idle: Some("minecraft:block/furnace".to_string()),
            active: Some("minecraft:block/furnace_on".to_string()),
            building: None,
        };
        assert_eq!(
            idle_active.resolve(TextureState::Building),
            Some("minecraft:block/furnace_on")
        );
        assert_eq!(idle_active.resolve(TextureState::Idle), Some("minecraft:block/furnace"));
    }

    #[test]
    fn shape_boxes_rotate_and_empty_shape_stays_full_cube() {
        let shape = decode_shape(&json!([[0, 0, 0, 4, 16, 8]]), "shape").expect("shape");
        assert!(!shape.is_empty());
        let bounds = shape.rotated_boxes(StructureRotation::None);
        assert_eq!(bounds.len(), 1);
        let expected_none = [0.0, 0.0, 0.0, 0.25, 1.0, 0.5];
        for (actual, expected) in bounds[0].iter().zip(expected_none) {
            assert!((actual - expected).abs() < 1.0e-6, "{actual} != {expected}");
        }
        let rotated = shape.rotated_boxes(StructureRotation::Clockwise90);
        assert_eq!(rotated.len(), 1);
        let expected_rotated = [0.5, 0.0, 0.0, 1.0, 1.0, 0.25];
        for (actual, expected) in rotated[0].iter().zip(expected_rotated) {
            assert!((actual - expected).abs() < 1.0e-6, "{actual} != {expected}");
        }

        let empty = MultiblockShape::default();
        assert!(empty.is_empty());
        assert_eq!(
            empty.rotated_boxes(StructureRotation::None),
            vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]
        );
    }

    #[test]
    fn shipped_fussion_reactor_and_steam_generator_definitions_match_java() {
        let reactor = decode_shipped_definition(include_str!(
            "../../data/infinity_nexus_multiblock/multiblock/fussion_reactor.json"
        ));
        let energy = reactor.energy.as_ref().expect("reactor energy");
        assert_eq!(energy.capacity, 100_000_000);
        assert_eq!(energy.max_receive, 100_000);
        assert_eq!(energy.max_extract, 50_000_000);
        assert_eq!(reactor.motions.len(), 1);
        assert_eq!(reactor.motions[0].id, "core_spin");
        assert_eq!(reactor.motions[0].keys, vec!['0']);

        let definition = decode_shipped_definition(include_str!(
            "../../data/infinity_nexus_multiblock/multiblock/steam_generator.json"
        ));
        assert_eq!(definition.pattern.upgrade_key, Some('U'));
        assert_eq!(definition.upgrades.len(), 1);
        let boost = &definition.upgrades[0];
        assert_eq!(boost.modifier, UpgradeModifier::Output);
        assert_eq!(boost.mode, UpgradeMode::Additive);
        assert_eq!(boost.factor, 0.1);
        assert_eq!(boost.max_blocks, 2);
        assert_eq!(boost.matcher.block_id(), Some("minecraft:gold_block"));
    }

    #[test]
    fn shipped_fabrica_definition_keeps_recipe_and_upgrade_pattern() {
        let fabrica = decode_shipped_definition(include_str!(
            "../../data/infinity_nexus_multiblock/multiblock/fabrica_de_voxel_cube.json"
        ));
        assert!(fabrica.recipe.is_some());
        assert_eq!(fabrica.item_slots.len(), 12);
        assert!(fabrica.upgrades.is_empty());
        assert!(fabrica.motions.is_empty());
    }

    #[test]
    fn upgrade_pattern_key_and_math_match_java_assertions() {
        let mut raw = rich_definition_json();
        raw.insert(
            "pattern".to_string(),
            json!({
                "anchor": "C",
                "layers": [["CSU"]],
                "matchers": {"S": "minecraft:stone"}
            }),
        );
        raw.insert(
            "upgrades".to_string(),
            json!({
                "key": "U",
                "boosters": [{
                    "matcher": "minecraft:stone",
                    "modifier": "output",
                    "output": 0.5,
                    "max_blocks": 4
                }]
            }),
        );
        let definition =
            decode_and_create(&file_id(), &raw, &rich_snapshot()).expect("upgrade pattern");
        assert_eq!(definition.pattern.upgrade_key, Some('U'));
        assert_eq!(definition.pattern.upgrade_cells.len(), 1);
        assert_eq!(
            (
                definition.pattern.upgrade_cells[0].x,
                definition.pattern.upgrade_cells[0].y,
                definition.pattern.upgrade_cells[0].z
            ),
            (2, 0, 0)
        );
        assert_eq!(
            definition
                .pattern
                .members([0, 0, 0], StructureRotation::None),
            vec![[1, 0, 0]]
        );
        assert_eq!(definition.pattern.members([0, 0, 0], StructureRotation::None).len(), 1);
        assert_eq!(
            definition
                .pattern
                .upgrade_members([0, 0, 0], StructureRotation::None),
            vec![[2, 0, 0]]
        );
        assert_eq!(definition.pattern.upgrade_members([0, 0, 0], StructureRotation::None).len(), 1);
        assert_eq!(definition.upgrades.len(), 1);

        let upgrades = vec![
            MultiblockUpgrade {
                matcher: BlockMatcher { kind: MatcherKind::Block { block_id: "minecraft:gold_block".into() } },
                modifier: UpgradeModifier::Output,
                mode: UpgradeMode::Additive,
                factor: 0.5,
                max_blocks: 4,
            },
            MultiblockUpgrade {
                matcher: BlockMatcher { kind: MatcherKind::Block { block_id: "minecraft:iron_block".into() } },
                modifier: UpgradeModifier::Speed,
                mode: UpgradeMode::Flat,
                factor: 20.0,
                max_blocks: 4,
            },
            MultiblockUpgrade {
                matcher: BlockMatcher { kind: MatcherKind::Block { block_id: "minecraft:diamond_block".into() } },
                modifier: UpgradeModifier::Thread,
                mode: UpgradeMode::Flat,
                factor: 2.0,
                max_blocks: 4,
            },
            MultiblockUpgrade {
                matcher: BlockMatcher { kind: MatcherKind::Block { block_id: "minecraft:emerald_block".into() } },
                modifier: UpgradeModifier::Efficiency,
                mode: UpgradeMode::Additive,
                factor: 0.25,
                max_blocks: 4,
            },
            MultiblockUpgrade {
                matcher: BlockMatcher { kind: MatcherKind::Block { block_id: "minecraft:lapis_block".into() } },
                modifier: UpgradeModifier::Energy,
                mode: UpgradeMode::Additive,
                factor: 0.1,
                max_blocks: 4,
            },
            MultiblockUpgrade {
                matcher: BlockMatcher { kind: MatcherKind::Block { block_id: "minecraft:netherite_block".into() } },
                modifier: UpgradeModifier::Damage,
                mode: UpgradeMode::Additive,
                factor: 0.25,
                max_blocks: 4,
            },
        ];
        let counts = [2, 1, 1, 2, 3, 2];
        let output = upgrade_math::combine(&upgrades, UpgradeModifier::Output, &counts);
        assert!((output.multiplier - 2.0).abs() < 1.0e-9);
        assert!(output.flat.abs() < 1.0e-9);
        assert_eq!(
            upgrade_math::scale_output(10, output, false, || panic!("no roll needed")).whole,
            20
        );
        let speed = upgrade_math::combine(&upgrades, UpgradeModifier::Speed, &counts);
        assert_eq!(upgrade_math::effective_ticks(100, speed), 80);
        let thread = upgrade_math::combine(&upgrades, UpgradeModifier::Thread, &counts);
        assert_eq!(upgrade_math::threads(thread), 3);
        let efficiency = upgrade_math::combine(&upgrades, UpgradeModifier::Efficiency, &counts);
        assert_eq!(upgrade_math::scaled_input(10, efficiency), 5);
        assert_eq!(upgrade_math::scaled_input(1, efficiency), 1);
        let energy = upgrade_math::combine(&upgrades, UpgradeModifier::Energy, &counts);
        assert_eq!(upgrade_math::effective_energy(1000, energy), 700);
        let damage = upgrade_math::combine(&upgrades, UpgradeModifier::Damage, &counts);
        assert!((upgrade_math::scaled_damage(4.0, damage) - 6.0).abs() < 1.0e-6);
    }

    #[test]
    fn definition_motions_decode_validate_and_reject_like_java() {
        let mut raw = rich_definition_json();
        raw.insert(
            "pattern".to_string(),
            json!({
                "anchor": "C",
                "layers": [["CSA"]],
                "matchers": {"S": "minecraft:stone", "A": "minecraft:stone"}
            }),
        );
        raw.insert(
            "motions".to_string(),
            json!([{
                "id": "arm",
                "keys": ["A"],
                "damage_source": "minecraft:magic",
                "animation": {
                    "duration": 20,
                    "fill_speed": true,
                    "keyframes": [
                        {"time": 0},
                        {"time": 20, "offset": [0, 2, 0]}
                    ]
                }
            }]),
        );
        let definition =
            decode_and_create(&file_id(), &raw, &rich_snapshot()).expect("valid motion");
        assert_eq!(definition.motions.len(), 1);
        let motion = &definition.motions[0];
        assert_eq!(motion.id, "arm");
        assert_eq!(motion.keys, vec!['A']);
        assert_eq!(motion.damage_source, "minecraft:magic");
        assert_eq!(motion.animation.duration, 20);
        assert!(motion.animation.fill_speed);
        assert!((motion.animation.speed_factor(0.5) - 1.5).abs() < 1.0e-6);

        let mut anchor_key = raw.clone();
        anchor_key.insert(
            "motions".to_string(),
            json!([{"id": "bad", "keys": ["C"]}]),
        );
        let error = decode_and_create(&file_id(), &anchor_key, &rich_snapshot())
            .expect_err("anchor motion key must be rejected");
        assert!(
            error.contains("cannot use the anchor key 'C'"),
            "unexpected error: {error}"
        );

        let mut bad_source = raw.clone();
        bad_source.insert(
            "motions".to_string(),
            json!([{
                "id": "bad_damage",
                "keys": ["S"],
                "damage_source": "not an id"
            }]),
        );
        let error = decode_and_create(&file_id(), &bad_source, &rich_snapshot())
            .expect_err("invalid damage_source must be rejected");
        assert!(
            error.contains("invalid damage_source"),
            "unexpected error: {error}"
        );
    }
}
