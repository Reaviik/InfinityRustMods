//! Exportador de estrutura (`data/MultiblockStructureExporter.java`).
//!
//! Faz um BFS conectado a partir do controlador (6 direcoes, parando em ar,
//! chunks descarregados e no limite `export.pattern_scan_limit`), normaliza
//! offsets/estados pela rotacao inversa do `facing` do controlador e gera o
//! JSON de definicao `schema_version: 2` (tipo `storage`) com `pattern.layers`,
//! `anchor: "C"` e `matchers`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;

use mod_api::serde_json::{Map, Value};
use mod_api::{BlockKey, BlockState, Direction, StructureRotation};

use crate::config;
use crate::content;
use crate::definitions::types::{
    rotate_offset, MultiblockType, CURRENT_SCHEMA_VERSION,
};
use crate::query::BlockQuery;
use crate::state;

const ANCHOR_POS: [i32; 3] = [0, 0, 0];
const ANCHOR_SYMBOL: char = 'C';

/// Resultado do exportador (record `MultiblockStructureExporter.Result` do
/// Java). `scanned` e' o total de blocos nao-ar conectados visitados no scan
/// original (inclui o controlador); `limit` e' o limite de scan usado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportResult {
    pub json: String,
    pub scanned: usize,
    pub truncated: bool,
    pub limit: i32,
}

/// Falhas que no Java sao excecoes do `MultiblockStructureExporter`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportError {
    /// `IllegalStateException("Too many unique block states to export")`.
    TooManyBlockStates,
    /// O estado nao resolveu o nome de registro do bloco (o Java le
    /// `BuiltInRegistries.BLOCK.getKey`, que sempre existe).
    MissingBlockName(BlockKey),
    /// Erro ao serializar o JSON (praticamente impossivel para `Value`).
    Serialize(String),
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyBlockStates => f.write_str("Too many unique block states to export"),
            Self::MissingBlockName(block) => {
                write!(f, "Block {block:?} has no registry name")
            }
            Self::Serialize(message) => write!(f, "Failed to serialize export JSON: {message}"),
        }
    }
}

impl std::error::Error for ExportError {}

struct Scan {
    /// Ordem de insercao do `LinkedHashMap` do Java (BFS a partir do controlador).
    order: Vec<([i32; 3], BlockState)>,
    by_pos: HashMap<[i32; 3], BlockState>,
    truncated: bool,
}

impl Scan {
    fn new() -> Self {
        Self {
            order: Vec::new(),
            by_pos: HashMap::new(),
            truncated: false,
        }
    }

    fn insert(&mut self, pos: [i32; 3], state: BlockState) {
        self.by_pos.insert(pos, state);
        self.order.push((pos, state));
    }

    fn len(&self) -> usize {
        self.order.len()
    }
}

/// `MultiblockStructureExporter.export`: usa `config::pattern_scan_limit()`.
pub fn export(
    query: &dyn BlockQuery,
    controller_pos: [i32; 3],
) -> Result<ExportResult, ExportError> {
    export_with_limit(query, controller_pos, config::pattern_scan_limit())
}

/// Igual a [`export`], mas com limite explicito (o Java le sempre a config;
/// exposto para testes e comandos que queiram simular outro limite).
pub fn export_with_limit(
    query: &dyn BlockQuery,
    controller_pos: [i32; 3],
    limit: i32,
) -> Result<ExportResult, ExportError> {
    let scan = scan(query, controller_pos, limit);
    let scanned = scan.len();
    let truncated = scan.truncated;
    let rotation = query
        .block_state(controller_pos)
        .map(|state| {
            state::inverse_rotation(state::rotation_from_state_query(query, state))
        })
        .unwrap_or(StructureRotation::None);
    let normalized = normalize(query, scan, controller_pos, rotation);

    let pattern = build_pattern(query, &normalized, limit)?;

    let mut root = Map::new();
    root.insert(
        "schema_version".to_string(),
        Value::from(CURRENT_SCHEMA_VERSION),
    );
    root.insert("id".to_string(), Value::String(export_id(controller_pos)));
    root.insert(
        "type".to_string(),
        Value::String(MultiblockType::Storage.serialized_name().to_string()),
    );
    root.insert("pattern".to_string(), pattern);

    let json = mod_api::serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|error| ExportError::Serialize(error.to_string()))?;
    Ok(ExportResult {
        json,
        scanned,
        truncated,
        limit,
    })
}

