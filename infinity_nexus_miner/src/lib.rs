//! Infinity Nexus Miner: addon do Infinity Nexus Core para o Horizon.
//!
//! Depende do mod biblioteca `infinity_nexus_core` (declarado em `horizon-mod.toml` e no
//! `Cargo.toml`); o jogo linka os dois `.hmod` no load, no mesmo grupo wasm.
mod config;
mod content;
mod data_core;
mod keys;
mod menu;
mod miner;
mod recipes;
mod structure;
mod text;

use mod_api::{
    BlocksEvent, ComponentTypesEvent, ConfigLoadingEvent, ConfigReloadingEvent, Hooks, HostSide,
    HostTransaction, ItemPlace, ItemsEvent, ModContainer,
    ModEnergyBuffer, PlayerDestroyedBlockEvent, RegisterConfigsEvent,
    RegisterRuntimeSpritesEvent, Registrar, RegistrationContext, ServerHost, ServerStartedEvent,
    TagsUpdatedEvent,
};

fn menu_id(compact: bool) -> String {
    let name = if compact { "compact_miner" } else { "miner" };
    format!("{}:{name}", content::MOD_ID)
}

/// Container, energia, menu e block entity de um dos mineradores.
fn register_machine(r: &mut dyn Registrar, block_id: &str, compact: bool) {
    let block = r.block_key(block_id);
    let slots = menu::slot_count(compact);
    let all: Vec<usize> = (0..slots).collect();
    let container = ModContainer {
        slots,
        faces: std::array::from_fn(|_| all.clone()),
        inputs: (menu::UPGRADE_SLOTS[0]..slots).collect(),
        outputs: menu::OUTPUT_SLOTS.to_vec(),
        menu: Some(menu_id(compact)),
        ..Default::default()
    };
    r.block_container(&block, container);
    let energy = ModEnergyBuffer {
        capacity: miner::ENERGY_CAPACITY,
        max_insert: miner::ENERGY_TRANSFER,
        max_extract: miner::ENERGY_TRANSFER,
        insert_faces: [true; 6],
        extract_faces: [true; 6],
        ..Default::default()
    };
    r.block_energy(&block, energy);
    r.menu_part(&menu_id(compact), menu::MinerMenuPart::new(compact));

    let kind_id = if compact { "compact_miner" } else { "miner" };
    let kind = r.block_entity_type(kind_id).blocks(&[kind_id]).build();
    if let Err(error) = r.block_entity_part(&kind, miner::MinerPart::new(compact)) {
        let _ = error;
    }
}

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, _context: &RegistrationContext) {
        r.register_recipe_type(recipes::RECIPE_TYPE);
        r.register_raw_recipe_serializer(recipes::RECIPE_TYPE, recipes::RECIPE_TYPE);

        miner::register_particle_keys(r);
        register_machine(r, content::MINER, false);
        register_machine(r, content::COMPACT_MINER, true);

        let data_core_key = r.item_key(content::DATA_CORE);
        r.item_part(data_core_key, data_core::DataCorePart);
    }

    fn component_types(
        &self,
        _context: &RegistrationContext,
        event: &mut ComponentTypesEvent<'_>,
    ) {
        event.types.push(data_core::COMPONENT_ID.to_string());
    }

    fn blocks(&self, _context: &RegistrationContext, event: &mut BlocksEvent<'_>) {
        event.blocks.extend(content::blocks());
    }

    /// Texturas de GUI do mod (`miner_gui`, `*_slots_gui`, `compact_miner_*`):
    /// entram no atlas da GUI no load/reload e sao desenhadas com `DrawContext::sprite`.
    fn register_runtime_sprites(
        &self,
        _context: &RegistrationContext,
        event: &mut RegisterRuntimeSpritesEvent<'_>,
    ) {
        event.sprites.extend(menu::gui_sprites());
    }

    fn items(&self, _context: &RegistrationContext, event: &mut ItemsEvent<'_>) {
        event.items.extend(content::items());
    }

    fn register_configs(&self, _host: HostSide, event: &mut RegisterConfigsEvent<'_>) {
        event.configs.push(config::config());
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

    /// Load do mundo / `/reload`: as receitas do tipo sao lidas de novo.
    fn tags_updated(&self, host: HostSide, _event: &mut TagsUpdatedEvent) {
        recipes::clear_cache();
        if let HostSide::Server(host) = host {
            recipes::preload(&*host);
        }
    }

    /// Todos os mundos abertos e antes do primeiro tick: aquece o cache de receitas.
    fn server_started(&self, host: &mut dyn ServerHost, _event: &mut ServerStartedEvent) {
        recipes::preload(&*host);
    }

    // Horizon already spills the machine inventory. Keep the Data Core hook.
    fn player_destroyed_block(
        &self,
        host: &mut dyn ServerHost,
        event: &mut PlayerDestroyedBlockEvent,
    ) {
        let Some(ore_key) = recipes::ore_key_for_block(&*host, event.state) else {
            return;
        };
        let Some(player) = host.acting_player() else {
            return;
        };
        let uuid = player.uuid();
        let Some(slots) = player.inventory_slots(&*host) else {
            return;
        };
        let data_core = keys::keys(&*host).data_core;
        let Some((slot, _)) = slots
            .into_iter()
            .find(|(_, stack)| Some(stack.item()) == data_core)
        else {
            return;
        };
        let place = ItemPlace::PlayerSlot {
            player: uuid,
            slot: slot as i32,
        };
        let mut new_count: Option<i32> = None;
        let edited = host.transaction(|host, tx| -> Result<(), ()> {
            let ok = place.edit(host, tx, |stack| {
                new_count = data_core::accumulate(stack, &ore_key);
            });
            if ok {
                Ok(())
            } else {
                Err(())
            }
        });
        if edited.is_err() {
            return;
        }
        let Some(count) = new_count else {
            return;
        };
        let name = recipes::ore_display_name(&ore_key);
        let message = text::formatted(
            &*host,
            "message.data_core.ore_mined",
            &[
                name,
                count.to_string(),
                data_core::MAX_PROGRESS.to_string(),
            ],
            "§bData Core: %s %d/%d",
        );
        if let Some(player) = host.player(uuid) {
            let _ = player.tell(&mut *host, text::legacy_line(&message));
        }
    }
}
