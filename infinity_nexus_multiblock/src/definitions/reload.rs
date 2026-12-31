//! Listener de reload do servidor para `data/<ns>/multiblock/*.json`.
//!
//! O `prepare` le os arquivos do pack (com overrides) e o `apply` publicado
//! guarda os JSONs crus como pendentes. A resolucao/validacao precisa de um
//! `Host` (blocos, propriedades, itens) e roda no proximo hook com host
//! (`datapack_sync`/`server_started`, via [`registry::resolve_pending`]), que
//! tambem dispara a sincronizacao com os clientes.
//!
//! Alem do listener, [`read_server_definition_files`] le os mesmos arquivos
//! pelo `ResourcesHost` (`PackType::ServerData`) para o comando `/inmb reload`:
//! chamar o comando vanilla `reload` de dentro de um hook wasm aninha a
//! execucao dos listeners do engine na chamada do hook e estoura o orcamento
//! de CPU/parede do wasm (o grupo do mod e' parado). O `/reload` vanilla
//! continua acionando este listener normalmente.

use std::collections::BTreeMap;

use mod_api::{
    FileToIdConverter, Identifier, PackType, ReloadApply, ReloadResourceError, ServerHost,
    ServerReloadContext, ServerReloadListener,
};

use super::registry;
use super::types::JsonObject;

/// Id do listener no Java (`MultiblockReloadListeners.DEFINITIONS_LISTENER`:
/// `Identifier.fromNamespaceAndPath(MOD_ID, "multiblock_definitions")`).
pub const LISTENER_ID: &str = "infinity_nexus_multiblock:multiblock_definitions";
pub const DIRECTORY: &str = "multiblock";
/// Sufixo dos arquivos de definicao no data pack.
pub const DEFINITION_SUFFIX: &str = ".json";

pub struct DefinitionsListener;

impl DefinitionsListener {
    pub fn new() -> Self {
        Self
    }
}

impl ServerReloadListener for DefinitionsListener {
    fn prepare(
        &self,
        context: &ServerReloadContext,
    ) -> Result<Box<dyn ReloadApply>, ReloadResourceError> {
        let mut prepared: BTreeMap<String, JsonObject> = BTreeMap::new();
        for id in context.list() {
            let Some(bytes) = context.read(id) else {
                continue;
            };
            let value: mod_api::serde_json::Value = match mod_api::serde_json::from_slice(bytes) {
                Ok(value) => value,
                Err(error) => {
                    log::error!("Failed to parse multiblock definition {id}: {error}");
                    continue;
                }
            };
            match value {
                mod_api::serde_json::Value::Object(object) => {
                    prepared.insert(id.to_string(), object);
                }
                _ => {
                    log::error!("Failed to parse multiblock definition {id}: expected an object");
                }
            }
        }
        Ok(<dyn ReloadApply>::new(move || {
            registry::set_pending_raw(prepared);
        }))
    }
}

/// Converte o id do listener para `Identifier` (sempre valido).
pub fn listener_identifier() -> Identifier {
    Identifier::parse(LISTENER_ID).expect("valid reload listener id")
}

/// Conversor `data/<ns>/multiblock/<path>.json` -> `<ns>:<path>`.
pub fn converter() -> Option<FileToIdConverter> {
    FileToIdConverter::json(DIRECTORY).ok()
}

/// Converte um id de recurso do data pack (`ns:multiblock/<path>.json`, o
/// formato de `ResourcesHost::list_resources`/`resource`) no id de definicao
/// (`ns:<path>`), o mesmo que o `FileToIdConverter` do listener entrega.
/// Aceita tambem o id sem o prefixo `multiblock/` (listado por diretorio).
pub fn definition_id_from_resource_id(resource_id: &Identifier) -> Option<Identifier> {
    let path = resource_id.path();
    let path = match path.strip_prefix("multiblock/") {
        Some(rest) => rest,
        // Um id sem diretorio (`ns:arquivo.json`) tambem e' aceito; qualquer
        // outro diretorio fica de fora.
        None if !path.contains('/') => path,
        None => return None,
    };
    let definition_path = path.strip_suffix(DEFINITION_SUFFIX)?;
    if definition_path.is_empty() || resource_id.namespace().is_empty() {
        return None;
    }
    let id = Identifier::from_parts(resource_id.namespace(), definition_path).ok()?;
    if id.namespace().is_empty() || id.path().is_empty() {
        return None;
    }
    Some(id)
}

