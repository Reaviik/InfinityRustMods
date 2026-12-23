//! `WrappedHandler` (de noeppi_noeppi, LibX): visao restrita de um inventario
//! com predicados de insercao/extracao por slot.
//!
//! No Java ele embrulha um `ItemStacksResourceHandler`; aqui ele opera sobre a
//! slice de itens da block entity (sem implementar `ResourceHandler`, pois os
//! predicados nao tem interior mutability para serem expostos como capability).

use std::sync::Arc;

use mod_api::{Host, ItemResource, ItemStack};

use crate::utils::{copy_with_count, effective_max_stack_size};

pub type IndexModifier = Arc<dyn Fn(usize, &ItemResource, u32) + Send + Sync>;
pub type SlotPredicate = Arc<dyn Fn(usize) -> bool + Send + Sync>;
pub type InsertPredicate = Arc<dyn Fn(usize, &ItemStack) -> bool + Send + Sync>;

pub struct WrappedHandler {
    size: usize,
    slot_modifier: Option<IndexModifier>,
    extract: SlotPredicate,
    insert: InsertPredicate,
}

impl std::fmt::Debug for WrappedHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WrappedHandler")
            .field("size", &self.size)
            .field("slot_modifier", &self.slot_modifier.is_some())
            .finish_non_exhaustive()
    }
}

impl WrappedHandler {
    /// `new WrappedHandler(itemHandler, slotModifier, extract, insert)`.
    pub fn new(
        size: usize,
        slot_modifier: Option<IndexModifier>,
        extract: SlotPredicate,
        insert: InsertPredicate,
    ) -> Self {
        Self {
            size,
            slot_modifier,
            extract,
            insert,
        }
    }

    /// `getSlots()`.
    pub fn get_slots(&self) -> usize {
        self.size
    }

    /// `getStackInSlot(slot)`.
    pub fn get_stack_in_slot<'a>(
        &self,
        items: &'a [Option<ItemStack>],
        slot: usize,
    ) -> Option<&'a ItemStack> {
        if slot < self.size {
            items.get(slot).and_then(Option::as_ref)
        } else {
            None
        }
    }

    /// `setStackInSlot(slot, stack)`: com `slotModifier`, chama o modificador
    /// (`set(slot, resource, count)`) e tambem grava na slice; sem ele, grava
    /// direto (equivalente a limpar o slot e inserir o novo item).
    pub fn set_stack_in_slot(
        &self,
        items: &mut [Option<ItemStack>],
        slot: usize,
        stack: Option<ItemStack>,
    ) {
        if slot >= self.size || slot >= items.len() {
            return;
        }
        let stack = stack.filter(|stack| stack.count() > 0);
        if let Some(modifier) = &self.slot_modifier {
            match stack.as_ref() {
                Some(stack) => {
                    let resource = ItemResource::of(stack);
                    modifier(slot, &resource, stack.count());
                }
                None => {
                    if let Some(current) = items[slot].as_ref() {
                        let resource = ItemResource::of(current);
                        modifier(slot, &resource, 0);
                    }
                }
            }
        }
        items[slot] = stack;
    }

    /// `insertItem(slot, stack, simulate)`. Retorna o que nao foi inserido
    /// (`None` se tudo foi inserido).
    pub fn insert_item(
        &self,
        host: &dyn Host,
        items: &mut [Option<ItemStack>],
        slot: usize,
        stack: &ItemStack,
        simulate: bool,
    ) -> Option<ItemStack> {
        if !(self.insert)(slot, stack) {
            return Some(stack.clone());
        }
        if slot >= self.size || slot >= items.len() {
            return Some(stack.clone());
        }

        let amount = stack.count();
        let current = items[slot].clone();
        let current_amount = current.as_ref().map_or(0, ItemStack::count);

        if !simulate {
            let compatible = current
                .as_ref()
                .is_none_or(|current| current.is_stackable_with(stack));
            if !compatible {
                return Some(stack.clone());
            }
            let capacity = self
                .get_slot_limit(host, items, slot)
                .min(effective_max_stack_size(host, stack));
            let space = capacity.saturating_sub(current_amount);
            let to_insert = amount.min(space);
            if to_insert == 0 {
                return Some(stack.clone());
            }
            if current.is_none() {
                items[slot] = copy_with_count(stack, to_insert);
            } else if let Some(current) = items[slot].as_mut() {
                let _ = current.grow(to_insert);
            }
            if to_insert >= amount {
                return None;
            }
            return copy_with_count(stack, amount - to_insert);
        }

        let resource = ItemResource::of(stack);
        let same = current
            .as_ref()
            .is_none_or(|current| current.is_stackable_with(resource.as_stack()));
        if current_amount == 0 || same {
            let capacity = self
                .get_slot_limit(host, items, slot)
                .min(effective_max_stack_size(host, stack));
            let can_insert = amount.min(capacity.saturating_sub(current_amount));
            if can_insert >= amount {
                return None;
            }
            return copy_with_count(stack, amount - can_insert);
        }
        Some(stack.clone())
    }

    /// `extractItem(slot, amount, simulate)`. Retorna o extraido (`None` se nada).
    pub fn extract_item(
        &self,
        items: &mut [Option<ItemStack>],
        slot: usize,
        amount: u32,
        simulate: bool,
    ) -> Option<ItemStack> {
        if !(self.extract)(slot) {
            return None;
        }
        if slot >= self.size || slot >= items.len() {
            return None;
        }
        let current = items[slot].as_ref()?;
        let current_amount = current.count();
        let extracted = amount.min(current_amount);
        if extracted == 0 {
            return None;
        }
        let result = copy_with_count(current, extracted)?;
        if !simulate {
            let remaining = current_amount - extracted;
            if remaining == 0 {
                items[slot] = None;
            } else if let Some(current) = items[slot].as_mut() {
                let _ = current.set_count(remaining);
            }
        }
        Some(result)
    }

    /// `getSlotLimit(slot)`: capacidade do slot (no Java com `ItemResource.EMPTY`).
    pub fn get_slot_limit(
        &self,
        host: &dyn Host,
        items: &[Option<ItemStack>],
        slot: usize,
    ) -> u32 {
        match items.get(slot).and_then(Option::as_ref) {
            Some(stack) => effective_max_stack_size(host, stack),
            None => 64,
        }
    }

    /// `isItemValid(slot, stack)`: `insert.test(slot, stack) && handler.isValid(slot, resource)`.
    pub fn is_item_valid(
        &self,
        host: &dyn Host,
        items: &[Option<ItemStack>],
        slot: usize,
        stack: &ItemStack,
    ) -> bool {
        if !(self.insert)(slot, stack) {
            return false;
        }
        if slot >= self.size {
            return false;
        }
        match items.get(slot).and_then(Option::as_ref) {
            Some(current) => current.is_stackable_with(stack),
            None => stack.count() <= effective_max_stack_size(host, stack),
        }
    }
}
