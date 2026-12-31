//! Porte de `MultiblockCapabilityController.java` (Fase 9.18).
//!
//! Calcula e cacheia no `state::Runtime` as portas de item/energia/fluido e de
//! recursos da estrutura formada, com os tanques permitidos por porta:
//!
//! - `update`: percorre as celulas do pattern uma unica vez (cada celula vira
//!   no maximo uma porta de cada tipo), aplicando a rotacao ao offset e
//!   consultando `CapabilityPorts::allows`, `FluidTank::allows_port` e
//!   `MultiblockResourceStorage::allows_port`;
//! - `allows`/`allows_resource`: quando a estrutura nao esta formada, o
//!   controlador responde pelo proprio bloco desde que aquele tipo/kind nao
//!   tenha portas definidas na definicao (comportamento do Java);
//! - `snapshot`/`changed_from`: copia imutavel para o `validate` comparar e
//!   decidir a invalidacao de capabilities;
//! - `invalidation_positions`/`changed_invalidation_positions`: posicoes que o
//!   `validate`/`invalidate`/`configure` do Java mandavam para
//!   `level.invalidateCapabilities(pos)` (aplicacao no Horizon na 9.19, via
//!   fila de invalidacoes do runtime).
//!
//! Adaptacoes documentadas:
//! - conjuntos/mapas usam `BTreeSet`/`BTreeMap` (ordem deterministica) no lugar
//!   de `HashSet`/`LinkedHashMap`/`Map.copyOf`; a semantica de igualdade e'
//!   a mesma (conjuntos sem ordem, listas de indices de tanque com ordem);
//! - indices de tanque sao `usize` (o Java usa `Integer`/`List<Integer>`);
//! - `BlockQuery::block_state` devolve `Option`: uma celula sem estado de
//!   bloco disponivel e' ignorada (o `Level.getBlockState` do Java devolveria
//!   ar); quando `matched` e' verdadeiro a validacao ja leu os mesmos estados,
//!   entao na pratica todas as celulas tem estado;
//! - `invalidation_positions` devolve um conjunto ordenado (`BTreeSet`) em
//!   vez do `HashSet` do Java: a semantica e' a mesma (cada posicao
//!   invalidada uma unica vez).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use mod_api::StructureRotation;

use crate::definitions::types::{
    rotate_offset, MultiblockDefinition,
};
use crate::query::BlockQuery;
use crate::storage::MultiblockResourceStorage;

pub type Pos = [i32; 3];

/// `CapabilityPorts.CapabilityType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CapabilityType {
    Item,
    Energy,
    Fluid,
}

impl CapabilityType {
    /// Chave usada em `CapabilityPorts::{is_defined, allows}`.
    pub fn key(self) -> &'static str {
        match self {
            Self::Item => "item",
            Self::Energy => "energy",
            Self::Fluid => "fluid",
        }
    }
}

/// Estado de portas/tanques do `MultiblockCapabilityController` (campos do
/// Java + snapshot). `Default` = `clear()`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CapabilityState {
    item_ports: BTreeSet<Pos>,
    energy_ports: BTreeSet<Pos>,
    fluid_ports: BTreeSet<Pos>,
    fluid_port_tanks: BTreeMap<Pos, Vec<usize>>,
    resource_ports: BTreeMap<String, BTreeSet<Pos>>,
    resource_port_tanks: BTreeMap<String, BTreeMap<Pos, Vec<usize>>>,
}

/// `MultiblockCapabilityController.Snapshot`: como `update` substitui todas as
/// colecoes por novas, um clone do estado e' um snapshot imutavel.
pub type CapabilitySnapshot = CapabilityState;

static EMPTY_PORTS: LazyLock<BTreeSet<Pos>> = LazyLock::new(BTreeSet::new);

