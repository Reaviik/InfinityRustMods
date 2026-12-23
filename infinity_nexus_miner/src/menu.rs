//! Menu e tela do Miner / Compact Miner: layout dos slots, regras de
//! aceitacao, desenho das barras/status e tooltips.

use mod_api::{
    ClientHost, DrawContext, Host, Identifier, ItemKey, ItemStack, MenuContainer, MenuPart,
    MenuSlotRulesEvent, RuntimeSprite, ScreenSlot, TextureAtlas,
};

use infinity_nexus_core::menu::{
    machine_screen_at, screen_slot, PLAYER_INVENTORY_X, PLAYER_INVENTORY_Y, VANILLA_SCREEN_WIDTH,
    VANILLA_SCREEN_HEIGHT,
};

use crate::keys::{self, ItemKeys};
use crate::recipes;
use crate::text;

pub const MINER_SLOTS: usize = 18;
pub const COMPACT_SLOTS: usize = 17;
pub const OUTPUT_SLOTS: [usize; 9] = [0, 1, 2, 3, 4, 5, 6, 7, 8];
pub const UPGRADE_SLOTS: [usize; 4] = [9, 10, 11, 12];
pub const COMPONENT_SLOT: usize = 13;
pub const MINER_FORTUNE_SLOT: usize = 14;
pub const MINER_LINK_SLOT: usize = 15;
pub const MINER_FUEL_SLOT: usize = 16;
pub const MINER_STRUCTURE_SLOT: usize = 17;
pub const COMPACT_DATA_CORE_SLOT: usize = 14;
pub const COMPACT_FORTUNE_SLOT: usize = 15;
pub const COMPACT_FUEL_SLOT: usize = 16;

pub const DATA_SLOTS_MINER: usize = 11;
pub const DATA_SLOTS_COMPACT: usize = 8;

pub const BUTTON_ASSEMBLE: i32 = 0;

/// Margem a esquerda do painel para a gaveta de upgrades (a tira ocupa x=-15..3).
pub const PANEL_X: f32 = 16.0;
/// Margem no topo do painel para a barra superior (y=-14..0).
pub const PANEL_Y: f32 = 14.0;
/// Tamanho da imagem da tela: painel 176x166 mais as margens. O motor considera
/// "fora da janela" (slot -999, mesmo sobre um slot) todo clique fora de
/// `[origem, origem + tamanho]`, entao a gaveta e a barra precisam caber aqui.
pub const SCREEN_WIDTH: f32 = VANILLA_SCREEN_WIDTH + PANEL_X;
pub const SCREEN_HEIGHT: f32 = VANILLA_SCREEN_HEIGHT + PANEL_Y;

const STATUS_X: f32 = 178.0;
const STATUS_TEXT_OFFSET: f32 = 18.0;
const STATUS_LINE_HEIGHT: f32 = 15.0;
const PROGRESS_X: f32 = 146.0;
const ENERGY_X: f32 = 159.0;
const BAR_Y: f32 = 6.0;
const BAR_HEIGHT: f32 = 62.0;

const COLOR_WHITE: u32 = 0xFFFFFFFF;
const COLOR_GREEN: u32 = 0xFF00FF00;
const COLOR_RED: u32 = 0xFFFF0000;
const COLOR_ENERGY: u32 = 0x99D60000;

pub const SPRITE_MINER: &str = "infinity_nexus_miner:gui/miner_gui";
pub const SPRITE_MINER_SLOTS: &str = "infinity_nexus_miner:gui/miner_slots_gui";
pub const SPRITE_COMPACT: &str = "infinity_nexus_miner:gui/compact_miner_gui";
pub const SPRITE_COMPACT_SLOTS: &str = "infinity_nexus_miner:gui/compact_miner_slots_gui";

