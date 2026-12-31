//! Indice de multiblocks formados (NeoForge: `MultiblockSavedData`).
//!
//! Por dimensao guarda tres mapas, como o Java:
//! - `controller_by_member`: membro -> controlador;
//! - `members_by_controller`: controlador -> membros (ordem de insercao);
//! - `priority_by_controller`: controlador -> prioridade.
//!
//! Quando duas estruturas disputam um bloco, vence a maior prioridade e, no
//! empate, o controlador com menor `BlockPos.asLong()`. O dono anterior e'
//! desregistrado inteiro (todos os seus membros) e devolvido em `evicted`.
//!
//! Persistencia: um unico arquivo `multiblock_index` em
//! `horizon-mod-data/<mod>/` (dentro do save atual), com um mapa por dimensao
//! (`ServerHost::world_data_files`). O formato de cada dimensao e' o mesmo do
//! codec Java: lista de `{ "controller": [x, y, z], "member": [x, y, z] }`.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use mod_api::serde_json::{self, Map, Value};
use mod_api::{ConfigFileError, ConfigFiles, ConfigPath, ServerHost};

/// Nome do arquivo dentro de `horizon-mod-data/<mod>/`.
const FILE_NAME: &str = "multiblock_index";
const FORMAT_VERSION: i64 = 1;
const DEFAULT_DIMENSION: &str = "minecraft:overworld";

/// `BlockPos.asLong()` do Java: empacota x (26 bits), z (26 bits) e y (12 bits)
/// num `long` com sinal. Usado so no desempate de prioridade.
pub fn as_long(pos: [i32; 3]) -> i64 {
    let x = (pos[0] as i64) & 0x3FF_FFFF;
    let z = (pos[2] as i64) & 0x3FF_FFFF;
    let y = (pos[1] as i64) & 0xFFF;
    (x << 38) | (z << 12) | y
}

/// Entrada serializada: um membro e o controlador dono dele.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub controller: [i32; 3],
    pub member: [i32; 3],
}

/// Resultado de `register`: se aceito e quais controladores foram expulsos.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registration {
    pub accepted: bool,
    pub evicted: Vec<[i32; 3]>,
}

impl Registration {
    fn rejected() -> Self {
        Self {
            accepted: false,
            evicted: Vec::new(),
        }
    }

    fn accepted(evicted: Vec<[i32; 3]>) -> Self {
        Self {
            accepted: true,
            evicted,
        }
    }
}

/// O indice de uma dimensao (equivalente a uma instancia de
/// `MultiblockSavedData` no Java). Puro, sem host: facil de testar.
#[derive(Clone, Debug, Default)]
pub struct MultiblockIndex {
    controller_by_member: std::collections::HashMap<[i32; 3], [i32; 3]>,
    /// Ordem de insercao preservada (como o `LinkedHashMap` do Java).
    members_by_controller: Vec<([i32; 3], Vec<[i32; 3]>)>,
    priority_by_controller: std::collections::HashMap<[i32; 3], i32>,
    dirty: bool,
}

impl MultiblockIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reconstroi a partir das entradas salvas (`addEntry` do Java, na ordem).
    pub fn from_entries(entries: impl IntoIterator<Item = Entry>) -> Self {
        let mut index = Self::new();
        for entry in entries {
            index.add_entry(entry.controller, entry.member);
        }
        index
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    pub fn get_controller(&self, member: [i32; 3]) -> Option<[i32; 3]> {
        self.controller_by_member.get(&member).copied()
    }

    pub fn get_members(&self, controller: [i32; 3]) -> Vec<[i32; 3]> {
        self.members_of(&controller).cloned().unwrap_or_default()
    }

    fn members_of(&self, controller: &[i32; 3]) -> Option<&Vec<[i32; 3]>> {
        self.members_by_controller
            .iter()
            .find(|(existing, _)| existing == controller)
            .map(|(_, members)| members)
    }

    fn members_entry(&mut self, controller: [i32; 3]) -> &mut Vec<[i32; 3]> {
        if let Some(position) = self
            .members_by_controller
            .iter()
            .position(|(existing, _)| *existing == controller)
        {
            return &mut self.members_by_controller[position].1;
        }
        self.members_by_controller.push((controller, Vec::new()));
        &mut self
            .members_by_controller
            .last_mut()
            .expect("acabou de inserir a entrada")
            .1
    }

    /// `MultiblockSavedData.register`: tenta reservar `members` para
    /// `controller` na prioridade dada. Se algum membro pertence a outro
    /// controlador mais prioritario (ou empatado com `asLong` menor), recusa
    /// sem alterar nada. Senao, desregistra os donos expulsos e o proprio
    /// controlador antes de regravar os membros.
    pub fn register(
        &mut self,
        controller: [i32; 3],
        members: &[[i32; 3]],
        priority: i32,
    ) -> Registration {
        let existing = self.members_of(&controller).cloned();
        let mut evicted: Vec<[i32; 3]> = Vec::new();

        for &member in members {
            let Some(&owner) = self.controller_by_member.get(&member) else {
                continue;
            };
            if owner == controller || evicted.contains(&owner) {
                continue;
            }
            let owner_priority = self
                .priority_by_controller
                .get(&owner)
                .copied()
                .unwrap_or(0);
            if priority < owner_priority
                || (priority == owner_priority && as_long(controller) > as_long(owner))
            {
                return Registration::rejected();
            }
            evicted.push(owner);
        }

        if existing.as_deref() == Some(members) && evicted.is_empty() {
            if self.priority_by_controller.get(&controller).copied() != Some(priority) {
                self.priority_by_controller.insert(controller, priority);
                self.dirty = true;
            }
            return Registration::accepted(Vec::new());
        }

        for &owner in &evicted {
            self.unregister_controller(owner);
        }
        self.unregister_controller(controller);
        self.priority_by_controller.insert(controller, priority);
        for &member in members {
            if member == controller {
                continue;
            }
            self.controller_by_member.insert(member, controller);
            self.members_entry(controller).push(member);
        }
        self.dirty = true;
        Registration::accepted(evicted)
    }

    /// Remove um membro do controlador dono. Sem dono, nao faz nada.
    pub fn unregister(&mut self, member: [i32; 3]) {
        let Some(controller) = self.controller_by_member.remove(&member) else {
            return;
        };
        if let Some(position) = self
            .members_by_controller
            .iter()
            .position(|(existing, _)| *existing == controller)
        {
            let members = &mut self.members_by_controller[position].1;
            if let Some(member_position) = members.iter().position(|m| *m == member) {
                members.remove(member_position);
            }
            if members.is_empty() {
                self.members_by_controller.remove(position);
                self.priority_by_controller.remove(&controller);
            }
        }
        self.dirty = true;
    }

    /// Remove o controlador e todos os membros mapeados para ele.
    pub fn unregister_controller(&mut self, controller: [i32; 3]) {
        let old_priority = self.priority_by_controller.remove(&controller);
        let Some(position) = self
            .members_by_controller
            .iter()
            .position(|(existing, _)| *existing == controller)
        else {
            if old_priority.is_some() {
                self.dirty = true;
            }
            return;
        };
        let (_, members) = self.members_by_controller.remove(position);
        for member in members {
            if self.controller_by_member.get(&member) == Some(&controller) {
                self.controller_by_member.remove(&member);
            }
        }
        self.dirty = true;
    }

    /// `addEntry` do Java: usado ao carregar o arquivo. Nao marca dirty.
    pub fn add_entry(&mut self, controller: [i32; 3], member: [i32; 3]) {
        if member == controller {
            self.priority_by_controller.entry(controller).or_insert(0);
            return;
        }
        self.priority_by_controller.entry(controller).or_insert(0);
        if !self.controller_by_member.contains_key(&member) {
            self.controller_by_member.insert(member, controller);
            self.members_entry(controller).push(member);
        }
    }

    /// Entradas na ordem de `membersByController` (controladores na ordem de
    /// insercao, membros na ordem da lista), como o `entries()` do Java.
    pub fn entries(&self) -> Vec<Entry> {
        let mut entries = Vec::new();
        for (controller, members) in &self.members_by_controller {
            for &member in members {
                entries.push(Entry {
                    controller: *controller,
                    member,
                });
            }
        }
        entries
    }
}

