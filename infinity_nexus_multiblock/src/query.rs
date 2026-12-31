//! Consultas de bloco/estado usadas pelas definicoes e pela validacao da
//! estrutura, sem prender o algoritmo ao host concreto.
//!
//! No tick/eventos com `ServerHost` a leitura usa `HostWorld` (`Host` +
//! `LevelRef`); no hook `neighbor_changed_v2` (que so recebe
//! `&mut dyn LevelWriteHost`) usa `LevelWorld`. Assim o mesmo codigo de
//! matching/validacao roda nos dois contextos.

use mod_api::{
    BlockKey, BlockMetadata, BlockState, BlockStateRange, Compound, Host, HostBlockStates,
    Identifier, ItemKey, LevelHost, LevelRef, LevelTicksHost, LevelWriteHost, StructureRotation,
};

/// Leitura dos blocos/estados do mundo e do registro (equivalente ao
/// `Level`/`BlockGetter` do Java).
pub trait BlockQuery {
    /// `Level.getBlockState(pos)` (ou o estado do chunk carregado).
    fn block_state(&self, pos: [i32; 3]) -> Option<BlockState>;
    /// Estado pelo nome completo (`block[prop=valor,...]`): `BlockStateParser`.
    fn block_state_id(&self, name: &str) -> Option<BlockState>;
    /// Estado padrao do bloco (`Block.defaultBlockState()`).
    fn block_state_default(&self, block: BlockKey) -> Option<BlockState>;
    /// `BlockState.is(TagKey<Block>)` / `block_in_tag`.
    fn block_in_tag(&self, block: BlockKey, tag: &str) -> Option<bool>;
    /// Nome de registro do bloco (`BuiltInRegistries.BLOCK.getKey(block)`).
    fn block_name(&self, block: BlockKey) -> Option<String>;
    /// `block_states().name(block) == id` sem alocar quando possivel.
    fn block_is(&self, block: BlockKey, id: &str) -> bool {
        self.block_name(block).is_some_and(|name| name == id)
    }
    /// `state.getValue(property)` serializado.
    fn state_property(&self, state: BlockState, key: &str) -> Option<String>;
    /// `state.setValue(property, value)`.
    fn state_with_property(
        &self,
        state: BlockState,
        key: &str,
        value: &str,
    ) -> Option<BlockState>;
    /// `state.rotate(rotation)` no `pos` (`BlockState.rotate`).
    fn rotated(
        &self,
        state: BlockState,
        pos: [i32; 3],
        rotation: StructureRotation,
    ) -> Option<BlockState>;
    /// `state.isAir()` (`BlockState.isAir`).
    fn is_air(&self, state: BlockState) -> Option<bool> {
        self.host()
            .and_then(|host| host.block_states().is_air(state))
    }
    /// `state.getProperties()` serializado como pares `(nome, valor)`.
    fn state_properties(&self, state: BlockState) -> Vec<(String, String)> {
        let Some(host) = self.host() else {
            return Vec::new();
        };
        let metadata = host.block_states();
        let mut properties = Vec::new();
        let _ = state.visit_properties(&metadata, |name, value| {
            properties.push((name.to_string(), value.to_string()));
        });
        properties
    }
    /// `state.canBeReplaced()`.
    fn replaceable(&self, state: BlockState) -> Option<bool>;
    /// Dados persistidos do block entity no `pos` (`level.getBlockEntity(pos)`).
    fn block_entity_data_at(&self, pos: [i32; 3]) -> Option<Compound>;
    /// Se existe block entity no `pos` (`level.getBlockEntity(pos) != null`),
    /// mesmo sem dados persistidos (fallback: presenca pelos dados).
    fn block_entity_present_at(&self, pos: [i32; 3]) -> bool {
        self.block_entity_data_at(pos).is_some()
    }
    /// Se o chunk do `pos` esta carregado (`level.isLoaded`).
    fn is_loaded(&self, pos: [i32; 3]) -> bool;
    /// `level.getGameTime()`.
    fn game_time(&self) -> Option<i64>;
    /// Chave do bloco pelo id de registro (`BuiltInRegistries.BLOCK.get(id)`).
    fn block_key(&self, id: &str) -> Option<BlockKey> {
        self.block_state_id(id).map(|state| state.block())
    }
    /// Chave do item pelo id de registro (`BuiltInRegistries.ITEM.get(id)`).
    fn item_key(&self, id: &str) -> Option<ItemKey> {
        let host = self.host()?;
        let identifier = Identifier::parse(id).ok()?;
        host.item_key(&identifier)
    }
    /// `Block.asItem`: item que o bloco coloca no inventario (inclusive ar).
    fn block_item(&self, block: BlockKey) -> Option<ItemKey> {
        self.host()?.block_item(block)
    }
    /// `Block.byItem`: bloco que o item coloca (`BlockItem.getBlock`).
    fn item_block(&self, item: ItemKey) -> Option<BlockKey> {
        self.host()?.item_block(item)
    }
    /// Todos os blocos do registro (usado para escolher o estado representativo
    /// da montagem criativa).
    fn block_keys(&self) -> Vec<BlockKey> {
        Vec::new()
    }
    /// Todos os estados de um bloco (`block.getStateDefinition().getPossibleStates()`).
    fn states_of(&self, _block: BlockKey) -> Option<BlockStateRange> {
        None
    }
    /// Dimensao atual (`minecraft:overworld` etc.).
    fn dimension(&self) -> &str;
    /// `Host` completo quando a consulta roda num contexto de servidor
    /// (`HostWorld`); `None` no hook de nivel `neighbor_changed_v2`
    /// (`LevelWorld`, que so tem `LevelWriteHost`). Usado por
    /// `ensureConfigured`/`applyPending` para validar filtros de fluido
    /// (`Host`) no `MultiblockStorageController`.
    fn host(&self) -> Option<&dyn Host> {
        None
    }
}

