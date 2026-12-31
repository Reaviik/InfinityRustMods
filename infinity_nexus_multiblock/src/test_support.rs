//! Apoio comum dos testes que instalam o registro real do mod.
//!
//! `install_parts_fixture` roda o `register` verdadeiro do mod com a fase de
//! registro ativa e publica a tabela de payloads no thread atual.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::Arc;

use mod_api::prelude::{
    BlockEntitiesHost, BlockStatesBackend, ConfigHost, EntitiesHost, ItemsHost, KeysHost,
    LevelsBackend, LevelsClientBackend, LevelsHost, MenusClientHost, ModStateServerHost,
    PayloadsBackend, PayloadsBackendMut, PayloadsClientHost, PayloadsServerHost, PayloadTokensHost,
    Players, PlayersBackend, PlayersBackendMut, PlayersHost, RecipesHost, ScreensClientHost,
    ServicesServerHost, TagsHost,
};
use mod_api::{
    Backend, BackendMut, BlockEntityRef, BlockKey, BlockMetadata, ClientHost, Commands, Compound, ConnectionType,
    EntityRef, Host, Identifier, ItemKey, LevelRef, Messages, PayloadAccepted, PayloadBytes,
    PayloadId, PayloadSendError, PayloadToken, PlayerRef, ScheduleError, ServerHost, Tags, TaskId,
    Text, TextFormError,
};
use mod_api::{Hooks, ModEntry, Registrar, RegistrationContext};

/// Tabela de definicoes de bloco instalada, com referencia `'static` para os
/// backends de teste que devolvem `&str` emprestado (o SDK passou a expor
/// `Arc<Blocks>`; guardamos uma copia viva por instalacao neste thread).
pub(crate) fn installed_blocks()
-> Option<&'static horizon_mod_runtime::block_definitions::Blocks> {
    use std::cell::RefCell;

    thread_local! {
        static CACHED: RefCell<Option<(usize, &'static horizon_mod_runtime::block_definitions::Blocks)>> =
            const { RefCell::new(None) };
    }

    let blocks = mod_api::__private::block_definitions()?;
    let ptr = Arc::as_ptr(&blocks) as usize;
    CACHED.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((cached_ptr, cached)) = *cache
            && cached_ptr == ptr
        {
            return Some(cached);
        }
        let leaked: &'static Arc<horizon_mod_runtime::block_definitions::Blocks> =
            Box::leak(Box::new(blocks));
        let reference: &'static horizon_mod_runtime::block_definitions::Blocks = leaked;
        *cache = Some((ptr, reference));
        Some(reference)
    })
}

/// Blocos vanilla usados pelos testes que executam o registro real do mod e
/// precisam de `block_key`/definicoes de bloco na mesma tabela de parts.
pub(crate) const TEST_BLOCKS: &[&str] = &[
    "minecraft:air",
    "minecraft:stone",
    "minecraft:dirt",
    "minecraft:granite",
    "minecraft:diorite",
    "minecraft:andesite",
    "minecraft:gravel",
    "minecraft:sand",
    "minecraft:obsidian",
    "minecraft:bedrock",
    "minecraft:chest",
    "minecraft:gold_block",
    "minecraft:glass",
    "minecraft:iron_block",
    "minecraft:copper_block",
];

struct RegisterProbe;

#[mod_api::__subscriptions]
impl Hooks for RegisterProbe {
    fn register(&self, r: &mut dyn Registrar, context: &RegistrationContext) {
        Hooks::register(&super::Mod, r, context);
        for id in TEST_BLOCKS {
            let _ = r.block_key(id);
        }
    }
}

/// Publica as definicoes dos blocos pedidos no registro real do mod (mais os
/// de [`TEST_BLOCKS`]) na tabela de parts atual, sem reinstalar a tabela (assim
/// os payloads registrados continuam validos).
pub(crate) fn resolve_test_blocks() {
    use horizon_mod_runtime::block_definitions::BlockDefinition;
    let mut ids: Vec<String> = Vec::new();
    ids.push(super::content::CONTROLLER.to_string());
    ids.extend(
        crate::capability_providers::BUNDLED_MEMBER_BLOCKS
            .iter()
            .map(|id| (*id).to_string()),
    );
    ids.extend(TEST_BLOCKS.iter().map(|id| (*id).to_string()));
    ids.sort();
    ids.dedup();
    mod_api::__private::resolve_block_keys(ids.iter().map(String::as_str), |_| {
        BlockDefinition::new(&[&Default::default()], 0).map_err(|error| format!("{error:?}"))
    })
    .expect("resolve test blocks");
}

