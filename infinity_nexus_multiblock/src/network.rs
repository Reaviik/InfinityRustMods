//! Payloads de rede do controlador (`SetSlotLockPayload`, `SetFluidSlotTankPayload`,
//! `TankInteractPayload` e `MultiblockExportPayload` do Java, 9.22/9.24/9.33).
//!
//! Os tres primeiros sao C2S: o jogador clica no pin de um slot `INPUT`, escolhe
//! um tanque de slot `FLUID` ou clica num tanque com o cursor. O servidor valida
//! que o jogador esta com o menu do controlador aberto no controlador certo e
//! ainda valido (`MultiblockMenu.stillValid`, raio 32) e aplica a acao
//! correspondente (`setSlotLocked`, `setFluidSlotTank`, `interactWithTank`).
//!
//! `MultiblockExportPayload` e `MultiblockBlockedHighlightPayload` sao S2C: o
//! primeiro, no Java (cliente), poe o JSON exportado na area de transferencia
//! (no wasm nao ha acesso a clipboard, entao o handler mostra uma linha
//! clicavel no chat com `TextClick::CopyToClipboard`); o segundo entrega as
//! posicoes bloqueadas da montagem ao `highlights` do cliente (9.34).
//!
//! No singleplayer/`Acting` local `PlayerRef::container_menu` pode devolver
//! `None`; por isso a abertura do menu grava uma sessao (`record_menu_session`)
//! removida em `menu_closed`, usada como fallback da validacao.
//!
//! `player_container_menu` tambem recusa menus com slots ocultos; o menu do
//! controlador tem 54 slots de BE e oculta os que ficam fora do layout (o
//! `MultiblockMenu` Java so adiciona os slots do layout), entao no servidor
//! `container_menu`/`MenuRef` fica indisponivel para ele. Sem `MenuRef` nao ha
//! `ItemPlace::PlayerCursor` para ler/mover o cursor no `TankInteractPayload`:
//! o payload valida menu/sessao/distancia, mas a interacao com o tanque e'
//! pulada com warn (o cliente ainda testa o cursor por `screen_menu` e envia o
//! payload como no Java). API necessaria: `MenuRef` server-side para menu de BE
//! com slots ocultos (ou `ItemPlace` de cursor por `PlayerRef`) e hooks de
//! slot de menu de BE (ver P2-6).

use std::collections::HashMap;
use std::sync::Mutex;

use crate::payload_tokens::TokenSlot;
use mod_api::text::{TextClick, TextStyle};
use mod_api::{
    BlockEntityRef, ClientHost, Host, ItemStack, LevelRef, MenuRef, MenuSlotBacking,
    PayloadAccepted, PayloadId, PayloadSendError, PlayerRef, Registrar, ServerHost, Text,
    ToClient, ToServer,
};

/// Id do payload (`InfinityNexusMultiblock.MOD_ID` + `set_slot_lock`).
pub const SET_SLOT_LOCK_ID: &str = "infinity_nexus_multiblock:set_slot_lock";
/// Id do payload `set_fluid_slot_tank`.
pub const SET_FLUID_SLOT_TANK_ID: &str = "infinity_nexus_multiblock:set_fluid_slot_tank";
/// Id do payload `tank_interact`.
pub const TANK_INTERACT_ID: &str = "infinity_nexus_multiblock:tank_interact";
/// Limite de caracteres do id do tanque no codec Java (`readUtf(128)`).
pub const TANK_ID_MAX_CHARS: usize = 128;

/// `SetSlotLockPayload(BlockPos pos, int slotIndex, boolean locked)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, mod_api::PayloadCodec)]
pub struct SetSlotLockPayload {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub slot_index: i32,
    pub locked: bool,
}

impl SetSlotLockPayload {
    pub fn new(pos: [i32; 3], slot_index: i32, locked: bool) -> Self {
        Self {
            x: pos[0],
            y: pos[1],
            z: pos[2],
            slot_index,
            locked,
        }
    }

    pub fn pos(&self) -> [i32; 3] {
        [self.x, self.y, self.z]
    }
}

/// `SetFluidSlotTankPayload(BlockPos pos, int slotIndex, int tankIndex)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, mod_api::PayloadCodec)]
pub struct SetFluidSlotTankPayload {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub slot_index: i32,
    pub tank_index: i32,
}

impl SetFluidSlotTankPayload {
    pub fn new(pos: [i32; 3], slot_index: i32, tank_index: i32) -> Self {
        Self {
            x: pos[0],
            y: pos[1],
            z: pos[2],
            slot_index,
            tank_index,
        }
    }

    pub fn pos(&self) -> [i32; 3] {
        [self.x, self.y, self.z]
    }
}

/// `TankInteractPayload(BlockPos pos, String tankId)`.
#[derive(Clone, Debug, PartialEq, Eq, mod_api::PayloadCodec)]
pub struct TankInteractPayload {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub tank_id: String,
}

impl TankInteractPayload {
    pub fn new(pos: [i32; 3], tank_id: impl Into<String>) -> Self {
        Self {
            x: pos[0],
            y: pos[1],
            z: pos[2],
            tank_id: tank_id.into(),
        }
    }

    pub fn pos(&self) -> [i32; 3] {
        [self.x, self.y, self.z]
    }
}

/// Id do payload clientbound `multiblock_export` (`MultiblockExportPayload`).
pub const EXPORT_ID: &str = "infinity_nexus_multiblock:multiblock_export";
/// `MultiblockExportPayload.MAX_JSON_LENGTH`: limite em unidades UTF-16 do
/// `readUtf(MAX_JSON_LENGTH)`/`writeUtf(json, MAX_JSON_LENGTH)` do Java.
pub const EXPORT_MAX_JSON_LENGTH: usize = 1_048_576;
/// Abaixo de `PAYLOAD_MAX_STRING_BYTES` (4096) com folga, como no sync das
/// definicoes: o codec tipado do Horizon limita cada `String`.
const EXPORT_CHUNK_BYTES: usize = 3800;

/// `MultiblockExportPayload(String json)`: o JSON do exportador quebrado em
/// partes para caber no limite de `String` do codec tipado do Horizon.
#[derive(Clone, Debug, PartialEq, Eq, mod_api::PayloadCodec)]
pub struct MultiblockExportPayload {
    chunks: Vec<String>,
}

impl MultiblockExportPayload {
    pub fn from_json(json: &str) -> Self {
        Self {
            chunks: split_export_chunks(json, EXPORT_CHUNK_BYTES),
        }
    }

    pub fn join(&self) -> String {
        let mut out = String::new();
        for chunk in &self.chunks {
            out.push_str(chunk);
        }
        out
    }

    pub fn total_bytes(&self) -> usize {
        self.chunks.iter().map(String::len).sum()
    }

    /// `String.length()` do Java: unidades UTF-16 (par substituto conta 2).
    pub fn utf16_len(&self) -> usize {
        self.chunks
            .iter()
            .map(|chunk| chunk.encode_utf16().count())
            .sum()
    }

    /// `json.length() > MAX_JSON_LENGTH`.
    pub fn exceeds_limit(&self) -> bool {
        self.utf16_len() > EXPORT_MAX_JSON_LENGTH
    }
}

fn split_export_chunks(text: &str, max_bytes: usize) -> Vec<String> {
    if text.len() <= max_bytes {
        return vec![text.to_string()];
    }
    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < text.len() {
        let mut end = (start + max_bytes).min(text.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            // Um unico caractere maior que o limite nao cabe; avanca um char.
            end = text[start..]
                .char_indices()
                .nth(1)
                .map(|(index, _)| start + index)
                .unwrap_or(text.len());
        }
        chunks.push(text[start..end].to_string());
        start = end;
    }
    chunks
}

/// Id do payload clientbound `multiblock_blocked_highlight`.
pub const BLOCKED_HIGHLIGHT_ID: &str = "infinity_nexus_multiblock:multiblock_blocked_highlight";
/// `MultiblockBlockedHighlightPayload.MAX_POSITIONS`.
pub const BLOCKED_HIGHLIGHT_MAX_POSITIONS: usize = 512;

/// `MultiblockBlockedHighlightPayload(Identifier dimension, BlockPos controller,
/// List<BlockPos> positions, long durationMillis)`: as posicoes vao achatadas em
/// `[x, y, z, ...]` (`Vec<i32>`) e limitadas a 512 no construtor/decode, como
/// no compact constructor e no `CODEC` do Java.
#[derive(Clone, Debug, PartialEq, Eq, mod_api::PayloadCodec)]
pub struct MultiblockBlockedHighlightPayload {
    pub dimension: String,
    pub controller_x: i32,
    pub controller_y: i32,
    pub controller_z: i32,
    pub positions: Vec<i32>,
    pub duration_millis: i64,
}

impl MultiblockBlockedHighlightPayload {
    pub fn new(
        dimension: impl Into<String>,
        controller: [i32; 3],
        positions: &[[i32; 3]],
        duration_millis: i64,
    ) -> Self {
        let mut flat = Vec::new();
        for position in positions.iter().take(BLOCKED_HIGHLIGHT_MAX_POSITIONS) {
            flat.extend_from_slice(position);
        }
        flat.shrink_to_fit();
        Self {
            dimension: dimension.into(),
            controller_x: controller[0],
            controller_y: controller[1],
            controller_z: controller[2],
            positions: flat,
            duration_millis,
        }
    }

    pub fn controller(&self) -> [i32; 3] {
        [self.controller_x, self.controller_y, self.controller_z]
    }

    /// Posicoes decodificadas, no maximo `MAX_POSITIONS` (o excedente e' lido e
    /// descartado como no loop do codec Java).
    pub fn positions(&self) -> Vec<[i32; 3]> {
        self.positions
            .chunks_exact(3)
            .take(BLOCKED_HIGHLIGHT_MAX_POSITIONS)
            .map(|chunk| [chunk[0], chunk[1], chunk[2]])
            .collect()
    }
}

/// Id do payload clientbound `booster_highlight`.
pub const BOOSTER_HIGHLIGHT_ID: &str = "infinity_nexus_multiblock:booster_highlight";
/// Id do payload serverbound `request_booster_highlight`.
pub const REQUEST_BOOSTER_HIGHLIGHT_ID: &str =
    "infinity_nexus_multiblock:request_booster_highlight";
/// `BoosterHighlightPayload.MAX_POSITIONS`.
pub const BOOSTER_HIGHLIGHT_MAX_POSITIONS: usize = 512;
/// `BoosterHighlightPayload.DURATION_MILLIS`.
pub const BOOSTER_HIGHLIGHT_DURATION_MILLIS: i64 = 10_000;

/// `BoosterHighlightPayload(Identifier dimension, BlockPos controller,
/// List<BlockPos> positions, long durationMillis)`: mesmos campos/cortes do
/// `MultiblockBlockedHighlightPayload` (512 posicoes no construtor/decode).
#[derive(Clone, Debug, PartialEq, Eq, mod_api::PayloadCodec)]
pub struct BoosterHighlightPayload {
    pub dimension: String,
    pub controller_x: i32,
    pub controller_y: i32,
    pub controller_z: i32,
    pub positions: Vec<i32>,
    pub duration_millis: i64,
}

impl BoosterHighlightPayload {
    pub fn new(
        dimension: impl Into<String>,
        controller: [i32; 3],
        positions: &[[i32; 3]],
        duration_millis: i64,
    ) -> Self {
        let mut flat = Vec::new();
        for position in positions.iter().take(BOOSTER_HIGHLIGHT_MAX_POSITIONS) {
            flat.extend_from_slice(position);
        }
        flat.shrink_to_fit();
        Self {
            dimension: dimension.into(),
            controller_x: controller[0],
            controller_y: controller[1],
            controller_z: controller[2],
            positions: flat,
            duration_millis,
        }
    }

    pub fn controller(&self) -> [i32; 3] {
        [self.controller_x, self.controller_y, self.controller_z]
    }

    pub fn positions(&self) -> Vec<[i32; 3]> {
        self.positions
            .chunks_exact(3)
            .take(BOOSTER_HIGHLIGHT_MAX_POSITIONS)
            .map(|chunk| [chunk[0], chunk[1], chunk[2]])
            .collect()
    }
}

/// `RequestBoosterHighlightPayload(BlockPos pos)`: o cliente pede ao servidor
/// as posicoes `upgradeMembers` do controlador aberto.
#[derive(Clone, Copy, Debug, PartialEq, Eq, mod_api::PayloadCodec)]
pub struct RequestBoosterHighlightPayload {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl RequestBoosterHighlightPayload {
    pub fn new(pos: [i32; 3]) -> Self {
        Self {
            x: pos[0],
            y: pos[1],
            z: pos[2],
        }
    }

    pub fn pos(&self) -> [i32; 3] {
        [self.x, self.y, self.z]
    }
}

/// Id do payload serverbound `set_world_items_enabled`.
pub const SET_WORLD_ITEMS_ENABLED_ID: &str = "infinity_nexus_multiblock:set_world_items_enabled";
/// Id do payload clientbound `world_item_sync`.
pub const WORLD_ITEM_SYNC_ID: &str = "infinity_nexus_multiblock:world_item_sync";
/// `WorldItemSyncPayload.MAX_SYNCED_SLOTS`.
pub const WORLD_ITEM_MAX_SYNCED_SLOTS: usize = 64;
/// Abaixo de `PAYLOAD_MAX_STRING_BYTES` (4096) com folga: cada chunk do JSON
/// dos stacks no codec tipado do Horizon.
const WORLD_ITEM_STACK_CHUNK_BYTES: usize = 3800;

/// `SetWorldItemsEnabledPayload(BlockPos pos, boolean enabled)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, mod_api::PayloadCodec)]
pub struct SetWorldItemsEnabledPayload {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub enabled: bool,
}

impl SetWorldItemsEnabledPayload {
    pub fn new(pos: [i32; 3], enabled: bool) -> Self {
        Self {
            x: pos[0],
            y: pos[1],
            z: pos[2],
            enabled,
        }
    }

    pub fn pos(&self) -> [i32; 3] {
        [self.x, self.y, self.z]
    }
}

/// `WorldItemSyncPayload(BlockPos pos, boolean formed, boolean enabled,
/// boolean processing, int progress, int maxProgress, List<SlotStack> slots)`.
///
/// No Horizon o `ItemStack` opcional e' transportado como JSON vanilla
/// (`ItemsHost::item_to_json`/`item_from_json`, `{}` = vazio). Os JSONs sao
/// emoldurados como `[len decimal][:][json]` em sequencia e quebrados em
/// chunks de ate 3800 bytes para caber no limite de `String` do codec
/// tipado; `slot_indices` e os stacks decodificados sao paralelos.
#[derive(Clone, Debug, PartialEq, Eq, mod_api::PayloadCodec)]
pub struct WorldItemSyncPayload {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub formed: bool,
    pub enabled: bool,
    pub processing: bool,
    pub progress: i32,
    pub max_progress: i32,
    pub slot_indices: Vec<i32>,
    pub stack_chunks: Vec<String>,
}

impl WorldItemSyncPayload {
    /// Construtor com pares `(slotIndex, json do stack)`; corta em 64 como o
    /// `MAX_SYNCED_SLOTS` do Java.
    pub fn new(
        pos: [i32; 3],
        formed: bool,
        enabled: bool,
        processing: bool,
        progress: i32,
        max_progress: i32,
        slots: Vec<(i32, String)>,
    ) -> Self {
        let mut slot_indices = Vec::new();
        let mut jsons = Vec::new();
        for (slot_index, json) in slots.into_iter().take(WORLD_ITEM_MAX_SYNCED_SLOTS) {
            slot_indices.push(slot_index);
            jsons.push(json);
        }
        let stack_chunks = if jsons.is_empty() {
            Vec::new()
        } else {
            split_export_chunks(
                &encode_stack_frames(&jsons),
                WORLD_ITEM_STACK_CHUNK_BYTES,
            )
        };
        Self {
            x: pos[0],
            y: pos[1],
            z: pos[2],
            formed,
            enabled,
            processing,
            progress,
            max_progress,
            slot_indices,
            stack_chunks,
        }
    }

    pub fn pos(&self) -> [i32; 3] {
        [self.x, self.y, self.z]
    }

