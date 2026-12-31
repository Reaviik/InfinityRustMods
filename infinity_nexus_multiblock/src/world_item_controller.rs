//! Controller de itens no mundo (`MultiblockWorldItemController` Java 26.4.1).
//!
//! O Java guarda um controller por block entity, com campos de servidor
//! (`enabled`, `syncPending`, ultimo snapshot sincronizado) e de cliente
//! (`clientStacks`, `clientFormed`, `clientProcessing`, `clientProgress`,
//! `clientPreviousProgress`, `clientMaxProgress`). No Horizon o `Runtime` e'
//! so do servidor e o cliente tem um mapa estatico proprio por
//! `(dimensao, pos)` (singleplayer compartilha processo/wasm entre os lados),
//! entao o mesmo struct `WorldItemController` e' usado nos dois lugares como
//! duas instancias distintas do BE Java.
//!
//! Chaves NBT: `WorldItemsEnabled` (boolean, default `true`).
//! Sync: `WorldItemSyncPayload`/`SetWorldItemsEnabledPayload` (P0-3).

use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::{Compound, ItemStack};

use infinity_nexus_core::utils::{compound_get, tag_as_bool};

use crate::definitions::types::MultiblockDefinition;
use crate::state;

/// Chave NBT do toggle de renderizacao (`MultiblockWorldItemController.save`).
pub const KEY_WORLD_ITEMS_ENABLED: &str = "WorldItemsEnabled";
/// `MAX_SYNCED_SLOTS` do Java: limite de slots por payload/estado de cliente.
pub const MAX_SYNCED_SLOTS: usize = 64;

/// Dados de um envio `WorldItemSyncPayload` (calculados no tick do servidor
/// ou no handler de `SetWorldItemsEnabledPayload`). A conversao para o
/// payload de rede (com stacks opcionais codificados) fica em `network.rs`.
#[derive(Clone, Debug, PartialEq)]
pub struct WorldItemSyncSnapshot {
    pub formed: bool,
    pub enabled: bool,
    pub processing: bool,
    pub progress: i32,
    pub max_progress: i32,
    pub slots: Vec<(i32, Option<ItemStack>)>,
}

/// `MultiblockWorldItemController`: campos de servidor + cliente na mesma
/// estrutura, como no BE Java (instancias separadas por lado no Horizon).
#[derive(Clone, Debug, PartialEq)]
pub struct WorldItemController {
    pub enabled: bool,
    pub sync_pending: bool,
    pub last_synced_stacks: Vec<(i32, Option<ItemStack>)>,
    pub last_formed: bool,
    pub last_enabled: bool,
    pub last_processing: bool,
    pub last_progress: i32,
    pub last_max_progress: i32,

    pub client_stacks: Vec<(i32, Option<ItemStack>)>,
    pub client_formed: bool,
    pub client_processing: bool,
    pub client_progress: i32,
    pub client_previous_progress: i32,
    pub client_max_progress: i32,
}

impl Default for WorldItemController {
    fn default() -> Self {
        Self {
            enabled: true,
            sync_pending: true,
            last_synced_stacks: Vec::new(),
            last_formed: false,
            last_enabled: true,
            last_processing: false,
            last_progress: 0,
            last_max_progress: 0,
            client_stacks: Vec::new(),
            client_formed: false,
            client_processing: false,
            client_progress: 0,
            client_previous_progress: 0,
            client_max_progress: 0,
        }
    }
}

/// `ItemStack.matches(first, second)`: vazio com vazio, senao mesmo item,
/// mesmos componentes/dano e mesma contagem. `None` representa
/// `ItemStack.EMPTY`.
pub fn stacks_match(first: &Option<ItemStack>, second: &Option<ItemStack>) -> bool {
    match (first, second) {
        (None, None) => true,
        (Some(first), Some(second)) => {
            first.count() == second.count() && first.is_stackable_with(second)
        }
        _ => false,
    }
}

/// `LinkedHashMap.put`: chave existente troca o valor mantendo a posicao.
fn ordered_put(entries: &mut Vec<(i32, Option<ItemStack>)>, key: i32, value: Option<ItemStack>) {
    if let Some((_, existing)) = entries.iter_mut().find(|(existing, _)| *existing == key) {
        *existing = value;
    } else {
        entries.push((key, value));
    }
}

/// `ValueInput.getBooleanOr("WorldItemsEnabled", true)`.
pub fn enabled_from_nbt(nbt: &Compound) -> bool {
    compound_get(nbt, KEY_WORLD_ITEMS_ENABLED)
        .and_then(tag_as_bool)
        .unwrap_or(true)
}

/// `MultiblockWorldItemController.save`: escreve `WorldItemsEnabled` e
/// devolve `true` se o NBT mudou.
pub fn save_to_nbt(nbt: &mut Compound, controller: &WorldItemController) -> bool {
    state::set_bool(nbt, KEY_WORLD_ITEMS_ENABLED, controller.enabled)
}

