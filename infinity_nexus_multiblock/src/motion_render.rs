//! 9.45/9.60/9.61 `MotionEntityRenderer`: render da estrutura/partes da
//! entidade de motion no cliente, com animacao, `partialTick` e otimizacao
//! de faces/cache (estilo Java).
//!
//! Porte de `client/MotionEntityRenderer.java` para a API Horizon:
//! - `MotionStateModifier` (`register_entity_render_state_modifiers`) le o
//!   anexo sincronizado (`MOTION_ENTITY_DATA`) pelo `attachment_query` do
//!   host, resolve cada estado canonico do snapshot para `BlockKey` +
//!   propriedades (`block_state_id`/`block_states`), guarda o resultado no
//!   cache limitado de blocos e grava o snapshot compacto (dims, partes,
//!   motion em NBT, `animation_ticks`/`animation_speed`) em
//!   `EntityRenderStateValues[RENDER_STATE_KEY]`.
//! - `MotionEntityRenderer` (`register_entity_renderers`) decodifica esse
//!   valor, calcula `renderTicks = animation_ticks + partial * animation_speed`
//!   (lado cliente), amostra `MultiblockMotion::sample`, aplica
//!   offset/pivot/rotacao (X, Y, Z) e desenha cada parte com `draw.block`
//!   em luz total (`FULL_BRIGHT_LIGHT`) sob a pose local
//!   `(dx - sx/2, dy, dz - sz/2)`.
//! - 9.60: relogio local de animacao por entidade no cliente
//!   (`CLIENT_MOTIONS`), avancado uma vez por tick em
//!   `client_tick_post` (`client_advance_animations`), inicializado no
//!   `ANIMATION_TICKS` sincronizado e ressincronizado so quando a
//!   defasagem passa de `SYNC_RESYNC_THRESHOLD` (4.0), como o
//!   `onSyncedDataUpdated` do Java.
//! - 9.61: sync leve (anexos `MOTION_ANIMATION`/`MOTION_RUNTIME`) e
//!   otimizacao do fallback de desenho (`render_motion_fallback`):
//!   malha local cacheada por entidade com culling de faces internas
//!   (heuristica `is_full_opaque_state` + mesmo bloco, como o `bake` do
//!   Java), LRU de 16 entradas com epoch, matriz de rotacao calculada
//!   uma vez por entidade/frame e buffer de `WorldQuad` reutilizado por
//!   thread. Sem clonar partes por tick/frame.
//! - 9.62: o caminho ativo (`render_non_living_pre`, despachado pelo motor
//!   para a entity geral `multiblock_motion`) assa a malha local
//!   texturizada uma vez por snapshot/epoch (`BakedMotionMesh`, LRU 16):
//!   `ClientHost::block_sprites` da as faces planas dos cubos, o culling
//!   corta faces internas entre as partes do snapshot (vizinho cubo opaco
//!   cheio ou mesmo bloco, como `shouldRenderFace`/`skipRendering` +
//!   `StructureGetter` do Java) e o desenho usa
//!   `BlockEntityDrawContext::quad` (sprite/UV/tint, luz total) sob a
//!   pose offset/pivot/rotacao, em vez de um `draw.block` por parte sem
//!   culling. Partes sem faces de cubo (flores, tochas, host sem sprites)
//!   continuam em `draw.block` sob a mesma pose.
//!
//! Divergencias/limitacoes documentadas (API Horizon):
//! - O fallback do `render_level_stage` (so usado se o motor nao despachar
//!   `render_non_living_pre`) desenha cubos coloridos por `MapColor` (sem
//!   UV/modelos reais). O caminho ativo usa `quad` texturizado; a API nao
//!   expoe a tessellacao assada de cada bloco (`terrain_model` exige um
//!   modelo de bloco e nao corta faces entre partes) nem pipeline livre de
//!   quads.
//! - No bake, a opacidade de um cubo vem de `BlockSprites` (face inteira,
//!   sem inset, sem cutout/translucidez); `BlockMetadata` do Horizon nao
//!   expoe `canOcclude`/`RenderShape`. `quad` usa um unico material (sem
//!   separar camadas solid/cutout/translucent nem ordenar translucidos por
//!   profundidade como o Java).
//! - O cache da malha assada e' por entidade + snapshot + `tint_pos` (posicao
//!   do frame usada em `block_tint_color`): mudar de posicao/bioma reassa a
//!   malha para o tint acompanhar o local atual (o `StructureGetter` do Java
//!   devolve `getBlockTint = -1`, entao o tint de bioma e' uma extensao
//!   limitada pela API do host).
//! - O Java culla a entidade por uma caixa inflada em 8.0; o fallback
//!   depende do culling de chunks do motor e desenha toda entidade de
//!   motion carregada no snapshot.
//! - `EntityRenderStateModifier::modify` nao recebe `partialTick`; o estado
//!   intermediario grava `animation_ticks`/`animation_speed` e o renderer
//!   aplica o `partial` do frame.
//! - A rotacao e' aplicada em graus (X depois Y depois Z), igual ao
//!   quaternion do Java; `yaw`/`pitch` do estado da entidade sao ignorados
//!   como no renderer Java (a entidade nao gira pelo yaw).

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use mod_api::{
    AttachmentHolder, BlockEntityDrawContext, BlockKey, BlockMetadata, BlockSprites, BlockState,
    ClientHost, Compound, EntityRef, EntityRenderState, EntityRenderStateModifier,
    EntityRenderStateModifiers, EntityRenderStateValues, EntityRenderer, EntityRenderers,
    FaceSprite, HostBlockStates, Tag, TintSource, WorldDepth, WorldQuad,
};
use infinity_nexus_core::utils::compound_get;

use crate::definitions::types::MultiblockMotion;
use crate::motion::{decode_motion_nbt, encode_motion_nbt, none};
use crate::motion_entity::{
    self, data_structural_identity, MotionAnimationState, MotionEntityData,
    ANIMATION_ATTACHMENT_NAME, KEY_ANIMATION_SPEED, KEY_ANIMATION_TICKS, KEY_MOTION, KEY_PARTS,
    KEY_SX, KEY_SY, KEY_SZ, MOTION_ANIMATION, MOTION_ENTITY_DATA, MOTION_ENTITY_ID,
    SYNC_RESYNC_THRESHOLD,
};
use crate::content;

/// Chave do valor que o modificador grava em `EntityRenderStateValues`.
pub const RENDER_STATE_KEY: &str = "infinity_nexus_multiblock:motion";

/// Luz total no formato do Horizon: 15*16 de ceu nos bits 0..8 e 15*16 de
/// bloco nos bits 8..16 (`LightCoordsUtil.FULL_BRIGHT` do Java = 0xF000F0;
/// aqui 0xF0F0 pela documentacao de `BlockEntityDrawContext::light`).
pub const FULL_BRIGHT_LIGHT: u32 = (15 << 4) | ((15 << 4) << 8);

/// Limite do cache de blocos resolvidos (canonical state -> `BlockKey` +
/// propriedades). Espelha o espirito do cache limitado do Java (16 por UUID)
/// sem crescer sem limite com snapshots distintos; ao encher, e' limpo.
pub const MAX_CACHED_BLOCKS: usize = 4096;

/// Inflacao da caixa de culling, igual ao `inflate(8.0)` do
/// `MotionEntityRenderer` Java.
pub const FALLBACK_CULL_INFLATE: f64 = 8.0;

const KEY_PART_X: &str = "x";
const KEY_PART_Y: &str = "y";
const KEY_PART_Z: &str = "z";
const KEY_PART_STATE: &str = "state";

// ---------------------------------------------------------------------------
// Estado de render puro (extraido do anexo)
// ---------------------------------------------------------------------------

/// Uma parte do snapshot pronta para render: posicao relativa ao canto
/// minimo e estado canonico do bloco.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MotionRenderPart {
    pub dx: i32,
    pub dy: i32,
    pub dz: i32,
    pub state: String,
}

/// `MotionEntityRenderer.MotionRenderState` portatil: snapshot + animacao +
/// ticks/velocidade (o `partial` entra so no `submit`).
#[derive(Clone, Debug, PartialEq)]
pub struct MotionRenderState {
    pub sx: i32,
    pub sy: i32,
    pub sz: i32,
    pub motion: MultiblockMotion,
    pub animation_ticks: f64,
    pub animation_speed: f32,
    pub parts: Vec<MotionRenderPart>,
}

impl MotionRenderState {
    /// Ha geometria a desenhar somente quando o snapshot tem partes, como
    /// `StructureSnapshot.isEmpty()` do Java.
    pub fn is_drawable(&self) -> bool {
        !self.parts.is_empty()
    }
}

/// `extractRenderState`: copia dims/partes e a animacao do anexo. `None`
/// quando o snapshot esta vazio (o Java usa `MotionGeometry.EMPTY` e nao
/// aplica transformacao).
pub fn render_state_from_data(data: &MotionEntityData) -> Option<MotionRenderState> {
    if data.structure.is_empty() {
        return None;
    }
    let parts = data
        .structure
        .parts
        .iter()
        .map(|part| MotionRenderPart {
            dx: part.dx,
            dy: part.dy,
            dz: part.dz,
            state: part.state.clone(),
        })
        .collect();
    Some(MotionRenderState {
        sx: data.structure.sx,
        sy: data.structure.sy,
        sz: data.structure.sz,
        motion: data.motion.clone(),
        animation_ticks: data.animation_ticks,
        animation_speed: data.animation_speed,
        parts,
    })
}

/// `renderTicks(partialTick)` do lado cliente:
/// `animation_ticks + partial * animation_speed`.
pub fn render_ticks(state: &MotionRenderState, partial_tick: f32) -> f64 {
    state.animation_ticks + f64::from(partial_tick) * f64::from(state.animation_speed)
}

// ---------------------------------------------------------------------------
// Relogio local de animacao do cliente (paridade com `MultiblockMotionEntity`)
// ---------------------------------------------------------------------------

/// Identidade compacta do estado de uma entidade de motion, usada para
/// detectar `configure(...)`/reuso de id: quando muda, o relogio local e'
/// reinicializado como `clientAnimationInit = false` no Java.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ClientMotionIdentity {
    start_time: i64,
    motion_id: String,
    origin_min: [i32; 3],
    controller_pos: [i32; 3],
    definition_id: Option<String>,
    dims: [i32; 3],
    part_count: usize,
}

fn client_motion_identity(data: &MotionEntityData) -> ClientMotionIdentity {
    ClientMotionIdentity {
        start_time: data.start_time,
        motion_id: data.motion.id.clone(),
        origin_min: data.origin_min,
        controller_pos: data.controller_pos,
        definition_id: data.definition_id.clone(),
        dims: [
            data.structure.sx,
            data.structure.sy,
            data.structure.sz,
        ],
        part_count: data.structure.parts.len(),
    }
}

/// Estado local de animacao de uma entidade no cliente. Para nao clonar a
/// estrutura inteira a cada tick nem a cada frame (9.61), guarda o snapshot de
/// render uma unica vez por identidade (`Arc<MotionRenderState>`) e atualiza o
/// relogio local em campos escalares, como `animationTicks`/`animationSpeed`
/// do `MultiblockMotionEntity` Java (`tick()` + `onSyncedDataUpdated`).
#[derive(Clone, Debug)]
struct ClientMotionEntry {
    identity: ClientMotionIdentity,
    /// Hash da identidade estrutural (o mesmo que viaja em
    /// `MOTION_ANIMATION.identity`): comparar com a linha leve evita reler o
    /// anexo completo a cada tick/frame.
    identity_hash: u64,
    entity: EntityRef,
    state: Arc<MotionRenderState>,
    /// Hash do snapshot (dims + partes), chave do cache de malha local.
    snapshot_hash: u64,
    animation_ticks: f64,
    animation_speed: f32,
    synced_animation_ticks: f32,
    client_animation_init: bool,
}

/// Fallback do anexo leve de animacao ausente (entidade antiga/save da 9.60
/// ou primeiro sync): usa os campos de animacao do anexo principal, como o
/// cliente fazia antes da 9.61.
fn animation_state_from_data(data: &MotionEntityData) -> MotionAnimationState {
    MotionAnimationState {
        animation_ticks: f64::from(data.synced_animation_ticks),
        animation_speed: data.animation_speed,
        identity: data_structural_identity(data),
    }
}

fn snapshot_parts_hash(state: &MotionRenderState) -> u64 {
    let mut hasher = DefaultHasher::new();
    state.sx.hash(&mut hasher);
    state.sy.hash(&mut hasher);
    state.sz.hash(&mut hasher);
    state.parts.len().hash(&mut hasher);
    for part in &state.parts {
        part.dx.hash(&mut hasher);
        part.dy.hash(&mut hasher);
        part.dz.hash(&mut hasher);
        part.state.hash(&mut hasher);
    }
    hasher.finish()
}

impl ClientMotionEntry {
    /// `configure(...)` comparado sem alocar: qualquer campo estrutural
    /// diferente recria o snapshot/estado local no cliente.
    fn identity_matches(&self, synced: &MotionEntityData) -> bool {
        self.identity.start_time == synced.start_time
            && self.identity.motion_id == synced.motion.id
            && self.identity.origin_min == synced.origin_min
            && self.identity.controller_pos == synced.controller_pos
            && self.identity.definition_id == synced.definition_id
            && self.identity.dims
                == [
                    synced.structure.sx,
                    synced.structure.sy,
                    synced.structure.sz,
                ]
            && self.identity.part_count == synced.structure.parts.len()
    }

    /// Cria a entrada a partir do anexo sincronizado: clona as partes UMA vez
    /// (na primeira sincronizacao ou num `configure`). `step` reproduz
    /// `tick()` do cliente logo apos inicializar; `false` e' o `render_only`
    /// de um frame antes do primeiro tick.
    fn from_synced(
        synced: &MotionEntityData,
        entity: EntityRef,
        animation: MotionAnimationState,
        step: bool,
    ) -> Option<Self> {
        let state = render_state_from_data(synced)?;
        let identity = client_motion_identity(synced);
        let identity_hash = data_structural_identity(synced);
        let snapshot_hash = snapshot_parts_hash(&state);
        let mut entry = Self {
            identity,
            identity_hash,
            entity,
            state: Arc::new(state),
            snapshot_hash,
            animation_ticks: 0.0,
            animation_speed: animation.animation_speed,
            synced_animation_ticks: animation.synced_ticks(),
            client_animation_init: false,
        };
        entry.apply_synced_animation(animation, step);
        Some(entry)
    }

    /// `onSyncedDataUpdated(ANIMATION_TICKS)` + `tick()` do cliente. Primeira
    /// inicializacao usa o valor sincronizado; depois so ressincroniza quando
    /// `|synced - animationTicks| > SYNC_RESYNC_THRESHOLD`, drenando a
    /// defasagem sem saltos a cada pacote.
    fn apply_synced_animation(&mut self, animation: MotionAnimationState, step: bool) {
        let synced = animation.synced_ticks();
        self.synced_animation_ticks = synced;
        self.animation_speed = animation.animation_speed;
        let synced = f64::from(synced);
        if !self.client_animation_init {
            self.animation_ticks = synced;
            self.client_animation_init = true;
        } else if (synced - self.animation_ticks).abs() > SYNC_RESYNC_THRESHOLD {
            self.animation_ticks = synced;
        }
        if step {
            self.animation_ticks += f64::from(self.animation_speed);
        }
    }

    fn render_ticks(&self, partial_tick: f32) -> f64 {
        self.animation_ticks + f64::from(partial_tick) * f64::from(self.animation_speed)
    }

    /// Variante para testes: atualiza quando a identidade bate e recria o
    /// snapshot quando muda (`configure`), exatamente como o cliente.
    #[cfg(test)]
    fn advance_or_recreate(
        previous: Option<&ClientMotionEntry>,
        entity: EntityRef,
        synced: &MotionEntityData,
        animation: MotionAnimationState,
    ) -> Option<Self> {
        if let Some(previous) = previous.filter(|entry| entry.identity_matches(synced)) {
            let mut next = previous.clone();
            next.entity = entity;
            next.apply_synced_animation(animation, true);
            Some(next)
        } else {
            Self::from_synced(synced, entity, animation, true)
        }
    }
}

static CLIENT_MOTIONS: LazyLock<Mutex<HashMap<u32, ClientMotionEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn lock_client_motions() -> MutexGuard<'static, HashMap<u32, ClientMotionEntry>> {
    CLIENT_MOTIONS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Le o anexo leve de animacao sincronizado (`MOTION_ANIMATION`): uma linha
/// por entidade, com o `EntityRef` e o escalar `Copy` (sem tocar no anexo
/// completo `MOTION_ENTITY_DATA`, que carrega `Parts`).
fn client_animation_rows(host: &dyn ClientHost) -> Vec<(EntityRef, MotionAnimationState)> {
    let mut rows = Vec::new();
    let batch = host.attachment_query(content::MOD_ID, ANIMATION_ATTACHMENT_NAME);
    let Ok(query) = batch.query(&MOTION_ANIMATION) else {
        return rows;
    };
    for row in query.iter().flatten() {
        if let AttachmentHolder::Entity(entity) = row.holder {
            rows.push((entity, *row.value));
        }
    }
    rows
}

/// Aplica as linhas leves (`MOTION_ANIMATION`) ao mapa local sem tocar no
/// anexo completo: entradas com a mesma identidade estrutural so avancam o
/// relogio local (in-place); ids novos, com identidade diferente
/// (`configure`) ou anexos legados sem identidade sao devolvidos para uma
/// leitura unica de `MOTION_ENTITY_DATA`. Entradas que sumiram das linhas
/// sao removidas.
fn apply_client_animations(
    map: &mut HashMap<u32, ClientMotionEntry>,
    rows: &[(EntityRef, MotionAnimationState)],
    step: bool,
) -> Vec<(EntityRef, MotionAnimationState)> {
    let mut needs_full = Vec::new();
    let mut kept: HashSet<u32> = HashSet::with_capacity(rows.len());
    for &(entity, animation) in rows {
        let id = entity.id();
        let matches = animation.identity != 0
            && map
                .get(&id)
                .is_some_and(|entry| entry.identity_hash == animation.identity);
        if matches {
            if let Some(entry) = map.get_mut(&id) {
                entry.entity = entity;
                entry.apply_synced_animation(animation, step);
                kept.insert(id);
            }
        } else {
            needs_full.push((entity, animation));
        }
    }
    map.retain(|id, _| kept.contains(id));
    needs_full
}

/// Le o anexo completo (`MOTION_ENTITY_DATA`, com `Parts`) apenas para as
/// entidades cuja identidade mudou/entrou agora; e' a unica leitura pesada do
/// cliente e nao acontece por tick/frame.
fn fetch_client_motion_entries(
    host: &dyn ClientHost,
    needs_full: &[(EntityRef, MotionAnimationState)],
    step: bool,
) -> Vec<(u32, ClientMotionEntry)> {
    let mut out = Vec::new();
    if needs_full.is_empty() {
        return out;
    }
    let wanted: HashMap<u32, (EntityRef, MotionAnimationState)> = needs_full
        .iter()
        .map(|&(entity, animation)| (entity.id(), (entity, animation)))
        .collect();
    let batch = host.attachment_query(content::MOD_ID, motion_entity::ATTACHMENT_NAME);
    let Ok(query) = batch.query(&MOTION_ENTITY_DATA) else {
        return out;
    };
    for row in query.iter() {
        let Ok(row) = row else {
            continue;
        };
        let AttachmentHolder::Entity(entity_row) = row.holder else {
            continue;
        };
        let Some(&(entity, animation)) = wanted.get(&entity_row.id()) else {
            continue;
        };
        let animation = if animation.identity == 0 {
            animation_state_from_data(row.value)
        } else {
            animation
        };
        if let Some(entry) = ClientMotionEntry::from_synced(row.value, entity, animation, step) {
            out.push((entity.id(), entry));
        }
    }
    out
}

fn sync_client_motions(
    host: &dyn ClientHost,
    rows: &[(EntityRef, MotionAnimationState)],
    step: bool,
) {
    if rows.is_empty() {
        lock_client_motions().clear();
        return;
    }
    let needs_full = {
        let mut map = lock_client_motions();
        apply_client_animations(&mut map, rows, step)
    };
    if needs_full.is_empty() {
        return;
    }
    let entries = fetch_client_motion_entries(host, &needs_full, step);
    let mut map = lock_client_motions();
    for (id, entry) in entries {
        map.insert(id, entry);
    }
}

