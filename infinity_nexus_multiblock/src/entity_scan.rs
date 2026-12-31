//! Escaneamento de entidades da area, insumos de entidade e cache do cliente
//! (Fase 9.9).
//!
//! Porte de `MultiblockRecipeController.areaEntityCounts`, `scanAreaEntities`,
//! `findEntityInputs`, `completeRecipe` (descarte das entidades consumidas) e
//! de `MultiblockScreen`/`MultiblockRecipeController` no cliente
//! (`activeEntityTypes` lido do NBT sincronizado; contagem da area com cache de
//! 10 ticks por `(dimensao, pos)`).
//!
//! O nucleo e' injetavel via [`EntityWorld`] (nos testes, um mundo falso; na
//! producao, [`HostEntityWorld`] sobre `Host` + `LevelRef`). Limitacao
//! documentada do cliente no Horizon: `LivingHost::living` so reconhece o
//! jogador local, entao [`HostEntityWorld::client`] identifica entidades vivas
//! tambem por `entity_type_classification` (tipos de mob) e jogadores pelo tipo
//! `minecraft:player`; tipos sem classificacao de mob (por exemplo, armor
//! stand, que no Java e' `LivingEntity`) podem ficar de fora no cliente. O
//! descarte das entidades consumidas e' enfileirado por
//! [`WorldEntityConsumption`] durante o tick (que roda com `&dyn Host`) e
//! executado depois pelo chamador com `&mut dyn ServerHost`.

use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::{Compound, EntityRef, Host, LevelRef};

use crate::processing::{
    entity_input_area, multiblock_bounds, Aabb, EntityConsumption, EntityWorldContext,
};
use crate::recipe_state::{
    AreaEntityCount, RecipeRuntime, AREA_ENTITY_SCAN_INTERVAL, INITIAL_AREA_ENTITY_SCAN,
};
use crate::recipes::{self, EntityTypeSelector, MultiblockRecipe};

/// Mundo de entidades abstrato usado pelo scan da area e pela busca de
/// insumos de entidade (`findEntityInputs`).
pub trait EntityWorld {
    type Entity: Clone + Eq + std::hash::Hash;

    /// Entidades cujas bounding boxes intersectam `area` (`Level.getEntities`).
    /// `None` quando o mundo/level nao pode ser consultado (handle obsoleto).
    fn entities_in(&self, area: &Aabb) -> Option<Vec<Self::Entity>>;
    /// `Entity.isAlive`.
    fn is_alive(&self, entity: &Self::Entity) -> bool;
    /// `entity instanceof LivingEntity` (no cliente, ver limitacao no modulo).
    fn is_living(&self, entity: &Self::Entity) -> bool;
    /// `entity instanceof Player`.
    fn is_player(&self, entity: &Self::Entity) -> bool;
    /// `BuiltInRegistries.ENTITY_TYPE.getKey(entity.getType())`; `""` quando
    /// nulo/desconhecido.
    fn type_id(&self, entity: &Self::Entity) -> String;
    /// `selector.matches(entity.getType())`.
    fn matches_selector(&self, selector: &EntityTypeSelector, entity: &Self::Entity) -> bool;
}

/// Implementacao de producao sobre `Host` + `LevelRef`. O construtor
/// [`HostEntityWorld::new`] e' o lado servidor (leitura exata de
/// `isAlive`/`LivingEntity`/`Player`); [`HostEntityWorld::client`] e' o lado
/// cliente, com o fallback documentado de `living` por classificacao do tipo.
pub struct HostEntityWorld<'a> {
    host: &'a dyn Host,
    level: LevelRef,
    client: bool,
}

impl<'a> HostEntityWorld<'a> {
    pub fn new(host: &'a dyn Host, level: LevelRef) -> Self {
        Self {
            host,
            level,
            client: false,
        }
    }

    /// Lado cliente: `host.living` so devolve `Some` para o jogador local, entao
    /// `is_living` tambem consulta a classificacao do tipo de entidade
    /// (`EntityType.getCategory`; tipos sem classificacao de mob, como armor
    /// stand, podem nao ser reconhecidos); jogadores sao reconhecidos pelo tipo
    /// `minecraft:player` porque `LivingRef::player` e' so do servidor.
    pub fn client(host: &'a dyn Host, level: LevelRef) -> Self {
        Self {
            host,
            level,
            client: true,
        }
    }

    fn kind_id(&self, entity: EntityRef) -> String {
        entity
            .kind(self.host)
            .map(|kind| kind.id(self.host))
            .unwrap_or_default()
    }
}

impl EntityWorld for HostEntityWorld<'_> {
    type Entity = EntityRef;

    fn entities_in(&self, area: &Aabb) -> Option<Vec<EntityRef>> {
        self.level.entities_in(self.host, area.min, area.max)
    }

    fn is_alive(&self, entity: &EntityRef) -> bool {
        entity.is_alive(self.host) == Some(true)
    }

    fn is_living(&self, entity: &EntityRef) -> bool {
        if self.host.living(*entity).is_some() {
            return true;
        }
        if self.client {
            let kind = self.kind_id(*entity);
            return !kind.is_empty()
                && mod_api::backend_of(self.host)
                    .and_then(|backend| backend.entity_type_classification(&kind))
                    .is_some();
        }
        false
    }

    fn is_player(&self, entity: &EntityRef) -> bool {
        if self
            .host
            .living(*entity)
            .is_some_and(|living| living.player(self.host).is_some())
        {
            return true;
        }
        self.client && self.kind_id(*entity) == "minecraft:player"
    }

    fn type_id(&self, entity: &EntityRef) -> String {
        self.kind_id(*entity)
    }

    fn matches_selector(&self, selector: &EntityTypeSelector, entity: &EntityRef) -> bool {
        let kind = self.kind_id(*entity);
        selector.matches(&kind, |entity_type, tag| {
            self.host.entity_type_in_tag(entity_type, tag)
        })
    }
}

/// `MultiblockRecipeController.scanAreaEntities` sobre um mundo injetado:
/// entidades vivas, `LivingEntity`, nao-jogador; agrupa por id do tipo
/// (`""` para id nulo), soma as contagens e ordena por id (mesma ordem de
/// `List.sort` por `entityTypeId` no Java; `BTreeMap` ordena por bytes, igual
/// para identificadores ASCII).
pub fn scan_area_entities<W: EntityWorld>(world: &W, area: &Aabb) -> Vec<AreaEntityCount> {
    let Some(entities) = world.entities_in(area) else {
        return Vec::new();
    };
    let mut counts: std::collections::BTreeMap<String, i32> = std::collections::BTreeMap::new();
    for entity in &entities {
        if !world.is_alive(entity) || !world.is_living(entity) || world.is_player(entity) {
            continue;
        }
        let type_id = world.type_id(entity);
        let count = counts.entry(type_id).or_insert(0);
        *count = count.wrapping_add(1);
    }
    counts
        .into_iter()
        .map(|(type_id, count)| AreaEntityCount { type_id, count })
        .collect()
}

/// `scanAreaEntities()` do Java com as guardas do controlador: sem level ou
/// sem estrutura formada (`multiblockBounds()` nulo) devolve lista vazia sem
/// tocar no mundo.
pub fn scan_area_entities_in<W: EntityWorld>(
    context: &EntityWorldContext<'_>,
    world: &W,
) -> Vec<AreaEntityCount> {
    if context.level.is_none() {
        return Vec::new();
    }
    let Some(area) = multiblock_bounds(context.formed, context.controller_pos, context.members)
    else {
        return Vec::new();
    };
    scan_area_entities(world, &area)
}

/// Condicao de refresh de `areaEntityCounts()`: `lastAreaEntityScan < 0` forca
/// o primeiro scan; senao exige `gameTime - lastAreaEntityScan >= 10`
/// (subtracao com overflow envolvendo, como `long` no Java).
pub fn should_scan_area_entities(game_time: i64, last_scan: i64) -> bool {
    last_scan < 0
        || game_time.wrapping_sub(last_scan) >= AREA_ENTITY_SCAN_INTERVAL
}

