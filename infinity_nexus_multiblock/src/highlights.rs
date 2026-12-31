//! Destaques temporarios no mundo do cliente (`MultiblockBlockedHighlights`
//! do Java, 9.34/9.35; `MultiblockBoosterHighlights`, 9.36).
//!
//! O cliente guarda os destaques por `(dimensao, controlador)` com um prazo
//! em milissegundos. O relogio do Java e' `System.currentTimeMillis()`; aqui
//! usamos `ClientHost::millis()` (`Util.getMillis`, relogio monotono do jogo
//! em ms), equivalente para expiracao/animacao sem depender do relogio do
//! host no wasm. A expiracao e' `agora >= expiraEm`, como no Java; posicoes de chunks
//! carregados cujo bloco virou substituivel sao descartadas na leitura e o
//! destaque e' removido quando nao sobra nenhuma.
//!
//! O Java submete todas as celulas sem teto no `SubmitCustomGeometryEvent`
//! (buffers dinamicos). No Horizon o `WorldDrawContext` tem capacidade fixa
//! por view (`WorldDrawContext::usage()`), entao a submissao usa o orcamento
//! restante (6 quads + 12 linhas por celula), em lotes de
//! `HIGHLIGHT_BATCH_CELLS`; se a view nao comportar tudo, o excedente e'
//! truncado e registrado em log (`[API]`).

use std::sync::Mutex;

use mod_api::{
    ClientHost, Host, RenderLevelStage, StructureRotation, WorldDepth, WorldDrawContext,
    WorldDrawUsage, WorldLine, WorldQuad,
};

use crate::definitions::types::MultiblockDefinition;
use crate::query::{BlockQuery, HostWorld};

/// Cores de `MultiblockPreviewRenderer` (0xAARRGGBB).
pub const BLOCKED_FILL: u32 = 0x4D_E5_39_35;
pub const BLOCKED_LINE: u32 = 0xDD_FF_5A_50;
pub const BOOSTER_FILL: u32 = 0x40_FF_C1_07;
pub const BOOSTER_LINE: u32 = 0xDD_FF_D5_4A;
/// `MultiblockPreviewRenderer.LINE_WIDTH` (pixels).
pub const LINE_WIDTH: f32 = 2.0;

/// Celulas por lote submetido ao `WorldDrawContext` (o Java submete todas de
/// uma vez; lotes mantem o custo de cada submissao limitado). O total continua
/// limitado pelo orcamento de `WorldDrawContext::usage()`.
pub const HIGHLIGHT_BATCH_CELLS: usize = 128;

/// Uma entrada de `MultiblockBlockedHighlights.Highlight`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockedHighlight {
    pub dimension: String,
    pub controller: [i32; 3],
    pub positions: Vec<[i32; 3]>,
    pub expires_at: i64,
}

/// Lista de destaques (equivalente ao `HIGHLIGHTS` estatico do Java).
#[derive(Clone, Debug, Default)]
pub struct BlockedHighlights {
    entries: Vec<BlockedHighlight>,
}

impl BlockedHighlights {
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// `MultiblockBlockedHighlights.add`: substitui o destaque do mesmo
    /// `(dimensao, controlador)`, ignora lista vazia e expira em
    /// `agora + max(0, duracao)`. Guarda todas as posicoes (`List.copyOf`);
    /// o corte de 512 fica no payload (`MultiblockBlockedHighlightPayload`).
    pub fn add(
        &mut self,
        dimension: &str,
        controller: [i32; 3],
        positions: &[[i32; 3]],
        duration_millis: i64,
        now_millis: i64,
    ) {
        self.entries.retain(|highlight| {
            !(highlight.dimension == dimension && highlight.controller == controller)
        });
        if positions.is_empty() {
            return;
        }
        let expires_at = now_millis.saturating_add(duration_millis.max(0));
        self.entries.push(BlockedHighlight {
            dimension: dimension.to_string(),
            controller,
            positions: positions.to_vec(),
            expires_at,
        });
    }

    /// `MultiblockBlockedHighlights.active`: remove destaques expirados, filtra
    /// pela dimensao, descarta posicoes de chunks carregados cujo bloco aceita
    /// substituicao, compacta a entrada quando muda e remove se sobrar vazio.
    pub fn active(
        &mut self,
        dimension: &str,
        now_millis: i64,
        is_loaded: impl Fn([i32; 3]) -> bool,
        is_replaceable: impl Fn([i32; 3]) -> bool,
    ) -> Vec<[i32; 3]> {
        let mut result = Vec::new();
        let mut index = 0;
        while index < self.entries.len() {
            if now_millis >= self.entries[index].expires_at {
                self.entries.remove(index);
                continue;
            }
            if self.entries[index].dimension != dimension {
                index += 1;
                continue;
            }
            let remaining: Vec<[i32; 3]> = self.entries[index]
                .positions
                .iter()
                .copied()
                .filter(|pos| !is_loaded(*pos) || !is_replaceable(*pos))
                .collect();
            if remaining.is_empty() {
                self.entries.remove(index);
                continue;
            }
            if remaining.len() != self.entries[index].positions.len() {
                self.entries[index].positions = remaining.clone();
            }
            result.extend(remaining);
            index += 1;
        }
        result
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn entries(&self) -> &[BlockedHighlight] {
        &self.entries
    }
}

/// Uma entrada de `MultiblockBoosterHighlights.Highlight`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoosterHighlight {
    pub dimension: String,
    pub controller: [i32; 3],
    pub positions: Vec<[i32; 3]>,
    pub expires_at: i64,
}

/// Lista de destaques de boosters (equivalente ao `HIGHLIGHTS` estatico do
/// `MultiblockBoosterHighlights`).
#[derive(Clone, Debug, Default)]
pub struct BoosterHighlights {
    entries: Vec<BoosterHighlight>,
}