/// Cria/atualiza uma entrada a partir do anexo completo + animacao leve (usado
/// na leitura unica de ids novos/`configure` e nos testes).
fn sync_client_motion_entry(
    map: &mut HashMap<u32, ClientMotionEntry>,
    entity: EntityRef,
    synced: &MotionEntityData,
    animation: MotionAnimationState,
    step: bool,
) -> bool {
    let id = entity.id();
    if let Some(entry) = map.get_mut(&id)
        && entry.identity_matches(synced)
    {
        entry.entity = entity;
        entry.apply_synced_animation(animation, step);
        return true;
    }
    match ClientMotionEntry::from_synced(synced, entity, animation, step) {
        Some(entry) => {
            map.insert(id, entry);
            true
        }
        None => {
            map.remove(&id);
            false
        }
    }
}

/// Atualiza o mapa do cliente em lote a partir do anexo completo: entradas
/// com a mesma identidade sao atualizadas in-place (sem clonar partes);
/// identidades novas/`configure` recriam o snapshot; ids que sumiram sao
/// removidos.
#[cfg(test)]
fn refresh_client_motions_from<'a, I>(
    map: &mut HashMap<u32, ClientMotionEntry>,
    rows: I,
) where
    I: Iterator<Item = (EntityRef, &'a MotionEntityData, MotionAnimationState)>,
{
    let mut seen: HashSet<u32> = HashSet::new();
    for (entity, synced, animation) in rows {
        if sync_client_motion_entry(map, entity, synced, animation, true) {
            seen.insert(entity.id());
        }
    }
    map.retain(|id, _| seen.contains(id));
}

/// Avanca o relogio local de animacao de cada entidade de motion conhecida
/// no cliente (`MultiblockMotionEntity.tick()` do lado cliente). Le apenas o
/// anexo leve (`MOTION_ANIMATION`, escalares + identidade) e usa
/// `EntityRef::position_at` no render; o anexo principal (`Parts`) so e' lido
/// quando a identidade e' nova/`configure`, nunca por tick.
pub fn client_advance_animations(host: &dyn ClientHost) {
    let rows = client_animation_rows(host);
    sync_client_motions(host, &rows, true);
}

/// `extractRenderState` no cliente: usa o relogio local acumulado da entidade
/// (criando-o inicializado no valor sincronizado se o tick ainda nao o viu).
pub fn client_render_state(entity: EntityRef, synced: &MotionEntityData) -> Option<MotionRenderState> {
    let id = entity.id();
    let animation = animation_state_from_data(synced);
    let mut map = lock_client_motions();
    let matches = map
        .get(&id)
        .is_some_and(|entry| entry.identity_matches(synced));
    if !matches {
        let entry = ClientMotionEntry::from_synced(synced, entity, animation, false)?;
        map.insert(id, entry);
    }
    let entry = map.get(&id)?;
    let mut state = (*entry.state).clone();
    state.animation_ticks = entry.animation_ticks;
    state.animation_speed = entry.animation_speed;
    Some(state)
}

/// Snapshot + relogio local do cliente para a entidade no frame, como o
/// `extractRenderState` do Java: devolve `(estado, hash do snapshot, ticks do
/// frame ja com partial)`. Usa a entrada local mantida por
/// `client_advance_animations` (leitura leve por tick); sem entrada ainda
/// (primeiro frame antes do tick ou save antigo), le o anexo completo uma
/// unica vez e inicializa a entrada sem avancar o relogio.
fn client_motion_snapshot(
    host: &dyn ClientHost,
    entity_id: u32,
    partial_tick: f32,
) -> Option<(Arc<MotionRenderState>, u64, f64)> {
    {
        let map = lock_client_motions();
        if let Some(entry) = map.get(&entity_id)
            && entry.state.is_drawable()
        {
            return Some((
                Arc::clone(&entry.state),
                entry.snapshot_hash,
                entry.render_ticks(partial_tick),
            ));
        }
    }
    let entity = host.entity(entity_id)?;
    let data = host.motion_entity_data(entity).ok()??;
    let animation = animation_state_from_data(&data);
    let mut map = lock_client_motions();
    if !sync_client_motion_entry(&mut map, entity, &data, animation, false) {
        return None;
    }
    let entry = map.get(&entity_id)?;
    if !entry.state.is_drawable() {
        return None;
    }
    Some((
        Arc::clone(&entry.state),
        entry.snapshot_hash,
        entry.render_ticks(partial_tick),
    ))
}

/// Transformacao amostrada no frame: offset/rotacao (graus) e pivot ja
/// deslocado para o centro da estrutura (`pivot - (sx/2, 0, sz/2)`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SampledRenderTransform {
    pub offset: [f32; 3],
    pub rotation: [f32; 3],
    pub pivot: [f32; 3],
}

/// `sample(renderTicks)`: amostra a motion e converte para `f32`, com o pivot
/// no espaco local da estrutura (centro em X/Z).
pub fn sample_render_transform(
    state: &MotionRenderState,
    partial_tick: f32,
) -> SampledRenderTransform {
    sample_transform_at_ticks(state, render_ticks(state, partial_tick))
}

/// `sample(ticks)` com ticks ja calculados pelo relogio local do cliente
/// (evita mexer no `Arc<MotionRenderState>` compartilhado por tick).
pub fn sample_transform_at_ticks(state: &MotionRenderState, ticks: f64) -> SampledRenderTransform {
    let transform = state.motion.sample(ticks, state.sx, state.sy, state.sz);
    SampledRenderTransform {
        offset: [
            transform.offset[0] as f32,
            transform.offset[1] as f32,
            transform.offset[2] as f32,
        ],
        rotation: [
            transform.rotation[0] as f32,
            transform.rotation[1] as f32,
            transform.rotation[2] as f32,
        ],
        pivot: [
            (transform.pivot[0] - f64::from(state.sx) / 2.0) as f32,
            transform.pivot[1] as f32,
            (transform.pivot[2] - f64::from(state.sz) / 2.0) as f32,
        ],
    }
}

/// Posicao local da parte relativa ao centro da estrutura:
/// `(dx - sx/2, dy, dz - sz/2)` (mesma translacao do `bake` do Java).
pub fn part_local_position(part: &MotionRenderPart, sx: i32, sz: i32) -> [f32; 3] {
    [
        part.dx as f32 - sx as f32 / 2.0,
        part.dy as f32,
        part.dz as f32 - sz as f32 / 2.0,
    ]
}

// ---------------------------------------------------------------------------
// Codec NBT do valor de render state
// ---------------------------------------------------------------------------

/// Codifica o estado de render no `Tag` gravado em `EntityRenderStateValues`.
/// `None`/sem partes vira um composto vazio (marcador "nada a desenhar").
/// O motion usa o mesmo codec NBT de `MultiblockMotion`.
pub fn encode_render_state(state: Option<&MotionRenderState>) -> Tag {
    match state {
        Some(state) if state.is_drawable() => Tag::Compound(encode_render_state_compound(state)),
        _ => Tag::Compound(Compound::new()),
    }
}

fn encode_render_state_compound(state: &MotionRenderState) -> Compound {
    let mut output = Compound::new();
    output.insert(KEY_SX.into(), Tag::Int(state.sx));
    output.insert(KEY_SY.into(), Tag::Int(state.sy));
    output.insert(KEY_SZ.into(), Tag::Int(state.sz));
    let parts = state
        .parts
        .iter()
        .map(|part| {
            let mut entry = Compound::new();
            entry.insert(KEY_PART_X.into(), Tag::Int(part.dx));
            entry.insert(KEY_PART_Y.into(), Tag::Int(part.dy));
            entry.insert(KEY_PART_Z.into(), Tag::Int(part.dz));
            entry.insert(KEY_PART_STATE.into(), Tag::String(part.state.as_str().into()));
            Tag::Compound(entry)
        })
        .collect();
    output.insert(KEY_PARTS.into(), Tag::List(parts));
    output.insert(
        KEY_MOTION.into(),
        Tag::Compound(encode_motion_nbt(&state.motion)),
    );
    output.insert(
        KEY_ANIMATION_TICKS.into(),
        Tag::Double(state.animation_ticks.to_bits()),
    );
    output.insert(
        KEY_ANIMATION_SPEED.into(),
        Tag::Float(state.animation_speed.to_bits()),
    );
    output
}

