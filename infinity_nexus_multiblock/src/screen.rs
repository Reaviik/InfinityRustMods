//! Desenho da tela do controlador (NeoForge: `MultiblockScreen`).
//!
//! A tela aberta e' o `Screen` montado por `menu::screen_layout_for` com as
//! posicoes/dimensoes do layout da definicao (slots fora do layout ficam
//! ocultos); o `screen_draw_v2` desenha fundo, slots, barras, botoes e labels
//! ancorados na origem da tela.

use std::collections::BTreeMap;
use std::sync::Mutex;

use mod_api::{
    ClientHost, DrawContext, EntityTypeDimensions, FluidStack, GuiEntity, GuiEntityLook,
    GuiEntityView, Text,
};

use infinity_nexus_core::FluidTankRenderer;

use crate::components::StoredResource;
use crate::definitions::layout::{MultiblockMenuLayout, SlotPlacement, DEFAULT_TEXTURE};
use crate::definitions::types::{GuiDirection, GuiElement, GuiElementType, ItemSlotRole, SlotLock};
use crate::gui_render;
use crate::menu::{
    self, ClientFluidState, ClientStorageState, SyncedData, SPRITE_GUI_BASE,
};
use crate::entity_scan;
use crate::processing::EntityWorldContext;
use crate::recipe_state::AreaEntityCount;
use crate::state;
use crate::storage::MultiblockResourceStorage;

/// Cores do painel (`MultiblockScreen.PANEL_*`).
pub const PANEL_COLOR: u32 = 0xFFC6C6C6;
pub const PANEL_LIGHT: u32 = 0xFFFFFFFF;
pub const PANEL_DARK: u32 = 0xFF555555;

/// Deslocamento do texto desenhado (`drawGuiText`: `TEXT_X_OFFSET`/`TEXT_Y_OFFSET`).
pub const TEXT_X_OFFSET: i32 = -1;
pub const TEXT_Y_OFFSET: i32 = 1;

/// Sprite do slot padrao (`gui_base.png` em `SLOT_SPRITE_U/V`, 18x18).
pub const SLOT_SPRITE_U: f32 = 176.0;
pub const SLOT_SPRITE_V: f32 = 0.0;
pub const SLOT_SPRITE_SIZE: f32 = 18.0;

/// Titulo padrao quando o layout nao tem elemento `title`.
pub const FALLBACK_TITLE_X: i32 = 8;
pub const FALLBACK_TITLE_Y: i32 = 6;
pub const FALLBACK_TITLE_COLOR: u32 = 0xFF404040;

/// Cor de `PLAYER_INVENTORY` (`container.inventory`).
pub const PLAYER_INVENTORY_KEY: &str = "container.inventory";
pub const PLAYER_INVENTORY_FALLBACK: &str = "Inventory";

/// Frame das barras/botoes (`MultiblockGuiRender`: `drawFrame`/`drawBorder`).
pub const FRAME_BACKGROUND: u32 = 0xFF000000;
pub const FRAME_BORDER: u32 = 0xFF808080;
/// Overlay de hover dos botoes (`0x33FFFFFF`).
pub const HOVER_OVERLAY: u32 = 0x33FFFFFF;
/// Margem interna das barras (`BAR_INSET`).
pub const BAR_INSET: f32 = 1.0;
/// Cores do botao de info (`infoButtonColor`).
pub const INFO_OK_COLOR: u32 = 0xFF55FF55;
pub const INFO_WARN_COLOR: u32 = 0xFFFFAA00;
pub const INFO_BAD_COLOR: u32 = 0xFFFF5555;

/// Pin de trava do slot (`MultiblockScreen.PIN_*`).
pub const PIN_SIZE: f32 = 3.0;
pub const PIN_OFFSET_X: f32 = 13.0;
pub const PIN_OFFSET_Y: f32 = 0.0;
pub const PIN_LOCKED_COLOR: u32 = 0xFFFFC107;
pub const PIN_LOCKED_HOVER_COLOR: u32 = 0xFFFFF3B0;
pub const PIN_UNLOCKED_COLOR: u32 = 0x88555555;
pub const PIN_UNLOCKED_HOVER_COLOR: u32 = 0xCCFFFFFF;
pub const PIN_LOCKED_CENTER_COLOR: u32 = 0xFF6B4F00;
/// Cores do pin de fluido (`FLUID_PIN_*`).
pub const FLUID_PIN_COLOR: u32 = 0xFF29B6F6;
pub const FLUID_PIN_HOVER_COLOR: u32 = 0xFF81D4FA;
pub const FLUID_PIN_CENTER_COLOR: u32 = 0xFF0D47A1;
/// Fade do ghost desenhado sobre o slot vazio travado (`GHOST_FADE_COLOR`).
pub const GHOST_FADE_COLOR: u32 = 0xCC8B8B8B;
/// Botao de toggle de world items (`MultiblockScreen.MOTION_BUTTON_*` /
/// `TOGGLE_BUTTON_GAP`; no Java o botao usa `toggleButtonX(0)`).
pub const TOGGLE_BUTTON_SIZE: i32 = 20;
pub const TOGGLE_BUTTON_GAP: i32 = 1;
pub const TOGGLE_BUTTON_MARGIN: i32 = 3;
pub const TOGGLE_ON_COLOR: u32 = 0xFF2E7D32;
pub const TOGGLE_OFF_COLOR: u32 = 0xFF8E2A2A;
pub const TOGGLE_HOVER_COLOR: u32 = 0x40FFFFFF;

/// Chaves e fallbacks (en_us) do tooltip do botao de world items.
pub const WORLD_ITEM_ON_KEY: &str = "gui.infinity_nexus_multiblock.world_item.on";
pub const WORLD_ITEM_ON_FALLBACK: &str = "World items: ON";
pub const WORLD_ITEM_OFF_KEY: &str = "gui.infinity_nexus_multiblock.world_item.off";
pub const WORLD_ITEM_OFF_FALLBACK: &str = "World items: OFF";
pub const WORLD_ITEM_TOGGLE_KEY: &str = "gui.infinity_nexus_multiblock.world_item.toggle";
pub const WORLD_ITEM_TOGGLE_FALLBACK: &str = "Click to toggle displayed items (reduces lag)";

/// Chaves e fallbacks (en_us) do tooltip do pin de trava.
pub const SLOT_LOCK_LOCK_KEY: &str = "gui.infinity_nexus_multiblock.slot_lock.lock";
pub const SLOT_LOCK_LOCK_FALLBACK: &str = "Lock slot";
pub const SLOT_LOCK_UNLOCK_KEY: &str = "gui.infinity_nexus_multiblock.slot_lock.unlock";
pub const SLOT_LOCK_UNLOCK_FALLBACK: &str = "Unlock slot";
pub const SLOT_LOCK_EMPTY_KEY: &str = "gui.infinity_nexus_multiblock.slot_lock.empty";
pub const SLOT_LOCK_EMPTY_FALLBACK: &str = "Locked: empty";
pub const SLOT_LOCK_ITEM_KEY: &str = "gui.infinity_nexus_multiblock.slot_lock.item";
pub const SLOT_LOCK_ITEM_FALLBACK: &str = "Locked: %s";

/// Chaves e fallbacks (en_us) do tooltip do pin de fluido.
pub const FLUID_SLOT_TANK_KEY: &str = "gui.infinity_nexus_multiblock.fluid_slot.tank";
pub const FLUID_SLOT_TANK_FALLBACK: &str = "Tank: %s";
pub const FLUID_SLOT_TANK_INDEX_KEY: &str =
    "gui.infinity_nexus_multiblock.fluid_slot.tank_index";
pub const FLUID_SLOT_TANK_INDEX_FALLBACK: &str = "Tank %s of %s";
pub const FLUID_SLOT_AMOUNT_KEY: &str = "gui.infinity_nexus_multiblock.fluid_slot.amount";
pub const FLUID_SLOT_AMOUNT_FALLBACK: &str = "%s / %s mB";
pub const FLUID_SLOT_EMPTY_KEY: &str = "gui.infinity_nexus_multiblock.fluid_slot.empty";
pub const FLUID_SLOT_EMPTY_FALLBACK: &str = "No fluid tank available";
pub const FLUID_SLOT_CYCLE_KEY: &str = "gui.infinity_nexus_multiblock.fluid_slot.cycle";
pub const FLUID_SLOT_CYCLE_FALLBACK: &str = "Click to cycle the tank";
/// `Items.SPONGE` do `canInteractWithFluidBar`.
pub const SPONGE_ID: &str = "minecraft:sponge";
/// Itens vanilla cobertos pelo `ITEM_FLUIDS` default do jogo
/// (`builtin_item_fluid`: `BUCKET_IDS` + `BOTTLE_IDS`). Usados como fallback
/// por id canonico no cliente, onde `ITEM_FLUIDS.covers` depende da tabela de
/// chaves resolvidas do mod e pode nao conter itens vanilla nao pedidos.
pub const FLUID_ITEM_IDS: &[&str] = &[
    "minecraft:bucket",
    "minecraft:water_bucket",
    "minecraft:lava_bucket",
    "minecraft:glass_bottle",
    "minecraft:potion",
];

/// Chaves/traducoes de fallback (en_us) usadas no tooltip e nos codigos de
/// cor legados (`ChatFormatting`).
pub const INFO_TITLE_KEY: &str = "gui.infinity_nexus_multiblock.info.title";
pub const INFO_TITLE_FALLBACK: &str = "Machine status";
pub const INFO_BUILD_KEY: &str = "gui.infinity_nexus_multiblock.info.build";
pub const INFO_BUILD_FALLBACK: &str = "Structure";
pub const INFO_DIMENSION_KEY: &str = "gui.infinity_nexus_multiblock.info.dimension";
pub const INFO_DIMENSION_FALLBACK: &str = "Dimension";
pub const INFO_RECIPE_KEY: &str = "gui.infinity_nexus_multiblock.info.recipe";
pub const INFO_RECIPE_FALLBACK: &str = "Recipe";
pub const INFO_OK_KEY: &str = "gui.infinity_nexus_multiblock.info.ok";
pub const INFO_OK_FALLBACK: &str = "OK";
pub const INFO_FAIL_KEY: &str = "gui.infinity_nexus_multiblock.info.fail";
pub const INFO_FAIL_FALLBACK: &str = "Unavailable";
pub const INFO_NOT_APPLICABLE_KEY: &str = "gui.infinity_nexus_multiblock.info.not_applicable";
pub const INFO_NOT_APPLICABLE_FALLBACK: &str = "N/A";
pub const INFO_UNFORMED_KEY: &str = "gui.infinity_nexus_multiblock.info.unformed";
pub const INFO_UNFORMED_FALLBACK: &str = "Not formed";
pub const INFO_HINT_KEY: &str = "gui.infinity_nexus_multiblock.info.hint";
pub const INFO_HINT_FALLBACK: &str =
    "Green: ready; orange: structure not formed; red: recipe or dimension problem";
pub const BOOSTER_TITLE_KEY: &str = "gui.infinity_nexus_multiblock.booster.title";
pub const BOOSTER_TITLE_FALLBACK: &str = "Boosters";
pub const BOOSTER_OUTPUT_KEY: &str = "gui.infinity_nexus_multiblock.booster.output";
pub const BOOSTER_OUTPUT_FALLBACK: &str = "Output %s";
pub const BOOSTER_DAMAGE_KEY: &str = "gui.infinity_nexus_multiblock.booster.damage";
pub const BOOSTER_DAMAGE_FALLBACK: &str = "Damage %s";
pub const BOOSTER_SPEED_KEY: &str = "gui.infinity_nexus_multiblock.booster.speed";
pub const BOOSTER_SPEED_FALLBACK: &str = "Speed %s";
pub const BOOSTER_ENERGY_KEY: &str = "gui.infinity_nexus_multiblock.booster.energy";
pub const BOOSTER_ENERGY_FALLBACK: &str = "Energy %s";
pub const BOOSTER_EFFICIENCY_KEY: &str = "gui.infinity_nexus_multiblock.booster.efficiency";
pub const BOOSTER_EFFICIENCY_FALLBACK: &str = "Input %s";
pub const BOOSTER_THREADS_KEY: &str = "gui.infinity_nexus_multiblock.booster.threads";
pub const BOOSTER_THREADS_FALLBACK: &str = "Threads x%s";
pub const BOOSTER_HIGHLIGHT_KEY: &str = "gui.infinity_nexus_multiblock.booster.highlight";
pub const BOOSTER_HIGHLIGHT_FALLBACK: &str = "Click to highlight booster positions";
pub const PROGRESS_KEY: &str = "gui.infinity_nexus_multiblock.progress";
pub const PROGRESS_FALLBACK: &str = "Progress";
/// Tooltip da barra de energia (`gui.infinity_nexus_multiblock.energy`).
pub const ENERGY_KEY: &str = "gui.infinity_nexus_multiblock.energy";
pub const ENERGY_FALLBACK: &str = "Energy";
/// Tooltip da barra de fluido (`FluidTankRenderer.getTooltip`, chave do
/// `infinity_nexus_core` com a quantidade e a capacidade).
pub const FLUID_AMOUNT_KEY: &str = "infinity_nexus_core.tooltip.liquid.amount.with.capacity";
pub const FLUID_AMOUNT_FALLBACK: &str = "%s / %s mb";
pub const FLUID_EMPTY_TEXT: &str = "Empty";
pub const EMPTY_FLUID_ID: &str = "minecraft:empty";
pub const JEI_SHOW_RECIPES_KEY: &str = "gui.infinity_nexus_multiblock.jei.show_recipes";
pub const JEI_SHOW_RECIPES_FALLBACK: &str = "Click to view recipes in JEI";
/// Linha de quantidade do tooltip da lista de recursos
/// (`gui.infinity_nexus_multiblock.jei.amount`).
pub const JEI_AMOUNT_KEY: &str = "gui.infinity_nexus_multiblock.jei.amount";
pub const JEI_AMOUNT_FALLBACK: &str = "Amount: %s";
/// Id do JEI no Java (`ModList.get().isLoaded("jei")`) e id do porte
/// disponivel no Horizon (`jei_horizon.hmod`).
pub const JEI_MOD_ID: &str = "jei";
pub const JEI_HORIZON_MOD_ID: &str = "jei_horizon";

/// Codigos de cor legados (`ChatFormatting`) para as linhas de status.
pub const COLOR_GREEN: &str = "§a";
pub const COLOR_GOLD: &str = "§6";
pub const COLOR_GRAY: &str = "§7";
pub const COLOR_RED: &str = "§c";

/// Posicoes dos 54 slots do container pelo layout: o item do slot fica em
/// `(x, y + 1)` (o fundo do slot e' desenhado em `(x - 1, y)`); slots fora do
/// layout ficam `None` (ocultos).
pub fn slot_targets(layout: &MultiblockMenuLayout) -> Vec<Option<[f32; 2]>> {
    let mut targets = vec![None; menu::DEFAULT_SLOTS];
    for placement in &layout.slots {
        if let Ok(index) = usize::try_from(placement.index) {
            if index < menu::DEFAULT_SLOTS {
                targets[index] = Some([placement.x as f32, (placement.y + 1) as f32]);
            }
        }
    }
    targets
}

/// Converte a textura do layout (identificador Java
/// `namespace:textures/gui/foo.png`) no id de sprite da GUI do Horizon
/// (`namespace:gui/foo`).
pub fn texture_sprite(texture: &str) -> String {
    let (namespace, path) = match texture.split_once(':') {
        Some((namespace, path)) => (Some(namespace), path),
        None => (None, texture),
    };
    let path = path.strip_prefix("textures/").unwrap_or(path);
    let path = path.strip_suffix(".png").unwrap_or(path);
    match namespace {
        Some(namespace) if !namespace.is_empty() => format!("{namespace}:{path}"),
        _ => path.to_string(),
    }
}

/// `layout.texture() == MultiblockMenuLayout.DEFAULT_TEXTURE`.
pub fn is_default_gui(layout: &MultiblockMenuLayout) -> bool {
    layout.texture.as_deref() == Some(DEFAULT_TEXTURE)
}

/// `layout.texture() == null || isDefaultGui(layout)`: o fundo dos slots e as
/// barras usam o fundo padrao (painel/frame) em vez da textura customizada.
pub fn draws_default_gui(layout: &MultiblockMenuLayout) -> bool {
    layout.texture.is_none() || is_default_gui(layout)
}

/// Posicao absoluta na janela de um texto local do layout (`drawGuiText`:
/// `(x + TEXT_X_OFFSET, y + TEXT_Y_OFFSET)` em relacao a origem da tela).
pub fn gui_text_at(origin: [f32; 2], x: i32, y: i32) -> [f32; 2] {
    [
        origin[0] + (x + TEXT_X_OFFSET) as f32,
        origin[1] + (y + TEXT_Y_OFFSET) as f32,
    ]
}

/// Retangulos e cores do painel padrao (`drawPanel`): fundo, 1px claro no topo
/// e a esquerda, 1px escuro embaixo e a direita.
pub fn panel_parts(origin: [f32; 2], width: f32, height: f32) -> [([f32; 4], u32); 5] {
    let (x, y) = (origin[0], origin[1]);
    [
        ([x, y, width, height], PANEL_COLOR),
        ([x, y, width, 1.0], PANEL_LIGHT),
        ([x, y, 1.0, height], PANEL_LIGHT),
        ([x, y + height - 1.0, width, 1.0], PANEL_DARK),
        ([x + width - 1.0, y, 1.0, height], PANEL_DARK),
    ]
}

pub fn draw_panel(draw: &mut dyn DrawContext, origin: [f32; 2], width: f32, height: f32) {
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    for (rect, color) in panel_parts(origin, width, height) {
        draw.fill(rect, color);
    }
}

/// Blita a textura do layout em `(0, 0, width, height)` (ou o painel padrao
/// quando nao ha textura) e o fundo dos slots (`gui_base` em 176,0) quando a
/// textura e' nula ou a padrao.
pub fn draw_background(
    draw: &mut dyn DrawContext,
    origin: [f32; 2],
    layout: &MultiblockMenuLayout,
) {
    let width = layout.width as f32;
    let height = layout.height as f32;
    if let Some(texture) = layout.texture.as_deref() {
        let sprite = texture_sprite(texture);
        draw.sprite(
            &sprite,
            [0.0, 0.0, width, height],
            [origin[0], origin[1], width, height],
            None,
        );
    } else {
        draw_panel(draw, origin, width, height);
    }
    if draws_default_gui(layout) {
        draw_slot_backgrounds(draw, origin, layout);
    }
}

fn draw_slot_backgrounds(
    draw: &mut dyn DrawContext,
    origin: [f32; 2],
    layout: &MultiblockMenuLayout,
) {
    let src = [SLOT_SPRITE_U, SLOT_SPRITE_V, SLOT_SPRITE_SIZE, SLOT_SPRITE_SIZE];
    for element in &layout.elements {
        if element.kind != GuiElementType::Slot {
            continue;
        }
        let dst = [
            origin[0] + (element.x - 1) as f32,
            origin[1] + element.y as f32,
            SLOT_SPRITE_SIZE,
            SLOT_SPRITE_SIZE,
        ];
        draw.sprite(SPRITE_GUI_BASE, src, dst, None);
    }
}

fn fill_rect(draw: &mut dyn DrawContext, x: f32, y: f32, width: f32, height: f32, color: u32) {
    if width > 0.0 && height > 0.0 {
        draw.fill([x, y, width, height], color);
    }
}

/// Os 4 retangulos de 1px da borda (`MultiblockGuiRender.drawBorder`).
pub fn frame_border_parts(x: f32, y: f32, width: f32, height: f32) -> [([f32; 4], u32); 4] {
    [
        ([x, y, width, 1.0], FRAME_BORDER),
        ([x, y + height - 1.0, width, 1.0], FRAME_BORDER),
        ([x, y, 1.0, height], FRAME_BORDER),
        ([x + width - 1.0, y, 1.0, height], FRAME_BORDER),
    ]
}

/// `MultiblockGuiRender.drawBorder`.
pub fn draw_border(draw: &mut dyn DrawContext, x: f32, y: f32, width: f32, height: f32) {
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    for (rect, color) in frame_border_parts(x, y, width, height) {
        fill_rect(draw, rect[0], rect[1], rect[2], rect[3], color);
    }
}

/// `MultiblockGuiRender.drawFrame`: fundo preto + borda cinza.
pub fn draw_frame(draw: &mut dyn DrawContext, x: f32, y: f32, width: f32, height: f32) {
    fill_rect(draw, x, y, width, height, FRAME_BACKGROUND);
    draw_border(draw, x, y, width, height);
}

/// Retangulo interno da barra (`BAR_INSET` de margem em cada lado).
pub fn bar_inner(x: f32, y: f32, width: i32, height: i32) -> [f32; 4] {
    [
        x + BAR_INSET,
        y + BAR_INSET,
        (width - 2 * BAR_INSET as i32).max(0) as f32,
        (height - 2 * BAR_INSET as i32).max(0) as f32,
    ]
}

/// Retangulo preenchido de uma barra de progresso/energia/recurso:
/// `value` de `max` na direcao `direction` (aritmetica inteira do Java,
/// truncando e limitando ao vao interno).
pub fn bar_fill_rect(
    x: f32,
    y: f32,
    width: i32,
    height: i32,
    direction: GuiDirection,
    value: i64,
    max: i64,
) -> Option<[f32; 4]> {
    if max <= 0 {
        return None;
    }
    let inner_width = (width - 2 * BAR_INSET as i32).max(0);
    let inner_height = (height - 2 * BAR_INSET as i32).max(0);
    if inner_width <= 0 || inner_height <= 0 {
        return None;
    }
    let horizontal = matches!(direction, GuiDirection::Left | GuiDirection::Right);
    let span = if horizontal {
        inner_width as i128
    } else {
        inner_height as i128
    };
    let filled = ((value as i128 * span) / max as i128).clamp(0, span) as i32;
    if filled <= 0 {
        return None;
    }
    let inner = bar_inner(x, y, width, height);
    let (ix, iy, iw, ih) = (inner[0], inner[1], inner[2], inner[3]);
    let filled = filled as f32;
    Some(match direction {
        GuiDirection::Up => [ix, iy + ih - filled, iw, filled],
        GuiDirection::Down => [ix, iy, iw, filled],
        GuiDirection::Left => [ix + iw - filled, iy, filled, ih],
        GuiDirection::Right => [ix, iy, filled, ih],
    })
}

/// Retangulo direcionado de uma barra a partir do vao interno e do
/// preenchimento ja calculado (em pixels); `None` para preenchimento <= 0.
fn directed_bar_rect(
    inner: [f32; 4],
    direction: GuiDirection,
    filled: i32,
) -> Option<[f32; 4]> {
    if filled <= 0 {
        return None;
    }
    let [ix, iy, iw, ih] = inner;
    let filled = filled as f32;
    Some(match direction {
        GuiDirection::Up => [ix, iy + ih - filled, iw, filled],
        GuiDirection::Down => [ix, iy, iw, filled],
        GuiDirection::Left => [ix + iw - filled, iy, filled, ih],
        GuiDirection::Right => [ix, iy, filled, ih],
    })
}

/// `drawEnergyBar`: `filled = min(capacity, amount * span / capacity)` com
/// aritmetica inteira do Java (`span` = largura interna para LEFT/RIGHT,
/// altura interna para UP/DOWN); `None` sem capacidade, valor ou vao.
pub fn energy_bar_fill_rect(
    x: f32,
    y: f32,
    width: i32,
    height: i32,
    direction: GuiDirection,
    amount: i32,
    capacity: i32,
) -> Option<[f32; 4]> {
    if capacity <= 0 || amount <= 0 {
        return None;
    }
    let inner_width = (width - 2 * BAR_INSET as i32).max(0);
    let inner_height = (height - 2 * BAR_INSET as i32).max(0);
    if inner_width <= 0 || inner_height <= 0 {
        return None;
    }
    let horizontal = matches!(direction, GuiDirection::Left | GuiDirection::Right);
    let span = if horizontal { inner_width } else { inner_height };
    let filled = ((amount as i64 * span as i64) / capacity as i64)
        .min(capacity as i64)
        .clamp(0, i32::MAX as i64) as i32;
    directed_bar_rect(bar_inner(x, y, width, height), direction, filled)
}

/// `drawResourceBar`: `filled = min(span, amount * span / capacity)` (longs
/// do Java); `None` sem capacidade, valor ou vao.
pub fn resource_bar_fill_rect(
    x: f32,
    y: f32,
    width: i32,
    height: i32,
    direction: GuiDirection,
    amount: i64,
    capacity: i64,
) -> Option<[f32; 4]> {
    if capacity <= 0 || amount <= 0 {
        return None;
    }
    let inner_width = (width - 2 * BAR_INSET as i32).max(0);
    let inner_height = (height - 2 * BAR_INSET as i32).max(0);
    if inner_width <= 0 || inner_height <= 0 {
        return None;
    }
    let horizontal = matches!(direction, GuiDirection::Left | GuiDirection::Right);
    let span = if horizontal { inner_width } else { inner_height };
    let filled = ((amount as i128 * span as i128) / capacity as i128)
        .min(span as i128)
        .clamp(0, i32::MAX as i128) as i32;
    directed_bar_rect(bar_inner(x, y, width, height), direction, filled)
}

/// `storage.amount(index) > 0 ? storage.color(index) : element.color()`.
pub fn resource_bar_color(element_color: u32, amount: i64, storage_color: u32) -> u32 {
    if amount > 0 {
        storage_color
    } else {
        element_color
    }
}

