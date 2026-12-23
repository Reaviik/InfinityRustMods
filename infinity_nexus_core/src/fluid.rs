//! Fluidos (NeoForge: `FluidUtils`).
//!
//! Tanques de blocos sao `ResourceHandler<FluidResource>` (`FLUIDS`); itens
//! com fluido expoem `ITEM_FLUIDS` num `ItemPlace`. Como no Horizon um item de
//! um slot nao e um `ItemPlace`, transferencias item <-> tanque usam um
//! `scratch_slots` dentro de transacao e gravam a stack alterada de volta na
//! slice do inventario.

use mod_api::{
    Capability, FluidResource, FluidStack, Host, HostTransaction, ITEM_FLUIDS, ItemKey, ItemPlace,
    ItemStack, LevelRef, ResourceHandler, ServerHost, FLUIDS,
};

use crate::handler::RestrictedItemStackHandler;
use crate::utils::{copy_with_count, effective_max_stack_size, resolve_item_key};

const BUCKET_VOLUME: u32 = 1000;
const EMPTY_BUCKET_ID: &str = "minecraft:bucket";

fn bucket_key(host: &dyn Host) -> Option<ItemKey> {
    resolve_item_key(host, EMPTY_BUCKET_ID)
}

/// `stack.getItem() instanceof BucketItem` (inclui o balde vazio).
fn is_bucket_item(host: &dyn Host, item: ItemKey) -> bool {
    bucket_key(host) == Some(item) || host.bucket_fluid(item).is_some()
}

/// Grava na slice a stack alterada pela capability do item.
///
/// O Java modifica o `ItemStack` do slot no lugar (a pilha inteira); aqui a
/// transferencia roda sobre uma copia de 1 item em `scratch_slots` e o
/// resultado e aplicado a pilha toda, mantendo a contagem original.
fn apply_changed_item(
    items: &mut [Option<ItemStack>],
    handler: &RestrictedItemStackHandler,
    input_slot: usize,
    original: &ItemStack,
    changed: Option<ItemStack>,
) {
    let count = original.count();
    match changed {
        None => {
            handler.remove_item(items, input_slot, 1);
        }
        Some(changed) => {
            handler.set_item(items, input_slot, copy_with_count(&changed, count));
        }
    }
}

/// Recurso de fluido "qualquer" para consultar capacidade de um tanque vazio
/// (no Java: `FluidResource.EMPTY`).
fn placeholder_fluid_resource(host: &dyn Host) -> Option<FluidResource> {
    let water = host.fluid_key("minecraft:water")?;
    Some(FluidResource::of(&FluidStack::new(water, 1)))
}

/// `FluidUtils.isFluidHandlerItem(stack)`.
pub fn is_fluid_handler_item(host: &mut dyn ServerHost, place: &ItemPlace) -> bool {
    place.capability(host, &ITEM_FLUIDS).is_some()
}

/// `FluidUtils.isSameFluid(fluid1, fluid2)`: `fluid1.getFluid().isSame(fluid2.getFluid())`.
pub fn is_same_fluid(fluid1: &FluidStack, fluid2: &FluidStack) -> bool {
    fluid1.fluid == fluid2.fluid
}

/// `FluidUtils.canTankAcceptFluid(tank, stack)`.
pub fn can_tank_accept_fluid(
    host: &mut dyn ServerHost,
    tank: &dyn ResourceHandler<FluidResource>,
    stack: &FluidStack,
) -> bool {
    tank.is_valid(host, 0, &FluidResource::of(stack))
}

/// `FluidUtils.getFluidItemHandler(stack)`.
pub fn get_fluid_item_handler(
    host: &mut dyn ServerHost,
    place: &ItemPlace,
) -> Option<Capability<dyn ResourceHandler<FluidResource>>> {
    place.stack(host)?;
    place.capability(host, &ITEM_FLUIDS)
}

