//! Renderizadores de tela das maquinas (NeoForge: `renderer/EnergyInfoArea`,
//! `renderer/FluidTankRenderer`, `renderer/InfoArea` e
//! `renderer/RenderScreenTooltips`).
//!
//! No Horizon o desenho da tela acontece nos hooks `screen_draw` /
//! `menu_screen_draw` (um `DrawContext`), e os tooltips em `screen_tooltip` /
//! `menu_screen_tooltip` (linhas de texto) ou em `DrawContext::gui_tooltip`.
//! Os renderizadores aqui guardam o layout e desenham no `DrawContext`
//! recebido; o addon cria a area/renderer e chama `render`/`get_tooltip` nos
//! seus hooks, somando `origin` as coordenadas do painel quando preciso.
//!
//! Mapeamentos:
//! - `EnergyInfoArea` no Java guarda um `EnergyHandler`; no Horizon a tela so
//!   recebe os valores sincronizados (data slots da maquina, `event.data`), e o
//!   handler fica no lado do servidor (`ModEnergyStorage` ou um `EnergyHandler`
//!   de capability). `insertEnergy`/`extractEnergy`/`getEnergyHandler` mapeiam
//!   para `EnergyUtils::insert_energy(host, &handler, amount, simulate)` /
//!   `EnergyUtils::extract_energy(...)` (ver `energy.rs`) e para o proprio
//!   handler; a area guarda `stored`/`capacity` (i32, como
//!   `getAmountAsInt`/`getCapacityAsInt`).
//! - `FluidTankRenderer`: `DrawContext::fluid` desenha o quadrado do fluido
//!   com o sprite still e o tint do fluido (o look declarado em
//!   `data/<mod>/horizon/fluid/<name>.json`, ou a cor plana de water/lava), no
//!   lugar de `getStillFluidSprite`/`getColorTint`; `render` recebe o
//!   `Host` para resolver o id do fluido (`FluidKey::id`) e o `ClientHost`
//!   para o nome (`fluid_name`) no tooltip. O `TooltipFlag` do Java nao e
//!   usado e nao tem equivalente aqui.
//! - `InfoArea`: no Java e uma classe abstrata que estende
//!   `GuiGraphicsExtractor`; no Horizon quem implementa `DrawContext` e o jogo,
//!   entao `InfoArea` e um retangulo (`[x, y, width, height]`) com o `draw`
//!   estatico vazio do Java.

use mod_api::text::TextStyle;
use mod_api::{
    ClientHost, DrawContext, FluidStack, Host, Text, TextFormError,
};

use crate::content;
use crate::utils::resolve_item_key;

/// Cor de preenchimento da barra de energia (`0x99D60000`).
pub const ENERGY_FILL_COLOR: u32 = 0x99D60000;
/// Largura padrao da barra de energia (`EnergyInfoArea`).
pub const ENERGY_DEFAULT_WIDTH: i32 = 6;
/// Altura padrao da barra de energia (`EnergyInfoArea`).
pub const ENERGY_DEFAULT_HEIGHT: i32 = 62;
/// Lado do tile do sprite de fluido (`FluidTankRenderer.TEXTURE_SIZE`).
pub const FLUID_TEXTURE_SIZE: i32 = 16;
/// Altura minima desenhada de um tanque com fluido (`MIN_FLUID_HEIGHT`).
pub const FLUID_MIN_HEIGHT: i32 = 1;
/// Milissegundos por balde (`FluidType.BUCKET_VOLUME`).
pub const BUCKET_VOLUME: u64 = 1000;
/// Id do fluido vazio (`Fluids.EMPTY`).
const EMPTY_FLUID_ID: &str = "minecraft:empty";
/// Passo entre os itens falsos desenhados no tooltip (`RenderScreenTooltips`).
const TOOLTIP_ITEM_STEP: f32 = 16.0;
/// Posicao do primeiro item falso no tooltip (`RenderScreenTooltips`).
const TOOLTIP_ITEM_START: f32 = 7.0;

/// `renderer/InfoArea.java`: retangulo `[x, y, width, height]` em pixels de GUI.
///
/// No Java `InfoArea` estende `GuiGraphicsExtractor` e `draw` e vazio (no-op);
/// aqui e um tipo de dados com `InfoArea::draw` tambem vazio, e o desenho de
/// um addon recebe `&mut dyn DrawContext` no seu proprio metodo.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InfoArea {
    area: [f32; 4],
}

