//! Energia (NeoForge: `EnergyUtils` e `ModEnergyStorage`).
//!
//! No Horizon a energia de uma block entity de mod vive em `entity.nbt["energy"]`
//! como `Tag::Int`; `ModEnergyStorage` guarda a configuracao (capacidade e
//! transferencia maxima) e opera sobre o compound.

use mod_api::{
    Capability, Compound, Direction, EnergyHandler, HostTransaction, ItemPlace, ItemStack,
    LevelRef, ServerHost, Tag, ENERGY, ITEM_ENERGY,
};

use crate::handler::RestrictedItemStackHandler;
use crate::utils::{compound_get, ModUtils};

pub type ChangeCallback = std::sync::Arc<dyn Fn() + Send + Sync>;

/// NeoForge: `ModEnergyStorage extends SimpleEnergyHandler`.
#[derive(Clone)]
pub struct ModEnergyStorage {
    capacity: i32,
    max_transfer: i32,
    on_change: Option<ChangeCallback>,
}

impl std::fmt::Debug for ModEnergyStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModEnergyStorage")
            .field("capacity", &self.capacity)
            .field("max_transfer", &self.max_transfer)
            .field("on_change", &self.on_change.is_some())
            .finish()
    }
}

impl ModEnergyStorage {
    pub fn new(capacity: i32, max_transfer: i32) -> Self {
        Self {
            capacity,
            max_transfer,
            on_change: None,
        }
    }

    pub fn with_on_change(
        capacity: i32,
        max_transfer: i32,
        on_change: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            capacity,
            max_transfer,
            on_change: Some(std::sync::Arc::new(on_change)),
        }
    }

    pub fn capacity(&self) -> i32 {
        self.capacity
    }

    pub fn max_transfer(&self) -> i32 {
        self.max_transfer
    }

    /// Energia guardada no compound (`nbt["energy"]`, `Tag::Int`), ou 0.
    pub fn get_energy(&self, compound: &Compound) -> i32 {
        match compound_get(compound, "energy") {
            Some(Tag::Int(energy)) => *energy,
            _ => 0,
        }
    }

    /// `setEnergy(energy)`: grava o valor cru (sem clampar) e o retorna.
    pub fn set_energy(&self, compound: &mut Compound, energy: i32) -> i32 {
        compound.insert("energy".into(), Tag::Int(energy));
        energy
    }

    /// `extract(amount, transaction)`: retira ate `max_transfer`, limitado ao
    /// que ha guardado; notifica a mudanca quando extrai algo.
    pub fn extract_energy(&self, compound: &mut Compound, amount: i32) -> i32 {
        let energy = self.get_energy(compound);
        let extracted = amount.max(0).min(self.max_transfer).min(energy);
        if extracted != 0 {
            self.set_energy(compound, energy - extracted);
            self.notify_changed();
        }
        extracted
    }

    /// `insert(amount, transaction)`: insere ate `max_transfer`, limitado ao
    /// espaco livre (`capacity - energy`); notifica a mudanca quando insere algo.
    pub fn insert_energy(&self, compound: &mut Compound, amount: i32) -> i32 {
        let energy = self.get_energy(compound);
        let space = (self.capacity - energy).max(0);
        let inserted = amount.max(0).min(self.max_transfer).min(space);
        if inserted != 0 {
            self.set_energy(compound, energy + inserted);
            self.notify_changed();
        }
        inserted
    }

    /// `onEnergyChanged()`.
    pub fn notify_changed(&self) {
        if let Some(callback) = &self.on_change {
            callback();
        }
    }
}

/// NeoForge: `EnergyUtils`.
pub struct EnergyUtils;

impl EnergyUtils {
    /// `getItemEnergyStorage(stack)`: handler de energia do item neste lugar
    /// (`ItemPlace::capability(&ITEM_ENERGY)`); `None` se o item nao tem ou o
    /// lugar esta vazio.
    pub fn get_item_energy_storage(
        host: &mut dyn ServerHost,
        place: &ItemPlace,
    ) -> Option<Capability<dyn EnergyHandler>> {
        place.capability(host, &ITEM_ENERGY)
    }

