//! Registro global das definicoes carregadas (NeoForge: `MultiblockDefinitions`)
//! e estado dos arquivos resolvidos (usado pela sincronizacao com o cliente).
//!
//! O estado e publicado de forma atomica: leitores pegam um `Arc` do snapshot
//! atual sem bloquear escritas; ao trocar, os listeners registrados sao
//! notificados depois de soltar o lock.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use mod_api::{Identifier, ScheduledTaskEvent, ServerHost};

use super::super::config;
use super::parse::{self, RegistrySnapshot, RegistrySnapshotBuilder};
use super::sync;
use super::types::{JsonObject, MultiblockDefinition};

type Listener = crate::callbacks::SharedCallback;

#[derive(Clone, Debug, Default)]
pub struct DefinitionsState {
    pub definitions: BTreeMap<String, Arc<MultiblockDefinition>>,
    pub resolved: BTreeMap<String, Arc<JsonObject>>,
}

static STATE: RwLock<Option<Arc<DefinitionsState>>> = RwLock::new(None);
static LISTENERS: RwLock<Vec<(u64, Listener)>> = RwLock::new(Vec::new());
static NEXT_LISTENER_ID: AtomicU64 = AtomicU64::new(1);
/// Geracao do conjunto publicado: muda a cada publicacao (equivalente a
/// identidade dos objetos `MultiblockDefinition` recriados no `/reload` do Java).
static GENERATION: AtomicU64 = AtomicU64::new(1);

/// Identidade da geracao atual de definicoes (ver `configured` no runtime).
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

fn state() -> Arc<DefinitionsState> {
    {
        let guard = STATE.read().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.as_ref() {
            return Arc::clone(state);
        }
    }
    let fresh = Arc::new(DefinitionsState::default());
    let mut guard = STATE.write().unwrap_or_else(|e| e.into_inner());
    Arc::clone(guard.get_or_insert(fresh))
}

fn publish(next: DefinitionsState) {
    let mut guard = STATE.write().unwrap_or_else(|e| e.into_inner());
    *guard = Some(Arc::new(next));
    drop(guard);
    GENERATION.fetch_add(1, Ordering::AcqRel);
    // O indice de receitas e' filtrado pela geracao das definicoes; limpar
    // forca tambem uma nova leitura de `Host::recipes_of_type` no proximo uso
    // (os arquivos de receita podem ter mudado no mesmo `/reload`).
    crate::recipes::clear_cache();
    notify_listeners();
}

fn notify_listeners() {
    let listeners: Vec<Listener> = {
        let guard = LISTENERS.read().unwrap_or_else(|e| e.into_inner());
        guard.iter().map(|(_, listener)| Arc::clone(listener)).collect()
    };
    for listener in listeners {
        listener.call();
    }
}

pub fn add_listener(listener: impl Fn() + Send + Sync + 'static) -> u64 {
    let id = NEXT_LISTENER_ID.fetch_add(1, Ordering::Relaxed);
    let mut guard = LISTENERS.write().unwrap_or_else(|e| e.into_inner());
    guard.push((id, Arc::new(listener)));
    id
}

pub fn remove_listener(id: u64) {
    let mut guard = LISTENERS.write().unwrap_or_else(|e| e.into_inner());
    guard.retain(|(existing, _)| *existing != id);
}

/// Snapshot imutavel do estado atual (definicoes + JSONs resolvidos).
pub fn snapshot() -> Arc<DefinitionsState> {
    state()
}

/// Todas as definicoes ativas na ordem de `Identifier` do Java
/// (`compareTo`: caminho primeiro, depois namespace), que e' a ordem de
/// insercao do `LinkedHashMap` de `MultiblockDefinitions` (o loader insere na
/// ordem de `FileToIdConverter.listMatchingResources`, um `TreeMap` de
/// `Identifier`). O armazenamento interno usa `BTreeMap<String, _>` (ordem de
/// namespace primeiro), entao a ordenacao e' refeita aqui.
pub fn all() -> Vec<Arc<MultiblockDefinition>> {
    let state = state();
    let mut definitions: Vec<Arc<MultiblockDefinition>> =
        state.definitions.values().map(Arc::clone).collect();
    definitions.sort_by(|left, right| compare_definition_ids(&left.id, &right.id));
    definitions
}

