//! `entity/MultiblockMotionEntity.java` e `entity/ModEntities.java` (9.43):
//! registro do tipo de entidade `infinity_nexus_multiblock:multiblock_motion`
//! e o estado da entidade movel (snapshot da estrutura, motion, tempo de
//! inicio, ticks de animacao e velocidade sincronizados).
//!
//! Mapeamento para a API Horizon:
//! - O tipo e' uma entidade geral (`Registrar::declare_general_entity`) com os
//!   mesmos atributos do `EntityType.Builder` Java: categoria `Misc`, 1.0 x 1.0,
//!   salva com o chunk (`GeneralSavePolicy::Save`), nao invocavel por comando,
//!   tracking 10 chunks, intervalo de update 2, payload version 1, sem
//!   dependencias e nao selecionavel/colidivel.
//! - O estado estrutural (`STRUCTURE`, `MOTION`, `START_TIME`, origem,
//!   controller e `returning`) fica no anexo principal
//!   `infinity_nexus_multiblock:multiblock_motion`
//!   ([`MOTION_ENTITY_DATA`]) com `sync = true`, regravado so em
//!   spawn/`configure`/retorno. O Horizon nao expoe delta por campo como o
//!   `SynchedEntityData` do Java: para nao reenviar o composto completo
//!   (inclusive `Parts`) a cada tick (9.61), o que muda por tick vive em
//!   anexos leves: `infinity_nexus_multiblock:multiblock_motion_anim`
//!   ([`MOTION_ANIMATION`], sincronizado, so `AnimationTicks`/`AnimationSpeed`)
//!   e `infinity_nexus_multiblock:multiblock_motion_runtime`
//!   ([`MOTION_RUNTIME`], somente-servidor sem codec, cooldown de dano, que
//!   zera ao recarregar como o campo do Java). Leituras de [`read_entity_data`]
//!   sobrepoem os anexos leves ao principal, mantendo a paridade do
//!   `saveAdditional`/`readAdditionalSaveData` (9.44) e o mesmo codec NBT.
//! - `PartEntry.state` no Java e' um `BlockState` resolvido pelo registro da
//!   engine. O codec de anexo do Horizon e' uma funcao pura sem host, entao o
//!   estado e' guardado como a string canonica de `HostBlockStates::block_state_string`
//!   (`minecraft:oak_stairs[facing=east,half=bottom,...]`) e resolvido de
//!   volta com `block_state_id`. `from_snapshot` falha (`None`) se algum estado
//!   nao tiver string canonica; `resolve` cai para `minecraft:air` quando o
//!   estado salvo nao existe mais, como o `fromTag` do Java.
//! - `render_ticks`, `elapsed_ticks`, clamp de `animation_speed` e o
//!   `onSyncedDataUpdated` de `ANIMATION_TICKS` sao metodos puros de
//!   [`MotionEntityData`], testaveis sem host.
//! - Limitacao documentada do wasm: `general_entity_tick` nao e' despachado
//!   para addons wasm (o anexo `EntityPart` so existe fora do alvo wasm32).
//!   O tick/dano/retorno (9.44) sera chamado a partir do tick do controller
//!   BE/fallback equivalente; este modulo nao registra stub silencioso.
//!   `set_invulnerable` do Horizon so vale para mobs; o `hurt` falso da
//!   entidade (9.44) e o fato de a entidade nao ser `LivingEntity` cobre o
//!   `setPermanentlyInvulnerable` do Java (o retorno `false` e' logado).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use mod_api::prelude::BlockStatesHost;
#[cfg(test)]
use mod_api::prelude::ModStateHost;
use mod_api::{
    AttachmentCodec, AttachmentError, AttachmentType, BlockState, BlockUpdateFlags, Compound,
    EntityRef, EntitySpawn, GeneralEntityCategory, GeneralEntityRegistrationError,
    GeneralSavePolicy, Holder, Identifier, LeaveReason, LevelRef, Registrar, ServerHost,
    SpawnBody, Tag,
};
use infinity_nexus_core::utils::compound_get;

use crate::content;
use crate::definitions::types::MultiblockMotion;
use crate::motion::{decode_motion_nbt, encode_motion_nbt, none, PartEntry, StructureSnapshot};
use crate::motion_controller::{
    format_uuid, MotionEntitySpawner, MotionLifecycleHost, MotionWorld,
};
use crate::query::{BlockQuery, HostWorld};
use crate::state::{self, Runtime};

/// Path do tipo dentro do namespace do mod (`multiblock_motion`).
pub const MOTION_ENTITY_PATH: &str = "multiblock_motion";
/// Id completo do tipo de entidade (`infinity_nexus_multiblock:multiblock_motion`).
pub const MOTION_ENTITY_ID: &str = "infinity_nexus_multiblock:multiblock_motion";
/// Nome do anexo no namespace do mod.
pub const ATTACHMENT_NAME: &str = "multiblock_motion";
/// Anexo leve (9.61) com o estado de animacao que muda a cada tick
/// (`AnimationTicks`/`AnimationSpeed`), sincronizado aos clientes sem
/// recodificar/reenviar a estrutura inteira (que fica no anexo principal).
pub const ANIMATION_ATTACHMENT_NAME: &str = "multiblock_motion_anim";
/// Anexo leve somente-servidor com o cooldown de dano (campo de servidor do
/// Java, nao sincronizado nem salvo no formato NBT).
pub const RUNTIME_ATTACHMENT_NAME: &str = "multiblock_motion_runtime";

/// Atributos do `EntityType.Builder` Java (`ModEntities.MOTION_ENTITY`).
pub const MOTION_ENTITY_CATEGORY: GeneralEntityCategory = GeneralEntityCategory::Misc;
pub const MOTION_ENTITY_WIDTH: f64 = 1.0;
pub const MOTION_ENTITY_HEIGHT: f64 = 1.0;
pub const MOTION_ENTITY_SAVE_POLICY: GeneralSavePolicy = GeneralSavePolicy::Save;
pub const MOTION_ENTITY_SUMMONABLE: bool = false;
pub const MOTION_ENTITY_TRACKING_CHUNKS: i32 = 10;
pub const MOTION_ENTITY_UPDATE_INTERVAL: i32 = 2;
pub const MOTION_ENTITY_PAYLOAD_VERSION: u16 = 1;

/// `setAnimationSpeed` do Java: limite superior 8.0.
pub const MAX_ANIMATION_SPEED: f32 = 8.0;
/// `onSyncedDataUpdated`: diferenca acima da qual o cliente ressincroniza.
pub const SYNC_RESYNC_THRESHOLD: f64 = 4.0;

/// Chaves NBT de `MultiblockMotionEntity` (`saveAdditional`/`readAdditionalSaveData`).
pub const KEY_PARTS: &str = "Parts";
pub const KEY_SX: &str = "SX";
pub const KEY_SY: &str = "SY";
pub const KEY_SZ: &str = "SZ";
pub const KEY_MOTION: &str = "MultiblockMotion";
/// Chave legada (antes da correcao que evitou colidir com a velocidade
/// vanilla `Motion`); so e' lida quando `MultiblockMotion` nao existe.
pub const KEY_LEGACY_MOTION: &str = "Motion";
pub const KEY_START_TIME: &str = "StartTime";
pub const KEY_ANIMATION_TICKS: &str = "AnimationTicks";
pub const KEY_ANIMATION_SPEED: &str = "AnimationSpeed";
/// Hash da identidade estrutural no anexo leve (9.61): o cliente decide se
/// precisa reler o anexo completo comparando-o com a entrada em cache.
pub const KEY_IDENTITY: &str = "Identity";
pub const KEY_ORIGIN_X: &str = "OX";
pub const KEY_ORIGIN_Y: &str = "OY";
pub const KEY_ORIGIN_Z: &str = "OZ";
pub const KEY_CONTROLLER_X: &str = "CPX";
pub const KEY_CONTROLLER_Y: &str = "CPY";
pub const KEY_CONTROLLER_Z: &str = "CPZ";
pub const KEY_DEFINITION: &str = "Definition";
pub const KEY_RETURNING: &str = "Returning";

/// Descricao testavel da declaracao do tipo geral de entidade.
#[derive(Clone, Debug, PartialEq)]
pub struct MotionEntitySpec {
    pub path: &'static str,
    pub id: &'static str,
    pub category: GeneralEntityCategory,
    pub width: f64,
    pub height: f64,
    pub save_policy: GeneralSavePolicy,
    pub summonable: bool,
    pub tracking_chunks: i32,
    pub update_interval: i32,
    pub payload_version: u16,
    pub required_features: &'static [&'static str],
    pub pickable: bool,
    pub collidable: bool,
}

impl MotionEntitySpec {
    pub const fn java_defaults() -> Self {
        Self {
            path: MOTION_ENTITY_PATH,
            id: MOTION_ENTITY_ID,
            category: MOTION_ENTITY_CATEGORY,
            width: MOTION_ENTITY_WIDTH,
            height: MOTION_ENTITY_HEIGHT,
            save_policy: MOTION_ENTITY_SAVE_POLICY,
            summonable: MOTION_ENTITY_SUMMONABLE,
            tracking_chunks: MOTION_ENTITY_TRACKING_CHUNKS,
            update_interval: MOTION_ENTITY_UPDATE_INTERVAL,
            payload_version: MOTION_ENTITY_PAYLOAD_VERSION,
            required_features: &[],
            pickable: false,
            collidable: false,
        }
    }
}

/// Superficie minima de `Registrar` usada pelo registro (permite teste com
/// um declarador fake sem construir um `PartRegistrar`).
pub trait MotionEntityRegistrar {
    fn declare_entity(
        &mut self,
        path: &str,
        category: GeneralEntityCategory,
        width: f64,
        height: f64,
        save_policy: GeneralSavePolicy,
        summonable: bool,
        tracking_chunks: i32,
        update_interval: i32,
        payload_version: u16,
        required_features: &[&str],
    ) -> Result<(), GeneralEntityRegistrationError>;
    fn set_entity_pickable(
        &mut self,
        path: &str,
        pickable: bool,
    ) -> Result<(), GeneralEntityRegistrationError>;
    fn set_entity_collidable(
        &mut self,
        path: &str,
        collidable: bool,
    ) -> Result<(), GeneralEntityRegistrationError>;
}

impl MotionEntityRegistrar for &mut dyn Registrar {
    fn declare_entity(
        &mut self,
        path: &str,
        category: GeneralEntityCategory,
        width: f64,
        height: f64,
        save_policy: GeneralSavePolicy,
        summonable: bool,
        tracking_chunks: i32,
        update_interval: i32,
        payload_version: u16,
        required_features: &[&str],
    ) -> Result<(), GeneralEntityRegistrationError> {
        (**self).declare_general_entity(
            path,
            category,
            width,
            height,
            save_policy,
            summonable,
            tracking_chunks,
            update_interval,
            payload_version,
            required_features,
        )
    }

    fn set_entity_pickable(
        &mut self,
        path: &str,
        pickable: bool,
    ) -> Result<(), GeneralEntityRegistrationError> {
        (**self).set_general_entity_pickable(path, pickable)
    }

    fn set_entity_collidable(
        &mut self,
        path: &str,
        collidable: bool,
    ) -> Result<(), GeneralEntityRegistrationError> {
        (**self).set_general_entity_collidable(path, collidable)
    }
}

/// `ModEntities.MOTION_ENTITY` (registro na fase `Registration`).
pub fn register(r: &mut dyn Registrar) {
    let mut registrar = r;
    apply_motion_entity_declaration(&mut registrar);
}

