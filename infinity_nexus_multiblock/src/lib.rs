//! Infinity Nexus Multiblock: addon do Infinity Nexus Core para o Horizon.
//!
//! Port do mod NeoForge `infinity_nexus_multiblock`: bloco controlador (block
//! entity, item gerado e estados), definicoes JSON de multiblock, receitas e
//! processamento, validacao e montagem incremental da estrutura, preview e
//! exportacao, GUI, armazenamento/capabilities, world items, entidades de
//! motion, comandos e tooltip estilo Jade.

// A fundacao ja declara constantes e helpers usados pelas proximas etapas
// (definicoes, montagem, processamento, tela e drops).
#![allow(dead_code)]

mod addon_resources;
mod addons;
mod assembly;
mod callbacks;
mod capability_controller;
mod capability_providers;
mod client_cache;
mod client_model;
mod commands;
mod components;
mod config;
mod content;
mod controller;
mod controller_recipes;
mod definitions;
mod entity_scan;
mod exporter;
mod gui_render;
mod highlights;
mod jade;
mod jei;
mod keys;
mod menu;
mod motion;
mod motion_controller;
mod motion_entity;
mod motion_render;
mod network;
mod payload_tokens;
mod persistence;
mod preview;
mod preview_render;
mod processing;
mod query;
mod recipes;
mod recipe_state;
mod recipe_tick;
mod saved_data;
mod screen;
mod state;
mod storage;
mod storage_controller;
mod structure;
mod world_item_controller;
mod world_item_render;

#[cfg(test)]
mod resource_parity;
#[cfg(test)]
mod test_support;

use std::sync::Arc;

use mod_api::{
    AddServerReloadListenersEvent, BlockDropsEvent, BlockMetadata, BlockStateModelPick, BlocksEvent,
    BreakBlockEvent, BuildCreativeModeTabContentsEvent, ClientHost, ClientPlayerLoggingOutEvent,
    ClientResourcesReloadedEvent, ComponentTypesEvent, ConfigLoadingEvent,
    ConfigReloadingEvent, DataPackFilesEvent, DatapackSyncEvent, Flow, GuiLayerDrawEvent, Hand,
    Host, HostBlockStates, HostSide, HostTransaction, Hooks, InstantiateBlockStateDefinitionEvent,
    InteractionResult, ItemDrop, ItemStack, ItemsEvent, LevelHost, MenuClosedEvent,
    MenuExtraDataEvent, ModelBakingCompletedEvent, ModContainer, RecipesReceivedEvent,
    RegisterBlockStateModelsEvent, RegisterCommandsEvent, RegisterConfigsEvent,
    RegisterEntityRenderStateModifiersEvent, RegisterEntityRenderersEvent, RegisterGuiLayersEvent,
    RegisterRuntimeSpritesEvent, RegisterSpecialModelRendererEvent,
    Registrar, RegistrationContext, RenderTooltipPreEvent, RightClickBlockEvent,
    RunModCommandEvent, ScreenMouseButtonPressedPreEvent,
    ScreenMouseButtonReleasedPreEvent, ScreenMouseDraggedPreEvent, ScreenMouseScrolledPreEvent,
    ScreenRenderForegroundEvent, ServerHost, ServerStoppingEvent, StandaloneModelsEvent,
    SubmitCustomGeometryEvent, TagsUpdatedEvent, TextureAtlasStitchedEvent, WorldSavedEvent,
    fluid_util,
};

