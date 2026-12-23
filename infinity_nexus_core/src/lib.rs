//! Infinity Nexus Core: biblioteca de blocos, itens, componentes e utilitarios
//! para mods do Horizon (NeoForge: `InfinityNexusCore`).

pub mod components;
pub mod content;
pub mod energy;
pub mod fake_player;
pub mod fluid;
pub mod fluid_type;
pub mod handler;
pub mod inventory;
pub mod item_stack_handler_utils;
pub mod items;
pub mod machine;
pub mod menu;
pub mod renderer;
pub mod slots;
pub mod tags;
pub mod utils;
pub mod wrapped_handler;

pub use components::{
    LinkTarget, ANCESTRAL_COMPONENT_DURABILITY_COMPONENT, ANCESTRAL_COMPONENT_USES_COMPONENT,
    LINKINGTOOL_COORDS_COMPONENT, PUSHER_DIRECTION_COMPONENT,
};
pub use energy::{EnergyUtils, ModEnergyStorage};
pub use fake_player::{
    IFFakePlayer, DEFAULT_HELD_ITEM, FAKE_PLAYER_NAME, FAKE_PLAYER_UUID,
};
pub use fluid_type::{BaseFluidType, DEFAULT_FOG_END, DEFAULT_FOG_START};
pub use handler::{release_handler, RestrictedItemStackHandler};
pub use menu::{
    machine_screen, machine_screen_at, player_hotbar_position, player_inventory_position,
    screen_slot, screen_slot_with_icon, MachineMenuPart, HOTBAR_OFFSET_Y, HOTBAR_SLOT_COUNT,
    HOTBAR_Y, PLAYER_INVENTORY_COLUMN_COUNT, PLAYER_INVENTORY_ROW_COUNT,
    PLAYER_INVENTORY_SLOT_COUNT, PLAYER_INVENTORY_X, PLAYER_INVENTORY_Y, SLOT_SIZE,
    VANILLA_SCREEN_HEIGHT, VANILLA_SCREEN_WIDTH, VANILLA_SLOT_COUNT,
};
pub use renderer::{
    render_component_slot_tooltip, render_component_slot_tooltip_and_items,
    render_component_slot_tooltip_with_texture_size, render_link_slot_tooltip_and_items,
    render_tooltip_area, render_upgrade_slot_tooltip_and_items, EnergyInfoArea, FluidTankRenderer,
    InfoArea, TooltipMode, BUCKET_VOLUME, ENERGY_DEFAULT_HEIGHT, ENERGY_DEFAULT_WIDTH,
    ENERGY_FILL_COLOR, FLUID_MIN_HEIGHT, FLUID_TEXTURE_SIZE,
};
pub use slots::{SlotKind, SlotPolicy};
pub use tags::UP_TAGS;
pub use utils::{
    GetNewAABB, GetResourceLocation, ModUtils, MouseUtil, ProgressUtils, SendParticlesPath,
    SoundUtils,
};
pub use wrapped_handler::WrappedHandler;

use mod_api::{
    BlocksEvent, ComponentTypesEvent, Hooks, ItemsEvent, Registrar, RegistrationContext,
};

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, _context: &RegistrationContext) {
        items::register(r);
    }

    fn component_types(
        &self,
        _context: &RegistrationContext,
        event: &mut ComponentTypesEvent<'_>,
    ) {
        event
            .types
            .extend(components::ALL.iter().map(|id| id.to_string()));
    }

    fn blocks(&self, _context: &RegistrationContext, event: &mut BlocksEvent<'_>) {
        event.blocks.extend(content::blocks());
    }

    fn items(&self, _context: &RegistrationContext, event: &mut ItemsEvent<'_>) {
        event.items.extend(content::items());
    }
}