/// Restaura o estado global que o registro real altera (chaves do
/// controlador, cache de filtros e tokens de payload), para os testes de
/// `FakeHost` que rodam em paralelo continuarem encontrando o cenario deles.
struct RegisteredPartsGuard {
    keys: crate::keys::test_state::Snapshot,
}

impl Drop for RegisteredPartsGuard {
    fn drop(&mut self) {
        crate::keys::test_state::restore(std::mem::replace(
            &mut self.keys,
            crate::keys::test_state::capture(),
        ));
        crate::network::clear_test_tokens();
        crate::definitions::sync::clear_test_token();
    }
}

/// Serializa os testes que registram as parts reais: a tabela de payloads
/// publicada e os tokens estaticos sao compartilhados entre threads.
static REGISTERED_PARTS_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn with_registered_parts<R>(f: impl FnOnce() -> R) -> R {
    let _serial = REGISTERED_PARTS_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    mod_api::__private::initialize().expect("mod api runtime");
    let _guard = RegisteredPartsGuard {
        keys: crate::keys::test_state::capture(),
    };
    let _registration =
        mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Registration);
    let entries = || {
        vec![ModEntry::new(
            super::content::MOD_ID,
            Box::new(RegisterProbe),
        )]
    };
    mod_api::testing::with_mods(entries().into(), || {
        mod_api::__private::part_tests::install_parts_fixture(&entries())
            .expect("register parts");
        f()
    })
}

struct TestCommands {
    feedback: Cell<usize>,
    feedback_broadcast: Cell<usize>,
    failure: Cell<usize>,
}

impl Default for TestCommands {
    fn default() -> Self {
        Self {
            feedback: Cell::new(0),
            feedback_broadcast: Cell::new(0),
            failure: Cell::new(0),
        }
    }
}

impl Commands for TestCommands {
    fn feedback(&mut self, _line: Text) -> Result<(), TextFormError> {
        self.feedback.set(self.feedback.get() + 1);
        Ok(())
    }

    fn feedback_broadcast(&mut self, _line: Text) -> Result<(), TextFormError> {
        self.feedback_broadcast.set(self.feedback_broadcast.get() + 1);
        Ok(())
    }

    fn failure(&mut self, _line: Text) -> Result<(), TextFormError> {
        self.failure.set(self.failure.get() + 1);
        Ok(())
    }
}

struct TestMessages {
    broadcasts: Cell<usize>,
}

impl Default for TestMessages {
    fn default() -> Self {
        Self {
            broadcasts: Cell::new(0),
        }
    }
}

impl Messages for TestMessages {
    fn broadcast(&self, _line: Text) -> Result<(), TextFormError> {
        self.broadcasts.set(self.broadcasts.get() + 1);
        Ok(())
    }
}

struct TestPlayers(Vec<PlayerRef>);

impl Players for TestPlayers {
    fn server_players(&self) -> Vec<PlayerRef> {
        self.0.clone()
    }
}

/// Host de teste que estende o `FakeHost` com o que ele nao implementa e grava
/// os envios de payload (cliente->servidor e servidor->jogadores), tasks
/// agendadas e feedback de comandos/mensagens.
pub(crate) struct TestHost {
    pub(crate) inner: mod_api::testing::FakeHost,
    pub(crate) sent_to_players: Vec<(PlayerRef, PayloadId, PayloadBytes)>,
    pub(crate) sent_to_server: Vec<(PayloadId, PayloadBytes)>,
    pub(crate) scheduled: Vec<(u32, u64)>,
    pub(crate) chunk_watchers: Vec<PlayerRef>,
    pub(crate) screen_pos: Option<[i32; 3]>,
    pub(crate) screen_extra_data: Option<Vec<u8>>,
    pub(crate) local_player: Option<PlayerRef>,
    pub(crate) secondary_use_active: bool,
    pub(crate) spectator: bool,
    pub(crate) open_menu_succeeds: bool,
    pub(crate) opened_menus: Vec<(PlayerRef, BlockEntityRef)>,
    pub(crate) has_level: bool,
    commands: TestCommands,
    messages: TestMessages,
    players: TestPlayers,
}

