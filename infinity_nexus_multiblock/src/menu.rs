//! Menu do controlador de multiblock (NeoForge: `MultiblockMenu` e
//! `MultiblockMenuLayout`).
//!
//! O layout padrao tem 27 slots de container, 16 data slots (progresso, maximo,
//! 11 boosters e 3 de info) e o inventario do jogador. A montagem dinamica de
//! slots, a tela e as regras de slot entram com o processamento dos multiblocks.
//!
//! **Limitacao `[API]` (P2-6)**: o Horizon so dispara `menu_slot_changed` para
//! menus mod *blockless* (`player_open_mod_menu`/`player_back_mod_menu_slots`),
//! nao para menus de block entity como o do controlador; `menu_slot_take` e'
//! somente escuta pos-clique (sem retorno nem escrita no cursor) e
//! `menu_slot_pickup`/`menu_slot_rules` sao consultas somente leitura. Por
//! isso `MultiblockSlot.setByPlayer`/`remove` (`onFluidSlotPlaced`/
//! `onFluidSlotTaken`, `onResourceSlotPlaced`/`onResourceSlotTaken`) nao podem
//! ser ligados ao clique real de um slot de BE: so o caminho de shift-click
//! (`menu_quick_move` -> `controller::quick_move_special`) esta ligado e
//! reproduz `quickMoveFluidSlot`; clique simples em slot FLUID/RESOURCE nao
//! drena/enche. `broadcastChanges()` sincrono tambem nao existe para menu de
//! BE: usa-se `set_changed` no BE + `pending_changed`/`pending_sync` drenados
//! no tick. API necessaria: hook de place/take de slot de menu de BE com
//! cursor/transacao e broadcast/sync imediato de slots.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use mod_api::{
    Compound, Host, Identifier, ItemStack, LoopContext, MenuContainer, MenuPart,
    MenuSlotRulesEvent, MenuStillValidEvent, MenuTransferEvent, RecipeTransferResult,
    RuntimeSprite, ServerHost, Tag, TextureAtlas,
};

use infinity_nexus_core::utils::{
    compound_get, copy_with_count, effective_max_stack_size, is_same_item_same_components,
};

use crate::definitions::layout::{MultiblockMenuLayout, SlotPlacement};
use crate::definitions::types::{ItemSlotRole, MultiblockDefinition, SlotLock};
use crate::state::{self, Runtime};

/// Sprites de GUI do mod (`textures/gui/gui_base.png` e `jei_base.png`): entram
/// no atlas da GUI no load/reload e sao desenhados com `DrawContext::sprite`.
pub const SPRITE_GUI_BASE: &str = "infinity_nexus_multiblock:gui/gui_base";
pub const SPRITE_JEI_BASE: &str = "infinity_nexus_multiblock:gui/jei_base";

/// Tamanho da tela padrao (`MultiblockScreen`: 176x166).
pub const SCREEN_WIDTH: f32 = 176.0;
pub const SCREEN_HEIGHT: f32 = 166.0;

pub fn gui_sprites() -> Vec<RuntimeSprite> {
    [
        (
            SPRITE_GUI_BASE,
            &include_bytes!("../assets/infinity_nexus_multiblock/textures/gui/gui_base.png")[..],
        ),
        (
            SPRITE_JEI_BASE,
            &include_bytes!("../assets/infinity_nexus_multiblock/textures/gui/jei_base.png")[..],
        ),
    ]
    .into_iter()
    .filter_map(|(id, png)| {
        Some(RuntimeSprite {
            atlas: TextureAtlas::Gui,
            id: Identifier::parse(id).ok()?,
            png: png.to_vec(),
        })
    })
    .collect()
}

/// Slots do container do controlador (`RestrictedItemStackHandler(54)`).
pub const DEFAULT_SLOTS: usize = 54;

/// Data slots sincronizados pelo menu.
pub const DATA_SLOTS: usize = 16;

pub const DATA_PROGRESS: usize = 0;
pub const DATA_MAX_PROGRESS: usize = 1;
pub const DATA_BOOSTERS_START: usize = 2;
pub const DATA_BOOSTERS_COUNT: usize = 11;
pub const DATA_INFO_START: usize = 13;
pub const DATA_INFO_COUNT: usize = 3;

/// Valores iniciais dos 11 boosters (`clientBoosters` do `MultiblockMenu`).
pub const DEFAULT_BOOSTERS: [i32; DATA_BOOSTERS_COUNT] =
    [1000, 0, 1000, 0, 1000, 0, 1000, 0, 1, 1000, 0];

/// Valores iniciais dos 3 slots de informacao (`clientInfo`).
pub const DEFAULT_INFO: [i32; DATA_INFO_COUNT] = [0; DATA_INFO_COUNT];

/// Raio de `Container.stillValidBlockEntity(controller, player, 32)`.
pub const STILL_VALID_DISTANCE: i32 = 32;

/// Leitura dos data slots sincronizados do menu (`ContainerData` do
/// `MultiblockMenu`: indice 0 progresso, 1 progresso maximo, 2..13 boosters e
/// 13..16 info). Indice ausente (antes do primeiro pacote ou fora da lista) cai
/// no default do cliente (`clientProgress`/`clientMaxProgress` 0,
/// `clientBoosters`, `clientInfo`).
#[derive(Clone, Copy, Debug)]
pub struct SyncedData<'a> {
    data: &'a [i32],
}

impl<'a> SyncedData<'a> {
    pub const fn new(data: &'a [i32]) -> Self {
        Self { data }
    }

    pub const fn raw(self) -> &'a [i32] {
        self.data
    }

    fn at(self, index: usize, fallback: i32) -> i32 {
        self.data.get(index).copied().unwrap_or(fallback)
    }

    /// `progressData.get(0)`.
    pub fn progress(self) -> i32 {
        self.at(DATA_PROGRESS, 0)
    }

    /// `progressData.get(1)`.
    pub fn max_progress(self) -> i32 {
        self.at(DATA_MAX_PROGRESS, 0)
    }

    /// `progressData.get(2 + index)`: os 11 boosters exibidos na tela.
    pub fn booster(self, index: usize) -> i32 {
        let fallback = DEFAULT_BOOSTERS.get(index).copied().unwrap_or(0);
        self.at(DATA_BOOSTERS_START + index, fallback)
    }

    /// Os 11 boosters de uma vez.
    pub fn boosters(self) -> [i32; DATA_BOOSTERS_COUNT] {
        std::array::from_fn(|index| self.booster(index))
    }

    /// `progressData.get(2 + 11 + index)`: status de info (estrutura,
    /// dimensao, receita).
    pub fn info(self, index: usize) -> i32 {
        let fallback = DEFAULT_INFO.get(index).copied().unwrap_or(0);
        self.at(DATA_INFO_START + index, fallback)
    }

    /// Os 3 slots de info de uma vez.
    pub fn info_all(self) -> [i32; DATA_INFO_COUNT] {
        std::array::from_fn(|index| self.info(index))
    }
}

/// Os 16 data slots como o `progressData.get` do servidor no
/// `MultiblockMenu`: progresso (`recipe.progress`), maximo
/// (`recipe.max_progress`), 11 boosters (`boosterDisplayData`) e 3 de info
/// (`infoStatus` cacheado no runtime por game time: `[recipe, build,
/// dimension]`).
pub fn server_data(
    runtime: &Runtime,
    definition: Option<&MultiblockDefinition>,
) -> [i32; DATA_SLOTS] {
    let mut values = [0i32; DATA_SLOTS];
    values[DATA_PROGRESS] = runtime.recipe.progress;
    values[DATA_MAX_PROGRESS] = runtime.recipe.max_progress;
    let boosters = crate::state::booster_display_data(runtime, definition);
    values[DATA_BOOSTERS_START..DATA_BOOSTERS_START + DATA_BOOSTERS_COUNT]
        .copy_from_slice(&boosters);
    values[DATA_INFO_START..DATA_INFO_START + DATA_INFO_COUNT]
        .copy_from_slice(&runtime.recipe.cached_info_status);
    values
}

/// Publica `values` em `data` (os `data` slots do BE no tick do servidor),
/// crescendo para `DATA_SLOTS` se preciso. Retorna true se tamanho ou algum
/// valor mudou (a resposta do tick vira `Changed` e o menu transmite os slots).
pub fn apply_server_data(data: &mut Vec<i32>, values: [i32; DATA_SLOTS]) -> bool {
    let mut changed = data.len() != DATA_SLOTS;
    if changed {
        data.resize(DATA_SLOTS, 0);
    }
    for (slot, value) in data.iter_mut().zip(values) {
        if *slot != value {
            *slot = value;
            changed = true;
        }
    }
    changed
}

/// Layout efetivo do menu para uma definicao (`MultiblockMenuLayout.create`),
/// com fallback no layout padrao quando a definicao nao existe ou o gui
/// customizado e' invalido.
pub fn layout_for(definition: Option<&MultiblockDefinition>) -> MultiblockMenuLayout {
    match MultiblockMenuLayout::create(definition) {
        Ok(layout) => layout,
        Err(_) => MultiblockMenuLayout::create(None)
            .unwrap_or_else(|error| panic!("default multiblock layout is valid: {error}")),
    }
}

/// Definicao configurada no NBT do BE em `pos` (`None` sem BE/definicao).
pub fn definition_at(
    host: &dyn Host,
    pos: Option<[i32; 3]>,
) -> Option<std::sync::Arc<MultiblockDefinition>> {
    pos.and_then(|pos| {
        let level = host.level(host.dimension())?;
        let entity = host.block_entity(level, pos)?;
        let nbt = entity.data(host)?;
        state::definition(&nbt)
    })
}

/// Chave sentinela que o cliente do motor guarda no block entity copiado de
/// um menu de mod cujo bloco nao e' um `BlockEntity` vanilla: nesse caso
/// `MenuSlotContext.pos` chega no `menu_slot_rules` do cliente com esta chave
/// (e nao com a posicao real, que so os hooks de tela recebem em
/// `ClientHost::screen_pos`).
pub const CLIENT_PLACEHOLDER_POS: [i32; 3] = [i32::MIN, 0, 0];

/// Layout da definicao do controlador aberto no cliente. O `screen_init_post`
/// e o `screen_draw_v2` leem o NBT na posicao real (`screen_pos`) e gravam o
/// layout aqui para a predicao do cliente (`menu_slot_rules`) usar o mesmo
/// layout do servidor.
static CLIENT_LAYOUT: Mutex<Option<MultiblockMenuLayout>> = Mutex::new(None);

/// Guarda o layout do controlador aberto no cliente.
pub fn set_client_layout(layout: MultiblockMenuLayout) {
    let mut guard = CLIENT_LAYOUT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(layout);
}

/// Esquece o layout do controlador aberto no cliente (tela fechou).
pub fn clear_client_layout() {
    let mut guard = CLIENT_LAYOUT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = None;
    let mut server_guard = CLIENT_SERVER_LAYOUT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *server_guard = None;
}