/// Aplica a declaracao sobre qualquer [`MotionEntityRegistrar`]. Se a
/// declaracao for recusada, registra aviso e nao tenta configurar o tipo
/// inexistente; recebe `true` quando o tipo foi declarado.
pub fn apply_motion_entity_declaration(registrar: &mut dyn MotionEntityRegistrar) -> bool {
    let spec = MotionEntitySpec::java_defaults();
    match registrar.declare_entity(
        spec.path,
        spec.category,
        spec.width,
        spec.height,
        spec.save_policy,
        spec.summonable,
        spec.tracking_chunks,
        spec.update_interval,
        spec.payload_version,
        spec.required_features,
    ) {
        Ok(()) => {
            if let Err(error) = registrar.set_entity_pickable(spec.path, spec.pickable) {
                log::warn!(
                    "Failed to mark entity type {} as non-pickable: {error:?}",
                    spec.id
                );
            }
            if let Err(error) = registrar.set_entity_collidable(spec.path, spec.collidable) {
                log::warn!(
                    "Failed to mark entity type {} as non-collidable: {error:?}",
                    spec.id
                );
            }
            true
        }
        Err(error) => {
            log::warn!("Failed to declare entity type {}: {error:?}", spec.id);
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Snapshot portatil (string canonica do block state)
// ---------------------------------------------------------------------------

/// Conversao de `BlockState` para a string canonica e de volta. O host real
/// implementa via `HostBlockStates` (`block_state_string`/`block_state_id`);
/// testes podem injetar um fake.
pub trait MotionBlockCodec {
    fn encode_state(&self, state: BlockState) -> Option<String>;
    fn decode_state(&self, name: &str) -> Option<BlockState>;
}

impl<T: BlockStatesHost + ?Sized> MotionBlockCodec for T {
    fn encode_state(&self, state: BlockState) -> Option<String> {
        self.block_state_string(state)
    }

    fn decode_state(&self, name: &str) -> Option<BlockState> {
        self.block_state_id(name)
    }
}

/// `PartEntry` com o estado em forma canonica (portatil entre o codec puro do
/// anexo e o host).
#[derive(Clone, Debug, PartialEq)]
pub struct MotionPart {
    pub dx: i32,
    pub dy: i32,
    pub dz: i32,
    /// String canonica `block_state_string`, ex. `minecraft:oak_stairs[...]`.
    pub state: String,
    pub nbt: Option<Compound>,
}

impl MotionPart {
    pub fn new(dx: i32, dy: i32, dz: i32, state: impl Into<String>, nbt: Option<Compound>) -> Self {
        Self {
            dx,
            dy,
            dz,
            state: state.into(),
            nbt,
        }
    }
}

/// `MotionStructure.StructureSnapshot` no formato serializavel do anexo.
#[derive(Clone, Debug, PartialEq)]
pub struct MotionSnapshot {
    pub sx: i32,
    pub sy: i32,
    pub sz: i32,
    pub parts: Vec<MotionPart>,
}

impl MotionSnapshot {
    pub const EMPTY: Self = Self {
        sx: 0,
        sy: 0,
        sz: 0,
        parts: Vec::new(),
    };

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// Converte o snapshot capturado pelo controller (`StructureSnapshot` com
    /// `BlockState`) para o formato do anexo. `None` se algum estado nao tiver
    /// string canonica no host (o chamador restaura as partes, como numa
    /// falha de spawn).
    pub fn from_snapshot<H: MotionBlockCodec + ?Sized>(
        host: &H,
        snapshot: &StructureSnapshot,
    ) -> Option<Self> {
        let mut parts = Vec::with_capacity(snapshot.parts.len());
        for part in &snapshot.parts {
            let state = host.encode_state(part.state)?;
            parts.push(MotionPart {
                dx: part.dx,
                dy: part.dy,
                dz: part.dz,
                state,
                nbt: part.nbt.clone(),
            });
        }
        Some(Self {
            sx: snapshot.sx,
            sy: snapshot.sy,
            sz: snapshot.sz,
            parts,
        })
    }

    /// Resolve as strings de volta para `BlockState`. Estado desconhecido cai
    /// para `minecraft:air` (como `StructureSnapshot.fromTag` do Java); `None`
    /// so quando nem o estado nem o ar resolvem no host.
    pub fn resolve<H: MotionBlockCodec + ?Sized>(&self, host: &H) -> Option<StructureSnapshot> {
        let mut parts = Vec::with_capacity(self.parts.len());
        for part in &self.parts {
            let state = match host.decode_state(&part.state) {
                Some(state) => state,
                None => host.decode_state("minecraft:air")?,
            };
            parts.push(PartEntry::new(
                part.dx,
                part.dy,
                part.dz,
                state,
                part.nbt.clone(),
            ));
        }
        Some(StructureSnapshot {
            sx: self.sx,
            sy: self.sy,
            sz: self.sz,
            parts,
        })
    }
}

impl Default for MotionSnapshot {
    fn default() -> Self {
        Self::EMPTY
    }
}

// ---------------------------------------------------------------------------
// Estado da entidade
// ---------------------------------------------------------------------------

/// Estado de `MultiblockMotionEntity` guardado no anexo da entidade. Os
/// campos sincronizados do Java (`STRUCTURE`, `MOTION`, `START_TIME`,
/// `ANIMATION_TICKS`, `ANIMATION_SPEED`) e os de servidor
/// (`originMin`/`controllerPos`/`definitionId`/`returning`/`damageCooldown`)
/// formam o composto salvo/sincronizado.
#[derive(Clone, Debug, PartialEq)]
pub struct MotionEntityData {
    pub structure: MotionSnapshot,
    pub motion: MultiblockMotion,
    pub start_time: i64,
    /// `ANIMATION_TICKS` sincronizado (`float` no Java).
    pub synced_animation_ticks: f32,
    /// `ANIMATION_SPEED` sincronizado (`float` no Java).
    pub animation_speed: f32,
    pub origin_min: [i32; 3],
    pub controller_pos: [i32; 3],
    pub definition_id: Option<String>,
    pub returning: bool,
    pub damage_cooldown: i32,
    /// Campo `animationTicks` (`double`) do lado logico/cliente.
    pub animation_ticks: f64,
    pub client_animation_init: bool,
}

impl Default for MotionEntityData {
    fn default() -> Self {
        Self {
            structure: MotionSnapshot::EMPTY,
            motion: none(),
            start_time: 0,
            synced_animation_ticks: 0.0,
            animation_speed: 1.0,
            origin_min: [0, 0, 0],
            controller_pos: [0, 0, 0],
            definition_id: None,
            returning: false,
            damage_cooldown: 0,
            animation_ticks: 0.0,
            client_animation_init: false,
        }
    }
}

impl MotionEntityData {
    /// `configure(...)`: grava snapshot/motion/tempo de inicio e zera ticks,
    /// velocidade, retorno, cooldown e estado de animacao do cliente.
    pub fn configure(
        &mut self,
        structure: MotionSnapshot,
        origin_min: [i32; 3],
        controller_pos: [i32; 3],
        definition_id: Option<&str>,
        motion: &MultiblockMotion,
        game_time: i64,
    ) {
        self.structure = structure;
        self.motion = motion.clone();
        self.start_time = game_time;
        self.synced_animation_ticks = 0.0;
        self.animation_speed = 1.0;
        self.origin_min = origin_min;
        self.controller_pos = controller_pos;
        self.definition_id = definition_id.map(str::to_string);
        self.returning = false;
        self.damage_cooldown = 0;
        self.animation_ticks = 0.0;
        self.client_animation_init = false;
    }

    /// Cria e configura o estado a partir do snapshot capturado (retorna
    /// `None` se algum estado nao puder ser convertido pelo host).
    #[allow(clippy::too_many_arguments)]
    pub fn from_capture<H: MotionBlockCodec + ?Sized>(
        host: &H,
        snapshot: &StructureSnapshot,
        origin_min: [i32; 3],
        controller_pos: [i32; 3],
        definition_id: Option<&str>,
        motion: &MultiblockMotion,
        game_time: i64,
    ) -> Option<Self> {
        let structure = MotionSnapshot::from_snapshot(host, snapshot)?;
        let mut data = Self::default();
        data.configure(
            structure,
            origin_min,
            controller_pos,
            definition_id,
            motion,
            game_time,
        );
        Some(data)
    }

    pub fn structure(&self) -> &MotionSnapshot {
        &self.structure
    }

    pub fn motion(&self) -> &MultiblockMotion {
        &self.motion
    }

    /// Posicao da entidade no spawn: `(originMin.x + sx / 2.0, originMin.y, originMin.z + sz / 2.0)`.
    pub fn spawn_position(&self) -> [f64; 3] {
        [
            f64::from(self.origin_min[0]) + f64::from(self.structure.sx) / 2.0,
            f64::from(self.origin_min[1]),
            f64::from(self.origin_min[2]) + f64::from(self.structure.sz) / 2.0,
        ]
    }

    /// `(long) Math.floor(animationTicks)`.
    pub fn elapsed_ticks(&self) -> i64 {
        self.animation_ticks.floor() as i64
    }

    /// `renderTicks(partialTick)`: no cliente soma `partialTick * animationSpeed`.
    pub fn render_ticks(&self, partial_tick: f32, client: bool) -> f64 {
        if client {
            self.animation_ticks + f64::from(partial_tick) * f64::from(self.animation_speed)
        } else {
            self.animation_ticks
        }
    }

    pub fn animation_speed(&self) -> f32 {
        self.animation_speed
    }

    /// `setAnimationSpeed`: `Mth.clamp(speed, 0.0F, 8.0F)` (NaN atravessa
    /// como no Java, cujo clamp compara `< 0`/`> 8`).
    pub fn set_animation_speed(&mut self, speed: f32) {
        self.animation_speed = if speed < 0.0 {
            0.0
        } else if speed > MAX_ANIMATION_SPEED {
            MAX_ANIMATION_SPEED
        } else {
            speed
        };
    }

    /// `tick()` do cliente: inicializa `animationTicks` com o valor
    /// sincronizado na primeira vez e avanca por `animationSpeed`.
    pub fn step_client_animation(&mut self) {
        if !self.client_animation_init {
            self.animation_ticks = f64::from(self.synced_animation_ticks);
            self.client_animation_init = true;
        }
        self.animation_ticks += f64::from(self.animation_speed);
    }

    /// `onSyncedDataUpdated(ANIMATION_TICKS)`: no cliente, a primeira
    /// atualizacao inicializa `animationTicks`; as seguintes so ressincronizam
    /// quando `|synced - animationTicks| > 4.0`. Devolve `true` quando o
    /// campo mudou.
    pub fn on_synced_animation_ticks(&mut self, synced: f32, client: bool) -> bool {
        self.synced_animation_ticks = synced;
        if !client {
            return false;
        }
        let synced = f64::from(synced);
        if !self.client_animation_init {
            self.animation_ticks = synced;
            self.client_animation_init = true;
            true
        } else if (synced - self.animation_ticks).abs() > SYNC_RESYNC_THRESHOLD {
            self.animation_ticks = synced;
            true
        } else {
            false
        }
    }

    /// `getDimensions(pose)`: largura `max(sx, sz)` e altura `sy` quando as
    /// tres dimensoes sao positivas; senao as dimensoes declaradas (1 x 1).
    pub fn dimensions(&self) -> (f64, f64) {
        let snapshot = &self.structure;
        if snapshot.sx <= 0 || snapshot.sy <= 0 || snapshot.sz <= 0 {
            (MOTION_ENTITY_WIDTH, MOTION_ENTITY_HEIGHT)
        } else {
            (
                f64::from(snapshot.sx.max(snapshot.sz)),
                f64::from(snapshot.sy),
            )
        }
    }

    pub fn origin_min(&self) -> [i32; 3] {
        self.origin_min
    }

    pub fn controller_pos(&self) -> [i32; 3] {
        self.controller_pos
    }

    pub fn definition_id(&self) -> Option<&str> {
        self.definition_id.as_deref()
    }

    pub fn is_returning(&self) -> bool {
        self.returning
    }

    /// `isPushable` do Java.
    pub fn is_pushable(&self) -> bool {
        false
    }

    /// `canBeCollidedWith` do Java.
    pub fn can_be_collided_with(&self) -> bool {
        false
    }

    /// `isPickable` do Java.
    pub fn is_pickable(&self) -> bool {
        false
    }

    /// `isAttackable` do Java.
    pub fn is_attackable(&self) -> bool {
        false
    }

    /// `hurtServer` do Java (sempre `false`).
    pub fn hurt(&self) -> bool {
        false
    }

    /// Avanca a animacao no servidor (`animationTicks += animationSpeed`) e
    /// publica o valor sincronizado (`ANIMATION_TICKS = (float) animationTicks`).
    /// O tick retorna antes disto quando `returning` e' verdadeiro.
    pub fn step_server_animation(&mut self) {
        self.animation_ticks += f64::from(self.animation_speed);
        self.synced_animation_ticks = self.animation_ticks as f32;
    }

    /// Caixa de dano de `damageNearbyEntities`: `None` quando o snapshot esta
    /// vazio; senao `originMin + offset` ate `originMin + offset + (sx, sy, sz)`
    /// amostrando a motion em `elapsedTicks()`.
    pub fn damage_box(&self) -> Option<([f64; 3], [f64; 3])> {
        let snapshot = &self.structure;
        if snapshot.is_empty() {
            return None;
        }
        let transform = self.motion.sample(
            self.elapsed_ticks() as f64,
            snapshot.sx,
            snapshot.sy,
            snapshot.sz,
        );
        let min = [
            f64::from(self.origin_min[0]) + transform.offset[0],
            f64::from(self.origin_min[1]) + transform.offset[1],
            f64::from(self.origin_min[2]) + transform.offset[2],
        ];
        let max = [
            min[0] + f64::from(snapshot.sx),
            min[1] + f64::from(snapshot.sy),
            min[2] + f64::from(snapshot.sz),
        ];
        Some((min, max))
    }
}

// ---------------------------------------------------------------------------
// Codec NBT (save/load + anexo)
// ---------------------------------------------------------------------------

fn read_i32(input: &Compound, key: &str) -> Option<i32> {
    match compound_get(input, key)? {
        Tag::Int(value) => Some(*value),
        Tag::Short(value) => Some(i32::from(*value)),
        Tag::Byte(value) => Some(i32::from(*value)),
        Tag::Long(value) => i32::try_from(*value).ok(),
        _ => None,
    }
}

fn read_i64(input: &Compound, key: &str) -> Option<i64> {
    match compound_get(input, key)? {
        Tag::Long(value) => Some(*value),
        Tag::Int(value) => Some(i64::from(*value)),
        Tag::Short(value) => Some(i64::from(*value)),
        Tag::Byte(value) => Some(i64::from(*value)),
        _ => None,
    }
}

/// `CompoundTag.getDoubleOr`: aceita qualquer `NumericTag` (Byte/Short/Int/
/// Long/Float/Double), convertendo com `getAsDouble`.
fn read_f64(input: &Compound, key: &str) -> Option<f64> {
    match compound_get(input, key)? {
        Tag::Double(bits) => Some(f64::from_bits(*bits)),
        Tag::Float(bits) => Some(f64::from(f32::from_bits(*bits))),
        Tag::Long(value) => Some(*value as f64),
        Tag::Int(value) => Some(f64::from(*value)),
        Tag::Short(value) => Some(f64::from(*value)),
        Tag::Byte(value) => Some(f64::from(*value)),
        _ => None,
    }
}

/// `CompoundTag.getFloatOr`: aceita qualquer `NumericTag`, convertendo com
/// `getAsFloat`.
fn read_f32(input: &Compound, key: &str) -> Option<f32> {
    match compound_get(input, key)? {
        Tag::Float(bits) => Some(f32::from_bits(*bits)),
        Tag::Double(bits) => Some(f64::from_bits(*bits) as f32),
        Tag::Long(value) => Some(*value as f32),
        Tag::Int(value) => Some(*value as f32),
        Tag::Short(value) => Some(f32::from(*value)),
        Tag::Byte(value) => Some(f32::from(*value)),
        _ => None,
    }
}

fn read_bool(input: &Compound, key: &str) -> Option<bool> {
    match compound_get(input, key)? {
        Tag::Byte(value) => Some(*value != 0),
        _ => None,
    }
}

fn read_string(input: &Compound, key: &str) -> Option<String> {
    match compound_get(input, key)? {
        Tag::String(value) => Some(value.to_string_lossy()),
        _ => None,
    }
}

fn encode_motion_part(part: &MotionPart) -> Compound {
    let mut output = Compound::new();
    output.insert("x".into(), Tag::Int(part.dx));
    output.insert("y".into(), Tag::Int(part.dy));
    output.insert("z".into(), Tag::Int(part.dz));
    output.insert("state".into(), Tag::String(part.state.as_str().into()));
    if let Some(nbt) = &part.nbt {
        output.insert("nbt".into(), Tag::Compound(nbt.clone()));
    }
    output
}

fn decode_motion_part(input: &Compound) -> MotionPart {
    let state = read_string(input, "state").unwrap_or_else(|| "minecraft:air".to_string());
    let nbt = match compound_get(input, "nbt") {
        Some(Tag::Compound(compound)) => Some(compound.clone()),
        _ => None,
    };
    MotionPart {
        dx: read_i32(input, "x").unwrap_or(0),
        dy: read_i32(input, "y").unwrap_or(0),
        dz: read_i32(input, "z").unwrap_or(0),
        state,
        nbt,
    }
}

/// `saveAdditional` de `MultiblockMotionEntity` (chaves e tipos do NBT).
pub fn encode_entity_nbt(data: &MotionEntityData) -> Compound {
    let mut output = Compound::new();
    let parts = data
        .structure
        .parts
        .iter()
        .map(|part| Tag::Compound(encode_motion_part(part)))
        .collect();
    output.insert(KEY_PARTS.into(), Tag::List(parts));
    output.insert(KEY_SX.into(), Tag::Int(data.structure.sx));
    output.insert(KEY_SY.into(), Tag::Int(data.structure.sy));
    output.insert(KEY_SZ.into(), Tag::Int(data.structure.sz));
    output.insert(
        KEY_MOTION.into(),
        Tag::Compound(encode_motion_nbt(&data.motion)),
    );
    output.insert(KEY_START_TIME.into(), Tag::Long(data.start_time));
    output.insert(
        KEY_ANIMATION_TICKS.into(),
        Tag::Double(data.animation_ticks.to_bits()),
    );
    output.insert(
        KEY_ANIMATION_SPEED.into(),
        Tag::Float(data.animation_speed.to_bits()),
    );
    output.insert(KEY_ORIGIN_X.into(), Tag::Int(data.origin_min[0]));
    output.insert(KEY_ORIGIN_Y.into(), Tag::Int(data.origin_min[1]));
    output.insert(KEY_ORIGIN_Z.into(), Tag::Int(data.origin_min[2]));
    output.insert(KEY_CONTROLLER_X.into(), Tag::Int(data.controller_pos[0]));
    output.insert(KEY_CONTROLLER_Y.into(), Tag::Int(data.controller_pos[1]));
    output.insert(KEY_CONTROLLER_Z.into(), Tag::Int(data.controller_pos[2]));
    if let Some(definition) = &data.definition_id {
        output.insert(
            KEY_DEFINITION.into(),
            Tag::String(definition.as_str().into()),
        );
    }
    output.insert(
        KEY_RETURNING.into(),
        Tag::Byte(if data.returning { 1 } else { 0 }),
    );
    output
}

/// `readAdditionalSaveData` de `MultiblockMotionEntity`. `current_game_time`
/// e' o `level.getGameTime()` do servidor; `None` (ex.: decodificacao do
/// anexo sem host) usa `StartTime` como o fallback do Java para
/// `level == null`, resultando em 0 ticks decorridos. Nunca decodifica a
/// chave legada `Motion` quando `MultiblockMotion` existe (a `Motion` vanilla
/// e' a velocidade da entidade).
pub fn decode_entity_nbt(input: &Compound, current_game_time: Option<i64>) -> MotionEntityData {
    let mut data = MotionEntityData::default();
    let mut parts = Vec::new();
    if let Some(Tag::List(entries)) = compound_get(input, KEY_PARTS) {
        for entry in entries {
            if let Tag::Compound(compound) = entry {
                parts.push(decode_motion_part(compound));
            }
        }
    }
    let structure = MotionSnapshot {
        sx: read_i32(input, KEY_SX).unwrap_or(0),
        sy: read_i32(input, KEY_SY).unwrap_or(0),
        sz: read_i32(input, KEY_SZ).unwrap_or(0),
        parts,
    };
    let motion = match compound_get(input, KEY_MOTION) {
        Some(Tag::Compound(compound)) => decode_motion_nbt(compound).unwrap_or_else(|error| {
            log::warn!("Failed to decode multiblock motion entity 'MultiblockMotion': {error}");
            none()
        }),
        Some(_) => {
            log::warn!("Invalid 'MultiblockMotion' tag on multiblock motion entity; using NONE");
            none()
        }
        None => match compound_get(input, KEY_LEGACY_MOTION) {
            Some(Tag::Compound(compound)) => {
                decode_motion_nbt(compound).unwrap_or_else(|error| {
                    log::warn!("Failed to decode legacy multiblock motion 'Motion': {error}");
                    none()
                })
            }
            _ => none(),
        },
    };
    let start_time = read_i64(input, KEY_START_TIME).unwrap_or(0);
    let animation_ticks = match read_f64(input, KEY_ANIMATION_TICKS) {
        Some(value) if value >= 0.0 => value,
        _ => {
            let now = current_game_time.unwrap_or(start_time);
            (now - start_time).max(0) as f64
        }
    };
    let animation_speed = read_f32(input, KEY_ANIMATION_SPEED).unwrap_or(1.0);
    data.structure = structure;
    data.motion = motion;
    data.start_time = start_time;
    data.animation_ticks = animation_ticks;
    data.synced_animation_ticks = animation_ticks as f32;
    data.animation_speed = animation_speed;
    data.origin_min = [
        read_i32(input, KEY_ORIGIN_X).unwrap_or(0),
        read_i32(input, KEY_ORIGIN_Y).unwrap_or(0),
        read_i32(input, KEY_ORIGIN_Z).unwrap_or(0),
    ];
    data.controller_pos = [
        read_i32(input, KEY_CONTROLLER_X).unwrap_or(0),
        read_i32(input, KEY_CONTROLLER_Y).unwrap_or(0),
        read_i32(input, KEY_CONTROLLER_Z).unwrap_or(0),
    ];
    // Java le com Identifier.CODEC: canonicaliza ("foo" -> "minecraft:foo") e
    // rejeita identificadores invalidos (vira null).
    data.definition_id = read_string(input, KEY_DEFINITION)
        .and_then(|raw| Identifier::parse(&raw).ok())
        .map(|id| id.to_string());
    data.returning = read_bool(input, KEY_RETURNING).unwrap_or(false);
    data.damage_cooldown = 0;
    data.client_animation_init = false;
    data
}

fn default_motion_entity_data() -> MotionEntityData {
    MotionEntityData::default()
}

fn encode_attachment(value: &MotionEntityData) -> Result<Compound, AttachmentError> {
    Ok(encode_entity_nbt(value))
}

fn decode_attachment(saved: &Compound) -> Result<MotionEntityData, AttachmentError> {
    Ok(decode_entity_nbt(saved, None))
}

/// Anexo sincronizado/persistido da entidade de motion.
pub static MOTION_ENTITY_DATA: AttachmentType<MotionEntityData> = AttachmentType {
    namespace: content::MOD_ID,
    name: ATTACHMENT_NAME,
    default: default_motion_entity_data,
    codec: Some(AttachmentCodec {
        encode: encode_attachment,
        decode: decode_attachment,
    }),
    copy_on_death: false,
    sync: true,
};

/// Identidade estrutural compacta da configuracao de uma entidade de motion:
/// `configure(...)`/reuso de id muda o hash. O cliente usa o hash que viaja
/// no anexo leve (`MOTION_ANIMATION`) para so reler o anexo completo
/// (`MOTION_ENTITY_DATA`, com a lista `Parts`) quando a identidade muda
/// (entidade nova/`configure`), nunca a cada tick/frame (9.61).
pub fn structural_identity(
    start_time: i64,
    motion_id: &str,
    origin_min: [i32; 3],
    controller_pos: [i32; 3],
    definition_id: Option<&str>,
    dims: [i32; 3],
    part_count: usize,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    start_time.hash(&mut hasher);
    motion_id.hash(&mut hasher);
    origin_min.hash(&mut hasher);
    controller_pos.hash(&mut hasher);
    definition_id.hash(&mut hasher);
    dims.hash(&mut hasher);
    part_count.hash(&mut hasher);
    hasher.finish()
}

/// Hash estrutural a partir do anexo completo (mesmos campos de
/// `ClientMotionIdentity` no cliente).
pub fn data_structural_identity(data: &MotionEntityData) -> u64 {
    structural_identity(
        data.start_time,
        &data.motion.id,
        data.origin_min,
        data.controller_pos,
        data.definition_id.as_deref(),
        [
            data.structure.sx,
            data.structure.sy,
            data.structure.sz,
        ],
        data.structure.parts.len(),
    )
}

/// Estado de animacao leve (9.61): o que muda a cada tick no servidor, sem a
/// estrutura inteira. `animation_ticks` e' o acumulador `double` do servidor
/// (persistencia) e `animation_ticks as f32` e' o `ANIMATION_TICKS`
/// sincronizado do Java; `animation_speed` e' o `ANIMATION_SPEED`. `identity`
/// e' o hash de [`structural_identity`] (0 em anexos legados sem o campo).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionAnimationState {
    pub animation_ticks: f64,
    pub animation_speed: f32,
    pub identity: u64,
}

impl Default for MotionAnimationState {
    fn default() -> Self {
        Self {
            animation_ticks: 0.0,
            animation_speed: 1.0,
            identity: 0,
        }
    }
}

impl MotionAnimationState {
    /// `(float) animationTicks`, como o `SynchedEntityData` do Java.
    pub fn synced_ticks(&self) -> f32 {
        self.animation_ticks as f32
    }
}

fn encode_animation_attachment(value: &MotionAnimationState) -> Result<Compound, AttachmentError> {
    let mut output = Compound::new();
    output.insert(
        KEY_ANIMATION_TICKS.into(),
        Tag::Double(value.animation_ticks.to_bits()),
    );
    output.insert(
        KEY_ANIMATION_SPEED.into(),
        Tag::Float(value.animation_speed.to_bits()),
    );
    output.insert(KEY_IDENTITY.into(), Tag::Long(value.identity as i64));
    Ok(output)
}

fn decode_animation_attachment(saved: &Compound) -> Result<MotionAnimationState, AttachmentError> {
    Ok(MotionAnimationState {
        animation_ticks: read_f64(saved, KEY_ANIMATION_TICKS).unwrap_or(0.0),
        animation_speed: read_f32(saved, KEY_ANIMATION_SPEED).unwrap_or(1.0),
        identity: read_i64(saved, KEY_IDENTITY).unwrap_or(0) as u64,
    })
}

fn default_animation_state() -> MotionAnimationState {
    MotionAnimationState::default()
}

/// Anexo leve sincronizado com ticks/velocidade da animacao.
pub static MOTION_ANIMATION: AttachmentType<MotionAnimationState> = AttachmentType {
    namespace: content::MOD_ID,
    name: ANIMATION_ATTACHMENT_NAME,
    default: default_animation_state,
    codec: Some(AttachmentCodec {
        encode: encode_animation_attachment,
        decode: decode_animation_attachment,
    }),
    copy_on_death: false,
    sync: true,
};

/// Estado de servidor que nao e' sincronizado nem persistido (cooldown de
/// dano), como o campo `damageCooldown` do Java.
///
/// `uuid` e' uma extensao somente-servidor do fallback wasm (9.44): o hook
/// `entity_leave_level` do Horizon nao carrega o UUID da entidade e, depois da
/// remocao, `host.entity(event.entity)` pode nao resolver mais. O UUID e'
/// gravado no spawn e no tick do controller e nunca vai para o cliente nem
/// para o save (anexo sem codec/sync), preservado ao gravar o cooldown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MotionRuntimeState {
    pub damage_cooldown: i32,
    pub uuid: Option<u128>,
}

fn default_runtime_state() -> MotionRuntimeState {
    MotionRuntimeState::default()
}

/// Anexo somente-servidor, sem codec: o motor nao o salva (envelope sem
/// `encoded`), entao o cooldown zera ao recarregar como no Java.
pub static MOTION_RUNTIME: AttachmentType<MotionRuntimeState> = AttachmentType {
    namespace: content::MOD_ID,
    name: RUNTIME_ATTACHMENT_NAME,
    default: default_runtime_state,
    codec: None,
    copy_on_death: false,
    sync: false,
};

/// Le o estado de animacao leve do anexo (sem inserir default).
pub fn read_animation_state(
    host: &mut dyn ServerHost,
    entity: EntityRef,
) -> Option<MotionAnimationState> {
    MOTION_ANIMATION
        .get_existing(host.attachments(), Holder::Entity(entity.id()))
        .ok()
        .flatten()
}

/// Grava o estado de animacao leve e enfileira o sync (pequeno: so dois
/// campos escalares, nunca a lista de partes).
pub fn write_animation_state(
    host: &mut dyn ServerHost,
    entity: EntityRef,
    state: MotionAnimationState,
) -> bool {
    let holder = Holder::Entity(entity.id());
    if let Err(error) = MOTION_ANIMATION.set(host.attachments(), holder, state) {
        log::warn!(
            "Failed to store motion animation state on entity {}: {error:?}",
            entity.id()
        );
        return false;
    }
    if let Err(error) = MOTION_ANIMATION.sync_data(host.attachments(), holder) {
        log::warn!(
            "Failed to queue motion animation state sync on entity {}: {error:?}",
            entity.id()
        );
        return false;
    }
    true
}

/// Le o estado de runtime somente-servidor pelo id do holder (sem inserir
/// default); funciona mesmo depois que a entidade saiu das listas do nivel.
pub fn read_runtime_state_by_id(
    host: &mut dyn ServerHost,
    entity_id: u32,
) -> Option<MotionRuntimeState> {
    MOTION_RUNTIME
        .get_existing(host.attachments(), Holder::Entity(entity_id))
        .ok()
        .flatten()
}

/// Le o cooldown de dano somente-servidor (sem inserir default).
pub fn read_runtime_state(
    host: &mut dyn ServerHost,
    entity: EntityRef,
) -> Option<MotionRuntimeState> {
    read_runtime_state_by_id(host, entity.id())
}

/// Grava o cooldown de dano somente-servidor se mudou (sem codec/sync),
/// preservando o `uuid` registrado no anexo.
pub fn write_runtime_cooldown(
    host: &mut dyn ServerHost,
    entity: EntityRef,
    damage_cooldown: i32,
) -> bool {
    let holder = Holder::Entity(entity.id());
    let existing = MOTION_RUNTIME
        .get_existing(host.attachments(), holder)
        .ok()
        .flatten();
    if let Some(current) = existing
        && current.damage_cooldown == damage_cooldown
    {
        return false;
    }
    let uuid = existing.and_then(|state| state.uuid);
    if let Err(error) = MOTION_RUNTIME.set(
        host.attachments(),
        holder,
        MotionRuntimeState {
            damage_cooldown,
            uuid,
        },
    ) {
        log::warn!(
            "Failed to store motion runtime state on entity {}: {error:?}",
            entity.id()
        );
        return false;
    }
    true
}

/// Registra o UUID da entidade de motion no anexo de runtime pelo id do
/// holder, preservando o cooldown existente (ou usando `fallback_cooldown` se
/// o anexo ainda nao existir, para nunca zerar o cooldown do Java). Devolve
/// `true` quando gravou.
pub fn write_runtime_uuid_by_id(
    host: &mut dyn ServerHost,
    entity_id: u32,
    uuid: u128,
    fallback_cooldown: i32,
) -> bool {
    let holder = Holder::Entity(entity_id);
    let existing = MOTION_RUNTIME
        .get_existing(host.attachments(), holder)
        .ok()
        .flatten();
    if let Some(current) = existing
        && current.uuid == Some(uuid)
    {
        return false;
    }
    let damage_cooldown = existing
        .map(|state| state.damage_cooldown)
        .unwrap_or(fallback_cooldown);
    if let Err(error) = MOTION_RUNTIME.set(
        host.attachments(),
        holder,
        MotionRuntimeState {
            damage_cooldown,
            uuid: Some(uuid),
        },
    ) {
        log::warn!(
            "Failed to store motion runtime uuid on entity {entity_id}: {error:?}"
        );
        return false;
    }
    true
}

/// Registra o UUID da entidade de motion no anexo de runtime (preserva o
/// cooldown existente).
pub fn write_runtime_uuid(host: &mut dyn ServerHost, entity: EntityRef, uuid: u128) -> bool {
    write_runtime_uuid_by_id(host, entity.id(), uuid, 0)
}

fn overlay_animation_state(
    host: &mut dyn ServerHost,
    entity_id: u32,
    data: &mut MotionEntityData,
) {
    let holder = Holder::Entity(entity_id);
    if let Ok(Some(animation)) = MOTION_ANIMATION.get_existing(host.attachments(), holder) {
        data.animation_ticks = animation.animation_ticks;
        data.synced_animation_ticks = animation.synced_ticks();
        data.animation_speed = animation.animation_speed;
    }
    if let Ok(Some(runtime)) = MOTION_RUNTIME.get_existing(host.attachments(), holder) {
        data.damage_cooldown = runtime.damage_cooldown;
    }
}

/// Le o estado do anexo pelo id do holder (sem inserir o default), com os
/// anexos leves de animacao/cooldown sobrepostos quando existem. Usado no
/// hook `entity_leave_level`, quando a entidade ja pode nao resolver por
/// `EntityRef`.
pub fn read_entity_data_by_id(
    host: &mut dyn ServerHost,
    entity_id: u32,
) -> Option<MotionEntityData> {
    let mut data = MOTION_ENTITY_DATA
        .get_existing(host.attachments(), Holder::Entity(entity_id))
        .ok()
        .flatten()?;
    overlay_animation_state(host, entity_id, &mut data);
    Some(data)
}

/// Le o estado do anexo da entidade (sem inserir o default), com os anexos
/// leves de animacao/cooldown sobrepostos quando existem.
pub fn read_entity_data(
    host: &mut dyn ServerHost,
    entity: EntityRef,
) -> Option<MotionEntityData> {
    read_entity_data_by_id(host, entity.id())
}

/// Grava o estado completo no anexo principal e enfileira o sync com os
/// clientes. Usado so quando campos estruturais/configuracao mudam
/// (`configure`/spawn/retorno), nunca a cada tick de animacao (9.61). Tambem
/// alinha os anexos leves (`MOTION_ANIMATION`/`MOTION_RUNTIME`) ao valor
/// gravado, para uma escrita completa posterior nunca deixar o leve defasado.
pub fn write_entity_data(
    host: &mut dyn ServerHost,
    entity: EntityRef,
    data: MotionEntityData,
) -> bool {
    let animation = MotionAnimationState {
        animation_ticks: data.animation_ticks,
        animation_speed: data.animation_speed,
        identity: data_structural_identity(&data),
    };
    let damage_cooldown = data.damage_cooldown;
    let holder = Holder::Entity(entity.id());
    if let Err(error) = MOTION_ENTITY_DATA.set(host.attachments(), holder, data) {
        log::warn!(
            "Failed to store motion entity data on entity {}: {error:?}",
            entity.id()
        );
        return false;
    }
    if let Err(error) = MOTION_ENTITY_DATA.sync_data(host.attachments(), holder) {
        log::warn!(
            "Failed to queue motion entity data sync on entity {}: {error:?}",
            entity.id()
        );
        return false;
    }
    let current_animation = MOTION_ANIMATION
        .get_existing(host.attachments(), holder)
        .ok()
        .flatten();
    if current_animation != Some(animation) && !write_animation_state(host, entity, animation) {
        return false;
    }
    let current_runtime = MOTION_RUNTIME
        .get_existing(host.attachments(), holder)
        .ok()
        .flatten();
    if current_runtime.map(|state| state.damage_cooldown) != Some(damage_cooldown) {
        let _ = write_runtime_cooldown(host, entity, damage_cooldown);
    }
    true
}

/// `addFreshEntity` + `configure` do `MultiblockMotionController` sobre
/// `ServerHost`/`LevelRef`: declara a entidade geral pela API Horizon, aplica
/// os flags do Java e grava o anexo sincronizado.
pub struct HostMotionEntitySpawner<'a> {
    host: &'a mut dyn ServerHost,
    level: LevelRef,
}

impl<'a> HostMotionEntitySpawner<'a> {
    pub fn new(host: &'a mut dyn ServerHost, level: LevelRef) -> Self {
        Self { host, level }
    }
}

impl MotionEntitySpawner for HostMotionEntitySpawner<'_> {
    fn spawn(
        &mut self,
        snapshot: &StructureSnapshot,
        origin_min: [i32; 3],
        controller_pos: [i32; 3],
        definition_id: Option<&str>,
        motion: &MultiblockMotion,
    ) -> Option<u128> {
        spawn_motion_entity(
            self.host,
            self.level,
            snapshot,
            origin_min,
            controller_pos,
            definition_id,
            motion,
        )
    }
}

/// `ModEntities.MOTION_ENTITY.create` + `configure` + `addFreshEntity` sobre
/// `ServerHost`/`LevelRef`: cria a entidade geral, aplica os flags do Java e
/// grava o anexo sincronizado. Compartilhado por [`HostMotionEntitySpawner`] e
/// [`HostMotionLifecycleHost`].
pub fn spawn_motion_entity(
    host: &mut dyn ServerHost,
    level: LevelRef,
    snapshot: &StructureSnapshot,
    origin_min: [i32; 3],
    controller_pos: [i32; 3],
    definition_id: Option<&str>,
    motion: &MultiblockMotion,
) -> Option<u128> {
    let game_time = level.game_time(&*host).unwrap_or(0);
    let data = MotionEntityData::from_capture(
        &*host,
        snapshot,
        origin_min,
        controller_pos,
        definition_id,
        motion,
        game_time,
    )?;
    let spawn = EntitySpawn::new(SpawnBody::General);
    let entity = level.spawn_entity(host, MOTION_ENTITY_ID, data.spawn_position(), &spawn)?;
    let uuid = match entity.uuid(host) {
        Some(uuid) => uuid,
        None => {
            let _ = entity.discard(host);
            return None;
        }
    };
    if !entity.set_no_gravity(host, true) {
        log::warn!("Motion entity {} refused setNoGravity(true)", entity.id());
    }
    if !entity.set_no_physics(host, true) {
        // General entities nao tem a flag `noPhysics` gravavel na API
        // (`entity_set_no_physics` devolve false); a entidade geral ja nao
        // aplica fisica propria (9.57). Mantido como debug para nao poluir o log.
        log::debug!(
            "Motion entity {} refused setNoPhysics(true): general entity has no writable noPhysics flag",
            entity.id()
        );
    }
    if !entity.set_invulnerable(host, true) {
        // General entities nao sao mobs; o Java usa setPermanentlyInvulnerable
        // e o hurt e' sempre false (9.44).
        log::debug!(
            "Motion entity {} does not store the mob Invulnerable flag; hurt stays false",
            entity.id()
        );
    }
    if !entity.set_pickable(host, false) {
        log::warn!("Motion entity {} refused setPickable(false)", entity.id());
    }
    let (width, height) = data.dimensions();
    if !entity.set_dimensions(host, width, height) {
        log::warn!(
            "Motion entity {} refused dimensions {width} x {height}",
            entity.id()
        );
    }
    if !write_entity_data(host, entity, data) {
        let _ = entity.discard(host);
        return None;
    }
    // Fallback wasm para o hook `entity_leave_level` (sem UUID no evento):
    // registra o UUID no anexo de runtime somente-servidor.
    let _ = write_runtime_uuid(host, entity, uuid);
    Some(uuid)
}