// ---------------------------------------------------------------------------
// JSON (codec do `MultiblockSavedData`)
// ---------------------------------------------------------------------------

fn pos_value(pos: [i32; 3]) -> Value {
    Value::Array(vec![
        Value::from(pos[0]),
        Value::from(pos[1]),
        Value::from(pos[2]),
    ])
}

fn parse_pos(value: &Value) -> Option<[i32; 3]> {
    let Value::Array(items) = value else {
        return None;
    };
    if items.len() != 3 {
        return None;
    }
    let x = i32::try_from(items[0].as_i64()?).ok()?;
    let y = i32::try_from(items[1].as_i64()?).ok()?;
    let z = i32::try_from(items[2].as_i64()?).ok()?;
    Some([x, y, z])
}

/// Lista de entradas no formato do codec Java.
pub fn entries_to_json(entries: &[Entry]) -> Value {
    Value::Array(
        entries
            .iter()
            .map(|entry| {
                let mut object = Map::new();
                object.insert("controller".to_string(), pos_value(entry.controller));
                object.insert("member".to_string(), pos_value(entry.member));
                Value::Object(object)
            })
            .collect(),
    )
}

/// Le uma lista de entradas no formato do codec Java.
pub fn entries_from_json(value: &Value) -> Result<Vec<Entry>, String> {
    let Value::Array(items) = value else {
        return Err("a lista de entradas deve ser um array".to_string());
    };
    let mut entries = Vec::with_capacity(items.len());
    for item in items {
        let Value::Object(object) = item else {
            return Err("cada entrada deve ser um objeto".to_string());
        };
        let controller = object
            .get("controller")
            .and_then(parse_pos)
            .ok_or_else(|| "entrada sem `controller` valido".to_string())?;
        let member = object
            .get("member")
            .and_then(parse_pos)
            .ok_or_else(|| "entrada sem `member` valido".to_string())?;
        entries.push(Entry { controller, member });
    }
    Ok(entries)
}

type Dimensions = BTreeMap<String, MultiblockIndex>;

fn parse_dimensions(text: &str) -> Result<Dimensions, String> {
    if text.trim().is_empty() {
        return Ok(Dimensions::new());
    }
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("JSON invalido: {error}"))?;
    let mut dimensions = Dimensions::new();
    match value {
        // Compatibilidade: uma lista solta e' o formato do codec Java e vale
        // para o Overworld.
        Value::Array(_) => {
            let entries = entries_from_json(&value)?;
            if !entries.is_empty() {
                dimensions.insert(
                    DEFAULT_DIMENSION.to_string(),
                    MultiblockIndex::from_entries(entries),
                );
            }
        }
        Value::Object(object) => {
            // Formato atual `{version:1,dimensions:{...}}`. Versao ausente e'
            // aceita como 1 (arquivos gravados antes do campo); qualquer outra
            // e' recusada para nao interpretar um formato futuro errado.
            if let Some(version) = object.get("version") {
                if version.as_i64() != Some(FORMAT_VERSION) {
                    return Err(format!("versao de arquivo nao suportada: {version}"));
                }
            }
            let Some(Value::Object(by_dimension)) = object.get("dimensions") else {
                return Err("arquivo sem o mapa `dimensions`".to_string());
            };
            for (dimension, entries_value) in by_dimension {
                let entries = entries_from_json(entries_value)
                    .map_err(|error| format!("dimensao {dimension}: {error}"))?;
                if !entries.is_empty() {
                    dimensions.insert(dimension.clone(), MultiblockIndex::from_entries(entries));
                }
            }
        }
        _ => return Err("conteudo deve ser um objeto".to_string()),
    }
    Ok(dimensions)
}