fn compare_definition_ids(left: &str, right: &str) -> std::cmp::Ordering {
    match (Identifier::parse(left), Identifier::parse(right)) {
        (Ok(left), Ok(right)) => left.cmp(&right),
        _ => left.cmp(right),
    }
}

pub fn get(id: &str) -> Option<Arc<MultiblockDefinition>> {
    let state = state();
    state.definitions.get(id).map(Arc::clone)
}

pub fn get_identifier(id: &Identifier) -> Option<Arc<MultiblockDefinition>> {
    get(&id.to_string())
}

/// Arquivos resolvidos ativos (o que o servidor envia ao cliente).
pub fn resolved_files() -> BTreeMap<String, Arc<JsonObject>> {
    let state = state();
    state
        .resolved
        .iter()
        .map(|(id, json)| (id.clone(), Arc::clone(json)))
        .collect()
}

/// Copia dos arquivos resolvidos ativos (sem `Arc`), no formato do
/// `MultiblockDefinitionLoader.resolvedFiles()` do Java usado pelo
/// `MultiblockDataReloader`.
pub fn resolved_files_map() -> BTreeMap<String, JsonObject> {
    let state = state();
    state
        .resolved
        .iter()
        .map(|(id, json)| (id.clone(), (**json).clone()))
        .collect()
}

fn is_disabled_example(definition: &MultiblockDefinition) -> bool {
    definition.mtype.is_example() && !config::examples_enabled()
}

/// `MultiblockDefinitions.register`: adiciona uma definicao unica e notifica.
/// Retorna erro no id duplicado (o Java lanca `IllegalStateException`).
pub fn register(definition: MultiblockDefinition) -> Result<(), String> {
    if is_disabled_example(&definition) {
        return Ok(());
    }
    let id = definition.id.clone();
    let mut next = (*state()).clone();
    if next.definitions.contains_key(&id) {
        return Err(format!("Duplicate multiblock definition: {id}"));
    }
    next.definitions.insert(id, Arc::new(definition));
    publish(next);
    Ok(())
}

/// `MultiblockDefinitions.replaceAll`: troca o conjunto inteiro (filtrando
/// exemplos desligados) e notifica.
pub fn replace_all(definitions: BTreeMap<String, MultiblockDefinition>) {
    let current = state();
    let mut filtered = BTreeMap::new();
    for (id, definition) in definitions {
        if !is_disabled_example(&definition) {
            filtered.insert(id, Arc::new(definition));
        }
    }
    publish(DefinitionsState {
        definitions: filtered,
        resolved: current.resolved.clone(),
    });
}

/// Publica definicoes e JSONs resolvidos juntos (uma unica notificacao).
pub fn replace_all_with_resolved(
    definitions: BTreeMap<String, Arc<MultiblockDefinition>>,
    resolved: BTreeMap<String, JsonObject>,
) {
    let mut active = BTreeMap::new();
    for (id, definition) in definitions {
        if !is_disabled_example(&definition) {
            active.insert(id, definition);
        }
    }
    let resolved = resolved
        .into_iter()
        .map(|(id, json)| (id, Arc::new(json)))
        .collect();
    publish(DefinitionsState {
        definitions: active,
        resolved,
    });
}

