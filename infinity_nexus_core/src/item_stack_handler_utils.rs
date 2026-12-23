//! Utilitarios de inventario (NeoForge: `ItemStackHandlerUtils`), operando sobre
//! a slice de itens de uma block entity.

use mod_api::{
    Capability, Direction, Host, ItemKey, ItemResource, ItemStack, LevelRef, ResourceHandler,
    ServerHost, ITEMS,
};

use crate::handler::RestrictedItemStackHandler;
use crate::utils::{copy_with_count, effective_max_stack_size};

/// `canInsertItemAndAmountIntoOutputSlot(item, count, outputSlot, itemHandler)`.
pub fn can_insert_item_and_amount_into_output_slot(
    host: &dyn Host,
    item: ItemKey,
    count: u32,
    output_slot: usize,
    items: &[Option<ItemStack>],
    handler: &RestrictedItemStackHandler,
) -> bool {
    let Some(current) = handler.get_item(items, output_slot) else {
        return true;
    };
    let item_valid = current.item() == item;
    let count_valid = current.count() + count <= effective_max_stack_size(host, current);
    item_valid && count_valid
}

/// `setStackInSlot(slot, stack, itemHandler)`.
pub fn set_stack_in_slot(
    items: &mut [Option<ItemStack>],
    slot: usize,
    stack: Option<ItemStack>,
    handler: &RestrictedItemStackHandler,
) {
    if slot < handler.size() {
        handler.set_item(items, slot, stack);
    }
}

/// `extractItem(slot, count, simulate, itemHandler)`.
pub fn extract_item(
    items: &mut [Option<ItemStack>],
    slot: usize,
    count: u32,
    simulate: bool,
    handler: &RestrictedItemStackHandler,
) -> Option<ItemStack> {
    if slot >= handler.size() || count == 0 {
        return None;
    }
    let current = handler.get_item(items, slot)?;
    let amount_to_extract = count.min(current.count());
    if amount_to_extract == 0 {
        return None;
    }
    if !simulate {
        return handler.remove_item(items, slot, amount_to_extract);
    }
    copy_with_count(current, amount_to_extract)
}

/// `insertItem(stack, simulate, itemHandler)`: insere no primeiro slot disponivel.
/// Retorna a quantidade inserida.
pub fn insert_item(
    host: &dyn Host,
    items: &mut [Option<ItemStack>],
    stack: &ItemStack,
    simulate: bool,
    handler: &RestrictedItemStackHandler,
) -> u32 {
    if stack.count() == 0 {
        return 0;
    }

    let mut total_inserted = 0;
    let mut remaining = Some(stack.clone());

    for slot in 0..handler.size() {
        let Some(remaining_stack) = remaining.as_ref() else {
            break;
        };

        let (current_empty, current_matches, current_count) = match handler.get_item(items, slot) {
            None => (true, true, 0),
            Some(current) => (
                false,
                current.is_stackable_with(remaining_stack),
                current.count(),
            ),
        };

        let eligible = current_empty
            || (current_matches
                && current_count
                    < effective_max_stack_size(
                        host,
                        handler.get_item(items, slot).expect("checked present"),
                    ));
        if !eligible {
            continue;
        }

        let space = if current_empty {
            // `ItemStack.EMPTY.getMaxStackSize()` no Java: usamos o limite do handler.
            handler
                .get_max_stack_size()
                .min(effective_max_stack_size(host, remaining_stack))
        } else {
            effective_max_stack_size(host, handler.get_item(items, slot).expect("checked present"))
                .saturating_sub(current_count)
        };

        let to_insert = remaining_stack.count().min(space);
        if to_insert > 0 {
            if !simulate {
                if current_empty {
                    handler.set_item(
                        items,
                        slot,
                        copy_with_count(remaining_stack, to_insert),
                    );
                } else if let Some(current) = items[slot].as_mut() {
                    let _ = current.grow(to_insert);
                }
                handler.notify_changed();
            }

            remaining = remaining.and_then(|stack| stack.shrink(to_insert));
            total_inserted += to_insert;
        }
    }

    total_inserted
}

/// `insertItemIntoSlot(slot, stack, simulate, itemHandler)`.
/// Retorna o que nao foi inserido (`None` se tudo foi inserido).
pub fn insert_item_into_slot(
    host: &dyn Host,
    items: &mut [Option<ItemStack>],
    slot: usize,
    stack: &ItemStack,
    simulate: bool,
    handler: &RestrictedItemStackHandler,
) -> Option<ItemStack> {
    if slot >= handler.size() || stack.count() == 0 {
        return Some(stack.clone());
    }

    let current = handler.get_item(items, slot).cloned();
    if let Some(current) = current.as_ref() {
        if !current.is_stackable_with(stack) {
            return Some(stack.clone());
        }
    }

    let max_stack_size = handler
        .get_max_stack_size()
        .min(effective_max_stack_size(host, stack));
    let current_count = current.as_ref().map_or(0, ItemStack::count);
    let space_available = max_stack_size as i64 - current_count as i64;
    if space_available <= 0 {
        return Some(stack.clone());
    }

    let amount_to_insert = (stack.count() as i64).min(space_available) as u32;

    if !simulate {
        if current.is_none() {
            handler.set_item(items, slot, copy_with_count(stack, amount_to_insert));
        } else if let Some(current) = items[slot].as_mut() {
            let _ = current.grow(amount_to_insert);
        }
        handler.notify_changed();
    }

    if amount_to_insert >= stack.count() {
        None
    } else {
        copy_with_count(stack, stack.count() - amount_to_insert)
    }
}

