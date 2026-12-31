//! `block/MultiblockMotionController.java` (9.42): captura e restauracao das
//! partes moveis (`captureAll`/`capture`/`restorePartsDirect`) e o estado do
//! controlador de motions por controller BE.
//!
//! O controller Java guarda `Map<String, UUID> motionEntities`, `active` e
//! `activeKeys`. No Horizon o id e' o UUID `u128` da entidade (o mesmo valor
//! de `EntityRef::uuid`), devolvido pelo [`MotionEntitySpawner`]; a entidade
//! real (`multiblock_motion`) e' registrada/criada em `motion_entity`
//! (9.43). A captura em si (snapshot esparso, troca por ar,
//! `restorePartsDirect` no rollback) e' identica a do Java e testada com um
//! mundo/sorvedor fake.
//!
//! Diferenca documentada: `Level.getBlockState` no Java carrega o chunk; no
//! Horizon `block_state` devolve `None` para chunk descarregado. Se qualquer
//! celula da motion nao puder ser lida (ou o estado de ar nao resolver), a
//! captura aborta antes de qualquer escrita (`CaptureOutcome::Unavailable`),
//! em vez de destruir parte da estrutura. Entidades no mundo nunca sao
//! removidas pela captura/restauracao (o Java tambem so troca blocos).

use std::collections::BTreeSet;

use infinity_nexus_core::utils::{compound_get, compound_remove};
use mod_api::{
    BlockState, BlockUpdateFlags, Compound, LevelRef, ServerHost, StructureRotation, Tag,
};

use crate::definitions::types::{rotate_offset, MultiblockDefinition, MultiblockMotion};
use crate::motion::{PartEntry, StructureSnapshot};

/// `MultiblockMotionController.save`: `MotionsActive` (boolean).
pub const KEY_MOTIONS_ACTIVE: &str = "MotionsActive";
/// `MultiblockMotionController.save`: `MotionEntities` (mapa `id -> UUID`).
pub const KEY_MOTION_ENTITIES: &str = "MotionEntities";

/// Formata um UUID como o `UUID.toString()` do Java
/// (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`), usado em `MotionEntities`.
pub fn format_uuid(uuid: u128) -> String {
    let hex = format!("{uuid:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// `UUID.fromString` (forma canonica com hifens); `None` para texto invalido,
/// que o `load` do Java ignora (`IllegalArgumentException`).
pub fn parse_uuid(text: &str) -> Option<u128> {
    let mut groups = text.split('-');
    let lengths = [8usize, 4, 4, 4, 12];
    let mut hex = String::with_capacity(32);
    for length in lengths {
        let group = groups.next()?;
        if group.len() != length || !group.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        hex.push_str(group);
    }
    if groups.next().is_some() {
        return None;
    }
    u128::from_str_radix(&hex, 16).ok()
}

/// Operacoes de mundo da captura/restauracao (`Level` no Java).
pub trait MotionWorld {
    /// `Level.getBlockState(pos)`; `None` para chunk descarregado/fora do
    /// mundo.
    fn block_state(&mut self, pos: [i32; 3]) -> Option<BlockState>;
    /// `Blocks.AIR.defaultBlockState()`.
    fn air_state(&mut self) -> Option<BlockState>;
    /// `Level.getBlockEntity(pos)` -> `BlockEntity.saveWithFullMetadata`;
    /// aqui, os dados sem identidade/posicao (como `BlockEntity.data`).
    fn block_entity_data(&mut self, pos: [i32; 3]) -> Option<Compound>;
    /// `Level.setBlock(pos, state, flags)`; `true` quando mudou.
    fn set_block(&mut self, pos: [i32; 3], state: BlockState, flags: BlockUpdateFlags) -> bool;
    /// Carrega o NBT salvo no block entity do `pos` (apos `set_block`).
    fn restore_block_entity(&mut self, pos: [i32; 3], data: Compound);
}

/// Criacao da entidade de motion (`ModEntities.MOTION_ENTITY...create` +
/// `configure` + `addFreshEntity`). `None` = criacao/adicao falhou: o Java
/// chama `restorePartsDirect` (mesmo fallback aqui).
pub trait MotionEntitySpawner {
    fn spawn(
        &mut self,
        snapshot: &StructureSnapshot,
        origin_min: [i32; 3],
        controller_pos: [i32; 3],
        definition_id: Option<&str>,
        motion: &MultiblockMotion,
    ) -> Option<u128>;
}

/// Host combinado de mundo + criacao de entidade, usado pelo ciclo de vida
/// (`ensureStarted`/`tickStorage`/`stop`). Qualquer tipo que implemente os
/// dois traits recebe a implementacao automatica.
pub trait MotionCaptureHost: MotionWorld + MotionEntitySpawner {}
impl<T: MotionWorld + MotionEntitySpawner + ?Sized> MotionCaptureHost for T {}

/// Operacoes de ciclo de vida sobre as entidades rastreadas:
/// `MultiblockMotionEntity.requestReturn()` (`stop`) e
/// `MultiblockMotionEntity.setAnimationSpeed` (`tickStorage`).
pub trait MotionLifecycleHost: MotionCaptureHost {
    /// `serverLevel.getEntity(uuid) instanceof MultiblockMotionEntity` ->
    /// `entity.requestReturn()` (no-op quando ausente/nao e' motion entity).
    fn request_motion_return(&mut self, uuid: u128);
    /// `serverLevel.getEntity(uuid) instanceof MultiblockMotionEntity` ->
    /// `entity.setAnimationSpeed(speed)` (no-op quando ausente). Devolve
    /// `true` quando havia uma entidade de motion presente (o `instanceof`
    /// do Java), mesmo que o valor nao tenha mudado.
    fn set_motion_animation_speed(&mut self, uuid: u128, speed: f32) -> bool;
}

/// Resultado observavel de [`MotionController::stop`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StopOutcome {
    /// `owner.setChanged()`: `stop` agiu (mapa nao vazio ou `active`).
    pub changed: bool,
    /// UUIDs que receberam (ou devem receber) `requestReturn`, na ordem do
    /// `motionEntities` (`LinkedHashMap`).
    pub returning: Vec<u128>,
}

/// Resultado observavel de [`MotionController::ensure_started`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnsureStartedOutcome {
    /// `owner.setChanged()` (sempre no ramo inativo -> ativo, ou pelo `stop`
    /// interno quando a definicao nao tem motions).
    pub changed: bool,
    /// `active` final.
    pub active: bool,
    /// UUIDs devolvidos pelo `stop` interno (definicao sem motions).
    pub returning: Vec<u128>,
    /// Entidades criadas nesta chamada, na ordem das motions.
    pub captured: Vec<(String, u128)>,
}

/// Estado persistido de motions lido/escrito em NBT (`MotionsActive` +
/// `MotionEntities`), usado por `PendingNbt` para adiar escritas do hook de
/// nivel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MotionNbtState {
    pub active: bool,
    pub entities: Vec<(String, u128)>,
}

/// Resultado observavel de [`MotionController::tick_storage`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TickStorageOutcome {
    /// `owner.setChanged()` causado por `stop`/`ensureStarted`.
    pub changed: bool,
    /// UUIDs devolvidos pelo `stop` (estrutura nao formada ou sem motions).
    pub returning: Vec<u128>,
    /// `(uuid, speed)` aplicados via host, na ordem das motions.
    pub speeds: Vec<(u128, f32)>,
}

/// Dados do controller necessarios para `capture`.
#[derive(Clone, Copy)]
pub struct CaptureContext<'a> {
    pub origin: [i32; 3],
    pub rotation: StructureRotation,
    pub controller_pos: [i32; 3],
    pub definition_id: Option<&'a str>,
    pub definition: &'a MultiblockDefinition,
}

/// Resultado observavel de `capture` (para testes e para o rollback).
#[derive(Clone, Debug, PartialEq)]
pub enum CaptureOutcome {
    /// A motion ja tinha entidade registrada (`motionEntities.containsKey`).
    AlreadyCaptured,
    /// Nenhuma celula do pattern pertence a motion (`positions.isEmpty`).
    NoParts,
    /// Alguma leitura falhou (chunk descarregado/estado de ar ausente):
    /// nada foi escrito no mundo.
    Unavailable,
    /// A entidade nao pode ser criada/adicionada; as partes ja foram
    /// restauradas (`restorePartsDirect`).
    RestoredAfterFailure,
    /// Captura concluida: partes trocadas por ar e entidade registrada.
    Captured {
        entity_id: u128,
        snapshot: StructureSnapshot,
        origin_min: [i32; 3],
    },
}

/// Estado de `MultiblockMotionController` no runtime do controller BE.
#[derive(Clone, Debug, Default)]
pub struct MotionController {
    /// `motionEntities` (`LinkedHashMap<String, UUID>`): pares `(motion id, id
    /// da entidade)` preservando a ordem de insercao.
    motion_entities: Vec<(String, u128)>,
    active: bool,
    active_keys: BTreeSet<char>,
}