impl BoosterHighlights {
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// `MultiblockBoosterHighlights.add`: substitui o destaque do mesmo
    /// `(dimensao, controlador)`, ignora lista vazia e expira em
    /// `agora + max(0, duracao)`. O `BoosterHighlightPayload` do Java limita a
    /// 512 no construtor; o destaque local (`highlightBoosters`) e o request do
    /// servidor usam `upgradeMembers` sem corte adicional, como no Java.
    pub fn add(
        &mut self,
        dimension: &str,
        controller: [i32; 3],
        positions: &[[i32; 3]],
        duration_millis: i64,
        now_millis: i64,
    ) {
        self.entries.retain(|highlight| {
            !(highlight.dimension == dimension && highlight.controller == controller)
        });
        if positions.is_empty() {
            return;
        }
        let expires_at = now_millis.saturating_add(duration_millis.max(0));
        self.entries.push(BoosterHighlight {
            dimension: dimension.to_string(),
            controller,
            positions: positions.to_vec(),
            expires_at,
        });
    }

    /// `MultiblockBoosterHighlights.active`: remove so os destaques expirados
    /// (`agora >= expiraEm`), filtra pela dimensao e devolve as posicoes que
    /// estao em chunks carregados (`level.hasChunkAt`). Nao filtra por estado
    /// do bloco, nao compacta nem remove a entrada quando posicoes ficam de
    /// fora; ela so sai ao expirar ou no `clear`.
    pub fn active(
        &mut self,
        dimension: &str,
        now_millis: i64,
        is_loaded: impl Fn([i32; 3]) -> bool,
    ) -> Vec<[i32; 3]> {
        let mut result = Vec::new();
        let mut index = 0;
        while index < self.entries.len() {
            if now_millis >= self.entries[index].expires_at {
                self.entries.remove(index);
                continue;
            }
            if self.entries[index].dimension != dimension {
                index += 1;
                continue;
            }
            for &pos in &self.entries[index].positions {
                if is_loaded(pos) {
                    result.push(pos);
                }
            }
            index += 1;
        }
        result
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn entries(&self) -> &[BoosterHighlight] {
        &self.entries
    }
}

static BLOCKED: Mutex<BlockedHighlights> = Mutex::new(BlockedHighlights::new());

fn locked_blocked() -> std::sync::MutexGuard<'static, BlockedHighlights> {
    BLOCKED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `MultiblockBlockedHighlights.add` no estado global do cliente.
pub fn add_blocked(
    dimension: &str,
    controller: [i32; 3],
    positions: &[[i32; 3]],
    duration_millis: i64,
    now_millis: i64,
) {
    locked_blocked().add(dimension, controller, positions, duration_millis, now_millis);
}

/// `MultiblockBlockedHighlights.active(level)` usando o nivel do cliente.
/// Sem nivel (fora do mundo) devolve vazio sem tocar nos destaques, como o
/// Java ficaria sem `ClientLevel`.
pub fn active_blocked(host: &dyn Host, dimension: &str, now_millis: i64) -> Vec<[i32; 3]> {
    let Some(level) = host.level(dimension) else {
        return Vec::new();
    };
    let query = HostWorld::new(host, level, dimension);
    locked_blocked().active(
        dimension,
        now_millis,
        |pos| query.is_loaded(pos),
        |pos| match query.block_state(pos) {
            Some(state) => query.replaceable(state).unwrap_or(false),
            // `getBlockState` de um chunk carregado sempre devolve estado no
            // Java; sem estado aqui tratamos como substituivel (ar/void_air).
            None => true,
        },
    )
}

/// `MultiblockBlockedHighlights.clear`.
pub fn clear_blocked() {
    locked_blocked().clear();
}

/// Leitura do estado global (testes).
pub fn blocked_snapshot() -> Vec<BlockedHighlight> {
    locked_blocked().entries.clone()
}

/// Limpa o estado global (testes).
pub fn clear_blocked_for_test() {
    locked_blocked().clear();
}

static BOOSTERS: Mutex<BoosterHighlights> = Mutex::new(BoosterHighlights::new());

fn locked_boosters() -> std::sync::MutexGuard<'static, BoosterHighlights> {
    BOOSTERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `MultiblockBoosterHighlights.add` no estado global do cliente.
pub fn add_booster(
    dimension: &str,
    controller: [i32; 3],
    positions: &[[i32; 3]],
    duration_millis: i64,
    now_millis: i64,
) {
    locked_boosters().add(dimension, controller, positions, duration_millis, now_millis);
}

/// `multiblock.upgradeMembers` (`MultiblockDefinition.upgradeMembers`) para o
/// destaque de boosters; `None` quando a definicao nao tem upgrades, caso em
/// que o Java nao mostra nem pede destaque.
pub fn booster_positions(
    definition: &MultiblockDefinition,
    controller: [i32; 3],
    rotation: StructureRotation,
) -> Option<Vec<[i32; 3]>> {
    if definition.upgrades.is_empty() {
        return None;
    }
    Some(definition.upgrade_members(controller, rotation))
}

/// `MultiblockScreen.highlightBoosters`: acrescenta o destaque local com
/// `BoosterHighlightPayload.DURATION_MILLIS` (10 s). Retorna `false` sem
/// upgrades (o Java sai antes de adicionar).
pub fn add_booster_for_definition(
    dimension: &str,
    controller: [i32; 3],
    definition: &MultiblockDefinition,
    rotation: StructureRotation,
    now_millis: i64,
) -> bool {
    let Some(positions) = booster_positions(definition, controller, rotation) else {
        return false;
    };
    add_booster(
        dimension,
        controller,
        &positions,
        crate::network::BOOSTER_HIGHLIGHT_DURATION_MILLIS,
        now_millis,
    );
    true
}

/// `MultiblockBoosterHighlights.active(level)` usando o nivel do cliente.
/// Sem nivel (fora do mundo) devolve vazio sem tocar nos destaques.
pub fn active_boosters(host: &dyn Host, dimension: &str, now_millis: i64) -> Vec<[i32; 3]> {
    let Some(level) = host.level(dimension) else {
        return Vec::new();
    };
    let query = HostWorld::new(host, level, dimension);
    locked_boosters().active(dimension, now_millis, |pos| query.is_loaded(pos))
}

/// `MultiblockBoosterHighlights.clear`.
pub fn clear_boosters() {
    locked_boosters().clear();
}

/// Leitura do estado global de boosters (testes).
pub fn booster_snapshot() -> Vec<BoosterHighlight> {
    locked_boosters().entries.clone()
}

/// Limpa o estado global de boosters (testes).
pub fn clear_boosters_for_test() {
    locked_boosters().clear();
}

/// Remove so a entrada de `(dimension, controller)` dos boosters (testes).
#[cfg(test)]
pub fn remove_booster_for_test(dimension: &str, controller: [i32; 3]) {
    locked_boosters()
        .entries
        .retain(|entry| entry.dimension != dimension || entry.controller != controller);
}

/// `MultiblockPreviewRenderer.renderFill`: as 6 faces de um bloco em
/// `pos + 0.002 .. pos + 0.998`, no espaco do mundo (o `WorldQuad` do Horizon
/// nao subtrai a camera; os cantos sao os do Java antes do `- camera`).
pub fn fill_quads_for_cell(
    pos: [i32; 3],
    color: u32,
    depth: WorldDepth,
) -> [WorldQuad; 6] {
    let x0 = f64::from(pos[0]) + 0.002;
    let y0 = f64::from(pos[1]) + 0.002;
    let z0 = f64::from(pos[2]) + 0.002;
    let x1 = f64::from(pos[0]) + 0.998;
    let y1 = f64::from(pos[1]) + 0.998;
    let z1 = f64::from(pos[2]) + 0.998;
    [
        WorldQuad::new(
            [[x0, y0, z0], [x0, y0, z1], [x1, y0, z1], [x1, y0, z0]],
            color,
            depth,
        ),
        WorldQuad::new(
            [[x0, y1, z0], [x1, y1, z0], [x1, y1, z1], [x0, y1, z1]],
            color,
            depth,
        ),
        WorldQuad::new(
            [[x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0]],
            color,
            depth,
        ),
        WorldQuad::new(
            [[x0, y0, z1], [x0, y1, z1], [x1, y1, z1], [x1, y0, z1]],
            color,
            depth,
        ),
        WorldQuad::new(
            [[x0, y0, z0], [x0, y1, z0], [x0, y1, z1], [x0, y0, z1]],
            color,
            depth,
        ),
        WorldQuad::new(
            [[x1, y0, z0], [x1, y0, z1], [x1, y1, z1], [x1, y1, z0]],
            color,
            depth,
        ),
    ]
}

/// `MultiblockPreviewRenderer.renderOutline`: as 12 arestas de um bloco em
/// `pos + 0.003 .. pos + 0.997`, com largura `LINE_WIDTH` no Java.
pub fn outline_lines_for_cell(
    pos: [i32; 3],
    color: u32,
    width: f32,
    depth: WorldDepth,
) -> [WorldLine; 12] {
    let x0 = f64::from(pos[0]) + 0.003;
    let y0 = f64::from(pos[1]) + 0.003;
    let z0 = f64::from(pos[2]) + 0.003;
    let x1 = f64::from(pos[0]) + 0.997;
    let y1 = f64::from(pos[1]) + 0.997;
    let z1 = f64::from(pos[2]) + 0.997;
    [
        WorldLine::new([x0, y0, z0], [x1, y0, z0], color, width, depth),
        WorldLine::new([x1, y0, z0], [x1, y0, z1], color, width, depth),
        WorldLine::new([x1, y0, z1], [x0, y0, z1], color, width, depth),
        WorldLine::new([x0, y0, z1], [x0, y0, z0], color, width, depth),
        WorldLine::new([x0, y1, z0], [x1, y1, z0], color, width, depth),
        WorldLine::new([x1, y1, z0], [x1, y1, z1], color, width, depth),
        WorldLine::new([x1, y1, z1], [x0, y1, z1], color, width, depth),
        WorldLine::new([x0, y1, z1], [x0, y1, z0], color, width, depth),
        WorldLine::new([x0, y0, z0], [x0, y1, z0], color, width, depth),
        WorldLine::new([x1, y0, z0], [x1, y1, z0], color, width, depth),
        WorldLine::new([x1, y0, z1], [x1, y1, z1], color, width, depth),
        WorldLine::new([x0, y0, z1], [x0, y1, z1], color, width, depth),
    ]
}

/// Quads de preenchimento de uma lista de celulas (ordem `renderFill`).
pub fn build_fill_quads(
    positions: &[[i32; 3]],
    color: u32,
    depth: WorldDepth,
) -> Vec<WorldQuad> {
    let mut quads = Vec::with_capacity(positions.len() * 6);
    for &pos in positions {
        quads.extend(fill_quads_for_cell(pos, color, depth));
    }
    quads
}

/// Linhas de contorno de uma lista de celulas (ordem `renderOutline`).
pub fn build_outline_lines(
    positions: &[[i32; 3]],
    color: u32,
    width: f32,
    depth: WorldDepth,
) -> Vec<WorldLine> {
    let mut lines = Vec::with_capacity(positions.len() * 12);
    for &pos in positions {
        lines.extend(outline_lines_for_cell(pos, color, width, depth));
    }
    lines
}

/// Celulas que ainda cabem no orcamento da view: 6 quads e 12 linhas por
/// celula, descontando o que preview/outros mods ja enfileiraram
/// (`WorldDrawContext::usage()`, capacidade fixa que nunca cresce). O Java
/// submete todas as celulas sem limite.
pub fn highlight_cells_within_budget(usage: &WorldDrawUsage) -> usize {
    let quad_cells = usage.quad_capacity.saturating_sub(usage.quads) / 6;
    let line_cells = usage.line_capacity.saturating_sub(usage.lines) / 12;
    quad_cells.min(line_cells) as usize
}

static LAST_HIGHLIGHT_TRUNCATION: Mutex<Option<(usize, usize)>> = Mutex::new(None);

/// Registra o truncamento por capacidade da view so quando o par
/// (cabem, pedidas) muda, para nao poluir o log a cada frame.
fn note_highlight_truncation(allowed: usize, requested: usize) {
    let mut last = LAST_HIGHLIGHT_TRUNCATION
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if *last != Some((allowed, requested)) {
        *last = Some((allowed, requested));
        log::warn!(
            "multiblock highlight truncated to {allowed}/{requested} cells by the fixed view draw capacity"
        );
    }
}

/// Submete preenchimento (quads) e contorno (linhas) de `positions` ao
/// `WorldDrawContext`, em lotes de `HIGHLIGHT_BATCH_CELLS` celulas, limitado
/// ao orcamento restante da view (`highlight_cells_within_budget`). O
/// excedente (quando a capacidade fixa da view e' menor que o total, algo que
/// o Java nao tem) e' truncado e logado uma vez por par (cabem, pedidas). Em
/// recusa (`DrawError`), loga e para.
pub fn submit_highlight_cells(
    draw: &mut dyn WorldDrawContext,
    positions: &[[i32; 3]],
    fill: u32,
    line: u32,
    line_width: f32,
    depth: WorldDepth,
) {
    if positions.is_empty() {
        return;
    }
    let allowed = positions
        .len()
        .min(highlight_cells_within_budget(&draw.usage()));
    if allowed < positions.len() {
        note_highlight_truncation(allowed, positions.len());
    }
    for chunk in positions[..allowed].chunks(HIGHLIGHT_BATCH_CELLS) {
        let quads = build_fill_quads(chunk, fill, depth);
        if let Err(error) = draw.quads(&quads) {
            log::warn!("multiblock highlight fill refused: {error:?}");
            return;
        }
        let lines = build_outline_lines(chunk, line, line_width, depth);
        if let Err(error) = draw.lines(&lines) {
            log::warn!("multiblock highlight outline refused: {error:?}");
            return;
        }
    }
}

/// Desenha os destaques de posicoes bloqueadas com as cores do Java
/// (`BLOCKED_FILL`/`BLOCKED_LINE`, `WorldDepth::Tested` como os
/// `debugQuads`/`linesTranslucent` do `SubmitCustomGeometryEvent`).
pub fn render_blocked(draw: &mut dyn WorldDrawContext, positions: &[[i32; 3]]) {
    if positions.is_empty() {
        return;
    }
    submit_highlight_cells(
        draw,
        positions,
        BLOCKED_FILL,
        BLOCKED_LINE,
        LINE_WIDTH,
        WorldDepth::Tested,
    );
}

/// Desenha os destaques de boosters com as cores do Java
/// (`BOOSTER_FILL`/`BOOSTER_LINE`, `WorldDepth::Tested`).
pub fn render_boosters(draw: &mut dyn WorldDrawContext, positions: &[[i32; 3]]) {
    if positions.is_empty() {
        return;
    }
    submit_highlight_cells(
        draw,
        positions,
        BOOSTER_FILL,
        BOOSTER_LINE,
        LINE_WIDTH,
        WorldDepth::Tested,
    );
}

/// Portao do `onSubmitBlockedHighlights`: so no estagio `AfterLevel` (onde o
/// `SubmitCustomGeometryEvent` roda no Java), com jogador e nivel e sem tela
/// aberta (`minecraft.gui.screen() == null`).
pub fn blocked_highlight_visible(
    stage: RenderLevelStage,
    player_present: bool,
    screen_open: bool,
) -> bool {
    stage == RenderLevelStage::AfterLevel && player_present && !screen_open
}

/// Portao do `onSubmitBoosterHighlights`: so `AfterLevel` com jogador/nivel;
/// o Java NAO fecha o destaque quando ha tela aberta (`screen == null` nao e'
/// exigido) nem por espectador.
pub fn booster_highlight_visible(stage: RenderLevelStage, player_present: bool) -> bool {
    stage == RenderLevelStage::AfterLevel && player_present
}

/// Hook `submit_custom_geometry` (cliente; NeoForge `SubmitCustomGeometryEvent`,
/// despachado pelo Horizon antes do estagio `AfterLevel`): chama
/// `onSubmitBlockedHighlights` e depois `onSubmitBoosterHighlights` do Java
/// (`ClientMultiblockEvents`), nessa ordem. O preview roda antes, no mesmo
/// hook (`preview_render::submit_custom_geometry`). O relogio dos destaques e'
/// `ClientHost::millis()` (`Util.getMillis`), a base mais proxima do
/// `System.currentTimeMillis()` do Java no wasm.
pub fn submit_custom_geometry(host: &dyn ClientHost, draw: &mut dyn WorldDrawContext) {
    let player_present = host.local_player().is_some();
    if !player_present {
        return;
    }
    let dimension = host.dimension();
    let now_millis = crate::network::client_now_millis(host);
    // Como o `SubmitCustomGeometryEvent` do Java roda no passe `AfterLevel`
    // do Horizon, os portoes de estagio sao avaliados com `AfterLevel`.
    if blocked_highlight_visible(
        RenderLevelStage::AfterLevel,
        player_present,
        host.current_screen().is_some(),
    ) {
        let positions = active_blocked(host, dimension, now_millis);
        render_blocked(draw, &positions);
    }
    if booster_highlight_visible(RenderLevelStage::AfterLevel, player_present) {
        let positions = active_boosters(host, dimension, now_millis);
        render_boosters(draw, &positions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_replaces_same_controller_and_ignores_empty_positions() {
        let mut highlights = BlockedHighlights::new();
        highlights.add("minecraft:overworld", [1, 2, 3], &[[4, 5, 6]], 1000, 100);
        assert_eq!(highlights.entries().len(), 1);
        assert_eq!(highlights.entries()[0].expires_at, 1100);

        // Mesmo controlador/dimensao: substitui (inclusive sobra a expiracao).
        highlights.add(
            "minecraft:overworld",
            [1, 2, 3],
            &[[7, 8, 9]],
            500,
            200,
        );
        assert_eq!(highlights.entries().len(), 1);
        assert_eq!(highlights.entries()[0].positions, vec![[7, 8, 9]]);
        assert_eq!(highlights.entries()[0].expires_at, 700);

        // Outro controlador ou lista vazia: a vazia remove o existente.
        highlights.add("minecraft:overworld", [9, 9, 9], &[[1, 1, 1]], 100, 0);
        assert_eq!(highlights.entries().len(), 2);
        highlights.add("minecraft:overworld", [1, 2, 3], &[], 100, 0);
        assert_eq!(highlights.entries().len(), 1);
        assert_eq!(highlights.entries()[0].controller, [9, 9, 9]);

        // Duracao negativa expira imediatamente (`max(0, duration)`).
        highlights.add("minecraft:overworld", [2, 2, 2], &[[3, 3, 3]], -50, 1000);
        assert_eq!(highlights.entries()[1].expires_at, 1000);
    }

    #[test]
    fn add_keeps_all_positions_like_java_raw_add() {
        // O corte de 512 e' do payload (`MultiblockBlockedHighlightPayload`);
        // `MultiblockBlockedHighlights.add` guarda a lista inteira (`List.copyOf`).
        let limit = crate::network::BLOCKED_HIGHLIGHT_MAX_POSITIONS;
        let mut highlights = BlockedHighlights::new();
        let positions: Vec<[i32; 3]> = (0..(limit as i32 + 20))
            .map(|value| [value, 0, 0])
            .collect();
        highlights.add("minecraft:overworld", [0, 0, 0], &positions, 100, 0);
        assert_eq!(highlights.entries()[0].positions.len(), positions.len());
        assert_eq!(highlights.entries()[0].positions, positions);
    }

    #[test]
    fn active_expires_filters_dimension_and_drops_replaceable_positions() {
        let mut highlights = BlockedHighlights::new();
        highlights.add(
            "minecraft:overworld",
            [0, 64, 0],
            &[[1, 64, 0], [2, 64, 0], [3, 64, 0]],
            1000,
            10_000,
        );
        highlights.add("minecraft:the_nether", [0, 64, 0], &[[1, 64, 0]], 1000, 10_000);
        highlights.add("minecraft:overworld", [5, 64, 5], &[[6, 64, 5]], 1000, 0);

        // 10_500: nada expirou (10_000 + 1000). Em overworld:
        //  [1,64,0] carregado e solido -> mantem
        //  [2,64,0] carregado e substituivel -> descarta
        //  [3,64,0] chunk descarregado -> mantem (mesmo sem estado)
        //  [6,64,5] do outro destaque tambem aparece.
        let active = highlights.active(
            "minecraft:overworld",
            10_500,
            |pos| pos != [3, 64, 0],
            |pos| pos == [2, 64, 0] || pos == [6, 64, 5],
        );
        assert_eq!(active, vec![[1, 64, 0], [3, 64, 0]]);
        // A entrada compactada guardou so as posicoes restantes.
        let overworld = highlights
            .entries()
            .iter()
            .find(|entry| entry.controller == [0, 64, 0])
            .expect("destaque principal");
        assert_eq!(overworld.positions, vec![[1, 64, 0], [3, 64, 0]]);
        // O destaque [5,64,5] ficou vazio (unica posicao virou substituivel) e saiu.
        assert!(highlights
            .entries()
            .iter()
            .all(|entry| entry.controller != [5, 64, 5]));
        // O da outra dimensao continua guardado.
        assert!(highlights
            .entries()
            .iter()
            .any(|entry| entry.dimension == "minecraft:the_nether"));

        // 11_000: o destaque principal expira (`>= expiresAt`).
        let active = highlights.active("minecraft:overworld", 11_000, |_| true, |_| false);
        assert!(active.is_empty());
        assert!(highlights
            .entries()
            .iter()
            .all(|entry| entry.dimension != "minecraft:overworld"));
    }

    #[test]
    fn active_keeps_dimension_mismatch_but_removes_expired() {
        let mut highlights = BlockedHighlights::new();
        highlights.add("minecraft:overworld", [0, 0, 0], &[[1, 1, 1]], 100, 0);
        let active = highlights.active("minecraft:the_end", 50, |_| true, |_| false);
        assert!(active.is_empty());
        assert_eq!(highlights.entries().len(), 1);
        // Expirado e' removido mesmo quando a dimensao consultada e' outra.
        let active = highlights.active("minecraft:the_end", 100, |_| true, |_| false);
        assert!(active.is_empty());
        assert!(highlights.entries().is_empty());
    }

    #[test]
    fn client_store_add_snapshot_and_clear() {
        // Chaves unicas para nao depender da ordem/paralelismo dos testes.
        let _global = crate::network::lock_global_client_test();
        add_blocked(
            "infinity_nexus_multiblock:highlights_test_dim",
            [3, 4, 5],
            &[[6, 7, 8]],
            250,
            1000,
        );
        let snapshot = blocked_snapshot();
        let entry = snapshot
            .iter()
            .find(|entry| entry.dimension == "infinity_nexus_multiblock:highlights_test_dim")
            .expect("entrada global do teste");
        assert_eq!(entry.controller, [3, 4, 5]);
        assert_eq!(entry.positions, vec![[6, 7, 8]]);
        assert_eq!(entry.expires_at, 1250);
        // Substituicao no estado global pelo mesmo controller.
        add_blocked(
            "infinity_nexus_multiblock:highlights_test_dim",
            [3, 4, 5],
            &[[9, 9, 9]],
            10,
            2000,
        );
        let snapshot = blocked_snapshot();
        let entries: Vec<_> = snapshot
            .iter()
            .filter(|entry| entry.dimension == "infinity_nexus_multiblock:highlights_test_dim")
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].positions, vec![[9, 9, 9]]);
        assert_eq!(entries[0].expires_at, 2010);
        clear_blocked();
    }

    struct DrawCalls {
        quads: Vec<Vec<WorldQuad>>,
        lines: Vec<Vec<WorldLine>>,
        quad_capacity: u32,
        line_capacity: u32,
        quads_used: u32,
        lines_used: u32,
    }

    impl Default for DrawCalls {
        fn default() -> Self {
            Self {
                quads: Vec::new(),
                lines: Vec::new(),
                quad_capacity: 1_000_000,
                line_capacity: 1_000_000,
                quads_used: 0,
                lines_used: 0,
            }
        }
    }

    impl mod_api::WorldDrawContext for DrawCalls {
        fn quads(&mut self, quads: &[WorldQuad]) -> Result<(), mod_api::DrawError> {
            self.quads_used = self.quads_used.saturating_add(quads.len() as u32);
            self.quads.push(quads.to_vec());
            Ok(())
        }

        fn lines(&mut self, lines: &[WorldLine]) -> Result<(), mod_api::DrawError> {
            self.lines_used = self.lines_used.saturating_add(lines.len() as u32);
            self.lines.push(lines.to_vec());
            Ok(())
        }

        fn usage(&self) -> WorldDrawUsage {
            WorldDrawUsage::new(
                self.lines_used,
                self.line_capacity,
                self.quads_used,
                self.quad_capacity,
                0,
                0,
            )
        }
    }

    #[test]
    fn fill_quads_match_java_bounds_and_faces() {
        let pos = [10, 64, -3];
        let quads = fill_quads_for_cell(pos, BLOCKED_FILL, WorldDepth::Tested);
        assert_eq!(quads.len(), 6);
        for quad in &quads {
            assert_eq!(quad.color, BLOCKED_FILL);
            assert_eq!(quad.depth, WorldDepth::Tested);
            for corner in quad.corners {
                for (axis, value) in corner.into_iter().enumerate() {
                    let base = f64::from(pos[axis]);
                    assert!(
                        value >= base + 0.002 && value <= base + 0.998,
                        "canto fora do bloco: {value}"
                    );
                }
            }
        }
        let x0 = 10.0_f64 + 0.002;
        let y0 = 64.0_f64 + 0.002;
        let z0 = -3.0_f64 + 0.002;
        let x1 = 10.0_f64 + 0.998;
        let y1 = 64.0_f64 + 0.998;
        let z1 = -3.0_f64 + 0.998;
        // Ordem dos cantos igual ao `renderFill` do Java (6 faces).
        assert_eq!(
            quads[0].corners,
            [[x0, y0, z0], [x0, y0, z1], [x1, y0, z1], [x1, y0, z0]]
        );
        assert_eq!(
            quads[1].corners,
            [[x0, y1, z0], [x1, y1, z0], [x1, y1, z1], [x0, y1, z1]]
        );
        assert_eq!(
            quads[2].corners,
            [[x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0]]
        );
        assert_eq!(
            quads[3].corners,
            [[x0, y0, z1], [x0, y1, z1], [x1, y1, z1], [x1, y0, z1]]
        );
        assert_eq!(
            quads[4].corners,
            [[x0, y0, z0], [x0, y1, z0], [x0, y1, z1], [x0, y0, z1]]
        );
        assert_eq!(
            quads[5].corners,
            [[x1, y0, z0], [x1, y0, z1], [x1, y1, z1], [x1, y1, z0]]
        );
    }

    #[test]
    fn outline_lines_match_java_edges_width_and_colors() {
        let pos = [10, 64, -3];
        let lines = outline_lines_for_cell(pos, BLOCKED_LINE, LINE_WIDTH, WorldDepth::Tested);
        assert_eq!(lines.len(), 12);
        let x0 = 10.0_f64 + 0.003;
        let y0 = 64.0_f64 + 0.003;
        let z0 = -3.0_f64 + 0.003;
        let x1 = 10.0_f64 + 0.997;
        let y1 = 64.0_f64 + 0.997;
        let z1 = -3.0_f64 + 0.997;
        let expected = [
            ([x0, y0, z0], [x1, y0, z0]),
            ([x1, y0, z0], [x1, y0, z1]),
            ([x1, y0, z1], [x0, y0, z1]),
            ([x0, y0, z1], [x0, y0, z0]),
            ([x0, y1, z0], [x1, y1, z0]),
            ([x1, y1, z0], [x1, y1, z1]),
            ([x1, y1, z1], [x0, y1, z1]),
            ([x0, y1, z1], [x0, y1, z0]),
            ([x0, y0, z0], [x0, y1, z0]),
            ([x1, y0, z0], [x1, y1, z0]),
            ([x1, y0, z1], [x1, y1, z1]),
            ([x0, y0, z1], [x0, y1, z1]),
        ];
        for (line, (from, to)) in lines.iter().zip(expected) {
            assert_eq!(line.from, from);
            assert_eq!(line.to, to);
            assert_eq!(line.color, BLOCKED_LINE);
            assert_eq!(line.width, LINE_WIDTH);
            assert_eq!(line.depth, WorldDepth::Tested);
        }
    }

    #[test]
    fn render_blocked_batches_cells_into_quads_and_lines() {
        let positions: Vec<[i32; 3]> = (0..(HIGHLIGHT_BATCH_CELLS as i32 + 5))
            .map(|index| [index, 64, 0])
            .collect();
        let mut draw = DrawCalls::default();
        render_blocked(&mut draw, &positions);
        assert_eq!(draw.quads.len(), 2);
        assert_eq!(draw.lines.len(), 2);
        assert_eq!(draw.quads[0].len(), HIGHLIGHT_BATCH_CELLS * 6);
        assert_eq!(
            draw.quads[1].len(),
            5 * 6,
            "restante do segundo lote"
        );
        assert_eq!(draw.lines[0].len(), HIGHLIGHT_BATCH_CELLS * 12);
        assert_eq!(draw.lines[1].len(), 5 * 12);
        assert_eq!(draw.quads[0][0].color, BLOCKED_FILL);
        assert_eq!(draw.lines[0][0].color, BLOCKED_LINE);
        assert_eq!(draw.lines[0][0].width, LINE_WIDTH);

        // Lista vazia nao submete nada.
        let mut empty = DrawCalls::default();
        render_blocked(&mut empty, &[]);
        assert!(empty.quads.is_empty());
        assert!(empty.lines.is_empty());
    }

    #[test]
    fn highlight_submission_respects_view_draw_budget() {
        let positions: Vec<[i32; 3]> = (0..20).map(|index| [index, 64, 0]).collect();

        // 6 quads + 12 linhas por celula: com 72 quads e 144 linhas cabem 12.
        let usage = WorldDrawUsage::new(0, 144, 0, 72, 0, 0);
        assert_eq!(highlight_cells_within_budget(&usage), 12);
        // Limitado pelo menor dos dois orcamentos (linhas: 13/12 = 1).
        let line_limited = WorldDrawUsage::new(0, 13, 0, 10_000, 0, 0);
        assert_eq!(highlight_cells_within_budget(&line_limited), 1);
        // Sem espaco para uma celula inteira: zero.
        let empty = WorldDrawUsage::new(0, 11, 0, 5, 0, 0);
        assert_eq!(highlight_cells_within_budget(&empty), 0);

        // Capacidade exata para 10 celulas: submete 60 quads e 120 linhas.
        let mut bounded = DrawCalls {
            quad_capacity: 60,
            line_capacity: 120,
            ..DrawCalls::default()
        };
        render_blocked(&mut bounded, &positions);
        assert_eq!(bounded.quads.iter().map(Vec::len).sum::<usize>(), 60);
        assert_eq!(bounded.lines.iter().map(Vec::len).sum::<usize>(), 120);
        assert_eq!(bounded.quads.len(), 1, "10 celulas cabem num lote");

        // Orcamento restante depois do preview (72/144 com 60 quads e 120
        // linhas ja usados): sobram 12 quads + 24 linhas = 2 celulas.
        let mut after_preview = DrawCalls {
            quad_capacity: 72,
            line_capacity: 144,
            quads_used: 60,
            lines_used: 120,
            ..DrawCalls::default()
        };
        render_boosters(&mut after_preview, &positions);
        assert_eq!(after_preview.quads.iter().map(Vec::len).sum::<usize>(), 12);
        assert_eq!(after_preview.lines.iter().map(Vec::len).sum::<usize>(), 24);
        assert_eq!(after_preview.quads_used, 72);
        assert_eq!(after_preview.lines_used, 144);

        // Sem espaco: nada e' submetido (sem recusa/erro).
        let mut none = DrawCalls {
            quad_capacity: 5,
            line_capacity: 1200,
            ..DrawCalls::default()
        };
        render_blocked(&mut none, &positions);
        assert!(none.quads.is_empty());
        assert!(none.lines.is_empty());
    }

    #[test]
    fn submit_highlight_cells_stops_on_draw_error() {
        struct FailingDraw {
            fail_quads: bool,
            fail_lines: bool,
            calls: usize,
        }
        impl mod_api::WorldDrawContext for FailingDraw {
            fn quads(&mut self, _quads: &[WorldQuad]) -> Result<(), mod_api::DrawError> {
                self.calls += 1;
                if self.fail_quads {
                    Err(mod_api::DrawError::CapacityExceeded)
                } else {
                    Ok(())
                }
            }
            fn lines(&mut self, _lines: &[WorldLine]) -> Result<(), mod_api::DrawError> {
                self.calls += 1;
                if self.fail_lines {
                    Err(mod_api::DrawError::CapacityExceeded)
                } else {
                    Ok(())
                }
            }
            fn usage(&self) -> WorldDrawUsage {
                WorldDrawUsage::new(0, u32::MAX, 0, u32::MAX, 0, 0)
            }
        }
        let positions: Vec<[i32; 3]> = (0..(HIGHLIGHT_BATCH_CELLS as i32 + 1))
            .map(|index| [index, 0, 0])
            .collect();

        // Recusa nos quads: para antes das linhas e do proximo lote.
        let mut draw = FailingDraw {
            fail_quads: true,
            fail_lines: false,
            calls: 0,
        };
        submit_highlight_cells(
            &mut draw,
            &positions,
            BOOSTER_FILL,
            BOOSTER_LINE,
            LINE_WIDTH,
            WorldDepth::Tested,
        );
        assert_eq!(draw.calls, 1);

        // Recusa nas linhas: o primeiro lote ainda submete quads e linhas, para.
        let mut draw = FailingDraw {
            fail_quads: false,
            fail_lines: true,
            calls: 0,
        };
        submit_highlight_cells(
            &mut draw,
            &positions,
            BOOSTER_FILL,
            BOOSTER_LINE,
            LINE_WIDTH,
            WorldDepth::Tested,
        );
        assert_eq!(draw.calls, 2);
    }

    #[test]
    fn booster_store_add_replaces_and_ignores_empty() {
        let mut highlights = BoosterHighlights::new();
        highlights.add("minecraft:overworld", [1, 2, 3], &[[4, 5, 6]], 1000, 100);
        assert_eq!(highlights.entries().len(), 1);
        assert_eq!(highlights.entries()[0].expires_at, 1100);

        highlights.add(
            "minecraft:overworld",
            [1, 2, 3],
            &[[7, 8, 9], [10, 11, 12]],
            500,
            200,
        );
        assert_eq!(highlights.entries().len(), 1);
        assert_eq!(
            highlights.entries()[0].positions,
            vec![[7, 8, 9], [10, 11, 12]]
        );
        assert_eq!(highlights.entries()[0].expires_at, 700);

        // Outro controlador ou lista vazia: a vazia remove o existente.
        highlights.add("minecraft:overworld", [9, 9, 9], &[[1, 1, 1]], 100, 0);
        assert_eq!(highlights.entries().len(), 2);
        highlights.add("minecraft:overworld", [1, 2, 3], &[], 100, 0);
        assert_eq!(highlights.entries().len(), 1);
        assert_eq!(highlights.entries()[0].controller, [9, 9, 9]);

        // Duracao negativa expira no proprio instante (`max(0, duration)`).
        highlights.add("minecraft:overworld", [2, 2, 2], &[[3, 3, 3]], -50, 1000);
        assert_eq!(highlights.entries()[1].expires_at, 1000);
    }

    #[test]
    fn booster_active_only_removes_expired_and_loaded_positions() {
        let mut highlights = BoosterHighlights::new();
        let positions = [[1, 64, 0], [2, 64, 0], [3, 64, 0]];
        highlights.add(
            "minecraft:overworld",
            [0, 64, 0],
            &positions,
            1000,
            10_000,
        );
        highlights.add("minecraft:the_nether", [0, 64, 0], &[[1, 64, 0]], 1000, 10_000);
        highlights.add(
            "minecraft:overworld",
            [5, 64, 5],
            &[[6, 64, 5]],
            20_000,
            0,
        );

        // Em overworld, so [1,64,0] e [3,64,0] estao carregados; [2,64,0] fica
        // de fora sem compactar nem remover a entrada (o Java so checa
        // hasChunkAt, sem estado do bloco).
        let active = highlights.active(
            "minecraft:overworld",
            10_500,
            |pos| pos == [1, 64, 0] || pos == [3, 64, 0] || pos == [6, 64, 5],
        );
        assert_eq!(
            active,
            vec![[1, 64, 0], [3, 64, 0], [6, 64, 5]],
            "posicao [2,64,0] fora de chunk carregado; [6,64,5] de outro destaque"
        );
        let entry = highlights
            .entries()
            .iter()
            .find(|entry| entry.controller == [0, 64, 0])
            .expect("entrada original");
        assert_eq!(entry.positions, positions.to_vec(), "sem compactacao");

        // Nenhuma posicao carregada: nada desenhado, mas a entrada continua
        // guardada (o Java nao remove por falta de chunk).
        let active = highlights.active("minecraft:overworld", 10_600, |_| false);
        assert!(active.is_empty());
        assert!(highlights
            .entries()
            .iter()
            .any(|entry| entry.controller == [0, 64, 0]));

        // 11_000: os destaques de 10_000+1000 expiram (inclusive o do nether,
        // removido mesmo consultando outra dimensao); o de [5,64,5]
        // (0+20_000) continua.
        let active = highlights.active("minecraft:the_end", 11_000, |_| true);
        assert!(active.is_empty());
        assert_eq!(highlights.entries().len(), 1);
        assert_eq!(highlights.entries()[0].controller, [5, 64, 5]);

        // 20_000: expira o ultimo (`agora >= expiraEm`).
        let active = highlights.active("minecraft:overworld", 20_000, |_| true);
        assert!(active.is_empty());
        assert!(highlights.entries().is_empty());
    }

    #[test]
    fn booster_positions_and_local_add_follow_definition_and_rotation() {
        let _global = crate::network::lock_global_client_test();
        use crate::definitions::types::{
            BlockMatcher, MatcherKind, MultiblockDefinition, MultiblockModel, MultiblockPattern,
            MultiblockShape, MultiblockSounds, MultiblockTextures, MultiblockType,
            MultiblockUpgrade, UpgradeCell, UpgradeModifier, UpgradeMode,
        };
        use std::collections::BTreeMap;

        let mut definition = MultiblockDefinition {
            id: "infinity_nexus_multiblock:booster_highlight_test".to_string(),
            schema_version: 1,
            mtype: MultiblockType::Recipe,
            priority: 0,
            tier: 0,
            pattern: MultiblockPattern {
                cells: Vec::new(),
                upgrade_cells: vec![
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
                ],
                anchor_offset: [0, 0, 0],
                anchor: 'A',
                upgrade_key: Some('U'),
                size_x: 2,
                size_y: 3,
                size_z: 2,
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
            capability_ports: Default::default(),
            resource_configs: BTreeMap::new(),
            resource_tanks: BTreeMap::new(),
            recipe: None,
        };

        // Sem upgrades: `booster_positions` devolve None e o destaque local nao
        // e' adicionado.
        assert!(booster_positions(&definition, [10, 64, 10], StructureRotation::None).is_none());
        assert!(!add_booster_for_definition(
            "infinity_nexus_multiblock:booster_local_none",
            [10, 64, 10],
            &definition,
            StructureRotation::None,
            1_000,
        ));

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

        let expected = definition.upgrade_members([10, 64, 10], StructureRotation::Clockwise90);
        assert_eq!(
            booster_positions(&definition, [10, 64, 10], StructureRotation::Clockwise90),
            Some(expected.clone())
        );
        let dimension = "infinity_nexus_multiblock:booster_local_add";
        assert!(add_booster_for_definition(
            dimension,
            [10, 64, 10],
            &definition,
            StructureRotation::Clockwise90,
            2_000,
        ));
        let snapshot = booster_snapshot();
        let entry = snapshot
            .iter()
            .find(|entry| entry.dimension == dimension && entry.controller == [10, 64, 10])
            .expect("destaque local de booster");
        assert_eq!(entry.positions, expected);
        assert_eq!(
            entry.expires_at,
            2_000 + crate::network::BOOSTER_HIGHLIGHT_DURATION_MILLIS
        );
    }

    #[test]
    fn render_boosters_uses_booster_colors_and_gate_ignores_screen() {
        use mod_api::RenderLevelStage;

        let positions: Vec<[i32; 3]> = (0..(HIGHLIGHT_BATCH_CELLS as i32 + 1))
            .map(|index| [index, 70, 2])
            .collect();
        let mut draw = DrawCalls::default();
        render_boosters(&mut draw, &positions);
        assert_eq!(draw.quads.len(), 2);
        assert_eq!(draw.lines.len(), 2);
        assert_eq!(draw.quads[0].len(), HIGHLIGHT_BATCH_CELLS * 6);
        assert_eq!(draw.lines[1].len(), 12);
        assert_eq!(draw.quads[0][0].color, BOOSTER_FILL);
        assert_eq!(draw.lines[0][0].color, BOOSTER_LINE);
        assert_eq!(draw.lines[0][0].width, LINE_WIDTH);
        assert_eq!(draw.quads[0][0].depth, WorldDepth::Tested);

        let mut empty = DrawCalls::default();
        render_boosters(&mut empty, &[]);
        assert!(empty.quads.is_empty());
        assert!(empty.lines.is_empty());

        assert!(booster_highlight_visible(RenderLevelStage::AfterLevel, true));
        assert!(!booster_highlight_visible(
            RenderLevelStage::AfterLevel,
            false
        ));
        for stage in [
            RenderLevelStage::AfterSky,
            RenderLevelStage::AfterOpaqueBlocks,
            RenderLevelStage::AfterTranslucentBlocks,
            RenderLevelStage::AfterWeather,
        ] {
            assert!(!booster_highlight_visible(stage, true));
        }
    }

    #[test]
    fn blocked_highlight_gate_requires_after_level_player_and_no_screen() {
        use mod_api::RenderLevelStage;
        assert!(blocked_highlight_visible(
            RenderLevelStage::AfterLevel,
            true,
            false
        ));
        for stage in [
            RenderLevelStage::AfterSky,
            RenderLevelStage::AfterOpaqueBlocks,
            RenderLevelStage::AfterTranslucentBlocks,
            RenderLevelStage::AfterWeather,
        ] {
            assert!(!blocked_highlight_visible(stage, true, false));
        }
        assert!(!blocked_highlight_visible(
            RenderLevelStage::AfterLevel,
            false,
            false
        ));
        assert!(!blocked_highlight_visible(
            RenderLevelStage::AfterLevel,
            true,
            true
        ));
    }
}