/// `insertItemIntoSlotAutomation(slot, stack, direction, simulate, itemHandler)`.
pub fn insert_item_into_slot_automation(
    host: &dyn Host,
    items: &mut [Option<ItemStack>],
    slot: usize,
    stack: &ItemStack,
    direction: Direction,
    simulate: bool,
    handler: &RestrictedItemStackHandler,
) -> Option<ItemStack> {
    if slot >= handler.size() || stack.count() == 0 {
        return Some(stack.clone());
    }
    if !handler.can_place_item_through_face(slot, stack, Some(direction)) {
        return Some(stack.clone());
    }
    insert_item_into_slot(host, items, slot, stack, simulate, handler)
}

/// `extractItemAutomation(slot, count, direction, simulate, itemHandler)`.
pub fn extract_item_automation(
    items: &mut [Option<ItemStack>],
    slot: usize,
    count: u32,
    direction: Direction,
    simulate: bool,
    handler: &RestrictedItemStackHandler,
) -> Option<ItemStack> {
    if slot >= handler.size() || count == 0 {
        return None;
    }
    let current = handler.get_item(items, slot)?;
    if current.count() == 0 {
        return None;
    }
    if !handler.can_take_item_through_face(slot, Some(direction)) {
        return None;
    }
    extract_item(items, slot, count, simulate, handler)
}

/// `shrinkItem(slot, count, itemHandler)`.
pub fn shrink_item(
    items: &mut [Option<ItemStack>],
    slot: usize,
    count: u32,
    handler: &RestrictedItemStackHandler,
) {
    if slot >= handler.size() || count == 0 {
        return;
    }
    let Some(current) = handler.get_item(items, slot) else {
        return;
    };
    let remaining = current.count().saturating_sub(count);
    if remaining == 0 {
        handler.set_item(items, slot, None);
    } else {
        if let Some(current) = items[slot].as_mut() {
            let _ = current.set_count(remaining);
        }
        handler.notify_changed();
    }
}

/// `growItem(slot, count, itemHandler)`.
pub fn grow_item(
    host: &dyn Host,
    items: &mut [Option<ItemStack>],
    slot: usize,
    count: u32,
    handler: &RestrictedItemStackHandler,
) -> bool {
    if slot >= handler.size() || count == 0 {
        return false;
    }
    let Some(current) = handler.get_item(items, slot) else {
        return false;
    };
    let new_count = current.count() + count;
    let max_stack = handler
        .get_max_stack_size()
        .min(effective_max_stack_size(host, current));
    if new_count <= max_stack {
        if let Some(current) = items[slot].as_mut() {
            let _ = current.set_count(new_count);
        }
        handler.notify_changed();
        return true;
    }
    false
}

/// `getStackInSlot(slot, itemHandler)`.
pub fn get_stack_in_slot<'a>(
    items: &'a [Option<ItemStack>],
    slot: usize,
    handler: &RestrictedItemStackHandler,
) -> Option<&'a ItemStack> {
    handler.get_item(items, slot)
}

/// `isEmpty(itemHandler)`.
pub fn is_empty(items: &[Option<ItemStack>], handler: &RestrictedItemStackHandler) -> bool {
    handler.is_empty(items)
}

/// `countItem(item, itemHandler)`.
pub fn count_item(
    items: &[Option<ItemStack>],
    item: ItemKey,
    handler: &RestrictedItemStackHandler,
) -> u32 {
    handler.count_item(items, item)
}

/// `getBlockCapabilityItemHandler(level, pos, direction)`.
/// No Horizon o handler de um bloco e o `ResourceHandler` do jogo; devolvemos a
/// capability em vez de exigir que ela seja um `RestrictedItemStackHandler`.
pub fn get_block_capability_item_handler(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    direction: Option<Direction>,
) -> Option<Capability<dyn ResourceHandler<ItemResource>>> {
    level.capability(host, &ITEMS, pos, direction)
}

/// `moveItems(from, to, maxAmount)`.
pub fn move_items(
    host: &dyn Host,
    from_items: &mut [Option<ItemStack>],
    from_handler: &RestrictedItemStackHandler,
    to_items: &mut [Option<ItemStack>],
    to_handler: &RestrictedItemStackHandler,
    max_amount: u32,
) -> u32 {
    let mut moved = 0;

    for slot in 0..from_handler.size() {
        if moved >= max_amount {
            break;
        }
        let Some(stack) = from_handler.get_item(from_items, slot).cloned() else {
            continue;
        };
        let amount_to_move = stack.count().min(max_amount - moved);
        let Some(to_move) = copy_with_count(&stack, amount_to_move) else {
            continue;
        };

        let inserted = insert_item(host, to_items, &to_move, false, to_handler);
        if inserted > 0 {
            from_handler.remove_item(from_items, slot, inserted);
            moved += inserted;
        }
    }

    moved
}