fn export_id(pos: [i32; 3]) -> String {
    format!(
        "{}:exported_{}_{}_{}",
        content::MOD_ID, pos[0], pos[1], pos[2]
    )
}

/// BFS conectado do controlador (equivalente a `scan(level, controllerPos, limit)`).
fn scan(query: &dyn BlockQuery, controller_pos: [i32; 3], limit: i32) -> Scan {
    let mut open = VecDeque::new();
    let mut seen = HashSet::new();
    let mut scan = Scan::new();
    open.push_back(controller_pos);
    seen.insert(controller_pos);

    while !open.is_empty() {
        if scan.len() as i32 >= limit {
            scan.truncated = true;
            break;
        }
        let pos = open.pop_front().expect("open is not empty");
        let Some(state) = query.block_state(pos) else {
            continue;
        };
        scan.insert(pos, state);
        for direction in Direction::ALL {
            let normal = direction.normal();
            let neighbor = [
                pos[0].wrapping_add(normal[0]),
                pos[1].wrapping_add(normal[1]),
                pos[2].wrapping_add(normal[2]),
            ];
            // Ordem do Java: `seen.add` acontece antes de checar `isLoaded`.
            if !seen.insert(neighbor) || !query.is_loaded(neighbor) {
                continue;
            }
            let Some(neighbor_state) = query.block_state(neighbor) else {
                continue;
            };
            if query.is_air(neighbor_state) == Some(true) {
                continue;
            }
            if scan.len() as i32 + open.len() as i32 >= limit {
                scan.truncated = true;
                continue;
            }
            open.push_back(neighbor);
        }
    }
    scan
}

/// `normalize`: offsets relativos ao controlador e estados girados pela
/// rotacao inversa do controlador. O `pos` passado ao hook de rotacao do
/// Horizon e' o offset normalizado (o Java usa `BlockState.rotate(rotation)`,
/// sem posicao).
fn normalize(
    query: &dyn BlockQuery,
    scan: Scan,
    controller_pos: [i32; 3],
    rotation: StructureRotation,
) -> Scan {
    let mut out = Scan {
        order: Vec::with_capacity(scan.order.len()),
        by_pos: HashMap::with_capacity(scan.by_pos.len()),
        truncated: scan.truncated,
    };
    for (pos, state) in scan.order {
        let offset = rotate_offset(
            [
                pos[0].wrapping_sub(controller_pos[0]),
                pos[1].wrapping_sub(controller_pos[1]),
                pos[2].wrapping_sub(controller_pos[2]),
            ],
            rotation,
        );
        let rotated = query.rotated(state, offset, rotation).unwrap_or(state);
        out.by_pos.insert(offset, rotated);
        out.order.push((offset, rotated));
    }
    out
}

