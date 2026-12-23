//! Slots restritivos das maquinas (NeoForge: `slots/RestrictiveSlot` e filhas).
//!
//! No Java cada slot e um objeto `Slot` (handler + indice + x + y) que responde
//! `mayPlace`, `mayPickup`, `getMaxStackSize`, `remove`, `set`, `getItem`,
//! `hasItem`, `setChanged` e `isSameInventory`. No Horizon o slot nao e um
//! objeto: o menu declara os slots do container, o cliente recebe a geometria
//! em `Screen`/`ScreenSlot`, e as regras de colocacao/retirada e o limite de
//! pilha vem dos hooks `menu_slot_rules` e `menu_slot_pickup` de um `MenuPart`
//! (ver `menu.rs`).
//!
//! `SlotPolicy` guarda o que no Java esta no tipo do slot (o `stackSize` e a
//! regra de `mayPlace`); o handler e o indice vem do `MachineMenuPart` ou sao
//! passados pelo chamador. Os metodos de mutacao do slot Java delegam ao
//! `RestrictedItemStackHandler` (`get_item`, `set_item`, `remove_item`,
//! `notify_changed`, `can_place_item`; ver `handler.rs`). `isSameInventory`
//! (identidade do handler) nao tem equivalente: o handler e um valor clonavel e
//! o addon passa o mesmo handler para todos os slots da maquina.
//!
//! `RestrictiveSlot.mayPickup` so devolve `false` para slot vazio (o
//! `handler.canTakeItem(handler, index, currentStack)` e o `Container.canTakeItem`
//! padrao, sempre `true`; o handler nao o sobrescreve), entao `ResultSlot`
//! (que so chama `super.mayPickup`) tem o mesmo comportamento.

use std::sync::LazyLock;

use mod_api::{
    ComponentId, Host, ITEM_FLUIDS, ItemResource, ItemStack, MenuContainer, MenuSlotPickupEvent,
    MenuSlotRulesEvent,
};

use crate::content;
use crate::handler::RestrictedItemStackHandler;
use crate::utils::{effective_max_stack_size, resolve_item_key, ModUtils};

/// `DataComponents.COOKING_FUEL` (`FuelSlot`).
static COOKING_FUEL_COMPONENT: LazyLock<ComponentId> =
    LazyLock::new(|| ComponentId::new("minecraft:cooking_fuel").expect("valid component id"));

/// `DataComponents.WEAPON` (`SwordSlot`).
static WEAPON_COMPONENT: LazyLock<ComponentId> =
    LazyLock::new(|| ComponentId::new("minecraft:weapon").expect("valid component id"));

/// O tipo do slot Java: qual classe de `slots/` define `mayPlace`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SlotKind {
    /// `RestrictiveSlot`: recusa upgrades/componentes e pergunta ao handler
    /// (`handler.canPlaceItem(index, stack)`).
    Restrictive,
    /// `CastSlot`: recusa upgrades/componentes.
    Cast,
    /// `ComponentSlot`: so aceita componentes (`ModUtils.isComponent`).
    Component,
    /// `FluidItemSlot`: so aceita itens com a capability `ITEM_FLUIDS`.
    FluidItem,
    /// `FuelSlot`: so aceita itens com `DataComponents.COOKING_FUEL`.
    Fuel,
    /// `InputSlot`: recusa upgrades/componentes.
    Input,
    /// `LinkSlot`: recusa upgrades/componentes e so aceita o `LINKING_TOOL`.
    Link,
    /// `ResultSlot`: `mayPlace` sempre `false`.
    Result,
    /// `SingleItemSlot`: recusa upgrades/componentes.
    SingleItem,
    /// `SwordSlot`: so aceita itens com `DataComponents.WEAPON`.
    Sword,
    /// `UpgradeSlot`: so aceita upgrades (`ModUtils.isUpgrade`).
    Upgrade,
}