impl TestHost {
    pub(crate) fn new() -> Self {
        Self {
            inner: mod_api::testing::FakeHost::new(),
            sent_to_players: Vec::new(),
            sent_to_server: Vec::new(),
            scheduled: Vec::new(),
            chunk_watchers: Vec::new(),
            screen_pos: None,
            screen_extra_data: None,
            local_player: None,
            secondary_use_active: false,
            spectator: false,
            open_menu_succeeds: true,
            opened_menus: Vec::new(),
            has_level: true,
            commands: TestCommands::default(),
            messages: TestMessages::default(),
            players: TestPlayers(Vec::new()),
        }
    }

    pub(crate) fn from_inner(inner: mod_api::testing::FakeHost) -> Self {
        let mut host = Self::new();
        host.inner = inner;
        host
    }

    /// Junta um jogador no `FakeHost` e tambem o registra no servico de
    /// `Players` (usado por `send_to_all`).
    pub(crate) fn join_player(&mut self, uuid: u128, entity: u32) -> PlayerRef {
        self.inner.join(uuid, entity);
        let player = PlayersHost::player(&self.inner, uuid).expect("joined player");
        self.players.0.push(player);
        player
    }

    pub(crate) fn add_player(&mut self, player: PlayerRef) {
        self.players.0.push(player);
    }

    pub(crate) fn feedback_broadcast_count(&self) -> usize {
        self.commands.feedback_broadcast.get()
    }

    pub(crate) fn feedback_count(&self) -> usize {
        self.commands.feedback.get()
    }

    pub(crate) fn failure_count(&self) -> usize {
        self.commands.failure.get()
    }

    pub(crate) fn broadcast_count(&self) -> usize {
        self.messages.broadcasts.get()
    }
}

impl Host for TestHost {
    fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
        use mod_api::__private::game::BackendRefOf;
        Some(mod_api::BackendRef::of(self))
    }
}

mod_api::impl_host_areas!(
    TestHost,
    except(
        block_entities,
        config,
        entities,
        items,
        keys,
        levels,
        payload_tokens,
        players,
        recipes,
        tags
    )
);

impl LevelsHost for TestHost {
    fn is_loaded(&self, _id: &str) -> bool {
        false
    }

    fn chunk(&self, level: LevelRef, pos: [i32; 2]) -> Option<mod_api::ChunkRef> {
        Some(mod_api::__private::game::chunk_ref(level, pos))
    }
}

impl BlockEntitiesHost for TestHost {
    fn block_entity(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockEntityRef> {
        BlockEntitiesHost::block_entity(&self.inner, level, pos)
    }
}

impl ConfigHost for TestHost {
    fn dimension(&self) -> &'static str {
        "minecraft:overworld"
    }
}

impl EntitiesHost for TestHost {
    fn level(&self, dimension: &str) -> Option<LevelRef> {
        if !self.has_level {
            return None;
        }
        EntitiesHost::level(&self.inner, dimension)
    }

    fn entity(&self, id: u32) -> Option<EntityRef> {
        EntitiesHost::entity(&self.inner, id)
    }
}

impl ItemsHost for TestHost {
    fn item_key(&self, id: &Identifier) -> Option<ItemKey> {
        ItemsHost::item_key(&self.inner, id)
    }

    fn item_default_component(
        &self,
        item: ItemKey,
        component: &str,
    ) -> Option<mod_api::Tag> {
        ItemsHost::item_default_component(&self.inner, item, component)
    }

    fn max_stack_size(&self, item: ItemKey) -> Option<u32> {
        ItemsHost::max_stack_size(&self.inner, item)
    }

    fn max_damage(&self, item: ItemKey) -> Option<u32> {
        ItemsHost::max_damage(&self.inner, item)
    }
}

impl KeysHost for TestHost {
    fn block_key(&self, id: &str) -> Option<BlockKey> {
        mod_api::__private::block_key(id)
    }
}

impl PayloadTokensHost for TestHost {
    fn check_payload_token(&self, token: &PayloadToken) -> Result<(), PayloadSendError> {
        mod_api::__private::game::check_payload_token(token)
    }
}

impl PlayersHost for TestHost {
    fn player(&self, uuid: u128) -> Option<PlayerRef> {
        PlayersHost::player(&self.inner, uuid)
    }
}