/// Todos os estados do bloco; se a consulta nao souber listar, cai no padrao.
pub fn states_or_default(query: &dyn BlockQuery, block: BlockKey) -> Vec<BlockState> {
    match query.states_of(block) {
        Some(range) if !range.is_empty() => range.iter().collect(),
        _ => query
            .block_state_default(block)
            .into_iter()
            .collect(),
    }
}

/// Consulta sobre `Host` + `LevelRef` (server host, ticks e comandos).
pub struct HostWorld<'a> {
    host: &'a dyn Host,
    level: LevelRef,
    dimension: &'a str,
}

impl<'a> HostWorld<'a> {
    pub fn new(host: &'a dyn Host, level: LevelRef, dimension: &'a str) -> Self {
        Self {
            host,
            level,
            dimension,
        }
    }

    /// Usa a dimensao informada pelo proprio host (`host.dimension()`).
    pub fn from_host(host: &'a dyn Host, level: LevelRef) -> Self {
        Self {
            host,
            level,
            dimension: host.dimension(),
        }
    }
}

impl BlockQuery for HostWorld<'_> {
    fn block_state(&self, pos: [i32; 3]) -> Option<BlockState> {
        self.level.block_state(self.host, pos)
    }

    fn block_state_id(&self, name: &str) -> Option<BlockState> {
        self.host.block_state_id(name)
    }

    fn block_state_default(&self, block: BlockKey) -> Option<BlockState> {
        self.host.block_state_default(block)
    }

    fn block_in_tag(&self, block: BlockKey, tag: &str) -> Option<bool> {
        self.host.block_in_tag(block, tag)
    }

    fn block_name(&self, block: BlockKey) -> Option<String> {
        self.host
            .block_states()
            .name(block)
            .ok()
            .map(str::to_string)
    }

    fn block_is(&self, block: BlockKey, id: &str) -> bool {
        self.host
            .block_states()
            .name(block)
            .map(|name| name == id)
            .unwrap_or(false)
    }

    fn state_property(&self, state: BlockState, key: &str) -> Option<String> {
        let metadata = self.host.block_states();
        state
            .property(&metadata, key)
            .ok()
            .flatten()
            .map(str::to_string)
    }

    fn state_with_property(
        &self,
        state: BlockState,
        key: &str,
        value: &str,
    ) -> Option<BlockState> {
        let metadata = self.host.block_states();
        state.with(&metadata, key, value).ok()
    }

    fn rotated(
        &self,
        state: BlockState,
        pos: [i32; 3],
        rotation: StructureRotation,
    ) -> Option<BlockState> {
        self.host.block_states().rotated(state, pos, rotation)
    }

    fn is_air(&self, state: BlockState) -> Option<bool> {
        self.host.block_states().is_air(state)
    }

    fn state_properties(&self, state: BlockState) -> Vec<(String, String)> {
        let metadata = self.host.block_states();
        let mut properties = Vec::new();
        let _ = state.visit_properties(&metadata, |name, value| {
            properties.push((name.to_string(), value.to_string()));
        });
        properties
    }

    fn replaceable(&self, state: BlockState) -> Option<bool> {
        self.host.block_states().replaceable(state)
    }

    fn block_entity_data_at(&self, pos: [i32; 3]) -> Option<Compound> {
        self.host
            .block_entity_identity(self.level, pos)
            .and_then(|entity| entity.data(self.host))
    }

    fn block_entity_present_at(&self, pos: [i32; 3]) -> bool {
        self.host.block_entity_identity(self.level, pos).is_some()
    }

    fn is_loaded(&self, pos: [i32; 3]) -> bool {
        self.level.is_loaded(self.host, pos)
    }

    fn game_time(&self) -> Option<i64> {
        self.level.game_time(self.host)
    }

    fn block_key(&self, id: &str) -> Option<BlockKey> {
        self.host.block_key(id)
    }

    fn block_keys(&self) -> Vec<BlockKey> {
        self.host.block_keys()
    }

    fn states_of(&self, block: BlockKey) -> Option<BlockStateRange> {
        self.host.block_states().states_of(block)
    }

    fn dimension(&self) -> &str {
        self.dimension
    }

    fn host(&self) -> Option<&dyn Host> {
        Some(self.host)
    }
}

