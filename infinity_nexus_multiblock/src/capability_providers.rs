//! Porte de `InfinityNexusMultiblock.registerCapabilities` e dos adaptadores
//! de capability do controlador/membros (Fase 9.19).
//!
//! No Java:
//! - o block entity `multiblock_controller` registra providers de ITEM,
//!   ENERGY e FLUID, todos condicionados a `allowsCapability(pos, tipo)`;
//! - cada bloco registrado (todos os blocos) recebe providers de membro
//!   (`getMemberItemHandler`/`getMemberEnergyHandler`/`getMemberFluidHandler`)
//!   que respondem quando o bloco e' membro de uma estrutura formada e a
//!   posicao e' porta daquele tipo;
//! - ITEM expoe o `RestrictedItemStackHandler(54)` cru do controlador
//!   (todas as 54 slots, sem filtros da definicao; o menu e' que usa o
//!   `MultiblockItemHandler`), com as regras de face do
//!   `WorldlyContainerWrapper` (inventario cru sem restricoes de face);
//! - ENERGY expoe o `MultiblockEnergyStorage` do runtime;
//! - FLUID expoe o `MultiblockFluidHandler` inteiro quando `side == null` ou
//!   quando a porta nao tem lista de tanques (ou a lista cobre todos os
//!   tanques), senao `indexedAccess(lista)` (somente os tanques da porta).
//!
//! Adaptacoes/fallbacks documentados para o Horizon:
//! - **Presenca de capability do controlador (P3-1)**: o Horizon expoe
//!   `block_*_capability_offer*` com um closure de descoberta que recebe
//!   `LevelHost`/posicao/lado e so oferece (`CapabilityOffer::offer`) quando o
//!   gate permite; `LevelHost::has_item_capability` e a aquisicao consultam
//!   esse mesmo closure sem construir handler. Para ENERGY/FLUID do bloco/BE
//!   controlador o closure usa [`controller_gate_allows_level`] (le o NBT via
//!   `LevelHost::block_entity_data_at`, resolve definicao/formed e, formado,
//!   consulta o estado de capabilities dos runtimes carregados na posicao) e
//!   so chama `offer.offer` quando `allowsCapability` e' verdadeiro; negado
//!   nao ha oferta e `LevelRef::capability` devolve `None` (como o `null` do
//!   Java; nao existe provider default do jogo para ENERGY/FLUID).
//! - **ITEMS do controlador (gap de API)**: o bloco controlador registra
//!   `r.block_container(...)`, que cria o provider default do jogo para
//!   `ITEMS` (`Capabilities.Item.BLOCK`/`GameItems`). Se o nosso provider
//!   `before_game` nao oferecesse nada quando o gate nega, esse default do
//!   jogo responderia no lugar (vazando acesso ao container de 54 slots e
//!   presenca `true`). Como `CapabilityOffer::offer` so aceita builder
//!   `Box<T>` (nao `Option<Box<T>>`) e nao ha como "vetar" o default do jogo
//!   respondendo `None`, o bloco/BE controlador para ITEMS continua sempre
//!   chamando `offer.offer(...)` e o builder devolve `EmptyItemHandler`
//!   (nunca acesso) quando o gate nega. Consequencia: presenca de ITEMS no
//!   controlador e' sempre `true` (inclusive por causa do default do jogo) e
//!   a aquisicao negada devolve um handler vazio em vez de `None`. API
//!   necessaria: provider `before_game` que possa responder "sem handler"
//!   vetando o default do jogo (ou `LevelRef::capability` que respeite o
//!   `None` do provider antes do default), e dimensao no closure de
//!   descoberta (ver abaixo).
//! - **Sem dimensao na descoberta/presenca**: o closure de descoberta recebe
//!   `LevelHost`/pos/lado sem dimensao. Para controlador formado o gate le
//!   `state::capability_state` das dimensoes carregadas com runtime na mesma
//!   posicao (`state::dimensions_at`): com uma dimensao e' exato; com a mesma
//!   coordenada carregada em duas dimensoes a presenca pode ser otimista (se
//!   so a outra dimensao permite), e a aquisicao reconfere a dimensao real no
//!   builder (devolvendo handler vazio nesse caso de borda). Cartao de
//!   membro usa `member_port_candidates` com o mesmo fallback multi-dimensao
//!   descrito abaixo.
//! - **Providers de membro so para blocos vanilla empacotados (P3-2)**:
//!   o Java registra os providers de membro para TODOS os blocos de
//!   `BuiltInRegistries.BLOCK`; o Horizon exige `BlockKey` concreto em
//!   `Registrar::block_key` (nao ha wildcard, tag, enumeracao publica do
//!   registro nem registro apos o load), e um id desconhecido falha o load.
//!   Por isso so os ids `minecraft:*` usados nos matchers das definicoes
//!   empacotadas (`BUNDLED_MEMBER_BLOCKS`) recebem offers; blocos de
//!   datapack/outros mods e os 7 blocos `forbidden_arcanus:*` de
//!   `hephaestus_altar` (`UNREGISTERED_MEMBER_BLOCKS`, ausentes no
//!   registro do Horizon) ficam sem provider de membro (fallback: so o
//!   controlador expoe capabilities; membros continuam funcionando para
//!   montagem/desmontagem e portas do controlador, mas nao expoem
//!   ITEMS/ENERGY/FLUIDS naquela posicao). API necessaria: provider de
//!   bloco por tag/wildcard ou enumeracao/registro dinamico de chaves para
//!   cobrir todos os blocos como o Java. Os testes
//!   `bundled_member_blocks_*` e `unregistered_member_blocks_*` mantem as
//!   duas listas sincronizadas com os JSONs.
//! - **Sem dimensao na assinatura do provider**: o provider de bloco recebe
//!   `(LevelHost, pos, side, ...)` sem dimensao. A presenca varre
//!   `saved_data::controllers_for_member_everywhere(pos)` (todos os mundos) e
//!   confere o BE do controlador em `LevelHost::block_entity_data_at`; o
//!   builder resolve a dimensao real por `BlockSide.level.dimension_id()` e
//!   reconfere o gate. Se a mesma coordenada for membro em duas dimensoes,
//!   a presenca pode oferecer por causa da outra dimensao; o builder
//!   reconfere e devolve handler vazio na dimensao atual.
//! - **Indices fora de faixa** em `ResourceHandler` devolvem vazio/0 em vez
//!   de panicar (o `RestrictedItemStackHandler` do Java devolve vazio fora
//!   de faixa; o `MultiblockFluidHandler` indexa direto e assume indices da
//!   definicao).
//! - **Transacao (P3-3, `[API]` residual)**: o runtime do mod
//!   (energia/fluido/recursos em `state::RUNTIMES`) nao participa do journal
//!   do Horizon. `HostTransaction` cobre storages do host (slots do BE, NBT,
//!   attachments, inventarios de jogador/entidade), mas o SDK nao expoe
//!   snapshot journal nem callback de close/root-commit para storage do mod:
//!   `Transaction` e' token opaco e `transaction_lifecycle`/
//!   `transaction_current`/`transaction_depth` sao apenas consulta. Assim:
//!   - energia (`RuntimeEnergyHandler`), fluido (`RuntimeFluidHandler`/
//!     `RuntimeManualFluidHandler`) e recursos mutam e chamam `state::store`
//!     (flags `pending_changed`/`capability_sync_pending`, equivalente ao
//!     `onCapabilityChanged` do Java) imediatamente; abort externo nao
//!     restaura nem cala, e commit externo nao adia a notificacao para a
//!     raiz (o `&Transaction` recebido e' ignorado). O
//!     `move_energy`/`move_resources_with_host` do SDK dependem desse
//!     rollback para desfazer um destino parcial; com handlers nao
//!     transacionais o retry pode extrair/inserir de novo (estado
//!     corrompido).
//!   - itens (`RuntimeItemHandler`): os slots do BE sao journaled pelo host,
//!     entao um abort externo restaura o slot; mas `set_changed` e' explicito
//!     e imediato (notifica mesmo dentro da tx e sobrevive ao abort), enquanto
//!     no Java `onContentsChanged` e' adiado ao root commit e nao roda no
//!     abort. Nao ha hook de close/root-commit para adiar/confirmar
//!     `set_changed`.
//!
//!   API necessaria: snapshot journal transacional para storage do mod
//!   (energia/fluido/recursos) + callback de close/root-commit (ou API
//!   publica de `SnapshotJournal`/`Transaction` com commit/abort observavel)
//!   e notificacao de `set_changed` adiavel/confirmada no root commit. Ate
//!   la os fallbacks ficam documentados e cobertos por testes de abort/commit
//!   (mutacao/notificacao imediata no runtime e rollback do slot com
//!   `set_changed` imediato).
//! - **Item**: o Horizon guarda os 54 slots no container do BE
//!   (`BlockEntityRef::item_slot`/`set_item_slot`); o adaptador le/escreve
//!   pelo handle e chama `set_changed` apos mudanca (o
//!   `onContentsChanged -> onChangeCallback` do Java). `isValid` e
//!   `capacity` seguem `WorldlyContainerWrapper`, que delega ao wrapper vanilla
//!   `canPlaceItem` em ambos os lados (o lado so restringe `canTakeItemThroughFace`
//!   na extracao e `canPlaceItemThroughFace` na insercao): sem lado a escrita e'
//!   validada por `canPlaceItem` (filtro/trava/limite + pilha atual); com lado a
//!   insercao exige `canPlaceItemThroughFace` e depois `canPlaceItem`.
//!   `backing` mapeia o indice logico para o slot real do BE em
//!   `StorageSlot::new(level, controller_pos, real_slot)` (so indice mapeado e
//!   BE/nivel existentes; o Java nao tem `backing`, e' a extensao canonica do
//!   SDK para deduplicar slots entre lados). `set_max_stack_size` retorna
//!   `false` sem mutar (o `RestrictedItemStackHandler` do Java tem
//!   `getMaxStackSize()` fixo em 64, sem setter, e nao expoe o contrato de
//!   `MaxStackSizeHandler`).
//!   Escrita/leitura do wrapper espelha `VanillaContainerWrapper`/
//!   `WorldlyContainerWrapper`/`ItemStackResourceHandler` + `MultiblockItemHandler`:
//!   `capacity`/`isValid` usam `canPlaceItem(real, resource.toStack(1))` e a
//!   capacidade vanilla `min(64, max stack)` (sem `ItemSlot.limit`); o insert
//!   calcula `inserted = min(amount, capacity - currentCount)` e depois aplica
//!   o `setItem`: slot vazio so grava a pilha nova se `accepts`/`lockAllows`/
//!   `count <= min(slot.limit, max stack)` aceitarem (senao fica vazio, notifica
//!   e ainda retorna `inserted` — insercao fantasma do Java); slot nao vazio
//!   cresce a pilha in place (`grow`, mesmo acima do `slot.limit` ou se o
//!   `setItem` final rejeitar) e retorna `inserted`. O extract encolhe a pilha
//!   (`shrink`) e retorna `taken` mesmo quando o `setItem` final rejeita. O
//!   lado so restringe `canPlaceItemThroughFace` no insert e
//!   `canTakeItemThroughFace` no extract (o `isValid`/`capacity` ignora a face).
//!   Callbacks: o Java chama `setChanged` via `onContentsChanged` do `setItem`
//!   (e de novo no `createSnapshot`/root commit do `SnapshotJournal`, podendo
//!   nao chamar imediatamente se `setItem` rejeitar); aqui cada operacao que
//!   efetivamente escreve/notifica chama `set_changed` uma vez (imediato, sem
//!   journal de root commit — `[API]` P3-3). O `PatchedDataComponentMap.restorePatch`
//!   do `onRootCommit` e o `onTransfer` (no-op nesses containers) nao tem
//!   equivalente de objeto vivo no host; o conteudo de slot/components e' o
//!   mesmo observavel via `item_slot`/`set_item_slot`.
//! - **Backing fixo de 54 slots (P3-5, `[API]` residual)**: o container do BE
//!   no Horizon e' declarado estaticamente com 54 slots (`ModContainer` em
//!   `lib.rs`; `BlockEntityRef::item_slot`/`set_item_slot` so alcancam esses
//!   slots; `BlockEntityDataView::item_slots()` e' somente leitura e
//!   `ModContainer::MAX_SLOTS` so se aplica na declaracao do bloco). Assim
//!   `ITEM_SLOTS`/`item_handler_slot`/`item_handler_size` limitam o handler a
//!   54 slots mesmo quando a definicao logica tem mais (o Java troca o array
//!   em `replaceInventory`). Slots logicos `>=54` ficam inacessiveis pela
//!   capability, pelo menu e pela rede; `state::clear_excess_item_slots` limpa
//!   o excedente no tick e avisa. API necessaria: container de BE
//!   redimensionavel (ou declaracao dinamica de `ModContainer` por BE) para
//!   expor o inventario logico inteiro como o Java.

use mod_api::{
    fluid_util, BlockEntityRef, BlockEntityTypeKey, BlockKey, BlockSide, Direction,
    EmptyEnergyHandler, EnergyHandler, FluidIdentity, FluidResource, Hand, Host, HostTransaction,
    ITEM_FLUIDS, ItemPlace, ItemResource, ItemStack, LevelHost, LevelRef, MenuRef, PlayerRef,
    Registrar, ResourceHandler, ServerHost, StorageSlot, Transaction,
};

use infinity_nexus_core::utils::copy_with_count;

use crate::capability_controller::CapabilityType;
use crate::controller;
use crate::definitions::types::{ItemSlotRole, MultiblockDefinition};
use crate::menu;
use crate::saved_data;
use crate::state;
use crate::storage::{
    fluid_identity_id, IndexedFluidAccess, ManualFluidAccess, MultiblockFluidHandler,
    saturated_u32_from_i64, trait_amount,
};

pub type Pos = [i32; 3];

/// Quantidade de slots do `RestrictedItemStackHandler(54)` do controlador.
pub const ITEM_SLOTS: usize = menu::DEFAULT_SLOTS;

/// Blocos `minecraft:*` usados como matcher nas definicoes empacotadas
/// (`data/infinity_nexus_multiblock/multiblock/*.json`), ordenados e sem
/// duplicatas. Sao os unicos que recebem `block_capability_offer*` de
/// membro (ver doc do modulo). Mantido em sincronia pelo teste
/// `bundled_member_blocks_match_definitions`.
pub const BUNDLED_MEMBER_BLOCKS: &[&str] = &[
    "minecraft:amethyst_block",
    "minecraft:blue_stained_glass",
    "minecraft:chest",
    "minecraft:chiseled_quartz_block",
    "minecraft:cobblestone",
    "minecraft:cobblestone_slab",
    "minecraft:cobblestone_stairs",
    "minecraft:cobblestone_wall",
    "minecraft:copper_golem_statue",
    "minecraft:crying_obsidian",
    "minecraft:dark_oak_planks",
    "minecraft:daylight_detector",
    "minecraft:dirt",
    "minecraft:dispenser",
    "minecraft:end_rod",
    "minecraft:furnace",
    "minecraft:glass",
    "minecraft:green_concrete",
    "minecraft:green_stained_glass",
    "minecraft:iron_bars",
    "minecraft:iron_block",
    "minecraft:ladder",
    "minecraft:lava",
    "minecraft:lever",
    "minecraft:lodestone",
    "minecraft:magma_block",
    "minecraft:oak_fence_gate",
    "minecraft:oak_planks",
    "minecraft:observer",
    "minecraft:obsidian",
    "minecraft:orange_stained_glass",
    "minecraft:piston",
    "minecraft:polished_andesite",
    "minecraft:polished_deepslate",
    "minecraft:polished_diorite",
    "minecraft:polished_granite",
    "minecraft:purple_stained_glass",
    "minecraft:quartz_block",
    "minecraft:redstone_block",
    "minecraft:shroomlight",
    "minecraft:slime_block",
    "minecraft:smooth_stone",
    "minecraft:spruce_door",
    "minecraft:stone",
    "minecraft:stone_bricks",
    "minecraft:target",
    "minecraft:tinted_glass",
    "minecraft:torch",
    "minecraft:wall_torch",
    "minecraft:waxed_copper_block",
    "minecraft:waxed_copper_bulb",
    "minecraft:waxed_copper_grate",
    "minecraft:waxed_cut_copper",
    "minecraft:white_stained_glass",
    "minecraft:yellow_stained_glass",
];

/// Blocos de outros mods usados como matcher nas definicoes empacotadas
/// (`hephaestus_altar.json`) que NAO existem no registro do Horizon: como
/// `Registrar::block_key` de um id ausente falha o load, eles ficam
/// explicitamente fora de [`BUNDLED_MEMBER_BLOCKS`] e sem provider de
/// membro (ver doc do modulo e P3-2). Mantido em sincronia pelo teste
/// `unregistered_member_blocks_match_definitions`.
pub const UNREGISTERED_MEMBER_BLOCKS: &[&str] = &[
    "forbidden_arcanus:arcane_crystal_obelisk",
    "forbidden_arcanus:arcane_polished_darkstone_pillar",
    "forbidden_arcanus:chiseled_arcane_polished_darkstone",
    "forbidden_arcanus:darkstone_pedestal",
    "forbidden_arcanus:gilded_chiseled_polished_darkstone",
    "forbidden_arcanus:hephaestus_forge",
    "forbidden_arcanus:polished_darkstone",
];

// ---------------------------------------------------------------------------
// Handlers vazios (negacao)
// ---------------------------------------------------------------------------

/// `ResourceHandler<ItemResource>` vazio: negacao do gate (presenca sempre
/// `true` no controlador, sem acesso).
pub struct EmptyItemHandler;

impl ResourceHandler<ItemResource> for EmptyItemHandler {
    fn size(&self, _host: &mut dyn ServerHost) -> usize {
        0
    }

    fn resource(&self, _host: &mut dyn ServerHost, _index: usize) -> Option<ItemResource> {
        None
    }

    fn amount(&self, _host: &mut dyn ServerHost, _index: usize) -> u32 {
        0
    }

    fn capacity(
        &self,
        _host: &mut dyn ServerHost,
        _index: usize,
        _resource: &ItemResource,
    ) -> u32 {
        0
    }

    fn is_valid(
        &self,
        _host: &mut dyn ServerHost,
        _index: usize,
        _resource: &ItemResource,
    ) -> bool {
        false
    }

    fn insert(
        &self,
        _host: &mut dyn ServerHost,
        _tx: &Transaction,
        _index: usize,
        _resource: &ItemResource,
        _amount: u32,
    ) -> u32 {
        0
    }

    fn extract(
        &self,
        _host: &mut dyn ServerHost,
        _tx: &Transaction,
        _index: usize,
        _resource: &ItemResource,
        _amount: u32,
    ) -> u32 {
        0
    }
}

/// `ResourceHandler<FluidResource>` vazio: negacao do gate.
pub struct EmptyFluidHandler;

impl ResourceHandler<FluidResource> for EmptyFluidHandler {
    fn size(&self, _host: &mut dyn ServerHost) -> usize {
        0
    }

    fn resource(&self, _host: &mut dyn ServerHost, _index: usize) -> Option<FluidResource> {
        None
    }

    fn amount(&self, _host: &mut dyn ServerHost, _index: usize) -> u32 {
        0
    }

    fn capacity(
        &self,
        _host: &mut dyn ServerHost,
        _index: usize,
        _resource: &FluidResource,
    ) -> u32 {
        0
    }

    fn is_valid(
        &self,
        _host: &mut dyn ServerHost,
        _index: usize,
        _resource: &FluidResource,
    ) -> bool {
        false
    }

    fn insert(
        &self,
        _host: &mut dyn ServerHost,
        _tx: &Transaction,
        _index: usize,
        _resource: &FluidResource,
        _amount: u32,
    ) -> u32 {
        0
    }

    fn extract(
        &self,
        _host: &mut dyn ServerHost,
        _tx: &Transaction,
        _index: usize,
        _resource: &FluidResource,
        _amount: u32,
    ) -> u32 {
        0
    }
}

// ---------------------------------------------------------------------------
// Energia
// ---------------------------------------------------------------------------

fn clamped_energy(amount: u32) -> i32 {
    i32::try_from(amount).unwrap_or(i32::MAX)
}

fn energy_u32(value: i32) -> u32 {
    u32::try_from(value.max(0)).unwrap_or(0)
}

/// Adaptador de `EnergyHandler` para o `MultiblockEnergyStorage` do runtime
/// em `(dimension, controller_pos)`: le e grava o runtime carregado e persiste
/// os flags de mudanca via `state::store`.
#[derive(Clone, Debug)]
pub struct RuntimeEnergyHandler {
    dimension: String,
    controller_pos: Pos,
}

impl RuntimeEnergyHandler {
    pub fn new(dimension: &str, controller_pos: Pos) -> Self {
        Self {
            dimension: dimension.to_string(),
            controller_pos,
        }
    }

    pub fn dimension(&self) -> &str {
        &self.dimension
    }

    pub fn controller_pos(&self) -> Pos {
        self.controller_pos
    }

    fn persist(&self) {
        let runtime = state::load(&self.dimension, self.controller_pos);
        state::store(&self.dimension, self.controller_pos, runtime);
    }
}

impl EnergyHandler for RuntimeEnergyHandler {
    fn amount(&self, _host: &mut dyn ServerHost) -> u32 {
        let runtime = state::load(&self.dimension, self.controller_pos);
        runtime
            .storage
            .energy_storage
            .as_ref()
            .map_or(0, |storage| energy_u32(storage.amount_as_int()))
    }

    fn capacity(&self, _host: &mut dyn ServerHost) -> u32 {
        let runtime = state::load(&self.dimension, self.controller_pos);
        runtime
            .storage
            .energy_storage
            .as_ref()
            .map_or(0, |storage| energy_u32(storage.capacity()))
    }

    fn insert(&self, _host: &mut dyn ServerHost, _tx: &Transaction, amount: u32) -> u32 {
        if amount == 0 {
            return 0;
        }
        let mut runtime = state::load(&self.dimension, self.controller_pos);
        let Some(storage) = runtime.storage.energy_storage.as_mut() else {
            return 0;
        };
        let received = storage.receive(clamped_energy(amount));
        if received <= 0 {
            return 0;
        }
        state::store(&self.dimension, self.controller_pos, runtime);
        energy_u32(received).min(amount)
    }

    fn extract(&self, _host: &mut dyn ServerHost, _tx: &Transaction, amount: u32) -> u32 {
        if amount == 0 {
            return 0;
        }
        let mut runtime = state::load(&self.dimension, self.controller_pos);
        let Some(storage) = runtime.storage.energy_storage.as_mut() else {
            return 0;
        };
        let extracted = storage.extract(clamped_energy(amount));
        if extracted <= 0 {
            return 0;
        }
        state::store(&self.dimension, self.controller_pos, runtime);
        energy_u32(extracted).min(amount)
    }
}

// ---------------------------------------------------------------------------
// Fluidos
// ---------------------------------------------------------------------------

/// `MultiblockFluidHandler` completo, view indexada de uma porta ou vazio.
/// Os metodos de `ResourceHandler` checam o indice contra `size` antes de
/// delegar (o handler do mod panica fora de faixa).
enum FluidAccess {
    Full(MultiblockFluidHandler),
    Indexed(IndexedFluidAccess),
    Empty,
}

impl ResourceHandler<FluidResource> for FluidAccess {
    fn size(&self, _host: &mut dyn ServerHost) -> usize {
        match self {
            Self::Full(handler) => handler.size(),
            Self::Indexed(access) => access.size(),
            Self::Empty => 0,
        }
    }

    fn resource(&self, host: &mut dyn ServerHost, index: usize) -> Option<FluidResource> {
        if index >= self.size(host) {
            return None;
        }
        match self {
            Self::Full(handler) => ResourceHandler::resource(handler, host, index),
            Self::Indexed(access) => ResourceHandler::resource(access, host, index),
            Self::Empty => None,
        }
    }

    fn amount(&self, host: &mut dyn ServerHost, index: usize) -> u32 {
        if index >= self.size(host) {
            return 0;
        }
        match self {
            Self::Full(handler) => ResourceHandler::amount(handler, host, index),
            Self::Indexed(access) => ResourceHandler::amount(access, host, index),
            Self::Empty => 0,
        }
    }

    fn capacity(
        &self,
        host: &mut dyn ServerHost,
        index: usize,
        resource: &FluidResource,
    ) -> u32 {
        if index >= self.size(host) {
            return 0;
        }
        match self {
            Self::Full(handler) => ResourceHandler::capacity(handler, host, index, resource),
            Self::Indexed(access) => ResourceHandler::capacity(access, host, index, resource),
            Self::Empty => 0,
        }
    }

    fn is_valid(
        &self,
        host: &mut dyn ServerHost,
        index: usize,
        resource: &FluidResource,
    ) -> bool {
        if index >= self.size(host) {
            return false;
        }
        match self {
            Self::Full(handler) => ResourceHandler::is_valid(handler, host, index, resource),
            Self::Indexed(access) => ResourceHandler::is_valid(access, host, index, resource),
            Self::Empty => false,
        }
    }

    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &FluidResource,
        amount: u32,
    ) -> u32 {
        if index >= self.size(host) {
            return 0;
        }
        match self {
            Self::Full(handler) => ResourceHandler::insert(handler, host, tx, index, resource, amount),
            Self::Indexed(access) => {
                ResourceHandler::insert(access, host, tx, index, resource, amount)
            }
            Self::Empty => 0,
        }
    }

    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &FluidResource,
        amount: u32,
    ) -> u32 {
        if index >= self.size(host) {
            return 0;
        }
        match self {
            Self::Full(handler) => {
                ResourceHandler::extract(handler, host, tx, index, resource, amount)
            }
            Self::Indexed(access) => {
                ResourceHandler::extract(access, host, tx, index, resource, amount)
            }
            Self::Empty => 0,
        }
    }
}

/// Adaptador de `ResourceHandler<FluidResource>` para o
/// `MultiblockFluidHandler` do runtime em `(dimension, controller_pos)`,
/// exposto na posicao da porta `port_pos` e para o lado `side` da consulta
/// (`getFluidHandler(pos, side)` do Java).
#[derive(Clone, Debug)]
pub struct RuntimeFluidHandler {
    dimension: String,
    controller_pos: Pos,
    port_pos: Pos,
    side: Option<Direction>,
}

impl RuntimeFluidHandler {
    pub fn new(
        dimension: &str,
        controller_pos: Pos,
        port_pos: Pos,
        side: Option<Direction>,
    ) -> Self {
        Self {
            dimension: dimension.to_string(),
            controller_pos,
            port_pos,
            side,
        }
    }

    pub fn dimension(&self) -> &str {
        &self.dimension
    }

    pub fn controller_pos(&self) -> Pos {
        self.controller_pos
    }

    pub fn port_pos(&self) -> Pos {
        self.port_pos
    }

    pub fn side(&self) -> Option<Direction> {
        self.side
    }