/// Faz o parse dos arquivos crus (id de recurso + bytes ou `None` quando a
/// leitura falhou) em JSONs de definicao, com os mesmos logs/descarte do
/// `DefinitionsListener::prepare`.
pub fn parse_definition_entries<I>(entries: I) -> BTreeMap<String, JsonObject>
where
    I: IntoIterator<Item = (Identifier, Option<Vec<u8>>)>,
{
    let mut prepared: BTreeMap<String, JsonObject> = BTreeMap::new();
    for (resource_id, bytes) in entries {
        let Some(definition_id) = definition_id_from_resource_id(&resource_id) else {
            log::warn!("Ignoring multiblock resource outside the multiblock directory: {resource_id}");
            continue;
        };
        let Some(bytes) = bytes else {
            log::error!("Failed to read multiblock definition {definition_id}");
            continue;
        };
        let value: mod_api::serde_json::Value = match mod_api::serde_json::from_slice(&bytes) {
            Ok(value) => value,
            Err(error) => {
                log::error!("Failed to parse multiblock definition {definition_id}: {error}");
                continue;
            }
        };
        match value {
            mod_api::serde_json::Value::Object(object) => {
                prepared.insert(definition_id.to_string(), object);
            }
            _ => {
                log::error!(
                    "Failed to parse multiblock definition {definition_id}: expected an object"
                );
            }
        }
    }
    prepared
}

/// Le `data/<ns>/multiblock/*.json` do pack de dados selecionado no
/// servidor pelo `ResourcesHost` (`PackType::ServerData`, a view publicada do
/// ultimo load/reload de data packs; nao forca releitura de arquivos em
/// disco). Como no `MultiblockDefinitionLoader.reloadFrom` do Java, diretorio
/// vazio ou arquivos todos invalidos produzem um mapa vazio (0 definicoes,
/// limpa as atuais) e nao sao erro; cada arquivo com problema e' logado e
/// ignorado. `ResourcesHost::list_resources` devolve lista vazia tanto para
/// diretorio vazio quanto para lado sem a pilha de data packs (nao ha API
/// para distinguir); o comando so roda no servidor, onde a pilha de
/// `ServerData` existe.
pub fn read_server_definition_files(
    host: &dyn ServerHost,
) -> Result<BTreeMap<String, JsonObject>, String> {
    let resources = host.list_resources(PackType::ServerData, DIRECTORY, DEFINITION_SUFFIX);
    let entries = resources.into_iter().map(|resource_id| {
        let bytes = host.resource(PackType::ServerData, &resource_id);
        (resource_id, bytes)
    });
    let prepared = parse_definition_entries(entries);
    Ok(prepared)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::serde_json::json;

    #[test]
    fn listener_id_matches_java_and_converter_uses_multiblock_directory() {
        assert_eq!(
            LISTENER_ID,
            "infinity_nexus_multiblock:multiblock_definitions"
        );
        assert_eq!(
            listener_identifier().to_string(),
            "infinity_nexus_multiblock:multiblock_definitions"
        );
        assert_eq!(DIRECTORY, "multiblock");
        assert_eq!(DEFINITION_SUFFIX, ".json");
        assert!(converter().is_some());
    }

    #[test]
    fn definition_id_converts_multiblock_resource_ids() {
        let id = |text: &str| Identifier::parse(text).expect("id");
        let convert = |text: &str| {
            definition_id_from_resource_id(&id(text)).map(|value| value.to_string())
        };
        assert_eq!(
            convert("infinity_nexus_multiblock:multiblock/obsidian_furnace.json").as_deref(),
            Some("infinity_nexus_multiblock:obsidian_furnace")
        );
        assert_eq!(
            convert("mymod:multiblock/nested/deep.json").as_deref(),
            Some("mymod:nested/deep")
        );
        // Id sem o prefixo do diretorio (listado por diretorio) tambem vale.
        assert_eq!(
            convert("mymod:obsidian_furnace.json").as_deref(),
            Some("mymod:obsidian_furnace")
        );
        assert_eq!(convert("mymod:multiblock/.json"), None);
        assert_eq!(convert("mymod:multiblock/other.toml"), None);
        assert_eq!(convert("mymod:multiblock/"), None);
    }

    #[test]
    fn parse_definition_entries_keeps_valid_objects_and_skips_bad_files() {
        let id = |text: &str| Identifier::parse(text).expect("id");
        let entries = vec![
            (
                id("mymod:multiblock/good.json"),
                Some(br#"{"id":"mymod:good"}"#.to_vec()),
            ),
            (id("mymod:multiblock/missing.json"), None),
            (
                id("mymod:multiblock/broken.json"),
                Some(b"{not json".to_vec()),
            ),
            (id("mymod:multiblock/array.json"), Some(b"[1,2]".to_vec())),
            (
                id("mymod:other/skipped.json"),
                Some(br#"{"id":"mymod:skipped"}"#.to_vec()),
            ),
            (
                id("mymod:multiblock/nested/second.json"),
                Some(br#"{"id":"mymod:second"}"#.to_vec()),
            ),
        ];
        let prepared = parse_definition_entries(entries);
        let keys: Vec<&str> = prepared.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["mymod:good", "mymod:nested/second"]);
        assert_eq!(
            prepared["mymod:good"],
            match json!({"id": "mymod:good"}) {
                mod_api::serde_json::Value::Object(object) => object,
                _ => unreachable!(),
            }
        );
    }
}