/// `areaEntityCounts()` do Java no runtime do servidor: atualiza
/// `area_entity_counts`/`last_area_entity_scan` quando o intervalo venceu e
/// devolve se houve refresh. Nao toca em outros campos do runtime (`reset` do
/// Java preserva o cache).
pub fn refresh_area_entity_counts<W: EntityWorld>(
    runtime: &mut RecipeRuntime,
    context: &EntityWorldContext<'_>,
    world: &W,
    game_time: i64,
) -> bool {
    if !should_scan_area_entities(game_time, runtime.last_area_entity_scan) {
        return false;
    }
    runtime.last_area_entity_scan = game_time;
    runtime.area_entity_counts = scan_area_entities_in(context, world);
    true
}

/// `areaEntityCounts()` completo: le `gameTime` do level (`0` quando nao ha
/// level, como no Java), aplica o cache de 10 ticks e devolve a lista atual.
pub fn area_entity_counts<'a, W: EntityWorld>(
    runtime: &'a mut RecipeRuntime,
    context: &EntityWorldContext<'_>,
    world: &W,
) -> &'a [AreaEntityCount] {
    let game_time = context
        .level
        .and_then(|level| level.game_time(context.host))
        .unwrap_or(0);
    refresh_area_entity_counts(runtime, context, world, game_time);
    &runtime.area_entity_counts
}

/// `findEntityInputs` + `discard` sobre um mundo injetado. As entidades
/// encontradas ficam enfileiradas em `discarded` ate o chamador executar o
/// descarte com `&mut dyn ServerHost` (fora do bloco imutavel do tick).
pub struct WorldEntityConsumption<'a, W: EntityWorld> {
    context: EntityWorldContext<'a>,
    world: W,
    discarded: Vec<W::Entity>,
}

impl<'a, W: EntityWorld> WorldEntityConsumption<'a, W> {
    pub fn new(context: EntityWorldContext<'a>, world: W) -> Self {
        Self {
            context,
            world,
            discarded: Vec::new(),
        }
    }

    pub fn world(&self) -> &W {
        &self.world
    }

    pub fn discarded(&self) -> &[W::Entity] {
        &self.discarded
    }

    pub fn take_discarded(&mut self) -> Vec<W::Entity> {
        std::mem::take(&mut self.discarded)
    }
}

impl<W: EntityWorld> EntityConsumption for WorldEntityConsumption<'_, W> {
    type Entity = W::Entity;

    fn find_entity_inputs(&mut self, recipe: &MultiblockRecipe) -> Option<Vec<W::Entity>> {
        // Java: receita sem input de entidade devolve lista vazia sem tocar no
        // level; com input, sem serverLevel devolve null.
        if recipe.entity_inputs().next().is_none() {
            return Some(Vec::new());
        }
        if self.context.level.is_none() {
            return None;
        }
        let Self {
            context,
            world,
            discarded,
        } = self;
        let context: &EntityWorldContext<'_> = context;
        let world: &W = world;
        let discarded: &Vec<W::Entity> = discarded;
        recipes::find_entity_inputs(
            recipe,
            |input| {
                let area = entity_input_area(context, &input.spawn)?;
                world.entities_in(&area)
            },
            // Java descarta cada entidade assim que o craft commita; no tick
            // puro o descarte fica na fila, entao entidades ja enfileiradas
            // contam como removidas (`isAlive()` falso) para os proximos
            // crafts/threads do mesmo tick.
            |entity| !discarded.contains(entity) && world.is_alive(entity),
            |selector, entity| world.matches_selector(selector, entity),
        )
    }

    fn discard_entity(&mut self, entity: W::Entity) {
        self.discarded.push(entity);
    }
}

// ---------------------------------------------------------------------------
// Cache do cliente
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct ClientAreaCacheEntry {
    counts: Vec<AreaEntityCount>,
    last_scan: i64,
}

type ClientAreaKey = (String, [i32; 3]);

static CLIENT_AREA_ENTITIES: Mutex<Option<HashMap<ClientAreaKey, ClientAreaCacheEntry>>> =
    Mutex::new(None);

fn with_client_area<R>(
    f: impl FnOnce(&mut HashMap<ClientAreaKey, ClientAreaCacheEntry>) -> R,
) -> R {
    let mut guard = CLIENT_AREA_ENTITIES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    f(map)
}

/// Cache do cliente de `areaEntityCounts()`: um registro por `(dimensao, pos)`
/// com o ultimo `gameTime` do scan e as contagens. Equivale ao scan/cache que o
/// `MultiblockRecipeController` do BE faz no cliente no Java (separado do
/// runtime do servidor porque em singleplayer os dois lados dividem o mesmo
/// processo/wasm). Devolve as contagens atuais (clona o vetor guardado).
pub fn cached_client_area_entity_counts(
    dimension: &str,
    pos: [i32; 3],
    game_time: i64,
    scan: impl FnOnce() -> Vec<AreaEntityCount>,
) -> Vec<AreaEntityCount> {
    let key = (dimension.to_string(), pos);
    let refresh = with_client_area(|map| {
        let entry = map.entry(key.clone()).or_insert_with(|| ClientAreaCacheEntry {
            counts: Vec::new(),
            last_scan: INITIAL_AREA_ENTITY_SCAN,
        });
        should_scan_area_entities(game_time, entry.last_scan)
    });
    if refresh {
        let counts = scan();
        with_client_area(|map| {
            map.insert(
                key,
                ClientAreaCacheEntry {
                    counts: counts.clone(),
                    last_scan: game_time,
                },
            );
        });
        return counts;
    }
    with_client_area(|map| {
        map.get(&key)
            .map(|entry| entry.counts.clone())
            .unwrap_or_default()
    })
}

/// `areaEntityCounts()` no cliente: le `gameTime` do level (`0` sem level) e
/// usa [`HostEntityWorld::client`] para o scan com o cache de 10 ticks.
pub fn client_area_entity_counts(
    host: &dyn Host,
    dimension: &str,
    pos: [i32; 3],
    context: &EntityWorldContext<'_>,
) -> Vec<AreaEntityCount> {
    let game_time = context
        .level
        .and_then(|level| level.game_time(host))
        .unwrap_or(0);
    cached_client_area_entity_counts(dimension, pos, game_time, || match context.level {
        Some(level) => {
            let world = HostEntityWorld::client(host, level);
            scan_area_entities_in(context, &world)
        }
        None => Vec::new(),
    })
}

/// Remove o cache do cliente de um controlador (chunk descarregado/BE
/// removido no cliente).
pub fn reset_client_area_entity_counts(dimension: &str, pos: [i32; 3]) {
    with_client_area(|map| {
        map.remove(&(dimension.to_string(), pos));
    });
}

/// Limpa todo o cache do cliente (troca de mundo/servidor, [`state::clear`]).
pub fn clear_client_area_entity_counts() {
    let mut guard = CLIENT_AREA_ENTITIES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = None;
}

// ---------------------------------------------------------------------------
// Leitura do NBT no cliente
// ---------------------------------------------------------------------------

/// `activeEntityTypes()` apos `load` no cliente: le `ActiveEntities` do NBT
/// sincronizado (`update_tag`/`save` do servidor), normaliza os ids e filtra
/// pelo registro (ids desconhecidos sao descartados), como o `load` do Java.
pub fn client_active_entity_types_from_nbt(
    nbt: &Compound,
    entity_exists: impl Fn(&str) -> bool,
) -> Vec<String> {
    crate::recipe_state::read_active_entity_types(nbt, entity_exists)
}

/// Le `ActiveEntities` do BE em `pos` no level dado (sem chamar
/// `Host::dimension()`; o chamador passa o level/dimensao do contexto).
pub fn active_entity_types_at(host: &dyn Host, level: LevelRef, pos: [i32; 3]) -> Vec<String> {
    let Some(entity) = host.block_entity(level, pos) else {
        return Vec::new();
    };
    let Some(nbt) = entity.data(host) else {
        return Vec::new();
    };
    client_active_entity_types_from_nbt(&nbt, |id| host.entity_type_exists(id))
}

