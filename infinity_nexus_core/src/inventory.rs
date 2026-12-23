//! Inventario vinculado (NeoForge: `LinkedInventory`): insere itens em um bloco
//! vizinho configurado por `"{x=0,y=0,z=0,face=up}"`.

use mod_api::{
    Direction, HostTransaction, ItemResource, ItemStack, LevelRef, ResourceHandler, ServerHost,
    ITEMS,
};

use crate::handler::RestrictedItemStackHandler;
use crate::utils::{copy_with_count, effective_max_stack_size, ModUtils};

/// Converte a string `"{x=..,y=..,z=..,face=..}"` em posicao e direcao.
/// `None` se a string nao estiver no formato esperado ou tiver numero invalido.
pub fn parse_linked_pos(name: &str) -> Option<([i32; 3], Direction)> {
    let inner = name.strip_prefix('{')?.strip_suffix('}')?;
    let mut x = 0;
    let mut y = 0;
    let mut z = 0;
    let mut face = "up";
    for part in inner.split(',') {
        let mut key_value = part.split('=');
        let key = key_value.next()?.trim();
        let value = key_value.next()?.trim();
        if key_value.next().is_some() {
            continue;
        }
        match key {
            "x" => x = value.parse::<i32>().ok()?,
            "y" => y = value.parse::<i32>().ok()?,
            "z" => z = value.parse::<i32>().ok()?,
            "face" => face = value,
            _ => {}
        }
    }
    Some(([x, y, z], get_linked_side(face)))
}

/// `getLinkedSide(side)`: direcao da face (desconhecida vira `Up`).
pub fn get_linked_side(side: &str) -> Direction {
    ModUtils::get_push_direction(&side.to_lowercase())
}

