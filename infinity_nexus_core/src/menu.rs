//! Menus de maquinas: layout de slots e regras de slot (NeoForge:
//! `screen/BaseAbstractContainerMenu` e o papel de `Slot`/`AbstractContainerMenu`).
//!
//! No Horizon um menu de bloco e declarado pelo content mod (`menu/<nome>.json`
//! com `slots`, `data_slots` e `results`) e o bloco aponta para ele; o menu
//! guarda os slots do container e depois os 36 do jogador (27 do inventario +
//! 9 da hotbar). O cliente recebe a geometria pelo hook `screen` do
//! `BlockEntityPart` (um `Screen`) e desenha pelo `screen_draw`; as regras de
//! slot vem de um `MenuPart` (`menu_slot_rules`, `menu_slot_pickup` e
//! `menu_still_valid`).
//!
//! Mapeamento do Java:
//! - `addPlayerInventory`/`addPlayerHotbar` do `BaseAbstractContainerMenu`:
//!   no Horizon o inventario do jogador e posicionado pelo proprio `Screen`
//!   (`inventory_x`/`inventory_y`, padrao 8/84; a hotbar fica 58 abaixo, em
//!   142), e `Screen.slots` lista so os slots do container, na ordem do
//!   container. `player_inventory_position` e `player_hotbar_position` dao as
//!   mesmas coordenadas para quem precisa desenhar algo ao lado deles.
//! - `stillValid`: o Java devolve `player instanceof ServerPlayer` (sempre
//!   `true` no servidor); `MachineMenuPart::menu_still_valid` mantem o menu
//!   valido do mesmo jeito. Diferenca do motor: um menu cujo block entity
//!   sumiu fecha sem perguntar.
//! - `quickMoveStack`: nao e hook de `MenuPart` no Horizon (e de
//!   `BlockEntityPart::menu_quick_move`, por bloco). O roteamento padrao do
//!   jogo ja equivale ao do Java: shift-click num slot do container vai para o
//!   inventario do jogador; shift-click no inventario do jogador vai para o
//!   primeiro slot do container que aceita a pilha (nunca para um slot
//!   `results` do content mod), e um slot que recusa a pilha em
//!   `menu_slot_rules` nunca e preenchido. A diferenca de indices (no Java a
//!   hotbar vem primeiro, 0-8, o inventario 9-35 e o bloco 36+) fica escondida
//!   pelos hooks `menu_slot_rules`/`menu_slot_pickup`, que indexam o slot
//!   dentro do proprio container (`event.container == MenuContainer::Main`,
//!   `event.slot` = indice no container).
//! - `RestrictiveSlot`/filhas: ver `slots.rs` (`SlotPolicy`).
//!
//! Registro: `registrar.menu_part("mod:menu", MachineMenuPart::new(handler, policies))`.

use mod_api::{
    Host, LoopContext, MenuContainer, MenuPart, MenuSlotPickupEvent, MenuSlotRulesEvent,
    MenuStillValidEvent, Screen, ScreenSlot,
};

use crate::handler::RestrictedItemStackHandler;
use crate::slots::SlotPolicy;

/// Slots da hotbar do jogador (`BaseAbstractContainerMenu.HOTBAR_SLOT_COUNT`).
pub const HOTBAR_SLOT_COUNT: usize = 9;
/// Linhas do inventario principal (`BaseAbstractContainerMenu.PLAYER_INVENTORY_ROW_COUNT`).
pub const PLAYER_INVENTORY_ROW_COUNT: usize = 3;
/// Colunas do inventario do jogador (`BaseAbstractContainerMenu.PLAYER_INVENTORY_COLUMN_COUNT`).
pub const PLAYER_INVENTORY_COLUMN_COUNT: usize = 9;
/// Slots do inventario principal (sem a hotbar): 3 x 9.
pub const PLAYER_INVENTORY_SLOT_COUNT: usize =
    PLAYER_INVENTORY_ROW_COUNT * PLAYER_INVENTORY_COLUMN_COUNT;
/// Slots do inventario inteiro do jogador: 27 + 9 (`BaseAbstractContainerMenu.VANILLA_SLOT_COUNT`).
pub const VANILLA_SLOT_COUNT: usize = HOTBAR_SLOT_COUNT + PLAYER_INVENTORY_SLOT_COUNT;
/// Distancia entre slots em pixels de GUI.
pub const SLOT_SIZE: f32 = 18.0;
/// Coluna esquerda do inventario do jogador (vanilla: 8).
pub const PLAYER_INVENTORY_X: f32 = 8.0;
/// Y da primeira linha do inventario do jogador (vanilla: 84).
pub const PLAYER_INVENTORY_Y: f32 = 84.0;
/// Y da hotbar: 58 abaixo do inventario (vanilla: 142).
pub const HOTBAR_Y: f32 = 142.0;
/// Distancia entre a primeira linha do inventario e a hotbar (`58`).
pub const HOTBAR_OFFSET_Y: f32 = HOTBAR_Y - PLAYER_INVENTORY_Y;
/// Largura padrao de uma tela de container vanilla.
pub const VANILLA_SCREEN_WIDTH: f32 = 176.0;
/// Altura padrao de uma tela de container vanilla.
pub const VANILLA_SCREEN_HEIGHT: f32 = 166.0;

/// Posicao do slot `(row, column)` do inventario principal do jogador:
/// `(8 + column * 18, 84 + row * 18)`, como `BaseAbstractContainerMenu.addPlayerInventory`.
pub fn player_inventory_position(row: usize, column: usize) -> [f32; 2] {
    [
        PLAYER_INVENTORY_X + column as f32 * SLOT_SIZE,
        PLAYER_INVENTORY_Y + row as f32 * SLOT_SIZE,
    ]
}