impl RecipesHost for TestHost {
    fn recipes_of_type(&self, _kind: &str) -> Arc<[mod_api::Recipe]> {
        Arc::from([])
    }

    fn recipe_types(&self) -> Arc<[String]> {
        Arc::from([])
    }
}

impl TagsHost for TestHost {
    fn tags(&self) -> &dyn Tags {
        TagsHost::tags(&self.inner)
    }
}

impl ServerHost for TestHost {
    fn backend_mut(&mut self) -> Option<mod_api::BackendMutRef<'_>> {
        use mod_api::__private::game::BackendMutRefOf;
        Some(mod_api::BackendMutRef::of(self))
    }
}

mod_api::impl_server_host_areas!(TestHost, except(mod_state, payloads, services));

impl ModStateServerHost for TestHost {
    fn schedule_task(&mut self, delay_ticks: u32, token: u64) -> Result<TaskId, ScheduleError> {
        self.scheduled.push((delay_ticks, token));
        Ok(TaskId(self.scheduled.len() as u64))
    }
}

impl PayloadsServerHost for TestHost {
    fn send_payload_to_players(
        &mut self,
        players: &[PlayerRef],
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> Vec<Result<PayloadAccepted, PayloadSendError>> {
        for player in players {
            self.sent_to_players.push((*player, id.clone(), bytes.clone()));
        }
        vec![Ok(PayloadAccepted::Queued); players.len()]
    }

    fn players_send_bundled_payloads(
        &mut self,
        players: &[PlayerRef],
        payloads: &[(PayloadId, PayloadBytes)],
    ) -> Vec<Result<PayloadAccepted, PayloadSendError>> {
        for player in players {
            for (id, bytes) in payloads {
                self.sent_to_players
                    .push((*player, id.clone(), bytes.clone()));
            }
        }
        vec![Ok(PayloadAccepted::Queued); players.len()]
    }
}

impl ServicesServerHost for TestHost {
    fn commands(&mut self) -> &mut dyn Commands {
        &mut self.commands
    }

    fn messages(&self) -> &dyn Messages {
        &self.messages
    }

    fn players(&self) -> &dyn Players {
        &self.players
    }
}

impl ClientHost for TestHost {}

mod_api::impl_client_host_areas!(TestHost, except(menus, payloads, screens));

impl MenusClientHost for TestHost {
    fn local_player(&self) -> Option<PlayerRef> {
        self.local_player
    }
}

impl ScreensClientHost for TestHost {
    fn screen_pos(&self) -> Option<[i32; 3]> {
        self.screen_pos
    }

    fn screen_extra_data(&self) -> Option<Vec<u8>> {
        self.screen_extra_data.clone()
    }
}

impl PayloadsClientHost for TestHost {
    fn send_payload_to_server(
        &mut self,
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> Result<PayloadAccepted, PayloadSendError> {
        self.sent_to_server.push((id.clone(), bytes));
        Ok(PayloadAccepted::Queued)
    }

    fn queue_payload_to_server(
        &self,
        _id: &PayloadId,
        _bytes: PayloadBytes,
    ) -> Result<PayloadAccepted, PayloadSendError> {
        Ok(PayloadAccepted::Queued)
    }

    fn has_channel(&self, _id: &PayloadId) -> bool {
        true
    }

    fn server_connection_type(&self) -> Option<ConnectionType> {
        Some(ConnectionType::Horizon)
    }
}

impl Backend for TestHost {}

mod_api::impl_backend_areas!(
    TestHost,
    except(block_entities, block_states, entities, levels, payloads, players)
);

impl LevelsClientBackend for TestHost {
    fn level_tick_rate(
        &self,
        _level: LevelRef,
    ) -> Result<Option<f32>, mod_api::LevelReadError> {
        Ok(None)
    }
}

impl LevelsBackend for TestHost {
    fn chunk_watchers(&self, _chunk: mod_api::ChunkRef) -> Option<Vec<PlayerRef>> {
        Some(self.chunk_watchers.clone())
    }

    fn level_has_water_ticket(&self, _level: LevelRef, _pos: [i32; 3]) -> bool {
        false
    }

    fn level_in_place(&self, level: LevelRef) -> bool {
        LevelsBackend::level_in_place(&self.inner, level)
    }