/// `MultiblockDefinitionLoader.applyResolved`: aplica os arquivos resolvidos
/// recebidos do servidor, sem resolver `extends`. Retorna quantas definicoes
/// ficaram ativas.
pub fn apply_resolved(files: &BTreeMap<String, JsonObject>, snapshot: &RegistrySnapshot) -> usize {
    let mut identifier_files: BTreeMap<Identifier, JsonObject> = BTreeMap::new();
    for (id, json) in files {
        match Identifier::parse(id) {
            Ok(identifier) => {
                identifier_files.insert(identifier, json.clone());
            }
            Err(_) => {
                log::error!("Failed to load synced multiblock definition {id}: invalid id");
            }
        }
    }
    let (definitions, enabled) = parse::apply_resolved_with_log(
        &identifier_files,
        snapshot,
        &mut |message| log::error!("{message}"),
    );
    let mut definition_map: BTreeMap<String, Arc<MultiblockDefinition>> = BTreeMap::new();
    for (id, definition) in definitions {
        definition_map.insert(id.to_string(), Arc::new(definition));
    }
    let mut resolved_map: BTreeMap<String, JsonObject> = BTreeMap::new();
    for (id, json) in enabled {
        resolved_map.insert(id.to_string(), json);
    }
    let count = definition_map.len();
    replace_all_with_resolved(definition_map, resolved_map);
    count
}

/// Serializa os arquivos resolvidos ativos em JSON (para o payload de sync).
pub fn resolved_files_json() -> String {
    let resolved = resolved_files();
    let mut map = JsonObject::new();
    for (id, json) in resolved {
        map.insert(id, mod_api::serde_json::Value::Object((*json).clone()));
    }
    mod_api::serde_json::Value::Object(map).to_string()
}

/// Le de volta o mapa de arquivos resolvidos a partir do JSON do payload.
pub fn parse_resolved_files_json(text: &str) -> Result<BTreeMap<String, JsonObject>, String> {
    let value: mod_api::serde_json::Value =
        mod_api::serde_json::from_str(text).map_err(|error| format!("invalid definitions json: {error}"))?;
    let mod_api::serde_json::Value::Object(map) = value else {
        return Err("definitions json must be an object".to_string());
    };
    let mut files = BTreeMap::new();
    for (id, value) in map {
        let mod_api::serde_json::Value::Object(json) = value else {
            return Err(format!("definition {id} must be an object"));
        };
        files.insert(id, json);
    }
    Ok(files)
}

/// Arquivos crus lidos pelo reload listener, aguardando um hook com `Host`
/// para serem resolvidos e validados (ver [`resolve_pending`]).
static PENDING_RAW: Mutex<Option<BTreeMap<String, JsonObject>>> = Mutex::new(None);

/// Resolucao em andamento (a coleta de registro e' fatiada entre ticks).
static RESOLVE_JOB: Mutex<Option<RegistrySnapshotBuilder>> = Mutex::new(None);

/// Se ha arquivos crus aguardando publicacao ou resolucao incremental em
/// andamento. Enquanto isso, o registro ainda nao tem as definicoes novas:
/// a validacao dos controladores precisa esperar em vez de invalidar.
pub fn is_resolving() -> bool {
    let job_running = RESOLVE_JOB
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some();
    if job_running {
        return true;
    }
    PENDING_RAW
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
}

/// Token do `schedule_task` usado para continuar a resolucao ("multiblk").
pub(crate) const RESOLVE_TASK_TOKEN: u64 = 0x6d75_6c74_6962_6c6b;
/// Consultas de host por passo. O orcamento de CPU do hook wasm e' de 100 ms
/// e cada consulta custa alguns ms, entao mantemos a cota bem baixa.
const RESOLVE_LOOKUPS_PER_STEP: usize = 8;

pub fn set_pending_raw(files: BTreeMap<String, JsonObject>) {
    let mut guard = PENDING_RAW.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(files);
    drop(guard);
    // O reload do data pack tambem pode ter trocado/adicionado receitas.
    crate::recipes::clear_cache();
}