/// `NumberFormat.getIntegerInstance().format(value)`: agrupamento de milhar
/// com `,` (locale `en_us`).
pub fn format_grouped_integer(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// `extractCustomTooltips` da barra de energia: `"<Energy>: amount / capacity
/// FE"`.
pub fn energy_tooltip_line(host: &dyn ClientHost, amount: i32, capacity: i32) -> String {
    format!(
        "{}: {} / {} FE",
        term(host, ENERGY_KEY),
        amount,
        capacity
    )
}

/// `FluidTankRenderer.getTooltip` (`SHOW_AMOUNT_AND_CAPACITY`): tanque vazio
/// mostra `"Empty"` e `"0 / capacity mb"` em cinza; com fluido, o nome do
/// fluido e `"amount / capacity mb"` em cinza (numeros agrupados com `,`).
pub fn fluid_tooltip_lines(
    host: &dyn ClientHost,
    capacity: i32,
    stack: Option<&FluidStack>,
) -> Vec<String> {
    let capacity = capacity.max(0) as u64;
    let fluid_id = stack
        .and_then(|stack| stack.key())
        .map(|key| key.id(host))
        .filter(|id| !id.is_empty() && id != EMPTY_FLUID_ID);
    let Some(id) = fluid_id else {
        return vec![
            FLUID_EMPTY_TEXT.to_string(),
            format!(
                "{}{}",
                COLOR_GRAY,
                fill_placeholders(
                    &term(host, FLUID_AMOUNT_KEY),
                    &["0".to_string(), format_grouped_integer(capacity)],
                )
            ),
        ];
    };
    let amount = stack.map_or(0, |stack| stack.amount as u64);
    vec![
        host.fluid_name(&id),
        format!(
            "{}{}",
            COLOR_GRAY,
            fill_placeholders(
                &term(host, FLUID_AMOUNT_KEY),
                &[
                    format_grouped_integer(amount),
                    format_grouped_integer(capacity),
                ],
            )
        ),
    ]
}

/// `extractCustomTooltips` da barra de recurso: nome do recurso (se houver)
/// e `"amount / capacity"` em decimais simples.
pub fn resource_tooltip_lines(
    storage: &MultiblockResourceStorage,
    index: usize,
) -> Vec<String> {
    let amount_line = format!("{} / {}", storage.amount(index), storage.capacity(index));
    let name = storage.display_name(index).plain();
    if name.is_empty() {
        vec![amount_line]
    } else {
        vec![name, amount_line]
    }
}

/// Cor do botao de info a partir dos 3 status sincronizados
/// (`[recipe, build, dimension]`; ver `SyncedData::info`).
pub fn info_button_color(info: [i32; 3]) -> u32 {
    let (recipe, build, dimension) = (info[0], info[1], info[2]);
    if recipe == 0 || dimension == 0 {
        INFO_BAD_COLOR
    } else if build == 0 {
        INFO_WARN_COLOR
    } else {
        INFO_OK_COLOR
    }
}

/// Posicao absoluta do texto centralizado de um botao (`drawInfoButtons`/
/// `drawBoosterButtons`): `textX = x + max(0, (width - font.width(text)) / 2)`,
/// `textY = y + max(0, (height - 8) / 2)`. No Java `font.width` e' inteiro e
/// a divisao e' inteira (trunca para zero); `DrawContext::text_width` devolve
/// `f32`, entao o valor e' truncado para `i32` antes da conta.
pub fn centered_text_at(x: f32, y: f32, width: i32, height: i32, text_width: f32) -> [f32; 2] {
    let dx = ((width - text_width as i32) / 2).max(0);
    let dy = ((height - 8) / 2).max(0);
    [x + dx as f32, y + dy as f32]
}

/// `drawToggleButton`: `textX = x + (MOTION_BUTTON_SIZE - font.width(label)) / 2`,
/// `textY = y + (MOTION_BUTTON_SIZE - 8) / 2`, sem `max(0)` e com divisao
/// inteira do Java (trunca para zero), inclusive para deslocamento negativo.
pub fn toggle_text_at(x: f32, y: f32, size: i32, text_width: f32) -> [f32; 2] {
    [
        x + ((size - text_width as i32) / 2) as f32,
        y + ((size - 8) / 2) as f32,
    ]
}

/// `isMouseOver(mouseX, mouseY, x, y, width, height)` com doubles (usado no
/// clique dos pins, `mouseClicked` do Java, onde `event.x()/y()` sao doubles).
pub fn is_mouse_over(mouse: [f32; 2], x: f32, y: f32, width: f32, height: f32) -> bool {
    mouse[0] >= x && mouse[0] < x + width && mouse[1] >= y && mouse[1] < y + height
}

/// `isMouseOver(int mouseX, int mouseY, int x, int y, int width, int height)`
/// do Java, com `mouse` local inteiro (pixels GUI truncados).
pub fn is_mouse_over_i32(mouse: [i32; 2], x: i32, y: i32, width: i32, height: i32) -> bool {
    mouse[0] >= x
        && mouse[0] < x.wrapping_add(width)
        && mouse[1] >= y
        && mouse[1] < y.wrapping_add(height)
}

/// Mouse local inteiro (pixels GUI) equivalente ao `(int) graphics.mouseX()`
/// do Java contra `leftPos/topPos` inteiros: `trunc(mouse) - trunc(origin)`.
/// Usado em hover/tooltips/overlays/cliques que no Java chamam
/// `isMouseOver(int, int, ...)` ou recebem `graphics.mouseX()/mouseY()`.
pub fn local_mouse_i32(mouse: [f32; 2], origin: [f32; 2]) -> [i32; 2] {
    [
        mouse[0] as i32 - origin[0] as i32,
        mouse[1] as i32 - origin[1] as i32,
    ]
}

/// Mouse local (relativo a origem da tela) a partir do cursor da janela.
pub fn pointer_local(host: &dyn ClientHost, origin: [f32; 2]) -> [f32; 2] {
    let cursor = host.cursor();
    [cursor[0] - origin[0], cursor[1] - origin[1]]
}

/// Largura GUI da janela (`Window.getGuiScaledWidth`): `window_size`
/// dividido por `gui_scale`, arredondando para cima como documenta o SDK.
pub fn window_gui_width(host: &dyn ClientHost) -> Option<i32> {
    let scale = host.gui_scale()?.max(1);
    let size = host.window_size()?;
    let width = size[0].saturating_add(scale - 1) / scale;
    i32::try_from(width).ok()
}

/// `MultiblockScreen.toggleButtonX(order)`: posicao X absoluta (em pixels
/// GUI) do botao de toggle de world items. `window_width` e' `this.width`
/// (`None` quando o host nao informa a janela: assume que o ramo a direita
/// cabe, que e' o caso normal).
pub fn toggle_button_x(
    order: i32,
    has_world_items: bool,
    layout_width: i32,
    left_pos: i32,
    window_width: Option<i32>,
) -> i32 {
    let count = i32::from(has_world_items);
    let total = count * TOGGLE_BUTTON_SIZE + (count - 1).max(0) * TOGGLE_BUTTON_GAP;
    let right = left_pos + layout_width + TOGGLE_BUTTON_MARGIN;
    let fits = match window_width {
        Some(width) => right + total <= width - TOGGLE_BUTTON_MARGIN,
        None => true,
    };
    if fits {
        right + order * (TOGGLE_BUTTON_SIZE + TOGGLE_BUTTON_GAP)
    } else {
        let left = left_pos - total - TOGGLE_BUTTON_MARGIN;
        left.max(TOGGLE_BUTTON_MARGIN) + order * (TOGGLE_BUTTON_SIZE + TOGGLE_BUTTON_GAP)
    }
}

/// Retangulo absoluto `[x, y, w, h]` do botao `W` de world items, ou `None`
/// quando a definicao nao tem `world_items`.
pub fn world_items_toggle_rect(
    layout_width: i32,
    has_world_items: bool,
    origin: [f32; 2],
    window_width: Option<i32>,
) -> Option<[f32; 4]> {
    if !has_world_items {
        return None;
    }
    let left_pos = origin[0] as i32;
    let top_pos = origin[1] as i32;
    let x = toggle_button_x(0, true, layout_width, left_pos, window_width);
    Some([
        x as f32,
        (top_pos + TOGGLE_BUTTON_MARGIN) as f32,
        TOGGLE_BUTTON_SIZE as f32,
        TOGGLE_BUTTON_SIZE as f32,
    ])
}

/// `MultiblockScreen.worldItemsButtonAt`: `isMouseOver((int) mouseX, (int)
/// mouseY, ...)` com o mouse absoluto em pixels GUI.
pub fn world_items_toggle_at(
    layout_width: i32,
    has_world_items: bool,
    origin: [f32; 2],
    window_width: Option<i32>,
    mouse: [f32; 2],
) -> bool {
    let Some(rect) =
        world_items_toggle_rect(layout_width, has_world_items, origin, window_width)
    else {
        return false;
    };
    let mouse_x = mouse[0] as i32;
    let mouse_y = mouse[1] as i32;
    let x = rect[0] as i32;
    let y = rect[1] as i32;
    mouse_x >= x
        && mouse_x < x + TOGGLE_BUTTON_SIZE
        && mouse_y >= y
        && mouse_y < y + TOGGLE_BUTTON_SIZE
}

/// Linhas do tooltip do botao de world items (`extractCustomTooltips`):
/// estado ligado/desligado e a dica de clique.
pub fn world_items_toggle_tooltip_lines(host: &dyn ClientHost, enabled: bool) -> Vec<String> {
    let (state_key, state_fallback) = if enabled {
        (WORLD_ITEM_ON_KEY, WORLD_ITEM_ON_FALLBACK)
    } else {
        (WORLD_ITEM_OFF_KEY, WORLD_ITEM_OFF_FALLBACK)
    };
    vec![
        translated_or(host, state_key, state_fallback),
        translated_or(host, WORLD_ITEM_TOGGLE_KEY, WORLD_ITEM_TOGGLE_FALLBACK),
    ]
}

/// Origem local do item do slot (`slot.x = placement.x`, `slot.y =
/// placement.y + 1`, como `MultiblockMenu`/`MultiblockScreen`).
pub fn slot_item_origin(placement: &SlotPlacement) -> [f32; 2] {
    [placement.x as f32, (placement.y + 1) as f32]
}

/// Retangulo local (16x16) do ghost/`fakeItem` do slot.
pub fn slot_ghost_rect(placement: &SlotPlacement) -> [f32; 4] {
    let [x, y] = slot_item_origin(placement);
    [x, y, 16.0, 16.0]
}

/// Retangulo local do pin do slot (`slot.x + PIN_OFFSET_X`, `slot.y +
/// PIN_OFFSET_Y`, 3x3).
pub fn pin_rect(placement: &SlotPlacement) -> [f32; 4] {
    let [x, y] = slot_item_origin(placement);
    [
        x + PIN_OFFSET_X,
        y + PIN_OFFSET_Y,
        PIN_SIZE,
        PIN_SIZE,
    ]
}

/// `MultiblockScreen.isMouseOverPin` no `mouseClicked` do Java: `event.x()/y()`
/// sao doubles, entao o teste do pin usa os valores fracionarios (clique).
/// `mouseX >= x && mouseX < x + 3` e o mesmo em Y, em coordenadas locais.
pub fn pointer_over_pin(at: [f32; 2], placement: &SlotPlacement) -> bool {
    let rect = pin_rect(placement);
    is_mouse_over(at, rect[0], rect[1], rect[2], rect[3])
}

/// `MultiblockScreen.isMouseOverPin` quando chamado com `graphics.mouseX()/Y()`
/// (overlays no foreground e tooltips): ints truncados, como no Java.
pub fn pointer_over_pin_i32(at: [i32; 2], placement: &SlotPlacement) -> bool {
    let rect = pin_rect(placement);
    is_mouse_over_i32(
        at,
        rect[0] as i32,
        rect[1] as i32,
        rect[2] as i32,
        rect[3] as i32,
    )
}

/// `MultiblockScreen.pinSlotAt(double, double)` (clique): primeiro slot
/// `INPUT` do layout cujo pin contem `at` (ordem dos slots do menu = ordem do
/// layout).
pub fn pin_slot_at<'a>(
    layout: &'a MultiblockMenuLayout,
    at: [f32; 2],
) -> Option<&'a SlotPlacement> {
    layout
        .slots
        .iter()
        .find(|placement| placement.role == ItemSlotRole::Input && pointer_over_pin(at, placement))
}

/// `MultiblockScreen.pinSlotAt` com o mouse int de `extractCustomTooltips`
/// (tooltips/foreground).
pub fn pin_slot_at_i32<'a>(
    layout: &'a MultiblockMenuLayout,
    at: [i32; 2],
) -> Option<&'a SlotPlacement> {
    layout
        .slots
        .iter()
        .find(|placement| {
            placement.role == ItemSlotRole::Input && pointer_over_pin_i32(at, placement)
        })
}

/// Fills de `drawPin` em coordenadas locais `(x, y)`.
pub fn pin_fill_parts(
    x: f32,
    y: f32,
    locked: bool,
    hovered: bool,
) -> Vec<([f32; 4], u32)> {
    if locked {
        let color = if hovered {
            PIN_LOCKED_HOVER_COLOR
        } else {
            PIN_LOCKED_COLOR
        };
        vec![
            ([x, y, PIN_SIZE, PIN_SIZE], color),
            ([x + 1.0, y + 1.0, 1.0, 1.0], PIN_LOCKED_CENTER_COLOR),
        ]
    } else {
        let color = if hovered {
            PIN_UNLOCKED_HOVER_COLOR
        } else {
            PIN_UNLOCKED_COLOR
        };
        vec![
            ([x, y, PIN_SIZE, 1.0], color),
            ([x, y + PIN_SIZE - 1.0, PIN_SIZE, 1.0], color),
            ([x, y, 1.0, PIN_SIZE], color),
            ([x + PIN_SIZE - 1.0, y, 1.0, PIN_SIZE], color),
        ]
    }
}

/// `MultiblockScreen.drawPin`.
pub fn draw_pin(
    draw: &mut dyn DrawContext,
    x: f32,
    y: f32,
    locked: bool,
    hovered: bool,
) {
    for (rect, color) in pin_fill_parts(x, y, locked, hovered) {
        draw.fill(rect, color);
    }
}

/// Slots `INPUT` vazios com trava de item (`extractSlots`/`fakeItem` e fade
/// de `extractSlotLockOverlays`). `is_empty(slot)` informa se o slot do menu
/// esta vazio; a ordem e' a do layout. Devolve o `SlotPlacement` e o stack da
/// trava.
pub fn ghost_slots<'a>(
    layout: &'a MultiblockMenuLayout,
    locks: &[(String, SlotLock)],
    is_empty: impl Fn(usize) -> bool,
) -> Vec<(&'a SlotPlacement, mod_api::ItemStack)> {
    let mut ghosts = Vec::new();
    for placement in &layout.slots {
        if placement.role != ItemSlotRole::Input {
            continue;
        }
        let Ok(index) = usize::try_from(placement.index) else {
            continue;
        };
        if index >= menu::DEFAULT_SLOTS || !is_empty(index) {
            continue;
        }
        let Some(lock) = crate::state::slot_lock_in(layout, locks, placement.index) else {
            continue;
        };
        let Some(stack) = lock.stack() else {
            continue;
        };
        ghosts.push((placement, stack.clone()));
    }
    ghosts
}

/// `MultiblockScreen.extractCustomTooltips` para o pin de trava: primeira
/// linha `slot_lock.lock`/`slot_lock.unlock`; com trava, `slot_lock.empty` ou
/// `slot_lock.item` com o nome do item (`getHoverName`).
pub fn pin_tooltip_lines(host: &dyn ClientHost, lock: Option<&SlotLock>) -> Vec<Text> {
    let mut lines = Vec::with_capacity(2);
    match lock {
        None => lines.push(Text::translate_with_fallback(
            SLOT_LOCK_LOCK_KEY,
            SLOT_LOCK_LOCK_FALLBACK,
            Vec::new(),
        )),
        Some(lock) => {
            lines.push(Text::translate_with_fallback(
                SLOT_LOCK_UNLOCK_KEY,
                SLOT_LOCK_UNLOCK_FALLBACK,
                Vec::new(),
            ));
            match lock.stack() {
                None => lines.push(Text::translate_with_fallback(
                    SLOT_LOCK_EMPTY_KEY,
                    SLOT_LOCK_EMPTY_FALLBACK,
                    Vec::new(),
                )),
                Some(stack) => {
                    let name = host
                        .hover_name_text(stack)
                        .unwrap_or_else(|_| Text::literal(stack.item().id(host).to_string()));
                    lines.push(Text::translate_with_fallback(
                        SLOT_LOCK_ITEM_KEY,
                        SLOT_LOCK_ITEM_FALLBACK,
                        vec![name],
                    ));
                }
            }
        }
    }
    lines
}

/// `MultiblockScreen.fluidPinSlotAt`: so existe quando o handler de fluidos
/// tem mais de um tanque (`fluids != null && fluids.size() > 1`); devolve o
/// primeiro slot `FLUID` cujo pin contem `at`, na ordem do layout.
pub fn fluid_pin_slot_at<'a>(
    layout: &'a MultiblockMenuLayout,
    fluids_count: usize,
    at: [f32; 2],
) -> Option<&'a SlotPlacement> {
    if fluids_count <= 1 {
        return None;
    }
    layout
        .slots
        .iter()
        .find(|placement| placement.role == ItemSlotRole::Fluid && pointer_over_pin(at, placement))
}

/// `MultiblockScreen.fluidPinSlotAt` com o mouse int de
/// `extractCustomTooltips` (tooltips/foreground).
pub fn fluid_pin_slot_at_i32<'a>(
    layout: &'a MultiblockMenuLayout,
    fluids_count: usize,
    at: [i32; 2],
) -> Option<&'a SlotPlacement> {
    if fluids_count <= 1 {
        return None;
    }
    layout.slots.iter().find(|placement| {
        placement.role == ItemSlotRole::Fluid && pointer_over_pin_i32(at, placement)
    })
}

/// Fills de `drawFluidPin` em coordenadas locais `(x, y)`: 3x3 na cor
/// hover/normal e 1x1 central `FLUID_PIN_CENTER_COLOR`.
pub fn fluid_pin_fill_parts(x: f32, y: f32, hovered: bool) -> Vec<([f32; 4], u32)> {
    let color = if hovered {
        FLUID_PIN_HOVER_COLOR
    } else {
        FLUID_PIN_COLOR
    };
    vec![
        ([x, y, PIN_SIZE, PIN_SIZE], color),
        ([x + 1.0, y + 1.0, 1.0, 1.0], FLUID_PIN_CENTER_COLOR),
    ]
}

/// `MultiblockScreen.drawFluidPin`.
pub fn draw_fluid_pin(draw: &mut dyn DrawContext, x: f32, y: f32, hovered: bool) {
    for (rect, color) in fluid_pin_fill_parts(x, y, hovered) {
        draw.fill(rect, color);
    }
}

/// Proximo tanque do ciclo (`nextTank = tankIndex < 0 ? 0 : (tankIndex + 1)
/// % fluids.size()`).
pub fn next_fluid_tank_index(current: i32, size: usize) -> i32 {
    if current < 0 {
        return 0;
    }
    if size == 0 {
        return 0;
    }
    ((current as usize + 1) % size) as i32
}

/// `MultiblockScreen.extractCustomTooltips` para o pin de fluido: sem
/// handler/indice valido, `fluid_slot.empty`; senao `tank` (id), `tank_index`
/// (atual+1, total), `amount` (mB, capacidade) e, com mais de um tanque,
/// `cycle`.
pub fn fluid_pin_tooltip_lines(
    layout: &MultiblockMenuLayout,
    fluids: Option<&menu::ClientFluidState>,
    slot_index: i32,
) -> Vec<Text> {
    let tank_index = menu::client_fluid_slot_tank_index(layout, fluids, slot_index);
    let Some(state) = fluids.filter(|_| tank_index >= 0) else {
        return vec![Text::translate_with_fallback(
            FLUID_SLOT_EMPTY_KEY,
            FLUID_SLOT_EMPTY_FALLBACK,
            Vec::new(),
        )];
    };
    let Some(tank) = state.handler.tanks().get(tank_index as usize) else {
        return vec![Text::translate_with_fallback(
            FLUID_SLOT_EMPTY_KEY,
            FLUID_SLOT_EMPTY_FALLBACK,
            Vec::new(),
        )];
    };
    let size = state.handler.size();
    let mut lines = Vec::with_capacity(4);
    lines.push(Text::translate_with_fallback(
        FLUID_SLOT_TANK_KEY,
        FLUID_SLOT_TANK_FALLBACK,
        vec![Text::literal(tank.id.clone())],
    ));
    lines.push(Text::translate_with_fallback(
        FLUID_SLOT_TANK_INDEX_KEY,
        FLUID_SLOT_TANK_INDEX_FALLBACK,
        vec![
            Text::literal((tank_index + 1).to_string()),
            Text::literal(size.to_string()),
        ],
    ));
    lines.push(Text::translate_with_fallback(
        FLUID_SLOT_AMOUNT_KEY,
        FLUID_SLOT_AMOUNT_FALLBACK,
        vec![
            Text::literal(state.handler.amount_as_int(tank_index as usize).to_string()),
            Text::literal(tank.capacity.to_string()),
        ],
    ));
    if size > 1 {
        lines.push(Text::translate_with_fallback(
            FLUID_SLOT_CYCLE_KEY,
            FLUID_SLOT_CYCLE_FALLBACK,
            Vec::new(),
        ));
    }
    lines
}

/// `MultiblockScreen.fluidBarAt`: primeiro elemento `FLUID_BAR` com
/// `capability` nao vazia (`isBlank()`) cujo retangulo contem `at` local
/// inteiro (o Java chama `isMouseOver((int) mouseX, (int) mouseY, ...)`).
pub fn fluid_bar_at<'a>(
    layout: &'a MultiblockMenuLayout,
    at: [i32; 2],
) -> Option<&'a GuiElement> {
    layout.elements.iter().find(|element| {
        element.kind == GuiElementType::FluidBar
            && !element.capability.trim().is_empty()
            && is_mouse_over_i32(at, element.x, element.y, element.width, element.height)
    })
}

/// `canInteractWithFluidBar`: cursor vazio nao interage; esponja ou item com
/// a capability de fluido (`ITEM_FLUIDS`) interage. No cliente o Horizon nao
/// deixa consultar `ItemPlace::capability` sem `&mut ServerHost`, entao a
/// checagem usa a cobertura por tipo (`ITEM_FLUIDS.covers`) e o id canonico do
/// item (`ItemKey::id`, que o host responde sem depender das chaves
/// resolvidas do mod) para os itens vanilla que o `ITEM_FLUIDS` default cobre.
pub fn can_interact_with_fluid_bar(host: &dyn mod_api::Host, stack: &mod_api::ItemStack) -> bool {
    let id = stack.item().id(host);
    can_interact_with_fluid_bar_id(&id) || mod_api::ITEM_FLUIDS.covers(host, stack.item())
}

/// Parte pura de `can_interact_with_fluid_bar` por id canonico.
pub fn can_interact_with_fluid_bar_id(id: &str) -> bool {
    id == SPONGE_ID || FLUID_ITEM_IDS.contains(&id)
}

fn element_rect(element: &GuiElement, origin: [f32; 2]) -> [f32; 4] {
    [
        origin[0] + element.x as f32,
        origin[1] + element.y as f32,
        element.width as f32,
        element.height as f32,
    ]
}

fn source_u(element: &GuiElement) -> f32 {
    if element.u >= 0 {
        element.u as f32
    } else {
        element.x as f32
    }
}

fn source_v(element: &GuiElement) -> f32 {
    if element.v >= 0 {
        element.v as f32
    } else {
        element.y as f32
    }
}

/// `layout.texture` nao nulo: blita a regiao do elemento na textura.
fn blit_element_texture(
    draw: &mut dyn DrawContext,
    layout: &MultiblockMenuLayout,
    element: &GuiElement,
    origin: [f32; 2],
) {
    let Some(texture) = layout.texture.as_deref() else {
        return;
    };
    let sprite = texture_sprite(texture);
    let [x, y, width, height] = element_rect(element, origin);
    draw.sprite(
        &sprite,
        [source_u(element), source_v(element), width, height],
        [x, y, width, height],
        None,
    );
}

/// `drawArrow`: parte preenchida da seta na textura do layout (nada sem
/// textura ou com `maxProgress <= 0`).
fn draw_arrow(
    draw: &mut dyn DrawContext,
    layout: &MultiblockMenuLayout,
    element: &GuiElement,
    origin: [f32; 2],
    data: SyncedData<'_>,
) {
    let Some(texture) = layout.texture.as_deref() else {
        return;
    };
    let max = data.max_progress();
    if max <= 0 {
        return;
    }
    let progress = data.progress().clamp(0, max) as i64;
    let max = max as i64;
    let [x, y, width, height] = element_rect(element, origin);
    let (width_i, height_i) = (element.width.max(0) as i64, element.height.max(0) as i64);
    let u = source_u(element);
    let v = source_v(element);
    let sprite = texture_sprite(texture);
    let horizontal = matches!(element.direction, GuiDirection::Left | GuiDirection::Right);
    let span = if horizontal { width_i } else { height_i };
    let filled = (progress * span / max) as f32;
    if filled <= 0.0 {
        return;
    }
    let (src, dst) = match element.direction {
        GuiDirection::Right => (
            [u, v, filled, height],
            [x, y, filled, height],
        ),
        GuiDirection::Left => (
            [u + width - filled, v, filled, height],
            [x + width - filled, y, filled, height],
        ),
        GuiDirection::Up => (
            [u, v + height - filled, width, filled],
            [x, y + height - filled, width, filled],
        ),
        GuiDirection::Down => (
            [u, v, width, filled],
            [x, y, width, filled],
        ),
    };
    draw.sprite(&sprite, src, dst, None);
}

