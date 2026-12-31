//! Montagem incremental de multiblocks (NeoForge:
//! `MultiblockAssemblyController`, `MultiblockAssemblyJob`,
//! `MultiblockAssemblyHelper`).
//!
//! O job fica no lado do servidor, por `(dimensao, posicao)` do controlador,
//! como no campo `MultiblockAssemblyController.job`. Durante o tick do job o
//! mesmo e' retirado do mapa e marcado como "em tick" para que
//! `isAssembling()` continue verdadeiro em reentrancias (ex.: o hook de
//! `neighbor_changed_v2` disparado pelos `setBlock` da montagem) sem manter
//! o mutex travado durante chamadas ao host.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use mod_api::{
    BlockState, BlockUpdateFlags, Capability, Compound, Direction, Host, HostBlockStates,
    HostTransaction, ItemKey, ItemResource, ItemStack, LevelRef, PlayerRef, ResourceHandler,
    ServerHost, SoundSource, StructureRotation, Text, ITEMS,
};

use crate::config;
use crate::definitions::types::{
    build_state, rotate_offset, BlockMatcher, MatcherKind, MultiblockDefinition,
};
use crate::query::{BlockQuery, HostWorld};
use crate::state::{self, Runtime};

const UPDATE_CLIENTS_NEIGHBORS: i32 = 3;

/// Resultado de `MultiblockAssemblyJob.tick`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TickResult {
    Running,
    Complete,
    Partial,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Scan,
    Place,
}

#[derive(Clone, Copy, Debug)]
struct Target {
    pos: [i32; 3],
    /// Indice da celula em `definition.pattern.cells` (equivalente a
    /// `Target(pos, matcher)` do Java; o matcher fica em `PatternCell`).
    cell: usize,
}

struct Job {
    definition: Arc<MultiblockDefinition>,
    controller_pos: [i32; 3],
    rotation: StructureRotation,
    origin: [i32; 3],
    player_id: u128,
    creative: bool,
    total_cells: i32,
    pending: Vec<Target>,
    blocked_positions: Vec<[i32; 3]>,
    /// Cache de estados representativos (criativo) por simbolo do padrao
    /// (equivalente ao `IdentityHashMap<BlockMatcher, BlockState>` do Java:
    /// todas as celulas com o mesmo simbolo compartilham o matcher).
    /// So guarda resultados nao nulos, como o Java (`if (state != null)
    /// representativeStates.put(...)`): um matcher sem estado representativo
    /// e' reconsultado nas proximas celulas.
    representative_states: HashMap<char, BlockState>,
    /// Cache de `placementState` (sobrevivencia) por (simbolo, item): evita
    /// varrer os estados do bloco de cada slot a cada bloco colocado.
    placement_states: HashMap<(char, mod_api::ItemKey), Option<BlockState>>,
    phase: Phase,
    scan_cursor: usize,
    place_cursor: usize,
    consecutive_failures: i32,
    blocked: i32,
    placed: i32,
    failed: i32,
    correct: i32,
    /// Ultimo marcador `(percentual, slots)` enviado ao cliente via update tag
    /// do Jade (9.53).
    synced_marker: Option<(i32, i32)>,
}

impl Job {
    fn new(
        definition: Arc<MultiblockDefinition>,
        controller_pos: [i32; 3],
        rotation: StructureRotation,
        player_id: u128,
        creative: bool,
    ) -> Self {
        let origin = definition.origin(controller_pos, rotation);
        let total_cells = definition
            .pattern
            .cells
            .iter()
            .filter(|cell| !cell.anchor)
            .count() as i32;
        Self {
            definition,
            controller_pos,
            rotation,
            origin,
            player_id,
            creative,
            total_cells,
            pending: Vec::new(),
            blocked_positions: Vec::new(),
            representative_states: HashMap::new(),
            placement_states: HashMap::new(),
            phase: Phase::Scan,
            scan_cursor: 0,
            place_cursor: 0,
            consecutive_failures: 0,
            blocked: 0,
            placed: 0,
            failed: 0,
            correct: 0,
            synced_marker: None,
        }
    }

    fn completed_cells(&self) -> i32 {
        self.correct + self.placed
    }

    fn progress(&self) -> f32 {
        if self.total_cells <= 0 {
            return 1.0;
        }
        ((self.completed_cells() as f32) / (self.total_cells as f32)).min(1.0)
    }

    fn add_blocked(&mut self, pos: [i32; 3]) {
        if !self.blocked_positions.contains(&pos) {
            self.blocked_positions.push(pos);
        }
    }

    fn cell_matcher(&self, cell: usize) -> Option<&BlockMatcher> {
        self.definition.pattern.cells.get(cell)?.matcher.as_ref()
    }

    /// Estado representativo (criativo) da celula, com o cache por simbolo do
    /// Java: so guarda resultado nao nulo.
    fn creative_state(&mut self, query: &dyn BlockQuery, cell: usize) -> Option<BlockState> {
        let symbol = self.definition.pattern.cells[cell].symbol;
        if let Some(cached) = self.representative_states.get(&symbol) {
            return Some(*cached);
        }
        let computed = match self.cell_matcher(cell) {
            Some(matcher) => representative_state(query, matcher, self.rotation),
            None => None,
        };
        if let Some(state) = computed {
            self.representative_states.insert(symbol, state);
        }
        computed
    }

    fn advance(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        self.place_cursor += 1;
        if self.place_cursor >= self.pending.len() {
            self.place_cursor = 0;
        }
    }