impl InfoArea {
    /// `new InfoArea(x, y, width, height)`.
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            area: [x, y, width, height],
        }
    }

    /// `new InfoArea(area)` a partir de `[x, y, width, height]`.
    pub const fn from_rect(area: [f32; 4]) -> Self {
        Self { area }
    }

    /// `[x, y, width, height]` do retangulo (`ScreenRectangle`).
    pub const fn area(&self) -> [f32; 4] {
        self.area
    }

    /// `area.x()`.
    pub const fn x(&self) -> f32 {
        self.area[0]
    }

    /// `area.y()`.
    pub const fn y(&self) -> f32 {
        self.area[1]
    }

    /// `area.width()`.
    pub const fn width(&self) -> f32 {
        self.area[2]
    }

    /// `area.height()`.
    pub const fn height(&self) -> f32 {
        self.area[3]
    }

    /// `area.right()`.
    pub const fn right(&self) -> f32 {
        self.area[0] + self.area[2]
    }

    /// `area.bottom()`.
    pub const fn bottom(&self) -> f32 {
        self.area[1] + self.area[3]
    }

    /// `area.containsPoint(x, y)`: `at` em pixels de GUI.
    pub fn contains(&self, at: [f32; 2]) -> bool {
        at[0] >= self.area[0]
            && at[0] < self.right()
            && at[1] >= self.area[1]
            && at[1] < self.bottom()
    }

    /// `InfoArea.draw(GuiGraphicsExtractor)`: vazio no Java (no-op).
    pub fn draw(_draw: &mut dyn DrawContext) {}
}

/// `renderer/EnergyInfoArea.java`: barra vertical (ou horizontal) de energia.
///
/// O `stored`/`capacity` vem dos data slots da maquina no cliente (ver o doc do
/// modulo para o mapeamento do `EnergyHandler` do Java).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnergyInfoArea {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    stored: i32,
    capacity: i32,
}

impl EnergyInfoArea {
    /// `new EnergyInfoArea(xMin, yMin, energy)` com o tamanho padrao 6x62.
    pub const fn new(x: i32, y: i32, stored: i32, capacity: i32) -> Self {
        Self {
            x,
            y,
            width: ENERGY_DEFAULT_WIDTH,
            height: ENERGY_DEFAULT_HEIGHT,
            stored,
            capacity,
        }
    }

    /// `new EnergyInfoArea(xMin, yMin, energy, width, height)`.
    pub const fn with_size(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        stored: i32,
        capacity: i32,
    ) -> Self {
        Self {
            x,
            y,
            width,
            height,
            stored,
            capacity,
        }
    }

    /// X da barra em pixels de GUI.
    pub const fn x(&self) -> i32 {
        self.x
    }

    /// Y da barra em pixels de GUI.
    pub const fn y(&self) -> i32 {
        self.y
    }

    /// Largura da barra.
    pub const fn width(&self) -> i32 {
        self.width
    }

    /// Altura da barra.
    pub const fn height(&self) -> i32 {
        self.height
    }

    /// O retangulo da area (`InfoArea`).
    pub const fn info_area(&self) -> InfoArea {
        InfoArea::new(self.x as f32, self.y as f32, self.width as f32, self.height as f32)
    }

    /// Se `at` (pixels de GUI) esta sobre a barra.
    pub fn contains(&self, at: [f32; 2]) -> bool {
        self.info_area().contains(at)
    }

    /// `getStored()`: energia guardada (`energy.getAmountAsInt()`).
    pub const fn get_stored(&self) -> i32 {
        self.stored
    }

    /// `getCapacity()`: capacidade (`energy.getCapacityAsInt()`).
    pub const fn get_capacity(&self) -> i32 {
        self.capacity
    }

    /// Atualiza os valores sincronizados (data slots da maquina).
    pub fn set_energy(&mut self, stored: i32, capacity: i32) {
        self.stored = stored;
        self.capacity = capacity;
    }

    /// Atualiza so a energia guardada.
    pub fn set_stored(&mut self, stored: i32) {
        self.stored = stored;
    }

    /// Atualiza so a capacidade.
    pub fn set_capacity(&mut self, capacity: i32) {
        self.capacity = capacity;
    }

    /// `getPercentage()`: `stored / capacity`, ou `0.0` se `capacity <= 0`.
    pub fn get_percentage(&self) -> f32 {
        if self.capacity > 0 {
            self.stored as f32 / self.capacity as f32
        } else {
            0.0
        }
    }