/// Resolve os arquivos crus pendentes contra o registro do `host` e publica as
/// definicoes + JSONs resolvidos (e sincroniza com os jogadores online).
///
/// Retorna `true` quando as definicoes estao prontas (nada pendente e nenhum
/// trabalho em andamento); `false` quando um trabalho incremental foi iniciado
/// ou continua rodando em tasks agendadas.
pub fn resolve_pending(host: &mut dyn ServerHost) -> bool {
    {
        let guard = RESOLVE_JOB.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            // Ja existe um trabalho em andamento; a task agendada continua.
            return false;
        }
    }
    let files = {
        let mut guard = PENDING_RAW.lock().unwrap_or_else(|e| e.into_inner());
        guard.take()
    };
    let Some(files) = files else {
        return true;
    };
    let builder = RegistrySnapshotBuilder::new(files.clone());
    {
        let mut guard = PENDING_FOR_PUBLISH.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(files);
    }
    {
        let mut guard = RESOLVE_JOB.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(builder);
    }
    step_resolve(host)
}

/// Avanca um passo da resolucao. Retorna `true` quando terminou (publicou e
/// sincronizou) ou quando nao ha trabalho.
fn step_resolve(host: &mut dyn ServerHost) -> bool {
    let finished_snapshot = {
        let mut guard = RESOLVE_JOB.lock().unwrap_or_else(|e| e.into_inner());
        let Some(builder) = guard.as_mut() else {
            return true;
        };
        let done = builder.step(&*host, RESOLVE_LOOKUPS_PER_STEP);
        if !done {
            None
        } else {
            guard.take().map(RegistrySnapshotBuilder::finish)
        }
    };
    let Some(snapshot) = finished_snapshot else {
        let _ = host.schedule_task(1, RESOLVE_TASK_TOKEN);
        return false;
    };

    // O builder consome os arquivos crus ao terminar; eles ficam guardados em
    // PENDING_FOR_PUBLISH desde o inicio do trabalho.
    let files = {
        let mut guard = PENDING_FOR_PUBLISH.lock().unwrap_or_else(|e| e.into_inner());
        guard.take().unwrap_or_default()
    };
    set_registry_snapshot(snapshot.clone());
    let mut prepared: BTreeMap<Identifier, JsonObject> = BTreeMap::new();
    for (id, json) in &files {
        match Identifier::parse(id) {
            Ok(identifier) => {
                prepared.insert(identifier, json.clone());
            }
            Err(_) => log::error!("Failed to load multiblock definition {id}: invalid id"),
        }
    }
    let (definitions, synced) = parse::apply_definitions_with_log(
        &prepared,
        &snapshot,
        &mut |message| log::error!("{message}"),
    );
    let definition_map: BTreeMap<String, Arc<MultiblockDefinition>> = definitions
        .into_iter()
        .map(|(id, definition)| (id.to_string(), Arc::new(definition)))
        .collect();
    let resolved_map: BTreeMap<String, JsonObject> = synced
        .into_iter()
        .map(|(id, json)| (id.to_string(), json))
        .collect();
    // `MultiblockDataReloader.reload`: as chaves de controlador antigas sao
    // coletadas antes do reload (`resolvedFiles()` anterior).
    let previous_resolved = resolved_files_map();
    replace_all_with_resolved(definition_map, resolved_map);
    // Equivalente ao `reloadRecipes`/`pruneUnresolvedRecipes` do Java: refaz
    // o indice de receitas de multiblock (loga as receitas orfas filtradas) e
    // regenera/confere as receitas de controlador com a uniao de chaves
    // antigas+novas (`staleControllerRecipes`). No Horizon o `RecipeManager`
    // nao e' mutavel; as receitas ausentes/obsoletas so mudam no proximo data
    // load (ver `ControllerReloadReport`).
    let _ = crate::recipes::prune_unresolved_recipes(&*host);
    let next_resolved = resolved_files_map();
    let _ = crate::controller_recipes::reload_controller_recipes(
        &*host,
        &previous_resolved,
        &next_resolved,
    );
    crate::keys::ensure(&*host);
    sync::send_to_all(host);
    // Fecha o `/inmb reload` (se houver um aguardando esta publicacao): o
    // resumo so e' transmitido com as definicoes/receitas ja resolvidas.
    crate::commands::definitions_published(host);
    true
}