/// `drawBars`: fundo/frame e preenchimento das barras. Energia/fluido/recurso
/// leem o estado do cliente reconstruido do NBT do BE (`ClientStorageState` e
/// `ClientFluidState`); progresso usa os data slots sincronizados; seta usa a
/// textura do layout.
fn draw_bars(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    origin: [f32; 2],
    layout: &MultiblockMenuLayout,
    data: SyncedData<'_>,
    storages: Option<&ClientStorageState>,
    fluids: Option<&ClientFluidState>,
) {
    for element in &layout.elements {
        let [x, y, width, height] = element_rect(element, origin);
        match element.kind {
            GuiElementType::EnergyBar => {
                if draws_default_gui(layout) {
                    draw_frame(draw, x, y, width, height);
                }
                let Some(energy) = storages.and_then(|storages| storages.energy.as_ref()) else {
                    continue;
                };
                let capacity = energy.capacity_as_int();
                if capacity <= 0 {
                    continue;
                }
                if let Some(rect) = energy_bar_fill_rect(
                    x,
                    y,
                    element.width,
                    element.height,
                    element.direction,
                    energy.amount_as_int(),
                    capacity,
                ) {
                    fill_rect(
                        draw,
                        rect[0],
                        rect[1],
                        rect[2],
                        rect[3],
                        element.color as u32,
                    );
                }
            }
            GuiElementType::FluidBar => {
                if draws_default_gui(layout) {
                    draw_frame(draw, x, y, width, height);
                }
                let Some(fluids) = fluids else {
                    continue;
                };
                let index = fluids.handler.index_of(&element.capability);
                if index < 0 {
                    continue;
                }
                let inner_width = (element.width - 2 * BAR_INSET as i32).max(0);
                let inner_height = (element.height - 2 * BAR_INSET as i32).max(0);
                if inner_width <= 0 || inner_height <= 0 {
                    continue;
                }
                let capacity = fluids.handler.tank(index as usize).capacity;
                if capacity <= 0 {
                    // `FluidTankRenderer` exige capacidade > 0 (definicao
                    // valida nunca chega aqui; guarda contra config corrompida).
                    continue;
                }
                let stacks = fluids.handler.copy_to_list();
                let Some(Some(stack)) = stacks.get(index as usize) else {
                    // No Java `copyToList().get(index)` lanca se a lista nao
                    // cobrir `index`; aqui a definicao corrompida e' ignorada
                    // defensivamente (divergencia documentada no todolist).
                    continue;
                };
                let renderer =
                    FluidTankRenderer::new(capacity as u64, true, inner_width, inner_height);
                renderer.render(
                    host,
                    draw,
                    (x + BAR_INSET) as i32,
                    (y + BAR_INSET) as i32,
                    stack,
                );
            }
            GuiElementType::ResourceBar => {
                if draws_default_gui(layout) {
                    draw_frame(draw, x, y, width, height);
                }
                let Some(storage) =
                    storages.and_then(|storages| storages.resource_storage(&element.capability))
                else {
                    continue;
                };
                let index = storage.index_of(&element.slot);
                if index < 0 {
                    continue;
                }
                let index = index as usize;
                let capacity = storage.capacity(index);
                if capacity <= 0 {
                    continue;
                }
                let amount = storage.amount(index);
                let color =
                    resource_bar_color(element.color as u32, amount, storage.color(index));
                if let Some(rect) = resource_bar_fill_rect(
                    x,
                    y,
                    element.width,
                    element.height,
                    element.direction,
                    amount,
                    capacity,
                ) {
                    fill_rect(draw, rect[0], rect[1], rect[2], rect[3], color);
                }
            }
            GuiElementType::ProgressBar => {
                if draws_default_gui(layout) {
                    draw_frame(draw, x, y, width, height);
                } else {
                    blit_element_texture(draw, layout, element, origin);
                }
                if let Some(rect) = bar_fill_rect(
                    x,
                    y,
                    element.width,
                    element.height,
                    element.direction,
                    data.progress() as i64,
                    data.max_progress() as i64,
                ) {
                    fill_rect(draw, rect[0], rect[1], rect[2], rect[3], element.color as u32);
                }
            }
            GuiElementType::Arrow => draw_arrow(draw, layout, element, origin, data),
            _ => {}
        }
    }
}

fn draw_info_buttons(
    draw: &mut dyn DrawContext,
    origin: [f32; 2],
    layout: &MultiblockMenuLayout,
    data: SyncedData<'_>,
    mouse: [i32; 2],
) {
    let color = info_button_color(data.info_all());
    for element in &layout.elements {
        if element.kind != GuiElementType::InfoButton {
            continue;
        }
        let [x, y, width, height] = element_rect(element, origin);
        draw_frame(draw, x, y, width, height);
        if is_mouse_over_i32(mouse, element.x, element.y, element.width, element.height) {
            fill_rect(draw, x + 1.0, y + 1.0, width - 2.0, height - 2.0, HOVER_OVERLAY);
        }
        let text = if element.text.trim().is_empty() {
            "I"
        } else {
            element.text.as_str()
        };
        let at = centered_text_at(x, y, element.width, element.height, draw.text_width(text));
        write_text(draw, text, at, color, element.shadow);
    }
}

fn draw_booster_buttons(
    draw: &mut dyn DrawContext,
    origin: [f32; 2],
    layout: &MultiblockMenuLayout,
    mouse: [i32; 2],
    has_boosters: bool,
) {
    if !has_boosters {
        return;
    }
    for element in &layout.elements {
        if element.kind != GuiElementType::BoosterButton {
            continue;
        }
        let [x, y, width, height] = element_rect(element, origin);
        draw_frame(draw, x, y, width, height);
        if is_mouse_over_i32(mouse, element.x, element.y, element.width, element.height) {
            fill_rect(draw, x + 1.0, y + 1.0, width - 2.0, height - 2.0, HOVER_OVERLAY);
        }
        let text = if element.text.trim().is_empty() {
            "B"
        } else {
            element.text.as_str()
        };
        let at = centered_text_at(x, y, element.width, element.height, draw.text_width(text));
        write_text(draw, text, at, element.color as u32, element.shadow);
    }
}

/// `MultiblockScreen.drawWorldItemsToggle`/`drawToggleButton`: frame preto,
/// borda cinza, fundo verde (ligado) ou vermelho (desligado), overlay de
/// hover e a letra "W" branca com sombra centralizada.
pub fn draw_world_items_toggle(
    draw: &mut dyn DrawContext,
    origin: [f32; 2],
    layout_width: i32,
    has_world_items: bool,
    enabled: bool,
    window_width: Option<i32>,
    mouse: [f32; 2],
) {
    let Some(rect) =
        world_items_toggle_rect(layout_width, has_world_items, origin, window_width)
    else {
        return;
    };
    let [x, y, size, _] = rect;
    draw_frame(draw, x, y, size, size);
    fill_rect(
        draw,
        x + 2.0,
        y + 2.0,
        size - 4.0,
        size - 4.0,
        if enabled {
            TOGGLE_ON_COLOR
        } else {
            TOGGLE_OFF_COLOR
        },
    );
    if world_items_toggle_at(
        layout_width,
        has_world_items,
        origin,
        window_width,
        mouse,
    ) {
        fill_rect(draw, x + 1.0, y + 1.0, size - 2.0, size - 2.0, TOGGLE_HOVER_COLOR);
    }
    let label = "W";
    let at = toggle_text_at(
        x,
        y,
        TOGGLE_BUTTON_SIZE,
        draw.text_width(label),
    );
    write_text(draw, label, at, 0xFFFFFFFF, true);
}

/// Cores literais de `drawResourceLists` no Java (`0xFFFFFFFF` no icone de
/// fallback e no texto; `0x99000000` no fundo escuro do texto).
pub const RESOURCE_LIST_ICON_COLOR: u32 = 0xFFFFFFFF;
pub const RESOURCE_LIST_TEXT_COLOR: u32 = 0xFFFFFFFF;
pub const RESOURCE_LIST_TEXT_BACKGROUND: u32 = 0x99000000;

/// `MultiblockScreen.drawResourceLists`: para cada elemento `RESOURCE_LIST`,
/// desenha frame, celulas da pagina atual (icone, quantidade formatada por
/// `formatCount` com fundo escuro e texto branco com sombra), indicador de
/// pagina e borda.
///
/// Icone (9.48): com `MultiblockClientAddons.resourceListRenderer(capability)`
/// registrado, chama `renderIcon(draw, cell.x+1, cell.y+1, iconSize, id,
/// amount)` sempre (mesmo com `iconSize <= 0`, como o Java); senao preenche o
/// quadrado com `MultiblockAddons.get(capability).color(id)` ou o branco do
/// ramo `type == null`. O `fill` do fallback so roda com `iconSize > 0`
/// (guard equivalente ao retangulo vazio do Java).
fn draw_resource_lists(
    draw: &mut dyn DrawContext,
    origin: [f32; 2],
    layout: &MultiblockMenuLayout,
    storages: Option<&ClientStorageState>,
) {
    for (element_index, element) in layout.elements.iter().enumerate() {
        if element.kind != GuiElementType::ResourceList {
            continue;
        }
        let x = origin[0] as i32 + element.x;
        let y = origin[1] as i32 + element.y;
        draw_frame(
            draw,
            x as f32,
            y as f32,
            element.width as f32,
            element.height as f32,
        );
        let entries = resource_entries_from_state(storages, &element.capability);
        let page = resource_page_for(element_index, element.width, element.height, entries.len());
        let page_info = gui_render::resource_page(
            x,
            y,
            element.width,
            element.height,
            entries.len(),
            page,
        );
        let renderer =
            crate::addons::MultiblockClientAddons::resource_list_renderer(&element.capability);
        let type_ = crate::addons::MultiblockAddons::get(&element.capability);
        for (index, cell) in page_info.cells.iter().enumerate() {
            let Some(entry) = entries.get(page_info.first_index as usize + index) else {
                continue;
            };
            let icon_x = cell.x + 1;
            let icon_y = cell.y + 1;
            let icon_size = 16.min(cell.width.min(cell.height) - 2);
            if let Some(renderer) = &renderer {
                renderer.render_icon(draw, icon_x, icon_y, icon_size, &entry.id, entry.amount);
            } else if icon_size > 0 {
                let color = match &type_ {
                    Some(type_) => type_.color(&entry.id),
                    None => RESOURCE_LIST_ICON_COLOR,
                };
                fill_rect(
                    draw,
                    icon_x as f32,
                    icon_y as f32,
                    icon_size as f32,
                    icon_size as f32,
                    color,
                );
            }
            let text = gui_render::format_count(entry.amount);
            let text_width = draw.text_width(&text) as i32;
            let text_x = cell.x + cell.width - text_width - 1;
            let text_y = cell.y + cell.height - 9;
            let bg_width = (cell.x + cell.width - 1) - (text_x - 1);
            let bg_height = (cell.y + cell.height - 1) - (text_y - 1);
            fill_rect(
                draw,
                (text_x - 1) as f32,
                (text_y - 1) as f32,
                bg_width as f32,
                bg_height as f32,
                RESOURCE_LIST_TEXT_BACKGROUND,
            );
            write_text(
                draw,
                &text,
                [text_x as f32, text_y as f32],
                RESOURCE_LIST_TEXT_COLOR,
                true,
            );
        }
        gui_render::draw_page_indicator(
            draw,
            x,
            y,
            element.width,
            element.height,
            page_info.page,
            page_info.page_count,
        );
        draw_border(
            draw,
            x as f32,
            y as f32,
            element.width as f32,
            element.height as f32,
        );
    }
}

/// `MultiblockGuiRender.renderEntity`: desenha uma entidade viva no
/// retangulo da celula com a escala da hitbox e o angulo fixo do Java
/// (`ENTITY_VIEW_X_ANGLE`/`ENTITY_VIEW_Y_ANGLE`).
fn render_entity_preview(
    draw: &mut dyn DrawContext,
    preview: &EntityPreview,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    dimensions: &dyn Fn(&str) -> Option<EntityTypeDimensions>,
) {
    if width <= 0 || height <= 0 {
        return;
    }
    // No Java `getBbWidth`/`getBbHeight` sao sempre validos; sem dimensoes no
    // host (tipo nao registrado ou host de teste) usa 1.0/1.0 como
    // aproximacao documentada.
    let (bb_width, bb_height) = dimensions(&preview.type_id)
        .map(|dims| (dims.width, dims.height))
        .unwrap_or((1.0, 1.0));
    let Some(scale) = gui_render::entity_render_scale(width, height, bb_width, bb_height) else {
        return;
    };
    let centre = [
        x as f32 + width as f32 / 2.0,
        y as f32 + height as f32 / 2.0,
    ];
    let look = GuiEntityLook::At(gui_render::look_point_for_angles(
        centre,
        gui_render::ENTITY_VIEW_X_ANGLE,
        gui_render::ENTITY_VIEW_Y_ANGLE,
    ));
    let view = GuiEntityView::new(
        [x as f32, y as f32, (x + width) as f32, (y + height) as f32],
        scale as f32,
        gui_render::ENTITY_OFFSET_Y,
        look,
    );
    let entity = GuiEntity::kind(preview.type_id.as_str());
    if let Err(error) = draw.entity(&entity, view) {
        log::debug!(
            "preview de entidade '{}' nao desenhada: {error:?}",
            preview.type_id
        );
    }
}

/// `MultiblockScreen.drawEntityElements`: para cada `ENTITY`, frame, celulas
/// da pagina com as previews (escala/pitch por celula), indicador de pagina e
/// borda.
fn draw_entity_elements(
    draw: &mut dyn DrawContext,
    origin: [f32; 2],
    layout: &MultiblockMenuLayout,
    previews: &[EntityPreview],
    dimensions: &dyn Fn(&str) -> Option<EntityTypeDimensions>,
) {
    for (element_index, element) in layout.elements.iter().enumerate() {
        if element.kind != GuiElementType::Entity {
            continue;
        }
        let x = origin[0] as i32 + element.x;
        let y = origin[1] as i32 + element.y;
        let page = entity_page_for(element_index, element.width, element.height, previews.len());
        let page_info = gui_render::entity_page(
            x,
            y,
            element.width,
            element.height,
            previews.len(),
            page,
        );
        draw_frame(
            draw,
            x as f32,
            y as f32,
            element.width as f32,
            element.height as f32,
        );
        if !previews.is_empty() {
            for (index, cell) in page_info.cells.iter().enumerate() {
                let Some(preview) = previews.get(page_info.first_index as usize + index) else {
                    continue;
                };
                render_entity_preview(
                    draw,
                    preview,
                    cell.x,
                    cell.y,
                    cell.width,
                    cell.height,
                    dimensions,
                );
            }
        }
        gui_render::draw_page_indicator(
            draw,
            x,
            y,
            element.width,
            element.height,
            page_info.page,
            page_info.page_count,
        );
        draw_border(
            draw,
            x as f32,
            y as f32,
            element.width as f32,
            element.height as f32,
        );
    }
}

fn translated_key(host: &dyn ClientHost, key: &str) -> String {
    host.translate(key).unwrap_or_else(|| key.to_string())
}

fn translated_or(host: &dyn ClientHost, key: &str, fallback: &str) -> String {
    host.translate(key)
        .unwrap_or_else(|| fallback.to_string())
}

fn write_text(
    draw: &mut dyn DrawContext,
    text: &str,
    at: [f32; 2],
    color: u32,
    shadow: bool,
) {
    if text.is_empty() {
        return;
    }
    draw.text(text, at, color, shadow);
}

/// `extractLabels`: elementos `Title`/`Text`/`PlayerInventory` e o titulo
/// padrao em `(8, 6)` quando o layout nao tem `Title`.
pub fn draw_labels(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    origin: [f32; 2],
    layout: &MultiblockMenuLayout,
) {
    let mut has_title = false;
    for element in &layout.elements {
        match element.kind {
            GuiElementType::Title => {
                has_title = true;
                let text = if element.text.trim().is_empty() {
                    host.screen_title().unwrap_or_default()
                } else {
                    translated_key(host, &element.text)
                };
                write_text(
                    draw,
                    &text,
                    gui_text_at(origin, element.x, element.y),
                    element.color as u32,
                    element.shadow,
                );
            }
            GuiElementType::Text => {
                if !element.text.trim().is_empty() {
                    let text = translated_key(host, &element.text);
                    write_text(
                        draw,
                        &text,
                        gui_text_at(origin, element.x, element.y),
                        element.color as u32,
                        element.shadow,
                    );
                }
            }
            GuiElementType::PlayerInventory => {
                let text = if element.text.trim().is_empty() {
                    translated_or(host, PLAYER_INVENTORY_KEY, PLAYER_INVENTORY_FALLBACK)
                } else {
                    translated_key(host, &element.text)
                };
                write_text(
                    draw,
                    &text,
                    gui_text_at(origin, element.x, element.y - 13),
                    element.color as u32,
                    element.shadow,
                );
            }
            _ => {}
        }
    }
    if !has_title {
        let title = host.screen_title().unwrap_or_default();
        write_text(
            draw,
            &title,
            gui_text_at(origin, FALLBACK_TITLE_X, FALLBACK_TITLE_Y),
            FALLBACK_TITLE_COLOR,
            false,
        );
    }
}

/// `MultiblockScreen.boosterButtonAt(double, double)` no `mouseClicked`: o
/// Java faz `(int)` do mouse e usa `isMouseOver(int, int, ...)`; so existe
/// com upgrades na definicao. `InfoButton` nao e' clicavel no Java (nao ha
/// `infoButtonAt` nem `clickMenuButton` no menu).
pub fn booster_button_at<'a>(
    layout: &'a MultiblockMenuLayout,
    at: [i32; 2],
    has_boosters: bool,
) -> Option<&'a GuiElement> {
    if !has_boosters {
        return None;
    }
    layout.elements.iter().find(|element| {
        element.kind == GuiElementType::BoosterButton
            && is_mouse_over_i32(at, element.x, element.y, element.width, element.height)
    })
}

/// `String.format`-like simples para os templates de traducao (`%s`, `%N$s`
/// e `%%`); argumentos faltando mantem o marcador.
pub fn fill_placeholders(template: &str, args: &[String]) -> String {
    let bytes = template.as_bytes();
    let mut out = String::with_capacity(template.len());
    let mut next_arg = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'%' {
                out.push('%');
                i += 2;
                continue;
            }
            if bytes[i + 1] == b's' {
                match args.get(next_arg) {
                    Some(arg) => {
                        out.push_str(arg);
                        next_arg += 1;
                    }
                    None => out.push_str("%s"),
                }
                i += 2;
                continue;
            }
            let mut j = i + 1;
            let mut number = 0usize;
            let mut digits = 0usize;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                number = number
                    .saturating_mul(10)
                    .saturating_add((bytes[j] - b'0') as usize);
                j += 1;
                digits += 1;
            }
            if digits > 0 && j + 1 < bytes.len() && bytes[j] == b'$' && bytes[j + 1] == b's' {
                match number
                    .checked_sub(1)
                    .and_then(|index| args.get(index))
                {
                    Some(arg) => out.push_str(arg),
                    None => out.push_str(&template[i..j + 2]),
                }
                i = j + 2;
                continue;
            }
        }
        let ch = template[i..].chars().next().unwrap_or('\u{FFFD}');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// `Math.round(double)` do Java: retorna `long`, arredondando para o inteiro
/// mais proximo com empate para +infinito (`floor(x + 0.5)`), saturando em
/// `Long.MAX_VALUE`/`Long.MIN_VALUE` e NaN -> 0.
pub fn java_round(value: f64) -> i64 {
    if value.is_nan() {
        return 0;
    }
    const LONG_MAX_AS_DOUBLE: f64 = 9_223_372_036_854_775_808.0; // 2^63
    if value >= LONG_MAX_AS_DOUBLE {
        return i64::MAX;
    }
    if value <= -LONG_MAX_AS_DOUBLE {
        return i64::MIN;
    }
    (value + 0.5).floor() as i64
}

/// `Double.toString(double)` no subconjunto que `formatNumber` produz:
/// decimal com ponto para `1e-3 <= |v| < 1e7` (Rust Display) e notacao
/// cientifica `d.dddEexp` fora disso (Java usa `E` maiusculo, expoente sem
/// zeros a esquerda e mantissa sempre com ponto).
fn java_double_to_string(value: f64) -> String {
    let abs = value.abs();
    if abs.is_finite() && abs != 0.0 && (abs < 1.0e-3 || abs >= 1.0e7) {
        let raw = format!("{value:e}");
        let (mantissa, exponent) = raw.split_once('e').unwrap_or((&raw, "0"));
        let mantissa = if mantissa.contains('.') {
            mantissa.to_string()
        } else {
            format!("{mantissa}.0")
        };
        let exponent: i32 = exponent.parse().unwrap_or(0);
        format!("{mantissa}E{exponent}")
    } else {
        format!("{value}")
    }
}

/// `formatNumber` do Java: `rounded = Math.round(v * 100) / 100.0` (long
/// dividido por double); se `rounded == Math.rint(rounded)` imprime
/// `Integer.toString((int) rounded)` (cast double->int saturante), senao
/// `Double.toString(rounded)`.
pub fn format_number(value: f64) -> String {
    let rounded = java_round(value * 100.0) as f64 / 100.0;
    if rounded == rounded.round_ties_even() {
        format!("{}", rounded as i32)
    } else {
        java_double_to_string(rounded)
    }
}

/// `formatIncrease(multiplier, flat)`: `"x<mult>"` e, se `|flat| > 1e-6`,
/// `" +<flat>"` (positivo) ou `" <flat>"` (negativo).
pub fn format_increase(multiplier: f64, flat: f64) -> String {
    let mut text = format!("x{}", format_number(multiplier));
    if flat.abs() > 1.0E-6 {
        text.push_str(if flat > 0.0 { " +" } else { " " });
        text.push_str(&format_number(flat));
    }
    text
}

/// `formatReduction(multiplier, flat)`: `"-<percent>%"` (percentual
/// arredondado, nunca negativo) e, se `|flat| > 1e-6`, `" -<|flat|>"`.
pub fn format_reduction(multiplier: f64, flat: f64) -> String {
    // Java: `(int) Math.round(...)` — long->int trunca os bits altos
    // (complemento de dois), nao satura.
    let percent = java_round((1.0 - multiplier) * 100.0) as i32;
    let mut text = format!("-{}%", percent.max(0));
    if flat.abs() > 1.0E-6 {
        text.push_str(" -");
        text.push_str(&format_number(flat.abs()));
    }
    text
}

/// `boosterLabels` como pares `(chave, argumentos)` na ordem do Java:
/// output (0/1), damage (9/10), speed (2/3), energy (4/5), efficiency (6/7),
/// threads (8, se > 1); reducoes com multiplicador >= 1000 e flat 0 somem.
pub fn booster_entries(data: SyncedData<'_>) -> Vec<(&'static str, Vec<String>)> {
    let mut entries = Vec::new();
    let output = data.booster(0);
    let output_flat = data.booster(1);
    if output != 1000 || output_flat != 0 {
        entries.push((
            BOOSTER_OUTPUT_KEY,
            vec![format_increase(
                output as f64 / 1000.0,
                output_flat as f64 / 1000.0,
            )],
        ));
    }
    let damage = data.booster(9);
    let damage_flat = data.booster(10);
    if damage != 1000 || damage_flat != 0 {
        entries.push((
            BOOSTER_DAMAGE_KEY,
            vec![format_increase(
                damage as f64 / 1000.0,
                damage_flat as f64 / 1000.0,
            )],
        ));
    }
    add_reduction_entry(&mut entries, BOOSTER_SPEED_KEY, data.booster(2), data.booster(3));
    add_reduction_entry(&mut entries, BOOSTER_ENERGY_KEY, data.booster(4), data.booster(5));
    add_reduction_entry(
        &mut entries,
        BOOSTER_EFFICIENCY_KEY,
        data.booster(6),
        data.booster(7),
    );
    let threads = data.booster(8);
    if threads > 1 {
        entries.push((BOOSTER_THREADS_KEY, vec![threads.to_string()]));
    }
    entries
}

fn add_reduction_entry(
    entries: &mut Vec<(&'static str, Vec<String>)>,
    key: &'static str,
    multiplier: i32,
    flat: i32,
) {
    if multiplier >= 1000 && flat == 0 {
        return;
    }
    entries.push((
        key,
        vec![format_reduction(
            multiplier as f64 / 1000.0,
            flat as f64 / 1000.0,
        )],
    ));
}

fn lang_fallback(key: &str) -> &'static str {
    match key {
        INFO_TITLE_KEY => INFO_TITLE_FALLBACK,
        INFO_BUILD_KEY => INFO_BUILD_FALLBACK,
        INFO_DIMENSION_KEY => INFO_DIMENSION_FALLBACK,
        INFO_RECIPE_KEY => INFO_RECIPE_FALLBACK,
        INFO_OK_KEY => INFO_OK_FALLBACK,
        INFO_FAIL_KEY => INFO_FAIL_FALLBACK,
        INFO_NOT_APPLICABLE_KEY => INFO_NOT_APPLICABLE_FALLBACK,
        INFO_UNFORMED_KEY => INFO_UNFORMED_FALLBACK,
        INFO_HINT_KEY => INFO_HINT_FALLBACK,
        BOOSTER_TITLE_KEY => BOOSTER_TITLE_FALLBACK,
        BOOSTER_OUTPUT_KEY => BOOSTER_OUTPUT_FALLBACK,
        BOOSTER_DAMAGE_KEY => BOOSTER_DAMAGE_FALLBACK,
        BOOSTER_SPEED_KEY => BOOSTER_SPEED_FALLBACK,
        BOOSTER_ENERGY_KEY => BOOSTER_ENERGY_FALLBACK,
        BOOSTER_EFFICIENCY_KEY => BOOSTER_EFFICIENCY_FALLBACK,
        BOOSTER_THREADS_KEY => BOOSTER_THREADS_FALLBACK,
        BOOSTER_HIGHLIGHT_KEY => BOOSTER_HIGHLIGHT_FALLBACK,
        PROGRESS_KEY => PROGRESS_FALLBACK,
        ENERGY_KEY => ENERGY_FALLBACK,
        FLUID_AMOUNT_KEY => FLUID_AMOUNT_FALLBACK,
        JEI_SHOW_RECIPES_KEY => JEI_SHOW_RECIPES_FALLBACK,
        JEI_AMOUNT_KEY => JEI_AMOUNT_FALLBACK,
        SLOT_LOCK_LOCK_KEY => SLOT_LOCK_LOCK_FALLBACK,
        SLOT_LOCK_UNLOCK_KEY => SLOT_LOCK_UNLOCK_FALLBACK,
        SLOT_LOCK_EMPTY_KEY => SLOT_LOCK_EMPTY_FALLBACK,
        SLOT_LOCK_ITEM_KEY => SLOT_LOCK_ITEM_FALLBACK,
        FLUID_SLOT_TANK_KEY => FLUID_SLOT_TANK_FALLBACK,
        FLUID_SLOT_TANK_INDEX_KEY => FLUID_SLOT_TANK_INDEX_FALLBACK,
        FLUID_SLOT_AMOUNT_KEY => FLUID_SLOT_AMOUNT_FALLBACK,
        FLUID_SLOT_EMPTY_KEY => FLUID_SLOT_EMPTY_FALLBACK,
        FLUID_SLOT_CYCLE_KEY => FLUID_SLOT_CYCLE_FALLBACK,
        WORLD_ITEM_ON_KEY => WORLD_ITEM_ON_FALLBACK,
        WORLD_ITEM_OFF_KEY => WORLD_ITEM_OFF_FALLBACK,
        WORLD_ITEM_TOGGLE_KEY => WORLD_ITEM_TOGGLE_FALLBACK,
        _ => "",
    }
}

fn term(host: &dyn ClientHost, key: &str) -> String {
    translated_or(host, key, lang_fallback(key))
}