    /// `isFull()`: `stored >= capacity`.
    pub const fn is_full(&self) -> bool {
        self.stored >= self.capacity
    }

    /// `isEmpty()`: `stored <= 0`.
    pub const fn is_empty(&self) -> bool {
        self.stored <= 0
    }

    /// `getTooltips()`: `"{stored} / {capacity} FE"`.
    pub fn get_tooltips(&self) -> Vec<Text> {
        vec![Text::literal(format!(
            "{} / {} FE",
            self.stored, self.capacity
        ))]
    }

    /// `render(GuiGraphicsExtractor)`: preenche de baixo para cima a fracao
    /// `stored / capacity` da barra com `ENERGY_FILL_COLOR`.
    ///
    /// Diferenca do motor: com `stored < 0` o Java desenharia a barra invertida
    /// (altura negativa) e o Horizon descarta a inversao em um eixo; um handler
    /// real nunca devolve valor negativo. `stored > capacity` desenha acima do
    /// topo da barra, como no Java.
    pub fn render(&self, draw: &mut dyn DrawContext) {
        if self.capacity > 0 {
            let stored_height =
                (self.height as f32 * (self.stored as f32 / self.capacity as f32)) as i32;
            draw.fill_gradient(
                [
                    self.x as f32,
                    (self.y + (self.height - stored_height)) as f32,
                    self.width as f32,
                    stored_height as f32,
                ],
                ENERGY_FILL_COLOR,
                ENERGY_FILL_COLOR,
            );
        }
    }

    /// `renderHorizontal(GuiGraphicsExtractor)`: preenche da esquerda para a
    /// direita a fracao `stored / capacity` da barra.
    pub fn render_horizontal(&self, draw: &mut dyn DrawContext) {
        if self.capacity > 0 {
            let filled_width =
                (self.width as f32 * (self.stored as f32 / self.capacity as f32)) as i32;
            draw.fill_gradient(
                [
                    self.x as f32,
                    self.y as f32,
                    filled_width as f32,
                    self.height as f32,
                ],
                ENERGY_FILL_COLOR,
                ENERGY_FILL_COLOR,
            );
        }
    }
}

/// Modo do tooltip do `FluidTankRenderer` (`TooltipMode` do Java).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TooltipMode {
    /// Nome do fluido + `"%s mb"`.
    ShowAmount,
    /// Nome do fluido + `"%s / %s mb"` (quantidade e capacidade).
    ShowAmountAndCapacity,
    /// So o nome do fluido (listas de itens).
    ItemList,
}

/// `renderer/FluidTankRenderer.java`: tanque de fluido desenhado em tiles de
/// 16x16 de baixo para cima, com tooltip de quantidade/capacidade.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FluidTankRenderer {
    capacity: u64,
    tooltip_mode: TooltipMode,
    width: i32,
    height: i32,
}

impl FluidTankRenderer {
    /// `new FluidTankRenderer(capacity, showCapacity, width, height)`.
    ///
    /// Panica com `capacity`, `width` ou `height` <= 0, como os
    /// `Preconditions.checkArgument` do Java.
    pub fn new(capacity: u64, show_capacity: bool, width: i32, height: i32) -> Self {
        let tooltip_mode = if show_capacity {
            TooltipMode::ShowAmountAndCapacity
        } else {
            TooltipMode::ShowAmount
        };
        Self::with_tooltip_mode(capacity, tooltip_mode, width, height)
    }

    /// `new FluidTankRenderer(capacity, tooltipMode, width, height)`.
    ///
    /// Panica com `capacity`, `width` ou `height` <= 0, como os
    /// `Preconditions.checkArgument` do Java.
    pub fn with_tooltip_mode(
        capacity: u64,
        tooltip_mode: TooltipMode,
        width: i32,
        height: i32,
    ) -> Self {
        assert!(capacity > 0, "capacity must be > 0");
        assert!(width > 0, "width must be > 0");
        assert!(height > 0, "height must be > 0");
        Self {
            capacity,
            tooltip_mode,
            width,
            height,
        }
    }

    /// Capacidade do tanque em mB.
    pub const fn capacity(&self) -> u64 {
        self.capacity
    }

    /// Modo do tooltip.
    pub const fn tooltip_mode(&self) -> TooltipMode {
        self.tooltip_mode
    }

