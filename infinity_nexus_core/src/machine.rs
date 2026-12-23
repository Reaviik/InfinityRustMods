//! Troca de componente/upgrade de maquinas (NeoForge: `SetMachineLevel` e
//! `SetUpgradeLevel`).

use mod_api::{
    Hand, HostTransaction, ItemPlace, ItemResource, ItemStack, LevelRef, PlayerRef, ServerHost,
    SoundSource,
};

use crate::handler::RestrictedItemStackHandler;
use crate::utils::{copy_with_count, SoundUtils};

/// `SetMachineLevel.setMachineLevel(itemStack, player, blockEntity, COMPONENT_SLOT, itemHandler)`.
pub fn set_machine_level(
    host: &mut dyn ServerHost,
    item_stack: &ItemStack,
    player: PlayerRef,
    level: LevelRef,
    pos: [i32; 3],
    component_slot: usize,
    items: &mut [Option<ItemStack>],
    handler: &RestrictedItemStackHandler,
) {
    if item_stack.count() == 0 {
        return;
    }

    if handler.get_item(items, component_slot).is_none() {
        if let Some(to_insert) = copy_with_count(item_stack, 1) {
            handler.set_item(items, component_slot, Some(to_insert));
            if !player.has_infinite_materials(host).unwrap_or(false) {
                shrink_main_hand(host, player, item_stack);
            }
        }
    } else {
        let current_item = handler.get_item(items, component_slot).cloned();
        if let Some(new_item) = copy_with_count(item_stack, 1) {
            handler.set_item(items, component_slot, Some(new_item));
            if !player.has_infinite_materials(host).unwrap_or(false) {
                shrink_main_hand(host, player, item_stack);
            }
            if let Some(current_item) = current_item {
                let [x, y, z] = player
                    .entity()
                    .position(host)
                    .unwrap_or([pos[0] as f64, pos[1] as f64, pos[2] as f64]);
                // `new ItemEntity(level, player.getX(), player.getY(), player.getZ(), currentItem)`:
                // sem velocidade e com o pickup delay padrao (10 ticks).
                let _ = level.spawn_item(host, x, y, z, current_item, 10);
            }
        }
    }

    if let Some(block) = host.block_entity_identity(level, pos) {
        let _ = block.set_changed(host);
    }
    SoundUtils::play_sound(
        host,
        level,
        pos,
        SoundSource::Blocks,
        "minecraft:item.armor.equip_netherite",
        0.1,
        1.0,
    );
}

/// `SetUpgradeLevel.setUpgradeLevel(itemStack, player, blockEntity, UPGRADE_SLOTS, itemHandler)`.
pub fn set_upgrade_level(
    host: &mut dyn ServerHost,
    item_stack: &ItemStack,
    player: PlayerRef,
    level: LevelRef,
    pos: [i32; 3],
    upgrade_slots: &[usize],
    items: &mut [Option<ItemStack>],
    handler: &RestrictedItemStackHandler,
) {
    if item_stack.count() == 0 {
        return;
    }

    for &slot in upgrade_slots {
        if handler.get_item(items, slot).is_none() {
            let Some(stack) = copy_with_count(item_stack, 1) else {
                break;
            };
            handler.set_item(items, slot, Some(stack));
            if !player.has_infinite_materials(host).unwrap_or(false) {
                shrink_main_hand(host, player, item_stack);
            }
            if let Some(block) = host.block_entity_identity(level, pos) {
                let _ = block.set_changed(host);
            }
            break;
        }
    }
}

/// `player.getMainHandItem().shrink(1)`.
fn shrink_main_hand(host: &mut dyn ServerHost, player: PlayerRef, stack: &ItemStack) {
    let place = ItemPlace::PlayerHand {
        player: player.uuid(),
        hand: Hand::Main,
    };
    let resource = ItemResource::of(stack);
    let _ = host.transaction(|host, tx| -> Result<(), ()> {
        let extracted = place.extract(host, tx, &resource, 1);
        if extracted > 0 { Ok(()) } else { Err(()) }
    });
}
