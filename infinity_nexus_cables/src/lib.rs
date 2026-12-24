//! Infinity Nexus Cables: addon do Infinity Nexus Core para o Horizon.
//!
//! Depende do mod biblioteca `infinity_nexus_core` (declarado em `horizon-mod.toml` e no
//! `Cargo.toml`); o jogo linka os dois `.hmod` no load, no mesmo grupo wasm.
mod beehive;
mod cable;
mod config;
mod content;
mod facade;
mod gui;
mod transport;

use mod_api::{
    BlockClick, BlockDropsEvent, BlocksEvent, ChunkUnloadEvent, ClientHost, ClientTickPostEvent,
    ComponentTypesEvent, Flow, Hand, Host, HostSide, Hooks, InteractionResult, ItemDrop,
    ItemPlace, ItemsEvent, LeftClickBlockEvent, LevelUnloadEvent, RegisterBlockTintSourcesEvent,
    RegisterRuntimeSpritesEvent, Registrar, RegistrationContext, RightClickBlockEvent,
    ScreenCharTypedPreEvent, ScreenKeyPressedPreEvent, ScreenMouseButtonPressedPreEvent,
    ScreenMouseButtonReleasedPreEvent, ScreenMouseDraggedPreEvent, ScreenMouseScrolledPreEvent,
    ScreenRenderPostEvent, ServerHost, TriState,
};

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, context: &RegistrationContext) {
        cable::register(r, context);
        beehive::register(r);
        facade::register(r);
        gui::register(r);
    }

    fn register_runtime_sprites(
        &self,
        _context: &RegistrationContext,
        event: &mut RegisterRuntimeSpritesEvent<'_>,
    ) {
        gui::register_runtime_sprites(event);
    }

    fn component_types(
        &self,
        _context: &RegistrationContext,
        event: &mut ComponentTypesEvent<'_>,
    ) {
        event.types.push(facade::FACADE_STATE.to_string());
    }

    fn blocks(&self, _context: &RegistrationContext, event: &mut BlocksEvent<'_>) {
        event.blocks.extend(content::blocks());
    }

    fn items(&self, _context: &RegistrationContext, event: &mut ItemsEvent<'_>) {
        event.items.extend(content::items());
    }

    fn right_click_block(
        &self,
        host: HostSide<'_>,
        event: &mut RightClickBlockEvent<'_>,
    ) -> Flow {
        let click = event.click;
        if click.hand != Hand::Main {
            return Flow::Continue;
        }
        match host {
            HostSide::Client(host) => {
                let host: &mut dyn ClientHost = host;
                let stack_is_tool = click.stack.is_some_and(|stack| {
                    let host_ref: &dyn Host = &*host;
                    let id = stack.item().id(host_ref);
                    id == content::WRENCH || id == content::FACADE
                });
                if !stack_is_tool {
                    let stack = click.stack;
                    if gui::try_open(host, &click, stack) {
                        *event.cancellation_result = InteractionResult::Success;
                        *event.use_block = TriState::False;
                        *event.use_item = TriState::False;
                        return Flow::Cancel;
                    }
                }
                if let Some(stack) = click.stack {
                    let host_ref: &dyn Host = &*host;
                    if stack.item().id(host_ref) == content::WRENCH {
                        if cable_block_at(host_ref, &click) {
                            *event.use_block = TriState::True;
                        }
                    }
                }
                Flow::Continue
            }
            HostSide::Server(host) => {
                let host: &mut dyn ServerHost = host;
                let host_ref: &dyn Host = &*host;
                let stack_blocks = click.stack.is_some_and(|stack| {
                    let id = stack.item().id(host_ref);
                    id == content::WRENCH || id == content::FACADE
                });
                if !stack_blocks {
                    let shift = host
                        .player(click.player)
                        .and_then(|player| player.entity().is_shift_key_down(host_ref))
                        .unwrap_or(false);
                    if !shift && suppress_right_click(host_ref, &click) {
                        *event.cancellation_result = InteractionResult::Success;
                        *event.use_block = TriState::False;
                        *event.use_item = TriState::False;
                        return Flow::Cancel;
                    }
                }
                if click
                    .stack
                    .is_some_and(|stack| stack.item().id(host_ref) == content::WRENCH)
                    && cable_block_at(host_ref, &click)
                {
                    *event.use_block = TriState::True;
                }
                Flow::Continue
            }
        }
    }

    fn register_block_tint_sources(
        &self,
        _context: &RegistrationContext,
        event: &mut RegisterBlockTintSourcesEvent<'_>,
    ) {
        content::register_tints(event);
    }

    fn left_click_block(
        &self,
        host: &mut dyn ServerHost,
        event: &mut LeftClickBlockEvent,
    ) -> Flow {
        let Some(level) = host.level(host.dimension()) else {
            return Flow::Continue;
        };
        let Some(state_name) = host.block_state_string(event.state) else {
            return Flow::Continue;
        };
        let block_id = state_name.split(['[', ']']).next().unwrap_or(&state_name);
        if cable::cable_type_of(block_id).is_none() {
            return Flow::Continue;
        }
        let Some(player) = host.acting_player() else {
            return Flow::Continue;
        };
        let place = ItemPlace::PlayerHand {
            player: player.uuid(),
            hand: Hand::Main,
        };
        let Some(stack) = place.stack(host) else {
            return Flow::Continue;
        };
        if stack.item().id(&*host) != content::WRENCH {
            return Flow::Continue;
        }
        let shift = player
            .entity()
            .is_shift_key_down(&*host)
            .unwrap_or(false);
        if !shift {
            return Flow::Continue;
        }
        event.cancelled = true;
        if !player.may_interact(&*host, event.pos).unwrap_or(false) {
            return Flow::Cancel;
        }
        let Some(entity) = host.block_entity(level, event.pos) else {
            return Flow::Cancel;
        };
        let saved = entity.data(&*host).unwrap_or_default();
        if let Some(state) = facade::facade_on_face(&*host, &saved, event.face) {
            if let Some(drop) = facade::create_stack(&*host, state) {
                facade::clear_all(host, level, entity, event.pos);
                let _ = level.pop_resource(host, event.pos, drop);
            } else {
                facade::clear_all(host, level, entity, event.pos);
            }
        }
        Flow::Cancel
    }

    fn block_drops(&self, level: &dyn mod_api::LevelHost, event: &mut BlockDropsEvent<'_>) -> Flow {
        let Some(block_id) = level.state_block(event.state) else {
            return Flow::Continue;
        };
        if cable::cable_type_of(block_id).is_none() {
            return Flow::Continue;
        }
        let Some(entity) = event.block_entity else {
            return Flow::Continue;
        };
        let Some(saved) = level.block_entity_data(entity) else {
            return Flow::Continue;
        };
        let Some(state) = facade::current_facade_level(level, &saved) else {
            return Flow::Continue;
        };
        let Some(stack) = facade::create_stack_level(level, state) else {
            return Flow::Continue;
        };
        let position = [
            f64::from(event.pos.x) + 0.5,
            f64::from(event.pos.y) + 0.5,
            f64::from(event.pos.z) + 0.5,
        ];
        event.drops.push(ItemDrop::new(
            stack,
            position,
            [0.0, 0.0, 0.0],
            10,
        ));
        Flow::Continue
    }

    fn level_unload(&self, _host: &mut dyn ServerHost, event: &mut LevelUnloadEvent<'_>) {
        transport::clear_dimension(event.dimension);
    }

    fn chunk_unload(&self, _host: &mut dyn ServerHost, event: &mut ChunkUnloadEvent<'_>) {
        transport::clear_chunk(event.dimension, event.chunk);
    }

    fn client_tick_post(&self, host: &mut dyn ClientHost, _event: &mut ClientTickPostEvent) {
        gui::client_tick_post(host);
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        if host.mod_screen() == Some(content::MOD_ID) {
            gui::screen_render_post(host, &mut *event.draw);
        }
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(content::MOD_ID) {
            return Flow::Continue;
        }
        gui::mouse_pressed(host, event.screen.mouse, event.button, event.modifiers)
    }

    fn screen_mouse_button_released_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(content::MOD_ID) {
            return Flow::Continue;
        }
        gui::mouse_released(host, event.button)
    }

    fn screen_mouse_dragged_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseDraggedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(content::MOD_ID) {
            return Flow::Continue;
        }
        gui::mouse_dragged(host, event.screen.mouse, event.button)
    }

    fn screen_mouse_scrolled_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseScrolledPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(content::MOD_ID) {
            return Flow::Continue;
        }
        gui::mouse_scrolled(host, event.screen.mouse, event.scroll)
    }

    fn screen_key_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenKeyPressedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(content::MOD_ID) {
            return Flow::Continue;
        }
        gui::key_pressed(host, event.key, event.modifiers)
    }

    fn screen_char_typed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenCharTypedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(content::MOD_ID) {
            return Flow::Continue;
        }
        gui::char_typed(host, event.c)
    }
}

fn cable_block_at(host: &dyn Host, click: &BlockClick) -> bool {
    let Some(level) = host.level(click.dimension.key().id()) else {
        return false;
    };
    let Some(state) = level.block_state(host, click.pos) else {
        return false;
    };
    let Some(block_id) = cable::state_block_id(host, state) else {
        return false;
    };
    cable::cable_type_of(&block_id).is_some()
}

fn suppress_right_click(host: &dyn Host, click: &BlockClick) -> bool {
    let Some(level) = host.level(click.dimension.key().id()) else {
        return false;
    };
    let Some(state) = level.block_state(host, click.pos) else {
        return false;
    };
    let Some(block_id) = cable::state_block_id(host, state) else {
        return false;
    };
    if cable::cable_type_of(&block_id).is_none() {
        return false;
    }
    let Some(face) = cable::resolve_connected_face(host, state, click.pos, &click.hit) else {
        return false;
    };
    let neighbor = cable::offset(click.pos, cable::OFFSETS[face]);
    if let Some(neighbor_state) = level.block_state(host, neighbor) {
        if let Some(neighbor_id) = cable::state_block_id(host, neighbor_state) {
            if cable::cable_type_of(&neighbor_id).is_some() {
                return false;
            }
        }
    }
    true
}