/// `pattern(BlockPos.ZERO, normalized, limit)`.
fn build_pattern(query: &dyn BlockQuery, scan: &Scan, limit: i32) -> Result<Value, ExportError> {
    let available_symbols = create_symbols(limit);
    let mut symbols: Vec<(BlockState, char)> = Vec::new();
    let mut symbol_of: HashMap<BlockState, char> = HashMap::new();
    for (pos, state) in &scan.order {
        if *pos == ANCHOR_POS || symbol_of.contains_key(state) {
            continue;
        }
        if symbols.len() >= available_symbols.len() {
            return Err(ExportError::TooManyBlockStates);
        }
        let symbol = available_symbols[symbols.len()];
        symbols.push((*state, symbol));
        symbol_of.insert(*state, symbol);
    }

    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut min_z = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    let mut max_z = i32::MIN;
    for (pos, _) in &scan.order {
        min_x = min_x.min(pos[0]);
        min_y = min_y.min(pos[1]);
        min_z = min_z.min(pos[2]);
        max_x = max_x.max(pos[0]);
        max_y = max_y.max(pos[1]);
        max_z = max_z.max(pos[2]);
    }

    let mut layers: Vec<Vec<String>> = Vec::new();
    if !scan.order.is_empty() {
        for y in min_y..=max_y {
            let mut rows = Vec::new();
            for z in min_z..=max_z {
                let mut row = String::new();
                for x in min_x..=max_x {
                    let pos = [x, y, z];
                    if pos == ANCHOR_POS {
                        row.push(ANCHOR_SYMBOL);
                        continue;
                    }
                    let symbol = scan
                        .by_pos
                        .get(&pos)
                        .and_then(|state| symbol_of.get(state));
                    row.push(symbol.copied().unwrap_or(' '));
                }
                rows.push(row);
            }
            layers.push(rows);
        }
    }

    let mut matchers = Map::new();
    for (state, symbol) in &symbols {
        matchers.insert(symbol.to_string(), matcher_json(query, *state)?);
    }

    let mut pattern = Map::new();
    pattern.insert(
        "layers".to_string(),
        Value::Array(
            layers
                .into_iter()
                .map(|rows| Value::Array(rows.into_iter().map(Value::String).collect()))
                .collect(),
        ),
    );
    pattern.insert(
        "anchor".to_string(),
        Value::String(ANCHOR_SYMBOL.to_string()),
    );
    pattern.insert("matchers".to_string(), Value::Object(matchers));
    Ok(Value::Object(pattern))
}

/// `matcherJson(BlockState)`: `{ "block": "<id>", "state": {...} }` (o
/// campo `state` so aparece quando ha propriedades).
pub fn matcher_json(query: &dyn BlockQuery, state: BlockState) -> Result<Value, ExportError> {
    let block = query
        .block_name(state.block())
        .ok_or(ExportError::MissingBlockName(state.block()))?;
    let mut matcher = Map::new();
    matcher.insert("block".to_string(), Value::String(block));
    let properties = state_json(query, state);
    let has_properties = properties
        .as_object()
        .is_some_and(|properties| !properties.is_empty());
    if has_properties {
        matcher.insert("state".to_string(), properties);
    }
    Ok(Value::Object(matcher))
}

/// `stateJson(BlockState)`: todas as propriedades do estado serializadas.
/// No Horizon `visit_properties` vem em ordem de nome (o Java usa a ordem da
/// definicao do bloco); o JSON e' um objeto por nome, entao o conteudo e'
/// equivalente.
pub fn state_json(query: &dyn BlockQuery, state: BlockState) -> Value {
    let mut properties = Map::new();
    for (name, value) in query.state_properties(state) {
        properties.insert(name, Value::String(value));
    }
    Value::Object(properties)
}

/// `createSymbols(limit)`: `A-Z` sem `C`, `a-z`, `0-9` e depois code points
/// `0x00A1..=0x2FFF` pulando `C`, espacos e controles ate' atingir `limit`.
/// Os 61 simbolos ASCII entram sempre, mesmo com `limit` menor.
fn create_symbols(limit: i32) -> Vec<char> {
    let mut symbols = Vec::new();
    for symbol in 'A'..='Z' {
        if symbol != ANCHOR_SYMBOL {
            symbols.push(symbol);
        }
    }
    for symbol in 'a'..='z' {
        symbols.push(symbol);
    }
    for symbol in '0'..='9' {
        symbols.push(symbol);
    }
    let mut code_point = 0x00A1u32;
    while code_point <= 0x2FFF && (symbols.len() as i32) < limit {
        if let Some(symbol) = char::from_u32(code_point) {
            if symbol != ANCHOR_SYMBOL
                && !java_is_whitespace(symbol)
                && !java_is_iso_control(symbol)
            {
                symbols.push(symbol);
            }
        }
        code_point += 1;
    }
    symbols
}