/// Decodifica o valor gravado pelo modificador. Tolerante: composto vazio ou
/// valor nao-composto vira `Ok(None)`; motion ausente/invalido vira `NONE`
/// (com warn no invalido); entradas de parte malformadas sao ignoradas;
/// dims/ticks/velocidade ausentes usam 0/0/1.0.
pub fn decode_render_state(tag: &Tag) -> Result<Option<MotionRenderState>, String> {
    let Tag::Compound(input) = tag else {
        return Ok(None);
    };
    if input.is_empty() {
        return Ok(None);
    }
    let sx = read_i32(input, KEY_SX).unwrap_or(0);
    let sy = read_i32(input, KEY_SY).unwrap_or(0);
    let sz = read_i32(input, KEY_SZ).unwrap_or(0);
    let mut parts = Vec::new();
    if let Some(Tag::List(entries)) = compound_get(input, KEY_PARTS) {
        for entry in entries {
            let Tag::Compound(part) = entry else {
                continue;
            };
            let Some(Tag::String(state)) = compound_get(part, KEY_PART_STATE) else {
                continue;
            };
            parts.push(MotionRenderPart {
                dx: read_i32(part, KEY_PART_X).unwrap_or(0),
                dy: read_i32(part, KEY_PART_Y).unwrap_or(0),
                dz: read_i32(part, KEY_PART_Z).unwrap_or(0),
                state: state.to_string_lossy(),
            });
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    let motion = match compound_get(input, KEY_MOTION) {
        Some(Tag::Compound(compound)) => decode_motion_nbt(compound).unwrap_or_else(|error| {
            log::warn!("Failed to decode render state 'MultiblockMotion': {error}");
            none()
        }),
        Some(_) => {
            log::warn!("Invalid 'MultiblockMotion' tag in render state; using NONE");
            none()
        }
        None => none(),
    };
    let animation_ticks = match compound_get(input, KEY_ANIMATION_TICKS) {
        Some(Tag::Double(bits)) => f64::from_bits(*bits),
        Some(Tag::Float(bits)) => f64::from(f32::from_bits(*bits)),
        _ => 0.0,
    };
    let animation_speed = match compound_get(input, KEY_ANIMATION_SPEED) {
        Some(Tag::Float(bits)) => f32::from_bits(*bits),
        Some(Tag::Double(bits)) => f64::from_bits(*bits) as f32,
        _ => 1.0,
    };
    Ok(Some(MotionRenderState {
        sx,
        sy,
        sz,
        motion,
        animation_ticks,
        animation_speed,
        parts,
    }))
}

fn read_i32(input: &Compound, key: &str) -> Option<i32> {
    match compound_get(input, key)? {
        Tag::Int(value) => Some(*value),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Resolucao de blocos e cache limitado
// ---------------------------------------------------------------------------

/// Bloco resolvido no host do cliente para uma string canonica de estado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedBlock {
    pub block: BlockKey,
    /// Propriedades em ordem de nome (como `visit_properties` visita).
    pub properties: Vec<(String, String)>,
}

/// Filtro/extraccao puros da parte: `None` para ar (ou flag indisponivel) e
/// para estado cujas propriedades nao podem ser lidas; senao devolve o
/// `BlockKey` e as propriedades do estado.
pub fn build_cached_block(
    state: BlockState,
    air: Option<bool>,
    metadata: &dyn BlockMetadata,
) -> Option<CachedBlock> {
    if air != Some(false) {
        return None;
    }
    let mut properties = Vec::new();
    if state
        .visit_properties(metadata, |name, value| {
            properties.push((name.to_string(), value.to_string()));
        })
        .is_err()
    {
        return None;
    }
    Some(CachedBlock {
        block: state.block(),
        properties,
    })
}

static BLOCK_CACHE: LazyLock<Mutex<HashMap<String, Option<CachedBlock>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn lock_cache() -> MutexGuard<'static, HashMap<String, Option<CachedBlock>>> {
    BLOCK_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Le o bloco cacheado para o estado canonico (inclui cache negativo: uma
/// entrada `None` significa "nao desenhavel/desconhecido").
pub fn lookup_cached_block(state: &str) -> Option<CachedBlock> {
    lock_cache().get(state).cloned().flatten()
}

fn cached_entry(state: &str) -> Option<Option<CachedBlock>> {
    lock_cache().get(state).cloned()
}

/// Insere no cache (limitado: ao encher, limpa antes de inserir) e devolve o
/// valor inserido.
pub fn cache_block(state: &str, block: Option<CachedBlock>) -> Option<CachedBlock> {
    let mut cache = lock_cache();
    if !cache.contains_key(state) && cache.len() >= MAX_CACHED_BLOCKS {
        cache.clear();
    }
    cache.insert(state.to_string(), block.clone());
    block
}

/// Resolve e guarda no cache apenas quando ausente; cache negativo evita
/// consultar o host de novo para o mesmo estado desconhecido.
pub fn ensure_cached_block<H: MotionRenderHost + ?Sized>(
    host: &H,
    state: &str,
) -> Option<CachedBlock> {
    if let Some(entry) = cached_entry(state) {
        return entry;
    }
    let resolved = host.resolve_block(state);
    cache_block(state, resolved)
}

/// Limpa os caches (logout, reload de recursos e testes): blocos/cores,
/// malhas locais (epoch invalida qualquer malha antiga) e relogios do cliente.
pub fn clear_caches() {
    #[cfg(test)]
    CLEAR_CACHE_COUNT.fetch_add(1, Ordering::Relaxed);
    MESH_EPOCH.fetch_add(1, Ordering::Relaxed);
    lock_cache().clear();
    lock_meshes().entries.clear();
    lock_baked_meshes().entries.clear();
    lock_fallback_colors().clear();
    lock_client_motions().clear();
}

#[cfg(test)]
static CLEAR_CACHE_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Contagem de limpezas dos caches de motion (testes de logout).
#[cfg(test)]
pub(crate) fn clear_cache_count() -> u64 {
    CLEAR_CACHE_COUNT.load(Ordering::Relaxed)
}

#[cfg(test)]
fn cache_len() -> usize {
    lock_cache().len()
}

#[cfg(test)]
fn cache_contains(state: &str) -> bool {
    lock_cache().contains_key(state)
}

// ---------------------------------------------------------------------------
// Host do modificador (leitura do anexo + resolucao de blocos)
// ---------------------------------------------------------------------------

/// Leituras do host usadas pelo modificador; implementada para qualquer
/// `ClientHost` e injetavel nos testes sem backend de cliente.
pub trait MotionRenderHost {
    /// Le o anexo sincronizado da entidade (`MOTION_ENTITY_DATA`).
    fn motion_entity_data(&self, entity: EntityRef) -> Result<Option<MotionEntityData>, String>;
    /// Resolve uma string canonica de estado para `BlockKey` + propriedades
    /// (filtra ar e desconhecidos). `None` e' cacheado como negativo.
    fn resolve_block(&self, state: &str) -> Option<CachedBlock>;
    /// Cor base `0xAARRGGBB` de fallback para o estado (MapColor do bloco com
    /// o alfa de fallback); default para hosts sem tabela de blocos.
    fn fallback_color(&self, _state: &str) -> u32 {
        FALLBACK_DEFAULT_COLOR
    }
    /// `extractRenderState` no cliente: o `ClientHost` real aplica o relogio
    /// local acumulado (paridade com `MultiblockMotionEntity`); hosts sem
    /// estado de cliente (testes) usam o `animation_ticks` sincronizado cru.
    fn render_state(&self, _entity: EntityRef, data: &MotionEntityData) -> Option<MotionRenderState> {
        render_state_from_data(data)
    }
    /// Faces/lados de um estado resolvidos pelo cliente (`ClientHost::block_sprites`)
    /// para assar a malha texturizada (9.62). `None` em hosts sem sprites
    /// (testes): as partes caem no fallback `draw.block`.
    fn block_sprites_for(&self, _state: &str) -> Option<BlockSprites> {
        None
    }
    /// Cor `0xRRGGBB` aplicada a uma face com `tint_index` em `pos` (tints de
    /// bioma/constantes via `ClientHost::block_tint_color`). `None` quando o
    /// host nao resolve; o bake usa `TintSource::Fixed` ou branco.
    fn block_tint_for(&self, _state: &str, _tint_index: i32, _pos: [i32; 3]) -> Option<u32> {
        None
    }
}

impl<T: ClientHost + ?Sized> MotionRenderHost for T {
    fn motion_entity_data(&self, entity: EntityRef) -> Result<Option<MotionEntityData>, String> {
        let batch = self.attachment_query(content::MOD_ID, motion_entity::ATTACHMENT_NAME);
        let query = batch
            .query(&motion_entity::MOTION_ENTITY_DATA)
            .map_err(|error| format!("attachment query failed: {error:?}"))?;
        let Some(mut data) = query
            .get(AttachmentHolder::Entity(entity))
            .map_err(|error| format!("attachment read failed: {error:?}"))?
        else {
            return Ok(None);
        };
        // 9.61: a animacao que muda por tick vive no anexo leve sincronizado;
        // sobrepoe ao snapshot completo para o caminho modificador/renderer.
        let animation_batch = self.attachment_query(content::MOD_ID, ANIMATION_ATTACHMENT_NAME);
        if let Ok(animation_query) = animation_batch.query(&MOTION_ANIMATION)
            && let Ok(Some(animation)) = animation_query.get(AttachmentHolder::Entity(entity))
        {
            data.animation_ticks = animation.animation_ticks;
            data.synced_animation_ticks = animation.synced_ticks();
            data.animation_speed = animation.animation_speed;
        }
        Ok(Some(data))
    }

    fn resolve_block(&self, state_name: &str) -> Option<CachedBlock> {
        let state = self.block_state_id(state_name)?;
        let metadata = self.block_states();
        let air = metadata.is_air(state);
        build_cached_block(state, air, &metadata)
    }

    fn fallback_color(&self, state_name: &str) -> u32 {
        let Some(state) = self.block_state_id(state_name) else {
            return FALLBACK_DEFAULT_COLOR;
        };
        let metadata = self.block_states();
        let Some(packed) = metadata.map_color(state) else {
            return FALLBACK_DEFAULT_COLOR;
        };
        let Some(rgba) = metadata.map_color_rgba(packed) else {
            return FALLBACK_DEFAULT_COLOR;
        };
        fallback_color_from_rgba(rgba, FALLBACK_ALPHA)
    }

    fn render_state(&self, entity: EntityRef, data: &MotionEntityData) -> Option<MotionRenderState> {
        client_render_state(entity, data)
    }

    fn block_sprites_for(&self, state_name: &str) -> Option<BlockSprites> {
        let state = self.block_state_id(state_name)?;
        self.block_sprites(&[state]).into_iter().next().flatten()
    }

    fn block_tint_for(&self, state_name: &str, tint_index: i32, pos: [i32; 3]) -> Option<u32> {
        let state = self.block_state_id(state_name)?;
        self.block_tint_color(state, tint_index, pos)
    }
}

/// Monta o `Tag` do valor de render para a entidade: marcador vazio quando
/// nao ha anexo/snapshot; senao snapshot compacto + resolucao das partes no
/// cache. Nunca falha; erros de leitura do host sao logados.
pub fn build_render_state_tag<H: MotionRenderHost + ?Sized>(host: &H, entity: EntityRef) -> Tag {
    let data = match host.motion_entity_data(entity) {
        Ok(Some(data)) => data,
        Ok(None) => return encode_render_state(None),
        Err(error) => {
            log::warn!(
                "Failed to read multiblock motion entity attachment for entity {}: {error}",
                entity.id()
            );
            return encode_render_state(None);
        }
    };
    let Some(state) = host.render_state(entity, &data) else {
        return encode_render_state(None);
    };
    for part in &state.parts {
        let _ = ensure_cached_block(host, &part.state);
    }
    encode_render_state(Some(&state))
}

/// Corpo testavel do modificador: grava o valor em `values` e devolve
/// sempre `Ok(())` (como o contrato do modificador).
pub fn apply_modifier<H: MotionRenderHost + ?Sized>(
    host: &H,
    entity: EntityRef,
    values: &mut EntityRenderStateValues,
) -> Result<(), String> {
    let tag = build_render_state_tag(host, entity);
    values.set(RENDER_STATE_KEY, tag);
    Ok(())
}

/// `MotionEntityRenderer` do lado modificador: le o anexo e entrega o
/// snapshot + blocos resolvidos ao renderer via `EntityRenderStateValues`.
pub struct MotionStateModifier;

impl EntityRenderStateModifier for MotionStateModifier {
    fn modify(
        &self,
        host: &dyn ClientHost,
        entity: EntityRef,
        values: &mut EntityRenderStateValues,
    ) -> Result<(), String> {
        apply_modifier(host, entity, values)
    }
}

// ---------------------------------------------------------------------------
// Renderer (submit)
// ---------------------------------------------------------------------------

/// Desenha o snapshot com a transformacao do frame. `lookup` resolve cada
/// parte pelo estado canonico (o cache do modulo no renderer real; um mapa
/// nos testes). Devolve quantos blocos `draw.block` aceitou.
pub fn draw_motion_with(
    state: &MotionRenderState,
    partial_tick: f32,
    lookup: &mut dyn FnMut(&str) -> Option<CachedBlock>,
    draw: &mut dyn BlockEntityDrawContext,
) -> usize {
    if !state.is_drawable() {
        return 0;
    }
    let transform = sample_render_transform(state, partial_tick);
    draw.push();
    draw.set_light(FULL_BRIGHT_LIGHT);
    draw.translate(transform.offset);
    draw.translate(transform.pivot);
    draw.rotate_about([1.0, 0.0, 0.0], transform.rotation[0], [0.0, 0.0, 0.0]);
    draw.rotate_about([0.0, 1.0, 0.0], transform.rotation[1], [0.0, 0.0, 0.0]);
    draw.rotate_about([0.0, 0.0, 1.0], transform.rotation[2], [0.0, 0.0, 0.0]);
    draw.translate([
        -transform.pivot[0],
        -transform.pivot[1],
        -transform.pivot[2],
    ]);
    let mut drawn = 0usize;
    for part in &state.parts {
        let Some(cached) = lookup(&part.state) else {
            continue;
        };
        let properties: Vec<(&str, &str)> = cached
            .properties
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        draw.push();
        draw.translate(part_local_position(part, state.sx, state.sz));
        if draw.block(cached.block, &properties) {
            drawn += 1;
        }
        draw.pop();
    }
    draw.pop();
    drawn
}

/// Le `RENDER_STATE_KEY` de `values` e desenha usando o cache global de
/// blocos. Sem valor/marcador vazio nao desenha nada.
pub fn draw_render_state_values(
    values: &EntityRenderStateValues,
    partial_tick: f32,
    draw: &mut dyn BlockEntityDrawContext,
) -> Result<usize, String> {
    let Some(tag) = values.get(RENDER_STATE_KEY) else {
        return Ok(0);
    };
    let Some(state) = decode_render_state(tag)? else {
        return Ok(0);
    };
    let mut lookup = |state_name: &str| lookup_cached_block(state_name);
    Ok(draw_motion_with(&state, partial_tick, &mut lookup, draw))
}

/// Fallback (9.57/9.62) do render da entidade de motion via
/// `render_non_living_pre`: o hook e' despachado pelo motor para entidades
/// gerais nesta build (nao depende do `registerEntityRenderer`). Desenha a
/// malha assada texturizada (faces internas cortadas entre as partes do
/// snapshot, como o `bake` do Java) usando o relogio local do cliente; o
/// fallback de quads do `render_level_stage` fica desligado (`PRE_PATH_USED`)
/// para nao duplicar.
pub fn render_non_living_pre(
    host: &dyn ClientHost,
    event: &mut mod_api::RenderNonLivingPreEvent<'_>,
) -> mod_api::Flow {
    use std::sync::atomic::{AtomicBool, Ordering};
    static LOGGED_MISSING_ENTITY: AtomicBool = AtomicBool::new(false);
    if event.kind != MOTION_ENTITY_ID {
        return mod_api::Flow::Continue;
    }
    // A engine despachou o hook para a entity geral: o caminho principal
    // (renderer/blocos do jogo) esta' ativo, entao o fallback de quads do
    // `render_level_stage` para de desenhar para nao duplicar.
    PRE_PATH_USED.store(true, Ordering::Relaxed);
    if event.entity.values.get(RENDER_STATE_KEY).is_some() {
        return mod_api::Flow::Continue;
    }
    let entity_id = event.entity.id;
    let partial = event.entity.partial;
    let Some((state, snapshot_hash, ticks)) = client_motion_snapshot(host, entity_id, partial) else {
        // Entidade sem anexo/cache de cliente (save antigo ou primeira
        // renderizacao antes do tick): le o anexo completo uma vez e desenha
        // pelo caminho blocos-por-parte.
        let Some(entity) = host.entity(entity_id) else {
            if !LOGGED_MISSING_ENTITY.swap(true, Ordering::Relaxed) {
                log::warn!(
                    "Motion entity {entity_id} not found in client level for render fallback"
                );
            }
            return mod_api::Flow::Continue;
        };
        let tag = build_render_state_tag(host, entity);
        match decode_render_state(&tag) {
            Ok(Some(state)) => {
                let mut lookup = |state_name: &str| lookup_cached_block(state_name);
                let _ = draw_motion_with(&state, partial, &mut lookup, event.draw);
            }
            Ok(None) => {}
            Err(error) => {
                log::warn!(
                    "Failed to decode multiblock motion render state for entity {entity_id}: {error}"
                );
            }
        }
        return mod_api::Flow::Continue;
    };
    let transform = sample_transform_at_ticks(&state, ticks);
    let tint_pos = event
        .draw
        .entity_transform()
        .map(|pose| {
            let at = pose.position_at(partial);
            [
                at[0].floor() as i32,
                at[1].floor() as i32,
                at[2].floor() as i32,
            ]
        })
        .unwrap_or([0, 0, 0]);
    let mesh = cached_baked_mesh(host, entity_id, &state, snapshot_hash, tint_pos);
    let drawn = draw_baked_motion_with(&mesh, &transform, event.draw);
    static LOGGED_DRAWN: AtomicBool = AtomicBool::new(false);
    if !LOGGED_DRAWN.swap(true, Ordering::Relaxed) {
        log::debug!(
            "Motion entity {entity_id} rendered by baked motion mesh ({drawn} items drawn)"
        );
    }
    mod_api::Flow::Continue
}

/// `MotionEntityRenderer` no lado do renderer: o jogo nao entrega `Host` ao
/// `submit`; o estado vem de `EntityRenderState.values`.
pub struct MotionEntityRenderer;

impl EntityRenderer for MotionEntityRenderer {
    fn submit(
        &self,
        entity: &EntityRenderState,
        draw: &mut dyn BlockEntityDrawContext,
    ) -> Result<(), String> {
        let _ = draw_render_state_values(&entity.values, entity.partial, draw)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Fallback de desenho no mundo (`render_level_stage`)
// ---------------------------------------------------------------------------

/// Cor ARGB de fallback para estados sem MapColor definida (ex.: vidro).
pub const FALLBACK_DEFAULT_COLOR: u32 = 0xE0C8D8E8;
/// Alfa aplicado as cores de fallback (levemente translucido, como o preview).
pub const FALLBACK_ALPHA: u8 = 0xE0;

/// Sombra por face no estilo vanilla: down, up, north, south, west, east.
const FALLBACK_FACE_SHADES: [f32; 6] = [0.5, 1.0, 0.8, 0.8, 0.6, 0.6];

/// Cantos das 6 faces do cubo unitario (down, up, north, south, west, east).
const FALLBACK_FACE_CORNERS: [[[f64; 3]; 4]; 6] = [
    [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 0.0, 1.0], [0.0, 0.0, 1.0]],
    [[0.0, 1.0, 0.0], [0.0, 1.0, 1.0], [1.0, 1.0, 1.0], [1.0, 1.0, 0.0]],
    [[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 0.0], [1.0, 0.0, 0.0]],
    [[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [1.0, 1.0, 1.0], [0.0, 1.0, 1.0]],
    [[0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 1.0], [0.0, 1.0, 0.0]],
    [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [1.0, 1.0, 1.0], [1.0, 0.0, 1.0]],
];

static FALLBACK_COLORS: LazyLock<Mutex<HashMap<String, u32>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn lock_fallback_colors() -> MutexGuard<'static, HashMap<String, u32>> {
    FALLBACK_COLORS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Converte o RGBA da MapColor na cor `0xAARRGGBB` do fallback (MapColor NONE
/// vira [`FALLBACK_DEFAULT_COLOR`]).
pub fn fallback_color_from_rgba(rgba: [u8; 4], alpha: u8) -> u32 {
    if rgba == [0, 0, 0, 0] {
        return FALLBACK_DEFAULT_COLOR;
    }
    (u32::from(alpha) << 24)
        | (u32::from(rgba[0]) << 16)
        | (u32::from(rgba[1]) << 8)
        | u32::from(rgba[2])
}

/// Multiplica os canais RGB pela sombra da face, preservando o alfa.
pub fn shade_fallback_color(color: u32, shade: f32) -> u32 {
    let alpha = (color >> 24) & 0xFF;
    let channel = |shift: u32| -> u32 {
        let value = ((color >> shift) & 0xFF) as f32 * shade;
        value.clamp(0.0, 255.0) as u32
    };
    (alpha << 24) | (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

/// Cor base cacheada por string canonica de estado.
pub fn fallback_color_cached<H: MotionRenderHost + ?Sized>(host: &H, state_name: &str) -> u32 {
    if let Some(color) = lock_fallback_colors().get(state_name) {
        return *color;
    }
    let color = host.fallback_color(state_name);
    let mut cache = lock_fallback_colors();
    if cache.len() >= MAX_CACHED_BLOCKS {
        cache.clear();
    }
    cache.insert(state_name.to_string(), color);
    color
}

/// Direcoes dos vizinhos na mesma ordem de `FALLBACK_FACE_CORNERS` (down, up,
/// north, south, west, east).
const FALLBACK_FACE_NEIGHBORS: [[i32; 3]; 6] = [
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
    [-1, 0, 0],
    [1, 0, 0],
];

/// Nome base do bloco sem propriedades nem namespace (`minecraft:oak_slab[..]`
/// -> `oak_slab`).
fn block_state_base(state: &str) -> &str {
    let raw = state.split('[').next().unwrap_or(state);
    match raw.split_once(':') {
        Some((_, name)) => name,
        None => raw,
    }
}

/// Heuristica conservadora de cubo opaco cheio para o culling de faces
/// internas do fallback (a API Horizon nao expoe opacidade/`RenderShape` de
/// `BlockState` nem o `ModelBlockRenderer` do Java). Blocos vanilla
/// conhecidamente nao-cubos/translucidos retornam `false`; qualquer outro
/// estado (incluindo blocos de outros mods, que o fallback tambem desenha como
/// cubos cheios) e' tratado como opaco.
pub fn is_full_opaque_state(state: &str) -> bool {
    let raw = state.split('[').next().unwrap_or(state);
    let base = match raw.strip_prefix("minecraft:") {
        Some(name) => name,
        None => {
            if raw.contains(':') {
                return true;
            }
            raw
        }
    };
    if matches!(
        base,
        "air"
            | "cave_air"
            | "void_air"
            | "structure_void"
            | "glass"
            | "redstone_wire"
            | "repeater"
            | "comparator"
            | "moving_piston"
            | "fire"
            | "soul_fire"
            | "water"
            | "lava"
            | "bubble_column"
            | "ice"
            | "packed_ice"
            | "blue_ice"
            | "frosted_ice"
            | "snow"
            | "powder_snow"
            | "cobweb"
            | "vine"
            | "glow_lichen"
            | "sculk_vein"
            | "ladder"
            | "chain"
            | "lantern"
            | "soul_lantern"
            | "torch"
            | "wall_torch"
            | "soul_torch"
            | "soul_wall_torch"
            | "redstone_torch"
            | "redstone_wall_torch"
            | "candle"
            | "cake"
            | "lily_pad"
            | "seagrass"
            | "short_grass"
            | "tall_grass"
            | "fern"
            | "large_fern"
            | "dead_bush"
            | "sugar_cane"
            | "cactus"
            | "bamboo"
            | "sweet_berry_bush"
            | "scaffolding"
            | "end_rod"
            | "lightning_rod"
            | "pointed_dripstone"
            | "pink_petals"
            | "dandelion"
            | "poppy"
            | "blue_orchid"
            | "allium"
            | "azure_bluet"
            | "oxeye_daisy"
            | "cornflower"
            | "lily_of_the_valley"
            | "wither_rose"
            | "torchflower"
            | "pitcher_plant"
            | "sunflower"
            | "lilac"
            | "rose_bush"
            | "peony"
            | "big_dripleaf"
            | "small_dripleaf"
            | "hanging_roots"
            | "spore_blossom"
            | "azalea"
            | "flowering_azalea"
            | "mangrove_propagule"
            | "frogspawn"
            | "turtle_egg"
            | "sniffer_egg"
            | "sea_pickle"
            | "cocoa"
            | "tripwire"
            | "tripwire_hook"
            | "slime_block"
            | "honey_block"
            | "farmland"
            | "dirt_path"
            | "soul_sand"
            | "light"
    ) {
        return false;
    }
    if base.ends_with("_glass")
        || base.ends_with("_glass_pane")
        || base.ends_with("_leaves")
        || base.ends_with("_slab")
        || base.ends_with("_stairs")
        || base.ends_with("_wall")
        || base.ends_with("_fence")
        || base.ends_with("_fence_gate")
        || base.ends_with("_door")
        || base.ends_with("_trapdoor")
        || base.ends_with("_pane")
        || base.ends_with("_bars")
        || base.ends_with("_carpet")
        || base.ends_with("_button")
        || base.ends_with("_pressure_plate")
        || base.ends_with("_sign")
        || base.ends_with("_banner")
        || base.ends_with("_bed")
        || base.ends_with("_candle")
        || base.ends_with("_sapling")
        || base.ends_with("_tulip")
        || base.ends_with("_rail")
        || base.ends_with("_mushroom")
        || base.ends_with("_flower")
        || base.ends_with("_grate")
        || base.ends_with("_torch")
        || base.ends_with("_lantern")
    {
        return false;
    }
    true
}

/// `Axis.XP.rotationDegrees` (direita, ordem do `PoseStack`: Rz, depois Ry,
/// depois Rx), em graus.
fn rotate_euler_xyz(v: [f64; 3], rotation: [f32; 3]) -> [f64; 3] {
    let [rx, ry, rz] = rotation.map(f64::from);
    let (x, y, z) = (v[0], v[1], v[2]);
    // Rz
    let (sin, cos) = rz.to_radians().sin_cos();
    let (x, y) = (x * cos - y * sin, x * sin + y * cos);
    // Ry
    let (sin, cos) = ry.to_radians().sin_cos();
    let (x, z) = (x * cos + z * sin, -x * sin + z * cos);
    // Rx
    let (sin, cos) = rx.to_radians().sin_cos();
    let (y, z) = (y * cos - z * sin, y * sin + z * cos);
    [x, y, z]
}

/// Matriz 3x3 equivalente a `rotate_euler_xyz` (Rz, depois Ry, depois Rx),
/// calculada uma vez por entidade/frame em vez de `sin_cos` por canto.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RotationMatrix {
    rows: [[f64; 3]; 3],
}

impl RotationMatrix {
    fn from_euler(rotation: [f32; 3]) -> Self {
        let [rx, ry, rz] = rotation.map(f64::from);
        let (sin_z, cos_z) = rz.to_radians().sin_cos();
        let (sin_y, cos_y) = ry.to_radians().sin_cos();
        let (sin_x, cos_x) = rx.to_radians().sin_cos();
        Self {
            rows: [
                [cos_y * cos_z, -cos_y * sin_z, sin_y],
                [
                    cos_x * sin_z + sin_x * sin_y * cos_z,
                    cos_x * cos_z - sin_x * sin_y * sin_z,
                    -sin_x * cos_y,
                ],
                [
                    sin_x * sin_z - cos_x * sin_y * cos_z,
                    sin_x * cos_z + cos_x * sin_y * sin_z,
                    cos_x * cos_y,
                ],
            ],
        }
    }

    fn apply(&self, v: [f64; 3]) -> [f64; 3] {
        [
            self.rows[0][0] * v[0] + self.rows[0][1] * v[1] + self.rows[0][2] * v[2],
            self.rows[1][0] * v[0] + self.rows[1][1] * v[1] + self.rows[1][2] * v[2],
            self.rows[2][0] * v[0] + self.rows[2][1] * v[1] + self.rows[2][2] * v[2],
        ]
    }
}

/// Ponto do bloco local (0..1 por eixo) para o mundo:
/// `entity_pos + offset + pivot + R * (point + part_local - pivot)`.
pub fn fallback_local_to_world(
    entity_pos: [f64; 3],
    part_local: [f32; 3],
    point: [f64; 3],
    transform: &SampledRenderTransform,
) -> [f64; 3] {
    let pivot = [
        f64::from(transform.pivot[0]),
        f64::from(transform.pivot[1]),
        f64::from(transform.pivot[2]),
    ];
    let relative = [
        point[0] + f64::from(part_local[0]) - pivot[0],
        point[1] + f64::from(part_local[1]) - pivot[1],
        point[2] + f64::from(part_local[2]) - pivot[2],
    ];
    let rotated = rotate_euler_xyz(relative, transform.rotation);
    [
        entity_pos[0] + f64::from(transform.offset[0]) + pivot[0] + rotated[0],
        entity_pos[1] + f64::from(transform.offset[1]) + pivot[1] + rotated[1],
        entity_pos[2] + f64::from(transform.offset[2]) + pivot[2] + rotated[2],
    ]
}

// ---------------------------------------------------------------------------
// Malha local cacheada com culling de faces internas (9.61, estilo Java)
// ---------------------------------------------------------------------------

/// Quad no espaco local da estrutura (coordenadas relativas ao centro em X/Z
/// ja somadas ao canto do bloco), com a cor ja sombreada por face.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LocalQuad {
    corners: [[f64; 3]; 4],
    /// Media dos 4 cantos no espaco local (para o back-face culling).
    center: [f64; 3],
    /// Normal unitaria para fora da face no espaco local.
    normal: [f64; 3],
    color: u32,
}

/// Normais para fora das 6 faces (mesma ordem de `FALLBACK_FACE_CORNERS`),
/// usadas no back-face culling por camera do fallback.
const FALLBACK_FACE_NORMALS: [[f64; 3]; 6] = [
    [0.0, -1.0, 0.0],
    [0.0, 1.0, 0.0],
    [0.0, 0.0, -1.0],
    [0.0, 0.0, 1.0],
    [-1.0, 0.0, 0.0],
    [1.0, 0.0, 0.0],
];

/// Gera a malha local das partes desenhaveis com culling de faces internas:
/// uma face e' omitida quando a celula vizinha e' ocupada por outra parte
/// desenhavel opaca (`is_full_opaque_state`) ou do mesmo bloco (como o
/// `skipRendering` do Java para vidro/folhas/agua). `color_of` devolve `None`
/// para pular a parte (ar/estado desconhecido), como o `draw_motion_with`.
/// Faces expostas no mesmo plano com a mesma cor sao fundidas em retangulos
/// gulosos (o fallback pinta cor solida, entao o resultado visual e' o mesmo
/// e o reactor cai de milhares de quads para dezenas).
fn build_local_mesh(
    state: &MotionRenderState,
    color_of: &mut dyn FnMut(&str) -> Option<u32>,
) -> Vec<LocalQuad> {
    if !state.is_drawable() {
        return Vec::new();
    }
    let mut drawable: Vec<(&MotionRenderPart, u32)> = Vec::with_capacity(state.parts.len());
    let mut occupancy: HashMap<(i32, i32, i32), usize> = HashMap::with_capacity(state.parts.len());
    for part in &state.parts {
        let Some(color) = color_of(&part.state) else {
            continue;
        };
        let index = drawable.len();
        drawable.push((part, color));
        occupancy.insert((part.dx, part.dy, part.dz), index);
    }
    // Faces expostas por direcao: celula -> cor sombreada da face.
    let mut exposed: [HashMap<(i32, i32, i32), u32>; 6] = Default::default();
    for (part, color) in &drawable {
        for face in 0..6 {
            let [ox, oy, oz] = FALLBACK_FACE_NEIGHBORS[face];
            let hidden = occupancy
                .get(&(part.dx + ox, part.dy + oy, part.dz + oz))
                .is_some_and(|&neighbor_index| {
                    let neighbor = drawable[neighbor_index].0;
                    is_full_opaque_state(&neighbor.state)
                        || block_state_base(&neighbor.state) == block_state_base(&part.state)
                });
            if !hidden {
                exposed[face].insert(
                    (part.dx, part.dy, part.dz),
                    shade_fallback_color(*color, FALLBACK_FACE_SHADES[face]),
                );
            }
        }
    }
    let base = [-f64::from(state.sx) * 0.5, 0.0, -f64::from(state.sz) * 0.5];
    let mut quads = Vec::with_capacity(drawable.len().saturating_mul(2).max(6));
    for (part, _) in &drawable {
        let cell = (part.dx, part.dy, part.dz);
        for face in 0..6 {
            let Some(&face_color) = exposed[face].get(&cell) else {
                continue;
            };
            let (u_axis, v_axis) = match face {
                0 | 1 => (0usize, 2usize),
                2 | 3 => (0, 1),
                _ => (1, 2),
            };
            let min = [part.dx, part.dy, part.dz];
            let mut max = min;
            // Largura ao longo de u.
            loop {
                let mut next = min;
                next[u_axis] = max[u_axis] + 1;
                if exposed[face].get(&(next[0], next[1], next[2])) == Some(&face_color) {
                    max[u_axis] += 1;
                } else {
                    break;
                }
            }
            // Altura ao longo de v, exigindo a linha inteira.
            loop {
                let v = max[v_axis] + 1;
                let mut row_ok = true;
                for u in min[u_axis]..=max[u_axis] {
                    let mut probe = min;
                    probe[u_axis] = u;
                    probe[v_axis] = v;
                    if exposed[face].get(&(probe[0], probe[1], probe[2])) != Some(&face_color) {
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
                    exposed[face].remove(&(probe[0], probe[1], probe[2]));
                }
            }
            let mut corners = [[0.0; 3]; 4];
            let mut center = [0.0; 3];
            for (corner_index, corner) in FALLBACK_FACE_CORNERS[face].iter().enumerate() {
                for axis in 0..3 {
                    let coord = if corner[axis] > 0.5 {
                        max[axis] + 1
                    } else {
                        min[axis]
                    };
                    corners[corner_index][axis] = base[axis] + f64::from(coord);
                }
                center[0] += corners[corner_index][0] * 0.25;
                center[1] += corners[corner_index][1] * 0.25;
                center[2] += corners[corner_index][2] * 0.25;
            }
            quads.push(LocalQuad {
                corners,
                center,
                normal: FALLBACK_FACE_NORMALS[face],
                color: face_color,
            });
        }
    }
    quads
}

/// Limite do cache de malhas locais por entidade (como o
/// `MAX_CACHED_ENTITIES = 16` do `MotionEntityRenderer` Java).
pub const MAX_CACHED_MESHES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LocalMeshKey {
    epoch: u64,
    sx: i32,
    sy: i32,
    sz: i32,
    part_count: usize,
    parts_hash: u64,
    /// Posicao do tint de bioma (`[0,0,0]` para a malha colorida de fallback,
    /// que nao consulta `block_tint_color`).
    tint_pos: [i32; 3],
}

struct MeshCacheEntry {
    entity_id: u32,
    key: LocalMeshKey,
    quads: Arc<Vec<LocalQuad>>,
    last_used: u64,
}

#[derive(Default)]
struct MeshCache {
    clock: u64,
    entries: Vec<MeshCacheEntry>,
}

static LOCAL_MESHES: LazyLock<Mutex<MeshCache>> =
    LazyLock::new(|| Mutex::new(MeshCache::default()));
static MESH_EPOCH: AtomicU64 = AtomicU64::new(0);

fn lock_meshes() -> MutexGuard<'static, MeshCache> {
    LOCAL_MESHES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Devolve a malha local da entidade do cache (LRU de 16), construindo-a uma
/// unica vez por snapshot/epoch. `snapshot_hash` vem do snapshot (calculado
/// uma vez na entrada do cliente) para nao re-hashear milhares de partes por
/// frame.
fn cached_local_mesh<H: MotionRenderHost + ?Sized>(
    host: &H,
    entity_id: u32,
    state: &MotionRenderState,
    snapshot_hash: u64,
) -> Arc<Vec<LocalQuad>> {
    let key = LocalMeshKey {
        epoch: MESH_EPOCH.load(Ordering::Relaxed),
        sx: state.sx,
        sy: state.sy,
        sz: state.sz,
        part_count: state.parts.len(),
        parts_hash: snapshot_hash,
        tint_pos: [0, 0, 0],
    };
    {
        let mut cache = lock_meshes();
        cache.clock = cache.clock.wrapping_add(1);
        let clock = cache.clock;
        if let Some(entry) = cache
            .entries
            .iter_mut()
            .find(|entry| entry.entity_id == entity_id && entry.key == key)
        {
            entry.last_used = clock;
            return Arc::clone(&entry.quads);
        }
    }
    let quads = Arc::new(build_local_mesh(state, &mut |name| {
        ensure_cached_block(host, name)?;
        Some(fallback_color_cached(host, name))
    }));
    let mut cache = lock_meshes();
    cache.clock = cache.clock.wrapping_add(1);
    let clock = cache.clock;
    if cache.entries.len() >= MAX_CACHED_MESHES
        && let Some((oldest, _)) = cache
            .entries
            .iter()
            .enumerate()
            .min_by_key(|(_, entry)| entry.last_used)
    {
        cache.entries.remove(oldest);
    }
    cache.entries.push(MeshCacheEntry {
        entity_id,
        key,
        quads: Arc::clone(&quads),
        last_used: clock,
    });
    quads
}

// ---------------------------------------------------------------------------
// Malha assada texturizada (9.62): culling de faces internas + `draw.quad`
// ---------------------------------------------------------------------------

/// Face oposta de cada lado, na ordem de `Direction::ALL`
/// (down, up, north, south, west, east).
const OPPOSITE_FACE: [usize; 6] = [1, 0, 3, 2, 5, 4];

/// Um quad texturizado assado no espaco local da estrutura (relativo ao
/// centro em X/Z, igual ao `bake` do `MotionEntityRenderer` Java).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakedMotionFace {
    pub corners: [[f32; 3]; 4],
    /// Retangulo UV em texels de 16 por lado, como `quad`/`FaceSprite::quad_on`.
    pub uv: [f32; 4],
    /// `0xRRGGBB` multiplicado pela textura (`0xFFFFFF` para nenhum).
    pub tint: u32,
    /// Indice em [`BakedMotionMesh::textures`].
    pub texture: u32,
    pub translucent: bool,
}

/// Parte cujo modelo nao e' um cubo com faces planas descritas por
/// `BlockSprites` (flor, tocha, bloco desconhecido, host sem sprites): mantida
/// no caminho `draw.block` sob a mesma pose, sem culling contra vizinhos.
#[derive(Clone, Debug, PartialEq)]
pub struct BakedFallbackPart {
    pub local: [f32; 3],
    pub block: BlockKey,
    pub properties: Vec<(String, String)>,
}

/// Geometria assada da entidade de motion: quads texturizados com faces
/// internas entre as partes do snapshot cortadas (como `ModelBlockRenderer` +
/// `StructureGetter` no Java) e as partes raras que caem em `draw.block`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BakedMotionMesh {
    pub textures: Vec<String>,
    pub faces: Vec<BakedMotionFace>,
    pub fallback: Vec<BakedFallbackPart>,
}

struct BakedTemplate {
    side: usize,
    corners: [[f32; 3]; 4],
    uv: [f32; 4],
    tint: u32,
    translucent: bool,
    texture: u32,
}

struct BakedStatePlan {
    block: Option<CachedBlock>,
    can_bake: bool,
    opaque_cover: [bool; 6],
    templates: Vec<BakedTemplate>,
}

/// Quad de um `FaceSprite` no proprio lado do bloco (unidade 0..1): usa
/// `rect`/`inset` do modelo e o mapa `uv` (girado/mirrado) para devolver os
/// cantos CCW vistos de fora e o retangulo UV em texels que `quad` espera.
/// A mesma regra de `FaceSprite::quad_on` (que so desenha um cubo inteiro).
pub fn face_sprite_quad(
    sprite: &FaceSprite,
    side: usize,
) -> Option<([[f32; 3]; 4], [f32; 4])> {
    let normal = FALLBACK_FACE_NORMALS[side];
    let normal = [normal[0] as f32, normal[1] as f32, normal[2] as f32];
    let (a, b) = match side {
        0 | 1 => (0usize, 2usize),
        2 | 3 => (0usize, 1usize),
        _ => (2usize, 1usize),
    };
    let axis = (0..3).find(|&axis| normal[axis] != 0.0)?;
    let plane = if normal[axis] > 0.0 {
        1.0 - sprite.inset
    } else {
        sprite.inset
    };
    let [a0, b0, a1, b1] = sprite.rect;
    let mut ab = [[a0, b0], [a0, b1], [a1, b1], [a1, b0]];
    let point = |[pa, pb]: [f32; 2]| {
        let mut p = [0.0f32; 3];
        p[axis] = plane;
        p[a] = pa;
        p[b] = pb;
        p
    };
    let sub = |p: [f32; 3], q: [f32; 3]| [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
    let [p0, p1, p2] = [point(ab[0]), point(ab[1]), point(ab[2])];
    let (e, f) = (sub(p1, p0), sub(p2, p0));
    let cross = [
        e[1] * f[2] - e[2] * f[1],
        e[2] * f[0] - e[0] * f[2],
        e[0] * f[1] - e[1] * f[0],
    ];
    if cross[0] * normal[0] + cross[1] * normal[1] + cross[2] * normal[2] < 0.0 {
        ab.reverse();
    }
    let points = ab.map(point);
    let [u0, v0, du_u, du_v, dv_u, dv_v] = sprite.uv;
    let uv = ab.map(|[pa, pb]| {
        [
            u0 + pa * du_u + pb * dv_u,
            v0 + pa * du_v + pb * dv_v,
        ]
    });
    let same = |p: f32, q: f32| (p - q).abs() < 1e-4;
    let k = (0..4).find(|&i| {
        same(uv[i][0], uv[(i + 1) % 4][0]) && same(uv[(i + 1) % 4][1], uv[(i + 2) % 4][1])
    })?;
    let order = [k, k + 1, k + 2, k + 3].map(|i| i % 4);
    let (first, opposite) = (uv[k], uv[(k + 2) % 4]);
    Some((
        order.map(|i| points[i]),
        [
            first[0] * 16.0,
            first[1] * 16.0,
            opposite[0] * 16.0,
            opposite[1] * 16.0,
        ],
    ))
}

/// Lados em que o estado e' um cubo opaco cheio (face inteira, sem inset,
/// sem cutout/translucidez): usado para cortar a face do vizinho contra ele
/// (cubos de vidro/folhas/agua nao sao ocultadores).
fn opaque_cover_sides(sprites: &BlockSprites) -> [bool; 6] {
    std::array::from_fn(|side| {
        sprites.sides[side].iter().any(|face| {
            !face.translucent
                && !face.sprite.cutout
                && face.inset.abs() <= 1e-4
                && face.rect[0].abs() <= 1e-4
                && face.rect[1].abs() <= 1e-4
                && (face.rect[2] - 1.0).abs() <= 1e-4
                && (face.rect[3] - 1.0).abs() <= 1e-4
        })
    })
}

fn intern_texture(
    textures: &mut Vec<String>,
    index: &mut HashMap<String, u32>,
    name: &str,
) -> u32 {
    if let Some(&slot) = index.get(name) {
        return slot;
    }
    let slot = textures.len() as u32;
    textures.push(name.to_string());
    index.insert(name.to_string(), slot);
    slot
}

fn face_tint<H: MotionRenderHost + ?Sized>(
    host: &H,
    state_name: &str,
    face: &FaceSprite,
    tint_pos: [i32; 3],
) -> u32 {
    if face.tint_index < 0 {
        return 0x00FF_FFFF;
    }
    if let Some(color) = host.block_tint_for(state_name, face.tint_index, tint_pos) {
        return color & 0x00FF_FFFF;
    }
    match face.tint {
        Some(TintSource::Fixed(color)) => color & 0x00FF_FFFF,
        _ => 0x00FF_FFFF,
    }
}

/// Assa a malha local da entidade: resolve `BlockSprites` por estado unico,
/// converte cada face plana em quad texturizado e corta as faces entre partes
/// do snapshot (vizinho ocultador opaco ou mesmo bloco, como o
/// `ModelBlockRenderer` + `StructureGetter` do Java). Modelos nao-cubo caem
/// em `fallback` (`draw.block`).
pub fn build_baked_mesh<H: MotionRenderHost + ?Sized>(
    host: &H,
    state: &MotionRenderState,
    tint_pos: [i32; 3],
) -> BakedMotionMesh {
    let mut mesh = BakedMotionMesh::default();
    if !state.is_drawable() {
        return mesh;
    }
    let mut unique_names: Vec<&str> = Vec::new();
    let mut unique_index: HashMap<&str, usize> =
        HashMap::with_capacity(state.parts.len().min(64));
    for part in &state.parts {
        let name = part.state.as_str();
        if !unique_index.contains_key(name) {
            let index = unique_names.len();
            unique_names.push(name);
            unique_index.insert(name, index);
        }
    }
    let mut texture_index: HashMap<String, u32> = HashMap::new();
    let mut plans: Vec<BakedStatePlan> = Vec::with_capacity(unique_names.len());
    for &name in &unique_names {
        let block = ensure_cached_block(host, name);
        let sprites = if block.is_some() {
            host.block_sprites_for(name)
        } else {
            None
        };
        let mut plan = BakedStatePlan {
            block,
            can_bake: false,
            opaque_cover: sprites
                .as_ref()
                .map(opaque_cover_sides)
                .unwrap_or([false; 6]),
            templates: Vec::new(),
        };
        if let Some(sprites) = sprites.as_ref()
            && sprites.cube
            && plan.block.is_some()
            && sprites.sides.iter().all(|side| !side.is_empty())
        {
            let mut ok = true;
            'sides: for (side, faces) in sprites.sides.iter().enumerate() {
                for face in faces {
                    let Some((corners, uv)) = face_sprite_quad(face, side) else {
                        ok = false;
                        break 'sides;
                    };
                    let texture =
                        intern_texture(&mut mesh.textures, &mut texture_index, &face.texture);
                    let tint = face_tint(host, name, face, tint_pos);
                    plan.templates.push(BakedTemplate {
                        side,
                        corners,
                        uv,
                        tint,
                        translucent: face.translucent,
                        texture,
                    });
                }
            }
            plan.can_bake = ok;
            if !ok {
                plan.templates.clear();
            }
        }
        plans.push(plan);
    }
    let half_x = state.sx as f32 / 2.0;
    let half_z = state.sz as f32 / 2.0;
    let mut placed: Vec<(&MotionRenderPart, usize)> = Vec::with_capacity(state.parts.len());
    let mut occupancy: HashMap<(i32, i32, i32), usize> = HashMap::with_capacity(state.parts.len());
    for part in &state.parts {
        let Some(&unique) = unique_index.get(part.state.as_str()) else {
            continue;
        };
        if plans[unique].block.is_none() {
            continue;
        }
        let index = placed.len();
        placed.push((part, unique));
        occupancy.insert((part.dx, part.dy, part.dz), index);
    }
    let mut translucent_faces: Vec<BakedMotionFace> = Vec::new();
    for &(part, unique) in &placed {
        let plan = &plans[unique];
        let local = [
            part.dx as f32 - half_x,
            part.dy as f32,
            part.dz as f32 - half_z,
        ];
        if !plan.can_bake {
            if let Some(block) = &plan.block {
                mesh.fallback.push(BakedFallbackPart {
                    local,
                    block: block.block,
                    properties: block.properties.clone(),
                });
            }
            continue;
        }
        let mut hidden = [false; 6];
        for (side, neighbor_offset) in FALLBACK_FACE_NEIGHBORS.iter().enumerate() {
            let Some(&neighbor_index) = occupancy.get(&(
                part.dx + neighbor_offset[0],
                part.dy + neighbor_offset[1],
                part.dz + neighbor_offset[2],
            )) else {
                continue;
            };
            let (neighbor, neighbor_unique) = placed[neighbor_index];
            if block_state_base(&neighbor.state) == block_state_base(&part.state) {
                hidden[side] = true;
            } else if plans[neighbor_unique].opaque_cover[OPPOSITE_FACE[side]] {
                hidden[side] = true;
            }
        }
        for template in &plan.templates {
            if hidden[template.side] {
                continue;
            }
            let face = BakedMotionFace {
                corners: template.corners.map(|corner| {
                    [
                        corner[0] + local[0],
                        corner[1] + local[1],
                        corner[2] + local[2],
                    ]
                }),
                uv: template.uv,
                tint: template.tint,
                texture: template.texture,
                translucent: template.translucent,
            };
            if face.translucent {
                translucent_faces.push(face);
            } else {
                mesh.faces.push(face);
            }
        }
    }
    mesh.faces.extend(translucent_faces);
    mesh
}

struct BakedMeshCacheEntry {
    entity_id: u32,
    key: LocalMeshKey,
    mesh: Arc<BakedMotionMesh>,
    last_used: u64,
}

#[derive(Default)]
struct BakedMeshCache {
    clock: u64,
    entries: Vec<BakedMeshCacheEntry>,
}

static BAKED_MESHES: LazyLock<Mutex<BakedMeshCache>> =
    LazyLock::new(|| Mutex::new(BakedMeshCache::default()));

fn lock_baked_meshes() -> MutexGuard<'static, BakedMeshCache> {
    BAKED_MESHES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Malha assada texturizada da entidade no cache (LRU de
/// `MAX_CACHED_MESHES`), construida uma unica vez por snapshot/epoch (como o
/// `CachedGeometry` do `MotionEntityRenderer` Java, invalidado por snapshot e
/// pelo reload de recursos via `clear_caches`).
fn cached_baked_mesh<H: MotionRenderHost + ?Sized>(
    host: &H,
    entity_id: u32,
    state: &MotionRenderState,
    snapshot_hash: u64,
    tint_pos: [i32; 3],
) -> Arc<BakedMotionMesh> {
    let key = LocalMeshKey {
        epoch: MESH_EPOCH.load(Ordering::Relaxed),
        sx: state.sx,
        sy: state.sy,
        sz: state.sz,
        part_count: state.parts.len(),
        parts_hash: snapshot_hash,
        tint_pos,
    };
    {
        let mut cache = lock_baked_meshes();
        cache.clock = cache.clock.wrapping_add(1);
        let clock = cache.clock;
        if let Some(entry) = cache
            .entries
            .iter_mut()
            .find(|entry| entry.entity_id == entity_id && entry.key == key)
        {
            entry.last_used = clock;
            return Arc::clone(&entry.mesh);
        }
    }
    let mesh = Arc::new(build_baked_mesh(host, state, tint_pos));
    let mut cache = lock_baked_meshes();
    cache.clock = cache.clock.wrapping_add(1);
    let clock = cache.clock;
    if cache.entries.len() >= MAX_CACHED_MESHES
        && let Some((oldest, _)) = cache
            .entries
            .iter()
            .enumerate()
            .min_by_key(|(_, entry)| entry.last_used)
    {
        cache.entries.remove(oldest);
    }
    cache.entries.push(BakedMeshCacheEntry {
        entity_id,
        key,
        mesh: Arc::clone(&mesh),
        last_used: clock,
    });
    mesh
}

/// Desenha a malha assada sob a pose do frame (offset + pivot + rotacao
/// Euler X/Y/Z, igual ao `submit` do Java) em luz total: quads texturizados
/// (opacos/cutout primeiro, translucidos por ultimo) e, para as partes sem
/// sprites de cubo, `draw.block` sob a translacao local. Devolve quantos
/// quads/blocos o draw aceitou.
pub fn draw_baked_motion_with(
    mesh: &BakedMotionMesh,
    transform: &SampledRenderTransform,
    draw: &mut dyn BlockEntityDrawContext,
) -> usize {
    if mesh.faces.is_empty() && mesh.fallback.is_empty() {
        return 0;
    }
    draw.push();
    draw.set_light(FULL_BRIGHT_LIGHT);
    draw.translate(transform.offset);
    draw.translate(transform.pivot);
    draw.rotate_about([1.0, 0.0, 0.0], transform.rotation[0], [0.0, 0.0, 0.0]);
    draw.rotate_about([0.0, 1.0, 0.0], transform.rotation[1], [0.0, 0.0, 0.0]);
    draw.rotate_about([0.0, 0.0, 1.0], transform.rotation[2], [0.0, 0.0, 0.0]);
    draw.translate([
        -transform.pivot[0],
        -transform.pivot[1],
        -transform.pivot[2],
    ]);
    let mut drawn = 0usize;
    for face in &mesh.faces {
        let Some(texture) = mesh.textures.get(face.texture as usize) else {
            continue;
        };
        if draw.quad(texture, face.corners, face.uv, face.tint) {
            drawn += 1;
        }
    }
    for part in &mesh.fallback {
        let properties: Vec<(&str, &str)> = part
            .properties
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        draw.push();
        draw.translate(part.local);
        if draw.block(part.block, &properties) {
            drawn += 1;
        }
        draw.pop();
    }
    draw.pop();
    drawn
}

/// Back-face culling de uma face plana: visivel quando a normal (ja
/// rotacionada) aponta para a camera (`dot(normal, camera - centro) > 0`).
pub fn fallback_face_visible(normal: [f64; 3], center: [f64; 3], camera: [f64; 3]) -> bool {
    let to_camera = [
        camera[0] - center[0],
        camera[1] - center[1],
        camera[2] - center[2],
    ];
    normal[0] * to_camera[0] + normal[1] * to_camera[1] + normal[2] * to_camera[2] > 0.0
}

/// Culling conservador por camera para a caixa da estrutura inflada em
/// `FALLBACK_CULL_INFLATE` (como `inflate(8.0)` no `MotionEntityRenderer`
/// Java): descarta a entidade inteira quando a caixa esta' atras do plano
/// traseiro do olhar (`yaw`/`pitch` do `Camera`) ou alem do `far` clip. Nao
/// faz culling lateral (a API de render nao expoe o aspecto/FOV da view).
pub fn fallback_camera_visible(
    camera: Option<&mod_api::Camera>,
    camera_pos: [f64; 3],
    center: [f64; 3],
    half_extents: [f64; 3],
) -> bool {
    let delta = [
        center[0] - camera_pos[0],
        center[1] - camera_pos[1],
        center[2] - camera_pos[2],
    ];
    let Some(camera) = camera else {
        return true;
    };
    let radius = (half_extents[0] * half_extents[0]
        + half_extents[1] * half_extents[1]
        + half_extents[2] * half_extents[2])
        .sqrt();
    let distance = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
    let far = f64::from(camera.far);
    if far > 0.0 && distance - radius > far {
        return false;
    }
    let (sin_yaw, cos_yaw) = f64::from(camera.yaw).to_radians().sin_cos();
    let (sin_pitch, cos_pitch) = f64::from(camera.pitch).to_radians().sin_cos();
    let forward = [
        -sin_yaw * cos_pitch,
        -sin_pitch,
        cos_yaw * cos_pitch,
    ];
    let depth = delta[0] * forward[0] + delta[1] * forward[1] + delta[2] * forward[2];
    let reach = half_extents[0] * forward[0].abs()
        + half_extents[1] * forward[1].abs()
        + half_extents[2] * forward[2].abs();
    depth + reach >= 0.0
}

/// Transforma a malha local em quads de mundo no buffer informado (reusado
/// entre frames), com a matriz de rotacao calculada uma vez por entidade.
/// Com `camera` presente, faces com a normal virada para longe da camera
/// (back faces) sao descartadas (metade dos quads de um cubo).
fn transform_local_quads_into(
    mesh: &[LocalQuad],
    entity_pos: [f64; 3],
    transform: &SampledRenderTransform,
    camera: Option<[f64; 3]>,
    out: &mut Vec<WorldQuad>,
) {
    if mesh.is_empty() {
        return;
    }
    let rotation = RotationMatrix::from_euler(transform.rotation);
    let pivot = [
        f64::from(transform.pivot[0]),
        f64::from(transform.pivot[1]),
        f64::from(transform.pivot[2]),
    ];
    let base = [
        entity_pos[0] + f64::from(transform.offset[0]) + pivot[0],
        entity_pos[1] + f64::from(transform.offset[1]) + pivot[1],
        entity_pos[2] + f64::from(transform.offset[2]) + pivot[2],
    ];
    for quad in mesh {
        if let Some(camera) = camera {
            let normal = rotation.apply(quad.normal);
            let center = rotation.apply([
                quad.center[0] - pivot[0],
                quad.center[1] - pivot[1],
                quad.center[2] - pivot[2],
            ]);
            let world_center = [
                base[0] + center[0],
                base[1] + center[1],
                base[2] + center[2],
            ];
            if !fallback_face_visible(normal, world_center, camera) {
                continue;
            }
        }
        let mut corners = [[0.0; 3]; 4];
        for (index, corner) in quad.corners.iter().enumerate() {
            let rotated = rotation.apply([
                corner[0] - pivot[0],
                corner[1] - pivot[1],
                corner[2] - pivot[2],
            ]);
            corners[index] = [
                base[0] + rotated[0],
                base[1] + rotated[1],
                base[2] + rotated[2],
            ];
        }
        out.push(WorldQuad::new(corners, quad.color, WorldDepth::Tested));
    }
}

/// Gera os quads de mundo das partes desenhaveis (faces expostas com cor da
/// MapColor sombreada por face). `color_of` devolve `None` para pular a parte
/// (ar/estado desconhecido), espelhando o `lookup` do `draw_motion_with`.
pub fn fallback_part_quads(
    state: &MotionRenderState,
    entity_pos: [f64; 3],
    partial_tick: f32,
    color_of: &mut dyn FnMut(&str) -> Option<u32>,
) -> Vec<WorldQuad> {
    if !state.is_drawable() {
        return Vec::new();
    }
    let mesh = build_local_mesh(state, color_of);
    let transform = sample_render_transform(state, partial_tick);
    let mut quads = Vec::with_capacity(mesh.len());
    transform_local_quads_into(&mesh, entity_pos, &transform, None, &mut quads);
    quads
}

/// Um hook `render_non_living_pre` chegou a ser despachado para a entity de
/// motion: o caminho principal assumiu e o fallback de quads sai de cena.
static PRE_PATH_USED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

thread_local! {
    /// Buffer de quads reaproveitado entre frames (evita realocar milhares de
    /// `WorldQuad`s por frame no reactor).
    static FALLBACK_QUAD_BUFFER: RefCell<Vec<WorldQuad>> = const { RefCell::new(Vec::new()) };
}

/// Fallback (9.57/9.61) de desenho das entidades `multiblock_motion` no
/// `render_level_stage` (`AfterLevel`), usado somente enquanto o motor nao
/// despacha `render_non_living_pre` (o hook ativo 9.62 marca `PRE_PATH_USED`
/// e este caminho sai de cena). O renderer registrado e o modificador de
/// render state continuam ignorados pela engine (`... which is no entity
/// type; it is left out`).
///
/// 9.61: o frame le apenas o anexo leve (`MOTION_ANIMATION`); o anexo
/// completo (`MOTION_ENTITY_DATA`, com `Parts`) so e' lido quando a
/// identidade estrutural muda (entidade nova/`configure`). A posicao vem de
/// `EntityRef::position_at`, a malha local fica em cache LRU com culling de
/// faces internas, faces viradas para longe da camera (back faces) e
/// entidades atras do plano traseiro/far clip sao puladas; os quads vao num
/// buffer reaproveitado por thread.
pub fn render_motion_fallback(
    host: &dyn ClientHost,
    event: &mut mod_api::RenderLevelStageEvent<'_>,
) {
    if event.stage != mod_api::RenderLevelStage::AfterLevel {
        return;
    }
    if PRE_PATH_USED.load(Ordering::Relaxed) {
        return;
    }
    let rows = client_animation_rows(host);
    sync_client_motions(host, &rows, false);
    let partial = event.view.partial_tick;
    let camera_pos = event.view.camera;
    let camera = host.camera();
    let host_ref: &dyn mod_api::Host = host;
    // Copia leve por entidade (Arc + escalares) para nao segurar o lock do
    // mapa durante o desenho/leituras do host.
    let entries: Vec<(EntityRef, Arc<MotionRenderState>, u64, f64, f32)> = {
        let map = lock_client_motions();
        map.values()
            .filter(|entry| entry.state.is_drawable())
            .map(|entry| {
                (
                    entry.entity,
                    Arc::clone(&entry.state),
                    entry.snapshot_hash,
                    entry.animation_ticks,
                    entry.animation_speed,
                )
            })
            .collect()
    };
    if entries.is_empty() {
        return;
    }
    FALLBACK_QUAD_BUFFER.with(|buffer| {
        let mut quads = buffer.borrow_mut();
        quads.clear();
        for (entity, state, snapshot_hash, ticks, speed) in entries {
            let Some(entity_pos) = entity
                .position_at(host_ref, partial)
                .or_else(|| entity.position(host_ref))
            else {
                continue;
            };
            let center = [
                entity_pos[0],
                entity_pos[1] + f64::from(state.sy) * 0.5,
                entity_pos[2],
            ];
            let half_extents = [
                f64::from(state.sx) * 0.5 + FALLBACK_CULL_INFLATE,
                f64::from(state.sy) * 0.5 + FALLBACK_CULL_INFLATE,
                f64::from(state.sz) * 0.5 + FALLBACK_CULL_INFLATE,
            ];
            if !fallback_camera_visible(camera.as_ref(), camera_pos, center, half_extents) {
                continue;
            }
            let mesh = cached_local_mesh(host, entity.id(), &state, snapshot_hash);
            if mesh.is_empty() {
                continue;
            }
            let transform =
                sample_transform_at_ticks(&state, ticks + f64::from(partial) * f64::from(speed));
            transform_local_quads_into(
                &mesh,
                entity_pos,
                &transform,
                Some(camera_pos),
                &mut quads,
            );
        }
        if quads.is_empty() {
            return;
        }
        if let Err(error) = event.draw.quads(&quads) {
            static LOGGED_REFUSED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !LOGGED_REFUSED.swap(true, Ordering::Relaxed) {
                log::warn!("multiblock motion fallback draw refused: {error:?}");
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Registro nos hooks
// ---------------------------------------------------------------------------

/// `registerEntityRenderer` para `multiblock_motion`.
pub fn register_renderers(renderers: &mut dyn EntityRenderers) {
    renderers.register(
        MOTION_ENTITY_ID.to_string(),
        Arc::new(MotionEntityRenderer),
    );
}

/// Registra o modificador do render state para `multiblock_motion`.
pub fn register_modifiers(modifiers: &mut dyn EntityRenderStateModifiers) {
    modifiers.register(MOTION_ENTITY_ID.to_string(), Arc::new(MotionStateModifier));
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Mutex, MutexGuard, OnceLock};

    use mod_api::testing::FakeHost;
    use mod_api::{
        BlockSprites, BlockStateError, BlockStateRecord, Direction, EntityRenderStateModifier,
        EntityRenderStateModifiers, EntityRenderer, EntityRenderers, FaceSprite, SpriteRef,
        StateConstraint, TintSource,
    };

    use super::*;
    use crate::definitions::types::{Easing, Keyframe, MotionAnimation};
    use crate::motion::none;

    // -----------------------------------------------------------------------
    // Ajudantes de teste
    // -----------------------------------------------------------------------

    fn animated_motion() -> MultiblockMotion {
        MultiblockMotion {
            id: "spin".to_string(),
            keys: vec!['A'],
            preserve_nbt: false,
            damage_entities: false,
            damage: 0.0,
            damage_interval: 10,
            damage_source: "minecraft:generic".to_string(),
            animation: MotionAnimation {
                loop_: false,
                duration: 20,
                keyframes: vec![
                    Keyframe {
                        time: 0,
                        offset: [0.0, 0.0, 0.0],
                        rotation: [0.0, 0.0, 0.0],
                        easing: None,
                    },
                    Keyframe {
                        time: 10,
                        offset: [10.0, 2.0, -4.0],
                        rotation: [90.0, 180.0, -45.0],
                        easing: None,
                    },
                ],
                easing: Easing::Linear,
                pivot: Some([2.0, 1.0, 3.0]),
                fill_speed: false,
            },
        }
    }

    fn sample_state() -> MotionRenderState {
        MotionRenderState {
            sx: 4,
            sy: 2,
            sz: 6,
            motion: animated_motion(),
            animation_ticks: 5.0,
            animation_speed: 2.0,
            parts: vec![
                MotionRenderPart {
                    dx: 0,
                    dy: 0,
                    dz: 0,
                    state: "minecraft:stone".to_string(),
                },
                MotionRenderPart {
                    dx: 1,
                    dy: 1,
                    dz: 2,
                    state: "minecraft:glass".to_string(),
                },
            ],
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Event {
        Push,
        Pop,
        Light(u32),
        Translate([i32; 3]),
        Rotate(u8, i32),
        Block(BlockKey, Vec<(String, String)>),
        Quad {
            texture: String,
            corners: [[i32; 3]; 4],
            uv: [i32; 4],
            tint: u32,
        },
    }

    struct RecordingDraw {
        events: Vec<Event>,
        accept: bool,
    }

    impl RecordingDraw {
        fn new(accept: bool) -> Self {
            Self {
                events: Vec::new(),
                accept,
            }
        }
    }

    // Quantiza para 1e-3 para comparar valores de animacao sem ruido de f32.
    fn q(value: f32) -> i32 {
        (value * 1000.0).round() as i32
    }

    fn assert_close(actual: [f32; 3], expected: [f32; 3]) {
        for index in 0..3 {
            assert!(
                (actual[index] - expected[index]).abs() < 1e-3,
                "componente {index}: {actual:?} != {expected:?}"
            );
        }
    }

    impl BlockEntityDrawContext for RecordingDraw {
        fn push(&mut self) {
            self.events.push(Event::Push);
        }
        fn pop(&mut self) {
            self.events.push(Event::Pop);
        }
        fn translate(&mut self, by: [f32; 3]) {
            self.events
                .push(Event::Translate([q(by[0]), q(by[1]), q(by[2])]));
        }
        fn rotate_about(&mut self, axis: [f32; 3], degrees: f32, _pivot: [f32; 3]) {
            let index = if axis == [1.0, 0.0, 0.0] {
                0
            } else if axis == [0.0, 1.0, 0.0] {
                1
            } else {
                2
            };
            self.events.push(Event::Rotate(index, q(degrees)));
        }
        fn set_light(&mut self, light: u32) {
            self.events.push(Event::Light(light));
        }
        fn block(&mut self, block: BlockKey, properties: &[(&str, &str)]) -> bool {
            self.events.push(Event::Block(
                block,
                properties
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.to_string()))
                    .collect(),
            ));
            self.accept
        }
        fn quad(
            &mut self,
            sprite: &str,
            corners: [[f32; 3]; 4],
            uv: [f32; 4],
            tint: u32,
        ) -> bool {
            self.events.push(Event::Quad {
                texture: sprite.to_string(),
                corners: corners
                    .map(|corner| [q(corner[0]), q(corner[1]), q(corner[2])]),
                uv: uv.map(q),
                tint,
            });
            self.accept
        }
        fn entity_transform(&self) -> Option<mod_api::EntityTransform> {
            None
        }
    }

    struct TestBlocks {
        air: BlockState,
        stone: BlockState,
        glass: BlockState,
        missing: BlockState,
    }

    fn blocks() -> &'static TestBlocks {
        static TEST_LOCK: Mutex<()> = Mutex::new(());
        static BLOCKS: OnceLock<TestBlocks> = OnceLock::new();
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        BLOCKS.get_or_init(|| {
            use horizon_mod_runtime::block_definitions::BlockDefinition;
            let names = [
                "infinity_nexus_multiblock:render_air",
                "infinity_nexus_multiblock:render_stone",
                "infinity_nexus_multiblock:render_glass",
                "infinity_nexus_multiblock:render_missing",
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
            let state = |name: &str| -> BlockState {
                let block: mod_api::BlockKey =
                    mod_api::__private::block_key(name).unwrap_or_else(|| panic!("{name}"));
                mod_api::BlockStateRecord::new(block, 0).into()
            };
            TestBlocks {
                air: state("infinity_nexus_multiblock:render_air"),
                stone: state("infinity_nexus_multiblock:render_stone"),
                glass: state("infinity_nexus_multiblock:render_glass"),
                missing: state("infinity_nexus_multiblock:render_missing"),
            }
        })
    }

    struct FakeMetadata {
        fail: bool,
    }

    impl BlockMetadata for FakeMetadata {
        fn name(&self, block: BlockKey) -> Result<&str, BlockStateError> {
            let _ = block;
            Ok("test:block")
        }
        fn property(
            &self,
            state: BlockStateRecord,
            name: &str,
        ) -> Result<Option<&str>, BlockStateError> {
            let _ = state;
            Ok(match name {
                "axis" => Some("x"),
                "facing" => Some("north"),
                _ => None,
            })
        }
        fn visit_properties(
            &self,
            state: BlockStateRecord,
            visit: &mut dyn FnMut(&str, &str),
        ) -> Result<(), BlockStateError> {
            if self.fail {
                return Err(BlockStateError::Unavailable);
            }
            if state.state == 1 {
                visit("axis", "y");
                visit("facing", "east");
            }
            Ok(())
        }
        fn with(
            &self,
            _state: BlockStateRecord,
            _name: &str,
            _value: &str,
        ) -> Result<BlockStateRecord, BlockStateError> {
            Err(BlockStateError::Unavailable)
        }
        fn of(
            &self,
            _block: BlockKey,
            _properties: &[StateConstraint],
        ) -> Result<BlockStateRecord, BlockStateError> {
            Err(BlockStateError::Unavailable)
        }
    }

    struct FakeRenderHost {
        data: Result<Option<MotionEntityData>, String>,
        resolve_calls: AtomicUsize,
        sprites: HashMap<String, BlockSprites>,
        tint: Option<u32>,
        tint_at: HashMap<[i32; 3], u32>,
        tint_calls: AtomicUsize,
    }

    impl FakeRenderHost {
        fn new(data: Result<Option<MotionEntityData>, String>) -> Self {
            Self {
                data,
                resolve_calls: AtomicUsize::new(0),
                sprites: HashMap::new(),
                tint: None,
                tint_at: HashMap::new(),
                tint_calls: AtomicUsize::new(0),
            }
        }

        fn with_sprite(mut self, state: &str, sprites: BlockSprites) -> Self {
            self.sprites.insert(state.to_string(), sprites);
            self
        }

        fn with_tint(mut self, tint: Option<u32>) -> Self {
            self.tint = tint;
            self
        }

        fn with_tint_at(mut self, pos: [i32; 3], color: u32) -> Self {
            self.tint_at.insert(pos, color);
            self
        }
    }

    impl MotionRenderHost for FakeRenderHost {
        fn motion_entity_data(
            &self,
            _entity: EntityRef,
        ) -> Result<Option<MotionEntityData>, String> {
            self.data.clone()
        }
        fn resolve_block(&self, state: &str) -> Option<CachedBlock> {
            self.resolve_calls.fetch_add(1, Ordering::SeqCst);
            match state {
                "minecraft:stone" => Some(CachedBlock {
                    block: blocks().stone.block(),
                    properties: vec![
                        ("axis".to_string(), "x".to_string()),
                        ("facing".to_string(), "north".to_string()),
                    ],
                }),
                "minecraft:glass" => Some(CachedBlock {
                    block: blocks().glass.block(),
                    properties: Vec::new(),
                }),
                "minecraft:air" => None,
                _ => None,
            }
        }
        fn block_sprites_for(&self, state: &str) -> Option<BlockSprites> {
            self.sprites.get(state).cloned()
        }
        fn block_tint_for(
            &self,
            _state: &str,
            _tint_index: i32,
            pos: [i32; 3],
        ) -> Option<u32> {
            self.tint_calls.fetch_add(1, Ordering::SeqCst);
            self.tint_at.get(&pos).copied().or(self.tint)
        }
    }

    fn entity(id: u32) -> EntityRef {
        EntityRef::new(mod_api::WorldEpoch::new(1), id)
    }

    fn sample_data() -> MotionEntityData {
        let mut data = MotionEntityData::default();
        data.structure = crate::motion_entity::MotionSnapshot {
            sx: 4,
            sy: 2,
            sz: 6,
            parts: vec![
                crate::motion_entity::MotionPart::new(0, 0, 0, "minecraft:stone", None),
                crate::motion_entity::MotionPart::new(1, 1, 2, "minecraft:glass", None),
            ],
        };
        data.motion = animated_motion();
        data.animation_ticks = 5.0;
        data.animation_speed = 2.0;
        data
    }

    /// Serializa acessos ao cache global entre testes paralelos.
    fn cache_guard() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        static CLEARED: OnceLock<()> = OnceLock::new();
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if CLEARED.set(()).is_ok() {
            clear_caches();
        }
        clear_caches();
        guard
    }

    // -----------------------------------------------------------------------
    // Testes
    // -----------------------------------------------------------------------

    #[test]
    fn render_state_from_data_extracts_snapshot_and_empty_is_none() {
        let data = sample_data();
        let state = render_state_from_data(&data).expect("snapshot com partes");
        assert_eq!((state.sx, state.sy, state.sz), (4, 2, 6));
        assert_eq!(state.animation_ticks, 5.0);
        assert_eq!(state.animation_speed, 2.0);
        assert_eq!(state.motion, animated_motion());
        assert_eq!(state.parts.len(), 2);
        assert_eq!(state.parts[0].state, "minecraft:stone");
        assert_eq!((state.parts[1].dx, state.parts[1].dy, state.parts[1].dz), (1, 1, 2));

        let empty = MotionEntityData::default();
        assert_eq!(render_state_from_data(&empty), None);

        // Dims zeradas nao impedem o desenho se houver partes (isEmpty e' por partes).
        let mut zero_dims = sample_data();
        zero_dims.structure.sx = 0;
        zero_dims.structure.sy = 0;
        zero_dims.structure.sz = 0;
        assert!(render_state_from_data(&zero_dims).is_some());
    }

    #[test]
    fn render_transform_samples_partial_and_animation_speed() {
        let state = sample_state();
        // ticks = 5.0 + 0.5 * 2.0 = 6.0; keyframes 0..10 lineares => t = 0.6.
        assert_eq!(render_ticks(&state, 0.5), 6.0);
        let sampled = sample_render_transform(&state, 0.5);
        assert_close(sampled.offset, [6.0, 1.2, -2.4]);
        assert_close(sampled.rotation, [54.0, 108.0, -27.0]);
        // pivot explicito (2,1,3) - (sx/2=2, 0, sz/2=3) = (0, 1, 0).
        assert_close(sampled.pivot, [0.0, 1.0, 0.0]);

        // partial 0 usa animation_ticks cru.
        let at_zero = sample_render_transform(&state, 0.0);
        assert_close(at_zero.offset, [5.0, 1.0, -2.0]);
        assert_close(at_zero.rotation, [45.0, 90.0, -22.5]);

        // Sem animacao: offset/rotacao zerados e pivot default no centro.
        let static_state = MotionRenderState {
            sx: 4,
            sy: 6,
            sz: 8,
            motion: none(),
            animation_ticks: 99.0,
            animation_speed: 1.0,
            parts: vec![MotionRenderPart {
                dx: 0,
                dy: 0,
                dz: 0,
                state: "minecraft:stone".to_string(),
            }],
        };
        let sampled = sample_render_transform(&static_state, 0.25);
        assert_eq!(sampled.offset, [0.0, 0.0, 0.0]);
        assert_eq!(sampled.rotation, [0.0, 0.0, 0.0]);
        assert_eq!(sampled.pivot, [0.0, 3.0, 0.0]);
    }

    #[test]
    fn client_animation_clock_accumulates_locally_and_resyncs_like_java() {
        let mut synced = sample_data();
        synced.start_time = 11;
        synced.synced_animation_ticks = 5.0;

        // Primeira sincronizacao inicializa no valor do servidor e avanca um
        // tick de cliente (5 + 2 = 7), como `MultiblockMotionEntity.tick()`.
        let first = ClientMotionEntry::advance_or_recreate(
            None,
            entity(99),
            &synced,
            animation_state_from_data(&synced),
        )
        .expect("entrada");
        assert_eq!(first.animation_ticks, 7.0);

        // Mesmo sync no tick seguinte nao reseta: o acumulador local anda sozinho.
        let second = ClientMotionEntry::advance_or_recreate(
            Some(&first),
            entity(99),
            &synced,
            animation_state_from_data(&synced),
        )
        .expect("entrada");
        assert_eq!(second.animation_ticks, 9.0);

        // Diferenca <= 4.0 de sync e' ignorada (sem "flicadas"): local 9,
        // synced 12 (diff 3) -> preserva 9 e soma 2 = 11.
        let mut drifted = synced.clone();
        drifted.synced_animation_ticks = 12.0;
        let third = ClientMotionEntry::advance_or_recreate(
            Some(&second),
            entity(99),
            &drifted,
            animation_state_from_data(&drifted),
        )
        .expect("entrada");
        assert_eq!(third.animation_ticks, 11.0);

        // Diferenca > 4.0 ressincroniza (synced 20 vira 20 + 2 = 22).
        let mut far = synced.clone();
        far.synced_animation_ticks = 20.0;
        let fourth = ClientMotionEntry::advance_or_recreate(
            Some(&third),
            entity(99),
            &far,
            animation_state_from_data(&far),
        )
        .expect("entrada");
        assert_eq!(fourth.animation_ticks, 22.0);

        // Mudanca de identidade (`configure`) zera o relogio local e reinicializa.
        let mut reconfigured = sample_data();
        reconfigured.start_time = 99;
        reconfigured.synced_animation_ticks = 0.0;
        reconfigured.animation_speed = 1.0;
        let fifth = ClientMotionEntry::advance_or_recreate(
            Some(&fourth),
            entity(99),
            &reconfigured,
            animation_state_from_data(&reconfigured),
        )
        .expect("entrada");
        assert_eq!(fifth.animation_ticks, 1.0);
        // Render: ticks locais + partial * speed = 1 + 0.5 * 1 = 1.5.
        assert_eq!(fifth.render_ticks(0.5), 1.5);
    }

    #[test]
    fn client_render_state_uses_local_clock_and_resets_on_new_identity() {
        let _guard = cache_guard();
        let mut data = sample_data();
        data.start_time = 3;
        data.synced_animation_ticks = 5.0;

        // Primeiro frame antes de qualquer tick: inicializa no sync (5.0).
        let state = client_render_state(entity(99), &data).expect("estado");
        assert_eq!(state.animation_ticks, 5.0);
        assert_eq!(state.animation_speed, 2.0);

        // Um tick de cliente avanca o acumulador local (7.0).
        {
            let mut map = lock_client_motions();
            let previous = map.get(&99).cloned();
            let entry = ClientMotionEntry::advance_or_recreate(
                previous.as_ref(),
                entity(99),
                &data,
                animation_state_from_data(&data),
            )
            .expect("entrada");
            map.insert(99, entry);
        }
        let state = client_render_state(entity(99), &data).expect("estado");
        assert_eq!(state.animation_ticks, 7.0);
        // `renderTicks(0.5)` = 7 + 0.5 * 2 = 8.0.
        assert_eq!(render_ticks(&state, 0.5), 8.0);

        // Nova identidade (configure) reinicializa no sync novo (0.0).
        data.start_time = 4;
        data.synced_animation_ticks = 0.0;
        let state = client_render_state(entity(99), &data).expect("estado");
        assert_eq!(state.animation_ticks, 0.0);
    }

    #[test]
    fn part_local_positions_are_centered_in_x_and_z() {
        let part = MotionRenderPart {
            dx: 3,
            dy: 5,
            dz: 1,
            state: "minecraft:stone".to_string(),
        };
        assert_eq!(part_local_position(&part, 4, 6), [1.0, 5.0, -2.0]);
        assert_eq!(part_local_position(&part, 0, 0), [3.0, 5.0, 1.0]);
    }

    #[test]
    fn render_state_nbt_roundtrips() {
        let state = sample_state();
        let tag = encode_render_state(Some(&state));
        let decoded = decode_render_state(&tag)
            .expect("decode valido")
            .expect("estado presente");
        assert_eq!(decoded, state);
    }

    #[test]
    fn render_state_nbt_empty_marker_and_tolerant_decode() {
        assert_eq!(encode_render_state(None), Tag::Compound(Compound::new()));
        let mut empty_parts = sample_state();
        empty_parts.parts.clear();
        assert_eq!(
            encode_render_state(Some(&empty_parts)),
            Tag::Compound(Compound::new())
        );
        assert_eq!(decode_render_state(&Tag::Compound(Compound::new())), Ok(None));
        assert_eq!(decode_render_state(&Tag::Int(7)), Ok(None));

        // Sem motion valido vira NONE; dims/animacao ausentes usam defaults;
        // entradas de parte invalidas sao ignoradas; List/Double sao aceitos.
        let mut parts = Compound::new();
        parts.insert(KEY_SX.into(), Tag::Int(2));
        let mut part = Compound::new();
        part.insert(KEY_PART_STATE.into(), Tag::String("minecraft:stone".into()));
        part.insert(KEY_PART_X.into(), Tag::Int(1));
        let mut bad_part = Compound::new();
        bad_part.insert(KEY_PART_Y.into(), Tag::Int(9));
        let mut wrong_type = Compound::new();
        wrong_type.insert(KEY_PART_STATE.into(), Tag::Int(3));
        parts.insert(
            KEY_PARTS.into(),
            Tag::List(vec![
                Tag::Compound(bad_part),
                Tag::Compound(wrong_type),
                Tag::Int(5),
                Tag::Compound(part),
            ]),
        );
        parts.insert(KEY_MOTION.into(), Tag::Int(1));
        parts.insert(KEY_ANIMATION_SPEED.into(), Tag::Double(1.5f64.to_bits()));
        let decoded = decode_render_state(&Tag::Compound(parts))
            .expect("decode tolerante")
            .expect("estado com uma parte valida");
        assert_eq!((decoded.sx, decoded.sy, decoded.sz), (2, 0, 0));
        assert_eq!(decoded.motion, none());
        assert_eq!(decoded.animation_ticks, 0.0);
        assert_eq!(decoded.animation_speed, 1.5);
        assert_eq!(
            decoded.parts,
            vec![MotionRenderPart {
                dx: 1,
                dy: 0,
                dz: 0,
                state: "minecraft:stone".to_string()
            }]
        );

        // Lista de partes vazia/sem partes desenhaveis = None.
        let mut no_parts = Compound::new();
        no_parts.insert(KEY_PARTS.into(), Tag::List(Vec::new()));
        assert_eq!(decode_render_state(&Tag::Compound(no_parts)), Ok(None));

        // MultiblockMotion invalido cai para NONE com warn, sem erro.
        let mut invalid_motion = Compound::new();
        let mut part = Compound::new();
        part.insert(KEY_PART_STATE.into(), Tag::String("minecraft:stone".into()));
        invalid_motion.insert(KEY_PARTS.into(), Tag::List(vec![Tag::Compound(part)]));
        invalid_motion.insert(
            KEY_MOTION.into(),
            Tag::Compound(Compound::new()), // falta id/keys
        );
        let decoded = decode_render_state(&Tag::Compound(invalid_motion))
            .expect("motion invalido e' tolerado")
            .expect("parte presente");
        assert_eq!(decoded.motion, none());
        assert_eq!(decoded.animation_speed, 1.0);
    }

    #[test]
    fn build_cached_block_filters_air_and_collects_properties() {
        let test_blocks = blocks();
        let metadata = FakeMetadata { fail: false };
        let state = BlockStateRecord::new(test_blocks.stone.block(), 1).into();

        assert_eq!(build_cached_block(state, Some(true), &metadata), None);
        assert_eq!(build_cached_block(state, None, &metadata), None);
        let cached = build_cached_block(state, Some(false), &metadata).expect("bloco valido");
        assert_eq!(cached.block, test_blocks.stone.block());
        assert_eq!(
            cached.properties,
            vec![
                ("axis".to_string(), "y".to_string()),
                ("facing".to_string(), "east".to_string())
            ]
        );

        // Estado ordinal 0 nao visita propriedades.
        let plain = BlockStateRecord::new(test_blocks.glass.block(), 0).into();
        let cached = build_cached_block(plain, Some(false), &metadata).expect("bloco valido");
        assert_eq!(cached.block, test_blocks.glass.block());
        assert!(cached.properties.is_empty());

        // Erro nas propriedades descarta a parte.
        let failing = FakeMetadata { fail: true };
        assert_eq!(build_cached_block(state, Some(false), &failing), None);
    }

    #[test]
    fn cache_is_bounded_negative_cached_and_clearable() {
        let _guard = cache_guard();
        let host = FakeRenderHost::new(Ok(None));
        assert!(ensure_cached_block(&host, "minecraft:stone").is_some());
        assert_eq!(host.resolve_calls.load(Ordering::SeqCst), 1);
        // Segunda leitura vem do cache sem consultar o host.
        assert!(ensure_cached_block(&host, "minecraft:stone").is_some());
        assert_eq!(host.resolve_calls.load(Ordering::SeqCst), 1);
        assert!(lookup_cached_block("minecraft:stone").is_some());

        // Cache negativo: desconhecido so chama o host uma vez.
        assert_eq!(ensure_cached_block(&host, "minecraft:unknown"), None);
        assert_eq!(host.resolve_calls.load(Ordering::SeqCst), 2);
        assert!(cache_contains("minecraft:unknown"));
        assert_eq!(ensure_cached_block(&host, "minecraft:unknown"), None);
        assert_eq!(host.resolve_calls.load(Ordering::SeqCst), 2);

        // Limite: ao encher, limpa antes de inserir e nunca passa do maximo.
        for index in 0..(MAX_CACHED_BLOCKS + 16) {
            cache_block(&format!("test:render_cache_{index}"), None);
            assert!(cache_len() <= MAX_CACHED_BLOCKS);
        }
        assert!(cache_len() < MAX_CACHED_BLOCKS);
        assert!(cache_contains(&format!(
            "test:render_cache_{}",
            MAX_CACHED_BLOCKS + 15
        )));
        assert!(!cache_contains("minecraft:stone"));

        clear_caches();
        assert_eq!(cache_len(), 0);
        assert_eq!(lookup_cached_block("minecraft:stone"), None);
    }

    #[test]
    fn modifier_writes_marker_when_absent_or_empty_and_encodes_data() {
        let _guard = cache_guard();
        // Sem anexo => marcador vazio, Ok(()).
        let host = FakeRenderHost::new(Ok(None));
        let mut values = EntityRenderStateValues::default();
        assert_eq!(apply_modifier(&host, entity(7), &mut values), Ok(()));
        assert_eq!(
            values.get(RENDER_STATE_KEY),
            Some(&Tag::Compound(Compound::new()))
        );
        assert_eq!(host.resolve_calls.load(Ordering::SeqCst), 0);

        // Erro de leitura do host => marcador vazio, sem propagar erro.
        let failing = FakeRenderHost::new(Err("boom".to_string()));
        let mut values = EntityRenderStateValues::default();
        assert_eq!(apply_modifier(&failing, entity(8), &mut values), Ok(()));
        assert_eq!(
            values.get(RENDER_STATE_KEY),
            Some(&Tag::Compound(Compound::new()))
        );

        // Anexo com snapshot => estado codificado + blocos resolvidos no cache.
        let host = FakeRenderHost::new(Ok(Some(sample_data())));
        let mut values = EntityRenderStateValues::default();
        assert_eq!(apply_modifier(&host, entity(9), &mut values), Ok(()));
        let tag = values.get(RENDER_STATE_KEY).expect("valor gravado");
        let decoded = decode_render_state(tag)
            .expect("decode")
            .expect("estado presente");
        assert_eq!(decoded.parts.len(), 2);
        assert_eq!(decoded.animation_ticks, 5.0);
        assert_eq!(decoded.animation_speed, 2.0);
        assert_eq!(host.resolve_calls.load(Ordering::SeqCst), 2);
        assert!(lookup_cached_block("minecraft:stone").is_some());
        assert!(lookup_cached_block("minecraft:glass").is_some());
        assert_eq!(lookup_cached_block("minecraft:stone").unwrap().properties.len(), 2);
    }

    #[test]
    fn renderer_draws_nothing_without_values_or_with_empty_marker() {
        let mut draw = RecordingDraw::new(true);
        // Sem valor.
        let values = EntityRenderStateValues::default();
        assert_eq!(draw_render_state_values(&values, 0.5, &mut draw), Ok(0));
        // Marcador vazio.
        let mut values = EntityRenderStateValues::default();
        values.set(RENDER_STATE_KEY, encode_render_state(None));
        assert_eq!(draw_render_state_values(&values, 0.5, &mut draw), Ok(0));
        // Tipo errado.
        let mut values = EntityRenderStateValues::default();
        values.set(RENDER_STATE_KEY, Tag::Int(1));
        assert_eq!(draw_render_state_values(&values, 0.5, &mut draw), Ok(0));
        assert!(draw.events.is_empty());

        // Estado sem partes tambem nao desenha.
        let mut state = sample_state();
        state.parts.clear();
        let mut lookup = |_state: &str| Option::<CachedBlock>::None;
        assert_eq!(draw_motion_with(&state, 0.5, &mut lookup, &mut draw), 0);
        assert!(draw.events.is_empty());
    }

    #[test]
    fn renderer_draws_transform_lights_and_blocks_in_order() {
        let _guard = cache_guard();
        let test_blocks = blocks();
        let state = sample_state();
        let other = MotionRenderPart {
            dx: 3,
            dy: 0,
            dz: 5,
            state: "test:render_missing".to_string(),
        };
        let mut state_with_uncached = state.clone();
        state_with_uncached.parts.push(other);

        let stone = CachedBlock {
            block: test_blocks.stone.block(),
            properties: vec![("axis".to_string(), "x".to_string())],
        };
        let glass = CachedBlock {
            block: test_blocks.glass.block(),
            properties: Vec::new(),
        };
        let mut lookup = |name: &str| match name {
            "minecraft:stone" => Some(stone.clone()),
            "minecraft:glass" => Some(glass.clone()),
            _ => None,
        };
        let mut draw = RecordingDraw::new(true);
        let drawn = draw_motion_with(&state_with_uncached, 0.5, &mut lookup, &mut draw);
        assert_eq!(drawn, 2);

        let transform = sample_render_transform(&state, 0.5);
        assert_close(transform.offset, [6.0, 1.2, -2.4]);
        assert_close(transform.rotation, [54.0, 108.0, -27.0]);
        assert_close(transform.pivot, [0.0, 1.0, 0.0]);
        assert_eq!(FULL_BRIGHT_LIGHT, 0xF0F0);

        let expected = vec![
            Event::Push,
            Event::Light(FULL_BRIGHT_LIGHT),
            Event::Translate([q(6.0), q(1.2), q(-2.4)]),
            Event::Translate([q(0.0), q(1.0), q(0.0)]),
            Event::Rotate(0, q(54.0)),
            Event::Rotate(1, q(108.0)),
            Event::Rotate(2, q(-27.0)),
            Event::Translate([q(0.0), q(-1.0), q(0.0)]),
            // Parte 0: (0 - 2, 0, 0 - 3) = (-2, 0, -3).
            Event::Push,
            Event::Translate([q(-2.0), q(0.0), q(-3.0)]),
            Event::Block(
                test_blocks.stone.block(),
                vec![("axis".to_string(), "x".to_string())],
            ),
            Event::Pop,
            // Parte 1: (1 - 2, 1, 2 - 3) = (-1, 1, -1).
            Event::Push,
            Event::Translate([q(-1.0), q(1.0), q(-1.0)]),
            Event::Block(test_blocks.glass.block(), Vec::new()),
            Event::Pop,
            // Parte sem cache e' pulada sem push/pop.
            Event::Pop,
        ];
        assert_eq!(draw.events, expected);
    }

    #[test]
    fn renderer_skips_rejected_blocks_and_counts_only_accepted() {
        let test_blocks = blocks();
        let state = sample_state();
        let stone = CachedBlock {
            block: test_blocks.stone.block(),
            properties: Vec::new(),
        };
        let glass = CachedBlock {
            block: test_blocks.glass.block(),
            properties: Vec::new(),
        };
        let mut lookup = |name: &str| match name {
            "minecraft:stone" => Some(stone.clone()),
            "minecraft:glass" => Some(glass.clone()),
            _ => None,
        };
        let mut draw = RecordingDraw::new(false);
        assert_eq!(draw_motion_with(&state, 0.0, &mut lookup, &mut draw), 0);
        let blocks_drawn = draw
            .events
            .iter()
            .filter(|event| matches!(event, Event::Block(..)))
            .count();
        assert_eq!(blocks_drawn, 2);
        let pushes = draw
            .events
            .iter()
            .filter(|event| matches!(event, Event::Push))
            .count();
        let pops = draw
            .events
            .iter()
            .filter(|event| matches!(event, Event::Pop))
            .count();
        // 1 push externo + 2 por parte = 3; pops balanceiam.
        assert_eq!((pushes, pops), (3, 3));
        assert_eq!(draw.events.first(), Some(&Event::Push));
        assert_eq!(draw.events.last(), Some(&Event::Pop));
    }

    struct RecordingModifiers {
        registered: Vec<(String, Arc<dyn EntityRenderStateModifier>)>,
    }

    impl EntityRenderStateModifiers for RecordingModifiers {
        fn register(&mut self, entity_type: String, modifier: Arc<dyn EntityRenderStateModifier>) {
            self.registered.push((entity_type, modifier));
        }
    }

    struct RecordingRenderers {
        registered: Vec<(String, Arc<dyn EntityRenderer>)>,
    }

    impl EntityRenderers for RecordingRenderers {
        fn register(&mut self, entity_type: String, renderer: Arc<dyn EntityRenderer>) {
            self.registered.push((entity_type, renderer));
        }
    }

    #[test]
    fn hooks_register_modifier_and_renderer_for_motion_entity() {
        let mut renderers = RecordingRenderers {
            registered: Vec::new(),
        };
        register_renderers(&mut renderers);
        assert_eq!(renderers.registered.len(), 1);
        assert_eq!(renderers.registered[0].0, MOTION_ENTITY_ID);
        assert_eq!(MOTION_ENTITY_ID, "infinity_nexus_multiblock:multiblock_motion");

        let mut modifiers = RecordingModifiers {
            registered: Vec::new(),
        };
        register_modifiers(&mut modifiers);
        assert_eq!(modifiers.registered.len(), 1);
        assert_eq!(modifiers.registered[0].0, MOTION_ENTITY_ID);

        // O modificador registrado e' o MotionStateModifier (via apply_modifier
        // equivalente); o renderer aceita um estado vazio sem erro.
        assert_eq!(RENDER_STATE_KEY, "infinity_nexus_multiblock:motion");
    }

    fn static_state(parts: Vec<MotionRenderPart>) -> MotionRenderState {
        MotionRenderState {
            sx: 2,
            sy: 1,
            sz: 2,
            motion: MultiblockMotion {
                id: "m".to_string(),
                keys: vec!['A'],
                preserve_nbt: false,
                damage_entities: false,
                damage: 0.0,
                damage_interval: 10,
                damage_source: "minecraft:generic".to_string(),
                animation: MotionAnimation {
                    loop_: true,
                    duration: 200,
                    keyframes: vec![Keyframe {
                        time: 0,
                        offset: [0.0, 0.0, 0.0],
                        rotation: [0.0, 0.0, 0.0],
                        easing: None,
                    }],
                    easing: Easing::Linear,
                    pivot: None,
                    fill_speed: false,
                },
            },
            animation_ticks: 0.0,
            animation_speed: 1.0,
            parts,
        }
    }

    #[test]
    fn fallback_colors_map_rgba_and_shade() {
        assert_eq!(
            fallback_color_from_rgba([0, 0, 0, 0], 0xE0),
            FALLBACK_DEFAULT_COLOR
        );
        assert_eq!(
            fallback_color_from_rgba([0x80, 0x40, 0x20, 0xFF], 0xE0),
            0xE0804020
        );
        assert_eq!(shade_fallback_color(0xE0804020, 1.0), 0xE0804020);
        assert_eq!(shade_fallback_color(0xE0804020, 0.5), 0xE0402010);
        assert_eq!(shade_fallback_color(0xE0804020, 0.0), 0xE0000000);
    }

    #[test]
    fn fallback_local_to_world_samples_offset_pivot_and_rotation() {
        // Sem rotacao/pivot: translacao direta (entity_pos + offset + ponto).
        let identity = SampledRenderTransform {
            offset: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0],
            pivot: [0.0, 0.0, 0.0],
        };
        let point = fallback_local_to_world([10.0, 20.0, 30.0], [1.0, 2.0, 3.0], [0.5, 0.0, 0.0], &identity);
        assert_close(
            [point[0] as f32, point[1] as f32, point[2] as f32],
            [11.5, 22.0, 33.0],
        );

        // offset + pivot: relativo = part_local + point - pivot; Ry(90):
        // (x, z) -> (z, -x).
        let rotated = SampledRenderTransform {
            offset: [1.0, 0.0, -1.0],
            rotation: [0.0, 90.0, 0.0],
            pivot: [2.0, 1.0, 3.0],
        };
        let world = fallback_local_to_world([10.0, 20.0, 30.0], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0], &rotated);
        // relativo = (-2, -1, -3) -> rotacionado (-3, -1, 2).
        assert_close(
            [world[0] as f32, world[1] as f32, world[2] as f32],
            [10.0, 20.0, 34.0],
        );
    }

    #[test]
    fn fallback_part_quads_builds_six_shaded_faces_and_skips_unresolved() {
        let state = static_state(vec![
            MotionRenderPart {
                dx: 1,
                dy: 0,
                dz: 1,
                state: "minecraft:stone".to_string(),
            },
            MotionRenderPart {
                dx: 0,
                dy: 0,
                dz: 0,
                state: "minecraft:air".to_string(),
            },
        ]);
        let mut seen = Vec::new();
        let mut color_of = |name: &str| -> Option<u32> {
            seen.push(name.to_string());
            if name == "minecraft:stone" {
                Some(0xE0804020)
            } else {
                None
            }
        };
        let quads = fallback_part_quads(&state, [10.0, 20.0, 30.0], 0.0, &mut color_of);
        assert_eq!(seen, vec!["minecraft:stone".to_string(), "minecraft:air".to_string()]);
        assert_eq!(quads.len(), 6);
        for (index, quad) in quads.iter().enumerate() {
            assert_eq!(quad.depth, WorldDepth::Tested);
            assert_eq!(
                quad.color,
                shade_fallback_color(0xE0804020, FALLBACK_FACE_SHADES[index])
            );
            for corner in quad.corners {
                for axis in 0..3 {
                    let base = [10.0, 20.0, 30.0][axis];
                    assert!(corner[axis] >= base && corner[axis] <= base + 1.0);
                }
            }
        }
        // Face de baixo e de cima comecam na base e no topo do cubo unitario.
        assert_eq!(quads[0].corners[0], [10.0, 20.0, 30.0]);
        assert_eq!(quads[1].corners[0], [10.0, 21.0, 30.0]);

        // Sem partes desenhaveis nao gera quads.
        let empty = static_state(Vec::new());
        let mut none = |_: &str| Some(0xFFFFFFFF);
        assert!(fallback_part_quads(&empty, [0.0; 3], 0.0, &mut none).is_empty());
    }

    #[test]
    fn opaque_heuristic_classifies_vanilla_and_modded_blocks() {
        for opaque in [
            "minecraft:stone",
            "minecraft:crying_obsidian",
            "minecraft:oak_planks",
            "minecraft:purple_glazed_terracotta[axis=x]",
            "somemod:reactor_casing",
            "somemod:block[state=on]",
        ] {
            assert!(is_full_opaque_state(opaque), "{opaque} deveria ser opaco");
        }
        for see_through in [
            "minecraft:air",
            "minecraft:cave_air",
            "minecraft:void_air",
            "minecraft:structure_void",
            "minecraft:glass",
            "minecraft:tinted_glass",
            "minecraft:glass_pane",
            "minecraft:oak_leaves",
            "minecraft:water[level=0]",
            "minecraft:lava",
            "minecraft:oak_slab[type=bottom]",
            "minecraft:oak_stairs[facing=north]",
            "minecraft:oak_fence",
            "minecraft:oak_fence_gate",
            "minecraft:oak_door",
            "minecraft:oak_trapdoor",
            "minecraft:oak_sign",
            "minecraft:wall_torch",
            "minecraft:redstone_wire",
        ] {
            assert!(
                !is_full_opaque_state(see_through),
                "{see_through} nao deveria ser opaco"
            );
        }
    }

    #[test]
    fn rotation_matrix_matches_axis_order_of_rotate_euler_xyz() {
        let vectors = [
            [1.0, 2.0, 3.0],
            [-0.5, 4.25, -2.0],
            [0.0, 0.0, 1.0],
            [-3.5, 0.0, 7.25],
        ];
        let rotations = [
            [0.0, 0.0, 0.0],
            [30.0, 0.0, 0.0],
            [0.0, 45.0, 0.0],
            [0.0, 0.0, 60.0],
            [35.0, -70.0, 123.0],
            [90.0, 180.0, -45.0],
        ];
        for rotation in rotations {
            let matrix = RotationMatrix::from_euler(rotation);
            for v in vectors {
                let actual = matrix.apply(v);
                let expected = rotate_euler_xyz(v, rotation);
                for axis in 0..3 {
                    assert!(
                        (actual[axis] - expected[axis]).abs() < 1e-9,
                        "rot {rotation:?} v {v:?} eixo {axis}: {actual:?} != {expected:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn cached_mesh_transform_matches_fallback_local_to_world() {
        let state = sample_state();
        let color_of_part = |name: &str| -> Option<u32> {
            match name {
                "minecraft:stone" => Some(0xE0804020),
                "minecraft:glass" => Some(0xE04080C0),
                _ => None,
            }
        };
        let mut color = color_of_part;
        let quads = fallback_part_quads(&state, [10.0, 20.0, 30.0], 0.25, &mut color);
        assert_eq!(quads.len(), 12);

        let transform = sample_render_transform(&state, 0.25);
        let mut expected_quads = Vec::new();
        for part in &state.parts {
            let base = color_of_part(&part.state).expect("cor da parte");
            let local = part_local_position(part, state.sx, state.sz);
            for (face, corners) in FALLBACK_FACE_CORNERS.iter().enumerate() {
                let world = corners.map(|corner| {
                    fallback_local_to_world([10.0, 20.0, 30.0], local, corner, &transform)
                });
                expected_quads.push((
                    world,
                    shade_fallback_color(base, FALLBACK_FACE_SHADES[face]),
                ));
            }
        }
        assert_eq!(quads.len(), expected_quads.len());
        for (quad, (corners, color)) in quads.iter().zip(&expected_quads) {
            assert_eq!(quad.color, *color);
            for index in 0..4 {
                for axis in 0..3 {
                    assert!(
                        (quad.corners[index][axis] - corners[index][axis]).abs() < 1e-9,
                        "quad corners divergiram: {:?} != {:?}",
                        quad.corners,
                        corners
                    );
                }
            }
        }
    }

    fn parts_state(parts: &[(i32, i32, i32, &str)]) -> MotionRenderState {
        static_state(
            parts
                .iter()
                .map(|&(dx, dy, dz, state)| MotionRenderPart {
                    dx,
                    dy,
                    dz,
                    state: state.to_string(),
                })
                .collect(),
        )
    }

    #[test]
    fn local_mesh_culls_hidden_faces_like_java() {
        let mut color = |state: &str| match state {
            "minecraft:air" => None,
            "minecraft:stone" => Some(0xE0804020),
            "minecraft:glass" => Some(0xE04080C0),
            _ => Some(0xE0A0B0C0),
        };
        let mut mesh = |state: &MotionRenderState| build_local_mesh(state, &mut color);

        // Pedra + pedra: 12 faces - 2 internas = 10 expostas, fundidas em 6
        // retangulos (um por direcao; as faces +x/-x ficam 1x1, as demais 2x1).
        let two_stone = parts_state(&[
            (0, 0, 0, "minecraft:stone"),
            (1, 0, 0, "minecraft:stone"),
        ]);
        let quads = mesh(&two_stone);
        assert_eq!(quads.len(), 6);

        // Vidro + vidro: mesmo bloco (`skipRendering`) culla as duas faces
        // internas; mesmas 6 faces externas fundidas.
        let two_glass = parts_state(&[
            (0, 0, 0, "minecraft:glass"),
            (1, 0, 0, "minecraft:glass"),
        ]);
        assert_eq!(mesh(&two_glass).len(), 6);

        // Pedra + vidro: so a face do vidro contra a pedra some (a da pedra
        // contra o vidro translucido continua) = 11 faces; cores diferentes
        // nao fundem, entao continuam 11 quads.
        let stone_glass = parts_state(&[
            (0, 0, 0, "minecraft:stone"),
            (1, 0, 0, "minecraft:glass"),
        ]);
        assert_eq!(mesh(&stone_glass).len(), 11);

        // Cubo 2x2x2 de pedra: 24 faces expostas fundidas em 6 quads.
        let mut cube_parts = Vec::new();
        for x in 0..2 {
            for y in 0..2 {
                for z in 0..2 {
                    cube_parts.push((x, y, z, "minecraft:stone"));
                }
            }
        }
        let cube = parts_state(&cube_parts);
        assert_eq!(mesh(&cube).len(), 6);

        // Ar (nao desenhavel) nao ocupa a celula vizinha.
        let stone_air = parts_state(&[
            (0, 0, 0, "minecraft:stone"),
            (1, 0, 0, "minecraft:air"),
        ]);
        assert_eq!(mesh(&stone_air).len(), 6);

        // Volume solido 16x16x16 (4096 partes, porte parecido com o reactor):
        // so a superficie externa sobrevive e cada face vira um retangulo
        // 16x16 -> 6 quads (eram 1536 faces unitarias).
        let mut solid = Vec::new();
        for x in 0..16 {
            for y in 0..16 {
                for z in 0..16 {
                    solid.push((x, y, z, "minecraft:crying_obsidian"));
                }
            }
        }
        let solid = parts_state(&solid);
        assert_eq!(mesh(&solid).len(), 6);
    }

    #[test]
    fn local_mesh_greedy_rectangles_cover_the_same_local_area() {
        // Camada 2x1 de pedra + uma celula de vidro ao lado: a face de cima
        // (face 1) da pedra vira um retangulo 2x1 e a do vidro fica 1x1.
        let state = parts_state(&[
            (0, 0, 0, "minecraft:stone"),
            (1, 0, 0, "minecraft:stone"),
            (2, 0, 0, "minecraft:glass"),
        ]);
        // sx=0/1? static_state usa dims 4,2,6 do sample. Base x = -2.
        let mut color = |name: &str| match name {
            "minecraft:stone" => Some(0xE0804020),
            "minecraft:glass" => Some(0xE04080C0),
            _ => None,
        };
        let mesh = build_local_mesh(&state, &mut color);
        let top: Vec<&LocalQuad> = mesh
            .iter()
            .filter(|quad| quad.normal == [0.0, 1.0, 0.0])
            .collect();
        assert_eq!(top.len(), 2);
        let stone_top = top
            .iter()
            .find(|quad| quad.color == shade_fallback_color(0xE0804020, 1.0))
            .expect("topo da pedra");
        let xs: Vec<f64> = stone_top.corners.iter().map(|corner| corner[0]).collect();
        let zs: Vec<f64> = stone_top.corners.iter().map(|corner| corner[2]).collect();
        // `static_state` tem sx=2, sz=2 -> base local (-1, 0, -1): pedra em
        // dx 0..2 ocupa x local -1..1 e dz 0 ocupa z local -1..0.
        assert_eq!(xs.iter().cloned().fold(f64::INFINITY, f64::min), -1.0);
        assert_eq!(xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max), 1.0);
        assert_eq!(zs.iter().cloned().fold(f64::INFINITY, f64::min), -1.0);
        assert_eq!(zs.iter().cloned().fold(f64::NEG_INFINITY, f64::max), 0.0);
        assert_eq!(
            stone_top.center,
            [0.0, 1.0, -0.5],
            "centro do retangulo fundido"
        );
        // A area total coberta pelas faces de topo e' a mesma de 3 celulas
        // unitarias (3.0) e as faces internas entre pedras sumiram.
        let total_top_area: f64 = top
            .iter()
            .map(|quad| {
                let w = (quad.corners[2][0] - quad.corners[0][0]).abs();
                let d = (quad.corners[2][2] - quad.corners[0][2]).abs();
                w * d
            })
            .sum();
        assert_eq!(total_top_area, 3.0);
    }

    #[test]
    fn local_mesh_cache_reuses_snapshot_and_invalidates_on_clear_and_lru() {
        let _guard = cache_guard();
        let host = FakeRenderHost::new(Ok(None));
        let state = static_state(vec![MotionRenderPart {
            dx: 0,
            dy: 0,
            dz: 0,
            state: "minecraft:stone".to_string(),
        }]);
        let hash = snapshot_parts_hash(&state);

        let first = cached_local_mesh(&host, 1, &state, hash);
        assert_eq!(first.len(), 6);
        assert_eq!(host.resolve_calls.load(Ordering::SeqCst), 1);
        let second = cached_local_mesh(&host, 1, &state, hash);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(host.resolve_calls.load(Ordering::SeqCst), 1);

        // `clear_caches` incrementa o epoch e forca reconstrucao.
        clear_caches();
        let third = cached_local_mesh(&host, 1, &state, hash);
        assert!(!Arc::ptr_eq(&first, &third));
        assert_eq!(host.resolve_calls.load(Ordering::SeqCst), 2);

        // LRU de 16: a 17a entidade despeja a mais antiga (id 1).
        for id in 2..=(MAX_CACHED_MESHES as u32 + 1) {
            let mesh = cached_local_mesh(&host, id, &state, hash);
            assert_eq!(mesh.len(), 6);
        }
        assert_eq!(lock_meshes().entries.len(), MAX_CACHED_MESHES);
        let rebuilt = cached_local_mesh(&host, 1, &state, hash);
        assert!(!Arc::ptr_eq(&third, &rebuilt));
        assert_eq!(lock_meshes().entries.len(), MAX_CACHED_MESHES);
    }

    #[test]
    fn refresh_client_motions_updates_in_place_and_removes_vanished_entities() {
        let _guard = cache_guard();
        let mut data = sample_data();
        data.start_time = 7;
        let id = data_structural_identity(&data);
        let animation = MotionAnimationState {
            animation_ticks: 10.0,
            animation_speed: 1.0,
            identity: id,
        };
        let mut map = HashMap::new();
        refresh_client_motions_from(
            &mut map,
            std::iter::once((entity(3), &data, animation)),
        );
        let entry = map.get(&3).expect("entrada criada");
        assert_eq!(entry.animation_ticks, 11.0);
        assert_eq!(entry.animation_speed, 1.0);
        assert_eq!(entry.identity_hash, id);
        assert_eq!(entry.entity, entity(3));
        let snapshot_ptr = Arc::as_ptr(&entry.state);
        let snapshot_hash = entry.snapshot_hash;

        // Mesmo snapshot: atualiza in-place, sem clonar partes nem recriar Arc.
        let nearby = MotionAnimationState {
            animation_ticks: 10.5,
            animation_speed: 1.0,
            identity: id,
        };
        refresh_client_motions_from(
            &mut map,
            std::iter::once((entity(3), &data, nearby)),
        );
        let entry = map.get(&3).expect("entrada mantida");
        assert_eq!(entry.animation_ticks, 12.0);
        assert_eq!(Arc::as_ptr(&entry.state), snapshot_ptr);
        assert_eq!(entry.snapshot_hash, snapshot_hash);

        // Defasagem > 4.0 ressincroniza (30 + 1).
        let far = MotionAnimationState {
            animation_ticks: 30.0,
            animation_speed: 1.0,
            identity: id,
        };
        refresh_client_motions_from(
            &mut map,
            std::iter::once((entity(3), &data, far)),
        );
        assert_eq!(map.get(&3).expect("entrada").animation_ticks, 31.0);
        assert_eq!(Arc::as_ptr(&map.get(&3).expect("entrada").state), snapshot_ptr);

        // Entidade some do batch: sai do mapa.
        refresh_client_motions_from(&mut map, std::iter::empty());
        assert!(map.is_empty());

        // Reconfigure (`start_time`): recria snapshot e reinicia no sync.
        refresh_client_motions_from(
            &mut map,
            std::iter::once((entity(3), &data, animation)),
        );
        let old_ptr = Arc::as_ptr(&map.get(&3).expect("entrada").state);
        let mut reconfigured = data.clone();
        reconfigured.start_time = 8;
        let new_animation = MotionAnimationState {
            identity: data_structural_identity(&reconfigured),
            ..animation
        };
        refresh_client_motions_from(
            &mut map,
            std::iter::once((entity(3), &reconfigured, new_animation)),
        );
        let entry = map.get(&3).expect("entrada recriada");
        assert_eq!(entry.animation_ticks, 11.0);
        assert_eq!(entry.identity_hash, new_animation.identity);
        assert_ne!(Arc::as_ptr(&entry.state), old_ptr);
    }

    #[test]
    fn apply_client_animations_skips_full_read_unless_identity_changes() {
        let _guard = cache_guard();
        let mut data = sample_data();
        data.start_time = 7;
        let id = data_structural_identity(&data);
        let mut map = HashMap::new();
        refresh_client_motions_from(
            &mut map,
            std::iter::once((
                entity(3),
                &data,
                MotionAnimationState {
                    animation_ticks: 10.0,
                    animation_speed: 1.0,
                    identity: id,
                },
            )),
        );
        let snapshot_ptr = Arc::as_ptr(&map.get(&3).expect("entrada").state);

        // Mesma identidade no anexo leve: avanca in-place, sem pedir o anexo
        // completo (Parts).
        let rows = vec![(
            entity(3),
            MotionAnimationState {
                animation_ticks: 11.0,
                animation_speed: 1.0,
                identity: id,
            },
        )];
        let needs_full = apply_client_animations(&mut map, &rows, true);
        assert!(needs_full.is_empty());
        let entry = map.get(&3).expect("entrada mantida");
        assert_eq!(entry.animation_ticks, 12.0);
        assert_eq!(Arc::as_ptr(&entry.state), snapshot_ptr);

        // Outra identidade (`configure`) ou anexo legado (identidade 0) pedem
        // a leitura unica do anexo completo.
        let reconfigured = MotionAnimationState {
            animation_ticks: 0.0,
            animation_speed: 1.0,
            identity: id.wrapping_add(1),
        };
        let rows = vec![(entity(3), reconfigured)];
        let needs_full = apply_client_animations(&mut map, &rows, true);
        assert_eq!(needs_full.len(), 1);
        assert_eq!(needs_full[0].0, entity(3));
        assert_eq!(needs_full[0].1, reconfigured);
        assert!(map.is_empty(), "entrada com identidade antiga sai do mapa");

        // Id novo sem entrada em cache tambem vai para a leitura unica.
        let fresh = MotionAnimationState {
            animation_ticks: 0.0,
            animation_speed: 1.0,
            identity: 0,
        };
        let needs_full = apply_client_animations(
            &mut map,
            &[(entity(4), fresh)],
            false,
        );
        assert_eq!(needs_full.len(), 1);
        assert_eq!(needs_full[0].0, entity(4));
    }

    #[test]
    fn fallback_face_and_camera_culling_keep_visible_geometry() {
        // Face +Z em z=1: visivel de z=+5 (camera do lado da normal), oculta
        // de z=-5 (atras da face).
        let center = [0.5, 0.5, 1.0];
        assert!(fallback_face_visible([0.0, 0.0, 1.0], center, [0.5, 0.5, 5.0]));
        assert!(!fallback_face_visible([0.0, 0.0, 1.0], center, [0.5, 0.5, -5.0]));

        // Caixa atras do plano traseiro (yaw 0 olha para +Z a partir de z=-50).
        let camera = mod_api::Camera {
            position: [0.0, 0.0, 0.0],
            eye_height: 0.0,
            partial_tick: 0.0,
            yaw: 0.0,
            pitch: 0.0,
            fov_degrees: 70.0,
            near: 0.05,
            far: 300.0,
            view: [0.0; 16],
            projection: [0.0; 16],
            dimension: "minecraft:overworld".to_string(),
        };
        let camera_pos = [0.0, 0.0, 0.0];
        let half = [20.0, 12.0, 20.0];
        // Centro atras do jogador (z = -80) some; centro a frente fica.
        assert!(!fallback_camera_visible(
            Some(&camera),
            camera_pos,
            [0.0, 0.0, -80.0],
            half
        ));
        assert!(fallback_camera_visible(
            Some(&camera),
            camera_pos,
            [0.0, 0.0, 80.0],
            half
        ));
        // Sem camera extra, nada e' descartado.
        assert!(fallback_camera_visible(
            None,
            camera_pos,
            [0.0, 0.0, -80.0],
            half
        ));
        // Alem do far clip + raio da caixa: some.
        assert!(!fallback_camera_visible(
            Some(&camera),
            camera_pos,
            [0.0, 0.0, 400.0],
            half
        ));
    }

    // -----------------------------------------------------------------------
    // 9.62: malha assada texturizada (culling entre partes + draw.quad)
    // -----------------------------------------------------------------------

    fn base_sprite(texture: &str) -> FaceSprite {
        FaceSprite {
            sprite: SpriteRef {
                array: 0,
                layer: 0,
                animated: false,
                cutout: false,
            },
            texture: texture.to_string(),
            rect: [0.0, 0.0, 1.0, 1.0],
            inset: 0.0,
            uv: [0.0, 0.0, 1.0, 0.0, 0.0, 1.0],
            tint: None,
            tint_index: -1,
            translucent: false,
        }
    }

    fn cube_sprites(texture: &str, cutout: bool, translucent: bool) -> BlockSprites {
        let sides: [Vec<FaceSprite>; 6] = std::array::from_fn(|_| {
            let mut face = base_sprite(texture);
            face.sprite.cutout = cutout;
            face.translucent = translucent;
            vec![face]
        });
        BlockSprites {
            sides,
            particle: None,
            cube: true,
        }
    }

    fn baked_part(dx: i32, dy: i32, dz: i32, state: &str) -> MotionRenderPart {
        MotionRenderPart {
            dx,
            dy,
            dz,
            state: state.to_string(),
        }
    }

    #[test]
    fn baked_face_sprite_quad_matches_quad_on_for_cube_sides() {
        let uv_variants = [
            [0.0, 0.0, 1.0, 0.0, 0.0, 1.0],
            [1.0, 0.0, -1.0, 0.0, 0.0, 1.0],
            [0.0, 1.0, 0.0, -1.0, 1.0, 0.0],
            [1.0, 1.0, -1.0, 0.0, 0.0, -1.0],
        ];
        for uv in uv_variants {
            for (side, direction) in Direction::ALL.iter().enumerate() {
                let mut sprite = base_sprite("block/stone");
                sprite.uv = uv;
                let (corners, uv_rect) =
                    face_sprite_quad(&sprite, side).expect("quad da face do cubo");
                let (expected_corners, expected_uv) = sprite
                    .quad_on(*direction, [0.0, 0.0, 0.0], [1.0, 1.0, 1.0])
                    .expect("quad_on do cubo inteiro");
                for corner in 0..4 {
                    for axis in 0..3 {
                        assert!(
                            (corners[corner][axis] - expected_corners[corner][axis]).abs()
                                < 1e-5,
                            "lado {side} canto {corner} eixo {axis}: {:?} != {:?}",
                            corners[corner],
                            expected_corners[corner]
                        );
                    }
                }
                for index in 0..4 {
                    assert!(
                        (uv_rect[index] - expected_uv[index]).abs() < 1e-3,
                        "lado {side} uv {index}: {uv_rect:?} != {expected_uv:?}"
                    );
                }
            }
        }

        // Face parcial com inset (topo de slab em y=0.5) e retangulo parcial
        // no lado oeste (x=0, y 0..0.5, z 0..1).
        let mut top = base_sprite("block/stone_slab_top");
        top.inset = 0.5;
        let (corners, _) = face_sprite_quad(&top, 1).expect("topo do slab");
        for corner in corners {
            assert!((corner[1] - 0.5).abs() < 1e-6);
        }
        assert_eq!(
            corners.iter().map(|c| c[0]).fold(f32::INFINITY, f32::min),
            0.0
        );
        assert_eq!(
            corners.iter().map(|c| c[2]).fold(f32::NEG_INFINITY, f32::max),
            1.0
        );

        let mut side = base_sprite("block/stone_slab_side");
        side.rect = [0.0, 0.0, 1.0, 0.5];
        let (corners, _) = face_sprite_quad(&side, 4).expect("lado do slab");
        for corner in corners {
            assert!(corner[0].abs() < 1e-6);
            assert!(corner[1] >= 0.0 && corner[1] <= 0.5);
            assert!(corner[2] >= 0.0 && corner[2] <= 1.0);
        }
    }

    #[test]
    fn baked_mesh_culls_internal_faces_and_reuses_cache() {
        let _guard = cache_guard();
        let host = FakeRenderHost::new(Ok(None))
            .with_sprite("minecraft:stone", cube_sprites("block/stone", false, false));
        let state = static_state(vec![
            baked_part(0, 0, 0, "minecraft:stone"),
            baked_part(1, 0, 0, "minecraft:stone"),
        ]);
        let hash = snapshot_parts_hash(&state);
        let first = cached_baked_mesh(&host, 1, &state, hash, [0, 0, 0]);
        // 2 cubos = 12 faces - 2 internas = 10 expostas.
        assert_eq!(first.faces.len(), 10);
        assert!(first.fallback.is_empty());
        assert_eq!(first.textures, vec!["block/stone".to_string()]);
        assert_eq!(host.resolve_calls.load(Ordering::SeqCst), 1);
        // Nenhuma face no plano interno x=0.
        for face in &first.faces {
            assert!(!face.corners.iter().all(|corner| corner[0].abs() < 1e-5));
            for corner in &face.corners {
                assert!(corner[0] >= -1.0 - 1e-5 && corner[0] <= 1.0 + 1e-5);
                assert!(corner[1] >= -1e-5 && corner[1] <= 1.0 + 1e-5);
                assert!(corner[2] >= -1.0 - 1e-5 && corner[2] <= 1e-5);
            }
        }
        let second = cached_baked_mesh(&host, 1, &state, hash, [0, 0, 0]);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(host.resolve_calls.load(Ordering::SeqCst), 1);

        // Desenho: mesma pose do draw_motion_with, luz total, 10 quads e nenhum
        // draw.block.
        let transform = SampledRenderTransform {
            offset: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0],
            pivot: [0.0, 0.0, 0.0],
        };
        let mut draw = RecordingDraw::new(true);
        assert_eq!(draw_baked_motion_with(&first, &transform, &mut draw), 10);
        assert_eq!(draw.events.first(), Some(&Event::Push));
        assert_eq!(draw.events.last(), Some(&Event::Pop));
        assert_eq!(
            draw.events
                .iter()
                .filter(|event| matches!(event, Event::Push))
                .count(),
            1
        );
        assert_eq!(
            draw.events
                .iter()
                .filter(|event| matches!(event, Event::Pop))
                .count(),
            1
        );
        assert!(draw.events.contains(&Event::Light(FULL_BRIGHT_LIGHT)));
        assert!(
            !draw
                .events
                .iter()
                .any(|event| matches!(event, Event::Block(..)))
        );
        let quads = draw
            .events
            .iter()
            .filter_map(|event| match event {
                Event::Quad {
                    texture,
                    uv,
                    tint,
                    ..
                } => Some((texture, uv, tint)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(quads.len(), 10);
        for (texture, uv, tint) in quads {
            assert_eq!(texture, "block/stone");
            // `quad_on`/`quad` aceitam o retangulo em qualquer orientacao
            // (aqui u pode vir invertido, 16..0, conforme o giro UV do lado).
            assert_eq!([uv[0].min(uv[2]), uv[1].min(uv[3])], [q(0.0), q(0.0)]);
            assert_eq!([uv[0].max(uv[2]), uv[1].max(uv[3])], [q(16.0), q(16.0)]);
            assert_eq!(*tint, 0xFFFFFF);
        }

        clear_caches();
        let rebuilt = cached_baked_mesh(&host, 1, &state, hash, [0, 0, 0]);
        assert!(!Arc::ptr_eq(&first, &rebuilt));
        assert_eq!(host.resolve_calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn baked_mesh_culls_same_glass_but_keeps_stone_against_glass() {
        let _guard = cache_guard();
        let host = FakeRenderHost::new(Ok(None))
            .with_sprite("minecraft:stone", cube_sprites("block/stone", false, false))
            .with_sprite("minecraft:glass", cube_sprites("block/glass", true, false));
        let stone_glass = static_state(vec![
            baked_part(0, 0, 0, "minecraft:stone"),
            baked_part(1, 0, 0, "minecraft:glass"),
        ]);
        let mesh = cached_baked_mesh(
            &host,
            10,
            &stone_glass,
            snapshot_parts_hash(&stone_glass),
            [0, 0, 0],
        );
        // Pedra->vidro continua (vidro nao e' ocultador opaco); vidro->pedra
        // some: 6 + 5 = 11 faces.
        assert_eq!(mesh.faces.len(), 11);
        assert!(mesh.fallback.is_empty());
        let glass_faces = mesh
            .faces
            .iter()
            .filter(|face| mesh.textures[face.texture as usize] == "block/glass")
            .count();
        let stone_faces = mesh
            .faces
            .iter()
            .filter(|face| mesh.textures[face.texture as usize] == "block/stone")
            .count();
        assert_eq!((stone_faces, glass_faces), (6, 5));

        // Vidro+vidro: mesmo bloco (`skipRendering`) corta as duas faces internas.
        let glass_glass = static_state(vec![
            baked_part(0, 0, 0, "minecraft:glass"),
            baked_part(1, 0, 0, "minecraft:glass"),
        ]);
        let glass_mesh = cached_baked_mesh(
            &host,
            11,
            &glass_glass,
            snapshot_parts_hash(&glass_glass),
            [0, 0, 0],
        );
        assert_eq!(glass_mesh.faces.len(), 10);
        assert!(glass_mesh.fallback.is_empty());

        // Host sem sprites do vidro: vidro cai no fallback `draw.block`.
        let only_stone = FakeRenderHost::new(Ok(None))
            .with_sprite("minecraft:stone", cube_sprites("block/stone", false, false));
        let mixed = cached_baked_mesh(
            &only_stone,
            12,
            &stone_glass,
            snapshot_parts_hash(&stone_glass),
            [0, 0, 0],
        );
        assert_eq!(mixed.faces.len(), 6);
        assert_eq!(mixed.fallback.len(), 1);
        assert_eq!(mixed.fallback[0].local, [0.0, 0.0, -1.0]);
        assert!(mixed.fallback[0].properties.is_empty());
        let transform = SampledRenderTransform {
            offset: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0],
            pivot: [0.0, 0.0, 0.0],
        };
        let mut draw = RecordingDraw::new(true);
        assert_eq!(draw_baked_motion_with(&mixed, &transform, &mut draw), 7);
        assert!(draw.events.contains(&Event::Block(blocks().glass.block(), Vec::new())));
    }

    #[test]
    fn baked_mesh_falls_back_for_non_cube_models_and_applies_tints() {
        let _guard = cache_guard();
        let state = static_state(vec![baked_part(0, 0, 0, "minecraft:stone")]);

        let mut sprites = cube_sprites("block/stone", false, false);
        sprites.cube = false;
        let non_cube = FakeRenderHost::new(Ok(None)).with_sprite("minecraft:stone", sprites);
        let mesh = build_baked_mesh(&non_cube, &state, [0, 0, 0]);
        assert!(mesh.faces.is_empty());
        assert_eq!(mesh.fallback.len(), 1);
        assert_eq!(mesh.fallback[0].block, blocks().stone.block());

        // Face com tint_index resolve pelo host e cai em `TintSource::Fixed`
        // quando o host nao responde; faces sem tint ficam brancas.
        let mut tinted = cube_sprites("block/stone", false, false);
        tinted.sides[1][0].tint_index = 0;
        tinted.sides[1][0].tint = Some(TintSource::Fixed(0x112233));
        let host_tint = FakeRenderHost::new(Ok(None))
            .with_sprite("minecraft:stone", tinted.clone())
            .with_tint(Some(0x336699));
        let mesh = build_baked_mesh(&host_tint, &state, [3, 4, 5]);
        assert_eq!(mesh.faces.len(), 6);
        assert_eq!(host_tint.tint_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            mesh.faces.iter().filter(|face| face.tint == 0x336699).count(),
            1
        );
        assert_eq!(
            mesh.faces.iter().filter(|face| face.tint == 0xFFFFFF).count(),
            5
        );

        let host_fixed = FakeRenderHost::new(Ok(None))
            .with_sprite("minecraft:stone", tinted)
            .with_tint(None);
        let mesh = build_baked_mesh(&host_fixed, &state, [0, 0, 0]);
        assert_eq!(host_fixed.tint_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            mesh.faces.iter().filter(|face| face.tint == 0x112233).count(),
            1
        );
        assert_eq!(
            mesh.faces.iter().filter(|face| face.tint == 0xFFFFFF).count(),
            5
        );

        // Espinhos/folhas (cube=true mas cutout) nao ocultam o vizinho, e a
        // translucidez vai para o fim da lista de faces.
        let leaf_host = FakeRenderHost::new(Ok(None))
            .with_sprite("minecraft:stone", cube_sprites("block/stone", false, false))
            .with_sprite("minecraft:glass", cube_sprites("block/glass", false, true));
        let state_with_translucent = static_state(vec![
            baked_part(0, 0, 0, "minecraft:stone"),
            baked_part(1, 0, 0, "minecraft:glass"),
        ]);
        let mesh = build_baked_mesh(&leaf_host, &state_with_translucent, [0, 0, 0]);
        let last_glass = mesh.faces.iter().rposition(|face| face.translucent);
        let last_opaque = mesh.faces.iter().rposition(|face| !face.translucent);
        assert!(last_glass.is_some() && last_opaque.is_some());
        assert!(last_glass > last_opaque, "translucidos devem ficar por ultimo");
    }

    #[test]
    fn baked_mesh_cache_includes_tint_position_and_rebakes_on_change() {
        let _guard = cache_guard();
        clear_caches();
        let state = static_state(vec![baked_part(0, 0, 0, "minecraft:stone")]);
        let mut tinted = cube_sprites("block/stone", false, false);
        tinted.sides[1][0].tint_index = 0;
        let host = FakeRenderHost::new(Ok(None))
            .with_sprite("minecraft:stone", tinted)
            .with_tint_at([3, 4, 5], 0x112233)
            .with_tint_at([6, 7, 8], 0x445566);
        let hash = snapshot_parts_hash(&state);

        let first = cached_baked_mesh(&host, 9, &state, hash, [3, 4, 5]);
        assert_eq!(
            first
                .faces
                .iter()
                .filter(|face| face.tint == 0x112233)
                .count(),
            1
        );
        let moved = cached_baked_mesh(&host, 9, &state, hash, [6, 7, 8]);
        assert!(!Arc::ptr_eq(&first, &moved));
        assert_eq!(
            moved
                .faces
                .iter()
                .filter(|face| face.tint == 0x445566)
                .count(),
            1
        );
        let again = cached_baked_mesh(&host, 9, &state, hash, [6, 7, 8]);
        assert!(Arc::ptr_eq(&moved, &again));
        assert_eq!(host.tint_calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn client_motion_snapshot_uses_local_entry_without_host_reads() {
        let _guard = cache_guard();
        let mut data = sample_data();
        data.synced_animation_ticks = 5.0;
        let entity_ref = entity(55);
        let animation = animation_state_from_data(&data);
        let entry = ClientMotionEntry::from_synced(&data, entity_ref, animation, false)
            .expect("entrada local");
        lock_client_motions().insert(55, entry);
        let host = FakeHost::new();
        let host_ref: &dyn ClientHost = &host;
        let (state, hash, ticks) =
            client_motion_snapshot(host_ref, 55, 0.5).expect("snapshot local");
        assert_eq!(state.parts.len(), 2);
        assert_eq!(ticks, 5.0 + 0.5 * 2.0);
        assert_eq!(hash, snapshot_parts_hash(&state));
    }
}