    /// Largura do tanque em pixels de GUI.
    pub const fn width(&self) -> i32 {
        self.width
    }

    /// Altura do tanque em pixels de GUI.
    pub const fn height(&self) -> i32 {
        self.height
    }

    /// `getWidth()`.
    pub const fn get_width(&self) -> i32 {
        self.width
    }

    /// `getHeight()`.
    pub const fn get_height(&self) -> i32 {
        self.height
    }

    /// `render(GuiGraphicsExtractor, x, y, fluidStack)`: desenha o fluido com o
    /// canto superior esquerdo em `(x, y)` (pixels de GUI).
    ///
    /// `host` resolve o id do fluido (`FluidKey::id`); o sprite still e o tint
    /// vem de `DrawContext::fluid`.
    pub fn render(
        &self,
        host: &dyn Host,
        draw: &mut dyn DrawContext,
        x: i32,
        y: i32,
        fluid_stack: &FluidStack,
    ) {
        let pushed = draw.push_translation();
        if pushed {
            let _ = draw.translate([x as f32, y as f32]);
        }
        self.draw_fluid(host, draw, self.width, self.height, fluid_stack);
        if pushed {
            let _ = draw.pop_translation();
        }
    }

    fn draw_fluid(
        &self,
        host: &dyn Host,
        draw: &mut dyn DrawContext,
        width: i32,
        height: i32,
        fluid_stack: &FluidStack,
    ) {
        let Some(fluid_id) = fluid_id(host, fluid_stack) else {
            return;
        };

        let amount = fluid_stack.amount as u64;
        let mut scaled_amount = (amount * height as u64) / self.capacity;

        if amount > 0 && scaled_amount < FLUID_MIN_HEIGHT as u64 {
            scaled_amount = FLUID_MIN_HEIGHT as u64;
        }
        if scaled_amount > height as u64 {
            scaled_amount = height as u64;
        }

        self.draw_tiled_sprite(draw, width, height, &fluid_id, scaled_amount);
    }

    fn draw_tiled_sprite(
        &self,
        draw: &mut dyn DrawContext,
        tiled_width: i32,
        tiled_height: i32,
        fluid_id: &str,
        scaled_amount: u64,
    ) {
        let x_tile_count = tiled_width / FLUID_TEXTURE_SIZE;
        let x_remainder = tiled_width - (x_tile_count * FLUID_TEXTURE_SIZE);
        let y_tile_count = (scaled_amount / FLUID_TEXTURE_SIZE as u64) as i32;
        let y_remainder =
            (scaled_amount - (y_tile_count as u64) * FLUID_TEXTURE_SIZE as u64) as i32;

        let y_start = tiled_height;

        for x_tile in 0..=x_tile_count {
            for y_tile in 0..=y_tile_count {
                let width = if x_tile == x_tile_count {
                    x_remainder
                } else {
                    FLUID_TEXTURE_SIZE
                };
                let height = if y_tile == y_tile_count {
                    y_remainder
                } else {
                    FLUID_TEXTURE_SIZE
                };
                let x = x_tile * FLUID_TEXTURE_SIZE;
                let y = y_start - ((y_tile + 1) * FLUID_TEXTURE_SIZE);
                if width > 0 && height > 0 {
                    let mask_top = FLUID_TEXTURE_SIZE - height;
                    let mask_right = FLUID_TEXTURE_SIZE - width;
                    draw_texture_with_masking(draw, x, y, fluid_id, mask_top, mask_right);
                }
            }
        }
    }