/// `activeEntityTypes()` no cliente: resolve o level pela dimensao do host
/// (padrao de leitura do BE aberto na tela, como `menu::definition_at`).
pub fn client_active_entity_types(host: &dyn Host, pos: [i32; 3]) -> Vec<String> {
    let Some(level) = host.level(host.dimension()) else {
        return Vec::new();
    };
    active_entity_types_at(host, level, pos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, HashSet};

    use mod_api::prelude::{
        BlockEntitiesBackend, BlockEntitiesHost, ConfigHost, EntitiesBackend, EntitiesHost,
        ItemsHost, KeysBackend, LevelsBackend, LevelsClientBackend, LivingBackend,
        LivingClientBackend, LivingHost,
    };
    use mod_api::testing::FakeHost;
    use mod_api::{
        Backend, BackendRef, BlockEntityRef, BlockEntityTypeKey, EntityTypeKey, LivingRef,
        MobCategory, PlayerRef, StructureRotation, Tag, WorldEpoch,
    };

    static CLIENT_CACHE_LOCK: Mutex<()> = Mutex::new(());

    use crate::definitions::types::{
        CapabilityPorts, MultiblockDefinition, MultiblockModel, MultiblockPattern, MultiblockShape,
        MultiblockSounds, MultiblockTextures, MultiblockType, PatternCell,
    };
    use crate::recipe_state::{self, AreaEntityCount, RecipeRuntime, INITIAL_AREA_ENTITY_SCAN};
    use crate::recipes::{EntityIngredient, MultiblockRecipe, RecipeIngredient};

    // -----------------------------------------------------------------------
    // Mundo falso injetavel
    // -----------------------------------------------------------------------

    #[derive(Clone, Debug)]
    struct FakeEntityData {
        id: u32,
        type_id: String,
        alive: bool,
        living: bool,
        player: bool,
    }

    fn mob(id: u32, type_id: &str) -> FakeEntityData {
        FakeEntityData {
            id,
            type_id: type_id.to_string(),
            alive: true,
            living: true,
            player: false,
        }
    }

    fn dead(id: u32, type_id: &str) -> FakeEntityData {
        FakeEntityData {
            alive: false,
            ..mob(id, type_id)
        }
    }

    fn player(id: u32) -> FakeEntityData {
        FakeEntityData {
            player: true,
            ..mob(id, "minecraft:player")
        }
    }

    fn non_living(id: u32, type_id: &str) -> FakeEntityData {
        FakeEntityData {
            living: false,
            ..mob(id, type_id)
        }
    }

    struct FakeWorld {
        entities: Vec<FakeEntityData>,
        queried: RefCell<Vec<Aabb>>,
        unavailable: bool,
        tags: HashMap<String, HashSet<String>>,
    }

    impl FakeWorld {
        fn new(entities: Vec<FakeEntityData>) -> Self {
            Self {
                entities,
                queried: RefCell::new(Vec::new()),
                unavailable: false,
                tags: HashMap::new(),
            }
        }

        fn unavailable() -> Self {
            Self {
                entities: Vec::new(),
                queried: RefCell::new(Vec::new()),
                unavailable: true,
                tags: HashMap::new(),
            }
        }

        fn with_tag(mut self, tag: &str, types: &[&str]) -> Self {
            self.tags.insert(
                tag.to_string(),
                types.iter().map(|value| (*value).to_string()).collect(),
            );
            self
        }

        fn entry(&self, id: u32) -> Option<&FakeEntityData> {
            self.entities.iter().find(|entity| entity.id == id)
        }
    }

    impl EntityWorld for FakeWorld {
        type Entity = u32;

        fn entities_in(&self, area: &Aabb) -> Option<Vec<u32>> {
            self.queried.borrow_mut().push(*area);
            if self.unavailable {
                return None;
            }
            Some(self.entities.iter().map(|entity| entity.id).collect())
        }

        fn is_alive(&self, entity: &u32) -> bool {
            self.entry(*entity).is_some_and(|entry| entry.alive)
        }

        fn is_living(&self, entity: &u32) -> bool {
            self.entry(*entity).is_some_and(|entry| entry.living)
        }

        fn is_player(&self, entity: &u32) -> bool {
            self.entry(*entity).is_some_and(|entry| entry.player)
        }

        fn type_id(&self, entity: &u32) -> String {
            self.entry(*entity)
                .map(|entry| entry.type_id.clone())
                .unwrap_or_default()
        }

        fn matches_selector(&self, selector: &EntityTypeSelector, entity: &u32) -> bool {
            let type_id = self.type_id(entity);
            match selector {
                EntityTypeSelector::Direct(id) => *id == type_id,
                EntityTypeSelector::Tag(tag) => self
                    .tags
                    .get(tag)
                    .is_some_and(|types| types.contains(&type_id)),
            }
        }
    }

    // -----------------------------------------------------------------------
    // Helpers de definicao/contexto/receita
    // -----------------------------------------------------------------------

    fn base_definition() -> MultiblockDefinition {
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
                size_x: 0,
                size_y: 0,
                size_z: 0,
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
            capability_ports: CapabilityPorts::default(),
            resource_configs: std::collections::BTreeMap::new(),
            resource_tanks: std::collections::BTreeMap::new(),
            recipe: None,
        }
    }

    fn definition_with_selector_cell() -> MultiblockDefinition {
        let mut definition = base_definition();
        definition.pattern.cells = vec![PatternCell {
            x: 1,
            y: 2,
            z: 3,
            symbol: 'S',
            matcher: None,
            anchor: false,
        }];
        definition
    }

    const MEMBERS: [[i32; 3]; 1] = [[11, 21, 31]];

    fn test_context<'a>(
        host: &'a dyn Host,
        level: Option<LevelRef>,
        definition: Option<&'a MultiblockDefinition>,
        members: &'a [[i32; 3]],
    ) -> EntityWorldContext<'a> {
        EntityWorldContext {
            host,
            level,
            definition,
            formed: true,
            controller_pos: [10, 20, 30],
            origin: [10, 20, 30],
            rotation: StructureRotation::None,
            members,
        }
    }

    fn entity_input(
        selector: EntityTypeSelector,
        spawn: &str,
        count: i32,
    ) -> EntityIngredient {
        EntityIngredient {
            selector,
            spawn: spawn.to_string(),
            count,
        }
    }

    fn entity_recipe(ingredients: Vec<EntityIngredient>) -> MultiblockRecipe {
        MultiblockRecipe {
            id: "infinity_nexus_multiblock:entity_test".to_string(),
            definition: "infinity_nexus_multiblock:test".to_string(),
            time: 100,
            inputs: ingredients
                .into_iter()
                .map(RecipeIngredient::Entity)
                .collect(),
            outputs: Vec::new(),
            dimensions: Vec::new(),
        }
    }

    // -----------------------------------------------------------------------
    // scanAreaEntities / areaEntityCounts
    // -----------------------------------------------------------------------

    #[test]
    fn scan_area_entities_filters_groups_and_sorts_by_type_id() {
        let world = FakeWorld::new(vec![
            mob(1, "minecraft:zombie"),
            mob(2, "minecraft:zombie"),
            mob(3, "minecraft:pig"),
            dead(4, "minecraft:zombie"),
            non_living(5, "minecraft:item"),
            player(6),
            FakeEntityData {
                id: 7,
                type_id: String::new(),
                alive: true,
                living: true,
                player: false,
            },
            mob(8, "minecraft:cow"),
        ]);
        let area = Aabb::new([0.0, 1.0, 2.0], [3.0, 4.0, 5.0]);
        assert_eq!(
            scan_area_entities(&world, &area),
            vec![
                AreaEntityCount {
                    type_id: String::new(),
                    count: 1,
                },
                AreaEntityCount {
                    type_id: "minecraft:cow".to_string(),
                    count: 1,
                },
                AreaEntityCount {
                    type_id: "minecraft:pig".to_string(),
                    count: 1,
                },
                AreaEntityCount {
                    type_id: "minecraft:zombie".to_string(),
                    count: 2,
                },
            ]
        );
        assert_eq!(world.queried.borrow().as_slice(), &[area]);
    }

    #[test]
    fn scan_area_entities_is_empty_when_world_query_unavailable() {
        let world = FakeWorld::unavailable();
        let area = Aabb::new([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
        assert!(scan_area_entities(&world, &area).is_empty());
        assert_eq!(world.queried.borrow().as_slice(), &[area]);
    }

    #[test]
    fn scan_area_entities_in_guards_level_and_formed_and_uses_inflated_bounds() {
        let definition = base_definition();
        let host = FakeHost::new();
        let level = host.level("minecraft:overworld").expect("fake level");
        let world = FakeWorld::new(vec![mob(1, "minecraft:pig")]);

        let no_level = test_context(&host, None, Some(&definition), &MEMBERS);
        assert!(scan_area_entities_in(&no_level, &world).is_empty());
        assert!(world.queried.borrow().is_empty());

        let unformed = EntityWorldContext {
            formed: false,
            ..test_context(&host, Some(level), Some(&definition), &MEMBERS)
        };
        assert!(scan_area_entities_in(&unformed, &world).is_empty());
        assert!(world.queried.borrow().is_empty());

        let formed = test_context(&host, Some(level), Some(&definition), &MEMBERS);
        assert_eq!(
            scan_area_entities_in(&formed, &world),
            vec![AreaEntityCount {
                type_id: "minecraft:pig".to_string(),
                count: 1,
            }]
        );
        assert_eq!(
            world.queried.borrow().as_slice(),
            &[multiblock_bounds(true, [10, 20, 30], &MEMBERS).expect("bounds")]
        );
    }

    #[test]
    fn should_scan_area_entities_matches_java_interval_and_wrapping() {
        assert!(should_scan_area_entities(0, INITIAL_AREA_ENTITY_SCAN));
        assert!(should_scan_area_entities(0, -1));
        assert!(!should_scan_area_entities(0, 0));
        assert!(!should_scan_area_entities(9, 0));
        assert!(should_scan_area_entities(10, 0));
        assert!(!should_scan_area_entities(5, 10));
        assert_eq!(AREA_ENTITY_SCAN_INTERVAL, 10);
        assert!(!should_scan_area_entities(i64::MIN + 1, i64::MAX - 2));
        assert!(should_scan_area_entities(i64::MIN + 5, i64::MAX - 5));
    }

    #[test]
    fn refresh_area_entity_counts_uses_ten_tick_cache_and_keeps_other_fields() {
        let host = FakeHost::new();
        let level = host.level("minecraft:overworld").expect("fake level");
        let definition = base_definition();
        let context = test_context(&host, Some(level), Some(&definition), &MEMBERS);
        let world = FakeWorld::new(vec![
            mob(1, "minecraft:zombie"),
            mob(2, "minecraft:zombie"),
            mob(3, "minecraft:pig"),
        ]);
        let mut runtime = RecipeRuntime {
            progress: 7,
            active_entity_types: vec!["minecraft:pig".to_string()],
            ..RecipeRuntime::default()
        };

        assert!(refresh_area_entity_counts(
            &mut runtime, &context, &world, 5
        ));
        assert_eq!(runtime.last_area_entity_scan, 5);
        assert_eq!(
            runtime.area_entity_counts,
            vec![
                AreaEntityCount {
                    type_id: "minecraft:pig".to_string(),
                    count: 1,
                },
                AreaEntityCount {
                    type_id: "minecraft:zombie".to_string(),
                    count: 2,
                },
            ]
        );
        assert_eq!(world.queried.borrow().len(), 1);
        assert_eq!(runtime.progress, 7);
        assert_eq!(runtime.active_entity_types, vec!["minecraft:pig".to_string()]);

        // 9 ticks depois (5 -> 14) o cache ainda vale.
        assert!(!refresh_area_entity_counts(
            &mut runtime, &context, &world, 14
        ));
        assert_eq!(runtime.last_area_entity_scan, 5);
        assert_eq!(world.queried.borrow().len(), 1);

        // 10 ticks (5 -> 15) forca novo scan.
        assert!(refresh_area_entity_counts(
            &mut runtime, &context, &world, 15
        ));
        assert_eq!(runtime.last_area_entity_scan, 15);
        assert_eq!(world.queried.borrow().len(), 2);

        // Sem level: o refresh ainda acontece e zera a lista (scan vazio).
        let no_level = test_context(&host, None, Some(&definition), &MEMBERS);
        assert!(refresh_area_entity_counts(
            &mut runtime, &no_level, &world, 25
        ));
        assert_eq!(runtime.last_area_entity_scan, 25);
        assert!(runtime.area_entity_counts.is_empty());
        assert_eq!(world.queried.borrow().len(), 2);
    }

    #[test]
    fn reset_preserves_area_cache_and_snapshot_drops_it() {
        let mut runtime = RecipeRuntime {
            progress: 5,
            max_progress: 100,
            active_recipe_id: Some("infinity_nexus_multiblock:test".to_string()),
            active_threads: 2,
            active_energy_total: 40,
            active_entity_types: vec!["minecraft:pig".to_string()],
            area_entity_counts: vec![AreaEntityCount {
                type_id: "minecraft:pig".to_string(),
                count: 2,
            }],
            last_area_entity_scan: 42,
            cached_info_status: [1, 2, 3],
            last_info_status_game_time: 9,
            ..RecipeRuntime::default()
        };
        assert!(recipe_state::reset(&mut runtime));
        assert_eq!(runtime.progress, 0);
        assert!(runtime.active_entity_types.is_empty());
        assert_eq!(
            runtime.area_entity_counts,
            vec![AreaEntityCount {
                type_id: "minecraft:pig".to_string(),
                count: 2,
            }]
        );
        assert_eq!(runtime.last_area_entity_scan, 42);
        assert_eq!(runtime.cached_info_status, [1, 2, 3]);

        let loaded = RecipeRuntime::from_snapshot(runtime.snapshot());
        assert!(loaded.area_entity_counts.is_empty());
        assert_eq!(loaded.last_area_entity_scan, INITIAL_AREA_ENTITY_SCAN);
    }

    // -----------------------------------------------------------------------
    // findEntityInputs / WorldEntityConsumption
    // -----------------------------------------------------------------------

    #[test]
    fn world_entity_consumption_finds_inputs_by_selector_and_volume_areas() {
        let definition = definition_with_selector_cell();
        let host = FakeHost::new();
        let level = host.level("minecraft:overworld").expect("fake level");
        let context = test_context(&host, Some(level), Some(&definition), &MEMBERS);
        let world = FakeWorld::new(vec![
            mob(1, "minecraft:pig"),
            mob(2, "minecraft:pig"),
            mob(3, "minecraft:cow"),
            dead(4, "minecraft:pig"),
            mob(5, "minecraft:skeleton"),
        ])
        .with_tag("minecraft:skeletons", &["minecraft:skeleton"]);

        let mut consumption = WorldEntityConsumption::new(context, world);
        let recipe = entity_recipe(vec![
            entity_input(
                EntityTypeSelector::Direct("minecraft:pig".to_string()),
                "S",
                2,
            ),
            entity_input(
                EntityTypeSelector::Tag("minecraft:skeletons".to_string()),
                "",
                1,
            ),
        ]);
        assert_eq!(
            consumption.find_entity_inputs(&recipe),
            Some(vec![1, 2, 5])
        );
        assert_eq!(
            consumption.world().queried.borrow().as_slice(),
            &[
                Aabb::new([9.5, 20.0, 31.5], [13.5, 24.0, 35.5]),
                Aabb::new([9.0, 19.0, 29.0], [13.0, 23.0, 33.0]),
            ]
        );
        assert_eq!(consumption.world().type_id(&1), "minecraft:pig");
        assert!(consumption.discarded().is_empty());
    }

    #[test]
    fn world_entity_consumption_guards_level_inputs_and_areas() {
        let definition = definition_with_selector_cell();
        let members = MEMBERS;
        let host = FakeHost::new();
        let level = host.level("minecraft:overworld").expect("fake level");

        // Receita sem inputs de entidade devolve vazio sem tocar no mundo,
        // mesmo sem level.
        let no_level = test_context(&host, None, Some(&definition), &members);
        let mut consumption =
            WorldEntityConsumption::new(no_level, FakeWorld::new(vec![mob(1, "minecraft:pig")]));
        assert_eq!(
            consumption.find_entity_inputs(&entity_recipe(Vec::new())),
            Some(Vec::new())
        );
        assert!(consumption.world().queried.borrow().is_empty());

        // Com input de entidade e sem server level: null, sem consulta.
        let pig = entity_recipe(vec![entity_input(
            EntityTypeSelector::Direct("minecraft:pig".to_string()),
            "S",
            1,
        )]);
        assert_eq!(consumption.find_entity_inputs(&pig), None);
        assert!(consumption.world().queried.borrow().is_empty());

        // Com level: area invalida (spawn que nao resolve) falha sem consultar.
        let context = test_context(&host, Some(level), Some(&definition), &members);
        let mut consumption = WorldEntityConsumption::new(
            context,
            FakeWorld::new(vec![mob(1, "minecraft:pig")]).with_tag("minecraft:skeletons", &[]),
        );
        let invalid_spawn = entity_recipe(vec![entity_input(
            EntityTypeSelector::Direct("minecraft:pig".to_string()),
            "minecraft:stone",
            1,
        )]);
        assert_eq!(consumption.find_entity_inputs(&invalid_spawn), None);
        assert!(consumption.world().queried.borrow().is_empty());

        // Contagem insuficiente (o morto nao conta) falha depois de consultar.
        let two_pigs = entity_recipe(vec![entity_input(
            EntityTypeSelector::Direct("minecraft:pig".to_string()),
            "S",
            2,
        )]);
        let mut consumption = WorldEntityConsumption::new(
            test_context(&host, Some(level), Some(&definition), &members),
            FakeWorld::new(vec![mob(1, "minecraft:pig"), dead(2, "minecraft:pig")]),
        );
        assert_eq!(consumption.find_entity_inputs(&two_pigs), None);
        assert_eq!(consumption.world().queried.borrow().len(), 1);

        // Tag sem membros/configuracao nao casa.
        let skeleton_tag = entity_recipe(vec![entity_input(
            EntityTypeSelector::Tag("minecraft:skeletons".to_string()),
            "",
            1,
        )]);
        assert_eq!(consumption.find_entity_inputs(&skeleton_tag), None);

        // Estrutura nao formada: spawn vazio usa volume e falha sem consultar.
        let unformed = EntityWorldContext {
            formed: false,
            ..test_context(&host, Some(level), Some(&definition), &members)
        };
        let mut consumption = WorldEntityConsumption::new(
            unformed,
            FakeWorld::new(vec![mob(1, "minecraft:pig")]),
        );
        let volume_input = entity_recipe(vec![entity_input(
            EntityTypeSelector::Direct("minecraft:pig".to_string()),
            "",
            1,
        )]);
        assert_eq!(consumption.find_entity_inputs(&volume_input), None);
        assert!(consumption.world().queried.borrow().is_empty());
    }

    #[test]
    fn world_entity_consumption_queues_discards_and_hides_them_within_tick() {
        let definition = definition_with_selector_cell();
        let host = FakeHost::new();
        let level = host.level("minecraft:overworld").expect("fake level");
        let context = test_context(&host, Some(level), Some(&definition), &MEMBERS);
        let world = FakeWorld::new(vec![mob(1, "minecraft:pig"), mob(2, "minecraft:pig")]);
        let mut consumption = WorldEntityConsumption::new(context, world);
        let recipe = entity_recipe(vec![entity_input(
            EntityTypeSelector::Direct("minecraft:pig".to_string()),
            "S",
            1,
        )]);

        assert_eq!(consumption.find_entity_inputs(&recipe), Some(vec![1]));
        consumption.discard_entity(1);
        assert_eq!(consumption.discarded(), &[1]);

        // A entidade ja enfileirada conta como removida no mesmo tick.
        assert_eq!(consumption.find_entity_inputs(&recipe), Some(vec![2]));
        consumption.discard_entity(2);
        assert_eq!(consumption.discarded(), &[1, 2]);
        assert_eq!(consumption.find_entity_inputs(&recipe), None);

        assert_eq!(consumption.take_discarded(), vec![1, 2]);
        assert!(consumption.discarded().is_empty());
        assert!(consumption.take_discarded().is_empty());
        // No teste o mundo falso nao muta; apos executar o descarte a fila
        // deixa de esconder as entidades.
        assert_eq!(consumption.find_entity_inputs(&recipe), Some(vec![1]));
    }

    // -----------------------------------------------------------------------
    // HostEntityWorld / ScanHost (producao sobre Host + LevelRef)
    // -----------------------------------------------------------------------

    const TEST_EPOCH: u64 = 1;

    fn ref_of(id: u32) -> EntityRef {
        EntityRef::new(WorldEpoch::new(TEST_EPOCH), id)
    }

    /// Resolve no thread atual o superconjunto fixo de tipos de entidade que
    /// os testes usam. `FakeHost::resolve_entity_types` instala a tabela no
    /// `TEST_PARTS` do thread; rodar antes de `FakeLevel::entity` garante que
    /// os tipos declarados depois passam pela assertiva do fake.
    fn ensure_test_entity_types() {
        let mut host = FakeHost::new();
        for (index, kind) in [
            "minecraft:zombie",
            "minecraft:pig",
            "minecraft:cow",
            "minecraft:skeleton",
            "minecraft:item",
        ]
        .iter()
        .enumerate()
        {
            host.level.entity(1000 + index as u32, kind);
        }
        host.resolve_entity_types()
            .expect("fixed entity types resolve");
    }

    /// Host de teste que completa o `FakeHost` com os defaults que faltam
    /// (`ConfigHost::dimension`, `entity_type_exists`, `entity_type_in_tag`,
    /// `living_player`, `level_entities_in`, `level_game_time`,
    /// `entity_type_classification`, `entity_is_alive`) e registra as areas
    /// consultadas em `level_entities_in`.
    struct ScanHost {
        inner: FakeHost,
        dimension: &'static str,
        level_dimension: Option<&'static str>,
        known_types: HashSet<String>,
        mob_types: HashSet<String>,
        tags: HashMap<String, HashSet<String>>,
        dead: HashSet<u32>,
        players: HashMap<u32, u128>,
        entities_in: Option<Vec<EntityRef>>,
        queried: RefCell<Vec<([f64; 3], [f64; 3])>>,
        game_time: Cell<Option<i64>>,
    }

    impl ScanHost {
        fn new(inner: FakeHost) -> Self {
            Self {
                inner,
                dimension: "minecraft:overworld",
                level_dimension: Some("minecraft:overworld"),
                known_types: HashSet::new(),
                mob_types: HashSet::new(),
                tags: HashMap::new(),
                dead: HashSet::new(),
                players: HashMap::new(),
                entities_in: Some(Vec::new()),
                queried: RefCell::new(Vec::new()),
                game_time: Cell::new(Some(0)),
            }
        }

        fn with_dimension(mut self, dimension: &'static str) -> Self {
            self.dimension = dimension;
            self.level_dimension = Some(dimension);
            self
        }

        fn with_level_dimension(mut self, dimension: Option<&'static str>) -> Self {
            self.level_dimension = dimension;
            self
        }

        fn with_known_types(mut self, ids: &[&str]) -> Self {
            self.known_types = ids.iter().map(|id| (*id).to_string()).collect();
            self
        }

        fn with_mob_types(mut self, ids: &[&str]) -> Self {
            self.mob_types = ids.iter().map(|id| (*id).to_string()).collect();
            self
        }

        fn with_tag(mut self, tag: &str, types: &[&str]) -> Self {
            self.tags.insert(
                tag.to_string(),
                types.iter().map(|value| (*value).to_string()).collect(),
            );
            self
        }

        fn with_dead(mut self, ids: &[u32]) -> Self {
            self.dead = ids.iter().copied().collect();
            self
        }

        fn with_player(mut self, entity_id: u32, uuid: u128) -> Self {
            self.players.insert(entity_id, uuid);
            self
        }

        fn with_entities_in(mut self, entities: Option<Vec<EntityRef>>) -> Self {
            self.entities_in = entities;
            self
        }

        fn with_game_time(self, game_time: Option<i64>) -> Self {
            self.game_time.set(game_time);
            self
        }
    }

    impl Host for ScanHost {
        fn backend(&self) -> Option<BackendRef<'_>> {
            Some(mod_api::__private::backend_ref(self))
        }
    }

    impl BlockEntitiesHost for ScanHost {
        fn block_entity(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockEntityRef> {
            BlockEntitiesHost::block_entity(&self.inner, level, pos)
        }
    }

    impl EntitiesHost for ScanHost {
        fn level(&self, dimension: &str) -> Option<LevelRef> {
            (self.level_dimension == Some(dimension)).then(|| self.inner.level.level())
        }

        fn entity(&self, id: u32) -> Option<EntityRef> {
            EntitiesHost::entity(&self.inner, id)
        }

        fn entity_type_exists(&self, id: &str) -> bool {
            self.known_types.contains(id)
        }
    }

    impl ItemsHost for ScanHost {
        fn entity_type_in_tag(&self, entity_type: &str, tag: &str) -> bool {
            self.tags
                .get(tag)
                .is_some_and(|types| types.contains(entity_type))
        }
    }

    impl LivingHost for ScanHost {
        fn living(&self, entity: EntityRef) -> Option<LivingRef> {
            LivingHost::living(&self.inner, entity)
        }
    }

    impl ConfigHost for ScanHost {
        fn dimension(&self) -> &'static str {
            self.dimension
        }
    }

    mod_api::impl_host_areas!(
        ScanHost,
        except(block_entities, entities, items, living, config)
    );

    impl Backend for ScanHost {}

    impl BlockEntitiesBackend for ScanHost {
        fn block_entity_kind(&self, entity: BlockEntityRef) -> Option<BlockEntityTypeKey> {
            BlockEntitiesBackend::block_entity_kind(&self.inner, entity)
        }

        fn block_entity_data(&self, entity: BlockEntityRef) -> Option<Compound> {
            BlockEntitiesBackend::block_entity_data(&self.inner, entity)
        }
    }

    impl EntitiesBackend for ScanHost {
        fn entity_kind(&self, entity: EntityRef) -> Option<EntityTypeKey> {
            EntitiesBackend::entity_kind(&self.inner, entity)
        }

        fn entity_is_alive(&self, entity: EntityRef) -> Option<bool> {
            if self.dead.contains(&entity.id()) {
                return Some(false);
            }
            EntitiesHost::entity(&self.inner, entity.id()).map(|_| true)
        }

        fn entity_type_classification(&self, kind: &str) -> Option<MobCategory> {
            self.mob_types
                .contains(kind)
                .then_some(MobCategory::Monster)
        }
    }

    impl KeysBackend for ScanHost {
        fn entity_type_key_id(&self, key: EntityTypeKey) -> String {
            KeysBackend::entity_type_key_id(&self.inner, key)
        }
    }

    impl LivingBackend for ScanHost {
        fn living_player(&self, living: LivingRef) -> Option<PlayerRef> {
            let entity = living.entity();
            let uuid = *self.players.get(&entity.id())?;
            Some(mod_api::__private::game::player_ref(entity, uuid))
        }
    }

    impl LevelsBackend for ScanHost {
        fn level_entities_in(
            &self,
            _level: LevelRef,
            min: [f64; 3],
            max: [f64; 3],
        ) -> Option<Vec<EntityRef>> {
            self.queried.borrow_mut().push((min, max));
            self.entities_in.clone()
        }

        fn level_game_time(&self, _level: LevelRef) -> Option<i64> {
            self.game_time.get()
        }
    }

    impl LivingClientBackend for ScanHost {}
    impl LevelsClientBackend for ScanHost {}

    mod_api::impl_backend_areas!(
        ScanHost,
        except(block_entities, entities, keys, living, levels)
    );

    #[test]
    fn host_entity_world_server_uses_host_queries_and_filters() {
        ensure_test_entity_types();
        let mut inner = FakeHost::new();
        inner.level.entity(1, "minecraft:zombie").living = true;
        inner.level.entity(2, "minecraft:pig").living = true;
        inner.level.entity(3, "minecraft:cow").living = false;
        inner.level.entity(4, "minecraft:skeleton").living = true;
        inner.level.entity(5, "minecraft:item").living = false;
        inner.level.entity(6, "minecraft:player").living = false;
        inner.level.entity(8, "minecraft:skeleton").living = true;
        inner.level.entity(9, "minecraft:zombie").living = true;
        inner.join(7, 7);

        let host = ScanHost::new(inner)
            .with_mob_types(&[
                "minecraft:zombie",
                "minecraft:pig",
                "minecraft:cow",
                "minecraft:skeleton",
            ])
            .with_player(7, 700)
            .with_tag("minecraft:skeletons", &["minecraft:skeleton"])
            .with_dead(&[4])
            .with_entities_in(Some(vec![
                ref_of(1),
                ref_of(2),
                ref_of(3),
                ref_of(4),
                ref_of(5),
                ref_of(6),
                ref_of(7),
                ref_of(8),
                ref_of(9),
                ref_of(99),
            ]));
        let level = host.level("minecraft:overworld").expect("level");
        let world = HostEntityWorld::new(&host, level);

        assert_eq!(world.type_id(&ref_of(1)), "minecraft:zombie");
        assert_eq!(world.type_id(&ref_of(99)), "");
        assert!(world.is_alive(&ref_of(1)));
        assert!(!world.is_alive(&ref_of(4)));
        assert!(!world.is_alive(&ref_of(99)));
        assert!(world.is_living(&ref_of(1)));
        // No servidor nao ha fallback por classificacao: o tipo estar em
        // `mob_types` nao torna `living` uma entidade que o host nao reconhece.
        assert!(!world.is_living(&ref_of(3)));
        assert!(!world.is_living(&ref_of(5)));
        assert!(world.is_living(&ref_of(7)));
        assert!(world.is_player(&ref_of(7)));
        assert!(!world.is_player(&ref_of(6)));
        assert!(!world.is_player(&ref_of(1)));
        assert!(world.matches_selector(
            &EntityTypeSelector::Direct("minecraft:pig".to_string()),
            &ref_of(2)
        ));
        assert!(!world.matches_selector(
            &EntityTypeSelector::Direct("minecraft:cow".to_string()),
            &ref_of(2)
        ));
        assert!(world.matches_selector(
            &EntityTypeSelector::Tag("minecraft:skeletons".to_string()),
            &ref_of(8)
        ));
        assert!(!world.matches_selector(
            &EntityTypeSelector::Tag("minecraft:skeletons".to_string()),
            &ref_of(1)
        ));
        assert!(!world.matches_selector(
            &EntityTypeSelector::Tag("minecraft:missing".to_string()),
            &ref_of(8)
        ));

        let definition = base_definition();
        let context = test_context(&host, Some(level), Some(&definition), &MEMBERS);
        assert_eq!(
            scan_area_entities_in(&context, &world),
            vec![
                AreaEntityCount {
                    type_id: "minecraft:pig".to_string(),
                    count: 1,
                },
                AreaEntityCount {
                    type_id: "minecraft:skeleton".to_string(),
                    count: 1,
                },
                AreaEntityCount {
                    type_id: "minecraft:zombie".to_string(),
                    count: 2,
                },
            ]
        );
        let bounds = multiblock_bounds(true, [10, 20, 30], &MEMBERS).expect("bounds");
        assert_eq!(host.queried.borrow().as_slice(), &[(bounds.min, bounds.max)]);

        // Consulta indisponivel (`level_entities_in` -> None): scan vazio.
        let unavailable = ScanHost::new(FakeHost::new())
            .with_entities_in(None)
            .with_game_time(None);
        let unavailable_level = unavailable.level("minecraft:overworld").expect("level");
        let unavailable_world = HostEntityWorld::new(&unavailable, unavailable_level);
        let area = Aabb::new([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
        assert!(unavailable_world.entities_in(&area).is_none());
        assert!(scan_area_entities(&unavailable_world, &area).is_empty());
        assert_eq!(unavailable.queried.borrow().len(), 2);
    }

    #[test]
    fn host_entity_world_client_uses_classification_and_player_fallback() {
        ensure_test_entity_types();
        let mut inner = FakeHost::new();
        inner.level.entity(1, "minecraft:zombie").living = false;
        inner.level.entity(2, "minecraft:pig").living = false;
        inner.level.entity(3, "minecraft:item").living = false;
        inner.level.entity(4, "minecraft:player").living = false;
        inner.level.entity(7, "minecraft:zombie").living = false;
        inner.join(555, 5);

        let host = ScanHost::new(inner)
            .with_mob_types(&["minecraft:zombie", "minecraft:pig"])
            .with_player(5, 555)
            .with_dead(&[7])
            .with_entities_in(Some(vec![
                ref_of(1),
                ref_of(2),
                ref_of(3),
                ref_of(4),
                ref_of(5),
                ref_of(6),
                ref_of(7),
            ]));
        let level = host.level("minecraft:overworld").expect("level");
        let world = HostEntityWorld::client(&host, level);

        assert!(world.is_living(&ref_of(1)));
        assert!(world.is_living(&ref_of(2)));
        assert!(!world.is_living(&ref_of(3)));
        assert!(world.is_living(&ref_of(5)));
        assert!(!world.is_living(&ref_of(4)));
        assert!(world.is_player(&ref_of(4)));
        assert!(world.is_player(&ref_of(5)));
        assert!(!world.is_player(&ref_of(1)));
        let living = host.living(ref_of(5)).expect("local player is living");
        assert_eq!(living.player(&host).expect("player ref").uuid(), 555);
        assert_eq!(world.type_id(&ref_of(1)), "minecraft:zombie");
        assert_eq!(world.type_id(&ref_of(6)), "");
        assert!(!world.is_alive(&ref_of(6)));
        assert!(!world.is_living(&ref_of(6)));
        assert!(!world.is_player(&ref_of(6)));
        assert!(world.matches_selector(
            &EntityTypeSelector::Direct("minecraft:player".to_string()),
            &ref_of(4)
        ));

        let definition = base_definition();
        let context = test_context(&host, Some(level), Some(&definition), &MEMBERS);
        assert_eq!(
            scan_area_entities_in(&context, &world),
            vec![
                AreaEntityCount {
                    type_id: "minecraft:pig".to_string(),
                    count: 1,
                },
                AreaEntityCount {
                    type_id: "minecraft:zombie".to_string(),
                    count: 1,
                },
            ]
        );
    }

    #[test]
    fn client_active_entity_types_reads_and_filters_nbt() {
        let mut nbt = Compound::new();
        assert!(client_active_entity_types_from_nbt(&nbt, |_| true).is_empty());
        nbt.insert(
            "ActiveEntities".into(),
            Tag::List(vec![
                Tag::String("minecraft:pig".into()),
                Tag::String("zombie".into()),
                Tag::String("minecraft:ghost".into()),
                Tag::String("minecraft:pig".into()),
            ]),
        );
        assert_eq!(
            client_active_entity_types_from_nbt(&nbt, |id| {
                matches!(id, "minecraft:pig" | "minecraft:zombie")
            }),
            vec![
                "minecraft:pig".to_string(),
                "minecraft:zombie".to_string(),
                "minecraft:pig".to_string(),
            ]
        );
        let mut invalid = Compound::new();
        invalid.insert(
            "ActiveEntities".into(),
            Tag::List(vec![Tag::String("minecraft:pig".into()), Tag::Int(1)]),
        );
        assert!(client_active_entity_types_from_nbt(&invalid, |_| true).is_empty());
        let mut wrong_type = Compound::new();
        wrong_type.insert("ActiveEntities".into(), Tag::String("minecraft:pig".into()));
        assert!(client_active_entity_types_from_nbt(&wrong_type, |_| true).is_empty());

        // active_entity_types_at sem BE devolve vazio (sem tocar no backend).
        let fake = FakeHost::new();
        let fake_level = fake.level("minecraft:overworld").expect("fake level");
        assert!(active_entity_types_at(&fake, fake_level, [1, 2, 3]).is_empty());

        // Positivo via ScanHost: le o NBT do BE, normaliza e filtra pelo registro.
        let mut inner = FakeHost::new();
        inner.level.block_entity([4, 5, 6]).data.insert(
            "ActiveEntities".into(),
            Tag::List(vec![
                Tag::String("minecraft:pig".into()),
                Tag::String("minecraft:ghost".into()),
                Tag::String("zombie".into()),
            ]),
        );
        inner.level.block_entity([7, 8, 9]);
        let host = ScanHost::new(inner).with_known_types(&["minecraft:pig", "minecraft:zombie"]);
        let level = host.level("minecraft:overworld").expect("level");
        assert_eq!(
            active_entity_types_at(&host, level, [4, 5, 6]),
            vec!["minecraft:pig".to_string(), "minecraft:zombie".to_string()]
        );
        assert_eq!(
            client_active_entity_types(&host, [4, 5, 6]),
            vec!["minecraft:pig".to_string(), "minecraft:zombie".to_string()]
        );
        assert_eq!(
            active_entity_types_at(&host, level, [10, 11, 12]),
            Vec::<String>::new()
        );
        assert!(active_entity_types_at(&host, level, [7, 8, 9]).is_empty());
        assert!(client_active_entity_types(&host, [7, 8, 9]).is_empty());

        // Dimensao sem level carregado: vazio.
        let missing = ScanHost::new(FakeHost::new()).with_level_dimension(None);
        assert!(client_active_entity_types(&missing, [4, 5, 6]).is_empty());
    }

    // -----------------------------------------------------------------------
    // Cache do cliente e areaEntityCounts com gameTime do level
    // -----------------------------------------------------------------------

    fn lock_client_cache() -> std::sync::MutexGuard<'static, ()> {
        CLIENT_CACHE_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn cached_client_area_entity_counts_refreshes_every_ten_ticks_per_key() {
        let _guard = lock_client_cache();
        clear_client_area_entity_counts();

        let calls = Cell::new(0);
        let pos = [1, 2, 3];
        let first = cached_client_area_entity_counts("minecraft:overworld", pos, 0, || {
            calls.set(calls.get() + 1);
            vec![AreaEntityCount {
                type_id: "minecraft:pig".to_string(),
                count: 1,
            }]
        });
        assert_eq!(calls.get(), 1);
        assert_eq!(
            first,
            vec![AreaEntityCount {
                type_id: "minecraft:pig".to_string(),
                count: 1,
            }]
        );

        let cached = cached_client_area_entity_counts("minecraft:overworld", pos, 9, || {
            panic!("scan dentro do cache de 10 ticks")
        });
        assert_eq!(cached, first);
        assert_eq!(calls.get(), 1);

        let refreshed = cached_client_area_entity_counts("minecraft:overworld", pos, 10, || {
            calls.set(calls.get() + 1);
            vec![AreaEntityCount {
                type_id: "minecraft:cow".to_string(),
                count: 2,
            }]
        });
        assert_eq!(calls.get(), 2);
        assert_eq!(
            refreshed,
            vec![AreaEntityCount {
                type_id: "minecraft:cow".to_string(),
                count: 2,
            }]
        );

        let other_dimension =
            cached_client_area_entity_counts("minecraft:the_nether", pos, 10, || {
                calls.set(calls.get() + 1);
                vec![AreaEntityCount {
                    type_id: "minecraft:zombie".to_string(),
                    count: 3,
                }]
            });
        assert_eq!(calls.get(), 3);
        assert_eq!(
            other_dimension,
            vec![AreaEntityCount {
                type_id: "minecraft:zombie".to_string(),
                count: 3,
            }]
        );

        let other_pos =
            cached_client_area_entity_counts("minecraft:overworld", [4, 5, 6], 10, || {
                calls.set(calls.get() + 1);
                vec![AreaEntityCount {
                    type_id: "minecraft:sheep".to_string(),
                    count: 1,
                }]
            });
        assert_eq!(calls.get(), 4);
        assert_eq!(
            other_pos,
            vec![AreaEntityCount {
                type_id: "minecraft:sheep".to_string(),
                count: 1,
            }]
        );
        // Chaves distintas ficam em cache independentemente.
        assert_eq!(
            cached_client_area_entity_counts("minecraft:the_nether", pos, 19, || panic!(
                "scan inesperado"
            )),
            other_dimension
        );
        assert_eq!(
            cached_client_area_entity_counts("minecraft:overworld", pos, 19, || panic!(
                "scan inesperado"
            )),
            refreshed
        );

        reset_client_area_entity_counts("minecraft:overworld", pos);
        let after_reset =
            cached_client_area_entity_counts("minecraft:overworld", pos, 11, || {
                calls.set(calls.get() + 1);
                vec![AreaEntityCount {
                    type_id: "minecraft:pig".to_string(),
                    count: 9,
                }]
            });
        assert_eq!(calls.get(), 5);
        assert_eq!(
            after_reset,
            vec![AreaEntityCount {
                type_id: "minecraft:pig".to_string(),
                count: 9,
            }]
        );
        assert_eq!(
            cached_client_area_entity_counts("minecraft:the_nether", pos, 11, || panic!(
                "scan inesperado"
            )),
            other_dimension
        );

        clear_client_area_entity_counts();
        let after_clear = cached_client_area_entity_counts("minecraft:the_nether", pos, 11, || {
            calls.set(calls.get() + 1);
            vec![AreaEntityCount {
                type_id: "minecraft:item".to_string(),
                count: 1,
            }]
        });
        assert_eq!(calls.get(), 6);
        assert_eq!(
            after_clear,
            vec![AreaEntityCount {
                type_id: "minecraft:item".to_string(),
                count: 1,
            }]
        );
    }

    #[test]
    fn client_area_entity_counts_caches_scans_and_handles_no_level() {
        let _guard = lock_client_cache();
        clear_client_area_entity_counts();
        ensure_test_entity_types();

        let no_level_host = ScanHost::new(FakeHost::new());
        let no_level_context = test_context(&no_level_host, None, None, &[]);
        let empty = client_area_entity_counts(
            &no_level_host,
            "minecraft:overworld",
            [21, 22, 23],
            &no_level_context,
        );
        assert!(empty.is_empty());
        // Sem level, gameTime = 0 e o cache fica gravado com last_scan = 0.
        assert!(cached_client_area_entity_counts(
            "minecraft:overworld",
            [21, 22, 23],
            0,
            || panic!("scan inesperado"),
        )
        .is_empty());
        assert!(no_level_host.queried.borrow().is_empty());

        let mut inner = FakeHost::new();
        inner.level.entity(1, "minecraft:zombie").living = false;
        inner.level.entity(2, "minecraft:zombie").living = false;
        inner.level.entity(3, "minecraft:item").living = false;
        let host = ScanHost::new(inner)
            .with_mob_types(&["minecraft:zombie"])
            .with_entities_in(Some(vec![ref_of(1), ref_of(2), ref_of(3)]))
            .with_game_time(Some(42));
        let definition = base_definition();
        let level = host.level("minecraft:overworld").expect("level");
        let context = test_context(&host, Some(level), Some(&definition), &MEMBERS);
        let pos = [31, 32, 33];
        let counts = client_area_entity_counts(&host, "minecraft:overworld", pos, &context);
        assert_eq!(
            counts,
            vec![AreaEntityCount {
                type_id: "minecraft:zombie".to_string(),
                count: 2,
            }]
        );
        assert_eq!(host.queried.borrow().len(), 1);

        // Dentro de 10 ticks nao reescaneia (mesmo mudando o game time).
        host.game_time.set(Some(51));
        let cached = client_area_entity_counts(&host, "minecraft:overworld", pos, &context);
        assert_eq!(cached, counts);
        assert_eq!(host.queried.borrow().len(), 1);

        // Em 10 ticks reescaneia.
        host.game_time.set(Some(52));
        let rescanned = client_area_entity_counts(&host, "minecraft:overworld", pos, &context);
        assert_eq!(rescanned, counts);
        assert_eq!(host.queried.borrow().len(), 2);
    }

    #[test]
    fn area_entity_counts_reads_level_game_time_and_falls_back() {
        ensure_test_entity_types();
        let mut inner = FakeHost::new();
        inner.level.entity(1, "minecraft:pig").living = true;
        let host = ScanHost::new(inner)
            .with_entities_in(Some(vec![ref_of(1)]))
            .with_game_time(Some(42));
        let definition = base_definition();
        let level = host.level("minecraft:overworld").expect("level");
        let context = test_context(&host, Some(level), Some(&definition), &MEMBERS);
        let world = HostEntityWorld::new(&host, level);
        let mut runtime = RecipeRuntime::default();
        assert_eq!(runtime.last_area_entity_scan, INITIAL_AREA_ENTITY_SCAN);

        let counts = area_entity_counts(&mut runtime, &context, &world).to_vec();
        assert_eq!(
            counts,
            vec![AreaEntityCount {
                type_id: "minecraft:pig".to_string(),
                count: 1,
            }]
        );
        assert_eq!(runtime.last_area_entity_scan, 42);
        assert_eq!(host.queried.borrow().len(), 1);

        host.game_time.set(Some(51));
        let cached = area_entity_counts(&mut runtime, &context, &world).to_vec();
        assert_eq!(cached, counts);
        assert_eq!(runtime.last_area_entity_scan, 42);
        assert_eq!(host.queried.borrow().len(), 1);

        host.game_time.set(Some(52));
        let refreshed = area_entity_counts(&mut runtime, &context, &world).to_vec();
        assert_eq!(refreshed.len(), 1);
        assert_eq!(runtime.last_area_entity_scan, 52);
        assert_eq!(host.queried.borrow().len(), 2);

        // Level presente mas gameTime indisponivel: fallback 0.
        let no_time_host = ScanHost::new(FakeHost::new())
            .with_entities_in(Some(Vec::new()))
            .with_game_time(None);
        let no_time_level = no_time_host.level("minecraft:overworld").expect("level");
        let no_time_context = test_context(
            &no_time_host,
            Some(no_time_level),
            Some(&definition),
            &MEMBERS,
        );
        let no_time_world = HostEntityWorld::new(&no_time_host, no_time_level);
        let mut no_time_runtime = RecipeRuntime::default();
        let no_time_counts =
            area_entity_counts(&mut no_time_runtime, &no_time_context, &no_time_world).to_vec();
        assert!(no_time_counts.is_empty());
        assert_eq!(no_time_runtime.last_area_entity_scan, 0);
        assert_eq!(no_time_host.queried.borrow().len(), 1);

        // Sem level no contexto: nao consulta o mundo, zera contagens e last = 0.
        let no_level_host = ScanHost::new(FakeHost::new()).with_game_time(Some(99));
        let no_level_ref = no_level_host.level("minecraft:overworld").expect("level");
        let no_level_context = test_context(&no_level_host, None, Some(&definition), &MEMBERS);
        let no_level_world = HostEntityWorld::new(&no_level_host, no_level_ref);
        let mut no_level_runtime = RecipeRuntime::default();
        let no_level_counts =
            area_entity_counts(&mut no_level_runtime, &no_level_context, &no_level_world).to_vec();
        assert!(no_level_counts.is_empty());
        assert_eq!(no_level_runtime.last_area_entity_scan, 0);
        assert!(no_level_host.queried.borrow().is_empty());
    }

    #[test]
    fn world_entity_consumption_over_host_entity_world_selects_and_queues() {
        ensure_test_entity_types();
        let mut inner = FakeHost::new();
        inner.level.entity(1, "minecraft:pig").living = true;
        inner.level.entity(2, "minecraft:pig").living = true;
        inner.level.entity(3, "minecraft:pig").living = true;
        inner.level.entity(4, "minecraft:skeleton").living = true;
        let host = ScanHost::new(inner)
            .with_tag("minecraft:skeletons", &["minecraft:skeleton"])
            .with_dead(&[2])
            .with_entities_in(Some(vec![
                ref_of(1),
                ref_of(2),
                ref_of(3),
                ref_of(4),
            ]));
        let definition = definition_with_selector_cell();
        let level = host.level("minecraft:overworld").expect("level");
        let context = test_context(&host, Some(level), Some(&definition), &MEMBERS);
        let world = HostEntityWorld::new(&host, level);
        let mut consumption = WorldEntityConsumption::new(context, world);
        let recipe = entity_recipe(vec![
            entity_input(
                EntityTypeSelector::Direct("minecraft:pig".to_string()),
                "S",
                2,
            ),
            entity_input(
                EntityTypeSelector::Tag("minecraft:skeletons".to_string()),
                "",
                1,
            ),
        ]);

        let found = consumption
            .find_entity_inputs(&recipe)
            .expect("entity inputs found");
        assert_eq!(found, vec![ref_of(1), ref_of(3), ref_of(4)]);
        let spawn = Aabb::new([9.5, 20.0, 31.5], [13.5, 24.0, 35.5]);
        let volume = Aabb::new([9.0, 19.0, 29.0], [13.0, 23.0, 33.0]);
        assert_eq!(
            host.queried.borrow().as_slice(),
            &[(spawn.min, spawn.max), (volume.min, volume.max)]
        );

        for entity in &found {
            consumption.discard_entity(*entity);
        }
        assert_eq!(consumption.discarded(), &[ref_of(1), ref_of(3), ref_of(4)]);

        let one_pig = entity_recipe(vec![entity_input(
            EntityTypeSelector::Direct("minecraft:pig".to_string()),
            "S",
            1,
        )]);
        // Dentro do mesmo tick as entidades ja enfileiradas nao podem ser
        // reutilizadas: sobram so a morta (2) e a esqueleto (4).
        assert_eq!(consumption.find_entity_inputs(&one_pig), None);
        assert_eq!(
            consumption.take_discarded(),
            vec![ref_of(1), ref_of(3), ref_of(4)]
        );
        // Executado o descarte (fora do tick), o mundo falso ainda nao mudou;
        // a fila vazia volta a enxergar a entidade 1.
        assert_eq!(
            consumption.find_entity_inputs(&one_pig),
            Some(vec![ref_of(1)])
        );
    }
}