/// `FluidUtils.transferFromItemToTank(tank, itemHandler, outputFluidSlot, inputFluidSlot)`.
/// Retorna a quantidade transferida (mB).
pub fn transfer_from_item_to_tank(
    host: &mut dyn ServerHost,
    tank: &dyn ResourceHandler<FluidResource>,
    items: &mut [Option<ItemStack>],
    output_fluid_slot: usize,
    input_fluid_slot: usize,
    handler: &RestrictedItemStackHandler,
) -> u32 {
    let Some(input_stack) = handler.get_item(items, input_fluid_slot).cloned() else {
        return 0;
    };
    if is_bucket_item(&*host, input_stack.item()) {
        return drain_bucket_to_tank(
            host,
            tank,
            items,
            input_fluid_slot,
            output_fluid_slot,
            handler,
        );
    }

    let Some(one) = copy_with_count(&input_stack, 1) else {
        return 0;
    };

    let outcome = host.transaction(|host, tx| -> Result<(Option<ItemStack>, u32), ()> {
        let place = host
            .scratch_slots(tx, one.clone())
            .map_err(|_| ())?
            .ok_or(())?;
        let fluid_handler = get_fluid_item_handler(host, &place).ok_or(())?;

        let fluid_resource = fluid_handler.resource(host, 0).ok_or(())?;
        let available = fluid_handler.amount(host, 0);
        if available == 0 {
            return Err(());
        }

        let tank_space = tank
            .capacity(host, 0, &fluid_resource)
            .saturating_sub(tank.amount(host, 0));
        let transfer_amount = available.min(tank_space);
        if transfer_amount == 0 {
            return Err(());
        }

        let simulated_insert = tank.insert(host, tx, 0, &fluid_resource, transfer_amount);
        if simulated_insert == 0 {
            return Err(());
        }

        let drained = fluid_handler.extract(host, tx, 0, &fluid_resource, simulated_insert);
        if drained > 0 {
            let inserted = tank.insert(host, tx, 0, &fluid_resource, drained);
            if inserted > 0 {
                let (first, _second) = host.scratch_take_slots(tx, &place).ok_or(())?;
                return Ok((first, inserted));
            }
        }
        Err(())
    });

    match outcome {
        Ok((first, inserted)) if inserted > 0 => {
            apply_changed_item(items, handler, input_fluid_slot, &input_stack, first);
            inserted
        }
        _ => 0,
    }
}

/// `FluidUtils.transferFromTankToItem(tank, itemHandler, outputFluidSlot, inputFluidSlot)`.
/// Retorna a quantidade transferida (mB).
pub fn transfer_from_tank_to_item(
    host: &mut dyn ServerHost,
    tank: &dyn ResourceHandler<FluidResource>,
    items: &mut [Option<ItemStack>],
    output_fluid_slot: usize,
    input_fluid_slot: usize,
    handler: &RestrictedItemStackHandler,
) -> u32 {
    let Some(input_stack) = handler.get_item(items, input_fluid_slot).cloned() else {
        return 0;
    };
    if is_bucket_item(&*host, input_stack.item()) {
        fill_bucket_from_tank(
            host,
            tank,
            items,
            input_fluid_slot,
            output_fluid_slot,
            handler,
        );
        return 0;
    }

    let Some(one) = copy_with_count(&input_stack, 1) else {
        return 0;
    };

    let outcome = host.transaction(|host, tx| -> Result<(Option<ItemStack>, u32), ()> {
        let place = host
            .scratch_slots(tx, one.clone())
            .map_err(|_| ())?
            .ok_or(())?;
        let fluid_handler = get_fluid_item_handler(host, &place).ok_or(())?;

        let tank_fluid = tank.resource(host, 0).ok_or(())?;
        let tank_amount = tank.amount(host, 0);
        if tank_amount == 0 {
            return Err(());
        }

        let item_space = fluid_handler
            .capacity(host, 0, &tank_fluid)
            .saturating_sub(fluid_handler.amount(host, 0));
        let transfer_amount = tank_amount.min(item_space);
        if transfer_amount == 0 {
            return Err(());
        }

        let simulated_extract = tank.extract(host, tx, 0, &tank_fluid, transfer_amount);
        if simulated_extract == 0 {
            return Err(());
        }

        let drained = tank.extract(host, tx, 0, &tank_fluid, simulated_extract);
        if drained > 0 {
            let inserted = fluid_handler.insert(host, tx, 0, &tank_fluid, drained);
            if inserted > 0 {
                let (first, _second) = host.scratch_take_slots(tx, &place).ok_or(())?;
                return Ok((first, inserted));
            }
        }
        Err(())
    });

    match outcome {
        Ok((first, inserted)) if inserted > 0 => {
            apply_changed_item(items, handler, input_fluid_slot, &input_stack, first);
            inserted
        }
        _ => 0,
    }
}