    /// `getTooltip(fluidStack, tooltipFlag)`: nome do fluido e, conforme o
    /// `TooltipMode`, a quantidade (`"%s mb"`) ou quantidade e capacidade
    /// (`"%s / %s mb"`), em cinza; tanque vazio mostra `"Empty"` e
    /// `"0 / {capacity} mb"`.
    ///
    /// `host` da o nome do fluido (`DrawClientHost::fluid_name`); os numeros sao
    /// formatados como `NumberFormat.getIntegerInstance()` do Java (agrupamento
    /// com `,`).
    pub fn get_tooltip(&self, host: &dyn ClientHost, fluid_stack: &FluidStack) -> Vec<Text> {
        let mut tooltip = Vec::new();

        let Some(id) = fluid_id(host, fluid_stack) else {
            tooltip.push(Text::literal("Empty"));
            tooltip.push(gray(Text::translate(
                "infinity_nexus_core.tooltip.liquid.amount.with.capacity",
                vec![
                    Text::literal(format_integer(0)),
                    Text::literal(format_integer(self.capacity)),
                ],
            )));
            return tooltip;
        };

        tooltip.push(Text::literal(host.fluid_name(&id)));

        let amount = fluid_stack.amount as u64;
        let milli_buckets = (amount * 1000) / BUCKET_VOLUME;

        match self.tooltip_mode {
            TooltipMode::ShowAmountAndCapacity => tooltip.push(gray(Text::translate(
                "infinity_nexus_core.tooltip.liquid.amount.with.capacity",
                vec![
                    Text::literal(format_integer(milli_buckets)),
                    Text::literal(format_integer(self.capacity)),
                ],
            ))),
            TooltipMode::ShowAmount => tooltip.push(gray(Text::translate(
                "infinity_nexus_core.tooltip.liquid.amount",
                vec![Text::literal(format_integer(milli_buckets))],
            ))),
            TooltipMode::ItemList => {}
        }

        tooltip
    }
}

/// `drawTextureWithMasking`: recorta o tile de 16x16 para a parte visivel
/// (tira `mask_right` colunas da direita e `mask_top` linhas de cima) e desenha
/// o sprite do fluido na posicao original do tile.
fn draw_texture_with_masking(
    draw: &mut dyn DrawContext,
    x_coord: i32,
    y_coord: i32,
    fluid_id: &str,
    mask_top: i32,
    mask_right: i32,
) {
    let width = FLUID_TEXTURE_SIZE - mask_right;
    let height = FLUID_TEXTURE_SIZE - mask_top;
    if width <= 0 || height <= 0 {
        return;
    }
    let dx = x_coord as f32;
    let dy = (y_coord + mask_top) as f32;
    if draw
        .push_clip([dx, dy, width as f32, height as f32])
        .is_ok()
    {
        draw.fluid(fluid_id, [dx, y_coord as f32], FLUID_TEXTURE_SIZE as f32);
        let _ = draw.pop_clip();
    }
}

/// Id do fluido de `fluid_stack`, ou `None` para fluido vazio
/// (`Fluids.EMPTY`), nao resolvido, ou sem registro disponivel.
fn fluid_id(host: &dyn Host, fluid_stack: &FluidStack) -> Option<String> {
    let id = fluid_stack.key()?.id(host);
    (!id.is_empty() && id != EMPTY_FLUID_ID).then_some(id)
}

/// Texto em cinza (`ChatFormatting.GRAY`).
fn gray(text: Text) -> Text {
    let mut style = TextStyle::default();
    style.color = Some("gray".into());
    text.with_style(style)
}

