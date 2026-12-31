//! Preview fantasma no mundo do cliente (9.38: porte de
//! `MultiblockPreviewRenderer` do Java).
//!
//! O cliente resolve uma colocacao (controlador ainda nao formado mirado, ou
//! controlador na mao principal/secundaria com o componente
//! `multiblock_definition`), monta as celulas do padrao com cores/alfa do
//! Java e desenha preenchimento/contorno no mundo. O botao de ataque fixa
//! ("pin") a colocacao atual e um segundo ataque solta o pin. Caches de
//! material/preview e o pin sao globais, como os campos estaticos do Java, e
//! limpos no logout (`client_player_logging_out`).
//!
//! Limitacoes/fallbacks documentados:
//! - Tessellacao real dos modelos no preview (P2-2): o SDK **nao expoe**
//!   `BlockState -> BlockStateId` (`BlockState` e' `(BlockKey, ordinal u16)`
//!   process-local; `BlockStateId` e' o numero global do jogo e so' aparece em
//!   `BlockStatesHost::fluid_legacy_block`/worldgen), nem `BlockStateModelSet`
//!   ou um `ModelBlockRenderer.tesselateBlock` que devolva quads assados.
//!   Existe `RenderAssets::block_state_model(BlockStateId) -> ModelRef` para
//!   `draw_model_instances`, porem ele e' inalcancavel a partir de um
//!   `BlockState` publico e resolveria o blockstate estatico (o controlador
//!   ainda usa `ControllerBlockStateModel.part(IDLE)`/renderer especial, que
//!   nao e' o modelo do blockstate). `tessellate` continua vazio e
//!   `render_models` e' no-op de ordem (`models -> fill -> outline`); o modelo
//!   do controlador no mundo vem de `client_model.rs` e o item de
//!   `ControllerSpecialRenderer`. Para o preview nao sumir sem quads, celulas
//!   com `alpha > 0` sem quads tambem recebem preenchimento de fallback
//!   (`fill`), alem das `fallbackFill` do Java; com quads (quando houver API)
//!   o `fill` some e fica so' o contorno. `GhostQuad`/`ghost_quad_color` sao o
//!   contrato puro testado para essa API futura. O epoch do cache do preview
//!   vem de `client_model::model_set_epoch()` (modelos recarregados ou
//!   definicao alterada invalidam o preview), no lugar de um epoch fixo.
//! - O alcance de bloco (`blockInteractionRange`): lemos o atributo
//!   `minecraft:block_interaction_range` do jogador local via
//!   `Host::living` + `LivingRef::attribute_value` (o SDK responde no cliente para
//!   o jogador local, incluindo modificadores sincronizados); se o atributo
//!   nao estiver disponivel (ex.: host de teste), caia nos valores vanilla
//!   5.0 no criativo (`instabuild`) e 4.5 sobrevivencia.
//! - Pick estendido: usamos `crosshair_target()` (bloco com face exata no
//!   alcance normal) e, quando ele nao acha bloco (sem alvo ou entidade),
//!   `raycast(reach+20)` com a face derivada do ponto de impacto (aproximacao
//!   documentada de `BlockHitResult.getDirection()`: o SDK nao expoe a direcao
//!   do `Hit` do raycast estendido; em quinas exatas o desempate e' por eixo
//!   x/y/z). O pick do Java e' so de blocos, entao entidade no crosshair nao
//!   impede o preview.
//! - `Inventory.getTimesChanged` nao tem getter no cliente: `RendererState`
//!   guarda um snapshot (itens, quantidade, dano e componentes por slot +
//!   offhand) e gera uma revisao monotona quando o snapshot muda; o hash puro
//!   `inventory_revision_fingerprint` continua como equivalente sem estado
//!   para os testes/chamadas diretas. O snapshot nao perde mudancas de
//!   materiais (slot, item, offhand, componentes) entre frames.
//! - Contorno do preview grande: a malha externa fundida e' submetida em
//!   lotes respeitando `WorldDrawUsage` (`line_capacity`/`quad_capacity` da
//!   view); nao ha truncamento artificial em 1024 linhas. Se a capacidade
//!   fixa da view (alocada no setup, nunca cresce) for menor que a malha, o
//!   excedente e' cortado pelo orcamento reportado em `usage()`.
//! - `System.currentTimeMillis` vira `ClientHost::millis()` (`Util.getMillis`),
//!   relogio monotono do jogo em ms (equivalente para expiracao/animacao);
//!   usada nos destaques (9.34-9.36).
//! - O vetor de visao usa `local_rotation()` (yaw/pitch em graus) porque
//!   `entity_view_vector` e' so servidor.

use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::ops::Deref;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use mod_api::{
    BlockState, ClientHost, CrosshairTarget, Direction, Hand, Host, ItemStack, RenderLevelStage,
    StructureRotation, WorldDepth, WorldDrawContext, WorldLine, WorldQuad, WorldRenderView,
};

use crate::assembly;
use crate::components;
use crate::definitions::registry;
use crate::definitions::types::{
    rotate_offset, BlockMatcher, MultiblockDefinition, PatternCell,
};
use crate::highlights;
use crate::preview::{self, MatcherSignature};
use crate::query::{BlockQuery, HostWorld};
use crate::state;

// Cores 0xAARRGGBB do `MultiblockPreviewRenderer` (ARGB.color).
pub const MATCH_FILL: u32 = 0x40_36_C7_5A;
pub const MATCH_LINE: u32 = 0xCC_4A_E0_70;
pub const PLACE_FILL: u32 = 0x40_FF_C1_07;
pub const PLACE_LINE: u32 = 0xCC_FF_D5_4A;
pub const MISSING_FILL: u32 = 0x40_FF_7A_1A;
pub const MISSING_LINE: u32 = 0xCC_FF_9F_4A;
pub const BLOCKED_FILL: u32 = highlights::BLOCKED_FILL;
pub const BLOCKED_LINE: u32 = highlights::BLOCKED_LINE;
pub const BOOSTER_FILL: u32 = highlights::BOOSTER_FILL;
pub const BOOSTER_LINE: u32 = highlights::BOOSTER_LINE;
pub const ANCHOR_FILL: u32 = 0x40_29_B6_F6;
pub const ANCHOR_LINE: u32 = 0xCC_67_D4_FF;
pub const PLACE_ALPHA: u8 = 0x66;
pub const MISSING_ALPHA: u8 = 0x66;
pub const ANCHOR_ALPHA: u8 = 0x99;
pub const PREVIEW_CACHE_MILLIS: i64 = 100;

/// Acima deste numero de celulas o preview usa a geometria otimizada/cacheada
/// (9.61) em vez de submeter 6 quads + 12 linhas por celula todo frame.
pub const LARGE_PREVIEW_CELLS: usize = 256;

/// Margem de capacidade da view deixada para outros listeners depois do
/// preview (o preview roda por ultimo no `render_level_stage` do mod).
pub const PREVIEW_QUAD_RESERVE: u32 = 256;
pub const PREVIEW_LINE_RESERVE: u32 = 256;
const PREVIEW_DRAW_QUAD_BATCH: usize = 2048;
const PREVIEW_DRAW_LINE_BATCH: usize = 2048;
/// O contorno do preview grande nao tem mais teto artificial: a malha externa
/// fundida e' submetida em lotes (`PREVIEW_DRAW_LINE_BATCH`) limitados apenas
/// pelo orcamento reportado por `WorldDrawContext::usage()` (capacidade fixa
/// da view menos `PREVIEW_LINE_RESERVE`). O contorno exato do Java por celula
/// teria ~55k arestas no reator; a malha externa fundida e' muito menor e
/// cabe no orcamento normal da view.
/// O refresh incremental do preview grande (9.61) divide as celulas em
/// `PREVIEW_REFRESH_SLICES` frames: evita reconstruir/consultar ~11k celulas
/// num unico frame a cada 100 ms (o que causava stutter de ~40 ms). 32 fatias
/// deixam ~350 consultas/frame no reator (medido ~2 us por consulta no wasm)
/// e completam a varredura em ~100 ms a ~320+ fps.
pub const PREVIEW_REFRESH_SLICES: usize = 32;

/// Normais/neighbours das 6 faces (down, up, north, south, west, east),
/// mesma ordem de `highlight`/`motion_render`.
const PREVIEW_FACE_NEIGHBORS: [[i32; 3]; 6] = [
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
    [-1, 0, 0],
    [1, 0, 0],
];

/// Geometria do preview grande (9.61): preenchimento com faces internas
/// removidas e retangulos fundidos por cor, contorno com arestas
/// compartilhadas deduplicadas e colineares fundidas. Montada uma vez quando o
/// preview e' cacheado e reutilizada nos frames enquanto a chave nao muda; no
/// render os quads de faces viradas para longe da camera sao descartados
/// (back-face culling) e as linhas sao submetidas em lotes dentro do
/// orcamento de `WorldDrawContext::usage()`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PreviewGeometry {
    pub quads: Vec<WorldQuad>,
    pub lines: Vec<WorldLine>,
    /// Fim (exclusivo) dos quads de cada face em `quads`, na ordem de
    /// `PREVIEW_FACE_NEIGHBORS` (down, up, north, south, west, east).
    pub face_ends: [usize; 6],
}

/// Preview pronto para o frame: `Arc` do preview cacheado + geometria grande
/// opcional (evita clonar `Vec<PreviewCell>`/reconstruir geometria por frame).
#[derive(Clone, Debug)]
pub struct PreviewFrame {
    preview: Arc<Preview>,
    geometry: Option<Arc<PreviewGeometry>>,
}

impl PreviewFrame {
    pub fn preview(&self) -> &Arc<Preview> {
        &self.preview
    }

    pub fn geometry(&self) -> Option<&Arc<PreviewGeometry>> {
        self.geometry.as_ref()
    }
}

impl Deref for PreviewFrame {
    type Target = Preview;

    fn deref(&self) -> &Preview {
        &self.preview
    }
}

/// Alvo de bloco/entidade do pick do cliente. `Entity` e `Miss` caem no
/// mesmo ramo do Java (qualquer `HitResult` que nao seja `BlockHitResult`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewHit {
    Block {
        pos: [i32; 3],
        face: [i32; 3],
        inside: bool,
    },
    Miss,
}

/// `MultiblockPreviewRenderer.Placement`.
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    pub dimension: String,
    pub definition_id: String,
    pub controller_pos: [i32; 3],
    pub rotation: StructureRotation,
    pub anchor_state: BlockState,
    pub placed: bool,
}

/// `MultiblockPreviewRenderer.GhostQuad`. Guarda o deslocamento e a cor que o
/// Java captura de `ModelBlockRenderer.tesselateBlock` (`BakedQuad` nao existe
/// no SDK); sem quads assados por estado, `tessellate` devolve vazio e
/// `render_models` nao submete geometria.
#[derive(Clone, Debug, PartialEq)]
pub struct GhostQuad {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub color: u32,
}

/// `ARGB.multiply(ghost.color(), ARGB.color(alpha, 0xFF, 0xFF, 0xFF))` do
/// `MultiblockPreviewRenderer.renderModels`: canais multiplicados por 255
/// (RGB intacto) e alfa multiplicado pelo alfa da celula, divisao inteira
/// `/ 255` por canal (`ARGB.multiply`).
pub fn ghost_quad_color(alpha: u8, ghost_color: u32) -> u32 {
    let multiply = |a: u32, b: u32| (a * b) / 255;
    let a = multiply((ghost_color >> 24) & 0xFF, alpha as u32);
    let r = multiply((ghost_color >> 16) & 0xFF, 0xFF);
    let g = multiply((ghost_color >> 8) & 0xFF, 0xFF);
    let b = multiply(ghost_color & 0xFF, 0xFF);
    (a << 24) | (r << 16) | (g << 8) | b
}

/// `MultiblockPreviewRenderer.PreviewCell`. `model_state` e' o estado que o
/// Java usa para `tessellateBlock` durante `buildPreview` (e que aqui fica
/// registrado para diagnostico/testes; sem `BlockStateId` nao ha geometria).
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewCell {
    pub pos: [i32; 3],
    pub quads: Vec<GhostQuad>,
    pub fill: u32,
    pub line: u32,
    pub alpha: u8,
    pub fallback_fill: bool,
    pub model_state: Option<BlockState>,
}

/// `MultiblockPreviewRenderer.Preview`.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    pub cells: Vec<PreviewCell>,
}

impl Preview {
    pub fn cells(&self) -> &[PreviewCell] {
        &self.cells
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }
}

/// `MultiblockPreviewRenderer.Material`.
#[derive(Clone, Debug, PartialEq)]
pub struct Material {
    pub state: Option<BlockState>,
    pub has_item: bool,
}

/// `MultiblockPreviewRenderer.PreviewKey`. Identidade de `definition` e' do
/// `Arc` (como o `!=` de referencia do Java); o conjunto de modelos e' o
/// `client_model::model_set_epoch()` (recarregas/troca de definicao).
#[derive(Clone, Debug)]
struct PreviewKey {
    dimension: String,
    definition: Arc<MultiblockDefinition>,
    controller_pos: [i32; 3],
    rotation: StructureRotation,
    placed: bool,
    anchor_state: BlockState,
    model_set_epoch: u64,
    inventory_revision: i32,
    instabuild: bool,
}

impl PreviewKey {
    fn matches(
        &self,
        placement: &Placement,
        definition: &Arc<MultiblockDefinition>,
        model_set_epoch: u64,
        inventory_revision: i32,
        instabuild: bool,
    ) -> bool {
        self.dimension == placement.dimension
            && Arc::ptr_eq(&self.definition, definition)
            && self.controller_pos == placement.controller_pos
            && self.rotation == placement.rotation
            && self.placed == placement.placed
            && self.anchor_state == placement.anchor_state
            && self.model_set_epoch == model_set_epoch
            && self.inventory_revision == inventory_revision
            && self.instabuild == instabuild
    }

    fn new(
        placement: &Placement,
        definition: &Arc<MultiblockDefinition>,
        model_set_epoch: u64,
        inventory_revision: i32,
        instabuild: bool,
    ) -> Self {
        Self {
            dimension: placement.dimension.clone(),
            definition: Arc::clone(definition),
            controller_pos: placement.controller_pos,
            rotation: placement.rotation,
            placed: placement.placed,
            anchor_state: placement.anchor_state,
            model_set_epoch,
            inventory_revision,
            instabuild,
        }
    }
}

impl PartialEq for PreviewKey {
    fn eq(&self, other: &Self) -> bool {
        self.dimension == other.dimension
            && Arc::ptr_eq(&self.definition, &other.definition)
            && self.controller_pos == other.controller_pos
            && self.rotation == other.rotation
            && self.placed == other.placed
            && self.anchor_state == other.anchor_state
            && self.model_set_epoch == other.model_set_epoch
            && self.inventory_revision == other.inventory_revision
            && self.instabuild == other.instabuild
    }
}

/// Campos estaticos do `MultiblockPreviewRenderer` (exceto `pinned`).
#[derive(Debug)]
pub struct PreviewCaches {
    /// Java: `IdentityHashMap<BlockMatcher, Material>`. A chave aqui e' a
    /// assinatura de conteudo do matcher (mesmo resultado observavel).
    pub materials: HashMap<MatcherSignature, Material>,
    pub material_definition: Option<Arc<MultiblockDefinition>>,
    pub material_rotation: StructureRotation,
    pub material_inventory_revision: i32,
    pub material_instabuild: bool,
    pub cached_preview: Option<Arc<Preview>>,
    cached_preview_key: Option<PreviewKey>,
    pub cached_preview_at: i64,
    /// Geometria otimizada do preview grande (`cached_preview`); `None` para
    /// previews pequenos (caminho exato por celula) ou cache vazio.
    pub cached_geometry: Option<Arc<PreviewGeometry>>,
    /// Refresh incremental em andamento do preview grande (9.61).
    pub refresh: Option<LargePreviewRefresh>,
}

/// Estado do refresh incremental do preview grande (9.61). Enquanto o preview
/// cacheado expira (`PREVIEW_CACHE_MILLIS`), as celulas sao reavaliadas em
/// fatias por frame (`PREVIEW_REFRESH_SLICES`); o preview/geometria antigos
/// continuam sendo desenhados ate a varredura terminar. Se nada mudou, o
/// mesmo `Arc<Preview>`/`PreviewGeometry` e' mantido (sem reconstruir a
/// geometria); se algo mudou, a geometria e' refeita uma vez ao final.
#[derive(Debug)]
pub struct LargePreviewRefresh {
    cells: Vec<PreviewCell>,
    next: usize,
}

impl Default for PreviewCaches {
    fn default() -> Self {
        Self {
            materials: HashMap::new(),
            material_definition: None,
            material_rotation: StructureRotation::None,
            material_inventory_revision: i32::MIN,
            material_instabuild: false,
            cached_preview: None,
            cached_preview_key: None,
            cached_preview_at: 0,
            cached_geometry: None,
            refresh: None,
        }
    }
}

impl PreviewCaches {
    pub fn new() -> Self {
        Self::default()
    }

    /// `MultiblockPreviewRenderer.clearCaches`: limpa materiais, definicao de
    /// material e revisao (`Integer.MIN_VALUE`), preview/chave em cache e nao
    /// mexe em `materialRotation`, `materialInstabuild` nem `cachedPreviewAt`.
    pub fn clear_caches(&mut self) {
        self.materials.clear();
        self.material_definition = None;
        self.material_inventory_revision = i32::MIN;
        self.cached_preview = None;
        self.cached_preview_key = None;
        self.cached_geometry = None;
        self.refresh = None;
    }

    fn prepare_materials(
        &mut self,
        definition: &Arc<MultiblockDefinition>,
        rotation: StructureRotation,
        inventory_revision: i32,
        instabuild: bool,
    ) {
        let same_definition = self
            .material_definition
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, definition));
        if !same_definition
            || self.material_rotation != rotation
            || self.material_inventory_revision != inventory_revision
            || self.material_instabuild != instabuild
        {
            self.materials.clear();
            self.material_definition = Some(Arc::clone(definition));
            self.material_rotation = rotation;
            self.material_inventory_revision = inventory_revision;
            self.material_instabuild = instabuild;
        }
    }

    fn material_for(
        &mut self,
        query: &dyn BlockQuery,
        matcher: &BlockMatcher,
        rotation: StructureRotation,
        inventory: &[Option<ItemStack>],
        offhand: Option<&ItemStack>,
        instabuild: bool,
    ) -> Material {
        let signature = preview::matcher_signature(matcher);
        if let Some(material) = self.materials.get(&signature) {
            return material.clone();
        }
        let found = assembly::find_placement_state_query(
            query, inventory, offhand, matcher, rotation,
        );
        let has_item = found.is_some() || instabuild;
        let expected = found.or_else(|| assembly::representative_state(query, matcher, rotation));
        let material = Material {
            state: expected,
            has_item,
        };
        self.materials.insert(signature, material.clone());
        material
    }
}

/// Snapshot do inventario do cliente para a revisao fallback de
/// `Inventory.getTimesChanged` (sem getter no SDK). Compara itens, quantidade,
/// dano e componentes por slot + offhand, em vez de confiar so' em hash.
#[derive(Clone, Debug, PartialEq, Eq)]
struct InventorySnapshot {
    slots: Vec<Option<ItemStack>>,
    offhand: Option<ItemStack>,
}

/// Estado global do renderer: caches + `pinned`.
#[derive(Debug, Default)]
pub struct RendererState {
    pub caches: PreviewCaches,
    pub pinned: Option<Placement>,
    inventory_snapshot: Option<InventorySnapshot>,
    inventory_revision: i32,
}

impl RendererState {
    /// `MultiblockPreviewRenderer.clearCaches` (inclui `pinned = null`).
    pub fn clear_caches(&mut self) {
        self.caches.clear_caches();
        self.pinned = None;
        self.inventory_snapshot = None;
    }

    /// Revisao de inventario por comparacao de snapshot: devolve o mesmo
    /// inteiro enquanto o inventario observado nao mudar e incrementa quando
    /// item/quantidade/dano/componentes/slots/offhand mudam. Substitui
    /// `Inventory.getTimesChanged`, que nao tem getter no cliente.
    pub fn update_inventory_revision(
        &mut self,
        inventory: &[Option<ItemStack>],
        offhand: Option<&ItemStack>,
    ) -> i32 {
        let current = InventorySnapshot {
            slots: inventory.to_vec(),
            offhand: offhand.cloned(),
        };
        if self.inventory_snapshot.as_ref() != Some(&current) {
            self.inventory_snapshot = Some(current);
            self.inventory_revision = self.inventory_revision.wrapping_add(1);
        }
        self.inventory_revision
    }