/// `canLink(blockEntity)`: no Java `pos.distSqr(pos) < 100` (sempre verdadeiro);
/// aqui equivale a existir block entity na posicao.
pub fn can_link(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> bool {
    host.block_entity_identity(level, pos).is_some()
}

/// `tryInsertItem(targetHandler, stack, face)`: insere no primeiro slot que
/// aceita o recurso. Retorna o que sobrou (`None` se tudo foi inserido).
fn try_insert_item(
    host: &mut dyn ServerHost,
    target: &dyn ResourceHandler<ItemResource>,
    stack: &ItemStack,
    _face: Direction,
) -> Option<ItemStack> {
    if stack.count() == 0 {
        return Some(stack.clone());
    }

    let mut remaining = Some(stack.clone());
    let size = target.size(host);
    for slot in 0..size {
        let Some(rem) = remaining.as_ref() else {
            break;
        };
        let resource = ItemResource::of(rem);
        if !target.is_valid(host, slot, &resource) {
            continue;
        }
        let current_amount = target.amount(host, slot);
        let capacity = target.capacity(host, slot, &resource);
        let space = capacity.saturating_sub(current_amount);
        if space == 0 {
            continue;
        }
        let to_insert = rem.count().min(space);
        let inserted = host
            .transaction(|host, tx| -> Result<u32, ()> {
                let inserted = target.insert(host, tx, slot, &resource, to_insert);
                if inserted > 0 { Ok(inserted) } else { Err(()) }
            })
            .unwrap_or(0);
        if inserted > 0 {
            remaining = remaining.and_then(|stack| stack.shrink(inserted));
        }
    }
    remaining
}

/// `tryInsertItemIntoSlot(targetHandler, slot, stack, face)` (auxiliar privado
/// no Java; exposto aqui).
pub fn try_insert_item_into_slot(
    host: &dyn mod_api::Host,
    items: &mut [Option<ItemStack>],
    target_handler: &RestrictedItemStackHandler,
    slot: usize,
    stack: &ItemStack,
    face: Option<Direction>,
) -> Option<ItemStack> {
    if stack.count() == 0 || slot >= target_handler.size() {
        return Some(stack.clone());
    }
    if !target_handler.can_place_item_through_face(slot, stack, face) {
        return Some(stack.clone());
    }
    if !target_handler.can_place_item(slot, stack) {
        return Some(stack.clone());
    }
    let current_count = target_handler.get_item(items, slot).map_or(0, ItemStack::count);
    let max_stack = target_handler
        .get_max_stack_size()
        .min(effective_max_stack_size(host, stack));
    let space = max_stack as i64 - current_count as i64;
    if space <= 0 {
        return Some(stack.clone());
    }
    let to_insert = (stack.count() as i64).min(space) as u32;
    if target_handler.get_item(items, slot).is_none() {
        target_handler.set_item(items, slot, copy_with_count(stack, to_insert));
    } else if let Some(current) = items[slot].as_mut() {
        let _ = current.grow(to_insert);
    }
    target_handler.notify_changed();
    if stack.count() > to_insert {
        copy_with_count(stack, stack.count() - to_insert)
    } else {
        None
    }
}

/// `LinkedInventory.insertItem(name, level, stack, itemHandler, OUTPUT_SLOT)`.
/// Insere `stack` no inventario vinculado; se nao couber tudo, tenta mover um
/// dos slots de saida da maquina de origem.
pub fn insert_item(
    host: &mut dyn ServerHost,
    name: &str,
    level: LevelRef,
    stack: &ItemStack,
    items: &mut [Option<ItemStack>],
    item_handler: &RestrictedItemStackHandler,
    output_slots: &[usize],
) -> bool {
    let Some((pos, face)) = parse_linked_pos(name) else {
        return false;
    };

    if !can_link(host, level, pos) {
        return false;
    }

    let Some(target) = level.capability(host, &ITEMS, pos, Some(face)) else {
        return false;
    };

    let mut success = false;

    // Primeiro tenta inserir o item diretamente.
    let remaining = try_insert_item(host, &*target, stack, face);
    if remaining.is_none() {
        success = true;
    }

    // Se nao conseguiu inserir tudo, tenta transferir dos slots de saida.
    if !success {
        for &output_slot in output_slots {
            let Some(output_item) = item_handler.get_item(items, output_slot).cloned() else {
                continue;
            };
            if output_item.count() == 0 {
                continue;
            }
            let transferred = try_insert_item(host, &*target, &output_item, face);
            // O Java verifica `!transferred.isEmpty()` (invertido, podendo duplicar
            // ou apagar itens). Aqui removemos exatamente o que foi inserido.
            let inserted = match transferred {
                None => output_item.count(),
                Some(left) => output_item.count().saturating_sub(left.count()),
            };
            if inserted > 0 {
                item_handler.remove_item(items, output_slot, inserted);
                success = true;
                break;
            }
        }
    }
    success
}

/// `LinkedInventory.insertItemDirect(targetHandler, stack)`: insere sem
/// verificacao de face, no primeiro slot que aceita.
pub fn insert_item_direct(
    host: &mut dyn ServerHost,
    items: &mut [Option<ItemStack>],
    target_handler: &RestrictedItemStackHandler,
    stack: &ItemStack,
) -> bool {
    if stack.count() == 0 {
        return false;
    }

    let mut remaining = Some(stack.clone());
    for slot in 0..target_handler.size() {
        let Some(rem) = remaining.as_ref() else {
            break;
        };
        if !target_handler.can_place_item(slot, rem) {
            continue;
        }
        let current_count = target_handler.get_item(items, slot).map_or(0, ItemStack::count);
        let space = target_handler.get_max_stack_size() as i64 - current_count as i64;
        if space <= 0 {
            continue;
        }
        let to_insert = (rem.count() as i64).min(space) as u32;
        if target_handler.get_item(items, slot).is_none() {
            target_handler.set_item(items, slot, copy_with_count(rem, to_insert));
        } else if let Some(current) = items[slot].as_mut() {
            let _ = current.grow(to_insert);
        }
        remaining = remaining.and_then(|stack| stack.shrink(to_insert));
        target_handler.notify_changed();
    }

    let _ = host;
    remaining.is_none()
}

/// `LinkedInventory.extractItemDirect(handler, slot, amount)`.
pub fn extract_item_direct(
    items: &mut [Option<ItemStack>],
    handler: &RestrictedItemStackHandler,
    slot: usize,
    amount: u32,
) -> Option<ItemStack> {
    if slot >= handler.size() {
        return None;
    }
    handler.remove_item(items, slot, amount)
}

/// `LinkedInventory.containsItem(handler, stack)`.
pub fn contains_item(
    items: &[Option<ItemStack>],
    handler: &RestrictedItemStackHandler,
    stack: &ItemStack,
) -> bool {
    if stack.count() == 0 {
        return false;
    }
    for slot in 0..handler.size() {
        if let Some(slot_stack) = handler.get_item(items, slot) {
            if slot_stack.count() > 0 && slot_stack.is_stackable_with(stack) {
                return true;
            }
        }
    }
    false
}

/// `LinkedInventory.countItem(handler, stack)`.
pub fn count_item(
    items: &[Option<ItemStack>],
    handler: &RestrictedItemStackHandler,
    stack: &ItemStack,
) -> u32 {
    if stack.count() == 0 {
        return 0;
    }
    let mut count = 0;
    for slot in 0..handler.size() {
        if let Some(slot_stack) = handler.get_item(items, slot) {
            if slot_stack.count() > 0 && slot_stack.is_stackable_with(stack) {
                count += slot_stack.count();
            }
        }
    }
    count
}