/// `NumberFormat.getIntegerInstance().format(value)`: agrupamento de milhar com
/// `,` (o locale `en_us` do jogo).
fn format_integer(value: u64) -> String {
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

/// `RenderScreenTooltips.renderComponentSlotTooltip(guiGraphicsExtractor,
/// texture, x, y, uOffset, vOffset, uWidth, vHeight)`.
///
/// Recorta `[u, v, width, height]` da textura/sprite `texture` e desenha em
/// `(x, y)` com o mesmo tamanho (`DrawContext::sprite`); `false` quando o
/// sprite nao existe.
pub fn render_component_slot_tooltip(
    draw: &mut dyn DrawContext,
    texture: &str,
    x: f32,
    y: f32,
    u: f32,
    v: f32,
    width: f32,
    height: f32,
) -> bool {
    draw.sprite(
        texture,
        [u, v, width, height],
        [x, y, width, height],
        None,
    )
}

/// `RenderScreenTooltips.renderComponentSlotTooltip(..., imgWidthSize,
/// imgHeightSize)`: no Java os dois ultimos argumentos sao o tamanho total da
/// textura, usados para calcular as UVs; no Horizon o sprite conhece o proprio
/// tamanho, entao sao ignorados.
#[allow(clippy::too_many_arguments)]
pub fn render_component_slot_tooltip_with_texture_size(
    draw: &mut dyn DrawContext,
    texture: &str,
    x: f32,
    y: f32,
    u: f32,
    v: f32,
    width: f32,
    height: f32,
    _texture_width: i32,
    _texture_height: i32,
) -> bool {
    render_component_slot_tooltip(draw, texture, x, y, u, v, width, height)
}

/// Desenha um tooltip vanilla com `lines` no cursor `mouse` (pixels absolutos
/// de GUI, como `ClientInputClientHost::cursor`).
///
/// `renderTooltipArea`/`render*SlotTooltipAndItems` do Java posicionam o
/// tooltip em `(mouseX - x, mouseY - y)` dentro da pose traduzida por
/// `(x, y)` (o canto do painel), o que da o cursor em pixels absolutos; no
/// Horizon o desenho ja e em pixels absolutos.
pub fn render_tooltip_area(
    draw: &mut dyn DrawContext,
    lines: &[Text],
    mouse: [f32; 2],
) -> Result<(), TextFormError> {
    draw.gui_tooltip(lines, mouse)
}

/// `RenderScreenTooltips.renderUpgradeSlotTooltipAndItems`: tooltip
/// `tooltip.infinity_nexus_core.upgrades` no cursor e, a partir de
/// `mouse[0] + 7`, um icone de cada upgrade (speed, strength, muffler, pusher)
/// a cada 16 pixels.
pub fn render_upgrade_slot_tooltip_and_items(
    host: &dyn Host,
    draw: &mut dyn DrawContext,
    mouse: [f32; 2],
) -> Result<(), TextFormError> {
    let result = draw.gui_tooltip(
        &[Text::translate("tooltip.infinity_nexus_core.upgrades", Vec::new())],
        mouse,
    );
    draw_item_row(
        host,
        draw,
        mouse,
        &[
            content::SPEED_UPGRADE,
            content::STRENGTH_UPGRADE,
            content::MUFFLER_UPGRADE,
            content::PUSHER_UPGRADE,
        ],
    );
    result
}

/// `RenderScreenTooltips.renderComponentSlotTooltipAndItems`: tooltip
/// `tooltip.infinity_nexus_core.component` no cursor e um icone de cada
/// componente (redstone, basic, reinforced, logic, advanced, refined,
/// integral, infinity, ancestral) a cada 16 pixels a partir de `mouse[0] + 7`.
pub fn render_component_slot_tooltip_and_items(
    host: &dyn Host,
    draw: &mut dyn DrawContext,
    mouse: [f32; 2],
) -> Result<(), TextFormError> {
    let result = draw.gui_tooltip(
        &[Text::translate("tooltip.infinity_nexus_core.component", Vec::new())],
        mouse,
    );
    draw_item_row(
        host,
        draw,
        mouse,
        &[
            content::REDSTONE_COMPONENT,
            content::BASIC_COMPONENT,
            content::REINFORCED_COMPONENT,
            content::LOGIC_COMPONENT,
            content::ADVANCED_COMPONENT,
            content::REFINED_COMPONENT,
            content::INTEGRAL_COMPONENT,
            content::INFINITY_COMPONENT,
            content::ANCESTRAL_COMPONENT,
        ],
    );
    result
}

/// `RenderScreenTooltips.renderLinkToolSlotTooltipAndItem`: tooltip
/// `tooltip.infinity_nexus_core.linking` no cursor e os mesmos icones de
/// upgrade do tooltip de upgrade (lista do Java, mantida).
pub fn render_link_slot_tooltip_and_items(
    host: &dyn Host,
    draw: &mut dyn DrawContext,
    mouse: [f32; 2],
) -> Result<(), TextFormError> {
    let result = draw.gui_tooltip(
        &[Text::translate("tooltip.infinity_nexus_core.linking", Vec::new())],
        mouse,
    );
    draw_item_row(
        host,
        draw,
        mouse,
        &[
            content::SPEED_UPGRADE,
            content::STRENGTH_UPGRADE,
            content::MUFFLER_UPGRADE,
            content::PUSHER_UPGRADE,
        ],
    );
    result
}

/// Desenha os icones dos itens `ids` a partir de `mouse[0] + 7`, `mouse[1]`,
/// avancando 16 pixels por item (`fakeItem` do Java).
fn draw_item_row(host: &dyn Host, draw: &mut dyn DrawContext, mouse: [f32; 2], ids: &[&str]) {
    let mut pos = TOOLTIP_ITEM_START;
    for id in ids {
        if let Some(item) = resolve_item_key(host, id) {
            draw.item(item, [mouse[0] + pos, mouse[1]], 16.0);
        }
        pos += TOOLTIP_ITEM_STEP;
    }
}
