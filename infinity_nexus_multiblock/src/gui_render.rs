//! Helpers de desenho da GUI portados de `MultiblockGuiRender` (Java):
//! formatacao de quantidades, paginacao de listas de recursos e de entidades,
//! indicador de pagina e escala de renderizacao de entidades.
//!
//! O desenho em si (frames, icones, texto) fica em `screen.rs`, que chama
//! estes helpers; aqui so ha logica pura, testavel sem o motor.

use mod_api::DrawContext;

use crate::definitions::types::{ENTITY_CELL_SIZE, RESOURCE_LIST_CELL_SIZE};

/// `MultiblockGuiRender.FRAME_BACKGROUND`/`FRAME_BORDER` (tambem em
/// `screen.rs`; repetidos aqui para o indicador de pagina).
pub const PAGE_INDICATOR_BACKGROUND: u32 = 0x99000000;
pub const PAGE_INDICATOR_TEXT: u32 = 0xFFFFFFFF;

pub const MAX_ENTITY_SCALE: i32 = 24;
pub const ENTITY_SCALE_FACTOR: f32 = 0.72;
pub const ENTITY_OFFSET_Y: f32 = 0.0625;
/// Angulos de visao do retrato de entidade (`EntityPortraitWidget`): o
/// Horizon expoe `GuiEntityLook::Turned { yaw, pitch }`; os valores do Java
/// sao `ENTITY_VIEW_X_ANGLE`/`ENTITY_VIEW_Y_ANGLE` (radianos).
pub const ENTITY_VIEW_X_ANGLE: f32 = 1.15;
pub const ENTITY_VIEW_Y_ANGLE: f32 = 0.45;

pub const COUNT_SUFFIXES: [&str; 4] = ["k", "M", "G", "T"];

/// `MultiblockGuiRender.formatCount`: quantidades curtas (`999`, `1.5k`,
/// `12k`, `1M`, ...). Numeros negativos ganham `-` e recursam.
pub fn format_count(amount: i64) -> String {
    if amount < 0 {
        // `-i64::MIN` estoura no Rust (e no Java `Long.MIN_VALUE` continua
        // negativo, causando recursao infinita); devolve o literal.
        if amount == i64::MIN {
            return "-9223372036854775808".to_string();
        }
        return format!("-{}", format_count(-amount));
    }
    if amount < 1_000 {
        return amount.to_string();
    }
    let mut value = amount as f64;
    let mut suffix: i32 = -1;
    while value >= 1_000.0 && suffix < COUNT_SUFFIXES.len() as i32 - 1 {
        value /= 1_000.0;
        suffix += 1;
    }
    let suffix = suffix.max(0) as usize;
    let suffix_text = COUNT_SUFFIXES[suffix];
    if value < 10.0 {
        let rounded = java_round(value * 10.0);
        let whole = rounded / 10;
        let decimal = rounded % 10;
        return if decimal == 0 {
            format!("{whole}{suffix_text}")
        } else {
            format!("{whole}.{decimal}{suffix_text}")
        };
    }
    let rounded = java_round(value);
    if rounded >= 1_000 && suffix < COUNT_SUFFIXES.len() - 1 {
        return format!("1{}", COUNT_SUFFIXES[suffix + 1]);
    }
    format!("{rounded}{suffix_text}")
}