    fn level_block(
        &self,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<mod_api::BlockKey> {
        LevelsBackend::level_block(&self.inner, level, pos)
    }

    fn level_block_state(
        &self,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<mod_api::BlockState> {
        LevelsBackend::level_block_state(&self.inner, level, pos)
    }
}

impl BlockStatesBackend for TestHost {
    fn block_metadata_name(
        &self,
        block: BlockKey,
    ) -> Result<&str, mod_api::BlockStateError> {
        let blocks = installed_blocks().ok_or(mod_api::BlockStateError::Unavailable)?;
        blocks.name(block)
    }

    fn block_metadata_property(
        &self,
        state: mod_api::BlockStateRecord,
        name: &str,
    ) -> Result<Option<&str>, mod_api::BlockStateError> {
        let blocks = installed_blocks().ok_or(mod_api::BlockStateError::Unavailable)?;
        blocks.property(state, name)
    }

    fn block_metadata_visit_properties(
        &self,
        state: mod_api::BlockStateRecord,
        visit: &mut dyn FnMut(&str, &str),
    ) -> Result<(), mod_api::BlockStateError> {
        let blocks = installed_blocks().ok_or(mod_api::BlockStateError::Unavailable)?;
        blocks.visit_properties(state, visit)
    }

    fn block_metadata_with(
        &self,
        state: mod_api::BlockStateRecord,
        name: &str,
        value: &str,
    ) -> Result<mod_api::BlockStateRecord, mod_api::BlockStateError> {
        let blocks = installed_blocks().ok_or(mod_api::BlockStateError::Unavailable)?;
        blocks.with(state, name, value)
    }

    fn block_metadata_of(
        &self,
        block: BlockKey,
        properties: &[mod_api::StateConstraint],
    ) -> Result<mod_api::BlockStateRecord, mod_api::BlockStateError> {
        let blocks = installed_blocks().ok_or(mod_api::BlockStateError::Unavailable)?;
        blocks.of(block, properties)
    }

    fn block_state_replaceable(&self, _state: mod_api::BlockState) -> Option<bool> {
        Some(false)
    }

    fn block_state_rotated(
        &self,
        state: mod_api::BlockState,
        _pos: [i32; 3],
        _rotation: mod_api::StructureRotation,
    ) -> Option<mod_api::BlockState> {
        Some(state)
    }

    fn block_state_definition(
        &self,
        block: BlockKey,
    ) -> Option<Vec<mod_api::StateProperty>> {
        let blocks = installed_blocks()?;
        let name = blocks.name(block).ok()?;
        let index = blocks.names.slot(name)? as usize;
        let definition = blocks.definitions.get(index)?;
        let mut properties: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for state in 0..definition.state_count() {
            let state = u16::try_from(state).ok()?;
            definition
                .visit_properties(state, |key, value| {
                    let values = properties.entry(key.to_string()).or_default();
                    if !values.iter().any(|existing| existing == value) {
                        values.push(value.to_string());
                    }
                })
                .ok()?;
        }
        Some(
            properties
                .into_iter()
                .map(|(name, values)| mod_api::StateProperty::new(name, values))
                .collect(),
        )
    }

    fn block_state_is_air(&self, state: mod_api::BlockState) -> Option<bool> {
        let blocks = installed_blocks()?;
        Some(blocks.name(state.block()).ok()? == "minecraft:air")
    }
}

impl mod_api::prelude::BlockEntitiesBackend for TestHost {
    fn block_entity_kind(
        &self,
        entity: BlockEntityRef,
    ) -> Option<mod_api::BlockEntityTypeKey> {
        mod_api::prelude::BlockEntitiesBackend::block_entity_kind(&self.inner, entity)
    }

    fn block_entity_data(&self, entity: BlockEntityRef) -> Option<Compound> {
        mod_api::prelude::BlockEntitiesBackend::block_entity_data(&self.inner, entity)
    }
}

impl mod_api::prelude::EntitiesBackend for TestHost {
    fn entity_eye_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
        mod_api::prelude::EntitiesBackend::entity_eye_position(&self.inner, entity)
    }
}

impl mod_api::prelude::PlayersClientBackend for TestHost {}

impl PlayersBackend for TestHost {
    fn player_container_menu(&self, _player: PlayerRef) -> Option<mod_api::MenuRef> {
        None
    }