    /// `MultiblockPreviewRenderer.onAttack` (depois dos portoes de
    /// jogador/nivel/tela/espectador). Com pin ativo, solta o pin e retorna;
    /// senao resolve a colocacao mirada e fixa se houver.
    #[allow(clippy::too_many_arguments)]
    pub fn on_attack(
        &mut self,
        query: &dyn BlockQuery,
        dimension: &str,
        hit: ViewHit,
        eye: [f64; 3],
        view: [f64; 3],
        reach: f32,
        facing: Direction,
        held: Option<&ItemStack>,
    ) {
        if self.pinned.is_some() {
            self.pinned = None;
            return;
        }
        if let Some(placement) = resolve_placement(
            query, dimension, hit, eye, view, reach, facing, held,
        ) {
            self.pinned = Some(placement);
        }
    }

    /// `MultiblockPreviewRenderer.onSubmit` depois dos portoes. Resolve a
    /// colocacao, valida o pin (solta se invalido), aplica o pin por cima e
    /// monta/recupera o preview. `None` quando nao ha colocacao ou a definicao
    /// sumiu do registro.
    #[allow(clippy::too_many_arguments)]
    pub fn on_submit(
        &mut self,
        query: &dyn BlockQuery,
        dimension: &str,
        hit: ViewHit,
        eye: [f64; 3],
        view: [f64; 3],
        reach: f32,
        facing: Direction,
        main_held: Option<&ItemStack>,
        offhand: Option<&ItemStack>,
        inventory: &[Option<ItemStack>],
        instabuild: bool,
        inventory_revision: i32,
        model_set_epoch: u64,
        now_millis: i64,
    ) -> Option<PreviewFrame> {
        let held = held_controller(query, main_held, offhand);
        let mut placement = resolve_placement(
            query, dimension, hit, eye, view, reach, facing, held,
        );
        if self.pinned.is_some() && !valid_pin(self.pinned.as_ref(), dimension, held, query) {
            self.pinned = None;
        }
        if let Some(pin) = &self.pinned {
            placement = Some(pin.clone());
        }
        let placement = placement?;
        let definition = registry::get(&placement.definition_id)?;
        let preview = preview_for_definition(
            &mut self.caches,
            query,
            &definition,
            &placement,
            inventory,
            offhand,
            instabuild,
            inventory_revision,
            model_set_epoch,
            now_millis,
        );
        let geometry = if preview.cells.len() > LARGE_PREVIEW_CELLS {
            self.caches.cached_geometry.clone()
        } else {
            None
        };
        Some(PreviewFrame { preview, geometry })
    }
}

static STATE: LazyLock<Mutex<RendererState>> =
    LazyLock::new(|| Mutex::new(RendererState::default()));

fn lock_state() -> MutexGuard<'static, RendererState> {
    STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `MultiblockPreviewRenderer.clearCaches` no estado global do cliente.
pub fn clear_caches() {
    #[cfg(test)]
    CLEAR_CACHE_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    lock_state().clear_caches();
}

#[cfg(test)]
static CLEAR_CACHE_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Contagem de limpezas do estado global do preview (testes de logout).
#[cfg(test)]
pub(crate) fn clear_cache_count() -> u64 {
    CLEAR_CACHE_COUNT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Leitura do pin global (testes).
pub fn pinned_snapshot() -> Option<Placement> {
    lock_state().pinned.clone()
}

/// `MultiblockPreviewRenderer.isController(stack)`.
pub(crate) fn is_controller_stack(query: &dyn BlockQuery, stack: &ItemStack) -> bool {
    stack.count() > 0
        && query
            .item_block(stack.item())
            .is_some_and(|block| preview::is_controller_block(query, block))
}

/// `MultiblockPreviewRenderer.heldController`: mao principal primeiro,
/// depois a secundaria.
pub fn held_controller<'a>(
    query: &dyn BlockQuery,
    main_hand: Option<&'a ItemStack>,
    off_hand: Option<&'a ItemStack>,
) -> Option<&'a ItemStack> {
    if main_hand.is_some_and(|stack| is_controller_stack(query, stack)) {
        return main_hand;
    }
    if off_hand.is_some_and(|stack| is_controller_stack(query, stack)) {
        return off_hand;
    }
    None
}

/// `MultiblockPreviewRenderer.resolvePlacement`. `held` e' o resultado de
/// `held_controller` (pilha de controlador na mao, se houver).
#[allow(clippy::too_many_arguments)]
pub fn resolve_placement(
    query: &dyn BlockQuery,
    dimension: &str,
    hit: ViewHit,
    eye: [f64; 3],
    view: [f64; 3],
    reach: f32,
    facing: Direction,
    held: Option<&ItemStack>,
) -> Option<Placement> {
    if let ViewHit::Block { pos, .. } = hit {
        if let Some(hit_state) = query.block_state(pos) {
            let formed = query
                .state_property(hit_state, "formed")
                .as_deref()
                == Some("true");
            if preview::is_controller_block(query, hit_state.block())
                && !formed
                && query.block_entity_present_at(pos)
            {
                // `level.getBlockEntity(pos) instanceof MultiblockControllerBlockEntity`:
                // existindo o BE, `definition() == null` encerra aqui (nao cai
                // para o controlador na mao), como no Java.
                let definition = query
                    .block_entity_data_at(pos)
                    .and_then(|nbt| state::definition(&nbt))?;
                return Some(Placement {
                    dimension: dimension.to_string(),
                    definition_id: definition.id.clone(),
                    controller_pos: pos,
                    rotation: state::rotation_from_state_query(query, hit_state),
                    anchor_state: hit_state,
                    placed: true,
                });
            }
        }
    }

    let held = held?;
    if !is_controller_stack(query, held) {
        return None;
    }
    let definition_id = components::definition_of(held)?;
    if registry::get(&definition_id).is_none() {
        return None;
    }
    let block = query.item_block(held.item())?;
    let default_state = query.block_state_default(block)?;
    let anchor_facing = facing.opposite();
    let anchor_state = query
        .state_with_property(
            default_state,
            "facing",
            state::direction_name(anchor_facing),
        )
        .unwrap_or(default_state);
    let rotation = state::rotation_from_facing(anchor_facing);

    let controller_pos = match hit {
        ViewHit::Block { pos, face, .. } => {
            let replaceable = match query.block_state(pos) {
                Some(state) => query.replaceable(state).unwrap_or(false),
                // `getBlockState` de um bloco carregado sempre existe no Java;
                // sem estado aqui e' ar, que aceita substituicao.
                None => true,
            };
            if replaceable {
                pos
            } else {
                [pos[0] + face[0], pos[1] + face[1], pos[2] + face[2]]
            }
        }
        ViewHit::Miss => {
            let target = [
                eye[0] + view[0] * f64::from(reach),
                eye[1] + view[1] * f64::from(reach),
                eye[2] + view[2] * f64::from(reach),
            ];
            [
                target[0].floor() as i32,
                target[1].floor() as i32,
                target[2].floor() as i32,
            ]
        }
    };

    Some(Placement {
        dimension: dimension.to_string(),
        definition_id,
        controller_pos,
        rotation,
        anchor_state,
        placed: false,
    })
}

/// `MultiblockPreviewRenderer.validPin`.
pub fn valid_pin(
    pin: Option<&Placement>,
    dimension: &str,
    held: Option<&ItemStack>,
    query: &dyn BlockQuery,
) -> bool {
    let Some(pin) = pin else {
        return false;
    };
    if pin.dimension != dimension || registry::get(&pin.definition_id).is_none() {
        return false;
    }
    let Some(held) = held else {
        return false;
    };
    if !is_controller_stack(query, held) {
        return false;
    }
    components::definition_of(held).as_deref() == Some(pin.definition_id.as_str())
}

/// Trie de estados do bloco como o Java (`state.canBeReplaced()`); estado
/// ausente (chunk sem bloco/consulta sem estado) equivale a ar substituivel.
fn state_replaceable(query: &dyn BlockQuery, state: Option<BlockState>) -> bool {
    match state {
        Some(state) => query.replaceable(state).unwrap_or(false),
        None => true,
    }
}

/// `MultiblockPreviewRenderer.buildPreview`.
#[allow(clippy::too_many_arguments)]
pub fn build_preview(
    caches: &mut PreviewCaches,
    query: &dyn BlockQuery,
    definition: &Arc<MultiblockDefinition>,
    controller_pos: [i32; 3],
    rotation: StructureRotation,
    anchor_state: BlockState,
    placed: bool,
    inventory: &[Option<ItemStack>],
    offhand: Option<&ItemStack>,
    instabuild: bool,
    inventory_revision: i32,
) -> Preview {
    caches.prepare_materials(definition, rotation, inventory_revision, instabuild);

    let origin = definition.origin(controller_pos, rotation);
    let mut cells = Vec::with_capacity(definition.pattern.cells.len());

    for cell in &definition.pattern.cells {
        cells.push(build_preview_cell(
            caches,
            query,
            definition,
            origin,
            rotation,
            anchor_state,
            placed,
            inventory,
            offhand,
            instabuild,
            cell,
        ));
    }

    Preview { cells }
}

/// Avalia uma celula do padrao (`PreviewCell`) contra o mundo/caches atuais.
/// Extraido de `build_preview` para o refresh incremental (9.61) reavaliar
/// celulas individualmente sem mudar a semantica do build completo.
#[allow(clippy::too_many_arguments)]
fn build_preview_cell(
    caches: &mut PreviewCaches,
    query: &dyn BlockQuery,
    definition: &Arc<MultiblockDefinition>,
    origin: [i32; 3],
    rotation: StructureRotation,
    anchor_state: BlockState,
    placed: bool,
    inventory: &[Option<ItemStack>],
    offhand: Option<&ItemStack>,
    instabuild: bool,
    cell: &PatternCell,
) -> PreviewCell {
    let offset = rotate_offset([cell.x, cell.y, cell.z], rotation);
    let pos = [
        origin[0] + offset[0],
        origin[1] + offset[1],
        origin[2] + offset[2],
    ];
    let state = query.block_state(pos);
    let mut model_state: Option<BlockState> = None;
    let fill: u32;
    let line: u32;
    let mut alpha: u8 = 0;
    let mut fallback_fill = false;

    if cell.anchor {
        let valid_anchor = placed || state_replaceable(query, state);
        fill = if valid_anchor {
            ANCHOR_FILL
        } else {
            BLOCKED_FILL
        };
        line = if valid_anchor {
            ANCHOR_LINE
        } else {
            BLOCKED_LINE
        };
        if !placed {
            model_state = Some(anchor_state);
            alpha = ANCHOR_ALPHA;
        }
    } else if cell
        .matcher
        .as_ref()
        .is_some_and(|matcher| state.is_some_and(|state| matcher.matches(query, state, rotation)))
    {
        fill = MATCH_FILL;
        line = MATCH_LINE;
    } else if !state_replaceable(query, state) {
        fill = BLOCKED_FILL;
        line = BLOCKED_LINE;
    } else {
        let Some(matcher) = cell.matcher.as_ref() else {
            // O Java sempre tem matcher em celula nao-anchor; sem matcher
            // aqui tratamos como celula bloqueada (sem modelo).
            return PreviewCell {
                pos,
                quads: Vec::new(),
                fill: BLOCKED_FILL,
                line: BLOCKED_LINE,
                alpha,
                fallback_fill,
                model_state,
            };
        };
        let material = caches.material_for(
            query,
            matcher,
            rotation,
            inventory,
            offhand,
            instabuild,
        );
        if material.has_item {
            fill = PLACE_FILL;
            line = PLACE_LINE;
            alpha = PLACE_ALPHA;
        } else {
            fill = MISSING_FILL;
            line = MISSING_LINE;
            alpha = MISSING_ALPHA;
        }
        model_state = material.state;
        fallback_fill = model_state.is_none();
    }

    let quads = match model_state {
        Some(state) if alpha > 0 => tessellate(
            query,
            pos,
            state,
            if cell.anchor {
                Some(definition.as_ref())
            } else {
                None
            },
        ),
        _ => Vec::new(),
    };
    PreviewCell {
        pos,
        quads,
        fill,
        line,
        alpha,
        fallback_fill,
        model_state,
    }
}

/// `MultiblockPreviewRenderer.tessellate` (fallback documentado da 9.39): o
/// SDK nao expoe `BlockStateModelSet`/`ModelBlockRenderer.tesselateBlock` nem
/// converte `BlockState` em `BlockStateId`; `RenderAssets::block_state_model`
/// exige `BlockStateId` e devolveria o blockstate estatico, nao o
/// `ControllerBlockStateModel.part(IDLE)` da ancora. Devolve vazio; o preview
/// usa preenchimento de fallback e o modelo real do controlador no mundo vem
/// de `client_model.rs`.
fn tessellate(
    _query: &dyn BlockQuery,
    _pos: [i32; 3],
    _state: BlockState,
    _anchor_definition: Option<&MultiblockDefinition>,
) -> Vec<GhostQuad> {
    Vec::new()
}

/// `MultiblockPreviewRenderer.previewFor` com a definicao ja resolvida.
#[allow(clippy::too_many_arguments)]
pub fn preview_for_definition(
    caches: &mut PreviewCaches,
    query: &dyn BlockQuery,
    definition: &Arc<MultiblockDefinition>,
    placement: &Placement,
    inventory: &[Option<ItemStack>],
    offhand: Option<&ItemStack>,
    instabuild: bool,
    inventory_revision: i32,
    model_set_epoch: u64,
    now_millis: i64,
) -> Arc<Preview> {
    let same_key = caches.cached_preview.is_some()
        && caches.cached_preview_key.as_ref().is_some_and(|key| {
            key.matches(
                placement,
                definition,
                model_set_epoch,
                inventory_revision,
                instabuild,
            )
        });
    if same_key {
        if let Some(preview) = caches.cached_preview.as_ref().map(Arc::clone) {
            let refreshing = caches.refresh.is_some();
            let expired =
                now_millis.saturating_sub(caches.cached_preview_at) >= PREVIEW_CACHE_MILLIS;
            if !refreshing && !expired {
                return preview;
            }
            // Preview grande: expiracao vira refresh incremental em fatias por
            // frame (9.61). O preview/geometria atuais continuam valendo ate o
            // fim da varredura; so reconstroi a geometria se algo mudou.
            if preview.cells.len() > LARGE_PREVIEW_CELLS && caches.cached_geometry.is_some() {
                if let Some(updated) = refresh_large_preview(
                    caches,
                    query,
                    definition,
                    placement,
                    inventory,
                    offhand,
                    instabuild,
                    now_millis,
                ) {
                    return updated;
                }
            }
        }
    }
    caches.refresh = None;
    let built = build_preview(
        caches,
        query,
        definition,
        placement.controller_pos,
        placement.rotation,
        placement.anchor_state,
        placement.placed,
        inventory,
        offhand,
        instabuild,
        inventory_revision,
    );
    let large = built.cells.len() > LARGE_PREVIEW_CELLS;
    let reuse_cells = caches
        .cached_preview
        .as_ref()
        .is_some_and(|cached| cached.cells == built.cells);
    let (stored, geometry) = if reuse_cells {
        let cached = caches
            .cached_preview
            .as_ref()
            .expect("reuse_cells exige cached_preview")
            .clone();
        let geometry = if large && caches.cached_geometry.is_none() {
            Some(Arc::new(build_large_preview_geometry(&cached.cells)))
        } else {
            caches.cached_geometry.clone()
        };
        (cached, geometry)
    } else {
        let preview = Arc::new(built);
        let geometry = if large {
            Some(Arc::new(build_large_preview_geometry(&preview.cells)))
        } else {
            None
        };
        (preview, geometry)
    };
    caches.cached_geometry = geometry;
    caches.cached_preview = Some(Arc::clone(&stored));
    if !same_key {
        caches.cached_preview_key = Some(PreviewKey::new(
            placement,
            definition,
            model_set_epoch,
            inventory_revision,
            instabuild,
        ));
    }
    caches.cached_preview_at = now_millis;
    stored
}

/// Refresh incremental do preview grande (9.61): reavalia
/// `ceil(celulas / PREVIEW_REFRESH_SLICES)` celulas por chamada enquanto o
/// preview cacheado expira. Devolve o preview atualizado quando a varredura
/// termina (reaproveitando `Arc<Preview>`/geometria se nada mudou) ou o
/// preview antigo enquanto ainda esta em andamento; `None` se nao ha cache
/// grande valido para atualizar.
#[allow(clippy::too_many_arguments)]
fn refresh_large_preview(
    caches: &mut PreviewCaches,
    query: &dyn BlockQuery,
    definition: &Arc<MultiblockDefinition>,
    placement: &Placement,
    inventory: &[Option<ItemStack>],
    offhand: Option<&ItemStack>,
    instabuild: bool,
    now_millis: i64,
) -> Option<Arc<Preview>> {
    let preview = caches.cached_preview.as_ref().map(Arc::clone)?;
    let total = definition.pattern.cells.len();
    if total == 0 || definition.pattern.cells.len() != preview.cells.len() {
        return None;
    }
    if caches
        .refresh
        .as_ref()
        .is_some_and(|refresh| refresh.cells.len() != total)
    {
        caches.refresh = None;
    }
    if caches.refresh.is_none() {
        caches.refresh = Some(LargePreviewRefresh {
            cells: preview.cells.clone(),
            next: 0,
        });
    }
    let origin = definition.origin(placement.controller_pos, placement.rotation);
    let slice = total.div_ceil(PREVIEW_REFRESH_SLICES).max(1);
    let mut refresh = caches.refresh.take()?;
    let end = (refresh.next + slice).min(total);
    let mut index = refresh.next;
    while index < end {
        let cell = &definition.pattern.cells[index];
        refresh.cells[index] = build_preview_cell(
            caches,
            query,
            definition,
            origin,
            placement.rotation,
            placement.anchor_state,
            placement.placed,
            inventory,
            offhand,
            instabuild,
            cell,
        );
        index += 1;
    }
    refresh.next = end;
    if end < total {
        caches.refresh = Some(refresh);
        return Some(preview);
    }
    // Varredura completa: nada mudou -> mantem o mesmo preview e geometria.
    if refresh.cells == preview.cells {
        caches.cached_preview_at = now_millis;
        return Some(preview);
    }
    let cells = refresh.cells;
    let geometry = if cells.len() > LARGE_PREVIEW_CELLS {
        Some(Arc::new(build_large_preview_geometry(&cells)))
    } else {
        None
    };
    let updated = Arc::new(Preview { cells });
    caches.cached_geometry = geometry;
    caches.cached_preview = Some(Arc::clone(&updated));
    caches.cached_preview_at = now_millis;
    Some(updated)
}

/// `MultiblockPreviewRenderer.renderModels` (fallback 9.39): sem quads
/// assados por estado (`tessellate` vazio) nao ha geometria para submeter com
/// `WorldDepth`/textura; `draw_model_instances` exigiria um `ModelRef` valido
/// e resolveria o estado errado (modelo estatico sem o `part(IDLE)` da
/// ancora), entao o ponto de entrada fica vazio e mantem a ordem Java
/// models -> fill -> outline. A cor de cada ghost (`ghost_quad_color`) e' o
/// contrato puro coberto por teste para quando houver API de quads.
pub fn render_models(_draw: &mut dyn WorldDrawContext, _cells: &[PreviewCell]) {}

/// Celulas que recebem preenchimento: as `fallbackFill` do Java e, no
/// fallback sem modelos tessellados, as celulas com `alpha > 0` e sem quads.
fn cell_uses_fill(cell: &PreviewCell) -> bool {
    cell.fallback_fill || (cell.alpha > 0 && cell.quads.is_empty())
}

/// `MultiblockPreviewRenderer.renderFill`: 6 faces por celula, cor `cell.fill`,
/// em lotes de `HIGHLIGHT_BATCH_CELLS`. Em recusa (`DrawError`), loga e para.
pub fn render_fill(draw: &mut dyn WorldDrawContext, cells: &[PreviewCell]) {
    let selected: Vec<&PreviewCell> = cells.iter().filter(|cell| cell_uses_fill(cell)).collect();
    for chunk in selected.chunks(highlights::HIGHLIGHT_BATCH_CELLS) {
        let mut quads = Vec::with_capacity(chunk.len() * 6);
        for cell in chunk {
            quads.extend(highlights::fill_quads_for_cell(
                cell.pos,
                cell.fill,
                WorldDepth::Tested,
            ));
        }
        if let Err(error) = draw.quads(&quads) {
            log::warn!("multiblock preview fill refused: {error:?}");
            return;
        }
    }
}