impl MotionController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// `activeKeys` (vazio quando inativo).
    pub fn active_keys(&self) -> &BTreeSet<char> {
        &self.active_keys
    }

    /// `motionEntities`.
    pub fn motion_entities(&self) -> &[(String, u128)] {
        &self.motion_entities
    }

    /// Le o estado persistido de motions do NBT (mesma decodificacao do
    /// `load_from_nbt`), para comparar NBT cru vs NBT de trabalho.
    pub fn nbt_state(nbt: &Compound) -> MotionNbtState {
        let loaded = Self::load_from_nbt(nbt, None);
        MotionNbtState {
            active: loaded.active,
            entities: loaded.motion_entities,
        }
    }

    /// Escreve um [`MotionNbtState`] no NBT com a canonicalizacao do `save`
    /// (`MotionsActive` sempre; `MotionEntities` apenas quando nao vazio).
    pub fn apply_nbt_state(nbt: &mut Compound, state: &MotionNbtState) -> bool {
        let controller = MotionController {
            motion_entities: state.entities.clone(),
            active: state.active,
            active_keys: BTreeSet::new(),
        };
        controller.save_to_nbt(nbt)
    }

    /// Id da entidade registrada para a motion, se houver.
    pub fn entity_for(&self, motion_id: &str) -> Option<u128> {
        self.motion_entities
            .iter()
            .find(|(id, _)| id == motion_id)
            .map(|(_, entity)| *entity)
    }

    /// `keysFor(definition)`: chaves ativas apenas quando `active`. Se o load
    /// aconteceu antes de a definicao estar resolvida no registro
    /// (`active_keys` vazio), recupera as chaves pela definicao atual, como o
    /// `keys(definition)` do Java.
    pub fn keys_for(&self, definition: Option<&MultiblockDefinition>) -> BTreeSet<char> {
        if !self.active {
            return BTreeSet::new();
        }
        if self.active_keys.is_empty() {
            Self::keys(definition)
        } else {
            self.active_keys.clone()
        }
    }

    /// `keys(definition)`: todas as chaves de todas as motions, vazio sem
    /// definicao/motions.
    pub fn keys(definition: Option<&MultiblockDefinition>) -> BTreeSet<char> {
        let Some(definition) = definition else {
            return BTreeSet::new();
        };
        let mut keys = BTreeSet::new();
        for motion in &definition.motions {
            keys.extend(motion.keys.iter().copied());
        }
        keys
    }

    /// Marca `active`/`activeKeys` (usado por `ensureStarted`/`load`).
    pub fn set_active(&mut self, active: bool, definition: Option<&MultiblockDefinition>) {
        self.active = active;
        self.active_keys = if active {
            Self::keys(definition)
        } else {
            BTreeSet::new()
        };
    }

    /// Registra a entidade de uma motion (ordem de insercao do LinkedHashMap;
    /// re-registrar o mesmo id substitui o id).
    pub fn track_entity(&mut self, motion_id: &str, entity_id: u128) {
        if let Some((_, existing)) = self
            .motion_entities
            .iter_mut()
            .find(|(id, _)| id == motion_id)
        {
            *existing = entity_id;
        } else {
            self.motion_entities
                .push((motion_id.to_string(), entity_id));
        }
    }

    /// Remove o registro de uma entidade (`onRemoved`); `true` se removeu.
    pub fn untrack_entity(&mut self, motion_id: &str, entity_id: u128) -> bool {
        let before = self.motion_entities.len();
        self.motion_entities
            .retain(|(id, entity)| !(id == motion_id && *entity == entity_id));
        self.motion_entities.len() != before
    }

    /// `MultiblockMotionController.onRemoved`: remove o registro da entidade
    /// (`motionEntities.remove(motion.id(), uuid)`). `true` quando removeu, o
    /// que no Java dispara `owner.setChanged()`.
    pub fn on_removed(&mut self, motion_id: &str, entity_id: u128) -> bool {
        self.untrack_entity(motion_id, entity_id)
    }

    /// `MultiblockMotionController.accepts(entity)`:
    /// definicao do controller e `owner.definitionId` e `entity.definitionId`
    /// presentes, ids iguais, a motion registrada para o UUID da entidade e a
    /// motion existindo na definicao do controller.
    pub fn accepts(
        &self,
        definition: Option<&MultiblockDefinition>,
        owner_definition_id: Option<&str>,
        entity_definition_id: Option<&str>,
        motion_id: &str,
        entity_uuid: u128,
    ) -> bool {
        let Some(definition) = definition else {
            return false;
        };
        let Some(owner_id) = owner_definition_id else {
            return false;
        };
        let Some(entity_id) = entity_definition_id else {
            return false;
        };
        if entity_id != owner_id {
            return false;
        }
        self.entity_for(motion_id) == Some(entity_uuid)
            && definition.motions.iter().any(|motion| motion.id == motion_id)
    }

    /// `MultiblockMotionController.save`: grava `MotionsActive` e, quando ha
    /// motions registradas, `MotionEntities` (`id -> UUID.toString()`). Com o
    /// mapa vazio `MotionEntities` e' removido do NBT (um save Java em saida
    /// nova nao teria a chave). Devolve `true` se o NBT mudou.
    pub fn save_to_nbt(&self, nbt: &mut Compound) -> bool {
        let mut changed = crate::state::set_bool(nbt, KEY_MOTIONS_ACTIVE, self.active);
        if self.motion_entities.is_empty() {
            if compound_remove(nbt, KEY_MOTION_ENTITIES).is_some() {
                changed = true;
            }
        } else {
            let mut entries = Compound::new();
            for (motion_id, uuid) in &self.motion_entities {
                entries.insert(
                    motion_id.as_str().into(),
                    Tag::String(format_uuid(*uuid).as_str().into()),
                );
            }
            let tag = Tag::Compound(entries);
            if compound_get(nbt, KEY_MOTION_ENTITIES) != Some(&tag) {
                nbt.insert(KEY_MOTION_ENTITIES.into(), tag);
                changed = true;
            }
        }
        changed
    }

    /// `MultiblockMotionController.load`: reconstroi o estado a partir do NBT
    /// (`MotionsActive` default `false`). `MotionEntities` e' lido como
    /// `Codec.unboundedMap(Codec.STRING, Codec.STRING)`: qualquer valor
    /// nao-string (ou o proprio campo nao-compound) invalida o mapa inteiro
    /// (vira vazio); UUIDs malformados sao ignorados em silencio. Como no
    /// Java, `activeKeys` recebe `keys(definition)` mesmo quando `active` e'
    /// `false`.
    pub fn load_from_nbt(nbt: &Compound, definition: Option<&MultiblockDefinition>) -> Self {
        let mut motion_entities = Vec::new();
        if let Some(Tag::Compound(entries)) = compound_get(nbt, KEY_MOTION_ENTITIES)
            && entries
                .iter()
                .all(|(_, value)| matches!(value, Tag::String(_)))
        {
            for (key, value) in entries {
                let Tag::String(text) = value else {
                    continue;
                };
                if let Some(uuid) = parse_uuid(&text.to_string_lossy()) {
                    motion_entities.push((key.to_string_lossy(), uuid));
                }
            }
        }
        Self {
            motion_entities,
            active: crate::state::get_bool(nbt, KEY_MOTIONS_ACTIVE),
            active_keys: Self::keys(definition),
        }
    }

    /// `captureAll`: captura cada motion da definicao na ordem.
    pub fn capture_all(
        &mut self,
        world: &mut dyn MotionWorld,
        spawner: &mut dyn MotionEntitySpawner,
        context: &CaptureContext<'_>,
    ) {
        let mut host = SplitHost { world, spawner };
        let _ = self.capture_all_with(&mut host, context);
    }

    /// `captureAll` sobre um host combinado; devolve as entidades criadas na
    /// ordem das motions.
    fn capture_all_with<H: MotionCaptureHost + ?Sized>(
        &mut self,
        host: &mut H,
        context: &CaptureContext<'_>,
    ) -> Vec<(String, u128)> {
        let mut captured = Vec::new();
        for motion in &context.definition.motions {
            if let CaptureOutcome::Captured { entity_id, .. } =
                self.capture_with(host, context, motion)
            {
                captured.push((motion.id.clone(), entity_id));
            }
        }
        captured
    }

    /// `ensureStarted(serverLevel, definition)` (Java 57-76): sem motions ->
    /// `stop()`; ja ativo com mapa vazio -> `captureAll` (sem `setChanged`);
    /// inativo -> ativa, define `activeKeys = keys(definition)`, `captureAll`
    /// e desativa de novo se nada foi capturado; sempre `setChanged` no ramo
    /// inativo -> ativo.
    pub fn ensure_started(
        &mut self,
        host: &mut dyn MotionLifecycleHost,
        context: &CaptureContext<'_>,
    ) -> EnsureStartedOutcome {
        if context.definition.motions.is_empty() {
            let stopped = self.stop(Some(host));
            return EnsureStartedOutcome {
                changed: stopped.changed,
                active: self.active,
                returning: stopped.returning,
                captured: Vec::new(),
            };
        }
        if self.active {
            let captured = if self.motion_entities.is_empty() {
                self.capture_all_with(host, context)
            } else {
                Vec::new()
            };
            return EnsureStartedOutcome {
                changed: false,
                active: true,
                returning: Vec::new(),
                captured,
            };
        }
        self.active = true;
        self.active_keys = Self::keys(Some(context.definition));
        let captured = self.capture_all_with(host, context);
        if self.motion_entities.is_empty() {
            self.active = false;
            self.active_keys.clear();
        }
        EnsureStartedOutcome {
            changed: true,
            active: self.active,
            returning: Vec::new(),
            captured,
        }
    }

    /// `tickStorage(serverLevel, definition)` (Java 78-97): so definicoes
    /// `storage`; estrutura nao formada -> `stop()`; senao `ensureStarted` e
    /// `setAnimationSpeed((float) motion.animation().speedFactor(fill))` para
    /// cada motion rastreada presente no nivel.
    pub fn tick_storage(
        &mut self,
        host: &mut dyn MotionLifecycleHost,
        context: &CaptureContext<'_>,
        formed: bool,
        fill_ratio: f64,
    ) -> TickStorageOutcome {
        let mut outcome = TickStorageOutcome::default();
        if !context.definition.mtype.is_storage() {
            return outcome;
        }
        if !formed {
            let stopped = self.stop(Some(host));
            outcome.changed = stopped.changed;
            outcome.returning = stopped.returning;
            return outcome;
        }
        let started = self.ensure_started(host, context);
        outcome.changed |= started.changed;
        outcome.returning.extend(started.returning);
        for motion in &context.definition.motions {
            let Some(uuid) = self.entity_for(&motion.id) else {
                continue;
            };
            let speed = motion.animation.speed_factor(fill_ratio) as f32;
            if host.set_motion_animation_speed(uuid, speed) {
                outcome.speeds.push((uuid, speed));
            }
        }
        outcome
    }

    /// `stop()` (Java 188-204): no-op quando o mapa esta vazio e inativo;
    /// senao devolve `requestReturn` para cada entidade rastreada (quando ha
    /// host; `None` = `serverLevel == null` ou execucao adiada), limpa o mapa,
    /// zera `active`/`activeKeys` e marca `setChanged`.
    pub fn stop(&mut self, host: Option<&mut dyn MotionLifecycleHost>) -> StopOutcome {
        if self.motion_entities.is_empty() && !self.active {
            return StopOutcome::default();
        }
        let returning: Vec<u128> = self
            .motion_entities
            .iter()
            .map(|(_, uuid)| *uuid)
            .collect();
        if let Some(host) = host {
            for uuid in &returning {
                host.request_motion_return(*uuid);
            }
        }
        self.motion_entities.clear();
        self.active = false;
        self.active_keys.clear();
        StopOutcome {
            changed: true,
            returning,
        }
    }

    /// `capture`: coleta as celulas do pattern cujo simbolo pertence a motion
    /// (ignorando a ancora e a upgradeKey), rotaciona/as offseta pelo
    /// controller, le estado (+ NBT do BE com `preserve_nbt`), troca por ar
    /// com `UPDATE_CLIENTS` e cria a entidade. Se a criacao falhar, restaura
    /// as partes na origem (`restorePartsDirect`).
    pub fn capture(
        &mut self,
        world: &mut dyn MotionWorld,
        spawner: &mut dyn MotionEntitySpawner,
        context: &CaptureContext<'_>,
        motion: &MultiblockMotion,
    ) -> CaptureOutcome {
        let mut host = SplitHost { world, spawner };
        self.capture_with(&mut host, context, motion)
    }

    /// Núcleo de [`MotionController::capture`] sobre um host combinado.
    pub fn capture_with<H: MotionCaptureHost + ?Sized>(
        &mut self,
        host: &mut H,
        context: &CaptureContext<'_>,
        motion: &MultiblockMotion,
    ) -> CaptureOutcome {
        if self.entity_for(&motion.id).is_some() {
            return CaptureOutcome::AlreadyCaptured;
        }
        let pattern = &context.definition.pattern;
        // Fase 1: leitura sem escrita (o Java leria direto e mutaria no
        // mesmo laco; aqui primeiro garantimos que tudo pode ser lido).
        let mut positions: Vec<[i32; 3]> = Vec::new();
        for cell in &pattern.cells {
            if cell.anchor {
                continue;
            }
            if let Some(upgrade_key) = pattern.upgrade_key {
                if cell.symbol == upgrade_key {
                    continue;
                }
            }
            if !motion.keys.contains(&cell.symbol) {
                continue;
            }
            let offset = rotate_offset([cell.x, cell.y, cell.z], context.rotation);
            let pos = [
                context.origin[0] + offset[0],
                context.origin[1] + offset[1],
                context.origin[2] + offset[2],
            ];
            positions.push(pos);
        }
        if positions.is_empty() {
            return CaptureOutcome::NoParts;
        }
        let Some(air) = host.air_state() else {
            return CaptureOutcome::Unavailable;
        };
        let mut states = Vec::with_capacity(positions.len());
        let mut tags = Vec::with_capacity(positions.len());
        for &pos in &positions {
            let Some(state) = host.block_state(pos) else {
                return CaptureOutcome::Unavailable;
            };
            states.push(state);
            let nbt = if motion.preserve_nbt {
                host.block_entity_data(pos)
            } else {
                None
            };
            tags.push(nbt);
        }
        // Caixa delimitadora (`minX..maxX`, etc.) em coordenadas absolutas.
        let mut min = [i32::MAX; 3];
        let mut max = [i32::MIN; 3];
        for pos in &positions {
            for axis in 0..3 {
                min[axis] = min[axis].min(pos[axis]);
                max[axis] = max[axis].max(pos[axis]);
            }
        }
        let sx = max[0] - min[0] + 1;
        let sy = max[1] - min[1] + 1;
        let sz = max[2] - min[2] + 1;
        let mut parts = Vec::with_capacity(positions.len());
        for (index, &pos) in positions.iter().enumerate() {
            parts.push(PartEntry::new(
                pos[0] - min[0],
                pos[1] - min[1],
                pos[2] - min[2],
                states[index],
                tags[index].clone(),
            ));
        }
        // Fase 2: troca por ar com `Block.UPDATE_CLIENTS`.
        let mut cleared = 0usize;
        for &pos in &positions {
            if host.set_block(pos, air, BlockUpdateFlags::CLIENTS) {
                cleared += 1;
            }
        }
        log::debug!(
            "motion capture '{}' at origin {:?} rotation {:?}: cells={} cleared={} first={:?}",
            motion.id,
            context.origin,
            context.rotation,
            positions.len(),
            cleared,
            positions.first()
        );
        let snapshot = StructureSnapshot {
            sx,
            sy,
            sz,
            parts: parts.clone(),
        };
        match host.spawn(
            &snapshot,
            min,
            context.controller_pos,
            context.definition_id,
            motion,
        ) {
            Some(entity_id) => {
                self.track_entity(&motion.id, entity_id);
                CaptureOutcome::Captured {
                    entity_id,
                    snapshot,
                    origin_min: min,
                }
            }
            None => {
                restore_parts_direct(host, min, &parts);
                CaptureOutcome::RestoredAfterFailure
            }
        }
    }
}

