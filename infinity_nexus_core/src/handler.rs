//! Inventario restrito (NeoForge: `RestrictedItemStackHandler`).
//!
//! No Horizon os itens de uma block entity vivem em `ModBlockEntityFields.items`;
//! este tipo guarda apenas a politica/configuracao e opera sobre a slice de itens
//! recebida em cada chamada.

use std::sync::Arc;

use mod_api::{Direction, Host, ItemKey, ItemResource, ItemStack, ModContainer};

use crate::utils::{copy_with_count, effective_max_stack_size};

pub type ResourceFilter = Arc<dyn Fn(&ItemResource) -> bool + Send + Sync>;
pub type SlotValidator = Arc<dyn Fn(usize, &ItemResource) -> bool + Send + Sync>;
pub type SlotPlacementValidator = Arc<dyn Fn(usize, &ItemStack) -> bool + Send + Sync>;
pub type ChangeCallback = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub struct RestrictedItemStackHandler {
    size: usize,
    restricted_insert: Vec<usize>,
    restricted_extract: Vec<usize>,
    allowed_filter: ResourceFilter,
    slots_for_face: [Vec<usize>; 6],
    on_change: ChangeCallback,
    slot_validator: SlotValidator,
    slot_placement_validator: SlotPlacementValidator,
}

impl std::fmt::Debug for RestrictedItemStackHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RestrictedItemStackHandler")
            .field("size", &self.size)
            .field("restricted_insert", &self.restricted_insert)
            .field("restricted_extract", &self.restricted_extract)
            .field("slots_for_face", &self.slots_for_face)
            .finish_non_exhaustive()
    }
}

/// Descarta o handler dentro do proprio core.
///
/// No link do grupo wasm o glue de drop dos `Arc<dyn Fn...>` dos callbacks e
/// simbolo interno do core (`horizon.private`), entao um addon nao consegue
/// descartar o handler no proprio wasm: ele constroi via `new` e entrega aqui.
pub fn release_handler(handler: RestrictedItemStackHandler) {
    drop(std::hint::black_box(handler));
}
impl RestrictedItemStackHandler {
    /// `new RestrictedItemStackHandler(size)`: sem restricoes e filtro sempre verdadeiro.
    pub fn new(size: usize) -> Self {
        Self::with_restrictions(size, &[], &[], None)
    }

    /// `new RestrictedItemStackHandler(size, restrictedInsertSlots, restrictedExtractSlots, allowedFilter)`.
    pub fn with_restrictions(
        size: usize,
        restricted_insert: &[usize],
        restricted_extract: &[usize],
        allowed_filter: Option<ResourceFilter>,
    ) -> Self {
        let all_slots: Vec<usize> = (0..size).collect();
        let mut slots_for_face: [Vec<usize>; 6] = std::array::from_fn(|_| Vec::new());
        for face in &mut slots_for_face {
            *face = all_slots.clone();
        }
        Self {
            size,
            restricted_insert: restricted_insert.to_vec(),
            restricted_extract: restricted_extract.to_vec(),
            allowed_filter: allowed_filter
                .unwrap_or_else(|| Arc::new(|_resource: &ItemResource| true)),
            slots_for_face,
            on_change: Arc::new(|| {}),
            slot_validator: Arc::new(|_slot, _resource| true),
            slot_placement_validator: Arc::new(|_slot, _stack| true),
        }
    }

    /// `setSlotsForFace(direction, slots)`.
    pub fn set_slots_for_face(&mut self, direction: Direction, slots: &[usize]) {
        self.slots_for_face[direction as usize] = slots.to_vec();
    }

    /// `setSlotValidator(validator)`.
    pub fn set_slot_validator(&mut self, validator: SlotValidator) {
        self.slot_validator = validator;
    }

    /// `setSlotPlacementValidator(validator)`.
    pub fn set_slot_placement_validator(&mut self, validator: SlotPlacementValidator) {
        self.slot_placement_validator = validator;
    }

    /// `setOnChangeCallback(callback)`.
    pub fn set_on_change(&mut self, callback: ChangeCallback) {
        self.on_change = callback;
    }