/// `serverLevel.getEntity(uuid) instanceof MultiblockMotionEntity` ->
/// `setAnimationSpeed(speed)`. A presenca do anexo [`MOTION_ENTITY_DATA`] e'
/// o proxy de `instanceof` (so entidades de motion carregam o anexo).
/// Devolve `true` quando a entidade de motion existe (como o `instanceof` do
/// Java), mesmo que a velocidade nao mude; o anexo leve so e' regravado quando
/// o valor efetivamente muda.
pub fn set_motion_animation_speed_host(
    host: &mut dyn ServerHost,
    level: LevelRef,
    uuid: u128,
    speed: f32,
) -> bool {
    let Some(entity) = level.entity_by_uuid(&*host, mod_api::EntityUuid(uuid)) else {
        return false;
    };
    let Some(mut data) = read_entity_data(host, entity) else {
        return false;
    };
    let before = data.animation_speed;
    data.set_animation_speed(speed);
    if data.animation_speed.to_bits() != before.to_bits() {
        // 9.61: so o anexo leve de animacao (ticks + velocidade) e' regravado
        // e sincronizado; o anexo principal com a estrutura nao e' reenviado.
        let _ = write_animation_state(
            host,
            entity,
            MotionAnimationState {
                animation_ticks: data.animation_ticks,
                animation_speed: data.animation_speed,
                identity: data_structural_identity(&data),
            },
        );
    }
    // `instanceof MultiblockMotionEntity`: a entidade e' de motion (anexo
    // presente). O Java chama setAnimationSpeed mesmo quando o valor nao muda.
    true
}

/// `MotionEntityWorld` minimo para `requestReturn` (so restaura partes,
/// resolve estados e descarta a entidade; os demais metodos sao no-op).
struct MotionReturnWorld<'a> {
    host: &'a mut dyn ServerHost,
    level: LevelRef,
}

impl MotionEntityWorld for MotionReturnWorld<'_> {
    fn is_loaded(&self, pos: [i32; 3]) -> bool {
        self.level.is_loaded(&*self.host, pos)
    }

    fn entity_by_uuid(&mut self, uuid: u128) -> Option<EntityRef> {
        self.level
            .entity_by_uuid(&*self.host, mod_api::EntityUuid(uuid))
    }

    fn controller_exists(&mut self, _pos: [i32; 3]) -> bool {
        false
    }

    fn controller_accepts(
        &mut self,
        _pos: [i32; 3],
        _entity_uuid: u128,
        _definition_id: Option<&str>,
        _motion_id: &str,
    ) -> bool {
        false
    }

    fn controller_on_motion_removed(
        &mut self,
        _pos: [i32; 3],
        _motion_id: &str,
        _entity_uuid: u128,
    ) {
    }

    fn controller_motion_damage(&mut self, _pos: [i32; 3], base: f32) -> f32 {
        base
    }

    fn living_entities_in_box(&mut self, _min: [f64; 3], _max: [f64; 3]) -> Vec<EntityRef> {
        Vec::new()
    }

    fn nearest_player(&mut self, _center: [f64; 3], _radius: f64) -> Option<EntityRef> {
        None
    }

    fn entity_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
        entity.position(&*self.host)
    }

    fn is_spectator(&self, _entity: EntityRef) -> bool {
        false
    }

    fn is_alive(&self, _entity: EntityRef) -> bool {
        false
    }

    fn hurt(
        &mut self,
        _target: EntityRef,
        _damage_type: &str,
        _amount: f32,
        _direct: Option<EntityRef>,
        _causing: Option<EntityRef>,
    ) -> Option<bool> {
        None
    }

    fn discard(&mut self, entity: EntityRef) -> bool {
        entity.discard(&mut *self.host)
    }

    fn resolve_state(&mut self, canonical: &str) -> Option<BlockState> {
        self.host.block_state_id(canonical)
    }

    fn set_block(
        &mut self,
        pos: [i32; 3],
        state: BlockState,
        flags: BlockUpdateFlags,
    ) -> bool {
        self.level
            .set_block(&mut *self.host, pos, state, flags)
            .unwrap_or(false)
    }

    fn restore_block_entity(&mut self, pos: [i32; 3], data: Compound) {
        if let Some(entity) = self.host.block_entity(self.level, pos) {
            let _ = entity.replace_data_quiet(&mut *self.host, data);
        }
    }

    fn read_data(&mut self, entity: EntityRef) -> Option<MotionEntityData> {
        read_entity_data(&mut *self.host, entity)
    }

    fn write_data(&mut self, entity: EntityRef, data: MotionEntityData) -> bool {
        write_entity_data(&mut *self.host, entity, data)
    }
}

/// `serverLevel.getEntity(uuid) instanceof MultiblockMotionEntity` ->
/// `requestReturn()` (restaura as partes e descarta a entidade). Devolve
/// `true` quando `request_return` agiu.
pub fn request_motion_return_host(host: &mut dyn ServerHost, level: LevelRef, uuid: u128) -> bool {
    let Some(entity) = level.entity_by_uuid(&*host, mod_api::EntityUuid(uuid)) else {
        return false;
    };
    let Some(mut data) = read_entity_data(host, entity) else {
        return false;
    };
    let mut world = MotionReturnWorld { host, level };
    request_return(&mut world, entity, &mut data)
}

/// `MotionEntityWorld` do hook `entity_leave_level`: a entidade ja saiu das
/// listas do nivel, o controller e' lido do BE + runtime global (sem o atalho
/// do proprio tick do controller BE). Usado por [`handle_entity_leave_level`].
struct HostMotionRemovalWorld<'a> {
    host: &'a mut dyn ServerHost,
    level: LevelRef,
    dimension: &'static str,
}

impl HostMotionRemovalWorld<'_> {
    fn is_controller_at(&mut self, pos: [i32; 3]) -> bool {
        let Some(block_state) = self.level.block_state(&*self.host, pos) else {
            return false;
        };
        let is_controller = {
            let query = HostWorld::from_host(&*self.host, self.level);
            query.block_is(block_state.block(), content::CONTROLLER)
        };
        is_controller && self.host.block_entity(self.level, pos).is_some()
    }
}

impl MotionEntityWorld for HostMotionRemovalWorld<'_> {
    fn is_loaded(&self, pos: [i32; 3]) -> bool {
        self.level.is_loaded(&*self.host, pos)
    }

    fn entity_by_uuid(&mut self, uuid: u128) -> Option<EntityRef> {
        self.level
            .entity_by_uuid(&*self.host, mod_api::EntityUuid(uuid))
    }

    fn controller_exists(&mut self, pos: [i32; 3]) -> bool {
        self.is_controller_at(pos)
    }

    fn controller_accepts(
        &mut self,
        pos: [i32; 3],
        entity_uuid: u128,
        definition_id: Option<&str>,
        motion_id: &str,
    ) -> bool {
        if !self.is_controller_at(pos) {
            return false;
        }
        let Some(entity) = self.host.block_entity(self.level, pos) else {
            return false;
        };
        let Some(nbt) = entity.data(&*self.host) else {
            return false;
        };
        let definition = state::definition(&nbt);
        let owner_definition_id = state::definition_id(&nbt);
        let runtime = state::load(self.dimension, pos);
        runtime.motions.accepts(
            definition.as_deref(),
            owner_definition_id.as_deref(),
            definition_id,
            motion_id,
            entity_uuid,
        )
    }

    fn controller_on_motion_removed(
        &mut self,
        pos: [i32; 3],
        motion_id: &str,
        entity_uuid: u128,
    ) {
        let mut runtime = state::load(self.dimension, pos);
        if runtime.motions.on_removed(motion_id, entity_uuid) {
            runtime.pending_changed = true;
            state::store(self.dimension, pos, runtime);
        }
    }

    fn controller_motion_damage(&mut self, _pos: [i32; 3], base: f32) -> f32 {
        base
    }

    fn living_entities_in_box(&mut self, _min: [f64; 3], _max: [f64; 3]) -> Vec<EntityRef> {
        Vec::new()
    }

    fn nearest_player(&mut self, _center: [f64; 3], _radius: f64) -> Option<EntityRef> {
        None
    }

    fn entity_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
        entity.position(&*self.host)
    }

    fn is_spectator(&self, _entity: EntityRef) -> bool {
        false
    }

    fn is_alive(&self, _entity: EntityRef) -> bool {
        false
    }

    fn hurt(
        &mut self,
        _target: EntityRef,
        _damage_type: &str,
        _amount: f32,
        _direct: Option<EntityRef>,
        _causing: Option<EntityRef>,
    ) -> Option<bool> {
        None
    }

    fn discard(&mut self, entity: EntityRef) -> bool {
        entity.discard(&mut *self.host)
    }

    fn resolve_state(&mut self, canonical: &str) -> Option<BlockState> {
        self.host.block_state_id(canonical)
    }

    fn set_block(&mut self, pos: [i32; 3], state: BlockState, flags: BlockUpdateFlags) -> bool {
        self.level
            .set_block(&mut *self.host, pos, state, flags)
            .unwrap_or(false)
    }

    fn restore_block_entity(&mut self, pos: [i32; 3], data: Compound) {
        if let Some(entity) = self.host.block_entity(self.level, pos) {
            let _ = entity.replace_data_quiet(&mut *self.host, data);
        }
    }

    fn read_data(&mut self, entity: EntityRef) -> Option<MotionEntityData> {
        read_entity_data(&mut *self.host, entity)
    }

    fn write_data(&mut self, entity: EntityRef, data: MotionEntityData) -> bool {
        write_entity_data(&mut *self.host, entity, data)
    }
}

/// Resolve o UUID da entidade que saiu do nivel. O evento do Horizon nao
/// carrega UUID e a entidade ja saiu das listas, entao tenta em ordem:
/// 1. `MOTION_RUNTIME.uuid` (gravado no spawn e reforcado no tick);
/// 2. `host.entity(entity_id).uuid()` se o handle ainda resolver;
/// 3. UUID rastreado pelo controller para o id da motion (se o nivel ainda
///    nao associa esse UUID a outra entidade viva).
fn resolve_leave_entity_uuid(
    host: &mut dyn ServerHost,
    level: LevelRef,
    entity_id: u32,
    data: &MotionEntityData,
) -> Option<u128> {
    if let Some(uuid) = read_runtime_state_by_id(host, entity_id).and_then(|state| state.uuid) {
        return Some(uuid);
    }
    if let Some(entity) = host.entity(entity_id) {
        if let Some(uuid) = entity.uuid(host) {
            return Some(uuid);
        }
    }
    let pos = data.controller_pos;
    if !level.is_loaded(&*host, pos) {
        return None;
    }
    let block_state = level.block_state(&*host, pos)?;
    let is_controller = {
        let query = HostWorld::from_host(&*host, level);
        query.block_is(block_state.block(), content::CONTROLLER)
    };
    if !is_controller {
        return None;
    }
    let _ = host.block_entity(level, pos)?;
    let dimension = host.dimension();
    let runtime = state::load(dimension, pos);
    let uuid = runtime.motions.entity_for(&data.motion.id)?;
    let matches = level
        .entity_by_uuid(&*host, mod_api::EntityUuid(uuid))
        .map(|entity| entity.id() == entity_id)
        .unwrap_or(true);
    matches.then_some(uuid)
}

/// `MultiblockMotionEntity.remove(RemovalReason)` chamado a partir do hook
/// `entity_leave_level` do Horizon (`reason.should_destroy()` verdadeiro:
/// `Killed`/`Discarded`). Tambem retorna `Ignored` para outro `kind`, para
/// anexo ausente e para `returning` ja verdadeiro. Quando o nivel nao esta
/// aberto ou o UUID nao pode ser resolvido, restaura as partes e loga o
/// aviso (sem descartar a entidade: ela ja saiu do nivel).
pub fn handle_entity_leave_level(
    host: &mut dyn ServerHost,
    entity_id: u32,
    kind: &str,
    reason: LeaveReason,
) -> MotionRemoveOutcome {
    if kind != MOTION_ENTITY_ID || !reason.should_destroy() {
        return MotionRemoveOutcome::Ignored;
    }
    let Some(data) = read_entity_data_by_id(host, entity_id) else {
        return MotionRemoveOutcome::Ignored;
    };
    if data.returning {
        return MotionRemoveOutcome::Ignored;
    }
    let dimension = host.dimension();
    let Some(level) = host.level(dimension) else {
        log::warn!(
            "Multiblock motion entity {entity_id} (motion '{}') left level {dimension}, but the level is not open; parts at {:?} were not restored",
            data.motion.id,
            data.origin_min
        );
        return MotionRemoveOutcome::Ignored;
    };
    let uuid = resolve_leave_entity_uuid(host, level, entity_id, &data);
    let mut world = HostMotionRemovalWorld {
        host,
        level,
        dimension,
    };
    match uuid {
        Some(uuid) => {
            let mut data = data;
            remove_motion_entity(&mut world, uuid, &mut data, reason)
        }
        None => {
            log::warn!(
                "Multiblock motion entity {entity_id} (motion '{}') left its level without a resolvable UUID; restoring parts at {:?}",
                data.motion.id,
                data.origin_min
            );
            restore_parts(&mut world, &data);
            MotionRemoveOutcome::ControllerLost
        }
    }
}

// ---------------------------------------------------------------------------
// Devolucoes adiadas (9.46)
// ---------------------------------------------------------------------------

/// Devolucoes pedidas por hooks sem `ServerHost` (ex.: `pre_remove`,
/// `on_neighbor_changed`/`invalidate_deferred`): `(dimensao, uuid)`. Drenadas
/// no proximo ponto com `ServerHost` (`server_tick`/`level_tick_post`/
/// `block_entity_tick_post`). Se o nivel/dimensao nao estiver aberto, ficam
/// para a proxima tentativa.
static PENDING_MOTION_RETURNS: std::sync::Mutex<Option<Vec<(String, u128)>>> =
    std::sync::Mutex::new(None);

/// Guarda UUIDs de motions que devem receber `requestReturn` quando houver
/// `ServerHost` (ver [`drain_stashed_motion_returns`]).
pub fn stash_motion_returns(dimension: &str, uuids: impl IntoIterator<Item = u128>) {
    let mut guard = PENDING_MOTION_RETURNS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    for uuid in uuids {
        guard
            .get_or_insert_with(Vec::new)
            .push((dimension.to_string(), uuid));
    }
}

/// Retira todas as devolucoes adiadas (ordem de insercao).
pub fn take_all_stashed_motion_returns() -> Vec<(String, u128)> {
    let mut guard = PENDING_MOTION_RETURNS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    guard.take().unwrap_or_default()
}

/// Descarta devolucoes adiadas (reset de mundo/testes).
pub fn clear_stashed_motion_returns() {
    let mut guard = PENDING_MOTION_RETURNS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    *guard = None;
}

/// Drena [`PENDING_MOTION_RETURNS`] com `ServerHost`: cada entrada usa o
/// `LevelRef` da dimensao; dimensoes sem nivel aberto (ou seja, `host.level`
/// devolve `None`) voltam para o stash na ordem original. Devolve quantas
/// entidades receberam `requestReturn` (presentes e com anexo).
pub fn drain_stashed_motion_returns(host: &mut dyn ServerHost) -> usize {
    let pending = take_all_stashed_motion_returns();
    if pending.is_empty() {
        return 0;
    }
    let mut applied = 0;
    let mut retry: Vec<(String, u128)> = Vec::new();
    for (dimension, uuid) in pending {
        match host.level(&dimension) {
            Some(level) => {
                if request_motion_return_host(host, level, uuid) {
                    applied += 1;
                }
            }
            None => retry.push((dimension, uuid)),
        }
    }
    if !retry.is_empty() {
        let mut guard = PENDING_MOTION_RETURNS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let list = guard.get_or_insert_with(Vec::new);
        let mut merged = retry;
        merged.append(list);
        *list = merged;
    }
    applied
}

/// Host combinado `MotionWorld + MotionEntitySpawner + MotionLifecycleHost`
/// sobre `ServerHost`/`LevelRef`, usado pelo ciclo de vida do controller
/// (`structure::server_tick`/`recipe_tick::tick_server`/hooks).
pub struct HostMotionLifecycleHost<'a> {
    host: &'a mut dyn ServerHost,
    level: LevelRef,
}

impl<'a> HostMotionLifecycleHost<'a> {
    pub fn new(host: &'a mut dyn ServerHost, level: LevelRef) -> Self {
        Self { host, level }
    }
}

impl MotionWorld for HostMotionLifecycleHost<'_> {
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

    fn set_block(
        &mut self,
        pos: [i32; 3],
        state: BlockState,
        flags: BlockUpdateFlags,
    ) -> bool {
        self.level
            .set_block(&mut *self.host, pos, state, flags)
            .unwrap_or(false)
    }

    fn restore_block_entity(&mut self, pos: [i32; 3], data: Compound) {
        if let Some(entity) = self.host.block_entity(self.level, pos) {
            let _ = entity.replace_data_quiet(&mut *self.host, data);
        }
    }
}

impl MotionEntitySpawner for HostMotionLifecycleHost<'_> {
    fn spawn(
        &mut self,
        snapshot: &StructureSnapshot,
        origin_min: [i32; 3],
        controller_pos: [i32; 3],
        definition_id: Option<&str>,
        motion: &MultiblockMotion,
    ) -> Option<u128> {
        spawn_motion_entity(
            self.host,
            self.level,
            snapshot,
            origin_min,
            controller_pos,
            definition_id,
            motion,
        )
    }
}

impl MotionLifecycleHost for HostMotionLifecycleHost<'_> {
    fn request_motion_return(&mut self, uuid: u128) {
        let _ = request_motion_return_host(self.host, self.level, uuid);
    }

    fn set_motion_animation_speed(&mut self, uuid: u128, speed: f32) -> bool {
        set_motion_animation_speed_host(self.host, self.level, uuid, speed)
    }
}

// ---------------------------------------------------------------------------
// Tick / dano / retorno / remocao (9.44)
// ---------------------------------------------------------------------------

/// Tipo de dano padrao do ataque de jogador (`DamageTypes.PLAYER_ATTACK`).
pub const DAMAGE_SOURCE_PLAYER_ATTACK: &str = "minecraft:player_attack";
/// Tipo de dano generico (`DamageTypes.GENERIC`).
pub const DAMAGE_SOURCE_GENERIC: &str = "minecraft:generic";
/// Raio do `level.getNearestPlayer(this, 16.0D)` do Java.
pub const DAMAGE_PLAYER_RADIUS: f64 = 16.0;
/// Motivo do `returnToOrigin` quando o controller sumiu (`getBlockEntity`).
pub const RETURN_REASON_CONTROLLER_MISSING: &str = "controller missing";
/// Motivo do `returnToOrigin` quando `controller.acceptsMotion` recusa.
pub const RETURN_REASON_CONTROLLER_REJECTED: &str = "controller no longer tracks this motion";

/// `Block.UPDATE_ALL` (`NEIGHBORS | CLIENTS` = 3).
fn update_all() -> BlockUpdateFlags {
    BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS
}

/// Operacoes de mundo de `tick`/`damageNearbyEntities`/`requestReturn`/
/// `returnToOrigin`/`remove`/`restoreParts` do `MultiblockMotionEntity` Java.
/// Injetavel nos testes; producao em [`HostMotionEntityWorld`].
///
/// O controller e' referenciado pela posicao (`serverLevel.getBlockEntity`)
/// em vez de um handle opaco: o `accepts`/`onRemoved`/`motionDamage` sao
/// resolvidos no momento da chamada.
pub trait MotionEntityWorld {
    /// `serverLevel.isLoaded(pos)`.
    fn is_loaded(&self, pos: [i32; 3]) -> bool;
    /// `serverLevel.getEntity(uuid)`.
    fn entity_by_uuid(&mut self, uuid: u128) -> Option<EntityRef>;
    /// `getBlockEntity(pos) instanceof MultiblockControllerBlockEntity`.
    fn controller_exists(&mut self, pos: [i32; 3]) -> bool;
    /// `controller.acceptsMotion(entity)`. Recebe so os campos que a decisao
    /// usa (`definitionId` e id da motion) para nao precisar clonar a
    /// estrutura inteira no tick do servidor.
    fn controller_accepts(
        &mut self,
        pos: [i32; 3],
        entity_uuid: u128,
        definition_id: Option<&str>,
        motion_id: &str,
    ) -> bool;
    /// `controller.onMotionEntityRemoved(entity)` (remove do mapa e
    /// `setChanged`).
    fn controller_on_motion_removed(
        &mut self,
        pos: [i32; 3],
        motion_id: &str,
        entity_uuid: u128,
    );
    /// `controller.motionDamage(base)` (boosters de `damage`).
    fn controller_motion_damage(&mut self, pos: [i32; 3], base: f32) -> f32;
    /// `serverLevel.getEntitiesOfClass(LivingEntity.class, box)`.
    fn living_entities_in_box(&mut self, min: [f64; 3], max: [f64; 3]) -> Vec<EntityRef>;
    /// `serverLevel.getNearestPlayer(entity, radius)` (sem espectadores).
    fn nearest_player(&mut self, center: [f64; 3], radius: f64) -> Option<EntityRef>;
    /// `entity.position()`.
    fn entity_position(&self, entity: EntityRef) -> Option<[f64; 3]>;
    fn is_spectator(&self, entity: EntityRef) -> bool;
    fn is_alive(&self, entity: EntityRef) -> bool;
    /// `target.hurtServer(level, source, damage)`. `None` quando o tipo de dano
    /// nao esta registrado (ou o handle esta obsoleto); o chamador aplica o
    /// fallback do `resolveDamageSource` como o Java faz no lookup desconhecido.
    fn hurt(
        &mut self,
        target: EntityRef,
        damage_type: &str,
        amount: f32,
        direct: Option<EntityRef>,
        causing: Option<EntityRef>,
    ) -> Option<bool>;
    /// `entity.discard()`.
    fn discard(&mut self, entity: EntityRef) -> bool;
    /// Resolve a string canonica da parte (`MotionPart::state`) de volta para
    /// `BlockState` (o `PartEntry.state` do Java).
    fn resolve_state(&mut self, canonical: &str) -> Option<BlockState>;
    /// `serverLevel.setBlock(pos, state, flags)`.
    fn set_block(&mut self, pos: [i32; 3], state: BlockState, flags: BlockUpdateFlags) -> bool;
    /// Carrega o NBT salvo da parte no BE do `pos`.
    fn restore_block_entity(&mut self, pos: [i32; 3], data: Compound);
    /// Le o anexo da entidade (`read_entity_data`). `None` = anexo ausente.
    fn read_data(&mut self, entity: EntityRef) -> Option<MotionEntityData>;
    /// Grava e enfileira o sync do anexo completo (`write_entity_data`).
    fn write_data(&mut self, entity: EntityRef, data: MotionEntityData) -> bool;
    /// Grava so o estado que muda por tick (animacao/cooldown). O default
    /// mantem o contrato antigo (`write_data`) para mundos de teste; o host
    /// real grava os anexos leves (9.61) sem reenviar a estrutura.
    fn write_animation(&mut self, entity: EntityRef, data: &MotionEntityData) -> bool {
        self.write_data(entity, data.clone())
    }
    /// `level.isClientSide()`. O `ServerHost` de producao so existe no
    /// servidor (sempre `false`); testes podem simular o lado cliente para
    /// exercitar as guardas de `requestReturn`/`remove`/`restoreParts`.
    fn is_client_side(&self) -> bool {
        false
    }
}

/// Origem de dano resolvida para `hurt` (`DamageSource` do Java).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DamageSourceSpec {
    pub damage_type: String,
    pub direct: Option<EntityRef>,
    pub causing: Option<EntityRef>,
}

/// Resultado observavel de [`tick_motion_entity`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MotionTickOutcome {
    /// `returning` ja era verdadeiro: o tick retorna sem animar nem drenar dano.
    AlreadyReturning,
    /// Animacao avancada; controller em chunk nao carregado (`isLoaded` falso).
    ControllerUnloaded,
    /// Controller ausente: `returnToOrigin("controller missing")`.
    ControllerMissing,
    /// `acceptsMotion` recusou: `returnToOrigin("controller no longer tracks this motion")`.
    ControllerRejected,
    /// Tick normal concluido (dano pode ter sido aplicado).
    Ticked,
}

/// Resultado observavel de [`remove_motion_entity`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MotionRemoveOutcome {
    /// `shouldDestroy` falso (`UnloadedToChunk`/`UnloadedWithPlayer`/etc.) ou
    /// entidade ja em retorno: `remove` nao faz nada alem de `super.remove`.
    Ignored,
    /// Controller carregado aceitou: `onRemoved` removeu o registro e as
    /// partes foram restauradas.
    UntrackedFromController,
    /// Controller ausente ou recusou: aviso logado e partes restauradas.
    ControllerLost,
}

fn fallback_damage_source<W: MotionEntityWorld + ?Sized>(
    world: &mut W,
    entity: EntityRef,
) -> DamageSourceSpec {
    if let Some(center) = world.entity_position(entity) {
        if let Some(player) = world.nearest_player(center, DAMAGE_PLAYER_RADIUS) {
            return DamageSourceSpec {
                damage_type: DAMAGE_SOURCE_PLAYER_ATTACK.to_string(),
                direct: Some(player),
                causing: Some(player),
            };
        }
    }
    DamageSourceSpec {
        damage_type: DAMAGE_SOURCE_GENERIC.to_string(),
        direct: None,
        causing: None,
    }
}

/// `resolveDamageSource`: `Identifier.tryParse(damageSource)`;
/// `minecraft:player_attack` usa o jogador mais proximo em 16 blocos quando
/// existe; qualquer identifier valido vira o tipo de dano do `hurt`; um
/// identifier invalido cai para jogador proximo / `minecraft:generic`. Um tipo
/// de dano nao registrado no Horizon (`hurt` -> `None`) recebe o mesmo fallback
/// no momento do `hurt` (ver [`damage_nearby_entities`]).
pub fn resolve_damage_source<W: MotionEntityWorld + ?Sized>(
    world: &mut W,
    entity: EntityRef,
    data: &MotionEntityData,
) -> DamageSourceSpec {
    resolve_damage_source_str(world, entity, &data.motion.damage_source)
}