pub const MOD_ID: &str = content::MOD_ID;
pub const MENU_ID: &str = "infinity_nexus_multiblock:controller";

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, _context: &RegistrationContext) {
        r.register_recipe_type(recipes::RECIPE_TYPE);
        r.register_raw_recipe_serializer(recipes::RECIPE_TYPE, recipes::RECIPE_TYPE);

        let controller = r.block_key(content::CONTROLLER);
        // `MultiblockItemHandler`/capabilities do controlador: 54 slots expostos
        // em todas as faces, todos aceitos como entrada e saida na camada de
        // container (os filtros/limites/regras de slot vem de `can_place_item`
        // e `menu_slot_rules`).
        let all_slots: Vec<usize> = (0..menu::DEFAULT_SLOTS).collect();
        let container = ModContainer {
            slots: menu::DEFAULT_SLOTS,
            faces: std::array::from_fn(|_| all_slots.clone()),
            inputs: all_slots.clone(),
            outputs: all_slots,
            menu: Some(MENU_ID.to_string()),
            ..Default::default()
        };
        r.block_container(&controller, container);
        r.menu_part(MENU_ID, menu::ControllerMenuPart::new());

        let kind = r
            .block_entity_type(content::CONTROLLER_ENTITY)
            .blocks(&[content::CONTROLLER_ENTITY])
            .build();
        keys::set_controller_entity_key(kind);
        if let Err(error) = r.block_entity_part(&kind, controller::ControllerPart::new()) {
            let _ = error;
        }
        let controller_item = r.item_key(content::CONTROLLER);
        keys::set_controller_key(controller_item);
        r.item_part(controller_item, controller::ControllerPart::new());

        // `InfinityNexusMultiblock.registerCapabilities` (9.19).
        capability_providers::register(r, &controller, &kind);

        definitions::sync::register(r);
        network::register(r);
        // `ModEntities.register`: entidade `multiblock_motion` (9.43).
        motion_entity::register(r);

        // `ClientMultiblockEvents.onClientSetup`: listener de mudancas nas
        // definicoes (no Java `levelExtractor.allChanged()`; fallback: epoch).
        static DEFINITIONS_LISTENER: std::sync::Once = std::sync::Once::new();
        DEFINITIONS_LISTENER.call_once(|| {
            definitions::registry::add_listener(client_model::on_definitions_changed);
        });
    }

    /// `MultiblockCommands.register`: `/infinity_nexus_multiblock` (alias
    /// `/inmb`) com `hand`, `look`, `list`, `reload` e `give`.
    fn register_commands(&self, _host: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
        event
            .commands
            .extend(commands::registered_commands());
    }

    /// Executa os subcomandos proprios de `/infinity_nexus_multiblock` e
    /// `/inmb`; comandos de outros mods/desconhecidos seguem o fluxo normal.
    fn run_mod_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut RunModCommandEvent<'_>,
    ) -> Flow {
        commands::dispatch(host, event)
    }

    /// `menu_closed` no servidor: remove a sessao do menu do controlador.
    fn menu_closed(&self, _host: &mut dyn ServerHost, event: &mut MenuClosedEvent) {
        network::on_menu_closed(event.uuid, event.window);
    }

    /// `MultiblockContainerController.writeClientSideData`: ao abrir o menu do
    /// controlador, envia o layout efetivo do menu do servidor no
    /// `menu_extra_data` (o cliente o le em `screen_extra_data` e o usa como
    /// `MultiblockMenu.layout()` do Java). O `ensure_configured` roda antes,
    /// como no `createMenu`/`writeClientSideData`; sem BE/NBT legivel ou se o
    /// payload passar de 32 KiB devolve `None` e o cliente cai no layout do
    /// NBT sincronizado do BE.
    fn menu_extra_data(
        &self,
        host: &mut dyn ServerHost,
        event: &mut MenuExtraDataEvent<'_>,
    ) -> Option<Vec<u8>> {
        if event.menu != MENU_ID || event.block != content::CONTROLLER {
            return None;
        }
        let pos = event.pos;
        // A dimensao vem do jogador que abriu o menu (`PlayerRef::dimension`):
        // o `menu_extra_data` nao troca o estado/nivel do host para o jogador.
        let player = host.player(event.player)?;
        let dimension = player.dimension(&*host)?.to_string();
        let level = host.level(&dimension)?;
        let entity = host.block_entity(level, pos)?;
        let nbt = entity.data(&*host)?;
        controller::ensure_configured_in_dimension(host, &dimension, pos, &nbt);
        let runtime = state::load(&dimension, pos);
        match crate::persistence::encode_menu_layout_wire(&runtime.menu_layout) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                log::warn!("Failed to encode menu layout for menu_extra_data: {error}");
                None
            }
        }
    }

    /// Conteudo da creative tab `infinity_nexus_multiblock:multiblock`
    /// (NeoForge: `ModCreativeTab.MULTIBLOCK`): um controlador por definicao
    /// carregada, ou o controlador sem definicao quando nenhuma foi carregada.
    fn build_creative_mode_tab_contents(
        &self,
        host: &mut dyn ClientHost,
        event: &mut BuildCreativeModeTabContentsEvent<'_>,
    ) {
        if event.tab != content::CREATIVE_TAB {
            return;
        }
        let Some(controller_item) = content::controller_item_key(host) else {
            return;
        };
        // O arquivo `horizon/creative_tab/multiblock.json` traz o item base;
        // como no Java, a lista e' substituida pelas pilhas com definicao.
        event
            .items
            .retain(|stack| stack.item() != controller_item);
        let definitions = definitions::registry::all();
        if definitions.is_empty() {
            if let Some(stack) = content::controller_stack(host, None) {
                event.items.push(stack);
            }
            return;
        }
        for definition in definitions {
            if let Some(stack) = content::controller_stack(host, Some(&definition.id)) {
                event.items.push(stack);
            }
        }
    }

    /// Datapacks do servidor: registra o listener de `data/<ns>/multiblock/*.json`.
    /// O listener apenas le e guarda os JSONs crus; a resolucao/validacao
    /// (que precisa do registro de blocos/itens) roda no proximo hook com host.
    fn add_server_reload_listeners(
        &self,
        _host: &dyn Host,
        event: &mut AddServerReloadListenersEvent<'_>,
    ) {
        let Some(converter) = definitions::reload::converter() else {
            return;
        };
        let listener = Arc::new(definitions::reload::DefinitionsListener::new());
        let _ = event.listeners.add_listener(
            definitions::reload::listener_identifier(),
            converter,
            listener,
        );
    }

    /// Tags/datapacks recarregados (`/reload` ou entrada no mundo): receitas,
    /// definicoes e ingredientes resolvidos podem ter mudado, entao os caches
    /// do indice e dos ingredientes sao descartados.
    fn tags_updated(&self, _host: HostSide, _event: &mut TagsUpdatedEvent) {
        recipes::clear_cache();
    }

    /// Data packs do servidor (`AddPackFindersEvent` no Java): a cada carga
    /// (mundo abrindo ou `/reload`) gera as receitas de crafting do
    /// controlador a partir das definicoes (`ControllerRecipePack`) e
    /// contribui com elas como arquivos `recipe/<ns>:controller/<path>`.
    /// O Horizon chama o hook uma vez por carga, entao as receitas sao
    /// recalculadas do zero; packs do mundo ainda sobrepoem as contribuidas.
    fn data_pack_files(&self, _host: &mut dyn ServerHost, event: &mut DataPackFilesEvent<'_>) {
        event.files.extend(controller_recipes::data_pack_files());
    }

    /// Servidor aberto: prepara os caches (chaves/filtros de item), carrega o
    /// indice de multiblocks do save e resolve definicoes pendentes mesmo sem
    /// jogadores online (servidor dedicado). A coleta de registro e' fatiada em
    /// tasks agendadas; ao terminar, as definicoes sao publicadas e sincronizadas.
    fn server_started(&self, host: &mut dyn ServerHost, _event: &mut mod_api::ServerStartedEvent) {
        let _ = recipes::prune_unresolved_recipes(&*host);
        keys::ensure(&*host);
        saved_data::load(&*host);
        let _ = definitions::registry::resolve_pending(host);
    }

    /// Servidor parando: grava o indice de multiblocks se houver alteracoes
    /// pendentes (o mundo ainda esta carregado aqui).
    fn server_stopping(&self, host: &mut dyn ServerHost, _event: &mut ServerStoppingEvent) {
        let _ = saved_data::save_if_dirty(&*host);
    }

    /// Ciclo de save do mundo: grava o indice de multiblocks se estiver sujo.
    fn world_saved(&self, host: &mut dyn ServerHost, _event: &mut WorldSavedEvent) {
        let _ = saved_data::save_if_dirty(&*host);
    }

    /// Task agendada: continua a resolucao incremental das definicoes e
    /// aproveita para gravar o indice de multiblocks se estiver sujo.
    fn scheduled_task(&self, host: &mut dyn ServerHost, event: &mut mod_api::ScheduledTaskEvent<'_>) {
        if definitions::registry::handle_scheduled_task(host, event) {
            let _ = saved_data::save_if_dirty(&*host);
        }
    }

    /// Sincronizacao de datapacks (NeoForge: `OnDatapackSyncEvent`): resolve as
    /// definicoes pendentes e envia as resolvidas para o jogador que entrou ou
    /// depois de `/reload`. Se a resolucao ainda estiver em andamento, o envio
    /// acontece quando ela terminar (`send_to_all`).
    fn datapack_sync(&self, host: &mut dyn ServerHost, event: &mut DatapackSyncEvent<'_>) {
        let _ = recipes::prune_unresolved_recipes(&*host);
        if !event.recipe_types.iter().any(|kind| kind == recipes::RECIPE_TYPE) {
            event.recipe_types.push(recipes::RECIPE_TYPE.to_string());
        }
        keys::ensure(&*host);
        if definitions::registry::resolve_pending(host) {
            definitions::sync::send_to_player(host, event.player);
        }
        // Equivalente ao `MultiblockDataReloader.reloadRecipes` no sync de
        // datapacks: regenera as receitas de controlador a partir das
        // definicoes resolvidas e confere a presenca no motor (sem
        // `RecipeManager` mutavel; ver `ControllerRecipeSync`).
        let _ = controller_recipes::sync_generated_recipes(&*host);
    }

    /// Jogador entrou no mundo: no primeiro join o `datapack_sync` roda antes
    /// de a conexao de play estar publicada e o envio falha com `StaleEpoch`;
    /// aqui o jogador ja esta listado e `PlayerRef::send_payload` alcanca ele.
    fn player_logged_in(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedInEvent<'_>,
    ) {
        keys::ensure(&*host);
        if definitions::registry::resolve_pending(host) {
            if let Some(player) = host.player(event.player) {
                definitions::sync::send_to_player(host, player);
            }
        }
    }

    /// Servidor: o pacote do chunk chegou ao jogador (`ChunkWatchEvent.Sent`).
    /// O cliente do Horizon nao recebe os slots do inventario do BE, entao o
    /// fallback do Java `worldItemStack -> owner.inventory` nao existe aqui:
    /// reenvia o estado de world items de cada controlador do chunk para o
    /// jogador que passou a rastrear o chunk (join/relogin, troca de dimensao,
    /// reload do chunk). Sem isso o payload inicial enviado no tick do servidor
    /// se perde quando o chunk ainda nao tem nenhum watcher.
    fn chunk_sent(&self, host: &mut dyn ServerHost, event: &mut mod_api::ChunkSentEvent) {
        let Some(dimension) = event.player.dimension(&*host) else {
            return;
        };
        let dimension = dimension.to_string();
        let chunk = event.chunk;
        let level = chunk.level();
        let [cx, cz] = chunk.pos();
        let Some((min_y, height)) = level.height(&*host) else {
            return;
        };
        let min = [cx * 16, min_y, cz * 16];
        let max = [cx * 16 + 16, min_y + height, cz * 16 + 16];
        let controller_id = format!("{}:{}", content::MOD_ID, content::CONTROLLER_ENTITY);
        let Some(entities) = level.block_entities(&*host, min, max) else {
            return;
        };
        for entity in entities {
            if entity.id != controller_id {
                continue;
            }
            network::send_world_item_state_to_player(
                host,
                event.player,
                &dimension,
                level,
                entity.pos,
            );
        }
    }

    /// Cliente: avanca a aplicacao incremental das definicoes sincronizadas e
    /// envia o `SetSlotLockPayload` agendado pelo clique no pin.
    fn client_tick_post(&self, host: &mut dyn ClientHost, _event: &mut mod_api::ClientTickPostEvent) {
        definitions::sync::tick_client(host);
        network::flush_pending(host);
        motion_render::client_advance_animations(host);
        // [DESATIVADO] O painel nativo de receitas/estruturas aparecia como
        // aba extra no JEI do Horizon (por baixo do JEI padrao). Preservado
        // para quando o Horizon expuser o JEI de verdade:
        // jei::client_tick(host);
    }

    /// No servidor: drena devolucoes de entidades de motion pedidas por
    /// hooks sem `ServerHost` (`neighbor_changed_v2`, `pre_remove_side_effects`)
    /// e ainda pendentes (9.46).
    fn server_tick(
        &self,
        host: &mut dyn ServerHost,
        _event: &mut mod_api::ServerTickEvent<'_>,
    ) {
        let _ = motion_entity::drain_stashed_motion_returns(host);
    }

    /// Fim do tick de nivel: no lado servidor, mesmo dreno de devolucoes de
    /// motion adiadas (9.46).
    fn level_tick_post(&self, host: HostSide, _event: &mut mod_api::LevelTickPostEvent) {
        if let HostSide::Server(host) = host {
            let _ = motion_entity::drain_stashed_motion_returns(host);
        }
    }

    /// Remocao de entidade (`Killed`/`Discarded`): `MultiblockMotionEntity
    /// .remove` restaura as partes e tira a motion do controller (9.44). O
    /// evento do Horizon nao traz UUID; o handler resolve via anexo de runtime
    /// gravado no spawn/tick, pelo `host.entity` ou pelo controller.
    fn entity_leave_level(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::EntityLeaveLevelEvent<'_>,
    ) {
        let _ = motion_entity::handle_entity_leave_level(
            host,
            event.entity,
            event.kind,
            event.reason,
        );
    }

    /// Overlay da tela do controlador: ghosts de slots travados vazios, pins
    /// (`extractSlotLockOverlays`) e tooltip do pin sob o mouse.
    fn screen_render_foreground(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenRenderForegroundEvent<'_>,
    ) {
        controller::screen_render_foreground(host, event);
    }

    /// `MultiblockScreen.mouseClicked`: clique esquerdo no pin de um slot
    /// `INPUT` envia `SetSlotLockPayload` e consome o clique.
    fn screen_mouse_button_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        controller::screen_mouse_pressed(host, event)
    }

    fn screen_mouse_button_released_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
    ) -> Flow {
        controller::screen_mouse_released(host, event)
    }

    /// `MultiblockScreen.mouseScrolled`: rola as paginas dos elementos
    /// `ENTITY`/`RESOURCE_LIST` sob o mouse.
    fn screen_mouse_scrolled_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseScrolledPreEvent<'_>,
    ) -> Flow {
        controller::screen_mouse_scrolled(host, event)
    }

    /// `InfinityNexusMultiblockClient.onMouseDragged` (prioridade HIGHEST):
    /// botao esquerdo sobre um preview em hover (`MultiblockPreview.hoveredOn`)
    /// chama `drag(dragX)` e cancela o arrasto da tela.
    fn screen_mouse_dragged_pre(
        &self,
        _host: &dyn ClientHost,
        event: &mut ScreenMouseDraggedPreEvent<'_>,
    ) -> Flow {
        if preview::on_screen_mouse_dragged(
            event.screen,
            event.button,
            event.delta,
            event.cancelled,
        ) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    /// Com o tooltip do pin desenhado no foreground, cancela o tooltip de
    /// item do engine sob o cursor.
    fn render_tooltip_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut RenderTooltipPreEvent<'_>,
    ) -> Flow {
        controller::render_tooltip_pre(host, event)
    }

    /// Receitas do servidor chegaram no cliente (NeoForge:
    /// `RecipesReceivedEvent`): descarta o indice em cache para reler as
    /// receitas nativas do servidor; lista vazia = o servidor parou de
    /// envia-las e a janela voltou para as proprias receitas. Como no Java
    /// (`notifyJei`), avisa o cache do painel/JEI em qualquer lista.
    fn recipes_received(&self, _host: &mut dyn ClientHost, event: &mut RecipesReceivedEvent<'_>) {
        if recipes::recipes_received_invalidates(event.recipe_types) {
            recipes::clear_cache();
        }
        jei::on_recipes_received();
    }

    /// Eventos do painel nativo de receitas do cliente (`panel_items`/
    /// `panel_recipes`): clique em itens/tabs/acoes e voltar.
    ///
    /// [DESATIVADO] O painel nativo virava uma aba extra no JEI do Horizon
    /// (por baixo do JEI padrao). Preservado para quando o Horizon expuser o
    /// JEI de verdade:
    /// `jei::panel_event(host, event_);`
    fn panel_event(
        &self,
        _host: &mut dyn ClientHost,
        _event_: &mut mod_api::PanelEventEvent<'_>,
    ) {
        // [DESATIVADO] jei::panel_event(host, event_);
    }

    /// Cliente saindo do mundo (`ClientPlayerNetworkEvent.LoggingOut` do Java):
    /// limpa o cache membro -> controlador e a configuracao local dos BEs.
    fn client_player_logging_out(
        &self,
        _host: &mut dyn ClientHost,
        _event: &mut ClientPlayerLoggingOutEvent,
    ) {
        client_cache::clear();
        state::clear_client();
        menu::clear_client_layout();
        menu::set_client_opening_layout(None);
        menu::set_server_opening_layout(None);
        menu::clear_client_slot_locks();
        menu::clear_client_fluids();
        menu::clear_client_storages();
        screen::reset_entity_view_caches();
        network::clear_pending();
        recipes::clear_cache();
        client_model::on_client_logging_out();
        preview_render::clear_caches();
        motion_render::clear_caches();
        highlights::clear_blocked();
        highlights::clear_boosters();
        jei::clear_client();
    }

    /// Cliente: ataque sem tela aberta (`InputEvent.InteractionKeyMappingTriggered`
    /// -> `MultiblockPreviewRenderer.onAttack`): fixa/solta o pin do preview.
    fn interaction_key_mapping_triggered(
        &self,
        host: &mut dyn ClientHost,
        event: &mut mod_api::InteractionKeyMappingTriggeredEvent,
    ) -> Flow {
        if event.key == mod_api::InteractionKey::Attack && host.current_screen().is_none() {
            preview_render::on_attack_key(host);
        }
        Flow::Continue
    }

    /// Cliente: `SubmitCustomGeometryEvent` do NeoForge
    /// (`ClientMultiblockEvents.onSubmitCustomGeometry`): preview primeiro,
    /// depois destaques de bloqueados e boosters, na ordem exata do Java.
    /// O movimento (9.62) continua no fallback `render_level_stage` enquanto o
    /// motor nao despachar `render_non_living_pre`.
    fn submit_custom_geometry(
        &self,
        host: &dyn ClientHost,
        event: &mut SubmitCustomGeometryEvent<'_>,
    ) {
        let view = event.view;
        let draw = &mut *event.draw;
        preview_render::submit_custom_geometry(host, view, &mut *draw);
        highlights::submit_custom_geometry(host, draw);
    }

    /// Cliente: fallback das entidades `multiblock_motion` no estagio
    /// `AfterLevel` (9.57/9.61). O hook ativo 9.62 e' `render_non_living_pre`;
    /// quando ele desenha, o fallback nao duplica (`PRE_PATH_USED`).
    fn render_level_stage(
        &self,
        host: &dyn ClientHost,
        event: &mut mod_api::RenderLevelStageEvent<'_>,
    ) {
        motion_render::render_motion_fallback(host, event);
    }

    /// Clique direito num bloco (`PlayerInteractEvent.RightClickBlock`): so mao
    /// principal, sem shift e em bloco que nao seja o proprio controlador. Se o
    /// bloco clicado pertence a um multiblock formado (cache do cliente, saved
    /// data do servidor), cancela o uso normal; no servidor abre o menu do
    /// controlador.
    fn right_click_block(
        &self,
        host: HostSide<'_>,
        event: &mut RightClickBlockEvent<'_>,
    ) -> Flow {
        let click = event.click;
        let dimension = click.dimension.key().id();
        match host {
            HostSide::Client(host) => {
                if click.hand != Hand::Main {
                    return Flow::Continue;
                }
                let host_ref: &dyn Host = &*host;
                let secondary = host
                    .local_player()
                    .and_then(|player| player.is_secondary_use_active(host_ref))
                    .unwrap_or(false);
                if secondary {
                    return Flow::Continue;
                }
                let Some(level) = host.level(dimension) else {
                    return Flow::Continue;
                };
                if clicked_is_controller(host_ref, level, click.pos) {
                    if controller_formed_at(host_ref, level, click.pos) {
                        let layout = menu::layout_for_position(host_ref, click.pos);
                        menu::set_client_opening_layout(Some(layout));
                    }
                    return Flow::Continue;
                }
                let Some(controller_pos) = client_cache::get_controller(dimension, click.pos) else {
                    return Flow::Continue;
                };
                if !controller_formed_at(host_ref, level, controller_pos) {
                    return Flow::Continue;
                }
                let layout = menu::layout_for_position(host_ref, controller_pos);
                menu::set_client_opening_layout(Some(layout));
                *event.cancellation_result = InteractionResult::Success;
                Flow::Cancel
            }
            HostSide::Server(host) => {
                let secondary = {
                    let host_ref: &dyn Host = &*host;
                    host.player(click.player)
                        .and_then(|player| player.is_secondary_use_active(host_ref))
                        .unwrap_or(false)
                };
                if secondary {
                    return Flow::Continue;
                }
                let flow = server_block_click(host, dimension, &click);
                if flow == Flow::Cancel {
                    *event.cancellation_result = InteractionResult::Success;
                }
                flow
            }
        }
    }

    /// Quebra de bloco (NeoForge: `BreakBlockEvent` em prioridade LOWEST): se
    /// o bloco quebrado e' membro de um multiblock, invalida o controlador
    /// (quando o BE dele ainda existe) ou remove o registro dos membros no
    /// saved data (controlador ja ausente).
    fn break_block(&self, host: &mut dyn ServerHost, event: &mut BreakBlockEvent<'_>) -> Flow {
        if event.cancelled || !saved_data::is_loaded() {
            return Flow::Continue;
        }
        let dimension = host.dimension().to_string();
        let Some(controller_pos) = saved_data::get_controller_dim(&dimension, event.pos) else {
            return Flow::Continue;
        };
        let Some(level) = host.level(&dimension) else {
            return Flow::Continue;
        };
        if host
            .block_entity_identity(level, controller_pos)
            .is_some()
        {
            structure::invalidate_structure_server(host, level, controller_pos, &dimension);
        } else {
            saved_data::unregister_controller_dim(&dimension, controller_pos);
        }
        let _ = state::flush_all_stashed_invalidations(host);
        Flow::Continue
    }

    /// Drops do controlador (`MultiblockControllerBlock.getDrops`): o drop e'
    /// sempre o controlador. Se o BE quebrado tem `multiblock_definition`, a
    /// stack leva o componente de definicao (e `multiblock_resources` se o
    /// snapshot nao for vazio); sem definicao (ou sem BE), cai no controlador
    /// puro. A loot table do mod nao e' exportada para o pack de dados do jogo,
    /// entao o hook cobre tambem o caso sem definicao.
    fn block_drops(&self, level: &dyn LevelHost, event: &mut BlockDropsEvent<'_>) -> Flow {
        if level.state_block(event.state) != Some(content::CONTROLLER) {
            return Flow::Continue;
        }
        let Some(item) = keys::controller_key() else {
            return Flow::Continue;
        };
        let mut stack = ItemStack::of(item);
        let dimension = event.dimension.key().id().to_string();
        let pos = [event.pos.x, event.pos.y, event.pos.z];
        // `pre_remove_side_effects` roda antes deste hook no break do jogador
        // e zera o runtime; o snapshot de recursos do BE removido fica
        // guardado ate aqui. Sem stash (outros caminhos de remocao), le o
        // runtime ainda ativo.
        let stashed_resources = state::take_removed_resources(&dimension, pos);
        if let Some(entity) = event.block_entity {
            if let Some(data) = level.block_entity_data(entity) {
                if let Some(definition_id) = state::definition_id(&data) {
                    stack = components::with_definition(stack, definition_id);
                    let resources = if stashed_resources.is_empty() {
                        controller::resource_snapshot(&dimension, pos)
                    } else {
                        stashed_resources
                    };
                    if !resources.is_empty() {
                        components::set_resources(&mut stack, resources);
                    }
                }
            }
        }
        // Mantem posicao/velocidade/delay sorteados para o drop preparado,
        // quando houver; senao usa o centro do bloco.
        let drop = match event.drops.first() {
            Some(prepared) => ItemDrop::new(
                stack,
                prepared.position,
                prepared.velocity,
                prepared.pickup_delay,
            ),
            None => ItemDrop::new(
                stack,
                [
                    f64::from(event.pos.x) + 0.5,
                    f64::from(event.pos.y) + 0.5,
                    f64::from(event.pos.z) + 0.5,
                ],
                [0.0, 0.0, 0.0],
                10,
            ),
        };
        event.drops.clear();
        event.drops.push(drop);
        Flow::Continue
    }

    fn component_types(
        &self,
        _context: &RegistrationContext,
        event: &mut ComponentTypesEvent<'_>,
    ) {
        event
            .types
            .push(components::DEFINITION_COMPONENT_ID.to_string());
        event
            .types
            .push(components::RESOURCES_COMPONENT_ID.to_string());
    }

    fn blocks(&self, _context: &RegistrationContext, event: &mut BlocksEvent<'_>) {
        event.blocks.extend(content::blocks());
    }

    fn items(&self, _context: &RegistrationContext, event: &mut ItemsEvent<'_>) {
        event.items.extend(content::items());
    }

    /// Tipo de blockstate do controlador (`ControllerBlockStateModel.Unbaked`):
    /// o arquivo `blockstates/multiblock_controller.json` usa
    /// `neoforge:definition_type`; cada estado aponta para o modelo vazio
    /// (`controller_empty`) porque o modelo da definicao/visual e' desenhado
    /// pelo block entity (`block_entity_submit`).
    fn register_block_state_models(
        &self,
        _context: &RegistrationContext,
        event: &mut RegisterBlockStateModelsEvent<'_>,
    ) {
        event.definitions.push(client_model::MODEL_TYPE_ID.to_string());
    }

    fn instantiate_block_state_definition(
        &self,
        _context: &RegistrationContext,
        event: &mut InstantiateBlockStateDefinitionEvent<'_>,
    ) {
        if event.definition_type != client_model::MODEL_TYPE_ID {
            return;
        }
        match client_model::plan_blockstate_picks_empty(event.config, event.states) {
            Ok(picks) => event.models.extend(picks),
            Err(reason) => {
                log::warn!(
                    "Failed to parse multiblock controller blockstate for {}: {}",
                    event.block,
                    reason
                );
                event.models.push(BlockStateModelPick::Refuse { reason });
            }
        }
    }

    /// Modelos sem blockstate (`ModelEvent.RegisterStandalone`): padrao do
    /// controlador e das definicoes embarcadas, resolvidos em
    /// `model_baking_completed` para o `block_entity_submit`.
    fn standalone_models(
        &self,
        _context: &RegistrationContext,
        event: &mut StandaloneModelsEvent<'_>,
    ) {
        client_model::register_standalone_models(event);
    }

    /// Renderer especial do item do controlador (`ControllerSpecialRenderer`):
    /// modelo idle customizado da definicao (se resolvivel) ou o idle padrao.
    fn register_special_model_renderer(
        &self,
        _context: &RegistrationContext,
        event: &mut RegisterSpecialModelRendererEvent<'_>,
    ) {
        event.renderers.register(
            client_model::SPECIAL_RENDERER_ID.to_string(),
            Arc::new(client_model::ControllerSpecialRenderer),
        );
    }

    /// Renderer da entidade `multiblock_motion` (`MotionEntityRenderer`):
    /// desenha o snapshot animado a partir do render state preparado pelo
    /// modificador.
    fn register_entity_renderers(
        &self,
        _context: &RegistrationContext,
        event: &mut RegisterEntityRenderersEvent<'_>,
    ) {
        motion_render::register_renderers(event.renderers);
    }

    /// Modificador do render state da entidade de motion: le o anexo
    /// sincronizado e resolve os blocos do snapshot no host do cliente.
    fn register_entity_render_state_modifiers(
        &self,
        _context: &RegistrationContext,
        event: &mut RegisterEntityRenderStateModifiersEvent<'_>,
    ) {
        motion_render::register_modifiers(event.modifiers);
    }

    /// Fallback (9.57) do render da entity `multiblock_motion` via
    /// `render_non_living_pre`: le o anexo sincronizado e desenha o snapshot
    /// quando o render-state modifier nao foi aplicado a entity geral.
    fn render_non_living_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut mod_api::RenderNonLivingPreEvent<'_>,
    ) -> Flow {
        motion_render::render_non_living_pre(host, event)
    }

    /// Modelos do cliente prontos: aquece a resolucao dos modelos do
    /// controlador e invalida o cache do preview.
    fn model_baking_completed(
        &self,
        host: &mut dyn ClientHost,
        _event: &mut ModelBakingCompletedEvent,
    ) {
        client_model::on_model_baking_completed(host);
    }

    fn client_resources_reloaded(
        &self,
        host: &mut dyn ClientHost,
        _event: &mut ClientResourcesReloadedEvent,
    ) {
        client_model::on_client_resources_reloaded(host);
        motion_render::clear_caches();
        world_item_render::invalidate_caches();
    }

    /// `InfinityNexusMultiblockClient.onTextureAtlasStitched`: limpa o cache de
    /// modelos do controlador quando o atlas de blocos e' costurado.
    fn texture_atlas_stitched(
        &self,
        _host: &mut dyn ClientHost,
        event: &mut TextureAtlasStitchedEvent,
    ) {
        client_model::on_texture_atlas_stitched(event.atlas);
        if client_model::atlas_clears_model_cache(event.atlas) {
            world_item_render::invalidate_caches();
        }
    }

    /// Texturas de GUI do mod (`gui_base`, `jei_base`): entram no atlas da GUI
    /// no load/reload e sao desenhadas com `DrawContext::sprite`.
    fn register_runtime_sprites(
        &self,
        _context: &RegistrationContext,
        event: &mut RegisterRuntimeSpritesEvent<'_>,
    ) {
        event.sprites.extend(menu::gui_sprites());
    }

    fn register_configs(&self, _host: HostSide, event: &mut RegisterConfigsEvent<'_>) {
        event.configs.push(config::config());
    }

    /// Fallback Jade (9.53): registra a HUD layer nativa que mostra o tooltip
    /// de status do controlador sob o crosshair.
    fn register_gui_layers(
        &self,
        _context: &RegistrationContext,
        event: &mut RegisterGuiLayersEvent<'_>,
    ) {
        jade::register_layers(event);
    }

    /// Hook de desenho da HUD layer do Jade (9.53).
    fn gui_layer_draw(&self, host: &dyn ClientHost, event: &mut GuiLayerDrawEvent<'_>) {
        jade::on_gui_layer_draw(host, event);
    }

    fn config_loading(&self, _host: HostSide, event: &mut ConfigLoadingEvent<'_>) {
        if event.config.mod_id == content::MOD_ID {
            config::load(&event.config.text);
        }
    }

    fn config_reloading(&self, _host: HostSide, event: &mut ConfigReloadingEvent<'_>) {
        if event.config.mod_id == content::MOD_ID {
            config::load(&event.config.text);
        }
    }

    /// Tela do controlador abrindo/reiniciando no cliente: le a definicao do BE
    /// na posicao real (`screen_pos`) e guarda o layout para a predicao de
    /// slots do cliente (`menu_slot_rules`), cujo contexto usa a chave
    /// sentinela do BE copiado.
    fn screen_init_post(
        &self,
        host: &dyn ClientHost,
        event: &mut mod_api::ScreenInitPostEvent<'_>,
    ) {
        if event.screen.menu != Some(MENU_ID) {
            return;
        }
        // Nova abertura/redimensionamento: como uma `MultiblockScreen` nova no
        // Java, previews e paginas comecam vazias.
        screen::reset_entity_view_caches();
        let Some(pos) = host.screen_pos() else {
            return;
        };
        let definition = menu::definition_at(host, Some(pos));
        // Layout enviado pelo servidor no `menu_extra_data` (paridade com o
        // `writeClientSideData` do Java); sem bytes/invalido cai no layout da
        // definicao lida do NBT sincronizado do BE.
        let extra = host.screen_extra_data();
        menu::set_client_server_layout(menu::layout_from_extra_data(host, extra.as_deref()));
        menu::set_client_layout(menu::client_layout_for(definition.as_deref()));
        menu::set_client_slot_locks(menu::slot_locks_at(host, pos));
        menu::set_client_fluids(menu::client_fluid_state_at(
            host,
            pos,
            definition.as_deref(),
        ));
        menu::set_client_storages(menu::client_storage_state_at(
            host,
            pos,
            definition.as_deref(),
        ));
    }

    /// Tela fechando (`InfinityNexusMultiblockClient.onScreenClosing`): limpa o
    /// preview em hover daquela tela em qualquer tela. Na tela do controlador,
    /// descarta tambem o layout, os locks, os fluidos e os storages de
    /// energia/recurso guardados.
    fn screen_closing(
        &self,
        _host: &dyn ClientHost,
        event: &mut mod_api::ScreenClosingEvent<'_>,
    ) {
        preview::on_screen_closing(event.screen);
        if event.screen.menu == Some(MENU_ID) {
            menu::clear_client_layout();
            menu::set_client_opening_layout(None);
            menu::clear_client_slot_locks();
            menu::clear_client_fluids();
            menu::clear_client_storages();
            screen::reset_entity_view_caches();
        }
    }
}