    /// `getContainerSize()`.
    pub fn size(&self) -> usize {
        self.size
    }

    /// `getContainerSize()` (alias com o nome do Java).
    pub fn container_size(&self) -> usize {
        self.size
    }

    /// `getMaxStackSize()`: 64.
    pub fn get_max_stack_size(&self) -> u32 {
        64
    }

    /// `isSlotRestrictedForInsert(slot)`.
    pub fn is_slot_restricted_for_insert(&self, slot: usize) -> bool {
        self.restricted_insert.contains(&slot)
    }

    /// `isSlotRestrictedForExtract(slot)`.
    pub fn is_slot_restricted_for_extract(&self, slot: usize) -> bool {
        self.restricted_extract.contains(&slot)
    }

    /// `getSlotsForFace(direction)`.
    pub fn get_slots_for_face(&self, direction: Direction) -> &[usize] {
        &self.slots_for_face[direction as usize]
    }

    /// `insertItem(slot, stack, transaction, simulate, fromAutomation)`.
    /// Retorna o que nao foi inserido (`None` se tudo foi inserido).
    pub fn insert_item(
        &self,
        host: &dyn Host,
        items: &mut [Option<ItemStack>],
        slot: usize,
        stack: &ItemStack,
        simulate: bool,
        from_automation: bool,
    ) -> Option<ItemStack> {
        if from_automation && self.is_slot_restricted_for_insert(slot) {
            return Some(stack.clone());
        }

        let resource = ItemResource::of(stack);
        if !(self.allowed_filter)(&resource) || !(self.slot_validator)(slot, &resource) {
            return Some(stack.clone());
        }

        if slot >= items.len() {
            return Some(stack.clone());
        }

        let current_count = items[slot].as_ref().map_or(0, ItemStack::count);
        let max_stack_size = self
            .get_max_stack_size()
            .min(effective_max_stack_size(host, stack));
        let space_available = max_stack_size as i64 - current_count as i64;
        if space_available <= 0 {
            return Some(stack.clone());
        }

        let amount_to_insert = (stack.count() as i64).min(space_available) as u32;

        if !simulate {
            if items[slot].is_none() {
                items[slot] = copy_with_count(stack, amount_to_insert);
            } else if let Some(current) = items[slot].as_mut() {
                let _ = current.grow(amount_to_insert);
            }
            self.notify_changed();
        }

        if stack.count() > amount_to_insert {
            copy_with_count(stack, stack.count() - amount_to_insert)
        } else {
            None
        }
    }

    /// `extractItem(slot, amount, transaction, simulate, fromAutomation)`.
    pub fn extract_item(
        &self,
        items: &mut [Option<ItemStack>],
        slot: usize,
        amount: u32,
        simulate: bool,
        from_automation: bool,
    ) -> Option<ItemStack> {
        if from_automation && self.is_slot_restricted_for_extract(slot) {
            return None;
        }

        let current = items.get(slot)?.as_ref()?;
        let amount_to_extract = amount.min(current.count());
        if amount_to_extract == 0 {
            // Java: `copyWithCount(0)` devolve EMPTY, `shrink(0)` nao muda e
            // `onContentsChanged(slot)` ainda roda fora de simulacao.
            if !simulate {
                self.notify_changed();
            }
            return None;
        }

        if !simulate {
            let extracted = copy_with_count(current, amount_to_extract)?;
            let remaining = current.count() - amount_to_extract;
            if remaining == 0 {
                items[slot] = None;
            } else if let Some(current) = items[slot].as_mut() {
                let _ = current.set_count(remaining);
            }
            self.notify_changed();
            return Some(extracted);
        }

        copy_with_count(current, amount_to_extract)
    }

    /// `canPlaceItemThroughFace(slot, stack, direction)`.
    pub fn can_place_item_through_face(
        &self,
        slot: usize,
        stack: &ItemStack,
        direction: Option<Direction>,
    ) -> bool {
        if self.is_slot_restricted_for_insert(slot) {
            return false;
        }

        let resource = ItemResource::of(stack);
        if !(self.allowed_filter)(&resource) || !(self.slot_validator)(slot, &resource) {
            return false;
        }

        let Some(direction) = direction else {
            return false;
        };
        let available_slots = &self.slots_for_face[direction as usize];
        if available_slots.contains(&slot) {
            return self.can_place_item(slot, stack);
        }
        false
    }