/// Linhas do `boosterLabels()` ja traduzidas e com os argumentos aplicados.
pub fn booster_labels(host: &dyn ClientHost, data: SyncedData<'_>) -> Vec<String> {
    booster_entries(data)
        .into_iter()
        .map(|(key, args)| {
            let template = term(host, key);
            fill_placeholders(&template, &args)
        })
        .collect()
}

fn info_status_line(
    host: &dyn ClientHost,
    label_key: &str,
    status: i32,
) -> String {
    let (color, key) = match status {
        1 => (COLOR_GREEN, INFO_OK_KEY),
        2 => (COLOR_GRAY, INFO_NOT_APPLICABLE_KEY),
        _ => (COLOR_RED, INFO_FAIL_KEY),
    };
    format!(
        "{}: {}{}",
        term(host, label_key),
        color,
        term(host, key)
    )
}

/// Linhas do tooltip do `InfoButton` (`info.title`, build, dimension, recipe
/// e hint), com as cores `ChatFormatting` do Java.
pub fn info_lines(host: &dyn ClientHost, data: SyncedData<'_>) -> Vec<String> {
    let info = data.info_all();
    let build_value = if info[1] == 1 {
        format!("{}{}", COLOR_GREEN, term(host, INFO_OK_KEY))
    } else {
        format!("{}{}", COLOR_GOLD, term(host, INFO_UNFORMED_KEY))
    };
    vec![
        term(host, INFO_TITLE_KEY),
        format!("{}: {}", term(host, INFO_BUILD_KEY), build_value),
        info_status_line(host, INFO_DIMENSION_KEY, info[2]),
        info_status_line(host, INFO_RECIPE_KEY, info[0]),
        format!("{}{}", COLOR_GRAY, term(host, INFO_HINT_KEY)),
    ]
}

/// `percent` do tooltip de progresso/seta: `max > 0 ? min(100, progress *
/// 100 / max) : 0`, com divisao inteira do Java.
pub fn progress_percent(progress: i32, max: i32) -> i64 {
    if max > 0 {
        (progress as i64 * 100 / max as i64).min(100)
    } else {
        0
    }
}

/// `ModList.get().isLoaded("jei")` sobre os ids carregados do host
/// (`loaded_mod_ids`). Aceita tambem o id do porte do Horizon (`jei_horizon`).
pub fn is_jei_loaded(loaded_mod_ids: &[String]) -> bool {
    loaded_mod_ids
        .iter()
        .any(|id| id == JEI_MOD_ID || id == JEI_HORIZON_MOD_ID)
}

fn jei_loaded(host: &dyn ClientHost) -> bool {
    is_jei_loaded(&host.loaded_mod_ids())
}

/// Linhas do tooltip de `ProgressBar`/`Arrow`: `Progresso: N%` e, com JEI
/// carregado, a linha `gui.infinity_nexus_multiblock.jei.show_recipes`.
/// Recebe os textos ja traduzidos para ser testavel sem host.
pub fn progress_tooltip_lines(
    percent: i64,
    progress_label: &str,
    jei_line: Option<&str>,
) -> Vec<String> {
    let mut lines = vec![format!("{progress_label}: {percent}%")];
    if let Some(line) = jei_line {
        lines.push(line.to_string());
    }
    lines
}

/// Linha do tooltip de `ProgressBar`/`Arrow`: `Progresso: N%`.
pub fn progress_line(host: &dyn ClientHost, data: SyncedData<'_>) -> String {
    format!(
        "{}: {}%",
        term(host, PROGRESS_KEY),
        progress_percent(data.progress(), data.max_progress())
    )
}

// ---------------------------------------------------------------------------
// Lista de recursos e previews de entidades (9.29)
// ---------------------------------------------------------------------------

/// `MultiblockScreen.resourceEntries`: agrega por `id` (ordem de insercao)
/// os recursos do `snapshot()` cujo `kind` bate com a capability, com id nao
/// vazio e quantidade positiva; o total usa soma com wrap de `long`.
pub fn collect_resource_entries(
    capability: &str,
    storage: Option<&MultiblockResourceStorage>,
) -> Vec<StoredResource> {
    let Some(storage) = storage else {
        return Vec::new();
    };
    let mut totals: Vec<(String, i64)> = Vec::new();
    for resource in storage.snapshot() {
        if resource.kind != capability
            || resource.id.trim().is_empty()
            || resource.amount <= 0
        {
            continue;
        }
        if let Some((_, total)) = totals.iter_mut().find(|(id, _)| *id == resource.id) {
            *total = total.wrapping_add(resource.amount);
        } else {
            totals.push((resource.id, resource.amount));
        }
    }
    totals
        .into_iter()
        .map(|(id, amount)| StoredResource {
            kind: capability.to_string(),
            tank: "list".to_string(),
            id,
            amount,
        })
        .collect()
}

/// `resourceEntries(element)` sobre o estado de recursos guardado na tela.
fn resource_entries_from_state(
    storages: Option<&ClientStorageState>,
    capability: &str,
) -> Vec<StoredResource> {
    let Some(storages) = storages else {
        return Vec::new();
    };
    collect_resource_entries(capability, storages.resource_storage(capability))
}

/// `MultiblockControllerBlockEntity.AreaEntityCount` -> preview (tipo e
/// contagem; `0` para tipos que so aparecem em receitas ativas).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntityPreview {
    pub type_id: String,
    pub count: i32,
}

#[derive(Clone, Debug, Default)]
struct EntityPreviewCache {
    area_counts: Vec<AreaEntityCount>,
    recipe_types: Vec<String>,
    previews: Vec<EntityPreview>,
}

static ENTITY_PREVIEW_CACHE: Mutex<Option<EntityPreviewCache>> = Mutex::new(None);
static ENTITY_PAGES: Mutex<Option<BTreeMap<usize, i32>>> = Mutex::new(None);
static RESOURCE_PAGES: Mutex<Option<BTreeMap<usize, i32>>> = Mutex::new(None);