    fn tick(
        &mut self,
        host: &mut dyn ServerHost,
        level: LevelRef,
        player: Option<PlayerRef>,
        blocks_per_tick: i32,
        max_failed_scans_per_tick: i32,
    ) -> TickResult {
        let blocks_per_tick = blocks_per_tick.max(0) as usize;
        let max_failed_scans_per_tick = max_failed_scans_per_tick.max(0) as usize;
        let mut scan_complete = self.phase == Phase::Place;

        if self.phase == Phase::Scan {
            let mut scanned = 0usize;
            while self.scan_cursor < self.definition.pattern.cells.len()
                && scanned < blocks_per_tick
            {
                let cell_index = self.scan_cursor;
                self.scan_cursor += 1;
                scanned += 1;

                let cell = &self.definition.pattern.cells[cell_index];
                if cell.anchor {
                    continue;
                }
                let offset = rotate_offset([cell.x, cell.y, cell.z], self.rotation);
                let pos = [
                    self.origin[0] + offset[0],
                    self.origin[1] + offset[1],
                    self.origin[2] + offset[2],
                ];

                let (matched, replaceable) = {
                    let query = HostWorld::from_host(&*host, level);
                    let current = query.block_state(pos);
                    let matched = match (self.cell_matcher(cell_index), current) {
                        (Some(matcher), Some(state)) => {
                            matcher.matches(&query, state, self.rotation)
                        }
                        _ => false,
                    };
                    let replaceable = match current {
                        Some(state) => query.replaceable(state).unwrap_or(false),
                        None => true,
                    };
                    (matched, replaceable)
                };
                if matched {
                    self.correct += 1;
                    continue;
                }
                if !replaceable {
                    self.blocked += 1;
                    self.add_blocked(pos);
                    continue;
                }
                self.pending.push(Target {
                    pos,
                    cell: cell_index,
                });
            }
            if self.scan_cursor >= self.definition.pattern.cells.len() {
                self.phase = Phase::Place;
                scan_complete = true;
            }
        }

        if !self.pending.is_empty() {
            let mut sources = if self.creative {
                Vec::new()
            } else {
                collect_sources(host, level, self.controller_pos, player)
            };
            let mut successes = 0usize;
            let mut failures = 0usize;
            let limit = self.pending.len();
            let mut checks = 0usize;
            let mut sound_played = false;

            while !self.pending.is_empty()
                && successes < blocks_per_tick
                && failures < max_failed_scans_per_tick
                && checks < limit
            {
                if self.place_cursor >= self.pending.len() {
                    self.place_cursor = 0;
                }
                let target = self.pending[self.place_cursor];

                let (matched, replaceable) = {
                    let query = HostWorld::from_host(&*host, level);
                    let current = query.block_state(target.pos);
                    let matched = match (self.cell_matcher(target.cell), current) {
                        (Some(matcher), Some(state)) => {
                            matcher.matches(&query, state, self.rotation)
                        }
                        _ => false,
                    };
                    let replaceable = match current {
                        Some(state) => query.replaceable(state).unwrap_or(false),
                        None => true,
                    };
                    (matched, replaceable)
                };

                if matched {
                    self.correct += 1;
                    self.pending.remove(self.place_cursor);
                    continue;
                }
                if !replaceable {
                    self.pending.remove(self.place_cursor);
                    self.blocked += 1;
                    self.add_blocked(target.pos);
                    continue;
                }

                let symbol = self.definition.pattern.cells[target.cell].symbol;
                let mut chosen: Option<usize> = None;
                let placement = if self.creative {
                    let query = HostWorld::from_host(&*host, level);
                    self.creative_state(&query, target.cell)
                } else {
                    let mut found = None;
                    let matcher = self.cell_matcher(target.cell).cloned();
                    if let Some(matcher) = matcher {
                        for index in 0..sources.len() {
                            if sources[index].remaining <= 0 {
                                continue;
                            }
                            // `Slot.canExtract` (Java): consultado antes do placement e
                            // cacheado por fonte; uma fonte sem extracao nao pode usar o
                            // estado ja cacheado para o mesmo item.
                            if !sources[index].can_place(&mut *host) {
                                continue;
                            }
                            let key = (symbol, sources[index].item());
                            let state = if let Some(cached) = self.placement_states.get(&key) {
                                *cached
                            } else {
                                let computed = sources[index].placement(
                                    &*host,
                                    level,
                                    &matcher,
                                    self.rotation,
                                );
                                self.placement_states.insert(key, computed);
                                computed
                            };
                            if let Some(state) = state {
                                found = Some((index, state));
                                break;
                            }
                        }
                    }
                    if let Some((index, state)) = found {
                        chosen = Some(index);
                        Some(state)
                    } else {
                        None
                    }
                };

                let Some(placement) = placement else {
                    self.advance();
                    failures += 1;
                    checks += 1;
                    self.consecutive_failures += 1;
                    continue;
                };

                let placed = level
                    .set_block(
                        host,
                        target.pos,
                        placement,
                        BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS,
                    )
                    .unwrap_or(false);
                if placed {
                    if !sound_played {
                        play_place_sound(host, level, target.pos, placement);
                        sound_played = true;
                    }
                    if let Some(index) = chosen {
                        sources[index].consume();
                    }
                    self.pending.remove(self.place_cursor);
                    self.placed += 1;
                    successes += 1;
                    checks += 1;
                    self.consecutive_failures = 0;
                } else {
                    self.advance();
                    failures += 1;
                    checks += 1;
                    self.consecutive_failures += 1;
                    self.failed += 1;
                }
            }

            if !self.creative {
                let mut _player_changed = false;
                for source in &mut sources {
                    _player_changed |= source.commit(host);
                }
                // `player.getInventory().setChanged()`: as escritas de slot
                // ja sincronizam com o cliente; nao ha API separada.
            }
        }

        if scan_complete {
            if self.pending.is_empty() {
                return TickResult::Complete;
            }
            if self.consecutive_failures >= self.pending.len() as i32 {
                return TickResult::Partial;
            }
        }
        TickResult::Running
    }

    fn pending_count(&self) -> i32 {
        self.pending.len() as i32
    }
}

fn play_place_sound(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    state: BlockState,
) {
    let Some(sound) = host.block_states().sound(state) else {
        return;
    };
    let _ = level.play_sound(
        host,
        sound.place.as_ref(),
        [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 0.5,
            f64::from(pos[2]) + 0.5,
        ],
        SoundSource::Blocks,
        (sound.volume + 1.0) / 2.0,
        sound.pitch * 0.8,
    );
}

/// `MultiblockAssemblyHelper.placementState`.
fn placement_state(
    host: &dyn Host,
    query: &dyn BlockQuery,
    stack: &ItemStack,
    matcher: &BlockMatcher,
    rotation: StructureRotation,
) -> Option<BlockState> {
    if stack.count() == 0 {
        return None;
    }
    let block = host.item_block(stack.item())?;
    let default_state = query.block_state_default(block)?;
    if matcher.matches(query, default_state, rotation) {
        return Some(default_state);
    }
    if let Some(states) = query.states_of(block) {
        for state in states.iter() {
            if matcher.matches(query, state, rotation) {
                return Some(state);
            }
        }
    }
    None
}

/// `MultiblockAssemblyHelper.placementState` usando `BlockQuery` (cliente,
/// sem `Host`): mesma regra do `placement_state` acima, com `item_block`
/// vindo da consulta.
pub(crate) fn placement_state_query(
    query: &dyn BlockQuery,
    stack: &ItemStack,
    matcher: &BlockMatcher,
    rotation: StructureRotation,
) -> Option<BlockState> {
    if stack.count() == 0 {
        return None;
    }
    let block = query.item_block(stack.item())?;
    let default_state = query.block_state_default(block)?;
    if matcher.matches(query, default_state, rotation) {
        return Some(default_state);
    }
    if let Some(states) = query.states_of(block) {
        for state in states.iter() {
            if matcher.matches(query, state, rotation) {
                return Some(state);
            }
        }
    }
    None
}

/// `MultiblockAssemblyHelper.findPlacementState`: varre os slots principais
/// (36 no Java, `local_inventory`) e depois a mao secundaria, devolvendo o
/// primeiro estado que casa com o matcher.
pub(crate) fn find_placement_state_query(
    query: &dyn BlockQuery,
    inventory: &[Option<ItemStack>],
    offhand: Option<&ItemStack>,
    matcher: &BlockMatcher,
    rotation: StructureRotation,
) -> Option<BlockState> {
    for stack in inventory.iter().flatten() {
        if let Some(state) = placement_state_query(query, stack, matcher, rotation) {
            return Some(state);
        }
    }
    let offhand = offhand?;
    placement_state_query(query, offhand, matcher, rotation)
}

/// `MultiblockAssemblyHelper.representativeState`.
///
/// O Java varre `BuiltInRegistries.BLOCK` inteiro; aqui cada chamada ao host
/// cruza a fronteira wasm, entao matchers de bloco/estado resolvem direto pelo
/// registro e so matchers de tag varrem (com filtro por `block_in_tag`). O
/// resultado fica em cache por simbolo no `Job`, entao cada varredura acontece
/// no maximo uma vez por montagem.
pub(crate) fn representative_state(
    query: &dyn BlockQuery,
    matcher: &BlockMatcher,
    rotation: StructureRotation,
) -> Option<BlockState> {
    match &matcher.kind {
        MatcherKind::Block { block_id } => {
            let block = query.block_key(block_id)?;
            let default_state = query.block_state_default(block)?;
            if matcher.matches(query, default_state, rotation) {
                return Some(default_state);
            }
            if let Some(states) = query.states_of(block) {
                for state in states.iter() {
                    if matcher.matches(query, state, rotation) {
                        return Some(state);
                    }
                }
            }
            None
        }
        MatcherKind::BlockState {
            block_id,
            properties,
            ..
        } => {
            let base = build_state(query, block_id, properties)?;
            let rotated = query.rotated(base, [0, 0, 0], rotation).unwrap_or(base);
            if matcher.matches(query, rotated, rotation) {
                Some(rotated)
            } else {
                None
            }
        }
        MatcherKind::Tag { tag_id } | MatcherKind::TagState { tag_id, .. } => {
            for block in query.block_keys() {
                if query.block_in_tag(block, tag_id) != Some(true) {
                    continue;
                }
                if let Some(default_state) = query.block_state_default(block) {
                    if matcher.matches(query, default_state, rotation) {
                        return Some(default_state);
                    }
                }
                if let Some(states) = query.states_of(block) {
                    for state in states.iter() {
                        if matcher.matches(query, state, rotation) {
                            return Some(state);
                        }
                    }
                }
            }
            None
        }
    }
}

/// Fonte de blocos de `MultiblockAssemblyJob.Slot`: o inventario do jogador
/// (`Slot.player`) ou um slot de um `ResourceHandler<ItemResource>` de um
/// vizinho do controlador (`Slot.handler`).
enum SlotKind {
    Player {
        player: PlayerRef,
        slot: u32,
        stack: ItemStack,
    },
    Handler {
        handler: Rc<Capability<dyn ResourceHandler<ItemResource>>>,
        index: usize,
        resource: ItemResource,
    },
}

struct SourceSlot {
    kind: SlotKind,
    remaining: i32,
    consumed: i32,
    extractable: Option<bool>,
}