    /// `isItemEnergyStorage(stack)`.
    pub fn is_item_energy_storage(host: &mut dyn ServerHost, place: &ItemPlace) -> bool {
        place.capability(host, &ITEM_ENERGY).is_some()
    }

    /// `extractEnergyFromRecipe`: consome a energia da receita no bloco,
    /// ajustada por velocidade, forca e nivel da maquina.
    pub fn extract_energy_from_recipe(
        host: &mut dyn ServerHost,
        energy_storage: &dyn EnergyHandler,
        recipe_energy: i32,
        machine_level: i32,
        max_progress: i32,
        items: &[Option<ItemStack>],
        handler: &RestrictedItemStackHandler,
        upgrade_slots: &[usize],
    ) {
        if max_progress <= 0 {
            // O Java lancaria ArithmeticException (divisao por zero).
            return;
        }
        let speed = ModUtils::get_speed(&*host, items, upgrade_slots, handler) + 1;
        let strength = ModUtils::get_strength(&*host, items, upgrade_slots, handler) * 10;
        let base_energy = (recipe_energy + machine_level * 20) / max_progress;
        let speed_adjusted_energy = base_energy * (speed + machine_level);
        let efficiency_reduction = strength
            .checked_mul(speed_adjusted_energy / 100)
            .expect("energy overflow");
        let final_energy = (speed_adjusted_energy - efficiency_reduction).max(1);

        let _ = host.transaction(|host, tx| -> Result<(), ()> {
            let extracted = energy_storage.extract(host, tx, final_energy as u32);
            if extracted > 0 { Ok(()) } else { Err(()) }
        });
    }

    /// `getBlockCapabilityEnergyHandler(level, pos, direction)`.
    pub fn get_block_capability_energy_handler(
        host: &mut dyn ServerHost,
        level: LevelRef,
        pos: [i32; 3],
        direction: Option<Direction>,
    ) -> Option<Capability<dyn EnergyHandler>> {
        level.capability(host, &ENERGY, pos, direction)
    }

    /// `transferEnergy(source, target, maxTransfer)`.
    pub fn transfer_energy(
        host: &mut dyn ServerHost,
        source: &dyn EnergyHandler,
        target: &dyn EnergyHandler,
        max_transfer: u32,
    ) -> u32 {
        if max_transfer == 0 {
            return 0;
        }
        let available_energy = source.amount(host);
        if available_energy == 0 {
            return 0;
        }
        let target_capacity = target.capacity(host).saturating_sub(target.amount(host));
        if target_capacity == 0 {
            return 0;
        }
        let transfer_amount = available_energy.min(max_transfer).min(target_capacity);
        if transfer_amount > 0 {
            return host
                .transaction(|host, tx| -> Result<u32, ()> {
                    let extracted = source.extract(host, tx, transfer_amount);
                    if extracted > 0 {
                        let inserted = target.insert(host, tx, extracted);
                        if inserted > 0 {
                            return Ok(inserted);
                        }
                    }
                    Err(())
                })
                .unwrap_or(0);
        }
        0
    }

    /// `extractEnergy(source, amount, simulate)`.
    pub fn extract_energy(
        host: &mut dyn ServerHost,
        source: &dyn EnergyHandler,
        amount: u32,
        simulate: bool,
    ) -> u32 {
        if amount == 0 {
            return 0;
        }
        if simulate {
            return match host.transaction(|host, tx| -> Result<(), u32> {
                Err(source.extract(host, tx, amount))
            }) {
                Err(value) => value,
                Ok(()) => 0,
            };
        }
        host.transaction(|host, tx| -> Result<u32, ()> {
            let extracted = source.extract(host, tx, amount);
            if extracted > 0 { Ok(extracted) } else { Err(()) }
        })
        .unwrap_or(0)
    }