/// Adaptador que separa `MotionWorld` e `MotionEntitySpawner` para manter a
/// assinatura original de `capture`/`capture_all` (dois emprestimos mutuos).
struct SplitHost<'a> {
    world: &'a mut dyn MotionWorld,
    spawner: &'a mut dyn MotionEntitySpawner,
}

impl MotionWorld for SplitHost<'_> {
    fn block_state(&mut self, pos: [i32; 3]) -> Option<BlockState> {
        self.world.block_state(pos)
    }

    fn air_state(&mut self) -> Option<BlockState> {
        self.world.air_state()
    }

    fn block_entity_data(&mut self, pos: [i32; 3]) -> Option<Compound> {
        self.world.block_entity_data(pos)
    }

    fn set_block(&mut self, pos: [i32; 3], state: BlockState, flags: BlockUpdateFlags) -> bool {
        self.world.set_block(pos, state, flags)
    }

    fn restore_block_entity(&mut self, pos: [i32; 3], data: Compound) {
        self.world.restore_block_entity(pos, data);
    }
}

impl MotionEntitySpawner for SplitHost<'_> {
    fn spawn(
        &mut self,
        snapshot: &StructureSnapshot,
        origin_min: [i32; 3],
        controller_pos: [i32; 3],
        definition_id: Option<&str>,
        motion: &MultiblockMotion,
    ) -> Option<u128> {
        self.spawner
            .spawn(snapshot, origin_min, controller_pos, definition_id, motion)
    }
}