fn resolve_damage_source_str<W: MotionEntityWorld + ?Sized>(
    world: &mut W,
    entity: EntityRef,
    raw: &str,
) -> DamageSourceSpec {
    if let Ok(id) = Identifier::parse(raw) {
        let canonical = id.to_string();
        if canonical == DAMAGE_SOURCE_PLAYER_ATTACK {
            if let Some(center) = world.entity_position(entity) {
                if let Some(player) = world.nearest_player(center, DAMAGE_PLAYER_RADIUS) {
                    return DamageSourceSpec {
                        damage_type: canonical,
                        direct: Some(player),
                        causing: Some(player),
                    };
                }
            }
        }
        return DamageSourceSpec {
            damage_type: canonical,
            direct: None,
            causing: None,
        };
    }
    fallback_damage_source(world, entity)
}

/// `damageNearbyEntities`: amostra a caixa no `elapsedTicks`, filtra
/// `LivingEntity` viva e nao espectadora e chama `hurt` com o dano escalado
/// pelos boosters do controller. Devolve quantos alvos receberam `hurt`.
pub fn damage_nearby_entities<W: MotionEntityWorld + ?Sized>(
    world: &mut W,
    entity: EntityRef,
    data: &MotionEntityData,
    controller_pos: [i32; 3],
) -> usize {
    let boxed = if data.structure.is_empty() {
        None
    } else {
        data.damage_box()
    };
    damage_nearby_in_box(world, entity, &data.motion, boxed, controller_pos)
}

/// Caixa de dano a partir dos campos escalares do anexo (sem clonar as
/// partes), usada pelo tick rapido do host.
fn damage_box_from_fields(
    motion: &MultiblockMotion,
    origin_min: [i32; 3],
    dims: [i32; 3],
    has_parts: bool,
    animation_ticks: f64,
) -> Option<([f64; 3], [f64; 3])> {
    if !has_parts {
        return None;
    }
    let [sx, sy, sz] = dims;
    let transform = motion.sample(animation_ticks.floor(), sx, sy, sz);
    let min = [
        f64::from(origin_min[0]) + transform.offset[0],
        f64::from(origin_min[1]) + transform.offset[1],
        f64::from(origin_min[2]) + transform.offset[2],
    ];
    let max = [
        min[0] + f64::from(sx),
        min[1] + f64::from(sy),
        min[2] + f64::from(sz),
    ];
    Some((min, max))
}

fn damage_nearby_in_box<W: MotionEntityWorld + ?Sized>(
    world: &mut W,
    entity: EntityRef,
    motion: &MultiblockMotion,
    boxed: Option<([f64; 3], [f64; 3])>,
    controller_pos: [i32; 3],
) -> usize {
    let damage = world.controller_motion_damage(controller_pos, motion.damage);
    let Some((min, max)) = boxed else {
        return 0;
    };
    if damage <= 0.0 {
        return 0;
    }
    let source = resolve_damage_source_str(world, entity, &motion.damage_source);
    let mut fallback_source: Option<DamageSourceSpec> = None;
    let targets = world.living_entities_in_box(min, max);
    let mut hurt_count = 0;
    for target in targets {
        if world.is_spectator(target) || !world.is_alive(target) {
            continue;
        }
        let result = world.hurt(
            target,
            &source.damage_type,
            damage,
            source.direct,
            source.causing,
        );
        hurt_count += 1;
        if result.is_none() {
            if fallback_source.is_none() {
                fallback_source = Some(fallback_damage_source(world, entity));
            }
            if let Some(fallback) = fallback_source.as_ref() {
                if fallback != &source {
                    let _ = world.hurt(
                        target,
                        &fallback.damage_type,
                        damage,
                        fallback.direct,
                        fallback.causing,
                    );
                }
            }
        }
    }
    hurt_count
}

/// `restoreParts`: devolve cada parte ao `originMin + (dx, dy, dz)` com
/// `Block.UPDATE_ALL` e recarrega o NBT do BE quando capturado. Um estado que
/// nao resolve mais no host e' logado e pulado (o Java sempre tem um
/// `BlockState` vivo). Devolve quantas partes foram restauradas.
pub fn restore_parts<W: MotionEntityWorld + ?Sized>(
    world: &mut W,
    data: &MotionEntityData,
) -> usize {
    // Java: `if (!(this.level() instanceof ServerLevel serverLevel)) return;`.
    if world.is_client_side() {
        return 0;
    }
    let mut restored = 0;
    for part in &data.structure.parts {
        let pos = [
            data.origin_min[0] + part.dx,
            data.origin_min[1] + part.dy,
            data.origin_min[2] + part.dz,
        ];
        let Some(state) = world.resolve_state(&part.state) else {
            log::warn!(
                "Motion '{}' cannot restore part at {:?}: unknown block state '{}'",
                data.motion.id,
                pos,
                part.state
            );
            continue;
        };
        let _ = world.set_block(pos, state, update_all());
        if let Some(tag) = &part.nbt {
            world.restore_block_entity(pos, tag.clone());
        }
        restored += 1;
    }
    restored
}

/// `requestReturn`: sem log de debug; no-op se ja retornando. Marca
/// `returning`, restaura as partes e descarta a entidade. Devolve `true`
/// quando agiu.
pub fn request_return<W: MotionEntityWorld + ?Sized>(
    world: &mut W,
    entity: EntityRef,
    data: &mut MotionEntityData,
) -> bool {
    if world.is_client_side() || data.returning {
        return false;
    }
    data.returning = true;
    restore_parts(world, data);
    world.discard(entity);
    true
}

/// `returnToOrigin(reason)`: no-op se ja retornando; loga
/// `Returning multiblock motion '<id>' (<uuid>): <reason>` em debug, marca
/// `returning`, restaura as partes e descarta a entidade. Devolve `true`
/// quando agiu.
pub fn return_to_origin<W: MotionEntityWorld + ?Sized>(
    world: &mut W,
    entity: EntityRef,
    entity_uuid: u128,
    data: &mut MotionEntityData,
    reason: &str,
) -> bool {
    if data.returning {
        return false;
    }
    log::debug!(
        "Returning multiblock motion '{}' ({}): {}",
        data.motion.id,
        format_uuid(entity_uuid),
        reason
    );
    data.returning = true;
    restore_parts(world, data);
    world.discard(entity);
    true
}

/// `remove(RemovalReason reason)` do Java (parte de dominio, sem
/// `super.remove`): so age no servidor, quando ainda nao esta retornando e
/// `reason.shouldDestroy()`. Marca `returning`; se o controller esta carregado
/// e aceita, chama `onMotionEntityRemoved` (remove o registro); senao loga o
/// aviso de controller perdido; sempre restaura as partes.
///
/// No wasm, o caminho automatico e' o hook `entity_leave_level` (server-side,
/// despachado para qualquer tipo de entidade) atraves de
/// [`handle_entity_leave_level`]; o `general_entity_tick` continua sem
/// despacho para wasm (o tick/dano/retorno vem do fallback do controller BE).
/// O hook de saida nao carrega UUID: [`handle_entity_leave_level`] resolve o
/// UUID pelo anexo de runtime (gravado no spawn/tick), pelo `host.entity` ou
/// pelo registro do controller.
pub fn remove_motion_entity<W: MotionEntityWorld + ?Sized>(
    world: &mut W,
    entity_uuid: u128,
    data: &mut MotionEntityData,
    reason: LeaveReason,
) -> MotionRemoveOutcome {
    if world.is_client_side() || data.returning || !reason.should_destroy() {
        return MotionRemoveOutcome::Ignored;
    }
    data.returning = true;
    let controller_pos = data.controller_pos;
    let found = world.is_loaded(controller_pos) && world.controller_exists(controller_pos);
    let outcome = if found
        && world.controller_accepts(
            controller_pos,
            entity_uuid,
            data.definition_id(),
            &data.motion.id,
        )
    {
        world.controller_on_motion_removed(controller_pos, &data.motion.id, entity_uuid);
        MotionRemoveOutcome::UntrackedFromController
    } else {
        log::warn!(
            "Multiblock motion entity {} (motion '{}') lost its controller at {:?}; restoring parts at {:?}",
            format_uuid(entity_uuid),
            data.motion.id,
            data.controller_pos,
            data.origin_min
        );
        MotionRemoveOutcome::ControllerLost
    };
    restore_parts(world, data);
    outcome
}

/// Campos estruturais/configuracao (o que justifica regravar/sincronizar o
/// anexo completo). Animacao/cooldown ficam nos anexos leves (9.61).
fn same_persistent_state(a: &MotionEntityData, b: &MotionEntityData) -> bool {
    a.start_time == b.start_time
        && a.origin_min == b.origin_min
        && a.controller_pos == b.controller_pos
        && a.definition_id == b.definition_id
        && a.returning == b.returning
        && a.animation_speed.to_bits() == b.animation_speed.to_bits()
        && a.motion == b.motion
        && a.structure == b.structure
}

fn same_animation_state(a: &MotionEntityData, b: &MotionEntityData) -> bool {
    a.animation_ticks.to_bits() == b.animation_ticks.to_bits()
        && a.synced_animation_ticks.to_bits() == b.synced_animation_ticks.to_bits()
        && a.animation_speed.to_bits() == b.animation_speed.to_bits()
        && a.damage_cooldown == b.damage_cooldown
}

fn write_motion_if_changed<W: MotionEntityWorld + ?Sized>(
    world: &mut W,
    entity: EntityRef,
    before: &MotionEntityData,
    data: &MotionEntityData,
) {
    // `animation_speed` e' estrutural para o anexo completo, mas tambem vai
    // no anexo leve; se so a animacao/cooldown mudou, grava so o leve.
    if !same_persistent_state(before, data) {
        world.write_data(entity, data.clone());
    } else if !same_animation_state(before, data) {
        world.write_animation(entity, data);
    }
}

/// `MultiblockMotionEntity.tick()` no servidor: retorna cedo se `returning`;
/// avanca a animacao e publica `ANIMATION_TICKS`; verifica chunk carregado,
/// controller existente e `acceptsMotion` (retornando as partes nas falhas) e
/// drena o cooldown de dano quando `damageEntities`. O anexo e' regravado
/// apenas quando o estado muda.
pub fn tick_motion_entity<W: MotionEntityWorld + ?Sized>(
    world: &mut W,
    entity: EntityRef,
    entity_uuid: u128,
    data: &mut MotionEntityData,
) -> MotionTickOutcome {
    if data.returning {
        return MotionTickOutcome::AlreadyReturning;
    }
    let before = data.clone();
    data.step_server_animation();
    let controller_pos = data.controller_pos;
    if !world.is_loaded(controller_pos) {
        log::debug!(
            "motion tick '{}' controller unloaded at {controller_pos:?}",
            data.motion.id
        );
        write_motion_if_changed(world, entity, &before, data);
        return MotionTickOutcome::ControllerUnloaded;
    }
    if !world.controller_exists(controller_pos) {
        log::debug!(
            "motion tick '{}' controller missing at {controller_pos:?}",
            data.motion.id
        );
        return_to_origin(
            world,
            entity,
            entity_uuid,
            data,
            RETURN_REASON_CONTROLLER_MISSING,
        );
        return MotionTickOutcome::ControllerMissing;
    }
    if !world.controller_accepts(
        controller_pos,
        entity_uuid,
        data.definition_id(),
        &data.motion.id,
    ) {
        log::debug!(
            "motion tick '{}' rejected at {controller_pos:?} (uuid {:?}, definition {:?}, origin {:?})",
            data.motion.id,
            entity_uuid,
            data.definition_id(),
            data.origin_min
        );
        return_to_origin(
            world,
            entity,
            entity_uuid,
            data,
            RETURN_REASON_CONTROLLER_REJECTED,
        );
        return MotionTickOutcome::ControllerRejected;
    }
    if data.motion.damage_entities {
        data.damage_cooldown -= 1;
        if data.damage_cooldown <= 0 {
            data.damage_cooldown = data.motion.damage_interval;
            damage_nearby_entities(world, entity, data, controller_pos);
        }
    }
    write_motion_if_changed(world, entity, &before, data);
    MotionTickOutcome::Ticked
}

/// Implementacao de [`MotionEntityWorld`] sobre `ServerHost` + `LevelRef`,
/// usada pelo fallback de tick do controller BE. O controller que esta
/// tiquando (`controller_pos`/`controller_nbt`/`runtime`/`reply`) e' lido ao
/// vivo; um controller em outra posicao e' lido do BE + runtime global.
pub struct HostMotionEntityWorld<'a> {
    host: &'a mut dyn ServerHost,
    level: LevelRef,
    dimension: &'static str,
    controller_pos: [i32; 3],
    controller_nbt: &'a mut Compound,
    runtime: &'a mut Runtime,
    reply: &'a mut bool,
}

impl<'a> HostMotionEntityWorld<'a> {
    pub fn new(
        host: &'a mut dyn ServerHost,
        level: LevelRef,
        controller_pos: [i32; 3],
        controller_nbt: &'a mut Compound,
        runtime: &'a mut Runtime,
        reply: &'a mut bool,
    ) -> Self {
        let dimension = host.dimension();
        Self {
            host,
            level,
            dimension,
            controller_pos,
            controller_nbt,
            runtime,
            reply,
        }
    }
}

impl MotionEntityWorld for HostMotionEntityWorld<'_> {
    fn is_loaded(&self, pos: [i32; 3]) -> bool {
        self.level.is_loaded(&*self.host, pos)
    }

    fn entity_by_uuid(&mut self, uuid: u128) -> Option<EntityRef> {
        self.level
            .entity_by_uuid(&*self.host, mod_api::EntityUuid(uuid))
    }

    fn controller_exists(&mut self, pos: [i32; 3]) -> bool {
        let Some(block_state) = self.level.block_state(&*self.host, pos) else {
            log::debug!("motion controller_exists {pos:?}: no block state");
            return false;
        };
        let (is_controller, name) = {
            let query = HostWorld::from_host(&*self.host, self.level);
            (
                query.block_is(block_state.block(), content::CONTROLLER),
                query.block_name(block_state.block()),
            )
        };
        if !is_controller {
            log::debug!("motion controller_exists {pos:?}: not a controller (block={name:?})");
            return false;
        }
        // O BE que esta tiquando fica fora do mundo durante o proprio tick
        // (`BlockEntitiesHost::block_entity` devolve None), e este fallback roda
        // de dentro do tick do controller: para a propria posicao a existencia
        // e' o proprio tick em curso.
        if pos == self.controller_pos {
            return true;
        }
        self.host.block_entity(self.level, pos).is_some()
    }

    fn controller_accepts(
        &mut self,
        pos: [i32; 3],
        entity_uuid: u128,
        definition_id: Option<&str>,
        motion_id: &str,
    ) -> bool {
        let evaluate = |nbt: &Compound, runtime: &Runtime| -> bool {
            let definition = state::definition(nbt);
            let owner_definition_id = state::definition_id(nbt);
            runtime.motions.accepts(
                definition.as_deref(),
                owner_definition_id.as_deref(),
                definition_id,
                motion_id,
                entity_uuid,
            )
        };
        if pos == self.controller_pos {
            return evaluate(&*self.controller_nbt, &*self.runtime);
        }
        let Some(entity) = self.host.block_entity(self.level, pos) else {
            return false;
        };
        let Some(nbt) = entity.data(&*self.host) else {
            return false;
        };
        let runtime = state::load(self.dimension, pos);
        evaluate(&nbt, &runtime)
    }

    fn controller_on_motion_removed(
        &mut self,
        pos: [i32; 3],
        motion_id: &str,
        entity_uuid: u128,
    ) {
        if pos == self.controller_pos {
            if self.runtime.motions.on_removed(motion_id, entity_uuid) {
                self.runtime.pending_changed = true;
                *self.reply = true;
            }
            return;
        }
        let mut runtime = state::load(self.dimension, pos);
        if runtime.motions.on_removed(motion_id, entity_uuid) {
            runtime.pending_changed = true;
            state::store(self.dimension, pos, runtime);
        }
    }

    fn controller_motion_damage(&mut self, pos: [i32; 3], base: f32) -> f32 {
        if pos == self.controller_pos {
            let definition = state::definition(&*self.controller_nbt);
            return state::motion_damage(&*self.runtime, definition.as_deref(), base);
        }
        let Some(entity) = self.host.block_entity(self.level, pos) else {
            return base;
        };
        let Some(nbt) = entity.data(&*self.host) else {
            return base;
        };
        let runtime = state::load(self.dimension, pos);
        let definition = state::definition(&nbt);
        state::motion_damage(&runtime, definition.as_deref(), base)
    }

    fn living_entities_in_box(&mut self, min: [f64; 3], max: [f64; 3]) -> Vec<EntityRef> {
        let Some(entities) = self.level.entities_in(&*self.host, min, max) else {
            return Vec::new();
        };
        let mut living = Vec::new();
        for entity in entities {
            if self.host.living(entity).is_some() {
                living.push(entity);
            }
        }
        living
    }

    fn nearest_player(&mut self, center: [f64; 3], radius: f64) -> Option<EntityRef> {
        let players = self.level.online_players(&*self.host)?;
        let radius_sq = radius * radius;
        let mut best: Option<(f64, EntityRef)> = None;
        for player in players {
            let entity = player.entity();
            if self.is_spectator(entity) {
                continue;
            }
            let Some(pos) = self.entity_position(entity) else {
                continue;
            };
            let dx = pos[0] - center[0];
            let dy = pos[1] - center[1];
            let dz = pos[2] - center[2];
            let dist_sq = dx * dx + dy * dy + dz * dz;
            if dist_sq > radius_sq {
                continue;
            }
            if best.map_or(true, |(best_dist, _)| dist_sq < best_dist) {
                best = Some((dist_sq, entity));
            }
        }
        best.map(|(_, entity)| entity)
    }

    fn entity_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
        entity.position(&*self.host)
    }

    fn is_spectator(&self, entity: EntityRef) -> bool {
        entity.spectator(&*self.host).unwrap_or(false)
    }

    fn is_alive(&self, entity: EntityRef) -> bool {
        entity.is_alive(&*self.host).unwrap_or(false)
    }

    fn hurt(
        &mut self,
        target: EntityRef,
        damage_type: &str,
        amount: f32,
        direct: Option<EntityRef>,
        causing: Option<EntityRef>,
    ) -> Option<bool> {
        target.hurt(&mut *self.host, damage_type, amount, direct, causing)
    }

    fn discard(&mut self, entity: EntityRef) -> bool {
        entity.discard(&mut *self.host)
    }

    fn resolve_state(&mut self, canonical: &str) -> Option<BlockState> {
        self.host.block_state_id(canonical)
    }

    fn set_block(&mut self, pos: [i32; 3], state: BlockState, flags: BlockUpdateFlags) -> bool {
        self.level
            .set_block(&mut *self.host, pos, state, flags)
            .unwrap_or(false)
    }

    fn restore_block_entity(&mut self, pos: [i32; 3], data: Compound) {
        if let Some(entity) = self.host.block_entity(self.level, pos) {
            let _ = entity.replace_data_quiet(&mut *self.host, data);
        }
    }

    fn read_data(&mut self, entity: EntityRef) -> Option<MotionEntityData> {
        read_entity_data(&mut *self.host, entity)
    }

    fn write_data(&mut self, entity: EntityRef, data: MotionEntityData) -> bool {
        write_entity_data(&mut *self.host, entity, data)
    }

    fn write_animation(&mut self, entity: EntityRef, data: &MotionEntityData) -> bool {
        let animation_written = write_animation_state(
            &mut *self.host,
            entity,
            MotionAnimationState {
                animation_ticks: data.animation_ticks,
                animation_speed: data.animation_speed,
                identity: data_structural_identity(data),
            },
        );
        let cooldown_written =
            write_runtime_cooldown(&mut *self.host, entity, data.damage_cooldown);
        animation_written || cooldown_written
    }
}

/// Campos escalares extraidos do anexo principal sem clonar `Parts` (9.61:
/// o tick do host nao pode clonar a estrutura inteira a cada tick).
struct HostTickHeader {
    returning: bool,
    controller_pos: [i32; 3],
    definition_id: Option<String>,
    motion: MultiblockMotion,
    origin_min: [i32; 3],
    start_time: i64,
    part_count: usize,
    dims: [i32; 3],
    has_parts: bool,
    animation_ticks: f64,
    animation_speed: f32,
    damage_cooldown: i32,
}

impl HostTickHeader {
    fn from_data(data: &MotionEntityData) -> Self {
        Self {
            returning: data.returning,
            controller_pos: data.controller_pos,
            definition_id: data.definition_id.clone(),
            motion: data.motion.clone(),
            origin_min: data.origin_min,
            start_time: data.start_time,
            part_count: data.structure.parts.len(),
            dims: [
                data.structure.sx,
                data.structure.sy,
                data.structure.sz,
            ],
            has_parts: !data.structure.parts.is_empty(),
            animation_ticks: data.animation_ticks,
            animation_speed: data.animation_speed,
            damage_cooldown: data.damage_cooldown,
        }
    }

    /// Mesmo hash de [`data_structural_identity`] calculado sem clonar as
    /// partes (o cabecalho so guarda a contagem).
    fn identity(&self) -> u64 {
        structural_identity(
            self.start_time,
            &self.motion.id,
            self.origin_min,
            self.controller_pos,
            self.definition_id.as_deref(),
            self.dims,
            self.part_count,
        )
    }
}

/// Le o cabecalho do anexo principal emprestado quando ja decodificado; se
/// ainda estiver no formato salvo cru, forca o decode unico via
/// `get_existing` (que popula o cache decodificado). Nunca clona a estrutura
/// a cada tick.
fn with_host_tick_header(
    host: &mut dyn ServerHost,
    entity: EntityRef,
) -> Option<HostTickHeader> {
    let holder = Holder::Entity(entity.id());
    if !MOTION_ENTITY_DATA.has(host.attachments(), holder).ok()? {
        return None;
    }
    let decoded = MOTION_ENTITY_DATA
        .with_decoded(host.attachments(), holder, |value| {
            value.map(HostTickHeader::from_data)
        })
        .ok()
        .flatten();
    if decoded.is_some() {
        return decoded;
    }
    let data = read_entity_data(host, entity)?;
    Some(HostTickHeader::from_data(&data))
}

enum HostTickAction {
    Unloaded,
    Missing,
    Rejected,
    Ticked,
}

fn host_return_motion(
    host: &mut dyn ServerHost,
    level: LevelRef,
    controller_pos: [i32; 3],
    controller_nbt: &mut Compound,
    runtime: &mut Runtime,
    reply: &mut bool,
    entity: EntityRef,
    uuid: u128,
    animation: MotionAnimationState,
    cooldown: i32,
    reason: &str,
) {
    let Some(mut data) = read_entity_data(host, entity) else {
        return;
    };
    data.animation_ticks = animation.animation_ticks;
    data.synced_animation_ticks = animation.synced_ticks();
    data.animation_speed = animation.animation_speed;
    data.damage_cooldown = cooldown;
    let mut world = HostMotionEntityWorld::new(
        host,
        level,
        controller_pos,
        controller_nbt,
        runtime,
        reply,
    );
    let _ = return_to_origin(&mut world, entity, uuid, &mut data, reason);
}