    /// `insertEnergy(target, amount, simulate)`.
    pub fn insert_energy(
        host: &mut dyn ServerHost,
        target: &dyn EnergyHandler,
        amount: u32,
        simulate: bool,
    ) -> u32 {
        if amount == 0 {
            return 0;
        }
        if simulate {
            return match host.transaction(|host, tx| -> Result<(), u32> {
                Err(target.insert(host, tx, amount))
            }) {
                Err(value) => value,
                Ok(()) => 0,
            };
        }
        host.transaction(|host, tx| -> Result<u32, ()> {
            let inserted = target.insert(host, tx, amount);
            if inserted > 0 { Ok(inserted) } else { Err(()) }
        })
        .unwrap_or(0)
    }

    /// `fillItem(energyStorage, itemHandler, inputItemSlot, outputItemSlot, transferAmount)`:
    /// carrega o item de entrada com a energia do bloco; quando o item muda (a
    /// condicao `amount > capacity` do Java e sempre falsa), move-o para a saida.
    pub fn fill_item(
        host: &mut dyn ServerHost,
        energy_storage: &dyn EnergyHandler,
        items: &mut [Option<ItemStack>],
        input_item_slot: usize,
        output_item_slot: usize,
        transfer_amount: u32,
        handler: &RestrictedItemStackHandler,
    ) {
        let Some(input_stack) = handler.get_item(items, input_item_slot).cloned() else {
            return;
        };
        if energy_storage.amount(host) == 0 {
            return;
        }

        let mut updated: Option<ItemStack> = None;
        let mut move_to_output = false;
        let _ = host.transaction(|host, tx| -> Result<(), ()> {
            let place = host
                .scratch_stack(tx, input_stack.clone())
                .map_err(|_| ())?
                .ok_or(())?;
            let input_storage =
                Self::get_item_energy_storage(host, &place).ok_or(())?;
            Self::transfer_energy(host, energy_storage, &*input_storage, transfer_amount);
            // Condicao do Java: `inputStorage.getAmountAsInt() > inputStorage.getCapacityAsInt()`
            // (sempre falsa, pois a energia nunca passa da capacidade).
            if input_storage.amount(host) > input_storage.capacity(host) {
                move_to_output = true;
            }
            updated = host.scratch_take(tx, &place);
            Ok(())
        });

        if let Some(stack) = updated {
            handler.set_item(items, input_item_slot, Some(stack));
        }
        if move_to_output {
            if handler.get_item(items, output_item_slot).is_none() {
                if let Some(stack) = handler.get_item(items, input_item_slot).cloned() {
                    handler.insert_item(&*host, items, output_item_slot, &stack, false, false);
                }
                handler.remove_item(items, input_item_slot, 1);
            }
        }
    }

    /// `drainItem(energyStorage, itemHandler, inputItemSlot, outputItemSlot, transferAmount)`:
    /// descarrega o item de entrada no bloco; quando o item esvazia, move-o
    /// para a saida.
    pub fn drain_item(
        host: &mut dyn ServerHost,
        energy_storage: &dyn EnergyHandler,
        items: &mut [Option<ItemStack>],
        input_item_slot: usize,
        output_item_slot: usize,
        transfer_amount: u32,
        handler: &RestrictedItemStackHandler,
    ) {
        let Some(input_stack) = handler.get_item(items, input_item_slot).cloned() else {
            return;
        };
        if energy_storage.amount(host) == 0 {
            return;
        }

        let mut updated: Option<ItemStack> = None;
        let mut move_to_output = false;
        let _ = host.transaction(|host, tx| -> Result<(), ()> {
            let place = host
                .scratch_stack(tx, input_stack.clone())
                .map_err(|_| ())?
                .ok_or(())?;
            let output_storage =
                Self::get_item_energy_storage(host, &place).ok_or(())?;
            Self::transfer_energy(host, &*output_storage, energy_storage, transfer_amount);
            if output_storage.amount(host) == 0 {
                move_to_output = true;
            }
            updated = host.scratch_take(tx, &place);
            Ok(())
        });

        if let Some(stack) = updated {
            handler.set_item(items, input_item_slot, Some(stack));
        }
        if move_to_output {
            if handler.get_item(items, output_item_slot).is_none() {
                if let Some(stack) = handler.get_item(items, input_item_slot).cloned() {
                    handler.insert_item(&*host, items, output_item_slot, &stack, false, false);
                }
                handler.remove_item(items, input_item_slot, 1);
            }
        }
    }
}