/// `MultiblockPreviewRenderer.renderOutline`: 12 arestas por celula, cor
/// `cell.line`, largura `LINE_WIDTH`, em lotes de `HIGHLIGHT_BATCH_CELLS`.
pub fn render_outline(draw: &mut dyn WorldDrawContext, cells: &[PreviewCell]) {
    if cells.is_empty() {
        return;
    }
    for chunk in cells.chunks(highlights::HIGHLIGHT_BATCH_CELLS) {
        let mut lines = Vec::with_capacity(chunk.len() * 12);
        for cell in chunk {
            lines.extend(highlights::outline_lines_for_cell(
                cell.pos,
                cell.line,
                highlights::LINE_WIDTH,
                WorldDepth::Tested,
            ));
        }
        if let Err(error) = draw.lines(&lines) {
            log::warn!("multiblock preview outline refused: {error:?}");
            return;
        }
    }
}

/// Inset das linhas do contorno grande em relacao a face do bloco (o Java usa
/// `+0.003`/`+0.997` por celula; na grade canonica usamos o mesmo inset a
/// partir do plano inteiro, sem duplicar a aresta compartilhada).
const PREVIEW_LINE_INSET: f64 = 0.003;

fn preview_push_edge(
    edges: &mut BTreeMap<(u8, i32, i32, u32), Vec<(i32, i32)>>,
    axis: u8,
    fixed_a: i32,
    fixed_b: i32,
    color: u32,
    start: i32,
) {
    edges
        .entry((axis, fixed_a, fixed_b, color))
        .or_default()
        .push((start, start + 1));
}

fn preview_fill_quad(face: usize, min: [i32; 3], max: [i32; 3], color: u32) -> WorldQuad {
    let lo = [
        f64::from(min[0]) + 0.002,
        f64::from(min[1]) + 0.002,
        f64::from(min[2]) + 0.002,
    ];
    let hi = [
        f64::from(max[0]) + 0.998,
        f64::from(max[1]) + 0.998,
        f64::from(max[2]) + 0.998,
    ];
    let (x0, x1) = (lo[0], hi[0]);
    let (y0, y1) = (lo[1], hi[1]);
    let (z0, z1) = (lo[2], hi[2]);
    let corners = match face {
        0 => [[x0, y0, z0], [x0, y0, z1], [x1, y0, z1], [x1, y0, z0]],
        1 => [[x0, y1, z0], [x1, y1, z0], [x1, y1, z1], [x0, y1, z1]],
        2 => [[x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0]],
        3 => [[x0, y0, z1], [x0, y1, z1], [x1, y1, z1], [x1, y0, z1]],
        4 => [[x0, y0, z0], [x0, y1, z0], [x0, y1, z1], [x0, y0, z1]],
        _ => [[x1, y0, z0], [x1, y0, z1], [x1, y1, z1], [x1, y1, z0]],
    };
    WorldQuad::new(corners, color, WorldDepth::Tested)
}

/// Geometria otimizada do preview grande (9.61): preenchimento como o
/// `renderFill` do Java (6 faces por celula de fill), mas faces entre celulas
/// vizinhas de mesma cor sao omitidas e as expostas no mesmo plano/cor sao
/// fundidas em retangulos gulosos; contorno como o `renderOutline` do Java,
/// porem na malha externa: arestas de faces entre celulas ocupadas somem,
/// arestas compartilhadas viram uma linha so na grade canonica e corridas
/// colineares da mesma cor sao fundidas. O contorno exato do Java por celula
/// teria ~55k arestas no reator; a malha externa fundida nao e' amostrada nem
/// truncada aqui, apenas limitada pela capacidade fixa da view no render. Para
/// o reator de 11138 celulas a geometria cacheada fica em ~1.3k quads, e os
/// quads das faces viradas para longe da camera sao descartados no render.
pub fn build_large_preview_geometry(cells: &[PreviewCell]) -> PreviewGeometry {
    // --- Preenchimento -----------------------------------------------------
    let mut fill_cells: HashMap<[i32; 3], u32> = HashMap::new();
    for cell in cells {
        if cell_uses_fill(cell) {
            fill_cells.entry(cell.pos).or_insert(cell.fill);
        }
    }
    let mut quads = Vec::new();
    let mut face_ends = [0usize; 6];
    if !fill_cells.is_empty() {
        for face in 0..6 {
            let [ox, oy, oz] = PREVIEW_FACE_NEIGHBORS[face];
            let mut exposed: BTreeMap<[i32; 3], u32> = BTreeMap::new();
            for (&pos, &color) in &fill_cells {
                let neighbor = [pos[0] + ox, pos[1] + oy, pos[2] + oz];
                if fill_cells.get(&neighbor) == Some(&color) {
                    continue;
                }
                exposed.insert(pos, color);
            }
            let (u_axis, v_axis) = match face {
                0 | 1 => (0usize, 2usize),
                2 | 3 => (0, 1),
                _ => (1, 2),
            };
            while let Some((&start, &color)) = exposed.iter().next() {
                let min = start;
                let mut max = min;
                loop {
                    let mut next = min;
                    next[u_axis] = max[u_axis] + 1;
                    if exposed.get(&next) == Some(&color) {
                        max[u_axis] += 1;
                    } else {
                        break;
                    }
                }
                loop {
                    let v = max[v_axis] + 1;
                    let mut row_ok = true;
                    for u in min[u_axis]..=max[u_axis] {
                        let mut probe = min;
                        probe[u_axis] = u;
                        probe[v_axis] = v;
                        if exposed.get(&probe) != Some(&color) {
                            row_ok = false;
                            break;
                        }
                    }
                    if row_ok {
                        max[v_axis] = v;
                    } else {
                        break;
                    }
                }
                for u in min[u_axis]..=max[u_axis] {
                    for v in min[v_axis]..=max[v_axis] {
                        let mut probe = min;
                        probe[u_axis] = u;
                        probe[v_axis] = v;
                        exposed.remove(&probe);
                    }
                }
                quads.push(preview_fill_quad(face, min, max, color));
            }
            face_ends[face] = quads.len();
        }
    }

    // --- Contorno ----------------------------------------------------------
    // Malha externa: so faces expostas (sem vizinho ocupado) contribuem com
    // arestas; a chave usa planos inteiros da grade (sem o inset duplo por
    // celula do Java), entao arestas compartilhadas por vizinhos viram uma
    // linha so. (eixo, fixo_a, fixo_b, cor) -> segmentos unitarios [inicio, fim).
    let mut occupancy: HashMap<[i32; 3], ()> = HashMap::with_capacity(cells.len());
    for cell in cells {
        occupancy.insert(cell.pos, ());
    }
    let mut edges: BTreeMap<(u8, i32, i32, u32), Vec<(i32, i32)>> = BTreeMap::new();
    for cell in cells {
        let [x, y, z] = cell.pos;
        let color = cell.line;
        for face in 0..6 {
            let [ox, oy, oz] = PREVIEW_FACE_NEIGHBORS[face];
            if occupancy.contains_key(&[x + ox, y + oy, z + oz]) {
                continue;
            }
            match face {
                0 | 1 => {
                    let yf = if face == 0 { y } else { y + 1 };
                    preview_push_edge(&mut edges, 0, yf, z, color, x);
                    preview_push_edge(&mut edges, 0, yf, z + 1, color, x);
                    preview_push_edge(&mut edges, 2, x, yf, color, z);
                    preview_push_edge(&mut edges, 2, x + 1, yf, color, z);
                }
                2 | 3 => {
                    let zf = if face == 2 { z } else { z + 1 };
                    preview_push_edge(&mut edges, 0, y, zf, color, x);
                    preview_push_edge(&mut edges, 0, y + 1, zf, color, x);
                    preview_push_edge(&mut edges, 1, x, zf, color, y);
                    preview_push_edge(&mut edges, 1, x + 1, zf, color, y);
                }
                _ => {
                    let xf = if face == 4 { x } else { x + 1 };
                    preview_push_edge(&mut edges, 1, xf, z, color, y);
                    preview_push_edge(&mut edges, 1, xf, z + 1, color, y);
                    preview_push_edge(&mut edges, 2, xf, y, color, z);
                    preview_push_edge(&mut edges, 2, xf, y + 1, color, z);
                }
            }
        }
    }
    let mut lines = Vec::with_capacity(edges.len());
    for ((axis, fixed_a, fixed_b, color), mut intervals) in edges {
        intervals.sort_unstable();
        let fa = f64::from(fixed_a) + PREVIEW_LINE_INSET;
        let fb = f64::from(fixed_b) + PREVIEW_LINE_INSET;
        let mut merged: Vec<(i32, i32)> = Vec::with_capacity(intervals.len());
        for (start, end) in intervals {
            if let Some(last) = merged.last_mut()
                && start <= last.1
            {
                last.1 = last.1.max(end);
                continue;
            }
            merged.push((start, end));
        }
        for (start, end) in merged {
            let from_coord = f64::from(start) + PREVIEW_LINE_INSET;
            let to_coord = f64::from(end) - PREVIEW_LINE_INSET;
            let (from, to) = match axis {
                0 => ([from_coord, fa, fb], [to_coord, fa, fb]),
                1 => ([fa, from_coord, fb], [fa, to_coord, fb]),
                _ => ([fa, fb, from_coord], [fa, fb, to_coord]),
            };
            lines.push(WorldLine::new(
                from,
                to,
                color,
                highlights::LINE_WIDTH,
                WorldDepth::Tested,
            ));
        }
    }
    PreviewGeometry {
        quads,
        lines,
        face_ends,
    }
}

/// Submete a geometria grande respeitando a capacidade fixa da view
/// (`WorldDrawContext::usage`): deixa `PREVIEW_QUAD_RESERVE`/`LINE_RESERVE`
/// para outros listeners e corta o excedente sem recusar o lote inteiro.
/// Sem camera (`None`, caminho de testes) submete todos os quads; com camera,
/// descarta os quads de faces cujo normal aponta para o lado da camera
/// (back-face culling), que sao invisiveis/atras da estrutura.
pub fn render_preview_geometry(draw: &mut dyn WorldDrawContext, geometry: &PreviewGeometry) {
    render_preview_geometry_culled(draw, geometry, None);
}

pub fn render_preview_geometry_culled(
    draw: &mut dyn WorldDrawContext,
    geometry: &PreviewGeometry,
    camera: Option<[f64; 3]>,
) {
    let usage = draw.usage();
    let quad_budget = usage
        .quad_capacity
        .saturating_sub(usage.quads)
        .saturating_sub(PREVIEW_QUAD_RESERVE) as usize;
    let line_budget = usage
        .line_capacity
        .saturating_sub(usage.lines)
        .saturating_sub(PREVIEW_LINE_RESERVE) as usize;
    if let Some(camera) = camera {
        let mut quads_left = quad_budget;
        let mut scratch: Vec<WorldQuad> = Vec::new();
        let mut start = 0usize;
        'quads: for face in 0..6 {
            let end = geometry
                .face_ends
                .get(face)
                .copied()
                .unwrap_or(geometry.quads.len())
                .min(geometry.quads.len())
                .max(start);
            if end > start && quads_left > 0 {
                let slice = &geometry.quads[start..end];
                let normal = PREVIEW_FACE_NEIGHBORS[face];
                let nx = f64::from(normal[0]);
                let ny = f64::from(normal[1]);
                let nz = f64::from(normal[2]);
                scratch.clear();
                for quad in slice {
                    let p = quad.corners[0];
                    let dot = nx * (camera[0] - p[0])
                        + ny * (camera[1] - p[1])
                        + nz * (camera[2] - p[2]);
                    if dot > 0.0 {
                        scratch.push(*quad);
                        if scratch.len() >= quads_left {
                            break;
                        }
                    }
                }
                for chunk in scratch.chunks(PREVIEW_DRAW_QUAD_BATCH) {
                    if draw.quads(chunk).is_err() {
                        break 'quads;
                    }
                }
                quads_left = quads_left.saturating_sub(scratch.len());
            }
            start = end;
        }
    } else {
        let quad_count = geometry.quads.len().min(quad_budget);
        for chunk in geometry.quads[..quad_count].chunks(PREVIEW_DRAW_QUAD_BATCH) {
            if draw.quads(chunk).is_err() {
                break;
            }
        }
    }
    let line_count = geometry.lines.len().min(line_budget);
    for chunk in geometry.lines[..line_count].chunks(PREVIEW_DRAW_LINE_BATCH) {
        if draw.lines(chunk).is_err() {
            break;
        }
    }
}

/// Renderiza um `PreviewFrame` do caminho de producao: usa a geometria grande
/// cacheada quando existe (sem clonar celulas) e o caminho exato por celula
/// para previews pequenos.
pub fn render_preview_frame(draw: &mut dyn WorldDrawContext, frame: &PreviewFrame) {
    render_preview_frame_with_camera(draw, frame, None);
}

/// Como `render_preview_frame`, aplicando back-face culling nos quads da
/// geometria grande quando a posicao da camera e' conhecida.
pub fn render_preview_frame_with_camera(
    draw: &mut dyn WorldDrawContext,
    frame: &PreviewFrame,
    camera: Option<[f64; 3]>,
) {
    if frame.cells.is_empty() {
        return;
    }
    render_models(draw, &frame.cells);
    if let Some(geometry) = &frame.geometry {
        render_preview_geometry_culled(draw, geometry, camera);
    } else {
        render_fill(draw, &frame.cells);
        render_outline(draw, &frame.cells);
    }
}

/// Submissao do preview na ordem do Java: modelos, preenchimento, contorno.
/// Previews grandes usam a geometria otimizada (9.61); pequenos mantem o
/// caminho exato por celula/lote do Java.
pub fn render_preview(draw: &mut dyn WorldDrawContext, preview: &Preview) {
    if preview.cells.is_empty() {
        return;
    }
    render_models(draw, &preview.cells);
    if preview.cells.len() > LARGE_PREVIEW_CELLS {
        let geometry = build_large_preview_geometry(&preview.cells);
        render_preview_geometry(draw, &geometry);
    } else {
        render_fill(draw, &preview.cells);
        render_outline(draw, &preview.cells);
    }
}

/// Portao do `onSubmit`: `SubmitCustomGeometryEvent` no estagio `AfterLevel`,
/// com jogador/nivel, sem tela aberta e sem espectador.
pub fn preview_visible(
    stage: RenderLevelStage,
    player_present: bool,
    screen_open: bool,
    spectator: bool,
) -> bool {
    stage == RenderLevelStage::AfterLevel && player_present && !screen_open && !spectator
}

/// Valores vanilla de `block_interaction_range` em blocos (fallback quando o
/// atributo do jogador local nao esta disponivel no host).
pub const SURVIVAL_BLOCK_REACH: f32 = 4.5;
pub const CREATIVE_BLOCK_REACH: f32 = 5.0;

/// `Player.blockInteractionRange()` a partir do atributo
/// `minecraft:block_interaction_range` lido do jogador local; valores ausentes,
/// nao finitos ou nao positivos caem no default vanilla por modo.
pub fn block_reach_from_attribute(attribute: Option<f64>, instabuild: bool) -> f32 {
    attribute
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(|value| value as f32)
        .unwrap_or(if instabuild {
            CREATIVE_BLOCK_REACH
        } else {
            SURVIVAL_BLOCK_REACH
        })
}

/// Vetor unitario de visao a partir de yaw/pitch em graus (`Entity.getViewVector`).
pub fn view_vector(yaw_degrees: f32, pitch_degrees: f32) -> [f64; 3] {
    let yaw = f64::from(yaw_degrees).to_radians();
    let pitch = f64::from(pitch_degrees).to_radians();
    [
        -yaw.sin() * pitch.cos(),
        -pitch.sin(),
        yaw.cos() * pitch.cos(),
    ]
}

/// Face aproximada de um `Hit` de `raycast` (que nao traz a direcao) a partir
/// do ponto de impacto: o eixo com coordenada local mais proxima de 0 ou 1 e
/// o sinal correspondente.
pub fn face_from_hit_point(pos: [i32; 3], point: [f64; 3]) -> [i32; 3] {
    let local = [
        point[0] - f64::from(pos[0]),
        point[1] - f64::from(pos[1]),
        point[2] - f64::from(pos[2]),
    ];
    let mut best_axis = 1usize;
    let mut best_sign = 1i32;
    let mut best_distance = f64::INFINITY;
    for (axis, value) in local.iter().enumerate() {
        let near_zero = value.abs();
        let near_one = (1.0 - *value).abs();
        let (distance, sign) = if near_zero <= near_one {
            (near_zero, -1)
        } else {
            (near_one, 1)
        };
        if distance < best_distance {
            best_distance = distance;
            best_axis = axis;
            best_sign = sign;
        }
    }
    let mut face = [0, 0, 0];
    face[best_axis] = best_sign;
    face
}

/// Revisao de inventario fallback (item + quantidade por slot + offhand).
/// Equivale ao `getTimesChanged()` no que o preview observa (presenca de
/// itens para `findPlacementState`).
pub fn inventory_revision_fingerprint(
    inventory: &[Option<ItemStack>],
    offhand: Option<&ItemStack>,
) -> i32 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    inventory.len().hash(&mut hasher);
    for slot in inventory {
        match slot {
            Some(stack) => {
                1u8.hash(&mut hasher);
                stack.item().hash(&mut hasher);
                stack.count().hash(&mut hasher);
            }
            None => 0u8.hash(&mut hasher),
        }
    }
    match offhand {
        Some(stack) => {
            1u8.hash(&mut hasher);
            stack.item().hash(&mut hasher);
            stack.count().hash(&mut hasher);
        }
        None => 0u8.hash(&mut hasher),
    }
    hasher.finish() as i32
}

fn player_eye(host: &dyn ClientHost, player: mod_api::PlayerRef) -> Option<[f64; 3]> {
    let host_ref: &dyn Host = host;
    let entity = player.entity();
    if let Some(eye) = entity.eye_position(host_ref) {
        return Some(eye);
    }
    let position = entity.position(host_ref)?;
    let eye_height = entity.eye_height(host_ref).unwrap_or(1.62);
    Some([position[0], position[1] + eye_height, position[2]])
}

/// Converte o alvo do cliente em `ViewHit`: `crosshair_target()` da a face
/// exata quando ha bloco/entidade no alcance normal; sem alvo, o pick
/// estendido `raycast(reach+20)` encontra blocos distantes (pin/preview).
fn view_hit_from_host(host: &dyn ClientHost, reach: f32) -> ViewHit {
    match host.crosshair_target() {
        Some(CrosshairTarget::Block { pos, hit, .. }) => ViewHit::Block {
            pos: [pos.x, pos.y, pos.z],
            face: hit.face,
            inside: hit.inside,
        },
        // O pick do Java (`player.pick(reach + 20, partialTick, false)`) e'
        // so de blocos: entidade no crosshair nao impede achar o bloco atras
        // dela (nem um bloco distante), entao cai no raycast estendido.
        _ => match host.raycast(reach + 20.0) {
            Some(hit) => ViewHit::Block {
                pos: [hit.block_x, hit.block_y, hit.block_z],
                face: face_from_hit_point(
                    [hit.block_x, hit.block_y, hit.block_z],
                    [hit.x, hit.y, hit.z],
                ),
                inside: false,
            },
            None => ViewHit::Miss,
        },
    }
}

/// Contexto do jogador local extraido do cliente.
struct LocalView {
    dimension: &'static str,
    facing: Direction,
    eye: [f64; 3],
    view: [f64; 3],
    reach: f32,
    instabuild: bool,
    main_held: Option<ItemStack>,
    offhand: Option<ItemStack>,
    inventory: Vec<Option<ItemStack>>,
    hit: ViewHit,
}

fn local_view(host: &dyn ClientHost) -> Option<LocalView> {
    let player = host.local_player()?;
    let dimension = host.dimension();
    let [yaw, pitch] = host.local_rotation()?;
    let eye = player_eye(host, player)?;
    let host_ref: &dyn Host = host;
    let instabuild = player
        .abilities(host_ref)
        .map(|abilities| abilities.instabuild)
        .unwrap_or(false);
    let reach_attribute = host_ref
        .living(player.entity())
        .and_then(|living| living.attribute_value(host_ref, "minecraft:block_interaction_range"));
    let reach = block_reach_from_attribute(reach_attribute, instabuild);
    let main_held = host.local_held_stack(Hand::Main);
    let offhand = host.local_held_stack(Hand::Off);
    let inventory = host.local_inventory().unwrap_or_default();
    let hit = view_hit_from_host(host, reach);
    Some(LocalView {
        dimension,
        facing: state::horizontal_from_yaw(yaw),
        eye,
        view: view_vector(yaw, pitch),
        reach,
        instabuild,
        main_held,
        offhand,
        inventory,
        hit,
    })
}