/// `Math.round(double)` do Java para valores positivos finitos
/// (`floor(x + 0.5)`).
fn java_round(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

/// `Math.floorMod(value, modulus)` para `value >= 0`, `modulus > 0`.
pub fn floor_mod(value: i32, modulus: i32) -> i32 {
    if modulus <= 0 {
        return 0;
    }
    value.rem_euclid(modulus)
}

/// `Math.floorMod(value, modulus)` para qualquer `value` (Java: o resultado
/// tem o sinal do modulo).
pub fn floor_mod_i32(value: i32, modulus: i32) -> i32 {
    if modulus <= 0 {
        return 0;
    }
    value.rem_euclid(modulus)
}

/// `MultiblockGuiRender.capacity(width, height, cellSize)`.
pub fn capacity(width: i32, height: i32, cell_size: i32) -> i32 {
    if cell_size <= 0 {
        return 1;
    }
    let columns = (width / cell_size).max(1);
    let rows = (height / cell_size).max(1);
    columns.saturating_mul(rows)
}

/// `MultiblockGuiRender.pageCount` (celulas de entidade).
pub fn page_count(width: i32, height: i32, count: usize) -> i32 {
    page_count_with_cell(width, height, count, ENTITY_CELL_SIZE)
}

/// `MultiblockGuiRender.resourcePageCount` (celulas da lista de recursos).
pub fn resource_page_count(width: i32, height: i32, count: usize) -> i32 {
    page_count_with_cell(width, height, count, RESOURCE_LIST_CELL_SIZE)
}

fn page_count_with_cell(width: i32, height: i32, count: usize, cell_size: i32) -> i32 {
    if count == 0 || width <= 0 || height <= 0 {
        return 0;
    }
    if count == 1 {
        return 1;
    }
    let capacity = capacity(width, height, cell_size);
    let count = i32::try_from(count).unwrap_or(i32::MAX);
    count.saturating_add(capacity - 1) / capacity
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntityCell {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntityPage {
    pub page: i32,
    pub page_count: i32,
    pub page_size: i32,
    pub first_index: i32,
    pub cells: Vec<EntityCell>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceCell {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourcePage {
    pub page: i32,
    pub page_count: i32,
    pub page_size: i32,
    pub first_index: i32,
    pub cells: Vec<ResourceCell>,
}

impl EntityPage {
    pub fn empty() -> Self {
        Self {
            page: 0,
            page_count: 0,
            page_size: 0,
            first_index: 0,
            cells: Vec::new(),
        }
    }
}

impl ResourcePage {
    pub fn empty() -> Self {
        Self {
            page: 0,
            page_count: 0,
            page_size: 0,
            first_index: 0,
            cells: Vec::new(),
        }
    }
}

/// `MultiblockGuiRender.entityPage`.
pub fn entity_page(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    count: usize,
    page: i32,
) -> EntityPage {
    if count == 0 || width <= 0 || height <= 0 {
        return EntityPage::empty();
    }
    if count == 1 {
        return EntityPage {
            page: 0,
            page_count: 1,
            page_size: 1,
            first_index: 0,
            cells: vec![EntityCell {
                x,
                y,
                width,
                height,
            }],
        };
    }
    let cell_size = ENTITY_CELL_SIZE;
    let columns = (width / cell_size).max(1);
    let capacity = capacity(width, height, cell_size);
    let count_i32 = i32::try_from(count).unwrap_or(i32::MAX);
    let pages = (count_i32.saturating_add(capacity - 1)) / capacity;
    let current_page = floor_mod_i32(page, pages);
    let first_index = current_page * capacity;
    let page_size = capacity.min(count_i32 - first_index);
    let mut cells = Vec::with_capacity(page_size.max(0) as usize);
    for index in 0..page_size {
        let column = index % columns;
        let row = index / columns;
        cells.push(EntityCell {
            x: x + column * cell_size,
            y: y + row * cell_size,
            width: cell_size,
            height: cell_size,
        });
    }
    EntityPage {
        page: current_page,
        page_count: pages,
        page_size,
        first_index,
        cells,
    }
}

/// `MultiblockGuiRender.resourcePage`.
pub fn resource_page(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    count: usize,
    page: i32,
) -> ResourcePage {
    if count == 0 || width <= 0 || height <= 0 {
        return ResourcePage::empty();
    }
    if count == 1 {
        return ResourcePage {
            page: 0,
            page_count: 1,
            page_size: 1,
            first_index: 0,
            cells: vec![ResourceCell {
                x,
                y,
                width,
                height,
            }],
        };
    }
    let cell_size = RESOURCE_LIST_CELL_SIZE;
    let columns = (width / cell_size).max(1);
    let capacity = capacity(width, height, cell_size);
    let count_i32 = i32::try_from(count).unwrap_or(i32::MAX);
    let pages = (count_i32.saturating_add(capacity - 1)) / capacity;
    let current_page = floor_mod_i32(page, pages);
    let first_index = current_page * capacity;
    let page_size = capacity.min(count_i32 - first_index);
    let mut cells = Vec::with_capacity(page_size.max(0) as usize);
    for index in 0..page_size {
        let column = index % columns;
        let row = index / columns;
        cells.push(ResourceCell {
            x: x + column * cell_size,
            y: y + row * cell_size,
            width: cell_size,
            height: cell_size,
        });
    }
    ResourcePage {
        page: current_page,
        page_count: pages,
        page_size,
        first_index,
        cells,
    }
}

/// `MultiblockGuiRender.drawPageIndicator`: so desenha com mais de uma
/// pagina; `{page+1}/{pageCount}` no canto inferior direito, com fundo
/// escuro translucido e texto branco com sombra.
pub fn draw_page_indicator(
    draw: &mut dyn DrawContext,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    page: i32,
    page_count: i32,
) {
    if page_count <= 1 {
        return;
    }
    let text = format!("{}/{}", page + 1, page_count);
    let text_width = draw.text_width(&text) as i32;
    let text_x = x + width - text_width - 2;
    let text_y = y + height - 9;
    let bg_x = text_x - 1;
    let bg_y = text_y - 1;
    let bg_width = (x + width - 1) - bg_x;
    let bg_height = (y + height - 1) - bg_y;
    if bg_width > 0 && bg_height > 0 {
        draw.fill(
            [bg_x as f32, bg_y as f32, bg_width as f32, bg_height as f32],
            PAGE_INDICATOR_BACKGROUND,
        );
    }
    if !text.is_empty() {
        draw.text(&text, [text_x as f32, text_y as f32], PAGE_INDICATOR_TEXT, true);
    }
}

/// `MultiblockGuiRender.renderEntity`: escala do modelo a partir das
/// dimensoes da hitbox (`getBbWidth`/`getBbHeight`), limitada a 1..=24;
/// `None` quando o retangulo do elemento e' invalido.
pub fn entity_render_scale(width: i32, height: i32, bb_width: f32, bb_height: f32) -> Option<i32> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let entity_size = 0.1_f32.max(bb_width.max(bb_height));
    let scale = ((width.min(height) as f32) * ENTITY_SCALE_FACTOR / entity_size).floor() as i32;
    Some(scale.clamp(1, MAX_ENTITY_SCALE))
}

/// Ponto de `GuiEntityLook::At` equivalente aos angulos `xAngle`/`yAngle`
/// (radianos) de `renderEntityInInventoryFollowsAngle` no Java 26.x: o
/// `turn()` do motor calcula `atan((centro - ponto) / 40)`, entao o ponto
/// fica a `40 * tan(angulo)` do centro. Reproduz corpo, cabeca e pitch do
/// Java mesmo sem `Turned` (que nao separa cabeca e corpo).
pub fn look_point_for_angles(centre: [f32; 2], x_angle: f32, y_angle: f32) -> [f32; 2] {
    [
        centre[0] - 40.0 * x_angle.tan(),
        centre[1] - 40.0 * y_angle.tan(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_count_matches_java_branches() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_000), "1k");
        assert_eq!(format_count(1_050), "1.1k");
        assert_eq!(format_count(1_250), "1.3k");
        assert_eq!(format_count(1_950), "2k");
        assert_eq!(format_count(9_949), "9.9k");
        assert_eq!(format_count(9_950), "10k");
        assert_eq!(format_count(12_345), "12k");
        assert_eq!(format_count(999_499), "999k");
        assert_eq!(format_count(999_500), "1M");
        assert_eq!(format_count(1_500_000), "1.5M");
        assert_eq!(format_count(1_000_000_000), "1G");
        assert_eq!(format_count(2_340_000_000_000), "2.3T");
        assert_eq!(format_count(i64::MAX), "9223372T");
        assert_eq!(format_count(-1), "-1");
        assert_eq!(format_count(-1_500), "-1.5k");
        assert_eq!(format_count(i64::MIN), "-9223372036854775808");
    }

    #[test]
    fn capacity_and_page_counts_guard_invalid_inputs() {
        assert_eq!(capacity(36, 36, 18), 4);
        assert_eq!(capacity(10, 10, 18), 1);
        assert_eq!(capacity(-5, 0, 18), 1);
        assert_eq!(page_count(36, 18, 0), 0);
        assert_eq!(page_count(0, 18, 5), 0);
        assert_eq!(page_count(36, 0, 5), 0);
        assert_eq!(page_count(36, 18, 1), 1);
        assert_eq!(page_count(36, 36, 4), 1);
        assert_eq!(page_count(36, 36, 5), 2);
        assert_eq!(page_count(36, 36, 8), 2);
        assert_eq!(page_count(36, 36, 9), 3);
        assert_eq!(resource_page_count(18, 36, 2), 1);
        assert_eq!(resource_page_count(18, 36, 3), 2);
    }

    #[test]
    fn entity_page_layout_and_single_entry_shortcut() {
        let empty = entity_page(10, 20, 36, 36, 0, 0);
        assert_eq!(empty, EntityPage::empty());
        assert_eq!(entity_page(10, 20, 0, 36, 2, 0), EntityPage::empty());

        let single = entity_page(10, 20, 50, 30, 1, 7);
        assert_eq!(single.page, 0);
        assert_eq!(single.page_count, 1);
        assert_eq!(single.page_size, 1);
        assert_eq!(single.first_index, 0);
        assert_eq!(
            single.cells,
            vec![EntityCell {
                x: 10,
                y: 20,
                width: 50,
                height: 30
            }]
        );

        // 2 colunas x 2 linhas = 4 por pagina.
        let page = entity_page(10, 20, 36, 36, 9, 1);
        assert_eq!(page.page, 1);
        assert_eq!(page.page_count, 3);
        assert_eq!(page.first_index, 4);
        assert_eq!(page.page_size, 4);
        assert_eq!(
            page.cells[0],
            EntityCell {
                x: 10,
                y: 20,
                width: 18,
                height: 18
            }
        );
        assert_eq!(
            page.cells[1],
            EntityCell {
                x: 28,
                y: 20,
                width: 18,
                height: 18
            }
        );
        assert_eq!(
            page.cells[2],
            EntityCell {
                x: 10,
                y: 38,
                width: 18,
                height: 18
            }
        );
        assert_eq!(
            page.cells[3],
            EntityCell {
                x: 28,
                y: 38,
                width: 18,
                height: 18
            }
        );

        // Pagina fora do intervalo normaliza com floorMod; ultima pagina e'
        // parcial (1 entrada).
        let last = entity_page(0, 0, 36, 36, 9, -1);
        assert_eq!(last.page, 2);
        assert_eq!(last.first_index, 8);
        assert_eq!(last.page_size, 1);
        assert_eq!(last.cells.len(), 1);

        // Largura/altura menores que a celula ainda geram 1 coluna/linha.
        let tiny = entity_page(0, 0, 5, 5, 2, 0);
        assert_eq!(tiny.page_count, 2);
        assert_eq!(tiny.cells.len(), 1);
        assert_eq!(tiny.cells[0].width, 18);
    }

    #[test]
    fn resource_page_matches_entity_grid_rules() {
        assert_eq!(
            resource_page(0, 0, 36, 36, 0, 0),
            ResourcePage::empty()
        );
        let single = resource_page(4, 6, 40, 30, 1, 3);
        assert_eq!(single.page, 0);
        assert_eq!(single.page_count, 1);
        assert_eq!(
            single.cells,
            vec![ResourceCell {
                x: 4,
                y: 6,
                width: 40,
                height: 30
            }]
        );
        let page = resource_page(4, 6, 18, 54, 5, 0);
        assert_eq!(page.page_count, 2);
        assert_eq!(page.first_index, 0);
        assert_eq!(page.page_size, 3);
        assert_eq!(page.cells[2].x, 4);
        assert_eq!(page.cells[2].y, 6 + 2 * 18);
        let second = resource_page(4, 6, 18, 54, 5, 1);
        assert_eq!(second.page, 1);
        assert_eq!(second.first_index, 3);
        assert_eq!(second.page_size, 2);
    }

    struct RecordingDraw {
        fills: Vec<([f32; 4], u32)>,
        texts: Vec<(String, [f32; 2], u32, bool)>,
    }

    impl DrawContext for RecordingDraw {
        fn text_width(&self, text: &str) -> f32 {
            text.len() as f32 * 6.0
        }

        fn fill(&mut self, rect: [f32; 4], color: u32) {
            self.fills.push((rect, color));
        }

        fn text(&mut self, text: &str, at: [f32; 2], color: u32, shadow: bool) {
            self.texts.push((text.to_string(), at, color, shadow));
        }
    }

    #[test]
    fn page_indicator_only_draws_multiple_pages() {
        let mut draw = RecordingDraw {
            fills: Vec::new(),
            texts: Vec::new(),
        };
        draw_page_indicator(&mut draw, 10, 20, 36, 36, 0, 1);
        assert!(draw.fills.is_empty());
        assert!(draw.texts.is_empty());

        draw_page_indicator(&mut draw, 10, 20, 36, 36, 1, 3);
        // "2/3" tem 3 chars * 6 = 18 px; textX = 10+36-18-2 = 26, textY =
        // 20+36-9 = 47; fundo de (25,46) ate (45,55) = 20x9.
        assert_eq!(draw.fills, vec![([25.0, 46.0, 20.0, 9.0], 0x99000000)]);
        assert_eq!(
            draw.texts,
            vec![("2/3".to_string(), [26.0, 47.0], 0xFFFFFFFF, true)]
        );
    }

    #[test]
    fn entity_render_scale_clamps_and_guards() {
        assert_eq!(entity_render_scale(0, 36, 1.0, 1.0), None);
        assert_eq!(entity_render_scale(36, -1, 1.0, 1.0), None);
        // 18x18, bb 0.6x1.8: 18 * 0.72 / 1.8 = 7.2 -> 7
        assert_eq!(entity_render_scale(18, 18, 0.6, 1.8), Some(7));
        // bb minima 0.1: 36*0.72/0.1 = 259.2 -> limitado a 24
        assert_eq!(entity_render_scale(36, 36, 0.0, 0.0), Some(24));
        // bb grande: 18*0.72/10 = 1.296 -> 1
        assert_eq!(entity_render_scale(18, 18, 10.0, 4.0), Some(1));
        // escala nunca fica 0
        assert_eq!(entity_render_scale(1, 1, 10.0, 10.0), Some(1));

        // Ponto de `At`: atan((centro - ponto) / 40) devolve o mesmo angulo.
        let point = look_point_for_angles([50.0, 60.0], 1.15, 0.45);
        let back_x = ((50.0 - point[0]) / 40.0).atan();
        let back_y = ((60.0 - point[1]) / 40.0).atan();
        assert!((back_x - 1.15).abs() < 1e-5);
        assert!((back_y - 0.45).abs() < 1e-5);
        assert_eq!(look_point_for_angles([10.0, 20.0], 0.0, 0.0), [10.0, 20.0]);
    }

    #[test]
    fn floor_mod_handles_negative_values() {
        assert_eq!(floor_mod_i32(-1, 3), 2);
        assert_eq!(floor_mod_i32(4, 3), 1);
        assert_eq!(floor_mod_i32(5, 0), 0);
        assert_eq!(floor_mod(-1, 2), 1);
    }
}