/// Consulta sobre `LevelHost` (ou `LevelWriteHost`, no `neighbor_changed_v2`).
pub struct LevelWorld<'a> {
    level: &'a dyn LevelHost,
    ticks: Option<&'a dyn LevelTicksHost>,
    dimension: &'a str,
}

impl<'a> LevelWorld<'a> {
    pub fn new(level: &'a dyn LevelHost, dimension: &'a str) -> Self {
        Self {
            level,
            ticks: None,
            dimension,
        }
    }

    /// `LevelWriteHost` estende `LevelTicksHost`, entao da acesso ao relogio.
    pub fn from_write(level: &'a dyn LevelWriteHost, dimension: &'a str) -> Self {
        Self {
            level,
            ticks: Some(level),
            dimension,
        }
    }
}

impl BlockQuery for LevelWorld<'_> {
    fn block_state(&self, pos: [i32; 3]) -> Option<BlockState> {
        self.level.block_state(pos)
    }

    fn block_state_id(&self, name: &str) -> Option<BlockState> {
        self.level.block_state_id(name)
    }

    fn block_state_default(&self, block: BlockKey) -> Option<BlockState> {
        self.level.block_state_default(block)
    }

    fn block_in_tag(&self, block: BlockKey, tag: &str) -> Option<bool> {
        self.level.block_in_tag(block, tag)
    }

    fn block_name(&self, block: BlockKey) -> Option<String> {
        let state = self.level.block_state_default(block)?;
        self.level.state_block(state).map(str::to_string)
    }

    fn block_is(&self, block: BlockKey, id: &str) -> bool {
        self.level
            .block_state_default(block)
            .and_then(|state| self.level.state_block(state))
            .is_some_and(|name| name == id)
    }

    fn state_property(&self, state: BlockState, key: &str) -> Option<String> {
        self.level.state_property(state, key).map(str::to_string)
    }

    fn state_with_property(
        &self,
        state: BlockState,
        key: &str,
        value: &str,
    ) -> Option<BlockState> {
        self.level.state_with_property(state, key, value)
    }

    fn rotated(
        &self,
        state: BlockState,
        pos: [i32; 3],
        rotation: StructureRotation,
    ) -> Option<BlockState> {
        self.level.block_states().rotated(state, pos, rotation)
    }

    fn is_air(&self, state: BlockState) -> Option<bool> {
        self.level.block_states().is_air(state)
    }

    fn state_properties(&self, state: BlockState) -> Vec<(String, String)> {
        let metadata = self.level.block_states();
        let mut properties = Vec::new();
        let _ = state.visit_properties(&metadata, |name, value| {
            properties.push((name.to_string(), value.to_string()));
        });
        properties
    }

    fn replaceable(&self, state: BlockState) -> Option<bool> {
        self.level.block_states().replaceable(state)
    }

    fn block_entity_data_at(&self, pos: [i32; 3]) -> Option<Compound> {
        self.level.block_entity_data_at(pos)
    }

    fn is_loaded(&self, pos: [i32; 3]) -> bool {
        self.level.is_loaded(pos)
    }

    fn game_time(&self) -> Option<i64> {
        self.ticks.and_then(|ticks| ticks.game_time())
    }

    fn block_key(&self, id: &str) -> Option<BlockKey> {
        self.level.block_state_id(id).map(|state| state.block())
    }

    fn block_keys(&self) -> Vec<BlockKey> {
        Vec::new()
    }

    fn states_of(&self, block: BlockKey) -> Option<BlockStateRange> {
        self.level.block_states().states_of(block)
    }

    fn dimension(&self) -> &str {
        self.dimension
    }
}