/// `Character.isWhitespace(char)` do Java (nao o `char::is_whitespace` do
/// Rust): espacos separadores Zs/Zl/Zp, exceto NBSP `U+00A0`, `U+2007` e
/// `U+202F`, alem dos controles `\t\n\u000B\f\r\u001C..\u001F`. A diferenca
/// que aparece na faixa `0x00A1..=0x2FFF` do exportador e' `U+2007`/`U+202F`
/// (Java mantem; Rust descartaria).
fn java_is_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'..='\u{000D}'
            | '\u{001C}'..='\u{0020}'
            | '\u{1680}'
            | '\u{2000}'..='\u{2006}'
            | '\u{2008}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{205F}'
            | '\u{3000}'
    )
}

/// `Character.isISOControl(char)` do Java.
fn java_is_iso_control(c: char) -> bool {
    matches!(c, '\u{0000}'..='\u{001F}' | '\u{007F}'..='\u{009F}')
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet};

    use mod_api::serde_json::{from_str, json, Value};
    use mod_api::{BlockKey, BlockState, BlockStateRecord, StructureRotation};

    use super::*;
    use crate::definitions::parse::RegistrySnapshot;
    use crate::query::BlockQuery;

    fn test_blocks() -> (BlockKey, BlockKey, BlockKey) {
        use horizon_mod_runtime::block_definitions::BlockDefinition;
        thread_local! {
            static BLOCKS: std::cell::OnceCell<(BlockKey, BlockKey, BlockKey)> =
                const { std::cell::OnceCell::new() };
        }
        BLOCKS.with(|cell| {
            *cell.get_or_init(|| {
                let names = ["minecraft:stone", "minecraft:oak_planks", "minecraft:air"];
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
                let stone = mod_api::__private::block_key("minecraft:stone").expect("stone key");
                let planks =
                    mod_api::__private::block_key("minecraft:oak_planks").expect("planks key");
                let air = mod_api::__private::block_key("minecraft:air").expect("air key");
                (stone, planks, air)
            })
        })
    }

    fn state(block: BlockKey, ordinal: u16) -> BlockState {
        BlockStateRecord::new(block, ordinal).into()
    }

    fn rotation_id(rotation: StructureRotation) -> u8 {
        match rotation {
            StructureRotation::None => 0,
            StructureRotation::Clockwise90 => 1,
            StructureRotation::Clockwise180 => 2,
            StructureRotation::Counterclockwise90 => 3,
            _ => u8::MAX,
        }
    }

    struct TestWorld {
        blocks: HashMap<[i32; 3], BlockState>,
        block_names: HashMap<BlockKey, String>,
        properties: HashMap<BlockState, Vec<(String, String)>>,
        controller_state: BlockState,
        air_state: BlockState,
        rotated_rules: HashMap<(BlockState, [i32; 3], u8), BlockState>,
        rotated_calls: RefCell<Vec<(BlockState, [i32; 3], StructureRotation)>>,
        unloaded: HashSet<[i32; 3]>,
    }

    impl TestWorld {
        fn new(controller_state: BlockState, air_state: BlockState) -> Self {
            let (stone, planks, air) = test_blocks();
            let mut block_names = HashMap::new();
            block_names.insert(stone, "minecraft:stone".to_string());
            block_names.insert(planks, "minecraft:oak_planks".to_string());
            block_names.insert(air, "minecraft:air".to_string());
            Self {
                blocks: HashMap::new(),
                block_names,
                properties: HashMap::new(),
                controller_state,
                air_state,
                rotated_rules: HashMap::new(),
                rotated_calls: RefCell::new(Vec::new()),
                unloaded: HashSet::new(),
            }
        }

        fn set(&mut self, pos: [i32; 3], state: BlockState) {
            self.blocks.insert(pos, state);
        }

        fn set_props(&mut self, state: BlockState, properties: Vec<(&str, &str)>) {
            self.properties.insert(
                state,
                properties
                    .into_iter()
                    .map(|(name, value)| (name.to_string(), value.to_string()))
                    .collect(),
            );
        }

        fn rule_rotate(
            &mut self,
            state: BlockState,
            pos: [i32; 3],
            rotation: StructureRotation,
            result: BlockState,
        ) {
            self.rotated_rules
                .insert((state, pos, rotation_id(rotation)), result);
        }

        fn properties_for(&self, state: BlockState) -> Vec<(String, String)> {
            if let Some(properties) = self.properties.get(&state) {
                return properties.clone();
            }
            if state == self.controller_state {
                return vec![("facing".to_string(), "south".to_string())];
            }
            Vec::new()
        }
    }

    impl BlockQuery for TestWorld {
        fn block_state(&self, pos: [i32; 3]) -> Option<BlockState> {
            if self.unloaded.contains(&pos) {
                return None;
            }
            Some(self.blocks.get(&pos).copied().unwrap_or(self.air_state))
        }

        fn block_state_id(&self, _name: &str) -> Option<BlockState> {
            None
        }

        fn block_state_default(&self, _block: BlockKey) -> Option<BlockState> {
            None
        }

        fn block_in_tag(&self, _block: BlockKey, _tag: &str) -> Option<bool> {
            None
        }

        fn block_name(&self, block: BlockKey) -> Option<String> {
            self.block_names.get(&block).cloned()
        }

        fn state_property(&self, state: BlockState, key: &str) -> Option<String> {
            self.properties_for(state)
                .into_iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value)
        }

        fn state_with_property(
            &self,
            state: BlockState,
            _key: &str,
            _value: &str,
        ) -> Option<BlockState> {
            Some(state)
        }

        fn rotated(
            &self,
            state: BlockState,
            pos: [i32; 3],
            rotation: StructureRotation,
        ) -> Option<BlockState> {
            self.rotated_calls.borrow_mut().push((state, pos, rotation));
            Some(
                self.rotated_rules
                    .get(&(state, pos, rotation_id(rotation)))
                    .copied()
                    .unwrap_or(state),
            )
        }

        fn is_air(&self, state: BlockState) -> Option<bool> {
            Some(state == self.air_state)
        }

        fn state_properties(&self, state: BlockState) -> Vec<(String, String)> {
            self.properties_for(state)
        }

        fn replaceable(&self, _state: BlockState) -> Option<bool> {
            None
        }

        fn block_entity_data_at(&self, _pos: [i32; 3]) -> Option<mod_api::Compound> {
            None
        }

        fn is_loaded(&self, pos: [i32; 3]) -> bool {
            !self.unloaded.contains(&pos)
        }

        fn game_time(&self) -> Option<i64> {
            Some(0)
        }

        fn dimension(&self) -> &str {
            "minecraft:overworld"
        }
    }

    fn controller_and_air() -> (BlockState, BlockState, BlockKey, BlockKey) {
        let (stone, planks, air) = test_blocks();
        (
            state(planks, 7),
            state(air, 0),
            stone,
            planks,
        )
    }

    #[test]
    fn exports_small_structure_with_controller_anchor_and_matchers() {
        let (controller, air_state, stone, planks) = controller_and_air();
        let mut world = TestWorld::new(controller, air_state);
        let pos = [10, 64, 20];
        world.set(pos, controller);
        let wall = state(stone, 0);
        let floor = state(planks, 0);
        world.set([10, 65, 20], wall); // cima
        world.set([10, 64, 21], floor); // sul
        world.set([11, 64, 20], wall); // leste

        let result = export_with_limit(&world, pos, 256).expect("export ok");

        assert_eq!(result.scanned, 4);
        assert!(!result.truncated);
        assert_eq!(result.limit, 256);
        let value: Value = from_str(&result.json).expect("json valido");
        assert_eq!(value["schema_version"], json!(2));
        assert_eq!(value["id"], json!("infinity_nexus_multiblock:exported_10_64_20"));
        assert_eq!(value["type"], json!("storage"));
        assert_eq!(value["pattern"]["anchor"], json!("C"));
        assert_eq!(
            value["pattern"]["layers"],
            json!([["CA", "B "], ["A ", "  "]])
        );
        let matchers = value["pattern"]["matchers"].as_object().expect("matchers");
        assert_eq!(matchers.len(), 2);
        assert_eq!(matchers["A"], json!({ "block": "minecraft:stone" }));
        assert_eq!(matchers["B"], json!({ "block": "minecraft:oak_planks" }));
    }

    #[test]
    fn scan_limit_truncates_and_marks_result() {
        let (controller, air_state, stone, _planks) = controller_and_air();
        let mut world = TestWorld::new(controller, air_state);
        let pos = [0, 64, 0];
        world.set(pos, controller);
        let wall = state(stone, 0);
        for x in 1..=4 {
            world.set([x, 64, 0], wall);
        }

        let result = export_with_limit(&world, pos, 3).expect("export ok");
        assert_eq!(result.scanned, 3);
        assert!(result.truncated);
        assert_eq!(result.limit, 3);
        let value: Value = from_str(&result.json).expect("json valido");
        assert_eq!(value["pattern"]["layers"], json!([["CAA"]]));
    }

    #[test]
    fn scan_limit_marks_truncated_while_filling_the_open_queue() {
        let (controller, air_state, stone, _planks) = controller_and_air();
        let mut world = TestWorld::new(controller, air_state);
        let pos = [0, 0, 0];
        world.set(pos, controller);
        world.set([0, 1, 0], state(stone, 0)); // primeiro vizinho entra na fila
        world.set([1, 0, 0], state(stone, 0)); // segundo vizinho excede blocks + open
        let result = export_with_limit(&world, pos, 2).expect("export ok");
        assert_eq!(result.scanned, 2);
        assert!(result.truncated);
        let value: Value = from_str(&result.json).expect("json valido");
        assert_eq!(value["pattern"]["layers"], json!([["C"], ["A"]]));
    }

    #[test]
    fn export_rotates_offsets_and_states_by_inverse_controller_facing() {
        let (controller, air_state, stone, _planks) = controller_and_air();
        let mut world = TestWorld::new(controller, air_state);
        let pos = [10, 64, 20];
        world.set(pos, controller);
        world.set_props(controller, vec![("facing", "east")]);
        let south = state(stone, 0);
        let east = state(stone, 1);
        let rotated_east = state(stone, 2);
        world.set([10, 64, 21], south); // offset [0,0,1]
        world.set([11, 64, 20], east); // offset [1,0,0]
        world.set_props(rotated_east, vec![("facing", "east")]);
        // Controlador olhando para leste: rotationFromState = CCW90, inverse = CW90.
        // Regra so bate se o estado for girado no offset normalizado (nao na posicao absoluta).
        world.rule_rotate(
            east,
            [0, 0, 1],
            StructureRotation::Clockwise90,
            rotated_east,
        );

        let result = export_with_limit(&world, pos, 256).expect("export ok");

        let value: Value = from_str(&result.json).expect("json valido");
        assert_eq!(value["pattern"]["layers"], json!([["AC", " B"]]));
        let matchers = value["pattern"]["matchers"].as_object().expect("matchers");
        assert_eq!(matchers.len(), 2);
        assert_eq!(matchers["A"], json!({ "block": "minecraft:stone" }));
        assert_eq!(
            matchers["B"],
            json!({ "block": "minecraft:stone", "state": { "facing": "east" } })
        );
        let calls = world.rotated_calls.borrow();
        assert!(calls.iter().all(|(_, _, rotation)| {
            rotation_id(*rotation) == rotation_id(StructureRotation::Clockwise90)
        }));
        assert!(calls.iter().any(|(state, pos, _)| {
            *state == east && *pos == [0, 0, 1]
        }));
        assert!(calls.iter().any(|(state, pos, _)| {
            *state == south && *pos == [-1, 0, 0]
        }));
    }

    #[test]
    fn symbols_skip_c_and_follow_insertion_order() {
        let (controller, air_state, stone, _planks) = controller_and_air();
        let mut world = TestWorld::new(controller, air_state);
        let pos = [0, 64, 0];
        world.set(pos, controller);
        let first = state(stone, 0);
        let second = state(stone, 1);
        let third = state(stone, 2);
        world.set_props(second, vec![("half", "top")]);
        world.set_props(third, vec![("facing", "north"), ("half", "bottom")]);
        // Ordem do BFS: Up, South, East.
        world.set([0, 65, 0], first);
        world.set([0, 64, 1], second);
        world.set([1, 64, 0], third);

        let result = export_with_limit(&world, pos, 256).expect("export ok");
        let value: Value = from_str(&result.json).expect("json valido");
        assert_eq!(
            value["pattern"]["layers"],
            json!([["CD", "B "], ["A ", "  "]])
        );
        let matchers = value["pattern"]["matchers"].as_object().expect("matchers");
        assert_eq!(matchers.len(), 3);
        assert!(matchers.contains_key("A"));
        assert!(matchers.contains_key("B"));
        assert!(matchers.contains_key("D"));
        assert!(!matchers.contains_key("C"));
        assert_eq!(
            matchers["B"],
            json!({ "block": "minecraft:stone", "state": { "half": "top" } })
        );
        assert_eq!(
            matchers["D"],
            json!({
                "block": "minecraft:stone",
                "state": { "facing": "north", "half": "bottom" }
            })
        );
    }

    #[test]
    fn create_symbols_matches_java_order_and_extensions() {
        let ascii = create_symbols(10);
        assert_eq!(ascii.len(), 61, "ASCII sempre entra inteiro");
        assert_eq!(ascii.iter().collect::<String>(), {
            let mut expected = String::new();
            for c in 'A'..='Z' {
                if c != 'C' {
                    expected.push(c);
                }
            }
            for c in 'a'..='z' {
                expected.push(c);
            }
            for c in '0'..='9' {
                expected.push(c);
            }
            expected
        });
        assert!(!ascii.contains(&'C'));
        assert_eq!(*ascii.last().unwrap(), '9');

        let extended = create_symbols(62);
        assert_eq!(extended.len(), 62);
        assert_eq!(extended[61], '\u{00A1}');

        let thousand = create_symbols(1000);
        assert_eq!(thousand.len(), 1000);
        assert!(!thousand.contains(&'C'));
        assert!(thousand
            .iter()
            .all(|c| !java_is_whitespace(*c) && !java_is_iso_control(*c)));
        let mut unique: HashSet<char> = HashSet::new();
        assert!(thousand.iter().all(|c| unique.insert(*c)));

        let capped = create_symbols(50_000);
        assert_eq!(capped.len(), 12_174);
        assert_eq!(unique.len(), thousand.len());
        // Diferenca Java x Rust em `0x00A1..=0x2FFF`: Java mantem U+2007 e
        // U+202F (Zs mas nao `Character.isWhitespace`) e descarta U+1680,
        // U+2000..U+200A (menos 2007), U+2028/2029 e U+205F.
        assert!(capped.contains(&'\u{2007}'));
        assert!(capped.contains(&'\u{202F}'));
        assert!(!capped.contains(&'\u{1680}'));
        assert!(!capped.contains(&'\u{2000}'));
        assert!(!capped.contains(&'\u{2028}'));
        assert!(!capped.contains(&'\u{205F}'));
        assert!(java_is_whitespace('\u{000B}'));
        assert!(!java_is_whitespace('\u{00A0}'));
        assert!(java_is_whitespace('\u{3000}'));
    }

    #[test]
    fn export_extends_symbols_beyond_ascii_with_unicode() {
        let (controller, air_state, stone, _planks) = controller_and_air();
        let mut world = TestWorld::new(controller, air_state);
        let pos = [0, 64, 0];
        world.set(pos, controller);
        for i in 1..=62u16 {
            world.set([i as i32, 64, 0], state(stone, i));
        }
        let result = export_with_limit(&world, pos, 1000).expect("export ok");
        assert_eq!(result.scanned, 63);
        let value: Value = from_str(&result.json).expect("json valido");
        let matchers = value["pattern"]["matchers"].as_object().expect("matchers");
        assert_eq!(matchers.len(), 62);
        assert_eq!(
            matchers["\u{00A1}"],
            json!({ "block": "minecraft:stone" })
        );
        assert!(!matchers.contains_key("C"));
    }

    #[test]
    fn export_rejects_more_unique_states_than_available_symbols() {
        let (controller, air_state, stone, _planks) = controller_and_air();
        let mut world = TestWorld::new(controller, air_state);
        let pos = [0, 64, 0];
        world.set(pos, controller);
        let capacity = create_symbols(50_000).len();
        for i in 0..=capacity {
            world.set([i as i32 + 1, 64, 0], state(stone, i as u16));
        }
        let error = export_with_limit(&world, pos, 50_000).expect_err("deve falhar");
        assert_eq!(error, ExportError::TooManyBlockStates);
        assert_eq!(error.to_string(), "Too many unique block states to export");
    }

    #[test]
    fn matcher_and_state_json_serialize_properties_and_fail_without_block_name() {
        let (controller, air_state, stone, _planks) = controller_and_air();
        let mut world = TestWorld::new(controller, air_state);
        let with_props = state(stone, 5);
        world.set_props(with_props, vec![("facing", "east"), ("lit", "true")]);
        assert_eq!(
            state_json(&world, with_props),
            json!({ "facing": "east", "lit": "true" })
        );
        assert_eq!(
            matcher_json(&world, with_props).expect("matcher"),
            json!({
                "block": "minecraft:stone",
                "state": { "facing": "east", "lit": "true" }
            })
        );
        let plain = state(stone, 6);
        assert_eq!(state_json(&world, plain), json!({}));
        assert_eq!(
            matcher_json(&world, plain).expect("matcher"),
            json!({ "block": "minecraft:stone" })
        );

        world.block_names.remove(&stone);
        let error = matcher_json(&world, plain).expect_err("sem nome de bloco");
        assert!(matches!(error, ExportError::MissingBlockName(block) if block == stone));
    }

    #[test]
    fn exported_json_reparses_as_storage_definition() {
        let (controller, air_state, stone, planks) = controller_and_air();
        let mut world = TestWorld::new(controller, air_state);
        let pos = [0, 64, 0];
        world.set(pos, controller);
        let wall = state(stone, 0);
        let floor = state(planks, 0);
        world.set([0, 65, 0], wall);
        world.set([0, 64, 1], floor);
        world.set([1, 64, 0], wall);

        let result = export_with_limit(&world, pos, 256).expect("export ok");
        let value: Value = from_str(&result.json).expect("json valido");
        let object = value.as_object().expect("objeto").clone();

        let mut blocks = HashSet::new();
        blocks.insert("minecraft:stone".to_string());
        blocks.insert("minecraft:oak_planks".to_string());
        let snapshot = RegistrySnapshot {
            blocks,
            block_properties: HashMap::new(),
            items: HashSet::new(),
        };
        let file_id = mod_api::Identifier::parse("infinity_nexus_multiblock:exported_0_64_0")
            .expect("id valido");
        let definition = crate::definitions::parse::decode_and_create(
            &file_id,
            &object,
            &snapshot,
        )
        .expect("JSON exportado deve ser uma definicao valida");

        assert_eq!(definition.id, "infinity_nexus_multiblock:exported_0_64_0");
        assert_eq!(definition.mtype, MultiblockType::Storage);
        assert_eq!(definition.pattern.anchor, 'C');
        assert_eq!(definition.pattern.anchor_offset, [0, 0, 0]);
        assert_eq!(definition.pattern.size_x, 2);
        assert_eq!(definition.pattern.size_y, 2);
        assert_eq!(definition.pattern.size_z, 2);
        assert_eq!(definition.pattern.cells.len(), 4);
    }
}