/// Arquivos crus do trabalho atual, para publicar ao terminar a coleta.
static PENDING_FOR_PUBLISH: Mutex<Option<BTreeMap<String, JsonObject>>> = Mutex::new(None);

/// Limpa qualquer resolucao/reload pendente (usado pelos testes que mexem no
/// registro global, inclusive depois de um panic no meio da resolucao).
#[cfg(test)]
pub fn reset_pending_resolution() {
    *PENDING_RAW.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *RESOLVE_JOB.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *PENDING_FOR_PUBLISH.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// `Hooks::scheduled_task`: continua a resolucao iniciada em
/// [`resolve_pending`]. Retorna `true` se a task era nossa.
pub fn handle_scheduled_task(host: &mut dyn ServerHost, event: &ScheduledTaskEvent<'_>) -> bool {
    if event.owner != crate::MOD_ID || event.token != RESOLVE_TASK_TOKEN {
        return false;
    }
    step_resolve(host);
    true
}

/// Guarda o snapshot de registro usado no parse (capturado quando ha `Host`).
static SNAPSHOT: Mutex<Option<RegistrySnapshot>> = Mutex::new(None);

pub fn set_registry_snapshot(snapshot: RegistrySnapshot) {
    let mut guard = SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(snapshot);
}

pub fn registry_snapshot() -> RegistrySnapshot {
    let guard = SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
    guard.clone().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    use mod_api::serde_json::json;
    use mod_api::ServerReloadListener;

    use crate::config::TestConfigGuard;
    use crate::state::REGISTRY_TEST_LOCK;
    use crate::test_support::{resolve_test_blocks, with_registered_parts, TestHost};

    /// Salva/restaura todo o estado global de definicoes (inclusive os arquivos
    /// pendentes e o job incremental) ao redor de um teste.
    struct RegistryGuard {
        state: Option<Arc<DefinitionsState>>,
        snapshot: Option<RegistrySnapshot>,
        pending_raw: Option<BTreeMap<String, JsonObject>>,
        pending_for_publish: Option<BTreeMap<String, JsonObject>>,
    }

    impl RegistryGuard {
        fn capture() -> Self {
            Self {
                state: STATE.read().unwrap_or_else(|e| e.into_inner()).clone(),
                snapshot: SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()).clone(),
                pending_raw: PENDING_RAW.lock().unwrap_or_else(|e| e.into_inner()).clone(),
                pending_for_publish: PENDING_FOR_PUBLISH
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone(),
            }
        }
    }

    impl Drop for RegistryGuard {
        fn drop(&mut self) {
            *STATE.write().unwrap_or_else(|e| e.into_inner()) = self.state.clone();
            *SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()) = self.snapshot.clone();
            *PENDING_RAW.lock().unwrap_or_else(|e| e.into_inner()) = self.pending_raw.clone();
            *PENDING_FOR_PUBLISH.lock().unwrap_or_else(|e| e.into_inner()) =
                self.pending_for_publish.clone();
            *RESOLVE_JOB.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    fn empty_registry() {
        *STATE.write().unwrap_or_else(|e| e.into_inner()) =
            Some(Arc::new(DefinitionsState::default()));
    }

    fn json_object(value: mod_api::serde_json::Value) -> JsonObject {
        value.as_object().expect("object").clone()
    }

    fn definition_json(id: &str, kind: &str, block: &str) -> JsonObject {
        json_object(json!({
            "schema_version": 2,
            "id": id,
            "type": kind,
            "capabilities": {},
            "pattern": {
                "anchor": "C",
                "layers": [["ACA"]],
                "matchers": {"A": block}
            }
        }))
    }

    fn definition(id: &str, kind: &str, block: &str) -> MultiblockDefinition {
        let raw = definition_json(id, kind, block);
        let snapshot = RegistrySnapshot {
            blocks: [block.to_string()].into_iter().collect(),
            block_properties: Default::default(),
            items: Default::default(),
        };
        parse::decode_and_create(
            &Identifier::parse(id).expect("valid definition id"),
            &raw,
            &snapshot,
        )
        .expect("decode definition")
    }

    #[test]
    fn publish_notifies_listeners_bumps_generation_and_rejects_duplicates() {
        let _lock = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = RegistryGuard::capture();
        empty_registry();

        let notifications = Arc::new(AtomicUsize::new(0));
        let counter = notifications.clone();
        let listener = add_listener(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        let before = generation();
        let first = definition(
            "infinity_nexus_multiblock:registry_one",
            "storage",
            "minecraft:stone",
        );
        register(first.clone()).expect("first register");
        assert_eq!(notifications.load(Ordering::SeqCst), 1);
        assert_eq!(generation(), before + 1);
        assert!(get("infinity_nexus_multiblock:registry_one").is_some());
        assert!(get_identifier(&Identifier::parse("infinity_nexus_multiblock:registry_one").unwrap()).is_some());
        assert_eq!(all().len(), 1);

        let duplicate = register(first).expect_err("duplicate id");
        assert!(duplicate.contains("Duplicate"), "unexpected error: {duplicate}");
        assert_eq!(notifications.load(Ordering::SeqCst), 1);
        assert_eq!(generation(), before + 1);
        assert_eq!(all().len(), 1);

        // replace_all mantem os JSONs resolvidos e notifica uma vez.
        let resolved = BTreeMap::from([(
            "infinity_nexus_multiblock:registry_one".to_string(),
            definition_json(
                "infinity_nexus_multiblock:registry_one",
                "storage",
                "minecraft:stone",
            ),
        )]);
        replace_all_with_resolved(BTreeMap::new(), resolved.clone());
        assert_eq!(resolved_files_map(), resolved);
        let after_resolved = notifications.load(Ordering::SeqCst);
        let mut replacement = BTreeMap::new();
        replacement.insert(
            "infinity_nexus_multiblock:registry_two".to_string(),
            definition(
                "infinity_nexus_multiblock:registry_two",
                "storage",
                "minecraft:stone",
            ),
        );
        replace_all(replacement);
        assert_eq!(notifications.load(Ordering::SeqCst), after_resolved + 1);
        assert!(get("infinity_nexus_multiblock:registry_one").is_none());
        assert!(get("infinity_nexus_multiblock:registry_two").is_some());
        assert_eq!(resolved_files_map(), resolved);

        // Listener removido nao e' mais chamado; remover id desconhecido e' no-op.
        remove_listener(listener);
        remove_listener(u64::MAX);
        let after_remove = notifications.load(Ordering::SeqCst);
        register(definition(
            "infinity_nexus_multiblock:registry_three",
            "storage",
            "minecraft:stone",
        ))
        .expect("third register");
        assert_eq!(notifications.load(Ordering::SeqCst), after_remove);
    }

    #[test]
    fn examples_are_filtered_unless_enabled_in_config() {
        let _lock = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = RegistryGuard::capture();
        let _config = TestConfigGuard::acquire();
        assert!(!config::examples_enabled());
        empty_registry();

        let example_id = "infinity_nexus_multiblock:registry_example";
        let example = definition(example_id, "storage_exemple", "minecraft:stone");
        register(example.clone()).expect("disabled example register is silent");
        assert!(get(example_id).is_none());
        replace_all(BTreeMap::from([(example_id.to_string(), example.clone())]));
        assert!(get(example_id).is_none());
        replace_all_with_resolved(
            BTreeMap::from([(example_id.to_string(), Arc::new(example.clone()))]),
            BTreeMap::new(),
        );
        assert!(get(example_id).is_none());

        config::load("enable_exemples = true\n");
        register(example.clone()).expect("enabled example register");
        assert!(get(example_id).is_some());
        let count = apply_resolved(
            &BTreeMap::from([(
                example_id.to_string(),
                definition_json(example_id, "storage_exemple", "minecraft:stone"),
            )]),
            &RegistrySnapshot {
                blocks: ["minecraft:stone".to_string()].into_iter().collect(),
                block_properties: Default::default(),
                items: Default::default(),
            },
        );
        assert_eq!(count, 1);
        assert!(get(example_id).is_some());
    }

    #[test]
    fn apply_resolved_and_json_roundtrip_validate_inputs() {
        let _lock = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = RegistryGuard::capture();
        empty_registry();

        let snapshot = RegistrySnapshot {
            blocks: ["minecraft:stone".to_string()].into_iter().collect(),
            block_properties: Default::default(),
            items: Default::default(),
        };
        let good_id = "infinity_nexus_multiblock:apply_good";
        let mut files = BTreeMap::new();
        files.insert(
            good_id.to_string(),
            definition_json(good_id, "storage", "minecraft:stone"),
        );
        // Id invalido e' logado e ignorado, sem entrar no resolvido.
        files.insert(
            "not a valid id".to_string(),
            definition_json("not a valid id", "storage", "minecraft:stone"),
        );
        // Arquivo com bloco desconhecido falha no decode e nao e' publicado.
        let bad_block_id = "infinity_nexus_multiblock:apply_bad_block";
        files.insert(
            bad_block_id.to_string(),
            definition_json(bad_block_id, "storage", "minecraft:missing_block"),
        );
        let count = apply_resolved(&files, &snapshot);
        assert_eq!(count, 1);
        assert!(get(good_id).is_some());
        assert!(get(bad_block_id).is_none());
        let resolved = resolved_files_map();
        assert_eq!(resolved.len(), 1);
        assert!(resolved.contains_key(good_id));

        let text = resolved_files_json();
        let roundtrip = parse_resolved_files_json(&text).expect("json roundtrip");
        assert_eq!(roundtrip, resolved);

        assert!(parse_resolved_files_json("{not json").is_err());
        assert!(parse_resolved_files_json("[1,2,3]").is_err());
        assert!(parse_resolved_files_json(r#"{"mymod:bad": 7}"#).is_err());
        assert!(parse_resolved_files_json("{}").expect("empty object").is_empty());
    }

    #[test]
    fn resolve_pending_steps_through_schedule_and_publishes_once() {
        let _global = crate::network::lock_global_client_test();
        let _lock = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = RegistryGuard::capture();
        empty_registry();
        let block_names = [
            "minecraft:stone",
            "minecraft:dirt",
            "minecraft:granite",
            "minecraft:diorite",
            "minecraft:andesite",
            "minecraft:gravel",
            "minecraft:sand",
            "minecraft:obsidian",
            "minecraft:bedrock",
        ];
        let mut raw = BTreeMap::new();
        for (index, block) in block_names.iter().enumerate() {
            let id = format!("infinity_nexus_multiblock:resolve_step_{index}");
            raw.insert(id.clone(), definition_json(&id, "storage", block));
        }
        assert_eq!(raw.len(), 9);

        with_registered_parts(|| {
            // O fixture de registro reinstala as tabelas de blocos; resolve os
            // blocos de teste depois disso, no mesmo thread.
            resolve_test_blocks();
            let mut host = TestHost::new();
            host.join_player(1, 2);
            host.sent_to_players.clear();
            set_pending_raw(raw.clone());
            assert!(is_resolving());
            assert!(!resolve_pending(&mut host));
            assert_eq!(host.scheduled.len(), 1);
            assert_eq!(host.scheduled[0], (1, RESOLVE_TASK_TOKEN));
            assert!(is_resolving());
            assert_eq!(all().len(), 0);

            // Job em andamento: um novo resolve_pending nao reinicia o trabalho.
            assert!(!resolve_pending(&mut host));

            // Task de outro mod/token nao e' nossa.
            let foreign = ScheduledTaskEvent {
                id: mod_api::TaskId(1),
                owner: "other_mod",
                token: RESOLVE_TASK_TOKEN,
            };
            assert!(!handle_scheduled_task(&mut host, &foreign));
            let wrong_token = ScheduledTaskEvent {
                id: mod_api::TaskId(1),
                owner: crate::MOD_ID,
                token: 7,
            };
            assert!(!handle_scheduled_task(&mut host, &wrong_token));
            assert_eq!(all().len(), 0);

            let ours = ScheduledTaskEvent {
                id: mod_api::TaskId(1),
                owner: crate::MOD_ID,
                token: RESOLVE_TASK_TOKEN,
            };
            assert!(handle_scheduled_task(&mut host, &ours));
            assert!(!is_resolving());
            assert_eq!(all().len(), 9);
            assert_eq!(resolved_files_map().len(), 9);
            assert_eq!(registry_snapshot().blocks.len(), 9);
            assert_eq!(host.sent_to_players.len(), 1);
            assert_eq!(
                host.sent_to_players[0].1,
                mod_api::PayloadId(sync::SYNC_PAYLOAD_ID.into())
            );
            let payload: sync::DefinitionsSyncPayload =
                mod_api::decode_payload(&host.sent_to_players[0].2 .0)
                    .expect("decode sync payload");
            assert_eq!(
                parse_resolved_files_json(&payload.join()).expect("payload json"),
                resolved_files_map()
            );

            // Sem nada pendente resolve_pending e' no-op imediato.
            assert!(resolve_pending(&mut host));
            assert!(handle_scheduled_task(&mut host, &ours));
        });
    }

    #[test]
    fn reload_listener_prepare_apply_stores_raw_files_for_resolution() {
        let _global = crate::network::lock_global_client_test();
        let _lock = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = RegistryGuard::capture();
        empty_registry();

        let id = |text: &str| Identifier::parse(text).expect("identifier");
        // O contexto recebe os ids ja convertidos pelo `FileToIdConverter`
        // (`<ns>:<path>`), exatamente como o engine entrega ao `prepare`.
        let files = BTreeMap::from([
            (
                id("infinity_nexus_multiblock:reloaded"),
                br#"{"schema_version":2,"id":"infinity_nexus_multiblock:reloaded","type":"storage","capabilities":{},"pattern":{"anchor":"C","layers":[["ACA"]],"matchers":{"A":"minecraft:stone"}}}"#.to_vec(),
            ),
            (id("infinity_nexus_multiblock:broken"), b"{not json".to_vec()),
            (id("infinity_nexus_multiblock:array"), b"[1,2]".to_vec()),
        ]);
        let reload_files =
            <mod_api::__private::reload::ReloadFiles as mod_api::__private::game::ReloadFilesNew>::new(
                files,
            );
        let context = <mod_api::ServerReloadContext as mod_api::__private::game::ReloadContextNew>::new(
            reload_files,
        );
        let listener = crate::definitions::reload::DefinitionsListener::new();
        let apply = listener.prepare(&context).expect("prepare");
        // Antes do apply nada foi publicado nem guardado.
        assert!(!is_resolving());
        assert_eq!(all().len(), 0);
        apply.apply();
        // Apenas o objeto JSON valido foi guardado como pendente.
        assert!(is_resolving());
        let stored = PENDING_RAW
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .expect("pending raw after apply");
        assert_eq!(stored.len(), 1);
        assert!(stored.contains_key("infinity_nexus_multiblock:reloaded"));

        with_registered_parts(|| {
            resolve_test_blocks();
            let mut host = TestHost::new();
            assert!(resolve_pending(&mut host));
            assert!(!is_resolving());
            assert!(get("infinity_nexus_multiblock:reloaded").is_some());
            assert_eq!(resolved_files_map().len(), 1);
        });
    }
}