    fn access(&self) -> FluidAccess {
        let runtime = state::load(&self.dimension, self.controller_pos);
        let Some(handler) = runtime.storage.fluid_handler.clone() else {
            return FluidAccess::Empty;
        };
        // `getFluidHandler(pos, side)`: lado nulo devolve o handler inteiro.
        if self.side.is_none() {
            return FluidAccess::Full(handler);
        }
        match runtime.capabilities.fluid_port_tanks().get(&self.port_pos) {
            // Tanques da porta diferentes do total: view indexada.
            Some(tanks) if tanks.len() != handler.size() => {
                FluidAccess::Indexed(handler.indexed_access(tanks.clone()))
            }
            // Sem lista para a porta, ou lista cobrindo todos os tanques.
            _ => FluidAccess::Full(handler),
        }
    }

    fn persist(&self) {
        let runtime = state::load(&self.dimension, self.controller_pos);
        state::store(&self.dimension, self.controller_pos, runtime);
    }
}

impl ResourceHandler<FluidResource> for RuntimeFluidHandler {
    fn size(&self, host: &mut dyn ServerHost) -> usize {
        ResourceHandler::size(&self.access(), host)
    }

    fn resource(&self, host: &mut dyn ServerHost, index: usize) -> Option<FluidResource> {
        ResourceHandler::resource(&self.access(), host, index)
    }

    fn amount(&self, host: &mut dyn ServerHost, index: usize) -> u32 {
        ResourceHandler::amount(&self.access(), host, index)
    }

    fn capacity(
        &self,
        host: &mut dyn ServerHost,
        index: usize,
        resource: &FluidResource,
    ) -> u32 {
        ResourceHandler::capacity(&self.access(), host, index, resource)
    }

    fn is_valid(
        &self,
        host: &mut dyn ServerHost,
        index: usize,
        resource: &FluidResource,
    ) -> bool {
        ResourceHandler::is_valid(&self.access(), host, index, resource)
    }

    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &FluidResource,
        amount: u32,
    ) -> u32 {
        let moved = ResourceHandler::insert(&self.access(), host, tx, index, resource, amount);
        if moved > 0 {
            self.persist();
        }
        moved
    }

    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &FluidResource,
        amount: u32,
    ) -> u32 {
        let moved = ResourceHandler::extract(&self.access(), host, tx, index, resource, amount);
        if moved > 0 {
            self.persist();
        }
        moved
    }
}

// ---------------------------------------------------------------------------
// Acesso manual a fluidos (clique com balde/garrafa)
// ---------------------------------------------------------------------------

/// `CapabilityPorts.isDefined(CapabilityType.FLUID)`: a definicao declara
/// portas de fluido (mesmo sem seletor, `Some([])`).
pub fn fluid_port_defined(definition: &MultiblockDefinition) -> bool {
    definition
        .capability_ports
        .is_defined(CapabilityType::Fluid.key())
}

/// Adaptador de `getManualFluidHandler(pos, side)` do Java: acesso manual
/// (`manualAccessAll()` ou `manualAccess(tanks)`) aos tanques do runtime em
/// `(dimension, controller_pos)` na porta `port_pos`, ignorando
/// `maxReceive`/`maxExtract` (o `side` do Java e' sempre nulo aqui).
/// Escritas bem-sucedidas persistem o runtime.
#[derive(Clone, Debug)]
pub struct RuntimeManualFluidHandler {
    dimension: String,
    controller_pos: Pos,
    port_pos: Pos,
    access: ManualFluidAccess,
}

impl RuntimeManualFluidHandler {
    pub fn new(
        dimension: &str,
        controller_pos: Pos,
        port_pos: Pos,
        access: ManualFluidAccess,
    ) -> Self {
        Self {
            dimension: dimension.to_string(),
            controller_pos,
            port_pos,
            access,
        }
    }

    pub fn dimension(&self) -> &str {
        &self.dimension
    }

    pub fn controller_pos(&self) -> Pos {
        self.controller_pos
    }

    pub fn port_pos(&self) -> Pos {
        self.port_pos
    }

    pub fn access(&self) -> &ManualFluidAccess {
        &self.access
    }

    fn persist(&self) {
        let runtime = state::load(&self.dimension, self.controller_pos);
        state::store(&self.dimension, self.controller_pos, runtime);
    }
}

impl ResourceHandler<FluidResource> for RuntimeManualFluidHandler {
    fn size(&self, _host: &mut dyn ServerHost) -> usize {
        self.access.size()
    }

    fn resource(&self, _host: &mut dyn ServerHost, index: usize) -> Option<FluidResource> {
        if index >= self.access.size() {
            return None;
        }
        self.access.resource(index)
    }

    fn amount(&self, _host: &mut dyn ServerHost, index: usize) -> u32 {
        if index >= self.access.size() {
            return 0;
        }
        saturated_u32_from_i64(self.access.amount_as_long(index))
    }

    fn capacity(
        &self,
        host: &mut dyn ServerHost,
        index: usize,
        resource: &FluidResource,
    ) -> u32 {
        if index >= self.access.size() {
            return 0;
        }
        let host_ref: &dyn Host = &*host;
        saturated_u32_from_i64(self.access.capacity_as_long(host_ref, index, Some(resource)))
    }

    fn is_valid(
        &self,
        host: &mut dyn ServerHost,
        index: usize,
        resource: &FluidResource,
    ) -> bool {
        if index >= self.access.size() {
            return false;
        }
        let host_ref: &dyn Host = &*host;
        self.access.is_valid(host_ref, index, Some(resource))
    }

    fn insert(
        &self,
        host: &mut dyn ServerHost,
        _tx: &Transaction,
        index: usize,
        resource: &FluidResource,
        amount: u32,
    ) -> u32 {
        if index >= self.access.size() {
            return 0;
        }
        let host_ref: &dyn Host = &*host;
        let inserted = self
            .access
            .insert(host_ref, index, Some(resource), trait_amount(amount));
        let moved = u32::try_from(inserted).unwrap_or(0);
        if moved > 0 {
            self.persist();
        }
        moved
    }

    fn extract(
        &self,
        _host: &mut dyn ServerHost,
        _tx: &Transaction,
        index: usize,
        resource: &FluidResource,
        amount: u32,
    ) -> u32 {
        if index >= self.access.size() {
            return 0;
        }
        let extracted = self
            .access
            .extract(index, Some(resource), trait_amount(amount));
        let moved = u32::try_from(extracted).unwrap_or(0);
        if moved > 0 {
            self.persist();
        }
        moved
    }
}

/// `MultiblockControllerBlockEntity.getManualFluidHandler(pos, side)`:
/// `None` sem handler de fluidos no runtime; seleciona `manualAccess(tanks)`
/// quando a porta tem lista propria de tanques diferente do total, senao
/// `manualAccessAll()`.
pub fn manual_fluid_handler(
    dimension: &str,
    controller_pos: Pos,
    port_pos: Pos,
) -> Option<RuntimeManualFluidHandler> {
    let runtime = state::load(dimension, controller_pos);
    let handler = runtime.storage.fluid_handler.clone()?;
    let access = match runtime.capabilities.fluid_port_tanks().get(&port_pos) {
        Some(tanks) if tanks.len() != handler.size() => {
            handler.manual_access_indices(tanks.clone())
        }
        _ => handler.manual_access_all(),
    };
    Some(RuntimeManualFluidHandler::new(
        dimension,
        controller_pos,
        port_pos,
        access,
    ))
}

/// `fluidItemAccess(player, hand).getCapability(Capabilities.Fluid.ITEM) != null`:
/// o item na mao (slot selecionado no `Main`, offhand no `Off`), um por
/// vez (`ItemPlace::OneByOne`), tem handler de fluido (balde/garrafa).
pub fn holds_fluid_item(host: &mut dyn ServerHost, player: u128, hand: Hand) -> bool {
    let place = ItemPlace::OneByOne(Box::new(ItemPlace::PlayerHand { player, hand }));
    place.capability(host, &ITEM_FLUIDS).is_some()
}

/// Resultado de `moveFluid`: recurso movido e `pickup` (`true` = tanque ->
/// item; `false` = item -> tanque).
pub type ManualFluidMove = (FluidResource, bool);

/// `ResourceHandlerUtil.moveFirst` limitado a um passo (`move_once` do
/// SDK/Java) sobre o handler manual (tanques) e o item da mao, dentro de
/// `tx` (transacao externa aberta pelo chamador). O handler manual nao
/// participa do journal do host, entao o lado do tanque so e' mutado depois
/// de simulado o lado do item, garantindo que a quantidade transferida e'
/// exatamente a mesma que o Java commitaria.
pub fn move_fluid_manual(
    host: &mut dyn ServerHost,
    tx: &Transaction,
    player: u128,
    hand: Hand,
    handler: &RuntimeManualFluidHandler,
) -> Result<Option<ManualFluidMove>, ()> {
    let place = ItemPlace::OneByOne(Box::new(ItemPlace::PlayerHand { player, hand }));
    move_fluid_between(host, tx, &place, handler)
}

/// `moveFirst(tank, itemFluids)` / `moveFirst(itemFluids, tank)` limitado a
/// um passo, com o item representado por `place` (mao, cursor ou container
/// temporario) e o tanque por qualquer `ResourceHandler<FluidResource>`
/// (handler manual, `manualAccess(tankIndex)` ou copia-sombra usada para
/// simular). Primeiro tenta encher o item a partir do tanque (incluindo o
/// fallback do balde vazio do wasm), depois esvaziar o item no tanque.
fn move_fluid_between(
    host: &mut dyn ServerHost,
    tx: &Transaction,
    place: &ItemPlace,
    tank: &dyn ResourceHandler<FluidResource>,
) -> Result<Option<ManualFluidMove>, ()> {
    // Fallback do balde vazio antes do `GameBucket` do SDK (ver
    // `fill_empty_bucket_from_handler`).
    if let Some(fluid) = fill_empty_bucket_from_handler(host, tx, place, tank)? {
        return Ok(Some((fluid, true)));
    }
    let Some(item) = place.capability(host, &ITEM_FLUIDS) else {
        return Ok(None);
    };
    if let Some(fluid) = move_first_handler_to_item(host, tx, tank, &item)? {
        return Ok(Some((fluid, true)));
    }
    if let Some(fluid) = move_first_item_to_handler(host, tx, &item, tank)? {
        return Ok(Some((fluid, false)));
    }
    Ok(None)
}

const BUCKET_VOLUME: u32 = 1000;

/// Fallback para o `GameBucket` do `ITEM_FLUIDS` do SDK no wasm: o
/// `GameBucket::bucket_of` do SDK resolve o id do fluido por
/// `registry_keys::fluid_id`, que no guest wasm consulta a tabela estatica de
/// partes (vazia; a resolucao fica no host) e devolve `None` — assim um balde
/// vazio responde capacidade 0 para qualquer fluido e nunca enche. Aqui o id e'
/// resolvido pelo host (`fluid_identity_id` -> `key.id(host)`) e a troca segue
/// o `insert` do `GameBucket`: 1 balde vazio vira o balde cheio do primeiro
/// tanque com >= 1000 mB (sem componentes) e o tanque perde 1000 mB dentro da
/// mesma transacao. Se a extracao do tanque nao render 1000 mB, devolve `Err`
/// para desfazer a troca do item.
fn fill_empty_bucket_from_handler(
    host: &mut dyn ServerHost,
    tx: &Transaction,
    place: &ItemPlace,
    tank: &dyn ResourceHandler<FluidResource>,
) -> Result<Option<FluidResource>, ()> {
    let Some(empty_bucket) = mod_api::Identifier::parse("minecraft:bucket")
        .ok()
        .and_then(|id| {
            let host_ref: &dyn Host = &*host;
            host_ref.item_key(&id)
        })
    else {
        return Ok(None);
    };
    let Some(stack) = place.stack(host) else {
        return Ok(None);
    };
    if stack.item() != empty_bucket || stack.count() == 0 {
        return Ok(None);
    }
    let size = ResourceHandler::<FluidResource>::size(tank, host);
    for index in 0..size {
        let Some(fluid) = ResourceHandler::<FluidResource>::resource(tank, host, index) else {
            continue;
        };
        let want = ResourceHandler::<FluidResource>::amount(tank, host, index);
        if want < BUCKET_VOLUME || fluid.to_stack(1).has_components() {
            continue;
        }
        let Some(key) = fluid.fluid().key() else {
            continue;
        };
        let fluid_id = fluid_identity_id(&*host, FluidIdentity::Resolved(key));
        let Some(bucket) = ({
            let host_ref: &dyn Host = &*host;
            host_ref.fluid_bucket(&fluid_id)
        }) else {
            continue;
        };
        let Some(held) = ({
            let host_ref: &dyn Host = &*host;
            host_ref.bucket_fluid(bucket)
        }) else {
            continue;
        };
        if held != key {
            let held_id = fluid_identity_id(&*host, FluidIdentity::Resolved(held));
            let same = {
                let host_ref: &dyn Host = &*host;
                host_ref.fluid_is_same(&fluid_id, &held_id)
            };
            if !same {
                continue;
            }
        }
        let bucket_item = ItemResource::of(&ItemStack::of(bucket));
        if place.exchange(host, tx, &bucket_item, 1) != 1 {
            continue;
        }
        let out =
            ResourceHandler::<FluidResource>::extract(tank, host, tx, index, &fluid, BUCKET_VOLUME);
        if out != BUCKET_VOLUME {
            return Err(());
        }
        return Ok(Some(fluid));
    }
    Ok(None)
}

/// Simula `insert_any(fluid, amount)` no handler manual sem mutar o tanque:
/// retorna quanto seria inserido (o mesmo que `insert_base`/`insert_any`
/// fariam, index a index).
fn simulated_manual_insert(
    host: &mut dyn ServerHost,
    tank: &dyn ResourceHandler<FluidResource>,
    fluid: &FluidResource,
    amount: u32,
) -> u32 {
    let size = ResourceHandler::<FluidResource>::size(tank, host);
    let mut went = 0u32;
    for index in 0..size {
        if went >= amount {
            break;
        }
        let remaining = amount - went;
        let current = ResourceHandler::<FluidResource>::resource(tank, host, index);
        if let Some(current) = current.as_ref() {
            if fluid != current {
                continue;
            }
        }
        if !ResourceHandler::<FluidResource>::is_valid(tank, host, index, fluid) {
            continue;
        }
        let used = ResourceHandler::<FluidResource>::amount(tank, host, index);
        let capacity = ResourceHandler::<FluidResource>::capacity(tank, host, index, fluid);
        let room = capacity.saturating_sub(used);
        let inserted = remaining.min(room);
        if inserted > 0 {
            went = went.saturating_add(inserted);
        }
    }
    went
}

/// Observa quanto `item.extract(index, fluid, amount)` devolveria, abrindo
/// uma transacao interna que e' sempre abortada (o journal do host restaura o
/// item). So o container vanilla de fluido (balde/garrafa) e' suportado no
/// item; containers de mods cujo handler nao participe do journal do host nao
/// tem rollback garantido.
fn simulated_item_extract(
    host: &mut dyn ServerHost,
    item: &mod_api::Capability<dyn ResourceHandler<FluidResource>>,
    index: usize,
    fluid: &FluidResource,
    amount: u32,
) -> u32 {
    if amount == 0 {
        return 0;
    }
    let item: &dyn ResourceHandler<FluidResource> = &**item;
    match host.transaction(|host, tx| {
        let out = ResourceHandler::<FluidResource>::extract(item, host, tx, index, fluid, amount);
        Err::<(), u32>(out)
    }) {
        Ok(()) => 0,
        Err(out) => out,
    }
}

/// `moveFirst(handler, itemFluids)`: enche o item com o primeiro tanque que
/// tiver fluido aceito por ele (pickup). `want` e' o conteudo do tanque
/// (equivalente ao `Integer.MAX_VALUE` do Java, que o `move` limita ao
/// disponivel). O item e' inserido primeiro (journaled em `tx`) e o tanque
/// so perde o que o item aceitou de fato.
fn move_first_handler_to_item(
    host: &mut dyn ServerHost,
    tx: &Transaction,
    tank: &dyn ResourceHandler<FluidResource>,
    item: &mod_api::Capability<dyn ResourceHandler<FluidResource>>,
) -> Result<Option<FluidResource>, ()> {
    let item: &dyn ResourceHandler<FluidResource> = &**item;
    let size = ResourceHandler::<FluidResource>::size(tank, host);
    for index in 0..size {
        let Some(fluid) = ResourceHandler::<FluidResource>::resource(tank, host, index) else {
            continue;
        };
        let want = ResourceHandler::<FluidResource>::amount(tank, host, index);
        if want == 0 {
            continue;
        }
        let took = ResourceHandler::<FluidResource>::insert_any(item, host, tx, &fluid, want);
        if took == 0 {
            continue;
        }
        let out =
            ResourceHandler::<FluidResource>::extract(tank, host, tx, index, &fluid, took);
        if out != took {
            return Err(());
        }
        return Ok(Some(fluid));
    }
    Ok(None)
}