impl SourceSlot {
    fn player(player: PlayerRef, slot: u32, stack: ItemStack) -> Self {
        let remaining = i32::try_from(stack.count()).unwrap_or(i32::MAX);
        Self {
            kind: SlotKind::Player {
                player,
                slot,
                stack,
            },
            remaining,
            consumed: 0,
            extractable: None,
        }
    }

    fn handler(
        handler: Rc<Capability<dyn ResourceHandler<ItemResource>>>,
        index: usize,
        resource: ItemResource,
        remaining: i32,
    ) -> Self {
        Self {
            kind: SlotKind::Handler {
                handler,
                index,
                resource,
            },
            remaining,
            consumed: 0,
            extractable: None,
        }
    }

    fn item(&self) -> ItemKey {
        match &self.kind {
            SlotKind::Player { stack, .. } => stack.item(),
            SlotKind::Handler { resource, .. } => resource.item(),
        }
    }

    /// Pilha usada no `placementState`: a do jogador ou `resource.toStack(1)`.
    fn placement_stack(&self) -> Option<ItemStack> {
        match &self.kind {
            SlotKind::Player { stack, .. } => Some(stack.clone()),
            SlotKind::Handler { resource, .. } => resource.to_stack(1),
        }
    }

    /// `Slot.placement` (porta Java): so pode colocar se ainda ha itens e, para
    /// handlers, se o slot permite extracao.
    fn can_place(&mut self, host: &mut dyn ServerHost) -> bool {
        if self.remaining <= 0 {
            return false;
        }
        match self.kind {
            SlotKind::Player { .. } => true,
            SlotKind::Handler { .. } => self.can_extract(host),
        }
    }

    /// `Slot.canExtract`: testa `handler.extract(index, resource, 1)` numa
    /// transacao descartada (rollback) e guarda o resultado no slot.
    fn can_extract(&mut self, host: &mut dyn ServerHost) -> bool {
        if let Some(cached) = self.extractable {
            return cached;
        }
        let (handler, index, resource) = match &self.kind {
            SlotKind::Handler {
                handler,
                index,
                resource,
            } => (Rc::clone(handler), *index, resource.clone()),
            SlotKind::Player { .. } => {
                self.extractable = Some(false);
                return false;
            }
        };
        let extracted = host.transaction(|host, tx| -> Result<(), bool> {
            let got = ResourceHandler::<ItemResource>::extract(
                &**handler, host, tx, index, &resource, 1,
            );
            Err(got > 0)
        });
        let value = matches!(extracted, Err(true));
        self.extractable = Some(value);
        value
    }

    /// `Slot.placement` depois de `can_place` (`placementState` do item).
    fn placement(
        &self,
        host: &dyn Host,
        level: LevelRef,
        matcher: &BlockMatcher,
        rotation: StructureRotation,
    ) -> Option<BlockState> {
        if self.remaining <= 0 {
            return None;
        }
        let stack = self.placement_stack()?;
        let query = HostWorld::from_host(host, level);
        placement_state(host, &query, &stack, matcher, rotation)
    }

    fn consume(&mut self) {
        self.remaining -= 1;
        self.consumed += 1;
    }

    /// `Slot.commit`: o jogador consome direto da pilha e devolve `true`; o
    /// handler extrai em transacao (comita so se extraiu algo) e devolve
    /// `false` como no Java.
    fn commit(&mut self, host: &mut dyn ServerHost) -> bool {
        if self.consumed <= 0 {
            return false;
        }
        let consumed = self.consumed as u32;
        match &self.kind {
            SlotKind::Player {
                player,
                slot,
                stack,
            } => {
                let player = *player;
                let slot = *slot;
                match stack.clone().shrink(consumed) {
                    Some(remainder) => {
                        let _ = player.update_inventory_slot(host, slot, remainder);
                    }
                    None => {
                        let _ = player.set_inventory_slot(host, slot, None);
                    }
                }
                true
            }
            SlotKind::Handler {
                handler,
                index,
                resource,
            } => {
                let handler = Rc::clone(handler);
                let index = *index;
                let resource = resource.clone();
                let _ = host.transaction(|host, tx| -> Result<u32, ()> {
                    let extracted = ResourceHandler::<ItemResource>::extract(
                        &**handler, host, tx, index, &resource, consumed,
                    );
                    if extracted > 0 { Ok(extracted) } else { Err(()) }
                });
                false
            }
        }
    }
}

/// `MultiblockAssemblyJob.collectSources`: primeiro o inventario do jogador
/// (slots 0..35 e offhand 40), depois os 6 vizinhos do controlador
/// (`Direction.values()`) via `Capabilities.Item.BLOCK` / `ITEMS`, cujo
/// fallback do jogo ja atende containers vanilla (`VanillaContainerWrapper`).
fn collect_sources(
    host: &mut dyn ServerHost,
    level: LevelRef,
    controller_pos: [i32; 3],
    player: Option<PlayerRef>,
) -> Vec<SourceSlot> {
    let mut sources = Vec::new();
    if let Some(player) = player
        && let Some(slots) = player.inventory_slots(&*host)
    {
        for (slot, stack) in slots {
            if (slot <= 35 || slot == 40) && stack.count() > 0 {
                sources.push(SourceSlot::player(player, slot, stack));
            }
        }
    }

    for direction in Direction::ALL {
        let offset = direction.normal();
        let neighbor = [
            controller_pos[0] + offset[0],
            controller_pos[1] + offset[1],
            controller_pos[2] + offset[2],
        ];
        let Some(handler) =
            level.capability(host, &ITEMS, neighbor, Some(direction.opposite()))
        else {
            continue;
        };
        let handler = Rc::new(handler);
        let size = ResourceHandler::<ItemResource>::size(&**handler, host);
        for index in 0..size {
            let Some(resource) =
                ResourceHandler::<ItemResource>::resource(&**handler, host, index)
            else {
                continue;
            };
            let amount = ResourceHandler::<ItemResource>::amount(&**handler, host, index);
            if amount == 0 {
                continue;
            }
            let remaining = i32::try_from(amount).unwrap_or(i32::MAX);
            sources.push(SourceSlot::handler(
                Rc::clone(&handler),
                index,
                resource,
                remaining,
            ));
        }
    }
    sources
}

// ---------------------------------------------------------------------------
// Mensagens (action_bar / `player.sendOverlayMessage`)
// ---------------------------------------------------------------------------

fn assembly_text(suffix: &str, fallback: &str, args: Vec<Text>) -> Text {
    Text::translate_with_fallback(
        format!("message.infinity_nexus_multiblock.{suffix}"),
        fallback,
        args,
    )
}

fn send_overlay(host: &mut dyn ServerHost, player: PlayerRef, text: Text) {
    let _ = player.action_bar(host, text);
}

/// `MultiblockAssemblyController.sendBlockedHighlight`: envia as posicoes
/// bloqueadas do job (mesmo vazias, para limpar o destaque anterior do
/// controlador no cliente) com `assembly.blocked_highlight_seconds * 1000L`.
fn send_blocked_highlight(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    dimension: &str,
    controller_pos: [i32; 3],
    positions: &[[i32; 3]],
) {
    let duration_millis = i64::from(config::assembly_blocked_highlight_seconds()) * 1000;
    let _ = crate::network::send_blocked_highlight(
        host,
        player,
        dimension,
        controller_pos,
        positions,
        duration_millis,
    );
}

fn send_assembly_result(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    job: &Job,
    formed: bool,
) {
    if formed {
        send_overlay(
            host,
            player,
            assembly_text("assembled", "Multiblock assembled", Vec::new()),
        );
        return;
    }
    let remaining = job.pending_count() + job.blocked + job.failed;
    if job.placed > 0 {
        send_overlay(
            host,
            player,
            assembly_text(
                "partially_assembled",
                "Placed %s blocks; %s still need attention",
                vec![
                    Text::literal(job.placed.to_string()),
                    Text::literal(remaining.to_string()),
                ],
            ),
        );
        return;
    }
    if !job.pending.is_empty() {
        send_overlay(
            host,
            player,
            assembly_text(
                "missing_blocks",
                "Missing blocks in inventory: %s",
                vec![Text::literal(job.pending_count().to_string())],
            ),
        );
        return;
    }
    if job.blocked > 0 {
        send_overlay(
            host,
            player,
            assembly_text(
                "blocked_cells_highlighted",
                "The structure is blocked in %s positions (highlighted in red)",
                vec![Text::literal((job.blocked + job.failed).to_string())],
            ),
        );
        return;
    }
    if job.failed > 0 {
        send_overlay(
            host,
            player,
            assembly_text(
                "blocked_cells",
                "The structure is blocked in %s positions",
                vec![Text::literal(job.failed.to_string())],
            ),
        );
        return;
    }
    send_overlay(
        host,
        player,
        assembly_text(
            "assembly_failed",
            "The structure could not be assembled",
            Vec::new(),
        ),
    );
}