/// Layout guardado pelos hooks de tela do cliente, se houver.
pub fn client_layout() -> Option<MultiblockMenuLayout> {
    CLIENT_LAYOUT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Layout vindo do servidor pelo `menu_extra_data` (lido no cliente em
/// `screen_extra_data` na abertura da tela). `None` quando o servidor nao
/// mandou bytes; quando presente precede o layout derivado do NBT sincronizado,
/// como o `MultiblockMenu.layout()` lido do pacote de abertura no Java (9.30).
static CLIENT_SERVER_LAYOUT: Mutex<Option<MultiblockMenuLayout>> = Mutex::new(None);

/// Guarda (ou limpa) o layout enviado pelo servidor na abertura do menu.
pub fn set_client_server_layout(layout: Option<MultiblockMenuLayout>) {
    let mut guard = CLIENT_SERVER_LAYOUT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = layout;
}

/// Layout enviado pelo servidor na abertura do menu, se houver.
pub fn client_server_layout() -> Option<MultiblockMenuLayout> {
    CLIENT_SERVER_LAYOUT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Layout efetivo da tela do cliente: o enviado pelo servidor
/// (`menu_extra_data`/`screen_extra_data`) quando presente; senao o derivado
/// da definicao do BE sincronizado (`layout_for`).
pub fn client_layout_for(definition: Option<&MultiblockDefinition>) -> MultiblockMenuLayout {
    client_server_layout().unwrap_or_else(|| layout_for(definition))
}

/// Decodifica os bytes de `menu_extra_data` (`ClientHost::screen_extra_data`)
/// no layout do menu. Ausente/vazio devolve `None`; bytes invalidos tambem
/// (com log) para a tela cair no layout derivado do NBT do BE.
pub fn layout_from_extra_data(
    host: &dyn Host,
    bytes: Option<&[u8]>,
) -> Option<MultiblockMenuLayout> {
    let bytes = bytes?;
    if bytes.is_empty() {
        return None;
    }
    match crate::persistence::decode_menu_layout_wire(bytes, host) {
        Ok(layout) => Some(layout),
        Err(error) => {
            log::warn!("Invalid menu_extra_data layout ({error}); using BE NBT layout");
            None
        }
    }
}

/// `slotLocks` do controlador aberto no cliente (chave -> trava), lido do NBT
/// do BE na posicao real (`screen_pos`) pelos hooks de tela. O contexto do
/// menu no cliente usa a posicao sentinela (`CLIENT_PLACEHOLDER_POS`), entao a
/// predicao de `menu_slot_rules` usa este cache, e a tela usa para desenhar os
/// ghosts/pins (9.22/9.25).
static CLIENT_SLOT_LOCKS: Mutex<Vec<(String, SlotLock)>> = Mutex::new(Vec::new());

/// Guarda os locks do controlador aberto no cliente.
pub fn set_client_slot_locks(locks: Vec<(String, SlotLock)>) {
    let mut guard = CLIENT_SLOT_LOCKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = locks;
}

/// Esquece os locks do controlador aberto no cliente (tela fechou).
pub fn clear_client_slot_locks() {
    let mut guard = CLIENT_SLOT_LOCKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.clear();
}

/// Locks guardados pelos hooks de tela do cliente.
pub fn client_slot_locks() -> Vec<(String, SlotLock)> {
    CLIENT_SLOT_LOCKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Estado de fluidos do controlador no cliente (`MultiblockFluidHandler` +
/// `fluidSlotTanks` do BE). O cliente do Horizon nao expoe o BE tipado do mod;
/// reconstruimos o handler a partir do NBT sincronizado (`fluid`) e da
/// definicao lida em `screen_pos`, como `blockEntity.fluidHandler()` no Java.
#[derive(Clone)]
pub struct ClientFluidState {
    pub handler: crate::storage::MultiblockFluidHandler,
    pub slot_tanks: Vec<(String, String)>,
}

static CLIENT_FLUIDS: Mutex<Option<ClientFluidState>> = Mutex::new(None);

/// Guarda o estado de fluidos do controlador aberto no cliente.
pub fn set_client_fluids(state: ClientFluidState) {
    let mut guard = CLIENT_FLUIDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(state);
}

/// Esquece o estado de fluidos do controlador aberto no cliente.
pub fn clear_client_fluids() {
    let mut guard = CLIENT_FLUIDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = None;
}

/// Estado de fluidos guardado pelos hooks de tela do cliente, se houver.
pub fn client_fluids() -> Option<ClientFluidState> {
    CLIENT_FLUIDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Monta o estado de fluidos do cliente a partir do NBT do BE (`fluid` +
/// `FluidSlotTanks`) e dos tanques da definicao. `nbt` ausente deixa o
/// handler vazio (mesmos tanques da definicao) e sem escolhas de tanque.
pub fn client_fluid_state_from_nbt(
    host: &dyn Host,
    nbt: Option<&Compound>,
    definition: Option<&MultiblockDefinition>,
) -> ClientFluidState {
    let tanks = definition
        .map(|definition| definition.fluid_tanks.clone())
        .unwrap_or_default();
    let handler = crate::storage::MultiblockFluidHandler::new(tanks, || {});
    let mut slot_tanks = Vec::new();
    if let Some(nbt) = nbt {
        if let Some(Tag::Compound(fluid)) = compound_get(nbt, crate::persistence::KEY_FLUID) {
            handler.deserialize(host, fluid);
        }
        slot_tanks = crate::persistence::read_fluid_slot_tanks(nbt);
    }
    ClientFluidState {
        handler,
        slot_tanks,
    }
}

/// Le o NBT do BE em `pos` e monta o estado de fluidos do cliente.
pub fn client_fluid_state_at(
    host: &dyn Host,
    pos: [i32; 3],
    definition: Option<&MultiblockDefinition>,
) -> ClientFluidState {
    let nbt = (|| {
        let level = host.level(host.dimension())?;
        let entity = host.block_entity(level, pos)?;
        entity.data(host)
    })();
    client_fluid_state_from_nbt(host, nbt.as_ref(), definition)
}

/// Estado de energia/recursos do controlador no cliente, reconstruido do NBT
/// sincronizado (`energy`, `resources`) e da definicao, como
/// `blockEntity.energyStorage()`/`resourceStorage(kind)` no Java.
///
/// As barras e os tooltips da tela (9.28) leem daqui; os storages sao criados
/// sem callback (o cliente so observa; `deserialize` nao notifica o servidor).
/// Para kind registrado em `MultiblockAddons`, usa
/// `type.createStorage(definition, config, noop)` (9.48), preservando
/// validacao/nome/cor do addon. Sem tipo registrado (definicao manual), cai no
/// fallback generico: config (`resource_configs[kind]`) ou, se ela nao render
/// tanques, os `ResourceTankInfo` de `resource_tanks[kind]` convertidos em
/// `ResourceTankConfig` com limites = capacidade, sem filtro/porta.
#[derive(Clone)]
pub struct ClientStorageState {
    pub energy: Option<crate::storage::MultiblockEnergyStorage>,
    pub resources: BTreeMap<String, crate::storage::MultiblockResourceStorage>,
}

impl ClientStorageState {
    /// `blockEntity.resourceStorage(kind)`.
    pub fn resource_storage(
        &self,
        kind: &str,
    ) -> Option<&crate::storage::MultiblockResourceStorage> {
        self.resources.get(kind)
    }
}

static CLIENT_STORAGES: Mutex<Option<ClientStorageState>> = Mutex::new(None);

/// Guarda o estado de energia/recursos do controlador aberto no cliente.
pub fn set_client_storages(state: ClientStorageState) {
    let mut guard = CLIENT_STORAGES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(state);
}

/// Esquece o estado de energia/recursos do controlador aberto no cliente.
pub fn clear_client_storages() {
    let mut guard = CLIENT_STORAGES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = None;
}

/// Estado de energia/recursos guardado pelos hooks de tela do cliente.
pub fn client_storages() -> Option<ClientStorageState> {
    CLIENT_STORAGES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Monta o estado de energia/recursos do cliente a partir do NBT do BE
/// (`energy` + `resources`) e da definicao. Sem NBT os storages ficam com os
/// valores zerados; sem definicao nao ha storage nenhum.
pub fn client_storage_state_from_nbt(
    nbt: Option<&Compound>,
    definition: Option<&MultiblockDefinition>,
) -> ClientStorageState {
    let Some(definition) = definition else {
        return ClientStorageState {
            energy: None,
            resources: BTreeMap::new(),
        };
    };

    let energy = definition.energy.as_ref().and_then(|config| {
        if config.capacity < 0 || config.max_receive < 0 || config.max_extract < 0 {
            log::warn!(
                "Ignoring invalid energy storage in definition '{}'",
                definition.id
            );
            return None;
        }
        let mut storage = crate::storage::MultiblockEnergyStorage::new(
            config.id.clone(),
            config.capacity,
            config.max_receive,
            config.max_extract,
        );
        if let Some(nbt) = nbt {
            if let Some(Tag::Compound(energy)) =
                compound_get(nbt, crate::persistence::KEY_ENERGY)
            {
                storage.deserialize(energy);
            }
        }
        Some(storage)
    });

    let mut resources = BTreeMap::new();
    if !definition.resource_kinds().is_empty() {
        let snapshot = crate::definitions::registry::registry_snapshot();
        let nbt_resources = nbt.and_then(|nbt| match compound_get(nbt, crate::persistence::KEY_RESOURCES) {
            Some(Tag::Compound(map)) => Some(map),
            _ => None,
        });
        for kind in definition.resource_kinds() {
            if kind.trim().is_empty() {
                continue;
            }
            let storage = if let Some(type_) = crate::addons::MultiblockAddons::get(kind) {
                type_.create_storage(
                    definition,
                    definition.resource_configs.get(kind),
                    Arc::new(|| {}),
                )
            } else {
                let parsed = crate::storage::parse_resource_tanks(
                    definition.resource_configs.get(kind),
                    &snapshot,
                );
                let tanks = definition.resource_tanks(kind);
                let configs = if !parsed.is_empty() || tanks.is_empty() {
                    parsed
                } else {
                    tanks
                        .iter()
                        .map(|tank| crate::storage::ResourceTankConfig {
                            id: tank.id.clone(),
                            capacity: tank.capacity,
                            max_receive: tank.capacity,
                            max_extract: tank.capacity,
                            filter: Vec::new(),
                            port: None,
                        })
                        .collect()
                };
                crate::storage::MultiblockResourceStorage::new(
                    kind.to_string(),
                    configs,
                    || {},
                )
            };
            if let Some(nbt_resources) = nbt_resources {
                if let Some(Tag::Compound(child)) = compound_get(nbt_resources, kind) {
                    storage.deserialize(child);
                }
            }
            resources.insert(kind.to_string(), storage);
        }
    }

    ClientStorageState { energy, resources }
}

/// Le o NBT do BE em `pos` e monta o estado de energia/recursos do cliente.
pub fn client_storage_state_at(
    host: &dyn Host,
    pos: [i32; 3],
    definition: Option<&MultiblockDefinition>,
) -> ClientStorageState {
    let nbt = (|| {
        let level = host.level(host.dimension())?;
        let entity = host.block_entity(level, pos)?;
        entity.data(host)
    })();
    client_storage_state_from_nbt(nbt.as_ref(), definition)
}

/// `blockEntity.fluidSlotTankIndex(slotIndex)` no cliente, usando o cache de
/// fluidos da tela (mesmo `fluidSlotTankIndex` do `MultiblockSlotController`).
pub fn client_fluid_slot_tank_index(
    layout: &MultiblockMenuLayout,
    fluids: Option<&ClientFluidState>,
    slot_index: i32,
) -> i32 {
    let Some(fluids) = fluids else {
        return -1;
    };
    state::fluid_slot_tank_index_in(
        layout,
        Some(&fluids.handler),
        &fluids.slot_tanks,
        slot_index,
    )
}

/// `slotLockAt(slot)` do `menu_slot_rules`: no servidor le `SlotLocks` do NBT
/// do BE em `pos`; no cliente (posicao sentinela ou sem BE alcancavel pelo
/// contexto) usa o cache da tela. Sem NBT nem cache, nao ha trava.
pub fn slot_lock_for_menu(
    host: &dyn Host,
    pos: Option<[i32; 3]>,
    layout: &MultiblockMenuLayout,
    slot: usize,
) -> Option<SlotLock> {
    let Ok(slot_index) = i32::try_from(slot) else {
        return None;
    };
    let locks: Vec<(String, SlotLock)> = match pos {
        Some(pos) if pos != CLIENT_PLACEHOLDER_POS => {
            let from_nbt = (|| {
                let level = host.level(host.dimension())?;
                let entity = host.block_entity(level, pos)?;
                let nbt = entity.data(host)?;
                Some(crate::persistence::read_slot_locks(&nbt, host))
            })();
            match from_nbt {
                Some(locks) => locks,
                None => client_slot_locks(),
            }
        }
        _ => client_slot_locks(),
    };
    state::slot_lock_in(layout, &locks, slot_index).cloned()
}

/// Locks gravados no NBT do BE em `pos` (`SlotLocks` lidos por
/// `persistence::read_slot_locks`); sem BE/NBT devolve vazio. Usado pelos hooks
/// de tela do cliente para alimentar o cache de `menu_slot_rules` e desenhar
/// ghosts/pins (9.22).
pub fn slot_locks_at(host: &dyn Host, pos: [i32; 3]) -> Vec<(String, SlotLock)> {
    (|| {
        let level = host.level(host.dimension())?;
        let entity = host.block_entity(level, pos)?;
        let nbt = entity.data(host)?;
        Some(crate::persistence::read_slot_locks(&nbt, host))
    })()
    .unwrap_or_default()
}

/// Layout efetivo dada a definicao resolvida no NBT, a posicao do contexto do
/// menu e o layout do cliente: definicao manda; na posicao sentinela do
/// cliente (sem NBT alcancavel pelo contexto) vale o layout lido pela tela;
/// senao, layout padrao.
pub fn effective_layout(
    definition: Option<&MultiblockDefinition>,
    pos: Option<[i32; 3]>,
    client_layout: Option<&MultiblockMenuLayout>,
) -> MultiblockMenuLayout {
    if let Some(definition) = definition {
        return layout_for(Some(definition));
    }
    if pos == Some(CLIENT_PLACEHOLDER_POS) {
        if let Some(layout) = client_layout {
            return layout.clone();
        }
    }
    layout_for(None)
}

/// Layout do BE em `pos` (definicao configurada no NBT do BE), ou o layout
/// padrao quando nao ha BE/definicao. No cliente, a posicao sentinela do menu
/// usa o layout que a tela leu da posicao real (`screen_pos`). Equivale ao
/// `menuLayout` do BE, derivado da definicao em `MultiblockSlotController.configure`.
pub fn layout_at(host: &dyn Host, pos: Option<[i32; 3]>) -> MultiblockMenuLayout {
    let definition = definition_at(host, pos);
    let cached = if pos == Some(CLIENT_PLACEHOLDER_POS) {
        client_layout()
    } else {
        None
    };
    effective_layout(definition.as_deref(), pos, cached.as_ref())
}

/// Converte o layout da definicao no `Screen` que o hook `screen` devolve ao
/// motor. Cada slot do layout fica no topo esquerdo do item (`x`, `y + 1`,
/// como `MultiblockMenu` do Java); os slots do container fora do layout ficam
/// `None` (ocultos, e o servidor tambem os remove do menu). Dimensoes e
/// inventario do jogador vem do layout (`MultiblockMenuLayout.width/height/
/// playerInventoryX/Y`).
///
/// `[API]` P3-5: o `Screen`/menu do Horizon cobre os 54 slots fixos do
/// container do BE (`DEFAULT_SLOTS`); placements com indice `>=54` (definicao
/// logica maior que o backing) sao ignorados aqui e em `menu_slot_rules`.
pub fn screen_layout_for(layout: &MultiblockMenuLayout) -> mod_api::Screen {
    let mut slots = vec![None; DEFAULT_SLOTS];
    for placement in &layout.slots {
        if let Ok(index) = usize::try_from(placement.index) {
            if index < DEFAULT_SLOTS {
                slots[index] = Some([placement.x as f32, (placement.y + 1) as f32]);
            }
        }
    }
    mod_api::Screen {
        width: layout.width as f32,
        height: layout.height as f32,
        slots,
        inventory_y: layout.player_inventory_y as f32,
        inventory_x: layout.player_inventory_x as f32,
        own_labels: true,
        own_background: true,
        recipe_book: None,
        recipe_book_toggle: None,
    }
}

/// `Screen` do layout padrao (sem definicao): usado como fallback quando o
/// hook `screen` nao tem o layout do controlador aberto em cache.
pub fn screen_layout() -> mod_api::Screen {
    screen_layout_for(&layout_for(None))
}

/// Layout guardado entre a leitura do BE e o hook `screen`, que recebe so o
/// bloco e nao a posicao: usado para montar o `Screen` da abertura.
///
/// `SERVER_OPENING_LAYOUT` fica ativo somente durante `player.open_menu` no
/// servidor (o `native_hidden_slots` pergunta o `screen` nesse intervalo);
/// `CLIENT_OPENING_LAYOUT` e gravado no clique direito do cliente, antes de o
/// pacote `OpenScreen` chegar. Em mundo integrado os dois lados dividem a
/// mesma instancia wasm, por isso sao campos separados.
static SERVER_OPENING_LAYOUT: Mutex<Option<MultiblockMenuLayout>> = Mutex::new(None);
static CLIENT_OPENING_LAYOUT: Mutex<Option<MultiblockMenuLayout>> = Mutex::new(None);

/// Grava (ou limpa) o layout do menu que o servidor esta abrindo.
pub fn set_server_opening_layout(layout: Option<MultiblockMenuLayout>) {
    let mut guard = SERVER_OPENING_LAYOUT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = layout;
}

/// Layout do menu que o servidor esta abrindo, se o `player.open_menu` esta
/// em andamento.
pub fn server_opening_layout() -> Option<MultiblockMenuLayout> {
    SERVER_OPENING_LAYOUT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Grava (ou limpa) o layout do controlador clicado pelo cliente.
pub fn set_client_opening_layout(layout: Option<MultiblockMenuLayout>) {
    let mut guard = CLIENT_OPENING_LAYOUT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = layout;
}

/// Layout do controlador clicado pelo cliente, usado pelo hook `screen` na
/// abertura do `OpenScreen`.
pub fn client_opening_layout() -> Option<MultiblockMenuLayout> {
    CLIENT_OPENING_LAYOUT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Layout que o hook `screen` deve devolver: o do servidor durante o
/// `player.open_menu`, senao o do clique direito do cliente.
pub fn opening_screen_layout() -> Option<MultiblockMenuLayout> {
    server_opening_layout().or_else(client_opening_layout)
}

/// Decodifica o `MenuLayout` guardado no NBT do BE (chave `MenuLayout`), e nao
/// o NBT inteiro do bloco: o composto interno e' o que `write_slots` grava.
fn decode_be_layout(nbt: &Compound, host: &dyn Host) -> Option<MultiblockMenuLayout> {
    let Tag::Compound(layout) = compound_get(nbt, crate::persistence::KEY_MENU_LAYOUT)? else {
        return None;
    };
    crate::persistence::decode_menu_layout(layout, host).ok()
}

/// Layout persistido no NBT do BE em `pos` (`MenuLayout`), se houver.
pub fn nbt_layout_at(host: &dyn Host, pos: [i32; 3]) -> Option<MultiblockMenuLayout> {
    (|| {
        let level = host.level(host.dimension())?;
        let entity = host.block_entity(level, pos)?;
        let nbt = entity.data(host)?;
        decode_be_layout(&nbt, host)
    })()
}

/// Layout do controlador em `pos` lido no lado do cliente (NBT sincronizado,
/// ou a definicao quando o `MenuLayout` ainda nao chegou).
pub fn layout_for_position(host: &dyn Host, pos: [i32; 3]) -> MultiblockMenuLayout {
    nbt_layout_at(host, pos)
        .unwrap_or_else(|| layout_for(definition_at(host, Some(pos)).as_deref()))
}

/// Procura o `SlotPlacement` cujo indice no container e' `slot`.
pub fn placement_for(layout: &MultiblockMenuLayout, slot: usize) -> Option<&SlotPlacement> {
    let index = i32::try_from(slot).ok()?;
    layout
        .slots
        .iter()
        .find(|placement| placement.index == index)
}

/// O que o hook `menu_quick_move` faz com um shift-click antes do roteamento
/// padrao do motor (`MultiblockMenu.quickMoveStack`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickMoveAction {
    /// Deixa o roteamento padrao do menu `Kind::Mod` mover o stack (com as
    /// regras de `menu_slot_rules`).
    Default,
    /// Cancela sem mover nada: slot do container fora do layout, que no Java
    /// nao existe no menu.
    Ignore,
    /// Slot `FLUID`/`RESOURCE` do layout: caminho especial
    /// `MultiblockSlot.remove(1)` + `quickMoveFluidSlot` (um item por vez,
    /// ver [`simulate_quick_move_special`]).
    FluidResource,
}

/// Decisao do `menu_quick_move` para `slot` (indice do menu: `0..container_slots`
/// = container do BE, depois inventario do jogador).
///
/// No Java `MultiblockMenu.quickMoveStack` chama `quickMoveFluidSlot` quando o
/// slot clicado e' `MultiblockSlot` com papel `FLUID` ou `RESOURCE`
/// (`MultiblockSlot.isFluid()`/`isResource()`); os demais slots do layout
/// seguem `moveItemStackTo` e slots fora do layout nao existem no menu.
///
/// Aqui o menu tem os 54 slots do container, e o layout e' aplicado por
/// `menu_slot_rules`. Um stack que sai inteiro do slot clicado nao pode ser
/// escrito em `event.stack` (o `ItemStack` da API e' sempre nao-vazio, entao o
/// `settle` do motor nao consegue esvaziar o slot pelo hook), por isso os
/// slots comuns do layout seguem o roteamento padrao do motor (`Kind::Mod` +
/// `menu_slot_rules`), que move o stack inteiro como o Java. Slots do
/// container fora do layout sao cancelados para nao serem esvaziados por
/// clique (no Java nem existiriam no menu). Slots `FLUID`/`RESOURCE` usam o
/// caminho especial no `controller::menu_quick_move`.
pub fn quick_move_action(
    layout: &MultiblockMenuLayout,
    container_slots: usize,
    slot: usize,
) -> QuickMoveAction {
    if slot >= container_slots {
        return QuickMoveAction::Default;
    }
    match placement_for(layout, slot).map(|placement| placement.role) {
        Some(ItemSlotRole::Fluid | ItemSlotRole::Resource) => QuickMoveAction::FluidResource,
        Some(_) => QuickMoveAction::Default,
        None => QuickMoveAction::Ignore,
    }
}

/// Slots do inventario do jogador no modelo do quick-move: os 36 slots
/// principais do `Inventory` (0..9 hotbar, 9..36 principal). O offhand e' o
/// slot 40 (`PLAYER_OFFHAND_SLOT`) fora do array, como no motor.
pub const PLAYER_INVENTORY_SIZE: usize = 36;
/// Numero do `Inventory` para o offhand (`Inventory.SLOT_OFFHAND`).
pub const PLAYER_OFFHAND_SLOT: u32 = 40;

/// Inventario do jogador para simular `Inventory.add` no quick-move especial
/// sem tocar no jogador real antes de decidir o plano.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerInventoryModel {
    pub slots: [Option<ItemStack>; PLAYER_INVENTORY_SIZE],
    pub offhand: Option<ItemStack>,
}

impl Default for PlayerInventoryModel {
    fn default() -> Self {
        Self::empty()
    }
}

impl PlayerInventoryModel {
    pub fn empty() -> Self {
        Self {
            slots: [const { None }; PLAYER_INVENTORY_SIZE],
            offhand: None,
        }
    }

    /// Monta o modelo a partir de `PlayersServerHost::player_inventory_slots`
    /// (pares `(slot, stack)` nao vazios com os numeros do `Inventory`: 0..36
    /// principais, 40 offhand; armadura 36..39, corpo 41 e sela 42 ficam de
    /// fora, como no `Inventory.add`).
    pub fn from_slots(slots: &[(u32, ItemStack)]) -> Self {
        let mut model = Self::empty();
        for (slot, stack) in slots {
            match *slot {
                0..=35 => {
                    if let Some(entry) = model.slots.get_mut(*slot as usize) {
                        *entry = Some(stack.clone());
                    }
                }
                40 => model.offhand = Some(stack.clone()),
                _ => {}
            }
        }
        model
    }

    /// Stack atual de um numero do `Inventory` (0..36 ou 40), ou `None`.
    pub fn slot(&self, slot: u32) -> Option<&ItemStack> {
        match slot {
            0..=35 => self.slots.get(slot as usize).and_then(Option::as_ref),
            40 => self.offhand.as_ref(),
            _ => None,
        }
    }
}

/// `Inventory.add` do motor (`horizon-client/src/game/items/inventory_add.rs`)
/// sobre o modelo do jogador: stack danificado vai inteiro ao primeiro slot
/// vazio (ou some no criativo sem vaga); stack com proveniencia tambem nao
/// divide nem mescla; o resto mescla em stacks iguais na ordem slot
/// selecionado -> offhand -> 0..36, depois ocupa slots vazios 0..36.
///
/// Devolve a sobra (`None` = tudo encaixou, ou foi perdido no ramo
/// danificado+instabuild) sem nunca gravar contagem zero em `ItemStack`
/// (a API guest exige contagem >= 1).
///
/// Nao reutiliza `lan/menu.rs::add_to_inventory` (que apenas embrulha
/// `crate::menu::inventory_add`): aqui replica-se o proprio
/// `game/items/inventory_add.rs`, que e' o `Inventory.add` chamado pelo
/// `quickMoveFluidSlot` do servidor.
pub fn player_inventory_add(
    model: &mut PlayerInventoryModel,
    selected: usize,
    max: u32,
    instabuild: bool,
    damaged: bool,
    is_air: bool,
    stack: &ItemStack,
) -> Option<ItemStack> {
    if stack.count() == 0 || is_air {
        return None;
    }
    if damaged {
        if let Some(index) = model.slots.iter().position(Option::is_none) {
            model.slots[index] = Some(stack.clone());
            return None;
        }
        return if instabuild { None } else { Some(stack.clone()) };
    }
    if stack.provenance_flagged() {
        if stack.count() > max {
            return Some(stack.clone());
        }
        if let Some(index) = model.slots.iter().position(Option::is_none) {
            model.slots[index] = Some(stack.clone());
            return None;
        }
        return Some(stack.clone());
    }
    let selected = selected.min(PLAYER_INVENTORY_SIZE - 1);
    let offhand_index = PLAYER_OFFHAND_SLOT as usize;
    let mut remaining = stack.count();
    let mut order = Vec::with_capacity(PLAYER_INVENTORY_SIZE + 1);
    order.push(selected);
    order.push(offhand_index);
    for index in 0..PLAYER_INVENTORY_SIZE {
        if index != selected {
            order.push(index);
        }
    }
    for candidate in order {
        let target = if candidate == offhand_index {
            &mut model.offhand
        } else {
            &mut model.slots[candidate]
        };
        if let Some(existing) = target.as_mut() {
            if existing.count() < max && is_same_item_same_components(existing, stack) {
                let moved = (max - existing.count()).min(remaining);
                if moved > 0 && existing.set_count(existing.count() + moved).is_ok() {
                    remaining -= moved;
                    if remaining == 0 {
                        return None;
                    }
                }
            }
        }
    }
    for slot in model.slots.iter_mut() {
        if slot.is_none() {
            let moved = remaining.min(max);
            if moved > 0 {
                if let Some(part) = copy_with_count(stack, moved) {
                    *slot = Some(part);
                    remaining -= moved;
                    if remaining == 0 {
                        return None;
                    }
                }
            }
        }
    }
    copy_with_count(stack, remaining)
}

/// Unidade removida do slot clicado no passo do quick-move especial.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TakenUnit {
    /// Stack devolvido pelo controller (`onFluidSlotTaken`/
    /// `onResourceSlotTaken`) ou a propria unidade, se nao transformada.
    pub stack: ItemStack,
    /// `true` se o controller mudou o item/componentes (tanque ou recurso).
    pub transformed: bool,
    /// `true` se o runtime mudou mesmo devolvendo o stack igual (ex.: chave
    /// de `drainedFluidSlots` removida/relida ou `pending_changed`).
    pub runtime_changed: bool,
}

/// Contexto do loop puro de `MultiblockMenu.quickMoveFluidSlot`.
pub trait QuickMoveSpecialContext {
    /// Remove 1 unidade do slot clicado (atualizando `slot` antes, como o
    /// `super.remove(1)` do Java) e aplica o `onFluidSlotTaken`/
    /// `onResourceSlotTaken` do controller.
    fn take_unit(&mut self, slot: &mut Option<ItemStack>) -> Option<TakenUnit>;
    /// Tenta por a unidade no inventario do jogador (`Inventory.add`);
    /// devolve a sobra (`None` = tudo encaixou).
    fn add_to_inventory(&mut self, stack: ItemStack) -> Option<ItemStack>;
    /// `min(slot.getMaxStackSize(), stack.getMaxStackSize())` do slot clicado
    /// (limite `placement.limit`/container + maximo do proprio stack), para o
    /// `room` da re-fusao da sobra.
    fn slot_stack_limit(&self, stack: &ItemStack) -> u32;
    /// Registra uma sobra devolvida pelo controller (overflow do slot).
    fn record_overflow(&mut self, stack: ItemStack);
}

/// Resultado de [`simulate_quick_move_special`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpecialQuickMoveResult {
    /// Pilha final do slot clicado; `None` quando o loop do Java esvaziaria o
    /// slot (nao representavel via `Cancel`, ver `controller::menu_quick_move`).
    pub slot: Option<ItemStack>,
    /// Copia fiel de `moved` do Java: ao menos uma unidade foi para o
    /// inventario sem sobra.
    pub moved: bool,
    /// Sobras que o Java soltaria no mundo (`player.drop`); o loop breaka
    /// depois do primeiro drop, entao ha no maximo uma.
    pub drops: Vec<ItemStack>,
    /// `true` se alguma unidade foi transformada pelo controller.
    pub transformed: bool,
    /// `true` se o runtime mudou durante a simulacao (drained keys etc.).
    pub runtime_changed: bool,
}

/// Nucleo puro de `MultiblockMenu.quickMoveFluidSlot`: repete o loop do Java
/// removendo 1 unidade por vez, tentando po-la no inventario do jogador e, se
/// sobrar, re-fundindo no slot clicado ou soltando no mundo.
///
/// `keep_last_in_slot` e' o fallback representavel do Horizon: quando o loop
/// chegaria a ultima unidade (slot ficaria vazio), essa unidade e' removida e
/// transformada pelo controller, mas volta ao slot clicado em vez de ir para o
/// inventario (o `settle` do `menu_quick_move` nao consegue esvaziar o slot
/// clicado pelo hook).
pub fn simulate_quick_move_special(
    context: &mut dyn QuickMoveSpecialContext,
    initial: &ItemStack,
    keep_last_in_slot: bool,
) -> SpecialQuickMoveResult {
    let mut slot = Some(initial.clone());
    let mut moved = false;
    let mut drops = Vec::new();
    let mut transformed = false;
    let mut runtime_changed = false;
    while let Some(current) = slot.clone() {
        let current_count = current.count();
        let keep_last = keep_last_in_slot && current_count == 1;
        let Some(unit) = context.take_unit(&mut slot) else {
            break;
        };
        transformed |= unit.transformed;
        runtime_changed |= unit.runtime_changed;
        if keep_last {
            slot = Some(unit.stack);
            break;
        }
        if let Some(mut left) = context.add_to_inventory(unit.stack) {
            if slot.is_none() {
                slot = Some(left);
                break;
            }
            let mut consumed = false;
            if let Some(remaining) = slot.as_mut() {
                if is_same_item_same_components(remaining, &left) {
                    let limit = context.slot_stack_limit(remaining);
                    let room = limit.saturating_sub(remaining.count());
                    if room > 0 {
                        let move_back = room.min(left.count());
                        if remaining
                            .set_count(remaining.count() + move_back)
                            .is_ok()
                        {
                            let left_count = left.count() - move_back;
                            consumed = left_count == 0 || left.set_count(left_count).is_ok();
                        }
                    }
                }
            }
            if !consumed {
                drops.push(left);
            }
            break;
        }
        moved = true;
        if slot.as_ref().map_or(0, ItemStack::count) >= current_count {
            break;
        }
    }
    SpecialQuickMoveResult {
        slot,
        moved,
        drops,
        transformed,
        runtime_changed,
    }
}

pub struct ControllerMenuPart;

impl ControllerMenuPart {
    pub const fn new() -> Self {
        Self
    }
}

impl Default for ControllerMenuPart {
    fn default() -> Self {
        Self::new()
    }
}

#[mod_api::horizon_part]
impl MenuPart for ControllerMenuPart {
    /// Regras do `MultiblockSlot` por slot do container (`MenuContainer::Main`,
    /// `MENU_ID`, slots `0..54`; slots `>=54` do inventario logico nao existem
    /// no menu do Horizon - `[API]` P3-5). O layout vem do NBT do BE em
    /// `event.context.pos` (fallback no layout padrao). Slot fora do layout e'
    /// oculto (`may_place=false`, `max_stack=0`); OUTPUT recusa colocacao;
    /// filtro do `ItemSlot` idem; `slotLockAllows` do BE (NBT no servidor,
    /// cache da tela no cliente) idem; limite `min(placement.limit, 64, max
    /// stack do item)`.
    fn menu_slot_rules(&self, host: &dyn Host, event: &mut MenuSlotRulesEvent<'_>) {
        if event.menu != crate::MENU_ID || event.container != MenuContainer::Main {
            return;
        }
        if event.slot >= DEFAULT_SLOTS {
            return;
        }
        let layout = layout_at(host, event.context.pos);
        let Some(placement) = placement_for(&layout, event.slot) else {
            event.may_place = false;
            event.max_stack = 0;
            return;
        };
        if placement.role == ItemSlotRole::Output {
            event.may_place = false;
        } else {
            if let Some(lock) =
                slot_lock_for_menu(host, event.context.pos, &layout, event.slot)
            {
                if !lock.matches(event.stack) {
                    event.may_place = false;
                }
            }
            if let Some(filter) = placement.filter.as_ref() {
                if !filter.matches(host, event.stack) {
                    event.may_place = false;
                }
            }
        }
        let limit = (placement.limit.max(0) as u32)
            .min(crate::keys::DEFAULT_MAX_STACK)
            .min(effective_max_stack_size(host, event.stack));
        if limit < event.max_stack {
            event.max_stack = limit;
        }
    }

    /// `MultiblockMenu.stillValid`: `Container.stillValidBlockEntity(controller,
    /// player, 32)`, ou seja, a distancia do olho do jogador ao centro do bloco
    /// (`pos + 0.5`) nao passa de 32 blocos. Preserva `event.valid` (resposta
    /// vanilla: BE presente etc.).
    /// Transferencia de receita do painel nativo (`transfer_recipe_id` ->
    /// `MultiblockRecipeTransferHandler`): encaminha para `jei::menu_transfer`.
    fn menu_transfer(
        &self,
        host: &mut dyn ServerHost,
        event: &mut MenuTransferEvent<'_>,
    ) -> Option<RecipeTransferResult> {
        crate::jei::menu_transfer(host, event)
    }

    fn menu_still_valid(&self, _context: &dyn LoopContext, event: &mut MenuStillValidEvent<'_>) {
        if event.menu != crate::MENU_ID {
            return;
        }
        let center = [
            f64::from(event.pos[0]) + 0.5,
            f64::from(event.pos[1]) + 0.5,
            f64::from(event.pos[2]) + 0.5,
        ];
        let dx = event.eye[0] - center[0];
        let dy = event.eye[1] - center[1];
        let dz = event.eye[2] - center[2];
        let limit = f64::from(STILL_VALID_DISTANCE);
        let within = dx * dx + dy * dy + dz * dz <= limit * limit;
        event.valid = event.valid && within;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synced_data_reads_slots_and_falls_back_to_client_defaults() {
        let empty = SyncedData::new(&[]);
        assert_eq!(empty.progress(), 0);
        assert_eq!(empty.max_progress(), 0);
        assert_eq!(empty.boosters(), DEFAULT_BOOSTERS);
        assert_eq!(empty.info_all(), DEFAULT_INFO);

        let raw = [
            7, 100, 900, 50, 1100, 0, 1200, 100, 800, 0, 900, 0, 3, 1, 2, 0,
        ];
        let data = SyncedData::new(&raw);
        assert_eq!(data.progress(), 7);
        assert_eq!(data.max_progress(), 100);
        assert_eq!(
            data.boosters(),
            [900, 50, 1100, 0, 1200, 100, 800, 0, 900, 0, 3]
        );
        assert_eq!(data.info_all(), [1, 2, 0]);
        assert_eq!(data.info(3), 0);

        // Lista parcial: os indices ausentes caem no default do cliente.
        let partial = SyncedData::new(&[5]);
        assert_eq!(partial.progress(), 5);
        assert_eq!(partial.max_progress(), 0);
        assert_eq!(partial.booster(0), DEFAULT_BOOSTERS[0]);
        assert_eq!(partial.booster(8), DEFAULT_BOOSTERS[8]);
        assert_eq!(partial.info(0), 0);
    }

    #[test]
    fn be_nbt_layout_is_read_from_the_nested_menu_layout_compound() {
        let host = mod_api::testing::FakeHost::new();
        let mut layout = layout_for(None);
        layout.slots.truncate(1);
        layout.slots[0].id = "slot_0".to_string();
        layout.slots[0].index = 0;
        layout.slots[0].x = 80;
        layout.slots[0].y = 34;
        layout.width = 200;
        layout.height = 210;
        layout.player_inventory_x = 20;
        layout.player_inventory_y = 100;

        let mut block_entity = Compound::new();
        block_entity.insert(
            crate::persistence::KEY_MENU_LAYOUT.into(),
            Tag::Compound(crate::persistence::encode_menu_layout(&layout)),
        );
        let decoded = decode_be_layout(&block_entity, &host).expect("layout do BE");
        assert_eq!(decoded.width, 200);
        assert_eq!(decoded.height, 210);
        assert_eq!(decoded.player_inventory_x, 20);
        assert_eq!(decoded.player_inventory_y, 100);
        assert_eq!(decoded.slots.len(), 1);
        assert_eq!(decoded.slots[0].id, "slot_0");
        assert_eq!((decoded.slots[0].x, decoded.slots[0].y), (80, 34));

        // O composto interno solto nao e' o NBT do BE (nao tem a chave
        // `MenuLayout`): antes o decode rodava sobre o NBT inteiro e caia nos
        // defaults com `slots` vazio.
        assert!(decode_be_layout(&crate::persistence::encode_menu_layout(&layout), &host).is_none());
        assert!(decode_be_layout(&Compound::new(), &host).is_none());
    }

    #[test]
    fn screen_layout_follows_layout_and_hides_unused_slots() {
        let screen = screen_layout();
        assert_eq!(screen.width, SCREEN_WIDTH);
        assert_eq!(screen.height, SCREEN_HEIGHT);
        assert_eq!(screen.slots.len(), DEFAULT_SLOTS);
        assert!(screen.own_background);
        assert!(screen.own_labels);
        assert_eq!(screen.inventory_x, 8.0);
        assert_eq!(screen.inventory_y, 84.0);
        let layout = layout_for(None);
        for placement in &layout.slots {
            let index = placement.index as usize;
            assert_eq!(
                screen.slots[index],
                Some([placement.x as f32, (placement.y + 1) as f32]),
                "slot {index}"
            );
        }
        for slot in layout.slots.len()..DEFAULT_SLOTS {
            assert!(screen.slots[slot].is_none(), "slot {slot} oculto");
        }

        // Definicao logica com >54 slots (`[API]` P3-5): placements >=54 sao
        // ignorados pelo `Screen` de 54 slots, sem panic.
        let mut wide = layout_for(None);
        let mut far = wide.slots[0].clone();
        far.index = 58;
        far.x = 100;
        far.y = 120;
        wide.slots.push(far);
        wide.inventory_slot_count = 60;
        let screen = screen_layout_for(&wide);
        assert_eq!(screen.slots.len(), DEFAULT_SLOTS);
        assert!(screen.slots.iter().all(|slot| slot.map(|p| p != [100.0, 121.0]).unwrap_or(true)));

        // Layout esparso/customizado: dimensoes, inventario e so os indices
        // listados aparecem; o resto fica `None`.
        let mut custom = layout.clone();
        custom.width = 200;
        custom.height = 220;
        custom.player_inventory_x = 20;
        custom.player_inventory_y = 100;
        custom.slots = [0, 2, 5]
            .into_iter()
            .map(|index| {
                let mut placement = layout.slots[0].clone();
                placement.index = index;
                placement.x = 10 + index;
                placement.y = 20 + index;
                placement
            })
            .collect();
        let screen = screen_layout_for(&custom);
        assert_eq!(screen.width, 200.0);
        assert_eq!(screen.height, 220.0);
        assert_eq!(screen.inventory_x, 20.0);
        assert_eq!(screen.inventory_y, 100.0);
        assert_eq!(screen.slots.len(), DEFAULT_SLOTS);
        for slot in 0..DEFAULT_SLOTS {
            let expected = if matches!(slot, 0 | 2 | 5) {
                Some([(10 + slot as i32) as f32, (21 + slot as i32) as f32])
            } else {
                None
            };
            assert_eq!(screen.slots[slot], expected, "slot {slot}");
        }
    }

    #[test]
    fn default_layout_placements_cover_first_27_slots() {
        let layout = layout_for(None);
        assert_eq!(layout.width, 176);
        assert_eq!(layout.height, 166);
        assert_eq!(layout.slots.len(), 27);
        assert_eq!(layout.player_inventory_x, 8);
        assert_eq!(layout.player_inventory_y, 84);
        for slot in 0..27 {
            let placement = placement_for(&layout, slot).expect("slot in default layout");
            assert_eq!(placement.index, slot as i32);
            assert_eq!(placement.limit, 64);
            assert_eq!(placement.role, ItemSlotRole::Input);
            assert!(placement.filter.is_none());
        }
        assert!(placement_for(&layout, 27).is_none());
        assert!(placement_for(&layout, 53).is_none());
        assert!(placement_for(&layout, 54).is_none());
    }

    #[test]
    fn quick_move_ignores_container_slots_outside_the_layout() {
        let layout = layout_for(None);
        for slot in 0..27 {
            assert_eq!(
                quick_move_action(&layout, DEFAULT_SLOTS, slot),
                QuickMoveAction::Default,
                "layout slot {slot}"
            );
        }
        for slot in 27..DEFAULT_SLOTS {
            assert_eq!(
                quick_move_action(&layout, DEFAULT_SLOTS, slot),
                QuickMoveAction::Ignore,
                "hidden container slot {slot}"
            );
        }
        // Inventario do jogador (54..90): sempre roteamento padrao.
        for slot in DEFAULT_SLOTS..DEFAULT_SLOTS + 36 {
            assert_eq!(
                quick_move_action(&layout, DEFAULT_SLOTS, slot),
                QuickMoveAction::Default,
                "player slot {slot}"
            );
        }

        // Layout esparso (slots 0, 2 e 5): so esses aceitam quick move.
        let mut sparse = layout.clone();
        sparse.slots = [0, 2, 5]
            .into_iter()
            .map(|index| {
                let mut placement = layout.slots[0].clone();
                placement.index = index;
                placement
            })
            .collect();
        for slot in 0..DEFAULT_SLOTS {
            let expected = if matches!(slot, 0 | 2 | 5) {
                QuickMoveAction::Default
            } else {
                QuickMoveAction::Ignore
            };
            assert_eq!(
                quick_move_action(&sparse, DEFAULT_SLOTS, slot),
                expected,
                "sparse slot {slot}"
            );
        }
    }

    #[test]
    fn quick_move_action_routes_fluid_and_resource_slots_to_special_path() {
        let mut layout = layout_for(None);
        layout.slots[0].role = ItemSlotRole::Fluid;
        layout.slots[1].role = ItemSlotRole::Resource;
        layout.slots[2].role = ItemSlotRole::Input;
        assert_eq!(
            quick_move_action(&layout, DEFAULT_SLOTS, 0),
            QuickMoveAction::FluidResource
        );
        assert_eq!(
            quick_move_action(&layout, DEFAULT_SLOTS, 1),
            QuickMoveAction::FluidResource
        );
        assert_eq!(
            quick_move_action(&layout, DEFAULT_SLOTS, 2),
            QuickMoveAction::Default
        );
        assert_eq!(
            quick_move_action(&layout, DEFAULT_SLOTS, 27),
            QuickMoveAction::Ignore
        );
        assert_eq!(
            quick_move_action(&layout, DEFAULT_SLOTS, DEFAULT_SLOTS),
            QuickMoveAction::Default
        );

        let definition = fluid_definition();
        let fluid_layout = layout_for(Some(&definition));
        assert_eq!(
            quick_move_action(&fluid_layout, DEFAULT_SLOTS, 0),
            QuickMoveAction::Default
        );
        assert_eq!(
            quick_move_action(&fluid_layout, DEFAULT_SLOTS, 1),
            QuickMoveAction::FluidResource
        );
        assert_eq!(
            quick_move_action(&fluid_layout, DEFAULT_SLOTS, 2),
            QuickMoveAction::FluidResource
        );
        assert_eq!(
            quick_move_action(&fluid_layout, DEFAULT_SLOTS, 3),
            QuickMoveAction::Ignore
        );
    }

    fn test_items(ids: &[&str]) -> Vec<mod_api::ItemKey> {
        use mod_api::prelude::ItemsHost;
        let mut host = mod_api::testing::FakeHost::new();
        let identifiers: Vec<_> = ids
            .iter()
            .map(|id| Identifier::parse(id).expect("item id"))
            .collect();
        host.registries
            .resolve_items(identifiers.iter().cloned())
            .expect("resolve items");
        identifiers
            .iter()
            .map(|id| host.item_key(id).expect("item key"))
            .collect()
    }

    fn stack_of(key: mod_api::ItemKey, count: u32) -> ItemStack {
        ItemStack::new(key, count).expect("nonzero stack")
    }

    fn full_inventory(filler: &ItemStack) -> PlayerInventoryModel {
        let mut model = PlayerInventoryModel::empty();
        for slot in model.slots.iter_mut() {
            *slot = Some(filler.clone());
        }
        model.offhand = Some(filler.clone());
        model
    }

    struct MockSpecialContext {
        inventory: PlayerInventoryModel,
        max: u32,
        slot_limit: u32,
        transform: Box<dyn FnMut(&ItemStack) -> ItemStack>,
        runtime_change: bool,
        take_calls: usize,
    }

    impl MockSpecialContext {
        fn new(transform: impl FnMut(&ItemStack) -> ItemStack + 'static) -> Self {
            Self {
                inventory: PlayerInventoryModel::empty(),
                max: 64,
                slot_limit: 64,
                transform: Box::new(transform),
                runtime_change: false,
                take_calls: 0,
            }
        }
    }

    impl QuickMoveSpecialContext for MockSpecialContext {
        fn take_unit(&mut self, slot: &mut Option<ItemStack>) -> Option<TakenUnit> {
            self.take_calls += 1;
            let current = slot.clone()?;
            let unit = copy_with_count(&current, 1)?;
            *slot = if current.count() > 1 {
                copy_with_count(&current, current.count() - 1)
            } else {
                None
            };
            let returned = (self.transform)(&unit);
            let transformed = returned != unit;
            Some(TakenUnit {
                stack: returned,
                transformed,
                runtime_changed: self.runtime_change,
            })
        }

        fn add_to_inventory(&mut self, stack: ItemStack) -> Option<ItemStack> {
            player_inventory_add(
                &mut self.inventory,
                0,
                self.max,
                false,
                false,
                false,
                &stack,
            )
        }

        fn slot_stack_limit(&self, _stack: &ItemStack) -> u32 {
            self.max.min(self.slot_limit)
        }

        fn record_overflow(&mut self, _stack: ItemStack) {}
    }

    #[test]
    fn player_inventory_model_maps_inventory_numbers() {
        let keys = test_items(&[
            "minecraft:diamond",
            "minecraft:gold_ingot",
            "minecraft:iron_helmet",
            "minecraft:shield",
            "minecraft:elytra",
        ]);
        let slot0 = stack_of(keys[0], 2);
        let slot35 = stack_of(keys[0], 3);
        let armor = stack_of(keys[2], 1);
        let offhand = stack_of(keys[3], 1);
        let body = stack_of(keys[4], 1);
        let model = PlayerInventoryModel::from_slots(&[
            (0, slot0.clone()),
            (35, slot35.clone()),
            (36, armor.clone()),
            (40, offhand.clone()),
            (41, body.clone()),
        ]);
        assert_eq!(model.slot(0), Some(&slot0));
        assert_eq!(model.slot(35), Some(&slot35));
        assert_eq!(model.slot(40), Some(&offhand));
        assert!(model.slot(36).is_none());
        assert!(model.slot(41).is_none());
        assert!(model.slots.iter().filter(|slot| slot.is_some()).count() == 2);
        assert_eq!(PlayerInventoryModel::default(), PlayerInventoryModel::empty());
        let empty = PlayerInventoryModel::empty();
        assert!(empty.slots.iter().all(Option::is_none));
        assert!(empty.offhand.is_none());
    }

    #[test]
    fn player_inventory_add_merges_in_engine_order_then_uses_empty_slots() {
        let keys = test_items(&["minecraft:diamond", "minecraft:stone"]);
        let diamond = keys[0];
        let mut model = PlayerInventoryModel::empty();
        model.slots[0] = Some(stack_of(diamond, 60));
        model.offhand = Some(stack_of(diamond, 62));
        model.slots[1] = Some(stack_of(diamond, 63));
        let leftover = player_inventory_add(
            &mut model,
            0,
            64,
            false,
            false,
            false,
            &stack_of(diamond, 10),
        );
        assert!(leftover.is_none());
        assert_eq!(model.slots[0].as_ref().map(ItemStack::count), Some(64));
        assert_eq!(model.offhand.as_ref().map(ItemStack::count), Some(64));
        assert_eq!(model.slots[1].as_ref().map(ItemStack::count), Some(64));
        assert_eq!(model.slots[2].as_ref().map(ItemStack::count), Some(3));
        assert!(model.slots[3..].iter().all(Option::is_none));

        // Slot selecionado tem prioridade sobre offhand e sobre os demais.
        let mut only_selected = PlayerInventoryModel::empty();
        only_selected.slots[5] = Some(stack_of(diamond, 60));
        only_selected.offhand = Some(stack_of(diamond, 60));
        let leftover = player_inventory_add(
            &mut only_selected,
            5,
            64,
            false,
            false,
            false,
            &stack_of(diamond, 6),
        );
        assert!(leftover.is_none());
        assert_eq!(
            only_selected.slots[5].as_ref().map(ItemStack::count),
            Some(64)
        );
        assert_eq!(
            only_selected.offhand.as_ref().map(ItemStack::count),
            Some(62)
        );

        // Sem espaco e sem slots iguais: ocupa o primeiro vazio em 0..36.
        let mut mostly_full = full_inventory(&stack_of(keys[1], 64));
        mostly_full.slots[17] = None;
        let leftover = player_inventory_add(
            &mut mostly_full,
            0,
            64,
            false,
            false,
            false,
            &stack_of(diamond, 5),
        );
        assert!(leftover.is_none());
        assert_eq!(mostly_full.slots[17].as_ref().map(ItemStack::count), Some(5));
        assert!(mostly_full.slots[17]
            .as_ref()
            .is_some_and(|stack| stack.item() == diamond));
    }

    #[test]
    fn player_inventory_add_damaged_stacks_place_whole_or_stay_leftover() {
        let keys = test_items(&["minecraft:diamond", "minecraft:iron_ingot"]);
        let diamond = keys[0];
        let filler = stack_of(keys[1], 1);
        let damaged = stack_of(diamond, 5);

        // Nao mescla com stack igual no slot 0: vai inteiro ao primeiro vazio.
        let mut model = PlayerInventoryModel::empty();
        model.slots[0] = Some(stack_of(diamond, 60));
        model.slots[3] = Some(filler.clone());
        let leftover = player_inventory_add(&mut model, 0, 64, false, true, false, &damaged);
        assert!(leftover.is_none());
        assert_eq!(model.slots[0].as_ref().map(ItemStack::count), Some(60));
        assert_eq!(model.slots[1], Some(damaged.clone()));

        // Inventario cheio: sobrevive como sobra (ou some no criativo).
        let mut full = full_inventory(&filler);
        let leftover = player_inventory_add(&mut full, 0, 64, false, true, false, &damaged);
        assert_eq!(leftover, Some(damaged.clone()));
        assert_eq!(full.slots[0], Some(filler.clone()));
        let leftover = player_inventory_add(&mut full, 0, 64, true, true, false, &damaged);
        assert!(leftover.is_none());
        assert_eq!(full.slots[0], Some(filler));
    }

    #[test]
    fn player_inventory_add_ignores_air_stacks() {
        let keys = test_items(&["minecraft:diamond"]);
        let mut model = PlayerInventoryModel::empty();
        let leftover = player_inventory_add(
            &mut model,
            0,
            64,
            false,
            false,
            true,
            &stack_of(keys[0], 5),
        );
        assert!(leftover.is_none());
        assert!(model.slots.iter().all(Option::is_none));
        assert!(model.offhand.is_none());
    }

    #[test]
    fn simulate_quick_move_special_transforms_units_until_slot_empties() {
        let keys = test_items(&["minecraft:bucket", "minecraft:water_bucket"]);
        let bucket = keys[0];
        let water_bucket = keys[1];
        let mut context = MockSpecialContext::new(move |_stack| stack_of(water_bucket, 1));
        let initial = stack_of(bucket, 3);
        let result = simulate_quick_move_special(&mut context, &initial, false);
        assert!(result.slot.is_none());
        assert!(result.moved);
        assert!(result.transformed);
        assert!(!result.runtime_changed);
        assert!(result.drops.is_empty());
        assert_eq!(context.take_calls, 3);
        assert_eq!(context.inventory.slots[0].as_ref().map(ItemStack::count), Some(3));
        assert!(context
            .inventory
            .slots[0]
            .as_ref()
            .is_some_and(|stack| stack.item() == water_bucket));
    }

    #[test]
    fn simulate_quick_move_special_keeps_last_transformed_unit_in_slot() {
        let keys = test_items(&["minecraft:bucket", "minecraft:water_bucket"]);
        let bucket = keys[0];
        let water_bucket = keys[1];
        let mut context = MockSpecialContext::new(move |_stack| stack_of(water_bucket, 1));
        let initial = stack_of(bucket, 3);
        let result = simulate_quick_move_special(&mut context, &initial, true);
        assert_eq!(result.slot, Some(stack_of(water_bucket, 1)));
        assert!(result.moved);
        assert!(result.transformed);
        assert!(result.drops.is_empty());
        assert_eq!(context.take_calls, 3);
        assert_eq!(context.inventory.slots[0].as_ref().map(ItemStack::count), Some(2));
        assert!(context
            .inventory
            .slots[0]
            .as_ref()
            .is_some_and(|stack| stack.item() == water_bucket));
    }

    #[test]
    fn simulate_quick_move_special_drops_leftover_when_inventory_is_full() {
        let keys = test_items(&[
            "minecraft:bucket",
            "minecraft:water_bucket",
            "minecraft:stone",
        ]);
        let bucket = keys[0];
        let water_bucket = keys[1];
        let filler = stack_of(keys[2], 64);
        let mut context = MockSpecialContext::new(move |_stack| stack_of(water_bucket, 1));
        context.inventory = full_inventory(&filler);
        let initial = stack_of(bucket, 2);
        let result = simulate_quick_move_special(&mut context, &initial, false);
        assert_eq!(result.slot, Some(stack_of(bucket, 1)));
        assert!(!result.moved);
        assert!(result.transformed);
        assert_eq!(result.drops, vec![stack_of(water_bucket, 1)]);
        assert_eq!(context.take_calls, 1);
        assert_eq!(context.inventory, full_inventory(&filler));
    }

    #[test]
    fn simulate_quick_move_special_remerges_untouched_leftover_into_slot() {
        let keys = test_items(&["minecraft:bucket", "minecraft:stone"]);
        let bucket = keys[0];
        let filler = stack_of(keys[1], 64);
        let mut context = MockSpecialContext::new(|stack| stack.clone());
        context.inventory = full_inventory(&filler);
        let initial = stack_of(bucket, 2);
        let result = simulate_quick_move_special(&mut context, &initial, false);
        assert_eq!(result.slot, Some(stack_of(bucket, 2)));
        assert!(!result.moved);
        assert!(!result.transformed);
        assert!(result.drops.is_empty());
        assert_eq!(context.take_calls, 1);
    }

    #[test]
    fn simulate_quick_move_special_tracks_runtime_only_changes() {
        let keys = test_items(&["minecraft:bucket"]);
        let bucket = keys[0];
        let mut context = MockSpecialContext::new(|stack| stack.clone());
        context.runtime_change = true;
        let initial = stack_of(bucket, 2);
        let result = simulate_quick_move_special(&mut context, &initial, false);
        assert!(result.slot.is_none());
        assert!(result.moved);
        assert!(!result.transformed);
        assert!(result.runtime_changed);
        assert!(result.drops.is_empty());
    }

    #[test]
    fn simulate_quick_move_special_respects_slot_limit_when_remerging() {
        let keys = test_items(&["minecraft:bucket", "minecraft:stone"]);
        let bucket = keys[0];
        let filler = stack_of(keys[1], 64);
        let mut context = MockSpecialContext::new(|stack| stack.clone());
        context.inventory = full_inventory(&filler);
        context.slot_limit = 1;
        let initial = stack_of(bucket, 2);
        let result = simulate_quick_move_special(&mut context, &initial, false);
        // remaining count 1, room = min(64,1) - 1 = 0: nao cabe de volta, vira drop.
        assert_eq!(result.slot, Some(stack_of(bucket, 1)));
        assert!(!result.moved);
        assert_eq!(result.drops, vec![stack_of(bucket, 1)]);
    }

    #[test]
    fn client_placeholder_pos_uses_screen_loaded_layout() {
        let default = layout_for(None);
        let mut cached = default.clone();
        cached.width = 321;
        cached.texture = Some("infinity_nexus_multiblock:textures/gui/obsidian_furnace.png".into());

        // Posicao real sem definicao (controlador puro): layout padrao, ignora cache.
        let real = effective_layout(None, Some([1, 2, 3]), Some(&cached));
        assert_eq!(real.width, default.width);
        assert_eq!(real.texture, default.texture);

        // Posicao sentinela do cliente: usa o layout lido pela tela.
        let placeholder = effective_layout(None, Some(CLIENT_PLACEHOLDER_POS), Some(&cached));
        assert_eq!(placeholder.width, 321);
        assert_eq!(
            placeholder.texture.as_deref(),
            Some("infinity_nexus_multiblock:textures/gui/obsidian_furnace.png")
        );

        // Sem layout guardado ainda: cai no padrao.
        let empty = effective_layout(None, Some(CLIENT_PLACEHOLDER_POS), None);
        assert_eq!(empty.width, default.width);
    }

    // Um unico teste para nao disputar o cache global com outros testes.
    #[test]
    fn client_layout_cache_sets_reads_and_clears() {
        let _guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        clear_client_layout();
        assert!(client_layout().is_none());
        assert!(client_server_layout().is_none());
        let mut layout = layout_for(None);
        layout.width = 222;
        set_client_layout(layout.clone());
        let cached = client_layout().expect("layout guardado");
        assert_eq!(cached.width, 222);
        assert_eq!(client_layout_for(None).width, layout_for(None).width);

        // Layout enviado pelo servidor (`menu_extra_data`) precede o derivado.
        let mut server = layout_for(None);
        server.width = 333;
        set_client_server_layout(Some(server));
        assert_eq!(
            client_server_layout().expect("layout do servidor").width,
            333
        );
        assert_eq!(client_layout_for(None).width, 333);
        set_client_server_layout(None);
        assert_eq!(client_layout_for(None).width, layout_for(None).width);

        // `clear_client_layout` limpa os dois caches.
        set_client_layout(layout);
        let mut server = layout_for(None);
        server.width = 444;
        set_client_server_layout(Some(server));
        clear_client_layout();
        assert!(client_layout().is_none());
        assert!(client_server_layout().is_none());
    }

    #[test]
    fn layout_from_extra_data_decodes_server_payload_and_falls_back() {
        let host = mod_api::testing::FakeHost::new();
        let mut layout = layout_for(None);
        layout.width = 204;
        layout.height = 180;
        let bytes = crate::persistence::encode_menu_layout_wire(&layout).expect("payload");
        let decoded = layout_from_extra_data(&host, Some(&bytes)).expect("layout decodificado");
        assert_eq!(decoded.width, 204);
        assert_eq!(decoded.height, 180);
        assert_eq!(decoded.slots.len(), layout.slots.len());
        assert_eq!(
            crate::persistence::encode_menu_layout(&decoded),
            crate::persistence::encode_menu_layout(&layout)
        );

        // Ausente, vazio ou corrompido: None (fallback para o layout do NBT).
        assert!(layout_from_extra_data(&host, None).is_none());
        assert!(layout_from_extra_data(&host, Some(&[])).is_none());
        assert!(layout_from_extra_data(&host, Some(b"lixo")).is_none());
        let mut truncated = bytes.clone();
        truncated.pop();
        assert!(layout_from_extra_data(&host, Some(&truncated)).is_none());
    }

    #[test]
    fn server_data_matches_java_layout_and_defaults() {
        let runtime = Runtime::default();
        let values = server_data(&runtime, None);
        assert_eq!(values.len(), DATA_SLOTS);
        assert_eq!(values[DATA_PROGRESS], 0);
        assert_eq!(values[DATA_MAX_PROGRESS], 0);
        assert_eq!(
            &values[DATA_BOOSTERS_START..DATA_BOOSTERS_START + DATA_BOOSTERS_COUNT],
            &DEFAULT_BOOSTERS
        );
        assert_eq!(
            &values[DATA_INFO_START..DATA_INFO_START + DATA_INFO_COUNT],
            &DEFAULT_INFO
        );

        let mut data = Vec::new();
        assert!(apply_server_data(&mut data, values));
        assert_eq!(data.len(), DATA_SLOTS);
        assert!(!apply_server_data(&mut data, values));
        let mut next = values;
        next[DATA_PROGRESS] = 42;
        assert!(apply_server_data(&mut data, next));
        assert_eq!(data[DATA_PROGRESS], 42);
    }

    #[test]
    fn server_data_publishes_recipe_progress_and_cached_info_status() {
        let mut runtime = Runtime::default();
        runtime.recipe.progress = 75;
        runtime.recipe.max_progress = 200;
        runtime.recipe.cached_info_status = [1, 1, 0];
        let values = server_data(&runtime, None);
        assert_eq!(values[DATA_PROGRESS], 75);
        assert_eq!(values[DATA_MAX_PROGRESS], 200);
        assert_eq!(
            &values[DATA_BOOSTERS_START..DATA_BOOSTERS_START + DATA_BOOSTERS_COUNT],
            &DEFAULT_BOOSTERS
        );
        assert_eq!(
            &values[DATA_INFO_START..DATA_INFO_START + DATA_INFO_COUNT],
            &[1, 1, 0]
        );

        // Sincroniza os 16 slots e detecta mudanca so nos slots alterados
        // (progresso, maximo e infoStatus).
        let mut data = Vec::new();
        assert!(apply_server_data(&mut data, values));
        assert!(!apply_server_data(&mut data, values));
        runtime.recipe.progress = 100;
        let values = server_data(&runtime, None);
        assert!(apply_server_data(&mut data, values));
        assert_eq!(data[DATA_PROGRESS], 100);
        runtime.recipe.cached_info_status = [1, 1, 1];
        let values = server_data(&runtime, None);
        assert!(apply_server_data(&mut data, values));
        assert_eq!(
            &data[DATA_INFO_START..DATA_INFO_START + DATA_INFO_COUNT],
            &[1, 1, 1]
        );
    }

    // Um unico teste para nao disputar o cache global de locks com outros testes.
    #[test]
    fn client_slot_lock_cache_drives_menu_slot_rules_fallback() {
        use mod_api::prelude::ItemsHost;
        use mod_api::testing::FakeHost;

        let _world = mod_api::__private::PhaseOwner::scope(
            mod_api::__private::ModPhase::World,
        );
        let _guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut host = FakeHost::new();
        host.registries
            .resolve_items(
                ["minecraft:stone", "minecraft:dirt"]
                    .iter()
                    .map(|id| Identifier::parse(id).expect("valid item id")),
            )
            .expect("resolve fake items");
        let stone = ItemStack::new(
            host.item_key(&Identifier::parse("minecraft:stone").expect("id"))
                .expect("stone key"),
            1,
        )
        .expect("stone stack");
        let dirt = ItemStack::new(
            host.item_key(&Identifier::parse("minecraft:dirt").expect("id"))
                .expect("dirt key"),
            1,
        )
        .expect("dirt stack");
        let layout = layout_for(None);
        let slot0 = &layout.slots[0];
        let key = state::lock_key(slot0);
        let lock = SlotLock::new(&slot0.id, slot0.index, None);

        clear_client_slot_locks();
        assert!(client_slot_locks().is_empty());
        assert!(slot_lock_for_menu(&host, Some(CLIENT_PLACEHOLDER_POS), &layout, 0).is_none());

        set_client_slot_locks(vec![(key.clone(), lock.clone())]);
        let cached = client_slot_locks();
        assert_eq!(cached.len(), 1);
        assert_eq!(cached[0].0, key);
        assert_eq!(cached[0].1, lock);
        let found = slot_lock_for_menu(&host, Some(CLIENT_PLACEHOLDER_POS), &layout, 0)
            .expect("trava no cache");
        assert_eq!(found, lock);
        assert!(slot_lock_for_menu(&host, Some(CLIENT_PLACEHOLDER_POS), &layout, 1).is_none());
        assert!(slot_lock_for_menu(&host, None, &layout, 0).is_some());
        assert!(slot_lock_for_menu(&host, None, &layout, 54).is_none());

        // `menu_slot_rules` com `context.pos = None` (layout padrao + cache de
        // travas do cliente): trava, limite, slot oculto e menu errado.
        let context = mod_api::MenuSlotContext::new(Some(1), None, Vec::new());
        let rules = |slot: usize, stack: &ItemStack, may_place: bool, max_stack: u32| {
            let mut event = MenuSlotRulesEvent {
                menu: crate::MENU_ID,
                slot,
                container: MenuContainer::Main,
                stack,
                context: &context,
                may_place,
                max_stack,
            };
            <ControllerMenuPart as MenuPart>::menu_slot_rules(
                &ControllerMenuPart,
                &host,
                &mut event,
            );
            (event.may_place, event.max_stack)
        };
        // Trava de slot 0 vazia (`SlotLock` sem stack) bloqueia qualquer stack
        // nao vazia; o limite cai para o da colocacao/layout (64).
        assert_eq!(rules(0, &dirt, true, 100), (false, 64));
        // Slot 27 fora do layout: oculto.
        assert_eq!(rules(27, &dirt, true, 100), (false, 0));
        // Slots >=54 do inventario logico nao existem no menu do Horizon
        // (`[API]` P3-5): o evento fica intacto.
        assert_eq!(rules(54, &dirt, true, 100), (true, 100));
        assert_eq!(rules(58, &dirt, true, 100), (true, 100));
        // Sem trava: slot 0 aceita.
        clear_client_slot_locks();
        assert_eq!(rules(0, &dirt, true, 100), (true, 64));

        // Trava com stack especifica (`stone`): dirt recusado, stone aceito.
        set_client_slot_locks(vec![(
            key.clone(),
            SlotLock::new(slot0.id.clone(), slot0.index, Some(stone.clone())),
        )]);
        let locked_other = {
            let mut event = MenuSlotRulesEvent {
                menu: crate::MENU_ID,
                slot: 0,
                container: MenuContainer::Main,
                stack: &dirt,
                context: &context,
                may_place: true,
                max_stack: 64,
            };
            <ControllerMenuPart as MenuPart>::menu_slot_rules(
                &ControllerMenuPart,
                &host,
                &mut event,
            );
            (event.may_place, event.max_stack)
        };
        assert_eq!(locked_other, (false, 64));
        let locked_same = {
            let mut event = MenuSlotRulesEvent {
                menu: crate::MENU_ID,
                slot: 0,
                container: MenuContainer::Main,
                stack: &stone,
                context: &context,
                may_place: true,
                max_stack: 64,
            };
            <ControllerMenuPart as MenuPart>::menu_slot_rules(
                &ControllerMenuPart,
                &host,
                &mut event,
            );
            (event.may_place, event.max_stack)
        };
        assert_eq!(locked_same, (true, 64));
        // Menu/container diferente: evento intacto.
        let other = {
            let mut event = MenuSlotRulesEvent {
                menu: "other",
                slot: 0,
                container: MenuContainer::Main,
                stack: &stone,
                context: &context,
                may_place: true,
                max_stack: 100,
            };
            <ControllerMenuPart as MenuPart>::menu_slot_rules(
                &ControllerMenuPart,
                &host,
                &mut event,
            );
            (event.may_place, event.max_stack)
        };
        assert_eq!(other, (true, 100));

        clear_client_slot_locks();
        assert!(client_slot_locks().is_empty());
        assert!(slot_lock_for_menu(&host, Some(CLIENT_PLACEHOLDER_POS), &layout, 0).is_none());
    }

    fn fluid_definition() -> MultiblockDefinition {
        use crate::definitions::types::{
            CapabilityPorts, FluidTank, ItemSlot, MultiblockModel, MultiblockPattern,
            MultiblockShape, MultiblockSounds, MultiblockTextures, MultiblockType,
        };
        let slot = |id: &str, role: ItemSlotRole| ItemSlot {
            id: id.to_string(),
            role,
            filter: None,
            limit: 64,
            insert_faces: role.default_insert_faces(),
            extract_faces: role.default_extract_faces(),
            position: None,
        };
        MultiblockDefinition {
            id: "infinity_nexus_multiblock:fluid_test".to_string(),
            schema_version: 1,
            mtype: MultiblockType::Storage,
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
            world_items: Vec::new(),
            inventory_rows: 1,
            item_slots: vec![
                slot("input", ItemSlotRole::Input),
                slot("fluid", ItemSlotRole::Fluid),
                slot("other", ItemSlotRole::Fluid),
            ],
            energy: None,
            fluid_tanks: vec![
                FluidTank {
                    id: "tank_a".to_string(),
                    capacity: 500,
                    max_receive: 500,
                    max_extract: 500,
                    filter: None,
                    port: None,
                },
                FluidTank {
                    id: "tank_b".to_string(),
                    capacity: 800,
                    max_receive: 800,
                    max_extract: 800,
                    filter: None,
                    port: None,
                },
            ],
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
    fn client_fluid_state_reads_nbt_and_resolves_slot_tanks() {
        let _guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut host = mod_api::testing::FakeHost::new();
        host.registries
            .resolve_fluids(["minecraft:water", "minecraft:lava"])
            .expect("resolve fluids");
        let definition = fluid_definition();
        let layout = layout_for(Some(&definition));

        let mut nbt = Compound::new();
        let water = {
            let mut entry = Compound::new();
            entry.insert("id".into(), Tag::String("minecraft:water".into()));
            entry.insert("amount".into(), Tag::Int(250));
            Tag::Compound(entry)
        };
        let mut fluid = Compound::new();
        fluid.insert(
            "stacks".into(),
            Tag::List(vec![Tag::Compound(Compound::new()), water]),
        );
        nbt.insert(crate::persistence::KEY_FLUID.into(), Tag::Compound(fluid));
        let mut tanks_map = Compound::new();
        tanks_map.insert("fluid".into(), Tag::String("tank_b".into()));
        nbt.insert(
            crate::persistence::KEY_FLUID_SLOT_TANKS.into(),
            Tag::Compound(tanks_map),
        );

        let state = client_fluid_state_from_nbt(&host, Some(&nbt), Some(&definition));
        assert_eq!(state.handler.size(), 2);
        assert_eq!(state.handler.amount_as_int(0), 0);
        assert_eq!(state.handler.amount_as_int(1), 250);
        assert_eq!(
            state.slot_tanks,
            vec![("fluid".to_string(), "tank_b".to_string())]
        );
        assert_eq!(client_fluid_slot_tank_index(&layout, Some(&state), 1), 1);
        // Slot INPUT nao tem tanque; slot FLUID sem escolha salva usa o 0.
        assert_eq!(client_fluid_slot_tank_index(&layout, Some(&state), 0), -1);
        assert_eq!(client_fluid_slot_tank_index(&layout, Some(&state), 2), 0);
        assert_eq!(client_fluid_slot_tank_index(&layout, None, 1), -1);

        // Sem NBT: handler com os tanques da definicao, todos vazios.
        let empty = client_fluid_state_from_nbt(&host, None, Some(&definition));
        assert_eq!(empty.handler.size(), 2);
        assert!(empty.slot_tanks.is_empty());
        assert_eq!(client_fluid_slot_tank_index(&layout, Some(&empty), 1), 0);

        // Sem definicao: handler vazio (size 0) -> -1.
        let none = client_fluid_state_from_nbt(&host, None, None);
        assert_eq!(none.handler.size(), 0);
        assert_eq!(client_fluid_slot_tank_index(&layout, Some(&none), 1), -1);
    }

    #[test]
    fn client_fluids_cache_sets_reads_and_clears() {
        let host = mod_api::testing::FakeHost::new();
        let definition = fluid_definition();
        let state = client_fluid_state_from_nbt(&host, None, Some(&definition));
        clear_client_fluids();
        assert!(client_fluids().is_none());
        set_client_fluids(state);
        let cached = client_fluids().expect("fluidos guardados");
        assert_eq!(cached.handler.size(), 2);
        clear_client_fluids();
        assert!(client_fluids().is_none());
    }

    #[test]
    fn client_storage_state_uses_registered_resource_type_with_generic_fallback() {
        use std::sync::Arc;

        use crate::addons::{build_generic_storage, MultiblockAddons, MultiblockResourceType};
        use crate::callbacks::SharedCallback;
        use crate::definitions::types::ResourceTankInfo;
        use crate::storage::{MultiblockResourceStorage, ResourceStorageHooks};

        struct MenuType;

        impl MultiblockResourceType for MenuType {
            fn id(&self) -> &str {
                "test_menu_kind"
            }

            fn create_storage(
                &self,
                definition: &MultiblockDefinition,
                config: Option<&mod_api::serde_json::Value>,
                on_changed: SharedCallback,
            ) -> MultiblockResourceStorage {
                let hooks = ResourceStorageHooks::default()
                    .with_resource_validator(|id| id.starts_with("test:"))
                    .with_display_name(|id| mod_api::Text::literal(format!("Menu({id})")))
                    .with_color(|_| 0xFF11_2233);
                build_generic_storage(
                    self.id(),
                    config,
                    definition.resource_tanks(self.id()),
                    on_changed,
                    hooks,
                )
            }

            fn describe_tanks(
                &self,
                config: Option<&mod_api::serde_json::Value>,
            ) -> Vec<ResourceTankInfo> {
                crate::addons::describe_tanks_from_config(config)
            }

            fn validate_resource_id(&self, id: &str) -> Result<String, String> {
                if id.starts_with("test:") {
                    Ok(id.to_string())
                } else {
                    Err(format!("bad id: {id}"))
                }
            }

            fn display_name(&self, id: &str) -> mod_api::Text {
                mod_api::Text::literal(format!("Menu({id})"))
            }

            fn color(&self, _id: &str) -> u32 {
                0xFF11_2233
            }
        }

        MultiblockAddons::register(Arc::new(MenuType));
        let mut definition = fluid_definition();
        definition.resource_configs.insert(
            "test_menu_kind".to_string(),
            mod_api::serde_json::json!([{"id": "tank", "capacity": 640}]),
        );
        definition
            .resource_tanks
            .insert("test_menu_kind".to_string(), vec![ResourceTankInfo::new("tank", 640)]);
        // Kind sem tipo registrado (definicao manual) mantem o fallback generico.
        definition.resource_tanks.insert(
            "unregistered_menu_kind".to_string(),
            vec![ResourceTankInfo::new("ghost", 77)],
        );

        let state = client_storage_state_from_nbt(None, Some(&definition));
        let custom = state
            .resource_storage("test_menu_kind")
            .expect("storage do tipo registrado");
        assert_eq!(custom.capacity(0), 640);
        assert_eq!(custom.display_name(0), mod_api::Text::default());
        assert_eq!(custom.insert(0, "other:bad", 10, false), 0);
        assert_eq!(custom.insert(0, "test:ok", 42, false), 42);
        assert_eq!(custom.display_name(0).plain(), "Menu(test:ok)");
        assert_eq!(custom.color(0), 0xFF11_2233);

        let fallback = state
            .resource_storage("unregistered_menu_kind")
            .expect("storage generico de fallback");
        assert_eq!(fallback.capacity(0), 77);
        assert!(fallback.set(0, "test:raw", 12));
        // Sem tipo registrado: default da interface Java (`""` e branco).
        assert_eq!(fallback.display_name(0), mod_api::Text::default());
        assert_eq!(fallback.color(0), 0xFFFF_FFFF);

        // NBT restaurado na storage criada pelo tipo registrado.
        let mut nbt = Compound::new();
        let mut kind_nbt = Compound::new();
        let mut tank_nbt = Compound::new();
        tank_nbt.insert("id".into(), Tag::String("test:loaded".into()));
        tank_nbt.insert("amount".into(), Tag::Int(123));
        kind_nbt.insert("Tank0".into(), Tag::Compound(tank_nbt));
        let mut resources_nbt = Compound::new();
        resources_nbt.insert("test_menu_kind".into(), Tag::Compound(kind_nbt));
        nbt.insert(
            crate::persistence::KEY_RESOURCES.into(),
            Tag::Compound(resources_nbt),
        );
        let loaded = client_storage_state_from_nbt(Some(&nbt), Some(&definition));
        let custom = loaded
            .resource_storage("test_menu_kind")
            .expect("storage restaurado");
        assert_eq!(custom.amount(0), 123);
        assert_eq!(custom.display_name(0).plain(), "Menu(test:loaded)");
    }
}