/// `InfinityNexusMultiblock.onRightClickBlock` (prioridade HIGHEST):
/// - so servidor, mao secundaria (`isSecondaryUseActive`) ja filtrada;
/// - item na mao nao vazio e com `Fluid.ITEM` (`ITEM_FLUIDS`);
/// - membro registrado no saved data com BE controlador formado;
/// - porta de fluido permitida (`allowsCapability(pos, FLUID)`): se nao e
///   porta e a definicao declara portas de fluido, cancela com SUCCESS sem
///   abrir menu; se a definicao nao declara, passa;
/// - sem handler manual (sem storage de fluido): cancela com SUCCESS;
/// - `moveFluid`: tanque -> item (pickup) primeiro, senao item -> tanque,
///   numa transacao; som/jogo-evento tocados depois da transacao no centro do
///   bloco clicado;
/// - sempre cancela com SUCCESS depois do handler manual, mesmo sem mover.
/// Corpo do clique direito no servidor depois da checagem de `secondaryUse`
/// (`Player.isSecondaryUseActive`), que o `FakeHost` dos testes nao responde.
fn server_block_click(
    host: &mut dyn ServerHost,
    dimension: &str,
    click: &mod_api::BlockClick<'_>,
) -> Flow {
    let Some(level) = host.level(dimension) else {
        return Flow::Continue;
    };
    // `InfinityNexusMultiblock.onRightClickBlock` (prioridade HIGHEST,
    // servidor): clique com item de fluido (balde/garrafa) em membro/porta do
    // controlador, nas DUAS maos, antes da abertura do menu.
    if fluid_item_click(host, level, dimension, click) {
        return Flow::Cancel;
    }
    if click.hand != Hand::Main {
        return Flow::Continue;
    }
    let host_ref: &dyn Host = &*host;
    if clicked_is_controller(host_ref, level, click.pos) {
        return Flow::Continue;
    }
    // `MultiblockSavedData.getIfPresent`: nao carrega o indice se ainda nao
    // foi carregado neste mundo.
    if !saved_data::is_loaded() {
        return Flow::Continue;
    }
    let Some(controller_pos) = saved_data::get_controller_dim(dimension, click.pos) else {
        return Flow::Continue;
    };
    let Some(entity) = host.block_entity(level, controller_pos) else {
        return Flow::Continue;
    };
    if !controller_formed_at(host_ref, level, controller_pos) {
        return Flow::Continue;
    }
    let Some(player) = host.player(click.player) else {
        return Flow::Continue;
    };
    let layout = controller::opening_menu_layout(&mut *host, dimension, controller_pos)
        .unwrap_or_else(|| menu::layout_for(None));
    menu::set_server_opening_layout(Some(layout));
    let opened = player.open_menu(host, entity);
    menu::set_server_opening_layout(None);
    if matches!(opened, Ok(true)) {
        network::record_menu_session(&*host, player, controller_pos);
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

fn fluid_item_click(
    host: &mut dyn ServerHost,
    level: mod_api::LevelRef,
    dimension: &str,
    click: &mod_api::BlockClick<'_>,
) -> bool {
    if !click.stack.is_some_and(|stack| stack.count() > 0) {
        return false;
    }
    if !capability_providers::holds_fluid_item(host, click.player, click.hand) {
        return false;
    }
    if !saved_data::is_loaded() {
        return false;
    }
    let Some(controller_pos) = saved_data::get_controller_dim(dimension, click.pos) else {
        return false;
    };
    if host.block_entity(level, controller_pos).is_none() {
        return false;
    }
    let Some(data) = controller::data_at(host, level, controller_pos) else {
        return false;
    };
    if !state::formed(&data) {
        return false;
    }
    let definition = state::definition(&data);
    let runtime = state::load(dimension, controller_pos);
    let fluid_port = runtime.capabilities.allows(
        definition.as_deref(),
        true,
        controller_pos,
        click.pos,
        capability_controller::CapabilityType::Fluid,
    );
    if !fluid_port {
        if definition
            .as_ref()
            .is_some_and(|definition| capability_providers::fluid_port_defined(definition))
        {
            return true;
        }
        return false;
    }
    let Some(handler) =
        capability_providers::manual_fluid_handler(dimension, controller_pos, click.pos)
    else {
        return true;
    };
    let moved = host.transaction(|host, tx| {
        capability_providers::move_fluid_manual(host, tx, click.player, click.hand, &handler)
    });
    if let Ok(Some((fluid, pickup))) = moved {
        if let Some(player) = host.player(click.player) {
            fluid_util::trigger_sound_and_game_event(
                host,
                &fluid,
                level,
                [
                    f64::from(click.pos[0]) + 0.5,
                    f64::from(click.pos[1]) + 0.5,
                    f64::from(click.pos[2]) + 0.5,
                ],
                Some(player),
                pickup,
            );
        }
    }
    true
}

/// Se o bloco do estado e' o controlador do mod.
fn clicked_is_controller(host: &dyn Host, level: mod_api::LevelRef, pos: [i32; 3]) -> bool {
    let Some(state) = level.block_state(host, pos) else {
        return false;
    };
    host.block_states()
        .name(state.block())
        .map(|name| name == content::CONTROLLER)
        .unwrap_or(false)
}

/// `MultiblockControllerBlockEntity.isFormed()` lido do NBT do BE.
fn controller_formed_at(host: &dyn Host, level: mod_api::LevelRef, pos: [i32; 3]) -> bool {
    controller::data_at(host, level, pos)
        .map(|nbt| state::formed(&nbt))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;

    use mod_api::prelude::{
        BlockEntitiesHost, BlockStatesHost, EntitiesHost, ItemsHost, PlayersHost,
    };
    use mod_api::serde_json::Value;
    use mod_api::testing::FakeHost;
    use mod_api::{
        BlockEntityRef, BlockEntityTypeKey, BlockHit, Compound, EntityRef, Identifier, LevelDimension,
        LevelRef, LogicalSide, PlayerRef, Tag,
    };

    use crate::definitions::registry;
    use crate::definitions::types::{
        CapabilityPorts, EnergyCapability, FluidFilter, FluidTank, MultiblockDefinition,
        MultiblockModel, MultiblockPattern, MultiblockShape, MultiblockSounds, MultiblockTextures,
        MultiblockType, PortSelector,
    };
    use crate::state::REGISTRY_TEST_LOCK;
    use crate::test_support::{resolve_test_blocks, with_registered_parts, TestHost};

    const HOOK_PLAYER: u128 = 77;
    const HOOK_ENTITY: i32 = 770;
    const HOOK_DIMENSION: &str = "minecraft:overworld";
    const HOOK_CONTROLLER: [i32; 3] = [162, 150, 32];
    const HOOK_PORT: [i32; 3] = [162, 150, 33];
    const HOOK_OTHER: [i32; 3] = [162, 150, 34];

    /// Envolve um `FakeHost` para registrar `level.invalidate_capabilities`,
    /// que o backend mutavel de levels do `FakeHost` nao implementa.
    struct HookHost {
        inner: FakeHost,
        invalidated: Vec<[i32; 3]>,
        files: saved_data::test_files::MemoryFiles,
    }

    impl HookHost {
        fn new(inner: FakeHost) -> Self {
            Self {
                inner,
                invalidated: Vec::new(),
                files: saved_data::test_files::MemoryFiles::new(),
            }
        }
    }

    impl mod_api::Host for HookHost {
        fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
            use mod_api::__private::game::BackendRefOf;
            Some(mod_api::BackendRef::of(self))
        }
    }

    mod_api::impl_host_areas!(
        HookHost,
        except(block_entities, block_states, config, entities, items, players, recipes)
    );

    impl mod_api::prelude::BlockEntitiesHost for HookHost {
        fn block_entity(
            &self,
            level: LevelRef,
            pos: [i32; 3],
        ) -> Option<BlockEntityRef> {
            mod_api::prelude::BlockEntitiesHost::block_entity(&self.inner, level, pos)
        }

        fn block_entity_identity(
            &self,
            level: LevelRef,
            pos: [i32; 3],
        ) -> Option<BlockEntityRef> {
            mod_api::prelude::BlockEntitiesHost::block_entity(&self.inner, level, pos)
        }
    }

    impl mod_api::prelude::BlockStatesHost for HookHost {
        fn fluid_key(&self, id: &str) -> Option<mod_api::FluidKey> {
            mod_api::prelude::BlockStatesHost::fluid_key(&self.inner, id)
        }

        fn block_state_id(&self, name: &str) -> Option<mod_api::BlockState> {
            let blocks = crate::test_support::installed_blocks()?;
            let (block_name, properties) = match name.split_once('[') {
                Some((block, rest)) => (block, Some(rest.strip_suffix(']')?)),
                None => (name, None),
            };
            let block = mod_api::__private::block_key(block_name)?;
            let mut constraints = Vec::new();
            if let Some(properties) = properties {
                for pair in properties.split(',') {
                    if pair.is_empty() {
                        continue;
                    }
                    let (key, value) = pair.split_once('=')?;
                    constraints.push(mod_api::StateConstraint::new(key, value));
                }
            }
            mod_api::BlockState::of(blocks, block, &constraints).ok()
        }

        fn block_state_string(&self, state: mod_api::BlockState) -> Option<String> {
            let blocks = crate::test_support::installed_blocks()?;
            let name = blocks.name(state.block()).ok()?;
            let mut out = name.to_string();
            let mut properties = Vec::new();
            blocks
                .visit_properties((&state).into(), &mut |key, value| {
                    properties.push((key.to_string(), value.to_string()));
                })
                .ok()?;
            if !properties.is_empty() {
                out.push('[');
                for (index, (key, value)) in properties.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(key);
                    out.push('=');
                    out.push_str(value);
                }
                out.push(']');
            }
            Some(out)
        }

        fn block_state_default(&self, block: mod_api::BlockKey) -> Option<mod_api::BlockState> {
            let blocks = crate::test_support::installed_blocks()?;
            blocks.of(block, &[]).ok().map(Into::into)
        }
    }

    impl mod_api::prelude::ConfigHost for HookHost {
        fn dimension(&self) -> &'static str {
            HOOK_DIMENSION
        }
    }

    impl mod_api::prelude::RecipesHost for HookHost {
        fn recipes_of_type(&self, _kind: &str) -> std::sync::Arc<[mod_api::Recipe]> {
            std::sync::Arc::from([])
        }
        fn recipe_types(&self) -> std::sync::Arc<[String]> {
            std::sync::Arc::from([])
        }
    }

    impl mod_api::prelude::EntitiesHost for HookHost {
        fn level(&self, dimension: &str) -> Option<LevelRef> {
            mod_api::prelude::EntitiesHost::level(&self.inner, dimension)
        }
        fn entity(&self, id: u32) -> Option<EntityRef> {
            mod_api::prelude::EntitiesHost::entity(&self.inner, id)
        }
    }

    impl mod_api::prelude::ItemsHost for HookHost {
        fn item_key(&self, id: &Identifier) -> Option<mod_api::ItemKey> {
            mod_api::prelude::ItemsHost::item_key(&self.inner, id)
        }
        fn item_default_component(
            &self,
            item: mod_api::ItemKey,
            component: &str,
        ) -> Option<Tag> {
            mod_api::prelude::ItemsHost::item_default_component(&self.inner, item, component)
        }
        fn max_stack_size(&self, item: mod_api::ItemKey) -> Option<u32> {
            mod_api::prelude::ItemsHost::max_stack_size(&self.inner, item)
        }
        fn max_damage(&self, item: mod_api::ItemKey) -> Option<u32> {
            mod_api::prelude::ItemsHost::max_damage(&self.inner, item)
        }
    }

    impl mod_api::prelude::PlayersHost for HookHost {
        fn player(&self, uuid: u128) -> Option<PlayerRef> {
            mod_api::prelude::PlayersHost::player(&self.inner, uuid)
        }
    }

    impl mod_api::ServerHost for HookHost {
        fn backend_mut(&mut self) -> Option<mod_api::BackendMutRef<'_>> {
            use mod_api::__private::game::BackendMutRefOf;
            Some(mod_api::BackendMutRef::of(self))
        }
    }

    mod_api::impl_server_host_areas!(HookHost, except(config, block_states));

    impl mod_api::prelude::BlockStatesServerHost for HookHost {
        fn set_block_property(&mut self, _pos: [i32; 3], _key: &str, _value: &str) -> bool {
            false
        }

        fn set_block_property_with(
            &mut self,
            _pos: [i32; 3],
            _key: &str,
            _value: &str,
            _flags: i32,
        ) -> bool {
            false
        }
    }

    impl mod_api::prelude::ConfigServerHost for HookHost {
        fn world_data_files(&self) -> &dyn mod_api::ConfigFiles {
            &self.files
        }
    }

    impl mod_api::Backend for HookHost {}
    mod_api::impl_backend_areas!(
        HookHost,
        except(block_entities, block_states, levels, players)
    );

    impl mod_api::prelude::BlockStatesBackend for HookHost {
        fn block_metadata_name(
            &self,
            block: mod_api::BlockKey,
        ) -> Result<&str, mod_api::BlockStateError> {
            let blocks = crate::test_support::installed_blocks()
                .ok_or(mod_api::BlockStateError::Unavailable)?;
            blocks.name(block)
        }

        fn block_metadata_property(
            &self,
            state: mod_api::BlockStateRecord,
            name: &str,
        ) -> Result<Option<&str>, mod_api::BlockStateError> {
            let blocks = crate::test_support::installed_blocks()
                .ok_or(mod_api::BlockStateError::Unavailable)?;
            blocks.property(state, name)
        }

        fn block_metadata_visit_properties(
            &self,
            state: mod_api::BlockStateRecord,
            visit: &mut dyn FnMut(&str, &str),
        ) -> Result<(), mod_api::BlockStateError> {
            let blocks = crate::test_support::installed_blocks()
                .ok_or(mod_api::BlockStateError::Unavailable)?;
            blocks.visit_properties(state, visit)
        }

        fn block_metadata_with(
            &self,
            state: mod_api::BlockStateRecord,
            name: &str,
            value: &str,
        ) -> Result<mod_api::BlockStateRecord, mod_api::BlockStateError> {
            let blocks = crate::test_support::installed_blocks()
                .ok_or(mod_api::BlockStateError::Unavailable)?;
            blocks.with(state, name, value)
        }

        fn block_metadata_of(
            &self,
            block: mod_api::BlockKey,
            properties: &[mod_api::StateConstraint],
        ) -> Result<mod_api::BlockStateRecord, mod_api::BlockStateError> {
            let blocks = crate::test_support::installed_blocks()
                .ok_or(mod_api::BlockStateError::Unavailable)?;
            blocks.of(block, properties)
        }

        fn block_state_replaceable(&self, _state: mod_api::BlockState) -> Option<bool> {
            Some(false)
        }

        fn block_state_is_air(&self, state: mod_api::BlockState) -> Option<bool> {
            let blocks = crate::test_support::installed_blocks()?;
            Some(blocks.name(state.block()).ok()? == "minecraft:air")
        }

        fn block_state_rotated(
            &self,
            state: mod_api::BlockState,
            _pos: [i32; 3],
            _rotation: mod_api::StructureRotation,
        ) -> Option<mod_api::BlockState> {
            Some(state)
        }
    }

    impl mod_api::prelude::LevelsClientBackend for HookHost {}
    impl mod_api::prelude::PlayersClientBackend for HookHost {}

    impl mod_api::prelude::BlockEntitiesBackend for HookHost {
        fn block_entity_kind(
            &self,
            entity: BlockEntityRef,
        ) -> Option<BlockEntityTypeKey> {
            mod_api::prelude::BlockEntitiesBackend::block_entity_kind(&self.inner, entity)
        }
        fn block_entity_data(&self, entity: BlockEntityRef) -> Option<Compound> {
            mod_api::prelude::BlockEntitiesBackend::block_entity_data(&self.inner, entity)
        }
    }

    impl mod_api::prelude::LevelsBackend for HookHost {
        fn level_in_place(&self, level: LevelRef) -> bool {
            mod_api::prelude::LevelsBackend::level_in_place(&self.inner, level)
        }
        fn level_block(
            &self,
            level: LevelRef,
            pos: [i32; 3],
        ) -> Option<mod_api::BlockKey> {
            mod_api::prelude::LevelsBackend::level_block(&self.inner, level, pos)
        }
        fn level_block_state(
            &self,
            level: LevelRef,
            pos: [i32; 3],
        ) -> Option<mod_api::BlockState> {
            mod_api::prelude::LevelsBackend::level_block_state(&self.inner, level, pos)
        }
    }

    impl mod_api::prelude::PlayersBackend for HookHost {
        fn player_selected_slot(&self, player: PlayerRef) -> Option<usize> {
            mod_api::prelude::PlayersBackend::player_selected_slot(&self.inner, player)
        }
        fn player_name(&self, player: PlayerRef) -> Option<String> {
            mod_api::prelude::PlayersBackend::player_name(&self.inner, player)
        }
        fn player_level(&self, player: PlayerRef) -> Option<LevelRef> {
            mod_api::prelude::PlayersBackend::player_level(&self.inner, player)
        }
        fn player_dimension(&self, player: PlayerRef) -> Option<Identifier> {
            mod_api::prelude::PlayersBackend::player_dimension(&self.inner, player)
        }
        fn player_has_infinite_materials(&self, player: PlayerRef) -> Option<bool> {
            mod_api::prelude::PlayersBackend::player_has_infinite_materials(&self.inner, player)
        }
        fn player_is_creative(&self, player: PlayerRef) -> Option<bool> {
            mod_api::prelude::PlayersBackend::player_is_creative(&self.inner, player)
        }
        fn player_inventory(&self, player: PlayerRef) -> Option<Vec<ItemStack>> {
            mod_api::prelude::PlayersBackend::player_inventory(&self.inner, player)
        }
    }

    impl mod_api::BackendMut for HookHost {}
    mod_api::impl_backend_mut_areas!(HookHost, except(block_entities, levels));

    impl mod_api::prelude::BlockEntitiesBackendMut for HookHost {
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

    impl mod_api::prelude::LevelsBackendMut for HookHost {
        fn level_invalidate_capabilities(
            &mut self,
            _level: LevelRef,
            pos: [i32; 3],
        ) -> bool {
            self.invalidated.push(pos);
            true
        }

        fn level_send_block_updated(&mut self, _level: LevelRef, _pos: [i32; 3]) -> bool {
            true
        }
    }

    fn install_hook_controller_block() -> mod_api::BlockState {
        use horizon_mod_runtime::block_definitions::BlockDefinition;
        let mut input = mod_api::__private::parts_installation::InstalledInput::default();
        input
            .registry_keys
            .blocks
            .request("infinity_nexus_multiblock", content::CONTROLLER)
            .expect("request hook controller");
        mod_api::__private::parts_installation::install(input);
        let definition = |_: &str| {
            BlockDefinition::new(&[&Default::default()], 0)
                .map_err(|error| format!("{error:?}"))
        };
        mod_api::__private::resolve_block_keys([content::CONTROLLER], definition)
            .expect("resolve hook controller");
        let block = mod_api::__private::block_key(content::CONTROLLER)
            .expect("controller key");
        mod_api::BlockStateRecord::new(block, 0).into()
    }

    fn hook_host() -> FakeHost {
        let mut host = FakeHost::new();
        host.registries
            .resolve_items(
                [
                    "minecraft:bucket",
                    "minecraft:water_bucket",
                    "minecraft:lava_bucket",
                    "minecraft:diamond",
                ]
                .iter()
                .map(|id| Identifier::parse(id).expect("valid item id")),
            )
            .expect("resolve fake items");
        host.registries
            .resolve_fluids(["minecraft:empty", "minecraft:water", "minecraft:lava"])
            .expect("resolve fake fluids");
        host.registries
            .fluid_sounds(
                "minecraft:water",
                "minecraft:item.bucket.fill",
                "minecraft:item.bucket.empty",
            )
            .fluid_sounds(
                "minecraft:lava",
                "minecraft:item.bucket.fill_lava",
                "minecraft:item.bucket.empty_lava",
            );
        host.join(HOOK_PLAYER, HOOK_ENTITY as u32);
        host
    }

    fn hook_stack(host: &FakeHost, id: &str, count: u32) -> ItemStack {
        let key = host
            .item_key(&Identifier::parse(id).expect("valid item id"))
            .expect("resolved fake item");
        ItemStack::new(key, count).expect("nonzero item stack")
    }

    fn hook_fluid_resource(host: &FakeHost, id: &str) -> mod_api::FluidResource {
        let key = host.fluid_key(id).expect("resolved fake fluid");
        mod_api::FluidResource::of(&mod_api::FluidStack::new(key, 1))
    }

    fn hook_definition(id: &str, fluid_port_defined: bool) -> MultiblockDefinition {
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
            fluid_tanks: vec![FluidTank {
                id: "test_tank".to_string(),
                capacity: 10000,
                max_receive: 1000,
                max_extract: 1000,
                filter: Some(FluidFilter::Fluid {
                    id: "minecraft:lava".to_string(),
                    key: None,
                }),
                port: None,
            }],
            gui: None,
            sounds: MultiblockSounds::default(),
            textures: MultiblockTextures::default(),
            model: MultiblockModel::default(),
            shape: MultiblockShape::default(),
            capability_ports: CapabilityPorts {
                fluid: fluid_port_defined.then(|| vec![PortSelector::Symbol('P')]),
                ..CapabilityPorts::default()
            },
            resource_configs: BTreeMap::new(),
            resource_tanks: BTreeMap::new(),
            recipe: None,
        }
    }

    fn with_hook_definitions<R>(
        definitions: Vec<MultiblockDefinition>,
        f: impl FnOnce() -> R,
    ) -> R {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let original = registry::all()
            .into_iter()
            .map(|definition| (definition.id.clone(), (*definition).clone()))
            .collect::<BTreeMap<_, _>>();
        let mut replaced = original.clone();
        for definition in definitions {
            replaced.insert(definition.id.clone(), definition);
        }
        registry::replace_all(replaced);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        registry::replace_all(original);
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    #[test]
    fn menu_extra_data_sends_controller_layout_and_ensures_configured() {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let id = "infinity_nexus_multiblock:hook_menu_extra_data";
        let mut definition = hook_definition(id, true);
        definition.inventory_rows = 2;
        with_hook_definitions(vec![definition.clone()], || {
            let mut host = HookHost::new(setup_hook_fixture(
                &definition,
                false,
                0,
                vec![HOOK_PORT],
                None,
                false,
            ));
            let mut event = MenuExtraDataEvent {
                player: HOOK_PLAYER,
                menu: MENU_ID,
                block: content::CONTROLLER,
                pos: HOOK_CONTROLLER,
            };
            let bytes = Mod
                .menu_extra_data(&mut host, &mut event)
                .expect("payload do layout do controlador");
            assert!(!bytes.is_empty());
            assert!(bytes.len() <= crate::persistence::MENU_EXTRA_DATA_LIMIT);
            let decoded = crate::persistence::decode_menu_layout_wire(&bytes, &host)
                .expect("payload decodifica");
            let expected = menu::layout_for(Some(&definition));
            assert_eq!(
                crate::persistence::encode_menu_layout(&decoded),
                crate::persistence::encode_menu_layout(&expected)
            );
            // `writeClientSideData` chama `ensureConfigured` antes de enviar.
            let runtime = state::load(HOOK_DIMENSION, HOOK_CONTROLLER);
            assert_eq!(
                runtime.configured.as_ref().map(|(id, _)| id.as_str()),
                Some(id)
            );
            // P3-8: `configure` invalida as portas antigas na hora (controlador
            // + portas fluidas atuais) e a fila fica vazia depois do flush.
            assert_eq!(host.invalidated, vec![HOOK_CONTROLLER, HOOK_PORT]);
            assert!(runtime.pending_invalidations.is_empty());
            assert!(runtime.capabilities.fluid_ports().is_empty());
            assert!(runtime.capabilities.item_ports().is_empty());

            // Menu ou bloco de outro mod: nao responde (o primeiro mod que
            // responde ganha).
            let mut other_menu = MenuExtraDataEvent {
                player: HOOK_PLAYER,
                menu: "minecraft:chest",
                block: content::CONTROLLER,
                pos: HOOK_CONTROLLER,
            };
            assert!(Mod.menu_extra_data(&mut host, &mut other_menu).is_none());
            let mut other_block = MenuExtraDataEvent {
                player: HOOK_PLAYER,
                menu: MENU_ID,
                block: "minecraft:chest",
                pos: HOOK_CONTROLLER,
            };
            assert!(Mod.menu_extra_data(&mut host, &mut other_block).is_none());

            // Sem BE na posicao: None (cliente cai no layout padrao/NBT).
            let mut missing = MenuExtraDataEvent {
                player: HOOK_PLAYER,
                menu: MENU_ID,
                block: content::CONTROLLER,
                pos: [0, 0, 0],
            };
            assert!(Mod.menu_extra_data(&mut host, &mut missing).is_none());
        });
    }

    /// Monta o cenario do controlador formado/desformado em `HOOK_CONTROLLER` com
    /// runtime e saved data. `store_fluid_handler=false` deixa o runtime sem
    /// handler de fluidos (para o caso de `getManualFluidHandler == null`).
    fn setup_hook_fixture(
        definition: &MultiblockDefinition,
        formed: bool,
        initial_lava: i32,
        fluid_ports: Vec<[i32; 3]>,
        port_tanks: Option<Vec<usize>>,
        store_fluid_handler: bool,
    ) -> FakeHost {
        let mut host = hook_host();
        state::reset(HOOK_DIMENSION, HOOK_CONTROLLER);
        let mut nbt = Compound::new();
        state::set_definition_id_key(&mut nbt, Some(&definition.id));
        state::set_formed(&mut nbt, formed);
        state::set_members(&mut nbt, &[HOOK_CONTROLLER, HOOK_PORT, HOOK_OTHER]);
        host.level.block_entity(HOOK_CONTROLLER).data = nbt;

        let mut runtime = state::Runtime::default();
        if store_fluid_handler {
            runtime.storage.configure(Some(&host), definition, true);
            let lava = hook_fluid_resource(&host, "minecraft:lava");
            runtime
                .storage
                .fluid_handler()
                .expect("fluid handler")
                .set(0, Some(&lava), initial_lava);
        }
        let port_tanks_map = port_tanks
            .map(|tanks| (HOOK_PORT, tanks))
            .into_iter()
            .collect::<Vec<_>>();
        runtime
            .capabilities
            .set_ports_for_test([], [], fluid_ports, port_tanks_map);
        state::store(HOOK_DIMENSION, HOOK_CONTROLLER, runtime);

        saved_data::reset();
        saved_data::set_loaded_for_test(true);
        saved_data::register_dim(
            HOOK_DIMENSION,
            HOOK_CONTROLLER,
            &[HOOK_CONTROLLER, HOOK_PORT, HOOK_OTHER],
            0,
        );
        host
    }

    fn clear_hook_fixture() {
        state::reset(HOOK_DIMENSION, HOOK_CONTROLLER);
        saved_data::reset();
    }

    fn set_hook_slot(host: &mut FakeHost, slot: i32, id: Option<&str>) {
        let stack = id.map(|id| hook_stack(host, id, 1));
        let player = host.players.get_mut(HOOK_PLAYER).expect("player");
        match stack {
            Some(stack) => {
                player.slots.insert(slot, stack);
            }
            None => {
                player.slots.remove(&slot);
            }
        }
    }

    fn hook_slot(host: &FakeHost, hand: Hand) -> Option<ItemStack> {
        let player = host.players.get(HOOK_PLAYER).expect("player");
        match hand {
            Hand::Main => player.main_hand().cloned(),
            Hand::Off => player.slots.get(&-106).cloned(),
        }
    }

    fn make_click<'a>(
        held: &'a Option<ItemStack>,
        pos: [i32; 3],
        hand: Hand,
    ) -> mod_api::BlockClick<'a> {
        mod_api::__private::parts_installation::block_click(
            LogicalSide::Server,
            LevelDimension::Overworld,
            pos,
            BlockHit::new([0.5, 1.0, 0.5], [0, 1, 0], false),
            hand,
            held.as_ref(),
            (HOOK_PLAYER, HOOK_ENTITY),
        )
    }

    /// Exercita o corpo do hook no servidor (`server_block_click`). A checagem
    /// de `secondaryUse` feita antes dele em `right_click_block` chama
    /// `Backend::player_is_secondary_use_active`, que o `FakeHost` nao
    /// responde (panic `not implemented`); o caminho `secondary == false` e'
    /// testado implicitamente aqui.
    fn click_hook(host: &mut FakeHost, pos: [i32; 3], hand: Hand) -> (Flow, InteractionResult) {
        let held = hook_slot(host, hand);
        let click = make_click(&held, pos, hand);
        let flow = server_block_click(host, HOOK_DIMENSION, &click);
        let result = if flow == Flow::Cancel {
            InteractionResult::Success
        } else {
            InteractionResult::Pass
        };
        (flow, result)
    }

    fn hook_tank_amount() -> u32 {
        state::load(HOOK_DIMENSION, HOOK_CONTROLLER)
            .storage
            .fluid_handler()
            .expect("fluid handler")
            .amount_as_int(0) as u32
    }

    fn assert_bucket_effects(host: &FakeHost, sound: &str, event: &str, at: [f64; 3]) {
        let heard = host.sounds.last().expect("sound");
        assert_eq!(heard.sound, sound);
        assert_eq!(heard.at, at);
        assert_eq!(heard.source, mod_api::SoundSource::Blocks);
        assert_eq!((heard.volume, heard.pitch), (1.0, 1.0));
        let sent = host.game_events.last().expect("game event");
        assert_eq!(sent.event, event);
        assert_eq!(sent.at, at);
        assert_eq!(
            sent.context.source_entity,
            host.player(HOOK_PLAYER).map(|player| player.entity())
        );
    }

    #[test]
    fn bucket_hook_fills_drains_filters_and_plays_bucket_effects() {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let id = "infinity_nexus_multiblock:hook_lava_bucket";
        let definition = hook_definition(id, true);
        with_hook_definitions(vec![definition.clone()], || {
            let mut host = setup_hook_fixture(
                &definition,
                true,
                1000,
                vec![HOOK_PORT],
                Some(vec![0]),
                true,
            );
            let at = [
                f64::from(HOOK_PORT[0]) + 0.5,
                f64::from(HOOK_PORT[1]) + 0.5,
                f64::from(HOOK_PORT[2]) + 0.5,
            ];
            let lava_bucket = hook_stack(&host, "minecraft:lava_bucket", 1);
            let bucket = hook_stack(&host, "minecraft:bucket", 1);
            let water_bucket = hook_stack(&host, "minecraft:water_bucket", 1);

            // Balde vazio no tanque de lava: enche, cancela com SUCCESS e toca
            // o som/evento de pickup no centro da porta.
            set_hook_slot(&mut host, 0, Some("minecraft:bucket"));
            let (flow, result) = click_hook(&mut host, HOOK_PORT, Hand::Main);
            assert_eq!(flow, Flow::Cancel);
            assert_eq!(result, InteractionResult::Success);
            assert_eq!(hook_slot(&host, Hand::Main), Some(lava_bucket.clone()));
            assert_eq!(hook_tank_amount(), 0);
            assert_eq!(host.sounds.len(), 1);
            assert_eq!(host.game_events.len(), 1);
            assert_bucket_effects(&host, "minecraft:item.bucket.fill_lava", "minecraft:fluid_pickup", at);

            // Balde cheio de lava no tanque vazio: esvazia e toca o som/evento
            // de place.
            set_hook_slot(&mut host, 0, Some("minecraft:lava_bucket"));
            let (flow, result) = click_hook(&mut host, HOOK_PORT, Hand::Main);
            assert_eq!(flow, Flow::Cancel);
            assert_eq!(result, InteractionResult::Success);
            assert_eq!(hook_slot(&host, Hand::Main), Some(bucket.clone()));
            assert_eq!(hook_tank_amount(), 1000);
            assert_eq!(host.sounds.len(), 2);
            assert_eq!(host.game_events.len(), 2);
            assert_bucket_effects(&host, "minecraft:item.bucket.empty_lava", "minecraft:fluid_place", at);

            // Balde de agua no tanque com filtro de lava: nada move, mas o
            // clique e' cancelado com SUCCESS (handler manual existe) e nao
            // toca som/evento.
            let runtime = state::load(HOOK_DIMENSION, HOOK_CONTROLLER);
            runtime
                .storage
                .fluid_handler()
                .expect("fluid")
                .set(0, None, 0);
            state::store(HOOK_DIMENSION, HOOK_CONTROLLER, runtime);
            set_hook_slot(&mut host, 0, Some("minecraft:water_bucket"));
            let (flow, result) = click_hook(&mut host, HOOK_PORT, Hand::Main);
            assert_eq!(flow, Flow::Cancel);
            assert_eq!(result, InteractionResult::Success);
            assert_eq!(hook_slot(&host, Hand::Main), Some(water_bucket));
            assert_eq!(hook_tank_amount(), 0);
            assert_eq!(host.sounds.len(), 2);
            assert_eq!(host.game_events.len(), 2);

            // Balde vazio em tanque vazio: cancela com SUCCESS, sem som/evento.
            set_hook_slot(&mut host, 0, Some("minecraft:bucket"));
            let (flow, result) = click_hook(&mut host, HOOK_PORT, Hand::Main);
            assert_eq!(flow, Flow::Cancel);
            assert_eq!(result, InteractionResult::Success);
            assert_eq!(hook_slot(&host, Hand::Main), Some(bucket.clone()));
            assert_eq!(hook_tank_amount(), 0);
            assert_eq!(host.sounds.len(), 2);
            assert_eq!(host.game_events.len(), 2);

            // Offhand: balde vazio enche do tanque e a mao principal fica vazia.
            let runtime = state::load(HOOK_DIMENSION, HOOK_CONTROLLER);
            let lava = hook_fluid_resource(&host, "minecraft:lava");
            runtime
                .storage
                .fluid_handler()
                .expect("fluid")
                .set(0, Some(&lava), 1000);
            state::store(HOOK_DIMENSION, HOOK_CONTROLLER, runtime);
            set_hook_slot(&mut host, 0, None);
            set_hook_slot(&mut host, -106, Some("minecraft:bucket"));
            let (flow, result) = click_hook(&mut host, HOOK_PORT, Hand::Off);
            assert_eq!(flow, Flow::Cancel);
            assert_eq!(result, InteractionResult::Success);
            assert_eq!(hook_slot(&host, Hand::Off), Some(lava_bucket));
            assert_eq!(hook_slot(&host, Hand::Main), None);
            assert_eq!(hook_tank_amount(), 0);
            assert_eq!(host.sounds.len(), 3);
            assert_eq!(host.game_events.len(), 3);
            assert_bucket_effects(&host, "minecraft:item.bucket.fill_lava", "minecraft:fluid_pickup", at);

            clear_hook_fixture();
        });
    }

    #[test]
    fn bucket_hook_non_fluid_port_missing_handler_and_inactive_cases() {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let id = "infinity_nexus_multiblock:hook_ports";
        let with_ports = hook_definition(id, true);
        with_hook_definitions(vec![with_ports.clone()], || {
            // Definicao com porta de fluido definida, clique em membro que nao
            // e' porta: cancela com SUCCESS sem abrir menu e sem mover nada.
            let mut host = setup_hook_fixture(
                &with_ports,
                true,
                1000,
                vec![HOOK_PORT],
                Some(vec![0]),
                true,
            );
            set_hook_slot(&mut host, 0, Some("minecraft:bucket"));
            let (flow, result) = click_hook(&mut host, HOOK_OTHER, Hand::Main);
            assert_eq!(flow, Flow::Cancel);
            assert_eq!(result, InteractionResult::Success);
            assert_eq!(host.sounds.len(), 0);
            assert_eq!(
                hook_slot(&host, Hand::Main),
                Some(hook_stack(&host, "minecraft:bucket", 1))
            );
            assert_eq!(hook_tank_amount(), 1000);

            // Offhand em membro nao-porta: tambem cancela com SUCCESS.
            set_hook_slot(&mut host, 0, None);
            set_hook_slot(&mut host, -106, Some("minecraft:bucket"));
            let (flow, result) = click_hook(&mut host, HOOK_OTHER, Hand::Off);
            assert_eq!(flow, Flow::Cancel);
            assert_eq!(result, InteractionResult::Success);
            assert_eq!(host.sounds.len(), 0);

            // Porta de fluido permitida, mas sem handler de fluidos no
            // runtime: cancela com SUCCESS, sem mover/tocar nada.
            clear_hook_fixture();
            let mut host = setup_hook_fixture(
                &with_ports,
                true,
                0,
                vec![HOOK_PORT],
                Some(vec![0]),
                false,
            );
            set_hook_slot(&mut host, 0, Some("minecraft:bucket"));
            let (flow, result) = click_hook(&mut host, HOOK_PORT, Hand::Main);
            assert_eq!(flow, Flow::Cancel);
            assert_eq!(result, InteractionResult::Success);
            assert_eq!(host.sounds.len(), 0);
            assert_eq!(
                hook_slot(&host, Hand::Main),
                Some(hook_stack(&host, "minecraft:bucket", 1))
            );

            // Controlador desformado: o hook de fluido nao se aplica e a logica
            // de menu tambem nao abre nada (formado=false).
            clear_hook_fixture();
            let mut host = setup_hook_fixture(
                &with_ports,
                false,
                1000,
                vec![HOOK_PORT],
                Some(vec![0]),
                true,
            );
            set_hook_slot(&mut host, 0, Some("minecraft:bucket"));
            let (flow, result) = click_hook(&mut host, HOOK_PORT, Hand::Main);
            assert_eq!(flow, Flow::Continue);
            assert_eq!(result, InteractionResult::Pass);
            assert_eq!(hook_tank_amount(), 1000);
            assert_eq!(host.sounds.len(), 0);

            // Sem saved data carregado: tambem nao se aplica.
            clear_hook_fixture();
            let mut host = setup_hook_fixture(
                &with_ports,
                true,
                1000,
                vec![HOOK_PORT],
                Some(vec![0]),
                true,
            );
            saved_data::reset();
            set_hook_slot(&mut host, 0, Some("minecraft:bucket"));
            let (flow, result) = click_hook(&mut host, HOOK_PORT, Hand::Main);
            assert_eq!(flow, Flow::Continue);
            assert_eq!(result, InteractionResult::Pass);
            assert_eq!(hook_tank_amount(), 1000);
            clear_hook_fixture();
        });

        // Definicao sem portas de fluido declaradas (ex.: steam_generator):
        // balde nao intercepta; cai na logica normal (menu so na mao
        // principal; offhand sempre continua).
        let without_ports = hook_definition("infinity_nexus_multiblock:hook_no_ports", false);
        with_hook_definitions(vec![without_ports.clone()], || {
            let mut host = setup_hook_fixture(
                &without_ports,
                true,
                1000,
                Vec::new(),
                None,
                true,
            );
            set_hook_slot(&mut host, 0, Some("minecraft:bucket"));
            // Mao principal: `fluid_item_click` recusa interceptar (sem portas
            // de fluido definidas); o hook segue para a logica normal de menu
            // (que no FakeHost nao tem `player_open_menu`), entao testamos o
            // interceptador diretamente.
            let held = hook_slot(&host, Hand::Main);
            let click = make_click(&held, HOOK_OTHER, Hand::Main);
            let level = host.level(HOOK_DIMENSION).expect("level");
            assert!(!fluid_item_click(
                &mut host,
                level,
                HOOK_DIMENSION,
                &click
            ));
            assert_eq!(hook_tank_amount(), 1000);
            assert_eq!(host.sounds.len(), 0);
            assert_eq!(
                hook_slot(&host, Hand::Main),
                Some(hook_stack(&host, "minecraft:bucket", 1))
            );

            // Offhand nao chega nem na logica de menu: continua.
            set_hook_slot(&mut host, 0, None);
            set_hook_slot(&mut host, -106, Some("minecraft:bucket"));
            let (flow, result) = click_hook(&mut host, HOOK_OTHER, Hand::Off);
            assert_eq!(flow, Flow::Continue);
            assert_eq!(result, InteractionResult::Pass);
            clear_hook_fixture();
        });
    }

    #[test]
    fn data_pack_files_hook_contributes_generated_controller_recipes() {
        let mut host = FakeHost::new();
        let mut files: Vec<(String, Vec<u8>)> =
            vec![("recipe/other:existing".to_string(), b"{}".to_vec())];
        let mut event = DataPackFilesEvent { files: &mut files };
        Mod.data_pack_files(&mut host, &mut event);

        assert_eq!(files.len(), 2);
        assert_eq!(files[0].0, "recipe/other:existing");
        assert_eq!(
            files[1].0,
            "recipe/infinity_nexus_multiblock:controller/fabrica_de_voxel_cube"
        );
        let json: Value = mod_api::serde_json::from_slice(&files[1].1).expect("json");
        assert_eq!(json["type"], "minecraft:crafting_shaped");
        assert_eq!(
            json["result"]["id"],
            "infinity_nexus_multiblock:multiblock_controller"
        );
        assert_eq!(
            json["result"]["components"]["infinity_nexus_multiblock:multiblock_definition"],
            "infinity_nexus_multiblock:fabrica_de_voxel_cube"
        );

        // Cada carga (`/reload`/mundo abrindo) chama o hook de novo e gera a
        // mesma contribuicao, sem acumular duplicatas no proprio vetor.
        let mut again = Vec::new();
        let mut event = DataPackFilesEvent { files: &mut again };
        Mod.data_pack_files(&mut host, &mut event);
        assert_eq!(again.len(), 1);
        assert_eq!(again[0], files[1]);
    }

    #[test]
    fn recipes_received_hook_accepts_empty_our_type_and_other_lists() {
        let mut host = FakeHost::new();
        for (types, should_clear) in [
            (Vec::new(), true),
            (vec![recipes::RECIPE_TYPE.to_string()], true),
            (vec!["minecraft:crafting".to_string()], false),
            (
                vec![
                    "minecraft:crafting".to_string(),
                    recipes::RECIPE_TYPE.to_string(),
                ],
                true,
            ),
        ] {
            recipes::seed_cache_for_test();
            assert!(recipes::cache_is_loaded_for_test());
            let mut event = RecipesReceivedEvent {
                recipe_types: &types,
            };
            Mod.recipes_received(&mut host, &mut event);
            assert_eq!(
                !recipes::cache_is_loaded_for_test(),
                should_clear,
                "tipos {types:?}"
            );
        }
    }

    #[test]
    fn screen_hooks_wire_drag_and_closing_without_hover() {
        let host = FakeHost::new();
        let screen = mod_api::__private::built::ScreenView {
            id: "inventory",
            menu: Some("test:hook"),
            title: None,
            rect: [0.0, 0.0, 176.0, 166.0],
            slots: 0,
            mouse: [0.0, 0.0],
            partial_tick: 0.0,
        }
        .into();
        let mut dragged = ScreenMouseDraggedPreEvent {
            screen: &screen,
            button: 0,
            delta: [4.0, 0.0],
            modifiers: 0,
            cancelled: false,
        };
        assert_eq!(
            Mod.screen_mouse_dragged_pre(&host, &mut dragged),
            Flow::Continue
        );
        let mut closing = mod_api::ScreenClosingEvent { screen: &screen };
        Mod.screen_closing(&host, &mut closing);
    }

    #[test]
    fn client_logging_out_clears_recipe_cache_highlights_and_bumps_model_epoch() {
        let _global = crate::network::lock_global_client_test();
        let id = "infinity_nexus_multiblock:hook_logout_definition";
        let mut definition = hook_definition(id, false);
        definition.inventory_rows = 4;
        with_hook_definitions(vec![definition], || {
            let mut host = FakeHost::new();
            recipes::seed_cache_for_test();
            assert!(recipes::cache_is_loaded_for_test());
            highlights::add_blocked(
                "minecraft:overworld",
                [1, 2, 3],
                &[[4, 5, 6]],
                1_000,
                100,
            );
            highlights::add_booster(
                "minecraft:overworld",
                [1, 2, 3],
                &[[7, 8, 9]],
                1_000,
                100,
            );
            assert!(!highlights::blocked_snapshot().is_empty());
            assert!(!highlights::booster_snapshot().is_empty());

            // `state::clear_client`: configuracao local do BE e controller de
            // world items do cliente.
            let mut be_nbt = Compound::new();
            state::set_definition_id_key(&mut be_nbt, Some(id));
            state::clear_client();
            assert!(state::ensure_configured_client(
                HOOK_DIMENSION,
                [1, 2, 3],
                &be_nbt
            ));
            assert!(!state::ensure_configured_client(
                HOOK_DIMENSION,
                [1, 2, 3],
                &be_nbt
            ));
            world_item_controller::client_controller_mut(HOOK_DIMENSION, [1, 2, 3], |controller| {
                controller.set_enabled(false);
            });
            assert!(
                !world_item_controller::client_controller(HOOK_DIMENSION, [1, 2, 3]).is_enabled()
            );

            // Cache membro -> controlador.
            client_cache::track(HOOK_DIMENSION, [10, 64, 10], &[[10, 64, 11]]);
            assert_eq!(
                client_cache::get_controller(HOOK_DIMENSION, [10, 64, 11]),
                Some([10, 64, 10])
            );

            // Caches de layout/locks/fluidos/storages da tela do controlador.
            let layout = menu::layout_for(None);
            menu::set_client_layout(layout.clone());
            menu::set_client_server_layout(Some(layout.clone()));
            menu::set_client_opening_layout(Some(layout.clone()));
            menu::set_server_opening_layout(Some(layout));
            menu::set_client_slot_locks(vec![(
                "slot_0".to_string(),
                crate::definitions::types::SlotLock::new("slot_0", 0, None),
            )]);
            menu::set_client_fluids(menu::client_fluid_state_from_nbt(&host, None, None));
            menu::set_client_storages(menu::client_storage_state_from_nbt(None, None));

            // Fila de payloads cliente -> servidor.
            network::queue_set_slot_lock([1, 2, 3], 0, true);
            network::queue_set_fluid_slot_tank([1, 2, 3], 0, 0);
            network::queue_tank_interact([1, 2, 3], "test_tank");
            network::queue_request_booster_highlight([1, 2, 3]);
            network::queue_set_world_items_enabled([1, 2, 3], false);
            assert!(network::pending_set_slot_lock().is_some());
            assert!(network::pending_set_fluid_slot_tank().is_some());
            assert!(network::pending_tank_interact().is_some());
            assert!(network::pending_request_booster_highlight().is_some());
            assert!(network::pending_set_world_items_enabled().is_some());

            motion_render::cache_block("test:logout_state", None);
            let previews_before = preview_render::clear_cache_count();
            let motion_before = motion_render::clear_cache_count();
            let screen_before = screen::view_cache_reset_count();
            let before = client_model::model_set_epoch();
            let mut event = ClientPlayerLoggingOutEvent {
                player_id: None,
                uuid: None,
            };
            Mod.client_player_logging_out(&mut host, &mut event);

            assert!(state::ensure_configured_client(
                HOOK_DIMENSION,
                [1, 2, 3],
                &be_nbt
            ));
            assert!(
                world_item_controller::client_controller(HOOK_DIMENSION, [1, 2, 3]).is_enabled()
            );
            assert_eq!(
                client_cache::get_controller(HOOK_DIMENSION, [10, 64, 11]),
                None
            );
            assert!(menu::client_layout().is_none());
            assert!(menu::client_server_layout().is_none());
            assert!(menu::client_opening_layout().is_none());
            assert!(menu::opening_screen_layout().is_none());
            assert!(menu::client_slot_locks().is_empty());
            assert!(menu::client_fluids().is_none());
            assert!(menu::client_storages().is_none());
            assert!(network::pending_set_slot_lock().is_none());
            assert!(network::pending_set_fluid_slot_tank().is_none());
            assert!(network::pending_tank_interact().is_none());
            assert!(network::pending_request_booster_highlight().is_none());
            assert!(network::pending_set_world_items_enabled().is_none());
            assert!(preview_render::clear_cache_count() > previews_before);
            assert!(motion_render::clear_cache_count() > motion_before);
            assert!(screen::view_cache_reset_count() > screen_before);
            assert!(!recipes::cache_is_loaded_for_test());
            assert!(highlights::blocked_snapshot().is_empty());
            assert!(highlights::booster_snapshot().is_empty());
            assert!(client_model::model_set_epoch() > before);
        });
    }

    fn hook_screen<'a>(menu: Option<&'a str>) -> mod_api::ScreenView<'a> {
        mod_api::__private::built::ScreenView {
            id: "infinity_nexus_multiblock:controller",
            menu,
            title: None,
            rect: [0.0, 0.0, 176.0, 166.0],
            slots: 0,
            mouse: [0.0, 0.0],
            partial_tick: 0.0,
        }
        .into()
    }

    fn click_with<'a>(
        side: LogicalSide,
        held: &'a Option<ItemStack>,
        pos: [i32; 3],
        hand: Hand,
    ) -> mod_api::BlockClick<'a> {
        mod_api::__private::parts_installation::block_click(
            side,
            LevelDimension::Overworld,
            pos,
            BlockHit::new([0.5, 1.0, 0.5], [0, 1, 0], false),
            hand,
            held.as_ref(),
            (HOOK_PLAYER, HOOK_ENTITY),
        )
    }

    fn run_right_click_client(
        host: &mut TestHost,
        click: &mod_api::BlockClick<'_>,
    ) -> (Flow, InteractionResult) {
        let mut use_block = mod_api::TriState::Default;
        let mut use_item = mod_api::TriState::Default;
        let mut cancellation = InteractionResult::Pass;
        let mut event = RightClickBlockEvent {
            click,
            use_block: &mut use_block,
            use_item: &mut use_item,
            cancellation_result: &mut cancellation,
            cancelled: false,
        };
        let flow = Mod.right_click_block(HostSide::Client(host), &mut event);
        (flow, cancellation)
    }

    fn run_right_click_server(
        host: &mut TestHost,
        click: &mod_api::BlockClick<'_>,
    ) -> (Flow, InteractionResult) {
        let mut use_block = mod_api::TriState::Default;
        let mut use_item = mod_api::TriState::Default;
        let mut cancellation = InteractionResult::Pass;
        let mut event = RightClickBlockEvent {
            click,
            use_block: &mut use_block,
            use_item: &mut use_item,
            cancellation_result: &mut cancellation,
            cancelled: false,
        };
        let flow = Mod.right_click_block(HostSide::Server(host), &mut event);
        (flow, cancellation)
    }

    #[test]
    fn screen_init_post_loads_layout_locks_fluids_and_storages() {
        let _global = crate::network::lock_global_client_test();
        let _world = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let id = "infinity_nexus_multiblock:hook_screen_init_definition";
        let mut definition = hook_definition(id, false);
        definition.inventory_rows = 2;
        definition.energy = Some(EnergyCapability {
            id: "energy".to_string(),
            capacity: 1000,
            max_receive: 100,
            max_extract: 100,
        });
        with_hook_definitions(vec![definition.clone()], || {
            let mut host = TestHost::new();
            let pos = HOOK_CONTROLLER;
            let mut nbt = Compound::new();
            state::set_definition_id_key(&mut nbt, Some(id));
            let mut lock = Compound::new();
            lock.insert("slot".into(), Tag::String("slot_0".into()));
            lock.insert("index".into(), Tag::Int(1));
            nbt.insert("SlotLocks".into(), Tag::List(vec![Tag::Compound(lock)]));
            let mut fluid_slots = Compound::new();
            fluid_slots.insert("slot_0".into(), Tag::String("test_tank".into()));
            nbt.insert("FluidSlotTanks".into(), Tag::Compound(fluid_slots));
            host.inner.level.block_entity(pos).data = nbt;

            menu::clear_client_layout();
            menu::clear_client_slot_locks();
            menu::clear_client_fluids();
            menu::clear_client_storages();
            let mut sentinel = menu::layout_for(None);
            sentinel.width = 222;
            menu::set_client_layout(sentinel.clone());

            // Outra tela: nao mexe em cache/estado do controlador.
            let before_reset = screen::view_cache_reset_count();
            let other = hook_screen(Some("minecraft:generic_9x3"));
            let mut event = mod_api::ScreenInitPostEvent { screen: &other };
            Mod.screen_init_post(&host, &mut event);
            assert_eq!(screen::view_cache_reset_count(), before_reset);
            assert_eq!(menu::client_layout().map(|layout| layout.width), Some(222));
            assert!(menu::client_server_layout().is_none());
            assert!(menu::client_slot_locks().is_empty());
            assert!(menu::client_fluids().is_none());
            assert!(menu::client_storages().is_none());

            // Tela do controlador sem `screen_pos`: so limpa previews/paginas.
            host.screen_pos = None;
            let before_reset = screen::view_cache_reset_count();
            let controller = hook_screen(Some(MENU_ID));
            let mut event = mod_api::ScreenInitPostEvent {
                screen: &controller,
            };
            Mod.screen_init_post(&host, &mut event);
            assert!(screen::view_cache_reset_count() > before_reset);
            assert_eq!(menu::client_layout().map(|layout| layout.width), Some(222));
            assert!(menu::client_server_layout().is_none());
            assert!(menu::client_slot_locks().is_empty());
            assert!(menu::client_fluids().is_none());
            assert!(menu::client_storages().is_none());

            // Tela real: define layout do servidor (menu_extra_data) e le
            // locks/fluidos/storages do NBT do BE em `screen_pos`.
            host.screen_pos = Some(pos);
            let mut server_layout = menu::layout_for(Some(&definition));
            server_layout.width = 204;
            server_layout.height = 180;
            host.screen_extra_data =
                Some(crate::persistence::encode_menu_layout_wire(&server_layout).expect("wire"));
            let before_reset = screen::view_cache_reset_count();
            let mut event = mod_api::ScreenInitPostEvent {
                screen: &controller,
            };
            Mod.screen_init_post(&host, &mut event);
            assert!(screen::view_cache_reset_count() > before_reset);
            let server = menu::client_server_layout().expect("layout do servidor");
            assert_eq!((server.width, server.height), (204, 180));
            let client = menu::client_layout().expect("layout do cliente");
            assert_eq!((client.width, client.height), (204, 180));
            assert_eq!(
                crate::persistence::encode_menu_layout(&client),
                crate::persistence::encode_menu_layout(&server)
            );
            let locks = menu::client_slot_locks();
            assert_eq!(locks.len(), 1);
            assert_eq!(locks[0].0, "slot_0");
            assert_eq!(locks[0].1.slot_id(), "slot_0");
            assert_eq!(locks[0].1.slot_index(), 1);
            assert!(locks[0].1.stack().is_none());
            let fluids = menu::client_fluids().expect("fluidos");
            assert_eq!(fluids.handler.tanks().len(), 1);
            assert_eq!(fluids.handler.tanks()[0].id, "test_tank");
            assert_eq!(
                fluids.slot_tanks,
                vec![("slot_0".to_string(), "test_tank".to_string())]
            );
            let storages = menu::client_storages().expect("storages");
            assert_eq!(
                storages.energy.as_ref().map(|energy| energy.capacity()),
                Some(1000)
            );

            // Payload invalido/vazio: cai no layout derivado da definicao.
            host.screen_extra_data = Some(b"invalid".to_vec());
            let mut event = mod_api::ScreenInitPostEvent {
                screen: &controller,
            };
            Mod.screen_init_post(&host, &mut event);
            assert!(menu::client_server_layout().is_none());
            let expected = menu::layout_for(Some(&definition));
            assert_eq!(
                crate::persistence::encode_menu_layout(
                    &menu::client_layout().expect("layout derivado")
                ),
                crate::persistence::encode_menu_layout(&expected)
            );
            host.screen_extra_data = None;
            let mut event = mod_api::ScreenInitPostEvent {
                screen: &controller,
            };
            Mod.screen_init_post(&host, &mut event);
            assert!(menu::client_server_layout().is_none());

            // Fechar outra tela nao descarta; fechar a tela do controlador
            // descarta layout, locks, fluidos, storages e previews.
            let mut closing = mod_api::ScreenClosingEvent { screen: &other };
            Mod.screen_closing(&host, &mut closing);
            assert!(menu::client_layout().is_some());
            assert!(!menu::client_slot_locks().is_empty());
            assert!(menu::client_fluids().is_some());
            assert!(menu::client_storages().is_some());
            let before_reset = screen::view_cache_reset_count();
            let mut closing = mod_api::ScreenClosingEvent {
                screen: &controller,
            };
            Mod.screen_closing(&host, &mut closing);
            assert!(screen::view_cache_reset_count() > before_reset);
            assert!(menu::client_layout().is_none());
            assert!(menu::client_server_layout().is_none());
            assert!(menu::client_slot_locks().is_empty());
            assert!(menu::client_fluids().is_none());
            assert!(menu::client_storages().is_none());
        });
    }

    #[test]
    fn right_click_block_client_handles_controller_and_cached_members() {
        let _global = crate::network::lock_global_client_test();
        let id = "infinity_nexus_multiblock:hook_click_client_definition";
        let definition = hook_definition(id, false);
        with_hook_definitions(vec![definition], || {
            with_registered_parts(|| {
                let _world =
                    mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
                resolve_test_blocks();
                let mut host = TestHost::new();
                let player = host.join_player(HOOK_PLAYER, HOOK_ENTITY as u32);
                host.local_player = Some(player);
                let controller = [162, 150, 32];
                let member = [162, 150, 33];
                let unregistered = [162, 150, 40];
                host.inner.level.set_block(controller, content::CONTROLLER);
                host.inner.level.set_block(member, "minecraft:stone");
                host.inner.level.set_block(unregistered, "minecraft:stone");
                let mut formed_nbt = Compound::new();
                state::set_definition_id_key(&mut formed_nbt, Some(id));
                state::set_formed(&mut formed_nbt, true);
                state::set_members(&mut formed_nbt, &[controller, member]);
                host.inner.level.block_entity(controller).data = formed_nbt.clone();
                client_cache::clear();
                client_cache::track(HOOK_DIMENSION, controller, &[member]);
                menu::set_client_opening_layout(None);
                let held: Option<ItemStack> = None;

                // Mao secundaria: cliente nem tenta.
                let click = click_with(LogicalSide::Client, &held, member, Hand::Off);
                let (flow, result) = run_right_click_client(&mut host, &click);
                assert_eq!(flow, Flow::Continue);
                assert_eq!(result, InteractionResult::Pass);
                assert!(menu::client_opening_layout().is_none());

                // `isSecondaryUseActive`: passa reto.
                host.secondary_use_active = true;
                let click = click_with(LogicalSide::Client, &held, member, Hand::Main);
                let (flow, result) = run_right_click_client(&mut host, &click);
                assert_eq!(flow, Flow::Continue);
                assert_eq!(result, InteractionResult::Pass);
                assert!(menu::client_opening_layout().is_none());
                host.secondary_use_active = false;

                // Controlador formado: guarda o layout de abertura e deixa o
                // jogo seguir (o menu abre pelo caminho do servidor).
                let click = click_with(LogicalSide::Client, &held, controller, Hand::Main);
                let (flow, result) = run_right_click_client(&mut host, &click);
                assert_eq!(flow, Flow::Continue);
                assert_eq!(result, InteractionResult::Pass);
                assert!(menu::client_opening_layout().is_some());

                // Controlador desformado: nao guarda layout.
                menu::set_client_opening_layout(None);
                let mut unformed_nbt = formed_nbt.clone();
                state::set_formed(&mut unformed_nbt, false);
                host.inner.level.block_entity(controller).data = unformed_nbt.clone();
                let click = click_with(LogicalSide::Client, &held, controller, Hand::Main);
                let (flow, result) = run_right_click_client(&mut host, &click);
                assert_eq!(flow, Flow::Continue);
                assert_eq!(result, InteractionResult::Pass);
                assert!(menu::client_opening_layout().is_none());

                // Membro no cache com controlador formado: cancela com SUCCESS
                // e guarda o layout do controlador.
                host.inner.level.block_entity(controller).data = formed_nbt.clone();
                menu::set_client_opening_layout(None);
                let click = click_with(LogicalSide::Client, &held, member, Hand::Main);
                let (flow, result) = run_right_click_client(&mut host, &click);
                assert_eq!(flow, Flow::Cancel);
                assert_eq!(result, InteractionResult::Success);
                assert!(menu::client_opening_layout().is_some());

                // Membro fora do cache: passa.
                menu::set_client_opening_layout(None);
                let click = click_with(LogicalSide::Client, &held, unregistered, Hand::Main);
                let (flow, result) = run_right_click_client(&mut host, &click);
                assert_eq!(flow, Flow::Continue);
                assert_eq!(result, InteractionResult::Pass);
                assert!(menu::client_opening_layout().is_none());

                // Membro no cache mas controlador desformado: passa.
                menu::set_client_opening_layout(None);
                host.inner.level.block_entity(controller).data = unformed_nbt;
                let click = click_with(LogicalSide::Client, &held, member, Hand::Main);
                let (flow, result) = run_right_click_client(&mut host, &click);
                assert_eq!(flow, Flow::Continue);
                assert_eq!(result, InteractionResult::Pass);
                assert!(menu::client_opening_layout().is_none());

                // Sem level na dimensao do clique: passa.
                host.inner.level.block_entity(controller).data = formed_nbt;
                host.has_level = false;
                let click = click_with(LogicalSide::Client, &held, member, Hand::Main);
                let (flow, result) = run_right_click_client(&mut host, &click);
                assert_eq!(flow, Flow::Continue);
                assert_eq!(result, InteractionResult::Pass);
                assert!(menu::client_opening_layout().is_none());
                host.has_level = true;

                client_cache::clear();
                menu::set_client_opening_layout(None);
            });
        });
    }

    #[test]
    fn right_click_block_server_opens_controller_menu_and_respects_guards() {
        let _global = crate::network::lock_global_client_test();
        let _ = mod_api::__private::initialize();
        let id = "infinity_nexus_multiblock:hook_click_server_definition";
        let definition = hook_definition(id, false);
        with_hook_definitions(vec![definition.clone()], || {
            with_registered_parts(|| {
                let _world =
                    mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
                resolve_test_blocks();
                let mut host = TestHost::new();
                host.inner
                    .registries
                    .resolve_items(
                        [
                            "minecraft:bucket",
                            "minecraft:water_bucket",
                            "minecraft:lava_bucket",
                            "minecraft:diamond",
                            content::CONTROLLER,
                        ]
                        .iter()
                        .map(|id| Identifier::parse(id).expect("valid item id")),
                    )
                    .expect("resolve fake items");
                host.inner
                    .registries
                    .resolve_fluids(["minecraft:empty", "minecraft:water", "minecraft:lava"])
                    .expect("resolve fake fluids");
                host.join_player(HOOK_PLAYER, HOOK_ENTITY as u32);
                let controller = HOOK_CONTROLLER;
                let member = HOOK_PORT;
                let held: Option<ItemStack> = None;
                state::reset(HOOK_DIMENSION, controller);
                let mut formed_nbt = Compound::new();
                state::set_definition_id_key(&mut formed_nbt, Some(id));
                state::set_formed(&mut formed_nbt, true);
                state::set_members(&mut formed_nbt, &[controller, member, HOOK_OTHER]);
                host.inner.level.block_entity(controller).data = formed_nbt;
                saved_data::reset();
                saved_data::set_loaded_for_test(true);
                saved_data::register_dim(
                    HOOK_DIMENSION,
                    controller,
                    &[controller, member, HOOK_OTHER],
                    0,
                );
                network::on_menu_closed(HOOK_PLAYER, 0);

                // `isSecondaryUseActive`: passa reto, sem abrir menu.
                host.secondary_use_active = true;
                let click = click_with(LogicalSide::Server, &held, member, Hand::Main);
                let (flow, result) = run_right_click_server(&mut host, &click);
                assert_eq!(flow, Flow::Continue);
                assert_eq!(result, InteractionResult::Pass);
                assert!(host.opened_menus.is_empty());
                host.secondary_use_active = false;

                // Mao secundaria (sem item de fluido): passa.
                let click = click_with(LogicalSide::Server, &held, member, Hand::Off);
                let (flow, result) = run_right_click_server(&mut host, &click);
                assert_eq!(flow, Flow::Continue);
                assert_eq!(result, InteractionResult::Pass);
                assert!(host.opened_menus.is_empty());

                // Clique no proprio bloco controlador: passa (vanilla abre).
                host.inner.level.set_block(controller, content::CONTROLLER);
                let click = click_with(LogicalSide::Server, &held, controller, Hand::Main);
                let (flow, result) = run_right_click_server(&mut host, &click);
                assert_eq!(flow, Flow::Continue);
                assert_eq!(result, InteractionResult::Pass);
                assert!(host.opened_menus.is_empty());
                host.inner.level.set_block(controller, "minecraft:air");

                // Saved data ainda nao carregado: passa.
                saved_data::set_loaded_for_test(false);
                let click = click_with(LogicalSide::Server, &held, member, Hand::Main);
                let (flow, result) = run_right_click_server(&mut host, &click);
                assert_eq!(flow, Flow::Continue);
                assert_eq!(result, InteractionResult::Pass);
                assert!(host.opened_menus.is_empty());
                saved_data::set_loaded_for_test(true);

                // Posicao que nao e' membro de controlador: passa.
                let click = click_with(LogicalSide::Server, &held, [162, 150, 99], Hand::Main);
                let (flow, result) = run_right_click_server(&mut host, &click);
                assert_eq!(flow, Flow::Continue);
                assert_eq!(result, InteractionResult::Pass);
                assert!(host.opened_menus.is_empty());

                // Controlador desformado: passa.
                let mut unformed_nbt = Compound::new();
                state::set_definition_id_key(&mut unformed_nbt, Some(id));
                state::set_formed(&mut unformed_nbt, false);
                state::set_members(&mut unformed_nbt, &[controller, member, HOOK_OTHER]);
                host.inner.level.block_entity(controller).data = unformed_nbt;
                let click = click_with(LogicalSide::Server, &held, member, Hand::Main);
                let (flow, result) = run_right_click_server(&mut host, &click);
                assert_eq!(flow, Flow::Continue);
                assert_eq!(result, InteractionResult::Pass);
                assert!(host.opened_menus.is_empty());

                let mut formed_nbt = Compound::new();
                state::set_definition_id_key(&mut formed_nbt, Some(id));
                state::set_formed(&mut formed_nbt, true);
                state::set_members(&mut formed_nbt, &[controller, member, HOOK_OTHER]);
                host.inner.level.block_entity(controller).data = formed_nbt;

                // Jogador desconhecido: passa.
                let unknown_click = mod_api::__private::parts_installation::block_click(
                    LogicalSide::Server,
                    LevelDimension::Overworld,
                    member,
                    BlockHit::new([0.5, 1.0, 0.5], [0, 1, 0], false),
                    Hand::Main,
                    None,
                    (999, 999),
                );
                let (flow, result) = run_right_click_server(&mut host, &unknown_click);
                assert_eq!(flow, Flow::Continue);
                assert_eq!(result, InteractionResult::Pass);
                assert!(host.opened_menus.is_empty());

                // `openMenu` recusado: passa sem gravar sessao.
                host.open_menu_succeeds = false;
                let click = click_with(LogicalSide::Server, &held, member, Hand::Main);
                let (flow, result) = run_right_click_server(&mut host, &click);
                assert_eq!(flow, Flow::Continue);
                assert_eq!(result, InteractionResult::Pass);
                assert_eq!(host.opened_menus.len(), 1);
                assert!(network::session(HOOK_PLAYER).is_none());
                assert!(menu::opening_screen_layout().is_none());
                host.open_menu_succeeds = true;
                host.opened_menus.clear();

                // `openMenu` aceito: abre o menu do controlador, grava a sessao
                // e cancela com SUCCESS.
                let click = click_with(LogicalSide::Server, &held, member, Hand::Main);
                let (flow, result) = run_right_click_server(&mut host, &click);
                assert_eq!(flow, Flow::Cancel);
                assert_eq!(result, InteractionResult::Success);
                assert_eq!(host.opened_menus.len(), 1);
                let level = host.level(HOOK_DIMENSION).expect("level");
                let expected_entity = host.block_entity(level, controller).expect("BE");
                let expected_player = PlayersHost::player(&host.inner, HOOK_PLAYER).expect("player");
                assert_eq!(host.opened_menus[0].0, expected_player);
                assert_eq!(host.opened_menus[0].1, expected_entity);
                let session = network::session(HOOK_PLAYER).expect("sessao do menu");
                assert_eq!(session.pos, controller);
                assert_eq!(session.dimension, HOOK_DIMENSION);
                assert!(menu::opening_screen_layout().is_none());

                network::on_menu_closed(HOOK_PLAYER, 0);
                clear_hook_fixture();
            });
        });
    }

    #[test]
    fn definitions_listener_and_atlas_hook_bump_model_epoch_only_when_needed() {
        let _global = crate::network::lock_global_client_test();
        let id = "infinity_nexus_multiblock:hook_definitions_listener";
        let definition = hook_definition(id, false);
        with_hook_definitions(vec![definition.clone()], || {
            with_registered_parts(|| {
                // O registro real liga o listener `onDefinitionsChanged`.
                let mut empty = BTreeMap::new();
                let before = client_model::model_set_epoch();
                registry::replace_all(std::mem::take(&mut empty));
                assert_eq!(client_model::model_set_epoch(), before);

                let mut one = BTreeMap::new();
                one.insert(id.to_string(), definition.clone());
                registry::replace_all(one);
                assert!(client_model::model_set_epoch() > before);

                // Pura: so incrementa com definicoes.
                let before = client_model::model_set_epoch();
                assert!(!client_model::refresh_for_definitions_changed(false));
                assert_eq!(client_model::model_set_epoch(), before);
                assert!(client_model::refresh_for_definitions_changed(true));
                assert!(client_model::model_set_epoch() > before);

                // Atlas de blocos limpa o epoch; atlas de GUI nao.
                let mut host = TestHost::new();
                let before = client_model::model_set_epoch();
                let mut blocks = TextureAtlasStitchedEvent {
                    atlas: mod_api::TextureAtlas::Blocks,
                };
                Mod.texture_atlas_stitched(&mut host, &mut blocks);
                assert!(client_model::model_set_epoch() > before);
                let before = client_model::model_set_epoch();
                let mut gui = TextureAtlasStitchedEvent {
                    atlas: mod_api::TextureAtlas::Gui,
                };
                Mod.texture_atlas_stitched(&mut host, &mut gui);
                assert_eq!(client_model::model_set_epoch(), before);
            });
        });
    }

    #[test]
    fn server_lifecycle_hooks_load_and_flush_saved_data() {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        saved_data::reset();
        let mut host = HookHost::new(FakeHost::new());
        host.files.put(
            "multiblock_index",
            br#"{"version":1,"dimensions":{"minecraft:overworld":[
                {"controller":[0,64,0],"member":[0,64,1]}
            ]}}"#,
        );

        // server_started carrega o arquivo do save.
        Mod.server_started(&mut host, &mut mod_api::ServerStartedEvent { dedicated: false });
        assert!(saved_data::is_loaded());
        assert_eq!(
            saved_data::get_controller_dim(HOOK_DIMENSION, [0, 64, 1]),
            Some([0, 64, 0])
        );

        // Muda o indice e server_stopping grava o arquivo.
        saved_data::register_dim(HOOK_DIMENSION, [10, 64, 0], &[[10, 64, 1]], 0);
        Mod.server_stopping(&mut host, &mut mod_api::ServerStoppingEvent { dedicated: false });
        let text = String::from_utf8(
            host.files
                .bytes("multiblock_index")
                .expect("arquivo gravado no stop"),
        )
        .unwrap();
        assert!(text.contains("[10,64,0]") || text.contains("[10, 64, 0]"));
        assert!(text.contains("[0, 64, 1]") || text.contains("[0,64,1]"));

        // Mudanca seguinte e gravada por world_saved.
        saved_data::register_dim(HOOK_DIMENSION, [20, 64, 0], &[[20, 64, 1]], 0);
        Mod.world_saved(&mut host, &mut mod_api::WorldSavedEvent { wait: false });
        let text = String::from_utf8(host.files.bytes("multiblock_index").unwrap()).unwrap();
        assert!(text.contains("20"));
        assert!(text.contains("10"));

        // scheduled_task com task de outro dono/token nao grava.
        saved_data::register_dim(HOOK_DIMENSION, [30, 64, 0], &[[30, 64, 1]], 0);
        let before = host.files.bytes("multiblock_index").unwrap();
        let mut other = mod_api::ScheduledTaskEvent {
            id: mod_api::TaskId(1),
            owner: "other:mod",
            token: 0,
        };
        Mod.scheduled_task(&mut host, &mut other);
        assert_eq!(host.files.bytes("multiblock_index").unwrap(), before);

        // scheduled_task do nosso token grava o indice sujo.
        let mut matching = mod_api::ScheduledTaskEvent {
            id: mod_api::TaskId(1),
            owner: crate::MOD_ID,
            token: crate::definitions::registry::RESOLVE_TASK_TOKEN,
        };
        Mod.scheduled_task(&mut host, &mut matching);
        let text = String::from_utf8(host.files.bytes("multiblock_index").unwrap()).unwrap();
        assert!(text.contains("30"));

        saved_data::reset();
    }

    #[test]
    fn break_block_invalidates_live_controller_or_unregisters_missing_controller() {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state::clear();
        saved_data::reset();
        saved_data::set_loaded_for_test(true);
        let state = install_hook_controller_block();

        // Caso 1: controlador com BE vivo e' invalidado.
        let mut host = HookHost::new(FakeHost::new());
        let controller = HOOK_CONTROLLER;
        host.inner.level.set_block(controller, content::CONTROLLER);
        host.inner
            .level
            .block_entity(controller)
            .of_type(content::CONTROLLER_ENTITY);
        let mut nbt = Compound::new();
        state::set_formed(&mut nbt, true);
        state::set_members(&mut nbt, &[controller, HOOK_PORT, HOOK_OTHER]);
        host.inner.level.block_entity(controller).data = nbt;
        saved_data::register_dim(
            HOOK_DIMENSION,
            controller,
            &[HOOK_PORT, HOOK_OTHER],
            0,
        );

        let mut exp = None;
        let mut event = BreakBlockEvent {
            pos: HOOK_PORT,
            state,
            exp_to_drop: &mut exp,
            cancelled: false,
        };
        assert_eq!(Mod.break_block(&mut host, &mut event), Flow::Continue);
        let data = host.inner.level.block_entity(controller).data.clone();
        assert!(!state::formed(&data));
        assert!(state::members(&data).is_empty());
        assert!(saved_data::get_members_dim(HOOK_DIMENSION, controller).is_empty());
        assert_eq!(
            saved_data::get_controller_dim(HOOK_DIMENSION, HOOK_PORT),
            None
        );
        assert!(host.invalidated.contains(&HOOK_PORT));
        assert!(host.invalidated.contains(&controller));

        // Caso 2: sem BE no controlador, remove o registro do saved data.
        state::clear();
        saved_data::reset();
        saved_data::set_loaded_for_test(true);
        let mut host = HookHost::new(FakeHost::new());
        saved_data::register_dim(
            HOOK_DIMENSION,
            controller,
            &[HOOK_PORT, HOOK_OTHER],
            0,
        );
        let mut exp = None;
        let mut event = BreakBlockEvent {
            pos: HOOK_PORT,
            state,
            exp_to_drop: &mut exp,
            cancelled: false,
        };
        assert_eq!(Mod.break_block(&mut host, &mut event), Flow::Continue);
        assert!(saved_data::get_members_dim(HOOK_DIMENSION, controller).is_empty());
        assert_eq!(
            saved_data::get_controller_dim(HOOK_DIMENSION, HOOK_PORT),
            None
        );
        // Sem BE vivo nao invalida capabilities.
        assert!(host.invalidated.is_empty());

        // Evento cancelado ou saved data nao carregado: nao faz nada.
        saved_data::reset();
        saved_data::set_loaded_for_test(true);
        saved_data::register_dim(HOOK_DIMENSION, controller, &[HOOK_PORT], 0);
        let mut event = BreakBlockEvent {
            pos: HOOK_PORT,
            state,
            exp_to_drop: &mut exp,
            cancelled: true,
        };
        assert_eq!(Mod.break_block(&mut host, &mut event), Flow::Continue);
        assert_eq!(
            saved_data::get_controller_dim(HOOK_DIMENSION, HOOK_PORT),
            Some(controller)
        );

        // Bloco que nao e' membro: nao mexe no saved data.
        event.cancelled = false;
        let mut exp2 = None;
        let mut non_member = BreakBlockEvent {
            pos: [999, 64, 999],
            state,
            exp_to_drop: &mut exp2,
            cancelled: false,
        };
        assert_eq!(Mod.break_block(&mut host, &mut non_member), Flow::Continue);
        assert_eq!(
            saved_data::get_controller_dim(HOOK_DIMENSION, HOOK_PORT),
            Some(controller)
        );

        // Saved data ainda nao carregado no mundo: ignora.
        saved_data::reset();
        saved_data::register_dim(HOOK_DIMENSION, controller, &[HOOK_PORT], 0);
        saved_data::set_loaded_for_test(false);
        assert_eq!(Mod.break_block(&mut host, &mut event), Flow::Continue);
        assert_eq!(
            saved_data::get_controller_dim(HOOK_DIMENSION, HOOK_PORT),
            Some(controller)
        );

        state::clear();
        saved_data::reset();
    }

    #[test]
    fn config_hooks_register_java_local_file_and_apply_load_and_reload() {
        let _ = mod_api::__private::initialize();
        let _guard = crate::config::TestConfigGuard::acquire();
        let mut host = HookHost::new(FakeHost::new());

        let mut configs = Vec::new();
        Mod.register_configs(
            HostSide::Server(&mut host),
            &mut RegisterConfigsEvent {
                configs: &mut configs,
            },
        );
        assert_eq!(configs.len(), 1);
        assert_eq!(configs[0].mod_id, content::MOD_ID);
        assert_eq!(configs[0].kind, mod_api::ConfigKind::Common);
        assert_eq!(configs[0].file, "infinity_nexus_multiblock-local.toml");
        assert_eq!(configs[0].default, config::DEFAULT_CONFIG);

        let make_file = |mod_id: &str, text: &str| -> mod_api::ConfigFile {
            mod_api::__private::built::ConfigFile {
                mod_id: mod_id.to_string(),
                kind: mod_api::ConfigKind::Common,
                file: "infinity_nexus_multiblock-local.toml".to_string(),
                text: text.to_string(),
            }
            .into()
        };

        // Arquivo de outro mod no mesmo evento nao altera a config.
        let other = make_file(
            "outro_mod",
            "enable_exemples = true\n[export]\npattern_scan_limit = 9\n",
        );
        let mut loading = ConfigLoadingEvent { config: &other };
        Mod.config_loading(HostSide::Server(&mut host), &mut loading);
        assert!(!config::examples_enabled());
        assert_eq!(config::pattern_scan_limit(), 256);

        // config_loading: carga inicial do arquivo do mod.
        let loaded = make_file(
            content::MOD_ID,
            "enable_exemples = true\n[export]\npattern_scan_limit = 512\n[assembly]\nblocks_per_tick = 64\nmax_failed_scans_per_tick = 4\nblocked_highlight_seconds = 90\n",
        );
        let mut loading = ConfigLoadingEvent { config: &loaded };
        Mod.config_loading(HostSide::Server(&mut host), &mut loading);
        assert!(config::examples_enabled());
        assert_eq!(config::pattern_scan_limit(), 512);
        assert_eq!(config::assembly_blocks_per_tick(), 64);
        assert_eq!(config::assembly_max_failed_scans_per_tick(), 4);
        assert_eq!(config::assembly_blocked_highlight_seconds(), 90);

        // config_reloading: edicao do arquivo em disco reaplica os valores.
        let reloaded = make_file(
            content::MOD_ID,
            "enable_exemples = false\n[export]\npattern_scan_limit = 1024\n[assembly]\nblocks_per_tick = 16\nmax_failed_scans_per_tick = 2\nblocked_highlight_seconds = 45\n",
        );
        let mut reloading = ConfigReloadingEvent { config: &reloaded };
        Mod.config_reloading(HostSide::Server(&mut host), &mut reloading);
        assert!(!config::examples_enabled());
        assert_eq!(config::pattern_scan_limit(), 1024);
        assert_eq!(config::assembly_blocks_per_tick(), 16);
        assert_eq!(config::assembly_max_failed_scans_per_tick(), 2);
        assert_eq!(config::assembly_blocked_highlight_seconds(), 45);

        // Outro mod no reloading tambem e' ignorado.
        let other_reload = make_file("outro_mod", "enable_exemples = true\n");
        let mut reloading = ConfigReloadingEvent {
            config: &other_reload,
        };
        Mod.config_reloading(HostSide::Server(&mut host), &mut reloading);
        assert!(!config::examples_enabled());
        assert_eq!(config::pattern_scan_limit(), 1024);
    }

    #[test]
    fn register_declares_all_ten_java_payloads_with_version_one() {
        use mod_api::PayloadDirection;

        let _global = crate::network::lock_global_client_test();
        crate::test_support::with_registered_parts(|| {
            let payloads = mod_api::__private::game::installed_payloads()
                .expect("payloads installed");
            let mut declarations: Vec<(String, PayloadDirection, String)> = payloads
                .declarations()
                .map(|d| (d.id.0.clone(), d.direction, d.version.clone()))
                .collect();
            declarations.sort_by(|a, b| a.0.cmp(&b.0));
            let expected = [
                (
                    crate::definitions::sync::SYNC_PAYLOAD_ID,
                    PayloadDirection::ToClient,
                ),
                (network::BOOSTER_HIGHLIGHT_ID, PayloadDirection::ToClient),
                (network::BLOCKED_HIGHLIGHT_ID, PayloadDirection::ToClient),
                (network::EXPORT_ID, PayloadDirection::ToClient),
                (network::WORLD_ITEM_SYNC_ID, PayloadDirection::ToClient),
                (
                    network::REQUEST_BOOSTER_HIGHLIGHT_ID,
                    PayloadDirection::ToServer,
                ),
                (
                    network::SET_FLUID_SLOT_TANK_ID,
                    PayloadDirection::ToServer,
                ),
                (network::SET_SLOT_LOCK_ID, PayloadDirection::ToServer),
                (
                    network::SET_WORLD_ITEMS_ENABLED_ID,
                    PayloadDirection::ToServer,
                ),
                (network::TANK_INTERACT_ID, PayloadDirection::ToServer),
            ];
            let mut expected: Vec<(String, PayloadDirection)> = expected
                .iter()
                .map(|(id, direction)| ((*id).to_string(), *direction))
                .collect();
            expected.sort_by(|a, b| a.0.cmp(&b.0));
            assert_eq!(declarations.len(), expected.len());
            for ((id, direction, version), (expected_id, expected_direction)) in
                declarations.iter().zip(expected.iter())
            {
                assert_eq!(id, expected_id);
                assert_eq!(*direction, *expected_direction, "{id}");
                // O registro tipado do SDK anexa o fingerprint do codec a versao
                // base pedida ("1"), como adaptacao do StreamCodec do Java.
                assert!(
                    version == "1" || version.starts_with("1+payload-schema."),
                    "{id}: {version}"
                );
            }
            // Todos os payloads S2C tem handler de cliente (validate_client_handlers).
            payloads
                .validate_client_handlers()
                .expect("client handlers present");
        });
    }
}