/// Os 4 PNGs de GUI (256x256): vao para o atlas da GUI por `register_runtime_sprites`.
pub fn gui_sprites() -> Vec<RuntimeSprite> {
    [
        (
            SPRITE_MINER,
            &include_bytes!("../assets/infinity_nexus_miner/textures/gui/miner_gui.png")[..],
        ),
        (
            SPRITE_MINER_SLOTS,
            &include_bytes!("../assets/infinity_nexus_miner/textures/gui/miner_slots_gui.png")[..],
        ),
        (
            SPRITE_COMPACT,
            &include_bytes!("../assets/infinity_nexus_miner/textures/gui/compact_miner_gui.png")
                [..],
        ),
        (
            SPRITE_COMPACT_SLOTS,
            &include_bytes!(
                "../assets/infinity_nexus_miner/textures/gui/compact_miner_slots_gui.png"
            )[..],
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

pub fn slot_count(compact: bool) -> usize {
    if compact {
        COMPACT_SLOTS
    } else {
        MINER_SLOTS
    }
}

pub fn data_slot_count(compact: bool) -> usize {
    if compact {
        DATA_SLOTS_COMPACT
    } else {
        DATA_SLOTS_MINER
    }
}

fn is_pickaxe_or_enchanted(keys: &ItemKeys, stack: &ItemStack) -> bool {
    keys.pickaxes.contains(&stack.item())
        || keys.enchanted_book == Some(stack.item())
        || !stack.enchantments().is_empty()
        || !stack.stored_enchantments().is_empty()
}

/// `isStackValidForSlot` dos dois mineradores.
pub fn slot_accepts(keys: &ItemKeys, compact: bool, slot: usize, stack: &ItemStack) -> bool {
    let item = stack.item();
    let any_of = |list: &[Option<ItemKey>]| list.iter().flatten().any(|key| *key == item);
    if slot <= 8 {
        return false;
    }
    if (9..=12).contains(&slot) {
        return any_of(&keys.upgrades);
    }
    if slot == COMPONENT_SLOT {
        return any_of(&keys.components);
    }
    if compact {
        match slot {
            COMPACT_DATA_CORE_SLOT => keys.data_core == Some(item),
            COMPACT_FORTUNE_SLOT => is_pickaxe_or_enchanted(keys, stack),
            COMPACT_FUEL_SLOT => keys.fuel.contains(&item),
            _ => false,
        }
    } else {
        match slot {
            MINER_FORTUNE_SLOT => is_pickaxe_or_enchanted(keys, stack),
            MINER_LINK_SLOT => keys.linking_tool == Some(item),
            MINER_FUEL_SLOT => keys.fuel.contains(&item),
            MINER_STRUCTURE_SLOT => any_of(&keys.structures),
            _ => false,
        }
    }
}

/// `MenuPart` dos mineradores: aplica `isStackValidForSlot` em `may_place`.
pub struct MinerMenuPart {
    pub compact: bool,
}

impl MinerMenuPart {
    pub const fn new(compact: bool) -> Self {
        Self { compact }
    }
}

#[mod_api::horizon_part]
impl MenuPart for MinerMenuPart {
    fn menu_slot_rules(&self, host: &dyn Host, event: &mut MenuSlotRulesEvent<'_>) {
        if event.container != MenuContainer::Main {
            return;
        }
        if event.slot >= slot_count(self.compact) {
            return;
        }
        let keys = keys::keys(host);
        if !slot_accepts(keys, self.compact, event.slot, event.stack) {
            event.may_place = false;
        }
    }
}

/// Layout da tela: slots do container na ordem do container (ver `ContainerMiner`/`ContainerCompactMiner`).
pub fn screen_slots(compact: bool) -> Vec<Option<ScreenSlot>> {
    let mut slots = vec![None; slot_count(compact)];
    for index in 0..9 {
        let col = (index % 3) as f32;
        let row = (index / 3) as f32;
        slots[index] = Some(screen_slot(
            PANEL_X + 80.0 + col * 18.0,
            PANEL_Y + 11.0 + row * 18.0,
        ));
    }
    for (index, y) in [11.0f32, 23.0, 35.0, 47.0].iter().enumerate() {
        slots[9 + index] = Some(screen_slot(PANEL_X - 11.0, PANEL_Y + *y));
    }
    slots[COMPONENT_SLOT] = Some(screen_slot(PANEL_X + 8.0, PANEL_Y + 29.0));
    if compact {
        slots[COMPACT_DATA_CORE_SLOT] = Some(screen_slot(PANEL_X + 26.0, PANEL_Y + 29.0));
        slots[COMPACT_FORTUNE_SLOT] = Some(screen_slot(PANEL_X + 44.0, PANEL_Y + 29.0));
        slots[COMPACT_FUEL_SLOT] = Some(screen_slot(PANEL_X + 44.0, PANEL_Y + 47.0));
    } else {
        slots[MINER_FORTUNE_SLOT] = Some(screen_slot(PANEL_X + 44.0, PANEL_Y + 11.0));
        slots[MINER_LINK_SLOT] = Some(screen_slot(PANEL_X + 44.0, PANEL_Y + 29.0));
        slots[MINER_FUEL_SLOT] = Some(screen_slot(PANEL_X + 44.0, PANEL_Y + 47.0));
        slots[MINER_STRUCTURE_SLOT] = Some(screen_slot(PANEL_X + 26.0, PANEL_Y + 29.0));
    }
    slots
}

pub fn screen(compact: bool) -> mod_api::Screen {
    let mut screen = machine_screen_at(
        SCREEN_WIDTH,
        SCREEN_HEIGHT,
        screen_slots(compact),
        PLAYER_INVENTORY_X + PANEL_X,
        PLAYER_INVENTORY_Y + PANEL_Y,
    );
    screen.own_labels = true;
    screen.own_background = true;
    screen
}

pub fn data_get(data: &[i32], index: usize) -> i32 {
    data.get(index).copied().unwrap_or(0)
}

/// Junta dois slots de 16 bits (parte baixa, parte alta) num `i32`.
pub fn decode_long(lo: i32, hi: i32) -> i32 {
    ((lo as u32 & 0xFFFF) | ((hi as u32 & 0xFFFF) << 16)) as i32
}

pub fn encode_lo(value: i32) -> i32 {
    (value as u32 & 0xFFFF) as i32
}

pub fn encode_hi(value: i32) -> i32 {
    ((value as u32 >> 16) & 0xFFFF) as i32
}

/// `getScaledProgress`/`getScaledEnergy`.
pub fn scale_value(value: i32, max: i32, scale: i32) -> i32 {
    if max <= 0 || scale <= 0 {
        return 0;
    }
    ((i64::from(value) * i64::from(scale)) / i64::from(max)).clamp(0, i64::from(scale)) as i32
}

/// `getProgressPercent`.
pub fn progress_percent(progress: i32, max_progress: i32) -> i32 {
    if max_progress <= 0 {
        return 0;
    }
    (i64::from(progress) * 100 / i64::from(max_progress)).clamp(0, 100) as i32
}

pub fn container_title(host: &dyn ClientHost, compact: bool) -> String {
    if compact {
        text::translate_chain(
            host,
            &[
                "container.infinity_nexus_miner.compact_miner",
                "block.infinity_nexus_miner.compact_miner",
            ],
        )
        .unwrap_or_else(|| "Compact Miner".to_string())
    } else {
        text::translate_chain(
            host,
            &[
                "container.infinity_nexus_miner.miner",
                "block.infinity_nexus_miner.miner",
            ],
        )
        .unwrap_or_else(|| "Miner".to_string())
    }
}

fn translate_or(host: &dyn ClientHost, key: &str, fallback: &str) -> String {
    host.translate(key).unwrap_or_else(|| fallback.to_string())
}

fn is_air(id: &str) -> bool {
    matches!(id, "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
}

fn linked_block_item(host: &dyn ClientHost, coords: [i32; 3]) -> Option<ItemKey> {
    let level = host.level(host.dimension())?;
    let state = level.block_state(&*host, coords)?;
    let name = host.block_state_string(state)?;
    let id = recipes::block_id_of(&name);
    if is_air(id) {
        return None;
    }
    let key = host.block_key(id)?;
    host.block_item(key)
}

struct StatusLine<'a> {
    draw: &'a mut dyn DrawContext,
    host: &'a dyn ClientHost,
    origin: [f32; 2],
}

impl StatusLine<'_> {
    fn entry(&mut self, line: i32, label: &str, state: &str, on: bool, icon: Option<ItemKey>) {
        let y = f32::from(line as i16) * STATUS_LINE_HEIGHT;
        if let Some(icon) = icon {
            self.draw.item(
                icon,
                [self.origin[0] + STATUS_X, self.origin[1] + y - 4.0],
                16.0,
            );
        }
        let text = format!("{label}: {state}");
        let color = if on { COLOR_GREEN } else { COLOR_RED };
        self.draw.text(
            &text,
            [
                self.origin[0] + STATUS_X + STATUS_TEXT_OFFSET,
                self.origin[1] + y,
            ],
            color,
            true,
        );
    }

    fn status(&mut self, line: i32, key: &str, fallback: &str, on: bool, icon: Option<ItemKey>) {
        let label = translate_or(self.host, key, fallback);
        let state = if on { "[Ok]" } else { "[Missing]" };
        self.entry(line, &label, state, on, icon);
    }

    fn toggle(&mut self, line: i32, key: &str, fallback: &str, on: bool, icon: Option<ItemKey>) {
        let label = translate_or(self.host, key, fallback);
        let state = if on { "[On]" } else { "[Off]" };
        self.entry(line, &label, state, on, icon);
    }
}

/// `screen_draw`: fundo do drawer, botao de montar, barras, titulos e linhas de status.
pub fn draw_screen(
    compact: bool,
    host: &dyn ClientHost,
    data: &[i32],
    draw: &mut dyn DrawContext,
    origin: [f32; 2],
) {
    let [ox, oy] = origin;
    let px = ox + PANEL_X;
    let py = oy + PANEL_Y;
    let progress = data_get(data, 0);
    let max_progress = data_get(data, 1);
    let energy = decode_long(data_get(data, 2), data_get(data, 3));
    let capacity = decode_long(data_get(data, 4), data_get(data, 5));
    let status = data_get(data, 6);
    let active = data_get(data, 7) != 0;

    let shift = host.modifiers().shift();
    let base_sprite = if compact { SPRITE_COMPACT } else { SPRITE_MINER };
    let overlay_sprite = if compact {
        SPRITE_COMPACT_SLOTS
    } else {
        SPRITE_MINER_SLOTS
    };
    // Barra superior (o botao "A" ja vem no PNG do Miner).
    draw.sprite(
        base_sprite,
        [2.0, 167.0, 174.0, 14.0],
        [px + 2.0, py - 14.0, 174.0, 14.0],
        None,
    );
    // Painel principal (frames dos slots inclusos).
    draw.sprite(
        base_sprite,
        [0.0, 0.0, 176.0, 166.0],
        [px, py, 176.0, 166.0],
        None,
    );
    if shift {
        draw.sprite(
            overlay_sprite,
            [0.0, 0.0, 176.0, 166.0],
            [px, py, 176.0, 166.0],
            None,
        );
    }
    // O PNG compacto nao tem o frame do slot de combustivel: copia o do primeiro
    // slot de saida por cima (no 1.7.10: `blit(43, 46, 79, 10, 18, 18)`).
    if compact {
        draw.sprite(
            base_sprite,
            [79.0, 10.0, 18.0, 18.0],
            [px + 43.0, py + 46.0, 18.0, 18.0],
            None,
        );
    }

    // Gaveta de upgrades: aberta com Shift ou com o mouse na tira ao lado.
    let [cursor_x, cursor_y] = host.cursor();
    let local_x = cursor_x - px;
    let local_y = cursor_y - py;
    let drawer_open = shift || ((-14.0..6.0).contains(&local_x) && (10.0..62.0).contains(&local_y));
    if drawer_open {
        draw.sprite(
            if shift { overlay_sprite } else { base_sprite },
            [193.0, 84.0, 18.0, 54.0],
            [px - 15.0, py + 10.0, 18.0, 54.0],
            None,
        );
    } else {
        draw.sprite(
            base_sprite,
            [193.0, 84.0, 4.0, 54.0],
            [px - 3.0, py + 10.0, 4.0, 54.0],
            None,
        );
    }

    let scaled_energy = scale_value(energy, capacity, BAR_HEIGHT as i32) as f32;
    if scaled_energy > 0.0 {
        draw.fill(
            [
                px + ENERGY_X,
                py + BAR_Y + (BAR_HEIGHT - scaled_energy),
                6.0,
                scaled_energy,
            ],
            COLOR_ENERGY,
        );
    }
    let scaled_progress = scale_value(progress, max_progress, BAR_HEIGHT as i32) as f32;
    if scaled_progress > 0.0 {
        // A arte da barra ocupa as linhas 0..61 do PNG: amostra de
        // `62 - scaled` para baixo e desenha com o pe fixo em `BAR_Y + 62`.
        let fill = BAR_HEIGHT - scaled_progress;
        draw.sprite(
            base_sprite,
            [176.0, fill, 6.0, scaled_progress],
            [px + PROGRESS_X, py + BAR_Y + fill, 6.0, scaled_progress],
            None,
        );
    }

    let title = container_title(host, compact);
    draw.text(&title, [px + 8.0, py - 9.0], COLOR_WHITE, false);
    let inventory = translate_or(host, "container.inventory", "Inventory");
    draw.text(&inventory, [px + 8.0, py + 74.0], COLOR_WHITE, false);

    let all_keys = keys::keys(host);
    let icons = &all_keys.icons;
    let mut ui = StatusLine {
        draw,
        host,
        origin: [px, py],
    };
    let mut line = 0;
    ui.status(
        line,
        "gui.infinity_nexus_miner.redstone",
        "Redstone",
        (status & 1) == 0,
        icons.lever,
    );
    line += 1;
    ui.status(
        line,
        "gui.infinity_nexus_miner.component",
        "Component",
        (status & 2) != 0,
        icons.component,
    );
    line += 1;
    ui.status(
        line,
        "gui.infinity_nexus_miner.energy",
        "Energy",
        (status & 4) != 0,
        icons.redstone,
    );
    line += 1;
    if !compact {
        ui.status(
            line,
            "gui.infinity_nexus_miner.structure",
            "Structure",
            (status & 8) != 0,
            icons.structure,
        );
        line += 1;
    }
    ui.status(
        line,
        "gui.infinity_nexus_miner.slot",
        "Slot",
        (status & 0x10) != 0,
        icons.chest,
    );
    line += 1;
    ui.status(
        line,
        "gui.infinity_nexus_miner.ores",
        "Ores",
        (status & 0x20) != 0,
        icons.coal_ore,
    );
    line += 1;
    if !compact {
        let coords = [data_get(data, 8), data_get(data, 9), data_get(data, 10)];
        let linked = coords[0] != 0 || coords[1] != 0 || coords[2] != 0;
        let mut label = translate_or(
            host,
            if linked {
                "gui.infinity_nexus_miner.link_on"
            } else {
                "gui.infinity_nexus_miner.link_off"
            },
            if linked { "Linked" } else { "Unlinked" },
        );
        if linked {
            label = format!("{label} X: {}, Y: {}, Z: {}", coords[0], coords[1], coords[2]);
        }
        let icon = if linked {
            linked_block_item(host, coords).or(all_keys.linking_tool)
        } else {
            all_keys.linking_tool
        };
        ui.entry(
            line,
            &label,
            "",
            linked,
            icon,
        );
        line += 1;
    }
    ui.toggle(
        line,
        "gui.infinity_nexus_miner.mining",
        "Mining",
        active,
        icons.pickaxe,
    );
}

/// `screen_click`: o botao "A" (somente no Miner) manda o id `BUTTON_ASSEMBLE`.
pub fn screen_click(compact: bool, at: [f32; 2], right: bool) -> Option<i32> {
    if compact || right {
        return None;
    }
    let ax = at[0] - PANEL_X;
    let ay = at[1] - PANEL_Y;
    if ax >= 152.0 && ax < 160.0 && ay >= -10.0 && ay < -1.0 {
        Some(BUTTON_ASSEMBLE)
    } else {
        None
    }
}

/// `screen_tooltip`: barras, botao de montar e (com shift) os tooltips de slot.
pub fn screen_tooltip(
    compact: bool,
    host: &dyn ClientHost,
    data: &[i32],
    at: [f32; 2],
    lines: &mut Vec<String>,
) {
    let ax = at[0] - PANEL_X;
    let ay = at[1] - PANEL_Y;
    let inside = |x: f32, y: f32, w: f32, h: f32| {
        ax >= x && ax < x + w && ay >= y && ay < y + h
    };
    let energy = decode_long(data_get(data, 2), data_get(data, 3));
    let capacity = decode_long(data_get(data, 4), data_get(data, 5));
    let progress = data_get(data, 0);
    let max_progress = data_get(data, 1);

    if inside(ENERGY_X, BAR_Y, 6.0, BAR_HEIGHT) {
        lines.push(format!("{energy} / {capacity} FE"));
    }
    if inside(PROGRESS_X, BAR_Y, 6.0, BAR_HEIGHT) {
        lines.push(format!("{}%", progress_percent(progress, max_progress)));
    }
    if host.modifiers().shift() {
        if inside(-12.0, 10.0, 17.0, 53.0) {
            lines.push(translate_or(
                host,
                "tooltip.infinity_nexus_core.upgrades",
                "Upgrade Slots",
            ));
        } else if inside(7.0, 28.0, 17.0, 17.0) {
            lines.push(translate_or(
                host,
                "tooltip.infinity_nexus_core.component",
                "Component Slot",
            ));
        } else {
            if inside(79.0, 10.0, 53.0, 53.0) {
                lines.push(translate_or(
                    host,
                    "tooltip.infinity_nexus_miner.output_slot_tooltip",
                    "Output Slot's",
                ));
            }
            if inside(43.0, 10.0, 17.0, 17.0) {
                lines.push(translate_or(
                    host,
                    "tooltip.infinity_nexus_miner.enchant_slot_tooltip",
                    "Enchanted Item Slot: Accept Tools or Books",
                ));
            }
            if !compact && inside(43.0, 28.0, 17.0, 17.0) {
                lines.push(translate_or(
                    host,
                    "tooltip.infinity_nexus_miner.linking_slot_tooltip",
                    "Linking Tool Slot",
                ));
            }
            if inside(43.0, 46.0, 17.0, 17.0) {
                lines.push(translate_or(
                    host,
                    "tooltip.infinity_nexus_miner.fuel_slot_tooltip",
                    "Fuel Slot",
                ));
            }
            if !compact && inside(26.0, 28.0, 17.0, 17.0) {
                lines.push(translate_or(
                    host,
                    "tooltip.infinity_nexus_miner.structure_slot_tooltip",
                    "Structure Slot",
                ));
            }
        }
    }
    if !compact && inside(152.0, -10.0, 8.0, 9.0) {
        let text = text::translate_chain(
            host,
            &[
                "tooltip.infinity_nexus_miner.assemble",
                "gui.infinity_nexus_mod.miner.assemble",
            ],
        )
        .unwrap_or_else(|| "Assemble Miner Structure".to_string());
        lines.push(text);
    }
}