impl CapabilityState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn item_ports(&self) -> &BTreeSet<Pos> {
        &self.item_ports
    }

    pub fn energy_ports(&self) -> &BTreeSet<Pos> {
        &self.energy_ports
    }

    pub fn fluid_ports(&self) -> &BTreeSet<Pos> {
        &self.fluid_ports
    }

    pub fn fluid_port_tanks(&self) -> &BTreeMap<Pos, Vec<usize>> {
        &self.fluid_port_tanks
    }

    pub fn resource_ports(&self) -> &BTreeMap<String, BTreeSet<Pos>> {
        &self.resource_ports
    }

    pub fn resource_port_tanks(&self) -> &BTreeMap<String, BTreeMap<Pos, Vec<usize>>> {
        &self.resource_port_tanks
    }

    /// `resourcePorts(kind)`: conjunto de portas daquele kind (vazio se o
    /// kind nao esta no mapa).
    pub fn resource_ports_for(&self, kind: &str) -> &BTreeSet<Pos> {
        self.resource_ports.get(kind).unwrap_or(&EMPTY_PORTS)
    }

    /// `resourcePortTanks(kind, pos)`: `None` quando nao ha kind ou porta.
    pub fn resource_port_tanks_for(&self, kind: &str, pos: Pos) -> Option<&[usize]> {
        self.resource_port_tanks
            .get(kind)
            .and_then(|by_port| by_port.get(&pos))
            .map(Vec::as_slice)
    }

    /// Preenche portas/tanques diretamente nos testes dos providers (9.19)
    /// sem precisar de `BlockState`/`BlockQuery` reais.
    #[cfg(test)]
    pub(crate) fn set_ports_for_test(
        &mut self,
        item: impl IntoIterator<Item = Pos>,
        energy: impl IntoIterator<Item = Pos>,
        fluid: impl IntoIterator<Item = Pos>,
        fluid_tanks: impl IntoIterator<Item = (Pos, Vec<usize>)>,
    ) {
        self.item_ports = item.into_iter().collect();
        self.energy_ports = energy.into_iter().collect();
        self.fluid_ports = fluid.into_iter().collect();
        self.fluid_port_tanks = fluid_tanks.into_iter().collect();
    }

    /// `allows(pos, type)`. `None` em `definition` equivale ao
    /// `definition() == null` do Java.
    pub fn allows(
        &self,
        definition: Option<&MultiblockDefinition>,
        formed: bool,
        controller_pos: Pos,
        pos: Pos,
        port_type: CapabilityType,
    ) -> bool {
        let Some(definition) = definition else {
            return false;
        };
        if !formed {
            return controller_pos == pos
                && !definition
                    .capability_ports
                    .is_defined(port_type.key());
        }
        match port_type {
            CapabilityType::Item => self.item_ports.contains(&pos),
            CapabilityType::Energy => self.energy_ports.contains(&pos),
            CapabilityType::Fluid => self.fluid_ports.contains(&pos),
        }
    }

    /// `allowsResource(pos, kind)`: exige a definicao e o kind em
    /// `resourceTanks`; sem formar, so o proprio controlador e sem portas
    /// definidas para o kind.
    pub fn allows_resource(
        &self,
        definition: Option<&MultiblockDefinition>,
        formed: bool,
        controller_pos: Pos,
        pos: Pos,
        kind: &str,
    ) -> bool {
        let Some(definition) = definition else {
            return false;
        };
        if !definition.resource_tanks.contains_key(kind) {
            return false;
        }
        if !formed {
            return controller_pos == pos
                && !definition.capability_ports.is_defined(kind);
        }
        self.resource_ports_for(kind).contains(&pos)
    }

    /// `MultiblockCapabilityController.update`: recalcula todas as portas e
    /// mapas de tanques. Com `matched == false`, tudo fica vazio (inclusive
    /// `resource_ports`, que no Java vira `Map.of()`).
    pub fn update(
        &mut self,
        query: &dyn BlockQuery,
        definition: &MultiblockDefinition,
        new_origin: Pos,
        new_rotation: StructureRotation,
        matched: bool,
        resource_storages: &BTreeMap<String, MultiblockResourceStorage>,
    ) {
        let mut items = BTreeSet::new();
        let mut energy = BTreeSet::new();
        let mut fluids = BTreeSet::new();
        let mut fluid_tanks_by_port = BTreeMap::new();
        let mut next_resource_ports: BTreeMap<String, BTreeSet<Pos>> = BTreeMap::new();
        let mut resource_tanks_by_port: BTreeMap<String, BTreeMap<Pos, Vec<usize>>> =
            BTreeMap::new();

        if matched {
            let ports = &definition.capability_ports;
            let tanks = &definition.fluid_tanks;
            let resource_kinds: Vec<String> = definition
                .resource_kinds()
                .into_iter()
                .map(str::to_string)
                .collect();
            for kind in &resource_kinds {
                next_resource_ports.insert(kind.clone(), BTreeSet::new());
                resource_tanks_by_port.insert(kind.clone(), BTreeMap::new());
            }
            for cell in &definition.pattern.cells {
                let offset = rotate_offset([cell.x, cell.y, cell.z], new_rotation);
                let pos = [
                    new_origin[0] + offset[0],
                    new_origin[1] + offset[1],
                    new_origin[2] + offset[2],
                ];
                let Some(state) = query.block_state(pos) else {
                    continue;
                };
                if ports.allows("item", query, cell.symbol, state, new_rotation) {
                    items.insert(pos);
                }
                if ports.allows("energy", query, cell.symbol, state, new_rotation) {
                    energy.insert(pos);
                }
                if ports.allows("fluid", query, cell.symbol, state, new_rotation) {
                    fluids.insert(pos);
                    let mut allowed = Vec::with_capacity(tanks.len());
                    for (index, tank) in tanks.iter().enumerate() {
                        if tank.allows_port(query, cell.symbol, state, new_rotation) {
                            allowed.push(index);
                        }
                    }
                    fluid_tanks_by_port.insert(pos, allowed);
                }
                for kind in &resource_kinds {
                    let Some(storage) = resource_storages.get(kind) else {
                        continue;
                    };
                    if !ports.allows(kind, query, cell.symbol, state, new_rotation) {
                        continue;
                    }
                    if let Some(kind_ports) = next_resource_ports.get_mut(kind) {
                        kind_ports.insert(pos);
                    }
                    let mut allowed = Vec::with_capacity(storage.size());
                    for index in 0..storage.size() {
                        if storage.allows_port(index, query, cell.symbol, state, new_rotation) {
                            allowed.push(index);
                        }
                    }
                    if let Some(by_port) = resource_tanks_by_port.get_mut(kind) {
                        by_port.insert(pos, allowed);
                    }
                }
            }
        }

        self.item_ports = items;
        self.energy_ports = energy;
        self.fluid_ports = fluids;
        self.fluid_port_tanks = fluid_tanks_by_port;
        self.resource_ports = next_resource_ports;
        self.resource_port_tanks = resource_tanks_by_port;
    }

    /// `MultiblockCapabilityController.clear`.
    pub fn clear(&mut self) {
        self.item_ports.clear();
        self.energy_ports.clear();
        self.fluid_ports.clear();
        self.fluid_port_tanks.clear();
        self.resource_ports.clear();
        self.resource_port_tanks.clear();
    }

    /// `MultiblockCapabilityController.snapshot`.
    pub fn snapshot(&self) -> CapabilitySnapshot {
        self.clone()
    }

    /// `MultiblockCapabilityController.changedFrom(previous)`.
    pub fn changed_from(&self, previous: &CapabilitySnapshot) -> bool {
        self != previous
    }

    /// `MultiblockCapabilityController.invalidate(level, controllerPos)`:
    /// posicoes a invalidar com o estado ATUAL = controlador + portas de
    /// item/energia/fluido + portas de recurso + chaves dos mapas de tanques
    /// de recurso.
    pub fn invalidation_positions(&self, controller_pos: Pos) -> BTreeSet<Pos> {
        let mut positions = BTreeSet::new();
        positions.insert(controller_pos);
        positions.extend(self.item_ports.iter().copied());
        positions.extend(self.energy_ports.iter().copied());
        positions.extend(self.fluid_ports.iter().copied());
        for ports in self.resource_ports.values() {
            positions.extend(ports.iter().copied());
        }
        for by_port in self.resource_port_tanks.values() {
            positions.extend(by_port.keys().copied());
        }
        positions
    }

    /// Validacao (`MultiblockStructureController.validate`) quando
    /// `changedFrom(previous)`: uniao das portas/tanques antigos e novos.
    /// O controlador em si nao entra nesta uniao no Java.
    pub fn changed_invalidation_positions(
        &self,
        previous: &CapabilitySnapshot,
    ) -> BTreeSet<Pos> {
        let mut positions = BTreeSet::new();
        for snapshot in [previous, self] {
            positions.extend(snapshot.item_ports.iter().copied());
            positions.extend(snapshot.energy_ports.iter().copied());
            positions.extend(snapshot.fluid_ports.iter().copied());
            positions.extend(snapshot.fluid_port_tanks.keys().copied());
            for ports in snapshot.resource_ports.values() {
                positions.extend(ports.iter().copied());
            }
            for by_port in snapshot.resource_port_tanks.values() {
                positions.extend(by_port.keys().copied());
            }
        }
        positions
    }
}