fn serialize_dimensions(dimensions: &Dimensions) -> String {
    let mut by_dimension = Map::new();
    for (dimension, index) in dimensions {
        by_dimension.insert(
            dimension.clone(),
            entries_to_json(&index.entries()),
        );
    }
    let mut root = Map::new();
    root.insert("version".to_string(), Value::from(FORMAT_VERSION));
    root.insert("dimensions".to_string(), Value::Object(by_dimension));
    Value::Object(root).to_string()
}

// ---------------------------------------------------------------------------
// Estado global por mundo (carregado do save atual)
// ---------------------------------------------------------------------------

struct Store {
    loaded: bool,
    dimensions: Dimensions,
}

impl Store {
    const fn new() -> Self {
        Self {
            loaded: false,
            dimensions: BTreeMap::new(),
        }
    }
}

static STORE: Mutex<Store> = Mutex::new(Store::new());

fn store() -> MutexGuard<'static, Store> {
    STORE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn read_store(files: &dyn ConfigFiles) -> Result<Dimensions, String> {
    let path = ConfigPath::new(FILE_NAME).map_err(|error| error.to_string())?;
    let bytes = match files.read(&path) {
        Ok(bytes) => bytes,
        Err(ConfigFileError::NotFound) => return Ok(Dimensions::new()),
        Err(error) => return Err(error.to_string()),
    };
    let text = String::from_utf8(bytes).map_err(|error| format!("arquivo nao e UTF-8: {error}"))?;
    parse_dimensions(&text)
}

/// Le `files` e substitui o estado em memoria (tambem usado nos testes com
/// `ConfigFiles` em memoria).
pub(crate) fn load_from(files: &dyn ConfigFiles) {
    let loaded = match read_store(files) {
        Ok(dimensions) => dimensions,
        Err(error) => {
            log::warn!("infinity_nexus_multiblock: falha ao ler {FILE_NAME}: {error}");
            Dimensions::new()
        }
    };
    let mut guard = store();
    guard.dimensions = loaded;
    guard.loaded = true;
}

/// Le o arquivo do save atual e substitui o estado em memoria. Chamado no
/// `server_started`; chamadas seguintes so carregam se ainda nao carregou.
pub fn load(host: &dyn ServerHost) {
    load_from(host.world_data_files());
}

/// Carrega o arquivo na primeira chamada do mundo atual.
pub fn ensure_loaded(host: &dyn ServerHost) {
    if !store().loaded {
        load(host);
    }
}

/// Limpa o estado em memoria (ao fechar o mundo ou em testes).
pub fn reset() {
    *store() = Store::new();
}

/// Se o indice do mundo atual ja foi carregado (`MultiblockSavedData` presente).
pub fn is_loaded() -> bool {
    store().loaded
}

/// Marca o estado como carregado/não carregado em testes sem depender de
/// `world_data_files` (o `FakeHost` não tem arquivos de save).
#[cfg(test)]
pub(crate) fn set_loaded_for_test(loaded: bool) {
    store().loaded = loaded;
}

// ---------------------------------------------------------------------------
// Operacoes por dimensao (sem `Host`; usadas tambem no `neighbor_changed_v2`)
// ---------------------------------------------------------------------------

/// Controlador dono do membro na dimensao (loja ja carregada).
pub fn get_controller_dim(dimension: &str, member: [i32; 3]) -> Option<[i32; 3]> {
    let guard = store();
    guard
        .dimensions
        .get(dimension)
        .and_then(|index| index.get_controller(member))
}

/// Membros registrados do controlador na dimensao (copia).
pub fn get_members_dim(dimension: &str, controller: [i32; 3]) -> Vec<[i32; 3]> {
    let guard = store();
    guard
        .dimensions
        .get(dimension)
        .map(|index| index.get_members(controller))
        .unwrap_or_default()
}

/// Registra a estrutura formada na dimensao.
pub fn register_dim(
    dimension: &str,
    controller: [i32; 3],
    members: &[[i32; 3]],
    priority: i32,
) -> Registration {
    let mut guard = store();
    guard
        .dimensions
        .entry(dimension.to_string())
        .or_default()
        .register(controller, members, priority)
}

/// Remove um membro quebrado do indice da dimensao.
pub fn unregister_dim(dimension: &str, member: [i32; 3]) {
    let mut guard = store();
    if let Some(index) = guard.dimensions.get_mut(dimension) {
        index.unregister(member);
    }
}

/// Remove o controlador e todos os seus membros da dimensao.
pub fn unregister_controller_dim(dimension: &str, controller: [i32; 3]) {
    let mut guard = store();
    if let Some(index) = guard.dimensions.get_mut(dimension) {
        index.unregister_controller(controller);
    }
}

/// Controladores que reivindicam `member` em qualquer dimensao carregada
/// (`dimensao`, `posicao_do_controlador`). Usado pelos providers de bloco na
/// 9.19 porque a assinatura do provider do Horizon nao informa a dimensao:
/// candidatos sao filtrados depois no builder com `BlockSide.level`.
pub fn controllers_for_member_everywhere(member: [i32; 3]) -> Vec<(String, [i32; 3])> {
    let guard = store();
    if !guard.loaded {
        return Vec::new();
    }
    guard
        .dimensions
        .iter()
        .filter_map(|(dimension, index)| {
            index
                .get_controller(member)
                .map(|controller| (dimension.clone(), controller))
        })
        .collect()
}

/// Remove o controlador de todas as dimensoes carregadas (fallback de hook sem
/// dimensao quando nao ha runtime que identifique a dimensao).
pub fn unregister_controller_everywhere(controller: [i32; 3]) {
    let mut guard = store();
    for index in guard.dimensions.values_mut() {
        index.unregister_controller(controller);
    }
}