// ---------------------------------------------------------------------------
// Mapa global de jobs (servidor)
// ---------------------------------------------------------------------------

type JobKey = (String, [i32; 3]);

#[derive(Default)]
struct AssemblyState {
    jobs: HashMap<JobKey, Job>,
    /// Jobs retirados do mapa durante o proprio tick (token de geracao para
    /// detectar `reset` reentrante).
    ticking: HashMap<JobKey, u64>,
}

static ASSEMBLIES: Mutex<Option<AssemblyState>> = Mutex::new(None);
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn with_state<R>(f: impl FnOnce(&mut AssemblyState) -> R) -> R {
    let mut guard = ASSEMBLIES
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    f(guard.get_or_insert_with(AssemblyState::default))
}

/// `MultiblockAssemblyController.reset`: cancela o job em andamento.
pub fn reset(dimension: &str, pos: [i32; 3]) {
    let key = (dimension.to_string(), pos);
    with_state(|state| {
        state.jobs.remove(&key);
        state.ticking.remove(&key);
    });
}

/// Remove jobs desta posicao em qualquer dimensao (hooks sem dimensao, como
/// `pre_remove_side_effects`).
pub fn reset_everywhere(pos: [i32; 3]) {
    with_state(|state| {
        state.jobs.retain(|key, _| key.1 != pos);
        state.ticking.retain(|key, _| key.1 != pos);
    });
}

/// Limpeza total (fim do mundo / testes).
pub fn clear() {
    with_state(|state| {
        state.jobs.clear();
        state.ticking.clear();
    });
}

/// `MultiblockAssemblyController.isAssembling`.
pub fn is_assembling(dimension: &str, pos: [i32; 3]) -> bool {
    let key = (dimension.to_string(), pos);
    with_state(|state| state.jobs.contains_key(&key) || state.ticking.contains_key(&key))
}

/// `MultiblockAssemblyController.progress`.
pub fn progress(dimension: &str, pos: [i32; 3]) -> f32 {
    let key = (dimension.to_string(), pos);
    with_state(|state| state.jobs.get(&key).map(Job::progress).unwrap_or(0.0))
}

fn take_for_tick(key: &JobKey) -> Option<(Job, u64)> {
    with_state(|state| {
        let job = state.jobs.remove(key)?;
        let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        state.ticking.insert(key.clone(), token);
        Some((job, token))
    })
}

fn finish_running(key: &JobKey, token: u64, job: Job) -> bool {
    with_state(|state| {
        if state.ticking.get(key).copied() != Some(token) {
            return false;
        }
        state.ticking.remove(key);
        state.jobs.insert(key.clone(), job);
        true
    })
}

fn finish_job(key: &JobKey, token: u64) -> bool {
    with_state(|state| {
        if state.ticking.get(key).copied() != Some(token) {
            return false;
        }
        state.ticking.remove(key);
        true
    })
}

// ---------------------------------------------------------------------------
// Entrada do controller (`MultiblockAssemblyController`)
// ---------------------------------------------------------------------------

/// `MultiblockAssemblyController.tryAssemble`.
pub fn try_assemble(
    host: &mut dyn ServerHost,
    pos: [i32; 3],
    nbt: &Compound,
    runtime: &mut Runtime,
    player: PlayerRef,
) -> bool {
    let dimension = host.dimension();
    let Some(level) = host.level(dimension) else {
        return false;
    };
    if state::formed(nbt) {
        return false;
    }
    if player.is_spectator(&*host).unwrap_or(false) {
        return false;
    }
    if is_assembling(dimension, pos) {
        send_overlay(
            host,
            player,
            assembly_text(
                "assembly_in_progress",
                "This multiblock is already being assembled",
                Vec::new(),
            ),
        );
        return false;
    }

    state::ensure_configured(nbt, runtime, Some(&*host), pos);
    // `ensureConfigured`/`configure` invalida as portas antigas na hora quando
    // ha level aberto (`invalidateCapabilityPorts`).
    let _ = state::flush_runtime_invalidations(host, level, runtime);
    let Some(definition) = state::definition(nbt) else {
        return false;
    };
    let Some(block_state) = level.block_state(&*host, pos) else {
        return false;
    };
    let rotation = state::rotation_from_state(&*host, block_state);
    let creative = player
        .abilities(&*host)
        .map(|abilities| abilities.instabuild)
        .unwrap_or(false);

    let job = Job::new(definition, pos, rotation, player.uuid(), creative);
    let key = (dimension.to_string(), pos);
    with_state(|state| {
        state.jobs.insert(key, job);
    });
    // O cliente precisa receber `assembling=true`/`progress=0.0` no update tag
    // (Jade 9.53), mesmo se a property `building` ja estivesse com o valor.
    runtime.pending_sync = true;

    send_overlay(
        host,
        player,
        assembly_text(
            "assembly_started",
            "Assembling the multiblock...",
            Vec::new(),
        ),
    );

    // owner.updateBuildingState()
    if host.set_block_property_with(pos, "building", "true", UPDATE_CLIENTS_NEIGHBORS) {
        let _ = level.send_block_updated(host, pos);
    }
    // owner.setChanged()
    if let Some(entity) = host.block_entity_identity(level, pos) {
        let _ = entity.set_changed(host);
    }
    true
}

/// Decide se o update tag do cliente precisa ser reenviado neste tick do job
/// (Jade 9.53): enquanto roda, so quando o percentual/barra exibidos mudam;
/// ao terminar (`result != Running`) sempre, para publicar `assembling=false`.
fn sync_progress_marker(
    previous: &mut Option<(i32, i32)>,
    progress: f32,
    result: TickResult,
) -> bool {
    if result != TickResult::Running {
        return true;
    }
    let marker = crate::jade::progress_marker(progress);
    if *previous == Some(marker) {
        return false;
    }
    *previous = Some(marker);
    true
}