impl SlotKind {
    /// O `stackSize` que cada classe Java passa ao construtor de
    /// `RestrictiveSlot` (`RestrictiveSlot` em si recebe o valor de quem o
    /// instancia; 64 e o limite padrao do handler).
    pub const fn default_stack_size(&self) -> u32 {
        match self {
            SlotKind::Restrictive => 64,
            SlotKind::Cast => 1,
            SlotKind::Component => 1,
            SlotKind::FluidItem => 1,
            SlotKind::Fuel => 64,
            SlotKind::Input => 64,
            SlotKind::Link => 1,
            SlotKind::Result => 64,
            SlotKind::SingleItem => 1,
            SlotKind::Sword => 1,
            SlotKind::Upgrade => 4,
        }
    }
}

/// O comportamento de um slot de maquina: o tipo Java mais o `stackSize`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SlotPolicy {
    kind: SlotKind,
    stack_size: u32,
}

impl SlotPolicy {
    /// `new RestrictiveSlot(handler, index, x, y, stackSize)` (sem o handler,
    /// o indice e a posicao, que ficam no `MachineMenuPart`/`Screen`).
    pub const fn restrictive(stack_size: u32) -> Self {
        Self {
            kind: SlotKind::Restrictive,
            stack_size,
        }
    }

    /// `new CastSlot(handler, index, x, y)`.
    pub const fn cast() -> Self {
        Self {
            kind: SlotKind::Cast,
            stack_size: 1,
        }
    }

    /// `new ComponentSlot(handler, index, x, y)`.
    pub const fn component() -> Self {
        Self {
            kind: SlotKind::Component,
            stack_size: 1,
        }
    }

    /// `new FluidItemSlot(handler, index, x, y)`.
    pub const fn fluid_item() -> Self {
        Self {
            kind: SlotKind::FluidItem,
            stack_size: 1,
        }
    }

    /// `new FuelSlot(handler, index, x, y, level)` (o `Level` do Java nao e
    /// usado por `mayPlace`).
    pub const fn fuel() -> Self {
        Self {
            kind: SlotKind::Fuel,
            stack_size: 64,
        }
    }

    /// `new InputSlot(handler, index, x, y)`.
    pub const fn input() -> Self {
        Self {
            kind: SlotKind::Input,
            stack_size: 64,
        }
    }

    /// `new LinkSlot(handler, index, x, y)`.
    pub const fn link() -> Self {
        Self {
            kind: SlotKind::Link,
            stack_size: 1,
        }
    }

    /// `new ResultSlot(handler, index, x, y)`.
    pub const fn result() -> Self {
        Self {
            kind: SlotKind::Result,
            stack_size: 64,
        }
    }

    /// `new SingleItemSlot(handler, index, x, y)`.
    pub const fn single_item() -> Self {
        Self {
            kind: SlotKind::SingleItem,
            stack_size: 1,
        }
    }

    /// `new SwordSlot(handler, index, x, y)`.
    pub const fn sword() -> Self {
        Self {
            kind: SlotKind::Sword,
            stack_size: 1,
        }
    }

    /// `new UpgradeSlot(handler, index, x, y)`.
    pub const fn upgrade() -> Self {
        Self {
            kind: SlotKind::Upgrade,
            stack_size: 4,
        }
    }

    /// O tipo Java do slot.
    pub const fn kind(&self) -> SlotKind {
        self.kind
    }

    /// `getMaxStackSize()` do slot Java: o `stackSize` do construtor.
    pub const fn stack_size(&self) -> u32 {
        self.stack_size
    }

    /// `RestrictiveSlot.getMaxStackSize(ItemStack stack)`:
    /// `min(stackSize, min(handler.getMaxStackSize(), stack.getMaxStackSize()))`.
    pub fn max_stack_size_for(
        &self,
        host: &dyn Host,
        stack: &ItemStack,
        handler: &RestrictedItemStackHandler,
    ) -> u32 {
        self.stack_size
            .min(handler.get_max_stack_size())
            .min(effective_max_stack_size(host, stack))
    }