fn clear_entity_pages_map() {
    *ENTITY_PAGES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

fn clear_resource_pages_map() {
    *RESOURCE_PAGES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// Limpa previews e paginas da tela (abertura/fechamento/logout/troca de
/// layout), como os campos de instancia de `MultiblockScreen`.
pub fn reset_entity_view_caches() {
    #[cfg(test)]
    VIEW_CACHE_RESET_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    *ENTITY_PREVIEW_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    clear_entity_pages_map();
    clear_resource_pages_map();
}

#[cfg(test)]
static VIEW_CACHE_RESET_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Contagem de limpezas dos caches da tela (testes de logout/abertura).
#[cfg(test)]
pub(crate) fn view_cache_reset_count() -> u64 {
    VIEW_CACHE_RESET_COUNT.load(std::sync::atomic::Ordering::Relaxed)
}

/// `MultiblockScreen.refreshEntityPreviews` sobre as fontes ja lidas do
/// cliente `(areaCounts, recipeTypes)`: so recalcula quando uma das listas
/// muda; nesse caso limpa as paginas de entidade e adiciona primeiro as
/// contagens da area e depois os tipos de receita ainda nao adicionados.
fn refresh_entity_previews_cached(
    area_counts: Vec<AreaEntityCount>,
    recipe_types: Vec<String>,
    entity_exists: impl Fn(&str) -> bool,
) -> Vec<EntityPreview> {
    let mut guard = ENTITY_PREVIEW_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let cache = guard.get_or_insert_with(EntityPreviewCache::default);
    if cache.area_counts == area_counts && cache.recipe_types == recipe_types {
        return cache.previews.clone();
    }
    cache.area_counts = area_counts.clone();
    cache.recipe_types = recipe_types.clone();
    clear_entity_pages_map();
    let mut previews = Vec::new();
    let mut added: Vec<String> = Vec::new();
    for entry in &area_counts {
        if entry.type_id.is_empty() || !entity_exists(&entry.type_id) {
            continue;
        }
        previews.push(EntityPreview {
            type_id: entry.type_id.clone(),
            count: entry.count,
        });
        added.push(entry.type_id.clone());
    }
    for type_id in &recipe_types {
        if type_id.is_empty()
            || added.iter().any(|added_type| added_type == type_id)
            || !entity_exists(type_id)
        {
            continue;
        }
        previews.push(EntityPreview {
            type_id: type_id.clone(),
            count: 0,
        });
        added.push(type_id.clone());
    }
    cache.previews = previews.clone();
    previews
}

/// Les do BE aberto no cliente as duas fontes de `refreshEntityPreviews`:
/// contagem de entidades da area (`areaEntityCounts`) e tipos ativos das
/// receitas (`activeEntityTypes`). Sem `screen_pos`, level, BE ou NBT devolve
/// listas vazias (fallback documentado; o Java teria o BE do menu aberto).
fn client_entity_preview_sources(
    host: &dyn ClientHost,
) -> (Vec<AreaEntityCount>, Vec<String>) {
    let Some((pos, nbt, dimension, level)) = (|| {
        let pos = host.screen_pos()?;
        let dimension = host.dimension();
        let level = host.level(dimension)?;
        let entity = host.block_entity(level, pos)?;
        let nbt = entity.data(host)?;
        Some((pos, nbt, dimension, level))
    })() else {
        return (Vec::new(), Vec::new());
    };
    let definition = state::definition(&nbt);
    let formed = state::formed(&nbt);
    let origin = state::origin(&nbt);
    let rotation = state::rotation(&nbt);
    let members = state::members(&nbt);
    let context = EntityWorldContext {
        host,
        level: Some(level),
        definition: definition.as_deref(),
        formed,
        controller_pos: pos,
        origin,
        rotation,
        members: &members,
    };
    let area_counts = entity_scan::client_area_entity_counts(host, dimension, pos, &context);
    let recipe_types = entity_scan::client_active_entity_types_from_nbt(&nbt, |id| {
        host.entity_type_exists(id)
    });
    (area_counts, recipe_types)
}

/// `entityPreviews()`: le as fontes do BE aberto e atualiza o cache.
pub(crate) fn refresh_entity_previews(host: &dyn ClientHost) -> Vec<EntityPreview> {
    let (area_counts, recipe_types) = client_entity_preview_sources(host);
    refresh_entity_previews_cached(area_counts, recipe_types, |id| {
        host.entity_type_exists(id)
    })
}

/// `MultiblockScreen.entityPage(element, count)`: guarda a pagina corrente
/// por indice do elemento no layout; com uma pagina ou menos remove a entrada
/// e devolve `0`.
fn cached_page_for(
    pages: &Mutex<Option<BTreeMap<usize, i32>>>,
    index: usize,
    page_count: i32,
) -> i32 {
    let mut guard = pages
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let map = guard.get_or_insert_with(BTreeMap::new);
    if page_count <= 1 {
        map.remove(&index);
        return 0;
    }
    let current = map.get(&index).copied().unwrap_or(0);
    let page = gui_render::floor_mod(current, page_count);
    map.insert(index, page);
    page
}

fn entity_page_for(index: usize, width: i32, height: i32, count: usize) -> i32 {
    let page_count = gui_render::page_count(width, height, count);
    cached_page_for(&ENTITY_PAGES, index, page_count)
}

fn resource_page_for(index: usize, width: i32, height: i32, count: usize) -> i32 {
    let page_count = gui_render::resource_page_count(width, height, count);
    cached_page_for(&RESOURCE_PAGES, index, page_count)
}

/// Resultado do scroll do mouse sobre os elementos paginados da tela
/// (`MultiblockScreen.mouseScrolled`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollOutcome {
    /// Nenhum elemento deste tipo sob o mouse; o Java segue para o proximo
    /// tipo ou chama `super.mouseScrolled` (`Flow::Continue`).
    NoElement,
    /// Elemento sob o mouse com uma unica pagina: o Java retorna `false` na
    /// hora, sem tentar os outros tipos nem `super`.
    SinglePage,
    /// Pagina trocada e guardada; o Java retorna `true` (scroll consumido).
    Consumed,
}

/// `Math.floorMod(cached + step, pageCount)` guardando a pagina em
/// `pages[index]`; com uma pagina ou menos remove a entrada (como
/// `entityPage`/`resourceListPage`).
fn advance_page_for(
    pages: &Mutex<Option<BTreeMap<usize, i32>>>,
    index: usize,
    page_count: i32,
    step: i32,
) -> i32 {
    let mut guard = pages
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let map = guard.get_or_insert_with(BTreeMap::new);
    if page_count <= 1 {
        map.remove(&index);
        return 0;
    }
    let current = map.get(&index).copied().unwrap_or(0);
    let page = gui_render::floor_mod_i32(current.saturating_add(step), page_count);
    map.insert(index, page);
    page
}

/// `isMouseOver((int) mouseX, (int) mouseY, x, y, width, height)` com o
/// mouse em pixels GUI da janela e `x`/`y` absolutos (`leftPos + element`).
fn element_hit_i32(mouse: [f32; 2], x: i32, y: i32, width: i32, height: i32) -> bool {
    let mouse_x = mouse[0] as i32;
    let mouse_y = mouse[1] as i32;
    mouse_x >= x && mouse_x < x + width && mouse_y >= y && mouse_y < y + height
}

/// `MultiblockScreen.mouseScrolled`: parte dos elementos `ENTITY`, na ordem
/// do layout. `preview_count` e' `entitiesForDisplay().size()` (previews ja
/// atualizadas por `refresh_entity_previews`); `scroll_y < 0` avanca uma
/// pagina e qualquer outro valor nao nulo volta uma (o chamador filtra
/// `scroll_y == 0`).
pub fn scroll_entity_elements(
    origin: [f32; 2],
    mouse: [f32; 2],
    layout: &MultiblockMenuLayout,
    preview_count: usize,
    scroll_y: f64,
) -> ScrollOutcome {
    if scroll_y == 0.0 {
        return ScrollOutcome::NoElement;
    }
    for (element_index, element) in layout.elements.iter().enumerate() {
        if element.kind != GuiElementType::Entity {
            continue;
        }
        let x = origin[0] as i32 + element.x;
        let y = origin[1] as i32 + element.y;
        if !element_hit_i32(mouse, x, y, element.width, element.height) {
            continue;
        }
        let page_count = gui_render::page_count(element.width, element.height, preview_count);
        if page_count <= 1 {
            return ScrollOutcome::SinglePage;
        }
        let step = if scroll_y < 0.0 { 1 } else { -1 };
        advance_page_for(&ENTITY_PAGES, element_index, page_count, step);
        return ScrollOutcome::Consumed;
    }
    ScrollOutcome::NoElement
}

/// `MultiblockScreen.mouseScrolled`: parte dos elementos `RESOURCE_LIST`,
/// na ordem do layout, usando as entradas agregadas do storage sincronizado
/// (`resourceEntries(element)`) e o mapa `resourceListPages`.
pub fn scroll_resource_list_elements(
    origin: [f32; 2],
    mouse: [f32; 2],
    layout: &MultiblockMenuLayout,
    storages: Option<&ClientStorageState>,
    scroll_y: f64,
) -> ScrollOutcome {
    if scroll_y == 0.0 {
        return ScrollOutcome::NoElement;
    }
    for (element_index, element) in layout.elements.iter().enumerate() {
        if element.kind != GuiElementType::ResourceList {
            continue;
        }
        let x = origin[0] as i32 + element.x;
        let y = origin[1] as i32 + element.y;
        if !element_hit_i32(mouse, x, y, element.width, element.height) {
            continue;
        }
        let entries = resource_entries_from_state(storages, &element.capability);
        let page_count =
            gui_render::resource_page_count(element.width, element.height, entries.len());
        if page_count <= 1 {
            return ScrollOutcome::SinglePage;
        }
        let step = if scroll_y < 0.0 { 1 } else { -1 };
        advance_page_for(&RESOURCE_PAGES, element_index, page_count, step);
        return ScrollOutcome::Consumed;
    }
    ScrollOutcome::NoElement
}

/// Indica se o layout mudou em relacao ao guardado (troca de definicao ou
/// sync): no Java cada tela aberta e' uma instancia nova com mapas de pagina
/// e preview vazios; aqui a tela e' a mesma e os caches sao limpos quando o
/// layout muda.
pub fn layout_changed(previous: &MultiblockMenuLayout, current: &MultiblockMenuLayout) -> bool {
    previous.texture != current.texture
        || previous.width != current.width
        || previous.height != current.height
        || previous.elements != current.elements
        || previous.slots.len() != current.slots.len()
        || previous
            .slots
            .iter()
            .zip(&current.slots)
            .any(|(a, b)| {
                a.id != b.id
                    || a.index != b.index
                    || a.x != b.x
                    || a.y != b.y
                    || a.limit != b.limit
                    || a.role != b.role
            })
}

/// Chave de traducao do nome de entidade (`EntityType.getDescription()`):
/// `entity.<namespace>.<path>`.
pub fn entity_translation_key(type_id: &str) -> String {
    match type_id.split_once(':') {
        Some((namespace, path)) => format!("entity.{namespace}.{path}"),
        None => format!("entity.{type_id}"),
    }
}

fn entity_display_name(host: &dyn ClientHost, type_id: &str) -> String {
    let key = entity_translation_key(type_id);
    translated_or(host, &key, type_id)
}

/// Tooltip completo de `ProgressBar`/`Arrow` (`extractCustomTooltips`): a
/// linha de progresso e, com JEI carregado (`ModList.get().isLoaded("jei")`),
/// a linha de receitas do JEI.
pub fn progress_lines(host: &dyn ClientHost, data: SyncedData<'_>) -> Vec<String> {
    let percent = progress_percent(data.progress(), data.max_progress());
    let label = term(host, PROGRESS_KEY);
    let jei = jei_loaded(host).then(|| term(host, JEI_SHOW_RECIPES_KEY));
    progress_tooltip_lines(percent, &label, jei.as_deref())
}

/// `extractCustomTooltips`: linhas do elemento sob `at` (coordenadas locais
/// da tela) ou `None`, usando os estados do cliente guardados pelos hooks de
/// tela. Como no Java, um elemento posterior sobreposto substitui o tooltip
/// anterior.
pub fn tooltip_lines(
    host: &dyn ClientHost,
    layout: &MultiblockMenuLayout,
    at: [f32; 2],
    data: &[i32],
    has_boosters: bool,
) -> Option<Vec<String>> {
    let storages = menu::client_storages();
    let fluids = menu::client_fluids();
    tooltip_lines_with_state(
        host,
        layout,
        at,
        data,
        has_boosters,
        storages.as_ref(),
        fluids.as_ref(),
    )
}

/// Igual a [`tooltip_lines`], recebendo os estados de energia/recurso e de
/// fluido do controlador (testavel sem o cache global).
pub fn tooltip_lines_with_state(
    host: &dyn ClientHost,
    layout: &MultiblockMenuLayout,
    at: [f32; 2],
    data: &[i32],
    has_boosters: bool,
    storages: Option<&ClientStorageState>,
    fluids: Option<&ClientFluidState>,
) -> Option<Vec<String>> {
    tooltip_lines_with_state_and_entities(
        host,
        layout,
        at,
        data,
        has_boosters,
        storages,
        fluids,
        None,
    )
}

/// Igual a [`tooltip_lines_with_state`], permitindo injetar as previews de
/// entidade (nos testes) em vez de consultar o BE aberto pelo host.
pub fn tooltip_lines_with_state_and_entities(
    host: &dyn ClientHost,
    layout: &MultiblockMenuLayout,
    at: [f32; 2],
    data: &[i32],
    has_boosters: bool,
    storages: Option<&ClientStorageState>,
    fluids: Option<&ClientFluidState>,
    entity_previews: Option<&[EntityPreview]>,
) -> Option<Vec<String>> {
    let data = SyncedData::new(data);
    // `extractCustomTooltips` recebe `graphics.mouseX()/mouseY()` (ints) e
    // compara com `leftPos/topPos + element.x/y`; em coordenadas locais isso
    // e' o truncamento inteiro do ponto local.
    let at = [at[0] as i32, at[1] as i32];
    let mut result = None;
    for (element_index, element) in layout.elements.iter().enumerate() {
        if !is_mouse_over_i32(at, element.x, element.y, element.width, element.height) {
            continue;
        }
        let lines = match element.kind {
            GuiElementType::EnergyBar => storages
                .and_then(|storages| storages.energy.as_ref())
                .map(|energy| {
                    vec![energy_tooltip_line(
                        host,
                        energy.amount_as_int(),
                        energy.capacity_as_int(),
                    )]
                }),
            GuiElementType::FluidBar => fluids.and_then(|state| {
                let index = state.handler.index_of(&element.capability);
                if index < 0 {
                    return None;
                }
                let capacity = state.handler.tank(index as usize).capacity;
                if capacity <= 0 {
                    // No Java `FluidTankRenderer` tem
                    // `Preconditions.checkArgument(capacity > 0)` no
                    // construtor (aqui evita o panic/trap em definicao
                    // corrompida; divergencia defensiva documentada em
                    // `todolist.md`).
                    return None;
                }
                let stacks = state.handler.copy_to_list();
                // Java: `copyToList().get(index)` sem guarda; indice fora da
                // lista e' ignorado defensivamente aqui.
                let Some(stack) = stacks.get(index as usize) else {
                    return None;
                };
                Some(fluid_tooltip_lines(host, capacity, stack.as_ref()))
            }),
            GuiElementType::ResourceBar => storages.and_then(|storages| {
                let storage = storages.resource_storage(&element.capability)?;
                let index = storage.index_of(&element.slot);
                if index < 0 {
                    return None;
                }
                Some(resource_tooltip_lines(storage, index as usize))
            }),
            GuiElementType::ResourceList => {
                let entries = resource_entries_from_state(storages, &element.capability);
                let page = resource_page_for(
                    element_index,
                    element.width,
                    element.height,
                    entries.len(),
                );
                let page_info = gui_render::resource_page(
                    element.x,
                    element.y,
                    element.width,
                    element.height,
                    entries.len(),
                    page,
                );
                for (cell_index, cell) in page_info.cells.iter().enumerate() {
                    if !is_mouse_over_i32(
                        at,
                        cell.x,
                        cell.y,
                        cell.width,
                        cell.height,
                    ) {
                        continue;
                    }
                    let entry_index = page_info.first_index as usize + cell_index;
                    let Some(entry) = entries.get(entry_index) else {
                        continue;
                    };
                    let amount_template = term(host, JEI_AMOUNT_KEY);
                    let amount = fill_placeholders(
                        &amount_template,
                        &[entry.amount.to_string()],
                    );
                    let name = match crate::addons::MultiblockAddons::get(&element.capability) {
                        Some(type_) => type_.display_name(&entry.id).plain(),
                        None => entry.id.clone(),
                    };
                    return Some(vec![name, amount]);
                }
                None
            }
            GuiElementType::Entity => {
                let refreshed;
                let previews: &[EntityPreview] = match entity_previews {
                    Some(previews) => previews,
                    None => {
                        refreshed = refresh_entity_previews(host);
                        &refreshed
                    }
                };
                let page = entity_page_for(
                    element_index,
                    element.width,
                    element.height,
                    previews.len(),
                );
                let page_info = gui_render::entity_page(
                    element.x,
                    element.y,
                    element.width,
                    element.height,
                    previews.len(),
                    page,
                );
                for (cell_index, cell) in page_info.cells.iter().enumerate() {
                    if !is_mouse_over_i32(
                        at,
                        cell.x,
                        cell.y,
                        cell.width,
                        cell.height,
                    ) {
                        continue;
                    }
                    let preview_index = page_info.first_index as usize + cell_index;
                    let Some(preview) = previews.get(preview_index) else {
                        continue;
                    };
                    let name = entity_display_name(host, &preview.type_id);
                    let line = if preview.count > 0 {
                        format!("{} x{}", name, preview.count)
                    } else {
                        name
                    };
                    return Some(vec![line]);
                }
                None
            }
            GuiElementType::InfoButton => Some(info_lines(host, data)),
            GuiElementType::BoosterButton if has_boosters => {
                let mut lines =
                    Vec::with_capacity(2 + booster_entries(data).len());
                lines.push(term(host, BOOSTER_TITLE_KEY));
                lines.extend(booster_labels(host, data));
                lines.push(term(host, BOOSTER_HIGHLIGHT_KEY));
                Some(lines)
            }
            GuiElementType::ProgressBar | GuiElementType::Arrow => {
                Some(progress_lines(host, data))
            }
            _ => None,
        };
        if lines.is_some() {
            result = lines;
        }
    }
    result
}

/// Desenha a tela do controlador para o layout e os data slots do menu.
pub fn draw_screen(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    origin: [f32; 2],
    layout: &MultiblockMenuLayout,
    data: &[i32],
    has_boosters: bool,
    has_world_items: bool,
    world_items_enabled: bool,
) {
    let data = SyncedData::new(data);
    let cursor = host.cursor();
    let mouse = local_mouse_i32(cursor, origin);
    let storages = menu::client_storages();
    let fluids = menu::client_fluids();
    draw_background(draw, origin, layout);
    draw_bars(
        host,
        draw,
        origin,
        layout,
        data,
        storages.as_ref(),
        fluids.as_ref(),
    );
    draw_info_buttons(draw, origin, layout, data, mouse);
    draw_booster_buttons(draw, origin, layout, mouse, has_boosters);
    draw_resource_lists(draw, origin, layout, storages.as_ref());
    // No Java `drawEntityElements` chama `entityPreviews()` (que atualiza o
    // cache) mesmo sem elementos `ENTITY` no layout.
    let previews = refresh_entity_previews(host);
    draw_entity_elements(draw, origin, layout, &previews, &|type_id| {
        host.entity_type_dimensions(type_id)
    });
    let window_width = if has_world_items {
        window_gui_width(host)
    } else {
        None
    };
    draw_world_items_toggle(
        draw,
        origin,
        layout.width,
        has_world_items,
        world_items_enabled,
        window_width,
        cursor,
    );
    draw_labels(host, draw, origin, layout);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::{layout_for, DEFAULT_SLOTS, SPRITE_GUI_BASE};

    #[test]
    fn slot_targets_follow_layout_and_hide_unused_slots() {
        let layout = layout_for(None);
        let targets = slot_targets(&layout);
        assert_eq!(targets.len(), DEFAULT_SLOTS);
        for placement in &layout.slots {
            let index = placement.index as usize;
            assert_eq!(
                targets[index],
                Some([placement.x as f32, (placement.y + 1) as f32]),
                "slot {index}"
            );
        }
        for slot in layout.slots.len()..DEFAULT_SLOTS {
            assert!(targets[slot].is_none(), "slot {slot} oculto");
        }

        // Layout esparso: so os indices listados aparecem.
        let mut sparse = layout.clone();
        sparse.slots = [0, 2, 5]
            .into_iter()
            .map(|index| {
                let mut placement = layout.slots[0].clone();
                placement.index = index;
                placement.x = 10 + index;
                placement.y = 20 + index;
                placement
            })
            .collect();
        let targets = slot_targets(&sparse);
        for slot in 0..DEFAULT_SLOTS {
            let expected = if matches!(slot, 0 | 2 | 5) {
                Some([(10 + slot as i32) as f32, (21 + slot as i32) as f32])
            } else {
                None
            };
            assert_eq!(targets[slot], expected, "slot {slot}");
        }
    }

    #[test]
    fn textures_map_to_gui_sprites_and_panel_geometry() {
        assert_eq!(texture_sprite(DEFAULT_TEXTURE), SPRITE_GUI_BASE);
        assert_eq!(
            texture_sprite("mymod:textures/gui/custom.png"),
            "mymod:gui/custom"
        );
        assert_eq!(texture_sprite("mymod:gui/plain"), "mymod:gui/plain");
        assert_eq!(texture_sprite("gui/loose.png"), "gui/loose");

        let layout = layout_for(None);
        assert!(is_default_gui(&layout));
        assert!(draws_default_gui(&layout));
        let mut custom = layout.clone();
        custom.texture = Some("mymod:textures/gui/custom.png".to_string());
        assert!(!is_default_gui(&custom));
        assert!(!draws_default_gui(&custom));
        custom.texture = None;
        assert!(!is_default_gui(&custom));
        assert!(draws_default_gui(&custom));

        // Texto deslocado em (-1, +1) a partir dos elementos.
        assert_eq!(gui_text_at([10.0, 20.0], 8, 6), [17.0, 27.0]);
        assert_eq!(gui_text_at([10.0, 20.0], 8, 84 - 13), [17.0, 92.0]);

        let parts = panel_parts([0.0, 0.0], 176.0, 166.0);
        assert_eq!(parts[0], ([0.0, 0.0, 176.0, 166.0], PANEL_COLOR));
        assert_eq!(parts[1], ([0.0, 0.0, 176.0, 1.0], PANEL_LIGHT));
        assert_eq!(parts[2], ([0.0, 0.0, 1.0, 166.0], PANEL_LIGHT));
        assert_eq!(parts[3], ([0.0, 165.0, 176.0, 1.0], PANEL_DARK));
        assert_eq!(parts[4], ([175.0, 0.0, 1.0, 166.0], PANEL_DARK));
    }

    #[test]
    fn bar_fill_follows_direction_and_java_integer_math() {
        // Barra 8x54 em (10, 20): interno (11, 21, 6, 52).
        let rect = |direction, value, max| bar_fill_rect(10.0, 20.0, 8, 54, direction, value, max);
        assert_eq!(
            rect(GuiDirection::Up, 50, 100),
            Some([11.0, 21.0 + 52.0 - 26.0, 6.0, 26.0])
        );
        assert_eq!(
            rect(GuiDirection::Down, 50, 100),
            Some([11.0, 21.0, 6.0, 26.0])
        );
        // Horizontal usa a largura interna (6): 50% = 3.
        assert_eq!(
            rect(GuiDirection::Left, 50, 100),
            Some([11.0 + 6.0 - 3.0, 21.0, 3.0, 52.0])
        );
        assert_eq!(
            rect(GuiDirection::Right, 50, 100),
            Some([11.0, 21.0, 3.0, 52.0])
        );
        // Truncamento inteiro como no Java (1/3 de 52 = 17).
        assert_eq!(
            rect(GuiDirection::Up, 1, 3),
            Some([11.0, 21.0 + 52.0 - 17.0, 6.0, 17.0])
        );
        // Sem maximo, valor zero ou negativo: nada; acima do maximo: cheio.
        assert_eq!(rect(GuiDirection::Up, 1, 0), None);
        assert_eq!(rect(GuiDirection::Up, 0, 100), None);
        assert_eq!(rect(GuiDirection::Up, -5, 100), None);
        assert_eq!(
            rect(GuiDirection::Up, 150, 100),
            Some([11.0, 21.0, 6.0, 52.0])
        );
        // Barra pequena demais para o inset: nada.
        assert_eq!(
            bar_fill_rect(0.0, 0.0, 2, 10, GuiDirection::Up, 1, 2),
            None
        );
        assert_eq!(bar_inner(10.0, 20.0, 8, 54), [11.0, 21.0, 6.0, 52.0]);
    }

    #[test]
    fn info_colors_and_button_text_centering_match_java() {
        assert_eq!(info_button_color([1, 1, 1]), INFO_OK_COLOR);
        assert_eq!(info_button_color([0, 1, 1]), INFO_BAD_COLOR);
        assert_eq!(info_button_color([1, 1, 0]), INFO_BAD_COLOR);
        assert_eq!(info_button_color([1, 0, 1]), INFO_WARN_COLOR);
        assert_eq!(info_button_color([1, 0, 0]), INFO_BAD_COLOR);

        // Botao 8x8: (8 - 5) / 2 = 1; (8 - 8) / 2 = 0.
        assert_eq!(centered_text_at(10.0, 20.0, 8, 8, 5.0), [11.0, 20.0]);
        // Texto mais largo que o botao: nao desloca para a esquerda.
        assert_eq!(centered_text_at(10.0, 20.0, 8, 8, 12.0), [10.0, 20.0]);
        // Altura maior: (height - 8) / 2 inteiro.
        assert_eq!(centered_text_at(10.0, 20.0, 10, 13, 4.0), [13.0, 22.0]);
        // Altura menor que 8: Math.max(0, (height - 8) / 2) trunca antes.
        assert_eq!(centered_text_at(10.0, 20.0, 8, 6, 4.0), [12.0, 20.0]);
        // Texto em f32 nao inteiro e' truncado como o `font.width` int.
        assert_eq!(centered_text_at(10.0, 20.0, 8, 8, 4.9), [12.0, 20.0]);

        // drawToggleButton: sem max(0) e divisao inteira truncando para zero.
        assert_eq!(toggle_text_at(189.0, 23.0, 20, 5.0), [196.0, 29.0]);
        assert_eq!(toggle_text_at(10.0, 20.0, 20, 25.0), [8.0, 26.0]);

        let frame = frame_border_parts(0.0, 0.0, 8.0, 8.0);
        assert_eq!(frame[0], ([0.0, 0.0, 8.0, 1.0], FRAME_BORDER));
        assert_eq!(frame[1], ([0.0, 7.0, 8.0, 1.0], FRAME_BORDER));
        assert_eq!(frame[2], ([0.0, 0.0, 1.0, 8.0], FRAME_BORDER));
        assert_eq!(frame[3], ([7.0, 0.0, 1.0, 8.0], FRAME_BORDER));
    }

    #[test]
    fn booster_button_at_uses_int_mouse_semantics_and_ignores_info() {
        use crate::definitions::types::GuiElement;
        let mut layout = layout_for(None);
        layout.elements = vec![
            GuiElement::info_button(10, 20, 8, 8, "I"),
            GuiElement::booster_button(10, 20, 8, 8, "B"),
        ];
        // Sem upgrades o booster nao existe; info nunca e' clicavel
        // (o menu do Java nao tem `clickMenuButton`).
        assert!(booster_button_at(&layout, [12, 22], false).is_none());
        assert!(booster_button_at(&layout, [5, 5], false).is_none());
        let found = booster_button_at(&layout, [12, 22], true).expect("booster");
        assert_eq!(found.kind, GuiElementType::BoosterButton);
        assert!(booster_button_at(&layout, [18, 22], true).is_none());

        layout.elements = vec![GuiElement::info_button(10, 20, 8, 8, "I")];
        assert!(booster_button_at(&layout, [10, 20], true).is_none());
        assert!(booster_button_at(&layout, [17, 27], true).is_none());

        layout.elements = vec![GuiElement::booster_button(30, 40, 12, 10, "B")];
        assert!(booster_button_at(&layout, [41, 49], true).is_some());
        assert!(booster_button_at(&layout, [42, 49], true).is_none());
        assert!(booster_button_at(&layout, [30, 50], true).is_none());
        assert!(booster_button_at(&layout, [30, 40], false).is_none());
    }

    #[test]
    fn mouse_over_uses_local_half_open_rectangles() {
        assert!(is_mouse_over([10.0, 20.0], 10.0, 20.0, 8.0, 8.0));
        assert!(is_mouse_over([17.9, 27.9], 10.0, 20.0, 8.0, 8.0));
        assert!(!is_mouse_over([18.0, 20.0], 10.0, 20.0, 8.0, 8.0));
        assert!(!is_mouse_over([10.0, 28.0], 10.0, 20.0, 8.0, 8.0));
        assert!(!is_mouse_over([9.9, 20.0], 10.0, 20.0, 8.0, 8.0));

        // Versao int (graphics.mouseX()/mouseY()): retangulo meio-aberto.
        assert!(is_mouse_over_i32([10, 20], 10, 20, 8, 8));
        assert!(is_mouse_over_i32([17, 27], 10, 20, 8, 8));
        assert!(!is_mouse_over_i32([18, 20], 10, 20, 8, 8));
        assert!(!is_mouse_over_i32([10, 28], 10, 20, 8, 8));
        assert!(!is_mouse_over_i32([9, 20], 10, 20, 8, 8));

        // (int) mouse escalado - (int) origem da tela (leftPos/topPos).
        assert_eq!(local_mouse_i32([100.7, 20.9], [10.0, 20.0]), [90, 0]);
        assert_eq!(local_mouse_i32([-0.9, -10.2], [0.0, -20.0]), [0, 10]);
    }

    #[test]
    fn tooltip_hit_tests_truncate_local_mouse_like_java() {
        use crate::definitions::types::GuiElement;
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let host = TestClientHost;
        let mut layout = layout_for(None);
        layout.elements = vec![GuiElement::info_button(10, 20, 8, 8, "I")];
        // 17.9 -> (int) 17 dentro de [10, 18); 18.9 -> 18 fora.
        assert!(tooltip_lines_with_state(
            &host,
            &layout,
            [17.9, 27.9],
            &[],
            false,
            None,
            None,
        )
        .is_some());
        assert!(tooltip_lines_with_state(
            &host,
            &layout,
            [18.9, 20.0],
            &[],
            false,
            None,
            None,
        )
        .is_none());
        // 9.9 -> (int) 9 fora; 10.9 -> 10 dentro.
        assert!(tooltip_lines_with_state(
            &host,
            &layout,
            [9.9, 20.0],
            &[],
            false,
            None,
            None,
        )
        .is_none());
        assert!(tooltip_lines_with_state(
            &host,
            &layout,
            [10.9, 20.0],
            &[],
            false,
            None,
            None,
        )
        .is_some());
    }

    #[test]
    fn world_items_toggle_geometry_matches_java_toggle_button_x() {
        // right = leftPos + layout.width + 3; cabe (right + 20 <= width - 3).
        assert_eq!(toggle_button_x(0, true, 176, 10, Some(320)), 189);
        // Justa no limite: 189 + 20 == 212 - 3 -> ainda cabe.
        assert_eq!(toggle_button_x(0, true, 176, 10, Some(212)), 189);
        // Nao cabe a direita: leftPos - total - 3 = 130 - 23 = 107.
        assert_eq!(toggle_button_x(0, true, 176, 130, Some(200)), 107);
        // Clamp `Math.max(3, left)` quando a esquerda passa da janela.
        assert_eq!(toggle_button_x(0, true, 176, 10, Some(200)), 3);
        // Sem largura de janela (host sem janela): ramo a direita.
        assert_eq!(toggle_button_x(0, true, 176, 10, None), 189);

        // Retangulo absoluto: y = topPos + 3, 20x20.
        assert_eq!(
            world_items_toggle_rect(176, true, [10.0, 20.0], Some(320)),
            Some([189.0, 23.0, 20.0, 20.0])
        );
        assert_eq!(world_items_toggle_rect(176, false, [10.0, 20.0], Some(320)), None);

        // Hit-test absoluto com cast (int) do mouse e retangulo meio-aberto.
        let origin = [10.0, 20.0];
        assert!(world_items_toggle_at(176, true, origin, Some(320), [189.0, 23.0]));
        assert!(world_items_toggle_at(176, true, origin, Some(320), [208.9, 42.9]));
        assert!(!world_items_toggle_at(176, true, origin, Some(320), [209.0, 23.0]));
        assert!(!world_items_toggle_at(176, true, origin, Some(320), [189.0, 43.0]));
        assert!(!world_items_toggle_at(176, true, origin, Some(320), [188.0, 23.0]));
        assert!(!world_items_toggle_at(176, false, origin, Some(320), [189.0, 23.0]));
        // A esquerda com clamp: retangulo [3, y, 20, 20].
        assert!(world_items_toggle_at(176, true, origin, Some(200), [3.0, 23.0]));
        assert!(!world_items_toggle_at(176, true, origin, Some(200), [189.0, 23.0]));
    }

    #[test]
    fn world_items_toggle_tooltip_lines_use_lang_fallbacks() {
        let host = TestClientHost;
        assert_eq!(
            world_items_toggle_tooltip_lines(&host, true),
            vec![
                "World items: ON".to_string(),
                "Click to toggle displayed items (reduces lag)".to_string()
            ]
        );
        assert_eq!(
            world_items_toggle_tooltip_lines(&host, false),
            vec![
                "World items: OFF".to_string(),
                "Click to toggle displayed items (reduces lag)".to_string()
            ]
        );
        assert_eq!(lang_fallback(WORLD_ITEM_ON_KEY), WORLD_ITEM_ON_FALLBACK);
        assert_eq!(lang_fallback(WORLD_ITEM_OFF_KEY), WORLD_ITEM_OFF_FALLBACK);
        assert_eq!(lang_fallback(WORLD_ITEM_TOGGLE_KEY), WORLD_ITEM_TOGGLE_FALLBACK);
    }

    #[test]
    fn fill_placeholders_handles_simple_and_indexed_args() {
        let args = vec!["x1.5 +0.25".to_string(), "2".to_string()];
        assert_eq!(fill_placeholders("Output %s", &args[..1]), "Output x1.5 +0.25");
        assert_eq!(fill_placeholders("Threads x%s", &args[1..]), "Threads x2");
        assert_eq!(fill_placeholders("100%% %s", &args[..1]), "100% x1.5 +0.25");
        assert_eq!(
            fill_placeholders("%2$s de %1$s", &args),
            "2 de x1.5 +0.25"
        );
        // Argumento faltando mantem o marcador (nao quebra).
        assert_eq!(fill_placeholders("Output %s", &[]), "Output %s");
        assert_eq!(fill_placeholders("%3$s", &args), "%3$s");
    }

    #[test]
    fn java_number_and_booster_formatting_match_the_reference() {
        assert_eq!(format_number(1.0), "1");
        assert_eq!(format_number(1.5), "1.5");
        assert_eq!(format_number(1.234), "1.23");
        assert_eq!(format_number(1.236), "1.24");
        assert_eq!(format_number(-1.0), "-1");
        assert_eq!(format_number(-0.5), "-0.5");
        assert_eq!(format_number(0.0), "0");
        // Math.round do Java e floor(x + 0.5): -0.5 vira 0, nao -1.
        assert_eq!(format_number(-0.005), "0");
        assert_eq!(format_number(0.005), "0.01");
        // Casos de borda conferidos contra o Java 21:
        // 1.005 * 100 = 100.49999999999999 -> Math.round 100 -> 1.0.
        assert_eq!(format_number(1.005), "1");
        assert_eq!(format_number(1.004999999), "1");
        assert_eq!(format_number(0.0001), "0");
        assert_eq!(format_number(-0.0001), "0");
        assert_eq!(format_number(0.001), "0");
        assert_eq!(format_number(-0.001), "0");
        assert_eq!(format_number(0.000999), "0");
        assert_eq!(format_number(-0.0), "0");
        assert_eq!(format_number(9_999_999.99), "9999999.99");
        assert_eq!(format_number(1_000_000.01), "1000000.01");
        // Double.toString do Java usa notacao cientifica >= 1e7 (E maiusculo,
        // mantissa com ponto) e satura o cast (int) como o Java.
        assert_eq!(format_number(12_345_678.5), "1.23456785E7");
        assert_eq!(format_number(-12_345_678.5), "-1.23456785E7");
        assert_eq!(format_number(10_000_000.5), "1.00000005E7");
        assert_eq!(format_number(1.0e20), "2147483647");
        assert_eq!(format_number(-1.0e20), "-2147483648");

        assert_eq!(format_increase(1.0, 0.0), "x1");
        assert_eq!(format_increase(1.5, 0.25), "x1.5 +0.25");
        assert_eq!(format_increase(0.5, -0.5), "x0.5 -0.5");
        assert_eq!(format_increase(1.0, 0.0000001), "x1");

        assert_eq!(format_reduction(1.0, 0.0), "-0%");
        assert_eq!(format_reduction(0.75, 0.0), "-25%");
        assert_eq!(format_reduction(0.5, 0.25), "-50% -0.25");
        assert_eq!(format_reduction(0.75, -0.5), "-25% -0.5");
        // Multiplicador > 1 zera o percentual negativo; flat continua abs.
        assert_eq!(format_reduction(1.5, 0.0), "-0%");
        assert_eq!(format_reduction(1.5, -0.5), "-0% -0.5");
        assert_eq!(format_reduction(0.875, 0.0), "-13%");
        assert_eq!(format_reduction(0.125, 0.0), "-88%");
        // Cast (int) de long no Java trunca os bits altos (wrap), nao satura:
        // Math.round(4294967296.6) = 4294967297 -> (int) = 1 -> "-1%".
        assert_eq!(format_reduction(-42_949_671.966, 0.0), "-1%");
        // Long.MAX_VALUE -> (int) -1 -> Math.max(0, -1) = 0 -> "-0%".
        assert_eq!(format_reduction(-1.0e17, 0.0), "-0%");
    }

    #[test]
    fn progress_percent_uses_java_integer_math() {
        assert_eq!(progress_percent(1, 3), 33);
        assert_eq!(progress_percent(5, 4), 100);
        assert_eq!(progress_percent(0, 100), 0);
        assert_eq!(progress_percent(5, 0), 0);
        assert_eq!(progress_percent(5, -1), 0);
        assert_eq!(progress_percent(-1, 4), -25);
    }

    #[test]
    fn progress_tooltip_lines_match_java_with_and_without_jei() {
        // Sem JEI: so a linha de progresso.
        assert_eq!(
            progress_tooltip_lines(33, "Progresso", None),
            vec!["Progresso: 33%".to_string()]
        );
        // Com JEI: progresso + linha de receitas do JEI logo depois.
        assert_eq!(
            progress_tooltip_lines(33, "Progresso", Some("Clique para ver as receitas no JEI")),
            vec![
                "Progresso: 33%".to_string(),
                "Clique para ver as receitas no JEI".to_string()
            ]
        );
        assert_eq!(
            progress_tooltip_lines(100, "Progress", Some(JEI_SHOW_RECIPES_FALLBACK)),
            vec![
                "Progress: 100%".to_string(),
                "Click to view recipes in JEI".to_string()
            ]
        );
        assert_eq!(lang_fallback(JEI_SHOW_RECIPES_KEY), JEI_SHOW_RECIPES_FALLBACK);
        assert_eq!(
            JEI_SHOW_RECIPES_KEY,
            "gui.infinity_nexus_multiblock.jei.show_recipes"
        );
        assert_eq!(JEI_SHOW_RECIPES_FALLBACK, "Click to view recipes in JEI");

        // ModList.get().isLoaded("jei"): id exato na lista de mods carregados,
        // mais o id do porte do Horizon (`jei_horizon`).
        assert!(is_jei_loaded(&["minecraft".to_string(), "jei".to_string()]));
        assert!(is_jei_loaded(&["minecraft".to_string(), "jei_horizon".to_string()]));
        assert!(!is_jei_loaded(&[]));
        assert!(!is_jei_loaded(&["jei_plugin".to_string()]));
        assert!(!is_jei_loaded(&["jei_horizon_extra".to_string()]));
        assert!(!is_jei_loaded(&["JEI".to_string()]));
    }

    #[test]
    fn booster_entries_follow_java_order_and_skip_defaults() {
        use crate::menu::{
            DATA_BOOSTERS_START, DATA_INFO_START, DATA_MAX_PROGRESS, DATA_PROGRESS, DATA_SLOTS,
        };
        let mut raw = [0i32; DATA_SLOTS];
        raw[DATA_PROGRESS] = 1;
        raw[DATA_MAX_PROGRESS] = 3;
        raw[DATA_INFO_START] = 1;
        let boosters = [1500, 250, 750, 0, 1000, 0, 500, -500, 2, 2000, 0];
        raw[DATA_BOOSTERS_START..DATA_BOOSTERS_START + boosters.len()]
            .copy_from_slice(&boosters);
        let entries = booster_entries(SyncedData::new(&raw));
        let keys: Vec<&str> = entries.iter().map(|(key, _)| *key).collect();
        assert_eq!(
            keys,
            vec![
                BOOSTER_OUTPUT_KEY,
                BOOSTER_DAMAGE_KEY,
                BOOSTER_SPEED_KEY,
                BOOSTER_EFFICIENCY_KEY,
                BOOSTER_THREADS_KEY,
            ]
        );
        let args: Vec<&str> = entries.iter().map(|(_, args)| args[0].as_str()).collect();
        assert_eq!(
            args,
            vec!["x1.5 +0.25", "x2", "-25%", "-50% -0.5", "2"]
        );

        // Dados ausentes/short usam os defaults do cliente: nenhum label.
        assert!(booster_entries(SyncedData::new(&[])).is_empty());
        assert!(booster_entries(SyncedData::new(&raw[..1])).is_empty());

        // Reducao com flat != 0 aparece mesmo com multiplicador 1000;
        // threads <= 1 somem.
        let mut raw = [0i32; DATA_SLOTS];
        raw[DATA_BOOSTERS_START] = 1000;
        raw[DATA_BOOSTERS_START + 1] = 0;
        raw[DATA_BOOSTERS_START + 2] = 1000;
        raw[DATA_BOOSTERS_START + 3] = 500;
        raw[DATA_BOOSTERS_START + 4] = 1000;
        raw[DATA_BOOSTERS_START + 5] = 0;
        raw[DATA_BOOSTERS_START + 6] = 1000;
        raw[DATA_BOOSTERS_START + 7] = 0;
        raw[DATA_BOOSTERS_START + 8] = 1;
        raw[DATA_BOOSTERS_START + 9] = 1000;
        raw[DATA_BOOSTERS_START + 10] = 0;
        let entries = booster_entries(SyncedData::new(&raw));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, BOOSTER_SPEED_KEY);
        assert_eq!(entries[0].1, vec!["-0% -0.5".to_string()]);
    }

    // -----------------------------------------------------------------------
    // Pins de trava de slot (9.22)
    // -----------------------------------------------------------------------

    fn pin_layout(entries: &[(i32, i32, i32, ItemSlotRole)]) -> MultiblockMenuLayout {
        MultiblockMenuLayout {
            texture: None,
            width: 176,
            height: 166,
            texture_width: 256,
            texture_height: 256,
            elements: Vec::new(),
            slots: entries
                .iter()
                .enumerate()
                .map(|(_, (index, x, y, role))| SlotPlacement {
                    id: format!("slot{index}"),
                    index: *index,
                    x: *x,
                    y: *y,
                    limit: 64,
                    role: *role,
                    filter: None,
                })
                .collect(),
            player_inventory_x: 8,
            player_inventory_y: 84,
            inventory_slot_count: entries.len() as i32,
        }
    }

    #[test]
    fn pin_geometry_and_hit_testing_match_java() {
        let placement = SlotPlacement {
            id: "input".to_string(),
            index: 0,
            x: 10,
            y: 20,
            limit: 64,
            role: ItemSlotRole::Input,
            filter: None,
        };
        // Slot em (x, y) e' desenhado em (x, y + 1) (`slot.y = placement.y + 1`).
        assert_eq!(slot_item_origin(&placement), [10.0, 21.0]);
        assert_eq!(slot_ghost_rect(&placement), [10.0, 21.0, 16.0, 16.0]);
        // Pin em (slot.x + 13, slot.y + 0), 3x3.
        assert_eq!(pin_rect(&placement), [23.0, 21.0, 3.0, 3.0]);

        // `isMouseOverPin`: x >= 23 && x < 26 e y >= 21 && y < 24.
        assert!(pointer_over_pin([23.0, 21.0], &placement));
        assert!(pointer_over_pin([25.9, 23.9], &placement));
        assert!(!pointer_over_pin([22.9, 21.0], &placement));
        assert!(!pointer_over_pin([23.0, 20.9], &placement));
        assert!(!pointer_over_pin([26.0, 21.0], &placement));
        assert!(!pointer_over_pin([23.0, 24.0], &placement));
        // Tooltip/foreground usam graphics.mouseX()/Y() ints.
        assert!(pointer_over_pin_i32([23, 21], &placement));
        assert!(pointer_over_pin_i32([25, 23], &placement));
        assert!(!pointer_over_pin_i32([26, 21], &placement));
        assert!(!pointer_over_pin_i32([23, 24], &placement));

        // `pinSlotAt`: primeiro slot INPUT cujo pin contem o ponto; OUTPUT nao
        // tem pin e um pin sobreposto posterior nao rouba o primeiro.
        let layout = pin_layout(&[
            (0, 10, 20, ItemSlotRole::Output),
            (1, 10, 20, ItemSlotRole::Input),
            (2, 10, 20, ItemSlotRole::Input),
            (3, 60, 20, ItemSlotRole::Input),
        ]);
        let hit = pin_slot_at(&layout, [23.0, 21.0]).expect("pin do slot 1");
        assert_eq!(hit.index, 1);
        assert!(pin_slot_at(&layout, [24.0, 22.0]).is_some());
        assert!(pin_slot_at(&layout, [22.0, 22.0]).is_none());
        let other = pin_slot_at(&layout, [73.0, 21.0]).expect("pin do slot 3");
        assert_eq!(other.index, 3);
        // Variante int de tooltip/foreground.
        assert_eq!(pin_slot_at_i32(&layout, [23, 21]).unwrap().index, 1);
        assert!(pin_slot_at_i32(&layout, [22, 21]).is_none());
        // Clique usa o double sem truncar: 22.9 ainda fica fora de [23, 26).
        assert!(pin_slot_at(&layout, [22.9, 21.0]).is_none());
        assert!(pin_slot_at(&layout, [25.9, 23.9]).is_some());
    }

    #[test]
    fn pin_fill_parts_and_draw_pin_match_java_colors() {
        let locked = pin_fill_parts(5.0, 7.0, true, false);
        assert_eq!(
            locked,
            vec![
                ([5.0, 7.0, 3.0, 3.0], PIN_LOCKED_COLOR),
                ([6.0, 8.0, 1.0, 1.0], PIN_LOCKED_CENTER_COLOR),
            ]
        );
        let locked_hover = pin_fill_parts(5.0, 7.0, true, true);
        assert_eq!(locked_hover[0].1, PIN_LOCKED_HOVER_COLOR);
        assert_eq!(locked_hover[1].1, PIN_LOCKED_CENTER_COLOR);

        let unlocked = pin_fill_parts(5.0, 7.0, false, false);
        assert_eq!(
            unlocked,
            vec![
                ([5.0, 7.0, 3.0, 1.0], PIN_UNLOCKED_COLOR),
                ([5.0, 9.0, 3.0, 1.0], PIN_UNLOCKED_COLOR),
                ([5.0, 7.0, 1.0, 3.0], PIN_UNLOCKED_COLOR),
                ([7.0, 7.0, 1.0, 3.0], PIN_UNLOCKED_COLOR),
            ]
        );
        assert_eq!(pin_fill_parts(5.0, 7.0, false, true)[0].1, PIN_UNLOCKED_HOVER_COLOR);

        struct RecordingDraw(Vec<([f32; 4], u32)>);
        impl DrawContext for RecordingDraw {
            fn fill(&mut self, rect: [f32; 4], argb: u32) {
                self.0.push((rect, argb));
            }
        }
        let mut draw = RecordingDraw(Vec::new());
        draw_pin(&mut draw, 5.0, 7.0, true, true);
        assert_eq!(draw.0, pin_fill_parts(5.0, 7.0, true, true));
        let mut draw = RecordingDraw(Vec::new());
        draw_pin(&mut draw, 5.0, 7.0, false, false);
        assert_eq!(draw.0, unlocked);
    }

    #[test]
    fn pin_tooltip_lines_use_lang_fallbacks_without_and_with_empty_lock() {
        let host = mod_api::testing::FakeHost::new();
        let no_lock: Vec<String> = pin_tooltip_lines(&host, None)
            .iter()
            .map(Text::plain)
            .collect();
        assert_eq!(no_lock, vec!["Lock slot".to_string()]);
        let empty_lock = SlotLock::new("input", 0, None);
        let locked: Vec<String> = pin_tooltip_lines(&host, Some(&empty_lock))
            .iter()
            .map(Text::plain)
            .collect();
        assert_eq!(locked, vec!["Unlock slot".to_string(), "Locked: empty".to_string()]);
    }

    // -----------------------------------------------------------------------
    // Ghost de slot bloqueado (9.26)
    // -----------------------------------------------------------------------

    #[test]
    fn ghost_slots_require_empty_input_lock_with_item() {
        use mod_api::prelude::ItemsHost;
        use mod_api::testing::FakeHost;

        let _guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut host = FakeHost::new();
        host.registries
            .resolve_items([mod_api::Identifier::parse("minecraft:diamond").expect("item id")])
            .expect("resolve items");
        let diamond = host
            .item_key(&mod_api::Identifier::parse("minecraft:diamond").expect("item id"))
            .expect("item key");
        let stack = mod_api::ItemStack::new(diamond, 1).expect("stack");

        let layout = pin_layout(&[
            (0, 10, 20, ItemSlotRole::Input),
            (1, 30, 20, ItemSlotRole::Output),
            (2, 50, 20, ItemSlotRole::Input),
            (3, 70, 20, ItemSlotRole::Input),
            (4, 90, 20, ItemSlotRole::Input),
        ]);
        let locks = vec![
            ("slot0".to_string(), SlotLock::new("slot0", 0, Some(stack.clone()))),
            ("slot1".to_string(), SlotLock::new("slot1", 1, Some(stack.clone()))),
            ("slot2".to_string(), SlotLock::new("slot2", 2, None)),
            ("slot3".to_string(), SlotLock::new("slot3", 3, Some(stack.clone()))),
            ("slot4".to_string(), SlotLock::new("slot4", 4, Some(stack.clone()))),
        ];
        // Slots 0, 1, 2, 4 vazios; slot 3 ocupado.
        let ghosts = ghost_slots(&layout, &locks, |index| index != 3);
        let indices: Vec<i32> = ghosts.iter().map(|(p, _)| p.index).collect();
        assert_eq!(indices, vec![0, 4]);
        for (placement, ghost_stack) in &ghosts {
            assert_eq!(ghost_stack.item(), diamond);
            assert_eq!(slot_ghost_rect(placement), [placement.x as f32, (placement.y + 1) as f32, 16.0, 16.0]);
        }
        // Sem slots vazios ou sem travas: nenhum ghost.
        assert!(ghost_slots(&layout, &locks, |_| false).is_empty());
        assert!(ghost_slots(&layout, &[], |_| true).is_empty());
    }

    // -----------------------------------------------------------------------
    // Pins de fluido e barra de fluido (9.25)
    // -----------------------------------------------------------------------

    #[test]
    fn fluid_pin_visibility_geometry_and_cycle_match_java() {
        // Slot 0 INPUT e slot 1 FLUID sobrepostos: o pin de trava pega o 0,
        // o pin de fluido ignora o INPUT e pega o 1; slot 2 FLUID em (40, 20).
        let layout = pin_layout(&[
            (0, 10, 20, ItemSlotRole::Input),
            (1, 10, 20, ItemSlotRole::Fluid),
            (2, 40, 20, ItemSlotRole::Fluid),
        ]);
        assert_eq!(pin_slot_at(&layout, [23.0, 21.0]).unwrap().index, 0);
        // Sem tanques ou com 1 tanque nao existe pin de fluido.
        assert!(fluid_pin_slot_at(&layout, 0, [23.0, 21.0]).is_none());
        assert!(fluid_pin_slot_at(&layout, 1, [23.0, 21.0]).is_none());
        let hit = fluid_pin_slot_at(&layout, 2, [23.0, 21.0]).expect("pin de fluido");
        assert_eq!(hit.index, 1);
        assert_eq!(
            fluid_pin_slot_at(&layout, 2, [25.9, 23.9]).unwrap().index,
            1
        );
        assert!(fluid_pin_slot_at(&layout, 2, [26.0, 21.0]).is_none());
        assert!(fluid_pin_slot_at(&layout, 2, [23.0, 24.0]).is_none());
        assert_eq!(
            fluid_pin_slot_at(&layout, 2, [53.0, 21.0]).unwrap().index,
            2
        );
        assert_eq!(
            fluid_pin_slot_at_i32(&layout, 2, [23, 21]).unwrap().index,
            1
        );
        assert!(fluid_pin_slot_at_i32(&layout, 1, [23, 21]).is_none());

        // Fills de `drawFluidPin`: 3x3 + centro 1x1.
        assert_eq!(
            fluid_pin_fill_parts(5.0, 7.0, false),
            vec![
                ([5.0, 7.0, 3.0, 3.0], FLUID_PIN_COLOR),
                ([6.0, 8.0, 1.0, 1.0], FLUID_PIN_CENTER_COLOR),
            ]
        );
        assert_eq!(
            fluid_pin_fill_parts(5.0, 7.0, true)[0].1,
            FLUID_PIN_HOVER_COLOR
        );
        struct RecordingDraw(Vec<([f32; 4], u32)>);
        impl DrawContext for RecordingDraw {
            fn fill(&mut self, rect: [f32; 4], argb: u32) {
                self.0.push((rect, argb));
            }
        }
        let mut draw = RecordingDraw(Vec::new());
        draw_fluid_pin(&mut draw, 5.0, 7.0, true);
        assert_eq!(draw.0, fluid_pin_fill_parts(5.0, 7.0, true));

        // `nextTank = tankIndex < 0 ? 0 : (tankIndex + 1) % size`.
        assert_eq!(next_fluid_tank_index(-1, 2), 0);
        assert_eq!(next_fluid_tank_index(0, 2), 1);
        assert_eq!(next_fluid_tank_index(1, 2), 0);
        assert_eq!(next_fluid_tank_index(1, 3), 2);
        assert_eq!(next_fluid_tank_index(2, 3), 0);
        assert_eq!(next_fluid_tank_index(-1, 0), 0);
    }

    #[test]
    fn fluid_pin_tooltip_lines_follow_tank_state_and_cycle() {
        use crate::definitions::types::FluidTank;
        use crate::storage::MultiblockFluidHandler;

        let _guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut host = mod_api::testing::FakeHost::new();
        host.registries
            .resolve_fluids(["minecraft:water"])
            .expect("resolve fluid");
        let layout = pin_layout(&[
            (0, 10, 20, ItemSlotRole::Input),
            (1, 40, 20, ItemSlotRole::Fluid),
        ]);
        let tank = |id: &str, capacity: i32| FluidTank {
            id: id.to_string(),
            capacity,
            max_receive: capacity,
            max_extract: capacity,
            filter: None,
            port: None,
        };
        let handler = MultiblockFluidHandler::new(
            vec![tank("tank_a", 500), tank("tank_b", 800)],
            || {},
        );
        let mut fluid = mod_api::Compound::new();
        let mut water = mod_api::Compound::new();
        water.insert("id".into(), mod_api::Tag::String("minecraft:water".into()));
        water.insert("amount".into(), mod_api::Tag::Int(250));
        fluid.insert(
            "stacks".into(),
            mod_api::Tag::List(vec![
                mod_api::Tag::Compound(mod_api::Compound::new()),
                mod_api::Tag::Compound(water),
            ]),
        );
        handler.deserialize(&host, &fluid);

        let plain = |lines: Vec<Text>| -> Vec<String> {
            lines.iter().map(Text::plain).collect()
        };
        // Tanque salvo no slot 1 -> tank_b (indice 1, 250/800 mB, ciclo).
        let state = menu::ClientFluidState {
            handler: handler.clone(),
            slot_tanks: vec![("slot1".to_string(), "tank_b".to_string())],
        };
        assert_eq!(
            plain(fluid_pin_tooltip_lines(&layout, Some(&state), 1)),
            vec![
                "Tank: tank_b".to_string(),
                "Tank 2 of 2".to_string(),
                "250 / 800 mB".to_string(),
                "Click to cycle the tank".to_string(),
            ]
        );
        // Sem escolha salva -> tank_a (indice 0, 0/500 mB, ciclo).
        let default_state = menu::ClientFluidState {
            handler: handler.clone(),
            slot_tanks: Vec::new(),
        };
        assert_eq!(
            plain(fluid_pin_tooltip_lines(&layout, Some(&default_state), 1)),
            vec![
                "Tank: tank_a".to_string(),
                "Tank 1 of 2".to_string(),
                "0 / 500 mB".to_string(),
                "Click to cycle the tank".to_string(),
            ]
        );
        // Um unico tanque: sem a linha de ciclo.
        let single = menu::ClientFluidState {
            handler: MultiblockFluidHandler::new(vec![tank("solo", 1000)], || {}),
            slot_tanks: Vec::new(),
        };
        assert_eq!(
            plain(fluid_pin_tooltip_lines(&layout, Some(&single), 1)),
            vec![
                "Tank: solo".to_string(),
                "Tank 1 of 1".to_string(),
                "0 / 1000 mB".to_string(),
            ]
        );
        // Sem handler, handler vazio ou slot que nao e' FLUID.
        let empty: Vec<String> = vec!["No fluid tank available".to_string()];
        assert_eq!(plain(fluid_pin_tooltip_lines(&layout, None, 1)), empty);
        let no_tanks = menu::ClientFluidState {
            handler: MultiblockFluidHandler::new(Vec::new(), || {}),
            slot_tanks: Vec::new(),
        };
        assert_eq!(
            plain(fluid_pin_tooltip_lines(&layout, Some(&no_tanks), 1)),
            empty
        );
        assert_eq!(
            plain(fluid_pin_tooltip_lines(&layout, Some(&state), 0)),
            empty
        );
    }

    #[test]
    fn fluid_bar_hit_test_and_cursor_capability_rule() {
        use mod_api::prelude::ItemsHost;
        use mod_api::testing::FakeHost;

        let mut layout = pin_layout(&[]);
        layout.elements = vec![
            GuiElement::fluid_bar(10, 20, 8, 40, "tank_a"),
            GuiElement::fluid_bar(30, 20, 8, 40, "   "),
            GuiElement::fluid_bar(50, 20, 8, 40, "tank_b"),
            GuiElement::info_button(70, 20, 8, 8, "I"),
        ];
        assert_eq!(
            fluid_bar_at(&layout, [10, 20]).unwrap().capability,
            "tank_a"
        );
        assert_eq!(
            fluid_bar_at(&layout, [17, 59]).unwrap().capability,
            "tank_a"
        );
        // O Java faz (int) do mouse: 17.9/59.9 truncam para 17/59 (dentro).
        assert_eq!(
            fluid_bar_at(&layout, local_mouse_i32([17.9, 59.9], [0.0, 0.0]))
                .unwrap()
                .capability,
            "tank_a"
        );
        assert!(fluid_bar_at(&layout, [18, 20]).is_none());
        // Barra com capability em branco e' ignorada.
        assert!(fluid_bar_at(&layout, [30, 20]).is_none());
        assert_eq!(
            fluid_bar_at(&layout, [50, 20]).unwrap().capability,
            "tank_b"
        );
        // Elemento que nao e' FLUID_BAR nao conta.
        assert!(fluid_bar_at(&layout, [70, 20]).is_none());

        let _guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut host = FakeHost::new();
        host.registries
            .resolve_items(
                [
                    "minecraft:sponge",
                    "minecraft:water_bucket",
                    "minecraft:bucket",
                    "minecraft:stone",
                    "minecraft:glass_bottle",
                ]
                .into_iter()
                .map(|id| mod_api::Identifier::parse(id).expect("item id")),
            )
            .expect("resolve items");
        let stack = |id: &str| {
            let key = host
                .item_key(&mod_api::Identifier::parse(id).expect("item id"))
                .expect("item key");
            mod_api::ItemStack::new(key, 1).expect("stack")
        };
        assert!(can_interact_with_fluid_bar(&host, &stack("minecraft:sponge")));
        assert!(can_interact_with_fluid_bar(
            &host,
            &stack("minecraft:water_bucket")
        ));
        assert!(can_interact_with_fluid_bar(&host, &stack("minecraft:bucket")));
        assert!(can_interact_with_fluid_bar(
            &host,
            &stack("minecraft:glass_bottle")
        ));
        assert!(!can_interact_with_fluid_bar(&host, &stack("minecraft:stone")));
        // Fallback por id canonico (independe da tabela de chaves resolvidas
        // do mod): os ids vanilla do ITEM_FLUIDS default + esponja.
        for id in [
            "minecraft:sponge",
            "minecraft:bucket",
            "minecraft:water_bucket",
            "minecraft:lava_bucket",
            "minecraft:glass_bottle",
            "minecraft:potion",
        ] {
            assert!(can_interact_with_fluid_bar_id(id), "{id}");
        }
        for id in ["minecraft:stone", "minecraft:gold_block", ""] {
            assert!(!can_interact_with_fluid_bar_id(id), "{id}");
        }
    }

    // -----------------------------------------------------------------------
    // Barras e tooltips de energia/fluido/recurso (9.28)
    // -----------------------------------------------------------------------

    fn resource_storage(kind: &str, id: &str, capacity: i64) -> MultiblockResourceStorage {
        use crate::storage::{ResourceTankConfig, MultiblockResourceStorage};
        MultiblockResourceStorage::new(
            kind,
            vec![ResourceTankConfig {
                id: id.to_string(),
                capacity,
                max_receive: capacity,
                max_extract: capacity,
                filter: Vec::new(),
                port: None,
            }],
            || {},
        )
    }

    /// Host de teste para textos, nomes e ids de fluido: o `FakeHost` do SDK
    /// nao implementa `ConfigClientHost::translate`, `DrawClientHost::fluid_name`
    /// nem `KeysBackend::fluid_key_id` (os defaults panicam). As traducoes
    /// retornam `None` para exercitar os fallbacks de `lang_fallback`; o id do
    /// fluido sai da tabela de `resolve_fluids` do `FakeHost`.
    struct TestClientHost;

    impl mod_api::Host for TestClientHost {
        fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
            Some(mod_api::__private::backend_ref(self))
        }
    }
    mod_api::impl_host_areas!(TestClientHost);
    impl mod_api::ClientHost for TestClientHost {}
    mod_api::impl_client_host_areas!(TestClientHost, except(config, draw));

    impl mod_api::prelude::ConfigClientHost for TestClientHost {
        fn translate(&self, _key: &str) -> Option<String> {
            None
        }
        fn set_translations(&self, _code: &str, _entries: &[(String, String)]) -> Option<()> {
            None
        }
        fn clear_translations(&self) -> Option<()> {
            None
        }
        fn setting_bool(&self, _key: &str) -> Option<bool> {
            None
        }
        fn setting_choice(&self, _key: &str) -> Option<u32> {
            None
        }
        fn setting_f64(&self, _key: &str) -> Option<f64> {
            None
        }
        fn setting_color(&self, _key: &str) -> Option<u32> {
            None
        }
        fn official_extra_settings(&self) -> Vec<(String, String)> {
            Vec::new()
        }
    }

    impl mod_api::prelude::DrawClientHost for TestClientHost {
        fn fluid_name(&self, fluid: &str) -> String {
            match fluid {
                "minecraft:water" => "Water".to_string(),
                other => other.to_string(),
            }
        }
        fn bake_layer(&self, _layer: &str) -> Option<mod_api::ModelPart> {
            None
        }
        fn keep_model(
            &mut self,
            _id: &mod_api::Identifier,
            _part: &mod_api::ModelPart,
        ) -> Result<mod_api::KeptModel, mod_api::KeptModelError> {
            Err(mod_api::KeptModelError::NotOwned)
        }
        fn free_model(&mut self, _id: &mod_api::Identifier) -> Result<(), mod_api::KeptModelError> {
            Err(mod_api::KeptModelError::Unknown)
        }
        fn local_player_arm_skin(&self) -> Option<(&str, bool)> {
            None
        }
    }

    impl mod_api::Backend for TestClientHost {}
    mod_api::impl_backend_areas!(TestClientHost, except(keys));
    impl mod_api::prelude::KeysBackend for TestClientHost {
        fn fluid_key_id(&self, key: mod_api::FluidKey) -> String {
            mod_api::__private::fluid_id(key)
                .unwrap_or_default()
                .to_string()
        }
    }

    #[test]
    fn energy_and_resource_bar_fills_follow_java_math_and_guards() {
        // Barra 8x54 em (10, 20): interno (11, 21, 6, 52).
        let energy = |direction, amount, capacity| {
            energy_bar_fill_rect(10.0, 20.0, 8, 54, direction, amount, capacity)
        };
        assert_eq!(
            energy(GuiDirection::Up, 500, 1000),
            Some([11.0, 21.0 + 52.0 - 26.0, 6.0, 26.0])
        );
        assert_eq!(
            energy(GuiDirection::Down, 500, 1000),
            Some([11.0, 21.0, 6.0, 26.0])
        );
        assert_eq!(
            energy(GuiDirection::Right, 500, 1000),
            Some([11.0, 21.0, 3.0, 52.0])
        );
        assert_eq!(
            energy(GuiDirection::Left, 500, 1000),
            Some([11.0 + 6.0 - 3.0, 21.0, 3.0, 52.0])
        );
        // O Java limita o preenchimento a `capacity` (nao ao vao): com
        // capacidade 3 e 1 armazenado, 1*52/3 = 17 -> min(3, 17) = 3; com
        // capacidade 20 e 40 armazenados, 40*52/20 = 104 -> min(20, 104)=20.
        assert_eq!(
            energy(GuiDirection::Up, 1, 3),
            Some([11.0, 21.0 + 52.0 - 3.0, 6.0, 3.0])
        );
        assert_eq!(
            energy(GuiDirection::Up, 40, 20),
            Some([11.0, 21.0 + 52.0 - 20.0, 6.0, 20.0])
        );
        // Aritmetica inteira truncando (333/1000 de 52 = 17).
        assert_eq!(
            energy(GuiDirection::Up, 333, 1000),
            Some([11.0, 21.0 + 52.0 - 17.0, 6.0, 17.0])
        );
        // Guardas: capacidade <= 0, valor <= 0, vao interno zero.
        assert_eq!(energy(GuiDirection::Up, 5, 0), None);
        assert_eq!(energy(GuiDirection::Up, 5, -1), None);
        assert_eq!(energy(GuiDirection::Up, 0, 100), None);
        assert_eq!(energy(GuiDirection::Up, -5, 100), None);
        assert_eq!(
            energy_bar_fill_rect(0.0, 0.0, 2, 10, GuiDirection::Up, 1, 2),
            None
        );

        let resource = |direction, amount, capacity| {
            resource_bar_fill_rect(10.0, 20.0, 8, 54, direction, amount, capacity)
        };
        assert_eq!(
            resource(GuiDirection::Left, 50, 100),
            Some([11.0 + 6.0 - 3.0, 21.0, 3.0, 52.0])
        );
        assert_eq!(
            resource(GuiDirection::Right, 50, 100),
            Some([11.0, 21.0, 3.0, 52.0])
        );
        // Acima da capacidade limita ao vao interno (ao contrario da energia).
        assert_eq!(
            resource(GuiDirection::Up, 150, 100),
            Some([11.0, 21.0, 6.0, 52.0])
        );
        assert_eq!(
            resource(GuiDirection::Down, 1, 3),
            Some([11.0, 21.0, 6.0, 17.0])
        );
        assert_eq!(resource(GuiDirection::Up, 0, 100), None);
        assert_eq!(resource(GuiDirection::Up, 5, 0), None);
        assert_eq!(resource(GuiDirection::Up, -5, 100), None);
        assert_eq!(
            resource_bar_fill_rect(0.0, 0.0, 2, 10, GuiDirection::Up, 1, 2),
            None
        );

        assert_eq!(resource_bar_color(0xFF112233, 1, 0xFFAA0000), 0xFFAA0000);
        assert_eq!(resource_bar_color(0xFF112233, 0, 0xFFAA0000), 0xFF112233);
        assert_eq!(resource_bar_color(0xFF112233, -1, 0xFFAA0000), 0xFF112233);
    }

    #[test]
    fn energy_and_resource_tooltips_and_storage_state() {
        use crate::definitions::types::GuiElement;
        use crate::storage::MultiblockEnergyStorage;

        assert_eq!(format_grouped_integer(0), "0");
        assert_eq!(format_grouped_integer(999), "999");
        assert_eq!(format_grouped_integer(1000), "1,000");
        assert_eq!(format_grouped_integer(1234567), "1,234,567");

        let _world = mod_api::__private::PhaseOwner::scope(
            mod_api::__private::ModPhase::World,
        );
        let host = TestClientHost;
        assert_eq!(
            energy_tooltip_line(&host, 250, 1000),
            "Energy: 250 / 1000 FE"
        );

        let mut energy = MultiblockEnergyStorage::new("energy", 1000, 1000, 1000);
        assert!(energy.set(250));
        let mana = resource_storage("mana", "mana_0", 100);
        assert!(mana.set(0, "test:mana", 50));
        let storages = ClientStorageState {
            energy: Some(energy),
            resources: [("mana".to_string(), mana.clone())].into_iter().collect(),
        };

        let mut layout = layout_for(None);
        layout.elements = vec![
            GuiElement::energy_bar(
                10,
                20,
                8,
                54,
                "energy",
                GuiDirection::Up,
                0xFF00FF00u32 as i32,
            ),
            GuiElement::resource_bar(30, 20, 8, 54, "mana", "mana_0"),
            GuiElement::resource_bar(50, 20, 8, 54, "other", "mana_0"),
        ];

        assert_eq!(
            tooltip_lines_with_state(&host, &layout, [12.0, 22.0], &[], false, Some(&storages), None),
            Some(vec!["Energy: 250 / 1000 FE".to_string()])
        );
        // Storage construida sem hook de display_name: default vazio do Java,
        // so a linha de quantidade aparece.
        assert_eq!(
            tooltip_lines_with_state(&host, &layout, [32.0, 22.0], &[], false, Some(&storages), None),
            Some(vec!["50 / 100".to_string()])
        );
        // Kind de recurso sem storage no cliente: sem tooltip.
        assert_eq!(
            tooltip_lines_with_state(&host, &layout, [52.0, 22.0], &[], false, Some(&storages), None),
            None
        );
        // Sem estado do cliente: energia/recurso nao tem tooltip.
        assert_eq!(
            tooltip_lines_with_state(&host, &layout, [12.0, 22.0], &[], false, None, None),
            None
        );
        assert_eq!(
            tooltip_lines_with_state(&host, &layout, [32.0, 22.0], &[], false, None, None),
            None
        );

        // Resource tooltip: sem hook de display_name (default vazio do Java),
        // nem tanque vazio nem cheio mostram a linha do nome.
        let empty = resource_storage("mana", "mana_0", 100);
        assert_eq!(resource_tooltip_lines(&empty, 0), vec!["0 / 100".to_string()]);
        assert_eq!(
            resource_tooltip_lines(&mana, 0),
            vec!["50 / 100".to_string()]
        );

        // Tipos de recurso e energia reconstruidos do NBT do BE.
        use crate::definitions::types::{
            EnergyCapability, MultiblockDefinition, ResourceTankInfo,
        };
        let mut definition = MultiblockDefinition {
            id: "infinity_nexus_multiblock:storage_test".to_string(),
            schema_version: 1,
            mtype: crate::definitions::types::MultiblockType::Storage,
            priority: 0,
            tier: 0,
            pattern: crate::definitions::types::MultiblockPattern {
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
            inventory_rows: 0,
            item_slots: Vec::new(),
            energy: Some(EnergyCapability {
                id: "energy".to_string(),
                capacity: 1000,
                max_receive: 100,
                max_extract: 100,
            }),
            fluid_tanks: Vec::new(),
            gui: None,
            sounds: Default::default(),
            textures: Default::default(),
            model: Default::default(),
            shape: Default::default(),
            capability_ports: Default::default(),
            resource_configs: std::collections::BTreeMap::new(),
            resource_tanks: std::collections::BTreeMap::new(),
            recipe: None,
        };
        definition
            .resource_tanks
            .insert("mana".to_string(), vec![ResourceTankInfo::new("mana_0", 500)]);

        let mut nbt = mod_api::Compound::new();
        let mut energy_nbt = mod_api::Compound::new();
        energy_nbt.insert("energy".into(), mod_api::Tag::Int(250));
        nbt.insert(crate::persistence::KEY_ENERGY.into(), mod_api::Tag::Compound(energy_nbt));
        let mut mana_nbt = mod_api::Compound::new();
        let mut tank_nbt = mod_api::Compound::new();
        tank_nbt.insert("id".into(), mod_api::Tag::String("test:mana".into()));
        tank_nbt.insert("amount".into(), mod_api::Tag::Int(75));
        mana_nbt.insert("Tank0".into(), mod_api::Tag::Compound(tank_nbt));
        let mut resources_nbt = mod_api::Compound::new();
        resources_nbt.insert("mana".into(), mod_api::Tag::Compound(mana_nbt));
        nbt.insert(
            crate::persistence::KEY_RESOURCES.into(),
            mod_api::Tag::Compound(resources_nbt),
        );

        let state = menu::client_storage_state_from_nbt(Some(&nbt), Some(&definition));
        let energy = state.energy.as_ref().expect("energia do cliente");
        assert_eq!(energy.amount_as_int(), 250);
        assert_eq!(energy.capacity_as_int(), 1000);
        let mana = state.resource_storage("mana").expect("recurso mana");
        assert_eq!(mana.size(), 1);
        assert_eq!(mana.capacity(0), 500);
        assert_eq!(mana.amount(0), 75);
        // A storage do cliente e' criada pelo tipo registrado (`mana` nos
        // testes): o hook de display_name devolve o id cru.
        assert_eq!(mana.display_name(0).plain(), "test:mana");
        // O estado tambem alimenta o tooltip pela mesma storage do cliente.
        let storages = ClientStorageState {
            energy: Some(energy.clone()),
            resources: [("mana".to_string(), mana.clone())].into_iter().collect(),
        };
        assert_eq!(
            tooltip_lines_with_state(&host, &layout, [32.0, 22.0], &[], false, Some(&storages), None),
            Some(vec!["test:mana".to_string(), "75 / 500".to_string()])
        );

        // Sem NBT: storages zerados com os tanques da definicao.
        let empty_state = menu::client_storage_state_from_nbt(None, Some(&definition));
        assert_eq!(empty_state.energy.as_ref().map(|e| e.amount_as_int()), Some(0));
        assert_eq!(
            empty_state.resource_storage("mana").map(|s| s.amount(0)),
            Some(0)
        );
        // Sem definicao: nenhum storage.
        let none = menu::client_storage_state_from_nbt(None, None);
        assert!(none.energy.is_none());
        assert!(none.resources.is_empty());

        // Config de recursos valida tem prioridade sobre o fallback manual.
        definition.resource_configs.insert(
            "mana".to_string(),
            mod_api::serde_json::json!([{"id": "mana_0", "capacity": 900}]),
        );
        let configured = menu::client_storage_state_from_nbt(None, Some(&definition));
        assert_eq!(
            configured.resource_storage("mana").map(|s| s.capacity(0)),
            Some(900)
        );
        // Energia com capacidade negativa e' ignorada (sem panic).
        definition.energy = Some(EnergyCapability {
            id: "energy".to_string(),
            capacity: -1,
            max_receive: 0,
            max_extract: 0,
        });
        let invalid = menu::client_storage_state_from_nbt(None, Some(&definition));
        assert!(invalid.energy.is_none());
    }

    #[test]
    fn client_storages_cache_sets_reads_and_clears() {
        let storages = ClientStorageState {
            energy: Some(crate::storage::MultiblockEnergyStorage::new(
                "energy", 100, 10, 10,
            )),
            resources: std::collections::BTreeMap::new(),
        };
        menu::clear_client_storages();
        assert!(menu::client_storages().is_none());
        menu::set_client_storages(storages);
        let cached = menu::client_storages().expect("storages guardados");
        assert_eq!(
            cached.energy.as_ref().map(|energy| energy.capacity_as_int()),
            Some(100)
        );
        menu::clear_client_storages();
        assert!(menu::client_storages().is_none());
    }

    #[test]
    fn fluid_bar_tooltips_use_core_renderer_format_and_empty() {
        use crate::definitions::types::FluidTank;
        use crate::storage::MultiblockFluidHandler;
        use mod_api::testing::FakeHost;

        let _guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _world = mod_api::__private::PhaseOwner::scope(
            mod_api::__private::ModPhase::World,
        );
        let mut host = FakeHost::new();
        host.registries
            .resolve_fluids(["minecraft:water"])
            .expect("resolve fluid");

        let tank = FluidTank {
            id: "test_tank".to_string(),
            capacity: 1500,
            max_receive: 1500,
            max_extract: 1500,
            filter: None,
            port: None,
        };
        let handler = MultiblockFluidHandler::new(vec![tank], || {});
        let mut fluid = mod_api::Compound::new();
        let mut water = mod_api::Compound::new();
        water.insert("id".into(), mod_api::Tag::String("minecraft:water".into()));
        water.insert("amount".into(), mod_api::Tag::Int(250));
        fluid.insert(
            "stacks".into(),
            mod_api::Tag::List(vec![mod_api::Tag::Compound(water)]),
        );
        handler.deserialize(&host, &fluid);
        let fluid_state = menu::ClientFluidState {
            handler: handler.clone(),
            slot_tanks: Vec::new(),
        };
        let client = TestClientHost;

        // Vazio: "Empty" + "0 / capacidade mb" em cinza, agrupado com virgula.
        assert_eq!(
            fluid_tooltip_lines(&client, 1500, None),
            vec![
                "Empty".to_string(),
                format!("{}0 / 1,500 mb", COLOR_GRAY),
            ]
        );
        // Com fluido: nome + "quantidade / capacidade mb" em cinza.
        let stacks = handler.copy_to_list();
        let stack = stacks[0].as_ref().expect("agua 250");
        assert_eq!(
            fluid_tooltip_lines(&client, 1500, Some(stack)),
            vec![
                "Water".to_string(),
                format!("{}250 / 1,500 mb", COLOR_GRAY),
            ]
        );

        let mut layout = layout_for(None);
        layout.elements = vec![GuiElement::fluid_bar(
            10,
            20,
            8,
            54,
            "test_tank",
        )];
        assert_eq!(
            tooltip_lines_with_state(
                &client,
                &layout,
                [12.0, 22.0],
                &[],
                false,
                None,
                Some(&fluid_state),
            ),
            Some(vec![
                "Water".to_string(),
                format!("{}250 / 1,500 mb", COLOR_GRAY),
            ])
        );
        // Capability desconhecida ou sem estado de fluidos: sem tooltip.
        layout.elements = vec![GuiElement::fluid_bar(
            10,
            20,
            8,
            54,
            "missing",
        )];
        assert_eq!(
            tooltip_lines_with_state(
                &host,
                &layout,
                [12.0, 22.0],
                &[],
                false,
                None,
                Some(&fluid_state),
            ),
            None
        );
        assert_eq!(
            tooltip_lines_with_state(&client, &layout, [12.0, 22.0], &[], false, None, None),
            None
        );
    }

    #[test]
    fn draw_bars_uses_client_storage_state_for_energy_resource_and_fluid() {
        use crate::definitions::types::GuiElement;
        use crate::storage::MultiblockEnergyStorage;
        use mod_api::testing::FakeHost;

        struct RecordingDraw {
            fills: Vec<([f32; 4], u32)>,
            fluids: Vec<(String, [f32; 2], f32)>,
            translates: Vec<[f32; 2]>,
            clips: Vec<[f32; 4]>,
        }
        impl DrawContext for RecordingDraw {
            fn fill(&mut self, rect: [f32; 4], argb: u32) {
                self.fills.push((rect, argb));
            }
            fn push_translation(&mut self) -> bool {
                true
            }
            fn translate(&mut self, by: [f32; 2]) -> bool {
                self.translates.push(by);
                true
            }
            fn pop_translation(&mut self) -> bool {
                true
            }
            fn push_clip(
                &mut self,
                rect: [f32; 4],
            ) -> Result<(), mod_api::GuiClipRefusal> {
                self.clips.push(rect);
                Ok(())
            }
            fn pop_clip(&mut self) -> Result<(), mod_api::GuiClipRefusal> {
                Ok(())
            }
            fn fluid(&mut self, fluid: &str, at: [f32; 2], size: f32) {
                self.fluids.push((fluid.to_string(), at, size));
            }
        }

        let _guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _world = mod_api::__private::PhaseOwner::scope(
            mod_api::__private::ModPhase::World,
        );
        let mut host = FakeHost::new();
        host.registries
            .resolve_fluids(["minecraft:water"])
            .expect("resolve fluid");

        let mut energy = MultiblockEnergyStorage::new("energy", 1000, 1000, 1000);
        assert!(energy.set(500));
        let mana = resource_storage("mana", "mana_0", 200);
        assert!(mana.set(0, "test:mana", 100));
        let storages = ClientStorageState {
            energy: Some(energy),
            resources: [("mana".to_string(), mana)].into_iter().collect(),
        };

        let handler = crate::storage::MultiblockFluidHandler::new(
            vec![crate::definitions::types::FluidTank {
                id: "test_tank".to_string(),
                capacity: 1500,
                max_receive: 1500,
                max_extract: 1500,
                filter: None,
                port: None,
            }],
            || {},
        );
        let mut fluid = mod_api::Compound::new();
        let mut water = mod_api::Compound::new();
        water.insert("id".into(), mod_api::Tag::String("minecraft:water".into()));
        water.insert("amount".into(), mod_api::Tag::Int(250));
        fluid.insert(
            "stacks".into(),
            mod_api::Tag::List(vec![mod_api::Tag::Compound(water)]),
        );
        handler.deserialize(&host, &fluid);
        let fluid_state = menu::ClientFluidState {
            handler,
            slot_tanks: Vec::new(),
        };

        let mut layout = layout_for(None);
        layout.elements = vec![
            GuiElement::energy_bar(
                10,
                20,
                8,
                54,
                "energy",
                GuiDirection::Up,
                0xFF112233u32 as i32,
            ),
            GuiElement::resource_bar(30, 20, 8, 54, "mana", "mana_0"),
            GuiElement::fluid_bar(50, 20, 8, 54, "test_tank"),
        ];
        let client = TestClientHost;
        let mut draw = RecordingDraw {
            fills: Vec::new(),
            fluids: Vec::new(),
            translates: Vec::new(),
            clips: Vec::new(),
        };
        draw_bars(
            &client,
            &mut draw,
            [0.0, 0.0],
            &layout,
            SyncedData::new(&[]),
            Some(&storages),
            Some(&fluid_state),
        );
        // Barras de energia/recurso: frame + preenchimento nas cores do Java.
        assert!(draw
            .fills
            .contains(&([11.0, 47.0, 6.0, 26.0], 0xFF112233)));
        assert!(draw
            .fills
            .contains(&([31.0, 47.0, 6.0, 26.0], 0xFFFF_FFFF)));
        // Barra de fluido: renderer do core posicionado em (51, 21) e tiles
        // de agua dentro do vao interno 6x52.
        assert_eq!(draw.translates, vec![[51.0, 21.0]]);
        assert!(!draw.fluids.is_empty());
        assert!(draw
            .fluids
            .iter()
            .all(|(id, _, size)| id == "minecraft:water" && *size == 16.0));
        assert!(!draw.clips.is_empty());
        let fluid_calls = draw.fluids.len();

        // Sem estados do cliente: so os frames, nenhum preenchimento nem tile.
        let mut draw = RecordingDraw {
            fills: Vec::new(),
            fluids: Vec::new(),
            translates: Vec::new(),
            clips: Vec::new(),
        };
        draw_bars(
            &client,
            &mut draw,
            [0.0, 0.0],
            &layout,
            SyncedData::new(&[]),
            None,
            None,
        );
        assert!(draw.fluids.is_empty());
        assert!(draw.translates.is_empty());
        assert!(draw.fills.iter().all(|(_, color)| {
            *color == FRAME_BACKGROUND || *color == FRAME_BORDER
        }));
        assert_eq!(fluid_calls > 0, true);
    }

    // -----------------------------------------------------------------------
    // Lista de recursos, previews de entidade e tooltips (9.29)
    // -----------------------------------------------------------------------

    static VIEW_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn resource_config(id: &str, capacity: i64) -> crate::storage::ResourceTankConfig {
        crate::storage::ResourceTankConfig {
            id: id.to_string(),
            capacity,
            max_receive: capacity,
            max_extract: capacity,
            filter: Vec::new(),
            port: None,
        }
    }

    #[test]
    fn collect_resource_entries_filters_and_merges_preserving_order() {
        let storage = MultiblockResourceStorage::new(
            "mana",
            vec![
                resource_config("t0", 1000),
                resource_config("t1", 1000),
                resource_config("t2", 1000),
                resource_config("t3", 1000),
            ],
            || {},
        );
        assert!(storage.set(0, "test:mana", 40));
        assert!(storage.set(1, "test:gem", 25));
        assert!(storage.set(2, "test:mana", 60));
        let entries = collect_resource_entries("mana", Some(&storage));
        assert_eq!(
            entries,
            vec![
                StoredResource::new("mana", "list", "test:mana", 100).unwrap(),
                StoredResource::new("mana", "list", "test:gem", 25).unwrap(),
            ]
        );
        // Capability divergente do kind do storage: snapshot inteiro filtrado.
        assert!(collect_resource_entries("energy", Some(&storage)).is_empty());
        assert!(collect_resource_entries("mana", None).is_empty());

        // Tanque vazio (id vazio/amount 0) nao gera entrada.
        let empty = MultiblockResourceStorage::new("mana", vec![resource_config("t0", 10)], || {});
        assert!(collect_resource_entries("mana", Some(&empty)).is_empty());
    }

    #[test]
    fn refresh_entity_previews_matches_java_cache_and_filters_types() {
        let _guard = VIEW_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset_entity_view_caches();
        let exists = |id: &str| {
            matches!(
                id,
                "minecraft:zombie" | "minecraft:creeper" | "minecraft:skeleton"
            )
        };
        let counts = vec![
            AreaEntityCount {
                type_id: "minecraft:zombie".to_string(),
                count: 3,
            },
            AreaEntityCount {
                type_id: "minecraft:unknown".to_string(),
                count: 9,
            },
            AreaEntityCount {
                type_id: "minecraft:skeleton".to_string(),
                count: 1,
            },
        ];
        let recipe_types = vec![
            "minecraft:zombie".to_string(),
            "minecraft:creeper".to_string(),
            "minecraft:unknown2".to_string(),
        ];
        let previews = refresh_entity_previews_cached(
            counts.clone(),
            recipe_types.clone(),
            exists,
        );
        assert_eq!(
            previews,
            vec![
                EntityPreview {
                    type_id: "minecraft:zombie".to_string(),
                    count: 3
                },
                EntityPreview {
                    type_id: "minecraft:skeleton".to_string(),
                    count: 1
                },
                EntityPreview {
                    type_id: "minecraft:creeper".to_string(),
                    count: 0
                },
            ]
        );
        // Cache aquecido: mesmas fontes nao limpam paginas nem recalculam.
        assert_eq!(
            refresh_entity_previews_cached(counts.clone(), recipe_types, exists),
            previews
        );

        // Pagina de entidade guardada por indice; refresh com mudanca limpa.
        reset_entity_view_caches();
        assert_eq!(entity_page_for(0, 36, 36, 5), 0);
        {
            let mut guard = ENTITY_PAGES.lock().unwrap_or_else(|p| p.into_inner());
            guard.as_mut().unwrap().insert(0, 1);
        }
        assert_eq!(entity_page_for(0, 36, 36, 5), 1);
        let _ = refresh_entity_previews_cached(Vec::new(), Vec::new(), exists);
        // Cache inicial vazio == listas vazias: retorno antecipado, pagina fica.
        assert_eq!(entity_page_for(0, 36, 36, 5), 1);
        let changed = refresh_entity_previews_cached(
            vec![AreaEntityCount {
                type_id: "minecraft:zombie".to_string(),
                count: 1,
            }],
            Vec::new(),
            exists,
        );
        assert_eq!(changed.len(), 1);
        assert_eq!(entity_page_for(0, 36, 36, 5), 0);
        reset_entity_view_caches();
    }

    #[test]
    fn page_cache_wraps_and_removes_single_page_entries() {
        let _guard = VIEW_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset_entity_view_caches();
        assert_eq!(entity_page_for(2, 36, 36, 4), 0);
        assert_eq!(resource_page_for(1, 18, 36, 2), 0);
        assert!(ENTITY_PAGES.lock().unwrap().as_ref().unwrap().is_empty());
        assert!(RESOURCE_PAGES.lock().unwrap().as_ref().unwrap().is_empty());

        assert_eq!(resource_page_for(1, 18, 36, 3), 0);
        {
            let mut guard = RESOURCE_PAGES.lock().unwrap();
            let map = guard.as_mut().unwrap();
            assert_eq!(map.get(&1), Some(&0));
            map.insert(1, 7);
        }
        // floorMod(7, 2) = 1 e grava 1.
        assert_eq!(resource_page_for(1, 18, 36, 3), 1);
        assert_eq!(
            RESOURCE_PAGES.lock().unwrap().as_ref().unwrap().get(&1),
            Some(&1)
        );
        // Contagem volta a caber em 1 pagina: remove a entrada.
        assert_eq!(resource_page_for(1, 18, 36, 2), 0);
        assert!(!RESOURCE_PAGES
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .contains_key(&1));
        reset_entity_view_caches();
    }

    #[test]
    fn resource_list_tooltip_paginates_uses_jei_amount_and_returns_early() {
        let _guard = VIEW_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset_entity_view_caches();
        let _world = mod_api::__private::PhaseOwner::scope(
            mod_api::__private::ModPhase::World,
        );
        let host = TestClientHost;
        let storage = MultiblockResourceStorage::new(
            "mana",
            (0..5)
                .map(|index| resource_config(&format!("t{index}"), 100))
                .collect(),
            || {},
        );
        for index in 0..5 {
            let id = format!("test:r{index}");
            assert!(storage.set(index, &id, 10 + index as i64));
        }
        let storages = ClientStorageState {
            energy: None,
            resources: [("mana".to_string(), storage)].into_iter().collect(),
        };
        let mut layout = layout_for(None);
        layout.elements = vec![
            GuiElement::resource_list(10, 20, 36, 36, "mana"),
            GuiElement::info_button(10, 20, 36, 36, "I"),
        ];
        // Pagina 0: celula (10,20) -> entrada 0.
        assert_eq!(
            tooltip_lines_with_state(
                &host,
                &layout,
                [11.0, 21.0],
                &[],
                false,
                Some(&storages),
                None
            ),
            Some(vec!["test:r0".to_string(), "Amount: 10".to_string()])
        );
        // Pagina 1 forcada: mesma celula -> entrada 4.
        {
            let mut guard = RESOURCE_PAGES.lock().unwrap();
            guard.as_mut().unwrap().insert(0, 1);
        }
        assert_eq!(
            tooltip_lines_with_state(
                &host,
                &layout,
                [11.0, 21.0],
                &[],
                false,
                Some(&storages),
                None
            ),
            Some(vec!["test:r4".to_string(), "Amount: 14".to_string()])
        );
        // Sem storage: lista vazia, o loop segue para o InfoButton posterior.
        let lines = tooltip_lines_with_state(
            &host,
            &layout,
            [11.0, 21.0],
            &[],
            false,
            None,
            None,
        )
        .expect("info button tooltip");
        assert_eq!(lines[0], "Machine status");
        assert_eq!(
            lang_fallback(JEI_AMOUNT_KEY),
            JEI_AMOUNT_FALLBACK
        );
        reset_entity_view_caches();
    }

    #[test]
    fn entity_tooltip_uses_previews_counts_pages_and_returns_early() {
        let _guard = VIEW_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset_entity_view_caches();
        let _world = mod_api::__private::PhaseOwner::scope(
            mod_api::__private::ModPhase::World,
        );
        let host = TestClientHost;
        assert_eq!(
            entity_translation_key("minecraft:zombie"),
            "entity.minecraft.zombie"
        );
        assert_eq!(entity_translation_key("golem"), "entity.golem");
        let previews = vec![
            EntityPreview {
                type_id: "minecraft:zombie".to_string(),
                count: 3,
            },
            EntityPreview {
                type_id: "minecraft:creeper".to_string(),
                count: 0,
            },
            EntityPreview {
                type_id: "minecraft:skeleton".to_string(),
                count: 2,
            },
            EntityPreview {
                type_id: "minecraft:spider".to_string(),
                count: 1,
            },
            EntityPreview {
                type_id: "minecraft:enderman".to_string(),
                count: 4,
            },
        ];
        let mut layout = layout_for(None);
        layout.elements = vec![
            GuiElement::entity(10, 20, 36, 36),
            GuiElement::info_button(10, 20, 36, 36, "I"),
        ];
        assert_eq!(
            tooltip_lines_with_state_and_entities(
                &host,
                &layout,
                [11.0, 21.0],
                &[],
                false,
                None,
                None,
                Some(&previews)
            ),
            Some(vec!["minecraft:zombie x3".to_string()])
        );
        // Celula 2 (mesma pagina 2x2): (10, 38) -> skeleton.
        assert_eq!(
            tooltip_lines_with_state_and_entities(
                &host,
                &layout,
                [11.0, 39.0],
                &[],
                false,
                None,
                None,
                Some(&previews)
            ),
            Some(vec!["minecraft:skeleton x2".to_string()])
        );
        // Pagina 1: celula (10,20) -> preview 4 (enderman).
        {
            let mut guard = ENTITY_PAGES.lock().unwrap();
            guard.as_mut().unwrap().insert(0, 1);
        }
        assert_eq!(
            tooltip_lines_with_state_and_entities(
                &host,
                &layout,
                [11.0, 21.0],
                &[],
                false,
                None,
                None,
                Some(&previews)
            ),
            Some(vec!["minecraft:enderman x4".to_string()])
        );
        // Sem previews: cai para o InfoButton posterior.
        let lines = tooltip_lines_with_state_and_entities(
            &host,
            &layout,
            [11.0, 21.0],
            &[],
            false,
            None,
            None,
            Some(&[]),
        )
        .expect("info button tooltip");
        assert_eq!(lines[0], "Machine status");
        reset_entity_view_caches();
    }

    #[derive(Default)]
    struct ViewRecordingDraw {
        fills: Vec<([f32; 4], u32)>,
        texts: Vec<(String, [f32; 2], u32, bool)>,
        entities: Vec<(String, GuiEntityView)>,
    }

    impl DrawContext for ViewRecordingDraw {
        fn fill(&mut self, rect: [f32; 4], argb: u32) {
            self.fills.push((rect, argb));
        }
        fn text(&mut self, text: &str, at: [f32; 2], argb: u32, shadow: bool) {
            self.texts.push((text.to_string(), at, argb, shadow));
        }
        fn text_width(&self, text: &str) -> f32 {
            6.0 * text.chars().count() as f32
        }
        fn entity(
            &mut self,
            entity: &GuiEntity,
            view: GuiEntityView,
        ) -> Result<(), mod_api::GuiEntityError> {
            if let GuiEntity::Kind { kind, .. } = entity {
                self.entities.push((kind.clone(), view));
            }
            Ok(())
        }
    }

    #[test]
    fn draw_resource_lists_draws_cells_text_indicator_and_pages() {
        let _guard = VIEW_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset_entity_view_caches();
        let storage = MultiblockResourceStorage::new(
            "mana",
            (0..5)
                .map(|index| resource_config(&format!("t{index}"), 10_000))
                .collect(),
            || {},
        );
        let amounts = [10_i64, 20, 30, 40, 1500];
        for (index, amount) in amounts.iter().enumerate() {
            let id = format!("test:r{index}");
            assert!(storage.set(index, &id, *amount));
        }
        let storages = ClientStorageState {
            energy: None,
            resources: [("mana".to_string(), storage)].into_iter().collect(),
        };
        let mut layout = layout_for(None);
        layout.elements = vec![GuiElement::resource_list(10, 20, 36, 36, "mana")];

        // Pagina 0: 4 celulas 18x18; icone branco 16x16 em (cell+1),
        // quantidade formatada e alinhada a direita.
        let mut draw = ViewRecordingDraw::default();
        draw_resource_lists(&mut draw, [0.0, 0.0], &layout, Some(&storages));
        let border = [
            ([10.0, 20.0, 36.0, 1.0], FRAME_BORDER),
            ([10.0, 55.0, 36.0, 1.0], FRAME_BORDER),
            ([10.0, 20.0, 1.0, 36.0], FRAME_BORDER),
            ([45.0, 20.0, 1.0, 36.0], FRAME_BORDER),
        ];
        let mut expected: Vec<([f32; 4], u32)> = vec![([10.0, 20.0, 36.0, 36.0], FRAME_BACKGROUND)];
        expected.extend(border);
        // Celula 0 (10,20): icone + fundo do texto + 3 celulas seguintes.
        expected.push(([11.0, 21.0, 16.0, 16.0], RESOURCE_LIST_ICON_COLOR));
        expected.push(([14.0, 28.0, 13.0, 9.0], RESOURCE_LIST_TEXT_BACKGROUND));
        expected.push(([29.0, 21.0, 16.0, 16.0], RESOURCE_LIST_ICON_COLOR));
        expected.push(([32.0, 28.0, 13.0, 9.0], RESOURCE_LIST_TEXT_BACKGROUND));
        expected.push(([11.0, 39.0, 16.0, 16.0], RESOURCE_LIST_ICON_COLOR));
        expected.push(([14.0, 46.0, 13.0, 9.0], RESOURCE_LIST_TEXT_BACKGROUND));
        expected.push(([29.0, 39.0, 16.0, 16.0], RESOURCE_LIST_ICON_COLOR));
        expected.push(([32.0, 46.0, 13.0, 9.0], RESOURCE_LIST_TEXT_BACKGROUND));
        // Indicador "1/2" (18px) no canto inferior direito.
        expected.push(([25.0, 46.0, 20.0, 9.0], 0x99000000));
        expected.extend(border);
        assert_eq!(draw.fills, expected);
        assert_eq!(
            draw.texts,
            vec![
                ("10".to_string(), [15.0, 29.0], 0xFFFFFFFF, true),
                ("20".to_string(), [33.0, 29.0], 0xFFFFFFFF, true),
                ("30".to_string(), [15.0, 47.0], 0xFFFFFFFF, true),
                ("40".to_string(), [33.0, 47.0], 0xFFFFFFFF, true),
                ("1/2".to_string(), [26.0, 47.0], 0xFFFFFFFF, true),
            ]
        );

        // Pagina 1 forcada: 1 entrada na celula 18x18 do canto (pageSize 1,
        // mas o layout continua o de varias entradas), "1.5k" (24px; o fundo
        // escuro acompanha a largura do texto) e indicador "2/2".
        {
            let mut guard = RESOURCE_PAGES.lock().unwrap();
            guard.as_mut().unwrap().insert(0, 1);
        }
        let mut draw = ViewRecordingDraw::default();
        draw_resource_lists(&mut draw, [0.0, 0.0], &layout, Some(&storages));
        assert!(draw
            .fills
            .contains(&([11.0, 21.0, 16.0, 16.0], RESOURCE_LIST_ICON_COLOR)));
        assert!(draw.fills.contains(&([2.0, 28.0, 25.0, 9.0], 0x99000000)));
        assert!(draw.fills.contains(&([25.0, 46.0, 20.0, 9.0], 0x99000000)));
        assert_eq!(
            draw.texts,
            vec![
                ("1.5k".to_string(), [3.0, 29.0], 0xFFFFFFFF, true),
                ("2/2".to_string(), [26.0, 47.0], 0xFFFFFFFF, true),
            ]
        );

        // Sem storage e com origem deslocada: so frame/borda (sem celulas
        // nem indicador; a pagina guardada sai porque pageCount <= 1).
        let mut draw = ViewRecordingDraw::default();
        draw_resource_lists(&mut draw, [5.0, 7.0], &layout, None);
        assert_eq!(
            draw.fills,
            vec![
                ([15.0, 27.0, 36.0, 36.0], FRAME_BACKGROUND),
                ([15.0, 27.0, 36.0, 1.0], FRAME_BORDER),
                ([15.0, 62.0, 36.0, 1.0], FRAME_BORDER),
                ([15.0, 27.0, 1.0, 36.0], FRAME_BORDER),
                ([50.0, 27.0, 1.0, 36.0], FRAME_BORDER),
                ([15.0, 27.0, 36.0, 1.0], FRAME_BORDER),
                ([15.0, 62.0, 36.0, 1.0], FRAME_BORDER),
                ([15.0, 27.0, 1.0, 36.0], FRAME_BORDER),
                ([50.0, 27.0, 1.0, 36.0], FRAME_BORDER),
            ]
        );
        assert!(draw.texts.is_empty());
        assert!(!RESOURCE_PAGES
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .contains_key(&0));
        reset_entity_view_caches();
    }

    #[test]
    fn draw_entity_elements_renders_cells_scale_look_and_pages() {
        let _guard = VIEW_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset_entity_view_caches();
        let previews = vec![
            EntityPreview {
                type_id: "minecraft:zombie".to_string(),
                count: 3,
            },
            EntityPreview {
                type_id: "minecraft:skeleton".to_string(),
                count: 1,
            },
            EntityPreview {
                type_id: "minecraft:unknown".to_string(),
                count: 0,
            },
            EntityPreview {
                type_id: "minecraft:spider".to_string(),
                count: 2,
            },
            EntityPreview {
                type_id: "minecraft:enderman".to_string(),
                count: 0,
            },
        ];
        let dimensions = |type_id: &str| match type_id {
            "minecraft:zombie" => Some(EntityTypeDimensions::new(0.6, 1.8, 1.74)),
            "minecraft:skeleton" => Some(EntityTypeDimensions::new(0.6, 1.99, 1.74)),
            "minecraft:spider" => Some(EntityTypeDimensions::new(1.4, 0.9, 0.65)),
            "minecraft:enderman" => Some(EntityTypeDimensions::new(0.6, 2.9, 2.55)),
            // Sem dimensoes no host: fallback 1.0/1.0.
            _ => None,
        };
        let mut layout = layout_for(None);
        layout.elements = vec![GuiElement::entity(10, 20, 36, 36)];

        let mut draw = ViewRecordingDraw::default();
        draw_entity_elements(&mut draw, [0.0, 0.0], &layout, &previews, &dimensions);
        assert_eq!(draw.entities.len(), 4);
        let expected_cells = [
            (10.0_f32, 20.0_f32, 28.0, 38.0),
            (28.0, 20.0, 46.0, 38.0),
            (10.0, 38.0, 28.0, 56.0),
            (28.0, 38.0, 46.0, 56.0),
        ];
        let expected = [
            ("minecraft:zombie", 7.0_f32),
            ("minecraft:skeleton", 6.0),
            ("minecraft:unknown", 12.0),
            ("minecraft:spider", 9.0),
        ];
        for ((kind, size), (x0, y0, x1, y1)) in expected.iter().zip(expected_cells) {
            let found = draw
                .entities
                .iter()
                .find(|(id, _)| id == kind)
                .unwrap_or_else(|| panic!("entidade {kind} nao desenhada"));
            let view = found.1;
            assert_eq!(view.rect, [x0, y0, x1, y1]);
            assert_eq!(view.size, *size);
            assert_eq!(view.offset_y, gui_render::ENTITY_OFFSET_Y);
            let centre = [(x0 + x1) / 2.0, (y0 + y1) / 2.0];
            let expected_point = gui_render::look_point_for_angles(
                centre,
                gui_render::ENTITY_VIEW_X_ANGLE,
                gui_render::ENTITY_VIEW_Y_ANGLE,
            );
            match view.look {
                GuiEntityLook::At(point) => {
                    assert!((point[0] - expected_point[0]).abs() < 1e-3);
                    assert!((point[1] - expected_point[1]).abs() < 1e-3);
                }
                other => panic!("look inesperado: {other:?}"),
            }
        }
        // Indicador "1/2" em (10,20,36,36): texto em (26,47), fundo
        // [25,46,20,9]; borda desenhada de novo apos o indicador.
        assert!(draw.texts.iter().any(|(text, at, color, shadow)| {
            text == "1/2" && *at == [26.0, 47.0] && *color == 0xFFFFFFFF && *shadow
        }));
        assert!(draw.fills.contains(&([25.0, 46.0, 20.0, 9.0], 0x99000000)));
        assert_eq!(
            draw.fills.last().copied(),
            Some(([45.0, 20.0, 1.0, 36.0], FRAME_BORDER))
        );
        assert_eq!(
            draw.fills.first().copied(),
            Some(([10.0, 20.0, 36.0, 36.0], FRAME_BACKGROUND))
        );

        // Pagina 1 forcada: 1 preview na celula 18x18 do canto (pageSize 1,
        // total 5), enderman em (10,20,18,18), escala 18*0.72/2.9 = 4.46 -> 4.
        {
            let mut guard = ENTITY_PAGES.lock().unwrap();
            guard.as_mut().unwrap().insert(0, 1);
        }
        let mut draw = ViewRecordingDraw::default();
        draw_entity_elements(&mut draw, [0.0, 0.0], &layout, &previews, &dimensions);
        assert_eq!(draw.entities.len(), 1);
        assert_eq!(draw.entities[0].0, "minecraft:enderman");
        assert_eq!(draw.entities[0].1.rect, [10.0, 20.0, 28.0, 38.0]);
        assert_eq!(draw.entities[0].1.size, 4.0);
        assert!(draw
            .texts
            .iter()
            .any(|(text, at, _, _)| { text == "2/2" && *at == [26.0, 47.0] }));

        // Sem previews: frame + borda, sem indicador nem entidade.
        let mut draw = ViewRecordingDraw::default();
        draw_entity_elements(&mut draw, [5.0, 7.0], &layout, &[], &dimensions);
        assert!(draw.entities.is_empty());
        assert!(draw.texts.is_empty());
        assert_eq!(draw.fills.len(), 9);
        assert_eq!(
            draw.fills.first().copied(),
            Some(([15.0, 27.0, 36.0, 36.0], FRAME_BACKGROUND))
        );
        assert_eq!(
            draw.fills.last().copied(),
            Some(([50.0, 27.0, 1.0, 36.0], FRAME_BORDER))
        );
        reset_entity_view_caches();
    }

    #[test]
    fn scroll_entity_elements_wraps_pages_and_stops_on_single_page() {
        let _guard = VIEW_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset_entity_view_caches();
        let mut layout = layout_for(None);
        layout.elements = vec![
            GuiElement::resource_list(10, 20, 36, 36, "mana"),
            GuiElement::entity(60, 20, 36, 36),
            GuiElement::entity(10, 60, 36, 36),
        ];
        let origin = [5.0, 7.0];

        // scrollY == 0 e mouse fora/sobre outro tipo nao reagem.
        assert_eq!(
            scroll_entity_elements(origin, [66.0, 28.0], &layout, 5, 0.0),
            ScrollOutcome::NoElement
        );
        assert_eq!(
            scroll_entity_elements(origin, [0.0, 0.0], &layout, 5, -1.0),
            ScrollOutcome::NoElement
        );
        assert_eq!(
            scroll_entity_elements(origin, [11.0, 21.0], &layout, 5, -1.0),
            ScrollOutcome::NoElement
        );

        // isMouseOver com mouse truncado para int: 65/27 entra, 101 e 63 saem.
        let entity_x = 65.0_f32;
        let entity_y = 27.0_f32;
        assert_eq!(
            scroll_entity_elements(origin, [entity_x - 0.1, entity_y], &layout, 5, -1.0),
            ScrollOutcome::NoElement
        );
        assert_eq!(
            scroll_entity_elements(origin, [entity_x, entity_y - 0.1], &layout, 5, -1.0),
            ScrollOutcome::NoElement
        );
        assert_eq!(
            scroll_entity_elements(origin, [entity_x + 36.0, entity_y], &layout, 5, -1.0),
            ScrollOutcome::NoElement
        );
        assert_eq!(
            scroll_entity_elements(origin, [entity_x, entity_y + 36.0], &layout, 5, -1.0),
            ScrollOutcome::NoElement
        );

        // 36x36 = 2x2 celulas de 18 -> 5 previews = 2 paginas (indice 1).
        assert_eq!(
            scroll_entity_elements(origin, [entity_x + 35.9, entity_y + 35.9], &layout, 5, -1.0),
            ScrollOutcome::Consumed
        );
        assert_eq!(
            ENTITY_PAGES.lock().unwrap().as_ref().unwrap().get(&1),
            Some(&1)
        );
        // Rolar de novo desce para a pagina 0; rolar para cima (scroll > 0)
        // volta para 1 por floorMod(0 - 1, 2).
        assert_eq!(
            scroll_entity_elements(origin, [entity_x, entity_y], &layout, 5, -0.5),
            ScrollOutcome::Consumed
        );
        assert_eq!(
            ENTITY_PAGES.lock().unwrap().as_ref().unwrap().get(&1),
            Some(&0)
        );
        assert_eq!(
            scroll_entity_elements(origin, [entity_x, entity_y], &layout, 5, 1.0),
            ScrollOutcome::Consumed
        );
        assert_eq!(
            ENTITY_PAGES.lock().unwrap().as_ref().unwrap().get(&1),
            Some(&1)
        );
        assert_eq!(
            scroll_entity_elements(origin, [entity_x, entity_y], &layout, 5, 0.25),
            ScrollOutcome::Consumed
        );
        assert_eq!(
            ENTITY_PAGES.lock().unwrap().as_ref().unwrap().get(&1),
            Some(&0)
        );

        // Segundo elemento ENTITY usa o proprio indice (2).
        assert_eq!(
            scroll_entity_elements([0.0, 0.0], [11.0, 61.0], &layout, 5, -1.0),
            ScrollOutcome::Consumed
        );
        assert_eq!(
            ENTITY_PAGES.lock().unwrap().as_ref().unwrap().get(&2),
            Some(&1)
        );

        // 4 previews cabem em 1 pagina: SinglePage sem tocar no mapa (o Java
        // retorna false antes de entityPage; a limpeza fica no desenho).
        assert_eq!(
            scroll_entity_elements(origin, [entity_x, entity_y], &layout, 4, -1.0),
            ScrollOutcome::SinglePage
        );
        assert!(ENTITY_PAGES
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .contains_key(&1));
        assert_eq!(entity_page_for(1, 36, 36, 4), 0);
        assert!(!ENTITY_PAGES
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .contains_key(&1));
        assert_eq!(
            scroll_entity_elements(origin, [entity_x, entity_y], &layout, 1, -1.0),
            ScrollOutcome::SinglePage
        );
        assert_eq!(
            scroll_entity_elements(origin, [entity_x, entity_y], &layout, 0, -1.0),
            ScrollOutcome::SinglePage
        );
        reset_entity_view_caches();
    }

    #[test]
    fn scroll_resource_lists_wraps_pages_and_stops_on_single_page() {
        let _guard = VIEW_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset_entity_view_caches();
        let storage = MultiblockResourceStorage::new(
            "mana",
            (0..5)
                .map(|index| resource_config(&format!("t{index}"), 10_000))
                .collect(),
            || {},
        );
        for index in 0..5 {
            assert!(storage.set(index, &format!("test:r{index}"), 10 + index as i64));
        }
        let storages = ClientStorageState {
            energy: None,
            resources: [("mana".to_string(), storage)].into_iter().collect(),
        };
        let mut layout = layout_for(None);
        layout.elements = vec![
            GuiElement::resource_list(10, 20, 36, 36, "mana"),
            GuiElement::entity(10, 100, 36, 36),
            GuiElement::resource_list(10, 60, 36, 36, "mana"),
        ];

        // scrollY == 0, fora, sobre ENTITY e sobre storage inexistente.
        assert_eq!(
            scroll_resource_list_elements([0.0, 0.0], [11.0, 21.0], &layout, Some(&storages), 0.0),
            ScrollOutcome::NoElement
        );
        assert_eq!(
            scroll_resource_list_elements([0.0, 0.0], [0.0, 0.0], &layout, Some(&storages), -1.0),
            ScrollOutcome::NoElement
        );
        assert_eq!(
            scroll_resource_list_elements([0.0, 0.0], [11.0, 101.0], &layout, Some(&storages), -1.0),
            ScrollOutcome::NoElement
        );
        assert_eq!(
            scroll_resource_list_elements([0.0, 0.0], [11.0, 21.0], &layout, None, -1.0),
            ScrollOutcome::SinglePage
        );
        assert_eq!(
            scroll_resource_list_elements([0.0, 0.0], [11.0, 21.0], &layout, Some(&storages), -1.0),
            ScrollOutcome::Consumed
        );
        assert_eq!(
            RESOURCE_PAGES.lock().unwrap().as_ref().unwrap().get(&0),
            Some(&1)
        );
        assert_eq!(
            scroll_resource_list_elements([0.0, 0.0], [11.0, 21.0], &layout, Some(&storages), -1.0),
            ScrollOutcome::Consumed
        );
        assert_eq!(
            RESOURCE_PAGES.lock().unwrap().as_ref().unwrap().get(&0),
            Some(&0)
        );
        assert_eq!(
            scroll_resource_list_elements([0.0, 0.0], [11.0, 21.0], &layout, Some(&storages), 1.0),
            ScrollOutcome::Consumed
        );
        assert_eq!(
            RESOURCE_PAGES.lock().unwrap().as_ref().unwrap().get(&0),
            Some(&1)
        );

        // Origem deslocada [10,20]: item em (10,20) fica em (20,40).
        assert_eq!(
            scroll_resource_list_elements([10.0, 20.0], [21.0, 41.0], &layout, Some(&storages), -1.0),
            ScrollOutcome::Consumed
        );
        assert_eq!(
            RESOURCE_PAGES.lock().unwrap().as_ref().unwrap().get(&0),
            Some(&0)
        );
        // Segundo RESOURCE_LIST (indice 2) usa a propria pagina.
        assert_eq!(
            scroll_resource_list_elements([0.0, 0.0], [45.9, 95.9], &layout, Some(&storages), -1.0),
            ScrollOutcome::Consumed
        );
        assert_eq!(
            RESOURCE_PAGES.lock().unwrap().as_ref().unwrap().get(&2),
            Some(&1)
        );

        // 4 entradas em 1 pagina: SinglePage e remove a entrada do indice 0.
        assert_eq!(
            scroll_resource_list_elements([0.0, 0.0], [11.0, 21.0], &layout, Some(&storages), -1.0),
            ScrollOutcome::Consumed
        );
        let storage4 = MultiblockResourceStorage::new(
            "mana",
            (0..5)
                .map(|index| resource_config(&format!("t{index}"), 10_000))
                .collect(),
            || {},
        );
        for index in 0..4 {
            assert!(storage4.set(index, &format!("test:r{index}"), 10));
        }
        let storages4 = ClientStorageState {
            energy: None,
            resources: [("mana".to_string(), storage4)].into_iter().collect(),
        };
        assert_eq!(
            scroll_resource_list_elements([0.0, 0.0], [11.0, 21.0], &layout, Some(&storages4), -1.0),
            ScrollOutcome::SinglePage
        );
        // O scroll com uma pagina nao remove a entrada (Java retorna false
        // antes de resourceListPage); o desenho e' quem limpa.
        assert!(RESOURCE_PAGES
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .contains_key(&0));
        assert_eq!(resource_page_for(0, 36, 36, 4), 0);
        assert!(!RESOURCE_PAGES
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .contains_key(&0));
        reset_entity_view_caches();
    }

    #[test]
    fn layout_changed_detects_elements_size_and_slots() {
        let base = layout_for(None);
        assert!(!layout_changed(&base, &base.clone()));
        let mut other = base.clone();
        other
            .elements
            .push(GuiElement::resource_list(10, 20, 36, 36, "mana"));
        assert!(layout_changed(&base, &other));
        let mut other = base.clone();
        other.width += 1;
        assert!(layout_changed(&base, &other));
        let mut other = base.clone();
        other.slots[0].x += 1;
        assert!(layout_changed(&base, &other));
        let mut other = base.clone();
        other.slots[0].role = ItemSlotRole::Output;
        if base.slots[0].role != ItemSlotRole::Output {
            assert!(layout_changed(&base, &other));
        }
        let mut other = base.clone();
        other.slots.pop();
        assert!(layout_changed(&base, &other));
    }

    struct ScreenTestType {
        id: &'static str,
        color: u32,
    }

    impl crate::addons::MultiblockResourceType for ScreenTestType {
        fn id(&self) -> &str {
            self.id
        }

        fn create_storage(
            &self,
            definition: &crate::definitions::types::MultiblockDefinition,
            config: Option<&mod_api::serde_json::Value>,
            on_changed: crate::callbacks::SharedCallback,
        ) -> MultiblockResourceStorage {
            let color = self.color;
            let hooks = crate::storage::ResourceStorageHooks::default()
                .with_resource_validator(|id| id.starts_with("test:"))
                .with_display_name(|id| mod_api::Text::literal(format!("Pretty({id})")))
                .with_color(move |_| color);
            crate::addons::build_generic_storage(
                self.id,
                config,
                definition.resource_tanks(self.id),
                on_changed,
                hooks,
            )
        }

        fn describe_tanks(
            &self,
            config: Option<&mod_api::serde_json::Value>,
        ) -> Vec<crate::definitions::types::ResourceTankInfo> {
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
            mod_api::Text::literal(format!("Pretty({id})"))
        }

        fn color(&self, _id: &str) -> u32 {
            self.color
        }
    }

    #[test]
    fn draw_resource_lists_uses_registered_renderer_and_type_color() {
        use std::sync::{Arc, Mutex};

        struct CaptureRenderer(Arc<Mutex<Vec<(i32, i32, i32, String, i64)>>>);

        impl crate::addons::ResourceListRenderer for CaptureRenderer {
            fn render_icon(
                &self,
                _draw: &mut dyn DrawContext,
                x: i32,
                y: i32,
                size: i32,
                resource_id: &str,
                amount: i64,
            ) {
                self.0.lock().unwrap().push((
                    x,
                    y,
                    size,
                    resource_id.to_string(),
                    amount,
                ));
            }
        }

        let _guard = VIEW_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset_entity_view_caches();

        // Renderer registrado: chamado com a geometria da celula e sem fill.
        let calls = Arc::new(Mutex::new(Vec::new()));
        crate::addons::MultiblockClientAddons::register_resource_list_renderer(
            "test_screen_renderer_kind",
            Arc::new(CaptureRenderer(Arc::clone(&calls))),
        );
        let storage = resource_storage("test_screen_renderer_kind", "t0", 100);
        assert!(storage.set(0, "test:r0", 42));
        let storages = ClientStorageState {
            energy: None,
            resources: [("test_screen_renderer_kind".to_string(), storage)]
                .into_iter()
                .collect(),
        };
        let mut layout = layout_for(None);
        layout.elements = vec![GuiElement::resource_list(
            10,
            20,
            36,
            36,
            "test_screen_renderer_kind",
        )];
        let mut draw = ViewRecordingDraw::default();
        draw_resource_lists(&mut draw, [0.0, 0.0], &layout, Some(&storages));
        assert_eq!(
            *calls.lock().unwrap(),
            vec![(11, 21, 16, "test:r0".to_string(), 42)]
        );
        assert!(!draw
            .fills
            .iter()
            .any(|(rect, color)| *rect == [11.0, 21.0, 16.0, 16.0]
                && *color == RESOURCE_LIST_ICON_COLOR));

        // Tipo registrado sem renderer: cor do tipo no icone.
        crate::addons::MultiblockAddons::register(Arc::new(ScreenTestType {
            id: "test_screen_color_kind",
            color: 0xFF22_4466,
        }));
        let storage = resource_storage("test_screen_color_kind", "t0", 100);
        assert!(storage.set(0, "test:r0", 42));
        let storages = ClientStorageState {
            energy: None,
            resources: [("test_screen_color_kind".to_string(), storage)]
                .into_iter()
                .collect(),
        };
        let mut layout = layout_for(None);
        layout.elements = vec![GuiElement::resource_list(
            10,
            20,
            36,
            36,
            "test_screen_color_kind",
        )];
        let mut draw = ViewRecordingDraw::default();
        draw_resource_lists(&mut draw, [0.0, 0.0], &layout, Some(&storages));
        assert!(draw
            .fills
            .contains(&([11.0, 21.0, 16.0, 16.0], 0xFF22_4466)));
        assert!(!draw
            .fills
            .contains(&([11.0, 21.0, 16.0, 16.0], RESOURCE_LIST_ICON_COLOR)));
        reset_entity_view_caches();
    }

    #[test]
    fn resource_list_tooltip_uses_registered_type_display_name() {
        use std::sync::Arc;

        crate::addons::MultiblockAddons::register(Arc::new(ScreenTestType {
            id: "test_screen_tip_kind",
            color: 0xFF22_4466,
        }));
        let _guard = VIEW_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset_entity_view_caches();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let host = TestClientHost;

        let storage = resource_storage("test_screen_tip_kind", "t0", 100);
        assert!(storage.set(0, "test:r0", 10));
        let storages = ClientStorageState {
            energy: None,
            resources: [("test_screen_tip_kind".to_string(), storage)]
                .into_iter()
                .collect(),
        };
        let mut layout = layout_for(None);
        layout.elements = vec![GuiElement::resource_list(
            10,
            20,
            36,
            36,
            "test_screen_tip_kind",
        )];
        assert_eq!(
            tooltip_lines_with_state(
                &host,
                &layout,
                [11.0, 21.0],
                &[],
                false,
                Some(&storages),
                None
            ),
            Some(vec![
                "Pretty(test:r0)".to_string(),
                "Amount: 10".to_string()
            ])
        );
        reset_entity_view_caches();
    }

    #[test]
    fn draw_world_items_toggle_matches_java_frame_fill_hover_and_label() {
        let origin = [10.0, 20.0];
        let mut draw = ViewRecordingDraw::default();
        // Sem world items: nada desenhado.
        draw_world_items_toggle(&mut draw, origin, 176, false, true, Some(320), [0.0, 0.0]);
        assert!(draw.fills.is_empty());
        assert!(draw.texts.is_empty());

        // Ligado, sem hover: frame + borda + verde + "W" branco com sombra.
        let mut draw = ViewRecordingDraw::default();
        draw_world_items_toggle(&mut draw, origin, 176, true, true, Some(320), [0.0, 0.0]);
        assert_eq!(
            draw.fills,
            vec![
                ([189.0, 23.0, 20.0, 20.0], FRAME_BACKGROUND),
                ([189.0, 23.0, 20.0, 1.0], FRAME_BORDER),
                ([189.0, 42.0, 20.0, 1.0], FRAME_BORDER),
                ([189.0, 23.0, 1.0, 20.0], FRAME_BORDER),
                ([208.0, 23.0, 1.0, 20.0], FRAME_BORDER),
                ([191.0, 25.0, 16.0, 16.0], TOGGLE_ON_COLOR),
            ]
        );
        assert_eq!(
            draw.texts,
            vec![("W".to_string(), [196.0, 29.0], 0xFFFFFFFF, true)]
        );

        // Desligado com hover em (190, 24): vermelho + overlay de hover.
        let mut draw = ViewRecordingDraw::default();
        draw_world_items_toggle(&mut draw, origin, 176, true, false, Some(320), [190.0, 24.0]);
        assert_eq!(
            draw.fills[5],
            ([191.0, 25.0, 16.0, 16.0], TOGGLE_OFF_COLOR)
        );
        assert_eq!(
            draw.fills[6],
            ([190.0, 24.0, 18.0, 18.0], TOGGLE_HOVER_COLOR)
        );
        // Mouse no limite direito nao conta como hover (half-open).
        let mut draw = ViewRecordingDraw::default();
        draw_world_items_toggle(&mut draw, origin, 176, true, true, Some(320), [209.0, 23.0]);
        assert_eq!(draw.fills.len(), 6);
        // Janela estreita: botao a esquerda/clamp em x=3.
        let mut draw = ViewRecordingDraw::default();
        draw_world_items_toggle(&mut draw, origin, 176, true, true, Some(200), [0.0, 0.0]);
        assert_eq!(draw.fills[0], ([3.0, 23.0, 20.0, 20.0], FRAME_BACKGROUND));
        assert_eq!(
            draw.texts,
            vec![("W".to_string(), [10.0, 29.0], 0xFFFFFFFF, true)]
        );
    }
}