/// `FluidUtils.fillBucketFromTank(tank, itemHandler, bucketSlot, outputSlot)`.
pub fn fill_bucket_from_tank(
    host: &mut dyn ServerHost,
    tank: &dyn ResourceHandler<FluidResource>,
    items: &mut [Option<ItemStack>],
    bucket_slot: usize,
    output_slot: usize,
    handler: &RestrictedItemStackHandler,
) -> u32 {
    let Some(tank_fluid) = tank.resource(host, 0) else {
        return 0;
    };
    if tank.amount(host, 0) < BUCKET_VOLUME {
        return 0;
    }

    let Some(bucket) = handler.get_item(items, bucket_slot).cloned() else {
        return 0;
    };
    let Some(empty_bucket) = bucket_key(&*host) else {
        return 0;
    };
    if bucket.item() != empty_bucket || bucket.count() < 1 {
        return 0;
    }

    let Some(fluid_key) = tank_fluid.fluid().key() else {
        return 0;
    };
    let fluid_id = fluid_key.id(&*host);
    let Some(filled_key) = host.fluid_bucket(&fluid_id) else {
        return 0;
    };
    let filled_bucket = ItemStack::of(filled_key);

    if let Some(output_stack) = handler.get_item(items, output_slot) {
        if output_stack.item() != filled_key
            || output_stack.count() >= effective_max_stack_size(&*host, output_stack)
        {
            return 0;
        }
    }

    let outcome = host.transaction(|host, tx| -> Result<u32, ()> {
        let drained = tank.extract(host, tx, 0, &tank_fluid, BUCKET_VOLUME);
        if drained > 0 {
            handler.extract_item(items, bucket_slot, 1, false, false);
            if handler.get_item(items, output_slot).is_none() {
                handler.insert_item(host, items, output_slot, &filled_bucket, false, false);
            } else if let Some(output_stack) = items.get_mut(output_slot).and_then(Option::as_mut)
            {
                let _ = output_stack.grow(1);
                handler.notify_changed();
            }
            Ok(BUCKET_VOLUME)
        } else {
            Err(())
        }
    });

    outcome.unwrap_or(0)
}

/// `FluidUtils.drainBucketToTank(tank, itemHandler, bucketSlot, outputSlot)`.
pub fn drain_bucket_to_tank(
    host: &mut dyn ServerHost,
    tank: &dyn ResourceHandler<FluidResource>,
    items: &mut [Option<ItemStack>],
    bucket_slot: usize,
    output_slot: usize,
    handler: &RestrictedItemStackHandler,
) -> u32 {
    let Some(bucket) = handler.get_item(items, bucket_slot).cloned() else {
        return 0;
    };
    if bucket.count() == 0 {
        return 0;
    }
    let Some(fluid_key) = host.bucket_fluid(bucket.item()) else {
        return 0;
    };
    let fluid_stack = FluidStack::new(fluid_key, BUCKET_VOLUME);
    let fluid_resource = FluidResource::of(&fluid_stack);

    let tank_space = tank
        .capacity(host, 0, &fluid_resource)
        .saturating_sub(tank.amount(host, 0));
    if tank_space < BUCKET_VOLUME {
        return 0;
    }

    if let Some(current) = tank.resource(host, 0) {
        let current_stack = current.to_stack(tank.amount(host, 0));
        if !is_same_fluid(&fluid_stack, &current_stack) {
            return 0;
        }
    }

    let Some(empty_bucket) = bucket_key(&*host) else {
        return 0;
    };
    if let Some(output_stack) = handler.get_item(items, output_slot) {
        if output_stack.item() != empty_bucket
            || output_stack.count() >= effective_max_stack_size(&*host, output_stack)
        {
            return 0;
        }
    }

    let outcome = host.transaction(|host, tx| -> Result<u32, ()> {
        let filled = tank.insert(host, tx, 0, &fluid_resource, BUCKET_VOLUME);
        if filled == BUCKET_VOLUME {
            handler.extract_item(items, bucket_slot, 1, false, false);
            if handler.get_item(items, output_slot).is_none() {
                let empty = ItemStack::of(empty_bucket);
                handler.insert_item(host, items, output_slot, &empty, false, false);
            } else if let Some(output_stack) = items.get_mut(output_slot).and_then(Option::as_mut)
            {
                let _ = output_stack.grow(1);
                handler.notify_changed();
            }
            Ok(BUCKET_VOLUME)
        } else {
            Err(())
        }
    });

    outcome.unwrap_or(0)
}

/// `FluidUtils.containsFluid(itemStack, fluidStack)`.
pub fn contains_fluid(
    host: &mut dyn ServerHost,
    place: &ItemPlace,
    fluid_stack: &FluidStack,
) -> bool {
    let Some(handler) = get_fluid_item_handler(host, place) else {
        return false;
    };
    handler
        .resource(host, 0)
        .is_some_and(|contained| contained.fluid() == &fluid_stack.fluid)
}

/// `FluidUtils.getFluidAmountInItem(itemStack)`.
pub fn get_fluid_amount_in_item(host: &mut dyn ServerHost, place: &ItemPlace) -> u32 {
    let Some(handler) = get_fluid_item_handler(host, place) else {
        return 0;
    };
    handler.amount(host, 0)
}

/// `FluidUtils.getItemFluidCapacity(itemStack)`.
pub fn get_item_fluid_capacity(host: &mut dyn ServerHost, place: &ItemPlace) -> u32 {
    let Some(handler) = get_fluid_item_handler(host, place) else {
        return 0;
    };
    match handler.resource(host, 0) {
        Some(resource) => handler.capacity(host, 0, &resource),
        None => placeholder_fluid_resource(&*host)
            .map(|resource| handler.capacity(host, 0, &resource))
            .unwrap_or(0),
    }
}