/// Portao comum de `onAttack`/`onSubmit` do Java: sem tela aberta e jogador
/// nao espectador.
fn interaction_gate_allows(screen_open: bool, spectator: bool) -> bool {
    !screen_open && !spectator
}

/// Hook `interaction_key_mapping_triggered`: `onAttack` do Java quando a
/// tecla e' ataque e nao ha tela aberta (o `onAttack` ainda filtra jogador,
/// nivel e espectador). Nao cancela o evento.
pub fn on_attack_key(host: &dyn ClientHost) {
    let Some(player) = host.local_player() else {
        return;
    };
    let host_ref: &dyn Host = host;
    let screen_open = host.current_screen().is_some();
    let spectator = player.is_spectator(host_ref).unwrap_or(false);
    if !interaction_gate_allows(screen_open, spectator) {
        return;
    }
    let dimension = host.dimension();
    let Some(level) = host.level(dimension) else {
        return;
    };
    let Some(view) = local_view(host) else {
        return;
    };
    let query = HostWorld::new(host, level, dimension);
    let held = held_controller(&query, view.main_held.as_ref(), view.offhand.as_ref());
    lock_state().on_attack(
        &query,
        view.dimension,
        view.hit,
        view.eye,
        view.view,
        view.reach,
        view.facing,
        held,
    );
}