/// Fallback wasm do `general_entity_tick`: chamado pelo tick do controller BE
/// (`structure::server_tick`) para cada entidade de motion registrada em
/// `runtime.motions`. Le o cabecalho do anexo principal emprestado (sem
/// clonar as partes), roda o tick e grava apenas os anexos leves de
/// animacao/cooldown (9.61). O anexo principal so e' regravado quando campos
/// estruturais mudam (spawn/configure/retorno).
pub fn tick_controller_motions(
    host: &mut dyn ServerHost,
    level: LevelRef,
    controller_pos: [i32; 3],
    controller_nbt: &mut Compound,
    runtime: &mut Runtime,
    reply: &mut bool,
) {
    if runtime.motions.motion_entities().is_empty() {
        return;
    }
    // No boot/reload inicial as definicoes ainda estao sendo resolvidas em
    // passos (task agendada): um controller formado que volta do save nao pode
    // rejeitar/devolver as entidades de motion so' porque o registro ainda
    // esta vazio. Espera o registro publicar e tenta de novo no proximo tick.
    if state::definition(controller_nbt).is_none()
        && (crate::definitions::registry::is_resolving()
            || crate::definitions::registry::all().is_empty())
    {
        return;
    }
    let tracked: Vec<(String, u128)> = runtime.motions.motion_entities().to_vec();
    for (_motion_id, uuid) in tracked {
        let Some(entity) = level.entity_by_uuid(&*host, mod_api::EntityUuid(uuid)) else {
            continue;
        };
        let Some(header) = with_host_tick_header(host, entity) else {
            continue;
        };
        // Garante o UUID registrado no anexo de runtime (para o hook de
        // remocao sem UUID); preserva o cooldown se o anexo existir.
        if read_runtime_state(host, entity).and_then(|state| state.uuid) != Some(uuid) {
            write_runtime_uuid_by_id(host, entity.id(), uuid, header.damage_cooldown);
        }
        if header.returning {
            continue;
        }
        let identity = header.identity();
        let mut animation = read_animation_state(host, entity).unwrap_or(MotionAnimationState {
            animation_ticks: header.animation_ticks,
            animation_speed: header.animation_speed,
            identity,
        });
        let previous_animation = animation;
        // O anexo leve carrega a identidade estrutural para o cliente saber
        // (sem reler o anexo completo) se precisa recarregar o snapshot; um
        // anexo antigo sem identidade e' regravado ja' neste tick.
        animation.identity = identity;
        animation.animation_ticks += f64::from(animation.animation_speed);
        let animation_changed = animation != previous_animation;
        let mut cooldown = read_runtime_state(host, entity)
            .map(|state| state.damage_cooldown)
            .unwrap_or(header.damage_cooldown);
        let previous_cooldown = cooldown;
        let action = {
            let mut world = HostMotionEntityWorld::new(
                host,
                level,
                controller_pos,
                controller_nbt,
                runtime,
                reply,
            );
            if !world.is_loaded(header.controller_pos) {
                log::debug!(
                    "motion tick '{}' controller unloaded at {:?}",
                    header.motion.id,
                    header.controller_pos
                );
                HostTickAction::Unloaded
            } else if !world.controller_exists(header.controller_pos) {
                log::debug!(
                    "motion tick '{}' controller missing at {:?}",
                    header.motion.id,
                    header.controller_pos
                );
                HostTickAction::Missing
            } else if !world.controller_accepts(
                header.controller_pos,
                uuid,
                header.definition_id.as_deref(),
                &header.motion.id,
            ) {
                log::debug!(
                    "motion tick '{}' rejected at {:?} (uuid {:?}, definition {:?}, origin {:?})",
                    header.motion.id,
                    header.controller_pos,
                    uuid,
                    header.definition_id,
                    header.origin_min
                );
                HostTickAction::Rejected
            } else {
                if header.motion.damage_entities {
                    cooldown -= 1;
                    if cooldown <= 0 {
                        cooldown = header.motion.damage_interval;
                        let boxed = damage_box_from_fields(
                            &header.motion,
                            header.origin_min,
                            header.dims,
                            header.has_parts,
                            animation.animation_ticks,
                        );
                        let _ = damage_nearby_in_box(
                            &mut world,
                            entity,
                            &header.motion,
                            boxed,
                            header.controller_pos,
                        );
                    }
                }
                HostTickAction::Ticked
            }
        };
        match action {
            HostTickAction::Unloaded => {
                if animation_changed {
                    write_animation_state(host, entity, animation);
                }
            }
            HostTickAction::Missing => {
                host_return_motion(
                    host,
                    level,
                    controller_pos,
                    controller_nbt,
                    runtime,
                    reply,
                    entity,
                    uuid,
                    animation,
                    cooldown,
                    RETURN_REASON_CONTROLLER_MISSING,
                );
            }
            HostTickAction::Rejected => {
                host_return_motion(
                    host,
                    level,
                    controller_pos,
                    controller_nbt,
                    runtime,
                    reply,
                    entity,
                    uuid,
                    animation,
                    cooldown,
                    RETURN_REASON_CONTROLLER_REJECTED,
                );
            }
            HostTickAction::Ticked => {
                if animation_changed {
                    write_animation_state(host, entity, animation);
                }
                if cooldown != previous_cooldown {
                    write_runtime_cooldown(host, entity, cooldown);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, OnceLock};

    use mod_api::prelude::EntitiesHost;
    use mod_api::testing::FakeHost;
    use mod_api::{BlockEntityRef, BlockMetadata, BlockStateError};

    use super::*;
    use crate::definitions::types::{MotionAnimation, MultiblockMotion};

    #[derive(Default)]
    struct FakeDeclarer {
        calls: Vec<String>,
        declare_error: Option<GeneralEntityRegistrationError>,
        pickable_error: Option<GeneralEntityRegistrationError>,
        collidable_error: Option<GeneralEntityRegistrationError>,
        last_declare: Option<MotionEntitySpec>,
        pickable: Option<bool>,
        collidable: Option<bool>,
    }

    impl MotionEntityRegistrar for FakeDeclarer {
        fn declare_entity(
            &mut self,
            path: &str,
            category: GeneralEntityCategory,
            width: f64,
            height: f64,
            save_policy: GeneralSavePolicy,
            summonable: bool,
            tracking_chunks: i32,
            update_interval: i32,
            payload_version: u16,
            required_features: &[&str],
        ) -> Result<(), GeneralEntityRegistrationError> {
            self.calls.push(format!("declare:{path}"));
            if let Some(error) = self.declare_error.clone() {
                return Err(error);
            }
            self.last_declare = Some(MotionEntitySpec {
                path: MOTION_ENTITY_PATH,
                id: MOTION_ENTITY_ID,
                category,
                width,
                height,
                save_policy,
                summonable,
                tracking_chunks,
                update_interval,
                payload_version,
                required_features: &[],
                pickable: false,
                collidable: false,
            });
            let _ = required_features;
            Ok(())
        }

        fn set_entity_pickable(
            &mut self,
            path: &str,
            pickable: bool,
        ) -> Result<(), GeneralEntityRegistrationError> {
            self.calls.push(format!("pickable:{path}:{pickable}"));
            if let Some(error) = self.pickable_error.clone() {
                return Err(error);
            }
            self.pickable = Some(pickable);
            Ok(())
        }

        fn set_entity_collidable(
            &mut self,
            path: &str,
            collidable: bool,
        ) -> Result<(), GeneralEntityRegistrationError> {
            self.calls.push(format!("collidable:{path}:{collidable}"));
            if let Some(error) = self.collidable_error.clone() {
                return Err(error);
            }
            self.collidable = Some(collidable);
            Ok(())
        }
    }

    struct TestBlocks {
        air: BlockState,
        stone: BlockState,
        glass: BlockState,
        controller: BlockState,
    }

    fn blocks() -> &'static TestBlocks {
        static TEST_LOCK: Mutex<()> = Mutex::new(());
        static BLOCKS: OnceLock<TestBlocks> = OnceLock::new();
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // `parts_installation` e' por thread nos testes; reinstala e resolve
        // sempre para este teste nao depender de outro teste na mesma thread.
        use horizon_mod_runtime::block_definitions::BlockDefinition;
        let names = [
            "minecraft:air",
            "minecraft:stone",
            "minecraft:glass",
            "infinity_nexus_multiblock:multiblock_controller",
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
        BLOCKS.get_or_init(|| {
            let state = |name: &str| -> BlockState {
                let block: mod_api::BlockKey =
                    mod_api::__private::block_key(name).unwrap_or_else(|| panic!("{name}"));
                mod_api::BlockStateRecord::new(block, 0).into()
            };
            TestBlocks {
                air: state("minecraft:air"),
                stone: state("minecraft:stone"),
                glass: state("minecraft:glass"),
                controller: state("infinity_nexus_multiblock:multiblock_controller"),
            }
        })
    }

    struct FakeStates(&'static TestBlocks);

    impl MotionBlockCodec for FakeStates {
        fn encode_state(&self, state: BlockState) -> Option<String> {
            if state == self.0.stone {
                Some("minecraft:stone".to_string())
            } else if state == self.0.glass {
                Some("minecraft:glass".to_string())
            } else if state == self.0.air {
                Some("minecraft:air".to_string())
            } else {
                None
            }
        }

        fn decode_state(&self, name: &str) -> Option<BlockState> {
            match name {
                "minecraft:stone" => Some(self.0.stone),
                "minecraft:glass" => Some(self.0.glass),
                "minecraft:air" => Some(self.0.air),
                _ => None,
            }
        }
    }

    fn sample_motion() -> MultiblockMotion {
        MultiblockMotion {
            id: "arm".to_string(),
            keys: vec!['A'],
            preserve_nbt: true,
            damage_entities: true,
            damage: 5.0,
            damage_interval: 15,
            damage_source: "minecraft:player_attack".to_string(),
            animation: MotionAnimation::none(),
        }
    }

    fn sample_snapshot(b: &TestBlocks) -> StructureSnapshot {
        let mut nbt = Compound::new();
        nbt.insert("Lock".into(), Tag::String("key".into()));
        StructureSnapshot {
            sx: 2,
            sy: 3,
            sz: 4,
            parts: vec![
                PartEntry::new(0, 0, 0, b.stone, None),
                PartEntry::new(1, 2, 3, b.glass, Some(nbt)),
            ],
        }
    }

    fn sample_data() -> MotionEntityData {
        MotionEntityData {
            structure: MotionSnapshot {
                sx: 2,
                sy: 3,
                sz: 4,
                parts: vec![
                    MotionPart::new(0, 0, 0, "minecraft:stone", None),
                    MotionPart::new(1, 2, 3, "minecraft:glass", {
                        let mut nbt = Compound::new();
                        nbt.insert("Lock".into(), Tag::String("key".into()));
                        Some(nbt)
                    }),
                ],
            },
            motion: sample_motion(),
            start_time: 1000,
            synced_animation_ticks: 5.5,
            animation_speed: 2.0,
            origin_min: [10, 64, -5],
            controller_pos: [12, 64, -3],
            definition_id: Some("infinity_nexus_multiblock:test".to_string()),
            returning: true,
            damage_cooldown: 7,
            animation_ticks: 5.75,
            client_animation_init: true,
        }
    }

    #[test]
    fn entity_spec_matches_java_and_registers_as_general_entity() {
        assert_eq!(
            format!("{}:{}", content::MOD_ID, MOTION_ENTITY_PATH),
            MOTION_ENTITY_ID
        );
        let spec = MotionEntitySpec::java_defaults();
        assert_eq!(spec.category, GeneralEntityCategory::Misc);
        assert_eq!((spec.width, spec.height), (1.0, 1.0));
        assert_eq!(spec.save_policy, GeneralSavePolicy::Save);
        assert!(!spec.summonable);
        assert_eq!(spec.tracking_chunks, 10);
        assert_eq!(spec.update_interval, 2);
        assert_eq!(spec.payload_version, 1);
        assert!(spec.required_features.is_empty());
        assert!(!spec.pickable);
        assert!(!spec.collidable);

        let mut declarer = FakeDeclarer::default();
        assert!(apply_motion_entity_declaration(&mut declarer));
        assert_eq!(
            declarer.calls,
            vec![
                "declare:multiblock_motion".to_string(),
                "pickable:multiblock_motion:false".to_string(),
                "collidable:multiblock_motion:false".to_string(),
            ]
        );
        let declared = declarer.last_declare.clone().expect("declaration recorded");
        assert_eq!(declared.category, spec.category);
        assert_eq!(declared.width, spec.width);
        assert_eq!(declared.height, spec.height);
        assert_eq!(declared.save_policy, spec.save_policy);
        assert_eq!(declared.summonable, spec.summonable);
        assert_eq!(declared.tracking_chunks, spec.tracking_chunks);
        assert_eq!(declared.update_interval, spec.update_interval);
        assert_eq!(declared.payload_version, spec.payload_version);
        assert_eq!(declarer.pickable, Some(false));
        assert_eq!(declarer.collidable, Some(false));
    }

    #[test]
    fn declaration_refusal_skips_configuration_and_config_errors_do_not_abort() {
        let mut refused = FakeDeclarer {
            declare_error: Some(GeneralEntityRegistrationError::Frozen),
            ..Default::default()
        };
        assert!(!apply_motion_entity_declaration(&mut refused));
        assert_eq!(refused.calls, vec!["declare:multiblock_motion".to_string()]);
        assert!(refused.pickable.is_none());

        let mut partial = FakeDeclarer {
            pickable_error: Some(GeneralEntityRegistrationError::Frozen),
            collidable_error: Some(GeneralEntityRegistrationError::Frozen),
            ..Default::default()
        };
        assert!(apply_motion_entity_declaration(&mut partial));
        assert_eq!(partial.calls.len(), 3);
        assert!(partial.pickable.is_none());
        assert!(partial.collidable.is_none());
    }

    #[test]
    fn configure_resets_state_and_computes_spawn_position() {
        let b = blocks();
        let snapshot = sample_snapshot(b);
        let fake = FakeStates(b);
        let motion = sample_motion();
        let mut data = MotionEntityData::default();
        data.configure(
            MotionSnapshot::from_snapshot(&fake, &snapshot).unwrap(),
            [10, 64, -5],
            [12, 64, -3],
            Some("infinity_nexus_multiblock:test"),
            &motion,
            1234,
        );
        assert_eq!(data.structure.sx, 2);
        assert_eq!(data.motion, motion);
        assert_eq!(data.start_time, 1234);
        assert_eq!(data.synced_animation_ticks, 0.0);
        assert_eq!(data.animation_speed, 1.0);
        assert_eq!(data.origin_min, [10, 64, -5]);
        assert_eq!(data.controller_pos, [12, 64, -3]);
        assert_eq!(data.definition_id(), Some("infinity_nexus_multiblock:test"));
        assert!(!data.is_returning());
        assert_eq!(data.damage_cooldown, 0);
        assert_eq!(data.animation_ticks, 0.0);
        assert!(!data.client_animation_init);
        assert_eq!(data.elapsed_ticks(), 0);
        assert_eq!(data.spawn_position(), [11.0, 64.0, -3.0]);
        assert_eq!(data.dimensions(), (4.0, 3.0));
    }

    #[test]
    fn animation_helpers_follow_java_semantics() {
        let mut data = MotionEntityData::default();
        data.animation_ticks = 7.25;
        assert_eq!(data.elapsed_ticks(), 7);
        data.set_animation_speed(2.0);
        assert_eq!(data.animation_speed(), 2.0);
        assert_eq!(data.render_ticks(0.5, false), 7.25);
        assert_eq!(data.render_ticks(0.5, true), 8.25);

        data.set_animation_speed(-1.0);
        assert_eq!(data.animation_speed(), 0.0);
        data.set_animation_speed(20.0);
        assert_eq!(data.animation_speed(), 8.0);
        data.set_animation_speed(f32::NAN);
        assert!(data.animation_speed().is_nan());

        // Cliente: primeira atualizacao sincronizada inicializa; as seguintes
        // so ressincronizam acima de 4.0.
        let mut client = MotionEntityData::default();
        client.synced_animation_ticks = 10.0;
        client.step_client_animation();
        assert!(client.client_animation_init);
        assert_eq!(client.animation_ticks, 10.0 + f64::from(client.animation_speed));
        client.step_client_animation();
        assert_eq!(client.animation_ticks, 12.0);

        assert!(!client.on_synced_animation_ticks(14.0, true));
        assert_eq!(client.animation_ticks, 12.0);
        assert!(client.on_synced_animation_ticks(16.5, true));
        assert_eq!(client.animation_ticks, 16.5);
        // Servidor nao mexe em animationTicks.
        let mut server = MotionEntityData::default();
        assert!(!server.on_synced_animation_ticks(20.0, false));
        assert_eq!(server.animation_ticks, 0.0);
        assert!(!server.client_animation_init);
        // Primeira atualizacao apos init=false inicializa mesmo em 0 -> 20.
        let mut fresh = MotionEntityData::default();
        assert!(fresh.on_synced_animation_ticks(20.0, true));
        assert_eq!(fresh.animation_ticks, 20.0);
        assert!(fresh.client_animation_init);
    }

    #[test]
    fn dimensions_fall_back_to_declared_size_when_snapshot_has_no_box() {
        let mut data = MotionEntityData::default();
        assert_eq!(data.dimensions(), (1.0, 1.0));
        data.structure = MotionSnapshot {
            sx: 0,
            sy: 5,
            sz: 3,
            parts: Vec::new(),
        };
        assert_eq!(data.dimensions(), (1.0, 1.0));
        data.structure = MotionSnapshot {
            sx: -2,
            sy: -1,
            sz: -3,
            parts: Vec::new(),
        };
        assert_eq!(data.dimensions(), (1.0, 1.0));
        data.structure = MotionSnapshot {
            sx: 3,
            sy: 2,
            sz: 7,
            parts: Vec::new(),
        };
        assert_eq!(data.dimensions(), (7.0, 2.0));
        assert!(data.structure.is_empty());
    }

    #[test]
    fn entity_nbt_roundtrip_preserves_all_fields() {
        let data = sample_data();
        let encoded = encode_entity_nbt(&data);
        assert!(matches!(compound_get(&encoded, "Parts"), Some(Tag::List(parts)) if parts.len() == 2));
        assert_eq!(compound_get(&encoded, KEY_SX), Some(&Tag::Int(2)));
        assert_eq!(compound_get(&encoded, KEY_SY), Some(&Tag::Int(3)));
        assert_eq!(compound_get(&encoded, KEY_SZ), Some(&Tag::Int(4)));
        assert!(matches!(
            compound_get(&encoded, KEY_MOTION),
            Some(Tag::Compound(_))
        ));
        assert_eq!(compound_get(&encoded, KEY_START_TIME), Some(&Tag::Long(1000)));
        assert!(matches!(
            compound_get(&encoded, KEY_ANIMATION_TICKS),
            Some(Tag::Double(_))
        ));
        assert!(matches!(
            compound_get(&encoded, KEY_ANIMATION_SPEED),
            Some(Tag::Float(_))
        ));
        assert_eq!(compound_get(&encoded, KEY_ORIGIN_X), Some(&Tag::Int(10)));
        assert_eq!(compound_get(&encoded, KEY_ORIGIN_Y), Some(&Tag::Int(64)));
        assert_eq!(compound_get(&encoded, KEY_ORIGIN_Z), Some(&Tag::Int(-5)));
        assert_eq!(compound_get(&encoded, KEY_CONTROLLER_X), Some(&Tag::Int(12)));
        assert_eq!(compound_get(&encoded, KEY_CONTROLLER_Y), Some(&Tag::Int(64)));
        assert_eq!(compound_get(&encoded, KEY_CONTROLLER_Z), Some(&Tag::Int(-3)));
        assert_eq!(
            compound_get(&encoded, KEY_DEFINITION),
            Some(&Tag::String("infinity_nexus_multiblock:test".into()))
        );
        assert_eq!(compound_get(&encoded, KEY_RETURNING), Some(&Tag::Byte(1)));
        assert!(compound_get(&encoded, KEY_LEGACY_MOTION).is_none());

        let decoded = decode_entity_nbt(&encoded, Some(2000));
        assert_eq!(decoded.structure, data.structure);
        assert_eq!(decoded.motion, data.motion);
        assert_eq!(decoded.start_time, data.start_time);
        assert_eq!(decoded.animation_ticks, data.animation_ticks);
        assert_eq!(decoded.synced_animation_ticks, data.animation_ticks as f32);
        assert_eq!(decoded.animation_speed, data.animation_speed);
        assert_eq!(decoded.origin_min, data.origin_min);
        assert_eq!(decoded.controller_pos, data.controller_pos);
        assert_eq!(decoded.definition_id(), data.definition_id());
        assert!(decoded.is_returning());
        assert_eq!(decoded.damage_cooldown, 0);
        assert!(!decoded.client_animation_init);
        let Some(Tag::List(entries)) = compound_get(&encoded, "Parts") else {
            panic!("Parts list");
        };
        let Some(Tag::Compound(first)) = entries.first() else {
            panic!("first part");
        };
        assert_eq!(compound_get(first, "x"), Some(&Tag::Int(0)));
        assert_eq!(
            compound_get(first, "state"),
            Some(&Tag::String("minecraft:stone".into()))
        );
        assert!(compound_get(first, "nbt").is_none());
    }

    #[test]
    fn entity_nbt_defaults_and_missing_animation_ticks_use_game_time() {
        let mut input = Compound::new();
        input.insert(KEY_START_TIME.into(), Tag::Long(40));
        let decoded = decode_entity_nbt(&input, Some(100));
        assert_eq!(decoded.structure, MotionSnapshot::EMPTY);
        assert_eq!(decoded.motion, none());
        assert_eq!(decoded.start_time, 40);
        assert_eq!(decoded.animation_ticks, 60.0);
        assert_eq!(decoded.synced_animation_ticks, 60.0);
        assert_eq!(decoded.animation_speed, 1.0);
        assert_eq!(decoded.origin_min, [0, 0, 0]);
        assert_eq!(decoded.controller_pos, [0, 0, 0]);
        assert!(decoded.definition_id().is_none());
        assert!(!decoded.is_returning());
        // Sem game time (level == null no Java): startTime - startTime = 0.
        let no_level = decode_entity_nbt(&input, None);
        assert_eq!(no_level.animation_ticks, 0.0);
        // Tempo de jogo anterior ao startTime fica em 0 (max(0, diff)).
        let earlier = decode_entity_nbt(&input, Some(10));
        assert_eq!(earlier.animation_ticks, 0.0);
        // AnimationTicks negativo tambem cai no calculo.
        let mut negative = Compound::new();
        negative.insert(KEY_START_TIME.into(), Tag::Long(40));
        negative.insert(
            KEY_ANIMATION_TICKS.into(),
            Tag::Double((-5.0_f64).to_bits()),
        );
        assert_eq!(decode_entity_nbt(&negative, Some(55)).animation_ticks, 15.0);
        // Parts nao-compound sao ignoradas e estado ausente vira ar.
        let mut parts = Compound::new();
        parts.insert(
            KEY_PARTS.into(),
            Tag::List(vec![
                Tag::Int(1),
                Tag::Compound(Compound::new()),
                Tag::Compound({
                    let mut part = Compound::new();
                    part.insert("x".into(), Tag::Int(3));
                    part
                }),
            ]),
        );
        let parsed = decode_entity_nbt(&parts, None);
        assert_eq!(parsed.structure.parts.len(), 2);
        assert_eq!(parsed.structure.parts[0].state, "minecraft:air");
        assert_eq!(parsed.structure.parts[1].dx, 3);
        assert_eq!(parsed.structure.parts[1].state, "minecraft:air");

        // Defaults explicitos do Java.
        assert_eq!(MotionEntityData::default().animation_speed, 1.0);
    }

    #[test]
    fn definition_tag_uses_identifier_codec_like_java() {
        let mut input = Compound::new();
        input.insert(KEY_DEFINITION.into(), Tag::String("test".into()));
        // Identifier.parse adiciona o namespace padrao `minecraft`.
        assert_eq!(
            decode_entity_nbt(&input, None).definition_id().map(str::to_string),
            Some("minecraft:test".to_string())
        );
        let mut uppercase = Compound::new();
        uppercase.insert(KEY_DEFINITION.into(), Tag::String("Bad:Id".into()));
        assert!(decode_entity_nbt(&uppercase, None).definition_id().is_none());
        let mut canonical = Compound::new();
        canonical.insert(
            KEY_DEFINITION.into(),
            Tag::String("infinity_nexus_multiblock:test".into()),
        );
        assert_eq!(
            decode_entity_nbt(&canonical, None).definition_id().map(str::to_string),
            Some("infinity_nexus_multiblock:test".to_string())
        );
        let mut non_string = Compound::new();
        non_string.insert(KEY_DEFINITION.into(), Tag::Int(3));
        assert!(decode_entity_nbt(&non_string, None).definition_id().is_none());
    }

    #[test]
    fn numeric_animation_tags_follow_compound_get_double_float_semantics() {
        // getDoubleOr/getFloatOr aceitam qualquer NumericTag (ex.: Int/Long).
        let mut input = Compound::new();
        input.insert(KEY_START_TIME.into(), Tag::Int(40));
        input.insert(KEY_ANIMATION_TICKS.into(), Tag::Long(7));
        input.insert(KEY_ANIMATION_SPEED.into(), Tag::Int(3));
        let decoded = decode_entity_nbt(&input, Some(100));
        assert_eq!(decoded.start_time, 40);
        assert_eq!(decoded.animation_ticks, 7.0);
        assert_eq!(decoded.animation_speed, 3.0);
        // getBooleanOr so le ByteTag (nao Int/Long).
        let mut returning = Compound::new();
        returning.insert(KEY_RETURNING.into(), Tag::Int(1));
        assert!(!decode_entity_nbt(&returning, None).is_returning());
        returning.insert(KEY_RETURNING.into(), Tag::Byte(1));
        assert!(decode_entity_nbt(&returning, None).is_returning());
    }

    #[test]
    fn legacy_motion_key_is_only_used_without_new_key() {
        let motion = |id: &str| MultiblockMotion {
            id: id.to_string(),
            ..sample_motion()
        };
        let mut legacy_only = Compound::new();
        legacy_only.insert(
            KEY_LEGACY_MOTION.into(),
            Tag::Compound(encode_motion_nbt(&motion("legacy"))),
        );
        assert_eq!(decode_entity_nbt(&legacy_only, None).motion.id, "legacy");

        // Quando MultiblockMotion existe, Motion (velocidade vanilla) e' ignorado.
        let mut both = Compound::new();
        both.insert(
            KEY_MOTION.into(),
            Tag::Compound(encode_motion_nbt(&motion("new"))),
        );
        both.insert(
            KEY_LEGACY_MOTION.into(),
            Tag::Compound(encode_motion_nbt(&motion("old"))),
        );
        assert_eq!(decode_entity_nbt(&both, None).motion.id, "new");

        // Motion como lista de doubles (velocidade vanilla) nao e' um motion.
        let mut velocity = Compound::new();
        velocity.insert(
            KEY_LEGACY_MOTION.into(),
            Tag::List(vec![
                Tag::Double(0.0_f64.to_bits()),
                Tag::Double(0.0_f64.to_bits()),
                Tag::Double(0.0_f64.to_bits()),
            ]),
        );
        assert_eq!(decode_entity_nbt(&velocity, None).motion, none());

        // MultiblockMotion invalido nao cai para a chave legada.
        let mut invalid_new = Compound::new();
        invalid_new.insert(KEY_MOTION.into(), Tag::String("broken".into()));
        invalid_new.insert(
            KEY_LEGACY_MOTION.into(),
            Tag::Compound(encode_motion_nbt(&motion("legacy"))),
        );
        assert_eq!(decode_entity_nbt(&invalid_new, None).motion, none());

        // Compound novo invalido (codec) tambem nao cai para a chave legada.
        let mut broken_new = Compound::new();
        broken_new.insert(KEY_MOTION.into(), Tag::Compound(Compound::new()));
        broken_new.insert(
            KEY_LEGACY_MOTION.into(),
            Tag::Compound(encode_motion_nbt(&motion("legacy"))),
        );
        assert_eq!(decode_entity_nbt(&broken_new, None).motion, none());
    }

    #[test]
    fn snapshot_conversion_roundtrips_and_falls_back_to_air() {
        let b = blocks();
        let fake = FakeStates(b);
        let snapshot = sample_snapshot(b);
        let wire = MotionSnapshot::from_snapshot(&fake, &snapshot).expect("snapshot converts");
        assert_eq!(wire.parts[0].state, "minecraft:stone");
        assert_eq!(wire.parts[1].state, "minecraft:glass");
        assert_eq!(wire.parts[1].nbt, snapshot.parts[1].nbt);
        let resolved = wire.resolve(&fake).expect("snapshot resolves");
        assert_eq!(resolved, snapshot);

        // Estado desconhecido cai para ar na resolucao.
        let mut unknown = wire.clone();
        unknown.parts[0].state = "minecraft:missing_block".to_string();
        let resolved = unknown.resolve(&fake).expect("fallback to air");
        assert_eq!(resolved.parts[0].state, b.air);
        assert_eq!(resolved.parts[1].state, b.glass);

        // Sem ar no host, resolve falha.
        struct NoAir;
        impl MotionBlockCodec for NoAir {
            fn encode_state(&self, _: BlockState) -> Option<String> {
                None
            }
            fn decode_state(&self, _: &str) -> Option<BlockState> {
                None
            }
        }
        assert!(unknown.resolve(&NoAir).is_none());

        // Estado sem string canonica impede a conversao (spawn falha e o
        // controller restaura as partes).
        struct OnlyStone(BlockState);
        impl MotionBlockCodec for OnlyStone {
            fn encode_state(&self, state: BlockState) -> Option<String> {
                (state == self.0).then(|| "minecraft:stone".to_string())
            }
            fn decode_state(&self, name: &str) -> Option<BlockState> {
                (name == "minecraft:stone").then_some(self.0)
            }
        }
        let stone = b.stone;
        let mut convertible = snapshot.clone();
        convertible.parts[1].state = stone;
        assert!(MotionSnapshot::from_snapshot(&OnlyStone(stone), &convertible).is_some());
        let unconvertible = snapshot.clone();
        assert!(MotionSnapshot::from_snapshot(&OnlyStone(stone), &unconvertible).is_none());
    }

    #[test]
    fn attachment_store_roundtrip_default_and_sync() {
        let mut host = FakeHost::new();
        let holder = Holder::Entity(7);
        assert!(!MOTION_ENTITY_DATA
            .has(host.attachments(), holder)
            .unwrap());
        assert!(MOTION_ENTITY_DATA
            .get_existing(host.attachments(), holder)
            .unwrap()
            .is_none());
        assert!(MOTION_ENTITY_DATA.sync);
        assert!(MOTION_ENTITY_DATA.codec.is_some());
        assert_eq!(MOTION_ENTITY_DATA.namespace, content::MOD_ID);
        assert_eq!(MOTION_ENTITY_DATA.name, ATTACHMENT_NAME);

        // `get` insere o default e enfileira sincronizacao (AttachmentWrite::Default).
        let default = MOTION_ENTITY_DATA.get(host.attachments(), holder).unwrap();
        assert_eq!(default, MotionEntityData::default());
        let _ = host.attachments.take_sync_changes();

        let data = sample_data();
        MOTION_ENTITY_DATA
            .set(host.attachments(), holder, data.clone())
            .unwrap();
        assert_eq!(
            MOTION_ENTITY_DATA
                .get_existing(host.attachments(), holder)
                .unwrap(),
            Some(data.clone())
        );
        MOTION_ENTITY_DATA
            .sync_data(host.attachments(), holder)
            .unwrap();
        let changes = host.attachments.take_sync_changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].namespace.to_string_lossy(), content::MOD_ID);
        assert_eq!(changes[0].name.to_string_lossy(), ATTACHMENT_NAME);
        assert_eq!(changes[0].value, Some(encode_entity_nbt(&data)));

        // Remover o anexo tambem enfileira sync (valor None).
        let removed = MOTION_ENTITY_DATA.remove(host.attachments(), holder);
        assert!(removed.is_ok());
        assert!(!MOTION_ENTITY_DATA
            .has(host.attachments(), holder)
            .unwrap());
        let removal = host.attachments.take_sync_changes();
        assert_eq!(removal.len(), 1);
        assert_eq!(removal[0].value, None);
    }

    #[test]
    fn light_animation_attachment_roundtrips_and_syncs_only_scalars() {
        let mut host = FakeHost::new();
        let entity = ref_of(7);
        assert!(MOTION_ANIMATION.sync);
        assert!(MOTION_ANIMATION.codec.is_some());
        assert_eq!(MOTION_ANIMATION.namespace, content::MOD_ID);
        assert_eq!(MOTION_ANIMATION.name, ANIMATION_ATTACHMENT_NAME);
        assert!(!MOTION_RUNTIME.sync);
        assert!(MOTION_RUNTIME.codec.is_none());
        assert_eq!(MOTION_RUNTIME.namespace, content::MOD_ID);
        assert_eq!(MOTION_RUNTIME.name, RUNTIME_ATTACHMENT_NAME);

        let state = MotionAnimationState {
            animation_ticks: 12.5,
            animation_speed: 0.5,
            identity: 0xABCD_1234_5678_9EF0,
        };
        assert_eq!(state.synced_ticks(), 12.5);
        let encoded = encode_animation_attachment(&state).expect("encode");
        assert_eq!(encoded.len(), 3);
        assert_eq!(
            decode_animation_attachment(&encoded).expect("decode"),
            state
        );

        assert!(write_animation_state(&mut host, entity, state));
        let changes = host.attachments.take_sync_changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].namespace.to_string_lossy(), content::MOD_ID);
        assert_eq!(changes[0].name.to_string_lossy(), ANIMATION_ATTACHMENT_NAME);
        assert_eq!(changes[0].value, Some(encoded));
        assert_eq!(read_animation_state(&mut host, entity), Some(state));

        // Runtime sem codec/sync: so grava quando o valor muda e nao enfileira
        // pacote de sincronizacao.
        assert!(write_runtime_cooldown(&mut host, entity, 7));
        assert!(!write_runtime_cooldown(&mut host, entity, 7));
        assert!(write_runtime_cooldown(&mut host, entity, 3));
        assert!(
            host.attachments.take_sync_changes().is_empty(),
            "runtime nao deve sincronizar"
        );
        assert_eq!(
            read_runtime_state(&mut host, entity).map(|state| state.damage_cooldown),
            Some(3)
        );
    }

    #[test]
    fn read_entity_data_overlays_light_animation_and_runtime_state() {
        let mut host = FakeHost::new();
        let entity = ref_of(9);
        let holder = Holder::Entity(entity.id());
        let mut data = sample_data();
        data.animation_ticks = 1.0;
        data.synced_animation_ticks = 1.0;
        data.animation_speed = 2.0;
        data.damage_cooldown = 5;
        MOTION_ENTITY_DATA
            .set(host.attachments(), holder, data.clone())
            .expect("set full");
        let _ = host.attachments.take_sync_changes();

        // Sem anexos leves: le o que esta no anexo principal.
        let read = read_entity_data(&mut host, entity).expect("data");
        assert_eq!(read.animation_ticks, 1.0);
        assert_eq!(read.synced_animation_ticks, 1.0);
        assert_eq!(read.damage_cooldown, 5);

        // Anexos leves sobrepoem animacao/cooldown sem tocar na estrutura.
        assert!(write_animation_state(
            &mut host,
            entity,
            MotionAnimationState {
                animation_ticks: 42.0,
                animation_speed: 0.25,
                identity: 7,
            }
        ));
        assert!(write_runtime_cooldown(&mut host, entity, 2));
        let read = read_entity_data(&mut host, entity).expect("data");
        assert_eq!(read.animation_ticks, 42.0);
        assert_eq!(read.synced_animation_ticks, 42.0);
        assert_eq!(read.animation_speed, 0.25);
        assert_eq!(read.damage_cooldown, 2);
        assert_eq!(read.structure, data.structure);
        assert_eq!(read.motion, data.motion);
        assert_eq!(read.start_time, data.start_time);
        assert_eq!(read.origin_min, data.origin_min);

        // Sem o anexo principal a entidade nao e' uma motion, mesmo com o
        // anexo leve de animacao ainda presente.
        MOTION_ENTITY_DATA
            .remove(host.attachments(), holder)
            .expect("remove full");
        let _ = host.attachments.take_sync_changes();
        assert!(read_entity_data(&mut host, entity).is_none());
        assert!(read_animation_state(&mut host, entity).is_some());
    }

    #[test]
    fn write_entity_data_keeps_light_attachments_in_sync() {
        let mut host = FakeHost::new();
        let entity = ref_of(12);
        let data = sample_data();
        assert!(write_entity_data(&mut host, entity, data.clone()));
        let changes = host.attachments.take_sync_changes();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].name.to_string_lossy(), ATTACHMENT_NAME);
        assert_eq!(changes[1].name.to_string_lossy(), ANIMATION_ATTACHMENT_NAME);
        let read = read_entity_data(&mut host, entity).expect("data");
        assert_eq!(read.animation_ticks, data.animation_ticks);
        assert_eq!(read.animation_speed, data.animation_speed);
        assert_eq!(read.damage_cooldown, data.damage_cooldown);
        assert_eq!(
            read_animation_state(&mut host, entity),
            Some(MotionAnimationState {
                animation_ticks: data.animation_ticks,
                animation_speed: data.animation_speed,
                identity: data_structural_identity(&data),
            })
        );

        // Reescrita completa com a mesma animacao/identidade nao reenvia o
        // anexo leve.
        let mut same = data.clone();
        same.returning = true;
        assert!(write_entity_data(&mut host, entity, same));
        let changes = host.attachments.take_sync_changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].name.to_string_lossy(), ATTACHMENT_NAME);

        // Mudar a identidade estrutural (`start_time`) tambem reenvia o leve,
        // para o cliente saber que precisa reler o anexo completo.
        let mut reconfigured = data.clone();
        reconfigured.start_time += 1;
        assert!(write_entity_data(&mut host, entity, reconfigured.clone()));
        let changes = host.attachments.take_sync_changes();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[1].name.to_string_lossy(), ANIMATION_ATTACHMENT_NAME);
        assert_eq!(
            read_animation_state(&mut host, entity).map(|state| state.identity),
            Some(data_structural_identity(&reconfigured))
        );

        // Reescrita completa com animacao diferente alinha o leve.
        let mut moved = data.clone();
        moved.animation_ticks = 42.0;
        moved.animation_speed = 0.5;
        moved.damage_cooldown = 3;
        assert!(write_entity_data(&mut host, entity, moved));
        let changes = host.attachments.take_sync_changes();
        assert_eq!(changes.len(), 2);
        let read = read_entity_data(&mut host, entity).expect("data");
        assert_eq!(read.animation_ticks, 42.0);
        assert_eq!(read.animation_speed, 0.5);
        assert_eq!(read.damage_cooldown, 3);
    }

    #[test]
    fn write_motion_if_changed_splits_light_animation_from_full_attachment() {
        let world = &mut TestMotionWorld::new();
        world.split_animation_writes = true;
        let entity = ref_of(1);
        let mut data = sample_data();
        data.returning = false;
        let before = data.clone();
        data.step_server_animation();
        write_motion_if_changed(world, entity, &before, &data);
        assert!(world.writes.is_empty(), "anexo completo nao deve ser reescrito");
        assert_eq!(world.animation_writes.len(), 1);
        assert_eq!(world.animation_writes[0].0, entity);
        assert_eq!(world.animation_writes[0].1.animation_ticks, data.animation_ticks);
        assert_eq!(
            world.animation_writes[0].1.synced_animation_ticks,
            data.synced_animation_ticks
        );

        // Mudanca estrutural (retorno) regrava o anexo completo.
        let before = data.clone();
        data.returning = true;
        write_motion_if_changed(world, entity, &before, &data);
        assert_eq!(world.writes.len(), 1);
        assert!(world.writes[0].1.returning);
        assert_eq!(world.animation_writes.len(), 1);

        // Sem mudanca: nao grava nada.
        let before = data.clone();
        write_motion_if_changed(world, entity, &before, &data);
        assert_eq!(world.writes.len(), 1);
        assert_eq!(world.animation_writes.len(), 1);
    }

    #[test]
    fn tick_writes_only_light_animation_while_structure_is_unchanged() {
        let world = &mut TestMotionWorld::new();
        world.split_animation_writes = true;
        let entity = ref_of(1);
        let uuid = 0x99_u128;
        let mut data = sample_data();
        data.returning = false;
        data.animation_ticks = 0.0;
        data.animation_speed = 1.0;
        data.structure = MotionSnapshot::EMPTY;
        data.motion.damage_entities = false;
        assert_eq!(
            tick_motion_entity(world, entity, uuid, &mut data),
            MotionTickOutcome::Ticked
        );
        assert_eq!(data.animation_ticks, 1.0);
        assert!(world.writes.is_empty());
        assert_eq!(world.animation_writes.len(), 1);
        assert_eq!(world.animation_writes[0].1.animation_ticks, 1.0);
        assert_eq!(world.animation_writes[0].1.synced_animation_ticks, 1.0);
        assert_eq!(world.animation_writes[0].1.damage_cooldown, data.damage_cooldown);
    }

    #[test]
    fn from_capture_builds_configured_data_and_preserves_nbt() {
        let b = blocks();
        let fake = FakeStates(b);
        let snapshot = sample_snapshot(b);
        let motion = sample_motion();
        let data = MotionEntityData::from_capture(
            &fake,
            &snapshot,
            [1, 2, 3],
            [4, 5, 6],
            None,
            &motion,
            99,
        )
        .expect("configured");
        assert_eq!(data.start_time, 99);
        assert_eq!(data.origin_min, [1, 2, 3]);
        assert_eq!(data.controller_pos, [4, 5, 6]);
        assert!(data.definition_id().is_none());
        assert_eq!(data.motion, motion);
        assert_eq!(data.structure.parts[1].nbt, snapshot.parts[1].nbt);
        assert_eq!(data.spawn_position(), [2.0, 2.0, 5.0]);

        // Snapshot com estado sem string nao cria estado parcial.
        let mut bad = snapshot.clone();
        bad.parts[0].state = b.stone;
        assert!(MotionEntityData::from_capture(
            &OnlyState(b.stone),
            &bad,
            [0, 0, 0],
            [0, 0, 0],
            None,
            &motion,
            0,
        )
        .is_none());

        struct OnlyState(BlockState);
        impl MotionBlockCodec for OnlyState {
            fn encode_state(&self, _: BlockState) -> Option<String> {
                None
            }
            fn decode_state(&self, _: &str) -> Option<BlockState> {
                None
            }
        }
    }

    #[test]
    fn entity_restrictions_match_java() {
        let data = sample_data();
        assert!(!data.is_pushable());
        assert!(!data.can_be_collided_with());
        assert!(!data.is_pickable());
        assert!(!data.is_attackable());
        assert!(!data.hurt());
        assert!(data.is_returning());
        assert_eq!(data.structure(), &data.structure);
        assert_eq!(data.motion(), &data.motion);
        assert_eq!(data.render_ticks(0.25, true), 5.75 + 0.25 * 2.0);
    }

    // -----------------------------------------------------------------------
    // 9.44: tick / dano / retorno / remocao
    // -----------------------------------------------------------------------

    use std::collections::HashMap;

    use mod_api::WorldEpoch;

    use crate::definitions::types::{Easing, Keyframe};

    const TEST_EPOCH: u64 = 1;

    fn ref_of(id: u32) -> EntityRef {
        EntityRef::new(WorldEpoch::new(TEST_EPOCH), id)
    }

    fn animated_motion() -> MultiblockMotion {
        MultiblockMotion {
            id: "arm".to_string(),
            keys: vec!['A'],
            preserve_nbt: true,
            damage_entities: true,
            damage: 5.0,
            damage_interval: 3,
            damage_source: DAMAGE_SOURCE_GENERIC.to_string(),
            animation: MotionAnimation {
                loop_: false,
                duration: 10,
                keyframes: vec![
                    Keyframe {
                        time: 0,
                        offset: [0.0, 0.0, 0.0],
                        rotation: [0.0, 0.0, 0.0],
                        easing: None,
                    },
                    Keyframe {
                        time: 10,
                        offset: [0.0, 4.0, 2.0],
                        rotation: [0.0, 0.0, 0.0],
                        easing: None,
                    },
                ],
                easing: Easing::Linear,
                pivot: None,
                fill_speed: false,
            },
        }
    }

    struct TestMotionWorld {
        loaded: bool,
        controller_present: bool,
        accepts: bool,
        damage_scale: f32,
        living: Vec<EntityRef>,
        positions: HashMap<EntityRef, [f64; 3]>,
        spectators: Vec<EntityRef>,
        dead: Vec<EntityRef>,
        nearest_player: Option<EntityRef>,
        player_queries: Vec<([f64; 3], f64)>,
        unknown_damage_types: Vec<String>,
        refused: Vec<EntityRef>,
        hurts: Vec<(EntityRef, String, f32, Option<EntityRef>, Option<EntityRef>)>,
        box_queries: Vec<([f64; 3], [f64; 3])>,
        discarded: Vec<EntityRef>,
        states: HashMap<String, BlockState>,
        set_blocks: Vec<([i32; 3], BlockState, i32)>,
        restored_bes: Vec<([i32; 3], Compound)>,
        data: HashMap<EntityRef, MotionEntityData>,
        writes: Vec<(EntityRef, MotionEntityData)>,
        /// 9.61: quando ligado, `write_animation` registra no canal leve em vez
        /// de cair no `write_data` (anexo completo), para testar a separacao.
        split_animation_writes: bool,
        animation_writes: Vec<(EntityRef, MotionEntityData)>,
        removed: Vec<([i32; 3], String, u128)>,
        accept_queries: Vec<([i32; 3], u128, String)>,
        damage_queries: Vec<([i32; 3], f32)>,
        client_side: bool,
    }

    impl TestMotionWorld {
        fn new() -> Self {
            let b = blocks();
            let mut states = HashMap::new();
            states.insert("minecraft:air".to_string(), b.air);
            states.insert("minecraft:stone".to_string(), b.stone);
            states.insert("minecraft:glass".to_string(), b.glass);
            Self {
                loaded: true,
                controller_present: true,
                accepts: true,
                damage_scale: 1.0,
                living: Vec::new(),
                positions: HashMap::new(),
                spectators: Vec::new(),
                dead: Vec::new(),
                nearest_player: None,
                player_queries: Vec::new(),
                unknown_damage_types: Vec::new(),
                refused: Vec::new(),
                hurts: Vec::new(),
                box_queries: Vec::new(),
                discarded: Vec::new(),
                states,
                set_blocks: Vec::new(),
                restored_bes: Vec::new(),
                data: HashMap::new(),
                writes: Vec::new(),
                split_animation_writes: false,
                animation_writes: Vec::new(),
                removed: Vec::new(),
                accept_queries: Vec::new(),
                damage_queries: Vec::new(),
                client_side: false,
            }
        }
    }

    impl MotionEntityWorld for TestMotionWorld {
        fn is_loaded(&self, _pos: [i32; 3]) -> bool {
            self.loaded
        }

        fn is_client_side(&self) -> bool {
            self.client_side
        }

        fn entity_by_uuid(&mut self, _uuid: u128) -> Option<EntityRef> {
            None
        }

        fn controller_exists(&mut self, _pos: [i32; 3]) -> bool {
            self.controller_present
        }

        fn controller_accepts(
            &mut self,
            pos: [i32; 3],
            entity_uuid: u128,
            _definition_id: Option<&str>,
            motion_id: &str,
        ) -> bool {
            self.accept_queries
                .push((pos, entity_uuid, motion_id.to_string()));
            self.accepts
        }

        fn controller_on_motion_removed(
            &mut self,
            pos: [i32; 3],
            motion_id: &str,
            entity_uuid: u128,
        ) {
            self.removed
                .push((pos, motion_id.to_string(), entity_uuid));
        }

        fn controller_motion_damage(&mut self, pos: [i32; 3], base: f32) -> f32 {
            self.damage_queries.push((pos, base));
            base * self.damage_scale
        }

        fn living_entities_in_box(&mut self, min: [f64; 3], max: [f64; 3]) -> Vec<EntityRef> {
            self.box_queries.push((min, max));
            self.living.clone()
        }

        fn nearest_player(&mut self, center: [f64; 3], radius: f64) -> Option<EntityRef> {
            self.player_queries.push((center, radius));
            self.nearest_player
        }

        fn entity_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
            self.positions.get(&entity).copied()
        }

        fn is_spectator(&self, entity: EntityRef) -> bool {
            self.spectators.contains(&entity)
        }

        fn is_alive(&self, entity: EntityRef) -> bool {
            !self.dead.contains(&entity)
        }

        fn hurt(
            &mut self,
            target: EntityRef,
            damage_type: &str,
            amount: f32,
            direct: Option<EntityRef>,
            causing: Option<EntityRef>,
        ) -> Option<bool> {
            self.hurts
                .push((target, damage_type.to_string(), amount, direct, causing));
            if self.unknown_damage_types.iter().any(|t| t == damage_type) {
                None
            } else if self.refused.contains(&target) {
                Some(false)
            } else {
                Some(true)
            }
        }

        fn discard(&mut self, entity: EntityRef) -> bool {
            self.discarded.push(entity);
            true
        }

        fn resolve_state(&mut self, canonical: &str) -> Option<BlockState> {
            self.states.get(canonical).copied()
        }

        fn set_block(
            &mut self,
            pos: [i32; 3],
            state: BlockState,
            flags: BlockUpdateFlags,
        ) -> bool {
            self.set_blocks.push((pos, state, flags.bits()));
            true
        }

        fn restore_block_entity(&mut self, pos: [i32; 3], data: Compound) {
            self.restored_bes.push((pos, data));
        }

        fn read_data(&mut self, entity: EntityRef) -> Option<MotionEntityData> {
            self.data.get(&entity).cloned()
        }

        fn write_data(&mut self, entity: EntityRef, data: MotionEntityData) -> bool {
            self.writes.push((entity, data));
            true
        }

        fn write_animation(&mut self, entity: EntityRef, data: &MotionEntityData) -> bool {
            if self.split_animation_writes {
                self.animation_writes.push((entity, data.clone()));
                true
            } else {
                self.write_data(entity, data.clone())
            }
        }
    }

    #[test]
    fn server_animation_and_damage_box_follow_java() {
        let mut data = sample_data();
        data.animation_ticks = 1.5;
        data.animation_speed = 2.0;
        data.step_server_animation();
        assert_eq!(data.animation_ticks, 3.5);
        assert_eq!(data.synced_animation_ticks, 3.5);
        assert_eq!(data.elapsed_ticks(), 3);
        data.animation_speed = 0.0;
        data.step_server_animation();
        assert_eq!(data.animation_ticks, 3.5);
        assert_eq!(data.synced_animation_ticks, 3.5);

        // Snapshot vazio: sem caixa.
        let mut empty = sample_data();
        empty.structure = MotionSnapshot::EMPTY;
        assert_eq!(empty.damage_box(), None);

        // Caixa amostrada em elapsedTicks: offset [0, 4, 2] no frame final.
        let mut data = sample_data();
        data.motion = animated_motion();
        data.origin_min = [10, 64, -5];
        data.animation_ticks = 10.0;
        let (min, max) = data.damage_box().expect("box");
        assert_eq!(min, [10.0, 68.0, -3.0]);
        assert_eq!(max, [12.0, 71.0, 1.0]);
        // Meio da animacao (5): offset [0, 2, 1].
        data.animation_ticks = 5.0;
        let (min, max) = data.damage_box().expect("box");
        assert_eq!(min, [10.0, 66.0, -4.0]);
        assert_eq!(max, [12.0, 69.0, 0.0]);
    }

    #[test]
    fn tick_handles_returning_unloaded_and_change_detection() {
        let world = &mut TestMotionWorld::new();
        let entity = ref_of(1);
        let uuid = 0xabcd_u128;

        // `returning`: retorna antes de animar ou consultar o mundo.
        let mut data = sample_data();
        data.returning = true;
        let before = data.clone();
        assert_eq!(
            tick_motion_entity(world, entity, uuid, &mut data),
            MotionTickOutcome::AlreadyReturning
        );
        assert_eq!(data, before);
        assert!(world.writes.is_empty());
        assert!(world.discarded.is_empty());

        // Controller em chunk nao carregado: anima, grava o anexo e para ali.
        let mut data = sample_data();
        data.returning = false;
        data.motion = animated_motion();
        data.animation_ticks = 0.0;
        data.animation_speed = 2.0;
        world.loaded = false;
        assert_eq!(
            tick_motion_entity(world, entity, uuid, &mut data),
            MotionTickOutcome::ControllerUnloaded
        );
        assert_eq!(data.animation_ticks, 2.0);
        assert_eq!(data.synced_animation_ticks, 2.0);
        assert_eq!(world.writes.len(), 1);
        assert_eq!(world.writes[0].0, entity);
        assert_eq!(world.writes[0].1.animation_ticks, 2.0);
        assert!(world.accept_queries.is_empty());
        assert!(world.damage_queries.is_empty());
        assert!(world.discarded.is_empty());

        // Carregado e aceito: anima, consulta `accepts`, grava de novo.
        world.loaded = true;
        assert_eq!(
            tick_motion_entity(world, entity, uuid, &mut data),
            MotionTickOutcome::Ticked
        );
        assert_eq!(data.animation_ticks, 4.0);
        assert_eq!(
            world.accept_queries,
            vec![(data.controller_pos, uuid, "arm".to_string())]
        );
        assert_eq!(world.writes.len(), 2);

        // Sem mudanca (velocidade 0, sem dano): nao regrava o anexo.
        data.animation_speed = 0.0;
        data.motion.damage_entities = false;
        let writes_before = world.writes.len();
        let data_before = data.clone();
        assert_eq!(
            tick_motion_entity(world, entity, uuid, &mut data),
            MotionTickOutcome::Ticked
        );
        assert_eq!(data, data_before);
        assert_eq!(world.writes.len(), writes_before);
        assert!(world.discarded.is_empty());
    }

    #[test]
    fn tick_restores_parts_when_controller_missing_or_rejecting() {
        let b = blocks();
        let entity = ref_of(1);
        let uuid = 0x1234_u128;
        let expected_flags =
            (BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS).bits();

        // Controller ausente.
        let world = &mut TestMotionWorld::new();
        world.controller_present = false;
        let mut data = sample_data();
        data.returning = false;
        data.animation_ticks = 0.0;
        data.animation_speed = 1.0;
        assert_eq!(
            tick_motion_entity(world, entity, uuid, &mut data),
            MotionTickOutcome::ControllerMissing
        );
        assert!(data.is_returning());
        assert_eq!(data.animation_ticks, 1.0);
        assert_eq!(world.discarded, vec![entity]);
        assert_eq!(
            world.set_blocks,
            vec![
                ([10, 64, -5], b.stone, expected_flags),
                ([11, 66, -2], b.glass, expected_flags),
            ]
        );
        let expected_nbt = data.structure.parts[1].nbt.clone().expect("glass nbt");
        assert_eq!(world.restored_bes, vec![([11, 66, -2], expected_nbt)]);
        assert!(world.accept_queries.is_empty());
        assert!(world.writes.is_empty());
        // Segunda chamada ja retornando: nao restaura/descarta de novo.
        assert_eq!(
            tick_motion_entity(world, entity, uuid, &mut data),
            MotionTickOutcome::AlreadyReturning
        );
        assert_eq!(world.discarded.len(), 1);
        assert_eq!(world.set_blocks.len(), 2);

        // Controller presente recusando (`acceptsMotion` falso).
        let world = &mut TestMotionWorld::new();
        world.accepts = false;
        let mut data = sample_data();
        data.returning = false;
        assert_eq!(
            tick_motion_entity(world, entity, uuid, &mut data),
            MotionTickOutcome::ControllerRejected
        );
        assert!(data.is_returning());
        assert_eq!(
            world.accept_queries,
            vec![(data.controller_pos, uuid, "arm".to_string())]
        );
        assert_eq!(world.discarded, vec![entity]);
        assert_eq!(world.set_blocks.len(), 2);

        // Estado que nao resolve mais e' pulado (e logado), sem BE orfao.
        let world = &mut TestMotionWorld::new();
        world.controller_present = false;
        world.states.remove("minecraft:glass");
        let mut data = sample_data();
        data.returning = false;
        assert_eq!(
            tick_motion_entity(world, entity, uuid, &mut data),
            MotionTickOutcome::ControllerMissing
        );
        assert_eq!(
            world.set_blocks,
            vec![([10, 64, -5], b.stone, expected_flags)]
        );
        assert!(world.restored_bes.is_empty());
        assert_eq!(world.discarded, vec![entity]);
    }

    #[test]
    fn damage_nearby_uses_scaled_damage_box_and_filters_living_targets() {
        let world = &mut TestMotionWorld::new();
        let entity = ref_of(1);
        let uuid = 0x55_u128;
        let alive = ref_of(2);
        let spectator = ref_of(3);
        let dead = ref_of(4);
        world.living = vec![alive, spectator, dead];
        world.spectators = vec![spectator];
        world.dead = vec![dead];
        world.damage_scale = 2.0;
        let mut data = sample_data();
        data.returning = false;
        data.motion = animated_motion();
        data.origin_min = [10, 64, -5];
        data.controller_pos = [12, 64, -3];
        data.animation_ticks = 10.0;
        data.animation_speed = 0.0;
        data.damage_cooldown = 0;

        assert_eq!(
            tick_motion_entity(world, entity, uuid, &mut data),
            MotionTickOutcome::Ticked
        );
        // `motionDamage` consultado com o dano base; cooldown reiniciado no
        // intervalo (3) apos disparar (0 -> -1 <= 0).
        assert_eq!(world.damage_queries, vec![([12, 64, -3], 5.0)]);
        assert_eq!(data.damage_cooldown, 3);
        assert_eq!(
            world.box_queries,
            vec![([10.0, 68.0, -3.0], [12.0, 71.0, 1.0])]
        );
        assert_eq!(
            world.hurts,
            vec![(
                alive,
                DAMAGE_SOURCE_GENERIC.to_string(),
                10.0,
                None,
                None
            )]
        );
        assert_eq!(world.writes.len(), 1);

        // `--damageCooldown <= 0`: com 3 no reinicio, os proximos ticks vao
        // para 2 e 1 sem ferir; o terceiro (1 -> 0) fere e reinicia em 3.
        for expected in [2, 1] {
            assert_eq!(
                tick_motion_entity(world, entity, uuid, &mut data),
                MotionTickOutcome::Ticked
            );
            assert_eq!(data.damage_cooldown, expected);
            assert_eq!(world.hurts.len(), 1);
        }
        assert_eq!(
            tick_motion_entity(world, entity, uuid, &mut data),
            MotionTickOutcome::Ticked
        );
        assert_eq!(data.damage_cooldown, 3);
        assert_eq!(world.hurts.len(), 2);

        // Dano <= 0: consulta o controller, mas nao amostra a caixa nem fere.
        let world = &mut TestMotionWorld::new();
        world.damage_scale = 0.0;
        let mut data = sample_data();
        data.returning = false;
        data.motion = animated_motion();
        data.damage_cooldown = 0;
        assert_eq!(
            tick_motion_entity(world, entity, uuid, &mut data),
            MotionTickOutcome::Ticked
        );
        assert_eq!(world.damage_queries.len(), 1);
        assert!(world.box_queries.is_empty());
        assert!(world.hurts.is_empty());
        assert_eq!(data.damage_cooldown, 3);

        // Snapshot vazio: tambem nao amostra nem fere.
        world.damage_scale = 1.0;
        data.damage_cooldown = 0;
        data.structure = MotionSnapshot::EMPTY;
        assert_eq!(
            tick_motion_entity(world, entity, uuid, &mut data),
            MotionTickOutcome::Ticked
        );
        assert_eq!(world.damage_queries.len(), 2);
        assert!(world.box_queries.is_empty());
        assert!(world.hurts.is_empty());
    }

    #[test]
    fn damage_source_resolution_matches_java_fallback() {
        let entity = ref_of(1);
        let player = ref_of(9);
        let center = [11.0, 64.0, -3.0];

        // `minecraft:player_attack` com jogador proximo: ataque do jogador.
        let world = &mut TestMotionWorld::new();
        world.nearest_player = Some(player);
        world.positions.insert(entity, center);
        let mut data = sample_data();
        data.motion.damage_source = DAMAGE_SOURCE_PLAYER_ATTACK.to_string();
        let source = resolve_damage_source(world, entity, &data);
        assert_eq!(
            source,
            DamageSourceSpec {
                damage_type: DAMAGE_SOURCE_PLAYER_ATTACK.to_string(),
                direct: Some(player),
                causing: Some(player),
            }
        );
        assert_eq!(world.player_queries, vec![(center, 16.0)]);

        // Sem jogador proximo: mesmo tipo, sem entidade causadora.
        world.nearest_player = None;
        let source = resolve_damage_source(world, entity, &data);
        assert_eq!(
            source,
            DamageSourceSpec {
                damage_type: DAMAGE_SOURCE_PLAYER_ATTACK.to_string(),
                direct: None,
                causing: None,
            }
        );

        // Outro identifier valido: usado como tipo de dano, sem consultar jogador.
        world.player_queries.clear();
        data.motion.damage_source = "minecraft:magic".to_string();
        let source = resolve_damage_source(world, entity, &data);
        assert_eq!(
            source,
            DamageSourceSpec {
                damage_type: "minecraft:magic".to_string(),
                direct: None,
                causing: None,
            }
        );
        assert!(world.player_queries.is_empty());

        // Identifier invalido: fallback jogador proximo / generico.
        data.motion.damage_source = "not a valid id".to_string();
        world.nearest_player = Some(player);
        assert_eq!(
            resolve_damage_source(world, entity, &data),
            DamageSourceSpec {
                damage_type: DAMAGE_SOURCE_PLAYER_ATTACK.to_string(),
                direct: Some(player),
                causing: Some(player),
            }
        );
        world.nearest_player = None;
        assert_eq!(
            resolve_damage_source(world, entity, &data),
            DamageSourceSpec {
                damage_type: DAMAGE_SOURCE_GENERIC.to_string(),
                direct: None,
                causing: None,
            }
        );

        // Sem posicao da entidade: sem jogador, cai para generico.
        let world = &mut TestMotionWorld::new();
        data.motion.damage_source = DAMAGE_SOURCE_PLAYER_ATTACK.to_string();
        assert_eq!(
            resolve_damage_source(world, entity, &data).damage_type,
            DAMAGE_SOURCE_PLAYER_ATTACK
        );
        data.motion.damage_source = "bad id".to_string();
        assert_eq!(
            resolve_damage_source(world, entity, &data).damage_type,
            DAMAGE_SOURCE_GENERIC
        );
    }

    #[test]
    fn damage_nearby_falls_back_when_damage_type_is_unregistered() {
        let entity = ref_of(1);
        let player = ref_of(9);
        let target = ref_of(2);
        let center = [11.0, 64.0, -3.0];

        // Tipo desconhecido: primeiro `hurt` devolve None (tipo nao registrado),
        // depois o fallback usa o jogador proximo (`player_attack`).
        let world = &mut TestMotionWorld::new();
        world.living = vec![target];
        world.positions.insert(entity, center);
        world.nearest_player = Some(player);
        world.unknown_damage_types = vec!["infinity_nexus_multiblock:unknown".to_string()];
        let mut data = sample_data();
        data.motion = animated_motion();
        data.motion.damage_source = "infinity_nexus_multiblock:unknown".to_string();
        data.animation_ticks = 0.0;
        data.animation_speed = 0.0;
        let hurt = damage_nearby_entities(world, entity, &data, [12, 64, -3]);
        assert_eq!(hurt, 1);
        assert_eq!(
            world.hurts,
            vec![
                (
                    target,
                    "infinity_nexus_multiblock:unknown".to_string(),
                    5.0,
                    None,
                    None
                ),
                (
                    target,
                    DAMAGE_SOURCE_PLAYER_ATTACK.to_string(),
                    5.0,
                    Some(player),
                    Some(player)
                ),
            ]
        );

        // Sem jogador: fallback `minecraft:generic`.
        let world = &mut TestMotionWorld::new();
        world.living = vec![target];
        world.positions.insert(entity, center);
        world.unknown_damage_types = vec!["infinity_nexus_multiblock:unknown".to_string()];
        let hurt = damage_nearby_entities(world, entity, &data, [12, 64, -3]);
        assert_eq!(hurt, 1);
        assert_eq!(world.hurts.len(), 2);
        assert_eq!(world.hurts[1].1, DAMAGE_SOURCE_GENERIC);
        assert_eq!(world.hurts[1].3, None);
        assert_eq!(world.hurts[1].4, None);

        // Se a propria fonte resolvida ja e' o fallback, nao repete o `hurt`.
        let world = &mut TestMotionWorld::new();
        world.living = vec![target];
        world.positions.insert(entity, center);
        world.unknown_damage_types = vec![DAMAGE_SOURCE_GENERIC.to_string()];
        data.motion.damage_source = DAMAGE_SOURCE_GENERIC.to_string();
        let hurt = damage_nearby_entities(world, entity, &data, [12, 64, -3]);
        assert_eq!(hurt, 1);
        assert_eq!(world.hurts.len(), 1);

        // `hurtServer` devolvendo `false` e' definitivo (alvo imune/recusou):
        // nao tenta o fallback como no caso de tipo de dano desconhecido.
        let world = &mut TestMotionWorld::new();
        world.living = vec![target];
        world.positions.insert(entity, center);
        world.nearest_player = Some(player);
        world.refused = vec![target];
        let hurt = damage_nearby_entities(world, entity, &data, [12, 64, -3]);
        assert_eq!(hurt, 1);
        assert_eq!(world.hurts.len(), 1);
        assert_eq!(world.hurts[0].1, DAMAGE_SOURCE_GENERIC);
    }

    #[test]
    fn request_return_and_return_to_origin_are_idempotent() {
        let b = blocks();
        let entity = ref_of(1);
        let uuid = 0x99_u128;
        let expected_flags =
            (BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS).bits();

        // requestReturn age uma vez: returning, partes restauradas, discard.
        let world = &mut TestMotionWorld::new();
        let mut data = sample_data();
        data.returning = false;
        data.animation_ticks = 0.0;
        assert!(request_return(world, entity, &mut data));
        assert!(data.is_returning());
        // requestReturn nao anima.
        assert_eq!(data.animation_ticks, 0.0);
        assert_eq!(world.discarded, vec![entity]);
        assert_eq!(
            world.set_blocks,
            vec![
                ([10, 64, -5], b.stone, expected_flags),
                ([11, 66, -2], b.glass, expected_flags),
            ]
        );
        assert_eq!(world.restored_bes.len(), 1);
        assert_eq!(world.restored_bes[0].0, [11, 66, -2]);
        assert!(!request_return(world, entity, &mut data));
        assert_eq!(world.discarded.len(), 1);
        assert_eq!(world.set_blocks.len(), 2);

        // returnToOrigin tambem e' no-op quando ja retornando.
        assert!(!return_to_origin(
            world,
            entity,
            uuid,
            &mut data,
            "anything"
        ));
        assert_eq!(world.discarded.len(), 1);

        // returnToOrigin age em estado normal.
        let world = &mut TestMotionWorld::new();
        let mut data = sample_data();
        data.returning = false;
        assert!(return_to_origin(
            world,
            entity,
            uuid,
            &mut data,
            RETURN_REASON_CONTROLLER_MISSING
        ));
        assert!(data.is_returning());
        assert_eq!(world.discarded, vec![entity]);
        assert_eq!(world.set_blocks.len(), 2);

        // Lado cliente (`level.isClientSide()`): requestReturn, remove e
        // restoreParts sao no-op (o Java so restaura em ServerLevel).
        let world = &mut TestMotionWorld::new();
        world.client_side = true;
        let mut data = sample_data();
        data.returning = false;
        assert!(!request_return(world, entity, &mut data));
        assert!(!data.is_returning());
        assert!(world.discarded.is_empty());
        assert!(world.set_blocks.is_empty());
        assert_eq!(restore_parts(world, &data), 0);
        assert!(world.set_blocks.is_empty());
        assert_eq!(
            remove_motion_entity(world, uuid, &mut data, LeaveReason::Killed),
            MotionRemoveOutcome::Ignored
        );
        assert!(!data.is_returning());
        assert!(world.removed.is_empty());
        assert!(world.set_blocks.is_empty());
    }

    #[test]
    fn remove_motion_entity_matches_java_guards_and_outcomes() {
        let entity_uuid = 0xbeef_u128;

        // `shouldDestroy` falso (`UnloadedToChunk`): nao marca returning,
        // nao restaura nem chama o controller.
        let world = &mut TestMotionWorld::new();
        let mut data = sample_data();
        data.returning = false;
        assert_eq!(
            remove_motion_entity(world, entity_uuid, &mut data, LeaveReason::UnloadedToChunk),
            MotionRemoveOutcome::Ignored
        );
        assert!(!data.is_returning());
        assert!(world.set_blocks.is_empty());
        assert!(world.removed.is_empty());
        assert!(world.discarded.is_empty());

        // Ja retornando: `remove(Discarded)` ignora.
        data.returning = true;
        assert_eq!(
            remove_motion_entity(world, entity_uuid, &mut data, LeaveReason::Discarded),
            MotionRemoveOutcome::Ignored
        );
        assert!(world.set_blocks.is_empty());

        // Controller carregado aceitando: `onRemoved` remove o registro, mas
        // as partes ainda sao restauradas. `remove` nao chama `discard`.
        let world = &mut TestMotionWorld::new();
        let mut data = sample_data();
        data.returning = false;
        assert_eq!(
            remove_motion_entity(world, entity_uuid, &mut data, LeaveReason::Killed),
            MotionRemoveOutcome::UntrackedFromController
        );
        assert!(data.is_returning());
        assert_eq!(
            world.removed,
            vec![(data.controller_pos, "arm".to_string(), entity_uuid)]
        );
        assert_eq!(world.set_blocks.len(), 2);
        assert_eq!(world.restored_bes.len(), 1);
        assert!(world.discarded.is_empty());

        // Controller ausente: ControllerLost (aviso) e partes restauradas.
        let world = &mut TestMotionWorld::new();
        world.controller_present = false;
        let mut data = sample_data();
        data.returning = false;
        assert_eq!(
            remove_motion_entity(world, entity_uuid, &mut data, LeaveReason::Discarded),
            MotionRemoveOutcome::ControllerLost
        );
        assert!(world.removed.is_empty());
        assert_eq!(world.set_blocks.len(), 2);

        // Controller em chunk nao carregado: `findController` devolve null.
        let world = &mut TestMotionWorld::new();
        world.loaded = false;
        let mut data = sample_data();
        data.returning = false;
        assert_eq!(
            remove_motion_entity(world, entity_uuid, &mut data, LeaveReason::Discarded),
            MotionRemoveOutcome::ControllerLost
        );
        assert!(world.accept_queries.is_empty());
        assert!(world.removed.is_empty());
        assert_eq!(world.set_blocks.len(), 2);

        // Controller existe mas recusa: ControllerLost.
        let world = &mut TestMotionWorld::new();
        world.accepts = false;
        let mut data = sample_data();
        data.returning = false;
        assert_eq!(
            remove_motion_entity(world, entity_uuid, &mut data, LeaveReason::Discarded),
            MotionRemoveOutcome::ControllerLost
        );
        assert_eq!(world.accept_queries.len(), 1);
        assert!(world.removed.is_empty());
        assert_eq!(world.set_blocks.len(), 2);
    }

    #[test]
    fn stashed_motion_returns_keep_insertion_order_and_clear() {
        let _guard = state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        clear_stashed_motion_returns();
        stash_motion_returns("minecraft:overworld", [1, 2]);
        stash_motion_returns("minecraft:the_nether", [3]);
        assert_eq!(
            take_all_stashed_motion_returns(),
            vec![
                ("minecraft:overworld".to_string(), 1),
                ("minecraft:overworld".to_string(), 2),
                ("minecraft:the_nether".to_string(), 3),
            ]
        );
        assert!(take_all_stashed_motion_returns().is_empty());

        stash_motion_returns("minecraft:overworld", [4]);
        clear_stashed_motion_returns();
        assert!(take_all_stashed_motion_returns().is_empty());
    }

    /// `FakeHost` com `dimension` explicito e `level.set_block` registrado (o
    /// `FakeHost` nao implementa `Dimension`/escrita de bloco); delega o resto
    /// ao estado em memoria do fake como o `HookHost` dos testes de hook.
    struct LeaveTestHost {
        inner: FakeHost,
        dimension: &'static str,
        set_blocks: Vec<([i32; 3], BlockState, i32)>,
        next_entity_id: u32,
        spawned: Vec<(u32, String, [f64; 3])>,
        no_gravity: Vec<(u32, bool)>,
        no_physics: Vec<(u32, bool)>,
        invulnerable: Vec<(u32, bool)>,
        invulnerable_supported: bool,
        pickable: Vec<(u32, bool)>,
        dimensions: Vec<(u32, f64, f64)>,
    }

    impl LeaveTestHost {
        fn new(inner: FakeHost, dimension: &'static str) -> Self {
            Self {
                inner,
                dimension,
                set_blocks: Vec::new(),
                next_entity_id: 1000,
                spawned: Vec::new(),
                no_gravity: Vec::new(),
                no_physics: Vec::new(),
                invulnerable: Vec::new(),
                invulnerable_supported: true,
                pickable: Vec::new(),
                dimensions: Vec::new(),
            }
        }
    }

    impl std::ops::Deref for LeaveTestHost {
        type Target = FakeHost;
        fn deref(&self) -> &FakeHost {
            &self.inner
        }
    }

    impl std::ops::DerefMut for LeaveTestHost {
        fn deref_mut(&mut self) -> &mut FakeHost {
            &mut self.inner
        }
    }

    impl mod_api::Host for LeaveTestHost {
        fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
            use mod_api::__private::game::BackendRefOf;
            Some(mod_api::BackendRef::of(self))
        }
    }

    mod_api::impl_host_areas!(
        LeaveTestHost,
        except(block_entities, block_states, config, entities, mod_state)
    );

    impl mod_api::prelude::BlockEntitiesHost for LeaveTestHost {
        fn block_entity(
            &self,
            level: LevelRef,
            pos: [i32; 3],
        ) -> Option<BlockEntityRef> {
            mod_api::prelude::BlockEntitiesHost::block_entity(&self.inner, level, pos)
        }
    }

    impl mod_api::prelude::BlockStatesHost for LeaveTestHost {
        fn fluid_key(&self, id: &str) -> Option<mod_api::FluidKey> {
            mod_api::prelude::BlockStatesHost::fluid_key(&self.inner, id)
        }

        fn block_state_id(&self, name: &str) -> Option<BlockState> {
            let blocks = crate::test_support::installed_blocks()?;
            let (block_name, properties) = match name.split_once('[') {
                Some((block, rest)) => (block, Some(rest.strip_suffix(']')?)),
                None => (name, None),
            };
            let block = mod_api::__private::block_key(block_name)?;
            let mut constraints = Vec::new();
            if let Some(properties) = properties {
                for pair in properties.split(',') {
                    if pair.is_empty() {
                        continue;
                    }
                    let (key, value) = pair.split_once('=')?;
                    constraints.push(mod_api::StateConstraint::new(key, value));
                }
            }
            BlockState::of(blocks, block, &constraints).ok()
        }

        fn block_state_string(&self, state: BlockState) -> Option<String> {
            let blocks = crate::test_support::installed_blocks()?;
            let name = blocks.name(state.block()).ok()?;
            let mut out = name.to_string();
            let mut properties = Vec::new();
            blocks
                .visit_properties((&state).into(), &mut |key, value| {
                    properties.push((key.to_string(), value.to_string()));
                })
                .ok()?;
            if !properties.is_empty() {
                out.push('[');
                for (index, (key, value)) in properties.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(key);
                    out.push('=');
                    out.push_str(value);
                }
                out.push(']');
            }
            Some(out)
        }

        fn block_state_default(&self, block: mod_api::BlockKey) -> Option<BlockState> {
            let blocks = crate::test_support::installed_blocks()?;
            blocks.of(block, &[]).ok().map(Into::into)
        }
    }

    impl mod_api::prelude::ConfigHost for LeaveTestHost {
        fn dimension(&self) -> &'static str {
            self.dimension
        }
    }

    impl mod_api::prelude::EntitiesHost for LeaveTestHost {
        fn level(&self, dimension: &str) -> Option<LevelRef> {
            mod_api::prelude::EntitiesHost::level(&self.inner, dimension)
        }
        fn entity(&self, id: u32) -> Option<EntityRef> {
            mod_api::prelude::EntitiesHost::entity(&self.inner, id)
        }
    }

    impl mod_api::prelude::ModStateHost for LeaveTestHost {
        fn attachments(&mut self) -> &mut dyn mod_api::AttachmentStore {
            &mut self.inner.attachments
        }
    }

    impl mod_api::ServerHost for LeaveTestHost {
        fn backend_mut(&mut self) -> Option<mod_api::BackendMutRef<'_>> {
            use mod_api::__private::game::BackendMutRefOf;
            Some(mod_api::BackendMutRef::of(self))
        }
    }

    mod_api::impl_server_host_areas!(LeaveTestHost, except(mod_state));
    impl mod_api::prelude::ModStateServerHost for LeaveTestHost {}

    impl mod_api::Backend for LeaveTestHost {}
    mod_api::impl_backend_areas!(
        LeaveTestHost,
        except(block_entities, block_states, levels)
    );

    impl mod_api::prelude::BlockStatesBackend for LeaveTestHost {
        fn block_metadata_name(
            &self,
            block: mod_api::BlockKey,
        ) -> Result<&str, BlockStateError> {
            let blocks =
                crate::test_support::installed_blocks().ok_or(BlockStateError::Unavailable)?;
            blocks.name(block)
        }

        fn block_metadata_property(
            &self,
            state: mod_api::BlockStateRecord,
            name: &str,
        ) -> Result<Option<&str>, BlockStateError> {
            let blocks =
                crate::test_support::installed_blocks().ok_or(BlockStateError::Unavailable)?;
            blocks.property(state, name)
        }

        fn block_metadata_visit_properties(
            &self,
            state: mod_api::BlockStateRecord,
            visit: &mut dyn FnMut(&str, &str),
        ) -> Result<(), BlockStateError> {
            let blocks =
                crate::test_support::installed_blocks().ok_or(BlockStateError::Unavailable)?;
            blocks.visit_properties(state, visit)
        }

        fn block_metadata_with(
            &self,
            state: mod_api::BlockStateRecord,
            name: &str,
            value: &str,
        ) -> Result<mod_api::BlockStateRecord, BlockStateError> {
            let blocks =
                crate::test_support::installed_blocks().ok_or(BlockStateError::Unavailable)?;
            blocks.with(state, name, value)
        }

        fn block_metadata_of(
            &self,
            block: mod_api::BlockKey,
            properties: &[mod_api::StateConstraint],
        ) -> Result<mod_api::BlockStateRecord, BlockStateError> {
            let blocks =
                crate::test_support::installed_blocks().ok_or(BlockStateError::Unavailable)?;
            blocks.of(block, properties)
        }

        fn block_state_is_air(&self, state: BlockState) -> Option<bool> {
            let blocks = crate::test_support::installed_blocks()?;
            Some(blocks.name(state.block()).ok()? == "minecraft:air")
        }

        fn block_state_rotated(
            &self,
            state: BlockState,
            _pos: [i32; 3],
            _rotation: mod_api::StructureRotation,
        ) -> Option<BlockState> {
            Some(state)
        }
    }

    impl mod_api::prelude::BlockEntitiesBackend for LeaveTestHost {
        fn block_entity_kind(
            &self,
            entity: BlockEntityRef,
        ) -> Option<mod_api::BlockEntityTypeKey> {
            mod_api::prelude::BlockEntitiesBackend::block_entity_kind(&self.inner, entity)
        }
        fn block_entity_data(&self, entity: BlockEntityRef) -> Option<Compound> {
            mod_api::prelude::BlockEntitiesBackend::block_entity_data(&self.inner, entity)
        }
    }

    impl mod_api::prelude::LevelsBackend for LeaveTestHost {
        fn level_in_place(&self, level: LevelRef) -> bool {
            mod_api::prelude::LevelsBackend::level_in_place(&self.inner, level)
        }
        fn level_block(&self, level: LevelRef, pos: [i32; 3]) -> Option<mod_api::BlockKey> {
            mod_api::prelude::LevelsBackend::level_block(&self.inner, level, pos)
        }
        fn level_block_state(
            &self,
            level: LevelRef,
            pos: [i32; 3],
        ) -> Option<BlockState> {
            mod_api::prelude::LevelsBackend::level_block_state(&self.inner, level, pos)
        }
        fn level_is_loaded(&self, level: LevelRef, _pos: [i32; 3]) -> bool {
            level == self.inner.level.level()
        }
        fn level_entity_by_uuid(
            &self,
            _level: LevelRef,
            uuid: mod_api::EntityUuid,
        ) -> Option<EntityRef> {
            let id = uuid.0.checked_sub(0x1000)? as u32;
            self.spawned
                .iter()
                .any(|(spawned_id, _, _)| *spawned_id == id)
                .then(|| EntityRef::new(WorldEpoch::new(TEST_EPOCH), id))
        }
        fn level_game_time(&self, _level: LevelRef) -> Option<i64> {
            Some(0)
        }
    }

    impl mod_api::BackendMut for LeaveTestHost {}
    mod_api::impl_backend_mut_areas!(
        LeaveTestHost,
        except(block_entities, entities, levels)
    );

    impl mod_api::prelude::EntitiesBackendMut for LeaveTestHost {
        fn entity_uuid(&mut self, entity: EntityRef) -> Option<u128> {
            mod_api::prelude::EntitiesBackendMut::entity_uuid(&mut self.inner, entity)
        }
        fn entity_set_damage_cooldown_time(
            &mut self,
            entity: EntityRef,
            ticks: i32,
        ) -> bool {
            mod_api::prelude::EntitiesBackendMut::entity_set_damage_cooldown_time(
                &mut self.inner,
                entity,
                ticks,
            )
        }
        fn entity_set_invulnerable_time(
            &mut self,
            entity: EntityRef,
            ticks: i32,
        ) -> bool {
            mod_api::prelude::EntitiesBackendMut::entity_set_invulnerable_time(
                &mut self.inner,
                entity,
                ticks,
            )
        }
        fn entity_discard(&mut self, entity: EntityRef) -> bool {
            self.spawned.iter().any(|(id, _, _)| *id == entity.id())
        }
        fn entity_set_no_gravity(&mut self, entity: EntityRef, no_gravity: bool) -> bool {
            self.no_gravity.push((entity.id(), no_gravity));
            true
        }
        fn entity_set_no_physics(&mut self, entity: EntityRef, no_physics: bool) -> bool {
            // General entities nao tem a flag gravavel; o host real devolve false.
            self.no_physics.push((entity.id(), no_physics));
            false
        }
        fn entity_set_invulnerable(&mut self, entity: EntityRef, invulnerable: bool) -> bool {
            self.invulnerable.push((entity.id(), invulnerable));
            self.invulnerable_supported
        }
        fn entity_set_pickable(&mut self, entity: EntityRef, pickable: bool) -> bool {
            self.pickable.push((entity.id(), pickable));
            true
        }
        fn entity_set_dimensions(
            &mut self,
            entity: EntityRef,
            width: f64,
            height: f64,
        ) -> bool {
            self.dimensions.push((entity.id(), width, height));
            true
        }
    }

    impl mod_api::prelude::BlockEntitiesBackendMut for LeaveTestHost {
        fn block_entity_merge_data(
            &mut self,
            entity: BlockEntityRef,
            data: Compound,
        ) -> Result<bool, mod_api::BlockEntityError> {
            mod_api::prelude::BlockEntitiesBackendMut::block_entity_merge_data(
                &mut self.inner,
                entity,
                data,
            )
        }
        fn block_entity_replace_data(
            &mut self,
            entity: BlockEntityRef,
            data: Compound,
        ) -> Result<bool, mod_api::BlockEntityError> {
            mod_api::prelude::BlockEntitiesBackendMut::block_entity_replace_data(
                &mut self.inner,
                entity,
                data,
            )
        }
        fn block_entity_merge_data_quiet(
            &mut self,
            entity: BlockEntityRef,
            data: Compound,
        ) -> Result<bool, mod_api::BlockEntityError> {
            mod_api::prelude::BlockEntitiesBackendMut::block_entity_merge_data_quiet(
                &mut self.inner,
                entity,
                data,
            )
        }
        fn block_entity_replace_data_quiet(
            &mut self,
            entity: BlockEntityRef,
            data: Compound,
        ) -> Result<bool, mod_api::BlockEntityError> {
            mod_api::prelude::BlockEntitiesBackendMut::block_entity_replace_data_quiet(
                &mut self.inner,
                entity,
                data,
            )
        }
    }

    impl mod_api::prelude::LevelsBackendMut for LeaveTestHost {
        fn level_set_block(
            &mut self,
            _level: LevelRef,
            pos: [i32; 3],
            state: BlockState,
            flags: BlockUpdateFlags,
        ) -> Result<bool, mod_api::LevelWriteError> {
            self.set_blocks.push((pos, state, flags.bits()));
            let Some(blocks) = crate::test_support::installed_blocks() else {
                return Ok(false);
            };
            let Ok(name) = blocks.name(state.block()) else {
                return Ok(false);
            };
            self.inner.level.set_block(pos, name);
            if name == "minecraft:air" {
                self.inner.level.remove_block_entity(pos);
            } else {
                // O fake nao cria BE ao colocar bloco; o jogo real cria nos
                // blocos com BE. Cria um BE generico para `restore_block_entity`.
                let _ = self.inner.level.block_entity(pos);
            }
            Ok(true)
        }
        fn level_spawn_entity(
            &mut self,
            level: LevelRef,
            kind: &str,
            pos: [f64; 3],
            _spawn: &mod_api::EntitySpawn,
        ) -> Option<EntityRef> {
            if level != self.inner.level.level() {
                return None;
            }
            let id = self.next_entity_id;
            self.next_entity_id += 1;
            let entity = self.inner.level.entity(id, kind);
            entity.uuid = 0x1000_u128 + u128::from(id);
            self.spawned.push((id, kind.to_string(), pos));
            Some(EntityRef::new(WorldEpoch::new(TEST_EPOCH), id))
        }
    }

    impl mod_api::prelude::LevelsClientBackend for LeaveTestHost {}

    fn leave_test_definition() -> crate::definitions::types::MultiblockDefinition {
        use crate::definitions::types::{
            CapabilityPorts, MultiblockDefinition, MultiblockModel, MultiblockPattern,
            MultiblockShape, MultiblockSounds, MultiblockTextures, MultiblockType,
        };
        MultiblockDefinition {
            id: "infinity_nexus_multiblock:test".to_string(),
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
                size_x: 1,
                size_y: 1,
                size_z: 1,
            },
            upgrades: Vec::new(),
            motions: vec![sample_motion()],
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

    fn with_leave_test_definition<R>(f: impl FnOnce() -> R) -> R {
        let _guard = state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let original = crate::definitions::registry::all()
            .into_iter()
            .map(|definition| (definition.id.clone(), (*definition).clone()))
            .collect::<std::collections::BTreeMap<_, _>>();
        crate::definitions::registry::replace_all(std::collections::BTreeMap::from([(
            "infinity_nexus_multiblock:test".to_string(),
            leave_test_definition(),
        )]));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        crate::definitions::registry::replace_all(original);
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    #[test]
    fn runtime_state_preserves_uuid_across_cooldown_and_uuid_writes() {
        let mut host = FakeHost::new();
        let entity_id = 77;
        assert!(write_runtime_uuid_by_id(&mut host, entity_id, 0xabc, 4));
        assert_eq!(
            read_runtime_state_by_id(&mut host, entity_id),
            Some(MotionRuntimeState {
                damage_cooldown: 4,
                uuid: Some(0xabc),
            })
        );

        // Cooldown writer preserva o UUID.
        assert!(write_runtime_cooldown(&mut host, ref_of(entity_id), 2));
        let state = read_runtime_state_by_id(&mut host, entity_id).expect("runtime");
        assert_eq!(state.damage_cooldown, 2);
        assert_eq!(state.uuid, Some(0xabc));

        // Mesmo UUID nao regrava; UUID novo preserva o cooldown.
        assert!(!write_runtime_uuid_by_id(&mut host, entity_id, 0xabc, 99));
        assert!(write_runtime_uuid_by_id(&mut host, entity_id, 0xdef, 99));
        let state = read_runtime_state_by_id(&mut host, entity_id).expect("runtime");
        assert_eq!(state.damage_cooldown, 2);
        assert_eq!(state.uuid, Some(0xdef));
        assert!(host.attachments.take_sync_changes().is_empty());

        // Anexo ausente: `write_entity_data` cria o runtime com cooldown do
        // anexo principal e uuid `None`; depois o UUID e' registrado sem
        // zerar o cooldown.
        let mut host = FakeHost::new();
        let data = sample_data();
        assert!(write_entity_data(&mut host, ref_of(9), data.clone()));
        let state = read_runtime_state_by_id(&mut host, 9).expect("runtime");
        assert_eq!(state.damage_cooldown, data.damage_cooldown);
        assert_eq!(state.uuid, None);
        assert!(write_runtime_uuid_by_id(&mut host, 9, 0x123, 0));
        let state = read_runtime_state_by_id(&mut host, 9).expect("runtime");
        assert_eq!(state.damage_cooldown, data.damage_cooldown);
        assert_eq!(state.uuid, Some(0x123));
    }

    #[test]
    fn spawn_motion_entity_sets_flags_writes_data_and_records_runtime_uuid() {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let b = blocks();
        let snapshot = sample_snapshot(b);
        let motion = sample_motion();
        for invulnerable_supported in [true, false] {
            let mut host = LeaveTestHost::new(FakeHost::new(), "minecraft:overworld");
            host.invulnerable_supported = invulnerable_supported;
            let level = host.level.level();
            let uuid = spawn_motion_entity(
                &mut host,
                level,
                &snapshot,
                [10, 64, -5],
                [12, 64, -3],
                Some("infinity_nexus_multiblock:test"),
                &motion,
            )
            .expect("spawn succeeds even when the mob Invulnerable flag is unsupported");
            assert_eq!(host.spawned.len(), 1);
            let entity_id = host.spawned[0].0;
            assert_eq!(host.spawned[0].1, MOTION_ENTITY_ID);
            assert_eq!(host.spawned[0].2, [11.0, 64.0, -3.0]);
            assert_eq!(host.no_gravity, vec![(entity_id, true)]);
            assert_eq!(host.no_physics, vec![(entity_id, true)]);
            // O host sempre registra a tentativa; o general entity nao tem a
            // flag de mob e o hurt continua false de qualquer forma.
            assert_eq!(host.invulnerable, vec![(entity_id, true)]);
            assert_eq!(host.pickable, vec![(entity_id, false)]);
            assert_eq!(host.dimensions, vec![(entity_id, 4.0, 3.0)]);
            let entity = EntityRef::new(WorldEpoch::new(TEST_EPOCH), entity_id);
            let data = read_entity_data(&mut host, entity).expect("data attachment");
            assert!(!data.hurt());
            assert!(!data.is_returning());
            assert_eq!(data.controller_pos, [12, 64, -3]);
            assert_eq!(data.structure().resolve(&host), Some(snapshot.clone()));
            let runtime = read_runtime_state_by_id(&mut host, entity_id).expect("runtime");
            assert_eq!(runtime.uuid, Some(uuid));
            assert_eq!(runtime.damage_cooldown, 0);
            assert_eq!(uuid, 0x1000_u128 + u128::from(entity_id));
        }
    }

    #[test]
    fn set_motion_animation_speed_host_requires_present_motion_entity() {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let b = blocks();
        let snapshot = sample_snapshot(b);
        let motion = sample_motion();
        let mut host = LeaveTestHost::new(FakeHost::new(), "minecraft:overworld");
        let level = host.level.level();
        assert!(!set_motion_animation_speed_host(&mut host, level, 0x999, 2.0));

        let uuid = spawn_motion_entity(
            &mut host,
            level,
            &snapshot,
            [10, 64, -5],
            [12, 64, -3],
            Some("infinity_nexus_multiblock:test"),
            &motion,
        )
        .expect("spawn");
        let entity_id = host.spawned[0].0;
        let entity = ref_of(entity_id);
        let _ = host.attachments.take_sync_changes();
        assert!(set_motion_animation_speed_host(&mut host, level, uuid, 2.5));
        let data = read_entity_data(&mut host, entity).expect("data");
        assert_eq!(data.animation_speed, 2.5);
        // O anexo leve de animacao e' sincronizado; o completo nao.
        let changes = host.attachments.take_sync_changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].name.to_string_lossy(), ANIMATION_ATTACHMENT_NAME);
        // Mesmo valor: continua `instanceof` (true), sem novo sync.
        assert!(set_motion_animation_speed_host(&mut host, level, uuid, 2.5));
        assert!(host.attachments.take_sync_changes().is_empty());
        // Clamp do Java (8.0) e ausencia de entidade.
        assert!(set_motion_animation_speed_host(&mut host, level, uuid, 99.0));
        assert_eq!(
            read_entity_data(&mut host, entity).expect("data").animation_speed,
            MAX_ANIMATION_SPEED
        );
        assert!(!set_motion_animation_speed_host(&mut host, level, 0x999, 1.0));
    }

    #[test]
    fn entity_leave_level_handler_guards_and_restores_parts() {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let b = blocks();
        let mut host = LeaveTestHost::new(FakeHost::new(), "minecraft:overworld");
        let entity_id = 41;
        let uuid = 0x77_u128;
        let mut data = sample_data();
        data.returning = false;
        let entity = ref_of(entity_id);
        assert!(write_entity_data(&mut host, entity, data.clone()));
        assert!(write_runtime_uuid_by_id(&mut host, entity_id, uuid, 0));

        // Kind diferente, reasons que nao destroem e anexo ausente ignoram.
        assert_eq!(
            handle_entity_leave_level(
                &mut host,
                entity_id,
                "minecraft:pig",
                LeaveReason::Killed
            ),
            MotionRemoveOutcome::Ignored
        );
        for reason in [
            LeaveReason::UnloadedToChunk,
            LeaveReason::UnloadedWithPlayer,
            LeaveReason::ChangedDimension,
        ] {
            assert_eq!(
                handle_entity_leave_level(&mut host, entity_id, MOTION_ENTITY_ID, reason),
                MotionRemoveOutcome::Ignored
            );
        }
        // O `FakeHost` usa um unico mapa de anexos para qualquer holder;
        // testa o anexo ausente num host novo para nao herdar o anexo de 41.
        let mut empty_host =
            LeaveTestHost::new(FakeHost::new(), "minecraft:overworld");
        assert_eq!(
            handle_entity_leave_level(
                &mut empty_host,
                entity_id + 1,
                MOTION_ENTITY_ID,
                LeaveReason::Killed
            ),
            MotionRemoveOutcome::Ignored
        );
        let level = host.level.level();
        let origin0 = [10, 64, -5];
        let origin1 = [11, 66, -2];
        assert_eq!(level.block_state(&host, origin0), None);
        assert_eq!(level.block_state(&host, origin1), None);

        // `returning` ja verdadeiro ignora.
        let mut returning = data.clone();
        returning.returning = true;
        assert!(MOTION_ENTITY_DATA.set(
            host.attachments(),
            Holder::Entity(entity_id),
            returning
        )
        .is_ok());
        assert_eq!(
            handle_entity_leave_level(
                &mut host,
                entity_id,
                MOTION_ENTITY_ID,
                LeaveReason::Discarded
            ),
            MotionRemoveOutcome::Ignored
        );
        assert_eq!(level.block_state(&host, origin0), None);
        assert!(MOTION_ENTITY_DATA.set(
            host.attachments(),
            Holder::Entity(entity_id),
            data.clone()
        )
        .is_ok());

        // Sem controller: ControllerLost, partes restauradas (blocos + NBT do
        // BE) usando o UUID do anexo de runtime (nao ha entidade viva).
        assert_eq!(
            handle_entity_leave_level(
                &mut host,
                entity_id,
                MOTION_ENTITY_ID,
                LeaveReason::Killed
            ),
            MotionRemoveOutcome::ControllerLost
        );
        assert_eq!(level.block_state(&host, origin0), Some(b.stone));
        assert_eq!(level.block_state(&host, origin1), Some(b.glass));
        let be = host
            .level
            .block_entity_at(origin1)
            .expect("parte com NBT restaura o BE");
        assert_eq!(
            compound_get(&be.data, "Lock"),
            Some(&Tag::String("key".into()))
        );
        // `remove` nao chama `discard`.
        assert!(host.entity(entity_id).is_none());
    }

    #[test]
    fn entity_leave_level_handler_untracks_controller_and_resolves_uuid() {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let b = blocks();
        let dimension = "minecraft:overworld";
        with_leave_test_definition(|| {
            for (runtime_uuid, host_uuid, tracked_uuid, expected) in [
                // 1) UUID do anexo de runtime.
                (Some(0xbeef_u128), None, Some(0xbeef_u128), MotionRemoveOutcome::UntrackedFromController),
                // 2) Sem runtime: `host.entity(id).uuid()` (FakeEntity usa uuid = id).
                (None, Some(41_u128), Some(41_u128), MotionRemoveOutcome::UntrackedFromController),
                // 3) Sem runtime e sem entidade: UUID rastreado pelo controller.
                (None, None, Some(0xaaaa_u128), MotionRemoveOutcome::UntrackedFromController),
            ] {
                state::clear();
                let mut host = LeaveTestHost::new(FakeHost::new(), dimension);
                let entity_id = 41;
                let mut data = sample_data();
                data.returning = false;
                data.controller_pos = [12, 64, -3];
                let controller_pos = data.controller_pos;
                host.level.set_block(controller_pos, content::CONTROLLER);
                let be = host.level.block_entity(controller_pos);
                be.of_type(content::CONTROLLER_ENTITY);
                let mut nbt = Compound::new();
                state::set_definition_id_key(&mut nbt, Some("infinity_nexus_multiblock:test"));
                be.data = nbt;

                let mut runtime = Runtime::default();
                runtime.motions.set_active(true, None);
                if let Some(uuid) = tracked_uuid {
                    runtime.motions.track_entity("arm", uuid);
                }
                state::store(dimension, controller_pos, runtime);

                let entity = ref_of(entity_id);
                assert!(write_entity_data(&mut host, entity, data.clone()));
                if let Some(uuid) = runtime_uuid {
                    assert!(write_runtime_uuid_by_id(&mut host, entity_id, uuid, 0));
                }
                if let Some(uuid) = host_uuid {
                    host.level.entity(entity_id, MOTION_ENTITY_ID);
                    // FakeEntity's uuid defaults to the id; use id 41 only.
                    assert_eq!(uuid, u128::from(entity_id));
                }
                let level = host.level.level();
                let outcome = handle_entity_leave_level(
                    &mut host,
                    entity_id,
                    MOTION_ENTITY_ID,
                    LeaveReason::Discarded,
                );
                assert_eq!(
                    outcome, expected,
                    "runtime={runtime_uuid:?} host={host_uuid:?} tracked={tracked_uuid:?}"
                );
                let after = state::load(dimension, controller_pos);
                assert!(after.motions.motion_entities().is_empty());
                assert!(after.pending_changed);
                assert_eq!(level.block_state(&host, [10, 64, -5]), Some(b.stone));
                assert_eq!(level.block_state(&host, [11, 66, -2]), Some(b.glass));
            }

            // Sem UUID resolvivel (sem runtime, sem entidade, sem controller
            // rastreando): restaura as partes e devolve ControllerLost.
            state::clear();
            let mut host = LeaveTestHost::new(FakeHost::new(), dimension);
            let entity_id = 43;
            let mut data = sample_data();
            data.returning = false;
            data.controller_pos = [300, 64, 300];
            let controller_pos = data.controller_pos;
            host.level.set_block(controller_pos, content::CONTROLLER);
            let be = host.level.block_entity(controller_pos);
            be.of_type(content::CONTROLLER_ENTITY);
            let mut nbt = Compound::new();
            state::set_definition_id_key(&mut nbt, Some("infinity_nexus_multiblock:test"));
            be.data = nbt;
            state::store(dimension, controller_pos, Runtime::default());
            assert!(write_entity_data(&mut host, ref_of(entity_id), data));
            let level = host.level.level();
            assert_eq!(
                handle_entity_leave_level(
                    &mut host,
                    entity_id,
                    MOTION_ENTITY_ID,
                    LeaveReason::Discarded,
                ),
                MotionRemoveOutcome::ControllerLost
            );
            assert_eq!(level.block_state(&host, [10, 64, -5]), Some(b.stone));
            assert_eq!(level.block_state(&host, [11, 66, -2]), Some(b.glass));
            state::clear();
        });
    }

    #[test]
    fn tick_header_identity_matches_data_structural_identity() {
        let data = sample_data();
        let header = HostTickHeader::from_data(&data);
        assert_eq!(header.identity(), data_structural_identity(&data));

        let mut reconfigured = data.clone();
        reconfigured.start_time += 1;
        assert_ne!(
            HostTickHeader::from_data(&reconfigured).identity(),
            header.identity()
        );
        assert_ne!(
            data_structural_identity(&reconfigured),
            data_structural_identity(&data)
        );

        let mut moved = data.clone();
        moved.origin_min[1] += 1;
        assert_ne!(data_structural_identity(&moved), header.identity());
    }

    #[test]
    fn java_structure_snapshot_scenario_roundtrips_with_nbt() {
        let b = blocks();
        let fake = FakeStates(b);
        let mut nbt = Compound::new();
        nbt.insert("test".into(), Tag::Int(7));
        let snapshot = StructureSnapshot {
            sx: 2,
            sy: 1,
            sz: 1,
            parts: vec![
                PartEntry::new(0, 0, 0, b.stone, Some(nbt)),
                PartEntry::new(1, 0, 0, b.glass, None),
            ],
        };
        let wire = MotionSnapshot::from_snapshot(&fake, &snapshot).expect("snapshot converts");
        assert_eq!((wire.sx, wire.sy, wire.sz), (2, 1, 1));
        assert_eq!(wire.parts.len(), 2);
        assert_eq!(wire.parts[0].state, "minecraft:stone");
        assert_eq!(wire.parts[1].state, "minecraft:glass");
        let resolved = wire.resolve(&fake).expect("snapshot resolves");
        assert_eq!((resolved.sx, resolved.sy, resolved.sz), (2, 1, 1));
        assert_eq!(resolved.parts.len(), 2);
        assert_eq!(resolved.parts[0].state, b.stone);
        let restored_nbt = resolved.parts[0].nbt.as_ref().expect("nbt kept");
        assert_eq!(compound_get(restored_nbt, "test"), Some(&Tag::Int(7)));
        assert_eq!(resolved.parts[1].state, b.glass);
        assert!(resolved.parts[1].nbt.is_none());
    }

    #[test]
    fn java_motion_entity_save_key_scenario_roundtrips() {
        let motion = MultiblockMotion {
            id: "core_spin".to_string(),
            keys: vec!['A'],
            preserve_nbt: false,
            damage_entities: false,
            damage: 4.0,
            damage_interval: 10,
            damage_source: "minecraft:generic".to_string(),
            animation: MotionAnimation {
                loop_: true,
                duration: 200,
                keyframes: vec![
                    Keyframe {
                        time: 0,
                        offset: [0.0, 0.0, 0.0],
                        rotation: [0.0, 0.0, 0.0],
                        easing: None,
                    },
                    Keyframe {
                        time: 200,
                        offset: [0.0, 0.0, 0.0],
                        rotation: [0.0, 720.0, 0.0],
                        easing: None,
                    },
                ],
                easing: Easing::Linear,
                pivot: None,
                fill_speed: false,
            },
        };
        let data = MotionEntityData {
            structure: MotionSnapshot::EMPTY,
            motion: motion.clone(),
            ..MotionEntityData::default()
        };
        let mut saved = encode_entity_nbt(&data);
        // Vanilla entity serialization owns the velocity list `Motion`; the
        // addon's animation lives in `MultiblockMotion` and must not clobber it.
        saved.insert(
            "Motion".into(),
            Tag::List(vec![
                Tag::Double(0.0f64.to_bits()),
                Tag::Double(0.0f64.to_bits()),
                Tag::Double(0.0f64.to_bits()),
            ]),
        );
        assert!(matches!(compound_get(&saved, "Motion"), Some(Tag::List(_))));
        assert!(matches!(
            compound_get(&saved, KEY_MOTION),
            Some(Tag::Compound(_))
        ));
        let loaded = decode_entity_nbt(&saved, Some(0));
        assert_eq!(loaded.motion, motion);

        // Sem `MultiblockMotion`, a lista vanilla `Motion` nunca e' lida como
        // animacao.
        let mut vanilla_only = Compound::new();
        vanilla_only.insert(
            "Motion".into(),
            Tag::List(vec![Tag::Double(0.0f64.to_bits())]),
        );
        assert_eq!(decode_entity_nbt(&vanilla_only, None).motion, crate::motion::none());
    }
}