/// `FluidUtils.getFluidInItem(itemStack)`: `None` para item vazio/sem fluido.
pub fn get_fluid_in_item(
    host: &mut dyn ServerHost,
    place: &ItemPlace,
) -> Option<FluidStack> {
    let handler = get_fluid_item_handler(host, place)?;
    let resource = handler.resource(host, 0)?;
    let amount = handler.amount(host, 0);
    (amount > 0).then(|| resource.to_stack(amount))
}

/// `FluidUtils.isBlockFluidHandler(pos, level)`.
pub fn is_block_fluid_handler(host: &mut dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> bool {
    level.capability(host, &FLUIDS, pos, None).is_some()
}

/// `FluidUtils.transferFromTankToTank(toOutput, toInput, amount)`:
/// `to_output` e a origem, `to_input` o destino.
pub fn transfer_from_tank_to_tank(
    host: &mut dyn ServerHost,
    to_output: &dyn ResourceHandler<FluidResource>,
    to_input: &dyn ResourceHandler<FluidResource>,
    amount: u32,
) {
    if amount == 0 {
        return;
    }
    let Some(output_fluid) = to_output.resource(host, 0) else {
        return;
    };
    let _ = host.transaction(|host, tx| -> Result<(), ()> {
        let drained = to_output.extract(host, tx, 0, &output_fluid, amount);
        if drained > 0 {
            let inserted = to_input.insert(host, tx, 0, &output_fluid, drained);
            if inserted > 0 {
                return Ok(());
            }
        }
        Err(())
    });
}

/// `transferFromTankToTank(toOutput, toInput)` (sem limite: `Integer.MAX_VALUE`).
pub fn transfer_all_from_tank_to_tank(
    host: &mut dyn ServerHost,
    to_output: &dyn ResourceHandler<FluidResource>,
    to_input: &dyn ResourceHandler<FluidResource>,
) {
    transfer_from_tank_to_tank(host, to_output, to_input, u32::MAX);
}

/// `FluidUtils.getBlockFluidHandler(pos, level)`.
pub fn get_block_fluid_handler(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
) -> Option<Capability<dyn ResourceHandler<FluidResource>>> {
    host.block_entity_identity(level, pos)?;
    level.capability(host, &FLUIDS, pos, None)
}

/// `FluidUtils.getFluidStack(pos, level)`.
pub fn get_fluid_stack(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
) -> Option<FluidStack> {
    if !is_block_fluid_handler(host, level, pos) {
        return None;
    }
    let handler = get_block_fluid_handler(host, level, pos)?;
    let resource = handler.resource(host, 0)?;
    let amount = handler.amount(host, 0);
    (amount > 0).then(|| resource.to_stack(amount))
}

/// `FluidUtils.canInsertFluid(pos, level, fluidStack)`.
pub fn can_insert_fluid(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    fluid_stack: &FluidStack,
) -> bool {
    if fluid_stack.amount == 0 {
        return false;
    }
    if !is_block_fluid_handler(host, level, pos) {
        return false;
    }
    let Some(tank) = get_block_fluid_handler(host, level, pos) else {
        return false;
    };
    tank.is_valid(host, 0, &FluidResource::of(fluid_stack))
}

/// `FluidUtils.drainFluidFromTank(tank, amount)`.
pub fn drain_fluid_from_tank(
    host: &mut dyn ServerHost,
    tank: &dyn ResourceHandler<FluidResource>,
    amount: u32,
) {
    if amount == 0 || tank.amount(host, 0) == 0 {
        return;
    }
    let Some(fluid) = tank.resource(host, 0) else {
        return;
    };
    let _ = host.transaction(|host, tx| -> Result<(), ()> {
        tank.extract(host, tx, 0, &fluid, amount);
        Ok(())
    });
}

/// `FluidUtils.fillFluidToTank(tank, fluidStack)`.
pub fn fill_fluid_to_tank(
    host: &mut dyn ServerHost,
    tank: &dyn ResourceHandler<FluidResource>,
    fluid_stack: &FluidStack,
) {
    if fluid_stack.amount == 0 {
        return;
    }
    let fluid_resource = FluidResource::of(fluid_stack);
    let tank_space = tank
        .capacity(host, 0, &fluid_resource)
        .saturating_sub(tank.amount(host, 0));
    if tank_space < fluid_stack.amount {
        return;
    }
    if let Some(current) = tank.resource(host, 0) {
        let current_stack = current.to_stack(tank.amount(host, 0));
        if !is_same_fluid(fluid_stack, &current_stack) {
            return;
        }
    }
    let _ = host.transaction(|host, tx| -> Result<(), ()> {
        tank.insert(host, tx, 0, &fluid_resource, fluid_stack.amount);
        Ok(())
    });
}