/// Hook `submit_custom_geometry` (cliente; NeoForge `SubmitCustomGeometryEvent`):
/// `onSubmit` do preview, chamado antes dos destaques (`highlights`), como o
/// `onSubmitCustomGeometry` do Java (preview -> bloqueados -> boosters).
pub fn submit_custom_geometry(
    host: &dyn ClientHost,
    view: &WorldRenderView,
    draw: &mut dyn WorldDrawContext,
) {
    let Some(player) = host.local_player() else {
        return;
    };
    let screen_open = host.current_screen().is_some();
    let host_ref: &dyn Host = host;
    let spectator = player.is_spectator(host_ref).unwrap_or(false);
    if !preview_visible(
        RenderLevelStage::AfterLevel,
        true,
        screen_open,
        spectator,
    ) {
        return;
    }
    let dimension = host.dimension();
    let Some(level) = host.level(dimension) else {
        return;
    };
    let Some(local) = local_view(host) else {
        return;
    };
    let now_millis = crate::network::client_now_millis(host);
    // Recarga de recursos/modelos e mudancas de definicao incrementam o epoch
    // em `client_model`, invalidando o preview em cache como o `modelSet` do
    // Java apos `requestModelDataUpdate` (o SDK nao expoe invalidacao de secao).
    let model_set_epoch = crate::client_model::model_set_epoch();
    let query = HostWorld::new(host, level, dimension);
    let mut state = lock_state();
    let inventory_revision =
        state.update_inventory_revision(&local.inventory, local.offhand.as_ref());
    let preview = state.on_submit(
        &query,
        local.dimension,
        local.hit,
        local.eye,
        local.view,
        local.reach,
        local.facing,
        local.main_held.as_ref(),
        local.offhand.as_ref(),
        &local.inventory,
        local.instabuild,
        inventory_revision,
        model_set_epoch,
        now_millis,
    );
    if let Some(frame) = preview {
        if !frame.cells.is_empty() {
            let camera = Some(view.camera);
            render_preview_frame_with_camera(draw, &frame, camera);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::sync::{Mutex, OnceLock};

    use horizon_mod_runtime::block_definitions::BlockDefinition;
    use mod_api::prelude::ItemsHost;
    use mod_api::testing::FakeHost;
    use mod_api::{BlockKey, Compound, Identifier, ItemKey, WorldLine, WorldQuad};

    use super::*;
    use crate::{components, content};
    use crate::definitions::types::{
        MatcherKind, MultiblockModel, MultiblockPattern, MultiblockShape, MultiblockSounds,
        MultiblockTextures, MultiblockType, PatternCell,
    };
    use crate::query::BlockQuery;
    use crate::state::REGISTRY_TEST_LOCK;

    struct Blocks {
        stone: BlockKey,
        planks: BlockKey,
        glass: BlockKey,
        air: BlockKey,
        barrier: BlockKey,
        controller: BlockKey,
        stone_state: BlockState,
        planks_state: BlockState,
        glass_state: BlockState,
        air_state: BlockState,
        barrier_state: BlockState,
        controller_default: BlockState,
        controller_south: BlockState,
        controller_east: BlockState,
        controller_west: BlockState,
        controller_formed: BlockState,
    }

    fn blocks() -> &'static Blocks {
        static BLOCKS: OnceLock<Blocks> = OnceLock::new();
        BLOCKS.get_or_init(|| {
            let names = [
                "minecraft:stone",
                "minecraft:oak_planks",
                "minecraft:glass",
                "minecraft:air",
                "minecraft:barrier",
                content::CONTROLLER,
            ];
            let mut input = mod_api::__private::parts_installation::InstalledInput::default();
            for name in names {
                input
                    .registry_keys
                    .blocks
                    .request("infinity_nexus_multiblock", name)
                    .expect("request test block");
            }
            mod_api::__private::parts_installation::install(input);
            let definition = |_: &str| {
                BlockDefinition::new(&[&Default::default()], 0)
                    .map_err(|error| format!("{error:?}"))
            };
            mod_api::__private::resolve_block_keys(names, definition)
                .expect("resolve test blocks");
            let block = |name: &str| mod_api::__private::block_key(name).expect("block key");
            let stone = block("minecraft:stone");
            let planks = block("minecraft:oak_planks");
            let glass = block("minecraft:glass");
            let air = block("minecraft:air");
            let barrier = block("minecraft:barrier");
            let controller = block(content::CONTROLLER);
            let state = |block: BlockKey, ordinal: u16| -> BlockState {
                mod_api::BlockStateRecord::new(block, ordinal).into()
            };
            Blocks {
                stone,
                planks,
                glass,
                air,
                barrier,
                controller,
                stone_state: state(stone, 0),
                planks_state: state(planks, 0),
                glass_state: state(glass, 0),
                air_state: state(air, 0),
                barrier_state: state(barrier, 0),
                controller_default: state(controller, 0),
                controller_south: state(controller, 1),
                controller_east: state(controller, 2),
                controller_west: state(controller, 3),
                controller_formed: state(controller, 4),
            }
        })
    }

    struct TestWorld {
        blocks: &'static Blocks,
        items: HashMap<String, ItemKey>,
        block_names: HashMap<BlockKey, String>,
        item_blocks: HashMap<ItemKey, BlockKey>,
        tag_members: HashMap<String, Vec<BlockKey>>,
        block_order: Vec<BlockKey>,
        properties: HashMap<BlockState, Vec<(String, String)>>,
        with_property: HashMap<(BlockState, String, String), BlockState>,
        base_state: HashMap<BlockKey, BlockState>,
        replaceable: HashSet<BlockState>,
        states: RefCell<HashMap<[i32; 3], BlockState>>,
        be_present: RefCell<HashSet<[i32; 3]>>,
        be_data: RefCell<HashMap<[i32; 3], Compound>>,
        block_state_calls: RefCell<usize>,
    }

    fn test_world() -> TestWorld {
        let blocks = blocks();
        let mut host = FakeHost::new();
        let item_ids = [
            "minecraft:stone",
            "minecraft:oak_planks",
            "minecraft:glass",
            "minecraft:barrier",
            "minecraft:stick",
            content::CONTROLLER,
        ];
        host.registries
            .resolve_items(
                item_ids
                    .iter()
                    .map(|id| Identifier::parse(id).expect("item id")),
            )
            .expect("resolve items");
        let mut items = HashMap::new();
        for id in item_ids {
            items.insert(
                id.to_string(),
                host.item_key(&Identifier::parse(id).expect("item id"))
                    .expect("item key"),
            );
        }
        let mut block_names = HashMap::new();
        block_names.insert(blocks.stone, "minecraft:stone".to_string());
        block_names.insert(blocks.planks, "minecraft:oak_planks".to_string());
        block_names.insert(blocks.glass, "minecraft:glass".to_string());
        block_names.insert(blocks.barrier, "minecraft:barrier".to_string());
        block_names.insert(blocks.controller, content::CONTROLLER.to_string());
        let mut item_blocks = HashMap::new();
        for id in [
            "minecraft:stone",
            "minecraft:oak_planks",
            "minecraft:glass",
            "minecraft:barrier",
            content::CONTROLLER,
        ] {
            let block = match id {
                "minecraft:stone" => blocks.stone,
                "minecraft:oak_planks" => blocks.planks,
                "minecraft:glass" => blocks.glass,
                "minecraft:barrier" => blocks.barrier,
                _ => blocks.controller,
            };
            item_blocks.insert(items[id], block);
        }
        let mut tag_members = HashMap::new();
        tag_members.insert(
            "minecraft:stone_bricks".to_string(),
            vec![blocks.stone, blocks.planks],
        );
        let mut base_state = HashMap::new();
        base_state.insert(blocks.stone, blocks.stone_state);
        base_state.insert(blocks.planks, blocks.planks_state);
        base_state.insert(blocks.glass, blocks.glass_state);
        base_state.insert(blocks.air, blocks.air_state);
        base_state.insert(blocks.barrier, blocks.barrier_state);
        base_state.insert(blocks.controller, blocks.controller_default);

        let mut properties = HashMap::new();
        let controller_props = |facing: &str, formed: &str| {
            vec![
                ("facing".to_string(), facing.to_string()),
                ("formed".to_string(), formed.to_string()),
                ("processing".to_string(), "false".to_string()),
                ("building".to_string(), "false".to_string()),
            ]
        };
        properties.insert(
            blocks.controller_default,
            controller_props("north", "false"),
        );
        properties.insert(
            blocks.controller_south,
            controller_props("south", "false"),
        );
        properties.insert(blocks.controller_east, controller_props("east", "false"));
        properties.insert(blocks.controller_west, controller_props("west", "false"));
        properties.insert(
            blocks.controller_formed,
            controller_props("north", "true"),
        );
        properties.insert(
            blocks.planks_state,
            vec![("facing".to_string(), "north".to_string())],
        );

        let mut with_property = HashMap::new();
        with_property.insert(
            (
                blocks.controller_default,
                "facing".to_string(),
                "north".to_string(),
            ),
            blocks.controller_default,
        );
        with_property.insert(
            (
                blocks.controller_default,
                "facing".to_string(),
                "south".to_string(),
            ),
            blocks.controller_south,
        );
        with_property.insert(
            (
                blocks.controller_default,
                "facing".to_string(),
                "east".to_string(),
            ),
            blocks.controller_east,
        );
        with_property.insert(
            (
                blocks.controller_default,
                "facing".to_string(),
                "west".to_string(),
            ),
            blocks.controller_west,
        );

        let mut replaceable = HashSet::new();
        replaceable.insert(blocks.air_state);
        TestWorld {
            blocks,
            items,
            block_names,
            item_blocks,
            tag_members,
            block_order: vec![
                blocks.stone,
                blocks.planks,
                blocks.glass,
                blocks.air,
                blocks.barrier,
            ],
            properties,
            with_property,
            base_state,
            replaceable,
            states: RefCell::new(HashMap::new()),
            be_present: RefCell::new(HashSet::new()),
            be_data: RefCell::new(HashMap::new()),
            block_state_calls: RefCell::new(0),
        }
    }

    impl TestWorld {
        fn set_state(&self, pos: [i32; 3], state: BlockState) {
            self.states.borrow_mut().insert(pos, state);
        }

        fn clear_state(&self, pos: [i32; 3]) {
            self.states.borrow_mut().remove(&pos);
        }

        fn set_be_defined(&self, pos: [i32; 3], definition_id: &str) {
            let mut nbt = Compound::new();
            state::set_definition_id_key(&mut nbt, Some(definition_id));
            self.be_present.borrow_mut().insert(pos);
            self.be_data.borrow_mut().insert(pos, nbt);
        }

        fn set_be_present_without_data(&self, pos: [i32; 3]) {
            self.be_present.borrow_mut().insert(pos);
            self.be_data.borrow_mut().remove(&pos);
        }

        fn block_state_calls(&self) -> usize {
            *self.block_state_calls.borrow()
        }
    }

    impl BlockQuery for TestWorld {
        fn block_state(&self, pos: [i32; 3]) -> Option<BlockState> {
            *self.block_state_calls.borrow_mut() += 1;
            self.states.borrow().get(&pos).copied()
        }
        fn block_state_id(&self, _name: &str) -> Option<BlockState> {
            None
        }
        fn block_state_default(&self, block: BlockKey) -> Option<BlockState> {
            self.base_state.get(&block).copied()
        }
        fn block_in_tag(&self, block: BlockKey, tag: &str) -> Option<bool> {
            Some(
                self.tag_members
                    .get(tag)
                    .is_some_and(|members| members.contains(&block)),
            )
        }
        fn block_name(&self, block: BlockKey) -> Option<String> {
            self.block_names.get(&block).cloned()
        }
        fn block_key(&self, id: &str) -> Option<BlockKey> {
            match id {
                "minecraft:stone" => Some(self.blocks.stone),
                "minecraft:oak_planks" => Some(self.blocks.planks),
                "minecraft:glass" => Some(self.blocks.glass),
                "minecraft:air" => Some(self.blocks.air),
                "minecraft:barrier" => Some(self.blocks.barrier),
                value if value == content::CONTROLLER => Some(self.blocks.controller),
                _ => None,
            }
        }
        fn block_keys(&self) -> Vec<BlockKey> {
            self.block_order.clone()
        }
        fn item_key(&self, id: &str) -> Option<ItemKey> {
            self.items.get(id).copied()
        }
        fn block_item(&self, block: BlockKey) -> Option<ItemKey> {
            let name = self.block_names.get(&block)?;
            self.items.get(name).copied()
        }
        fn item_block(&self, item: ItemKey) -> Option<BlockKey> {
            self.item_blocks.get(&item).copied()
        }
        fn state_property(&self, state: BlockState, key: &str) -> Option<String> {
            self.properties
                .get(&state)
                .and_then(|props| props.iter().find(|(name, _)| name == key))
                .map(|(_, value)| value.clone())
        }
        fn state_with_property(
            &self,
            state: BlockState,
            key: &str,
            value: &str,
        ) -> Option<BlockState> {
            self.with_property
                .get(&(state, key.to_string(), value.to_string()))
                .copied()
                .or(Some(state))
        }
        fn rotated(
            &self,
            state: BlockState,
            _pos: [i32; 3],
            _rotation: StructureRotation,
        ) -> Option<BlockState> {
            Some(state)
        }
        fn replaceable(&self, state: BlockState) -> Option<bool> {
            Some(self.replaceable.contains(&state))
        }
        fn block_entity_data_at(&self, pos: [i32; 3]) -> Option<Compound> {
            self.be_data.borrow().get(&pos).cloned()
        }
        fn block_entity_present_at(&self, pos: [i32; 3]) -> bool {
            self.be_present.borrow().contains(&pos)
        }
        fn is_loaded(&self, _pos: [i32; 3]) -> bool {
            true
        }
        fn game_time(&self) -> Option<i64> {
            Some(0)
        }
        fn dimension(&self) -> &str {
            "minecraft:overworld"
        }
    }

    fn matcher_block(block_id: &str) -> BlockMatcher {
        BlockMatcher {
            kind: MatcherKind::Block {
                block_id: block_id.to_string(),
            },
        }
    }

    fn matcher_tag(tag_id: &str) -> BlockMatcher {
        BlockMatcher {
            kind: MatcherKind::Tag {
                tag_id: tag_id.to_string(),
            },
        }
    }

    fn pattern_cell(
        x: i32,
        y: i32,
        z: i32,
        symbol: char,
        matcher: Option<BlockMatcher>,
        anchor: bool,
    ) -> PatternCell {
        PatternCell {
            x,
            y,
            z,
            symbol,
            matcher,
            anchor,
        }
    }

    fn definition_with(
        id: &str,
        cells: Vec<PatternCell>,
        size: [i32; 3],
    ) -> MultiblockDefinition {
        MultiblockDefinition {
            id: id.to_string(),
            schema_version: 1,
            mtype: MultiblockType::Storage,
            priority: 0,
            tier: 0,
            pattern: MultiblockPattern {
                cells,
                upgrade_cells: Vec::new(),
                anchor_offset: [0, 0, 0],
                anchor: 'A',
                upgrade_key: None,
                size_x: size[0],
                size_y: size[1],
                size_z: size[2],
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
            resource_configs: Default::default(),
            resource_tanks: Default::default(),
            recipe: None,
        }
    }

    /// Controlador + uma celula de pedra: o caso minimo para materiais/pin.
    fn stone_definition(id: &str) -> MultiblockDefinition {
        definition_with(
            id,
            vec![
                pattern_cell(0, 0, 0, 'A', None, true),
                pattern_cell(1, 0, 0, 'S', Some(matcher_block("minecraft:stone")), false),
            ],
            [2, 1, 1],
        )
    }

    /// Controlador + pedra + vidro + tag: exercita todos os ramos de cor.
    fn preview_definition(id: &str) -> MultiblockDefinition {
        definition_with(
            id,
            vec![
                pattern_cell(0, 0, 0, 'A', None, true),
                pattern_cell(1, 0, 0, 'S', Some(matcher_block("minecraft:stone")), false),
                pattern_cell(2, 0, 0, 'G', Some(matcher_block("minecraft:glass")), false),
                pattern_cell(3, 0, 0, 'T', Some(matcher_tag("minecraft:stone_bricks")), false),
            ],
            [4, 1, 1],
        )
    }

    fn item_stack(world: &TestWorld, id: &str) -> ItemStack {
        ItemStack::of(world.items[id])
    }

    fn controller_stack(world: &TestWorld, definition_id: Option<&str>) -> ItemStack {
        let stack = item_stack(world, content::CONTROLLER);
        match definition_id {
            Some(id) => components::with_definition(stack, id),
            None => stack,
        }
    }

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

    fn placement(
        definition_id: &str,
        controller_pos: [i32; 3],
        rotation: StructureRotation,
        anchor_state: BlockState,
        placed: bool,
    ) -> Placement {
        Placement {
            dimension: "minecraft:overworld".to_string(),
            definition_id: definition_id.to_string(),
            controller_pos,
            rotation,
            anchor_state,
            placed,
        }
    }

    fn cell_at(render: &Preview, pos: [i32; 3]) -> &PreviewCell {
        render
            .cells
            .iter()
            .find(|cell| cell.pos == pos)
            .unwrap_or_else(|| panic!("celula ausente em {pos:?}"))
    }

    fn paint(cell: &PreviewCell) -> (u32, u32) {
        (cell.fill, cell.line)
    }

    #[test]
    fn constants_match_java_renderer() {
        assert_eq!(MATCH_FILL, 0x4036_C75A);
        assert_eq!(MATCH_LINE, 0xCC4A_E070);
        assert_eq!(PLACE_FILL, 0x40FF_C107);
        assert_eq!(PLACE_LINE, 0xCCFF_D54A);
        assert_eq!(MISSING_FILL, 0x40FF_7A1A);
        assert_eq!(MISSING_LINE, 0xCCFF_9F4A);
        assert_eq!(BLOCKED_FILL, 0x4DE5_3935);
        assert_eq!(BLOCKED_LINE, 0xDDFF_5A50);
        assert_eq!(BOOSTER_FILL, 0x40FF_C107);
        assert_eq!(BOOSTER_LINE, 0xDDFF_D54A);
        assert_eq!(ANCHOR_FILL, 0x4029_B6F6);
        assert_eq!(ANCHOR_LINE, 0xCC67_D4FF);
        assert_eq!(PLACE_ALPHA, 0x66);
        assert_eq!(MISSING_ALPHA, 0x66);
        assert_eq!(ANCHOR_ALPHA, 0x99);
        assert_eq!(PREVIEW_CACHE_MILLIS, 100);
        assert_eq!(highlights::LINE_WIDTH, 2.0);
        assert_eq!(highlights::HIGHLIGHT_BATCH_CELLS, 128);
        assert_eq!(SURVIVAL_BLOCK_REACH, 4.5);
        assert_eq!(CREATIVE_BLOCK_REACH, 5.0);
    }

    #[test]
    fn clear_caches_matches_java_fields() {
        let blocks = blocks();
        let mut caches = PreviewCaches::new();
        caches.material_rotation = StructureRotation::Clockwise90;
        caches.material_instabuild = true;
        caches.cached_preview_at = 4242;
        caches.material_inventory_revision = 7;
        caches.material_definition = Some(Arc::new(stone_definition("test:stone")));
        caches.materials.insert(
            preview::matcher_signature(&matcher_block("minecraft:stone")),
            Material {
                state: Some(blocks.stone_state),
                has_item: true,
            },
        );
        caches.cached_preview = Some(Arc::new(Preview {
            cells: vec![PreviewCell {
                pos: [1, 2, 3],
                quads: Vec::new(),
                fill: MATCH_FILL,
                line: MATCH_LINE,
                alpha: 0,
                fallback_fill: false,
                model_state: None,
            }],
        }));
        caches.cached_preview_key = Some(PreviewKey {
            dimension: "minecraft:overworld".to_string(),
            definition: Arc::new(stone_definition("test:stone")),
            controller_pos: [0, 64, 0],
            rotation: StructureRotation::None,
            placed: true,
            anchor_state: blocks.controller_default,
            model_set_epoch: 0,
            inventory_revision: 7,
            instabuild: true,
        });
        let mut state = RendererState {
            caches,
            pinned: Some(placement(
                "test:stone",
                [0, 64, 0],
                StructureRotation::None,
                blocks.controller_default,
                false,
            )),
            inventory_snapshot: None,
            inventory_revision: 0,
        };
        state.clear_caches();

        assert!(state.pinned.is_none());
        assert!(state.caches.materials.is_empty());
        assert!(state.caches.material_definition.is_none());
        assert_eq!(state.caches.material_inventory_revision, i32::MIN);
        assert!(state.caches.cached_preview.is_none());
        assert!(state.caches.cached_preview_key.is_none());
        // Java preserva estes tres campos.
        assert_eq!(state.caches.material_rotation, StructureRotation::Clockwise90);
        assert!(state.caches.material_instabuild);
        assert_eq!(state.caches.cached_preview_at, 4242);

        // `PreviewCaches::clearCaches` isolado tem a mesma regra.
        let mut only_caches = state.caches;
        only_caches.material_rotation = StructureRotation::Counterclockwise90;
        only_caches.material_instabuild = false;
        only_caches.cached_preview_at = 99;
        only_caches.material_definition = Some(Arc::new(stone_definition("test:stone")));
        only_caches.material_inventory_revision = 3;
        only_caches.clear_caches();
        assert!(only_caches.material_definition.is_none());
        assert_eq!(only_caches.material_inventory_revision, i32::MIN);
        assert_eq!(
            only_caches.material_rotation,
            StructureRotation::Counterclockwise90
        );
        assert!(!only_caches.material_instabuild);
        assert_eq!(only_caches.cached_preview_at, 99);
    }

    /// Testes que tocam o estado global `preview_render::STATE`.
    static GLOBAL_STATE_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn global_clear_caches_clears_pin_and_caches() {
        let _guard = GLOBAL_STATE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let blocks = blocks();
        {
            let mut state = lock_state();
            state.pinned = Some(placement(
                "test:stone",
                [0, 64, 0],
                StructureRotation::None,
                blocks.controller_default,
                false,
            ));
            state.caches.material_rotation = StructureRotation::Clockwise90;
            state.caches.material_instabuild = true;
            state.caches.cached_preview_at = 4242;
            state.caches.material_inventory_revision = 9;
            state.caches.material_definition = Some(Arc::new(stone_definition("test:stone")));
        }
        clear_caches();
        {
            let state = lock_state();
            assert!(state.pinned.is_none());
            assert!(state.caches.material_definition.is_none());
            assert_eq!(state.caches.material_inventory_revision, i32::MIN);
            assert_eq!(state.caches.material_rotation, StructureRotation::Clockwise90);
            assert!(state.caches.material_instabuild);
            assert_eq!(state.caches.cached_preview_at, 4242);
        }
        assert!(pinned_snapshot().is_none());
        // Devolve o estado global ao padrao para nao afetar outros testes.
        {
            let mut state = lock_state();
            state.caches.material_rotation = StructureRotation::None;
            state.caches.material_instabuild = false;
            state.caches.cached_preview_at = 0;
        }
    }

    #[test]
    fn held_controller_prefers_main_hand_then_offhand() {
        let world = test_world();
        let main_a = controller_stack(&world, Some("test:a"));
        let off_b = controller_stack(&world, Some("test:b"));
        let stone = item_stack(&world, "minecraft:stone");
        let stick = item_stack(&world, "minecraft:stick");

        assert!(is_controller_stack(&world, &main_a));
        assert!(!is_controller_stack(&world, &stone));
        assert!(!is_controller_stack(&world, &stick));

        let main = held_controller(&world, Some(&main_a), Some(&off_b)).expect("main");
        assert_eq!(components::definition_of(main).as_deref(), Some("test:a"));
        let off = held_controller(&world, Some(&stone), Some(&off_b)).expect("offhand");
        assert_eq!(components::definition_of(off).as_deref(), Some("test:b"));
        let off_after_stick = held_controller(&world, Some(&stick), Some(&off_b)).expect("offhand");
        assert_eq!(
            components::definition_of(off_after_stick).as_deref(),
            Some("test:b")
        );
        assert!(held_controller(&world, Some(&stone), Some(&stone)).is_none());
        assert!(held_controller(&world, None, None).is_none());
    }

    #[test]
    fn resolve_controller_hit_with_definition_is_placed() {
        let world = test_world();
        let definition = stone_definition("test:preview");
        with_definitions(vec![definition.clone()], || {
            let pos = [10, 64, 10];
            world.set_state(pos, world.blocks.controller_default);
            world.set_be_defined(pos, "test:preview");
            let result = resolve_placement(
                &world,
                "minecraft:overworld",
                ViewHit::Block {
                    pos,
                    face: [1, 0, 0],
                    inside: false,
                },
                [0.0, 70.0, 0.0],
                [0.0, 0.0, 1.0],
                4.5,
                Direction::South,
                None,
            )
            .expect("placement");
            assert_eq!(
                result,
                Placement {
                    dimension: "minecraft:overworld".to_string(),
                    definition_id: "test:preview".to_string(),
                    controller_pos: pos,
                    // Controlador default olha para north -> CW180.
                    rotation: StructureRotation::Clockwise180,
                    anchor_state: world.blocks.controller_default,
                    placed: true,
                }
            );
            // O ramo do controlador colocado nao depende do item na mao.
            let with_other = resolve_placement(
                &world,
                "minecraft:overworld",
                ViewHit::Block {
                    pos,
                    face: [1, 0, 0],
                    inside: false,
                },
                [0.0, 70.0, 0.0],
                [0.0, 0.0, 1.0],
                4.5,
                Direction::North,
                Some(&controller_stack(&world, Some("test:outra"))),
            )
            .expect("placed independe da mao");
            assert_eq!(with_other.definition_id, "test:preview");
            assert!(with_other.placed);
        });
    }

    #[test]
    fn resolve_controller_hit_without_definition_returns_none_before_held_fallback() {
        let world = test_world();
        let definition = stone_definition("test:preview");
        with_definitions(vec![definition], || {
            let held = controller_stack(&world, Some("test:preview"));
            let pos = [3, 64, 3];
            world.set_state(pos, world.blocks.controller_default);

            // BE presente, mas sem Definition: o Java retorna null e nao cai
            // para o controlador da mao.
            world.set_be_present_without_data(pos);
            assert_eq!(
                resolve_placement(
                    &world,
                    "minecraft:overworld",
                    ViewHit::Block {
                        pos,
                        face: [0, 1, 0],
                        inside: false
                    },
                    [0.0, 70.0, 0.0],
                    [0.0, 0.0, 1.0],
                    4.5,
                    Direction::South,
                    Some(&held),
                ),
                None
            );

            // BE presente com Definition desconhecida: `definition()` null.
            world.set_be_defined(pos, "test:nao_existe");
            assert_eq!(
                resolve_placement(
                    &world,
                    "minecraft:overworld",
                    ViewHit::Block {
                        pos,
                        face: [0, 1, 0],
                        inside: false
                    },
                    [0.0, 70.0, 0.0],
                    [0.0, 0.0, 1.0],
                    4.5,
                    Direction::South,
                    Some(&held),
                ),
                None
            );

            // Sem BE no bloco: cai no ramo da mao (placed = false).
            world.be_present.borrow_mut().remove(&pos);
            world.be_data.borrow_mut().remove(&pos);
            let fallback = resolve_placement(
                &world,
                "minecraft:overworld",
                ViewHit::Block {
                    pos,
                    face: [0, 1, 0],
                    inside: false,
                },
                [0.0, 70.0, 0.0],
                [0.0, 0.0, 1.0],
                4.5,
                Direction::North,
                Some(&held),
            )
            .expect("fallback para a mao");
            assert!(!fallback.placed);
            // Controlador nao e' substituivel: pos + face.
            assert_eq!(fallback.controller_pos, [3, 65, 3]);
            assert_eq!(fallback.definition_id, "test:preview");
        });
    }

    #[test]
    fn resolve_formed_controller_hit_falls_through_to_held_controller() {
        let world = test_world();
        let definition = stone_definition("test:preview");
        with_definitions(vec![definition], || {
            let pos = [4, 64, 4];
            world.set_state(pos, world.blocks.controller_formed);
            world.set_be_defined(pos, "test:preview");
            let held = controller_stack(&world, Some("test:preview"));
            let result = resolve_placement(
                &world,
                "minecraft:overworld",
                ViewHit::Block {
                    pos,
                    face: [1, 0, 0],
                    inside: false,
                },
                [10.0, 64.0, 4.5],
                [0.0, 0.0, 1.0],
                5.0,
                Direction::East,
                Some(&held),
            )
            .expect("placement pela mao");
            assert!(!result.placed);
            assert_eq!(result.controller_pos, [5, 64, 4]);
            // Player olhando East: controlador ancora para West -> CW90.
            assert_eq!(result.rotation, StructureRotation::Clockwise90);
            assert_eq!(
                world.state_property(result.anchor_state, "facing").as_deref(),
                Some("west")
            );

            // Sem controlador na mao nao ha fallback.
            assert_eq!(
                resolve_placement(
                    &world,
                    "minecraft:overworld",
                    ViewHit::Block {
                        pos,
                        face: [1, 0, 0],
                        inside: false
                    },
                    [10.0, 64.0, 4.5],
                    [0.0, 0.0, 1.0],
                    5.0,
                    Direction::East,
                    None,
                ),
                None
            );
        });
    }

    #[test]
    fn resolve_held_placement_handles_replaceable_occupied_and_facing() {
        let world = test_world();
        let definition = stone_definition("test:preview");
        with_definitions(vec![definition], || {
            let held = controller_stack(&world, Some("test:preview"));
            let hit = [5, 64, 5];

            // Estado ausente (chunk/consulta) equivale a ar substituivel.
            let empty = resolve_placement(
                &world,
                "minecraft:overworld",
                ViewHit::Block {
                    pos: hit,
                    face: [0, 1, 0],
                    inside: false,
                },
                [0.0, 64.0, 0.0],
                [0.0, 0.0, 1.0],
                4.5,
                Direction::North,
                Some(&held),
            )
            .expect("miss");
            assert_eq!(empty.controller_pos, hit);
            assert!(!empty.placed);

            // Ar de verdade: substituivel.
            world.set_state(hit, world.blocks.air_state);
            let air = resolve_placement(
                &world,
                "minecraft:overworld",
                ViewHit::Block {
                    pos: hit,
                    face: [0, -1, 0],
                    inside: false,
                },
                [0.0, 64.0, 0.0],
                [0.0, 0.0, 1.0],
                4.5,
                Direction::North,
                Some(&held),
            )
            .expect("ar");
            assert_eq!(air.controller_pos, hit);

            // Bloco solido: pos + face do clique.
            world.set_state(hit, world.blocks.glass_state);
            let solid = resolve_placement(
                &world,
                "minecraft:overworld",
                ViewHit::Block {
                    pos: hit,
                    face: [0, -1, 0],
                    inside: false,
                },
                [0.0, 64.0, 0.0],
                [0.0, 0.0, 1.0],
                4.5,
                Direction::North,
                Some(&held),
            )
            .expect("solido");
            assert_eq!(solid.controller_pos, [5, 63, 5]);

            // Direcoes: ancora = direcao oposta a do jogador.
            let cases = [
                (
                    Direction::North,
                    "south",
                    StructureRotation::None,
                    world.blocks.controller_south,
                ),
                (
                    Direction::South,
                    "north",
                    StructureRotation::Clockwise180,
                    world.blocks.controller_default,
                ),
                (
                    Direction::West,
                    "east",
                    StructureRotation::Counterclockwise90,
                    world.blocks.controller_east,
                ),
                (
                    Direction::East,
                    "west",
                    StructureRotation::Clockwise90,
                    world.blocks.controller_west,
                ),
            ];
            for (facing, expected_facing, expected_rotation, expected_anchor) in cases {
                let result = resolve_placement(
                    &world,
                    "minecraft:overworld",
                    ViewHit::Block {
                        pos: hit,
                        face: [0, 1, 0],
                        inside: false,
                    },
                    [0.0, 64.0, 0.0],
                    [0.0, 0.0, 1.0],
                    4.5,
                    facing,
                    Some(&held),
                )
                .expect("facing");
                assert_eq!(result.rotation, expected_rotation, "facing {facing:?}");
                assert_eq!(result.anchor_state, expected_anchor, "facing {facing:?}");
                assert_eq!(
                    world
                        .state_property(result.anchor_state, "facing")
                        .as_deref(),
                    Some(expected_facing)
                );
            }
        });
    }

    #[test]
    fn resolve_held_requires_registered_definition_component() {
        let world = test_world();
        let definition = stone_definition("test:preview");
        with_definitions(vec![definition], || {
            let hit = ViewHit::Miss;
            // Sem componente de definicao.
            let no_component = controller_stack(&world, None);
            assert_eq!(
                resolve_placement(
                    &world,
                    "minecraft:overworld",
                    hit,
                    [0.0, 64.0, 0.0],
                    [0.0, 0.0, 1.0],
                    4.5,
                    Direction::North,
                    Some(&no_component),
                ),
                None
            );
            // Componente aponta para definicao fora do registro.
            let unknown = controller_stack(&world, Some("test:nao_existe"));
            assert_eq!(
                resolve_placement(
                    &world,
                    "minecraft:overworld",
                    hit,
                    [0.0, 64.0, 0.0],
                    [0.0, 0.0, 1.0],
                    4.5,
                    Direction::North,
                    Some(&unknown),
                ),
                None
            );
            // Item que nao e' controlador.
            let stone = item_stack(&world, "minecraft:stone");
            assert_eq!(
                resolve_placement(
                    &world,
                    "minecraft:overworld",
                    hit,
                    [0.0, 64.0, 0.0],
                    [0.0, 0.0, 1.0],
                    4.5,
                    Direction::North,
                    Some(&stone),
                ),
                None
            );
        });
    }

    #[test]
    fn resolve_miss_targets_eye_plus_view_times_normal_reach() {
        let world = test_world();
        let definition = stone_definition("test:preview");
        with_definitions(vec![definition], || {
            let held = controller_stack(&world, Some("test:preview"));
            let result = resolve_placement(
                &world,
                "minecraft:overworld",
                ViewHit::Miss,
                [0.0, 64.0, 0.0],
                [0.0, 0.0, 1.0],
                4.5,
                Direction::North,
                Some(&held),
            )
            .expect("miss");
            assert_eq!(result.controller_pos, [0, 64, 4]);
            assert!(!result.placed);

            // Floor com coordenadas negativas e reach criativo.
            let negative = resolve_placement(
                &world,
                "minecraft:the_nether",
                ViewHit::Miss,
                [-0.5, 64.0, -0.2],
                [0.0, 0.0, -1.0],
                5.0,
                Direction::South,
                Some(&held),
            )
            .expect("negativo");
            assert_eq!(negative.controller_pos, [-1, 64, -6]);
            assert_eq!(negative.dimension, "minecraft:the_nether");
            assert_eq!(negative.anchor_state, world.blocks.controller_default);
            assert_eq!(negative.rotation, StructureRotation::Clockwise180);
        });
    }

    #[test]
    fn valid_pin_checks_dimension_definition_and_held_definition() {
        let world = test_world();
        let def_a = stone_definition("test:a");
        let mut def_b = stone_definition("test:b");
        def_b.pattern.size_x = 3;
        with_definitions(vec![def_a, def_b], || {
            let pin = placement(
                "test:a",
                [0, 64, 0],
                StructureRotation::None,
                world.blocks.controller_default,
                false,
            );
            let held_a = controller_stack(&world, Some("test:a"));
            let held_b = controller_stack(&world, Some("test:b"));
            let held_none = controller_stack(&world, None);
            let stone = item_stack(&world, "minecraft:stone");
            assert!(valid_pin(
                Some(&pin),
                "minecraft:overworld",
                Some(&held_a),
                &world
            ));
            assert!(!valid_pin(
                Some(&pin),
                "minecraft:overworld",
                Some(&held_b),
                &world
            ));
            assert!(!valid_pin(
                Some(&pin),
                "minecraft:overworld",
                Some(&held_none),
                &world
            ));
            assert!(!valid_pin(
                Some(&pin),
                "minecraft:overworld",
                Some(&stone),
                &world
            ));
            assert!(!valid_pin(Some(&pin), "minecraft:overworld", None, &world));
            assert!(!valid_pin(
                Some(&pin),
                "minecraft:the_nether",
                Some(&held_a),
                &world
            ));
            assert!(!valid_pin(None, "minecraft:overworld", Some(&held_a), &world));

            let unknown = placement(
                "test:nao_existe",
                [0, 64, 0],
                StructureRotation::None,
                world.blocks.controller_default,
                false,
            );
            assert!(!valid_pin(
                Some(&unknown),
                "minecraft:overworld",
                Some(&held_a),
                &world
            ));
        });
    }

    #[test]
    fn on_attack_pins_then_second_attack_clears_pin() {
        let world = test_world();
        let definition = stone_definition("test:preview");
        with_definitions(vec![definition], || {
            let held = controller_stack(&world, Some("test:preview"));
            let mut state = RendererState::default();
            let attack = |state: &mut RendererState, eye: [f64; 3], facing: Direction| {
                state.on_attack(
                    &world,
                    "minecraft:overworld",
                    ViewHit::Miss,
                    eye,
                    [0.0, 0.0, -1.0],
                    4.5,
                    facing,
                    Some(&held),
                );
            };
            // Sem controle na mao nao fixa nada.
            state.on_attack(
                &world,
                "minecraft:overworld",
                ViewHit::Miss,
                [0.0, 64.0, 0.0],
                [0.0, 0.0, -1.0],
                4.5,
                Direction::North,
                None,
            );
            assert!(state.pinned.is_none());

            attack(&mut state, [0.0, 64.0, 0.0], Direction::North);
            let pinned = state.pinned.clone().expect("pin");
            assert_eq!(pinned.controller_pos, [0, 64, -5]);
            assert!(!pinned.placed);
            assert_eq!(pinned.definition_id, "test:preview");

            // Segundo ataque solta o pin mesmo havendo outra colocacao valida.
            attack(&mut state, [20.0, 64.0, 0.0], Direction::North);
            assert!(state.pinned.is_none());

            // Terceiro ataque fixa de novo na nova posicao.
            attack(&mut state, [20.0, 64.0, 0.0], Direction::North);
            assert_eq!(
                state.pinned.as_ref().map(|pin| pin.controller_pos),
                Some([20, 64, -5])
            );
        });
    }

    #[test]
    fn on_submit_builds_cells_with_materials_and_pin_override() {
        let world = test_world();
        let definition = preview_definition("test:preview");
        with_definitions(vec![definition], || {
            let mut state = RendererState::default();
            let held = controller_stack(&world, Some("test:preview"));
            let offhand = item_stack(&world, "minecraft:stone");
            let inventory: Vec<Option<ItemStack>> = vec![None, None];
            // Olhando para North (view -Z), anchor para South -> rotacao None.
            let preview = state
                .on_submit(
                    &world,
                    "minecraft:overworld",
                    ViewHit::Miss,
                    [0.0, 64.0, 0.0],
                    [0.0, 0.0, -1.0],
                    4.5,
                    Direction::North,
                    Some(&held),
                    Some(&offhand),
                    &inventory,
                    false,
                    1,
                    0,
                    1000,
                )
                .expect("preview");
            assert_eq!(preview.cells.len(), 4);
            let origin = [0, 64, -5];
            // Anchor: nao colocado e substituivel -> ANCHOR com alpha do modelo.
            let anchor = cell_at(&preview, origin);
            assert_eq!(paint(anchor), (ANCHOR_FILL, ANCHOR_LINE));
            assert_eq!(anchor.alpha, ANCHOR_ALPHA);
            assert_eq!(anchor.model_state, Some(world.blocks.controller_south));
            assert!(!anchor.fallback_fill);
            assert!(anchor.quads.is_empty());

            // Pedra encontrada na mao secundaria: PLACE.
            let stone = cell_at(&preview, [1, 64, -5]);
            assert_eq!(paint(stone), (PLACE_FILL, PLACE_LINE));
            assert_eq!(stone.alpha, PLACE_ALPHA);
            assert_eq!(stone.model_state, Some(world.blocks.stone_state));
            assert!(!stone.fallback_fill);

            // Vidro ausente no inventario (sobrevivencia): MISSING + representativo.
            let glass = cell_at(&preview, [2, 64, -5]);
            assert_eq!(paint(glass), (MISSING_FILL, MISSING_LINE));
            assert_eq!(glass.alpha, MISSING_ALPHA);
            assert_eq!(glass.model_state, Some(world.blocks.glass_state));
            assert!(!glass.fallback_fill);

            // Tag casa com a pedra que esta na mao secundaria: PLACE.
            let tag = cell_at(&preview, [3, 64, -5]);
            assert_eq!(paint(tag), (PLACE_FILL, PLACE_LINE));
            assert_eq!(tag.model_state, Some(world.blocks.stone_state));

            // Ataque em outra direcao fixa o pin; submit ignora o hit atual e
            // usa a colocacao fixada.
            state.on_attack(
                &world,
                "minecraft:overworld",
                ViewHit::Miss,
                [20.0, 70.0, 20.0],
                [0.0, 0.0, -1.0],
                4.5,
                Direction::North,
                Some(&held),
            );
            let pinned_pos = state.pinned.as_ref().expect("pin").controller_pos;
            assert_eq!(pinned_pos, [20, 70, 15]);
            let preview = state
                .on_submit(
                    &world,
                    "minecraft:overworld",
                    ViewHit::Miss,
                    [0.0, 64.0, 0.0],
                    [0.0, 0.0, -1.0],
                    4.5,
                    Direction::North,
                    Some(&held),
                    Some(&offhand),
                    &inventory,
                    false,
                    1,
                    0,
                    1001,
                )
                .expect("preview pinado");
            assert_eq!(preview.cells[0].pos, pinned_pos);
            assert_eq!(preview.cells[1].pos, [21, 70, 15]);
        });
    }

    #[test]
    fn on_submit_clears_invalid_pin_and_falls_back_to_current_placement() {
        let world = test_world();
        let def_a = stone_definition("test:a");
        let def_b = preview_definition("test:b");
        with_definitions(vec![def_a, def_b], || {
            let held_a = controller_stack(&world, Some("test:a"));
            let held_b = controller_stack(&world, Some("test:b"));
            let mut state = RendererState::default();
            let inventory: Vec<Option<ItemStack>> = Vec::new();

            // Pin da definicao A em [20, 64, -4].
            state.on_attack(
                &world,
                "minecraft:overworld",
                ViewHit::Miss,
                [20.0, 64.0, 0.0],
                [0.0, 0.0, -1.0],
                4.5,
                Direction::North,
                Some(&held_a),
            );
            assert_eq!(
                state.pinned.as_ref().map(|pin| pin.definition_id.as_str()),
                Some("test:a")
            );

            // Submit com a definicao B na mao: pin invalido e' solto; usa a
            // colocacao atual (B tem 4 celulas).
            let preview = state
                .on_submit(
                    &world,
                    "minecraft:overworld",
                    ViewHit::Miss,
                    [0.0, 64.0, 0.0],
                    [0.0, 0.0, -1.0],
                    4.5,
                    Direction::North,
                    Some(&held_b),
                    None,
                    &inventory,
                    false,
                    1,
                    0,
                    1000,
                )
                .expect("preview B");
            assert!(state.pinned.is_none());
            assert_eq!(preview.cells.len(), 4);
            assert_eq!(preview.cells[0].pos, [0, 64, -5]);

            // Dimensao diferente tambem invalida o pin.
            state.on_attack(
                &world,
                "minecraft:overworld",
                ViewHit::Miss,
                [20.0, 64.0, 0.0],
                [0.0, 0.0, -1.0],
                4.5,
                Direction::North,
                Some(&held_a),
            );
            assert!(state.pinned.is_some());
            let preview = state
                .on_submit(
                    &world,
                    "minecraft:the_nether",
                    ViewHit::Miss,
                    [0.0, 64.0, 0.0],
                    [0.0, 0.0, -1.0],
                    4.5,
                    Direction::North,
                    Some(&held_a),
                    None,
                    &inventory,
                    false,
                    1,
                    0,
                    1000,
                )
                .expect("preview outra dimensao");
            assert!(state.pinned.is_none());
            assert_eq!(preview.cells[0].pos, [0, 64, -5]);
        });
    }

    #[test]
    fn on_submit_returns_none_without_placement_or_known_definition() {
        let world = test_world();
        let definition = stone_definition("test:preview");
        with_definitions(vec![definition], || {
            let mut state = RendererState::default();
            let inventory: Vec<Option<ItemStack>> = Vec::new();
            let held = controller_stack(&world, Some("test:preview"));

            // Sem controlador na mao, sem hit de controlador: nada.
            assert!(state
                .on_submit(
                    &world,
                    "minecraft:overworld",
                    ViewHit::Miss,
                    [0.0, 64.0, 0.0],
                    [0.0, 0.0, -1.0],
                    4.5,
                    Direction::North,
                    None,
                    None,
                    &inventory,
                    false,
                    1,
                    0,
                    1000,
                )
                .is_none());

            // Controlador na mao sem componente: nada.
            let no_component = controller_stack(&world, None);
            assert!(state
                .on_submit(
                    &world,
                    "minecraft:overworld",
                    ViewHit::Miss,
                    [0.0, 64.0, 0.0],
                    [0.0, 0.0, -1.0],
                    4.5,
                    Direction::North,
                    Some(&no_component),
                    None,
                    &inventory,
                    false,
                    1,
                    0,
                    1000,
                )
                .is_none());

            // Hit em controlador sem definicao tem prioridade sobre a mao:
            // resolvePlacement retorna null e o submit nao gera preview.
            let pos = [2, 64, 2];
            world.set_state(pos, world.blocks.controller_default);
            world.set_be_present_without_data(pos);
            assert!(state
                .on_submit(
                    &world,
                    "minecraft:overworld",
                    ViewHit::Block {
                        pos,
                        face: [0, 1, 0],
                        inside: false,
                    },
                    [0.0, 64.0, 0.0],
                    [0.0, 0.0, -1.0],
                    4.5,
                    Direction::North,
                    Some(&held),
                    None,
                    &inventory,
                    false,
                    1,
                    0,
                    1000,
                )
                .is_none());

            // Pin valido sobrevive mesmo quando o hit atual resolve null (o
            // controlador mirado sem definicao), como no Java.
            state.on_attack(
                &world,
                "minecraft:overworld",
                ViewHit::Miss,
                [20.0, 64.0, 0.0],
                [0.0, 0.0, -1.0],
                4.5,
                Direction::North,
                Some(&held),
            );
            let preview = state
                .on_submit(
                    &world,
                    "minecraft:overworld",
                    ViewHit::Block {
                        pos,
                        face: [0, 1, 0],
                        inside: false,
                    },
                    [0.0, 64.0, 0.0],
                    [0.0, 0.0, -1.0],
                    4.5,
                    Direction::North,
                    Some(&held),
                    None,
                    &inventory,
                    false,
                    1,
                    0,
                    1001,
                )
                .expect("pin valido");
            assert_eq!(preview.cells[0].pos, [20, 64, -5]);
        });
    }

    #[test]
    fn on_submit_with_empty_pattern_returns_empty_preview() {
        let world = test_world();
        let definition = definition_with("test:vazia", Vec::new(), [0, 0, 0]);
        with_definitions(vec![definition], || {
            let held = controller_stack(&world, Some("test:vazia"));
            let mut state = RendererState::default();
            let preview = state
                .on_submit(
                    &world,
                    "minecraft:overworld",
                    ViewHit::Miss,
                    [0.0, 64.0, 0.0],
                    [0.0, 0.0, -1.0],
                    4.5,
                    Direction::North,
                    Some(&held),
                    None,
                    &[],
                    false,
                    1,
                    0,
                    1000,
                )
                .expect("preview vazio");
            assert!(preview.cells.is_empty());
            assert!(preview.is_empty());
            let mut draw = DrawCalls::default();
            render_preview(&mut draw, &preview);
            assert!(draw.calls.is_empty());
        });
    }

    #[test]
    fn build_preview_anchor_match_and_blocked_colors() {
        let world = test_world();
        let definition = Arc::new(preview_definition("test:preview"));
        let mut caches = PreviewCaches::new();
        let controller_pos = [0, 64, 0];
        // Colocado: anchor valido mesmo com bloco solido no lugar; pedra e tag
        // casam; vidro com barrier bloqueia.
        world.set_state(controller_pos, world.blocks.controller_default);
        world.set_state([1, 64, 0], world.blocks.stone_state);
        world.set_state([2, 64, 0], world.blocks.barrier_state);
        world.set_state([3, 64, 0], world.blocks.planks_state);
        let preview = build_preview(
            &mut caches,
            &world,
            &definition,
            controller_pos,
            StructureRotation::None,
            world.blocks.controller_default,
            true,
            &[],
            None,
            false,
            1,
        );
        let anchor = cell_at(&preview, [0, 64, 0]);
        assert_eq!(paint(anchor), (ANCHOR_FILL, ANCHOR_LINE));
        assert_eq!(anchor.alpha, 0);
        assert_eq!(anchor.model_state, None);
        assert!(!anchor.fallback_fill);

        let stone = cell_at(&preview, [1, 64, 0]);
        assert_eq!(paint(stone), (MATCH_FILL, MATCH_LINE));
        assert_eq!(stone.alpha, 0);
        assert_eq!(stone.model_state, None);
        assert!(stone.quads.is_empty());

        let glass = cell_at(&preview, [2, 64, 0]);
        assert_eq!(paint(glass), (BLOCKED_FILL, BLOCKED_LINE));
        assert_eq!(glass.alpha, 0);
        assert_eq!(glass.model_state, None);

        let tag = cell_at(&preview, [3, 64, 0]);
        assert_eq!(paint(tag), (MATCH_FILL, MATCH_LINE));
        assert_eq!(tag.alpha, 0);

        // Nao colocado com anchor ocupado: linha/fill BLOCKED, mas o modelo
        // do anchor continua com alpha ANCHOR_ALPHA (Java define antes do
        // teste de validAnchor).
        let world_blocked = test_world();
        world_blocked.set_state([0, 64, 0], world_blocked.blocks.barrier_state);
        let blocked = build_preview(
            &mut PreviewCaches::new(),
            &world_blocked,
            &definition,
            controller_pos,
            StructureRotation::None,
            world_blocked.blocks.controller_default,
            false,
            &[],
            None,
            false,
            1,
        );
        let anchor = cell_at(&blocked, [0, 64, 0]);
        assert_eq!(paint(anchor), (BLOCKED_FILL, BLOCKED_LINE));
        assert_eq!(anchor.alpha, ANCHOR_ALPHA);
        assert_eq!(anchor.model_state, Some(world_blocked.blocks.controller_default));

        // Nao colocado com anchor livre (estado ausente = substituivel):
        // ANCHOR e modelo do anchor colocado voltado para south.
        let world_free = test_world();
        let free = build_preview(
            &mut PreviewCaches::new(),
            &world_free,
            &definition,
            controller_pos,
            StructureRotation::None,
            world_free.blocks.controller_south,
            false,
            &[],
            None,
            false,
            1,
        );
        let anchor = cell_at(&free, [0, 64, 0]);
        assert_eq!(paint(anchor), (ANCHOR_FILL, ANCHOR_LINE));
        assert_eq!(anchor.alpha, ANCHOR_ALPHA);
        assert_eq!(anchor.model_state, Some(world_free.blocks.controller_south));
    }

    #[test]
    fn build_preview_material_branches_place_missing_fallback_and_creative() {
        let definitions = Arc::new(preview_definition("test:preview"));
        let origin = [0, 64, 0];
        let run = |world: &TestWorld,
                   caches: &mut PreviewCaches,
                   inventory: &[Option<ItemStack>],
                   offhand: Option<&ItemStack>,
                   instabuild: bool,
                   revision: i32| {
            build_preview(
                caches,
                world,
                &definitions,
                origin,
                StructureRotation::None,
                world.blocks.controller_default,
                true,
                inventory,
                offhand,
                instabuild,
                revision,
            )
        };

        // Sobrevivencia com inventario vazio: MISSING com estado representativo.
        let world = test_world();
        let mut caches = PreviewCaches::new();
        let preview = run(&world, &mut caches, &[], None, false, 1);
        let stone = cell_at(&preview, [1, 64, 0]);
        assert_eq!(paint(stone), (MISSING_FILL, MISSING_LINE));
        assert_eq!(stone.alpha, MISSING_ALPHA);
        assert_eq!(stone.model_state, Some(world.blocks.stone_state));
        assert!(!stone.fallback_fill);
        let glass = cell_at(&preview, [2, 64, 0]);
        assert_eq!(glass.model_state, Some(world.blocks.glass_state));

        // Inventario com vidro na frente e pedra depois: cada celula acha o seu.
        let glass_stack = item_stack(&world, "minecraft:glass");
        let stone_stack = item_stack(&world, "minecraft:stone");
        let inventory = vec![Some(glass_stack.clone()), Some(stone_stack.clone())];
        let preview = run(&world, &mut caches, &inventory, None, false, 2);
        let stone = cell_at(&preview, [1, 64, 0]);
        assert_eq!(paint(stone), (PLACE_FILL, PLACE_LINE));
        assert_eq!(stone.alpha, PLACE_ALPHA);
        assert_eq!(stone.model_state, Some(world.blocks.stone_state));
        assert!(!stone.fallback_fill);
        let glass = cell_at(&preview, [2, 64, 0]);
        assert_eq!(paint(glass), (PLACE_FILL, PLACE_LINE));
        assert_eq!(glass.alpha, PLACE_ALPHA);
        assert_eq!(glass.model_state, Some(world.blocks.glass_state));

        // Offhand tambem fornece material quando o inventario nao tem.
        let preview = run(
            &world,
            &mut caches,
            &[None],
            Some(&stone_stack),
            false,
            3,
        );
        let stone = cell_at(&preview, [1, 64, 0]);
        assert_eq!(paint(stone), (PLACE_FILL, PLACE_LINE));
        assert_eq!(stone.model_state, Some(world.blocks.stone_state));
        let glass = cell_at(&preview, [2, 64, 0]);
        assert_eq!(paint(glass), (MISSING_FILL, MISSING_LINE));

        // Criativo (`instabuild`): sem item, mas PLACE com estado representativo.
        let preview = run(&world, &mut caches, &[], None, true, 4);
        let stone = cell_at(&preview, [1, 64, 0]);
        assert_eq!(paint(stone), (PLACE_FILL, PLACE_LINE));
        assert_eq!(stone.alpha, PLACE_ALPHA);
        assert_eq!(stone.model_state, Some(world.blocks.stone_state));
        assert!(!stone.fallback_fill);

        // Matcher sem bloco no registro: `representativeState` null ->
        // fallbackFill (modelState null) e MISSING/PLACE sem modelo.
        let fallback_def = Arc::new(definition_with(
            "test:fallback",
            vec![
                pattern_cell(0, 0, 0, 'A', None, true),
                pattern_cell(1, 0, 0, 'X', Some(matcher_block("minecraft:nao_existe")), false),
            ],
            [2, 1, 1],
        ));
        let world = test_world();
        let preview = build_preview(
            &mut PreviewCaches::new(),
            &world,
            &fallback_def,
            origin,
            StructureRotation::None,
            world.blocks.controller_default,
            true,
            &[],
            None,
            false,
            1,
        );
        let missing = cell_at(&preview, [1, 64, 0]);
        assert_eq!(paint(missing), (MISSING_FILL, MISSING_LINE));
        assert_eq!(missing.alpha, MISSING_ALPHA);
        assert_eq!(missing.model_state, None);
        assert!(missing.fallback_fill);

        let preview = build_preview(
            &mut PreviewCaches::new(),
            &world,
            &fallback_def,
            origin,
            StructureRotation::None,
            world.blocks.controller_default,
            true,
            &[],
            None,
            true,
            2,
        );
        let creative_missing = cell_at(&preview, [1, 64, 0]);
        assert_eq!(paint(creative_missing), (PLACE_FILL, PLACE_LINE));
        assert_eq!(creative_missing.alpha, PLACE_ALPHA);
        assert_eq!(creative_missing.model_state, None);
        assert!(creative_missing.fallback_fill);
    }

    #[test]
    fn build_preview_rotates_cells_by_structure_rotation() {
        let world = test_world();
        let definition = Arc::new(definition_with(
            "test:rot",
            vec![
                pattern_cell(0, 0, 0, 'A', None, true),
                pattern_cell(1, 0, 0, 'S', Some(matcher_block("minecraft:stone")), false),
            ],
            [2, 1, 1],
        ));
        let controller_pos = [10, 64, 10];
        let cases = [
            (StructureRotation::None, [11, 64, 10]),
            (StructureRotation::Clockwise90, [10, 64, 11]),
            (StructureRotation::Clockwise180, [9, 64, 10]),
            (StructureRotation::Counterclockwise90, [10, 64, 9]),
        ];
        for (rotation, expected) in cases {
            let preview = build_preview(
                &mut PreviewCaches::new(),
                &world,
                &definition,
                controller_pos,
                rotation,
                world.blocks.controller_default,
                true,
                &[],
                None,
                false,
                1,
            );
            assert_eq!(preview.cells[0].pos, controller_pos, "{rotation:?}");
            assert_eq!(preview.cells[1].pos, expected, "{rotation:?}");
        }
    }

    #[test]
    fn material_cache_is_reused_and_invalidated_by_java_fields() {
        let world = test_world();
        let definition = Arc::new(stone_definition("test:preview"));
        let mut caches = PreviewCaches::new();
        let empty: Vec<Option<ItemStack>> = Vec::new();
        let stone = vec![Some(item_stack(&world, "minecraft:stone"))];

        // 1) inventario vazio -> material em cache como MISSING.
        let missing = build_preview(
            &mut caches,
            &world,
            &definition,
            [0, 64, 0],
            StructureRotation::None,
            world.blocks.controller_default,
            true,
            &empty,
            None,
            false,
            10,
        );
        assert_eq!(paint(cell_at(&missing, [1, 64, 0])), (MISSING_FILL, MISSING_LINE));
        assert_eq!(caches.materials.len(), 1);
        assert!(Arc::ptr_eq(
            caches.material_definition.as_ref().expect("def"),
            &definition
        ));
        assert_eq!(caches.material_rotation, StructureRotation::None);
        assert_eq!(caches.material_inventory_revision, 10);
        assert!(!caches.material_instabuild);

        // 2) mesma revisao (mesmo `Inventory.timesChanged`): cache de material
        // continua valendo, mesmo que o inventario passado tenha pedra.
        let still_missing = build_preview(
            &mut caches,
            &world,
            &definition,
            [0, 64, 0],
            StructureRotation::None,
            world.blocks.controller_default,
            true,
            &stone,
            None,
            false,
            10,
        );
        assert_eq!(
            paint(cell_at(&still_missing, [1, 64, 0])),
            (MISSING_FILL, MISSING_LINE)
        );

        // 3) revisao mudou: limpa materiais e recalcula (agora PLACE).
        let placed = build_preview(
            &mut caches,
            &world,
            &definition,
            [0, 64, 0],
            StructureRotation::None,
            world.blocks.controller_default,
            true,
            &stone,
            None,
            false,
            11,
        );
        assert_eq!(paint(cell_at(&placed, [1, 64, 0])), (PLACE_FILL, PLACE_LINE));
        assert_eq!(caches.material_inventory_revision, 11);

        // 4) instabuild mudou: limpa.
        let creative = build_preview(
            &mut caches,
            &world,
            &definition,
            [0, 64, 0],
            StructureRotation::None,
            world.blocks.controller_default,
            true,
            &empty,
            None,
            true,
            11,
        );
        assert_eq!(paint(cell_at(&creative, [1, 64, 0])), (PLACE_FILL, PLACE_LINE));
        assert!(caches.material_instabuild);

        // 5) rotacao mudou: limpa.
        let rotated = build_preview(
            &mut caches,
            &world,
            &definition,
            [0, 64, 0],
            StructureRotation::Clockwise90,
            world.blocks.controller_default,
            true,
            &empty,
            None,
            true,
            11,
        );
        assert_eq!(
            paint(cell_at(&rotated, [0, 64, 1])),
            (PLACE_FILL, PLACE_LINE)
        );
        assert_eq!(caches.material_rotation, StructureRotation::Clockwise90);

        // 6) definicao de outra identidade (novo Arc): limpa e troca.
        let other = Arc::new(stone_definition("test:preview"));
        let _ = build_preview(
            &mut caches,
            &world,
            &other,
            [0, 64, 0],
            StructureRotation::Clockwise90,
            world.blocks.controller_default,
            true,
            &empty,
            None,
            true,
            11,
        );
        assert!(Arc::ptr_eq(
            caches.material_definition.as_ref().expect("def"),
            &other
        ));
    }

    fn run_preview(
        caches: &mut PreviewCaches,
        world: &TestWorld,
        definition: &Arc<MultiblockDefinition>,
        placement: &Placement,
        inventory: &[Option<ItemStack>],
        offhand: Option<&ItemStack>,
        instabuild: bool,
        revision: i32,
        epoch: u64,
        now: i64,
    ) -> (Arc<Preview>, usize) {
        let before = world.block_state_calls();
        let preview = preview_for_definition(
            caches,
            world,
            definition,
            placement,
            inventory,
            offhand,
            instabuild,
            revision,
            epoch,
            now,
        );
        (preview, world.block_state_calls() - before)
    }

    #[test]
    fn preview_cache_is_keyed_and_expires_after_100ms() {
        let world = test_world();
        let definition = Arc::new(stone_definition("test:preview"));
        let mut caches = PreviewCaches::new();
        let base = placement(
            "test:preview",
            [0, 64, 0],
            StructureRotation::None,
            world.blocks.controller_default,
            true,
        );

        let (first, calls) = run_preview(
            &mut caches, &world, &definition, &base, &[], None, false, 1, 0, 1000,
        );
        assert_eq!(calls, 2, "duas celulas consultam o mundo");
        assert_eq!(paint(cell_at(&first, [1, 64, 0])), (MISSING_FILL, MISSING_LINE));
        assert_eq!(caches.cached_preview_at, 1000);

        // Dentro dos 100 ms: devolve o cache e nao consulta o mundo.
        world.set_state([1, 64, 0], world.blocks.barrier_state);
        let (cached, calls) = run_preview(
            &mut caches, &world, &definition, &base, &[], None, false, 1, 0, 1099,
        );
        assert_eq!(calls, 0);
        assert_eq!(cached, first);
        assert!(
            Arc::ptr_eq(&cached, &first),
            "cache hit devolve o mesmo Arc, sem clonar Preview/celulas"
        );
        assert_eq!(caches.cached_preview_at, 1000);

        // Exatamente 100 ms: expira e reconstroi (celula agora bloqueada).
        let (rebuilt, calls) = run_preview(
            &mut caches, &world, &definition, &base, &[], None, false, 1, 0, 1100,
        );
        assert_eq!(calls, 2);
        assert_eq!(paint(cell_at(&rebuilt, [1, 64, 0])), (BLOCKED_FILL, BLOCKED_LINE));
        assert_eq!(caches.cached_preview_at, 1100);

        // Cada componente da chave forca reconstrucao.
        let other_anchor = placement(
            "test:preview",
            [0, 64, 0],
            StructureRotation::None,
            world.blocks.controller_south,
            true,
        );
        let moved = placement(
            "test:preview",
            [5, 64, 0],
            StructureRotation::None,
            world.blocks.controller_default,
            true,
        );
        let rotated = placement(
            "test:preview",
            [0, 64, 0],
            StructureRotation::Clockwise90,
            world.blocks.controller_default,
            true,
        );
        let unplaced = placement(
            "test:preview",
            [0, 64, 0],
            StructureRotation::None,
            world.blocks.controller_default,
            false,
        );
        let mut other_dimension = base.clone();
        other_dimension.dimension = "minecraft:the_nether".to_string();
        let other_definition = Arc::new(stone_definition("test:preview"));

        let key_changes: Vec<(&str, &Arc<MultiblockDefinition>, &Placement, bool, i32, u64)> = vec![
            ("revisao", &definition, &base, false, 2, 0),
            ("instabuild", &definition, &base, true, 1, 0),
            ("model set", &definition, &base, false, 1, 1),
            ("anchor state", &definition, &other_anchor, false, 1, 0),
            ("controller pos", &definition, &moved, false, 1, 0),
            ("rotacao", &definition, &rotated, false, 1, 0),
            ("placed", &definition, &unplaced, false, 1, 0),
            ("dimensao", &definition, &other_dimension, false, 1, 0),
            ("definicao", &other_definition, &base, false, 1, 0),
        ];
        let mut now = 2000;
        for (label, def, placement, instabuild, revision, epoch) in key_changes {
            // O delta de `instabuild`/`revisao` precisa ser relativo ao estado
            // atual do cache para isolar o componente testado.
            let (_, calls) = run_preview(
                &mut caches,
                &world,
                def,
                placement,
                &[],
                None,
                instabuild,
                revision,
                epoch,
                now,
            );
            assert!(calls > 0, "chave mudou mas nao reconstruiu: {label}");
            assert_eq!(caches.cached_preview_at, now, "{label}");
            // Repetir com a mesma chave dentro do prazo nao reconstroi.
            let (_, cached_calls) = run_preview(
                &mut caches,
                &world,
                def,
                placement,
                &[],
                None,
                instabuild,
                revision,
                epoch,
                now + 50,
            );
            assert_eq!(cached_calls, 0, "cache deveria valer para {label}");
            // Avanca alem da janela para o proximo caso sempre reconstruir.
            now += 100;
        }
    }

    #[test]
    fn view_vector_and_hit_face_helpers_match_minecraft_conventions() {
        let south = view_vector(0.0, 0.0);
        assert!((south[0]).abs() < 1e-6);
        assert!((south[1]).abs() < 1e-6);
        assert!((south[2] - 1.0).abs() < 1e-6);
        let west = view_vector(90.0, 0.0);
        assert!((west[0] + 1.0).abs() < 1e-6);
        assert!(west[1].abs() < 1e-6);
        assert!(west[2].abs() < 1e-6);
        let down = view_vector(0.0, 90.0);
        assert!((down[0]).abs() < 1e-6);
        assert!((down[1] + 1.0).abs() < 1e-6);
        assert!((down[2]).abs() < 1e-6);
        let up = view_vector(0.0, -90.0);
        assert!((up[1] - 1.0).abs() < 1e-6);

        assert_eq!(face_from_hit_point([0, 0, 0], [0.0, 0.5, 0.5]), [-1, 0, 0]);
        assert_eq!(face_from_hit_point([0, 0, 0], [1.0, 0.5, 0.5]), [1, 0, 0]);
        assert_eq!(face_from_hit_point([0, 0, 0], [0.5, 0.0, 0.5]), [0, -1, 0]);
        assert_eq!(face_from_hit_point([0, 0, 0], [0.5, 1.0, 0.5]), [0, 1, 0]);
        assert_eq!(face_from_hit_point([0, 0, 0], [0.5, 0.5, 0.0]), [0, 0, -1]);
        assert_eq!(face_from_hit_point([0, 0, 0], [0.5, 0.5, 1.0]), [0, 0, 1]);
        // Coordenadas negativas e ponto ligeiramente fora por precisao.
        assert_eq!(
            face_from_hit_point([-5, -2, 7], [-4.0000000001, -1.5, 7.5]),
            [1, 0, 0]
        );
        assert_eq!(
            face_from_hit_point([-5, -2, 7], [-4.5, -2.0 - 1e-9, 7.5]),
            [0, -1, 0]
        );
        // Quina exata: desempate deterministico por eixo x, depois y, depois z.
        assert_eq!(face_from_hit_point([0, 0, 0], [1.0, 0.0, 0.5]), [1, 0, 0]);
        assert_eq!(face_from_hit_point([0, 0, 0], [0.5, 1.0, 0.0]), [0, 1, 0]);
    }

    #[test]
    fn block_reach_uses_attribute_with_vanilla_fallback() {
        assert_eq!(
            block_reach_from_attribute(Some(6.25), false),
            6.25
        );
        assert_eq!(
            block_reach_from_attribute(Some(7.0), true),
            7.0
        );
        assert_eq!(
            block_reach_from_attribute(None, false),
            SURVIVAL_BLOCK_REACH
        );
        assert_eq!(
            block_reach_from_attribute(None, true),
            CREATIVE_BLOCK_REACH
        );
        assert_eq!(
            block_reach_from_attribute(Some(0.0), false),
            SURVIVAL_BLOCK_REACH
        );
        assert_eq!(
            block_reach_from_attribute(Some(-3.0), true),
            CREATIVE_BLOCK_REACH
        );
        assert_eq!(
            block_reach_from_attribute(Some(f64::NAN), true),
            CREATIVE_BLOCK_REACH
        );
        assert_eq!(
            block_reach_from_attribute(Some(f64::INFINITY), false),
            SURVIVAL_BLOCK_REACH
        );
    }

    #[test]
    fn inventory_snapshot_revision_changes_only_on_observed_mutations() {
        let world = test_world();
        let stone = item_stack(&world, "minecraft:stone");
        let stick = item_stack(&world, "minecraft:stick");
        let mut stack = RendererState::default();
        let empty: Vec<Option<ItemStack>> = vec![None, None];
        let empty_rev = stack.update_inventory_revision(&empty, None);
        // Mesmo snapshot: mesma revisao (nao invalida caches a cada frame).
        assert_eq!(stack.update_inventory_revision(&empty, None), empty_rev);

        // Item entra em um slot.
        let first = vec![Some(stone.clone()), None];
        let first_rev = stack.update_inventory_revision(&first, None);
        assert_ne!(first_rev, empty_rev);
        assert_eq!(stack.update_inventory_revision(&first, None), first_rev);

        // Slot muda (mesmo item em outro slot).
        let moved = vec![None, Some(stone.clone())];
        let moved_rev = stack.update_inventory_revision(&moved, None);
        assert_ne!(moved_rev, first_rev);

        // Quantidade muda.
        let mut doubled = stone.clone();
        doubled.grow(1).expect("grow");
        let counted = vec![None, Some(doubled)];
        let counted_rev = stack.update_inventory_revision(&counted, None);
        assert_ne!(counted_rev, moved_rev);

        // Componente/dano muda.
        let mut damaged = stone.clone();
        damaged.set_damage(3);
        let damaged_slots = vec![None, Some(damaged)];
        let damaged_rev = stack.update_inventory_revision(&damaged_slots, None);
        assert_ne!(damaged_rev, moved_rev);

        // Offhand muda.
        let offhand_rev = stack.update_inventory_revision(&moved, Some(&stick));
        assert_ne!(offhand_rev, moved_rev);
        assert_eq!(
            stack.update_inventory_revision(&moved, Some(&stick)),
            offhand_rev
        );

        // clear_caches descarta o snapshot; proxima leitura gera nova revisao.
        stack.clear_caches();
        let after_clear = stack.update_inventory_revision(&moved, Some(&stick));
        assert_ne!(after_clear, offhand_rev);
    }

    #[test]
    fn inventory_revision_fingerprint_changes_with_inventory_content() {
        let world = test_world();
        let stone = item_stack(&world, "minecraft:stone");
        let stick = item_stack(&world, "minecraft:stick");
        let empty: Vec<Option<ItemStack>> = vec![None, None];
        let base = inventory_revision_fingerprint(&empty, None);
        assert_eq!(base, inventory_revision_fingerprint(&empty, None));
        // Slots vazios a mais mudam o tamanho da revisao (o Java timesChanged
        // so muda quando ha mudanca, mas o hash precisa distinguir entradas).
        let first = vec![Some(stone.clone()), None];
        let second = vec![None, Some(stone.clone())];
        let first_rev = inventory_revision_fingerprint(&first, None);
        assert_ne!(base, first_rev);
        assert_eq!(first_rev, inventory_revision_fingerprint(&first, None));
        assert_ne!(first_rev, inventory_revision_fingerprint(&second, None));
        assert_ne!(
            first_rev,
            inventory_revision_fingerprint(&first, Some(&stick))
        );
        let mut doubled = stone.clone();
        doubled.grow(1).expect("grow para 2");
        let two = vec![Some(doubled), None];
        assert_ne!(first_rev, inventory_revision_fingerprint(&two, None));
    }

    #[test]
    fn preview_visible_only_after_level_without_screen_or_spectator() {
        assert!(preview_visible(
            RenderLevelStage::AfterLevel,
            true,
            false,
            false
        ));
        assert!(!preview_visible(
            RenderLevelStage::AfterTranslucentBlocks,
            true,
            false,
            false
        ));
        assert!(!preview_visible(
            RenderLevelStage::AfterLevel,
            false,
            false,
            false
        ));
        assert!(!preview_visible(
            RenderLevelStage::AfterLevel,
            true,
            true,
            false
        ));
        assert!(!preview_visible(
            RenderLevelStage::AfterLevel,
            true,
            false,
            true
        ));
    }

    #[test]
    fn interaction_gate_blocks_screen_and_spectator() {
        assert!(interaction_gate_allows(false, false));
        assert!(!interaction_gate_allows(true, false));
        assert!(!interaction_gate_allows(false, true));
        assert!(!interaction_gate_allows(true, true));
    }

    struct DrawCalls {
        quads: Vec<Vec<WorldQuad>>,
        lines: Vec<Vec<WorldLine>>,
        calls: Vec<&'static str>,
        model_calls: usize,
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
                calls: Vec::new(),
                model_calls: 0,
                quad_capacity: 1_000_000,
                line_capacity: 1_000_000,
                quads_used: 0,
                lines_used: 0,
            }
        }
    }

    impl mod_api::WorldDrawContext for DrawCalls {
        fn quads(&mut self, quads: &[WorldQuad]) -> Result<(), mod_api::DrawError> {
            self.calls.push("quads");
            self.quads.push(quads.to_vec());
            Ok(())
        }

        fn lines(&mut self, lines: &[WorldLine]) -> Result<(), mod_api::DrawError> {
            self.calls.push("lines");
            self.lines.push(lines.to_vec());
            Ok(())
        }

        fn usage(&self) -> mod_api::WorldDrawUsage {
            mod_api::WorldDrawUsage::new(
                self.lines_used,
                self.line_capacity,
                self.quads_used,
                self.quad_capacity,
                0,
                0,
            )
        }

        fn draw_model_instances(
            &mut self,
            _model: mod_api::ModelRef,
            _instances: &[mod_api::ModelInstance],
        ) -> Result<(), mod_api::InstanceError> {
            self.model_calls += 1;
            Ok(())
        }
    }

    fn cell(pos: [i32; 3], fill: u32, line: u32, alpha: u8, fallback: bool) -> PreviewCell {
        PreviewCell {
            pos,
            quads: Vec::new(),
            fill,
            line,
            alpha,
            fallback_fill: fallback,
            model_state: None,
        }
    }

    #[test]
    fn render_fill_and_outline_match_java_cells_colors_and_order() {
        let cells = vec![
            // fallbackFill: sempre recebe fill e outline.
            cell([10, 64, 0], BLOCKED_FILL, BLOCKED_LINE, 0, true),
            // alpha > 0 sem quads (fallback 9.39 sem tessellacao no preview): fill de
            // fallback + outline.
            cell([11, 64, 0], PLACE_FILL, PLACE_LINE, PLACE_ALPHA, false),
            cell([12, 64, 0], MISSING_FILL, MISSING_LINE, MISSING_ALPHA, false),
            cell([13, 64, 0], ANCHOR_FILL, ANCHOR_LINE, ANCHOR_ALPHA, false),
            // Sem alpha e sem fallback (match/bloqueado/colocado): so outline.
            cell([14, 64, 0], MATCH_FILL, MATCH_LINE, 0, false),
            cell([15, 64, 0], BLOCKED_FILL, BLOCKED_LINE, 0, false),
        ];
        let mut draw = DrawCalls::default();
        render_fill(&mut draw, &cells);
        assert_eq!(draw.quads.len(), 1);
        assert_eq!(draw.quads[0].len(), 4 * 6);
        for (quad_index, expected) in [
            (0usize, (10, BLOCKED_FILL)),
            (6, (11, PLACE_FILL)),
            (12, (12, MISSING_FILL)),
            (18, (13, ANCHOR_FILL)),
        ] {
            let quad = &draw.quads[0][quad_index];
            assert_eq!(quad.color, expected.1);
            assert_eq!(quad.depth, WorldDepth::Tested);
            let base = expected.0 as f64;
            for corner in quad.corners {
                assert!(corner[0] >= base + 0.002 && corner[0] <= base + 0.998);
            }
        }
        assert!(draw.model_calls == 0);

        let mut draw = DrawCalls::default();
        render_outline(&mut draw, &cells);
        assert_eq!(draw.lines.len(), 1);
        assert_eq!(draw.lines[0].len(), cells.len() * 12);
        for (index, expected) in [
            (0usize, BLOCKED_LINE),
            (12, PLACE_LINE),
            (24, MISSING_LINE),
            (36, ANCHOR_LINE),
            (48, MATCH_LINE),
            (60, BLOCKED_LINE),
        ] {
            let line = &draw.lines[0][index];
            assert_eq!(line.color, expected);
            assert_eq!(line.width, highlights::LINE_WIDTH);
            assert_eq!(line.depth, WorldDepth::Tested);
        }
    }

    #[test]
    fn render_preview_order_is_models_then_fill_then_outline_without_model_calls() {
        let preview = Preview {
            cells: vec![
                cell([0, 64, 0], ANCHOR_FILL, ANCHOR_LINE, ANCHOR_ALPHA, false),
                cell([1, 64, 0], PLACE_FILL, PLACE_LINE, PLACE_ALPHA, false),
            ],
        };
        let mut draw = DrawCalls::default();
        render_preview(&mut draw, &preview);
        assert_eq!(draw.model_calls, 0, "fallback 9.39: preview sem quads nao chama draw_model_instances");
        assert_eq!(draw.calls, vec!["quads", "lines"]);
        assert_eq!(draw.quads[0].len(), 2 * 6);
        assert_eq!(draw.lines[0].len(), 2 * 12);

        // Vazio nao submete nada.
        let mut empty = DrawCalls::default();
        render_preview(
            &mut empty,
            &Preview {
                cells: Vec::new(),
            },
        );
        assert!(empty.calls.is_empty());
    }

    #[test]
    fn cell_with_quads_suppresses_fallback_fill_unless_java_fallback_fill() {
        // Contrato para quando o SDK expuser tessellacao: alpha > 0 com quads
        // ja' desenhados nao recebe fill de fallback (so' outline); o
        // `fallbackFill` do Java forca fill mesmo com quads.
        let mut quads_cell = cell([1, 64, 0], PLACE_FILL, PLACE_LINE, PLACE_ALPHA, false);
        quads_cell.quads.push(GhostQuad {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            color: PLACE_LINE,
        });
        let fallback_quads = PreviewCell {
            pos: [2, 64, 0],
            quads: quads_cell.quads.clone(),
            fill: MISSING_FILL,
            line: MISSING_LINE,
            alpha: MISSING_ALPHA,
            fallback_fill: true,
            model_state: None,
        };
        assert!(!cell_uses_fill(&quads_cell));
        assert!(cell_uses_fill(&fallback_quads));
        let mut draw = DrawCalls::default();
        render_preview(&mut draw, &Preview { cells: vec![quads_cell, fallback_quads] });
        assert_eq!(draw.model_calls, 0);
        assert_eq!(draw.quads.iter().map(Vec::len).sum::<usize>(), 6);
        assert_eq!(draw.lines.iter().map(Vec::len).sum::<usize>(), 24);
    }

    #[test]
    fn render_fill_and_outline_batch_at_highlight_batch_size() {
        let count = highlights::HIGHLIGHT_BATCH_CELLS + 5;
        let cells: Vec<PreviewCell> = (0..count)
            .map(|index| {
                cell(
                    [index as i32, 64, 0],
                    PLACE_FILL,
                    PLACE_LINE,
                    PLACE_ALPHA,
                    true,
                )
            })
            .collect();
        let mut draw = DrawCalls::default();
        render_preview(
            &mut draw,
            &Preview {
                cells: cells.clone(),
            },
        );
        assert_eq!(draw.quads.len(), 2);
        assert_eq!(draw.lines.len(), 2);
        assert_eq!(draw.quads[0].len(), highlights::HIGHLIGHT_BATCH_CELLS * 6);
        assert_eq!(draw.quads[1].len(), 5 * 6);
        assert_eq!(draw.lines[0].len(), highlights::HIGHLIGHT_BATCH_CELLS * 12);
        assert_eq!(draw.lines[1].len(), 5 * 12);
        assert_eq!(draw.quads[0][0].color, PLACE_FILL);
        assert_eq!(draw.lines[0][0].color, PLACE_LINE);
    }

    #[test]
    fn ghost_quad_color_matches_java_argb_multiply() {
        // ARGB.color(alpha, 0xFF, 0xFF, 0xFF) + ARGB.multiply(canal, 255)/255.
        assert_eq!(ghost_quad_color(PLACE_ALPHA, 0xFFFF_FFFF), 0x66FF_FFFF);
        assert_eq!(ghost_quad_color(ANCHOR_ALPHA, 0xFFFF_FFFF), 0x99FF_FFFF);
        assert_eq!(ghost_quad_color(PLACE_ALPHA, 0xFF12_3456), 0x6612_3456);
        // Alfa do ghost tambem multiplica (divisao inteira / 255).
        assert_eq!(ghost_quad_color(0x80, 0x80FF_0000), 0x40FF_0000);
        assert_eq!(ghost_quad_color(0x66, 0x8012_3456), 0x3312_3456);
        // Alfa zero da celula zera o alfa final mantendo RGB.
        assert_eq!(ghost_quad_color(0, 0xFFAA_BBCC), 0x00AA_BBCC);
        // Ghost totalmente transparente continua transparente.
        assert_eq!(ghost_quad_color(0x99, 0x0012_3456), 0x0012_3456);
    }

    #[test]
    fn render_fill_and_outline_stop_on_draw_error() {
        struct FailingDraw {
            fail_quads: bool,
            fail_lines: bool,
            quad_calls: usize,
            line_calls: usize,
        }
        impl mod_api::WorldDrawContext for FailingDraw {
            fn quads(&mut self, _quads: &[WorldQuad]) -> Result<(), mod_api::DrawError> {
                self.quad_calls += 1;
                if self.fail_quads {
                    Err(mod_api::DrawError::CapacityExceeded)
                } else {
                    Ok(())
                }
            }
            fn lines(&mut self, _lines: &[WorldLine]) -> Result<(), mod_api::DrawError> {
                self.line_calls += 1;
                if self.fail_lines {
                    Err(mod_api::DrawError::CapacityExceeded)
                } else {
                    Ok(())
                }
            }
        }
        let cells: Vec<PreviewCell> = (0..(highlights::HIGHLIGHT_BATCH_CELLS as i32 + 2))
            .map(|index| cell([index, 64, 0], PLACE_FILL, PLACE_LINE, PLACE_ALPHA, true))
            .collect();
        let mut fail_fill = FailingDraw {
            fail_quads: true,
            fail_lines: false,
            quad_calls: 0,
            line_calls: 0,
        };
        render_fill(&mut fail_fill, &cells);
        assert_eq!(fail_fill.quad_calls, 1, "para no primeiro lote recusado");

        let mut fail_outline = FailingDraw {
            fail_quads: false,
            fail_lines: true,
            quad_calls: 0,
            line_calls: 0,
        };
        render_outline(&mut fail_outline, &cells);
        assert_eq!(fail_outline.line_calls, 1);

        // `render_preview` separa fill e outline: a recusa do fill nao impede
        // a submissao do contorno (sao geometrias independentes no Java).
        let mut both = FailingDraw {
            fail_quads: true,
            fail_lines: false,
            quad_calls: 0,
            line_calls: 0,
        };
        render_preview(
            &mut both,
            &Preview {
                cells: cells.clone(),
            },
        );
        assert_eq!(both.quad_calls, 1);
        assert_eq!(both.line_calls, 2);
    }

    #[test]
    fn large_preview_geometry_merges_faces_and_outlines_without_changing_bounds() {
        // 2x2x2 de celulas de mesmo fill/cor: 48 faces viram 6 retangulos
        // 2x2; o contorno agora e' a malha externa na grade canonica: 3 eixos
        // x 8 linhas de superficie = 24 linhas fundidas de comprimento 2
        // (0.003..1.997). Arestas internas somem e as compartilhadas viram uma
        // unica linha (sem o inset duplo por celula do Java).
        let mut cells = Vec::new();
        for x in 0..2 {
            for y in 0..2 {
                for z in 0..2 {
                    cells.push(cell(
                        [x, 64 + y, z],
                        PLACE_FILL,
                        PLACE_LINE,
                        PLACE_ALPHA,
                        true,
                    ));
                }
            }
        }
        let geometry = build_large_preview_geometry(&cells);
        assert_eq!(geometry.quads.len(), 6);
        assert!(geometry.quads.iter().all(|quad| quad.color == PLACE_FILL));
        for quad in &geometry.quads {
            for corner in quad.corners {
                assert!(corner[0] >= 0.002 && corner[0] <= 1.998);
                assert!(corner[1] >= 64.002 && corner[1] <= 65.998);
                assert!(corner[2] >= 0.002 && corner[2] <= 1.998);
            }
        }
        assert_eq!(geometry.lines.len(), 24);
        assert!(geometry.lines.iter().all(|line| line.color == PLACE_LINE));
        let x_line = geometry
            .lines
            .iter()
            .find(|line| line.from[1] == 64.003 && line.from[2] == 0.003)
            .expect("linha ao longo de X no canto inferior");
        assert_eq!(x_line.from, [0.003, 64.003, 0.003]);
        assert_eq!(x_line.to, [1.997, 64.003, 0.003]);

        // Cores diferentes nao fundem nem removem a face interna: 2 celulas
        // viram 12 quads (6 cada) e 2*12 arestas (linhas com cores distintas
        // nao se fundem entre si, mas as compartilhadas de mesma cor somem).
        let mixed = vec![
            cell([0, 64, 0], PLACE_FILL, PLACE_LINE, PLACE_ALPHA, true),
            cell([1, 64, 0], MISSING_FILL, MISSING_LINE, MISSING_ALPHA, true),
        ];
        let mixed_geometry = build_large_preview_geometry(&mixed);
        assert_eq!(mixed_geometry.quads.len(), 12);
        assert_eq!(
            mixed_geometry
                .quads
                .iter()
                .filter(|quad| quad.color == PLACE_FILL)
                .count(),
            6
        );
        assert_eq!(
            mixed_geometry
                .quads
                .iter()
                .filter(|quad| quad.color == MISSING_FILL)
                .count(),
            6
        );
        assert_eq!(mixed_geometry.lines.len(), 24);
    }

    #[test]
    fn large_preview_respects_view_capacity_and_reserves_headroom() {
        // Grade plana 20x20 (400 celulas > LARGE_PREVIEW_CELLS).
        let cells: Vec<PreviewCell> = (0..20)
            .flat_map(|x| {
                (0..20).map(move |z| {
                    cell([x, 64, z], PLACE_FILL, PLACE_LINE, PLACE_ALPHA, true)
                })
            })
            .collect();
        assert!(cells.len() > LARGE_PREVIEW_CELLS);
        let geometry = build_large_preview_geometry(&cells);
        assert_eq!(geometry.quads.len(), 6, "placa 20x20: 1 retangulo por face");
        assert!(geometry.lines.len() > 44);

        // Capacidade 300 em cada, 0 usados: sobra 300-256=44 por tipo; todos
        // os quads (6) e no maximo 44 linhas sao submetidos.
        let mut draw = DrawCalls {
            quad_capacity: 300,
            line_capacity: 300,
            ..DrawCalls::default()
        };
        render_preview_geometry(&mut draw, &geometry);
        let quads: usize = draw.quads.iter().map(Vec::len).sum();
        let lines: usize = draw.lines.iter().map(Vec::len).sum();
        assert_eq!(quads, 6);
        assert_eq!(lines, 44);

        // Com a view ja quase cheia (so 10 de espaco), a reserva de 256 zera o
        // orcamento e nada e' submetido (sem recusa/erro).
        let mut full = DrawCalls {
            quad_capacity: 266,
            line_capacity: 266,
            quads_used: 0,
            lines_used: 0,
            ..DrawCalls::default()
        };
        render_preview_geometry(&mut full, &geometry);
        let quads: usize = full.quads.iter().map(Vec::len).sum();
        let lines: usize = full.lines.iter().map(Vec::len).sum();
        assert_eq!(quads, 6, "266-256=10 ainda cabe os 6 quads");
        assert_eq!(lines, 10, "10 linhas de orcamento");

        let mut none = DrawCalls {
            quad_capacity: 255,
            line_capacity: 255,
            ..DrawCalls::default()
        };
        render_preview_geometry(&mut none, &geometry);
        assert!(none.quads.is_empty());
        assert!(none.lines.is_empty());
    }

    #[test]
    fn render_preview_uses_large_geometry_for_big_previews() {
        // 20x20=400 celulas (>256): render_preview usa a geometria otimizada
        // (6 quads em 1 chamada e linhas fundidas em 1 chamada).
        let cells: Vec<PreviewCell> = (0..20)
            .flat_map(|x| {
                (0..20).map(move |z| {
                    cell([x, 64, z], PLACE_FILL, PLACE_LINE, PLACE_ALPHA, true)
                })
            })
            .collect();
        let mut draw = DrawCalls::default();
        render_preview(&mut draw, &Preview { cells });
        assert_eq!(draw.quads.len(), 1);
        assert_eq!(draw.quads[0].len(), 6);
        assert_eq!(draw.lines.len(), 1);
        assert!(draw.lines[0].len() < 400 * 12);
    }

    #[test]
    fn large_preview_outline_is_complete_deterministic_and_view_budgeted() {
        // 512 celulas isoladas (grade 8x8x8 com espacamento 2): nenhuma aresta
        // e' compartilhada nem colinear, entao a malha externa tem exatamente
        // 512*12 = 6144 linhas (sem truncamento/amostragem artificial).
        let mut cells = Vec::new();
        for x in 0..8 {
            for y in 0..8 {
                for z in 0..8 {
                    cells.push(cell(
                        [x * 2, 64 + y * 2, z * 2],
                        PLACE_FILL,
                        PLACE_LINE,
                        PLACE_ALPHA,
                        true,
                    ));
                }
            }
        }
        let geometry = build_large_preview_geometry(&cells);
        assert_eq!(geometry.quads.len(), 512 * 6);
        assert_eq!(geometry.lines.len(), 512 * 12);
        let again = build_large_preview_geometry(&cells);
        assert_eq!(geometry, again, "ordem deterministica");

        // Capacidade folgada (7000 - reserva 256 = 6744 >= 6144): todas as
        // linhas sao submetidas, quebradas em lotes de 2048.
        let mut roomy = DrawCalls {
            line_capacity: 7000,
            ..DrawCalls::default()
        };
        render_preview_geometry(&mut roomy, &geometry);
        let lines: usize = roomy.lines.iter().map(Vec::len).sum();
        assert_eq!(lines, 512 * 12);
        assert_eq!(roomy.lines.len(), 3);

        // Capacidade fixa menor (3000 - reserva 256 = 2744): o orcamento da
        // view corta o excedente sem recusa nem erro.
        let mut tight = DrawCalls {
            line_capacity: 3000,
            ..DrawCalls::default()
        };
        render_preview_geometry(&mut tight, &geometry);
        let lines: usize = tight.lines.iter().map(Vec::len).sum();
        assert_eq!(lines, 2744);
        assert_eq!(tight.lines.len(), 2);
    }

    #[test]
    fn large_preview_backface_culling_drops_faces_behind_camera() {
        // Cubo 2x2x2 de mesmo fill: 6 quads (um por face). Camera a leste, na
        // altura do meio: so a face leste (+X, x=1.998) fica visivel.
        let mut cells = Vec::new();
        for x in 0..2 {
            for y in 0..2 {
                for z in 0..2 {
                    cells.push(cell(
                        [x, 64 + y, z],
                        PLACE_FILL,
                        PLACE_LINE,
                        PLACE_ALPHA,
                        true,
                    ));
                }
            }
        }
        let geometry = build_large_preview_geometry(&cells);
        assert_eq!(geometry.quads.len(), 6);
        assert_eq!(geometry.lines.len(), 24);

        let mut east = DrawCalls::default();
        render_preview_geometry_culled(&mut east, &geometry, Some([10.0, 65.0, 0.5]));
        let quads: Vec<WorldQuad> = east.quads.iter().flatten().copied().collect();
        assert_eq!(quads.len(), 1);
        assert!(quads[0]
            .corners
            .iter()
            .all(|corner| (corner[0] - 1.998).abs() < 1e-9));

        // Camera dentro do cubo solido: todas as faces externas ficam de
        // costas (dot <= 0), nada de fill e' submetido.
        let mut inside = DrawCalls::default();
        render_preview_geometry_culled(&mut inside, &geometry, Some([0.5, 65.0, 0.5]));
        assert_eq!(inside.quads.iter().map(Vec::len).sum::<usize>(), 0);

        // Sem camera (testes/caminho exato) submete as 6 faces.
        let mut all = DrawCalls::default();
        render_preview_geometry(&mut all, &geometry);
        assert_eq!(all.quads.iter().map(Vec::len).sum::<usize>(), 6);
    }

    #[test]
    fn large_preview_refreshes_incrementally_and_reuses_cache_when_unchanged() {
        let world = test_world();
        // 17x17 = 289 celulas (> LARGE_PREVIEW_CELLS): ancora + 288 de pedra.
        let mut cells = vec![pattern_cell(0, 0, 0, 'A', None, true)];
        for x in 0..17 {
            for z in 0..17 {
                if x == 0 && z == 0 {
                    continue;
                }
                cells.push(pattern_cell(
                    x,
                    0,
                    z,
                    'S',
                    Some(matcher_block("minecraft:stone")),
                    false,
                ));
            }
        }
        let definition = Arc::new(definition_with("test:grande", cells, [17, 1, 17]));
        let base = placement(
            "test:grande",
            [0, 64, 0],
            StructureRotation::None,
            world.blocks.controller_default,
            true,
        );
        let mut caches = PreviewCaches::new();

        let (first, calls) = run_preview(
            &mut caches, &world, &definition, &base, &[], None, false, 1, 0, 1000,
        );
        assert_eq!(calls, 289);
        assert!(first.cells.len() > LARGE_PREVIEW_CELLS);
        assert!(caches.cached_geometry.is_some());
        let geometry_before = caches.cached_geometry.as_ref().map(Arc::clone);

        // Dentro dos 100 ms: cache hit sem consultas e mesmo Arc.
        let (hit, calls) = run_preview(
            &mut caches, &world, &definition, &base, &[], None, false, 1, 0, 1050,
        );
        assert_eq!(calls, 0);
        assert!(Arc::ptr_eq(&hit, &first));

        // Expirado: primeiro slice do refresh incremental
        // (ceil(289/PREVIEW_REFRESH_SLICES)).
        let slice = 289usize.div_ceil(PREVIEW_REFRESH_SLICES);
        let (partial, calls) = run_preview(
            &mut caches, &world, &definition, &base, &[], None, false, 1, 0, 1100,
        );
        assert_eq!(calls, slice);
        assert!(Arc::ptr_eq(&partial, &first));
        assert!(caches.refresh.is_some());
        let mut total_calls = calls;
        let mut updated = partial;
        for _ in 0..(PREVIEW_REFRESH_SLICES + 4) {
            let (current, calls) = run_preview(
                &mut caches, &world, &definition, &base, &[], None, false, 1, 0, 1100,
            );
            total_calls += calls;
            updated = current;
            if caches.refresh.is_none() {
                break;
            }
        }
        assert_eq!(total_calls, 289, "varredura completa consulta cada celula 1x");
        assert!(caches.refresh.is_none());
        assert!(Arc::ptr_eq(&updated, &first), "nada mudou: mesmo Arc");
        assert!(
            caches
                .cached_geometry
                .as_ref()
                .is_some_and(|current| geometry_before
                    .as_ref()
                    .is_some_and(|before| Arc::ptr_eq(current, before))),
            "nada mudou: mesma geometria cacheada"
        );
        assert_eq!(caches.cached_preview_at, 1100);

        // Muda uma celula do ultimo slice e expira de novo: durante a
        // varredura o preview antigo continua valendo; no fim atualiza.
        let changed_pos = [16, 64, 16];
        world.set_state(changed_pos, world.blocks.barrier_state);
        let (current, _) = run_preview(
            &mut caches, &world, &definition, &base, &[], None, false, 1, 0, 1200,
        );
        assert!(Arc::ptr_eq(&current, &first));
        assert_eq!(
            paint(cell_at(&current, changed_pos)),
            (MISSING_FILL, MISSING_LINE)
        );
        let mut final_preview = current;
        for _ in 0..(PREVIEW_REFRESH_SLICES + 4) {
            let (current, _) = run_preview(
                &mut caches, &world, &definition, &base, &[], None, false, 1, 0, 1200,
            );
            final_preview = current;
            if caches.refresh.is_none() {
                break;
            }
        }
        assert!(caches.refresh.is_none());
        assert!(!Arc::ptr_eq(&final_preview, &first));
        assert_eq!(
            paint(cell_at(&final_preview, changed_pos)),
            (BLOCKED_FILL, BLOCKED_LINE)
        );
        assert_eq!(caches.cached_preview_at, 1200);
    }

    #[test]
    fn large_preview_refresh_resets_on_key_change_and_clear_caches() {
        let world = test_world();
        let mut cells = vec![pattern_cell(0, 0, 0, 'A', None, true)];
        for x in 0..17 {
            for z in 0..17 {
                if x == 0 && z == 0 {
                    continue;
                }
                cells.push(pattern_cell(
                    x,
                    0,
                    z,
                    'S',
                    Some(matcher_block("minecraft:stone")),
                    false,
                ));
            }
        }
        let definition = Arc::new(definition_with("test:grande", cells, [17, 1, 17]));
        let base = placement(
            "test:grande",
            [0, 64, 0],
            StructureRotation::None,
            world.blocks.controller_default,
            true,
        );
        let mut caches = PreviewCaches::new();
        let (first, _) = run_preview(
            &mut caches, &world, &definition, &base, &[], None, false, 1, 0, 1000,
        );
        let (_, calls) = run_preview(
            &mut caches, &world, &definition, &base, &[], None, false, 1, 0, 1100,
        );
        assert_eq!(calls, 289usize.div_ceil(PREVIEW_REFRESH_SLICES));
        assert!(caches.refresh.is_some());

        // clear_caches descarta refresh, preview e geometria.
        caches.clear_caches();
        assert!(caches.refresh.is_none());
        assert!(caches.cached_preview.is_none());
        assert!(caches.cached_geometry.is_none());
        let (rebuilt, calls) = run_preview(
            &mut caches, &world, &definition, &base, &[], None, false, 1, 0, 1101,
        );
        assert_eq!(calls, 289);
        assert!(caches.refresh.is_none());
        assert!(!Arc::ptr_eq(&rebuilt, &first));

        // Mudanca de chave no meio do refresh aborta a varredura e faz build
        // completo para a nova colocacao.
        let (_, _) = run_preview(
            &mut caches, &world, &definition, &base, &[], None, false, 1, 0, 1201,
        );
        assert!(caches.refresh.is_some());
        let moved = placement(
            "test:grande",
            [1, 64, 0],
            StructureRotation::None,
            world.blocks.controller_default,
            true,
        );
        let (new_preview, calls) = run_preview(
            &mut caches, &world, &definition, &moved, &[], None, false, 1, 0, 1202,
        );
        assert_eq!(calls, 289);
        assert!(caches.refresh.is_none());
        assert!(!Arc::ptr_eq(&new_preview, &rebuilt));
        assert_eq!(paint(cell_at(&new_preview, [2, 64, 0])), (MISSING_FILL, MISSING_LINE));
        assert_eq!(cell_at(&new_preview, [1, 64, 0]).pos, [1, 64, 0]);
    }
}