    /// Monta o payload a partir do snapshot do controller usando um encoder
    /// injetavel para os stacks nao vazios (`None` vira `{}` sem chamar o
    /// encoder).
    pub fn from_snapshot_with<F>(
        pos: [i32; 3],
        snapshot: &crate::world_item_controller::WorldItemSyncSnapshot,
        mut encode_stack: F,
    ) -> Self
    where
        F: FnMut(&ItemStack) -> String,
    {
        let slots = snapshot
            .slots
            .iter()
            .take(WORLD_ITEM_MAX_SYNCED_SLOTS)
            .map(|(slot_index, stack)| {
                let json = match stack {
                    Some(stack) => encode_stack(stack),
                    None => "{}".to_string(),
                };
                (*slot_index, json)
            })
            .collect();
        Self::new(
            pos,
            snapshot.formed,
            snapshot.enabled,
            snapshot.processing,
            snapshot.progress,
            snapshot.max_progress,
            slots,
        )
    }

    /// `from_snapshot` ligado a `ItemsHost::item_to_json` do host. Falha de
    /// codificacao vira stack vazio (`{}`) com log, como fallback ao
    /// `ItemStack.OPTIONAL_STREAM_CODEC` do Java.
    pub fn from_snapshot(
        host: &dyn Host,
        pos: [i32; 3],
        snapshot: &crate::world_item_controller::WorldItemSyncSnapshot,
    ) -> Self {
        Self::from_snapshot_with(pos, snapshot, |stack| {
            match host.item_to_json(Some(stack)) {
                Ok(json) => json,
                Err(error) => {
                    log::error!("world_item_sync: failed to encode item stack as JSON: {error:?}");
                    "{}".to_string()
                }
            }
        })
    }