/// `moveFirst(itemFluids, handler)`: esvazia o primeiro slot do item que
/// tiver fluido aceito pelo tanque (insercao). Reproduz o `move_once` do
/// Java: extrai do item, insere no tanque; se o tanque aceitar so parte,
/// aborta e tenta de novo com o que o tanque aceitou. O tanque e' simulado
/// antes para nunca mutar o lado nao-transacional em caso de falha.
fn move_first_item_to_handler(
    host: &mut dyn ServerHost,
    tx: &Transaction,
    item_cap: &mod_api::Capability<dyn ResourceHandler<FluidResource>>,
    tank: &dyn ResourceHandler<FluidResource>,
) -> Result<Option<FluidResource>, ()> {
    let item: &dyn ResourceHandler<FluidResource> = &**item_cap;
    let size = ResourceHandler::<FluidResource>::size(item, host);
    for index in 0..size {
        let Some(fluid) = ResourceHandler::<FluidResource>::resource(item, host, index) else {
            continue;
        };
        let want = ResourceHandler::<FluidResource>::amount(item, host, index);
        if want == 0 {
            continue;
        }
        let out = simulated_item_extract(host, item_cap, index, &fluid, want);
        if out == 0 {
            continue;
        }
        let took = simulated_manual_insert(host, tank, &fluid, out);
        if took == 0 {
            continue;
        }
        let moved = if took == out {
            out
        } else {
            // O Java aborta a tentativa e repete com `want = took`; para
            // balde/garrafa (extracao inteira) o retry da 0 e nada move.
            let retry = simulated_item_extract(host, item_cap, index, &fluid, took);
            if retry == 0 {
                continue;
            }
            simulated_manual_insert(host, tank, &fluid, retry)
        };
        if moved == 0 {
            continue;
        }
        let extracted =
            ResourceHandler::<FluidResource>::extract(item, host, tx, index, &fluid, moved);
        if extracted != moved {
            return Err(());
        }
        let inserted = ResourceHandler::<FluidResource>::insert_any(tank, host, tx, &fluid, moved);
        if inserted != moved {
            return Err(());
        }
        return Ok(Some(fluid));
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// Slots de fluido (drain/fill) e interacao tanque <-> cursor (9.23)
// ---------------------------------------------------------------------------

const FLUID_SLOT_LIMIT_CHECK: () = ();

/// Copia do handler de fluidos usada para simular `moveFirst` sem tocar nos
/// tanques reais (o runtime nao participa do journal do host).
fn shadow_fluid_handler(handler: &MultiblockFluidHandler) -> MultiblockFluidHandler {
    let shadow = MultiblockFluidHandler::new(handler.tanks().to_vec(), || {});
    let count = handler.size().min(shadow.size());
    for index in 0..count {
        shadow.set(
            index,
            handler.resource(index).as_ref(),
            handler.amount_as_int(index),
        );
    }
    shadow
}

struct TankSnapshot {
    resource: Option<FluidResource>,
    amount: i32,
}

fn snapshot_tank(handler: &MultiblockFluidHandler, index: usize) -> TankSnapshot {
    TankSnapshot {
        resource: handler.resource(index),
        amount: handler.amount_as_int(index),
    }
}

fn restore_tank(handler: &MultiblockFluidHandler, index: usize, snapshot: &TankSnapshot) {
    handler.set(index, snapshot.resource.as_ref(), snapshot.amount);
}

fn vanilla_item_key(host: &mut dyn ServerHost, id: &str) -> Option<mod_api::ItemKey> {
    let identifier = mod_api::Identifier::parse(id).ok()?;
    let host_ref: &dyn Host = &*host;
    host_ref.item_key(&identifier)
}

fn controller_entity_at(
    host: &mut dyn ServerHost,
    dimension: &str,
    controller_pos: Pos,
) -> Option<BlockEntityRef> {
    let level = host.level(dimension)?;
    host.block_entity(level, controller_pos)
}

fn read_controller_item_slot(
    host: &mut dyn ServerHost,
    entity: BlockEntityRef,
    index: usize,
) -> Option<ItemStack> {
    let slot = u32::try_from(index).ok()?;
    let host_ref: &dyn Host = &*host;
    entity.item_slot(host_ref, slot).ok().flatten()
}

fn write_controller_item_slot(
    host: &mut dyn ServerHost,
    entity: BlockEntityRef,
    index: usize,
    stack: Option<ItemStack>,
) -> bool {
    let Ok(slot) = u32::try_from(index) else {
        return false;
    };
    let written = host.transaction(|host, tx| -> Result<(), ()> {
        if matches!(entity.set_item_slot(host, tx, slot, stack.clone()), Ok(true)) {
            Ok(())
        } else {
            Err(())
        }
    });
    if written.is_ok() {
        let _ = entity.set_changed(host);
        true
    } else {
        false
    }
}

fn persist_fluid_slot_runtime(
    dimension: &str,
    controller_pos: Pos,
    mut runtime: state::Runtime,
) {
    runtime.pending_changed = true;
    state::store(dimension, controller_pos, runtime);
}

/// `MultiblockSlotController.drainFluidSlot(slotIndex, placement)`.
///
/// O item vive num container temporario de 1 slot estrito
/// (`ScratchSlots` + `Strict`), equivalente ao `SimpleContainer(1)` +
/// `forHandlerIndexStrict` do Java. Como o tanque do runtime nao participa do
/// journal do host, primeiro simulamos tudo contra uma copia-sombra do
/// handler (transacao sempre abortada) para conferir `moved > 0 &&
/// after != before && fluidSlotAccepts(slotIndex, after)`; so entao o
/// movimento real roda numa transacao que tambem grava o slot do BE. Se a
/// gravacao falhar, o tanque e' restaurado pelo snapshot.
fn drain_fluid_slot_inner(
    host: &mut dyn ServerHost,
    runtime: &mut state::Runtime,
    dimension: &str,
    controller_pos: Pos,
    slot_index: i32,
) -> bool {
    let Some(handler) = runtime.storage.fluid_handler().cloned() else {
        return false;
    };
    let Some(placement) = state::placement_at(&runtime.menu_layout, slot_index) else {
        return false;
    };
    if placement.role != ItemSlotRole::Fluid {
        return false;
    }
    let tank_index = state::fluid_slot_tank_index(runtime, slot_index);
    if tank_index < 0 {
        return false;
    }
    let tank_index = tank_index as usize;
    let Ok(slot_usize) = usize::try_from(slot_index) else {
        return false;
    };
    let Some(entity) = controller_entity_at(host, dimension, controller_pos) else {
        return false;
    };
    let Some(stack) = read_controller_item_slot(host, entity, slot_usize) else {
        return false;
    };
    if stack.count() == 0 {
        return false;
    }
    let shadow = shadow_fluid_handler(&handler);
    if tank_index >= shadow.size() || tank_index >= handler.size() {
        return false;
    }
    let accepted = {
        let shadow_tank = shadow.manual_access(tank_index);
        let simulated = host.transaction(|host, tx| -> Result<(), bool> {
            let Ok(Some(copy)) = host.scratch_slots(tx, stack.clone()) else {
                return Err(false);
            };
            let container = ItemPlace::Strict(Box::new(copy.clone()));
            let Some(item_fluids) = container.capability(host, &ITEM_FLUIDS) else {
                return Err(false);
            };
            let before = container.stack(host).unwrap_or_else(|| stack.clone());
            if move_first_item_to_handler(host, tx, &item_fluids, &shadow_tank).is_err() {
                return Err(false);
            }
            let Some((after, second)) = host.scratch_take_slots(tx, &copy) else {
                return Err(false);
            };
            if second.is_some() {
                return Err(false);
            }
            let Some(after) = after else {
                return Err(false);
            };
            let ok = after != before
                && state::fluid_slot_accepts(runtime, &*host, slot_index, &after);
            Err(ok)
        });
        matches!(simulated, Err(true))
    };
    if !accepted {
        return false;
    }
    let snapshot = snapshot_tank(&handler, tank_index);
    let result = host.transaction(|host, tx| -> Result<(), ()> {
        let copy = host
            .scratch_slots(tx, stack.clone())
            .ok()
            .flatten()
            .ok_or(())?;
        let container = ItemPlace::Strict(Box::new(copy.clone()));
        let item_fluids = container.capability(host, &ITEM_FLUIDS).ok_or(())?;
        let before = container.stack(host).unwrap_or_else(|| stack.clone());
        let tank = handler.manual_access(tank_index);
        if move_first_item_to_handler(host, tx, &item_fluids, &tank)?.is_none() {
            return Err(());
        }
        let (after, second) = host.scratch_take_slots(tx, &copy).ok_or(())?;
        if second.is_some() {
            return Err(());
        }
        let after = after.ok_or(())?;
        if after == before || !state::fluid_slot_accepts(runtime, &*host, slot_index, &after) {
            return Err(());
        }
        let slot_u32 = u32::try_from(slot_index).map_err(|_| ())?;
        if !matches!(entity.set_item_slot(host, tx, slot_u32, Some(after)), Ok(true)) {
            return Err(());
        }
        Ok(())
    });
    if result.is_err() {
        restore_tank(&handler, tank_index, &snapshot);
        return false;
    }
    let _ = entity.set_changed(host);
    let key = state::lock_key(placement);
    if !runtime
        .drained_fluid_slots
        .iter()
        .any(|existing| *existing == key)
    {
        runtime.drained_fluid_slots.push(key);
    }
    runtime.pending_changed = true;
    true
}

/// `MultiblockSlotController.onFluidSlotPlaced(slotIndex)` (lado servidor):
/// limpa a chave drenada e tenta drenar o slot. Retorna `true` se o slot foi
/// efetivamente drenado.
///
/// **`[API]` (P2-6)**: chamavel, mas nao ligado ao clique real do menu: o
/// Horizon nao dispara hook de `Slot.setByPlayer` para menu de block entity
/// (so `menu_slot_rules`/`menu_slot_pickup` read-only e `menu_slot_take`
/// pos-clique sem retorno). O caminho ligado equivalente e' o shift-click em
/// `controller::menu_quick_move` (`quick_move_special`).
pub fn on_fluid_slot_placed(
    host: &mut dyn ServerHost,
    dimension: &str,
    controller_pos: Pos,
    slot_index: i32,
) -> bool {
    let mut runtime = state::load(dimension, controller_pos);
    let Some(placement) = state::placement_at(&runtime.menu_layout, slot_index) else {
        return false;
    };
    if placement.role != ItemSlotRole::Fluid {
        return false;
    }
    let key = state::lock_key(placement);
    runtime
        .drained_fluid_slots
        .retain(|existing| *existing != key);
    let drained = drain_fluid_slot_inner(host, &mut runtime, dimension, controller_pos, slot_index);
    // A remocao da chave e' estado do runtime mesmo quando nao drenou (o Java
    // so chama setChanged quando o dreno commita).
    state::store(dimension, controller_pos, runtime);
    drained
}

/// `MultiblockSlotController.fillFluidContainer(tankIndex, stack)`: enche uma
/// unidade do container (copiada para um slot temporario estrito) a partir do
/// tanque; devolve o stack preenchido apenas se algo mudou.
pub fn fill_fluid_container(
    host: &mut dyn ServerHost,
    dimension: &str,
    controller_pos: Pos,
    tank_index: usize,
    stack: &ItemStack,
) -> Option<ItemStack> {
    if stack.count() == 0 {
        return None;
    }
    let runtime = state::load(dimension, controller_pos);
    let handler = runtime.storage.fluid_handler().cloned()?;
    if tank_index >= handler.size() {
        return None;
    }
    let single = copy_with_count(stack, 1)?;
    let before = single.clone();
    let snapshot = snapshot_tank(&handler, tank_index);
    let tank = handler.manual_access(tank_index);
    let result = host.transaction(|host, tx| -> Result<ItemStack, ()> {
        let copy = host
            .scratch_slots(tx, single.clone())
            .ok()
            .flatten()
            .ok_or(())?;
        let container = ItemPlace::Strict(Box::new(copy.clone()));
        let item_fluids = container.capability(host, &ITEM_FLUIDS).ok_or(())?;
        let moved = if fill_empty_bucket_from_handler(host, tx, &container, &tank)?.is_some() {
            true
        } else {
            move_first_handler_to_item(host, tx, &tank, &item_fluids)?.is_some()
        };
        if !moved {
            return Err(());
        }
        let (after, second) = host.scratch_take_slots(tx, &copy).ok_or(())?;
        if second.is_some() {
            return Err(());
        }
        let after = after.ok_or(())?;
        if after == before {
            return Err(());
        }
        Ok(after)
    });
    match result {
        Ok(after) => Some(after),
        Err(()) => {
            restore_tank(&handler, tank_index, &snapshot);
            None
        }
    }
}

/// `MultiblockSlotController.onFluidSlotTaken(slotIndex, removed)` (lado
/// servidor): devolve o stack que o jogador recebe. Se o slot estava marcado
/// como drenado apenas gerencia a chave; senao tenta encher uma unidade e
/// reposiciona `count - 1` no slot (ou solta no mundo se a escrita falhar).
///
/// **`[API]` (P2-6)**: chamavel, mas nao ligado ao clique real (`Slot.remove`
/// em menu de BE nao tem hook pre-clique com retorno/cursor no Horizon); o
/// caminho ligado e' `menu_quick_move`/`quick_move_special` (shift-click).
pub fn on_fluid_slot_taken(
    host: &mut dyn ServerHost,
    dimension: &str,
    controller_pos: Pos,
    slot_index: i32,
    removed: ItemStack,
) -> ItemStack {
    let mut runtime = state::load(dimension, controller_pos);
    let Some(placement) = state::placement_at(&runtime.menu_layout, slot_index) else {
        return removed;
    };
    if placement.role != ItemSlotRole::Fluid || removed.count() == 0 {
        return removed;
    }
    let key = state::lock_key(placement);
    if let Some(position) = runtime
        .drained_fluid_slots
        .iter()
        .position(|existing| *existing == key)
    {
        runtime.drained_fluid_slots.remove(position);
        let container_size = state::inventory_size(&runtime);
        let slot_in_range = usize::try_from(slot_index).is_ok_and(|index| index < container_size);
        let still_non_empty = slot_in_range
            && controller_entity_at(host, dimension, controller_pos).is_some_and(|entity| {
                usize::try_from(slot_index)
                    .ok()
                    .and_then(|index| read_controller_item_slot(host, entity, index))
                    .is_some()
            });
        if still_non_empty {
            runtime.drained_fluid_slots.push(key);
        }
        persist_fluid_slot_runtime(dimension, controller_pos, runtime);
        return removed;
    }
    let tank_index = state::fluid_slot_tank_index(&runtime, slot_index);
    if tank_index < 0 {
        return removed;
    }
    let Some(filled) =
        fill_fluid_container(host, dimension, controller_pos, tank_index as usize, &removed)
    else {
        return removed;
    };
    let remaining = removed.count().saturating_sub(1);
    if remaining > 0 {
        if let Some(remainder) = copy_with_count(&removed, remaining) {
            let wrote = controller_entity_at(host, dimension, controller_pos).is_some_and(|entity| {
                let Ok(index) = usize::try_from(slot_index) else {
                    return false;
                };
                write_controller_item_slot(host, entity, index, Some(remainder.clone()))
                    && read_controller_item_slot(host, entity, index) == Some(remainder.clone())
            });
            if !wrote {
                match host
                    .level(dimension)
                    .map(|level| level.pop_resource(host, controller_pos, remainder))
                {
                    Some(Ok(_)) => {}
                    Some(Err(error)) => log::warn!(
                        "MultiblockSlotController: failed to drop fluid slot remainder at {controller_pos:?}: {error:?}"
                    ),
                    None => log::warn!(
                        "MultiblockSlotController: level {dimension} unavailable to drop fluid slot remainder at {controller_pos:?}"
                    ),
                }
            }
        }
    }
    persist_fluid_slot_runtime(dimension, controller_pos, runtime);
    filled
}

/// `MultiblockSlotController.interactWithTank(player, menu, tankId)`: clique
/// no tanque do menu com o cursor (`OneByOne`, como o `oneByOne` do Java).
/// Trata o caminho da esponja (`minecraft:sponge` + agua vira
/// `minecraft:wet_sponge`, consumindo o tanque inteiro) e o movimento
/// tanque <-> container do cursor com som/game event.
///
/// **`[API]` (P2-6)**: chamavel quando existe um `MenuRef` server-side; no
/// menu do controlador `player_container_menu` recusa menus de BE com slots
/// ocultos, entao `handle_tank_interact` normalmente pula a interacao (ver
/// `network.rs`). O `broadcastChanges()` Java tambem nao existe: o chamador
/// marca `set_changed` e o tick drena `pending_changed`/`pending_sync`.
pub fn interact_with_tank(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    menu: MenuRef,
    dimension: &str,
    controller_pos: Pos,
    tank_id: &str,
) -> bool {
    if tank_id.trim().is_empty() {
        return false;
    }
    let runtime = state::load(dimension, controller_pos);
    let Some(handler) = runtime.storage.fluid_handler().cloned() else {
        return false;
    };
    let tank_index = handler.index_of(tank_id);
    if tank_index < 0 || tank_index as usize >= handler.size() {
        return false;
    }
    let tank_index = tank_index as usize;
    let cursor_place = menu.cursor();
    let Some(carried) = cursor_place.stack(host) else {
        return false;
    };
    if carried.count() == 0 {
        return false;
    }
    let cursor = ItemPlace::OneByOne(Box::new(cursor_place));
    let is_sponge = vanilla_item_key(host, "minecraft:sponge")
        .is_some_and(|sponge| carried.item() == sponge);
    if is_sponge {
        let Some(resource) = handler.resource(tank_index) else {
            return false;
        };
        let amount = handler.amount_as_int(tank_index);
        if amount <= 0 {
            return false;
        }
        let is_water = host
            .fluid_key("minecraft:water")
            .is_some_and(|water| resource.fluid().key() == Some(water))
            || fluid_identity_id(&*host, *resource.fluid()) == "minecraft:water";
        if !is_water {
            return false;
        }
        let Some(wet_sponge) = vanilla_item_key(host, "minecraft:wet_sponge") else {
            return false;
        };
        let sponge_resource = ItemResource::of(&carried);
        let wet_resource = ItemResource::of(&ItemStack::of(wet_sponge));
        let tank = handler.manual_access(tank_index);
        let snapshot = snapshot_tank(&handler, tank_index);
        let result = host.transaction(|host, tx| -> Result<(), ()> {
            let extracted = ResourceHandler::<FluidResource>::extract(
                &tank,
                host,
                tx,
                0,
                &resource,
                u32::try_from(amount).unwrap_or(u32::MAX),
            );
            if extracted <= 0 {
                return Err(());
            }
            if cursor.extract(host, tx, &sponge_resource, 1) != 1 {
                return Err(());
            }
            if cursor.insert(host, tx, &wet_resource, 1) != 1 {
                return Err(());
            }
            Ok(())
        });
        if result.is_err() {
            restore_tank(&handler, tank_index, &snapshot);
            return false;
        }
        persist_fluid_slot_runtime(dimension, controller_pos, runtime);
        return true;
    }
    let tank = handler.manual_access(tank_index);
    let snapshot = snapshot_tank(&handler, tank_index);
    let moved = host.transaction(|host, tx| move_fluid_between(host, tx, &cursor, &tank));
    match moved {
        Ok(Some((fluid, pickup))) => {
            if let Some(level) = host.level(dimension) {
                fluid_util::trigger_sound_and_game_event(
                    host,
                    &fluid,
                    level,
                    [
                        f64::from(controller_pos[0]) + 0.5,
                        f64::from(controller_pos[1]) + 0.5,
                        f64::from(controller_pos[2]) + 0.5,
                    ],
                    Some(player),
                    pickup,
                );
            }
            persist_fluid_slot_runtime(dimension, controller_pos, runtime);
            true
        }
        Ok(None) => false,
        Err(()) => {
            restore_tank(&handler, tank_index, &snapshot);
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Itens (RestrictedItemStackHandler de 54 slots)
// ---------------------------------------------------------------------------

/// Resultado puro de uma insercao de item: `None` = nada mudou;
/// `Some(None)` = slot esvaziado; `Some(Some(stack))` = novo conteudo; e a
/// quantidade efetivamente movida.
pub(crate) fn apply_item_insert(
    current: Option<ItemStack>,
    resource: &ItemResource,
    amount: u32,
    limit: u32,
) -> (Option<Option<ItemStack>>, u32) {
    if amount == 0 || limit == 0 {
        return (None, 0);
    }
    let Some(current) = current else {
        let moved = amount.min(limit);
        let Some(stack) = resource.to_stack(moved) else {
            return (None, 0);
        };
        return (Some(Some(stack)), moved);
    };
    if !resource.matches(&current) {
        return (None, 0);
    }
    let room = limit.saturating_sub(current.count());
    let moved = amount.min(room);
    if moved == 0 {
        return (None, 0);
    }
    let Some(next_count) = current.count().checked_add(moved) else {
        return (None, 0);
    };
    let mut stack = current;
    if stack.set_count(next_count).is_err() {
        return (None, 0);
    }
    (Some(Some(stack)), moved)
}

/// Resultado puro de uma extracao de item (mesmo formato de
/// [`apply_item_insert`]).
pub(crate) fn apply_item_extract(
    current: Option<ItemStack>,
    resource: &ItemResource,
    amount: u32,
) -> (Option<Option<ItemStack>>, u32) {
    let Some(current) = current else {
        return (None, 0);
    };
    if amount == 0 || !resource.matches(&current) {
        return (None, 0);
    }
    let taken = amount.min(current.count());
    if taken == 0 {
        return (None, 0);
    }
    let remaining = current.count() - taken;
    if remaining == 0 {
        return (Some(None), taken);
    }
    let mut stack = current;
    if stack.set_count(remaining).is_err() {
        return (None, 0);
    }
    (Some(Some(stack)), taken)
}

/// Indice do `MultiblockItemHandler` no espaco do `ResourceHandler`
/// (`WorldlyContainerWrapper.resolve`): sem lado o indice e' o slot real; com
/// lado e' a posicao em `getSlotsForFace(lado)` (slots com `insert_faces` ou
/// `extract_faces` naquela direcao). Antes do `configure`, o
/// `RestrictedItemStackHandler(54)` base expoe os 54 slots em qualquer face.
/// Slots logicos alem do backing fixo de 54 do BE nao sao expostos.
fn item_handler_slot(
    runtime: &crate::state::Runtime,
    side: Option<Direction>,
    handler_index: usize,
) -> Option<usize> {
    if !runtime.slots_configured {
        return (handler_index < ITEM_SLOTS).then_some(handler_index);
    }
    match side {
        None => {
            (handler_index < runtime.item_slots.len().min(ITEM_SLOTS)).then_some(handler_index)
        }
        Some(direction) => runtime
            .item_slots
            .iter()
            .take(ITEM_SLOTS)
            .enumerate()
            .filter(|(_, slot)| {
                slot.can_insert_from(Some(direction)) || slot.can_extract_to(Some(direction))
            })
            .nth(handler_index)
            .map(|(real_slot, _)| real_slot),
    }
}

fn item_handler_size(runtime: &crate::state::Runtime, side: Option<Direction>) -> usize {
    if !runtime.slots_configured {
        return ITEM_SLOTS;
    }
    match side {
        None => runtime.item_slots.len().min(ITEM_SLOTS),
        Some(direction) => runtime
            .item_slots
            .iter()
            .take(ITEM_SLOTS)
            .filter(|slot| {
                slot.can_insert_from(Some(direction)) || slot.can_extract_to(Some(direction))
            })
            .count(),
    }
}

/// Capacidade do wrapper vanilla: `min(64, max stack do resource)`.
fn item_capacity(host: &dyn Host, resource: &ItemResource) -> u32 {
    infinity_nexus_core::utils::effective_max_stack_size(host, resource.as_stack()).min(64)
}

/// `MultiblockSlotController.slotLockAllows(slot, stack)` (9.22): sem trava
/// para o `SlotPlacement` do slot real libera; com trava, exige que case.
fn item_lock_allows(
    runtime: &crate::state::Runtime,
    real_slot: usize,
    stack: &ItemStack,
) -> bool {
    match i32::try_from(real_slot) {
        Ok(slot_index) => crate::state::slot_lock_allows(runtime, slot_index, stack),
        Err(_) => true,
    }
}

/// `MultiblockItemHandler.canPlaceItem(real_slot, resource.toStack(1))`.
fn item_can_place(
    runtime: &crate::state::Runtime,
    host: &dyn Host,
    real_slot: usize,
    resource: &ItemResource,
    current: Option<&ItemStack>,
) -> bool {
    let Some(slot) = runtime.item_slots.get(real_slot) else {
        return false;
    };
    let stack = resource.as_stack();
    if !slot.accepts(host, stack) || !item_lock_allows(runtime, real_slot, stack) {
        return false;
    }
    let limit = (slot.limit.max(0) as u32)
        .min(infinity_nexus_core::utils::effective_max_stack_size(host, stack));
    if limit == 0 {
        return false;
    }
    match current {
        None => true,
        Some(current) => {
            !current.is_stackable_with(stack)
                || u64::from(current.count()) + 1 <= u64::from(limit)
        }
    }
}

/// `MultiblockItemHandler.canPlaceItemThroughFace(real_slot, resource.toStack(1), direcao)`:
/// nao checa contagem/limite (so indice, face de insercao, filtro e trava).
fn item_can_place_through_face(
    runtime: &crate::state::Runtime,
    host: &dyn Host,
    real_slot: usize,
    resource: &ItemResource,
    direction: Direction,
) -> bool {
    let Some(slot) = runtime.item_slots.get(real_slot) else {
        return false;
    };
    let stack = resource.as_stack();
    slot.can_insert_from(Some(direction))
        && slot.accepts(host, stack)
        && item_lock_allows(runtime, real_slot, stack)
}

/// `MultiblockItemHandler.canTakeItemThroughFace(real_slot, ..., direcao)`:
/// `stack` e' ignorado no Java.
fn item_can_take_through_face(
    runtime: &crate::state::Runtime,
    real_slot: usize,
    direction: Direction,
) -> bool {
    runtime
        .item_slots
        .get(real_slot)
        .is_some_and(|slot| slot.can_extract_to(Some(direction)))
}

/// `MultiblockItemHandler.setItem(real_slot, stack)` (chamado pelo
/// `setStack` do wrapper): `accepts`, `lockAllows` e
/// `count <= min(slot.limit, max stack efetivo)`. Antes do `configure` o
/// `RestrictedItemStackHandler.setItem` base aceita qualquer pilha.
fn item_set_allowed(
    runtime: &crate::state::Runtime,
    host: &dyn Host,
    real_slot: usize,
    stack: &ItemStack,
) -> bool {
    if !runtime.slots_configured {
        return true;
    }
    let Some(slot) = runtime.item_slots.get(real_slot) else {
        return false;
    };
    if !slot.accepts(host, stack) || !item_lock_allows(runtime, real_slot, stack) {
        return false;
    }
    let limit = (slot.limit as i64)
        .min(i64::from(infinity_nexus_core::utils::effective_max_stack_size(
            host, stack,
        )));
    i64::from(stack.count()) <= limit
}

/// Adaptador de `ResourceHandler<ItemResource>` para o inventario do
/// controlador: `MultiblockItemHandler` logico depois do `configure` (9.21) ou
/// o `RestrictedItemStackHandler(54)` base antes dele (`BlockEntityRef` em
/// `(dimension, controller_pos)`). Sem lado (`VanillaContainerWrapper`) os
/// indices sao os slots reais; com lado (`WorldlyContainerWrapper`) sao as
/// posicoes em `getSlotsForFace(lado)`.
#[derive(Clone, Debug)]
pub struct RuntimeItemHandler {
    dimension: String,
    controller_pos: Pos,
    side: Option<Direction>,
}

impl RuntimeItemHandler {
    pub fn new(dimension: &str, controller_pos: Pos) -> Self {
        Self::with_side(dimension, controller_pos, None)
    }

    pub fn with_side(dimension: &str, controller_pos: Pos, side: Option<Direction>) -> Self {
        Self {
            dimension: dimension.to_string(),
            controller_pos,
            side,
        }
    }

    pub fn dimension(&self) -> &str {
        &self.dimension
    }

    pub fn controller_pos(&self) -> Pos {
        self.controller_pos
    }

    pub fn side(&self) -> Option<Direction> {
        self.side
    }

    fn entity(&self, host: &mut dyn ServerHost) -> Option<BlockEntityRef> {
        let level = host.level(&self.dimension)?;
        host.block_entity(level, self.controller_pos)
    }

    fn read_slot(
        &self,
        host: &mut dyn ServerHost,
        entity: BlockEntityRef,
        index: usize,
    ) -> Option<ItemStack> {
        let slot = u32::try_from(index).ok()?;
        let host_ref: &dyn Host = &*host;
        entity.item_slot(host_ref, slot).ok().flatten()
    }

    fn write_slot(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        entity: BlockEntityRef,
        index: usize,
        stack: Option<ItemStack>,
    ) -> bool {
        let Ok(slot) = u32::try_from(index) else {
            return false;
        };
        if !matches!(entity.set_item_slot(host, tx, slot, stack), Ok(true)) {
            return false;
        }
        // `onContentsChanged` -> `onChangeCallback` (`setChanged` do BE).
        let _ = entity.set_changed(host);
        true
    }
}

impl ResourceHandler<ItemResource> for RuntimeItemHandler {
    fn set_max_stack_size(
        &self,
        _host: &mut dyn ServerHost,
        _tx: &Transaction,
        _limit: u32,
    ) -> bool {
        // `RestrictedItemStackHandler.getMaxStackSize()` e' fixo em 64 no Java,
        // sem setter; o handler do multiblock nao suporta reconfigurar limite.
        false
    }

    fn backing(&self, host: &mut dyn ServerHost, index: usize) -> Option<StorageSlot> {
        let runtime = state::load(&self.dimension, self.controller_pos);
        let real_slot = item_handler_slot(&runtime, self.side, index)?;
        self.entity(host)?;
        let level = host.level(&self.dimension)?;
        Some(StorageSlot::new(level, self.controller_pos, real_slot))
    }

    fn size(&self, _host: &mut dyn ServerHost) -> usize {
        let runtime = state::load(&self.dimension, self.controller_pos);
        item_handler_size(&runtime, self.side)
    }

    fn resource(&self, host: &mut dyn ServerHost, index: usize) -> Option<ItemResource> {
        let runtime = state::load(&self.dimension, self.controller_pos);
        let real_slot = item_handler_slot(&runtime, self.side, index)?;
        let entity = self.entity(host)?;
        self.read_slot(host, entity, real_slot)
            .map(|stack| ItemResource::of(&stack))
    }

    fn amount(&self, host: &mut dyn ServerHost, index: usize) -> u32 {
        let runtime = state::load(&self.dimension, self.controller_pos);
        let Some(real_slot) = item_handler_slot(&runtime, self.side, index) else {
            return 0;
        };
        let Some(entity) = self.entity(host) else {
            return 0;
        };
        self.read_slot(host, entity, real_slot)
            .map_or(0, |stack| stack.count())
    }

    fn capacity(
        &self,
        host: &mut dyn ServerHost,
        index: usize,
        resource: &ItemResource,
    ) -> u32 {
        let runtime = state::load(&self.dimension, self.controller_pos);
        let Some(real_slot) = item_handler_slot(&runtime, self.side, index) else {
            return 0;
        };
        let Some(entity) = self.entity(host) else {
            return 0;
        };
        if runtime.slots_configured {
            let current = self.read_slot(host, entity, real_slot);
            let host_ref: &dyn Host = &*host;
            if !item_can_place(&runtime, host_ref, real_slot, resource, current.as_ref()) {
                return 0;
            }
        }
        let host_ref: &dyn Host = &*host;
        item_capacity(host_ref, resource)
    }

    fn is_valid(
        &self,
        host: &mut dyn ServerHost,
        index: usize,
        resource: &ItemResource,
    ) -> bool {
        let runtime = state::load(&self.dimension, self.controller_pos);
        let Some(real_slot) = item_handler_slot(&runtime, self.side, index) else {
            return false;
        };
        if !runtime.slots_configured {
            return true;
        }
        let Some(entity) = self.entity(host) else {
            return false;
        };
        let current = self.read_slot(host, entity, real_slot);
        let host_ref: &dyn Host = &*host;
        item_can_place(&runtime, host_ref, real_slot, resource, current.as_ref())
    }

    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &ItemResource,
        amount: u32,
    ) -> u32 {
        if amount == 0 {
            return 0;
        }
        let runtime = state::load(&self.dimension, self.controller_pos);
        let Some(real_slot) = item_handler_slot(&runtime, self.side, index) else {
            return 0;
        };
        let Some(entity) = self.entity(host) else {
            return 0;
        };
        let current = self.read_slot(host, entity, real_slot);
        let (valid, capacity) = {
            let host_ref: &dyn Host = &*host;
            let valid = if !runtime.slots_configured {
                true
            } else {
                // `WorldlyContainerWrapper.insert` checa a face primeiro e o
                // `ItemStackResourceHandler.insert` checa `isValid` ->
                // `canPlaceItem` em ambos os lados (sem lado nao ha face).
                let place = item_can_place(
                    &runtime,
                    host_ref,
                    real_slot,
                    resource,
                    current.as_ref(),
                );
                match self.side {
                    None => place,
                    Some(direction) => {
                        place
                            && item_can_place_through_face(
                                &runtime,
                                host_ref,
                                real_slot,
                                resource,
                                direction,
                            )
                    }
                }
            };
            let capacity = item_capacity(host_ref, resource);
            (valid, capacity)
        };
        if !valid || capacity == 0 {
            return 0;
        }
        // `ItemStackResourceHandler.insert`: `insertedAmount =
        // min(amount, getCapacity(resource) - currentCount)` com a capacidade
        // do wrapper (`min(64, max stack)`), sem `ItemSlot.limit`.
        let (change, inserted) = apply_item_insert(current.clone(), resource, amount, capacity);
        if inserted == 0 {
            return 0;
        }
        match current {
            Some(_) => {
                // Slot nao vazio (mesmo recurso): `currentStack.grow(inserted)`
                // muta a pilha do slot in place. O `setItem` final pode
                // rejeitar acima do limite do slot, mas a pilha ja cresceu e o
                // slot fica com a contagem maior; o retorno continua `inserted`.
                let Some(Some(grown)) = change else {
                    return 0;
                };
                if !self.write_slot(host, tx, entity, real_slot, Some(grown)) {
                    return 0;
                }
            }
            None => {
                // Slot vazio: `resource.toStack(inserted)` so entra no slot se
                // `MultiblockItemHandler.setItem` aceitar (filtro/trava/limite);
                // senao o slot fica vazio. O `setStack(EMPTY)` do snapshot
                // ainda dispara `onContentsChanged` -> `setChanged` e o
                // retorno continua `inserted` (insercao fantasma do Java).
                let Some(Some(candidate)) = change else {
                    return 0;
                };
                let allowed = {
                    let host_ref: &dyn Host = &*host;
                    item_set_allowed(&runtime, host_ref, real_slot, &candidate)
                };
                let written = if allowed {
                    Some(candidate)
                } else {
                    None
                };
                if !self.write_slot(host, tx, entity, real_slot, written) {
                    return 0;
                }
            }
        }
        inserted
    }

    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &Transaction,
        index: usize,
        resource: &ItemResource,
        amount: u32,
    ) -> u32 {
        if amount == 0 {
            return 0;
        }
        let runtime = state::load(&self.dimension, self.controller_pos);
        let Some(real_slot) = item_handler_slot(&runtime, self.side, index) else {
            return 0;
        };
        if runtime.slots_configured {
            if let Some(direction) = self.side {
                if !item_can_take_through_face(&runtime, real_slot, direction) {
                    return 0;
                }
            }
        }
        let Some(entity) = self.entity(host) else {
            return 0;
        };
        let current = self.read_slot(host, entity, real_slot);
        let (change, taken) = apply_item_extract(current, resource, amount);
        if taken == 0 {
            return 0;
        }
        // `ItemStackResourceHandler.extract`: `shrink(taken)` muta a pilha do
        // slot in place e devolve `taken` mesmo se o `setItem` final rejeitar
        // (o slot fica encolhido e o journal de root commit notifica).
        let Some(new_stack) = change else {
            return 0;
        };
        if !self.write_slot(host, tx, entity, real_slot, new_stack) {
            return 0;
        }
        taken
    }
}

// ---------------------------------------------------------------------------
// Gate (`allowsCapability`)
// ---------------------------------------------------------------------------

/// `controller.allowsCapability(controllerPos, port_type)` no controlador:
/// le o NBT do BE do controlador em `(dimension, controller)` e consulta o
/// `CapabilityState` do runtime.
pub(crate) fn controller_gate_allows(
    host: &dyn Host,
    level: LevelRef,
    controller_pos: Pos,
    dimension: &str,
    port_type: CapabilityType,
) -> bool {
    let Some(data) = controller::data_at(host, level, controller_pos) else {
        return false;
    };
    let definition = state::definition(&data);
    let formed = state::formed(&data);
    let runtime = state::load(dimension, controller_pos);
    runtime
        .capabilities
        .allows(definition.as_deref(), formed, controller_pos, controller_pos, port_type)
}

/// Mesmo gate de [`controller_gate_allows`], mas usando apenas `LevelHost`
/// (disponivel no closure de descoberta/presenca dos providers `_offer`):
/// le o NBT do BE em `pos` por `block_entity_data_at`, resolve a definicao e
/// `Formed`; desformado permite so o proprio controlador quando a definicao
/// nao declara portas daquele tipo (`allowsCapability` do Java); formado
/// consulta o estado de capabilities dos runtimes carregados na posicao
/// (`state::capability_state`).
///
/// Limitacao: `LevelHost` nao informa a dimensao. Se a mesma coordenada tiver
/// runtime em mais de uma dimensao, a presenca considera qualquer uma delas
/// (o builder da aquisicao reconfere a dimensao real). Sem runtime carregado
/// na posicao o estado e' vazio, entao formado nega (como o Java com portas
/// vazias).
pub(crate) fn controller_gate_allows_level(
    level: &dyn LevelHost,
    pos: Pos,
    port_type: CapabilityType,
) -> bool {
    let Some(data) = level.block_entity_data_at(pos) else {
        return false;
    };
    let Some(definition) = state::definition(&data) else {
        return false;
    };
    if !state::formed(&data) {
        return !definition.capability_ports.is_defined(port_type.key());
    }
    state::dimensions_at(pos).into_iter().any(|dimension| {
        state::capability_state(&dimension, pos).is_some_and(|capabilities| {
            capabilities.allows(Some(&definition), true, pos, pos, port_type)
        })
    })
}

/// `getFormedController(level, pos)` + `allowsCapability(pos, port_type)` para
/// uma posicao de membro: exige o BE do controlador formado, com `member` na
/// lista `Members`, definicao resolvida e a porta permitida pelo runtime.
pub(crate) fn member_gate_allows(
    host: &dyn Host,
    level: LevelRef,
    controller_pos: Pos,
    member: Pos,
    dimension: &str,
    port_type: CapabilityType,
) -> bool {
    let Some(data) = controller::data_at(host, level, controller_pos) else {
        return false;
    };
    if !state::formed(&data) || !state::members(&data).contains(&member) {
        return false;
    }
    let Some(definition) = state::definition(&data) else {
        return false;
    };
    state::capability_state(dimension, controller_pos).is_some_and(|capabilities| {
        capabilities.allows(Some(&definition), true, controller_pos, member, port_type)
    })
}

/// Candidatos `(dimensao, controlador)` de `member` que satisfazem o gate de
/// membro para `port_type`, usando apenas `LevelHost` (dados do BE via
/// `block_entity_data_at`) e o runtime global. Usado na presenca dos
/// providers de membro.
pub(crate) fn member_port_candidates(
    level: &dyn LevelHost,
    member: Pos,
    port_type: CapabilityType,
) -> Vec<(String, Pos)> {
    let mut candidates = Vec::new();
    for (dimension, controller_pos) in saved_data::controllers_for_member_everywhere(member) {
        let Some(data) = level.block_entity_data_at(controller_pos) else {
            continue;
        };
        if !state::formed(&data) || !state::members(&data).contains(&member) {
            continue;
        }
        let Some(definition) = state::definition(&data) else {
            continue;
        };
        let allowed = state::capability_state(&dimension, controller_pos).is_some_and(|capabilities| {
            capabilities.allows(Some(&definition), true, controller_pos, member, port_type)
        });
        if !allowed {
            continue;
        }
        candidates.push((dimension, controller_pos));
    }
    candidates
}

/// Builder do handler do controlador para `port_type`: le o gate no BE em
/// `at.pos` (sempre com `allowsCapability`), devolve o adaptador quando
/// permitido ou o handler vazio quando negado.
fn controller_handler_enabled(
    host: &mut dyn ServerHost,
    at: BlockSide,
    port_type: CapabilityType,
) -> Option<String> {
    let dimension = at.level.dimension_id().to_string();
    if controller_gate_allows(&*host, at.level, at.pos, &dimension, port_type) {
        Some(dimension)
    } else {
        None
    }
}

/// Builder do handler de membro: resolve a dimensao real de `at.level`,
/// confere o gate de membro e devolve `(dimensao, controlador)` quando
/// permitido.
fn member_handler_context(
    host: &mut dyn ServerHost,
    at: BlockSide,
    port_type: CapabilityType,
) -> Option<(String, Pos)> {
    if !saved_data::is_loaded() {
        return None;
    }
    let dimension = at.level.dimension_id().to_string();
    let controller_pos = saved_data::get_controller_dim(&dimension, at.pos)?;
    if member_gate_allows(&*host, at.level, controller_pos, at.pos, &dimension, port_type) {
        Some((dimension, controller_pos))
    } else {
        None
    }
}

fn controller_item_handler(host: &mut dyn ServerHost, at: BlockSide) -> Box<dyn ResourceHandler<ItemResource>> {
    match controller_handler_enabled(host, at, CapabilityType::Item) {
        Some(dimension) => Box::new(RuntimeItemHandler::with_side(&dimension, at.pos, at.side)),
        None => Box::new(EmptyItemHandler),
    }
}

fn controller_energy_handler(host: &mut dyn ServerHost, at: BlockSide) -> Box<dyn EnergyHandler> {
    match controller_handler_enabled(host, at, CapabilityType::Energy) {
        Some(dimension) => Box::new(RuntimeEnergyHandler::new(&dimension, at.pos)),
        None => Box::new(EmptyEnergyHandler),
    }
}

fn controller_fluid_handler(host: &mut dyn ServerHost, at: BlockSide) -> Box<dyn ResourceHandler<FluidResource>> {
    match controller_handler_enabled(host, at, CapabilityType::Fluid) {
        Some(dimension) => Box::new(RuntimeFluidHandler::new(
            &dimension,
            at.pos,
            at.pos,
            at.side,
        )),
        None => Box::new(EmptyFluidHandler),
    }
}

fn member_item_handler(host: &mut dyn ServerHost, at: BlockSide) -> Box<dyn ResourceHandler<ItemResource>> {
    match member_handler_context(host, at, CapabilityType::Item) {
        Some((dimension, controller_pos)) => Box::new(RuntimeItemHandler::with_side(
            &dimension,
            controller_pos,
            at.side,
        )),
        None => Box::new(EmptyItemHandler),
    }
}

fn member_energy_handler(host: &mut dyn ServerHost, at: BlockSide) -> Box<dyn EnergyHandler> {
    match member_handler_context(host, at, CapabilityType::Energy) {
        Some((dimension, controller_pos)) => {
            Box::new(RuntimeEnergyHandler::new(&dimension, controller_pos))
        }
        None => Box::new(EmptyEnergyHandler),
    }
}

fn member_fluid_handler(host: &mut dyn ServerHost, at: BlockSide) -> Box<dyn ResourceHandler<FluidResource>> {
    match member_handler_context(host, at, CapabilityType::Fluid) {
        Some((dimension, controller_pos)) => Box::new(RuntimeFluidHandler::new(
            &dimension,
            controller_pos,
            at.pos,
            at.side,
        )),
        None => Box::new(EmptyFluidHandler),
    }
}

// ---------------------------------------------------------------------------
// Registro dos providers
// ---------------------------------------------------------------------------

/// `InfinityNexusMultiblock.registerCapabilities`: registra os providers
/// `before_game` do BE/bloco controlador e dos blocos-membro vanilla
/// empacotados, para ITEM/ENERGY/FLUID.
pub fn register(r: &mut dyn Registrar, controller: &BlockKey, kind: &BlockEntityTypeKey) {
    use mod_api::{ENERGY, FLUIDS, ITEMS};

    // 1. Block entity do controlador.
    //    - ITEMS: sempre oferece (vazio quando o gate nega) para vencer o
    //      provider default do jogo criado por `r.block_container` (P3-1:
    //      `CapabilityOffer::offer` nao tem como vetar o default respondendo
    //      "sem handler"; ver doc do modulo).
    //    - ENERGY/FLUID: so oferece quando o gate via `LevelHost` permite;
    //      negado nao ha oferta e a aquisicao devolve `None` como o Java.
    r.block_entity_capability_offer_before_game::<dyn ResourceHandler<ItemResource>>(
        &ITEMS,
        kind,
        |_level, _pos, _side, offer| {
            offer.offer(|host, at| controller_item_handler(host, at));
        },
    );
    r.block_entity_capability_offer_before_game::<dyn EnergyHandler>(
        &ENERGY,
        kind,
        |level, pos, _side, offer| {
            if controller_gate_allows_level(level, pos, CapabilityType::Energy) {
                offer.offer(|host, at| controller_energy_handler(host, at));
            }
        },
    );
    r.block_entity_capability_offer_before_game::<dyn ResourceHandler<FluidResource>>(
        &FLUIDS,
        kind,
        |level, pos, _side, offer| {
            if controller_gate_allows_level(level, pos, CapabilityType::Fluid) {
                offer.offer(|host, at| controller_fluid_handler(host, at));
            }
        },
    );

    // 2. Bloco controlador (mesmo gate do BE; ITEMS sempre oferece vazio
    //    quando negado para nao cair no provider default do jogo).
    r.block_capability_offer_before_game::<dyn ResourceHandler<ItemResource>>(
        &ITEMS,
        controller,
        |_level, _pos, _side, _state, _entity, offer| {
            offer.offer(|host, at| controller_item_handler(host, at));
        },
    );
    r.block_capability_offer_before_game::<dyn EnergyHandler>(
        &ENERGY,
        controller,
        |level, pos, _side, _state, _entity, offer| {
            if controller_gate_allows_level(level, pos, CapabilityType::Energy) {
                offer.offer(|host, at| controller_energy_handler(host, at));
            }
        },
    );
    r.block_capability_offer_before_game::<dyn ResourceHandler<FluidResource>>(
        &FLUIDS,
        controller,
        |level, pos, _side, _state, _entity, offer| {
            if controller_gate_allows_level(level, pos, CapabilityType::Fluid) {
                offer.offer(|host, at| controller_fluid_handler(host, at));
            }
        },
    );

    // 3. Blocos-membro vanilla empacotados: oferece somente quando a posicao
    //    e' membro formado e porta daquele tipo (senao deixa o default do
    //    jogo responder, como o `return null` do Java).
    for id in BUNDLED_MEMBER_BLOCKS {
        let block = r.block_key(id);
        r.block_capability_offer_before_game::<dyn ResourceHandler<ItemResource>>(
            &ITEMS,
            &block,
            |level, pos, _side, _state, _entity, offer| {
                if !saved_data::is_loaded()
                    || member_port_candidates(level, pos, CapabilityType::Item).is_empty()
                {
                    return;
                }
                offer.offer(|host, at| member_item_handler(host, at));
            },
        );
        r.block_capability_offer_before_game::<dyn EnergyHandler>(
            &ENERGY,
            &block,
            |level, pos, _side, _state, _entity, offer| {
                if !saved_data::is_loaded()
                    || member_port_candidates(level, pos, CapabilityType::Energy).is_empty()
                {
                    return;
                }
                offer.offer(|host, at| member_energy_handler(host, at));
            },
        );
        r.block_capability_offer_before_game::<dyn ResourceHandler<FluidResource>>(
            &FLUIDS,
            &block,
            |level, pos, _side, _state, _entity, offer| {
                if !saved_data::is_loaded()
                    || member_port_candidates(level, pos, CapabilityType::Fluid).is_empty()
                {
                    return;
                }
                offer.offer(|host, at| member_fluid_handler(host, at));
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;

    use mod_api::prelude::{BlockStatesHost, ItemsHost};
    use mod_api::testing::FakeHost;
    use mod_api::{Compound, FluidStack, HostTransaction, Identifier, LevelHost};

    use crate::definitions::registry;
    use crate::definitions::types::{
        CapabilityPorts, EnergyCapability, FaceSet, FluidFilter, FluidTank, ItemFilter, ItemSlot,
        ItemSlotRole, MultiblockDefinition, MultiblockModel, MultiblockPattern, MultiblockShape,
        MultiblockSounds, MultiblockTextures, MultiblockType,
    };
    use crate::state::{Runtime, REGISTRY_TEST_LOCK};

    const TEST_FLUIDS: &[&str] = &["minecraft:water", "minecraft:lava"];
    const TEST_ITEMS: &[&str] = &["minecraft:diamond", "minecraft:stick"];

    fn test_host() -> FakeHost {
        let mut host = FakeHost::new();
        host.registries
            .resolve_fluids(TEST_FLUIDS.iter().copied())
            .expect("resolve fake fluids");
        host.registries
            .resolve_items(
                TEST_ITEMS
                    .iter()
                    .map(|id| Identifier::parse(id).expect("valid item id")),
            )
            .expect("resolve fake items");
        host
    }

    fn item_stack(host: &FakeHost, id: &str, count: u32) -> ItemStack {
        let key = host
            .item_key(&Identifier::parse(id).expect("valid item id"))
            .expect("resolved fake item");
        ItemStack::new(key, count).expect("nonzero item stack")
    }

    fn item_resource(host: &FakeHost, id: &str, count: u32) -> ItemResource {
        ItemResource::of(&item_stack(host, id, count))
    }

    fn fluid_resource(host: &FakeHost, id: &str, amount: u32) -> FluidResource {
        let key = host.fluid_key(id).expect("resolved fake fluid");
        FluidResource::of(&FluidStack::new(key, amount))
    }

    /// Host de teste que estende o `FakeHost` com o backend de slots do BE
    /// (o `FakeHost` so implementa `block_entity_kind`/`block_entity_data`) e
    /// conta chamadas explicitas de `set_changed`. O journal do `FakeHost`
    /// continua sendo o dono do snapshot/restore de `inner.level`.
    struct ItemRollbackHost {
        inner: FakeHost,
        pos: Pos,
        set_changed_calls: usize,
        item_writes: usize,
    }

    impl ItemRollbackHost {
        fn new(mut inner: FakeHost, pos: Pos) -> Self {
            inner.level.block_entity(pos).with_items(ITEM_SLOTS);
            Self {
                inner,
                pos,
                set_changed_calls: 0,
                item_writes: 0,
            }
        }

        fn slot(&self, slot: usize) -> Option<ItemStack> {
            self.inner
                .level
                .block_entity_at(self.pos)
                .and_then(|entity| entity.items.as_ref())
                .and_then(|items| items.slots.get(slot).cloned().flatten())
        }
    }

    impl mod_api::Host for ItemRollbackHost {
        fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
            use mod_api::__private::game::BackendRefOf;
            Some(mod_api::BackendRef::of(self))
        }
    }

    mod_api::impl_host_areas!(
        ItemRollbackHost,
        except(block_entities, config, entities, items, mod_state)
    );

    impl mod_api::prelude::ConfigHost for ItemRollbackHost {
        fn dimension(&self) -> &'static str {
            "minecraft:overworld"
        }
    }

    impl mod_api::prelude::BlockEntitiesHost for ItemRollbackHost {
        fn block_entity(
            &self,
            level: LevelRef,
            pos: [i32; 3],
        ) -> Option<BlockEntityRef> {
            mod_api::prelude::BlockEntitiesHost::block_entity(&self.inner, level, pos)
        }
    }

    impl mod_api::prelude::EntitiesHost for ItemRollbackHost {
        fn level(&self, dimension: &str) -> Option<LevelRef> {
            mod_api::prelude::EntitiesHost::level(&self.inner, dimension)
        }
    }

    impl mod_api::prelude::ItemsHost for ItemRollbackHost {
        fn max_stack_size(&self, item: mod_api::ItemKey) -> Option<u32> {
            mod_api::prelude::ItemsHost::max_stack_size(&self.inner, item)
        }
        fn max_damage(&self, item: mod_api::ItemKey) -> Option<u32> {
            mod_api::prelude::ItemsHost::max_damage(&self.inner, item)
        }
        fn item_key(&self, id: &Identifier) -> Option<mod_api::ItemKey> {
            mod_api::prelude::ItemsHost::item_key(&self.inner, id)
        }
        fn item_default_component(
            &self,
            item: mod_api::ItemKey,
            component: &str,
        ) -> Option<mod_api::Tag> {
            mod_api::prelude::ItemsHost::item_default_component(&self.inner, item, component)
        }
    }

    impl mod_api::prelude::ModStateHost for ItemRollbackHost {
        fn attachments(&mut self) -> &mut dyn mod_api::AttachmentStore {
            mod_api::prelude::ModStateHost::attachments(&mut self.inner)
        }
    }

    impl mod_api::ServerHost for ItemRollbackHost {
        fn backend_mut(&mut self) -> Option<mod_api::BackendMutRef<'_>> {
            use mod_api::__private::game::BackendMutRefOf;
            Some(mod_api::BackendMutRef::of(self))
        }
    }

    mod_api::impl_server_host_areas!(ItemRollbackHost, except(mod_state));

    impl mod_api::prelude::ModStateServerHost for ItemRollbackHost {
        fn transaction_open(&mut self) -> mod_api::TransactionSeal {
            mod_api::prelude::ModStateServerHost::transaction_open(&mut self.inner)
        }
        fn transaction_close(&mut self, seal: &mod_api::TransactionSeal, commit: bool) {
            mod_api::prelude::ModStateServerHost::transaction_close(
                &mut self.inner,
                seal,
                commit,
            )
        }
        fn transaction_lifecycle(&self) -> mod_api::TransactionLifecycle {
            mod_api::prelude::ModStateServerHost::transaction_lifecycle(&self.inner)
        }
        fn transaction_current(&self) -> Option<Transaction> {
            mod_api::prelude::ModStateServerHost::transaction_current(&self.inner)
        }
        fn transaction_depth(&self, tx: &Transaction) -> Option<u32> {
            mod_api::prelude::ModStateServerHost::transaction_depth(&self.inner, tx)
        }
    }

    impl mod_api::Backend for ItemRollbackHost {}
    mod_api::impl_backend_areas!(ItemRollbackHost, except(block_entities));

    impl mod_api::prelude::BlockEntitiesBackend for ItemRollbackHost {
        fn block_entity_kind(
            &self,
            entity: BlockEntityRef,
        ) -> Option<BlockEntityTypeKey> {
            mod_api::prelude::BlockEntitiesBackend::block_entity_kind(&self.inner, entity)
        }
        fn block_entity_data(&self, entity: BlockEntityRef) -> Option<Compound> {
            mod_api::prelude::BlockEntitiesBackend::block_entity_data(&self.inner, entity)
        }
        fn block_entity_item_slot(
            &self,
            _entity: BlockEntityRef,
            slot: u32,
        ) -> Result<Option<ItemStack>, mod_api::BlockEntityItemError> {
            let Some(entity) = self.inner.level.block_entity_at(self.pos) else {
                return Err(mod_api::BlockEntityItemError::Stale);
            };
            let Some(items) = entity.items.as_ref() else {
                return Err(mod_api::BlockEntityItemError::Unavailable);
            };
            Ok(items.slots.get(slot as usize).cloned().flatten())
        }
    }

    impl mod_api::BackendMut for ItemRollbackHost {}
    mod_api::impl_backend_mut_areas!(ItemRollbackHost, except(block_entities));

    impl mod_api::prelude::BlockEntitiesBackendMut for ItemRollbackHost {
        fn block_entity_set_changed(
            &mut self,
            _entity: BlockEntityRef,
        ) -> Result<bool, mod_api::BlockEntityError> {
            self.set_changed_calls += 1;
            Ok(true)
        }
        fn block_entity_set_item_slot(
            &mut self,
            _entity: BlockEntityRef,
            tx: &Transaction,
            slot: u32,
            stack: Option<ItemStack>,
        ) -> Result<bool, mod_api::BlockEntityItemError> {
            if !self.inner.journal.holds(tx) {
                return Err(mod_api::BlockEntityItemError::Unavailable);
            }
            let Some(length) = self
                .inner
                .level
                .block_entity_at(self.pos)
                .and_then(|entity| entity.items.as_ref())
                .map(|items| items.slots.len())
            else {
                return Err(mod_api::BlockEntityItemError::Stale);
            };
            if slot as usize >= length {
                return Err(mod_api::BlockEntityItemError::Unavailable);
            }
            let Some(items) = self.inner.level.block_entity(self.pos).items.as_mut() else {
                return Err(mod_api::BlockEntityItemError::Unavailable);
            };
            items.slots[slot as usize] = stack;
            self.item_writes += 1;
            Ok(true)
        }
    }

    fn base_definition(id: &str) -> MultiblockDefinition {
        MultiblockDefinition {
            id: id.to_string(),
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
            world_items: Vec::new(),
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
            resource_configs: BTreeMap::new(),
            resource_tanks: BTreeMap::new(),
            recipe: None,
        }
    }

    fn energy_definition(
        capacity: i32,
        max_receive: i32,
        max_extract: i32,
    ) -> MultiblockDefinition {
        let mut definition = base_definition("infinity_nexus_multiblock:cap_energy");
        definition.energy = Some(EnergyCapability {
            id: "energy".to_string(),
            capacity,
            max_receive,
            max_extract,
        });
        definition
    }

    fn fluid_tank(id: &str, capacity: i32) -> FluidTank {
        FluidTank {
            id: id.to_string(),
            capacity,
            max_receive: capacity,
            max_extract: capacity,
            filter: None,
            port: None,
        }
    }

    fn fluid_definition(tanks: Vec<FluidTank>) -> MultiblockDefinition {
        let mut definition = base_definition("infinity_nexus_multiblock:cap_fluid");
        definition.fluid_tanks = tanks;
        definition
    }

    // -----------------------------------------------------------------------
    // Handlers vazios
    // -----------------------------------------------------------------------

    #[test]
    fn empty_handlers_deny_every_operation() {
        let mut host = test_host();
        let item = item_resource(&host, "minecraft:diamond", 1);
        let fluid = fluid_resource(&host, "minecraft:water", 1);
        let item_handler = EmptyItemHandler;
        let fluid_handler = EmptyFluidHandler;
        let energy_handler = EmptyEnergyHandler;
        let result: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(ResourceHandler::<ItemResource>::size(&item_handler, host), 0);
            assert_eq!(
                ResourceHandler::<ItemResource>::resource(&item_handler, host, 0),
                None
            );
            assert_eq!(ResourceHandler::<ItemResource>::amount(&item_handler, host, 0), 0);
            assert_eq!(
                ResourceHandler::<ItemResource>::capacity(&item_handler, host, 0, &item),
                0
            );
            assert!(!ResourceHandler::<ItemResource>::is_valid(
                &item_handler,
                host,
                0,
                &item
            ));
            assert_eq!(
                ResourceHandler::<ItemResource>::insert(&item_handler, host, tx, 0, &item, 10),
                0
            );
            assert_eq!(
                ResourceHandler::<ItemResource>::extract(&item_handler, host, tx, 0, &item, 10),
                0
            );

            assert_eq!(
                ResourceHandler::<FluidResource>::size(&fluid_handler, host),
                0
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::resource(&fluid_handler, host, 0),
                None
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&fluid_handler, host, 0),
                0
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::capacity(&fluid_handler, host, 0, &fluid),
                0
            );
            assert!(!ResourceHandler::<FluidResource>::is_valid(
                &fluid_handler,
                host,
                0,
                &fluid
            ));
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&fluid_handler, host, tx, 0, &fluid, 10),
                0
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&fluid_handler, host, tx, 0, &fluid, 10),
                0
            );

            assert_eq!(EnergyHandler::amount(&energy_handler, host), 0);
            assert_eq!(EnergyHandler::capacity(&energy_handler, host), 0);
            assert_eq!(EnergyHandler::insert(&energy_handler, host, tx, 10), 0);
            assert_eq!(EnergyHandler::extract(&energy_handler, host, tx, 10), 0);
            Ok(())
        });
        assert!(result.is_ok());
    }

    // -----------------------------------------------------------------------
    // Itens: helpers puros (RestrictedItemStackHandler)
    // -----------------------------------------------------------------------

    #[test]
    fn apply_item_insert_empty_slot_respects_amount_limit_and_resource() {
        let host = test_host();
        let diamond = item_resource(&host, "minecraft:diamond", 1);

        // Slot vazio: cria a pilha limitada por amount e pelo limite.
        let (change, moved) = apply_item_insert(None, &diamond, 10, 64);
        assert_eq!(moved, 10);
        let stack = change.expect("changed").expect("new stack");
        assert_eq!(stack.count(), 10);
        assert_eq!(stack.item(), diamond.item());

        let (_, moved) = apply_item_insert(None, &diamond, 100, 64);
        assert_eq!(moved, 64);

        // Limite menor (ex.: stack de 16 ou limite de slot): min(amount, limit).
        let (change, moved) = apply_item_insert(None, &diamond, 100, 16);
        assert_eq!(moved, 16);
        assert_eq!(change.expect("changed").expect("stack").count(), 16);

        // Quantidade 0 ou limite 0: nada muda.
        assert_eq!(apply_item_insert(None, &diamond, 0, 64), (None, 0));
        assert_eq!(apply_item_insert(None, &diamond, 5, 0), (None, 0));
        // O chamador passa o limite ja limitado a 64 (`capacity()`); com
        // limite 64 uma quantidade enorme move so 64.
        let (change, moved) = apply_item_insert(None, &diamond, u32::MAX, 64);
        assert_eq!(moved, 64);
        assert_eq!(change.expect("changed").expect("stack").count(), 64);
    }

    #[test]
    fn apply_item_insert_merges_same_item_and_rejects_mismatch() {
        let host = test_host();
        let diamond = item_resource(&host, "minecraft:diamond", 1);
        let stick = item_resource(&host, "minecraft:stick", 1);
        let current = Some(item_stack(&host, "minecraft:diamond", 50));

        // Mesmo item: completa ate o limite 64.
        let (change, moved) = apply_item_insert(current.clone(), &diamond, 20, 64);
        assert_eq!(moved, 14);
        assert_eq!(change.expect("changed").expect("stack").count(), 64);

        // Com room 0: nada muda.
        let full = Some(item_stack(&host, "minecraft:diamond", 64));
        assert_eq!(apply_item_insert(full.clone(), &diamond, 5, 64), (None, 0));

        // Item diferente: no-op.
        assert_eq!(apply_item_insert(current.clone(), &stick, 10, 64), (None, 0));
        // Amount 0: no-op mesmo com item igual.
        assert_eq!(apply_item_insert(current, &diamond, 0, 64), (None, 0));
    }

    #[test]
    fn apply_item_extract_partial_full_clear_and_mismatch() {
        let host = test_host();
        let diamond = item_resource(&host, "minecraft:diamond", 1);
        let stick = item_resource(&host, "minecraft:stick", 1);

        // Parcial: reduz a contagem.
        let current = Some(item_stack(&host, "minecraft:diamond", 10));
        let (change, taken) = apply_item_extract(current, &diamond, 4);
        assert_eq!(taken, 4);
        assert_eq!(change.expect("changed").expect("stack").count(), 6);

        // Pede mais do que ha: leva tudo.
        let current = Some(item_stack(&host, "minecraft:diamond", 10));
        let (change, taken) = apply_item_extract(current, &diamond, 99);
        assert_eq!(taken, 10);
        assert_eq!(change, Some(None));

        // Igual ao conteudo: esvazia o slot.
        let current = Some(item_stack(&host, "minecraft:diamond", 10));
        let (change, taken) = apply_item_extract(current, &diamond, 10);
        assert_eq!(taken, 10);
        assert_eq!(change, Some(None));

        // Slot vazio, item diferente, quantidade 0: no-op.
        assert_eq!(apply_item_extract(None, &diamond, 10), (None, 0));
        let current = Some(item_stack(&host, "minecraft:diamond", 10));
        assert_eq!(apply_item_extract(current.clone(), &stick, 10), (None, 0));
        assert_eq!(apply_item_extract(current, &diamond, 0), (None, 0));
    }

    // -----------------------------------------------------------------------
    // Energia
    // -----------------------------------------------------------------------

    #[test]
    fn runtime_energy_handler_reads_runtime_and_denies_without_storage() {
        let mut host = test_host();
        let dimension = "minecraft:overworld";
        let pos = [910, 64, -910];
        state::reset(dimension, pos);
        let handler = RuntimeEnergyHandler::new(dimension, pos);
        assert_eq!(handler.dimension(), dimension);
        assert_eq!(handler.controller_pos(), pos);

        // Sem runtime: tudo zero, sem mexer em nada.
        let result: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(EnergyHandler::amount(&handler, host), 0);
            assert_eq!(EnergyHandler::capacity(&handler, host), 0);
            assert_eq!(EnergyHandler::insert(&handler, host, tx, 100), 0);
            assert_eq!(EnergyHandler::extract(&handler, host, tx, 100), 0);
            Ok(())
        });
        assert!(result.is_ok());
        assert!(!state::load(dimension, pos).pending_changed);

        // Runtime configurado com energia (1000, recebe 200, extrai 50).
        let mut runtime = Runtime::default();
        runtime.storage.configure(
            Some(&host),
            &energy_definition(1000, 200, 50),
            true,
        );
        state::store(dimension, pos, runtime);

        let result: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(EnergyHandler::amount(&handler, host), 0);
            assert_eq!(EnergyHandler::capacity(&handler, host), 1000);

            // Insercao limitada por max_receive (200) e persiste os flags.
            assert_eq!(EnergyHandler::insert(&handler, host, tx, 250), 200);
            let loaded = state::load(dimension, pos);
            assert_eq!(
                loaded.storage.energy_storage().expect("energy").amount(),
                200
            );
            assert!(loaded.pending_changed);
            assert!(loaded.capability_sync_pending);
            assert_eq!(EnergyHandler::amount(&handler, host), 200);
            Ok(())
        });
        assert!(result.is_ok());

        // Limpa os flags: sem nova mudanca o store nao religa.
        let mut loaded = state::load(dimension, pos);
        loaded.pending_changed = false;
        loaded.capability_sync_pending = false;
        state::store(dimension, pos, loaded);

        let result: Result<(), ()> = host.transaction(|host, tx| {
            // Quantidade zero: no-op, nao persiste flags.
            assert_eq!(EnergyHandler::insert(&handler, host, tx, 0), 0);
            assert_eq!(EnergyHandler::extract(&handler, host, tx, 0), 0);
            let loaded = state::load(dimension, pos);
            assert!(!loaded.pending_changed);
            assert!(!loaded.capability_sync_pending);

            // Extracao limitada por max_extract (50).
            assert_eq!(EnergyHandler::extract(&handler, host, tx, 70), 50);
            let loaded = state::load(dimension, pos);
            assert_eq!(
                loaded.storage.energy_storage().expect("energy").amount(),
                150
            );
            assert!(loaded.pending_changed);
            assert!(loaded.capability_sync_pending);
            assert_eq!(EnergyHandler::amount(&handler, host), 150);
            assert_eq!(EnergyHandler::capacity(&handler, host), 1000);
            Ok(())
        });
        assert!(result.is_ok());
        state::reset(dimension, pos);
    }

    #[test]
    fn runtime_energy_handler_abort_keeps_mutation_and_immediate_flags() {
        let mut host = test_host();
        let dimension = "minecraft:overworld";
        let pos = [913, 64, -913];
        state::reset(dimension, pos);
        let mut runtime = Runtime::default();
        runtime
            .storage
            .configure(Some(&host), &energy_definition(1000, 200, 50), true);
        runtime.storage.take_capability_changed();
        runtime.pending_changed = false;
        runtime.capability_sync_pending = false;
        state::store(dimension, pos, runtime);
        let handler = RuntimeEnergyHandler::new(dimension, pos);

        let aborted: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(EnergyHandler::insert(&handler, host, tx, 100), 100);
            let loaded = state::load(dimension, pos);
            assert_eq!(
                loaded.storage.energy_storage().expect("energy").amount(),
                100
            );
            assert!(loaded.pending_changed);
            assert!(loaded.capability_sync_pending);
            Err(())
        });
        assert_eq!(aborted, Err(()));
        // P3-3 [API]: sem journal para o runtime, o abort externo nao desfaz
        // a energia nem os flags de notificacao imediata.
        let loaded = state::load(dimension, pos);
        assert_eq!(
            loaded.storage.energy_storage().expect("energy").amount(),
            100
        );
        assert!(loaded.pending_changed);
        assert!(loaded.capability_sync_pending);

        let committed: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(EnergyHandler::extract(&handler, host, tx, 40), 40);
            assert_eq!(EnergyHandler::amount(&handler, host), 60);
            Ok(())
        });
        assert_eq!(committed, Ok(()));
        assert_eq!(
            state::load(dimension, pos)
                .storage
                .energy_storage()
                .expect("energy")
                .amount(),
            60
        );

        let aborted_extract: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(EnergyHandler::extract(&handler, host, tx, 20), 20);
            assert_eq!(EnergyHandler::amount(&handler, host), 40);
            Err(())
        });
        assert_eq!(aborted_extract, Err(()));
        assert_eq!(EnergyHandler::amount(&handler, &mut host), 40);
        assert!(state::load(dimension, pos).pending_changed);
        state::reset(dimension, pos);
    }

    #[test]
    fn runtime_energy_handler_clamps_huge_amounts_to_i32() {
        let mut host = test_host();
        let dimension = "minecraft:the_nether";
        let pos = [911, 64, -911];
        state::reset(dimension, pos);
        let mut runtime = Runtime::default();
        runtime.storage.configure(
            Some(&host),
            &energy_definition(i32::MAX, i32::MAX, i32::MAX),
            true,
        );
        state::store(dimension, pos, runtime);
        let handler = RuntimeEnergyHandler::new(dimension, pos);

        let result: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(EnergyHandler::capacity(&handler, host), i32::MAX as u32);
            // `clamped_energy(u32::MAX)` = i32::MAX.
            assert_eq!(
                EnergyHandler::insert(&handler, host, tx, u32::MAX),
                i32::MAX as u32
            );
            assert_eq!(EnergyHandler::amount(&handler, host), i32::MAX as u32);
            assert_eq!(
                EnergyHandler::extract(&handler, host, tx, u32::MAX),
                i32::MAX as u32
            );
            assert_eq!(EnergyHandler::amount(&handler, host), 0);
            Ok(())
        });
        assert!(result.is_ok());
        state::reset(dimension, pos);
    }

    #[test]
    fn runtime_energy_handler_denies_when_structure_has_no_energy_storage() {
        let mut host = test_host();
        let dimension = "minecraft:overworld";
        let pos = [912, 64, -912];
        state::reset(dimension, pos);
        // Runtime existe (ex.: outros campos), mas sem `energy_storage`.
        let mut runtime = Runtime::default();
        runtime.pending_changed = false;
        state::store(dimension, pos, runtime);
        let handler = RuntimeEnergyHandler::new(dimension, pos);
        let result: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(EnergyHandler::amount(&handler, host), 0);
            assert_eq!(EnergyHandler::capacity(&handler, host), 0);
            assert_eq!(EnergyHandler::insert(&handler, host, tx, 50), 0);
            assert_eq!(EnergyHandler::extract(&handler, host, tx, 50), 0);
            Ok(())
        });
        assert!(result.is_ok());
        state::reset(dimension, pos);
    }

    // -----------------------------------------------------------------------
    // Fluidos
    // -----------------------------------------------------------------------

    fn restricted_fluid_definition() -> MultiblockDefinition {
        fluid_definition(vec![
            fluid_tank("fluid_0", 1000),
            fluid_tank("fluid_1", 1000),
            fluid_tank("fluid_2", 1000),
        ])
    }

    /// Runtime com o handler de fluidos preenchido (t0=agua 400, t1=lava 300,
    /// t2=agua 200) e flags de capability limpos.
    fn fluid_runtime(host: &dyn Host, definition: &MultiblockDefinition) -> Runtime {
        let mut runtime = Runtime::default();
        runtime.storage.configure(Some(host), definition, true);
        let water = fluid_resource_fake(host, "minecraft:water");
        let lava = fluid_resource_fake(host, "minecraft:lava");
        let handler = runtime.storage.fluid_handler().expect("fluid handler");
        handler.insert(host, 0, Some(&water), 400);
        handler.insert(host, 1, Some(&lava), 300);
        handler.insert(host, 2, Some(&water), 200);
        // Descarta o callback do setup (nao e' uma mudanca de capability).
        runtime.storage.take_capability_changed();
        runtime
    }

    fn fluid_resource_fake(host: &dyn Host, id: &str) -> FluidResource {
        let key = host.fluid_key(id).expect("resolved fake fluid");
        FluidResource::of(&FluidStack::new(key, 1))
    }

    #[test]
    fn runtime_fluid_handler_full_side_null_and_indexed_by_port() {
        let mut host = test_host();
        let dimension = "minecraft:overworld";
        let controller = [920, 64, -920];
        let port = [920, 64, -919];
        state::reset(dimension, controller);
        let definition = restricted_fluid_definition();
        let mut runtime = fluid_runtime(&host, &definition);
        runtime
            .capabilities
            .set_ports_for_test([], [], [port], [(port, vec![0, 1])]);
        assert_eq!(
            runtime.capabilities.fluid_port_tanks().get(&port),
            Some(&vec![0, 1])
        );
        let water = fluid_resource_fake(&host, "minecraft:water");
        let lava = fluid_resource_fake(&host, "minecraft:lava");
        state::store(dimension, controller, runtime);

        let full = RuntimeFluidHandler::new(dimension, controller, port, None);
        let indexed =
            RuntimeFluidHandler::new(dimension, controller, port, Some(Direction::North));
        assert_eq!(full.dimension(), dimension);
        assert_eq!(full.controller_pos(), controller);
        assert_eq!(full.port_pos(), port);
        assert_eq!(full.side(), None);
        assert_eq!(indexed.side(), Some(Direction::North));

        let result: Result<(), ()> = host.transaction(|host, tx| {
            // Lado nulo: handler inteiro (3 tanques).
            assert_eq!(ResourceHandler::<FluidResource>::size(&full, host), 3);
            assert_eq!(
                ResourceHandler::<FluidResource>::resource(&full, host, 0),
                Some(water.clone())
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::resource(&full, host, 1),
                Some(lava.clone())
            );
            assert_eq!(ResourceHandler::<FluidResource>::amount(&full, host, 0), 400);
            assert_eq!(ResourceHandler::<FluidResource>::amount(&full, host, 1), 300);
            assert_eq!(ResourceHandler::<FluidResource>::amount(&full, host, 2), 200);
            assert_eq!(
                ResourceHandler::<FluidResource>::capacity(&full, host, 1, &lava),
                1000
            );
            // Fora de faixa: vazio/0/false/0 sem panic.
            assert_eq!(ResourceHandler::<FluidResource>::resource(&full, host, 3), None);
            assert_eq!(ResourceHandler::<FluidResource>::amount(&full, host, 3), 0);
            assert_eq!(
                ResourceHandler::<FluidResource>::capacity(&full, host, 3, &water),
                0
            );
            assert!(!ResourceHandler::<FluidResource>::is_valid(
                &full, host, 3, &water
            ));
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&full, host, tx, 3, &water, 10),
                0
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&full, host, tx, 3, &water, 10),
                0
            );

            // Lado com porta indexada (tanks [0, 1]): tamanho 2.
            assert_eq!(ResourceHandler::<FluidResource>::size(&indexed, host), 2);
            assert_eq!(
                ResourceHandler::<FluidResource>::resource(&indexed, host, 0),
                Some(water.clone())
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::resource(&indexed, host, 1),
                Some(lava.clone())
            );
            assert_eq!(ResourceHandler::<FluidResource>::amount(&indexed, host, 0), 400);
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&indexed, host, 1),
                300
            );
            assert!(ResourceHandler::<FluidResource>::is_valid(
                &indexed, host, 0, &water
            ));
            // Indice 2 da view nao existe (o tanque 2 nao esta na porta).
            assert_eq!(
                ResourceHandler::<FluidResource>::resource(&indexed, host, 2),
                None
            );
            assert_eq!(ResourceHandler::<FluidResource>::amount(&indexed, host, 2), 0);
            assert_eq!(
                ResourceHandler::<FluidResource>::capacity(&indexed, host, 2, &water),
                0
            );
            assert!(!ResourceHandler::<FluidResource>::is_valid(
                &indexed, host, 2, &water
            ));
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&indexed, host, tx, 2, &water, 10),
                0
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&indexed, host, tx, 2, &water, 10),
                0
            );

            // Porta sem entrada no mapa de tanques: handler inteiro.
            let no_entry = RuntimeFluidHandler::new(
                dimension,
                controller,
                [50, 64, 50],
                Some(Direction::North),
            );
            assert_eq!(ResourceHandler::<FluidResource>::size(&no_entry, host), 3);
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&no_entry, host, 2),
                200
            );
            Ok(())
        });
        assert!(result.is_ok());
        state::reset(dimension, controller);
    }

    #[test]
    fn runtime_fluid_handler_indexed_moves_persist_and_zero_moves_do_not() {
        let mut host = test_host();
        let dimension = "minecraft:overworld";
        let controller = [921, 64, -921];
        let port = [921, 64, -920];
        state::reset(dimension, controller);
        let definition = restricted_fluid_definition();
        let mut runtime = fluid_runtime(&host, &definition);
        runtime
            .capabilities
            .set_ports_for_test([], [], [port], [(port, vec![0, 1])]);
        state::store(dimension, controller, runtime);
        let indexed =
            RuntimeFluidHandler::new(dimension, controller, port, Some(Direction::North));
        let water = fluid_resource_fake(&host, "minecraft:water");
        let lava = fluid_resource_fake(&host, "minecraft:lava");

        let result: Result<(), ()> = host.transaction(|host, tx| {
            // Insercao na view indexada: slot 0 -> tanque 0 (agua 400 -> 500).
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&indexed, host, tx, 0, &water, 100),
                100
            );
            let loaded = state::load(dimension, controller);
            assert_eq!(
                loaded.storage.fluid_handler().expect("fluid").amount_as_long(0),
                500
            );
            assert!(loaded.pending_changed);
            assert!(loaded.capability_sync_pending);

            // Extracao no slot 1 -> tanque 1 (lava 300 -> 250).
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&indexed, host, tx, 1, &lava, 50),
                50
            );
            let loaded = state::load(dimension, controller);
            assert_eq!(
                loaded.storage.fluid_handler().expect("fluid").amount_as_long(1),
                250
            );
            assert!(loaded.pending_changed);
            assert!(loaded.capability_sync_pending);
            Ok(())
        });
        assert!(result.is_ok());

        // Limpa flags: operacoes que movem 0 nao chamam persist().
        let mut loaded = state::load(dimension, controller);
        loaded.pending_changed = false;
        loaded.capability_sync_pending = false;
        state::store(dimension, controller, loaded);
        let result: Result<(), ()> = host.transaction(|host, tx| {
            // Tanque 0 tem agua: extrair lava (outro fluido) move 0.
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&indexed, host, tx, 0, &lava, 10),
                0
            );
            // Tanque 1 tem lava: inserir agua move 0.
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&indexed, host, tx, 1, &water, 10),
                0
            );
            // Quantidade 0 move 0.
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&indexed, host, tx, 0, &water, 0),
                0
            );
            let loaded = state::load(dimension, controller);
            assert!(!loaded.pending_changed);
            assert!(!loaded.capability_sync_pending);
            Ok(())
        });
        assert!(result.is_ok());
        state::reset(dimension, controller);
    }

    #[test]
    fn runtime_fluid_handler_abort_keeps_mutation_and_immediate_flags() {
        let mut host = test_host();
        let dimension = "minecraft:overworld";
        let controller = [922, 64, -922];
        let port = [922, 64, -921];
        state::reset(dimension, controller);
        let definition = restricted_fluid_definition();
        let mut runtime = fluid_runtime(&host, &definition);
        runtime
            .capabilities
            .set_ports_for_test([], [], [port], [(port, vec![0, 1])]);
        runtime.pending_changed = false;
        runtime.capability_sync_pending = false;
        state::store(dimension, controller, runtime);
        let indexed =
            RuntimeFluidHandler::new(dimension, controller, port, Some(Direction::North));
        let full = RuntimeFluidHandler::new(dimension, controller, port, None);
        let water = fluid_resource_fake(&host, "minecraft:water");
        let lava = fluid_resource_fake(&host, "minecraft:lava");
        let amounts = || {
            let loaded = state::load(dimension, controller);
            let handler = loaded.storage.fluid_handler().expect("fluid");
            (
                handler.amount_as_long(0),
                handler.amount_as_long(1),
                handler.amount_as_long(2),
            )
        };

        let aborted: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&indexed, host, tx, 0, &water, 100),
                100
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&indexed, host, tx, 1, &lava, 50),
                50
            );
            assert_eq!(amounts(), (500, 250, 200));
            let loaded = state::load(dimension, controller);
            assert!(loaded.pending_changed);
            assert!(loaded.capability_sync_pending);
            Err(())
        });
        assert_eq!(aborted, Err(()));
        // P3-3 [API]: o runtime nao participa do journal do host; o abort
        // externo deixa tanques e flags de notificacao imediata como estavam.
        assert_eq!(amounts(), (500, 250, 200));
        let loaded = state::load(dimension, controller);
        assert!(loaded.pending_changed);
        assert!(loaded.capability_sync_pending);

        let committed: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&indexed, host, tx, 0, &water, 20),
                20
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&indexed, host, tx, 1, &lava, 30),
                30
            );
            Ok(())
        });
        assert_eq!(committed, Ok(()));
        assert_eq!(amounts(), (480, 280, 200));

        let aborted_full: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&full, host, tx, 0, &water, 10),
                10
            );
            assert_eq!(amounts(), (490, 280, 200));
            Err(())
        });
        assert_eq!(aborted_full, Err(()));
        assert_eq!(amounts(), (490, 280, 200));
        assert!(state::load(dimension, controller).pending_changed);
        state::reset(dimension, controller);
    }

    #[test]
    fn runtime_fluid_handler_all_tanks_port_and_missing_handler() {
        let mut host = test_host();
        let dimension = "minecraft:overworld";
        let controller = [930, 64, -930];
        let port = [930, 64, -929];
        state::reset(dimension, controller);
        // Tanques livres: a porta recebe [0, 1, 2] (= size) -> handler inteiro.
        let definition = fluid_definition(vec![
            fluid_tank("a", 1000),
            fluid_tank("b", 1000),
            fluid_tank("c", 1000),
        ]);
        let mut runtime = fluid_runtime(&host, &definition);
        runtime
            .capabilities
            .set_ports_for_test([], [], [port], [(port, vec![0, 1, 2])]);
        assert_eq!(
            runtime.capabilities.fluid_port_tanks().get(&port),
            Some(&vec![0, 1, 2])
        );
        state::store(dimension, controller, runtime);
        let handler =
            RuntimeFluidHandler::new(dimension, controller, port, Some(Direction::North));
        let result: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(ResourceHandler::<FluidResource>::size(&handler, host), 3);
            let water = fluid_resource_fake(host, "minecraft:water");
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&handler, host, tx, 0, &water, 10),
                10
            );
            assert_eq!(ResourceHandler::<FluidResource>::amount(&handler, host, 0), 410);
            Ok(())
        });
        assert!(result.is_ok());

        // Sem runtime/handler de fluidos: view vazia e nada move.
        let empty = RuntimeFluidHandler::new(
            "minecraft:the_end",
            [77, 64, 77],
            [77, 64, 78],
            None,
        );
        let result: Result<(), ()> = host.transaction(|host, tx| {
            let water = fluid_resource_fake(host, "minecraft:water");
            assert_eq!(ResourceHandler::<FluidResource>::size(&empty, host), 0);
            assert_eq!(ResourceHandler::<FluidResource>::resource(&empty, host, 0), None);
            assert_eq!(ResourceHandler::<FluidResource>::amount(&empty, host, 0), 0);
            assert_eq!(
                ResourceHandler::<FluidResource>::capacity(&empty, host, 0, &water),
                0
            );
            assert!(!ResourceHandler::<FluidResource>::is_valid(
                &empty, host, 0, &water
            ));
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&empty, host, tx, 0, &water, 10),
                0
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&empty, host, tx, 0, &water, 10),
                0
            );
            Ok(())
        });
        assert!(result.is_ok());
        state::reset(dimension, controller);
    }

    // -----------------------------------------------------------------------
    // Acesso manual a fluidos (9.20)
    // -----------------------------------------------------------------------

    const MANUAL_PLAYER: u128 = 7;

    fn manual_test_host() -> FakeHost {
        let mut host = FakeHost::new();
        host.registries
            .resolve_items(
                [
                    "minecraft:bucket",
                    "minecraft:water_bucket",
                    "minecraft:lava_bucket",
                    "minecraft:diamond",
                ]
                .iter()
                .map(|id| Identifier::parse(id).expect("valid item id")),
            )
            .expect("resolve fake items");
        host.registries
            .resolve_fluids(["minecraft:empty", "minecraft:water", "minecraft:lava"])
            .expect("resolve fake fluids");
        host.registries
            .fluid_sounds(
                "minecraft:water",
                "minecraft:item.bucket.fill",
                "minecraft:item.bucket.empty",
            )
            .fluid_sounds(
                "minecraft:lava",
                "minecraft:item.bucket.fill_lava",
                "minecraft:item.bucket.empty_lava",
            );
        host.join(MANUAL_PLAYER, 1);
        host
    }

    fn manual_stack(host: &FakeHost, id: &str, count: u32) -> ItemStack {
        let key = host
            .item_key(&Identifier::parse(id).expect("valid item id"))
            .expect("resolved fake item");
        ItemStack::new(key, count).expect("nonzero item stack")
    }

    fn set_main_hand(host: &mut FakeHost, id: Option<&str>) {
        let stack = id.map(|id| manual_stack(host, id, 1));
        let player = host.players.get_mut(MANUAL_PLAYER).expect("player");
        let slot = player.selected_slot as i32;
        match stack {
            Some(stack) => {
                player.slots.insert(slot, stack);
            }
            None => {
                player.slots.remove(&slot);
            }
        }
    }

    fn set_off_hand(host: &mut FakeHost, id: Option<&str>) {
        let stack = id.map(|id| manual_stack(host, id, 1));
        let player = host.players.get_mut(MANUAL_PLAYER).expect("player");
        match stack {
            Some(stack) => {
                player.slots.insert(-106, stack);
            }
            None => {
                player.slots.remove(&-106);
            }
        }
    }

    fn hand_stack(host: &FakeHost, hand: Hand) -> Option<ItemStack> {
        let player = host.players.get(MANUAL_PLAYER).expect("player");
        match hand {
            Hand::Main => player.main_hand().cloned(),
            Hand::Off => player.slots.get(&-106).cloned(),
        }
    }

    fn manual_tanks_definition() -> MultiblockDefinition {
        let tank = |id: &str| FluidTank {
            id: id.to_string(),
            capacity: 1000,
            max_receive: 100,
            max_extract: 100,
            filter: None,
            port: None,
        };
        fluid_definition(vec![tank("t0"), tank("t1"), tank("t2")])
    }

    fn lava_filter_definition() -> MultiblockDefinition {
        let mut definition = fluid_definition(vec![FluidTank {
            id: "tank".to_string(),
            capacity: 10000,
            max_receive: 1000,
            max_extract: 1000,
            filter: Some(FluidFilter::Fluid {
                id: "minecraft:lava".to_string(),
                key: None,
            }),
            port: None,
        }]);
        definition.id = "infinity_nexus_multiblock:cap_manual_lava".to_string();
        definition
    }

    fn stored_runtime(dimension: &str, controller: Pos) -> Runtime {
        state::load(dimension, controller)
    }

    #[test]
    fn manual_fluid_handler_selects_all_or_port_subset_and_ignores_limits() {
        let mut host = manual_test_host();
        let dimension = "minecraft:overworld";
        let controller = [940, 64, -940];
        let port = [940, 64, -939];
        state::reset(dimension, controller);
        let definition = manual_tanks_definition();
        let mut runtime = Runtime::default();
        runtime.storage.configure(Some(&host), &definition, true);
        let water = fluid_resource_fake(&host, "minecraft:water");
        let lava = fluid_resource_fake(&host, "minecraft:lava");
        let handler = runtime.storage.fluid_handler().expect("fluid handler");
        handler.set(0, Some(&water), 400);
        handler.set(1, Some(&lava), 300);
        handler.set(2, Some(&water), 200);
        runtime
            .capabilities
            .set_ports_for_test([], [], [port], [(port, vec![0, 2])]);
        state::store(dimension, controller, runtime);

        // Porta com subconjunto [0, 2] (tamanho 2 != 3): manualAccess([0, 2]).
        let subset = manual_fluid_handler(dimension, controller, port).expect("manual handler");
        assert_eq!(subset.dimension(), dimension);
        assert_eq!(subset.controller_pos(), controller);
        assert_eq!(subset.port_pos(), port);
        assert_eq!(subset.access().size(), 2);
        let result: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(ResourceHandler::<FluidResource>::size(&subset, host), 2);
            assert_eq!(
                ResourceHandler::<FluidResource>::resource(&subset, host, 0),
                Some(water.clone())
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::resource(&subset, host, 1),
                Some(water.clone())
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&subset, host, 0),
                400
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&subset, host, 1),
                200
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::capacity(&subset, host, 0, &water),
                1000
            );
            assert!(ResourceHandler::<FluidResource>::is_valid(
                &subset, host, 0, &water
            ));
            // Fora de faixa (o tanque 1 nao esta na porta): nada.
            assert_eq!(
                ResourceHandler::<FluidResource>::resource(&subset, host, 2),
                None
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&subset, host, 2),
                0
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::capacity(&subset, host, 2, &water),
                0
            );
            assert!(!ResourceHandler::<FluidResource>::is_valid(
                &subset, host, 2, &water
            ));
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&subset, host, tx, 2, &water, 10),
                0
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&subset, host, tx, 2, &water, 10),
                0
            );
            // `maxReceive` (100) ignorado: 400 + 500 = 900.
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&subset, host, tx, 0, &water, 500),
                500
            );
            let loaded = stored_runtime(dimension, controller);
            assert_eq!(
                loaded
                    .storage
                    .fluid_handler()
                    .expect("fluid")
                    .amount_as_long(0),
                900
            );
            assert!(loaded.pending_changed);
            assert!(loaded.capability_sync_pending);
            // `maxExtract` (100) ignorado: 900 - 600 = 300.
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&subset, host, tx, 0, &water, 600),
                600
            );
            // View 1 -> tanque 2 (agua 200 -> 210); tanque 1 intacto (lava 300).
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&subset, host, tx, 1, &water, 10),
                10
            );
            Ok(())
        });
        assert!(result.is_ok());
        let loaded = stored_runtime(dimension, controller);
        let handler = loaded.storage.fluid_handler().expect("fluid");
        assert_eq!(handler.amount_as_long(0), 300);
        assert_eq!(handler.amount_as_long(1), 300);
        assert_eq!(handler.amount_as_long(2), 210);
        assert_eq!(handler.resource(1), Some(lava.clone()));

        // Porta com a lista completa [0, 1, 2] (tamanho == 3): manualAccessAll.
        let mut runtime = loaded;
        runtime
            .capabilities
            .set_ports_for_test([], [], [port], [(port, vec![0, 1, 2])]);
        state::store(dimension, controller, runtime);
        let all = manual_fluid_handler(dimension, controller, port).expect("manual handler");
        assert_eq!(all.access().size(), 3);
        let result: Result<(), ()> = host.transaction(|host, _tx| {
            assert_eq!(ResourceHandler::<FluidResource>::size(&all, host), 3);
            assert_eq!(
                ResourceHandler::<FluidResource>::resource(&all, host, 1),
                Some(lava.clone())
            );
            assert_eq!(ResourceHandler::<FluidResource>::amount(&all, host, 2), 210);
            Ok(())
        });
        assert!(result.is_ok());

        // Porta sem entrada no mapa de tanques: handler inteiro.
        let missing_entry =
            manual_fluid_handler(dimension, controller, [50, 64, 50]).expect("manual handler");
        assert_eq!(missing_entry.access().size(), 3);

        // Porta com subconjunto [1] (tamanho 1 != 3): manualAccess([1]).
        let mut runtime = stored_runtime(dimension, controller);
        runtime
            .capabilities
            .set_ports_for_test([], [], [port], [(port, vec![1])]);
        state::store(dimension, controller, runtime);
        let single = manual_fluid_handler(dimension, controller, port).expect("manual handler");
        assert_eq!(single.access().size(), 1);
        let result: Result<(), ()> = host.transaction(|host, _tx| {
            assert_eq!(
                ResourceHandler::<FluidResource>::resource(&single, host, 0),
                Some(lava.clone())
            );
            Ok(())
        });
        assert!(result.is_ok());

        // Sem runtime/handler de fluidos: None.
        assert!(manual_fluid_handler("minecraft:the_end", [1, 2, 3], [1, 2, 4]).is_none());
        state::reset(dimension, controller);
    }

    #[test]
    fn manual_fluid_handler_zero_moves_do_not_persist_and_missing_action_is_inert() {
        let mut host = manual_test_host();
        let dimension = "minecraft:overworld";
        let controller = [941, 64, -941];
        let port = [941, 64, -940];
        state::reset(dimension, controller);
        let definition = manual_tanks_definition();
        let mut runtime = Runtime::default();
        runtime.storage.configure(Some(&host), &definition, true);
        let water = fluid_resource_fake(&host, "minecraft:water");
        let lava = fluid_resource_fake(&host, "minecraft:lava");
        runtime
            .storage
            .fluid_handler()
            .expect("fluid")
            .set(0, Some(&water), 100);
        runtime
            .capabilities
            .set_ports_for_test([], [], [port], [(port, vec![0])]);
        state::store(dimension, controller, runtime);
        // Limpa flags depois do primeiro store (que drena o callback do `set`).
        let mut cleared = stored_runtime(dimension, controller);
        cleared.pending_changed = false;
        cleared.capability_sync_pending = false;
        state::store(dimension, controller, cleared);
        let manual = manual_fluid_handler(dimension, controller, port).expect("manual handler");
        let result: Result<(), ()> = host.transaction(|host, tx| {
            // Fluido errado no tanque 0 (agua): extrair lava / inserir lava move 0.
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&manual, host, tx, 0, &lava, 10),
                0
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&manual, host, tx, 0, &lava, 10),
                0
            );
            // Quantidade 0 move 0.
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&manual, host, tx, 0, &water, 0),
                0
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&manual, host, tx, 0, &water, 0),
                0
            );
            Ok(())
        });
        assert!(result.is_ok());
        let loaded = stored_runtime(dimension, controller);
        assert!(!loaded.pending_changed);
        assert!(!loaded.capability_sync_pending);
        assert_eq!(
            loaded.storage.fluid_handler().expect("fluid").amount_as_long(0),
            100
        );
        state::reset(dimension, controller);
    }

    #[test]
    fn manual_fluid_handler_abort_keeps_mutation_and_immediate_flags() {
        let mut host = manual_test_host();
        let dimension = "minecraft:overworld";
        let controller = [942, 64, -942];
        let port = [942, 64, -941];
        state::reset(dimension, controller);
        let definition = manual_tanks_definition();
        let mut runtime = Runtime::default();
        runtime.storage.configure(Some(&host), &definition, true);
        let water = fluid_resource_fake(&host, "minecraft:water");
        runtime
            .storage
            .fluid_handler()
            .expect("fluid handler")
            .set(0, Some(&water), 400);
        runtime
            .capabilities
            .set_ports_for_test([], [], [port], [(port, vec![0, 1])]);
        runtime.pending_changed = false;
        runtime.capability_sync_pending = false;
        state::store(dimension, controller, runtime);
        let manual = manual_fluid_handler(dimension, controller, port).expect("manual handler");
        let amount = || {
            state::load(dimension, controller)
                .storage
                .fluid_handler()
                .expect("fluid")
                .amount_as_long(0)
        };

        let aborted: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&manual, host, tx, 0, &water, 200),
                200
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&manual, host, tx, 0, &water, 50),
                50
            );
            assert_eq!(amount(), 550);
            let loaded = state::load(dimension, controller);
            assert!(loaded.pending_changed);
            assert!(loaded.capability_sync_pending);
            Err(())
        });
        assert_eq!(aborted, Err(()));
        // P3-3 [API]: mesma lacuna do handler indexado; o acesso manual
        // muta e notifica na hora, sem rollback no abort externo.
        assert_eq!(amount(), 550);
        assert!(state::load(dimension, controller).pending_changed);

        let committed: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&manual, host, tx, 0, &water, 50),
                50
            );
            Ok(())
        });
        assert_eq!(committed, Ok(()));
        assert_eq!(amount(), 500);
        state::reset(dimension, controller);
    }

    #[test]
    fn move_fluid_manual_fills_empties_filters_and_uses_offhand() {
        let mut host = manual_test_host();
        let dimension = "minecraft:overworld";
        let controller = [950, 64, -950];
        let port = [950, 64, -949];
        state::reset(dimension, controller);
        let definition = lava_filter_definition();
        let mut runtime = Runtime::default();
        runtime.storage.configure(Some(&host), &definition, true);
        let lava = fluid_resource_fake(&host, "minecraft:lava");
        runtime
            .storage
            .fluid_handler()
            .expect("fluid")
            .set(0, Some(&lava), 1000);
        runtime
            .capabilities
            .set_ports_for_test([], [], [port], [(port, vec![0])]);
        state::store(dimension, controller, runtime);
        let manual = manual_fluid_handler(dimension, controller, port).expect("manual handler");
        let lava_bucket = manual_stack(&host, "minecraft:lava_bucket", 1);
        let bucket = manual_stack(&host, "minecraft:bucket", 1);
        let water_bucket = manual_stack(&host, "minecraft:water_bucket", 1);

        // Balde vazio no tanque com lava: enche (pickup = true).
        set_main_hand(&mut host, Some("minecraft:bucket"));
        let moved = host.transaction(|host, tx| {
            move_fluid_manual(host, tx, MANUAL_PLAYER, Hand::Main, &manual)
        });
        assert_eq!(moved, Ok(Some((lava.clone(), true))));
        assert_eq!(hand_stack(&host, Hand::Main), Some(lava_bucket.clone()));
        let loaded = stored_runtime(dimension, controller);
        assert_eq!(
            loaded.storage.fluid_handler().expect("fluid").amount_as_long(0),
            0
        );
        assert!(loaded.pending_changed);

        // Balde de agua no tanque vazio com filtro de lava: nada move.
        set_main_hand(&mut host, Some("minecraft:water_bucket"));
        let moved = host.transaction(|host, tx| {
            move_fluid_manual(host, tx, MANUAL_PLAYER, Hand::Main, &manual)
        });
        assert_eq!(moved, Ok(None));
        assert_eq!(hand_stack(&host, Hand::Main), Some(water_bucket.clone()));
        assert_eq!(
            stored_runtime(dimension, controller)
                .storage
                .fluid_handler()
                .expect("fluid")
                .amount_as_long(0),
            0
        );

        // Tanque vazio: balde cheio esvazia no tanque (pickup = false).
        set_main_hand(&mut host, Some("minecraft:lava_bucket"));
        let moved = host.transaction(|host, tx| {
            move_fluid_manual(host, tx, MANUAL_PLAYER, Hand::Main, &manual)
        });
        assert_eq!(moved, Ok(Some((lava.clone(), false))));
        assert_eq!(hand_stack(&host, Hand::Main), Some(bucket.clone()));
        assert_eq!(
            stored_runtime(dimension, controller)
                .storage
                .fluid_handler()
                .expect("fluid")
                .amount_as_long(0),
            1000
        );

        // Tanque quase cheio (9500/10000) com balde cheio: nao ha espaco para
        // 1000; a simulacao impede a mutacao parcial do tanque (divergencia
        // segura do quirk nao-transacional do Java) e nada move.
        let loaded = stored_runtime(dimension, controller);
        loaded
            .storage
            .fluid_handler()
            .expect("fluid")
            .set(0, Some(&lava), 9500);
        state::store(dimension, controller, loaded);
        set_main_hand(&mut host, Some("minecraft:lava_bucket"));
        let moved = host.transaction(|host, tx| {
            move_fluid_manual(host, tx, MANUAL_PLAYER, Hand::Main, &manual)
        });
        assert_eq!(moved, Ok(None));
        assert_eq!(hand_stack(&host, Hand::Main), Some(lava_bucket.clone()));
        assert_eq!(
            stored_runtime(dimension, controller)
                .storage
                .fluid_handler()
                .expect("fluid")
                .amount_as_long(0),
            9500
        );

        // Tanque com menos de um balde (500): balde vazio nao enche.
        let loaded = stored_runtime(dimension, controller);
        loaded
            .storage
            .fluid_handler()
            .expect("fluid")
            .set(0, Some(&lava), 500);
        state::store(dimension, controller, loaded);
        set_main_hand(&mut host, None);
        set_off_hand(&mut host, Some("minecraft:bucket"));
        let moved = host.transaction(|host, tx| {
            move_fluid_manual(host, tx, MANUAL_PLAYER, Hand::Off, &manual)
        });
        assert_eq!(moved, Ok(None));
        assert_eq!(hand_stack(&host, Hand::Off), Some(bucket.clone()));

        // Mao secundaria (offhand): balde vazio em 500 lava? Nao enche; o
        // tanque fica vazio e o balde da offhand esvazia lava nele.
        let loaded = stored_runtime(dimension, controller);
        loaded
            .storage
            .fluid_handler()
            .expect("fluid")
            .set(0, None, 0);
        state::store(dimension, controller, loaded);
        set_off_hand(&mut host, Some("minecraft:lava_bucket"));
        let moved = host.transaction(|host, tx| {
            move_fluid_manual(host, tx, MANUAL_PLAYER, Hand::Off, &manual)
        });
        assert_eq!(moved, Ok(Some((lava.clone(), false))));
        assert_eq!(hand_stack(&host, Hand::Off), Some(bucket.clone()));
        assert_eq!(hand_stack(&host, Hand::Main), None);
        assert_eq!(
            stored_runtime(dimension, controller)
                .storage
                .fluid_handler()
                .expect("fluid")
                .amount_as_long(0),
            1000
        );

        // Pilha de 3 baldes vazios: um enche e sai como lava_bucket (given),
        // sobrando 2 baldes na mao.
        let loaded = stored_runtime(dimension, controller);
        loaded
            .storage
            .fluid_handler()
            .expect("fluid")
            .set(0, Some(&lava), 1000);
        state::store(dimension, controller, loaded);
        let bucket_stack = manual_stack(&host, "minecraft:bucket", 3);
        {
            let player = host.players.get_mut(MANUAL_PLAYER).expect("player");
            let slot = player.selected_slot as i32;
            player.slots.insert(slot, bucket_stack);
        }
        let moved = host.transaction(|host, tx| {
            move_fluid_manual(host, tx, MANUAL_PLAYER, Hand::Main, &manual)
        });
        assert_eq!(moved, Ok(Some((lava.clone(), true))));
        assert_eq!(
            hand_stack(&host, Hand::Main),
            Some(manual_stack(&host, "minecraft:bucket", 2))
        );
        {
            let player = host.players.get(MANUAL_PLAYER).expect("player");
            assert_eq!(player.given, vec![manual_stack(&host, "minecraft:lava_bucket", 1)]);
        }
        assert_eq!(
            stored_runtime(dimension, controller)
                .storage
                .fluid_handler()
                .expect("fluid")
                .amount_as_long(0),
            0
        );

        // Item que nao e' container de fluido (diamante): nada move.
        set_main_hand(&mut host, Some("minecraft:diamond"));
        let moved = host.transaction(|host, tx| {
            move_fluid_manual(host, tx, MANUAL_PLAYER, Hand::Main, &manual)
        });
        assert_eq!(moved, Ok(None));
        state::reset(dimension, controller);
    }

    fn test_menu_layout(slots: &[(&str, ItemSlotRole)]) -> crate::definitions::layout::MultiblockMenuLayout {
        crate::definitions::layout::MultiblockMenuLayout {
            texture: None,
            width: 176,
            height: 166,
            texture_width: 176,
            texture_height: 166,
            elements: Vec::new(),
            slots: slots
                .iter()
                .enumerate()
                .map(|(index, (id, role))| crate::definitions::layout::SlotPlacement {
                    id: (*id).to_string(),
                    index: index as i32,
                    x: 0,
                    y: 0,
                    limit: 64,
                    role: *role,
                    filter: None,
                })
                .collect(),
            player_inventory_x: 0,
            player_inventory_y: 0,
            inventory_slot_count: 0,
        }
    }

    #[test]
    fn shadow_fluid_handler_and_tank_snapshot_are_isolated() {
        let host = manual_test_host();
        let definition = manual_tanks_definition();
        let mut runtime = Runtime::default();
        runtime.storage.configure(Some(&host), &definition, true);
        let water = fluid_resource_fake(&host, "minecraft:water");
        let lava = fluid_resource_fake(&host, "minecraft:lava");
        let handler = runtime.storage.fluid_handler().expect("fluid");
        handler.set(0, Some(&water), 400);
        handler.set(1, Some(&lava), 300);

        let shadow = shadow_fluid_handler(&handler);
        assert_eq!(shadow.resource(0), Some(water.clone()));
        assert_eq!(shadow.amount_as_int(0), 400);
        shadow.set(0, None, 0);
        shadow.set(1, Some(&water), 50);
        assert_eq!(handler.amount_as_int(0), 400);
        assert_eq!(handler.resource(1), Some(lava.clone()));
        assert_eq!(handler.amount_as_int(1), 300);

        let snapshot = snapshot_tank(&handler, 0);
        handler.set(0, Some(&lava), 25);
        restore_tank(&handler, 0, &snapshot);
        assert_eq!(handler.resource(0), Some(water));
        assert_eq!(handler.amount_as_int(0), 400);
    }

    #[test]
    fn fluid_slot_hooks_early_returns_preserve_java_guards() {
        let mut host = manual_test_host();
        let dimension = "minecraft:overworld";
        let controller = [960, 64, -960];
        state::reset(dimension, controller);
        let definition = manual_tanks_definition();
        let mut runtime = Runtime::default();
        runtime.storage.configure(Some(&host), &definition, true);
        runtime.menu_layout = test_menu_layout(&[
            ("fluid", ItemSlotRole::Fluid),
            ("out", ItemSlotRole::Input),
        ]);
        runtime.fluid_slot_tanks = vec![("fluid".to_string(), "t0".to_string())];
        runtime.drained_fluid_slots = vec!["fluid".to_string(), "out".to_string()];
        state::store(dimension, controller, runtime);

        let removed = manual_stack(&host, "minecraft:water_bucket", 1);

        // Slot que nao e' FLUID: nada muda (nem remove chave drenada).
        assert!(on_fluid_slot_placed(&mut host, dimension, controller, 1) == false);
        assert!(on_fluid_slot_taken(&mut host, dimension, controller, 1, removed.clone()) == removed);
        let loaded = state::load(dimension, controller);
        assert_eq!(
            loaded.drained_fluid_slots,
            vec!["fluid".to_string(), "out".to_string()]
        );
        assert!(!loaded.pending_changed);

        // Slot FLUID marcado como drenado: remover a chave sem entidade BE
        // nao a readiciona; o retorno e' o proprio stack removido.
        let returned = on_fluid_slot_taken(&mut host, dimension, controller, 0, removed.clone());
        assert_eq!(returned, removed);
        let loaded = state::load(dimension, controller);
        assert_eq!(loaded.drained_fluid_slots, vec!["out".to_string()]);
        assert!(loaded.pending_changed);

        // Sem entidade no controlador o dreno falha silenciosamente e nao
        // marca pending_changed.
        let mut loaded = state::load(dimension, controller);
        loaded.pending_changed = false;
        state::store(dimension, controller, loaded);
        assert!(!on_fluid_slot_placed(&mut host, dimension, controller, 0));
        let loaded = state::load(dimension, controller);
        assert!(!loaded.pending_changed);
        assert_eq!(loaded.drained_fluid_slots, vec!["out".to_string()]);

        // fillFluidContainer: indice de tanque invalido (fora dos 3 tanques).
        assert!(fill_fluid_container(&mut host, dimension, controller, 9, &removed).is_none());

        // Slot FLUID sem handler de fluidos (tankIndex < 0) nao enche.
        let mut bare = Runtime::default();
        bare.menu_layout = test_menu_layout(&[("fluid", ItemSlotRole::Fluid)]);
        state::store(dimension, controller, bare);
        assert_eq!(
            on_fluid_slot_taken(&mut host, dimension, controller, 0, removed.clone()),
            removed
        );
        let loaded = state::load(dimension, controller);
        assert!(!loaded.pending_changed);

        // fillFluidContainer sem runtime/handler.
        assert!(fill_fluid_container(&mut host, dimension, controller, 0, &removed).is_none());
        state::reset(dimension, controller);
    }

    // -----------------------------------------------------------------------
    // Fila/stash de invalidacoes de capability (9.19)
    // -----------------------------------------------------------------------

    #[test]
    fn invalidation_queue_is_deduplicated_and_ordered() {
        let mut runtime = Runtime::default();
        state::queue_invalidations(&mut runtime, [[1, 2, 3], [1, 2, 3], [0, 0, 0]]);
        state::queue_invalidation(&mut runtime, [5, 0, 0]);
        assert_eq!(
            state::take_invalidations(&mut runtime),
            vec![[0, 0, 0], [1, 2, 3], [5, 0, 0]]
        );
        assert!(runtime.pending_invalidations.is_empty());
        assert!(state::take_invalidations(&mut runtime).is_empty());
    }

    #[test]
    fn invalidation_stash_dedupes_clears_and_drains_per_dimension() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let _ = state::take_all_stashed_invalidations();
        let dim_a = "test:stash_a";
        let dim_b = "test:stash_b";
        state::stash_invalidations(dim_a, [[5, 0, 0], [1, 0, 0]]);
        state::stash_invalidations(dim_a, [[5, 0, 0]]);
        state::stash_invalidations(dim_b, [[9, 0, 0]]);
        state::clear_stashed_invalidations(dim_a, [5, 0, 0]);
        assert_eq!(
            state::take_stashed_invalidations(dim_a),
            vec![[1, 0, 0]]
        );
        assert!(state::take_stashed_invalidations(dim_a).is_empty());

        // `take_all` esvazia tudo; ordem externa e' de HashMap, entao ordena.
        state::stash_invalidations("z:dim", [[3, 0, 0]]);
        state::stash_invalidations("a:dim", [[2, 0, 0], [1, 0, 0]]);
        let mut all = state::take_all_stashed_invalidations();
        all.sort();
        assert_eq!(
            all,
            vec![
                ("a:dim".to_string(), vec![[1, 0, 0], [2, 0, 0]]),
                ("test:stash_b".to_string(), vec![[9, 0, 0]]),
                ("z:dim".to_string(), vec![[3, 0, 0]]),
            ]
        );
        assert!(state::take_all_stashed_invalidations().is_empty());
    }

    #[test]
    fn empty_invalidation_flushes_are_noops_without_touching_host() {
        // FakeHost nao implementa o backend de invalidacao (ele e' WorldOnly
        // no Horizon), entao os testes cobrem os caminhos que nao chamam o
        // backend; o retry de posicoes que falharam e' testado pela particao
        // pura em `state::tests`.
        let mut host = test_host();
        let level = host.level.level();
        let mut runtime = Runtime::default();
        assert_eq!(
            state::flush_runtime_invalidations(&mut host, level, &mut runtime),
            0
        );
        assert_eq!(
            state::flush_invalidation_positions(
                &mut host,
                level,
                "test:stash_empty",
                Vec::new()
            ),
            0
        );
        assert!(runtime.pending_invalidations.is_empty());
    }

    #[test]
    fn configure_queues_old_capability_ports_before_clearing() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let host = test_host();
        let controller = [94, 64, -94];
        let old_port = [95, 64, -94];
        let definition_a = base_definition("infinity_nexus_multiblock:inv_a");
        let definition_b = base_definition("infinity_nexus_multiblock:inv_b");
        let mut runtime = Runtime::default();
        assert!(state::configure(
            Some(&host),
            &mut runtime,
            Some(&definition_a),
            controller,
        ));
        // A primeira configuracao ja enfileira a invalidacao do controlador
        // (`invalidationPositions` sempre inclui o proprio controlador).
        assert_eq!(
            state::take_invalidations(&mut runtime),
            vec![controller]
        );
        runtime
            .capabilities
            .set_ports_for_test([old_port], [], [], []);
        assert!(state::take_invalidations(&mut runtime).is_empty());

        // Trocar de definicao invalida as portas antigas + o controlador
        // (`invalidationPositions`) antes do clear.
        assert!(state::configure(
            Some(&host),
            &mut runtime,
            Some(&definition_b),
            controller,
        ));
        assert_eq!(
            state::take_invalidations(&mut runtime),
            vec![[94, 64, -94], [95, 64, -94]]
        );
        assert!(runtime.capabilities.item_ports().is_empty());

        // Reconfigurar com a mesma definicao nao invalida de novo.
        runtime
            .capabilities
            .set_ports_for_test([old_port], [], [], []);
        assert!(!state::configure(
            Some(&host),
            &mut runtime,
            Some(&definition_b),
            controller,
        ));
        assert!(state::take_invalidations(&mut runtime).is_empty());

        // configure(null): invalida as portas atuais e limpa as capabilities.
        assert!(!state::configure(None, &mut runtime, None, controller));
        assert_eq!(
            state::take_invalidations(&mut runtime),
            vec![[94, 64, -94], [95, 64, -94]]
        );
        assert!(runtime.capabilities.item_ports().is_empty());
    }

    // -----------------------------------------------------------------------
    // Gate por BE/runtime (9.19)
    // -----------------------------------------------------------------------

    fn controller_nbt(definition: Option<&str>, formed: bool, members: &[Pos]) -> Compound {
        let mut nbt = Compound::new();
        if let Some(id) = definition {
            state::set_definition_id_key(&mut nbt, Some(id));
        }
        state::set_formed(&mut nbt, formed);
        state::set_members(&mut nbt, members);
        nbt
    }

    /// Instala definicoes temporarias no registro global sob `REGISTRY_TEST_LOCK`
    /// e restaura o registro original mesmo em panic.
    fn with_definitions<R>(definitions: Vec<MultiblockDefinition>, f: impl FnOnce() -> R) -> R {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let original = registry::all()
            .into_iter()
            .map(|definition| (definition.id.clone(), (*definition).clone()))
            .collect::<BTreeMap<_, _>>();
        let mut replaced = original.clone();
        for definition in definitions {
            replaced.insert(definition.id.clone(), definition);
        }
        registry::replace_all(replaced);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        registry::replace_all(original);
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    #[test]
    fn controller_gate_allows_reads_controller_be_and_capability_state() {
        let _ = mod_api::__private::initialize();
        let _world = mod_api::__private::PhaseOwner::scope(
            mod_api::__private::ModPhase::World,
        );
        let id = "infinity_nexus_multiblock:cap_gate";
        let mut defined = base_definition("infinity_nexus_multiblock:cap_gate_defined");
        // Porta de item definida (mesmo sem seletores) nega o nao-formado no
        // controlador; energia/fluido sem porta definida continuam permitidos.
        defined.capability_ports.item = Some(Vec::new());
        let definitions = vec![base_definition(id), defined];

        with_definitions(definitions, || {
            let mut host = test_host();
            let level = host.level.level();
            let dimension = "minecraft:overworld";
            let controller = [600, 64, -600];
            let member = [601, 64, -600];
            state::reset(dimension, controller);

            // Sem BE do controlador: tudo negado.
            for port_type in [
                CapabilityType::Item,
                CapabilityType::Energy,
                CapabilityType::Fluid,
            ] {
                assert!(!controller_gate_allows(
                    &host,
                    level,
                    controller,
                    dimension,
                    port_type
                ));
            }

            // BE sem Definition: negado mesmo no proprio controlador.
            host.level.block_entity(controller).data = controller_nbt(None, false, &[]);
            for port_type in [
                CapabilityType::Item,
                CapabilityType::Energy,
                CapabilityType::Fluid,
            ] {
                assert!(!controller_gate_allows(
                    &host,
                    level,
                    controller,
                    dimension,
                    port_type
                ));
            }

            // Nao formado, definicao sem portas definidas: so o proprio
            // controlador, em todos os tipos.
            host.level.block_entity(controller).data =
                controller_nbt(Some(id), false, &[]);
            for port_type in [
                CapabilityType::Item,
                CapabilityType::Energy,
                CapabilityType::Fluid,
            ] {
                assert!(controller_gate_allows(
                    &host,
                    level,
                    controller,
                    dimension,
                    port_type
                ));
                assert!(!controller_gate_allows(
                    &host,
                    level,
                    member,
                    dimension,
                    port_type
                ));
            }

            // Nao formado com porta de item definida: item negado no
            // controlador; energia/fluido (nao definidas) permitidos.
            host.level.block_entity(controller).data = controller_nbt(
                Some("infinity_nexus_multiblock:cap_gate_defined"),
                false,
                &[],
            );
            assert!(!controller_gate_allows(
                &host,
                level,
                controller,
                dimension,
                CapabilityType::Item
            ));
            assert!(controller_gate_allows(
                &host,
                level,
                controller,
                dimension,
                CapabilityType::Energy
            ));
            assert!(controller_gate_allows(
                &host,
                level,
                controller,
                dimension,
                CapabilityType::Fluid
            ));

            // Formado com capabilities vazias (sem update): nada permitido.
            host.level.block_entity(controller).data =
                controller_nbt(Some(id), true, &[member]);
            for port_type in [
                CapabilityType::Item,
                CapabilityType::Energy,
                CapabilityType::Fluid,
            ] {
                assert!(!controller_gate_allows(
                    &host,
                    level,
                    controller,
                    dimension,
                    port_type
                ));
            }

            // Runtime com portas do update: controlador em todos os tipos;
            // membro so nos tipos em que e' porta.
            let mut runtime = Runtime::default();
            runtime.capabilities.set_ports_for_test(
                [controller, member],
                [controller],
                [controller],
                [],
            );
            state::store(dimension, controller, runtime);
            assert!(controller_gate_allows(
                &host,
                level,
                controller,
                dimension,
                CapabilityType::Item
            ));
            assert!(controller_gate_allows(
                &host,
                level,
                controller,
                dimension,
                CapabilityType::Energy
            ));
            assert!(controller_gate_allows(
                &host,
                level,
                controller,
                dimension,
                CapabilityType::Fluid
            ));
            // Outra dimensao tem runtime vazio: o gate le a dimensao pedida.
            assert!(!controller_gate_allows(
                &host,
                level,
                controller,
                "minecraft:the_nether",
                CapabilityType::Item
            ));
            state::reset(dimension, controller);
        });
    }

    #[test]
    fn controller_gate_allows_level_conditions_offer_from_level_host_data() {
        let _ = mod_api::__private::initialize();
        let _world = mod_api::__private::PhaseOwner::scope(
            mod_api::__private::ModPhase::World,
        );
        let id = "infinity_nexus_multiblock:cap_level_gate";
        let defined_id = "infinity_nexus_multiblock:cap_level_gate_defined";
        let mut defined = base_definition(defined_id);
        defined.capability_ports.item = Some(Vec::new());
        with_definitions(vec![base_definition(id), defined], || {
            let dimension = "minecraft:overworld";
            let other_dimension = "minecraft:the_nether";
            let controller = [630, 64, -630];
            saved_data::reset();
            state::reset(dimension, controller);
            state::reset(other_dimension, controller);

            let level_with = |nbt: Option<Compound>| MemberLevel {
                data: nbt
                    .map(|nbt| BTreeMap::from([(controller, nbt)]))
                    .unwrap_or_default(),
            };

            // Sem BE / sem definicao: nada oferecido.
            let empty = level_with(None);
            for port_type in [
                CapabilityType::Item,
                CapabilityType::Energy,
                CapabilityType::Fluid,
            ] {
                assert!(!controller_gate_allows_level(&empty, controller, port_type));
            }
            let no_definition = level_with(Some(controller_nbt(None, false, &[])));
            for port_type in [
                CapabilityType::Item,
                CapabilityType::Energy,
                CapabilityType::Fluid,
            ] {
                assert!(!controller_gate_allows_level(
                    &no_definition,
                    controller,
                    port_type
                ));
            }

            // Desformado, definicao sem portas definidas: permite o proprio
            // controlador em todos os tipos (equivale ao Java).
            let unformed = level_with(Some(controller_nbt(Some(id), false, &[])));
            for port_type in [
                CapabilityType::Item,
                CapabilityType::Energy,
                CapabilityType::Fluid,
            ] {
                assert!(controller_gate_allows_level(
                    &unformed,
                    controller,
                    port_type
                ));
            }

            // Desformado com porta de item definida: ITEM negado; ENERGY/FLUID
            // (nao definidas) continuam permitidos.
            let unformed_defined =
                level_with(Some(controller_nbt(Some(defined_id), false, &[])));
            assert!(!controller_gate_allows_level(
                &unformed_defined,
                controller,
                CapabilityType::Item
            ));
            assert!(controller_gate_allows_level(
                &unformed_defined,
                controller,
                CapabilityType::Energy
            ));
            assert!(controller_gate_allows_level(
                &unformed_defined,
                controller,
                CapabilityType::Fluid
            ));

            // Formado sem runtime (capabilities vazias): nada permitido.
            let formed = level_with(Some(controller_nbt(Some(id), true, &[])));
            for port_type in [
                CapabilityType::Item,
                CapabilityType::Energy,
                CapabilityType::Fluid,
            ] {
                assert!(!controller_gate_allows_level(&formed, controller, port_type));
            }

            // Formado com runtime da dimensao atual: so as portas do runtime.
            let mut runtime = Runtime::default();
            runtime.capabilities.set_ports_for_test(
                [controller],
                [controller],
                [],
                [],
            );
            state::store(dimension, controller, runtime);
            assert!(controller_gate_allows_level(
                &formed,
                controller,
                CapabilityType::Item
            ));
            assert!(controller_gate_allows_level(
                &formed,
                controller,
                CapabilityType::Energy
            ));
            // FLUID nao e' porta no runtime desta posicao.
            assert!(!controller_gate_allows_level(
                &formed,
                controller,
                CapabilityType::Fluid
            ));

            // Limite documentado: `LevelHost` nao informa dimensao; com runtime
            // em outra dimensao na mesma posicao a presenca considera qualquer
            // uma delas (o builder da aquisicao reconfere a dimensao real).
            state::reset(dimension, controller);
            let mut other_runtime = Runtime::default();
            other_runtime
                .capabilities
                .set_ports_for_test([], [controller], [], []);
            state::store(other_dimension, controller, other_runtime);
            assert!(!controller_gate_allows_level(
                &formed,
                controller,
                CapabilityType::Item
            ));
            assert!(controller_gate_allows_level(
                &formed,
                controller,
                CapabilityType::Energy
            ));

            // Copia isolada do estado de capabilities do runtime.
            let copied = state::capability_state(other_dimension, controller)
                .expect("runtime carregado na outra dimensao");
            assert_eq!(copied.energy_ports().contains(&controller), true);
            assert!(state::capability_state(dimension, controller).is_none());

            state::reset(dimension, controller);
            state::reset(other_dimension, controller);
            saved_data::reset();
        });
    }

    #[test]
    fn member_gate_allows_requires_formed_membership_definition_and_port() {
        let _ = mod_api::__private::initialize();
        let _world = mod_api::__private::PhaseOwner::scope(
            mod_api::__private::ModPhase::World,
        );
        let id = "infinity_nexus_multiblock:cap_member";
        with_definitions(vec![base_definition(id)], || {
            let mut host = test_host();
            let level = host.level.level();
            let dimension = "minecraft:overworld";
            let controller = [610, 64, -610];
            let member = [611, 64, -610];
            let other = [612, 64, -610];
            state::reset(dimension, controller);

            let runtime = |item: &[Pos], energy: &[Pos], fluid: &[Pos]| {
                let mut runtime = Runtime::default();
                runtime.capabilities.set_ports_for_test(
                    item.iter().copied(),
                    energy.iter().copied(),
                    fluid.iter().copied(),
                    [],
                );
                runtime
            };

            // Sem BE do controlador: false.
            assert!(!member_gate_allows(
                &host,
                level,
                controller,
                member,
                dimension,
                CapabilityType::Item
            ));

            // Runtime com portas de item/energia no membro.
            state::store(
                dimension,
                controller,
                runtime(&[member], &[member], &[]),
            );

            // Nao formado: false mesmo com membro/definicao/porta.
            host.level.block_entity(controller).data =
                controller_nbt(Some(id), false, &[member]);
            assert!(!member_gate_allows(
                &host,
                level,
                controller,
                member,
                dimension,
                CapabilityType::Item
            ));

            // Formado mas membro ausente de Members: false.
            host.level.block_entity(controller).data =
                controller_nbt(Some(id), true, &[other]);
            assert!(!member_gate_allows(
                &host,
                level,
                controller,
                member,
                dimension,
                CapabilityType::Item
            ));

            // Formado com membro mas sem definicao no NBT: false.
            host.level.block_entity(controller).data =
                controller_nbt(None, true, &[member]);
            assert!(!member_gate_allows(
                &host,
                level,
                controller,
                member,
                dimension,
                CapabilityType::Item
            ));

            // Formado + membro + definicao: so os tipos em que a posicao e'
            // porta no runtime daquela dimensao.
            host.level.block_entity(controller).data =
                controller_nbt(Some(id), true, &[member]);
            assert!(member_gate_allows(
                &host,
                level,
                controller,
                member,
                dimension,
                CapabilityType::Item
            ));
            assert!(member_gate_allows(
                &host,
                level,
                controller,
                member,
                dimension,
                CapabilityType::Energy
            ));
            assert!(!member_gate_allows(
                &host,
                level,
                controller,
                member,
                dimension,
                CapabilityType::Fluid
            ));
            // Outra dimensao: runtime vazio => false.
            assert!(!member_gate_allows(
                &host,
                level,
                controller,
                member,
                "minecraft:the_nether",
                CapabilityType::Item
            ));
            // O proprio controlador nao e' membro (mesmo se listado nos
            // portos, `Members` nao o contem).
            assert!(!member_gate_allows(
                &host,
                level,
                controller,
                other,
                dimension,
                CapabilityType::Item
            ));
            state::reset(dimension, controller);
        });
    }

    struct MemberLevel {
        data: BTreeMap<Pos, Compound>,
    }

    impl LevelHost for MemberLevel {
        fn block_entity_data_at(&self, pos: Pos) -> Option<Compound> {
            self.data.get(&pos).cloned()
        }
    }

    #[test]
    fn member_port_candidates_scans_loaded_dimensions_and_checks_controller_data() {
        let _ = mod_api::__private::initialize();
        let _world = mod_api::__private::PhaseOwner::scope(
            mod_api::__private::ModPhase::World,
        );
        let id = "infinity_nexus_multiblock:cap_candidates";
        with_definitions(vec![base_definition(id)], || {
            let dimension_a = "minecraft:overworld";
            let dimension_b = "minecraft:the_nether";
            let member = [621, 64, -621];
            let controller_a = [620, 64, -620];
            let controller_b = [622, 64, -622];

            saved_data::reset();
            state::reset(dimension_a, controller_a);
            state::reset(dimension_b, controller_b);

            // Sem saved data carregado: nenhum candidato, mesmo registrado.
            saved_data::register_dim(dimension_a, controller_a, &[member], 0);
            let level = MemberLevel {
                data: BTreeMap::from([
                    (
                        controller_a,
                        controller_nbt(Some(id), true, &[member]),
                    ),
                    (
                        controller_b,
                        controller_nbt(Some(id), true, &[member]),
                    ),
                ]),
            };
            assert!(member_port_candidates(&level, member, CapabilityType::Item).is_empty());

            saved_data::set_loaded_for_test(true);
            saved_data::register_dim(dimension_b, controller_b, &[member], 0);

            let runtime = |item: &[Pos], energy: &[Pos]| {
                let mut runtime = Runtime::default();
                runtime
                    .capabilities
                    .set_ports_for_test(item.iter().copied(), energy.iter().copied(), [], []);
                runtime
            };
            state::store(dimension_a, controller_a, runtime(&[member], &[]));
            state::store(
                dimension_b,
                controller_b,
                runtime(&[member], &[member]),
            );

            // Ordem por dimensao (BTreeMap); apenas portas do tipo pedido.
            assert_eq!(
                member_port_candidates(&level, member, CapabilityType::Item),
                vec![
                    (dimension_a.to_string(), controller_a),
                    (dimension_b.to_string(), controller_b),
                ]
            );
            assert_eq!(
                member_port_candidates(&level, member, CapabilityType::Energy),
                vec![(dimension_b.to_string(), controller_b)]
            );
            assert!(member_port_candidates(&level, member, CapabilityType::Fluid).is_empty());

            // Posicao que nao e' membro registrado nao tem candidatos.
            let stranger = [699, 64, -699];
            assert!(member_port_candidates(&level, stranger, CapabilityType::Item).is_empty());

            // BE do controlador B desmontado/ausente: so A permanece.
            let mut broken = MemberLevel {
                data: level.data.clone(),
            };
            broken.data.insert(
                controller_b,
                controller_nbt(Some(id), false, &[member]),
            );
            assert_eq!(
                member_port_candidates(&broken, member, CapabilityType::Item),
                vec![(dimension_a.to_string(), controller_a)]
            );
            broken.data.remove(&controller_b);
            assert_eq!(
                member_port_candidates(&broken, member, CapabilityType::Item),
                vec![(dimension_a.to_string(), controller_a)]
            );

            // Mesma chave `(dim, controller)` em duas dimensoes: a presenca
            // (sem dimensao no `LevelHost`) considera qualquer runtime que
            // permita; o builder resolve a dimensao real e confere de novo.
            let shared_controller = [625, 64, -625];
            saved_data::reset();
            saved_data::set_loaded_for_test(true);
            saved_data::register_dim(dimension_a, shared_controller, &[member], 0);
            saved_data::register_dim(dimension_b, shared_controller, &[member], 0);
            let shared_level = MemberLevel {
                data: BTreeMap::from([(
                    shared_controller,
                    controller_nbt(Some(id), true, &[member]),
                )]),
            };
            let mut shared_runtime = Runtime::default();
            shared_runtime.capabilities.set_ports_for_test(
                [member],
                [],
                [],
                [],
            );
            state::reset(dimension_a, shared_controller);
            state::store(dimension_b, shared_controller, shared_runtime);
            assert_eq!(
                member_port_candidates(&shared_level, member, CapabilityType::Item),
                vec![(dimension_b.to_string(), shared_controller)],
                "presenca enxerga o runtime da dimensao B pela chave compartilhada"
            );
            let mut shared_host = test_host();
            let shared_at = BlockSide {
                level: shared_host.level.level(),
                pos: member,
                side: None,
            };
            shared_host.level.block_entity(shared_controller).data =
                controller_nbt(Some(id), true, &[member]);
            // O builder da aquisicao usa a dimensao real do `BlockSide`
            // (`minecraft:overworld` no FakeHost): B nao vaza para A.
            assert!(member_handler_context(
                &mut shared_host,
                shared_at,
                CapabilityType::Item
            )
            .is_none());
            state::reset(dimension_a, shared_controller);
            state::reset(dimension_b, shared_controller);
            saved_data::reset();
            saved_data::register_dim(dimension_a, controller_a, &[member], 0);
            saved_data::register_dim(dimension_b, controller_b, &[member], 0);
            saved_data::set_loaded_for_test(true);

            // `member_handler_context`: exige saved data carregado e
            // controlador registrado naquela dimensao.
            let mut host = test_host();
            let at = BlockSide {
                level: host.level.level(),
                pos: member,
                side: None,
            };
            state::reset(dimension_a, controller_a);
            state::reset(dimension_b, controller_b);
            saved_data::reset();
            assert!(member_handler_context(&mut host, at, CapabilityType::Item).is_none());
            saved_data::set_loaded_for_test(true);
            assert!(member_handler_context(&mut host, at, CapabilityType::Item).is_none());
            saved_data::register_dim(dimension_a, controller_a, &[member], 0);
            host.level.block_entity(controller_a).data =
                controller_nbt(Some(id), true, &[member]);
            // Sem runtime/portas nao ha convergencia do gate.
            assert!(member_handler_context(&mut host, at, CapabilityType::Item).is_none());
            state::store(dimension_a, controller_a, runtime(&[member], &[]));
            let context = member_handler_context(&mut host, at, CapabilityType::Item);
            assert_eq!(
                context,
                Some((dimension_a.to_string(), controller_a))
            );

            saved_data::reset();
            state::reset(dimension_a, controller_a);
            state::reset(dimension_b, controller_b);
        });
    }

    // -----------------------------------------------------------------------
    // Inventario de itens (9.21)
    // -----------------------------------------------------------------------

    fn item_slot(
        id: &str,
        role: ItemSlotRole,
        filter: Option<ItemFilter>,
        limit: i32,
        insert_faces: FaceSet,
        extract_faces: FaceSet,
    ) -> ItemSlot {
        ItemSlot {
            id: id.to_string(),
            role,
            filter,
            limit,
            insert_faces,
            extract_faces,
            position: None,
        }
    }

    fn face(direction: Direction) -> FaceSet {
        FaceSet::from_directions(&[direction])
    }

    fn slot_definition(id: &str, slots: Vec<ItemSlot>) -> MultiblockDefinition {
        let mut definition = base_definition(id);
        definition.inventory_rows = 1;
        definition.item_slots = slots;
        definition
    }

    #[test]
    fn item_handler_slot_and_size_follow_faces_and_raw_backing() {
        let mut host = test_host();
        // Antes do configure: RestrictedItemStackHandler(54) cru, qualquer face.
        let raw = Runtime::default();
        assert!(!raw.slots_configured);
        assert_eq!(item_handler_size(&raw, None), ITEM_SLOTS);
        assert_eq!(item_handler_size(&raw, Some(Direction::North)), ITEM_SLOTS);
        assert_eq!(item_handler_slot(&raw, None, 0), Some(0));
        assert_eq!(
            item_handler_slot(&raw, Some(Direction::Down), ITEM_SLOTS - 1),
            Some(ITEM_SLOTS - 1)
        );
        assert_eq!(
            item_handler_slot(&raw, Some(Direction::Down), ITEM_SLOTS),
            None
        );

        // Configurado: slots com insert/extract por face.
        let definition = slot_definition(
            "infinity_nexus_multiblock:cap_slots",
            vec![
                // 0: insere Norte (nao extrai)
                item_slot(
                    "in_n",
                    ItemSlotRole::Input,
                    None,
                    16,
                    face(Direction::North),
                    FaceSet::EMPTY,
                ),
                // 1: extrai Sul (nao insere)
                item_slot(
                    "out_s",
                    ItemSlotRole::Output,
                    None,
                    64,
                    FaceSet::EMPTY,
                    face(Direction::South),
                ),
                // 2: insere Norte e extrai Sul
                item_slot(
                    "both",
                    ItemSlotRole::Storage,
                    None,
                    64,
                    face(Direction::North),
                    face(Direction::South),
                ),
            ],
        );
        let dimension = "minecraft:overworld";
        let pos = [975, 64, -975];
        state::reset(dimension, pos);
        let mut runtime = Runtime::default();
        assert!(state::configure(Some(&host), &mut runtime, Some(&definition), pos));
        assert!(runtime.slots_configured);

        // Sem lado: todos os slots na ordem real.
        assert_eq!(item_handler_size(&runtime, None), 3);
        assert_eq!(item_handler_slot(&runtime, None, 0), Some(0));
        assert_eq!(item_handler_slot(&runtime, None, 2), Some(2));
        assert_eq!(item_handler_slot(&runtime, None, 3), None);
        // Norte: slots 0 e 2 (insert_faces OU extract_faces contem Norte).
        assert_eq!(item_handler_size(&runtime, Some(Direction::North)), 2);
        assert_eq!(item_handler_slot(&runtime, Some(Direction::North), 0), Some(0));
        assert_eq!(item_handler_slot(&runtime, Some(Direction::North), 1), Some(2));
        assert_eq!(item_handler_slot(&runtime, Some(Direction::North), 2), None);
        // Sul: slots 1 e 2.
        assert_eq!(item_handler_size(&runtime, Some(Direction::South)), 2);
        assert_eq!(item_handler_slot(&runtime, Some(Direction::South), 0), Some(1));
        assert_eq!(item_handler_slot(&runtime, Some(Direction::South), 1), Some(2));
        // Cima: nenhum slot.
        assert_eq!(item_handler_size(&runtime, Some(Direction::Up)), 0);
        assert_eq!(item_handler_slot(&runtime, Some(Direction::Up), 0), None);

        // Slots logicos alem do backing fixo de 54 nao sao expostos.
        runtime.item_slots = state::default_inventory_slots(60);
        state::store(dimension, pos, runtime);
        let handler = RuntimeItemHandler::new(dimension, pos);
        assert_eq!(ResourceHandler::<ItemResource>::size(&handler, &mut host), ITEM_SLOTS);
        assert_eq!(
            item_handler_slot(&state::load(dimension, pos), None, ITEM_SLOTS - 1),
            Some(ITEM_SLOTS - 1)
        );
        assert_eq!(
            item_handler_slot(&state::load(dimension, pos), None, ITEM_SLOTS),
            None
        );
        let north = RuntimeItemHandler::with_side(dimension, pos, Some(Direction::North));
        assert_eq!(north.side(), Some(Direction::North));
        assert_eq!(
            ResourceHandler::<ItemResource>::size(&north, &mut host),
            ITEM_SLOTS
        );
        assert_eq!(
            item_handler_slot(&state::load(dimension, pos), Some(Direction::North), ITEM_SLOTS - 1),
            Some(ITEM_SLOTS - 1)
        );
        assert_eq!(
            item_handler_slot(&state::load(dimension, pos), Some(Direction::North), ITEM_SLOTS),
            None
        );
        state::reset(dimension, pos);
    }

    #[test]
    fn configured_definition_over_fixed_backing_exposes_only_54_slots() {
        let mut host = test_host();
        let dimension = "minecraft:overworld";
        let pos = [977, 64, -977];
        state::reset(dimension, pos);
        let definition = slot_definition(
            "infinity_nexus_multiblock:cap_over_54",
            state::default_inventory_slots(60),
        );
        assert_eq!(definition.inventory_size(), 60);
        let mut runtime = Runtime::default();
        assert!(state::configure(Some(&host), &mut runtime, Some(&definition), pos));
        assert_eq!(runtime.item_slots.len(), 60);
        assert_eq!(state::inventory_size(&runtime), 60);
        state::store(dimension, pos, runtime);

        let handler = RuntimeItemHandler::new(dimension, pos);
        assert_eq!(ResourceHandler::<ItemResource>::size(&handler, &mut host), ITEM_SLOTS);
        assert_eq!(
            item_handler_size(&state::load(dimension, pos), None),
            ITEM_SLOTS
        );
        assert_eq!(
            item_handler_slot(&state::load(dimension, pos), None, ITEM_SLOTS - 1),
            Some(ITEM_SLOTS - 1)
        );
        assert_eq!(
            item_handler_slot(&state::load(dimension, pos), None, ITEM_SLOTS),
            None
        );
        // Slots padrao (Storage) tem todas as faces: mesmo truncamento por lado.
        let north = RuntimeItemHandler::with_side(dimension, pos, Some(Direction::North));
        assert_eq!(
            ResourceHandler::<ItemResource>::size(&north, &mut host),
            ITEM_SLOTS
        );
        assert_eq!(
            item_handler_slot(
                &state::load(dimension, pos),
                Some(Direction::North),
                ITEM_SLOTS - 1
            ),
            Some(ITEM_SLOTS - 1)
        );
        assert_eq!(
            item_handler_slot(&state::load(dimension, pos), Some(Direction::North), ITEM_SLOTS),
            None
        );
        state::reset(dimension, pos);
    }

    #[test]
    fn item_handler_validity_capacity_and_faces_match_java() {
        let _ = mod_api::__private::initialize();
        let _world = mod_api::__private::PhaseOwner::scope(
            mod_api::__private::ModPhase::World,
        );
        let pos = [976, 64, -976];
        let mut host = ItemRollbackHost::new(test_host(), pos);
        let dimension = "minecraft:overworld";
        state::reset(dimension, pos);
        let definition = slot_definition(
            "infinity_nexus_multiblock:cap_item_valid",
            vec![
                // 0: entrada com filtro de diamante, limite 16, insere Norte, extrai Cima.
                item_slot(
                    "in",
                    ItemSlotRole::Input,
                    Some(ItemFilter::Item {
                        id: "minecraft:diamond".to_string(),
                        key: None,
                    }),
                    16,
                    face(Direction::North),
                    face(Direction::Up),
                ),
                // 1: saida, sem faces de insercao, extrai Sul, limite 64.
                item_slot(
                    "out",
                    ItemSlotRole::Output,
                    None,
                    64,
                    FaceSet::EMPTY,
                    face(Direction::South),
                ),
            ],
        );
        let mut runtime = Runtime::default();
        assert!(state::configure(Some(&host), &mut runtime, Some(&definition), pos));

        let diamond = item_resource(&host.inner, "minecraft:diamond", 1);
        let stick = item_resource(&host.inner, "minecraft:stick", 1);
        let stick_stack = item_stack(&host.inner, "minecraft:stick", 1);
        let full_diamond = item_stack(&host.inner, "minecraft:diamond", 16);
        let almost_diamond = item_stack(&host.inner, "minecraft:diamond", 15);
        let over_limit_diamond = item_stack(&host.inner, "minecraft:diamond", 17);
        let stack_64 = item_stack(&host.inner, "minecraft:diamond", 64);

        // Capacity do wrapper vanilla: min(64, max stack), ignorando o limite
        // do slot; o `MultiblockItemHandler.setItem` e' quem limita a escrita.
        assert_eq!(item_capacity(&host, &diamond), 64);
        assert!(item_set_allowed(&runtime, &host, 0, &almost_diamond));
        assert!(item_set_allowed(&runtime, &host, 0, &full_diamond));
        assert!(!item_set_allowed(&runtime, &host, 0, &over_limit_diamond));
        assert!(item_set_allowed(&runtime, &host, 1, &stack_64));
        assert!(!item_set_allowed(&runtime, &host, 0, &stick_stack));
        assert!(!item_set_allowed(&runtime, &host, 9, &full_diamond));

        // canPlaceItem(real, stack(1)): filtro/trava/limite + pilha atual.
        assert!(item_can_place(&runtime, &host, 0, &diamond, None));
        assert!(item_can_place(
            &runtime,
            &host,
            0,
            &diamond,
            Some(&almost_diamond)
        ));
        // Slot cheio no limite 16: +1 excederia.
        assert!(!item_can_place(
            &runtime,
            &host,
            0,
            &diamond,
            Some(&full_diamond)
        ));
        // Outro item no slot: canPlaceItem true (o insertItem e' que rejeita mismatch).
        assert!(item_can_place(
            &runtime,
            &host,
            0,
            &diamond,
            Some(&stick_stack)
        ));
        // Filtro rejeita palito; indice invalido nega.
        assert!(!item_can_place(&runtime, &host, 0, &stick, None));
        assert!(!item_can_place(&runtime, &host, 2, &diamond, None));

        // Face de insercao: sem checar contagem/limite.
        assert!(item_can_place_through_face(
            &runtime,
            &host,
            0,
            &diamond,
            Direction::North
        ));
        assert!(!item_can_place_through_face(
            &runtime,
            &host,
            0,
            &diamond,
            Direction::South
        ));
        assert!(!item_can_place_through_face(
            &runtime,
            &host,
            0,
            &stick,
            Direction::North
        ));
        assert!(!item_can_place_through_face(
            &runtime,
            &host,
            1,
            &diamond,
            Direction::North
        ));
        // Extracao: so extract_faces.
        assert!(item_can_take_through_face(&runtime, 0, Direction::Up));
        assert!(!item_can_take_through_face(&runtime, 0, Direction::North));
        assert!(item_can_take_through_face(&runtime, 1, Direction::South));
        assert!(!item_can_take_through_face(&runtime, 1, Direction::North));
        assert!(!item_can_take_through_face(&runtime, 2, Direction::Up));

        // BE com 54 slots para os handlers do capability (o ItemRollbackHost
        // ja criou os slots; `with_items` mantem o fixture explicito).
        host.inner.level.block_entity(pos).with_items(ITEM_SLOTS);
        state::store(dimension, pos, runtime);

        let handler = RuntimeItemHandler::new(dimension, pos);
        assert_eq!(ResourceHandler::<ItemResource>::size(&handler, &mut host), 2);
        assert_eq!(
            ResourceHandler::<ItemResource>::capacity(&handler, &mut host, 0, &diamond),
            64
        );
        // Filtro invalido zera a capacidade mesmo em slot vazio/valido.
        assert_eq!(
            ResourceHandler::<ItemResource>::capacity(&handler, &mut host, 0, &stick),
            0
        );
        assert_eq!(
            ResourceHandler::<ItemResource>::capacity(&handler, &mut host, 2, &diamond),
            0
        );
        // Sem lado: isValid = canPlaceItem(real, stack 1) (slot vazio aqui;
        // a pilha atual e' coberta no teste com ItemRollbackHost).
        assert!(ResourceHandler::<ItemResource>::is_valid(
            &handler, &mut host, 0, &diamond
        ));
        assert!(!ResourceHandler::<ItemResource>::is_valid(
            &handler, &mut host, 0, &stick
        ));

        // Lado Norte: view [slot 0]; isValid usa canPlaceItem (nao a face).
        let north = RuntimeItemHandler::with_side(dimension, pos, Some(Direction::North));
        assert_eq!(ResourceHandler::<ItemResource>::size(&north, &mut host), 1);
        assert!(ResourceHandler::<ItemResource>::is_valid(
            &north, &mut host, 0, &diamond
        ));
        assert!(!ResourceHandler::<ItemResource>::is_valid(
            &north, &mut host, 0, &stick
        ));
        assert!(!ResourceHandler::<ItemResource>::is_valid(
            &north, &mut host, 1, &diamond
        ));
        // Lado Cima: view [slot 0] (extrai Cima, nao insere). Como no
        // WorldlyContainerWrapper, isValid/capacity delegam ao canPlaceItem
        // do wrapper vanilla e ignoram a face; a face so limita insert.
        let up = RuntimeItemHandler::with_side(dimension, pos, Some(Direction::Up));
        assert_eq!(ResourceHandler::<ItemResource>::size(&up, &mut host), 1);
        assert!(ResourceHandler::<ItemResource>::is_valid(
            &up, &mut host, 0, &diamond
        ));
        assert_eq!(
            ResourceHandler::<ItemResource>::capacity(&up, &mut host, 0, &diamond),
            64
        );
        assert!(!ResourceHandler::<ItemResource>::is_valid(
            &up, &mut host, 0, &stick
        ));
        // Lado Sul: view [slot 1], sem face de insercao; isValid ainda true.
        let south = RuntimeItemHandler::with_side(dimension, pos, Some(Direction::South));
        assert_eq!(ResourceHandler::<ItemResource>::size(&south, &mut host), 1);
        assert!(ResourceHandler::<ItemResource>::is_valid(
            &south, &mut host, 0, &diamond
        ));
        assert_eq!(
            ResourceHandler::<ItemResource>::capacity(&south, &mut host, 0, &diamond),
            64
        );

        // Sem BE do controlador: capacity/is_valid negam.
        host.inner.level.remove_block_entity(pos);
        assert_eq!(
            ResourceHandler::<ItemResource>::capacity(&handler, &mut host, 0, &diamond),
            0
        );
        assert!(!ResourceHandler::<ItemResource>::is_valid(
            &north, &mut host, 0, &diamond
        ));

        // Antes do configure: handler cru expoe 54 slots e isValid sempre true.
        state::reset(dimension, pos);
        state::store(dimension, pos, Runtime::default());
        host.inner.level.block_entity(pos).with_items(ITEM_SLOTS);
        let raw = RuntimeItemHandler::with_side(dimension, pos, Some(Direction::North));
        assert!(item_set_allowed(
            &state::load(dimension, pos),
            &host,
            ITEM_SLOTS - 1,
            &stack_64
        ));
        assert_eq!(
            ResourceHandler::<ItemResource>::size(&raw, &mut host),
            ITEM_SLOTS
        );
        assert!(ResourceHandler::<ItemResource>::is_valid(
            &raw,
            &mut host,
            ITEM_SLOTS - 1,
            &stick
        ));
        assert!(!ResourceHandler::<ItemResource>::is_valid(
            &raw,
            &mut host,
            ITEM_SLOTS,
            &stick
        ));
        assert_eq!(
            ResourceHandler::<ItemResource>::capacity(&raw, &mut host, ITEM_SLOTS - 1, &stick),
            64
        );
        state::reset(dimension, pos);
    }

    #[test]
    fn item_handler_abort_restores_slot_but_set_changed_survives() {
        let pos = [977, 64, -977];
        let mut host = ItemRollbackHost::new(test_host(), pos);
        let dimension = "minecraft:overworld";
        state::reset(dimension, pos);
        state::store(dimension, pos, Runtime::default());
        let handler = RuntimeItemHandler::new(dimension, pos);
        let diamond = item_resource(&host.inner, "minecraft:diamond", 1);
        let expected_five = item_stack(&host.inner, "minecraft:diamond", 5);
        let expected_three = item_stack(&host.inner, "minecraft:diamond", 3);

        let aborted: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(
                ResourceHandler::<ItemResource>::insert(&handler, host, tx, 0, &diamond, 5),
                5
            );
            assert_eq!(host.slot(0), Some(expected_five.clone()));
            // `write_slot` chama `set_changed` imediatamente, dentro da tx.
            assert_eq!(host.set_changed_calls, 1);
            Err(())
        });
        assert_eq!(aborted, Err(()));
        // O slot do BE e' journaled pelo host: o abort externo restaura o
        // inventario (como no Java). Mas o `set_changed` explicito ja notificou
        // e sobrevive ao abort; no Java `onContentsChanged` e' adiado ao root
        // commit e nao roda no abort (P3-3 [API]: sem hook de close).
        assert_eq!(host.slot(0), None);
        assert_eq!(host.set_changed_calls, 1);

        let committed: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(
                ResourceHandler::<ItemResource>::insert(&handler, host, tx, 0, &diamond, 5),
                5
            );
            assert_eq!(host.set_changed_calls, 2);
            Ok(())
        });
        assert_eq!(committed, Ok(()));
        assert_eq!(host.slot(0), Some(expected_five.clone()));
        assert_eq!(host.set_changed_calls, 2);

        let aborted_extract: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(
                ResourceHandler::<ItemResource>::extract(&handler, host, tx, 0, &diamond, 2),
                2
            );
            assert_eq!(host.slot(0), Some(expected_three.clone()));
            assert_eq!(host.set_changed_calls, 3);
            Err(())
        });
        assert_eq!(aborted_extract, Err(()));
        assert_eq!(host.slot(0), Some(expected_five));
        assert_eq!(host.set_changed_calls, 3);

        let committed_extract: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(
                ResourceHandler::<ItemResource>::extract(&handler, host, tx, 0, &diamond, 2),
                2
            );
            Ok(())
        });
        assert_eq!(committed_extract, Ok(()));
        assert_eq!(host.slot(0), Some(expected_three));
        assert_eq!(host.set_changed_calls, 4);
        state::reset(dimension, pos);
    }

    #[test]
    fn item_handler_live_validity_capacity_backing_and_stack_limit() {
        let pos = [978, 64, -978];
        let dimension = "minecraft:overworld";
        let mut host = ItemRollbackHost::new(test_host(), pos);
        state::reset(dimension, pos);
        state::store(dimension, pos, Runtime::default());

        let level = host.inner.level.level();
        let raw = RuntimeItemHandler::new(dimension, pos);
        assert_eq!(
            ResourceHandler::<ItemResource>::size(&raw, &mut host),
            ITEM_SLOTS
        );
        assert_eq!(
            ResourceHandler::<ItemResource>::backing(&raw, &mut host, 0),
            Some(StorageSlot::new(level, pos, 0))
        );
        assert_eq!(
            ResourceHandler::<ItemResource>::backing(&raw, &mut host, ITEM_SLOTS - 1),
            Some(StorageSlot::new(level, pos, ITEM_SLOTS - 1))
        );
        assert_eq!(
            ResourceHandler::<ItemResource>::backing(&raw, &mut host, ITEM_SLOTS),
            None
        );

        let definition = slot_definition(
            "infinity_nexus_multiblock:cap_item_live",
            vec![
                item_slot(
                    "in",
                    ItemSlotRole::Input,
                    Some(ItemFilter::Item {
                        id: "minecraft:diamond".to_string(),
                        key: None,
                    }),
                    16,
                    face(Direction::North),
                    face(Direction::Up),
                ),
                item_slot(
                    "out",
                    ItemSlotRole::Output,
                    None,
                    64,
                    FaceSet::EMPTY,
                    face(Direction::South),
                ),
                item_slot(
                    "both",
                    ItemSlotRole::Storage,
                    None,
                    64,
                    face(Direction::North),
                    face(Direction::South),
                ),
            ],
        );
        let mut runtime = Runtime::default();
        assert!(state::configure(Some(&host), &mut runtime, Some(&definition), pos));
        assert!(runtime.slots_configured);
        state::store(dimension, pos, runtime);

        let handler = RuntimeItemHandler::new(dimension, pos);
        let north = RuntimeItemHandler::with_side(dimension, pos, Some(Direction::North));
        let up = RuntimeItemHandler::with_side(dimension, pos, Some(Direction::Up));
        let south = RuntimeItemHandler::with_side(dimension, pos, Some(Direction::South));
        let diamond = item_resource(&host.inner, "minecraft:diamond", 1);
        let stick = item_resource(&host.inner, "minecraft:stick", 1);

        // Mapeamento de backing por face: Norte [0,2], Cima [0], Sul [1,2].
        assert_eq!(
            ResourceHandler::<ItemResource>::backing(&handler, &mut host, 1),
            Some(StorageSlot::new(level, pos, 1))
        );
        assert_eq!(
            ResourceHandler::<ItemResource>::backing(&handler, &mut host, 3),
            None
        );
        assert_eq!(
            ResourceHandler::<ItemResource>::backing(&north, &mut host, 1),
            Some(StorageSlot::new(level, pos, 2))
        );
        assert_eq!(
            ResourceHandler::<ItemResource>::backing(&up, &mut host, 0),
            Some(StorageSlot::new(level, pos, 0))
        );
        assert_eq!(
            ResourceHandler::<ItemResource>::backing(&up, &mut host, 1),
            None
        );
        assert_eq!(
            ResourceHandler::<ItemResource>::backing(&south, &mut host, 0),
            Some(StorageSlot::new(level, pos, 1))
        );
        assert_eq!(
            ResourceHandler::<ItemResource>::backing(&south, &mut host, 1),
            Some(StorageSlot::new(level, pos, 2))
        );

        // O handler do Java tem max stack fixo (sem setter); reconfigurar e'
        // recusado sem mutar a capacidade nem o slot.
        let stack_limit: Result<bool, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::set_max_stack_size(
                &handler, host, tx, 1,
            ))
        });
        assert_eq!(stack_limit, Ok(false));

        // Slot vazio (sem lado): canPlaceItem valido para diamante no slot de
        // entrada; palito e' recusado pelo filtro (isValid false, capacity 0).
        assert!(ResourceHandler::<ItemResource>::is_valid(
            &handler, &mut host, 0, &diamond
        ));
        assert_eq!(
            ResourceHandler::<ItemResource>::capacity(&handler, &mut host, 0, &stick),
            0
        );
        assert!(!ResourceHandler::<ItemResource>::is_valid(
            &handler, &mut host, 0, &stick
        ));
        assert_eq!(
            ResourceHandler::<ItemResource>::capacity(&handler, &mut host, 0, &diamond),
            64
        );
        // Slot de saida sem face de insercao continua valido para o wrapper
        // vanilla sem lado (isValid nao consulta faces).
        assert!(ResourceHandler::<ItemResource>::is_valid(
            &handler, &mut host, 1, &diamond
        ));

        let inserted: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::insert(
                &handler, host, tx, 0, &diamond, 14,
            ))
        });
        assert_eq!(inserted, Ok(14));
        assert_eq!(host.slot(0).map(|stack| stack.count()), Some(14));
        assert_eq!(host.set_changed_calls, 1);

        // Com 14/16 no slot, isValid/capacity usam a pilha atual (14+1<=16).
        assert!(ResourceHandler::<ItemResource>::is_valid(
            &handler, &mut host, 0, &diamond
        ));
        assert_eq!(
            ResourceHandler::<ItemResource>::capacity(&handler, &mut host, 0, &diamond),
            64
        );
        // Lado Cima (extrai Cima, sem insercao): isValid/capacity delegam ao
        // canPlaceItem vanilla e sao true/64; insert pelo lado ainda e' negado
        // por canPlaceItemThroughFace, sem escrever nem notificar.
        assert!(ResourceHandler::<ItemResource>::is_valid(
            &up, &mut host, 0, &diamond
        ));
        assert_eq!(
            ResourceHandler::<ItemResource>::capacity(&up, &mut host, 0, &diamond),
            64
        );
        let denied: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::insert(
                &up, host, tx, 0, &diamond, 1,
            ))
        });
        assert_eq!(denied, Ok(0));
        assert_eq!(host.slot(0).map(|stack| stack.count()), Some(14));
        assert_eq!(host.set_changed_calls, 1);
        assert_eq!(host.item_writes, 1);

        // Lado Norte insere no slot 0 ate o limite de 16 (2 de 2).
        let inserted: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::insert(
                &north, host, tx, 0, &diamond, 2,
            ))
        });
        assert_eq!(inserted, Ok(2));
        assert_eq!(host.slot(0).map(|stack| stack.count()), Some(16));
        assert_eq!(host.set_changed_calls, 2);

        // Slot cheio no limite 16: canPlaceItem recusa +1 -> isValid false,
        // capacity 0, sem lado e com lado (o wrapper vanilla checa a pilha).
        assert!(!ResourceHandler::<ItemResource>::is_valid(
            &handler, &mut host, 0, &diamond
        ));
        assert_eq!(
            ResourceHandler::<ItemResource>::capacity(&handler, &mut host, 0, &diamond),
            0
        );
        assert!(!ResourceHandler::<ItemResource>::is_valid(
            &up, &mut host, 0, &diamond
        ));
        assert_eq!(
            ResourceHandler::<ItemResource>::capacity(&up, &mut host, 0, &diamond),
            0
        );
        let denied: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::insert(
                &handler, host, tx, 0, &diamond, 1,
            ))
        });
        assert_eq!(denied, Ok(0));
        assert_eq!(host.set_changed_calls, 2);

        // Extracao por Cima (face de extracao) reduz para 15 e notifica.
        let extracted: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::extract(
                &up, host, tx, 0, &diamond, 1,
            ))
        });
        assert_eq!(extracted, Ok(1));
        assert_eq!(host.slot(0).map(|stack| stack.count()), Some(15));
        assert_eq!(host.set_changed_calls, 3);
        assert_eq!(host.item_writes, 3);
        assert!(ResourceHandler::<ItemResource>::is_valid(
            &up, &mut host, 0, &diamond
        ));
        assert_eq!(
            ResourceHandler::<ItemResource>::capacity(&up, &mut host, 0, &diamond),
            64
        );
        // Recurso diferente na extracao nao casa a pilha atual: 0 sem escrita.
        let extracted: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::extract(
                &up, host, tx, 0, &stick, 1,
            ))
        });
        assert_eq!(extracted, Ok(0));
        assert_eq!(host.item_writes, 3);

        // Sem BE o backing nao e' sintetizado.
        host.inner.level.remove_block_entity(pos);
        assert_eq!(
            ResourceHandler::<ItemResource>::backing(&handler, &mut host, 0),
            None
        );
        state::reset(dimension, pos);
    }

    #[test]
    fn item_handler_insert_extract_match_java_phantom_and_in_place_limits() {
        let _ = mod_api::__private::initialize();
        let _world = mod_api::__private::PhaseOwner::scope(
            mod_api::__private::ModPhase::World,
        );
        let pos = [979, 64, -979];
        let dimension = "minecraft:overworld";
        let mut host = ItemRollbackHost::new(test_host(), pos);
        state::reset(dimension, pos);
        let definition = slot_definition(
            "infinity_nexus_multiblock:cap_item_phantom",
            vec![
                item_slot(
                    "in",
                    ItemSlotRole::Input,
                    Some(ItemFilter::Item {
                        id: "minecraft:diamond".to_string(),
                        key: None,
                    }),
                    16,
                    face(Direction::North),
                    face(Direction::Up),
                ),
                item_slot(
                    "out",
                    ItemSlotRole::Output,
                    None,
                    64,
                    FaceSet::EMPTY,
                    face(Direction::South),
                ),
            ],
        );
        let mut runtime = Runtime::default();
        assert!(state::configure(Some(&host), &mut runtime, Some(&definition), pos));
        state::store(dimension, pos, runtime);

        let handler = RuntimeItemHandler::new(dimension, pos);
        let north = RuntimeItemHandler::with_side(dimension, pos, Some(Direction::North));
        let up = RuntimeItemHandler::with_side(dimension, pos, Some(Direction::Up));
        let south = RuntimeItemHandler::with_side(dimension, pos, Some(Direction::South));
        let diamond = item_resource(&host.inner, "minecraft:diamond", 1);
        let stick = item_resource(&host.inner, "minecraft:stick", 1);

        // Slot vazio, limite 16, insercao 32: capacidade 64 -> inserted=32;
        // `setItem` rejeita 32 > 16 -> slot fica vazio, notifica (snapshot
        // EMPTY) e retorna 32 (insercao fantasma do Java).
        let inserted: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::insert(
                &handler, host, tx, 0, &diamond, 32,
            ))
        });
        assert_eq!(inserted, Ok(32));
        assert_eq!(host.slot(0), None);
        assert_eq!(host.set_changed_calls, 1);
        assert_eq!(host.item_writes, 1);

        // Slot vazio, insercao 10 <= 16 (pelo lado Norte, que insere): grava 10.
        let inserted: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::insert(
                &north, host, tx, 0, &diamond, 10,
            ))
        });
        assert_eq!(inserted, Ok(10));
        assert_eq!(host.slot(0).map(|stack| stack.count()), Some(10));
        assert_eq!(host.set_changed_calls, 2);
        assert_eq!(host.item_writes, 2);

        // Lado Sul (sem face de insercao): nega antes do wrapper, sem escrita.
        let denied: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::insert(
                &south, host, tx, 0, &diamond, 1,
            ))
        });
        assert_eq!(denied, Ok(0));
        assert_eq!(host.slot(0).map(|stack| stack.count()), Some(10));
        assert_eq!(host.set_changed_calls, 2);
        assert_eq!(host.item_writes, 2);

        // Nao vazio: inserted = min(20, 64 - 10) = 20; `grow` in place leva a
        // 30 mesmo com limite 16; retorna 20 e grava 30.
        let inserted: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::insert(
                &handler, host, tx, 0, &diamond, 20,
            ))
        });
        assert_eq!(inserted, Ok(20));
        assert_eq!(host.slot(0).map(|stack| stack.count()), Some(30));
        assert_eq!(host.set_changed_calls, 3);
        assert_eq!(host.item_writes, 3);

        // Acima do limite: canPlaceItem recusa +1 (isValid false/capacity 0) e
        // insert retorna 0 sem escrever (com ou sem lado).
        assert!(!ResourceHandler::<ItemResource>::is_valid(
            &handler, &mut host, 0, &diamond
        ));
        assert_eq!(
            ResourceHandler::<ItemResource>::capacity(&handler, &mut host, 0, &diamond),
            0
        );
        assert!(!ResourceHandler::<ItemResource>::is_valid(
            &north, &mut host, 0, &diamond
        ));
        let denied: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::insert(
                &north, host, tx, 0, &diamond, 1,
            ))
        });
        assert_eq!(denied, Ok(0));
        assert_eq!(host.slot(0).map(|stack| stack.count()), Some(30));
        assert_eq!(host.set_changed_calls, 3);
        assert_eq!(host.item_writes, 3);

        // Extract pelo lado Cima: encolhe 30 -> 25 e retorna 5 mesmo acima do
        // limite do slot.
        let extracted: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::extract(
                &up, host, tx, 0, &diamond, 5,
            ))
        });
        assert_eq!(extracted, Ok(5));
        assert_eq!(host.slot(0).map(|stack| stack.count()), Some(25));
        assert_eq!(host.set_changed_calls, 4);
        assert_eq!(host.item_writes, 4);

        // Item diferente: insert/extract no-op, sem escrita/notificacao.
        let denied: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::insert(
                &handler, host, tx, 0, &stick, 1,
            ))
        });
        assert_eq!(denied, Ok(0));
        let denied: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::extract(
                &handler, host, tx, 0, &stick, 1,
            ))
        });
        assert_eq!(denied, Ok(0));
        assert_eq!(host.slot(0).map(|stack| stack.count()), Some(25));
        assert_eq!(host.set_changed_calls, 4);
        assert_eq!(host.item_writes, 4);

        // Extract total: esvazia o slot e retorna 25.
        let extracted: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::extract(
                &handler, host, tx, 0, &diamond, 99,
            ))
        });
        assert_eq!(extracted, Ok(25));
        assert_eq!(host.slot(0), None);
        assert_eq!(host.set_changed_calls, 5);
        assert_eq!(host.item_writes, 5);

        // Capacidade vanilla `min(64, max stack do item)` mesmo com slot de
        // limite 64: um item com `max_stack_size=16` so recebe 16 por insercao.
        let mut stack16 = item_stack(&host.inner, "minecraft:diamond", 1);
        let mut patch = Compound::new();
        patch.insert(
            "minecraft:max_stack_size".into(),
            mod_api::Tag::Int(16),
        );
        stack16.set_components(patch).expect("patch valido");
        let limited = ItemResource::of(&stack16);
        assert_eq!(item_capacity(&host, &limited), 16);
        let inserted: Result<u32, ()> = host.transaction(|host, tx| {
            Ok(ResourceHandler::<ItemResource>::insert(
                &handler, host, tx, 1, &limited, 20,
            ))
        });
        assert_eq!(inserted, Ok(16));
        assert_eq!(host.slot(1).map(|stack| stack.count()), Some(16));
        // Slot 1 (limite 64, sem filtro) recebeu so 16 = max stack do item.
        assert_eq!(host.set_changed_calls, 6);
        assert_eq!(host.item_writes, 6);
        state::reset(dimension, pos);
    }

    #[test]
    fn bundled_member_blocks_match_definitions() {
        use mod_api::serde_json::Value;

        let dir = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/data/infinity_nexus_multiblock/multiblock"
        );
        let mut blocks = std::collections::BTreeSet::new();
        let mut files = 0usize;
        for entry in std::fs::read_dir(dir).expect("diretorio de definicoes") {
            let path = entry.expect("entrada").path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            files += 1;
            let text = std::fs::read_to_string(&path).expect("ler definicao");
            let json: Value =
                mod_api::serde_json::from_str(&text).expect("definicao e' JSON valido");
            let Some(matchers) = json
                .get("pattern")
                .and_then(|pattern| pattern.get("matchers"))
                .and_then(Value::as_object)
            else {
                continue;
            };
            for (symbol, matcher) in matchers {
                let id = match matcher {
                    Value::String(id) => id.as_str(),
                    Value::Object(map) => map
                        .get("block")
                        .and_then(Value::as_str)
                        .unwrap_or_else(|| {
                            panic!(
                                "matcher {symbol} sem 'block' em {}",
                                path.display()
                            )
                        }),
                    other => panic!(
                        "matcher {symbol} com formato inesperado ({other}) em {}",
                        path.display()
                    ),
                };
                assert!(
                    !id.starts_with('#'),
                    "matcher por tag inesperado {id} em {}",
                    path.display()
                );
                if id.starts_with("minecraft:") {
                    blocks.insert(id.to_string());
                } else {
                    assert!(
                        id.starts_with("forbidden_arcanus:"),
                        "matcher inesperado {id} em {}",
                        path.display()
                    );
                }
            }
        }
        assert!(files >= 8, "esperava varias definicoes, achou {files}");
        let expected: Vec<String> =
            BUNDLED_MEMBER_BLOCKS.iter().map(|id| (*id).to_string()).collect();
        let actual: Vec<String> = blocks.into_iter().collect();
        assert_eq!(actual, expected);
        assert_eq!(expected.len(), 55);
        let mut sorted = expected.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted, expected);
        assert!(
            !BUNDLED_MEMBER_BLOCKS
                .iter()
                .any(|id| UNREGISTERED_MEMBER_BLOCKS.contains(id)),
            "listas de membros registrados e ignorados nao podem se sobrepor"
        );
    }

    #[test]
    fn unregistered_member_blocks_match_definitions() {
        use mod_api::serde_json::Value;

        let dir = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/data/infinity_nexus_multiblock/multiblock"
        );
        let mut skipped = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir(dir).expect("diretorio de definicoes") {
            let path = entry.expect("entrada").path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("ler definicao");
            let json: Value =
                mod_api::serde_json::from_str(&text).expect("definicao e' JSON valido");
            let Some(matchers) = json
                .get("pattern")
                .and_then(|pattern| pattern.get("matchers"))
                .and_then(Value::as_object)
            else {
                continue;
            };
            for (symbol, matcher) in matchers {
                let id = match matcher {
                    Value::String(id) => id.as_str(),
                    Value::Object(map) => map
                        .get("block")
                        .and_then(Value::as_str)
                        .unwrap_or_else(|| {
                            panic!("matcher {symbol} sem 'block' em {}", path.display())
                        }),
                    other => panic!(
                        "matcher {symbol} com formato inesperado ({other}) em {}",
                        path.display()
                    ),
                };
                if !id.starts_with("minecraft:") {
                    skipped.insert(id.to_string());
                }
            }
        }
        let expected: Vec<String> = UNREGISTERED_MEMBER_BLOCKS
            .iter()
            .map(|id| (*id).to_string())
            .collect();
        let actual: Vec<String> = skipped.into_iter().collect();
        assert_eq!(actual, expected);
        assert_eq!(expected.len(), 7);
        let mut sorted = expected.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted, expected, "UNREGISTERED_MEMBER_BLOCKS deve ser ordenado e unico");
        assert!(expected
            .iter()
            .all(|id| id.starts_with("forbidden_arcanus:")));
    }
}