/// `MultiblockStructureController.invalidate`: `previousMembers` =
/// `owner.members` seguido dos membros do saved data que ainda nao estao na
/// lista; o controlador entra no fim se nao estiver presente. A ordem e'
/// preservada (o Java usa `ArrayList`).
pub fn removal_invalidation_positions(
    owner_members: &[Pos],
    saved_members: &[Pos],
    controller_pos: Pos,
) -> Vec<Pos> {
    let mut positions: Vec<Pos> = owner_members.to_vec();
    for member in saved_members {
        if !positions.contains(member) {
            positions.push(*member);
        }
    }
    if !positions.contains(&controller_pos) {
        positions.push(controller_pos);
    }
    positions
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use mod_api::{BlockKey, BlockState, StructureRotation};

    use super::*;
    use crate::definitions::types::{
        BlockMatcher, CapabilityPorts, FluidTank, MatcherKind, MultiblockModel, MultiblockPattern,
        MultiblockShape, MultiblockSounds, MultiblockTextures, MultiblockType, PatternCell,
        PortSelector, ResourceTankInfo,
    };
    use crate::storage::{MultiblockResourceStorage, ResourceTankConfig};

    /// `BlockState` real sem host (mesmo fixture de `structure.rs`).
    fn test_block_state() -> BlockState {
        use horizon_mod_runtime::block_definitions::BlockDefinition;
        let mut input = mod_api::__private::parts_installation::InstalledInput::default();
        input
            .registry_keys
            .blocks
            .request("infinity_nexus_multiblock", "minecraft:stone")
            .expect("request test block");
        mod_api::__private::parts_installation::install(input);
        let definition = |_: &str| {
            BlockDefinition::new(&[&Default::default()], 0)
                .map_err(|error| format!("{error:?}"))
        };
        mod_api::__private::resolve_block_keys(["minecraft:stone"], definition)
            .expect("resolve test block");
        let block = mod_api::__private::block_key("minecraft:stone").expect("stone key");
        mod_api::BlockStateRecord::new(block, 0).into()
    }

    struct TestQuery {
        dimension: String,
        state: BlockState,
        block_name: String,
        in_tag: bool,
        missing: std::collections::HashSet<Pos>,
    }

    impl TestQuery {
        fn new(block_name: &str) -> Self {
            Self {
                dimension: "minecraft:overworld".to_string(),
                state: test_block_state(),
                block_name: block_name.to_string(),
                in_tag: block_name == "minecraft:stone",
                missing: std::collections::HashSet::new(),
            }
        }

        fn with_missing(mut self, pos: Pos) -> Self {
            self.missing.insert(pos);
            self
        }
    }

    impl BlockQuery for TestQuery {
        fn block_state(&self, pos: Pos) -> Option<BlockState> {
            if self.missing.contains(&pos) {
                None
            } else {
                Some(self.state)
            }
        }

        fn block_state_id(&self, _name: &str) -> Option<BlockState> {
            Some(self.state)
        }

        fn block_state_default(&self, _block: BlockKey) -> Option<BlockState> {
            Some(self.state)
        }

        fn block_in_tag(&self, _block: BlockKey, _tag: &str) -> Option<bool> {
            Some(self.in_tag)
        }

        fn block_name(&self, _block: BlockKey) -> Option<String> {
            Some(self.block_name.clone())
        }

        fn block_is(&self, _block: BlockKey, id: &str) -> bool {
            self.block_name == id
        }

        fn state_property(&self, _state: BlockState, _key: &str) -> Option<String> {
            None
        }

        fn state_with_property(
            &self,
            state: BlockState,
            _key: &str,
            _value: &str,
        ) -> Option<BlockState> {
            Some(state)
        }

        fn rotated(
            &self,
            state: BlockState,
            _pos: Pos,
            _rotation: StructureRotation,
        ) -> Option<BlockState> {
            Some(state)
        }

        fn replaceable(&self, _state: BlockState) -> Option<bool> {
            Some(false)
        }

        fn block_entity_data_at(&self, _pos: Pos) -> Option<mod_api::Compound> {
            None
        }

        fn is_loaded(&self, _pos: Pos) -> bool {
            true
        }

        fn game_time(&self) -> Option<i64> {
            Some(0)
        }

        fn dimension(&self) -> &str {
            &self.dimension
        }
    }

    fn block_matcher(id: &str) -> BlockMatcher {
        BlockMatcher {
            kind: MatcherKind::Block {
                block_id: id.to_string(),
            },
        }
    }

    fn cell(x: i32, y: i32, z: i32, symbol: char) -> PatternCell {
        PatternCell {
            x,
            y,
            z,
            symbol,
            matcher: None,
            anchor: symbol == 'A',
        }
    }

    fn base_definition() -> MultiblockDefinition {
        MultiblockDefinition {
            id: "infinity_nexus_multiblock:test_capabilities".to_string(),
            schema_version: 1,
            mtype: MultiblockType::Recipe,
            priority: 0,
            tier: 0,
            pattern: MultiblockPattern {
                cells: vec![
                    cell(0, 0, 0, 'A'),
                    cell(1, 0, 0, 'i'),
                    cell(0, 0, 1, 'f'),
                    cell(1, 0, 1, 'm'),
                    cell(2, 0, 0, 'x'),
                ],
                upgrade_cells: Vec::new(),
                anchor_offset: [0, 0, 0],
                anchor: 'A',
                upgrade_key: None,
                size_x: 3,
                size_y: 1,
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
            capability_ports: CapabilityPorts {
                item: Some(vec![PortSelector::Symbol('i')]),
                energy: Some(vec![PortSelector::Matcher(block_matcher(
                    "minecraft:stone",
                ))]),
                fluid: Some(vec![PortSelector::Symbol('f')]),
                resources: BTreeMap::from([
                    ("mana".to_string(), vec![PortSelector::Symbol('m')]),
                    (
                        "gas".to_string(),
                        vec![PortSelector::Matcher(block_matcher("minecraft:stone"))],
                    ),
                    ("missing".to_string(), vec![PortSelector::Symbol('x')]),
                ]),
            },
            resource_configs: BTreeMap::new(),
            resource_tanks: BTreeMap::from([
                (
                    "mana".to_string(),
                    vec![ResourceTankInfo::new("mana_tank", 100)],
                ),
                (
                    "gas".to_string(),
                    vec![ResourceTankInfo::new("gas_tank", 100)],
                ),
                (
                    "missing".to_string(),
                    vec![ResourceTankInfo::new("missing_tank", 100)],
                ),
            ]),
            recipe: None,
        }
    }

    fn tank(id: &str, port: Option<PortSelector>) -> FluidTank {
        FluidTank {
            id: id.to_string(),
            capacity: 1_000,
            max_receive: 1_000,
            max_extract: 1_000,
            filter: None,
            port,
        }
    }

    fn resource_tank(id: &str, port: Option<PortSelector>) -> ResourceTankConfig {
        ResourceTankConfig {
            id: id.to_string(),
            capacity: 1_000,
            max_receive: 1_000,
            max_extract: 1_000,
            filter: Vec::new(),
            port,
        }
    }

    fn definition_with_tanks() -> MultiblockDefinition {
        let mut definition = base_definition();
        definition.fluid_tanks = vec![
            tank("fluid_0", None),
            tank("fluid_1", Some(PortSelector::Symbol('f'))),
            tank(
                "fluid_2",
                Some(PortSelector::Matcher(block_matcher("minecraft:gold_block"))),
            ),
        ];
        definition
    }

    fn resource_storages() -> BTreeMap<String, MultiblockResourceStorage> {
        let mut storages = BTreeMap::new();
        storages.insert(
            "mana".to_string(),
            MultiblockResourceStorage::new(
                "mana",
                vec![
                    resource_tank("mana_0", None),
                    resource_tank("mana_1", Some(PortSelector::Symbol('m'))),
                ],
                || {},
            ),
        );
        storages.insert(
            "gas".to_string(),
            MultiblockResourceStorage::new(
                "gas",
                vec![resource_tank(
                    "gas_0",
                    Some(PortSelector::Matcher(block_matcher("minecraft:stone"))),
                )],
                || {},
            ),
        );
        storages
    }

    fn pos_at(origin: Pos, x: i32, y: i32, z: i32) -> Pos {
        [origin[0] + x, origin[1] + y, origin[2] + z]
    }

    #[test]
    fn allows_requires_definition_and_handles_unformed() {
        let definition = base_definition();
        let state = CapabilityState::default();
        let controller = [5, 64, 5];
        let other = [6, 64, 5];

        // Sem definicao: tudo falso.
        for port_type in [
            CapabilityType::Item,
            CapabilityType::Energy,
            CapabilityType::Fluid,
        ] {
            assert!(!state.allows(None, true, controller, controller, port_type));
            assert!(!state.allows(None, false, controller, controller, port_type));
        }
        assert!(!state.allows_resource(None, true, controller, controller, "mana"));

        // Sem formar: so o proprio controlador, e apenas quando o tipo/kind
        // nao tem portas definidas na definicao.
        assert!(!state.allows(
            Some(&definition),
            false,
            controller,
            controller,
            CapabilityType::Item,
        ));
        assert!(!state.allows(
            Some(&definition),
            false,
            controller,
            controller,
            CapabilityType::Energy,
        ));
        assert!(!state.allows(
            Some(&definition),
            false,
            controller,
            other,
            CapabilityType::Energy,
        ));
        assert!(!state.allows(
            Some(&definition),
            false,
            controller,
            controller,
            CapabilityType::Fluid,
        ));

        // Recurso: kind precisa existir em resourceTanks e, sem formar, nao
        // pode ter seletores de porta definidos.
        assert!(!state.allows_resource(
            Some(&definition),
            false,
            controller,
            controller,
            "mana",
        ));
        assert!(!state.allows_resource(
            Some(&definition),
            false,
            controller,
            other,
            "mana",
        ));
        assert!(!state.allows_resource(
            Some(&definition),
            false,
            controller,
            controller,
            "unknown",
        ));

        // Formado: usa os conjuntos (vazios no estado default).
        for port_type in [
            CapabilityType::Item,
            CapabilityType::Energy,
            CapabilityType::Fluid,
        ] {
            assert!(!state.allows(
                Some(&definition),
                true,
                controller,
                controller,
                port_type,
            ));
        }
        assert!(!state.allows_resource(
            Some(&definition),
            true,
            controller,
            controller,
            "mana",
        ));

        // Energia definida (matcher) e kind "missing" sem seletores? "missing"
        // tem seletor Symbol('x'), entao sem formar tambem nao permite.
        let mut undefined = definition.clone();
        undefined.capability_ports.energy = None;
        undefined.capability_ports.resources.remove("missing");
        assert!(state.allows(
            Some(&undefined),
            false,
            controller,
            controller,
            CapabilityType::Energy,
        ));
        let mut resource_undefined = definition.clone();
        resource_undefined
            .capability_ports
            .resources
            .insert("missing".to_string(), Vec::new());
        // Lista vazia ainda e' uma lista definida (isDefined = present).
        assert!(!state.allows_resource(
            Some(&resource_undefined),
            false,
            controller,
            controller,
            "missing",
        ));
        resource_undefined.capability_ports.resources.remove("missing");
        assert!(state.allows_resource(
            Some(&resource_undefined),
            false,
            controller,
            controller,
            "missing",
        ));
    }

    #[test]
    fn update_computes_ports_tanks_resources_and_rotation() {
        let definition = definition_with_tanks();
        let storages = resource_storages();
        let query = TestQuery::new("minecraft:stone");
        let origin = [10, 20, 30];
        let rotation = StructureRotation::Clockwise90;
        let controller = pos_at(origin, 0, 0, 0);

        let mut state = CapabilityState::new();
        state.update(
            &query,
            &definition,
            origin,
            rotation,
            true,
            &storages,
        );

        // rotate_offset([x,y,z], CW90) = [-z, y, x].
        let anchor = pos_at(origin, 0, 0, 0);
        let item_pos = pos_at(origin, 0, 0, 1); // (1,0,0) -> [0,0,1]
        let fluid_pos = pos_at(origin, -1, 0, 0); // (0,0,1) -> [-1,0,0]
        let mana_pos = pos_at(origin, -1, 0, 1); // (1,0,1) -> [-1,0,1]
        let extra_pos = pos_at(origin, 0, 0, 2); // (2,0,0) -> [0,0,2]
        let all_cells = [anchor, item_pos, fluid_pos, mana_pos, extra_pos];

        assert_eq!(
            state.item_ports(),
            &BTreeSet::from([item_pos]),
            "item selector por simbolo 'i'"
        );
        assert_eq!(
            state.energy_ports(),
            &BTreeSet::from(all_cells),
            "matcher de bloco casa todas as celulas com stone"
        );
        assert_eq!(
            state.fluid_ports(),
            &BTreeSet::from([fluid_pos]),
            "fluid selector por simbolo 'f'"
        );
        assert_eq!(
            state.fluid_port_tanks().get(&fluid_pos).map(Vec::as_slice),
            Some(&[0usize, 1][..]),
            "tank0 permite tudo, tank1 aceita 'f', tank2 exige gold_block"
        );

        assert_eq!(
            state.resource_ports().keys().collect::<Vec<_>>(),
            vec!["gas", "mana", "missing"],
            "todos os kinds da definicao entram no mapa mesmo sem storage"
        );
        assert_eq!(
            state.resource_ports_for("mana"),
            &BTreeSet::from([mana_pos])
        );
        assert_eq!(
            state.resource_ports_for("gas"),
            &BTreeSet::from(all_cells)
        );
        assert!(state.resource_ports_for("missing").is_empty());
        assert!(state.resource_ports_for("unknown").is_empty());

        assert_eq!(
            state.resource_port_tanks_for("mana", mana_pos),
            Some(&[0usize, 1][..])
        );
        assert_eq!(state.resource_port_tanks_for("mana", item_pos), None);
        for cell_pos in all_cells {
            assert_eq!(
                state.resource_port_tanks_for("gas", cell_pos),
                Some(&[0usize][..])
            );
        }
        assert!(state.resource_port_tanks()["missing"].is_empty());
        assert_eq!(state.resource_port_tanks_for("missing", extra_pos), None);
        assert_eq!(state.resource_port_tanks_for("unknown", extra_pos), None);

        // allows/allowsResource formado.
        assert!(state.allows(
            Some(&definition),
            true,
            controller,
            item_pos,
            CapabilityType::Item,
        ));
        assert!(!state.allows(
            Some(&definition),
            true,
            controller,
            fluid_pos,
            CapabilityType::Item,
        ));
        assert!(state.allows(
            Some(&definition),
            true,
            controller,
            anchor,
            CapabilityType::Energy,
        ));
        assert!(state.allows(
            Some(&definition),
            true,
            controller,
            fluid_pos,
            CapabilityType::Fluid,
        ));
        assert!(state.allows_resource(
            Some(&definition),
            true,
            controller,
            mana_pos,
            "mana",
        ));
        assert!(!state.allows_resource(
            Some(&definition),
            true,
            controller,
            item_pos,
            "mana",
        ));
        assert!(state.allows_resource(
            Some(&definition),
            true,
            controller,
            anchor,
            "gas",
        ));
        assert!(!state.allows_resource(
            Some(&definition),
            true,
            controller,
            anchor,
            "missing",
        ));
        assert!(!state.allows_resource(
            Some(&definition),
            true,
            controller,
            anchor,
            "unknown",
        ));
    }

    #[test]
    fn update_respects_matcher_rotation_and_tank_selectors() {
        let definition = definition_with_tanks();
        let storages = resource_storages();
        let origin = [0, 64, 0];

        // Com gold_block: matcher de energia/gas deixa de casar; tank2 de
        // fluido (matcher gold_block) passa a ser permitido.
        let query = TestQuery::new("minecraft:gold_block");
        let mut state = CapabilityState::new();
        state.update(
            &query,
            &definition,
            origin,
            StructureRotation::None,
            true,
            &storages,
        );
        assert!(state.energy_ports().is_empty());
        assert!(state.resource_ports_for("gas").is_empty());
        assert!(state.resource_port_tanks()["gas"].is_empty());
        assert_eq!(
            state.item_ports(),
            &BTreeSet::from([[1, 64, 0]])
        );
        assert_eq!(
            state.fluid_ports(),
            &BTreeSet::from([[0, 64, 1]])
        );
        assert_eq!(
            state.fluid_port_tanks().get(&[0, 64, 1]).map(Vec::as_slice),
            Some(&[0usize, 1, 2][..])
        );
        assert_eq!(
            state.resource_ports_for("mana"),
            &BTreeSet::from([[1, 64, 1]])
        );

        // Rotacao 180: offsets negados nos eixos X/Z.
        let stone = TestQuery::new("minecraft:stone");
        state.update(
            &stone,
            &definition,
            origin,
            StructureRotation::Clockwise180,
            true,
            &storages,
        );
        assert_eq!(state.item_ports(), &BTreeSet::from([[-1, 64, 0]]));
        assert_eq!(state.fluid_ports(), &BTreeSet::from([[0, 64, -1]]));
        assert_eq!(
            state.fluid_port_tanks().get(&[0, 64, -1]).map(Vec::as_slice),
            Some(&[0usize, 1][..])
        );
        assert_eq!(
            state.resource_ports_for("mana"),
            &BTreeSet::from([[-1, 64, -1]])
        );

        // Tag matcher: TestQuery.in_tag so e' true para stone; validamos que
        // o seletor por Tag usa query.block_in_tag.
        let mut tag_definition = definition.clone();
        tag_definition.capability_ports.item =
            Some(vec![PortSelector::Matcher(BlockMatcher {
                kind: MatcherKind::Tag {
                    tag_id: "minecraft:stone_tag".to_string(),
                },
            })]);
        state.update(
            &stone,
            &tag_definition,
            origin,
            StructureRotation::None,
            true,
            &storages,
        );
        assert_eq!(state.item_ports().len(), 5);
        state.update(
            &query,
            &tag_definition,
            origin,
            StructureRotation::None,
            true,
            &storages,
        );
        assert!(state.item_ports().is_empty());
    }

    #[test]
    fn update_unmatched_and_missing_states_clear_or_skip() {
        let definition = definition_with_tanks();
        let storages = resource_storages();
        let query = TestQuery::new("minecraft:stone");
        let origin = [0, 64, 0];
        let mut state = CapabilityState::new();
        state.update(
            &query,
            &definition,
            origin,
            StructureRotation::None,
            true,
            &storages,
        );
        assert!(!state.item_ports().is_empty());

        // matched=false: tudo vazio, inclusive resource_ports (Map.of()).
        state.update(
            &query,
            &definition,
            origin,
            StructureRotation::None,
            false,
            &storages,
        );
        assert_eq!(state, CapabilityState::default());
        assert!(state.resource_ports().is_empty());
        assert!(state.resource_port_tanks().is_empty());
        assert!(state.resource_ports_for("mana").is_empty());

        // Celula sem estado de bloco e' ignorada (item em [1,64,0]).
        let missing = query.with_missing([1, 64, 0]);
        state.update(
            &missing,
            &definition,
            origin,
            StructureRotation::None,
            true,
            &storages,
        );
        assert!(state.item_ports().is_empty());
        assert_eq!(state.energy_ports().len(), 4);
        assert!(!state.energy_ports().contains(&[1, 64, 0]));
        assert_eq!(state.fluid_ports(), &BTreeSet::from([[0, 64, 1]]));
        assert_eq!(state.resource_ports_for("mana"), &BTreeSet::from([[1, 64, 1]]));
        assert_eq!(state.resource_ports_for("gas").len(), 4);
    }

    #[test]
    fn snapshot_changed_from_and_clear() {
        let definition = definition_with_tanks();
        let storages = resource_storages();
        let stone = TestQuery::new("minecraft:stone");
        let gold = TestQuery::new("minecraft:gold_block");
        let origin = [0, 64, 0];
        let mut state = CapabilityState::new();

        let empty = state.snapshot();
        assert!(!state.changed_from(&empty));
        state.update(
            &stone,
            &definition,
            origin,
            StructureRotation::None,
            true,
            &storages,
        );
        let first = state.snapshot();
        assert!(state.changed_from(&empty));
        assert_eq!(empty, CapabilityState::default(), "snapshot e' imutavel");
        assert!(!state.changed_from(&first));

        // Mesmo resultado de update: changed_from false.
        state.update(
            &stone,
            &definition,
            origin,
            StructureRotation::None,
            true,
            &storages,
        );
        assert!(!state.changed_from(&first));

        // Mudanca de bloco altera energia/gas/tanks.
        state.update(
            &gold,
            &definition,
            origin,
            StructureRotation::None,
            true,
            &storages,
        );
        assert!(state.changed_from(&first));
        let second = state.snapshot();
        assert!(second.changed_from(&first));
        assert!(second.fluid_port_tanks() != first.fluid_port_tanks());
        assert!(second.resource_port_tanks() != first.resource_port_tanks());

        // clear() volta ao default.
        state.clear();
        assert_eq!(state, CapabilityState::default());
        assert!(state.changed_from(&second));
        assert!(state.item_ports().is_empty());
        assert!(state.resource_port_tanks().is_empty());
    }

    #[test]
    fn invalidation_positions_include_controller_and_all_current_ports() {
        let definition = definition_with_tanks();
        let storages = resource_storages();
        let query = TestQuery::new("minecraft:stone");
        let origin = [0, 64, 0];
        let controller = [0, 64, 0];
        let mut state = CapabilityState::new();

        // Estado vazio: so o controlador.
        assert_eq!(
            state.invalidation_positions(controller),
            BTreeSet::from([controller])
        );

        state.update(
            &query,
            &definition,
            origin,
            StructureRotation::None,
            true,
            &storages,
        );
        let positions = state.invalidation_positions(controller);
        // Controlador + todas as celulas (energia/gas cobrem todas) + portas
        // de item/fluido/recurso; nada de posicao fora do conjunto.
        assert!(positions.contains(&controller));
        for cell_pos in state.energy_ports() {
            assert!(positions.contains(cell_pos));
        }
        for pos in state.item_ports() {
            assert!(positions.contains(pos));
        }
        for pos in state.fluid_ports() {
            assert!(positions.contains(pos));
        }
        for ports in state.resource_ports().values() {
            for pos in ports {
                assert!(positions.contains(pos));
            }
        }
        for by_port in state.resource_port_tanks().values() {
            for pos in by_port.keys() {
                assert!(positions.contains(pos));
            }
        }
        assert_eq!(positions.len(), 5, "controlador + 5 celulas do pattern");
    }

    #[test]
    fn changed_invalidation_positions_unions_previous_and_current() {
        let definition = definition_with_tanks();
        let storages = resource_storages();
        let stone = TestQuery::new("minecraft:stone");
        let gold = TestQuery::new("minecraft:gold_block");
        let origin = [0, 64, 0];
        let controller = [5, 5, 5];
        let mut state = CapabilityState::new();
        let empty = state.snapshot();

        state.update(
            &stone,
            &definition,
            origin,
            StructureRotation::None,
            true,
            &storages,
        );
        let first = state.snapshot();
        // Do vazio para o primeiro estado: nao inclui o controlador.
        let positions = state.changed_invalidation_positions(&empty);
        assert!(!positions.contains(&controller));
        assert!(positions.contains(&[1, 64, 0]), "porta de item");
        for pos in state.energy_ports() {
            assert!(positions.contains(pos));
        }

        // Mudanca de rotacao/estado: uniao dos dois lados (posicoes antigas
        // continuam presentes mesmo que tenham saido do estado atual).
        state.update(
            &gold,
            &definition,
            origin,
            StructureRotation::Clockwise90,
            true,
            &storages,
        );
        let second = state.snapshot();
        let union = second.changed_invalidation_positions(&first);
        assert!(union.contains(&[1, 64, 0]), "porta antiga de item");
        assert!(
            union.contains(&[-1, 64, 0]),
            "porta nova de item apos rotacao"
        );
        for pos in first.energy_ports().iter().chain(second.energy_ports()) {
            assert!(union.contains(pos));
        }
        for by_port in first
            .resource_port_tanks()
            .values()
            .chain(second.resource_port_tanks().values())
        {
            for pos in by_port.keys() {
                assert!(union.contains(pos));
            }
        }
        // Mesmo snapshot: uniao das portas atuais (nao vazia).
        assert!(!second.changed_invalidation_positions(&second).is_empty());
    }

    #[test]
    fn removal_invalidation_positions_preserves_order_and_adds_controller() {
        let controller = [0, 0, 0];
        let a = [1, 0, 0];
        let b = [2, 0, 0];
        let c = [3, 0, 0];

        // Owner members primeiro, depois os do saved data ausentes, e o
        // controlador no fim se faltar.
        assert_eq!(
            removal_invalidation_positions(&[a, b], &[b, c], controller),
            vec![a, b, c, controller]
        );
        // Controlador ja presente: nao duplica.
        assert_eq!(
            removal_invalidation_positions(&[controller, a], &[a], controller),
            vec![controller, a]
        );
        // Listas vazias: so o controlador.
        assert_eq!(
            removal_invalidation_positions(&[], &[], controller),
            vec![controller]
        );
    }
}