    /// Decodifica os slots (`slotIndex`, stack) com um decoder injetavel para
    /// os JSONs nao vazios; corta em 64 como o decode Java. Devolve `None`
    /// quando o framing ou algum item e' invalido (o handler nao roda, como o
    /// codec Java que recusa o corpo).
    pub fn decoded_slots_with<F, E>(
        &self,
        mut from_json: F,
    ) -> Option<Vec<(i32, Option<ItemStack>)>>
    where
        F: FnMut(&str) -> Result<Option<ItemStack>, E>,
        E: std::fmt::Debug,
    {
        let mut text = String::new();
        for chunk in &self.stack_chunks {
            text.push_str(chunk);
        }
        let jsons = decode_stack_frames(&text)?;
        if jsons.len() != self.slot_indices.len() {
            return None;
        }
        let mut decoded = Vec::new();
        for (slot_index, json) in self
            .slot_indices
            .iter()
            .zip(jsons.iter())
            .take(WORLD_ITEM_MAX_SYNCED_SLOTS)
        {
            let stack = if json == "{}" {
                None
            } else {
                match from_json(json) {
                    Ok(stack) => stack,
                    Err(error) => {
                        log::error!(
                            "world_item_sync: failed to decode item stack JSON: {error:?}"
                        );
                        return None;
                    }
                }
            };
            decoded.push((*slot_index, stack));
        }
        Some(decoded)
    }
}

/// Framing `[len decimal][:][json]` concatenado de cada stack.
fn encode_stack_frames(jsons: &[String]) -> String {
    let mut out = String::new();
    for json in jsons {
        out.push_str(&json.len().to_string());
        out.push(':');
        out.push_str(json);
    }
    out
}

fn decode_stack_frames(text: &str) -> Option<Vec<String>> {
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let mut out = Vec::new();
    while pos < bytes.len() {
        let colon = bytes[pos..].iter().position(|&byte| byte == b':')? + pos;
        if colon == pos {
            return None;
        }
        let length_text = std::str::from_utf8(&bytes[pos..colon]).ok()?;
        if !length_text.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let length: usize = length_text.parse().ok()?;
        let start = colon + 1;
        let end = start.checked_add(length)?;
        if end > bytes.len() {
            return None;
        }
        let json = std::str::from_utf8(&bytes[start..end]).ok()?;
        out.push(json.to_string());
        pos = end;
    }
    Some(out)
}

static SET_SLOT_LOCK_TOKEN: TokenSlot<ToServer<SetSlotLockPayload>> = TokenSlot::new();
static SET_FLUID_SLOT_TANK_TOKEN: TokenSlot<ToServer<SetFluidSlotTankPayload>> = TokenSlot::new();
static TANK_INTERACT_TOKEN: TokenSlot<ToServer<TankInteractPayload>> = TokenSlot::new();
static REQUEST_BOOSTER_HIGHLIGHT_TOKEN: TokenSlot<ToServer<RequestBoosterHighlightPayload>> =
    TokenSlot::new();
static SET_WORLD_ITEMS_ENABLED_TOKEN: TokenSlot<ToServer<SetWorldItemsEnabledPayload>> =
    TokenSlot::new();
static EXPORT_TOKEN: TokenSlot<ToClient<MultiblockExportPayload>> = TokenSlot::new();
static WORLD_ITEM_SYNC_TOKEN: TokenSlot<ToClient<WorldItemSyncPayload>> = TokenSlot::new();
static BLOCKED_HIGHLIGHT_TOKEN: TokenSlot<ToClient<MultiblockBlockedHighlightPayload>> =
    TokenSlot::new();
static BOOSTER_HIGHLIGHT_TOKEN: TokenSlot<ToClient<BoosterHighlightPayload>> = TokenSlot::new();

/// Limpa os tokens de payload registrados (testes que registram o mod real e
/// nao podem deixar tokens vazando para testes de `FakeHost`, onde hooks como
/// o tick do controlador passariam a tentar enviar payloads).
#[cfg(test)]
pub(crate) fn clear_test_tokens() {
    SET_SLOT_LOCK_TOKEN.clear();
    SET_FLUID_SLOT_TANK_TOKEN.clear();
    TANK_INTERACT_TOKEN.clear();
    REQUEST_BOOSTER_HIGHLIGHT_TOKEN.clear();
    SET_WORLD_ITEMS_ENABLED_TOKEN.clear();
    EXPORT_TOKEN.clear();
    WORLD_ITEM_SYNC_TOKEN.clear();
    BLOCKED_HIGHLIGHT_TOKEN.clear();
    BOOSTER_HIGHLIGHT_TOKEN.clear();
}

/// Ultimo `BoosterHighlightPayload` que passou por `send_booster_highlight`
/// nos testes (os tokens de payload so existem depois do `register` real).
#[cfg(test)]
static LAST_BOOSTER_HIGHLIGHT_SENT: Mutex<Option<BoosterHighlightPayload>> = Mutex::new(None);

/// Serializa testes que compartilham estado global de cliente: payloads
/// pendentes, destaques e logout.
#[cfg(test)]
pub(crate) static GLOBAL_CLIENT_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Adquire o lock de estado global de cliente (testes).
#[cfg(test)]
pub(crate) fn lock_global_client_test() -> std::sync::MutexGuard<'static, ()> {
    GLOBAL_CLIENT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Sessao server-side do menu do controlador aberto por um jogador (fallback
/// quando `PlayerRef::container_menu` nao resolve o menu, ex.: singleplayer).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuSession {
    pub pos: [i32; 3],
    pub dimension: String,
    /// Janela do menu na abertura (`None` quando o host nao informa).
    pub window: Option<i32>,
    /// Handle do menu se o host o forneceu na abertura (para o
    /// `TankInteractPayload` ler o cursor). Com slots ocultos o host recusa
    /// `player.container_menu` no servidor; fica `None`.
    pub menu: Option<MenuRef>,
}

static SESSIONS: Mutex<Option<HashMap<u128, MenuSession>>> = Mutex::new(None);

fn with_sessions<T>(f: impl FnOnce(&mut HashMap<u128, MenuSession>) -> T) -> T {
    let mut guard = SESSIONS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    f(guard.get_or_insert_with(HashMap::new))
}

/// Sessao de menu aberta do jogador `player`, se houver.
pub fn session(player: u128) -> Option<MenuSession> {
    with_sessions(|map| map.get(&player).cloned())
}

/// Grava a sessao do menu do controlador em `pos` para `player`
/// (`open_menu` bem-sucedido no servidor).
pub fn record_menu_session(host: &dyn Host, player: PlayerRef, pos: [i32; 3]) {
    let dimension = host.dimension().to_string();
    let menu = player.container_menu(host);
    let window = menu.and_then(|menu| menu.container_id(host));
    with_sessions(|map| {
        map.insert(
            player.uuid(),
            MenuSession {
                pos,
                dimension,
                window,
                menu,
            },
        );
    });
}

/// Hook `menu_closed`: remove a sessao quando a janela fechada e' a do menu
/// gravado (ou qualquer janela se a janela nao era conhecida).
pub fn on_menu_closed(player: u128, window: i32) {
    let mut guard = SESSIONS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(map) = guard.as_mut() else {
        return;
    };
    let matches = map
        .get(&player)
        .is_some_and(|session| session.window.is_none_or(|open| open == window));
    if matches {
        map.remove(&player);
    }
}

/// Limpa os pendentes do cliente (logout).
pub fn clear_pending() {
    *PENDING_SET_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    *PENDING_SET_FLUID_SLOT_TANK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    *PENDING_TANK_INTERACT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    *PENDING_REQUEST_BOOSTER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    *PENDING_SET_WORLD_ITEMS_ENABLED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// Clique de pin pendente (`SetSlotLockPayload`), enviado no inicio do proximo
/// tick de cliente: `ToServer::send` exige `&mut dyn ClientHost`, mas os hooks
/// de mouse da tela recebem `&dyn ClientHost`.
static PENDING_SET_LOCK: Mutex<Option<SetSlotLockPayload>> = Mutex::new(None);
/// Troca de tanque de slot FLUID pendente (`SetFluidSlotTankPayload`).
static PENDING_SET_FLUID_SLOT_TANK: Mutex<Option<SetFluidSlotTankPayload>> = Mutex::new(None);
/// Clique no tanque pendente (`TankInteractPayload`).
static PENDING_TANK_INTERACT: Mutex<Option<TankInteractPayload>> = Mutex::new(None);
/// Pedido de destaque de boosters pendente (`RequestBoosterHighlightPayload`).
static PENDING_REQUEST_BOOSTER: Mutex<Option<RequestBoosterHighlightPayload>> = Mutex::new(None);
/// Toggle de world items pendente (`SetWorldItemsEnabledPayload`).
static PENDING_SET_WORLD_ITEMS_ENABLED: Mutex<Option<SetWorldItemsEnabledPayload>> =
    Mutex::new(None);

/// Agenda o `SetSlotLockPayload` do clique no pin para o proximo tick.
pub fn queue_set_slot_lock(pos: [i32; 3], slot_index: i32, locked: bool) {
    *PENDING_SET_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some(SetSlotLockPayload::new(pos, slot_index, locked));
}

/// Agenda o `SetFluidSlotTankPayload` da troca de tanque do slot FLUID.
pub fn queue_set_fluid_slot_tank(pos: [i32; 3], slot_index: i32, tank_index: i32) {
    *PENDING_SET_FLUID_SLOT_TANK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some(SetFluidSlotTankPayload::new(pos, slot_index, tank_index));
}

/// Agenda o `TankInteractPayload` do clique no tanque.
pub fn queue_tank_interact(pos: [i32; 3], tank_id: impl Into<String>) {
    *PENDING_TANK_INTERACT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some(TankInteractPayload::new(pos, tank_id));
}

/// Agenda o `RequestBoosterHighlightPayload` do clique no botao de booster.
pub fn queue_request_booster_highlight(pos: [i32; 3]) {
    *PENDING_REQUEST_BOOSTER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some(RequestBoosterHighlightPayload::new(pos));
}

/// Agenda o `SetWorldItemsEnabledPayload` do botao de world items da tela.
pub fn queue_set_world_items_enabled(pos: [i32; 3], enabled: bool) {
    *PENDING_SET_WORLD_ITEMS_ENABLED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some(SetWorldItemsEnabledPayload::new(pos, enabled));
}

/// Toggle de world items ainda nao enviado (testes).
pub fn pending_set_world_items_enabled() -> Option<SetWorldItemsEnabledPayload> {
    *PENDING_SET_WORLD_ITEMS_ENABLED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Pendente ainda nao enviado (testes).
pub fn pending_set_slot_lock() -> Option<SetSlotLockPayload> {
    *PENDING_SET_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Pendente de troca de tanque ainda nao enviado (testes).
pub fn pending_set_fluid_slot_tank() -> Option<SetFluidSlotTankPayload> {
    *PENDING_SET_FLUID_SLOT_TANK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Pendente de clique no tanque ainda nao enviado (testes).
pub fn pending_tank_interact() -> Option<TankInteractPayload> {
    PENDING_TANK_INTERACT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Pedido de destaque de boosters ainda nao enviado (testes).
pub fn pending_request_booster_highlight() -> Option<RequestBoosterHighlightPayload> {
    *PENDING_REQUEST_BOOSTER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Ultimo payload de destaque de boosters enviado (testes).
#[cfg(test)]
fn last_booster_highlight_sent() -> Option<BoosterHighlightPayload> {
    LAST_BOOSTER_HIGHLIGHT_SENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Limpa o registro de payload de booster enviado (testes).
#[cfg(test)]
fn clear_last_booster_highlight_sent() {
    *LAST_BOOSTER_HIGHLIGHT_SENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// Envia os payloads agendados, se houver.
pub fn flush_pending(host: &mut dyn ClientHost) {
    let set_lock = PENDING_SET_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(payload) = set_lock
        && let Some(token) = SET_SLOT_LOCK_TOKEN.get()
    {
        let _ = token.send(host, &payload);
    }
    let set_tank = PENDING_SET_FLUID_SLOT_TANK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(payload) = set_tank
        && let Some(token) = SET_FLUID_SLOT_TANK_TOKEN.get()
    {
        let _ = token.send(host, &payload);
    }
    let tank_interact = PENDING_TANK_INTERACT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(payload) = tank_interact
        && let Some(token) = TANK_INTERACT_TOKEN.get()
    {
        let _ = token.send(host, &payload);
    }
    let request_booster = PENDING_REQUEST_BOOSTER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(payload) = request_booster
        && let Some(token) = REQUEST_BOOSTER_HIGHLIGHT_TOKEN.get()
    {
        let _ = token.send(host, &payload);
    }
    let set_world_items = PENDING_SET_WORLD_ITEMS_ENABLED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(payload) = set_world_items
        && let Some(token) = SET_WORLD_ITEMS_ENABLED_TOKEN.get()
    {
        let _ = token.send(host, &payload);
    }
}

/// Registra os payloads C2S `set_slot_lock`, `set_fluid_slot_tank`,
/// `tank_interact` e os S2C `multiblock_export` e `multiblock_blocked_highlight`.
pub fn register(r: &mut dyn Registrar) {
    let mut event = r.payload_handlers();
    let mut registrar = event.registrar("1");
    let set_slot_lock = registrar.play_to_server_typed::<SetSlotLockPayload>(
        PayloadId(SET_SLOT_LOCK_ID.into()),
        |value, context| {
            let Ok(player) = context.player() else {
                return Ok(());
            };
            let Ok(host) = context.server_host() else {
                return Ok(());
            };
            handle_set_slot_lock(host, player, &value);
            Ok(())
        },
    );
    SET_SLOT_LOCK_TOKEN.set(set_slot_lock);
    let set_fluid_slot_tank = registrar.play_to_server_typed::<SetFluidSlotTankPayload>(
        PayloadId(SET_FLUID_SLOT_TANK_ID.into()),
        |value, context| {
            let Ok(player) = context.player() else {
                return Ok(());
            };
            let Ok(host) = context.server_host() else {
                return Ok(());
            };
            handle_set_fluid_slot_tank(host, player, &value);
            Ok(())
        },
    );
    SET_FLUID_SLOT_TANK_TOKEN.set(set_fluid_slot_tank);
    let tank_interact = registrar.play_to_server_typed::<TankInteractPayload>(
        PayloadId(TANK_INTERACT_ID.into()),
        |value, context| {
            let Ok(player) = context.player() else {
                return Ok(());
            };
            let Ok(host) = context.server_host() else {
                return Ok(());
            };
            handle_tank_interact(host, player, &value);
            Ok(())
        },
    );
    TANK_INTERACT_TOKEN.set(tank_interact);
    let request_booster = registrar.play_to_server_typed::<RequestBoosterHighlightPayload>(
        PayloadId(REQUEST_BOOSTER_HIGHLIGHT_ID.into()),
        |value, context| {
            let Ok(player) = context.player() else {
                return Ok(());
            };
            let Ok(host) = context.server_host() else {
                return Ok(());
            };
            handle_request_booster_highlight(host, player, &value);
            Ok(())
        },
    );
    REQUEST_BOOSTER_HIGHLIGHT_TOKEN.set(request_booster);
    let set_world_items_enabled = registrar
        .play_to_server_typed::<SetWorldItemsEnabledPayload>(
            PayloadId(SET_WORLD_ITEMS_ENABLED_ID.into()),
            |value, context| {
                let Ok(player) = context.player() else {
                    return Ok(());
                };
                let Ok(host) = context.server_host() else {
                    return Ok(());
                };
                handle_set_world_items_enabled(host, player, &value);
                Ok(())
            },
        );
    SET_WORLD_ITEMS_ENABLED_TOKEN.set(set_world_items_enabled);
    let export = registrar.play_to_client_typed::<MultiblockExportPayload>(
        PayloadId(EXPORT_ID.into()),
        |value, context| {
            let Ok(host) = context.client_host() else {
                return Ok(());
            };
            deliver_export(host, &value);
            Ok(())
        },
    );
    EXPORT_TOKEN.set(export);
    let blocked_highlight = registrar.play_to_client_typed::<MultiblockBlockedHighlightPayload>(
        PayloadId(BLOCKED_HIGHLIGHT_ID.into()),
        |value, context| {
            let Ok(host) = context.client_host() else {
                return Ok(());
            };
            deliver_blocked_highlight(host, &value);
            Ok(())
        },
    );
    BLOCKED_HIGHLIGHT_TOKEN.set(blocked_highlight);
    let booster_highlight = registrar.play_to_client_typed::<BoosterHighlightPayload>(
        PayloadId(BOOSTER_HIGHLIGHT_ID.into()),
        |value, context| {
            let Ok(host) = context.client_host() else {
                return Ok(());
            };
            deliver_booster_highlight(host, &value);
            Ok(())
        },
    );
    BOOSTER_HIGHLIGHT_TOKEN.set(booster_highlight);
    let world_item_sync = registrar.play_to_client_typed::<WorldItemSyncPayload>(
        PayloadId(WORLD_ITEM_SYNC_ID.into()),
        |value, context| {
            let Ok(host) = context.client_host() else {
                return Ok(());
            };
            deliver_world_item_sync(host, &value);
            Ok(())
        },
    );
    WORLD_ITEM_SYNC_TOKEN.set(world_item_sync);
}

/// Envia o JSON exportado ao jogador (`PacketDistributor.sendToPlayer(serverPlayer,
/// new MultiblockExportPayload(result.json()))`). Recusa antes do envio quando o
/// JSON passa de [`EXPORT_MAX_JSON_LENGTH`] em unidades UTF-16, como o
/// `writeUtf(json, MAX_JSON_LENGTH)` do Java.
pub fn send_export(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    json: &str,
) -> Result<PayloadAccepted, PayloadSendError> {
    let payload = MultiblockExportPayload::from_json(json);
    if payload.exceeds_limit() {
        let message = format!(
            "multiblock export JSON has {} UTF-16 code units (limit {EXPORT_MAX_JSON_LENGTH})",
            payload.utf16_len()
        );
        log::error!("Failed to send multiblock export: {message}");
        return Err(PayloadSendError::EncodeFailed(message));
    }
    let Some(token) = EXPORT_TOKEN.get() else {
        let message = "multiblock export payload is not registered".to_string();
        log::error!("Failed to send multiblock export: {message}");
        return Err(PayloadSendError::EncodeFailed(message));
    };
    let result = token.send(host, player, &payload);
    if let Err(error) = &result {
        log::error!("Failed to send multiblock export: {error:?}");
    }
    result
}

/// Linha clicavel de fallback para a entrega do export no cliente (o Java
/// copia direto para o clipboard, que o wasm nao alcanca). O clique copia o
/// JSON completo (`TextClick::CopyToClipboard`).
pub fn export_chat_line(json: &str) -> Text {
    let mut style = TextStyle::default();
    style.color = Some("aqua".to_string());
    style.underlined = Some(true);
    style.click = Some(TextClick::CopyToClipboard(json.to_string()));
    Text::translate_with_fallback(
        "command.infinity_nexus_multiblock.copy",
        "Click to copy",
        Vec::new(),
    )
    .with_style(style)
}

/// Monta a linha de entrega do payload (ou `None` se passar do limite Java).
fn export_line_for_payload(payload: &MultiblockExportPayload) -> Option<Text> {
    if payload.exceeds_limit() {
        return None;
    }
    Some(export_chat_line(&payload.join()))
}

/// Handler do cliente para `MultiblockExportPayload` (equivalente ao
/// `handle` Java; ver [`export_chat_line`] para o fallback de clipboard).
pub fn deliver_export(host: &mut dyn ClientHost, payload: &MultiblockExportPayload) {
    let Some(line) = export_line_for_payload(payload) else {
        log::error!(
            "Received multiblock export with {} UTF-16 code units (limit {EXPORT_MAX_JSON_LENGTH})",
            payload.utf16_len()
        );
        return;
    };
    if let Err(error) = host.chat_line(line) {
        log::error!("Failed to show multiblock export copy line: {error:?}");
    }
}

/// Envia as posicoes bloqueadas da montagem ao jogador
/// (`MultiblockAssemblyController.sendBlockedHighlight`:
/// `PacketDistributor.sendToPlayer(player, new MultiblockBlockedHighlightPayload(...))`).
pub fn send_blocked_highlight(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    dimension: &str,
    controller: [i32; 3],
    positions: &[[i32; 3]],
    duration_millis: i64,
) -> Result<PayloadAccepted, PayloadSendError> {
    let payload = MultiblockBlockedHighlightPayload::new(
        dimension,
        controller,
        positions,
        duration_millis,
    );
    let Some(token) = BLOCKED_HIGHLIGHT_TOKEN.get() else {
        let message = "multiblock blocked highlight payload is not registered".to_string();
        log::error!("Failed to send multiblock blocked highlight: {message}");
        return Err(PayloadSendError::EncodeFailed(message));
    };
    let result = token.send(host, player, &payload);
    if let Err(error) = &result {
        log::error!("Failed to send multiblock blocked highlight: {error:?}");
    }
    result
}

/// Envia as posicoes de upgrade ao jogador (`RequestBoosterHighlightPayload.handle`:
/// `PacketDistributor.sendToPlayer(player, new BoosterHighlightPayload(...))`).
pub fn send_booster_highlight(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    dimension: &str,
    controller: [i32; 3],
    positions: &[[i32; 3]],
    duration_millis: i64,
) -> Result<PayloadAccepted, PayloadSendError> {
    let payload = BoosterHighlightPayload::new(dimension, controller, positions, duration_millis);
    #[cfg(test)]
    {
        *LAST_BOOSTER_HIGHLIGHT_SENT
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(payload.clone());
    }
    let Some(token) = BOOSTER_HIGHLIGHT_TOKEN.get() else {
        let message = "multiblock booster highlight payload is not registered".to_string();
        log::error!("Failed to send multiblock booster highlight: {message}");
        return Err(PayloadSendError::EncodeFailed(message));
    };
    let result = token.send(host, player, &payload);
    if let Err(error) = &result {
        log::error!("Failed to send multiblock booster highlight: {error:?}");
    }
    result
}

/// Relogio do cliente em milissegundos: `ClientHost::millis()` (`Util.getMillis`,
/// relogio monotono do jogo em ms desde o inicio), usado no lugar do
/// `System.currentTimeMillis()` do Java (so diferencas importam).
pub(crate) fn client_now_millis(host: &dyn ClientHost) -> i64 {
    i64::try_from(host.millis()).unwrap_or(i64::MAX)
}

/// Aplica um `MultiblockBlockedHighlightPayload` no estado de destaques do
/// cliente com o relogio explicito (testes).
pub fn apply_blocked_highlight(
    payload: &MultiblockBlockedHighlightPayload,
    now_millis: i64,
) {
    crate::highlights::add_blocked(
        &payload.dimension,
        payload.controller(),
        &payload.positions(),
        payload.duration_millis,
        now_millis,
    );
}

/// Handler do cliente para `MultiblockBlockedHighlightPayload` (equivalente ao
/// `handle` Java que enfileira `MultiblockBlockedHighlights.add`).
pub fn deliver_blocked_highlight(
    host: &mut dyn ClientHost,
    payload: &MultiblockBlockedHighlightPayload,
) {
    let now_millis = client_now_millis(&*host);
    apply_blocked_highlight(payload, now_millis);
}

/// Aplica um `BoosterHighlightPayload` no estado de destaques de boosters do
/// cliente com o relogio explicito (testes).
pub fn apply_booster_highlight(payload: &BoosterHighlightPayload, now_millis: i64) {
    crate::highlights::add_booster(
        &payload.dimension,
        payload.controller(),
        &payload.positions(),
        payload.duration_millis,
        now_millis,
    );
}

/// Handler do cliente para `BoosterHighlightPayload` (equivalente ao `handle`
/// Java que enfileira `MultiblockBoosterHighlights.add`).
pub fn deliver_booster_highlight(host: &mut dyn ClientHost, payload: &BoosterHighlightPayload) {
    let now_millis = client_now_millis(&*host);
    apply_booster_highlight(payload, now_millis);
}

/// `PacketDistributor.sendToPlayersTrackingChunk(level, chunkPos, payload)`:
/// monta o `WorldItemSyncPayload` do snapshot e envia para os jogadores que
/// rastreiam o chunk do controlador. Sem payload registrado (testes nativos)
/// ou sem chunk carregado nao ha envio.
pub fn send_world_item_sync(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    snapshot: &crate::world_item_controller::WorldItemSyncSnapshot,
) {
    let Some(token) = WORLD_ITEM_SYNC_TOKEN.get() else {
        return;
    };
    let payload = WorldItemSyncPayload::from_snapshot(&*host, pos, snapshot);
    let Some(chunk) = host.chunk(level, [pos[0] >> 4, pos[2] >> 4]) else {
        return;
    };
    if let Err(error) = token.send_tracking_chunk(host, chunk, &payload) {
        log::error!("Failed to send world_item_sync: {error:?}");
    }
}

/// Envia o `WorldItemSyncPayload` so' para um jogador
/// (`PacketDistributor.sendToPlayer`), usado no reenvio ao começar a rastrear
/// o chunk do controlador.
pub fn send_world_item_sync_to_player(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    pos: [i32; 3],
    snapshot: &crate::world_item_controller::WorldItemSyncSnapshot,
) {
    let Some(token) = WORLD_ITEM_SYNC_TOKEN.get() else {
        return;
    };
    let payload = WorldItemSyncPayload::from_snapshot(&*host, pos, snapshot);
    if let Err(error) = token.send(host, player, &payload) {
        log::error!("Failed to send world_item_sync to player: {error:?}");
    }
}

/// Snapshot atual de world items do controlador em `pos` sem alterar
/// `sync_pending`/ultimo estado sincronizado do servidor.
fn current_world_item_snapshot(
    host: &dyn Host,
    entity: BlockEntityRef,
    dimension: &str,
    pos: [i32; 3],
) -> Option<crate::world_item_controller::WorldItemSyncSnapshot> {
    let nbt = entity.data(host)?;
    let runtime = crate::state::load(dimension, pos);
    let formed = crate::state::formed(&nbt);
    let definition = crate::state::definition(&nbt);
    let processing = runtime.recipe.is_processing(formed);
    let inventory_size = crate::state::inventory_size(&runtime);
    let needs_items = runtime.world_items.is_enabled()
        && definition.as_deref().is_some_and(|definition| {
            inventory_size > 0
                && definition.world_items.iter().any(|item| {
                    let index = definition.item_slot_index(&item.slot);
                    index >= 0 && (index as usize) < inventory_size
                })
        });
    let items = if needs_items {
        crate::structure::read_entity_items(host, entity).unwrap_or_default()
    } else {
        Vec::new()
    };
    Some(runtime.world_items.snapshot_now(
        definition.as_deref(),
        formed,
        processing,
        runtime.recipe.progress,
        runtime.recipe.max_progress,
        inventory_size,
        &items,
    ))
}

/// Reenvia o estado de world items do controlador em `pos` para o jogador que
/// passou a rastrear o chunk (`ChunkWatchEvent.Sent`). O cliente do Horizon
/// nao recebe os slots do inventario do BE, entao o fallback do Java
/// `worldItemStack -> owner.inventory` nao existe aqui; sem este envio o
/// primeiro sync (enviado no tick do servidor, quando talvez ainda nao haja
/// watcher no chunk) se perde no join/relogin.
pub fn send_world_item_state_to_player(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    dimension: &str,
    level: LevelRef,
    pos: [i32; 3],
) {
    let Some(entity) = host.block_entity(level, pos) else {
        return;
    };
    if !is_controller_entity(&*host, entity) {
        return;
    }
    let Some(snapshot) = current_world_item_snapshot(&*host, entity, dimension, pos) else {
        return;
    };
    send_world_item_sync_to_player(host, player, pos, &snapshot);
}

/// Handler do cliente para `WorldItemSyncPayload`:
/// `Minecraft.level != null` + `getBlockEntity(pos) instanceof controller`.
pub fn deliver_world_item_sync(host: &mut dyn ClientHost, payload: &WorldItemSyncPayload) {
    let dimension = host.dimension().to_string();
    deliver_world_item_sync_in_dimension(host, &dimension, payload);
}

fn deliver_world_item_sync_in_dimension(
    host: &mut dyn ClientHost,
    dimension: &str,
    payload: &WorldItemSyncPayload,
) {
    let Some(level) = host.level(dimension) else {
        return;
    };
    let pos = payload.pos();
    let Some(entity) = host.block_entity(level, pos) else {
        return;
    };
    if !is_controller_entity(&*host, entity) {
        return;
    }
    let Some(slots) = payload.decoded_slots_with(|json| host.item_from_json(json)) else {
        log::error!("world_item_sync: invalid payload slots; ignored");
        return;
    };
    crate::world_item_controller::client_apply_sync(
        dimension,
        pos,
        payload.formed,
        payload.enabled,
        payload.processing,
        payload.progress,
        payload.max_progress,
        slots,
    );
}

/// Dimensao atual do jogador (`player.level().dimension()` no Java), com
/// fallback para `host.dimension()` se o host nao expuser a dimensao do
/// jogador (ex.: `FakeHost` nos testes, que nao implementa `Host::dimension`).
fn current_dimension(host: &dyn Host, player: PlayerRef) -> String {
    player
        .dimension(host)
        .map(|dimension| dimension.to_string())
        .unwrap_or_else(|| host.dimension().to_string())
}

/// `SetSlotLockPayload.handle` no servidor.
fn handle_set_slot_lock(host: &mut dyn ServerHost, player: PlayerRef, payload: &SetSlotLockPayload) {
    let dimension = current_dimension(&*host, player);
    if !validate_menu_at(&*host, player, payload.pos(), &dimension) {
        return;
    }
    let Some(level) = host.level(&dimension) else {
        return;
    };
    let pos = payload.pos();
    let Some(entity) = host.block_entity(level, pos) else {
        return;
    };
    if !is_controller_entity(&*host, entity) {
        return;
    }
    // O backend de itens do BE fornece os stacks para o filtro/conteudo da
    // trava; sem ele (host de teste) o inventario logico e' vazio.
    let items = crate::structure::read_entity_items(&*host, entity).unwrap_or_default();
    let mut runtime = crate::state::load(&dimension, pos);
    if crate::state::set_slot_locked(
        &mut runtime,
        &items,
        &*host,
        payload.slot_index,
        payload.locked,
    ) {
        crate::state::store(&dimension, pos, runtime);
    }
}

/// `SetFluidSlotTankPayload.handle` no servidor.
fn handle_set_fluid_slot_tank(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    payload: &SetFluidSlotTankPayload,
) {
    let dimension = current_dimension(&*host, player);
    let pos = payload.pos();
    if !validate_menu_at(&*host, player, pos, &dimension) {
        return;
    }
    apply_set_fluid_slot_tank(
        host,
        &dimension,
        pos,
        payload.slot_index,
        payload.tank_index,
    );
}

/// Aplica `MultiblockControllerBlockEntity.setFluidSlotTank` no BE
/// controlador em `pos` (ja validado pelo handler).
fn apply_set_fluid_slot_tank(
    host: &mut dyn ServerHost,
    dimension: &str,
    pos: [i32; 3],
    slot_index: i32,
    tank_index: i32,
) {
    let Some(level) = host.level(dimension) else {
        return;
    };
    let Some(entity) = host.block_entity(level, pos) else {
        return;
    };
    if !is_controller_entity(&*host, entity) {
        return;
    }
    let mut runtime = crate::state::load(dimension, pos);
    if crate::state::set_fluid_slot_tank(&mut runtime, slot_index, tank_index) {
        crate::state::store(dimension, pos, runtime);
    }
}

/// `TankInteractPayload.handle` no servidor.
fn handle_tank_interact(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    payload: &TankInteractPayload,
) {
    let dimension = current_dimension(&*host, player);
    let pos = payload.pos();
    if !validate_menu_at(&*host, player, pos, &dimension) {
        return;
    }
    // Codec Java `readUtf(128)` limita o id; o derive do SDK nao impoe esse
    // limite, entao recusamos aqui ids acima do contrato Java.
    if payload.tank_id.chars().count() > TANK_ID_MAX_CHARS {
        return;
    }
    let Some(level) = host.level(&dimension) else {
        return;
    };
    let Some(entity) = host.block_entity(level, pos) else {
        return;
    };
    if !is_controller_entity(&*host, entity) {
        return;
    }
    // `menu` do payload Java e' `player.containerMenu`. Sem `container_menu`
    // (singleplayer/Acting), usa o `MenuRef` gravado na abertura do menu. O
    // host recusa `player_container_menu` para menus com slots ocultos (menu
    // do controlador), entao em producao ambos ficam `None` e nao ha
    // `ItemPlace::PlayerCursor` acessivel no servidor: a interacao e' pulada.
    let menu = player
        .container_menu(&*host)
        .or_else(|| session(player.uuid()).and_then(|session| session.menu));
    let Some(menu) = menu else {
        log::warn!(
            "TankInteractPayload: server MenuRef unavailable for hidden-slot controller menu; tank interaction skipped"
        );
        return;
    };
    if crate::capability_providers::interact_with_tank(
        host,
        player,
        menu,
        &dimension,
        pos,
        &payload.tank_id,
    ) {
        // Java chama `menu.broadcastChanges()`. O Horizon nao expoe broadcast
        // imediato de slots para menus de BE (`menu_set_items`/sync so valem
        // para menus blockless de `open_menu`, e `MenuRef` nem existe aqui);
        // fallback: `set_changed` no BE + `pending_changed`/`pending_sync` do
        // runtime (marcados por interact_with_tank) deixam o tick sincronizar
        // slots/estado.
        if let Some(entity) = host.block_entity(level, pos) {
            let _ = entity.set_changed(host);
        }
    }
}

/// `RequestBoosterHighlightPayload.handle` no servidor: com o menu do
/// controlador aberto em `pos` (e ainda valido), le a definicao/rotacao do BE,
/// exige upgrades nao vazios e responde com `BoosterHighlightPayload`
/// (`10_000` ms) contendo `upgradeMembers`.
fn handle_request_booster_highlight(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    payload: &RequestBoosterHighlightPayload,
) {
    let dimension = current_dimension(&*host, player);
    let pos = payload.pos();
    if !validate_menu_at(&*host, player, pos, &dimension) {
        return;
    }
    let Some(level) = host.level(&dimension) else {
        return;
    };
    let Some(entity) = host.block_entity(level, pos) else {
        return;
    };
    if !is_controller_entity(&*host, entity) {
        return;
    }
    let Some(nbt) = entity.data(&*host) else {
        return;
    };
    let Some(definition) = crate::state::definition(&nbt) else {
        return;
    };
    let Some(positions) =
        crate::highlights::booster_positions(&definition, pos, crate::state::rotation(&nbt))
    else {
        return;
    };
    let _ = send_booster_highlight(
        host,
        player,
        &dimension,
        pos,
        &positions,
        BOOSTER_HIGHLIGHT_DURATION_MILLIS,
    );
}

/// `SetWorldItemsEnabledPayload.handle` no servidor: menu do controlador em
/// `pos` ainda valido e `menu.blockEntity().getBlockPos().equals(pos)`, depois
/// `setWorldItemsEnabled(enabled)`.
fn handle_set_world_items_enabled(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    payload: &SetWorldItemsEnabledPayload,
) {
    let dimension = current_dimension(&*host, player);
    let pos = payload.pos();
    if !validate_menu_at(&*host, player, pos, &dimension) {
        return;
    }
    apply_set_world_items_enabled(host, &dimension, pos, payload.enabled);
}

/// `MultiblockControllerBlockEntity.setWorldItemsEnabled` (ja validado):
/// `previous != updated` persiste o runtime, marca `setChanged` e chama
/// `worldItems.syncNow()` imediatamente.
fn apply_set_world_items_enabled(
    host: &mut dyn ServerHost,
    dimension: &str,
    pos: [i32; 3],
    enabled: bool,
) {
    let Some(level) = host.level(dimension) else {
        return;
    };
    let Some(entity) = host.block_entity(level, pos) else {
        return;
    };
    if !is_controller_entity(&*host, entity) {
        return;
    }
    let Some(nbt) = entity.data(&*host) else {
        return;
    };
    let mut runtime = crate::state::load(dimension, pos);
    let previous = runtime.world_items.is_enabled();
    let updated = runtime.world_items.set_enabled(enabled);
    if previous == updated {
        return;
    }
    let formed = crate::state::formed(&nbt);
    let definition = crate::state::definition(&nbt);
    let processing = runtime.recipe.is_processing(formed);
    let inventory_size = crate::state::inventory_size(&runtime);
    // Como o `referencedStacks` do Java, so' consulta os slots do BE se a
    // definicao realmente referencia algum slot valido e ha' inventario.
    let needs_items = runtime.world_items.is_enabled()
        && definition.as_deref().is_some_and(|definition| {
            inventory_size > 0
                && definition.world_items.iter().any(|item| {
                    let index = definition.item_slot_index(&item.slot);
                    index >= 0 && (index as usize) < inventory_size
                })
        });
    let items = if needs_items {
        crate::structure::read_entity_items(&*host, entity).unwrap_or_default()
    } else {
        Vec::new()
    };
    let snapshot = runtime.world_items.sync_now(
        definition.as_deref(),
        formed,
        processing,
        runtime.recipe.progress,
        runtime.recipe.max_progress,
        inventory_size,
        &items,
    );
    crate::state::store(dimension, pos, runtime);
    let _ = entity.set_changed(host);
    send_world_item_sync(host, level, pos, &snapshot);
}

/// Valida um payload de menu como o `handle` Java: menu do controlador aberto
/// no BE em `pos` e `menu.stillValid(player)` (mesmo nivel, BE presente e
/// distancia do olho ao centro do bloco ate 32). Sem `container_menu`
/// (singleplayer/Acting) usa a sessao gravada na abertura do menu.
fn validate_menu_at(host: &dyn Host, player: PlayerRef, pos: [i32; 3], dimension: &str) -> bool {
    if let Some(player_dimension) = player.dimension(host) {
        if player_dimension.to_string() != dimension {
            return false;
        }
    }
    // Ordem do Java: primeiro `player.containerMenu instanceof MultiblockMenu`
    // e a posicao do BE do menu, depois `menu.stillValid(player)` (distancia).
    let mut menu_matches = false;
    if let Some(menu) = player.container_menu(host) {
        if menu.kind(host).flatten().as_deref() != Some(crate::MENU_ID) {
            return false;
        }
        // `menu.blockEntity().getBlockPos().equals(payload.pos())`.
        match menu.slot_backing(host, 0) {
            Some(MenuSlotBacking::BlockEntity { pos: be_pos, .. }) => {
                if be_pos != pos {
                    return false;
                }
                menu_matches = true;
            }
            Some(_) => return false,
            None => {}
        }
    }
    if !menu_matches {
        // Fallback singleplayer/Acting: sessao gravada na abertura do menu.
        let session_matches = session(player.uuid()).is_some_and(|session| {
            session.pos == pos && session.dimension == dimension
        });
        if !session_matches {
            return false;
        }
    }
    // `Container.stillValidBlockEntity(blockEntity, player, 32)`: distancia do
    // olho ao centro do bloco.
    if let Some(eye) = player
        .entity()
        .eye_position(host)
        .or_else(|| player.entity().position(host))
    {
        if !within_still_valid_distance(eye, pos) {
            return false;
        }
    }
    true
}

/// O BE em `pos` e' um controlador (tipo registrado ou NBT canonico com
/// `MenuLayout`).
pub(crate) fn is_controller_entity(host: &dyn Host, entity: BlockEntityRef) -> bool {
    if let Some(kind) = crate::keys::controller_entity_key() {
        if entity.kind(host) != Some(kind) {
            return false;
        }
    }
    entity.data(host).is_some_and(|data| {
        infinity_nexus_core::utils::compound_get(&data, crate::persistence::KEY_MENU_LAYOUT)
            .is_some()
    })
}

/// `Container.stillValidBlockEntity(blockEntity, player, 32)`: distancia
/// euclidiana do olho ao centro do bloco (`pos + (0.5, 0.5, 0.5)`) ate 32.
fn within_still_valid_distance(eye: [f64; 3], pos: [i32; 3]) -> bool {
    let center = [
        f64::from(pos[0]) + 0.5,
        f64::from(pos[1]) + 0.5,
        f64::from(pos[2]) + 0.5,
    ];
    let dx = eye[0] - center[0];
    let dy = eye[1] - center[1];
    let dz = eye[2] - center[2];
    let limit = f64::from(crate::menu::STILL_VALID_DISTANCE);
    dx * dx + dy * dy + dz * dz <= limit * limit
}

#[cfg(test)]
mod tests {
    use super::*;

    use mod_api::prelude::{BlockEntitiesHost, PlayersHost};

    /// Host de teste que estende o `FakeHost` com o que o `FakeHost` nao
    /// implementa: `Host::dimension`, `player_container_menu` (None para
    /// exercitar o fallback de sessao) e `entity_eye_position` perto do bloco.
    struct MenuTestHost {
        inner: mod_api::testing::FakeHost,
        menu: Option<mod_api::MenuRef>,
        menu_kind: Option<Option<String>>,
        menu_backing: Option<mod_api::MenuSlotBacking>,
        player_dimension: Option<mod_api::Identifier>,
        eye_position: Option<[f64; 3]>,
    }

    impl MenuTestHost {
        fn new() -> Self {
            Self {
                inner: mod_api::testing::FakeHost::new(),
                menu: None,
                menu_kind: None,
                menu_backing: None,
                player_dimension: None,
                eye_position: Some([3.5, 70.5, 5.5]),
            }
        }

        fn set_eye_position(&mut self, eye: Option<[f64; 3]>) {
            self.eye_position = eye;
        }

        fn set_container_menu(
            &mut self,
            player: PlayerRef,
            kind: Option<&str>,
            backing: Option<mod_api::MenuSlotBacking>,
        ) {
            self.menu = Some(mod_api::__private::game::menu_ref(player, 1, 1));
            self.menu_kind = Some(kind.map(str::to_string));
            self.menu_backing = backing;
        }

        fn clear_container_menu(&mut self) {
            self.menu = None;
            self.menu_kind = None;
            self.menu_backing = None;
        }

        fn set_player_dimension(&mut self, dimension: Option<&str>) {
            self.player_dimension =
                dimension.map(|id| mod_api::Identifier::parse(id).expect("dimension id"));
        }
    }

    impl mod_api::Host for MenuTestHost {
        fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
            use mod_api::__private::game::BackendRefOf;
            Some(mod_api::BackendRef::of(self))
        }
    }

    mod_api::impl_host_areas!(
        MenuTestHost,
        except(block_entities, config, entities, players)
    );
    impl mod_api::prelude::ConfigHost for MenuTestHost {
        fn dimension(&self) -> &'static str {
            "minecraft:overworld"
        }
    }
    impl mod_api::prelude::BlockEntitiesHost for MenuTestHost {
        fn block_entity(
            &self,
            level: LevelRef,
            pos: [i32; 3],
        ) -> Option<mod_api::BlockEntityRef> {
            self.inner.block_entity(level, pos)
        }
    }
    impl mod_api::prelude::EntitiesHost for MenuTestHost {
        fn level(&self, dimension: &str) -> Option<LevelRef> {
            self.inner.level(dimension)
        }
    }
    impl mod_api::prelude::PlayersHost for MenuTestHost {
        fn player(&self, uuid: u128) -> Option<PlayerRef> {
            self.inner.player(uuid)
        }
    }
    impl mod_api::ServerHost for MenuTestHost {}
    mod_api::impl_server_host_areas!(MenuTestHost);
    impl mod_api::ClientHost for MenuTestHost {}
    mod_api::impl_client_host_areas!(MenuTestHost);
    impl mod_api::Backend for MenuTestHost {}
    mod_api::impl_backend_areas!(
        MenuTestHost,
        except(block_entities, entities, menus, players)
    );
    impl mod_api::prelude::BlockEntitiesBackend for MenuTestHost {
        fn block_entity_kind(
            &self,
            entity: BlockEntityRef,
        ) -> Option<mod_api::BlockEntityTypeKey> {
            self.inner.block_entity_kind(entity)
        }
        fn block_entity_data(&self, entity: BlockEntityRef) -> Option<mod_api::Compound> {
            self.inner.block_entity_data(entity)
        }
        fn block_entity_item_slot(
            &self,
            _entity: BlockEntityRef,
            _slot: u32,
        ) -> Result<Option<mod_api::ItemStack>, mod_api::BlockEntityItemError> {
            Ok(None)
        }
    }
    impl mod_api::prelude::EntitiesBackend for MenuTestHost {
        fn entity_eye_position(&self, _entity: mod_api::EntityRef) -> Option<[f64; 3]> {
            self.eye_position
        }
    }
    impl mod_api::prelude::PlayersBackend for MenuTestHost {
        fn player_dimension(
            &self,
            player: PlayerRef,
        ) -> Option<mod_api::Identifier> {
            self.player_dimension
                .clone()
                .or_else(|| self.inner.player_dimension(player))
        }
        fn player_container_menu(&self, _player: PlayerRef) -> Option<mod_api::MenuRef> {
            self.menu
        }
    }

    impl mod_api::prelude::MenusClientBackend for MenuTestHost {
        fn menu_slot_boxes(&self, _menu: mod_api::MenuRef) -> Option<Vec<Option<[f32; 4]>>> {
            None
        }

        fn menu_creative_catalog(
            &self,
            _menu: mod_api::MenuRef,
        ) -> Option<Vec<([f32; 4], Option<mod_api::ItemStack>)>> {
            None
        }

        fn menu_slot_kinds(&self, _menu: mod_api::MenuRef) -> Option<Vec<mod_api::MenuSlotKind>> {
            None
        }

        fn menu_hovered_slot(&self, _menu: mod_api::MenuRef) -> Option<usize> {
            None
        }

        fn menu_inventory_type(&self, _menu: mod_api::MenuRef) -> Option<String> {
            None
        }

        fn menu_creative_order(
            &self,
            _menu: mod_api::MenuRef,
            _stack: &mod_api::ItemStack,
        ) -> Option<usize> {
            None
        }

        fn menu_stack_limit(
            &self,
            _menu: mod_api::MenuRef,
            _stack: &mod_api::ItemStack,
        ) -> Option<u32> {
            None
        }

        fn menu_quick_craft_slot_count(&self, _menu: mod_api::MenuRef) -> Option<usize> {
            None
        }

        fn menu_merchant_offers(
            &self,
            _menu: mod_api::MenuRef,
        ) -> Result<Option<Vec<mod_api::MerchantOffer>>, mod_api::LevelReadError> {
            Ok(None)
        }

        fn menu_merchant_selected_trade(
            &self,
            _menu: mod_api::MenuRef,
        ) -> Result<Option<usize>, mod_api::LevelReadError> {
            Ok(None)
        }
    }

    impl mod_api::prelude::MenusBackend for MenuTestHost {
        fn menu_container_id(&self, menu: mod_api::MenuRef) -> Option<i32> {
            let _ = menu;
            Some(1)
        }

        fn menu_state_id(&self, _menu: mod_api::MenuRef) -> Option<i32> {
            Some(0)
        }

        fn menu_kind(&self, _menu: mod_api::MenuRef) -> Option<Option<String>> {
            self.menu_kind.clone()
        }

        fn menu_slot_count(&self, _menu: mod_api::MenuRef) -> Option<usize> {
            Some(54)
        }

        fn menu_slot(
            &self,
            _menu: mod_api::MenuRef,
            _slot: usize,
        ) -> Option<Option<mod_api::ItemStack>> {
            Some(None)
        }

        fn menu_carried(
            &self,
            _menu: mod_api::MenuRef,
        ) -> Option<Option<mod_api::ItemStack>> {
            Some(None)
        }

        fn menu_slot_backing(
            &self,
            _menu: mod_api::MenuRef,
            _slot: usize,
        ) -> Option<mod_api::MenuSlotBacking> {
            self.menu_backing
        }

        fn menu_slot_holds(
            &self,
            _menu: mod_api::MenuRef,
            _slot: usize,
            _stack: &mod_api::ItemStack,
        ) -> Option<u32> {
            Some(64)
        }

        fn menu_slot_gives(
            &self,
            _menu: mod_api::MenuRef,
            _slot: usize,
        ) -> Option<bool> {
            Some(true)
        }
    }
    impl mod_api::prelude::PlayersClientBackend for MenuTestHost {}

    #[test]
    fn payload_round_trips_fields() {
        let payload = SetSlotLockPayload::new([10, 64, -3], 7, true);
        assert_eq!(payload.pos(), [10, 64, -3]);
        assert_eq!(payload.slot_index, 7);
        assert!(payload.locked);
        let bytes = mod_api::encode_payload(&payload, 1024).expect("encode");
        let decoded: SetSlotLockPayload =
            mod_api::decode_payload(&bytes).expect("decode");
        assert_eq!(decoded, payload);

        let set_tank = SetFluidSlotTankPayload::new([-3, 80, 12], 11, 2);
        assert_eq!(set_tank.pos(), [-3, 80, 12]);
        assert_eq!(set_tank.slot_index, 11);
        assert_eq!(set_tank.tank_index, 2);
        let bytes = mod_api::encode_payload(&set_tank, 1024).expect("encode");
        let decoded: SetFluidSlotTankPayload =
            mod_api::decode_payload(&bytes).expect("decode");
        assert_eq!(decoded, set_tank);

        let interact = TankInteractPayload::new([7, 64, 9], "test_tank");
        assert_eq!(interact.pos(), [7, 64, 9]);
        assert_eq!(interact.tank_id, "test_tank");
        let bytes = mod_api::encode_payload(&interact, 1024).expect("encode");
        let decoded: TankInteractPayload =
            mod_api::decode_payload(&bytes).expect("decode");
        assert_eq!(decoded, interact);
    }

    #[test]
    fn session_is_recorded_and_removed_on_matching_window() {
        let uuid = 0x2222_0001u128;
        with_sessions(|map| {
            map.remove(&uuid);
        });
        let recorded = MenuSession {
            pos: [1, 2, 3],
            dimension: "minecraft:overworld".to_string(),
            window: Some(5),
            menu: None,
        };
        with_sessions(|map| {
            map.insert(uuid, recorded.clone());
        });
        assert_eq!(session(uuid), Some(recorded.clone()));
        on_menu_closed(uuid, 4);
        assert_eq!(session(uuid), Some(recorded.clone()));
        on_menu_closed(uuid, 5);
        assert_eq!(session(uuid), None);
    }

    #[test]
    fn session_without_window_clears_on_any_close() {
        let uuid = 0x2222_0002u128;
        with_sessions(|map| {
            map.insert(
                uuid,
                MenuSession {
                    pos: [4, 5, 6],
                    dimension: "minecraft:overworld".to_string(),
                    window: None,
                    menu: None,
                },
            );
        });
        assert!(session(uuid).is_some());
        on_menu_closed(uuid, 3);
        assert_eq!(session(uuid), None);
    }

    #[test]
    fn pending_payload_queues_and_clears() {
        // Serializa com outros usos do pendente global.
        let _global = lock_global_client_test();
        let before = pending_set_slot_lock();
        let before_tank = pending_set_fluid_slot_tank();
        let before_interact = pending_tank_interact();
        queue_set_slot_lock([3, 4, 5], 2, true);
        queue_set_fluid_slot_tank([6, 7, 8], 11, 1);
        queue_tank_interact([6, 7, 8], "t0");
        assert_eq!(
            pending_set_slot_lock(),
            Some(SetSlotLockPayload::new([3, 4, 5], 2, true))
        );
        assert_eq!(
            pending_set_fluid_slot_tank(),
            Some(SetFluidSlotTankPayload::new([6, 7, 8], 11, 1))
        );
        assert_eq!(
            pending_tank_interact(),
            Some(TankInteractPayload::new([6, 7, 8], "t0"))
        );
        clear_pending();
        assert_eq!(pending_set_slot_lock(), None);
        assert_eq!(pending_set_fluid_slot_tank(), None);
        assert_eq!(pending_tank_interact(), None);
        if let Some(before) = before {
            let _ = before;
        }
        if let Some(before) = before_tank {
            let _ = before;
        }
        if let Some(before) = before_interact {
            let _ = before;
        }
    }

    fn with_network_definitions<R>(
        definitions: Vec<crate::definitions::types::MultiblockDefinition>,
        f: impl FnOnce() -> R,
    ) -> R {
        use crate::definitions::registry;

        let _guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let original = registry::all()
            .into_iter()
            .map(|definition| (definition.id.clone(), (*definition).clone()))
            .collect::<std::collections::BTreeMap<_, _>>();
        let replaced = definitions
            .into_iter()
            .map(|definition| (definition.id.clone(), definition))
            .collect::<std::collections::BTreeMap<_, _>>();
        registry::replace_all(replaced);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        registry::replace_all(original);
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn booster_network_definition(
        id: &str,
        with_upgrades: bool,
    ) -> crate::definitions::types::MultiblockDefinition {
        use crate::definitions::types::{
            BlockMatcher, MatcherKind, MultiblockUpgrade, UpgradeCell, UpgradeMode, UpgradeModifier,
        };

        let mut definition = tank_definition();
        definition.id = id.to_string();
        definition.pattern.upgrade_cells = vec![
            UpgradeCell {
                x: 1,
                y: 0,
                z: 0,
                symbol: 'U',
            },
            UpgradeCell {
                x: 0,
                y: 2,
                z: -1,
                symbol: 'U',
            },
        ];
        if with_upgrades {
            definition.upgrades.push(MultiblockUpgrade {
                matcher: BlockMatcher {
                    kind: MatcherKind::Block {
                        block_id: "minecraft:gold_block".to_string(),
                    },
                },
                modifier: UpgradeModifier::Speed,
                mode: UpgradeMode::Additive,
                factor: 0.5,
                max_blocks: 4,
            });
        }
        definition
    }

    fn tank_definition() -> crate::definitions::types::MultiblockDefinition {
        use crate::definitions::types::{
            CapabilityPorts, FluidTank, MultiblockDefinition, MultiblockModel, MultiblockPattern,
            MultiblockShape, MultiblockSounds, MultiblockTextures, MultiblockType,
        };
        MultiblockDefinition {
            id: "infinity_nexus_multiblock:network_test".to_string(),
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
                    capacity: 500,
                    max_receive: 500,
                    max_extract: 500,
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

    fn fluid_slot_layout() -> crate::definitions::layout::MultiblockMenuLayout {
        crate::definitions::layout::MultiblockMenuLayout {
            texture: None,
            width: 176,
            height: 166,
            texture_width: 176,
            texture_height: 166,
            elements: Vec::new(),
            slots: vec![crate::definitions::layout::SlotPlacement {
                id: "fluid".to_string(),
                index: 0,
                x: 0,
                y: 0,
                limit: 64,
                role: crate::definitions::types::ItemSlotRole::Fluid,
                filter: None,
            }],
            player_inventory_x: 0,
            player_inventory_y: 0,
            inventory_slot_count: 0,
        }
    }

    fn input_slot_layout() -> crate::definitions::layout::MultiblockMenuLayout {
        crate::definitions::layout::MultiblockMenuLayout {
            texture: None,
            width: 176,
            height: 166,
            texture_width: 176,
            texture_height: 166,
            elements: Vec::new(),
            slots: vec![crate::definitions::layout::SlotPlacement {
                id: "input".to_string(),
                index: 0,
                x: 0,
                y: 0,
                limit: 64,
                role: crate::definitions::types::ItemSlotRole::Input,
                filter: None,
            }],
            player_inventory_x: 0,
            player_inventory_y: 0,
            inventory_slot_count: 0,
        }
    }

    #[test]
    fn apply_fluid_slot_tank_updates_controller_runtime_only() {
        use mod_api::testing::FakeHost;

        let _state_guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _world = mod_api::__private::PhaseOwner::scope(
            mod_api::__private::ModPhase::World,
        );
        let mut host = FakeHost::new();
        host.registries
            .resolve_fluids(["minecraft:water"])
            .expect("resolve fake fluids");
        let dimension = "minecraft:overworld";
        let pos = [4, 70, 5];

        // Sem BE no local: nada e' gravado.
        apply_set_fluid_slot_tank(&mut host, dimension, pos, 0, 1);
        assert!(crate::state::load(dimension, pos).fluid_slot_tanks.is_empty());

        // BE sem MenuLayout nao e' controlador: nada e' gravado.
        let level = host.level.level();
        host.level.block_entity(pos).data.insert(
            "dummy".into(),
            mod_api::Tag::Int(1),
        );
        apply_set_fluid_slot_tank(&mut host, dimension, pos, 0, 1);
        assert!(crate::state::load(dimension, pos).fluid_slot_tanks.is_empty());

        // BE controlador (MenuLayout no NBT) + runtime com tanques.
        host.level.block_entity(pos).data.insert(
            crate::persistence::KEY_MENU_LAYOUT.into(),
            mod_api::Tag::Compound(mod_api::Compound::new()),
        );
        let mut runtime = crate::state::Runtime::default();
        runtime
            .storage
            .configure(Some(&host), &tank_definition(), true);
        runtime.menu_layout = fluid_slot_layout();
        crate::state::store(dimension, pos, runtime);

        apply_set_fluid_slot_tank(&mut host, dimension, pos, 0, 1);
        let loaded = crate::state::load(dimension, pos);
        assert_eq!(
            loaded.fluid_slot_tanks,
            vec![("fluid".to_string(), "tank_b".to_string())]
        );
        assert!(loaded.pending_changed && loaded.pending_sync);

        // Indice de tanque invalido: set devolve false e o runtime guardado nao
        // e' reescrito.
        let before_tanks = loaded.fluid_slot_tanks.clone();
        let before_pending = loaded.pending_changed;
        apply_set_fluid_slot_tank(&mut host, dimension, pos, 0, 9);
        let after = crate::state::load(dimension, pos);
        assert_eq!(after.fluid_slot_tanks, before_tanks);
        assert_eq!(after.pending_changed, before_pending);

        // Slot que nao e' FLUID: ignorado.
        apply_set_fluid_slot_tank(&mut host, dimension, pos, 1, 0);
        assert_eq!(
            crate::state::load(dimension, pos).fluid_slot_tanks,
            before_tanks
        );
        let _ = level;
        crate::state::reset(dimension, pos);
    }

    #[test]
    fn handle_tank_interact_skips_when_server_menu_ref_is_unavailable() {
        use crate::state::{self, Runtime};
        use mod_api::{Compound, Tag};

        let _state_guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut host = MenuTestHost::new();
        let dimension = "minecraft:overworld";
        let pos = [14, 74, 16];
        let uuid = 0x4444_0003u128;
        state::reset(dimension, pos);
        let mut nbt = Compound::new();
        nbt.insert(
            crate::persistence::KEY_MENU_LAYOUT.into(),
            Tag::Compound(Compound::new()),
        );
        host.inner.level.block_entity(pos).data = nbt;
        let mut runtime = Runtime::default();
        runtime
            .storage
            .configure(Some(&host.inner), &tank_definition(), true);
        runtime.menu_layout = fluid_slot_layout();
        runtime.pending_changed = false;
        runtime.pending_sync = false;
        state::store(dimension, pos, runtime);

        host.inner.join(uuid, 9);
        let player = host.inner.player(uuid).expect("fake player");
        with_sessions(|map| {
            map.insert(
                uuid,
                MenuSession {
                    pos,
                    dimension: dimension.to_string(),
                    window: None,
                    menu: None,
                },
            );
        });

        // MenuRef server-side indisponivel (menu de BE com slots ocultos):
        // o handler valida a sessao/controlador e pula a interacao sem mutar
        // runtime/tanque.
        handle_tank_interact(
            &mut host,
            player,
            &TankInteractPayload::new(pos, "tank_a"),
        );
        let after = state::load(dimension, pos);
        assert!(!after.pending_changed);
        assert!(!after.pending_sync);
        assert_eq!(
            after
                .storage
                .fluid_handler()
                .expect("fluid")
                .amount_as_int(0),
            0
        );

        with_sessions(|map| {
            map.remove(&uuid);
        });
        state::reset(dimension, pos);
    }

    #[test]
    fn still_valid_distance_uses_block_center_and_radius_32() {
        let pos = [10, 64, -5];
        // No centro do bloco passa; a 32 exatos passa; acima de 32 falha.
        assert!(within_still_valid_distance([10.5, 64.5, -4.5], pos));
        assert!(within_still_valid_distance([42.5, 64.5, -4.5], pos));
        assert!(!within_still_valid_distance([42.51, 64.5, -4.5], pos));
        // A distancia e' euclidiana (3D), nao por eixo.
        assert!(within_still_valid_distance([10.5 + 32.0, 64.5, -4.5 - 0.0], pos));
        assert!(!within_still_valid_distance([10.5 + 30.0, 64.5, -4.5 + 12.0], pos));
    }

    #[test]
    fn controller_entity_requires_menu_layout_nbt() {
        use mod_api::testing::FakeHost;

        let mut host = FakeHost::new();
        let pos = [3, 70, -2];
        let level = host.level.level();
        host.level.block_entity(pos).data.insert(
            crate::persistence::KEY_MENU_LAYOUT.into(),
            mod_api::Tag::Compound(mod_api::Compound::new()),
        );
        let entity = host.block_entity(level, pos).expect("BE no nivel");
        assert!(is_controller_entity(&host, entity));

        host.level.block_entity(pos).data.clear();
        let entity = host.block_entity(level, pos).expect("BE no nivel");
        assert!(!is_controller_entity(&host, entity));
        assert!(host.block_entity(level, [9, 9, 9]).is_none());
    }

    #[test]
    fn export_payload_chunks_multibyte_json_and_round_trips() {
        // 4000+ bytes com acentos: os chunks respeitam limite de bytes e
        // limite de caractere UTF-8 sem quebrar o JSON.
        let json = format!("{{\"x\":\"{}\"}}", "é".repeat(2000));
        assert!(json.len() > EXPORT_CHUNK_BYTES);
        let payload = MultiblockExportPayload::from_json(&json);
        assert!(payload.chunks.len() > 1);
        assert!(
            payload
                .chunks
                .iter()
                .all(|chunk| !chunk.is_empty() && chunk.len() <= EXPORT_CHUNK_BYTES)
        );
        assert_eq!(payload.join(), json);
        assert_eq!(payload.total_bytes(), json.len());
        assert_eq!(payload.utf16_len(), json.encode_utf16().count());
        assert!(!payload.exceeds_limit());

        let bytes = mod_api::encode_payload(&payload, 2_000_000).expect("encode");
        let decoded: MultiblockExportPayload =
            mod_api::decode_payload(&bytes).expect("decode");
        assert_eq!(decoded, payload);

        // JSON vazio e conteudo pequeno (1 chunk).
        let empty = MultiblockExportPayload::from_json("");
        assert_eq!(empty.chunks.len(), 1);
        assert_eq!(empty.join(), "");
        assert_eq!(empty.total_bytes(), 0);
        assert_eq!(empty.utf16_len(), 0);
    }

    #[test]
    fn export_payload_limit_uses_java_utf16_length() {
        let at_limit = MultiblockExportPayload::from_json(&"a".repeat(EXPORT_MAX_JSON_LENGTH));
        assert_eq!(at_limit.utf16_len(), EXPORT_MAX_JSON_LENGTH);
        assert!(!at_limit.exceeds_limit());

        let over = MultiblockExportPayload::from_json(&"a".repeat(EXPORT_MAX_JSON_LENGTH + 1));
        assert!(over.exceeds_limit());

        // `String.length()` do Java: cada emoji (par substituto) conta 2.
        let emoji_half = EXPORT_MAX_JSON_LENGTH / 2;
        let emoji_at_limit =
            MultiblockExportPayload::from_json(&"😀".repeat(emoji_half));
        assert_eq!(emoji_at_limit.utf16_len(), EXPORT_MAX_JSON_LENGTH);
        assert!(!emoji_at_limit.exceeds_limit());
        let emoji_over = MultiblockExportPayload::from_json(&"😀".repeat(emoji_half + 1));
        assert!(emoji_over.exceeds_limit());
    }

    #[test]
    fn export_chat_line_exposes_click_to_copy_json_and_limit_gate() {
        let json = "{\"schema_version\":2,\n\"id\":\"infinity_nexus_multiblock:exported_1_2_3\"}";
        let line = export_chat_line(json);
        assert_eq!(
            line.style.click,
            Some(TextClick::CopyToClipboard(json.to_string()))
        );
        assert_eq!(line.style.underlined, Some(true));
        assert_eq!(line.style.color.as_deref(), Some("aqua"));
        assert_eq!(line.plain(), "Click to copy");

        let payload = MultiblockExportPayload::from_json(json);
        let delivered = export_line_for_payload(&payload).expect("linha do payload");
        assert_eq!(delivered.style.click, line.style.click);
        assert_eq!(delivered.plain(), line.plain());

        let oversized =
            MultiblockExportPayload::from_json(&"x".repeat(EXPORT_MAX_JSON_LENGTH + 1));
        assert!(export_line_for_payload(&oversized).is_none());
    }

    #[test]
    fn blocked_highlight_payload_round_trips_and_caps_positions() {
        let positions: Vec<[i32; 3]> = (0..(BLOCKED_HIGHLIGHT_MAX_POSITIONS as i32 + 30))
            .map(|index| [index, 64, -index])
            .collect();
        let payload = MultiblockBlockedHighlightPayload::new(
            "minecraft:overworld",
            [10, 64, 20],
            &positions,
            -1234,
        );
        assert_eq!(payload.controller(), [10, 64, 20]);
        assert_eq!(
            payload.positions.len(),
            BLOCKED_HIGHLIGHT_MAX_POSITIONS * 3,
            "MAX_POSITIONS no construtor"
        );
        let decoded_positions = payload.positions();
        assert_eq!(decoded_positions.len(), BLOCKED_HIGHLIGHT_MAX_POSITIONS);
        assert_eq!(decoded_positions[0], [0, 64, 0]);
        assert_eq!(
            decoded_positions[BLOCKED_HIGHLIGHT_MAX_POSITIONS - 1],
            [BLOCKED_HIGHLIGHT_MAX_POSITIONS as i32 - 1, 64, -(BLOCKED_HIGHLIGHT_MAX_POSITIONS as i32 - 1)]
        );
        assert_eq!(payload.duration_millis, -1234);

        let bytes = mod_api::encode_payload(&payload, 200_000).expect("encode");
        let roundtrip: MultiblockBlockedHighlightPayload =
            mod_api::decode_payload(&bytes).expect("decode");
        assert_eq!(roundtrip, payload);

        // O codec Java le todas as posicoes e guarda so as 512 primeiras;
        // aqui o payload cru pode chegar maior e `positions()` corta igual.
        let mut raw_positions: Vec<i32> = Vec::new();
        for index in 0..(BLOCKED_HIGHLIGHT_MAX_POSITIONS as i32 + 5) {
            raw_positions.extend_from_slice(&[index, 0, 0]);
        }
        raw_positions.push(777); // sobra parcial (nao forma BlockPos) -> ignorada.
        let raw = MultiblockBlockedHighlightPayload {
            dimension: "minecraft:the_nether".to_string(),
            controller_x: 1,
            controller_y: 2,
            controller_z: 3,
            positions: raw_positions,
            duration_millis: 50,
        };
        let bytes = mod_api::encode_payload(&raw, 200_000).expect("encode cru");
        let decoded: MultiblockBlockedHighlightPayload =
            mod_api::decode_payload(&bytes).expect("decode cru");
        let decoded_positions = decoded.positions();
        assert_eq!(decoded_positions.len(), BLOCKED_HIGHLIGHT_MAX_POSITIONS);
        assert_eq!(
            decoded_positions[BLOCKED_HIGHLIGHT_MAX_POSITIONS - 1],
            [BLOCKED_HIGHLIGHT_MAX_POSITIONS as i32 - 1, 0, 0]
        );

        // Vazio / sem posicoes.
        let empty = MultiblockBlockedHighlightPayload::new("minecraft:overworld", [0, 0, 0], &[], 0);
        assert!(empty.positions().is_empty());
        assert_eq!(empty.positions.len(), 0);
    }

    #[test]
    fn apply_blocked_highlight_adds_replaces_and_removes_on_empty() {
        let _global = lock_global_client_test();
        use crate::highlights::blocked_snapshot;

        let dimension = "infinity_nexus_multiblock:network_highlight_test";
        let payload = MultiblockBlockedHighlightPayload::new(
            dimension,
            [4, 70, -2],
            &[[5, 70, -2], [6, 70, -2]],
            1500,
        );
        apply_blocked_highlight(&payload, 5_000);
        let snapshot = blocked_snapshot();
        let entry = snapshot
            .iter()
            .find(|entry| entry.dimension == dimension && entry.controller == [4, 70, -2])
            .expect("destaque adicionado");
        assert_eq!(entry.positions, vec![[5, 70, -2], [6, 70, -2]]);
        assert_eq!(entry.expires_at, 6_500);

        // Mesmo controlador com outra lista substitui.
        let replaced = MultiblockBlockedHighlightPayload::new(
            dimension,
            [4, 70, -2],
            &[[9, 70, -2]],
            100,
        );
        apply_blocked_highlight(&replaced, 6_000);
        let snapshot = blocked_snapshot();
        let entries: Vec<_> = snapshot
            .iter()
            .filter(|entry| entry.dimension == dimension && entry.controller == [4, 70, -2])
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].positions, vec![[9, 70, -2]]);
        assert_eq!(entries[0].expires_at, 6_100);

        // Lista vazia (fim de montagem sem bloqueios) remove o destaque.
        let empty = MultiblockBlockedHighlightPayload::new(dimension, [4, 70, -2], &[], 100);
        apply_blocked_highlight(&empty, 6_000);
        let snapshot = blocked_snapshot();
        assert!(snapshot
            .iter()
            .all(|entry| !(entry.dimension == dimension && entry.controller == [4, 70, -2])));

        // Duracao negativa expira no proprio instante (`max(0, duration)`).
        let negative = MultiblockBlockedHighlightPayload::new(
            dimension,
            [8, 70, 1],
            &[[8, 71, 1]],
            -500,
        );
        apply_blocked_highlight(&negative, 7_000);
        let snapshot = blocked_snapshot();
        let entry = snapshot
            .iter()
            .find(|entry| entry.dimension == dimension && entry.controller == [8, 70, 1])
            .expect("destaque com duracao negativa");
        assert_eq!(entry.expires_at, 7_000);
    }

    #[test]
    fn booster_highlight_payloads_round_trip_and_cap_positions() {
        let positions: Vec<[i32; 3]> = (0..(BOOSTER_HIGHLIGHT_MAX_POSITIONS as i32 + 30))
            .map(|index| [index, 70, -index])
            .collect();
        let payload = BoosterHighlightPayload::new(
            "minecraft:the_end",
            [10, 70, 20],
            &positions,
            10_000,
        );
        assert_eq!(payload.controller(), [10, 70, 20]);
        assert_eq!(
            payload.positions.len(),
            BOOSTER_HIGHLIGHT_MAX_POSITIONS * 3,
            "MAX_POSITIONS no construtor"
        );
        let decoded_positions = payload.positions();
        assert_eq!(decoded_positions.len(), BOOSTER_HIGHLIGHT_MAX_POSITIONS);
        assert_eq!(decoded_positions[0], [0, 70, 0]);
        assert_eq!(
            decoded_positions[BOOSTER_HIGHLIGHT_MAX_POSITIONS - 1],
            [
                BOOSTER_HIGHLIGHT_MAX_POSITIONS as i32 - 1,
                70,
                -(BOOSTER_HIGHLIGHT_MAX_POSITIONS as i32 - 1)
            ]
        );
        assert_eq!(payload.duration_millis, BOOSTER_HIGHLIGHT_DURATION_MILLIS);

        let bytes = mod_api::encode_payload(&payload, 200_000).expect("encode");
        let roundtrip: BoosterHighlightPayload =
            mod_api::decode_payload(&bytes).expect("decode");
        assert_eq!(roundtrip, payload);

        // Payload cru maior que 512: `positions()` corta como o decode Java.
        let mut raw_positions: Vec<i32> = Vec::new();
        for index in 0..(BOOSTER_HIGHLIGHT_MAX_POSITIONS as i32 + 4) {
            raw_positions.extend_from_slice(&[index, 0, 0]);
        }
        raw_positions.push(99);
        let raw = BoosterHighlightPayload {
            dimension: "minecraft:overworld".to_string(),
            controller_x: 1,
            controller_y: 2,
            controller_z: 3,
            positions: raw_positions,
            duration_millis: 50,
        };
        let bytes = mod_api::encode_payload(&raw, 200_000).expect("encode cru");
        let decoded: BoosterHighlightPayload =
            mod_api::decode_payload(&bytes).expect("decode cru");
        let decoded_positions = decoded.positions();
        assert_eq!(decoded_positions.len(), BOOSTER_HIGHLIGHT_MAX_POSITIONS);
        assert_eq!(
            decoded_positions[BOOSTER_HIGHLIGHT_MAX_POSITIONS - 1],
            [BOOSTER_HIGHLIGHT_MAX_POSITIONS as i32 - 1, 0, 0]
        );

        let empty =
            BoosterHighlightPayload::new("minecraft:overworld", [0, 0, 0], &[], 0);
        assert!(empty.positions().is_empty());

        // Payload C2S de pedido (`BlockPos`).
        let request = RequestBoosterHighlightPayload::new([-3, 64, 12]);
        assert_eq!(request.pos(), [-3, 64, 12]);
        let bytes = mod_api::encode_payload(&request, 1024).expect("encode request");
        let decoded: RequestBoosterHighlightPayload =
            mod_api::decode_payload(&bytes).expect("decode request");
        assert_eq!(decoded, request);
    }

    #[test]
    fn apply_booster_highlight_adds_replaces_and_clears_on_empty() {
        use crate::highlights::booster_snapshot;

        let _global = lock_global_client_test();

        let dimension = "infinity_nexus_multiblock:network_booster_test";
        let payload = BoosterHighlightPayload::new(
            dimension,
            [2, 64, -5],
            &[[3, 64, -5], [4, 64, -5]],
            BOOSTER_HIGHLIGHT_DURATION_MILLIS,
        );
        apply_booster_highlight(&payload, 5_000);
        let snapshot = booster_snapshot();
        let entry = snapshot
            .iter()
            .find(|entry| entry.dimension == dimension && entry.controller == [2, 64, -5])
            .expect("destaque de booster adicionado");
        assert_eq!(entry.positions, vec![[3, 64, -5], [4, 64, -5]]);
        assert_eq!(entry.expires_at, 15_000);

        let replaced = BoosterHighlightPayload::new(
            dimension,
            [2, 64, -5],
            &[[9, 64, -5]],
            200,
        );
        apply_booster_highlight(&replaced, 6_000);
        let snapshot = booster_snapshot();
        let entries: Vec<_> = snapshot
            .iter()
            .filter(|entry| entry.dimension == dimension && entry.controller == [2, 64, -5])
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].positions, vec![[9, 64, -5]]);
        assert_eq!(entries[0].expires_at, 6_200);

        let empty = BoosterHighlightPayload::new(dimension, [2, 64, -5], &[], 200);
        apply_booster_highlight(&empty, 6_000);
        let snapshot = booster_snapshot();
        assert!(snapshot
            .iter()
            .all(|entry| !(entry.dimension == dimension && entry.controller == [2, 64, -5])));

        let negative = BoosterHighlightPayload::new(dimension, [2, 64, -5], &[[1, 1, 1]], -10);
        apply_booster_highlight(&negative, 7_000);
        let snapshot = booster_snapshot();
        let entry = snapshot
            .iter()
            .find(|entry| entry.dimension == dimension && entry.controller == [2, 64, -5])
            .expect("destaque com duracao negativa");
        assert_eq!(entry.expires_at, 7_000);
        crate::highlights::clear_boosters_for_test();
    }

    #[test]
    fn pending_request_booster_highlight_queues_and_clears() {
        let _global = lock_global_client_test();
        let before = pending_request_booster_highlight();
        queue_request_booster_highlight([5, 6, 7]);
        assert_eq!(
            pending_request_booster_highlight(),
            Some(RequestBoosterHighlightPayload::new([5, 6, 7]))
        );
        clear_pending();
        assert_eq!(pending_request_booster_highlight(), None);
        let _ = before;
    }

    #[test]
    fn world_item_sync_payload_round_trips_frames_and_clamps_64() {
        // 70 entradas: o construtor corta em MAX_SYNCED_SLOTS como o Java.
        let slots: Vec<(i32, String)> = (0..70).map(|i| (i, "{}".to_string())).collect();
        let payload =
            WorldItemSyncPayload::new([1, 64, -2], true, true, false, 5, 20, slots);
        assert_eq!(payload.pos(), [1, 64, -2]);
        assert_eq!(payload.slot_indices.len(), WORLD_ITEM_MAX_SYNCED_SLOTS);
        assert!(payload
            .stack_chunks
            .iter()
            .all(|chunk| !chunk.is_empty() && chunk.len() <= WORLD_ITEM_STACK_CHUNK_BYTES));
        let bytes = mod_api::encode_payload(&payload, 100_000).expect("encode");
        let decoded: WorldItemSyncPayload =
            mod_api::decode_payload(&bytes).expect("decode");
        assert_eq!(decoded, payload);
        let mut calls = 0;
        let slots = decoded
            .decoded_slots_with(|_| {
                calls += 1;
                Ok::<Option<ItemStack>, ()>(None)
            })
            .expect("slots");
        assert_eq!(slots.len(), WORLD_ITEM_MAX_SYNCED_SLOTS);
        assert_eq!(slots[0], (0, None));
        assert_eq!(slots[63].0, 63);
        assert_eq!(calls, 0, "{{}} vira None sem chamar o decoder");

        // Payload cru com mais de 64 entradas: decode corta em 64.
        let frames = "2:{}".repeat(70);
        let raw = WorldItemSyncPayload {
            x: 0,
            y: 0,
            z: 0,
            formed: false,
            enabled: true,
            processing: false,
            progress: 0,
            max_progress: 0,
            slot_indices: (0..70).collect(),
            stack_chunks: split_export_chunks(&frames, WORLD_ITEM_STACK_CHUNK_BYTES),
        };
        let slots = raw
            .decoded_slots_with(|_| Ok::<Option<ItemStack>, ()>(None))
            .expect("corta 64");
        assert_eq!(slots.len(), WORLD_ITEM_MAX_SYNCED_SLOTS);

        // JSON maior que o limite de String do codec tipado: quebrado em
        // chunks e remontado identico.
        let big_json = format!(
            "{{\"id\":\"minecraft:stone\",\"components\":{{\"minecraft:custom_name\":\"{}\"}}}}",
            "x".repeat(5000)
        );
        assert!(big_json.len() > 4096);
        let big = WorldItemSyncPayload::new(
            [4, 5, 6],
            true,
            true,
            true,
            1,
            2,
            vec![(7, big_json.clone())],
        );
        assert!(big.stack_chunks.len() > 1);
        let bytes = mod_api::encode_payload(&big, 100_000).expect("encode grande");
        let decoded: WorldItemSyncPayload =
            mod_api::decode_payload(&bytes).expect("decode grande");
        let mut seen = None;
        let slots = decoded
            .decoded_slots_with(|json| {
                seen = Some(json.to_string());
                Ok::<Option<ItemStack>, ()>(None)
            })
            .expect("slots grandes");
        assert_eq!(slots, vec![(7, None)]);
        assert_eq!(seen.as_deref(), Some(big_json.as_str()));

        // Erro do decoder de item recusa o corpo inteiro (handler nao roda).
        let rejected = decoded
            .decoded_slots_with(|_| Err::<Option<ItemStack>, &str>("bad item"));
        assert!(rejected.is_none());

        // Framing invalido ou contagem divergente: recusado.
        let mut bad_framing = payload.clone();
        bad_framing.stack_chunks = vec!["abc".to_string()];
        assert!(bad_framing
            .decoded_slots_with(|_| Ok::<Option<ItemStack>, ()>(None))
            .is_none());
        let mut mismatch = payload.clone();
        mismatch.slot_indices.push(99);
        assert!(mismatch
            .decoded_slots_with(|_| Ok::<Option<ItemStack>, ()>(None))
            .is_none());
    }

    #[test]
    fn world_item_sync_from_snapshot_skips_encoder_for_empty_stacks() {
        let snapshot = crate::world_item_controller::WorldItemSyncSnapshot {
            formed: true,
            enabled: true,
            processing: false,
            progress: 3,
            max_progress: 20,
            slots: vec![(0, None), (4, None)],
        };
        let payload = WorldItemSyncPayload::from_snapshot_with(
            [1, 2, 3],
            &snapshot,
            |_stack| panic!("stack vazio nao chama o encoder"),
        );
        assert!(payload.formed);
        assert!(payload.enabled);
        assert_eq!(payload.progress, 3);
        assert_eq!(payload.max_progress, 20);
        let slots = payload
            .decoded_slots_with(|_| -> Result<Option<ItemStack>, ()> {
                panic!("stack vazio nao chama o decoder")
            })
            .expect("slots");
        assert_eq!(slots, vec![(0, None), (4, None)]);
    }

    #[test]
    fn set_world_items_enabled_payload_round_trips_and_queues() {
        let _global = lock_global_client_test();
        let payload = SetWorldItemsEnabledPayload::new([5, 70, -4], false);
        assert_eq!(payload.pos(), [5, 70, -4]);
        assert!(!payload.enabled);
        let bytes = mod_api::encode_payload(&payload, 1024).expect("encode");
        let decoded: SetWorldItemsEnabledPayload =
            mod_api::decode_payload(&bytes).expect("decode");
        assert_eq!(decoded, payload);

        queue_set_world_items_enabled([1, 2, 3], true);
        assert_eq!(
            pending_set_world_items_enabled(),
            Some(SetWorldItemsEnabledPayload::new([1, 2, 3], true))
        );
        clear_pending();
        assert_eq!(pending_set_world_items_enabled(), None);
    }

    #[test]
    fn deliver_world_item_sync_requires_controller_and_applies_client_state() {
        use mod_api::testing::FakeHost;

        let _global = lock_global_client_test();
        let mut host = FakeHost::new();
        let dimension = "minecraft:overworld";
        let pos = [12, 70, -7];
        crate::world_item_controller::clear_client();

        // Sem BE na posicao: nada aplicado.
        let payload = WorldItemSyncPayload::new(
            pos,
            true,
            false,
            true,
            4,
            10,
            vec![],
        );
        deliver_world_item_sync_in_dimension(&mut host, dimension, &payload);
        assert_eq!(
            crate::world_item_controller::client_controller(dimension, pos),
            crate::world_item_controller::WorldItemController::default()
        );

        // BE sem MenuLayout nao e' controlador: nada aplicado.
        host.level.block_entity(pos).data.insert(
            "dummy".into(),
            mod_api::Tag::Int(1),
        );
        deliver_world_item_sync_in_dimension(&mut host, dimension, &payload);
        assert_eq!(
            crate::world_item_controller::client_controller(dimension, pos),
            crate::world_item_controller::WorldItemController::default()
        );

        // BE controlador: aplica o estado do payload no mapa do cliente.
        host.level.block_entity(pos).data.insert(
            crate::persistence::KEY_MENU_LAYOUT.into(),
            mod_api::Tag::Compound(mod_api::Compound::new()),
        );
        deliver_world_item_sync_in_dimension(&mut host, dimension, &payload);
        let synced = crate::world_item_controller::client_controller(dimension, pos);
        assert!(!synced.is_enabled());
        assert!(synced.client_formed());
        assert!(synced.client_processing());
        assert_eq!(synced.client_progress(), 4);
        assert_eq!(synced.client_previous_progress(), 4);
        assert_eq!(synced.client_max_progress(), 10);

        // Payload invalido (framing quebrado) nao altera o estado aplicado.
        let mut bad = payload.clone();
        bad.progress = 99;
        bad.stack_chunks = vec!["x".to_string()];
        bad.slot_indices = vec![0];
        deliver_world_item_sync_in_dimension(&mut host, dimension, &bad);
        assert_eq!(
            crate::world_item_controller::client_controller(dimension, pos).client_progress(),
            4
        );
        crate::world_item_controller::clear_client();
    }

    #[test]
    fn apply_set_world_items_enabled_toggles_runtime_and_immediate_sync() {
        use crate::state::{self, Runtime};

        let _global = lock_global_client_test();
        let _state_guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut host = MenuTestHost::new();
        let dimension = "minecraft:overworld";
        let pos = [18, 64, 9];
        crate::state::reset(dimension, pos);
        host.inner.level.block_entity(pos).data.insert(
            crate::persistence::KEY_MENU_LAYOUT.into(),
            mod_api::Tag::Compound(mod_api::Compound::new()),
        );
        let mut runtime = Runtime::default();
        runtime.world_items.sync_pending = true;
        state::store(dimension, pos, runtime);

        apply_set_world_items_enabled(&mut host, dimension, pos, false);
        let after = state::load(dimension, pos);
        assert!(!after.world_items.is_enabled());
        assert!(!after.world_items.sync_pending, "syncNow imediato limpa pending");
        assert!(!after.world_items.last_enabled);

        // Mesmo valor: setEnabled nao marca pending nem re-sincroniza.
        apply_set_world_items_enabled(&mut host, dimension, pos, false);
        assert!(!state::load(dimension, pos).world_items.sync_pending);

        // BE que nao e' controlador: ignorado.
        host.inner.level.block_entity(pos).data.clear();
        apply_set_world_items_enabled(&mut host, dimension, pos, true);
        assert!(!state::load(dimension, pos).world_items.is_enabled());

        // Sem BE na posicao: ignorado.
        apply_set_world_items_enabled(&mut host, dimension, [9, 9, 9], false);
        assert!(state::load(dimension, [9, 9, 9]).world_items.is_enabled());

        // Restaura o controlador: reabilita e reenvia stacks.
        host.inner.level.block_entity(pos).data.insert(
            crate::persistence::KEY_MENU_LAYOUT.into(),
            mod_api::Tag::Compound(mod_api::Compound::new()),
        );
        apply_set_world_items_enabled(&mut host, dimension, pos, true);
        let reenabled = state::load(dimension, pos);
        assert!(reenabled.world_items.is_enabled());
        assert!(reenabled.world_items.last_enabled);
        assert!(!reenabled.world_items.sync_pending);
        state::reset(dimension, pos);
    }

    #[test]
    fn current_world_item_snapshot_reads_state_without_mutating_pending() {
        use crate::state::{self, Runtime};

        let _state_guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut host = MenuTestHost::new();
        let dimension = "minecraft:overworld";
        let pos = [22, 70, -3];
        state::reset(dimension, pos);
        {
            let data = &mut host.inner.level.block_entity(pos).data;
            data.insert(
                crate::persistence::KEY_MENU_LAYOUT.into(),
                mod_api::Tag::Compound(mod_api::Compound::new()),
            );
            state::set_formed(data, true);
        }
        let mut runtime = Runtime::default();
        runtime.world_items.enabled = false;
        runtime.world_items.sync_pending = true;
        runtime.world_items.last_formed = true;
        runtime.world_items.last_progress = 7;
        state::store(dimension, pos, runtime);

        let level = host.inner.level.level();
        let entity = host.block_entity(level, pos).expect("controller entity");
        let snapshot =
            current_world_item_snapshot(&host, entity, dimension, pos).expect("snapshot");
        assert!(!snapshot.enabled);
        assert!(snapshot.formed);
        assert!(snapshot.slots.is_empty());

        // O reenvio pontual nao mexe no estado pendente/ultimo sincronizado.
        let after = state::load(dimension, pos);
        assert!(after.world_items.sync_pending);
        assert!(after.world_items.last_formed);
        assert_eq!(after.world_items.last_progress, 7);
        state::reset(dimension, pos);
    }

    #[test]
    fn handle_set_world_items_enabled_validates_session_and_position() {
        use crate::state::{self, Runtime};

        let _global = lock_global_client_test();
        let _state_guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _world = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let mut host = MenuTestHost::new();
        let dimension = "minecraft:overworld";
        let pos = [3, 70, 5];
        crate::state::reset(dimension, pos);
        host.inner.level.block_entity(pos).data.insert(
            crate::persistence::KEY_MENU_LAYOUT.into(),
            mod_api::Tag::Compound(mod_api::Compound::new()),
        );
        state::store(dimension, pos, Runtime::default());

        let uuid = 0x4444_0001u128;
        host.inner.join(uuid, 9);
        let player = host.inner.player(uuid).expect("fake player");

        // Sem sessao/menu aberto: nao aplica.
        handle_set_world_items_enabled(
            &mut host,
            player,
            &SetWorldItemsEnabledPayload::new(pos, false),
        );
        assert!(state::load(dimension, pos).world_items.is_enabled());

        // Sessao gravada na abertura (singleplayer/Acting fallback) em pos.
        with_sessions(|map| {
            map.insert(
                uuid,
                MenuSession {
                    pos,
                    dimension: dimension.to_string(),
                    window: None,
                    menu: None,
                },
            );
        });
        // Posicao diferente da sessao: nao aplica.
        handle_set_world_items_enabled(
            &mut host,
            player,
            &SetWorldItemsEnabledPayload::new([pos[0] + 1, pos[1], pos[2]], false),
        );
        assert!(state::load(dimension, pos).world_items.is_enabled());

        // Posicao da sessao + controlador: aplica.
        handle_set_world_items_enabled(
            &mut host,
            player,
            &SetWorldItemsEnabledPayload::new(pos, false),
        );
        assert!(!state::load(dimension, pos).world_items.is_enabled());

        with_sessions(|map| {
            map.remove(&uuid);
        });
        state::reset(dimension, pos);
    }

    #[test]
    fn handle_request_booster_highlight_validates_and_sends_payload() {
        use crate::state;
        use mod_api::{Compound, StructureRotation, Tag};

        let _global = lock_global_client_test();
        let _world = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let with_id = "infinity_nexus_multiblock:network_booster_with_upgrades";
        let none_id = "infinity_nexus_multiblock:network_booster_no_upgrades";
        let with_definition = booster_network_definition(with_id, true);
        let none_definition = booster_network_definition(none_id, false);

        with_network_definitions(vec![with_definition.clone(), none_definition], || {
            let mut host = MenuTestHost::new();
            let dimension = "minecraft:overworld";
            let pos = [3, 70, 5];
            let rotation = StructureRotation::Clockwise90;
            let expected_positions = with_definition.upgrade_members(pos, rotation);
            let uuid = 0x4444_0002u128;

            let setup_entity = |host: &mut MenuTestHost,
                                at: [i32; 3],
                                controller: bool,
                                definition_id: Option<&str>| {
                let mut nbt = Compound::new();
                if controller {
                    nbt.insert(
                        crate::persistence::KEY_MENU_LAYOUT.into(),
                        Tag::Compound(Compound::new()),
                    );
                }
                if let Some(definition_id) = definition_id {
                    nbt.insert(
                        state::KEY_DEFINITION.into(),
                        Tag::String(definition_id.into()),
                    );
                }
                state::set_rotation(&mut nbt, rotation);
                host.inner.level.block_entity(at).data = nbt;
            };
            let set_session = |at: [i32; 3]| {
                with_sessions(|map| {
                    map.insert(
                        uuid,
                        MenuSession {
                            pos: at,
                            dimension: dimension.to_string(),
                            window: None,
                            menu: None,
                        },
                    );
                });
            };

            host.inner.join(uuid, 9);
            let player = host.inner.player(uuid).expect("fake player");
            clear_last_booster_highlight_sent();
            setup_entity(&mut host, pos, true, Some(with_id));
            set_session(pos);

            // Sem sessao gravada: nao envia.
            with_sessions(|map| {
                map.remove(&uuid);
            });
            handle_request_booster_highlight(
                &mut host,
                player,
                &RequestBoosterHighlightPayload::new(pos),
            );
            assert_eq!(last_booster_highlight_sent(), None);

            // Sessao em `pos`, controlador com definicao/upgrades/rotacao:
            // envia as posicoes de upgrade com a duracao de 10 s.
            set_session(pos);
            handle_request_booster_highlight(
                &mut host,
                player,
                &RequestBoosterHighlightPayload::new(pos),
            );
            assert_eq!(
                last_booster_highlight_sent(),
                Some(BoosterHighlightPayload::new(
                    dimension,
                    pos,
                    &expected_positions,
                    BOOSTER_HIGHLIGHT_DURATION_MILLIS,
                ))
            );

            // Posicao diferente da sessao: nao envia.
            clear_last_booster_highlight_sent();
            handle_request_booster_highlight(
                &mut host,
                player,
                &RequestBoosterHighlightPayload::new([pos[0] + 1, pos[1], pos[2]]),
            );
            assert_eq!(last_booster_highlight_sent(), None);

            // BE presente mas sem `MenuLayout`: nao e' controlador.
            clear_last_booster_highlight_sent();
            setup_entity(&mut host, pos, false, Some(with_id));
            handle_request_booster_highlight(
                &mut host,
                player,
                &RequestBoosterHighlightPayload::new(pos),
            );
            assert_eq!(last_booster_highlight_sent(), None);

            // Controlador sem definicao no NBT: nao envia.
            clear_last_booster_highlight_sent();
            setup_entity(&mut host, pos, true, None);
            handle_request_booster_highlight(
                &mut host,
                player,
                &RequestBoosterHighlightPayload::new(pos),
            );
            assert_eq!(last_booster_highlight_sent(), None);

            // Definicao sem upgrades: `booster_positions` devolve None.
            clear_last_booster_highlight_sent();
            setup_entity(&mut host, pos, true, Some(none_id));
            handle_request_booster_highlight(
                &mut host,
                player,
                &RequestBoosterHighlightPayload::new(pos),
            );
            assert_eq!(last_booster_highlight_sent(), None);

            // Longe do olho do jogador (raio 32 de `stillValid`): nao envia.
            clear_last_booster_highlight_sent();
            let far = [40, 70, 5];
            setup_entity(&mut host, far, true, Some(with_id));
            set_session(far);
            handle_request_booster_highlight(
                &mut host,
                player,
                &RequestBoosterHighlightPayload::new(far),
            );
            assert_eq!(last_booster_highlight_sent(), None);

            clear_last_booster_highlight_sent();
            with_sessions(|map| {
                map.remove(&uuid);
            });
        });
    }

    #[test]
    fn flush_pending_sends_all_five_payloads_once_and_clears() {
        let _global = lock_global_client_test();
        clear_pending();
        crate::test_support::with_registered_parts(|| {
            let mut host = crate::test_support::TestHost::new();
            queue_set_slot_lock([1, 2, 3], 4, true);
            queue_set_fluid_slot_tank([5, 6, 7], 8, 2);
            queue_tank_interact([9, 10, 11], "tank_a");
            queue_request_booster_highlight([12, 13, 14]);
            queue_set_world_items_enabled([15, 16, 17], false);

            flush_pending(&mut host);
            assert_eq!(host.sent_to_server.len(), 5);
            assert_eq!(pending_set_slot_lock(), None);
            assert_eq!(pending_set_fluid_slot_tank(), None);
            assert_eq!(pending_tank_interact(), None);
            assert_eq!(pending_request_booster_highlight(), None);
            assert_eq!(pending_set_world_items_enabled(), None);

            let bytes_for = |id: &str| {
                host.sent_to_server
                    .iter()
                    .find(|(payload_id, _)| payload_id.0 == id)
                    .map(|(_, bytes)| bytes.0.clone())
                    .unwrap_or_else(|| panic!("missing payload {id}"))
            };
            let set_lock: SetSlotLockPayload =
                mod_api::decode_payload(&bytes_for(SET_SLOT_LOCK_ID)).expect("set_slot_lock");
            assert_eq!(set_lock, SetSlotLockPayload::new([1, 2, 3], 4, true));
            let set_tank: SetFluidSlotTankPayload =
                mod_api::decode_payload(&bytes_for(SET_FLUID_SLOT_TANK_ID))
                    .expect("set_fluid_slot_tank");
            assert_eq!(set_tank, SetFluidSlotTankPayload::new([5, 6, 7], 8, 2));
            let interact: TankInteractPayload =
                mod_api::decode_payload(&bytes_for(TANK_INTERACT_ID)).expect("tank_interact");
            assert_eq!(interact, TankInteractPayload::new([9, 10, 11], "tank_a"));
            let booster: RequestBoosterHighlightPayload =
                mod_api::decode_payload(&bytes_for(REQUEST_BOOSTER_HIGHLIGHT_ID))
                    .expect("request_booster_highlight");
            assert_eq!(booster, RequestBoosterHighlightPayload::new([12, 13, 14]));
            let world_items: SetWorldItemsEnabledPayload =
                mod_api::decode_payload(&bytes_for(SET_WORLD_ITEMS_ENABLED_ID))
                    .expect("set_world_items_enabled");
            assert_eq!(
                world_items,
                SetWorldItemsEnabledPayload::new([15, 16, 17], false)
            );

            // Nada pendente: um segundo flush nao envia nada.
            flush_pending(&mut host);
            assert_eq!(host.sent_to_server.len(), 5);
        });
        clear_pending();
    }

    #[test]
    fn menu_payload_handlers_validate_kind_position_dimension_range_and_controller() {
        use crate::state::{self, Runtime};
        use mod_api::{Compound, MenuSlotBacking, Tag};

        let _global = lock_global_client_test();
        let _state_guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _world = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let dimension = "minecraft:overworld";
        let pos = [73, 81, -93];
        let far = [120, 81, -93];
        let uuid = 0x5555_0001u128;
        let set_session = |at: [i32; 3], dim: &str| {
            with_sessions(|map| {
                map.insert(
                    uuid,
                    MenuSession {
                        pos: at,
                        dimension: dim.to_string(),
                        window: Some(7),
                        menu: None,
                    },
                );
            });
        };
        state::reset(dimension, pos);
        state::reset(dimension, far);
        let mut host = MenuTestHost::new();
        host.set_eye_position(Some([73.5, 81.5, -93.5]));
        host.inner.join(uuid, 9);
        let player = host.inner.player(uuid).expect("fake player");
        let level = host.inner.level.level();
        for at in [pos, far] {
            host.inner.level.block_entity(at).data.insert(
                crate::persistence::KEY_MENU_LAYOUT.into(),
                Tag::Compound(Compound::new()),
            );
            state::store(dimension, at, Runtime::default());
        }
        let controller_backing = MenuSlotBacking::BlockEntity {
            level,
            pos,
            slot: 0,
        };
        let far_backing = MenuSlotBacking::BlockEntity {
            level,
            pos: far,
            slot: 0,
        };

        // Sem menu nem sessao: nao aplica.
        host.clear_container_menu();
        with_sessions(|map| {
            map.remove(&uuid);
        });
        handle_set_world_items_enabled(
            &mut host,
            player,
            &SetWorldItemsEnabledPayload::new(pos, false),
        );
        assert!(state::load(dimension, pos).world_items.is_enabled());

        // Sessao em outra posicao: nao aplica.
        set_session([pos[0] + 1, pos[1], pos[2]], dimension);
        let _ = far;
        handle_set_world_items_enabled(
            &mut host,
            player,
            &SetWorldItemsEnabledPayload::new(pos, false),
        );
        assert!(state::load(dimension, pos).world_items.is_enabled());

        // `player.containerMenu` nao e' MultiblockMenu: recusa sem cair na
        // sessao, mesmo com sessao valida.
        set_session(pos, dimension);
        host.set_container_menu(
            player,
            Some("minecraft:generic_9x6"),
            Some(controller_backing),
        );
        handle_set_world_items_enabled(
            &mut host,
            player,
            &SetWorldItemsEnabledPayload::new(pos, false),
        );
        assert!(state::load(dimension, pos).world_items.is_enabled());

        // Menu do controlador apontando para outro BE: recusa.
        host.set_container_menu(
            player,
            Some(crate::MENU_ID),
            Some(MenuSlotBacking::BlockEntity {
                level,
                pos: [pos[0] + 1, pos[1], pos[2]],
                slot: 0,
            }),
        );
        handle_set_world_items_enabled(
            &mut host,
            player,
            &SetWorldItemsEnabledPayload::new(pos, false),
        );
        assert!(state::load(dimension, pos).world_items.is_enabled());

        // Backing que nao e' BE: recusa.
        host.set_container_menu(player, Some(crate::MENU_ID), Some(MenuSlotBacking::Player(0)));
        handle_set_world_items_enabled(
            &mut host,
            player,
            &SetWorldItemsEnabledPayload::new(pos, false),
        );
        assert!(state::load(dimension, pos).world_items.is_enabled());

        // Backing desconhecido sem sessao valida: recusa.
        host.set_container_menu(player, Some(crate::MENU_ID), None);
        with_sessions(|map| {
            map.remove(&uuid);
        });
        handle_set_world_items_enabled(
            &mut host,
            player,
            &SetWorldItemsEnabledPayload::new(pos, false),
        );
        assert!(state::load(dimension, pos).world_items.is_enabled());

        // Dimensao do jogador diferente da sessao: recusa.
        set_session(pos, dimension);
        host.set_player_dimension(Some("minecraft:the_nether"));
        handle_set_world_items_enabled(
            &mut host,
            player,
            &SetWorldItemsEnabledPayload::new(pos, false),
        );
        assert!(state::load(dimension, pos).world_items.is_enabled());
        host.set_player_dimension(None);

        // Longe do controlador (raio 32 de stillValid): recusa.
        set_session(far, dimension);
        host.set_container_menu(player, Some(crate::MENU_ID), Some(far_backing));
        handle_set_world_items_enabled(
            &mut host,
            player,
            &SetWorldItemsEnabledPayload::new(far, false),
        );
        assert!(state::load(dimension, far).world_items.is_enabled());

        // BE que nao e' controlador (sem MenuLayout): recusa.
        set_session(pos, dimension);
        host.set_container_menu(player, Some(crate::MENU_ID), Some(controller_backing));
        host.inner.level.block_entity(pos).data.clear();
        handle_set_world_items_enabled(
            &mut host,
            player,
            &SetWorldItemsEnabledPayload::new(pos, false),
        );
        assert!(state::load(dimension, pos).world_items.is_enabled());

        // Restaura o controlador: menu valido aplica.
        host.inner.level.block_entity(pos).data.insert(
            crate::persistence::KEY_MENU_LAYOUT.into(),
            Tag::Compound(Compound::new()),
        );
        handle_set_world_items_enabled(
            &mut host,
            player,
            &SetWorldItemsEnabledPayload::new(pos, false),
        );
        assert!(!state::load(dimension, pos).world_items.is_enabled());

        // Fallback de sessao (sem MenuRef) tambem aplica.
        handle_set_world_items_enabled(
            &mut host,
            player,
            &SetWorldItemsEnabledPayload::new(pos, true),
        );
        assert!(state::load(dimension, pos).world_items.is_enabled());
        host.clear_container_menu();
        set_session(pos, dimension);
        handle_set_world_items_enabled(
            &mut host,
            player,
            &SetWorldItemsEnabledPayload::new(pos, false),
        );
        assert!(!state::load(dimension, pos).world_items.is_enabled());

        with_sessions(|map| {
            map.remove(&uuid);
        });
        state::reset(dimension, pos);
        state::reset(dimension, far);
    }

    #[test]
    fn set_slot_lock_and_set_fluid_slot_tank_handlers_validate_and_apply() {
        use crate::state::{self, Runtime};
        use mod_api::{Compound, MenuSlotBacking, Tag};

        let _state_guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dimension = "minecraft:overworld";
        let pos = [75, 82, -94];
        let uuid = 0x5555_0002u128;
        state::reset(dimension, pos);
        let mut host = MenuTestHost::new();
        host.set_eye_position(Some([75.5, 82.5, -94.5]));
        host.inner.join(uuid, 9);
        let player = host.inner.player(uuid).expect("fake player");
        host.inner.level.block_entity(pos).data.insert(
            crate::persistence::KEY_MENU_LAYOUT.into(),
            Tag::Compound(Compound::new()),
        );

        let mut runtime = Runtime::default();
        runtime.menu_layout = input_slot_layout();
        state::store(dimension, pos, runtime);

        // Sem menu/sessao: recusa antes de aplicar.
        handle_set_slot_lock(
            &mut host,
            player,
            &SetSlotLockPayload::new(pos, 0, true),
        );
        assert!(state::load(dimension, pos).slot_locks.is_empty());

        // Menu valido: trava o slot INPUT 0.
        let level = host.inner.level.level();
        host.set_container_menu(
            player,
            Some(crate::MENU_ID),
            Some(MenuSlotBacking::BlockEntity {
                level,
                pos,
                slot: 0,
            }),
        );
        handle_set_slot_lock(
            &mut host,
            player,
            &SetSlotLockPayload::new(pos, 0, true),
        );
        let loaded = state::load(dimension, pos);
        assert_eq!(loaded.slot_locks.len(), 1);
        assert_eq!(loaded.slot_locks[0].0, "input");
        assert_eq!(loaded.slot_locks[0].1.slot_index(), 0);
        assert!(loaded.pending_changed && loaded.pending_sync);

        // Indice sem placement no layout: recusa e nao mexe no runtime.
        handle_set_slot_lock(
            &mut host,
            player,
            &SetSlotLockPayload::new(pos, 1, true),
        );
        assert_eq!(state::load(dimension, pos).slot_locks.len(), 1);

        // Desbloquear remove a trava.
        handle_set_slot_lock(
            &mut host,
            player,
            &SetSlotLockPayload::new(pos, 0, false),
        );
        assert!(state::load(dimension, pos).slot_locks.is_empty());

        // Payload de tanque: runtime com tanques e layout FLUID.
        let mut runtime = Runtime::default();
        runtime
            .storage
            .configure(Some(&host.inner), &tank_definition(), true);
        runtime.menu_layout = fluid_slot_layout();
        runtime.pending_changed = false;
        runtime.pending_sync = false;
        state::store(dimension, pos, runtime);

        // Sem sessao registrada, mas com menu valido: aplica o tanque.
        handle_set_fluid_slot_tank(
            &mut host,
            player,
            &SetFluidSlotTankPayload::new(pos, 0, 1),
        );
        let loaded = state::load(dimension, pos);
        assert_eq!(
            loaded.fluid_slot_tanks,
            vec![("fluid".to_string(), "tank_b".to_string())]
        );
        assert!(loaded.pending_changed && loaded.pending_sync);

        // Tanque invalido nao reescreve.
        let before = loaded.fluid_slot_tanks.clone();
        handle_set_fluid_slot_tank(
            &mut host,
            player,
            &SetFluidSlotTankPayload::new(pos, 0, 9),
        );
        assert_eq!(state::load(dimension, pos).fluid_slot_tanks, before);

        // Posicao diferente do menu: recusa mesmo com sessao em outra posicao.
        with_sessions(|map| {
            map.insert(
                uuid,
                MenuSession {
                    pos: [pos[0] + 1, pos[1], pos[2]],
                    dimension: dimension.to_string(),
                    window: None,
                    menu: None,
                },
            );
        });
        host.clear_container_menu();
        handle_set_fluid_slot_tank(
            &mut host,
            player,
            &SetFluidSlotTankPayload::new(pos, 0, 0),
        );
        assert_eq!(state::load(dimension, pos).fluid_slot_tanks, before);
        with_sessions(|map| {
            map.remove(&uuid);
        });
        state::reset(dimension, pos);
    }

    #[test]
    fn tank_interact_rejects_oversize_tank_id_before_menu_lookup() {
        use crate::state::{self, Runtime};
        use mod_api::{Compound, Tag};

        let _state_guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dimension = "minecraft:overworld";
        let pos = [76, 83, -95];
        let uuid = 0x5555_0003u128;
        state::reset(dimension, pos);
        let mut host = MenuTestHost::new();
        host.set_eye_position(Some([76.5, 83.5, -95.5]));
        host.inner.join(uuid, 9);
        let player = host.inner.player(uuid).expect("fake player");
        host.inner.level.block_entity(pos).data.insert(
            crate::persistence::KEY_MENU_LAYOUT.into(),
            Tag::Compound(Compound::new()),
        );
        let mut runtime = Runtime::default();
        runtime
            .storage
            .configure(Some(&host.inner), &tank_definition(), true);
        runtime.menu_layout = fluid_slot_layout();
        runtime.pending_changed = false;
        runtime.pending_sync = false;
        state::store(dimension, pos, runtime);
        with_sessions(|map| {
            map.insert(
                uuid,
                MenuSession {
                    pos,
                    dimension: dimension.to_string(),
                    window: None,
                    menu: None,
                },
            );
        });
        let too_long = "x".repeat(TANK_ID_MAX_CHARS + 1);
        handle_tank_interact(
            &mut host,
            player,
            &TankInteractPayload::new(pos, too_long),
        );
        let after = state::load(dimension, pos);
        assert!(!after.pending_changed);
        assert!(!after.pending_sync);
        with_sessions(|map| {
            map.remove(&uuid);
        });
        state::reset(dimension, pos);
    }

    #[test]
    fn registered_world_item_sync_sends_to_chunk_watchers_and_single_player() {
        let _global = lock_global_client_test();
        crate::test_support::with_registered_parts(|| {
            let mut host = crate::test_support::TestHost::new();
            let watcher = host.join_player(211, 201);
            let player = host.join_player(212, 202);
            host.chunk_watchers.push(watcher);
            let level = host.inner.level.level();
            let snapshot = crate::world_item_controller::WorldItemSyncSnapshot {
                formed: true,
                enabled: true,
                processing: false,
                progress: 2,
                max_progress: 10,
                slots: vec![(0, None)],
            };

            send_world_item_sync(&mut host, level, [4, 70, 5], &snapshot);
            assert_eq!(host.sent_to_players.len(), 1);
            let (to, id, bytes) = host.sent_to_players[0].clone();
            assert_eq!(to, watcher);
            assert_eq!(id, PayloadId(WORLD_ITEM_SYNC_ID.into()));
            let payload: WorldItemSyncPayload =
                mod_api::decode_payload(&bytes.0).expect("world_item_sync");
            assert_eq!(payload.pos(), [4, 70, 5]);
            assert_eq!(payload.progress, 2);
            assert_eq!(payload.slot_indices, vec![0]);
            assert!(payload.formed && payload.enabled && !payload.processing);

            // Sem watcher no chunk: nao envia.
            host.sent_to_players.clear();
            host.chunk_watchers.clear();
            send_world_item_sync(&mut host, level, [4, 70, 5], &snapshot);
            assert!(host.sent_to_players.is_empty());

            // Reenvio pontual para um jogador.
            send_world_item_sync_to_player(&mut host, player, [4, 70, 5], &snapshot);
            assert_eq!(host.sent_to_players.len(), 1);
            let (to, id, bytes) = host.sent_to_players[0].clone();
            assert_eq!(to, player);
            assert_eq!(id, PayloadId(WORLD_ITEM_SYNC_ID.into()));
            let payload: WorldItemSyncPayload =
                mod_api::decode_payload(&bytes.0).expect("world_item_sync");
            assert_eq!(payload.pos(), [4, 70, 5]);
        });
    }

    #[test]
    fn flush_pending_without_registered_tokens_clears_queue_and_sends_nothing() {
        let _global = lock_global_client_test();
        clear_pending();
        crate::test_support::with_registered_parts(|| {
            let mut host = crate::test_support::TestHost::new();
            queue_set_slot_lock([1, 2, 3], 4, true);
            queue_set_fluid_slot_tank([5, 6, 7], 8, 2);
            queue_tank_interact([9, 10, 11], "tank_a");
            queue_request_booster_highlight([12, 13, 14]);
            queue_set_world_items_enabled([15, 16, 17], false);
            // Sem tokens registrados (ex.: logout/limpeza antes do flush): o
            // flush consome os pendentes e nao envia nada.
            clear_test_tokens();

            flush_pending(&mut host);
            assert!(host.sent_to_server.is_empty());
            assert_eq!(pending_set_slot_lock(), None);
            assert_eq!(pending_set_fluid_slot_tank(), None);
            assert_eq!(pending_tank_interact(), None);
            assert_eq!(pending_request_booster_highlight(), None);
            assert_eq!(pending_set_world_items_enabled(), None);

            // Um novo flush continua sendo no-op.
            flush_pending(&mut host);
            assert!(host.sent_to_server.is_empty());
        });
        clear_pending();
    }

    #[test]
    fn on_menu_closed_removes_only_matching_or_windowless_session() {
        let player_match = 0x6666_0001u128;
        let player_other = 0x6666_0002u128;
        let player_unknown = 0x6666_0003u128;
        with_sessions(|map| {
            map.insert(
                player_match,
                MenuSession {
                    pos: [1, 2, 3],
                    dimension: "minecraft:overworld".to_string(),
                    window: Some(4),
                    menu: None,
                },
            );
            map.insert(
                player_other,
                MenuSession {
                    pos: [4, 5, 6],
                    dimension: "minecraft:overworld".to_string(),
                    window: Some(9),
                    menu: None,
                },
            );
        });

        // Janela diferente da sessao: mantem.
        on_menu_closed(player_match, 5);
        assert_eq!(
            session(player_match).and_then(|session| session.window),
            Some(4)
        );

        // Jogador desconhecido: nao afeta ninguem.
        on_menu_closed(player_unknown, 4);
        assert!(session(player_unknown).is_none());
        assert!(session(player_match).is_some());
        assert!(session(player_other).is_some());

        // Janela igual: remove apenas o jogador daquela janela.
        on_menu_closed(player_match, 4);
        assert!(session(player_match).is_none());
        assert!(session(player_other).is_some());

        // Sessao sem janela conhecida: qualquer janela remove.
        with_sessions(|map| {
            map.insert(
                player_match,
                MenuSession {
                    pos: [1, 2, 3],
                    dimension: "minecraft:overworld".to_string(),
                    window: None,
                    menu: None,
                },
            );
        });
        on_menu_closed(player_match, 123);
        assert!(session(player_match).is_none());
        assert!(session(player_other).is_some());

        with_sessions(|map| {
            map.remove(&player_other);
            map.remove(&player_unknown);
        });
    }
}