/// Membros registrados do controlador em todas as dimensoes carregadas
/// (dimensao -> membros), na ordem das dimensoes do mapa. Usado pelo hook
/// `pre_remove_side_effects` quando nao ha runtime para identificar a
/// dimensao, antes de remover o controlador do indice (9.19).
pub fn controller_members_everywhere(controller: [i32; 3]) -> Vec<(String, Vec<[i32; 3]>)> {
    let guard = store();
    if !guard.loaded {
        return Vec::new();
    }
    guard
        .dimensions
        .iter()
        .filter_map(|(dimension, index)| {
            let members = index.get_members(controller);
            if members.is_empty() {
                None
            } else {
                Some((dimension.clone(), members))
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Operacoes com `ServerHost` (carregam o arquivo na primeira chamada)
// ---------------------------------------------------------------------------

fn with_index<R>(host: &dyn ServerHost, action: impl FnOnce(&mut MultiblockIndex) -> R) -> R {
    ensure_loaded(host);
    let dimension = host.dimension().to_string();
    let mut guard = store();
    let index = guard.dimensions.entry(dimension).or_default();
    action(index)
}

/// Controlador dono do membro na dimensao atual.
pub fn get_controller(host: &dyn ServerHost, member: [i32; 3]) -> Option<[i32; 3]> {
    ensure_loaded(host);
    get_controller_dim(host.dimension(), member)
}

/// `MultiblockSavedData.getIfPresent(level)`: so consulta se o indice do mundo
/// atual ja foi carregado; nao dispara carregamento.
pub fn get_if_present(host: &dyn ServerHost, member: [i32; 3]) -> Option<[i32; 3]> {
    if !store().loaded {
        return None;
    }
    get_controller_dim(host.dimension(), member)
}

/// Membros registrados do controlador na dimensao atual (copia).
pub fn get_members(host: &dyn ServerHost, controller: [i32; 3]) -> Vec<[i32; 3]> {
    ensure_loaded(host);
    get_members_dim(host.dimension(), controller)
}

/// Registra a estrutura formada na dimensao atual.
pub fn register(
    host: &dyn ServerHost,
    controller: [i32; 3],
    members: &[[i32; 3]],
    priority: i32,
) -> Registration {
    ensure_loaded(host);
    register_dim(host.dimension(), controller, members, priority)
}

/// Remove um membro quebrado do indice da dimensao atual.
pub fn unregister(host: &dyn ServerHost, member: [i32; 3]) {
    ensure_loaded(host);
    unregister_dim(host.dimension(), member);
}

/// Remove o controlador e todos os seus membros da dimensao atual.
pub fn unregister_controller(host: &dyn ServerHost, controller: [i32; 3]) {
    ensure_loaded(host);
    unregister_controller_dim(host.dimension(), controller);
}

/// Grava em `files` se houver alteracoes pendentes. Devolve `true` se gravou.
pub(crate) fn save_if_dirty_to(files: &dyn ConfigFiles) -> bool {
    let mut guard = store();
    if !guard.loaded || !guard.dimensions.values().any(MultiblockIndex::is_dirty) {
        return false;
    }
    let json = serialize_dimensions(&guard.dimensions);
    let path = match ConfigPath::new(FILE_NAME) {
        Ok(path) => path,
        Err(error) => {
            log::warn!("infinity_nexus_multiblock: caminho invalido para {FILE_NAME}: {error}");
            return false;
        }
    };
    match files.write(&path, json.as_bytes()) {
        Ok(()) => {
            for index in guard.dimensions.values_mut() {
                index.clear_dirty();
            }
            true
        }
        Err(error) => {
            log::warn!("infinity_nexus_multiblock: falha ao salvar {FILE_NAME}: {error}");
            false
        }
    }
}

/// Grava o arquivo se houver alteracoes pendentes. Devolve `true` se gravou.
pub fn save_if_dirty(host: &dyn ServerHost) -> bool {
    save_if_dirty_to(host.world_data_files())
}

#[cfg(test)]
pub(crate) mod test_files {
    use super::*;

    /// `ConfigFiles` em memoria para testar load/save sem tocar o disco.
    #[derive(Default)]
    pub(crate) struct MemoryFiles {
        inner: std::cell::RefCell<MemoryInner>,
    }

    #[derive(Default)]
    struct MemoryInner {
        files: BTreeMap<String, Vec<u8>>,
        fail_write: bool,
    }

    impl MemoryFiles {
        pub(crate) fn new() -> Self {
            Self::default()
        }

        pub(crate) fn bytes(&self, name: &str) -> Option<Vec<u8>> {
            self.inner.borrow().files.get(name).cloned()
        }

        pub(crate) fn put(&self, name: &str, bytes: &[u8]) {
            self.inner
                .borrow_mut()
                .files
                .insert(name.to_string(), bytes.to_vec());
        }

        pub(crate) fn set_fail_write(&self, fail: bool) {
            self.inner.borrow_mut().fail_write = fail;
        }
    }

    impl ConfigFiles for MemoryFiles {
        fn read(&self, file: &ConfigPath) -> Result<Vec<u8>, ConfigFileError> {
            self.inner
                .borrow()
                .files
                .get(&String::from(file))
                .cloned()
                .ok_or(ConfigFileError::NotFound)
        }

        fn write(&self, file: &ConfigPath, bytes: &[u8]) -> Result<(), ConfigFileError> {
            let mut inner = self.inner.borrow_mut();
            if inner.fail_write {
                return Err(ConfigFileError::Io("falha simulada".to_string()));
            }
            inner
                .files
                .insert(String::from(file), bytes.to_vec());
            Ok(())
        }

        fn list(
            &self,
            _folder: &ConfigPath,
            _after: Option<&str>,
            _limit: u32,
        ) -> Result<Vec<mod_api::ConfigEntry>, ConfigFileError> {
            Ok(Vec::new())
        }

        fn stat(
            &self,
            _path: &ConfigPath,
        ) -> Result<Option<mod_api::ConfigStat>, ConfigFileError> {
            Ok(None)
        }

        fn delete(&self, file: &ConfigPath) -> Result<(), ConfigFileError> {
            self.inner.borrow_mut().files.remove(&String::from(file));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_files::MemoryFiles;
    use super::*;

    const A: [i32; 3] = [0, 64, 0];
    const B: [i32; 3] = [10, 64, 0];
    const C: [i32; 3] = [20, 64, 0];
    const M1: [i32; 3] = [0, 64, 1];
    const M2: [i32; 3] = [0, 64, 2];
    const M3: [i32; 3] = [10, 64, 1];

    #[test]
    fn as_long_matches_java_packing() {
        assert_eq!(as_long([0, 0, 0]), 0);
        assert_eq!(as_long([1, 0, 0]), 1 << 38);
        assert_eq!(as_long([0, 1, 0]), 1);
        assert_eq!(as_long([0, 0, 1]), 1 << 12);
        assert!(as_long([1, 64, 0]) > as_long([0, 64, 0]));
        assert!(as_long([0, 64, 1]) > as_long([0, 64, 0]));
        // Coordenadas negativas usam a mascara de bits, como no Java.
        assert_eq!(as_long([-1, -1, -1]), ((-1i64 & 0x3FF_FFFF) << 38) | ((-1i64 & 0x3FF_FFFF) << 12) | (-1i64 & 0xFFF));
    }

    #[test]
    fn register_maps_members_and_lists_entries() {
        let mut index = MultiblockIndex::new();
        let result = index.register(A, &[M1, M2], 0);
        assert_eq!(result, Registration::accepted(vec![]));
        assert!(index.is_dirty());
        assert_eq!(index.get_controller(M1), Some(A));
        assert_eq!(index.get_controller(M2), Some(A));
        assert_eq!(index.get_controller(A), None);
        assert_eq!(index.get_members(A), vec![M1, M2]);
        assert_eq!(
            index.entries(),
            vec![
                Entry { controller: A, member: M1 },
                Entry { controller: A, member: M2 },
            ]
        );
    }

    #[test]
    fn register_skips_the_controller_itself() {
        let mut index = MultiblockIndex::new();
        let result = index.register(A, &[A, M1], 0);
        assert!(result.accepted);
        assert_eq!(index.get_controller(A), None);
        assert_eq!(index.get_members(A), vec![M1]);
        assert_eq!(index.entries(), vec![Entry { controller: A, member: M1 }]);
    }

    #[test]
    fn repeated_identical_register_is_clean() {
        let mut index = MultiblockIndex::new();
        index.register(A, &[M1, M2], 3);
        index.clear_dirty();
        let result = index.register(A, &[M1, M2], 3);
        assert_eq!(result, Registration::accepted(vec![]));
        assert!(!index.is_dirty());
    }

    #[test]
    fn same_members_with_new_priority_marks_dirty() {
        let mut index = MultiblockIndex::new();
        index.register(A, &[M1, M2], 0);
        index.clear_dirty();
        let result = index.register(A, &[M1, M2], 5);
        assert_eq!(result, Registration::accepted(vec![]));
        assert!(index.is_dirty());
        assert_eq!(index.priority_by_controller.get(&A), Some(&5));
    }

    #[test]
    fn lower_priority_is_rejected_without_changes() {
        let mut index = MultiblockIndex::new();
        index.register(A, &[M1, M2], 5);
        index.clear_dirty();
        let result = index.register(B, &[M3, M1], 4);
        assert_eq!(result, Registration::rejected());
        assert!(!index.is_dirty());
        assert_eq!(index.get_controller(M1), Some(A));
        assert_eq!(index.get_controller(M3), None);
        assert_eq!(index.get_members(A), vec![M1, M2]);
        assert!(index.get_members(B).is_empty());
    }

    #[test]
    fn equal_priority_tie_breaks_by_as_long() {
        let mut index = MultiblockIndex::new();
        // B ([10,64,0]) tem asLong maior que A ([0,64,0]).
        index.register(A, &[M1], 0);
        index.clear_dirty();
        // Candidato com asLong maior perde o empate.
        assert_eq!(index.register(B, &[M3], 0).accepted, true);
        index.clear_dirty();
        let rejected = index.register(C, &[M1], 0);
        assert_eq!(rejected, Registration::rejected());
        assert_eq!(index.get_controller(M1), Some(A));
    }

    #[test]
    fn equal_priority_smaller_as_long_wins_on_tie() {
        let mut index = MultiblockIndex::new();
        index.register(B, &[M3], 0);
        index.clear_dirty();
        // A tem asLong menor que B: aceito e expulsa B.
        let result = index.register(A, &[M3], 0);
        assert_eq!(result, Registration::accepted(vec![B]));
        assert_eq!(index.get_controller(M3), Some(A));
        assert!(index.get_members(B).is_empty());
        assert_eq!(index.entries(), vec![Entry { controller: A, member: M3 }]);
    }

    #[test]
    fn higher_priority_evicts_owner_entirely() {
        let mut index = MultiblockIndex::new();
        index.register(A, &[M1, M2], 0);
        index.clear_dirty();
        // B disputa M1 (de A) e traz M3 junto.
        let result = index.register(B, &[M1, M3], 1);
        assert_eq!(result, Registration::accepted(vec![A]));
        assert!(index.is_dirty());
        // A perdeu todos os membros, nao so o disputado (M2 fica livre).
        assert_eq!(index.get_controller(M1), Some(B));
        assert_eq!(index.get_controller(M2), None);
        assert_eq!(index.get_controller(M3), Some(B));
        assert!(index.get_members(A).is_empty());
        assert_eq!(index.get_members(B), vec![M1, M3]);
        assert_eq!(
            index.entries(),
            vec![
                Entry { controller: B, member: M1 },
                Entry { controller: B, member: M3 },
            ]
        );
    }

    #[test]
    fn evicted_lists_each_owner_once_in_encounter_order() {
        let mut index = MultiblockIndex::new();
        index.register(A, &[M1, M2], 0);
        index.register(B, &[M3], 0);
        index.clear_dirty();
        let result = index.register(C, &[M2, M3, M1], 1);
        assert_eq!(result, Registration::accepted(vec![A, B]));
        assert_eq!(index.get_members(C), vec![M2, M3, M1]);
        assert!(index.get_members(A).is_empty());
        assert!(index.get_members(B).is_empty());
    }

    #[test]
    fn self_owned_members_are_not_evicted() {
        let mut index = MultiblockIndex::new();
        index.register(A, &[M1], 0);
        index.clear_dirty();
        let result = index.register(A, &[M1, M2], 0);
        assert_eq!(result, Registration::accepted(vec![]));
        assert_eq!(index.get_members(A), vec![M1, M2]);
    }

    #[test]
    fn unregister_member_removes_only_that_member() {
        let mut index = MultiblockIndex::new();
        index.register(A, &[M1, M2], 0);
        index.clear_dirty();
        index.unregister(M1);
        assert!(index.is_dirty());
        assert_eq!(index.get_controller(M1), None);
        assert_eq!(index.get_controller(M2), Some(A));
        assert_eq!(index.get_members(A), vec![M2]);
        assert_eq!(index.priority_by_controller.get(&A), Some(&0));
        index.unregister(M2);
        assert!(index.get_members(A).is_empty());
        assert!(!index.priority_by_controller.contains_key(&A));
        assert!(index.members_by_controller.is_empty());
    }

    #[test]
    fn unregister_unknown_member_does_nothing() {
        let mut index = MultiblockIndex::new();
        index.register(A, &[M1], 0);
        index.clear_dirty();
        index.unregister(M2);
        assert!(!index.is_dirty());
        assert_eq!(index.get_members(A), vec![M1]);
    }

    #[test]
    fn unregister_controller_removes_all_its_members() {
        let mut index = MultiblockIndex::new();
        index.register(A, &[M1, M2], 0);
        index.register(B, &[M3], 0);
        index.clear_dirty();
        index.unregister_controller(A);
        assert!(index.is_dirty());
        assert_eq!(index.get_controller(M1), None);
        assert_eq!(index.get_controller(M2), None);
        assert_eq!(index.get_controller(M3), Some(B));
        assert!(index.get_members(A).is_empty());
        assert_eq!(index.entries(), vec![Entry { controller: B, member: M3 }]);

        // Remover de novo nao suja de novo.
        index.clear_dirty();
        index.unregister_controller(A);
        assert!(!index.is_dirty());
    }

    #[test]
    fn unregister_controller_with_only_priority_marks_dirty() {
        let mut index = MultiblockIndex::new();
        index.add_entry(A, A);
        assert!(index.priority_by_controller.contains_key(&A));
        index.clear_dirty();
        index.unregister_controller(A);
        assert!(index.is_dirty());
        assert!(!index.priority_by_controller.contains_key(&A));
    }

    #[test]
    fn add_entry_ignores_duplicate_members_and_keeps_first_owner() {
        let mut index = MultiblockIndex::new();
        index.add_entry(A, M1);
        index.add_entry(A, M1);
        index.add_entry(B, M1);
        assert_eq!(index.get_controller(M1), Some(A));
        assert_eq!(index.get_members(A), vec![M1]);
        assert!(index.get_members(B).is_empty());
        assert!(!index.is_dirty());
    }

    #[test]
    fn entries_preserve_controller_and_member_insertion_order() {
        let mut index = MultiblockIndex::new();
        index.add_entry(B, M3);
        index.add_entry(A, M2);
        index.add_entry(A, M1);
        index.add_entry(B, M1);
        assert_eq!(
            index.entries(),
            vec![
                Entry { controller: B, member: M3 },
                Entry { controller: A, member: M2 },
                Entry { controller: A, member: M1 },
            ]
        );
    }

    #[test]
    fn json_roundtrip_matches_java_entry_format() {
        let entries = vec![
            Entry { controller: A, member: M1 },
            Entry { controller: A, member: M2 },
            Entry { controller: [-5, 64, 12], member: [1, 63, -4] },
        ];
        let json = entries_to_json(&entries);
        assert_eq!(
            json,
            serde_json::json!([
                {"controller": [0, 64, 0], "member": [0, 64, 1]},
                {"controller": [0, 64, 0], "member": [0, 64, 2]},
                {"controller": [-5, 64, 12], "member": [1, 63, -4]}
            ])
        );
        assert_eq!(entries_from_json(&json).unwrap(), entries);
    }

    #[test]
    fn parse_rejects_malformed_entries() {
        assert!(entries_from_json(&serde_json::json!({})).is_err());
        assert!(entries_from_json(&serde_json::json!([1])).is_err());
        assert!(entries_from_json(&serde_json::json!([{"controller": [0, 0]}] )).is_err());
        assert!(entries_from_json(
            &serde_json::json!([{"controller": [0, 0, 0], "member": [0, 0, 0.5]}])
        )
        .is_err());
        assert!(entries_from_json(
            &serde_json::json!([{"controller": [2147483648i64, 0, 0], "member": [0, 0, 0]}])
        )
        .is_err());
        assert!(parse_dimensions("{").is_err());
        assert!(parse_dimensions("{}").is_err());
    }

    #[test]
    fn store_json_roundtrips_per_dimension() {
        let mut overworld = MultiblockIndex::new();
        overworld.register(A, &[M1, M2], 2);
        let mut nether = MultiblockIndex::new();
        nether.register(C, &[M3], -1);

        let mut dimensions = Dimensions::new();
        dimensions.insert("minecraft:overworld".to_string(), overworld);
        dimensions.insert("minecraft:the_nether".to_string(), nether);

        let text = serialize_dimensions(&dimensions);
        let parsed = parse_dimensions(&text).unwrap();
        assert_eq!(parsed.len(), 2);
        let parsed_overworld = parsed.get("minecraft:overworld").unwrap();
        assert_eq!(parsed_overworld.get_controller(M1), Some(A));
        assert_eq!(parsed_overworld.get_members(A), vec![M1, M2]);
        assert!(!parsed_overworld.is_dirty());
        let parsed_nether = parsed.get("minecraft:the_nether").unwrap();
        assert_eq!(parsed_nether.get_controller(M3), Some(C));
        assert_eq!(parsed_nether.get_members(C), vec![M3]);
    }

    #[test]
    fn parse_accepts_legacy_bare_list_as_overworld() {
        let text = r#"[{"controller":[1,2,3],"member":[4,5,6]}]"#;
        let parsed = parse_dimensions(text).unwrap();
        assert_eq!(parsed.len(), 1);
        let overworld = parsed.get(DEFAULT_DIMENSION).unwrap();
        assert_eq!(overworld.get_controller([4, 5, 6]), Some([1, 2, 3]));
        assert!(!overworld.is_dirty());
    }

    #[test]
    fn empty_text_parses_as_no_dimensions() {
        assert!(parse_dimensions("   ").unwrap().is_empty());
        let text = serialize_dimensions(&Dimensions::new());
        assert!(parse_dimensions(&text).unwrap().is_empty());
    }

    #[test]
    fn controllers_for_member_everywhere_requires_loaded_and_orders_dimensions() {
        let _guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        reset();
        assert!(!is_loaded());
        // Sem `load` (loja nao carregada) `getIfPresent` do Java seria null:
        // mesmo com entradas registradas, nao ha candidatos.
        register_dim("minecraft:overworld", A, &[M1], 0);
        assert!(controllers_for_member_everywhere(M1).is_empty());
        assert!(controller_members_everywhere(A).is_empty());

        // Carregado: o mapa e' zerado e os candidatos passam a ser listados.
        {
            let mut guard = store();
            guard.loaded = true;
            guard.dimensions.clear();
        }
        assert!(controllers_for_member_everywhere(M1).is_empty());

        // Mesma coordenada membro em duas dimensoes: ambas aparecem em ordem
        // de dimensao (BTreeMap); o proprio controlador nunca e' membro.
        register_dim("minecraft:the_nether", C, &[M1], 0);
        register_dim("minecraft:overworld", A, &[M1], 0);
        assert_eq!(
            controllers_for_member_everywhere(M1),
            vec![
                ("minecraft:overworld".to_string(), A),
                ("minecraft:the_nether".to_string(), C),
            ]
        );
        assert!(controllers_for_member_everywhere(A).is_empty());
        assert_eq!(
            controller_members_everywhere(A),
            vec![("minecraft:overworld".to_string(), vec![M1])]
        );
        assert!(controller_members_everywhere(B).is_empty());

        // Remover um membro tira so daquela dimensao.
        unregister_dim("minecraft:overworld", M1);
        assert_eq!(
            controllers_for_member_everywhere(M1),
            vec![("minecraft:the_nether".to_string(), C)]
        );
        assert!(controller_members_everywhere(A).is_empty());
        reset();
    }

    fn with_store_lock<R>(f: impl FnOnce() -> R) -> R {
        let guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        reset();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        reset();
        drop(guard);
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    #[test]
    fn load_from_reads_file_sets_loaded_and_replaces_memory() {
        with_store_lock(|| {
            let files = MemoryFiles::new();
            files.put(
                FILE_NAME,
                br#"{
                    "version": 1,
                    "unknown_future_field": true,
                    "dimensions": {
                        "minecraft:overworld": [
                            {"controller": [0, 64, 0], "member": [0, 64, 1]}
                        ],
                        "minecraft:the_nether": [
                            {"controller": [10, 64, 0], "member": [10, 64, 1]},
                            {"controller": [10, 64, 0], "member": [10, 64, 2]}
                        ],
                        "minecraft:the_end": []
                    }
                }"#,
            );
            // Estado antigo em memoria (inclusive em outra dimensao) e' trocado.
            set_loaded_for_test(true);
            register_dim("minecraft:overworld", B, &[M3], 9);

            load_from(&files);
            assert!(is_loaded());
            assert_eq!(get_controller_dim("minecraft:overworld", M1), Some(A));
            assert_eq!(get_members_dim("minecraft:overworld", A), vec![M1]);
            assert_eq!(get_controller_dim("minecraft:overworld", M3), None);
            assert_eq!(
                get_controller_dim("minecraft:the_nether", [10, 64, 1]),
                Some([10, 64, 0])
            );
            assert_eq!(
                get_members_dim("minecraft:the_nether", [10, 64, 0]),
                vec![[10, 64, 1], [10, 64, 2]]
            );
            // Dimensoes vazias nao entram no mapa; leitura nao marca dirty.
            assert!(!store()
                .dimensions
                .values()
                .any(MultiblockIndex::is_dirty));
            assert_eq!(get_controller_dim("minecraft:the_end", M1), None);
        });
    }

    #[test]
    fn load_from_missing_or_malformed_file_resets_to_empty_loaded_store() {
        with_store_lock(|| {
            let files = MemoryFiles::new();
            set_loaded_for_test(true);
            register_dim("minecraft:overworld", A, &[M1], 0);
            load_from(&files);
            assert!(is_loaded());
            assert!(get_controller_dim("minecraft:overworld", M1).is_none());

            // JSON corrompido: avisa e tambem zera (nao preserva estado velho).
            set_loaded_for_test(true);
            register_dim("minecraft:overworld", A, &[M1], 0);
            files.put(FILE_NAME, b"{");
            load_from(&files);
            assert!(is_loaded());
            assert!(get_controller_dim("minecraft:overworld", M1).is_none());

            // Versao futura: recusada (nao interpreta formato desconhecido).
            files.put(
                FILE_NAME,
                br#"{"version": 2, "dimensions": {"minecraft:overworld": [
                    {"controller": [0, 64, 0], "member": [0, 64, 1]}
                ]}}"#,
            );
            load_from(&files);
            assert!(get_controller_dim("minecraft:overworld", M1).is_none());
        });
    }

    #[test]
    fn parse_dimensions_accepts_missing_version_and_rejects_unknown() {
        let text = r#"{"dimensions":{"minecraft:overworld":[
            {"controller":[0,64,0],"member":[0,64,1]}
        ]}}"#;
        let parsed = parse_dimensions(text).unwrap();
        assert_eq!(parsed.get("minecraft:overworld").unwrap().get_controller(M1), Some(A));

        let with_version = r#"{"version":1,"dimensions":{}}"#;
        assert!(parse_dimensions(with_version).unwrap().is_empty());

        assert!(parse_dimensions(r#"{"version":2,"dimensions":{}}"#).is_err());
        assert!(parse_dimensions(r#"{"version":"1","dimensions":{}}"#).is_err());
        assert!(parse_dimensions(r#"{"dimensions":[]}"#).is_err());
        assert!(parse_dimensions(r#"{"dimensions":{"minecraft:overworld":[1]}}"#).is_err());
    }

    #[test]
    fn save_if_dirty_to_writes_once_clears_dirty_and_keeps_dirty_on_failure() {
        with_store_lock(|| {
            let files = MemoryFiles::new();

            // Nao carregada: nao grava, mesmo com entradas registradas.
            register_dim("minecraft:overworld", A, &[M1], 0);
            assert!(!save_if_dirty_to(&files));
            assert!(files.bytes(FILE_NAME).is_none());

            // Carregada mas sem dirty: nao grava.
            reset();
            set_loaded_for_test(true);
            register_dim("minecraft:overworld", A, &[M1], 0);
            let mut guard = store();
            guard.dimensions.get_mut("minecraft:overworld").unwrap().clear_dirty();
            drop(guard);
            assert!(!save_if_dirty_to(&files));
            assert!(files.bytes(FILE_NAME).is_none());

            // Dirty: grava `{version:1,dimensions:{...}}` e limpa dirty.
            register_dim("minecraft:overworld", B, &[M3], 0);
            assert!(save_if_dirty_to(&files));
            let bytes = files.bytes(FILE_NAME).expect("arquivo gravado");
            let json: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(json["version"], 1);
            assert_eq!(
                json["dimensions"]["minecraft:overworld"],
                serde_json::json!([
                    {"controller": [0, 64, 0], "member": [0, 64, 1]},
                    {"controller": [10, 64, 0], "member": [10, 64, 1]}
                ])
            );
            assert!(!store()
                .dimensions
                .values()
                .any(MultiblockIndex::is_dirty));

            // Sem novas alteracoes: segunda gravacao nao acontece.
            assert!(!save_if_dirty_to(&files));

            // Falha de escrita: devolve false e mantem dirty para retry.
            register_dim("minecraft:overworld", B, &[M3], -1);
            files.set_fail_write(true);
            assert!(!save_if_dirty_to(&files));
            assert!(store()
                .dimensions
                .values()
                .any(MultiblockIndex::is_dirty));
            files.set_fail_write(false);
            assert!(save_if_dirty_to(&files));
            assert!(!store()
                .dimensions
                .values()
                .any(MultiblockIndex::is_dirty));
            let reloaded = parse_dimensions(std::str::from_utf8(&files.bytes(FILE_NAME).unwrap()).unwrap()).unwrap();
            assert_eq!(reloaded["minecraft:overworld"].get_members(A), vec![M1]);
            assert_eq!(reloaded["minecraft:overworld"].get_members(B), vec![M3]);
            // O codec Java (`Entry.CODEC.listOf()`) nao guarda prioridade:
            // reconstruir via `addEntry` deixa todos em 0, como no Java.
            assert_eq!(
                reloaded["minecraft:overworld"]
                    .priority_by_controller
                    .get(&B),
                Some(&0)
            );
        });
    }

    #[test]
    fn save_and_reload_roundtrips_multiple_dimensions_and_order() {
        with_store_lock(|| {
            let files = MemoryFiles::new();
            set_loaded_for_test(true);
            register_dim("minecraft:the_nether", C, &[M3], -1);
            register_dim("minecraft:overworld", A, &[M1, M2], 3);
            register_dim("minecraft:overworld", B, &[M3], 1);
            assert!(save_if_dirty_to(&files));

            let text = String::from_utf8(files.bytes(FILE_NAME).unwrap()).unwrap();
            let parsed = parse_dimensions(&text).unwrap();
            assert_eq!(
                parsed.keys().cloned().collect::<Vec<_>>(),
                vec![
                    "minecraft:overworld".to_string(),
                    "minecraft:the_nether".to_string()
                ]
            );
            let overworld = &parsed["minecraft:overworld"];
            assert_eq!(overworld.get_members(A), vec![M1, M2]);
            assert_eq!(overworld.get_controller(M1), Some(A));
            assert_eq!(overworld.entries()[0], Entry { controller: A, member: M1 });
            assert!(overworld.priority_by_controller.contains_key(&A));
            let nether = &parsed["minecraft:the_nether"];
            assert_eq!(nether.get_controller(M3), Some(C));

            // Reload em memoria limpa restaura o mesmo indice.
            reset();
            load_from(&files);
            assert_eq!(get_controller_dim("minecraft:overworld", M2), Some(A));
            assert_eq!(get_controller_dim("minecraft:what", M2), None);
            assert_eq!(get_members_dim("minecraft:the_nether", C), vec![M3]);
            assert_eq!(
                controllers_for_member_everywhere(M3),
                vec![
                    ("minecraft:overworld".to_string(), B),
                    ("minecraft:the_nether".to_string(), C),
                ]
            );
        });
    }

    #[test]
    fn load_accepts_legacy_bare_list_file_as_overworld() {
        with_store_lock(|| {
            let files = MemoryFiles::new();
            files.put(
                FILE_NAME,
                br#"[{"controller":[1,2,3],"member":[4,5,6]}]"#,
            );
            load_from(&files);
            assert_eq!(get_controller_dim(DEFAULT_DIMENSION, [4, 5, 6]), Some([1, 2, 3]));
            assert!(get_members_dim(DEFAULT_DIMENSION, [1, 2, 3]).contains(&[4, 5, 6]));
        });
    }
}