/// Insere um job sintetico com o progresso dado (`0.0..=1.0`) no mapa global
/// de montagem, apenas para testes (`update_tag` do Jade).
#[cfg(test)]
pub(crate) fn test_insert_job_with_progress(
    dimension: &str,
    pos: [i32; 3],
    progress: f32,
) {
    use crate::definitions::types::{
        CapabilityPorts, MultiblockDefinition, MultiblockModel, MultiblockPattern, MultiblockShape,
        MultiblockSounds, MultiblockTextures, MultiblockType, PatternCell,
    };

    let cells = (0..100)
        .map(|index| PatternCell {
            x: index,
            y: 0,
            z: 0,
            symbol: 'A',
            matcher: None,
            anchor: false,
        })
        .collect::<Vec<_>>();
    let definition = MultiblockDefinition {
        id: "jade:test".to_string(),
        schema_version: 1,
        mtype: MultiblockType::Recipe,
        priority: 0,
        tier: 0,
        pattern: MultiblockPattern {
            cells,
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
        energy: None,
        fluid_tanks: Vec::new(),
        gui: None,
        sounds: MultiblockSounds::default(),
        textures: MultiblockTextures::default(),
        model: MultiblockModel::default(),
        shape: MultiblockShape::default(),
        capability_ports: CapabilityPorts::default(),
        resource_configs: std::collections::BTreeMap::new(),
        resource_tanks: std::collections::BTreeMap::new(),
        recipe: None,
    };
    let mut job = Job::new(Arc::new(definition), pos, StructureRotation::None, 0, false);
    job.correct = (progress * 100.0).round() as i32;
    let key = (dimension.to_string(), pos);
    with_state(|state| {
        state.jobs.insert(key, job);
    });
}

/// `MultiblockAssemblyController.tick`.
pub fn tick(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    nbt: &mut Compound,
    runtime: &mut Runtime,
    reply: &mut bool,
) {
    let key = (host.dimension().to_string(), pos);
    let Some((mut job, token)) = take_for_tick(&key) else {
        return;
    };
    let player = host.player(job.player_id);
    let result = job.tick(
        host,
        level,
        player,
        config::assembly_blocks_per_tick(),
        config::assembly_max_failed_scans_per_tick(),
    );
    let progress = job.progress();
    let marker_changed = sync_progress_marker(&mut job.synced_marker, progress, result);
    if result == TickResult::Running {
        if marker_changed {
            runtime.pending_sync = true;
        }
        let _ = finish_running(&key, token, job);
        return;
    }
    if !finish_job(&key, token) {
        // `reset` reentrante durante o tick cancelou o job.
        return;
    }
    // Fim da montagem: `assembling=false` precisa ir ao cliente (Jade 9.53).
    runtime.pending_sync = true;
    // this.job = null; this.owner.validateStructure();
    crate::structure::validate_now(host, level, pos, nbt, runtime, reply);
    if let Some(player) = player {
        let formed = state::formed(nbt);
        send_assembly_result(host, player, &job, formed);
        send_blocked_highlight(host, player, &key.0, pos, &job.blocked_positions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use mod_api::prelude::{
        BlockEntitiesBackend, BlockEntitiesBackendMut, BlockEntitiesHost, BlockStatesBackend,
        BlockStatesHost, ConfigHost, ItemsBackend, ItemsBackendMut, ItemsHost, KeysHost,
        LevelsBackend, LevelsBackendMut, LevelsClientBackend, ModStateHost, ModStateServerHost,
        PlayersHost,
    };
    use mod_api::testing::FakeHost;
    use mod_api::{
        BlockEntityError, BlockEntityRef, BlockEntityTypeKey, BlockKey, BlockMetadata, BlockSide,
        BlockStateError, Compound, Identifier, ItemResource, StackWriteError, StorageSlot,
        Transaction, TransactionSeal,
    };
    use std::collections::HashMap;

    fn test_host(items: &[&str]) -> FakeHost {
        let mut host = FakeHost::new();
        host.registries
            .resolve_items(
                items
                    .iter()
                    .map(|id| Identifier::parse(id).expect("valid item id")),
            )
            .expect("resolve fake items");
        host
    }

    fn item_key(host: &FakeHost, id: &str) -> ItemKey {
        host.item_key(&Identifier::parse(id).expect("valid item id"))
            .expect("resolved fake item")
    }

    fn item_stack(host: &FakeHost, id: &str, count: u32) -> ItemStack {
        ItemStack::new(item_key(host, id), count).expect("nonzero item stack")
    }

    fn put_in_container(
        host: &mut FakeHost,
        pos: [i32; 3],
        slots: usize,
        contents: &[(usize, &str, u32)],
    ) {
        host.level.block_entity(pos).with_items(slots);
        for (slot, item, count) in contents {
            set_container_slot(host, pos, *slot, Some((item, *count)));
        }
    }

    fn set_container_slot(
        host: &mut FakeHost,
        pos: [i32; 3],
        index: usize,
        item: Option<(&str, u32)>,
    ) {
        let stack = item.map(|(id, count)| item_stack(host, id, count));
        let items = host
            .level
            .block_entity(pos)
            .items
            .as_mut()
            .expect("fake container");
        items.slots[index] = stack;
    }

    fn clear_container_slot(host: &mut FakeHost, pos: [i32; 3], index: usize) {
        set_container_slot(host, pos, index, None);
    }

    fn container_count(host: &FakeHost, pos: [i32; 3], index: usize) -> Option<u32> {
        host.level
            .block_entity_at(pos)?
            .items
            .as_ref()?
            .slots
            .get(index)?
            .as_ref()
            .map(|stack| stack.count())
    }

    #[test]
    fn tick_result_enum_is_plain_data() {
        assert_ne!(TickResult::Running, TickResult::Complete);
        assert_ne!(TickResult::Complete, TickResult::Partial);
    }

    #[test]
    fn progress_marker_syncs_only_when_displayed_value_changes_and_on_finish() {
        let mut previous = None;
        assert!(sync_progress_marker(&mut previous, 0.0, TickResult::Running));
        assert_eq!(previous, Some((0, 0)));
        // Mesmo percentual/barra: nao reenvia.
        assert!(!sync_progress_marker(&mut previous, 0.001, TickResult::Running));
        // Mudou o percentual/barra.
        assert!(sync_progress_marker(&mut previous, 0.5, TickResult::Running));
        assert_eq!(previous, Some((50, 6)));
        assert!(!sync_progress_marker(&mut previous, 0.5, TickResult::Running));
        // Terminou: sempre marca mesmo que o marcador nao mude.
        assert!(sync_progress_marker(&mut previous, 0.5, TickResult::Complete));
        assert!(sync_progress_marker(&mut previous, 0.5, TickResult::Partial));
        // NaN/limites seguem o mesmo marcador da barra exibida.
        let mut previous = None;
        assert!(sync_progress_marker(&mut previous, f32::NAN, TickResult::Running));
        assert_eq!(previous, Some((0, 0)));
        assert!(sync_progress_marker(&mut previous, 2.0, TickResult::Running));
        assert_eq!(previous, Some((100, 12)));
    }

    #[test]
    fn collect_sources_adds_adjacent_containers_in_direction_order() {
        let mut host = test_host(&["minecraft:stone", "minecraft:dirt", "minecraft:torch"]);
        let controller = [0, 64, 0];
        // O proprio controlador nao e' vizinho de si mesmo.
        put_in_container(&mut host, controller, 1, &[(0, "minecraft:stone", 9)]);
        // Down, Up e East, em Direction.values() = Down, Up, North, South, West, East.
        put_in_container(&mut host, [0, 63, 0], 1, &[(0, "minecraft:torch", 7)]);
        put_in_container(&mut host, [0,65,0], 1, &[(0, "minecraft:torch", 3)]);
        put_in_container(
            &mut host,
            [1, 64, 0],
            3,
            &[(0, "minecraft:stone", 5), (2, "minecraft:dirt", 2)],
        );
        // Container vazio (sem slots preenchidos) e vizinho sem container.
        put_in_container(&mut host, [-1, 64, 0], 2, &[]);

        let level = host.level.level();
        let sources = collect_sources(&mut host, level, controller, None);
        assert_eq!(sources.len(), 4);
        assert_eq!(sources[0].item(), item_key(&host, "minecraft:torch"));
        assert_eq!(sources[0].remaining, 7);
        assert_eq!(sources[1].item(), item_key(&host, "minecraft:torch"));
        assert_eq!(sources[1].remaining, 3);
        assert_eq!(sources[2].item(), item_key(&host, "minecraft:stone"));
        assert_eq!(sources[2].remaining, 5);
        assert_eq!(sources[3].item(), item_key(&host, "minecraft:dirt"));
        assert_eq!(sources[3].remaining, 2);
        for source in &sources {
            assert_eq!(source.consumed, 0);
            assert_eq!(source.extractable, None);
            assert_eq!(
                source.placement_stack().map(|stack| stack.count()),
                Some(1)
            );
        }
        let indexes: Vec<usize> = sources
            .iter()
            .map(|source| match &source.kind {
                SlotKind::Handler { index, .. } => *index,
                SlotKind::Player { .. } => panic!("expected handler source"),
            })
            .collect();
        assert_eq!(indexes, vec![0, 0, 0, 2]);
    }

    #[test]
    fn handler_source_can_extract_rolls_back_and_caches_result() {
        let pos = [1, 64, 0];
        let controller = [0, 64, 0];

        // Extracao permitida: a transacao de teste descarta (rollback) o item extraido.
        let mut host = test_host(&["minecraft:stone"]);
        put_in_container(&mut host, pos, 1, &[(0, "minecraft:stone", 4)]);
        let level = host.level.level();
        let mut sources = collect_sources(&mut host, level, controller, None);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].extractable, None);
        assert!(sources[0].can_place(&mut host));
        assert_eq!(sources[0].extractable, Some(true));
        assert_eq!(container_count(&host, pos, 0), Some(4));
        // Cacheado: nao repete a extracao/transacao.
        assert!(sources[0].can_extract(&mut host));
        assert_eq!(container_count(&host, pos, 0), Some(4));

        // Slot vazio depois da coleta: extracao negada e cacheada como false.
        let mut host = test_host(&["minecraft:stone"]);
        put_in_container(&mut host, pos, 1, &[(0, "minecraft:stone", 4)]);
        let level = host.level.level();
        let mut sources = collect_sources(&mut host, level, controller, None);
        clear_container_slot(&mut host, pos, 0);
        assert!(!sources[0].can_place(&mut host));
        assert_eq!(sources[0].extractable, Some(false));
        // Reabastecer depois da consulta nao muda o cache (Java `extractable`).
        set_container_slot(&mut host, pos, 0, Some(("minecraft:stone", 4)));
        assert!(!sources[0].can_extract(&mut host));

        // Sem itens restantes nem consulta a extracao.
        let mut host = test_host(&["minecraft:stone"]);
        put_in_container(&mut host, pos, 1, &[(0, "minecraft:stone", 1)]);
        let level = host.level.level();
        let mut sources = collect_sources(&mut host, level, controller, None);
        sources[0].remaining = 0;
        assert!(!sources[0].can_place(&mut host));
        assert_eq!(sources[0].extractable, None);
    }

    #[test]
    fn handler_source_commits_extraction_in_committed_transaction() {
        let pos = [0, 65, 0];
        let controller = [0, 64, 0];
        let mut host = test_host(&["minecraft:stone"]);
        put_in_container(&mut host, pos, 2, &[(1, "minecraft:stone", 5)]);
        let level = host.level.level();
        let mut sources = collect_sources(&mut host, level, controller, None);
        assert_eq!(sources.len(), 1);
        // Nada consumido: `commit` e' no-op.
        assert!(!sources[0].commit(&mut host));
        assert_eq!(container_count(&host, pos, 1), Some(5));

        sources[0].consume();
        sources[0].consume();
        assert_eq!(sources[0].remaining, 3);
        assert_eq!(sources[0].consumed, 2);
        // Handler sempre devolve false (Java), mas comita a extracao no slot 1.
        assert!(!sources[0].commit(&mut host));
        assert_eq!(container_count(&host, pos, 1), Some(3));
        assert_eq!(container_count(&host, pos, 0), None);

        // Se o slot esvaziar antes do commit, nada e' extraido nem comitado.
        let mut host = test_host(&["minecraft:stone"]);
        put_in_container(&mut host, pos, 1, &[(0, "minecraft:stone", 2)]);
        let level = host.level.level();
        let mut sources = collect_sources(&mut host, level, controller, None);
        sources[0].consume();
        clear_container_slot(&mut host, pos, 0);
        assert!(!sources[0].commit(&mut host));
        assert_eq!(container_count(&host, pos, 0), None);
    }

    #[test]
    fn source_slot_player_and_handler_placement_stacks_match_java() {
        let mut host = test_host(&["minecraft:stone"]);
        let pos = [0, 63, 0];
        put_in_container(&mut host, pos, 1, &[(0, "minecraft:stone", 9)]);
        let level = host.level.level();
        let sources = collect_sources(&mut host, level, [0, 64, 0], None);
        assert_eq!(sources.len(), 1);
        let stack = sources[0].placement_stack().expect("handler stack");
        assert_eq!(stack.count(), 1);
        assert_eq!(stack.item(), sources[0].item());

        let uuid = 42u128;
        host.join(uuid, 7);
        let player = host.player(uuid).expect("fake player");
        let mut player_source =
            SourceSlot::player(player, 3, item_stack(&host, "minecraft:stone", 12));
        assert_eq!(player_source.remaining, 12);
        assert_eq!(
            player_source
                .placement_stack()
                .expect("player stack")
                .count(),
            12
        );
        assert!(player_source.can_place(&mut host));
        assert_eq!(player_source.extractable, None);
        player_source.consume();
        assert_eq!(player_source.remaining, 11);
        assert_eq!(player_source.consumed, 1);
    }

    #[test]
    fn creative_missing_representative_state_is_not_cached() {
        use crate::definitions::types::{
            BlockMatcher, CapabilityPorts, MatcherKind, MultiblockDefinition, MultiblockModel,
            MultiblockPattern, MultiblockShape, MultiblockSounds, MultiblockTextures,
            MultiblockType, PatternCell,
        };
        use std::cell::Cell;

        struct MissingQuery {
            lookups: Cell<usize>,
        }
        impl BlockQuery for MissingQuery {
            fn block_state(&self, _: [i32; 3]) -> Option<BlockState> {
                None
            }
            fn block_state_id(&self, _: &str) -> Option<BlockState> {
                self.lookups.set(self.lookups.get() + 1);
                None
            }
            fn block_state_default(
                &self,
                _: mod_api::BlockKey,
            ) -> Option<BlockState> {
                None
            }
            fn block_in_tag(
                &self,
                _: mod_api::BlockKey,
                _: &str,
            ) -> Option<bool> {
                None
            }
            fn block_name(&self, _: mod_api::BlockKey) -> Option<String> {
                None
            }
            fn state_property(&self, _: BlockState, _: &str) -> Option<String> {
                None
            }
            fn state_with_property(
                &self,
                _: BlockState,
                _: &str,
                _: &str,
            ) -> Option<BlockState> {
                None
            }
            fn rotated(
                &self,
                _: BlockState,
                _: [i32; 3],
                _: StructureRotation,
            ) -> Option<BlockState> {
                None
            }
            fn replaceable(&self, _: BlockState) -> Option<bool> {
                Some(true)
            }
            fn block_entity_data_at(&self, _: [i32; 3]) -> Option<Compound> {
                None
            }
            fn is_loaded(&self, _: [i32; 3]) -> bool {
                true
            }
            fn game_time(&self) -> Option<i64> {
                Some(0)
            }
            fn dimension(&self) -> &str {
                "minecraft:overworld"
            }
        }

        let definition = MultiblockDefinition {
            id: "test:missing_representative".to_string(),
            schema_version: 1,
            mtype: MultiblockType::Recipe,
            priority: 0,
            tier: 0,
            pattern: MultiblockPattern {
                cells: vec![
                    PatternCell {
                        x: 0,
                        y: 0,
                        z: 0,
                        symbol: 'C',
                        matcher: None,
                        anchor: true,
                    },
                    PatternCell {
                        x: 1,
                        y: 0,
                        z: 0,
                        symbol: 'A',
                        matcher: Some(BlockMatcher {
                            kind: MatcherKind::Block {
                                block_id: "minecraft:stone".to_string(),
                            },
                        }),
                        anchor: false,
                    },
                ],
                upgrade_cells: Vec::new(),
                anchor_offset: [0, 0, 0],
                anchor: 'C',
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
            energy: None,
            fluid_tanks: Vec::new(),
            gui: None,
            sounds: MultiblockSounds::default(),
            textures: MultiblockTextures::default(),
            model: MultiblockModel::default(),
            shape: MultiblockShape::default(),
            capability_ports: CapabilityPorts::default(),
            resource_configs: std::collections::BTreeMap::new(),
            resource_tanks: std::collections::BTreeMap::new(),
            recipe: None,
        };

        let mut job = Job::new(
            Arc::new(definition),
            [0, 64, 0],
            StructureRotation::None,
            0,
            true,
        );
        let query = MissingQuery {
            lookups: Cell::new(0),
        };
        assert!(job.creative_state(&query, 1).is_none());
        assert!(job.creative_state(&query, 1).is_none());
        assert_eq!(
            query.lookups.get(),
            2,
            "Java so cacheia representativeState nao nulo e reconsulta o registro"
        );
        assert!(job.representative_states.is_empty());
    }

    fn install_assembly_blocks() {
        use horizon_mod_runtime::block_definitions::BlockDefinition;
        let mut input = mod_api::__private::parts_installation::InstalledInput::default();
        let names = [
            "minecraft:air",
            "minecraft:stone",
            "minecraft:dirt",
            "minecraft:chest",
        ];
        for name in names {
            input
                .registry_keys
                .blocks
                .request("infinity_nexus_multiblock", name)
                .expect("request test block");
        }
        mod_api::__private::parts_installation::install(input);
        let definition = |name: &str| -> Result<BlockDefinition, String> {
            match name {
                "minecraft:air" | "minecraft:stone" | "minecraft:dirt" | "minecraft:chest" => {
                    let map = std::collections::BTreeMap::new();
                    BlockDefinition::new(&[&map], 0).map_err(|error| format!("{error:?}"))
                }
                other => Err(format!("unexpected test block {other}")),
            }
        };
        mod_api::__private::resolve_block_keys(names, definition).expect("resolve test blocks");
    }

    fn incremental_assembly_definition() -> MultiblockDefinition {
        use crate::definitions::types::{
            CapabilityPorts, MultiblockModel, MultiblockPattern, MultiblockShape, MultiblockSounds,
            MultiblockTextures, MultiblockType, PatternCell,
        };
        let stone = BlockMatcher {
            kind: MatcherKind::Block {
                block_id: "minecraft:stone".to_string(),
            },
        };
        let cell = |x: i32, symbol: char, matcher: Option<BlockMatcher>, anchor: bool| PatternCell {
            x,
            y: 0,
            z: 0,
            symbol,
            matcher,
            anchor,
        };
        MultiblockDefinition {
            id: "infinity_nexus_multiblock:incremental_assembly_test".to_string(),
            schema_version: 1,
            mtype: MultiblockType::Storage,
            priority: 0,
            tier: 0,
            pattern: MultiblockPattern {
                cells: vec![
                    cell(0, 'C', None, true),
                    cell(1, 'S', Some(stone.clone()), false),
                    cell(2, 'S', Some(stone.clone()), false),
                    cell(3, 'S', Some(stone), false),
                ],
                upgrade_cells: Vec::new(),
                anchor_offset: [0, 0, 0],
                anchor: 'C',
                upgrade_key: None,
                size_x: 4,
                size_y: 1,
                size_z: 1,
            },
            upgrades: Vec::new(),
            motions: Vec::new(),
            world_items: Vec::new(),
            inventory_rows: 0,
            item_slots: Vec::new(),
            energy: None,
            fluid_tanks: Vec::new(),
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

    fn count_item(host: &FakeHost, pos: [i32; 3], item: ItemKey) -> u32 {
        let Some(items) = host
            .level
            .block_entity_at(pos)
            .and_then(|entity| entity.items.as_ref())
        else {
            return 0;
        };
        items
            .slots
            .iter()
            .flatten()
            .filter(|stack| stack.item() == item)
            .map(|stack| stack.count())
            .sum()
    }

    /// `FakeHost` com `dimension`, metadata de bloco e `level_set_block`, necessarios
    /// para rodar `MultiblockAssemblyJob.tick` (o `FakeHost` nao responde metadata de
    /// bloco nem escreve blocos). O resto delega ao estado em memoria do fake.
    struct AssemblyHost {
        inner: FakeHost,
        item_blocks: HashMap<ItemKey, BlockKey>,
        set_blocks: Vec<([i32; 3], BlockState, i32)>,
    }

    impl AssemblyHost {
        fn new(inner: FakeHost) -> Self {
            let mut item_blocks = HashMap::new();
            for (item_id, block_id) in [
                ("minecraft:stone", "minecraft:stone"),
                ("minecraft:dirt", "minecraft:dirt"),
            ] {
                let identifier = Identifier::parse(item_id).expect("valid item id");
                let item = ItemsHost::item_key(&inner, &identifier);
                let block = mod_api::__private::block_key(block_id);
                if let (Some(item), Some(block)) = (item, block) {
                    item_blocks.insert(item, block);
                }
            }
            Self {
                inner,
                item_blocks,
                set_blocks: Vec::new(),
            }
        }

        fn set_block_name(&mut self, pos: [i32; 3], name: &str) {
            self.inner.level.set_block(pos, name);
        }

        fn state_name(&self, pos: [i32; 3]) -> Option<String> {
            let blocks = crate::test_support::installed_blocks()?;
            let level = self.inner.level.level();
            let state = LevelsBackend::level_block_state(&self.inner, level, pos)?;
            blocks.name(state.block()).ok().map(str::to_string)
        }
    }

    impl mod_api::Host for AssemblyHost {
        fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
            use mod_api::__private::game::BackendRefOf;
            Some(mod_api::BackendRef::of(self))
        }
    }

    mod_api::impl_host_areas!(
        AssemblyHost,
        except(block_entities, block_states, config, items, keys, mod_state)
    );

    impl BlockEntitiesHost for AssemblyHost {
        fn block_entity(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockEntityRef> {
            BlockEntitiesHost::block_entity(&self.inner, level, pos)
        }

        fn block_entity_identity(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockEntityRef> {
            BlockEntitiesHost::block_entity(&self.inner, level, pos)
        }
    }

    impl BlockStatesHost for AssemblyHost {
        fn fluid_key(&self, id: &str) -> Option<mod_api::FluidKey> {
            BlockStatesHost::fluid_key(&self.inner, id)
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

        fn block_state_default(&self, block: BlockKey) -> Option<BlockState> {
            let blocks = crate::test_support::installed_blocks()?;
            blocks.of(block, &[]).ok().map(Into::into)
        }

        fn item_block(&self, item: ItemKey) -> Option<BlockKey> {
            self.item_blocks.get(&item).copied()
        }
    }

    impl ConfigHost for AssemblyHost {
        fn dimension(&self) -> &'static str {
            "minecraft:overworld"
        }
    }

    impl ItemsHost for AssemblyHost {
        fn item_key(&self, id: &Identifier) -> Option<ItemKey> {
            ItemsHost::item_key(&self.inner, id)
        }

        fn item_default_component(
            &self,
            item: ItemKey,
            component: &str,
        ) -> Option<mod_api::Tag> {
            ItemsHost::item_default_component(&self.inner, item, component)
        }

        fn max_stack_size(&self, item: ItemKey) -> Option<u32> {
            ItemsHost::max_stack_size(&self.inner, item)
        }

        fn max_damage(&self, item: ItemKey) -> Option<u32> {
            ItemsHost::max_damage(&self.inner, item)
        }
    }

    impl KeysHost for AssemblyHost {
        fn block_key(&self, id: &str) -> Option<BlockKey> {
            mod_api::__private::block_key(id)
        }
    }

    impl ModStateHost for AssemblyHost {
        fn attachments(&mut self) -> &mut dyn mod_api::AttachmentStore {
            &mut self.inner.attachments
        }
    }

    impl mod_api::ServerHost for AssemblyHost {
        fn backend_mut(&mut self) -> Option<mod_api::BackendMutRef<'_>> {
            use mod_api::__private::game::BackendMutRefOf;
            Some(mod_api::BackendMutRef::of(self))
        }
    }

    mod_api::impl_server_host_areas!(AssemblyHost, except(mod_state));

    impl ModStateServerHost for AssemblyHost {
        fn transaction_open(&mut self) -> TransactionSeal {
            self.inner.transaction_open()
        }

        fn transaction_close(&mut self, seal: &TransactionSeal, commit: bool) {
            self.inner.transaction_close(seal, commit);
        }

        fn transaction_lifecycle(&self) -> mod_api::TransactionLifecycle {
            self.inner.transaction_lifecycle()
        }

        fn transaction_current(&self) -> Option<Transaction> {
            self.inner.transaction_current()
        }

        fn transaction_depth(&self, tx: &Transaction) -> Option<u32> {
            self.inner.transaction_depth(tx)
        }
    }

    impl mod_api::Backend for AssemblyHost {}
    mod_api::impl_backend_areas!(
        AssemblyHost,
        except(block_entities, block_states, items, levels)
    );
    impl LevelsClientBackend for AssemblyHost {}

    impl BlockStatesBackend for AssemblyHost {
        fn block_metadata_name(&self, block: BlockKey) -> Result<&str, BlockStateError> {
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
            block: BlockKey,
            properties: &[mod_api::StateConstraint],
        ) -> Result<mod_api::BlockStateRecord, BlockStateError> {
            let blocks =
                crate::test_support::installed_blocks().ok_or(BlockStateError::Unavailable)?;
            blocks.of(block, properties)
        }

        fn block_state_replaceable(&self, state: BlockState) -> Option<bool> {
            let blocks = crate::test_support::installed_blocks()?;
            Some(blocks.name(state.block()).ok()? == "minecraft:air")
        }

        fn block_state_sound(&self, _state: BlockState) -> Option<mod_api::BlockSoundType> {
            None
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

        fn block_states_of(&self, _block: BlockKey) -> Option<mod_api::BlockStateRange> {
            None
        }
    }

    impl BlockEntitiesBackend for AssemblyHost {
        fn block_entity_kind(&self, entity: BlockEntityRef) -> Option<BlockEntityTypeKey> {
            BlockEntitiesBackend::block_entity_kind(&self.inner, entity)
        }

        fn block_entity_data(&self, entity: BlockEntityRef) -> Option<Compound> {
            BlockEntitiesBackend::block_entity_data(&self.inner, entity)
        }
    }

    impl ItemsBackend for AssemblyHost {
        fn container_size(&self, at: BlockSide) -> Option<usize> {
            ItemsBackend::container_size(&self.inner, at)
        }

        fn container_stack(&self, at: BlockSide, slot: usize) -> Option<ItemStack> {
            ItemsBackend::container_stack(&self.inner, at, slot)
        }

        fn container_slot_backing(&self, at: BlockSide, slot: usize) -> Option<StorageSlot> {
            ItemsBackend::container_slot_backing(&self.inner, at, slot)
        }

        fn container_capacity(&self, at: BlockSide, slot: usize, stack: &ItemStack) -> u32 {
            ItemsBackend::container_capacity(&self.inner, at, slot, stack)
        }

        fn container_kind_amount(
            &self,
            at: BlockSide,
            resource: &ItemResource,
        ) -> Option<u64> {
            ItemsBackend::container_kind_amount(&self.inner, at, resource)
        }

        fn container_kind_space(
            &self,
            at: BlockSide,
            resource: &ItemResource,
        ) -> Option<u64> {
            ItemsBackend::container_kind_space(&self.inner, at, resource)
        }

        fn container_listing(
            &self,
            at: BlockSide,
            from: usize,
            limit: usize,
        ) -> Option<Vec<Option<ItemStack>>> {
            ItemsBackend::container_listing(&self.inner, at, from, limit)
        }

        fn item_container_slots(
            &self,
            stack: &ItemStack,
        ) -> Option<Vec<Option<ItemStack>>> {
            ItemsBackend::item_container_slots(&self.inner, stack)
        }
    }

    impl LevelsBackend for AssemblyHost {
        fn level_in_place(&self, level: LevelRef) -> bool {
            LevelsBackend::level_in_place(&self.inner, level)
        }

        fn level_block(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockKey> {
            LevelsBackend::level_block(&self.inner, level, pos)
        }

        fn level_block_state(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockState> {
            LevelsBackend::level_block_state(&self.inner, level, pos)
        }

        fn level_is_loaded(&self, level: LevelRef, _pos: [i32; 3]) -> bool {
            level == self.inner.level.level()
        }

        fn level_game_time(&self, _level: LevelRef) -> Option<i64> {
            Some(0)
        }
    }

    impl mod_api::BackendMut for AssemblyHost {}
    mod_api::impl_backend_mut_areas!(AssemblyHost, except(block_entities, items, levels));

    impl BlockEntitiesBackendMut for AssemblyHost {
        fn block_entity_merge_data(
            &mut self,
            entity: BlockEntityRef,
            data: Compound,
        ) -> Result<bool, BlockEntityError> {
            BlockEntitiesBackendMut::block_entity_merge_data(&mut self.inner, entity, data)
        }

        fn block_entity_replace_data(
            &mut self,
            entity: BlockEntityRef,
            data: Compound,
        ) -> Result<bool, BlockEntityError> {
            BlockEntitiesBackendMut::block_entity_replace_data(&mut self.inner, entity, data)
        }

        fn block_entity_merge_data_quiet(
            &mut self,
            entity: BlockEntityRef,
            data: Compound,
        ) -> Result<bool, BlockEntityError> {
            BlockEntitiesBackendMut::block_entity_merge_data_quiet(
                &mut self.inner,
                entity,
                data,
            )
        }

        fn block_entity_replace_data_quiet(
            &mut self,
            entity: BlockEntityRef,
            data: Compound,
        ) -> Result<bool, BlockEntityError> {
            BlockEntitiesBackendMut::block_entity_replace_data_quiet(
                &mut self.inner,
                entity,
                data,
            )
        }
    }

    impl ItemsBackendMut for AssemblyHost {
        fn container_insert(
            &mut self,
            at: BlockSide,
            slot: usize,
            resource: &ItemResource,
            amount: u32,
            tx: &Transaction,
        ) -> Result<Option<ItemStack>, StackWriteError> {
            ItemsBackendMut::container_insert(&mut self.inner, at, slot, resource, amount, tx)
        }

        fn container_extract(
            &mut self,
            at: BlockSide,
            slot: usize,
            max: u32,
            tx: &Transaction,
        ) -> Option<ItemStack> {
            ItemsBackendMut::container_extract(&mut self.inner, at, slot, max, tx)
        }
    }

    impl LevelsBackendMut for AssemblyHost {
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
            Ok(true)
        }
    }

    #[test]
    fn java_incremental_assembly_scenario_matches_exactly() {
        install_assembly_blocks();
        let mut inner = test_host(&["minecraft:stone", "minecraft:dirt"]);
        let stone_item = ItemsHost::item_key(
            &inner,
            &Identifier::parse("minecraft:stone").expect("stone id"),
        )
        .expect("stone item");

        let controller = [1, 2, 1];
        let targets = [[2, 2, 1], [3, 2, 1], [4, 2, 1]];
        for target in targets {
            inner.level.set_block(target, "minecraft:air");
        }
        let chest_pos = [1, 2, 0];
        inner.level.set_block(chest_pos, "minecraft:chest");
        put_in_container(&mut inner, chest_pos, 1, &[(0, "minecraft:stone", 3)]);

        let mut host = AssemblyHost::new(inner);
        let level = host.inner.level.level();
        let definition = Arc::new(incremental_assembly_definition());

        let mut job = Job::new(
            Arc::clone(&definition),
            controller,
            StructureRotation::None,
            1,
            false,
        );
        let mut result = TickResult::Running;
        let mut previous_placed = 0;
        let mut ticks = 0;
        while ticks < 32 && result == TickResult::Running {
            result = job.tick(&mut host, level, None, 1, 10);
            assert!(
                job.placed - previous_placed <= 1,
                "Assembly job placed more than one block in a single tick"
            );
            previous_placed = job.placed;
            assert_eq!(
                count_item(&host.inner, chest_pos, stone_item),
                3 - job.placed as u32,
                "Assembly job must consume exactly the placed blocks at the end of each tick"
            );
            ticks += 1;
        }
        assert_eq!(
            result,
            TickResult::Complete,
            "Adjacent container assembly did not complete"
        );
        assert_eq!(job.placed, 3);
        for target in targets {
            assert_eq!(
                host.state_name(target).as_deref(),
                Some("minecraft:stone"),
                "Assembly job did not place stone at {target:?}"
            );
        }
        assert_eq!(host.set_blocks.len(), 3);
        assert_eq!(count_item(&host.inner, chest_pos, stone_item), 0);

        host.set_block_name(targets[1], "minecraft:dirt");
        let mut blocked_job = Job::new(
            Arc::clone(&definition),
            controller,
            StructureRotation::None,
            2,
            false,
        );
        let _ = blocked_job.tick(&mut host, level, None, 16, 10);
        assert_eq!(
            blocked_job.blocked_positions,
            vec![targets[1]],
            "Blocked assembly positions were not collected"
        );

        let creative_controller = [1, 2, 5];
        let creative_targets = [[2, 2, 5], [3, 2, 5], [4, 2, 5]];
        for target in creative_targets {
            host.set_block_name(target, "minecraft:air");
        }
        let creative_chest_pos = [1, 2, 4];
        host.set_block_name(creative_chest_pos, "minecraft:chest");
        put_in_container(
            &mut host.inner,
            creative_chest_pos,
            1,
            &[(0, "minecraft:stone", 3)],
        );

        let mut creative_job = Job::new(
            Arc::clone(&definition),
            creative_controller,
            StructureRotation::None,
            3,
            true,
        );
        let mut result = TickResult::Running;
        let mut ticks = 0;
        while ticks < 32 && result == TickResult::Running {
            result = creative_job.tick(&mut host, level, None, 1, 10);
            ticks += 1;
        }
        assert_eq!(
            result,
            TickResult::Complete,
            "Creative assembly did not complete"
        );
        assert_eq!(creative_job.placed, 3);
        assert_eq!(
            count_item(&host.inner, creative_chest_pos, stone_item),
            3,
            "Creative assembly must not consume items"
        );
        for target in creative_targets {
            assert_eq!(
                host.state_name(target).as_deref(),
                Some("minecraft:stone"),
                "Creative assembly did not place stone at {target:?}"
            );
        }
        assert_eq!(host.set_blocks.len(), 6);
    }
}