/// Posicao do slot `column` da hotbar: `(8 + column * 18, 142)`, como
/// `BaseAbstractContainerMenu.addPlayerHotbar`.
pub fn player_hotbar_position(column: usize) -> [f32; 2] {
    [
        PLAYER_INVENTORY_X + column as f32 * SLOT_SIZE,
        HOTBAR_Y,
    ]
}

/// `ScreenSlot` na posicao `(x, y)` sem icone de slot vazio (`Slot.getNoItemIcon`).
pub fn screen_slot(x: f32, y: f32) -> ScreenSlot {
    ScreenSlot {
        position: [x, y],
        ..ScreenSlot::default()
    }
}

/// `ScreenSlot` na posicao `(x, y)` com o sprite de GUI `icon` desenhado 16x16
/// quando o slot esta vazio (por exemplo `mymod:container/slot/upgrade`).
pub fn screen_slot_with_icon(x: f32, y: f32, icon: impl Into<String>) -> ScreenSlot {
    ScreenSlot {
        position: [x, y],
        no_item_icon: Some(icon.into()),
        ..ScreenSlot::default()
    }
}

/// `Screen` de uma maquina: tamanho do painel, os slots do container (na ordem
/// do container; `None` esconde o slot) e o inventario do jogador na posicao
/// vanilla (`inventory_x = 8`, `inventory_y = 84`, hotbar 58 abaixo).
pub fn machine_screen(width: f32, height: f32, slots: Vec<Option<ScreenSlot>>) -> Screen {
    machine_screen_at(width, height, slots, PLAYER_INVENTORY_X, PLAYER_INVENTORY_Y)
}

/// `Screen` de uma maquina com o inventario do jogador em outra posicao
/// (equivalente a chamar `addPlayerInventory`/`addPlayerHotbar` com outros x/y).
pub fn machine_screen_at(
    width: f32,
    height: f32,
    slots: Vec<Option<ScreenSlot>>,
    inventory_x: f32,
    inventory_y: f32,
) -> Screen {
    Screen {
        width,
        height,
        slots,
        inventory_x,
        inventory_y,
        ..Screen::default()
    }
}

/// `MenuPart` de uma maquina: o handler restrito da maquina mais a politica de
/// cada slot do container, na ordem dos slots.
///
/// - `menu_slot_rules`: para `MenuContainer::Main` e indice em range, aplica
///   `SlotPolicy::apply_slot_rules` (recusa em `may_place` e limite em
///   `max_stack`); slots sem politica ficam como o jogo decidir.
/// - `menu_slot_pickup`: o mesmo mapeamento para `SlotPolicy::apply_pickup`.
/// - `menu_still_valid`: `event.valid = true` (`stillValid` do
///   `BaseAbstractContainerMenu`: `player instanceof ServerPlayer`).
///
/// `quickMoveStack` nao e portado como hook (ver o doc do modulo: o
/// roteamento padrao do Horizon equivale ao do Java).
#[derive(Clone)]
pub struct MachineMenuPart {
    handler: RestrictedItemStackHandler,
    slot_policies: Vec<Option<SlotPolicy>>,
}

impl MachineMenuPart {
    /// Parte com uma politica por slot do container, na ordem dos slots.
    pub fn new(handler: RestrictedItemStackHandler, slot_policies: Vec<SlotPolicy>) -> Self {
        Self {
            handler,
            slot_policies: slot_policies.into_iter().map(Some).collect(),
        }
    }

    /// Parte sem politicas (todos os slots do container ficam com o
    /// comportamento padrao do jogo); adicione as politicas com
    /// `with_slot_policy`.
    pub fn empty(handler: RestrictedItemStackHandler) -> Self {
        Self {
            handler,
            slot_policies: Vec::new(),
        }
    }

    /// Define a politica do slot `slot` (cresce a lista com `None` se preciso).
    pub fn with_slot_policy(mut self, slot: usize, policy: SlotPolicy) -> Self {
        self.set_slot_policy(slot, policy);
        self
    }

    /// Define a politica do slot `slot` (cresce a lista com `None` se preciso).
    pub fn set_slot_policy(&mut self, slot: usize, policy: SlotPolicy) {
        if slot >= self.slot_policies.len() {
            self.slot_policies.resize(slot + 1, None);
        }
        self.slot_policies[slot] = Some(policy);
    }

    /// O handler restrito da maquina.
    pub fn handler(&self) -> &RestrictedItemStackHandler {
        &self.handler
    }

    /// A politica do slot `slot`, se houver.
    pub fn slot_policy(&self, slot: usize) -> Option<SlotPolicy> {
        self.slot_policies.get(slot).copied().flatten()
    }

    /// As politicas por slot (indice = slot do container).
    pub fn slot_policies(&self) -> &[Option<SlotPolicy>] {
        &self.slot_policies
    }

    fn policy_for(&self, container: MenuContainer, slot: usize) -> Option<SlotPolicy> {
        if container != MenuContainer::Main {
            return None;
        }
        self.slot_policy(slot)
    }
}

#[mod_api::horizon_part]
impl MenuPart for MachineMenuPart {
    fn menu_slot_rules(&self, host: &dyn Host, event: &mut MenuSlotRulesEvent<'_>) {
        let Some(policy) = self.policy_for(event.container, event.slot) else {
            return;
        };
        policy.apply_slot_rules(host, event, &self.handler);
    }

    fn menu_slot_pickup(&self, _host: &dyn Host, event: &mut MenuSlotPickupEvent<'_>) {
        let Some(policy) = self.policy_for(event.container, event.slot) else {
            return;
        };
        policy.apply_pickup(event);
    }

    fn menu_still_valid(&self, _context: &dyn LoopContext, event: &mut MenuStillValidEvent<'_>) {
        event.valid = true;
    }
}