    /// `ModUtils.isUpgrade(stack) || ModUtils.isComponent(stack)`.
    fn is_upgrade_or_component(host: &dyn Host, stack: &ItemStack) -> bool {
        ModUtils::is_upgrade(host, stack) || ModUtils::is_component(host, stack)
    }

    /// `mayPlace(ItemStack stack)` do slot Java, com o handler e o indice do
    /// slot (`slot` e o indice no `RestrictedItemStackHandler`).
    ///
    /// `CastSlot`, `InputSlot` e `SingleItemSlot` sobrescrevem `mayPlace` sem
    /// chamar o handler; `ComponentSlot`, `FluidItemSlot`, `FuelSlot`,
    /// `LinkSlot`, `ResultSlot`, `SwordSlot` e `UpgradeSlot` tambem.
    pub fn may_place(
        &self,
        host: &dyn Host,
        stack: &ItemStack,
        handler: &RestrictedItemStackHandler,
        slot: usize,
    ) -> bool {
        match self.kind {
            // `if (stack.isEmpty()) return false;` e sempre falso: um
            // `ItemStack` do Horizon tem contagem >= 1.
            SlotKind::Restrictive => {
                !Self::is_upgrade_or_component(host, stack) && handler.can_place_item(slot, stack)
            }
            SlotKind::Cast | SlotKind::Input | SlotKind::SingleItem => {
                !Self::is_upgrade_or_component(host, stack)
            }
            SlotKind::Component => ModUtils::is_component(host, stack),
            SlotKind::FluidItem => ITEM_FLUIDS.covers(host, stack.item()),
            SlotKind::Fuel => ItemResource::of(stack)
                .value(host, &COOKING_FUEL_COMPONENT)
                .is_some(),
            SlotKind::Link => {
                !Self::is_upgrade_or_component(host, stack)
                    && resolve_item_key(host, content::LINKING_TOOL) == Some(stack.item())
            }
            SlotKind::Result => false,
            SlotKind::Sword => ItemResource::of(stack)
                .value(host, &WEAPON_COMPONENT)
                .is_some(),
            SlotKind::Upgrade => ModUtils::is_upgrade(host, stack),
        }
    }

    /// `mayPickup(Player playerIn)`: `false` para slot vazio, senao
    /// `handler.canTakeItem(handler, index, currentStack)` (o
    /// `Container.canTakeItem` padrao, sempre `true`).
    pub fn may_pickup(&self, current: Option<&ItemStack>) -> bool {
        current.is_some()
    }

    /// Aplica o slot ao `menu_slot_rules` do `MenuPart`:
    /// - `may_place` (so no container `Main`, o container proprio do menu);
    /// - `max_stack` = `min(event.max_stack, getMaxStackSize(stack))`.
    ///
    /// `handler` e o handler da maquina e `event.slot` e o indice do slot nele.
    pub fn apply_slot_rules(
        &self,
        host: &dyn Host,
        event: &mut MenuSlotRulesEvent<'_>,
        handler: &RestrictedItemStackHandler,
    ) {
        if event.container != MenuContainer::Main {
            return;
        }
        if !self.may_place(host, event.stack, handler, event.slot) {
            event.may_place = false;
        }
        let max_stack = self.max_stack_size_for(host, event.stack, handler);
        if max_stack < event.max_stack {
            event.max_stack = max_stack;
        }
    }

    /// Aplica o slot ao `menu_slot_pickup` do `MenuPart` (so no container
    /// `Main`). O hook so pergunta por slot com item, entao `may_pickup` fica
    /// `true`, como no Java; a chamada existe para manter a regra no mesmo
    /// lugar do slot Java (`ResultSlot.mayPickup` chama `super.mayPickup`).
    pub fn apply_pickup(&self, event: &mut MenuSlotPickupEvent<'_>) {
        if event.container != MenuContainer::Main {
            return;
        }
        if !self.may_pickup(Some(event.stack)) {
            event.may_pickup = false;
        }
    }
}