    /// `canTakeItemThroughFace(slot, stack, direction)` (o stack e ignorado no Java).
    pub fn can_take_item_through_face(&self, slot: usize, direction: Option<Direction>) -> bool {
        if self.is_slot_restricted_for_extract(slot) {
            return false;
        }

        let Some(direction) = direction else {
            return false;
        };
        self.slots_for_face[direction as usize].contains(&slot)
    }

    /// `isEmpty()`.
    pub fn is_empty(&self, items: &[Option<ItemStack>]) -> bool {
        items
            .iter()
            .all(|stack| stack.as_ref().is_none_or(|stack| stack.count() == 0))
    }

    /// `getItem(slot)`.
    pub fn get_item<'a>(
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

    /// `removeItem(slot, amount)`.
    pub fn remove_item(
        &self,
        items: &mut [Option<ItemStack>],
        slot: usize,
        amount: u32,
    ) -> Option<ItemStack> {
        let current = items.get(slot)?.as_ref()?;
        let amount_to_remove = amount.min(current.count());
        if amount_to_remove == 0 {
            // Java: `copyWithCount(0)` devolve EMPTY, `shrink(0)` nao muda e
            // `onContentsChanged(slot)` ainda roda em slot nao vazio.
            self.notify_changed();
            return None;
        }
        let removed = copy_with_count(current, amount_to_remove)?;
        let remaining = current.count() - amount_to_remove;
        if remaining == 0 {
            items[slot] = None;
        } else if let Some(current) = items[slot].as_mut() {
            let _ = current.set_count(remaining);
        }
        self.notify_changed();
        Some(removed)
    }

    /// `removeItemNoUpdate(slot)`.
    pub fn remove_item_no_update(
        &self,
        items: &mut [Option<ItemStack>],
        slot: usize,
    ) -> Option<ItemStack> {
        if slot < self.size {
            items.get_mut(slot).and_then(Option::take)
        } else {
            None
        }
    }

    /// `setItem(slot, stack)`.
    pub fn set_item(
        &self,
        items: &mut [Option<ItemStack>],
        slot: usize,
        stack: Option<ItemStack>,
    ) {
        if slot < self.size && slot < items.len() {
            items[slot] = stack.filter(|stack| stack.count() > 0);
            self.notify_changed();
        }
    }

    /// `setChanged()`.
    pub fn notify_changed(&self) {
        (self.on_change)();
    }

    /// `canPlaceItem(slot, stack)`.
    pub fn can_place_item(&self, slot: usize, stack: &ItemStack) -> bool {
        let resource = ItemResource::of(stack);
        (self.allowed_filter)(&resource)
            && (self.slot_validator)(slot, &resource)
            && (self.slot_placement_validator)(slot, stack)
    }

    /// `clearContent()`.
    pub fn clear_content(&self, items: &mut [Option<ItemStack>]) {
        for index in 0..self.size.min(items.len()) {
            items[index] = None;
        }
        self.notify_changed();
    }

    /// `countItem(item)`.
    pub fn count_item(&self, items: &[Option<ItemStack>], item: ItemKey) -> u32 {
        items
            .iter()
            .filter_map(Option::as_ref)
            .filter(|stack| stack.count() > 0 && stack.item() == item)
            .map(ItemStack::count)
            .sum()
    }

    /// Declaracao `ModContainer` para o `Registrar::block_container`, com as
    /// faces/inputs/outputs configurados neste handler.
    pub fn build_container(&self) -> ModContainer {
        let inputs = (0..self.size)
            .filter(|slot| !self.is_slot_restricted_for_insert(*slot))
            .collect();
        let outputs = (0..self.size)
            .filter(|slot| !self.is_slot_restricted_for_extract(*slot))
            .collect();
        ModContainer {
            slots: self.size,
            faces: self.slots_for_face.clone(),
            inputs,
            outputs,
            menu: None,
            ..Default::default()
        }
    }
}