/// `restorePartsDirect`: devolve cada parte ao `origin_min + (dx,dy,dz)` com
/// `Block.UPDATE_CLIENTS`, recarregando o NBT do BE quando capturado.
pub fn restore_parts_direct<W: MotionWorld + ?Sized>(
    world: &mut W,
    origin_min: [i32; 3],
    parts: &[PartEntry],
) {
    for part in parts {
        let pos = [
            origin_min[0] + part.dx,
            origin_min[1] + part.dy,
            origin_min[2] + part.dz,
        ];
        let _ = world.set_block(pos, part.state, BlockUpdateFlags::CLIENTS);
        if let Some(tag) = &part.nbt {
            world.restore_block_entity(pos, tag.clone());
        }
    }
}

/// Implementacao real de [`MotionWorld`] sobre `ServerHost` + `LevelRef`
/// (usada pela integracao do ciclo de vida na 9.46).
pub struct HostMotionWorld<'a> {
    host: &'a mut dyn ServerHost,
    level: LevelRef,
}

impl<'a> HostMotionWorld<'a> {
    pub fn new(host: &'a mut dyn ServerHost, level: LevelRef) -> Self {
        Self { host, level }
    }
}

impl MotionWorld for HostMotionWorld<'_> {
    fn block_state(&mut self, pos: [i32; 3]) -> Option<BlockState> {
        self.level.block_state(&*self.host, pos)
    }

    fn air_state(&mut self) -> Option<BlockState> {
        self.host.block_state_id("minecraft:air")
    }

    fn block_entity_data(&mut self, pos: [i32; 3]) -> Option<Compound> {
        let entity = self.host.block_entity(self.level, pos)?;
        entity.data(&*self.host)
    }

    fn set_block(&mut self, pos: [i32; 3], state: BlockState, flags: BlockUpdateFlags) -> bool {
        self.level
            .set_block(&mut *self.host, pos, state, flags)
            .unwrap_or(false)
    }

    fn restore_block_entity(&mut self, pos: [i32; 3], data: Compound) {
        if let Some(entity) = self.host.block_entity(self.level, pos) {
            // `replace_data_quiet` faz o `loadWithComponents`/`setChanged`
            // (equivalente ao `BlockEntity.loadStatic` + `setBlockEntity`);
            // o cliente recebe o update pelo `set_block` anterior.
            let _ = entity.replace_data_quiet(&mut *self.host, data);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    use mod_api::BlockKey;

    use super::*;
    use crate::definitions::types::{
        CapabilityPorts, MultiblockModel, MultiblockPattern, MultiblockShape, MultiblockSounds,
        MultiblockTextures, MultiblockType, PatternCell,
    };

    struct TestBlocks {
        air: BlockState,
        stone: BlockState,
        glass: BlockState,
        planks: BlockState,
    }

    fn blocks() -> &'static TestBlocks {
        static TEST_LOCK: Mutex<()> = Mutex::new(());
        static BLOCKS: OnceLock<TestBlocks> = OnceLock::new();
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        BLOCKS.get_or_init(|| {
            use horizon_mod_runtime::block_definitions::BlockDefinition;
            let names = [
                "minecraft:air",
                "minecraft:stone",
                "minecraft:glass",
                "minecraft:oak_planks",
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
                let block: BlockKey =
                    mod_api::__private::block_key(name).unwrap_or_else(|| panic!("{name}"));
                mod_api::BlockStateRecord::new(block, 0).into()
            };
            TestBlocks {
                air: state("minecraft:air"),
                stone: state("minecraft:stone"),
                glass: state("minecraft:glass"),
                planks: state("minecraft:oak_planks"),
            }
        })
    }

    #[derive(Default)]
    struct TestWorld {
        states: HashMap<[i32; 3], BlockState>,
        entities: HashMap<[i32; 3], Compound>,
        writes: Vec<([i32; 3], BlockState, i32)>,
        restored_entities: Vec<([i32; 3], Compound)>,
        missing: Vec<[i32; 3]>,
        no_air: bool,
    }

    impl TestWorld {
        fn set(&mut self, pos: [i32; 3], state: BlockState) {
            self.states.insert(pos, state);
        }

        fn set_be(&mut self, pos: [i32; 3], data: Compound) {
            self.entities.insert(pos, data);
        }
    }

    impl MotionWorld for TestWorld {
        fn block_state(&mut self, pos: [i32; 3]) -> Option<BlockState> {
            if self.missing.contains(&pos) {
                return None;
            }
            self.states.get(&pos).copied()
        }

        fn air_state(&mut self) -> Option<BlockState> {
            if self.no_air {
                None
            } else {
                Some(blocks().air)
            }
        }

        fn block_entity_data(&mut self, pos: [i32; 3]) -> Option<Compound> {
            self.entities.get(&pos).cloned()
        }

        fn set_block(
            &mut self,
            pos: [i32; 3],
            state: BlockState,
            flags: BlockUpdateFlags,
        ) -> bool {
            self.writes.push((pos, state, flags.bits()));
            if self.states.get(&pos) == Some(&state) {
                return false;
            }
            if state == blocks().air {
                self.states.remove(&pos);
                self.entities.remove(&pos);
            } else {
                self.states.insert(pos, state);
            }
            true
        }

        fn restore_block_entity(&mut self, pos: [i32; 3], data: Compound) {
            self.restored_entities.push((pos, data.clone()));
            self.entities.insert(pos, data);
        }
    }

    #[derive(Default)]
    struct TestSpawner {
        next_id: u128,
        fail: bool,
        calls: Vec<(StructureSnapshot, [i32; 3], [i32; 3], Option<String>, String)>,
    }

    impl MotionEntitySpawner for TestSpawner {
        fn spawn(
            &mut self,
            snapshot: &StructureSnapshot,
            origin_min: [i32; 3],
            controller_pos: [i32; 3],
            definition_id: Option<&str>,
            motion: &MultiblockMotion,
        ) -> Option<u128> {
            self.calls.push((
                snapshot.clone(),
                origin_min,
                controller_pos,
                definition_id.map(str::to_string),
                motion.id.clone(),
            ));
            if self.fail {
                return None;
            }
            self.next_id += 1;
            Some(self.next_id)
        }
    }

    fn motion(id: &str, keys: &[char], preserve_nbt: bool) -> MultiblockMotion {
        MultiblockMotion {
            id: id.to_string(),
            keys: keys.to_vec(),
            preserve_nbt,
            damage_entities: false,
            damage: 4.0,
            damage_interval: 10,
            damage_source: "minecraft:generic".to_string(),
            animation: crate::motion::MotionAnimation::none(),
        }
    }

    fn cell(x: i32, y: i32, z: i32, symbol: char, anchor: bool) -> PatternCell {
        PatternCell {
            x,
            y,
            z,
            symbol,
            matcher: None,
            anchor,
        }
    }

    fn definition_with(cells: Vec<PatternCell>, motions: Vec<MultiblockMotion>) -> MultiblockDefinition {
        MultiblockDefinition {
            id: "infinity_nexus_multiblock:test".to_string(),
            schema_version: 1,
            mtype: MultiblockType::Recipe,
            priority: 0,
            tier: 0,
            pattern: MultiblockPattern {
                cells,
                upgrade_cells: Vec::new(),
                anchor_offset: [0, 0, 0],
                anchor: 'C',
                upgrade_key: Some('U'),
                size_x: 3,
                size_y: 2,
                size_z: 3,
            },
            upgrades: Vec::new(),
            motions,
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
            resource_configs: Default::default(),
            resource_tanks: Default::default(),
            recipe: None,
        }
    }

    /// Pattern de 3x2x3 com ancora C, upgrade U e celulas A (motion) e X
    /// (fora da motion).
    fn sample_definition() -> MultiblockDefinition {
        definition_with(
            vec![
                cell(0, 0, 0, 'C', true),
                cell(1, 0, 0, 'A', false),
                cell(2, 1, 0, 'A', false),
                cell(0, 0, 2, 'U', false),
                cell(1, 1, 2, 'X', false),
            ],
            vec![
                motion("arm", &['A'], true),
                motion("lift", &['X'], false),
            ],
        )
    }

    fn context<'a>(definition: &'a MultiblockDefinition) -> CaptureContext<'a> {
        CaptureContext {
            origin: [10, 64, 0],
            rotation: StructureRotation::None,
            controller_pos: [10, 64, 0],
            definition_id: Some("infinity_nexus_multiblock:test"),
            definition,
        }
    }

    fn assert_no_restored_flag(world: &TestWorld) {
        assert!(world.restored_entities.is_empty());
    }

    #[test]
    fn capture_replaces_only_motion_keys_and_builds_snapshot() {
        let b = blocks();
        let definition = sample_definition();
        let arm = &definition.motions[0];
        let mut world = TestWorld::default();
        // Origem (10,64,0); rotacao None.
        world.set([10, 64, 0], b.stone); // ancora, fora
        world.set([11, 64, 0], b.stone); // A
        world.set([12, 65, 0], b.glass); // A
        world.set([10, 64, 2], b.stone); // upgradeKey, fora
        world.set([11, 65, 2], b.planks); // X, fora da motion arm
        let mut nbt = Compound::new();
        nbt.insert("id".into(), mod_api::Tag::String("minecraft:chest".into()));
        world.set_be([12, 65, 0], nbt.clone());

        let mut spawner = TestSpawner::default();
        let mut controller = MotionController::new();
        let outcome = controller.capture(&mut world, &mut spawner, &context(&definition), arm);

        let CaptureOutcome::Captured {
            entity_id,
            snapshot,
            origin_min,
        } = outcome
        else {
            panic!("captura deveria concluir: {outcome:?}");
        };
        assert_eq!(entity_id, 1);
        assert_eq!(origin_min, [11, 64, 0]);
        assert_eq!((snapshot.sx, snapshot.sy, snapshot.sz), (2, 2, 1));
        assert_eq!(snapshot.parts.len(), 2);
        // Parte [11,64,0] -> (0,0,0); parte [12,65,0] -> (1,1,0).
        let first = &snapshot.parts[0];
        assert_eq!((first.dx, first.dy, first.dz), (0, 0, 0));
        assert_eq!(first.state, b.stone);
        assert!(first.nbt.is_none());
        let second = &snapshot.parts[1];
        assert_eq!((second.dx, second.dy, second.dz), (1, 1, 0));
        assert_eq!(second.state, b.glass);
        assert_eq!(second.nbt.as_ref(), Some(&nbt));

        // Escritas: apenas as duas celulas da motion viram ar, com UPDATE_CLIENTS (2).
        assert_eq!(
            world.writes,
            vec![
                ([11, 64, 0], b.air, 2),
                ([12, 65, 0], b.air, 2),
            ]
        );
        assert!(!world.states.contains_key(&[11, 64, 0]));
        assert!(!world.states.contains_key(&[12, 65, 0]));
        assert!(!world.entities.contains_key(&[12, 65, 0]));
        // Ancora, upgrade e outras chaves ficam intactas.
        assert_eq!(world.states.get(&[10, 64, 0]), Some(&b.stone));
        assert_eq!(world.states.get(&[10, 64, 2]), Some(&b.stone));
        assert_eq!(world.states.get(&[11, 65, 2]), Some(&b.planks));

        // Spawner recebeu snapshot, origem minima, pos do controller, id e motion.
        assert_eq!(spawner.calls.len(), 1);
        let (call_snapshot, call_min, call_controller, call_def, call_motion) = &spawner.calls[0];
        assert_eq!(call_snapshot, &snapshot);
        assert_eq!(*call_min, [11, 64, 0]);
        assert_eq!(*call_controller, [10, 64, 0]);
        assert_eq!(call_def.as_deref(), Some("infinity_nexus_multiblock:test"));
        assert_eq!(call_motion, "arm");

        // Controller registrou a entidade e expoe as chaves.
        assert_eq!(controller.entity_for("arm"), Some(1));
        assert_eq!(controller.entity_for("lift"), None);
        assert_eq!(controller.motion_entities(), &[("arm".to_string(), 1)]);
        assert_eq!(
            MotionController::keys(Some(&definition)),
            BTreeSet::from(['A', 'X'])
        );
        assert_eq!(MotionController::keys(None), BTreeSet::new());
        // Inativo: keysFor vazio; ativo: chaves da definicao.
        assert!(controller.keys_for(Some(&definition)).is_empty());
        controller.set_active(true, Some(&definition));
        assert!(controller.is_active());
        assert_eq!(
            controller.keys_for(Some(&definition)),
            BTreeSet::from(['A', 'X'])
        );
        controller.set_active(false, Some(&definition));
        assert!(controller.active_keys().is_empty());
        assert_no_restored_flag(&world);
    }

    #[test]
    fn capture_honors_rotation_and_negative_origin() {
        let b = blocks();
        let definition = definition_with(
            vec![
                cell(0, 0, 0, 'C', true),
                cell(1, 0, 0, 'A', false),
                cell(0, 1, 0, 'A', false),
            ],
            vec![motion("arm", &['A'], false)],
        );
        let mut world = TestWorld::default();
        // Clockwise90: rotate_offset([1,0,0]) = [0,0,1]; [0,1,0] = [0,1,0].
        let origin = [-5, 10, 7];
        let p1 = [-5, 10, 8];
        let p2 = [-5, 11, 7];
        world.set(p1, b.stone);
        world.set(p2, b.glass);
        let mut spawner = TestSpawner::default();
        let mut controller = MotionController::new();
        let ctx = CaptureContext {
            origin,
            rotation: StructureRotation::Clockwise90,
            controller_pos: [-5, 10, 7],
            definition_id: None,
            definition: &definition,
        };
        let outcome = controller.capture(&mut world, &mut spawner, &ctx, &definition.motions[0]);
        let CaptureOutcome::Captured {
            snapshot,
            origin_min,
            ..
        } = outcome
        else {
            panic!("captura deveria concluir");
        };
        assert_eq!(origin_min, [-5, 10, 7]);
        assert_eq!((snapshot.sx, snapshot.sy, snapshot.sz), (1, 2, 2));
        assert_eq!(snapshot.parts.len(), 2);
        // Celula A(1,0,0) -> rotacionada [0,0,1] -> pos [-5,10,8]: (0,0,1) stone.
        assert_eq!(
            (snapshot.parts[0].dx, snapshot.parts[0].dy, snapshot.parts[0].dz),
            (0, 0, 1)
        );
        assert_eq!(snapshot.parts[0].state, b.stone);
        // Celula A(0,1,0) -> [0,1,0] -> pos [-5,11,7]: (0,1,0) glass.
        assert_eq!(
            (snapshot.parts[1].dx, snapshot.parts[1].dy, snapshot.parts[1].dz),
            (0, 1, 0)
        );
        assert_eq!(snapshot.parts[1].state, b.glass);
        assert!(world.states.is_empty());
    }

    #[test]
    fn capture_with_preserve_nbt_false_skips_block_entity_data() {
        let b = blocks();
        let definition = sample_definition();
        let mut world = TestWorld::default();
        world.set([11, 64, 0], b.stone);
        world.set([12, 65, 0], b.glass);
        let mut nbt = Compound::new();
        nbt.insert("Items".into(), mod_api::Tag::List(Vec::new()));
        world.set_be([11, 64, 0], nbt);
        let mut spawner = TestSpawner::default();
        let mut controller = MotionController::new();
        let ctx = context(&definition);
        // "lift" usa X sem preserve_nbt: a celula X e' capturada mas o BE fica de fora.
        world.set([11, 65, 2], b.planks);
        let outcome = controller.capture(&mut world, &mut spawner, &ctx, &definition.motions[1]);
        let CaptureOutcome::Captured { snapshot, .. } = outcome else {
            panic!("captura deveria concluir");
        };
        assert_eq!(snapshot.parts.len(), 1);
        assert!(snapshot.parts[0].nbt.is_none());
        // O BE da chave A nao foi tocado (fora desta motion).
        assert!(world.entities.contains_key(&[11, 64, 0]));
    }

    #[test]
    fn capture_restores_parts_when_spawn_fails() {
        let b = blocks();
        let definition = sample_definition();
        let mut world = TestWorld::default();
        world.set([11, 64, 0], b.stone);
        world.set([12, 65, 0], b.glass);
        let mut nbt = Compound::new();
        nbt.insert("Name".into(), mod_api::Tag::String("x".into()));
        world.set_be([12, 65, 0], nbt.clone());
        let mut spawner = TestSpawner {
            fail: true,
            ..Default::default()
        };
        let mut controller = MotionController::new();
        let outcome = controller.capture(&mut world, &mut spawner, &context(&definition), &definition.motions[0]);
        assert_eq!(outcome, CaptureOutcome::RestoredAfterFailure);
        assert!(controller.motion_entities().is_empty());
        // Duas escritas de ar + duas restauracao (ordem das celulas: A em [11,64,0], A em [12,65,0]).
        assert_eq!(
            world.writes,
            vec![
                ([11, 64, 0], b.air, 2),
                ([12, 65, 0], b.air, 2),
                ([11, 64, 0], b.stone, 2),
                ([12, 65, 0], b.glass, 2),
            ]
        );
        assert_eq!(world.states.get(&[11, 64, 0]), Some(&b.stone));
        assert_eq!(world.states.get(&[12, 65, 0]), Some(&b.glass));
        // NBT restaurado somente onde foi capturado (preserve_nbt=true na "arm").
        assert_eq!(world.restored_entities, vec![([12, 65, 0], nbt.clone())]);
        assert_eq!(world.entities.get(&[12, 65, 0]), Some(&nbt));
    }

    #[test]
    fn capture_is_idempotent_and_reports_empty_or_unavailable() {
        let b = blocks();
        let definition = sample_definition();
        let mut world = TestWorld::default();
        world.set([11, 64, 0], b.stone);
        world.set([12, 65, 0], b.glass);
        let mut spawner = TestSpawner::default();
        let mut controller = MotionController::new();
        let ctx = context(&definition);
        let arm = &definition.motions[0];

        // Chunk descarregado numa celula: nada e' escrito.
        world.missing.push([12, 65, 0]);
        assert_eq!(
            controller.capture(&mut world, &mut spawner, &ctx, arm),
            CaptureOutcome::Unavailable
        );
        assert!(world.writes.is_empty());
        assert!(controller.motion_entities().is_empty());
        world.missing.clear();

        // Sem estado de ar resolvivel: tambem aborta sem escrita.
        world.no_air = true;
        assert_eq!(
            controller.capture(&mut world, &mut spawner, &ctx, arm),
            CaptureOutcome::Unavailable
        );
        assert!(world.writes.is_empty());
        world.no_air = false;

        // Motion sem celulas no pattern (chave 'Z'): NoParts.
        let orphan = motion("orphan", &['Z'], false);
        assert_eq!(
            controller.capture(&mut world, &mut spawner, &ctx, &orphan),
            CaptureOutcome::NoParts
        );
        assert!(world.writes.is_empty());

        // Captura normal, depois nova tentativa e' AlreadyCaptured sem escrita.
        assert!(matches!(
            controller.capture(&mut world, &mut spawner, &ctx, arm),
            CaptureOutcome::Captured { entity_id: 1, .. }
        ));
        let writes_after_first = world.writes.len();
        assert_eq!(
            controller.capture(&mut world, &mut spawner, &ctx, arm),
            CaptureOutcome::AlreadyCaptured
        );
        assert_eq!(world.writes.len(), writes_after_first);
        // capture_all pula a motion ja capturada e captura a outra ("lift",
        // celula X em (1,1,2) -> [11,65,2]).
        world.set([11, 65, 2], b.planks);
        controller.capture_all(&mut world, &mut spawner, &ctx);
        assert_eq!(controller.entity_for("arm"), Some(1));
        assert_eq!(controller.entity_for("lift"), Some(2));
        assert_eq!(
            controller.motion_entities(),
            &[("arm".to_string(), 1), ("lift".to_string(), 2)]
        );
    }

    #[test]
    fn restore_parts_direct_uses_origin_min_and_only_restores_captured_nbt() {
        let b = blocks();
        let mut world = TestWorld::default();
        let mut nbt = Compound::new();
        nbt.insert("Lock".into(), mod_api::Tag::String("key".into()));
        let parts = vec![
            PartEntry::new(0, 0, 0, b.stone, None),
            PartEntry::new(2, 1, 3, b.glass, Some(nbt.clone())),
        ];
        restore_parts_direct(&mut world, [4, 70, -2], &parts);
        assert_eq!(
            world.writes,
            vec![([4, 70, -2], b.stone, 2), ([6, 71, 1], b.glass, 2)]
        );
        assert_eq!(world.states.get(&[4, 70, -2]), Some(&b.stone));
        assert_eq!(world.states.get(&[6, 71, 1]), Some(&b.glass));
        assert_eq!(world.restored_entities, vec![([6, 71, 1], nbt)]);
        assert!(world.entities.get(&[4, 70, -2]).is_none());
    }

    #[test]
    fn tracking_entities_preserves_order_and_replaces_in_place() {
        let mut controller = MotionController::new();
        controller.track_entity("a", 1);
        controller.track_entity("b", 2);
        controller.track_entity("a", 3);
        assert_eq!(
            controller.motion_entities(),
            &[("a".to_string(), 3), ("b".to_string(), 2)]
        );
        assert_eq!(controller.entity_for("a"), Some(3));
        assert!(!controller.untrack_entity("a", 1));
        assert!(controller.untrack_entity("a", 3));
        assert_eq!(controller.motion_entities(), &[("b".to_string(), 2)]);
    }

    #[test]
    fn definition_without_pattern_cells_captures_nothing() {
        let definition = definition_with(Vec::new(), vec![motion("arm", &['A'], false)]);
        let mut world = TestWorld::default();
        let mut spawner = TestSpawner::default();
        let mut controller = MotionController::new();
        let outcome = controller.capture(
            &mut world,
            &mut spawner,
            &context(&definition),
            &definition.motions[0],
        );
        assert_eq!(outcome, CaptureOutcome::NoParts);
        assert!(spawner.calls.is_empty());
        assert!(world.writes.is_empty());
        assert!(MotionController::keys(Some(&definition)).contains(&'A'));
    }

    #[test]
    fn accepts_requires_definition_ids_tracking_and_matching_motion() {
        let definition = sample_definition();
        let def_id = Some("infinity_nexus_multiblock:test");
        let motion_id = "arm";
        let uuid = 0x1111_2222_3333_4444_5555_6666_7777_8888u128;
        let mut controller = MotionController::new();
        controller.track_entity("arm", uuid);

        assert!(controller.accepts(Some(&definition), def_id, def_id, motion_id, uuid));
        // Sem definicao/motion no controller.
        assert!(!controller.accepts(None, def_id, def_id, motion_id, uuid));
        // `owner.definitionId` ausente.
        assert!(!controller.accepts(Some(&definition), None, def_id, motion_id, uuid));
        // `entity.definitionId` ausente.
        assert!(!controller.accepts(Some(&definition), def_id, None, motion_id, uuid));
        // Ids de definicao diferentes.
        assert!(!controller.accepts(
            Some(&definition),
            def_id,
            Some("infinity_nexus_multiblock:other"),
            motion_id,
            uuid
        ));
        // Motion nao registrada / UUID diferente.
        assert!(!controller.accepts(Some(&definition), def_id, def_id, "lift", uuid));
        assert!(!controller.accepts(Some(&definition), def_id, def_id, "arm", uuid + 1));
        // Motion existe na definicao mas nao no mapa de entidades.
        let untracked = MotionController::new();
        assert!(!untracked.accepts(Some(&definition), def_id, def_id, "arm", uuid));
        // A definicao do controller precisa conter a motion (mesmo com o par
        // registrado no mapa, a motion "arm" nao existe em `other`).
        let other = definition_with(Vec::new(), vec![motion("lift", &['X'], false)]);
        assert!(!controller.accepts(Some(&other), def_id, def_id, "arm", uuid));
        // `on_removed` remove apenas o par (motion, uuid) e informa se mudou.
        assert!(!controller.on_removed("arm", uuid + 1));
        assert!(controller.on_removed("arm", uuid));
        assert!(controller.motion_entities().is_empty());
        assert!(!controller.accepts(Some(&definition), def_id, def_id, motion_id, uuid));
    }

    #[test]
    fn uuid_strings_follow_java_format_and_parse_rejects_malformed() {
        let uuid = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210u128;
        let text = format_uuid(uuid);
        assert_eq!(text, "01234567-89ab-cdef-fedc-ba9876543210");
        assert_eq!(parse_uuid(&text), Some(uuid));
        assert_eq!(
            parse_uuid("01234567-89AB-CDEF-FEDC-BA9876543210"),
            Some(uuid)
        );
        for bad in [
            "",
            "0123456789abcdeffedcba9876543210",
            "01234567-89ab-cdef-fedc-ba987654321",
            "01234567-89ab-cdef-fedc-ba98765432100",
            "01234567-89ab-cdef-fedc-ba987654321g",
            "01234567-89ab-cdef-fedc",
            "01234567-89ab-cdef-fedc-ba9876543210-extra",
            "1234567-89ab-cdef-fedc-ba9876543210",
        ] {
            assert!(parse_uuid(bad).is_none(), "should reject {bad:?}");
        }
    }

    #[test]
    fn save_and_load_motions_roundtrip_and_skip_invalid_entries() {
        let definition = sample_definition();
        let uuid_a = 0xaaaa_bbbb_cccc_dddd_eeee_ffff_0000_1111u128;
        let uuid_b = 0x1234_5678_9abc_def0_0fed_cba9_8765_4321u128;
        let mut controller = MotionController::new();
        controller.set_active(true, Some(&definition));
        controller.track_entity("arm", uuid_a);
        controller.track_entity("lift", uuid_b);

        let mut nbt = Compound::new();
        assert!(controller.save_to_nbt(&mut nbt));
        assert!(!controller.save_to_nbt(&mut nbt));
        assert_eq!(compound_get(&nbt, KEY_MOTIONS_ACTIVE), Some(&Tag::Byte(1)));
        let Some(Tag::Compound(entries)) = compound_get(&nbt, KEY_MOTION_ENTITIES) else {
            panic!("MotionEntities compound");
        };
        assert_eq!(
            compound_get(entries, "arm"),
            Some(&Tag::String(
                "aaaabbbb-cccc-dddd-eeee-ffff00001111".into()
            ))
        );
        assert_eq!(
            compound_get(entries, "lift"),
            Some(&Tag::String(
                "12345678-9abc-def0-0fed-cba987654321".into()
            ))
        );

        let loaded = MotionController::load_from_nbt(&nbt, Some(&definition));
        assert!(loaded.is_active());
        assert_eq!(
            loaded.motion_entities(),
            &[("arm".to_string(), uuid_a), ("lift".to_string(), uuid_b)]
        );
        assert_eq!(loaded.active_keys(), &MotionController::keys(Some(&definition)));
        assert!(loaded.accepts(Some(&definition), Some(&definition.id), Some(&definition.id), "arm", uuid_a));
        // Load antes da definicao resolvida (padrao no servidor do Horizon):
        // activeKeys vazio; keysFor recupera as chaves da definicao depois.
        let loaded_without_definition = MotionController::load_from_nbt(&nbt, None);
        assert!(loaded_without_definition.is_active());
        assert!(loaded_without_definition.active_keys().is_empty());
        assert_eq!(
            loaded_without_definition.keys_for(Some(&definition)),
            MotionController::keys(Some(&definition))
        );
        assert!(loaded_without_definition.keys_for(None).is_empty());

        // Entradas invalidas (UUID malformado ou valor nao-string) sao ignoradas.
        let mut malformed = Compound::new();
        malformed.insert(KEY_MOTIONS_ACTIVE.into(), Tag::Byte(1));
        let mut entries = Compound::new();
        entries.insert("arm".into(), Tag::String("not-a-uuid".into()));
        entries.insert("lift".into(), Tag::String("zzzzzzzz-zzzz-zzzz-zzzz-zzzzzzzzzzzz".into()));
        entries.insert(
            "ok".into(),
            Tag::String(format_uuid(uuid_a).as_str().into()),
        );
        malformed.insert(KEY_MOTION_ENTITIES.into(), Tag::Compound(entries));
        let loaded = MotionController::load_from_nbt(&malformed, Some(&definition));
        assert_eq!(loaded.motion_entities(), &[("ok".to_string(), uuid_a)]);

        // Qualquer valor nao-string invalida o mapa inteiro (unboundedMap do
        // Java: o read falha e o orElse(Map.of()) devolve vazio).
        let mut non_string = Compound::new();
        let mut entries = Compound::new();
        entries.insert("other".into(), Tag::Int(7));
        entries.insert(
            "ok".into(),
            Tag::String(format_uuid(uuid_a).as_str().into()),
        );
        non_string.insert(KEY_MOTION_ENTITIES.into(), Tag::Compound(entries));
        let loaded = MotionController::load_from_nbt(&non_string, Some(&definition));
        assert!(loaded.motion_entities().is_empty());

        // Sem chaves: estado zerado, mas `activeKeys = keys(definition)` como o Java.
        let empty = MotionController::load_from_nbt(&Compound::new(), Some(&definition));
        assert!(!empty.is_active());
        assert!(empty.motion_entities().is_empty());
        assert_eq!(empty.active_keys(), &MotionController::keys(Some(&definition)));

        // Mapa vazio remove um `MotionEntities` antigo; `MotionsActive` e' sempre gravado.
        let mut stale = Compound::new();
        stale.insert(KEY_MOTIONS_ACTIVE.into(), Tag::Byte(1));
        stale.insert(KEY_MOTION_ENTITIES.into(), Tag::Compound(Compound::new()));
        let inactive = MotionController::new();
        assert!(inactive.save_to_nbt(&mut stale));
        assert_eq!(compound_get(&stale, KEY_MOTIONS_ACTIVE), Some(&Tag::Byte(0)));
        assert!(compound_get(&stale, KEY_MOTION_ENTITIES).is_none());
        assert!(!inactive.save_to_nbt(&mut stale));
    }

    #[derive(Default)]
    struct TestHost {
        world: TestWorld,
        spawner: TestSpawner,
        present: Vec<u128>,
        returns: Vec<u128>,
        speeds: Vec<(u128, f32)>,
    }

    impl MotionWorld for TestHost {
        fn block_state(&mut self, pos: [i32; 3]) -> Option<BlockState> {
            self.world.block_state(pos)
        }

        fn air_state(&mut self) -> Option<BlockState> {
            self.world.air_state()
        }

        fn block_entity_data(&mut self, pos: [i32; 3]) -> Option<Compound> {
            self.world.block_entity_data(pos)
        }

        fn set_block(
            &mut self,
            pos: [i32; 3],
            state: BlockState,
            flags: BlockUpdateFlags,
        ) -> bool {
            self.world.set_block(pos, state, flags)
        }

        fn restore_block_entity(&mut self, pos: [i32; 3], data: Compound) {
            self.world.restore_block_entity(pos, data);
        }
    }

    impl MotionEntitySpawner for TestHost {
        fn spawn(
            &mut self,
            snapshot: &StructureSnapshot,
            origin_min: [i32; 3],
            controller_pos: [i32; 3],
            definition_id: Option<&str>,
            motion: &MultiblockMotion,
        ) -> Option<u128> {
            let id = self
                .spawner
                .spawn(snapshot, origin_min, controller_pos, definition_id, motion)?;
            self.present.push(id);
            Some(id)
        }
    }

    impl MotionLifecycleHost for TestHost {
        fn request_motion_return(&mut self, uuid: u128) {
            self.returns.push(uuid);
        }

        fn set_motion_animation_speed(&mut self, uuid: u128, speed: f32) -> bool {
            if !self.present.contains(&uuid) {
                return false;
            }
            self.speeds.push((uuid, speed));
            true
        }
    }

    fn sample_host() -> TestHost {
        let b = blocks();
        let mut host = TestHost::default();
        host.world.set([10, 64, 0], b.stone);
        host.world.set([11, 64, 0], b.stone);
        host.world.set([12, 65, 0], b.glass);
        host.world.set([10, 64, 2], b.stone);
        host.world.set([11, 65, 2], b.planks);
        host
    }

    fn storage_definition(fill_speed: bool) -> MultiblockDefinition {
        let mut definition = sample_definition();
        definition.mtype = MultiblockType::Storage;
        for motion in &mut definition.motions {
            motion.animation.fill_speed = fill_speed;
        }
        definition
    }

    #[test]
    fn stop_is_noop_when_empty_and_drains_tracked_entities_in_order() {
        let definition = sample_definition();
        let mut controller = MotionController::new();
        let mut host = sample_host();

        let noop = controller.stop(Some(&mut host));
        assert!(!noop.changed);
        assert!(noop.returning.is_empty());
        assert!(host.returns.is_empty());

        // Inativo mas com entradas no mapa: ainda para e marca changed.
        controller.track_entity("lift", 22);
        controller.track_entity("arm", 11);
        let outcome = controller.stop(Some(&mut host));
        assert!(outcome.changed);
        assert_eq!(outcome.returning, vec![22, 11]);
        assert_eq!(host.returns, vec![22, 11]);
        assert!(controller.motion_entities().is_empty());
        assert!(!controller.is_active());
        assert!(controller.active_keys().is_empty());

        // Ativo com mapa vazio: changed, sem returns; depois vira no-op.
        controller.set_active(true, Some(&definition));
        let outcome = controller.stop(Some(&mut host));
        assert!(outcome.changed);
        assert!(outcome.returning.is_empty());
        assert!(!controller.is_active());
        assert!(!controller.stop(Some(&mut host)).changed);
        // Nenhuma chamada nova ao host.
        assert_eq!(host.returns, vec![22, 11]);
    }

    #[test]
    fn stop_without_host_still_clears_and_reports_returning() {
        let mut controller = MotionController::new();
        controller.set_active(true, Some(&sample_definition()));
        controller.track_entity("arm", 7);
        let outcome = controller.stop(None);
        assert!(outcome.changed);
        assert_eq!(outcome.returning, vec![7]);
        assert!(controller.motion_entities().is_empty());
        assert!(!controller.is_active());
        assert!(controller.active_keys().is_empty());
    }

    #[test]
    fn ensure_started_without_motions_stops_and_clears() {
        let definition = definition_with(Vec::new(), Vec::new());
        let mut host = sample_host();
        let mut controller = MotionController::new();
        controller.set_active(true, Some(&definition));
        controller.track_entity("arm", 5);

        let outcome = controller.ensure_started(&mut host, &context(&definition));
        assert!(outcome.changed);
        assert!(!outcome.active);
        assert_eq!(outcome.returning, vec![5]);
        assert!(outcome.captured.is_empty());
        assert_eq!(host.returns, vec![5]);
        assert!(controller.motion_entities().is_empty());
        assert!(!controller.is_active());

        let idle = controller.ensure_started(&mut host, &context(&definition));
        assert!(!idle.changed);
        assert!(!idle.active);
        assert!(idle.returning.is_empty());
    }

    #[test]
    fn ensure_started_captures_all_once_and_sets_active_keys() {
        let definition = sample_definition();
        let mut host = sample_host();
        let mut controller = MotionController::new();

        let outcome = controller.ensure_started(&mut host, &context(&definition));
        assert!(outcome.changed);
        assert!(outcome.active);
        assert!(outcome.returning.is_empty());
        assert_eq!(
            outcome.captured,
            vec![("arm".to_string(), 1), ("lift".to_string(), 2)]
        );
        assert_eq!(
            controller.active_keys(),
            &BTreeSet::from(['A', 'X'])
        );
        assert!(!host.world.writes.is_empty());
        assert_eq!(host.spawner.calls.len(), 2);

        // Ja ativo com mapa preenchido: nao recaptura nem marca changed.
        let again = controller.ensure_started(&mut host, &context(&definition));
        assert!(!again.changed);
        assert!(again.active);
        assert!(again.captured.is_empty());
        assert_eq!(host.spawner.calls.len(), 2);

        // Ativo com mapa vazio: recaptura, sem setChanged (repondo as partes
        // que a primeira captura trocou por ar).
        controller.motion_entities.clear();
        let b = blocks();
        host.world.set([11, 64, 0], b.stone);
        host.world.set([12, 65, 0], b.glass);
        host.world.set([11, 65, 2], b.planks);
        let recapture = controller.ensure_started(&mut host, &context(&definition));
        assert!(!recapture.changed);
        assert!(recapture.active);
        assert_eq!(recapture.captured.len(), 2);
        assert_eq!(host.spawner.calls.len(), 4);
    }

    #[test]
    fn ensure_started_reverts_active_when_nothing_captured() {
        let definition = sample_definition();
        let mut host = sample_host();
        host.spawner.fail = true;
        let mut controller = MotionController::new();

        let outcome = controller.ensure_started(&mut host, &context(&definition));
        // Java chama setChanged() incondicionalmente no ramo inativo -> ativo.
        assert!(outcome.changed);
        assert!(!outcome.active);
        assert!(outcome.captured.is_empty());
        assert!(!controller.is_active());
        assert!(controller.active_keys().is_empty());
        assert!(controller.motion_entities().is_empty());
        // Rollback restaurou as partes na origem.
        let b = blocks();
        assert_eq!(host.world.states.get(&[11, 64, 0]), Some(&b.stone));
        assert_eq!(host.world.states.get(&[12, 65, 0]), Some(&b.glass));
        assert_eq!(host.world.states.get(&[11, 65, 2]), Some(&b.planks));
    }

    #[test]
    fn tick_storage_ignores_non_storage_and_stops_when_unformed() {
        let recipe_definition = sample_definition();
        let mut host = sample_host();
        let mut controller = MotionController::new();
        controller.set_active(true, Some(&recipe_definition));
        controller.track_entity("arm", 9);

        let ignored =
            controller.tick_storage(&mut host, &context(&recipe_definition), true, 0.5);
        assert_eq!(
            ignored,
            TickStorageOutcome {
                changed: false,
                returning: Vec::new(),
                speeds: Vec::new(),
            }
        );
        assert_eq!(host.returns.len(), 0);
        assert_eq!(host.speeds.len(), 0);
        assert!(controller.is_active());

        let storage = storage_definition(true);
        let stopped = controller.tick_storage(&mut host, &context(&storage), false, 0.5);
        assert!(stopped.changed);
        assert_eq!(stopped.returning, vec![9]);
        assert!(stopped.speeds.is_empty());
        assert_eq!(host.returns, vec![9]);
        assert!(!controller.is_active());
        assert!(controller.motion_entities().is_empty());

        // Inativo e nao formado: stop e' no-op.
        let idle = controller.tick_storage(&mut host, &context(&storage), false, 0.5);
        assert!(!idle.changed);
        assert!(idle.returning.is_empty());
    }

    #[test]
    fn tick_storage_only_reports_speeds_for_present_motion_entities() {
        let storage = storage_definition(true);
        let mut host = sample_host();
        let mut controller = MotionController::new();
        // Sem spawn: o tick liga a estrutura ativa/captura normalmente, mas o
        // host nao acha entidades para os UUIDs (como getEntity == null).
        controller.set_active(true, Some(&storage));
        controller.track_entity("arm", 1);
        controller.track_entity("lift", 2);
        let outcome = controller.tick_storage(&mut host, &context(&storage), true, 0.5);
        assert!(!outcome.changed);
        assert!(outcome.speeds.is_empty());
        assert!(host.speeds.is_empty());

        // Entidade 1 presente, 2 ausente: so a presente e' aplicada.
        host.present.push(1);
        let outcome = controller.tick_storage(&mut host, &context(&storage), true, 0.5);
        assert_eq!(outcome.speeds, vec![(1, 1.5)]);
        assert_eq!(host.speeds, vec![(1, 1.5)]);
    }

    #[test]
    fn tick_storage_starts_and_sets_speed_per_tracked_motion() {
        let storage = storage_definition(true);
        let mut host = sample_host();
        let mut controller = MotionController::new();

        let outcome = controller.tick_storage(&mut host, &context(&storage), true, 0.25);
        assert!(outcome.changed);
        assert!(outcome.returning.is_empty());
        assert_eq!(outcome.speeds, vec![(1, 1.25), (2, 1.25)]);
        assert_eq!(host.speeds, vec![(1, 1.25), (2, 1.25)]);
        assert!(host.returns.is_empty());

        // Motion sem entidade rastreada e' pulada; fill acima de 1 e' clampado.
        controller.untrack_entity("lift", 2);
        host.speeds.clear();
        let partial = controller.tick_storage(&mut host, &context(&storage), true, 4.0);
        assert!(!partial.changed);
        assert_eq!(partial.speeds, vec![(1, 2.0)]);
        assert_eq!(host.speeds, vec![(1, 2.0)]);

        // fill_speed falso mantem 1.0; NaN propaga como no Java ((float) NaN).
        let fixed = storage_definition(false);
        host.speeds.clear();
        let fixed_outcome = controller.tick_storage(&mut host, &context(&fixed), true, 0.75);
        assert_eq!(fixed_outcome.speeds, vec![(1, 1.0)]);
        assert_eq!(host.speeds, vec![(1, 1.0)]);
        host.speeds.clear();
        let nan_outcome = controller.tick_storage(&mut host, &context(&storage), true, f64::NAN);
        assert_eq!(nan_outcome.speeds.len(), 1);
        assert!(nan_outcome.speeds[0].1.is_nan());
        assert!(host.speeds[0].1.is_nan());
    }

    #[test]
    fn nbt_state_roundtrips_and_apply_canonicalizes_stale_keys() {
        let definition = sample_definition();
        let uuid = 0x1111_2222_3333_4444_5555_6666_7777_8888u128;
        let mut controller = MotionController::new();
        controller.set_active(true, Some(&definition));
        controller.track_entity("arm", uuid);
        let mut nbt = Compound::new();
        assert!(controller.save_to_nbt(&mut nbt));

        let state = MotionController::nbt_state(&nbt);
        assert_eq!(
            state,
            MotionNbtState {
                active: true,
                entities: vec![("arm".to_string(), uuid)],
            }
        );

        // Aplicar o mesmo estado num NBT vazio reproduz o save canonico.
        let mut target = Compound::new();
        assert!(MotionController::apply_nbt_state(&mut target, &state));
        assert_eq!(MotionController::nbt_state(&target), state);
        assert!(!MotionController::apply_nbt_state(&mut target, &state));

        // Estado inativo/vazio remove `MotionEntities` e grava `MotionsActive=false`.
        let empty = MotionNbtState::default();
        assert!(MotionController::apply_nbt_state(&mut target, &empty));
        assert_eq!(target, nbt_with_inactive_motion_state());
        assert!(!MotionController::apply_nbt_state(&mut target, &empty));
    }

    fn nbt_with_inactive_motion_state() -> Compound {
        let mut nbt = Compound::new();
        nbt.insert(KEY_MOTIONS_ACTIVE.into(), Tag::Byte(0));
        nbt
    }
}