impl WorldItemController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// `setEnabled(enabled)`: so marca `syncPending` quando o valor muda e
    /// devolve o `enabled` resultante (como o Java). O `owner.setChanged()`
    /// fica no chamador.
    pub fn set_enabled(&mut self, enabled: bool) -> bool {
        if self.enabled == enabled {
            return self.enabled;
        }
        self.enabled = enabled;
        self.sync_pending = true;
        self.enabled
    }

    pub fn mark_sync_pending(&mut self) {
        self.sync_pending = true;
    }

    /// `load(input)`: `client_side` distingue `owner.getLevel().isClientSide()`.
    pub fn load(
        &mut self,
        nbt: &Compound,
        client_side: bool,
        formed: bool,
        progress: i32,
        max_progress: i32,
    ) {
        self.enabled = enabled_from_nbt(nbt);
        self.sync_pending = true;
        self.last_synced_stacks.clear();
        self.last_enabled = self.enabled;
        if !client_side {
            self.client_stacks.clear();
            self.client_formed = formed;
            self.client_processing = false;
            self.client_progress = progress;
            self.client_previous_progress = progress;
            self.client_max_progress = max_progress;
            return;
        }
        if self.client_stacks.is_empty() {
            self.client_formed = formed;
            self.client_processing = false;
            self.client_progress = progress;
            self.client_previous_progress = progress;
            self.client_max_progress = max_progress;
        }
    }

    /// `referencedStacks(definition)`: percorre `definition.worldItems` na
    /// ordem, para no limite de 64, ignora slot invalido/duplicado e guarda
    /// inclusive stacks vazios (`None`).
    ///
    /// Slots logicos `>=54` de definicoes maiores que o backing fixo do BE
    /// (`[API]` P3-5) continuam dentro de `inventory_size` (o Java os lista
    /// vazios), mas `items.get(index)` e' `None` porque a slice do host so tem
    /// 54 posicoes; o resultado e' `(index, None)` sem panic, como um slot
    /// vazio.
    pub fn referenced_stacks(
        definition: &MultiblockDefinition,
        inventory_size: usize,
        items: &[Option<ItemStack>],
    ) -> Vec<(i32, Option<ItemStack>)> {
        let mut stacks: Vec<(i32, Option<ItemStack>)> = Vec::new();
        for item in &definition.world_items {
            if stacks.len() >= MAX_SYNCED_SLOTS {
                break;
            }
            let index = definition.item_slot_index(&item.slot);
            if index < 0 || (index as usize) >= inventory_size {
                continue;
            }
            if stacks.iter().any(|(existing, _)| *existing == index) {
                continue;
            }
            let stack = usize::try_from(index)
                .ok()
                .and_then(|index| items.get(index))
                .and_then(|stack| stack.clone());
            stacks.push((index, stack));
        }
        stacks
    }

    fn has_changed(
        &self,
        definition: &MultiblockDefinition,
        formed: bool,
        processing: bool,
        progress: i32,
        max_progress: i32,
        inventory_size: usize,
        items: &[Option<ItemStack>],
    ) -> bool {
        if self.enabled != self.last_enabled
            || formed != self.last_formed
            || processing != self.last_processing
        {
            return true;
        }
        if processing
            && definition.has_crafting_world_items()
            && (progress != self.last_progress || max_progress != self.last_max_progress)
        {
            return true;
        }
        let current = Self::referenced_stacks(definition, inventory_size, items);
        if current.len() != self.last_synced_stacks.len() {
            return true;
        }
        for (key, stack) in &current {
            let Some((_, last)) = self
                .last_synced_stacks
                .iter()
                .find(|(index, _)| index == key)
            else {
                return true;
            };
            if !stacks_match(last, stack) {
                return true;
            }
        }
        false
    }

    /// Snapshot do estado atual sem alterar `sync_pending` nem o ultimo estado
    /// sincronizado. Usado em reenvios pontuais a um jogador (ex.: ao enviar
    /// o chunk no join/relogin) para nao engolir um sync pendente dos demais
    /// watchers.
    #[allow(clippy::too_many_arguments)]
    pub fn snapshot_now(
        &self,
        definition: Option<&MultiblockDefinition>,
        formed: bool,
        processing: bool,
        progress: i32,
        max_progress: i32,
        inventory_size: usize,
        items: &[Option<ItemStack>],
    ) -> WorldItemSyncSnapshot {
        let slots = match (self.enabled, definition) {
            (true, Some(definition)) => {
                Self::referenced_stacks(definition, inventory_size, items)
            }
            _ => Vec::new(),
        };
        WorldItemSyncSnapshot {
            formed,
            enabled: self.enabled,
            processing,
            progress,
            max_progress,
            slots,
        }
    }

    /// `syncNow(level, definition)`: monta o snapshot, atualiza o ultimo
    /// estado sincronizado e limpa `syncPending`. O envio efetivo aos
    /// jogadores rastreando o chunk fica com o chamador (rede).
    #[allow(clippy::too_many_arguments)]
    pub fn sync_now(
        &mut self,
        definition: Option<&MultiblockDefinition>,
        formed: bool,
        processing: bool,
        progress: i32,
        max_progress: i32,
        inventory_size: usize,
        items: &[Option<ItemStack>],
    ) -> WorldItemSyncSnapshot {
        let snapshot = self.snapshot_now(
            definition,
            formed,
            processing,
            progress,
            max_progress,
            inventory_size,
            items,
        );
        self.last_synced_stacks = snapshot.slots.clone();
        self.last_formed = formed;
        self.last_enabled = self.enabled;
        self.last_processing = processing;
        self.last_progress = progress;
        self.last_max_progress = max_progress;
        self.sync_pending = false;
        snapshot
    }

    /// `serverTick()`: devolve `Some(snapshot)` quando precisa enviar
    /// `WorldItemSyncPayload` neste tick (o chamador difunde no chunk).
    #[allow(clippy::too_many_arguments)]
    pub fn server_tick(
        &mut self,
        definition: Option<&MultiblockDefinition>,
        formed: bool,
        processing: bool,
        progress: i32,
        max_progress: i32,
        inventory_size: usize,
        items: &[Option<ItemStack>],
    ) -> Option<WorldItemSyncSnapshot> {
        if !self.enabled {
            if self.sync_pending || self.last_enabled != self.enabled {
                return Some(self.sync_now(
                    definition,
                    formed,
                    processing,
                    progress,
                    max_progress,
                    inventory_size,
                    items,
                ));
            }
            self.sync_pending = false;
            return None;
        }
        let has_world_items =
            definition.is_some_and(|definition| !definition.world_items.is_empty());
        if !has_world_items {
            if self.sync_pending
                || !self.last_synced_stacks.is_empty()
                || self.last_formed
                || self.last_enabled != self.enabled
                || self.last_processing
                || self.last_progress != 0
                || self.last_max_progress != 0
            {
                return Some(self.sync_now(
                    None,
                    formed,
                    processing,
                    progress,
                    max_progress,
                    inventory_size,
                    items,
                ));
            }
            self.sync_pending = false;
            return None;
        }
        let definition = definition.expect("checked world items above");
        if self.sync_pending
            || self.has_changed(
                definition,
                formed,
                processing,
                progress,
                max_progress,
                inventory_size,
                items,
            )
        {
            return Some(self.sync_now(
                Some(definition),
                formed,
                processing,
                progress,
                max_progress,
                inventory_size,
                items,
            ));
        }
        None
    }

    /// `applyClientSync(payload)`.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_client_sync(
        &mut self,
        formed: bool,
        enabled: bool,
        processing: bool,
        progress: i32,
        max_progress: i32,
        slots: impl IntoIterator<Item = (i32, Option<ItemStack>)>,
    ) {
        self.enabled = enabled;
        self.client_formed = formed;
        let same_run = processing
            && self.client_processing
            && max_progress == self.client_max_progress
            && progress >= self.client_progress;
        self.client_previous_progress = if same_run {
            self.client_progress
        } else {
            progress
        };
        self.client_progress = progress;
        self.client_max_progress = max_progress;
        self.client_processing = processing;
        self.client_stacks.clear();
        let mut count = 0usize;
        for (slot_index, stack) in slots {
            if count >= MAX_SYNCED_SLOTS {
                break;
            }
            ordered_put(&mut self.client_stacks, slot_index, stack);
            count += 1;
        }
    }

    pub fn client_formed(&self) -> bool {
        self.client_formed
    }

    pub fn client_processing(&self) -> bool {
        self.client_processing
    }

    pub fn client_progress(&self) -> i32 {
        self.client_progress
    }

    pub fn client_previous_progress(&self) -> i32 {
        self.client_previous_progress
    }

    pub fn client_max_progress(&self) -> i32 {
        self.client_max_progress
    }

    /// `previous + (current - previous) * partialTicks` do renderer Java.
    pub fn client_progress_at(&self, partial_ticks: f32) -> f32 {
        let previous = self.client_previous_progress as f32;
        let current = self.client_progress as f32;
        previous + (current - previous) * partial_ticks
    }

    /// `craftingProgress` do `ControllerWorldItemRenderer.extractRenderState`:
    /// 0 fora de processamento/sem maxProgress; senao
    /// `clamp(interpolated / maxProgress, 0, 1)`.
    pub fn client_crafting_progress(&self, partial_ticks: f32) -> f32 {
        if !self.client_processing || self.client_max_progress <= 0 {
            return 0.0;
        }
        (self.client_progress_at(partial_ticks) / self.client_max_progress as f32)
            .clamp(0.0, 1.0)
    }

    /// `stackFor(slotIndex)`: o stack sincronizado manda (inclusive vazio),
    /// depois o inventario do BE em indice valido, senao vazio.
    pub fn stack_for(
        &self,
        slot_index: i32,
        inventory_size: usize,
        items: &[Option<ItemStack>],
    ) -> Option<ItemStack> {
        if let Some((_, stack)) = self
            .client_stacks
            .iter()
            .find(|(index, _)| *index == slot_index)
        {
            return stack.clone();
        }
        if slot_index >= 0 && (slot_index as usize) < inventory_size {
            if let Some(stack) = items.get(slot_index as usize) {
                return stack.clone();
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Estado do cliente (mapa estatico por dimensao/posicao)
// ---------------------------------------------------------------------------

type ClientKey = (String, [i32; 3]);

static CLIENT_CONTROLLERS: Mutex<Option<HashMap<ClientKey, WorldItemController>>> =
    Mutex::new(None);

fn with_client_map<R>(f: impl FnOnce(&mut HashMap<ClientKey, WorldItemController>) -> R) -> R {
    let mut guard = CLIENT_CONTROLLERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    f(guard.get_or_insert_with(HashMap::new))
}

/// Controller do cliente na posicao (default quando ainda nao carregado).
pub fn client_controller(dimension: &str, pos: [i32; 3]) -> WorldItemController {
    with_client_map(|map| map.get(&(dimension.to_string(), pos)).cloned())
        .unwrap_or_default()
}

/// Acessa (criando default) o controller do cliente na posicao.
pub fn client_controller_mut<R>(
    dimension: &str,
    pos: [i32; 3],
    f: impl FnOnce(&mut WorldItemController) -> R,
) -> R {
    with_client_map(|map| f(map.entry((dimension.to_string(), pos)).or_default()))
}

/// `MultiblockPersistenceController.load` no cliente (`worldItems().load`).
pub fn client_load(
    dimension: &str,
    pos: [i32; 3],
    nbt: &Compound,
    formed: bool,
    progress: i32,
    max_progress: i32,
) {
    client_controller_mut(dimension, pos, |controller| {
        controller.load(nbt, true, formed, progress, max_progress);
    });
}

/// `MultiblockControllerBlockEntity.applyWorldItemSync` no cliente.
#[allow(clippy::too_many_arguments)]
pub fn client_apply_sync(
    dimension: &str,
    pos: [i32; 3],
    formed: bool,
    enabled: bool,
    processing: bool,
    progress: i32,
    max_progress: i32,
    slots: impl IntoIterator<Item = (i32, Option<ItemStack>)>,
) {
    client_controller_mut(dimension, pos, |controller| {
        controller.apply_client_sync(
            formed,
            enabled,
            processing,
            progress,
            max_progress,
            slots,
        );
    });
}

/// `setRemoved`/chunk unload do BE no cliente.
pub fn reset_client(dimension: &str, pos: [i32; 3]) {
    with_client_map(|map| {
        map.remove(&(dimension.to_string(), pos));
    });
}

/// Logout do cliente: descarta todos os controllers de world items.
pub fn clear_client() {
    let mut guard = CLIENT_CONTROLLERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    use mod_api::prelude::ItemsHost;
    use mod_api::testing::FakeHost;
    use mod_api::{Identifier, ItemKey};

    use crate::definitions::types::{
        CapabilityPorts, Easing, ItemDisplayContext, ItemSlotRole, MultiblockDefinition,
        MultiblockModel, MultiblockPattern, MultiblockShape, MultiblockSounds, MultiblockTextures,
        MultiblockType, MultiblockWorldItem, WorldItemCraftingAnimation, WorldItemCraftingKeyframe,
    };

    fn host_and_keys(ids: &[&str]) -> (FakeHost, Vec<ItemKey>) {
        let mut host = FakeHost::new();
        let identifiers: Vec<_> = ids
            .iter()
            .map(|id| Identifier::parse(id).expect("item id"))
            .collect();
        host.registries
            .resolve_items(identifiers.iter().cloned())
            .expect("resolve items");
        let keys = identifiers
            .iter()
            .map(|id| host.item_key(id).expect("item key"))
            .collect();
        (host, keys)
    }

    fn stack(key: ItemKey, count: u32) -> Option<ItemStack> {
        Some(ItemStack::new(key, count).expect("nonzero stack"))
    }

    fn world_item(id: &str, slot: &str) -> MultiblockWorldItem {
        MultiblockWorldItem {
            id: id.to_string(),
            slot: slot.to_string(),
            render_type: ItemDisplayContext::Fixed,
            pos: [0.0, 0.0, 0.0],
            size: [1.0, 1.0, 1.0],
            rotation: [0.0, 0.0, 0.0],
            spin: [0.0, 0.0, 0.0],
            pivot: None,
            idle: None,
            crafting: None,
        }
    }

    fn definition_with_world_items(world_items: Vec<MultiblockWorldItem>) -> MultiblockDefinition {
        MultiblockDefinition {
            id: "infinity_nexus_multiblock:world_item_controller_test".to_string(),
            schema_version: 1,
            mtype: MultiblockType::Recipe,
            priority: 0,
            tier: 0,
            pattern: MultiblockPattern {
                cells: Vec::new(),
                upgrade_cells: Vec::new(),
                anchor_offset: [0, 0, 0],
                anchor: 'A',
                upgrade_key: None,
                size_x: 0,
                size_y: 0,
                size_z: 0,
            },
            upgrades: Vec::new(),
            motions: Vec::new(),
            world_items,
            inventory_rows: 1,
            item_slots: Vec::new(),
            energy: None,
            fluid_tanks: Vec::new(),
            gui: None,
            sounds: MultiblockSounds::default(),
            textures: MultiblockTextures::default(),
            model: MultiblockModel::default(),
            shape: MultiblockShape::default(),
            capability_ports: CapabilityPorts::default(),
            resource_configs: std::collections::BTreeMap::new(),
            resource_tanks: std::collections::BTreeMap::new(),
            recipe: None,
        }
    }

    #[test]
    fn default_and_nbt_round_trip() {
        let controller = WorldItemController::default();
        assert!(controller.is_enabled());
        assert!(controller.sync_pending);
        assert!(controller.last_enabled);
        assert!(!controller.client_formed());
        assert_eq!(controller.client_max_progress(), 0);

        let mut nbt = Compound::new();
        assert_eq!(enabled_from_nbt(&nbt), true, "default Java true");
        assert!(save_to_nbt(&mut nbt, &controller));
        assert!(!save_to_nbt(&mut nbt, &controller));
        assert_eq!(enabled_from_nbt(&nbt), true);

        let mut disabled = WorldItemController::default();
        disabled.set_enabled(false);
        assert!(save_to_nbt(&mut nbt, &disabled));
        assert!(!save_to_nbt(&mut nbt, &disabled));
        assert_eq!(enabled_from_nbt(&nbt), false);
    }

    #[test]
    fn server_load_resets_client_state_and_client_load_preserves_stacks() {
        let mut nbt = Compound::new();
        nbt.insert(KEY_WORLD_ITEMS_ENABLED.into(), mod_api::Tag::Byte(0));

        let mut server = WorldItemController::default();
        server.client_stacks.push((0, None));
        server.client_formed = false;
        server.client_processing = true;
        server.client_previous_progress = 9;
        server.load(&nbt, false, true, 4, 20);
        assert!(!server.enabled);
        assert!(server.sync_pending);
        assert_eq!(server.last_enabled, false);
        assert!(server.last_synced_stacks.is_empty());
        // No servidor: clientStacks limpo e campos copiados do owner.
        assert!(server.client_stacks.is_empty());
        assert!(server.client_formed);
        assert!(!server.client_processing);
        assert_eq!(server.client_progress, 4);
        assert_eq!(server.client_previous_progress, 4);
        assert_eq!(server.client_max_progress, 20);

        // No cliente: com stacks vazios copia os campos do owner...
        let mut client = WorldItemController::default();
        client.load(&nbt, true, true, 3, 10);
        assert!(client.client_stacks.is_empty());
        assert!(client.client_formed);
        assert_eq!(client.client_progress, 3);
        assert_eq!(client.client_previous_progress, 3);
        assert_eq!(client.client_max_progress, 10);
        assert!(!client.enabled);

        // ...e com stacks sincronizados nao sobrescreve formed/progress.
        client.client_stacks.push((2, stack_for_test()));
        client.client_formed = false;
        client.client_progress = 7;
        client.client_previous_progress = 5;
        client.client_max_progress = 10;
        client.load(&nbt, true, true, 3, 99);
        assert!(!client.client_formed);
        assert_eq!(client.client_progress, 7);
        assert_eq!(client.client_previous_progress, 5);
        assert_eq!(client.client_max_progress, 10);
        assert_eq!(client.client_stacks.len(), 1);
    }

    fn stack_for_test() -> Option<ItemStack> {
        let (_host, keys) = host_and_keys(&["minecraft:diamond"]);
        stack(keys[0], 1)
    }

    #[test]
    fn server_tick_syncs_on_each_change_once() {
        let (_host, keys) = host_and_keys(&["minecraft:diamond", "minecraft:stick"]);
        let definition = definition_with_world_items(vec![
            world_item("a", "slot_0"),
            world_item("b", "slot_1"),
        ]);
        let mut controller = WorldItemController::default();
        let mut items = vec![None; 9];
        items[0] = stack(keys[0], 2);

        // Primeiro tick com syncPending: envia uma vez e limpa a flag.
        let first = controller
            .server_tick(Some(&definition), false, false, 0, 0, 9, &items)
            .expect("primeiro sync");
        assert_eq!(first.slots.len(), 2);
        assert_eq!(first.slots[0], (0, items[0].clone()));
        assert_eq!(first.slots[1], (1, None), "stack vazio entra no snapshot");
        assert!(!controller.sync_pending);
        assert!(controller.last_synced_stacks.len() == 2);
        assert!(controller
            .server_tick(Some(&definition), false, false, 0, 0, 9, &items)
            .is_none());

        // Mudou contagem: um sync.
        items[0] = stack(keys[0], 3);
        let changed = controller
            .server_tick(Some(&definition), false, false, 0, 0, 9, &items)
            .expect("contagem mudou");
        assert_eq!(changed.slots[0], (0, items[0].clone()));
        assert!(controller
            .server_tick(Some(&definition), false, false, 0, 0, 9, &items)
            .is_none());

        // Mesmo item/contagem mas outro item no slot 1.
        items[1] = stack(keys[1], 1);
        assert!(controller
            .server_tick(Some(&definition), false, false, 0, 0, 9, &items)
            .is_some());
        assert!(controller
            .server_tick(Some(&definition), false, false, 0, 0, 9, &items)
            .is_none());

        // Slot esvaziado.
        items[1] = None;
        let emptied = controller
            .server_tick(Some(&definition), false, false, 0, 0, 9, &items)
            .expect("slot esvaziou");
        assert_eq!(emptied.slots[1], (1, None));

        // formed / processing alternam.
        let formed = controller
            .server_tick(Some(&definition), true, false, 0, 0, 9, &items)
            .expect("formed mudou");
        assert!(formed.formed);
        assert!(controller
            .server_tick(Some(&definition), true, false, 0, 0, 9, &items)
            .is_none());
        let processing = controller
            .server_tick(Some(&definition), true, true, 0, 0, 9, &items)
            .expect("processing mudou");
        assert!(processing.processing);
        assert!(controller
            .server_tick(Some(&definition), true, true, 0, 0, 9, &items)
            .is_none());

        // Motivacao: stack trocado de slot (chaves diferentes) muda o mapa.
        let mut controller2 = WorldItemController::default();
        let first = controller2
            .server_tick(Some(&definition), false, false, 0, 0, 9, &items)
            .unwrap();
        assert_eq!(first.slots.len(), 2);
        let moved = definition_with_world_items(vec![world_item("a", "slot_1")]);
        let changed = controller2
            .server_tick(Some(&moved), false, false, 0, 0, 9, &items)
            .expect("chave do slot mudou");
        assert_eq!(changed.slots.len(), 1);
        assert_eq!(changed.slots[0].0, 1);
    }

    #[test]
    fn progress_changes_only_sync_with_crafting_world_items_while_processing() {
        let mut crafting_item = world_item("a", "slot_0");
        crafting_item.crafting = Some(WorldItemCraftingAnimation {
            easing: Easing::Linear,
            keyframes: vec![WorldItemCraftingKeyframe {
                progress: 0.0,
                offset: [0.0, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0],
                scale: [1.0, 1.0, 1.0],
                easing: None,
            }],
        });
        let crafting_definition = definition_with_world_items(vec![crafting_item]);
        assert!(crafting_definition.has_crafting_world_items());
        let plain_definition = definition_with_world_items(vec![world_item("a", "slot_0")]);
        assert!(!plain_definition.has_crafting_world_items());
        let items = vec![None; 9];

        // Sem animacao de crafting: progress/maxProgress nao disparam sync.
        let mut plain = WorldItemController::default();
        plain
            .server_tick(Some(&plain_definition), true, true, 0, 20, 9, &items)
            .expect("primeiro sync");
        assert!(plain
            .server_tick(Some(&plain_definition), true, true, 1, 20, 9, &items)
            .is_none(), "progress nao conta sem crafting");
        assert!(plain
            .server_tick(Some(&plain_definition), true, true, 1, 40, 9, &items)
            .is_none(), "maxProgress nao conta sem crafting");

        let mut crafting = WorldItemController::default();
        crafting
            .server_tick(Some(&crafting_definition), true, false, 0, 20, 9, &items)
            .expect("primeiro sync");
        // Fora de processamento progress nao dispara.
        assert!(crafting
            .server_tick(Some(&crafting_definition), true, false, 1, 20, 9, &items)
            .is_none());
        let processing = crafting
            .server_tick(Some(&crafting_definition), true, true, 1, 20, 9, &items)
            .expect("processing mudou");
        assert_eq!(processing.progress, 1);
        let progress = crafting
            .server_tick(Some(&crafting_definition), true, true, 2, 20, 9, &items)
            .expect("progress mudou");
        assert_eq!(progress.progress, 2);
        assert!(crafting
            .server_tick(Some(&crafting_definition), true, true, 2, 20, 9, &items)
            .is_none());
        let max = crafting
            .server_tick(Some(&crafting_definition), true, true, 2, 30, 9, &items)
            .expect("maxProgress mudou");
        assert_eq!(max.max_progress, 30);
    }

    #[test]
    fn disabled_sends_empty_snapshot_and_no_definition_clears_last_state() {
        let (_host, keys) = host_and_keys(&["minecraft:diamond"]);
        let definition = definition_with_world_items(vec![world_item("a", "slot_0")]);
        let mut items = vec![None; 9];
        items[0] = stack(keys[0], 1);

        let mut controller = WorldItemController::default();
        let first = controller
            .server_tick(Some(&definition), true, false, 0, 0, 9, &items)
            .expect("primeiro sync");
        assert_eq!(first.slots.len(), 1);

        assert_eq!(controller.set_enabled(false), false);
        assert!(controller.sync_pending);
        // setEnabled com mesmo valor nao re-marca.
        controller.sync_pending = false;
        assert_eq!(controller.set_enabled(false), false);
        assert!(!controller.sync_pending);

        // Desabilitado: so envia pelo pending; depois silencia.
        controller.set_enabled(true);
        assert_eq!(controller.set_enabled(false), false);
        let disabled = controller
            .server_tick(Some(&definition), true, false, 0, 0, 9, &items)
            .expect("sync desabilitado");
        assert!(!disabled.enabled);
        assert!(disabled.slots.is_empty());
        assert!(!controller.sync_pending);
        assert!(controller
            .server_tick(Some(&definition), true, false, 0, 0, 9, &items)
            .is_none());

        // Reabilita: reenvia stacks.
        controller.set_enabled(true);
        let enabled = controller
            .server_tick(Some(&definition), true, false, 0, 0, 9, &items)
            .expect("sync reabilitado");
        assert!(enabled.enabled);
        assert_eq!(enabled.slots.len(), 1);

        // Sem definicao/world_items: envia estado vazio uma vez e limpa o resto.
        let no_definition = controller
            .server_tick(None, false, false, 0, 0, 9, &items)
            .expect("limpou estado com definicao nula");
        assert!(no_definition.slots.is_empty());
        assert!(!no_definition.formed);
        assert!(controller.last_synced_stacks.is_empty());
        // Apos o reset do snapshot, formado=false/processing=false/0 tudo
        // zerado: o proximo tick com definicao nula nao reenvia.
        let _ = &mut controller;
        assert!(controller
            .server_tick(None, false, false, 0, 0, 9, &items)
            .is_none());

        // Definicao com world_items vazio se comporta como nula.
        let empty_definition = definition_with_world_items(Vec::new());
        let mut other = WorldItemController::default();
        let empty = other
            .server_tick(Some(&empty_definition), false, false, 0, 0, 9, &items)
            .expect("primeiro sync vazio");
        assert!(empty.slots.is_empty());
        assert!(other
            .server_tick(Some(&empty_definition), false, false, 0, 0, 9, &items)
            .is_none());
    }

    #[test]
    fn referenced_stacks_skips_invalid_and_duplicate_slots_and_caps_at_64() {
        let mut definition = definition_with_world_items(vec![
            world_item("neg", "nao_existe"),
            world_item("out", "slot_99"),
            world_item("dup1", "slot_1"),
            world_item("dup2", "slot_1"),
            world_item("ok", "slot_0"),
        ]);
        let items = vec![None; 9];
        let stacks = WorldItemController::referenced_stacks(&definition, 9, &items);
        assert_eq!(
            stacks.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            vec![1, 0]
        );

        // Limite MAX_SYNCED_SLOTS mesmo com mais entradas na definicao.
        definition.world_items = (0..80)
            .map(|index| world_item(&format!("i{index}"), &format!("slot_{}", index % 9)))
            .collect();
        let stacks = WorldItemController::referenced_stacks(&definition, 9, &items);
        assert_eq!(stacks.len(), 9, "so 9 indices unicos em 9 slots");
        let many_slots = vec![None; 100];
        let mut wide = definition.clone();
        wide.inventory_rows = 20;
        wide.item_slots = Vec::new();
        // Sem item_slots, inventario padrao 20*9=180 slots: slot_0..slot_99 valem.
        wide.world_items = (0..80)
            .map(|index| world_item(&format!("i{index}"), &format!("slot_{index}")))
            .collect();
        let stacks = WorldItemController::referenced_stacks(&wide, 180, &many_slots);
        assert_eq!(stacks.len(), MAX_SYNCED_SLOTS);
    }

    #[test]
    fn world_item_slots_beyond_fixed_backing_render_empty_without_panic() {
        let (_host, keys) = host_and_keys(&["minecraft:diamond"]);
        let mut definition = definition_with_world_items(vec![
            world_item("near", "slot_53"),
            world_item("far", "slot_58"),
        ]);
        definition.item_slots = (0..60)
            .map(|index| crate::definitions::types::ItemSlot {
                id: format!("slot_{index}"),
                role: ItemSlotRole::Storage,
                filter: None,
                limit: 64,
                insert_faces: crate::definitions::types::FaceSet::ALL,
                extract_faces: crate::definitions::types::FaceSet::ALL,
                position: None,
            })
            .collect();
        assert_eq!(definition.inventory_size(), 60);
        // O host so entrega 54 slots; slot_58 existe logicamente mas nao no array.
        let mut items = vec![None; 54];
        items[53] = stack(keys[0], 5);
        let stacks = WorldItemController::referenced_stacks(&definition, 60, &items);
        assert_eq!(stacks.len(), 2);
        assert_eq!(stacks[0].0, 53);
        assert_eq!(stacks[0].1, stack(keys[0], 5));
        assert_eq!(stacks[1], (58, None));

        let mut controller = WorldItemController::default();
        let snapshot = controller
            .server_tick(Some(&definition), true, false, 0, 0, 60, &items)
            .expect("primeiro sync");
        assert_eq!(snapshot.slots.len(), 2);
        assert!(snapshot.slots.iter().any(|(index, stack)| *index == 58 && stack.is_none()));
        assert_eq!(controller.stack_for(58, 60, &items), None);
        assert_eq!(controller.stack_for(53, 60, &items), stack(keys[0], 5));
        // Cliente recebe o slot 58 vazio e renderiza vazio sem consultar o BE.
        controller.apply_client_sync(
            true,
            true,
            false,
            0,
            0,
            [(53, stack(keys[0], 5)), (58, None)],
        );
        assert_eq!(controller.stack_for(58, 60, &items), None);
    }

    #[test]
    fn client_sync_previous_progress_and_same_run_rule() {
        let (_host, keys) = host_and_keys(&["minecraft:diamond"]);
        let mut controller = WorldItemController::default();

        controller.apply_client_sync(true, true, true, 5, 20, [(0, stack(keys[0], 1))]);
        assert!(controller.client_formed());
        assert!(controller.client_processing());
        assert_eq!(controller.client_progress(), 5);
        assert_eq!(controller.client_previous_progress(), 5, "primeiro sync");
        assert_eq!(controller.client_max_progress(), 20);
        assert_eq!(controller.client_stacks.len(), 1);

        // Mesma execucao (processing true, mesmo max, progresso avancou):
        // previous = progresso anterior.
        controller.apply_client_sync(true, true, true, 8, 20, [(0, stack(keys[0], 2))]);
        assert_eq!(controller.client_progress(), 8);
        assert_eq!(controller.client_previous_progress(), 5);

        // Progresso regrediu: nao e' mesma execucao.
        controller.apply_client_sync(true, true, true, 1, 20, []);
        assert_eq!(controller.client_previous_progress(), 1);
        assert!(controller.client_stacks.is_empty());

        // Max mudou: nao e' mesma execucao.
        controller.apply_client_sync(true, true, true, 4, 40, []);
        assert_eq!(controller.client_previous_progress(), 4);
        controller.apply_client_sync(true, true, true, 6, 40, []);
        assert_eq!(controller.client_previous_progress(), 4);

        // Processing false: previous = progress atual.
        controller.apply_client_sync(true, true, false, 7, 40, []);
        assert_eq!(controller.client_previous_progress(), 7);
        assert_eq!(controller.client_previous_progress(), controller.client_progress());

        // Interpolacao: previous + (current - previous) * partialTicks.
        controller.client_previous_progress = 4;
        controller.client_progress = 8;
        controller.client_processing = true;
        controller.client_max_progress = 20;
        assert_eq!(controller.client_progress_at(0.5), 6.0);
        assert_eq!(controller.client_crafting_progress(0.5), 0.3);
        controller.client_processing = false;
        assert_eq!(controller.client_crafting_progress(0.5), 0.0);
        controller.client_processing = true;
        controller.client_max_progress = 0;
        assert_eq!(controller.client_crafting_progress(0.5), 0.0);
        controller.client_max_progress = 20;
        controller.client_progress = 999;
        controller.client_previous_progress = 999;
        assert_eq!(controller.client_crafting_progress(0.0), 1.0);

        // enabled e formed do payload.
        controller.apply_client_sync(false, false, false, 0, 0, []);
        assert!(!controller.enabled);
        assert!(!controller.client_formed());
    }

    #[test]
    fn client_sync_caps_64_and_overwrites_duplicate_preserving_order() {
        let (_host, keys) = host_and_keys(&["minecraft:diamond"]);
        let mut controller = WorldItemController::default();
        let entries: Vec<(i32, Option<ItemStack>)> = (0..80)
            .map(|index| (index, stack(keys[0], 1)))
            .collect();
        controller.apply_client_sync(true, true, false, 0, 0, entries);
        assert_eq!(controller.client_stacks.len(), MAX_SYNCED_SLOTS);
        assert_eq!(controller.client_stacks[63].0, 63);

        // Duplicado sobrescreve mantendo posicao; conta o limite por entrada.
        controller.apply_client_sync(
            true,
            true,
            false,
            0,
            0,
            [
                (5, stack(keys[0], 3)),
                (1, None),
                (5, stack(keys[0], 4)),
            ],
        );
        assert_eq!(controller.client_stacks.len(), 2);
        assert_eq!(controller.client_stacks[0].0, 5);
        assert_eq!(controller.client_stacks[0].1.as_ref().unwrap().count(), 4);
        assert_eq!(controller.client_stacks[1].0, 1);
        assert!(controller.client_stacks[1].1.is_none());
    }

    #[test]
    fn stack_for_prefers_synced_even_empty_then_be_inventory() {
        let (_host, keys) = host_and_keys(&["minecraft:diamond", "minecraft:stick"]);
        let mut controller = WorldItemController::default();
        let mut items = vec![None; 9];
        items[0] = stack(keys[0], 1);
        items[4] = stack(keys[1], 2);

        // Sem dados sincronizados: cai no inventario do BE.
        assert_eq!(
            controller.stack_for(0, 9, &items),
            stack(keys[0], 1),
            "fallback inventario"
        );
        assert_eq!(controller.stack_for(4, 9, &items), stack(keys[1], 2));
        assert_eq!(controller.stack_for(3, 9, &items), None);
        assert_eq!(controller.stack_for(-1, 9, &items), None);
        assert_eq!(controller.stack_for(9, 9, &items), None);
        assert_eq!(controller.stack_for(100, 9, &items), None);

        // Sincronizado (inclusive vazio) vence o inventario.
        controller.apply_client_sync(
            true,
            true,
            false,
            0,
            0,
            [(0, None), (4, stack(keys[0], 7))],
        );
        assert_eq!(controller.stack_for(0, 9, &items), None);
        assert_eq!(controller.stack_for(4, 9, &items), stack(keys[0], 7));
        // Slot fora do mapa sincronizado ainda usa o inventario.
        items[2] = stack(keys[1], 5);
        assert_eq!(controller.stack_for(2, 9, &items), stack(keys[1], 5));
    }

    #[test]
    fn client_map_round_trip_and_cleanup() {
        let (_host, keys) = host_and_keys(&["minecraft:diamond"]);
        let dimension = "infinity_nexus_multiblock:world_item_client_map_test";
        let pos = [3, 70, -9];
        reset_client(dimension, pos);

        let mut nbt = Compound::new();
        save_to_nbt(&mut nbt, &WorldItemController::default());
        client_load(dimension, pos, &nbt, true, 2, 10);
        let loaded = client_controller(dimension, pos);
        assert!(loaded.enabled);
        assert!(loaded.client_formed());
        assert_eq!(loaded.client_progress(), 2);
        assert_eq!(loaded.client_max_progress(), 10);

        client_apply_sync(
            dimension,
            pos,
            true,
            false,
            true,
            6,
            10,
            [(1, stack(keys[0], 2))],
        );
        let synced = client_controller(dimension, pos);
        assert!(!synced.enabled, "payload enabled=false");
        // O load do cliente zera `clientProcessing`; o primeiro sync com
        // processing=true nao e' a mesma execucao, entao previous = progress.
        assert_eq!(synced.client_previous_progress(), 6);
        assert_eq!(synced.client_progress(), 6);
        assert_eq!(synced.client_stacks.len(), 1);

        // Segundo sync na mesma execucao: previous = progresso anterior.
        client_apply_sync(dimension, pos, true, false, true, 8, 10, []);
        let continued = client_controller(dimension, pos);
        assert_eq!(continued.client_previous_progress(), 6);
        assert_eq!(continued.client_progress(), 8);

        reset_client(dimension, pos);
        assert_eq!(client_controller(dimension, pos), WorldItemController::default());

        client_apply_sync(dimension, pos, true, true, false, 0, 0, []);
        clear_client();
        assert_eq!(client_controller(dimension, pos), WorldItemController::default());
    }
}