    fn player_selected_slot(&self, player: PlayerRef) -> Option<usize> {
        PlayersBackend::player_selected_slot(&self.inner, player)
    }

    fn player_name(&self, player: PlayerRef) -> Option<String> {
        PlayersBackend::player_name(&self.inner, player)
    }

    fn player_level(&self, player: PlayerRef) -> Option<LevelRef> {
        PlayersBackend::player_level(&self.inner, player)
    }

    fn player_dimension(&self, player: PlayerRef) -> Option<Identifier> {
        PlayersBackend::player_dimension(&self.inner, player)
    }

    fn player_has_infinite_materials(&self, player: PlayerRef) -> Option<bool> {
        PlayersBackend::player_has_infinite_materials(&self.inner, player)
    }

    fn player_is_creative(&self, player: PlayerRef) -> Option<bool> {
        PlayersBackend::player_is_creative(&self.inner, player)
    }

    fn player_inventory(&self, player: PlayerRef) -> Option<Vec<mod_api::ItemStack>> {
        PlayersBackend::player_inventory(&self.inner, player)
    }

    fn player_is_secondary_use_active(&self, _player: PlayerRef) -> Option<bool> {
        Some(self.secondary_use_active)
    }

    fn player_is_spectator(&self, _player: PlayerRef) -> Option<bool> {
        Some(self.spectator)
    }
}

impl PayloadsBackend for TestHost {
    fn player_connection_type(&self, _player: PlayerRef) -> Option<ConnectionType> {
        Some(ConnectionType::Horizon)
    }
}

impl BackendMut for TestHost {}

mod_api::impl_backend_mut_areas!(TestHost, except(block_entities, levels, payloads, players));

impl mod_api::prelude::BlockEntitiesBackendMut for TestHost {
    fn block_entity_merge_data(
        &mut self,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, mod_api::BlockEntityError> {
        mod_api::prelude::BlockEntitiesBackendMut::block_entity_merge_data(
            &mut self.inner,
            entity,
            data,
        )
    }

    fn block_entity_replace_data(
        &mut self,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, mod_api::BlockEntityError> {
        mod_api::prelude::BlockEntitiesBackendMut::block_entity_replace_data(
            &mut self.inner,
            entity,
            data,
        )
    }

    fn block_entity_merge_data_quiet(
        &mut self,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, mod_api::BlockEntityError> {
        mod_api::prelude::BlockEntitiesBackendMut::block_entity_merge_data_quiet(
            &mut self.inner,
            entity,
            data,
        )
    }

    fn block_entity_replace_data_quiet(
        &mut self,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, mod_api::BlockEntityError> {
        mod_api::prelude::BlockEntitiesBackendMut::block_entity_replace_data_quiet(
            &mut self.inner,
            entity,
            data,
        )
    }
}

impl mod_api::prelude::LevelsBackendMut for TestHost {
    fn level_invalidate_capabilities(&mut self, _level: LevelRef, _pos: [i32; 3]) -> bool {
        true
    }

    fn level_send_block_updated(&mut self, _level: LevelRef, _pos: [i32; 3]) -> bool {
        true
    }
}

impl PlayersBackendMut for TestHost {
    fn player_action_bar(
        &mut self,
        player: PlayerRef,
        line: Text,
    ) -> Result<bool, TextFormError> {
        PlayersBackendMut::player_action_bar(&mut self.inner, player, line)
    }

    fn player_open_menu(
        &mut self,
        player: PlayerRef,
        entity: BlockEntityRef,
    ) -> Result<bool, mod_api::BlockEntityError> {
        self.opened_menus.push((player, entity));
        Ok(self.open_menu_succeeds)
    }
}

impl PayloadsBackendMut for TestHost {
    fn player_send_payload(
        &mut self,
        player: PlayerRef,
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> Result<PayloadAccepted, PayloadSendError> {
        self.sent_to_players.push((player, id.clone(), bytes));
        Ok(PayloadAccepted::Queued)
    }

    fn player_send_bundled_payloads(
        &mut self,
        player: PlayerRef,
        payloads: &[(PayloadId, PayloadBytes)],
    ) -> Result<PayloadAccepted, PayloadSendError> {
        for (id, bytes) in payloads {
            self.sent_to_players
                .push((player, id.clone(), bytes.clone()));
        }
        Ok(PayloadAccepted::Queued)
    }
}
