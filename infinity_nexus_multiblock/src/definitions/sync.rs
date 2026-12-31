//! Sincronizacao cliente-servidor das definicoes resolvidas
//! (NeoForge: `MultiblockDefinitionSyncPayload`).
//!
//! O payload leva o JSON completo (mapa `id -> objeto resolvido`) quebrado
//! em partes de ate [`CHUNK_BYTES`] bytes, porque o codec tipado do Horizon
//! limita cada `String` a [`mod_api::PAYLOAD_MAX_STRING_BYTES`] bytes.

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::payload_tokens::TokenSlot;
use mod_api::{
    ClientHost, PayloadId, PayloadSendError, PlayerRef, Registrar, ServerHost, ToClient,
};

use super::parse::RegistrySnapshotBuilder;
use super::registry;
use super::types::JsonObject;

pub const SYNC_PAYLOAD_ID: &str = "infinity_nexus_multiblock:multiblock_definitions";
const MAX_JSON_LENGTH: usize = 2_097_152;
/// Abaixo de `PAYLOAD_MAX_STRING_BYTES` (4096) com folga.
const CHUNK_BYTES: usize = 3800;

#[derive(Debug, mod_api::PayloadCodec)]
pub struct DefinitionsSyncPayload {
    chunks: Vec<String>,
}

impl DefinitionsSyncPayload {
    pub fn from_json(json: &str) -> Self {
        Self {
            chunks: split_chunks(json, CHUNK_BYTES),
        }
    }

    pub fn join(&self) -> String {
        let mut out = String::new();
        for chunk in &self.chunks {
            out.push_str(chunk);
        }
        out
    }

    pub fn total_bytes(&self) -> usize {
        self.chunks.iter().map(String::len).sum()
    }
}

fn split_chunks(text: &str, max_bytes: usize) -> Vec<String> {
    if text.len() <= max_bytes {
        return vec![text.to_string()];
    }
    let mut chunks = Vec::new();
    let mut start = 0usize;
    let bytes = text.as_bytes();
    while start < text.len() {
        let mut end = (start + max_bytes).min(text.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            // Um unico caractere maior que o limite nao cabe; avanca um char.
            end = text[start..]
                .char_indices()
                .nth(1)
                .map(|(index, _)| start + index)
                .unwrap_or(text.len());
        }
        let _ = bytes;
        chunks.push(text[start..end].to_string());
        start = end;
    }
    chunks
}

static SYNC_TOKEN: TokenSlot<ToClient<DefinitionsSyncPayload>> = TokenSlot::new();

/// Limpa o token de sync registrado (ver `network::clear_test_tokens`).
#[cfg(test)]
pub(crate) fn clear_test_token() {
    SYNC_TOKEN.clear();
}

/// Registra o payload clientbound `infinity_nexus_multiblock:multiblock_definitions`.
pub fn register(r: &mut dyn Registrar) {
    let mut event = r.payload_handlers();
    let mut registrar = event.registrar("1");
    let token = registrar.play_to_client_typed::<DefinitionsSyncPayload>(
        PayloadId(SYNC_PAYLOAD_ID.into()),
        |value, context| {
            let Ok(host) = context.client_host() else {
                return Ok(());
            };
            apply_on_client(host, &value);
            Ok(())
        },
    );
    SYNC_TOKEN.set(token);
}

struct ClientResolveJob {
    files: BTreeMap<String, JsonObject>,
    builder: RegistrySnapshotBuilder,
}

/// Trabalho de aplicacao no cliente, fatiado entre ticks (mesmo motivo do
/// lado servidor: o callback do payload/hook tem orcamento curto de CPU).
static CLIENT_JOB: Mutex<Option<ClientResolveJob>> = Mutex::new(None);
const CLIENT_LOOKUPS_PER_STEP: usize = 8;

/// Handler do cliente: reconstroi o JSON e enfileira a aplicacao via
/// `applyResolved` (processada em passos no `client_tick_post`).
fn apply_on_client(_host: &mut dyn ClientHost, payload: &DefinitionsSyncPayload) {
    if payload.total_bytes() > MAX_JSON_LENGTH {
        log::error!("Synced multiblock definitions exceed {MAX_JSON_LENGTH} bytes");
        return;
    }
    let text = payload.join();
    let files = match registry::parse_resolved_files_json(&text) {
        Ok(files) => files,
        Err(error) => {
            log::error!("Failed to parse synced multiblock definitions: {error}");
            return;
        }
    };
    let builder = RegistrySnapshotBuilder::new(files.clone());
    let mut guard = CLIENT_JOB.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(ClientResolveJob { files, builder });
}

/// Avanca a aplicacao das definicoes sincronizadas no cliente (chamado no
/// `client_tick_post`).
pub fn tick_client(host: &mut dyn ClientHost) {
    let finished = {
        let mut guard = CLIENT_JOB.lock().unwrap_or_else(|e| e.into_inner());
        let Some(job) = guard.as_mut() else {
            return;
        };
        if !job.builder.step(&*host, CLIENT_LOOKUPS_PER_STEP) {
            return;
        }
        guard.take().map(|job| (job.files, job.builder.finish()))
    };
    let Some((files, snapshot)) = finished else {
        return;
    };
    registry::set_registry_snapshot(snapshot.clone());
    registry::apply_resolved(&files, &snapshot);
}

fn payload_from_registry() -> Option<DefinitionsSyncPayload> {
    let json = registry::resolved_files_json();
    if json.len() > MAX_JSON_LENGTH {
        log::error!("Multiblock definitions for sync exceed {MAX_JSON_LENGTH} bytes");
        return None;
    }
    Some(DefinitionsSyncPayload::from_json(&json))
}

/// Envia as definicoes resolvidas atuais para um jogador.
pub fn send_to_player(host: &mut dyn ServerHost, player: PlayerRef) {
    let Some(token) = SYNC_TOKEN.get() else {
        return;
    };
    let Some(payload) = payload_from_registry() else {
        return;
    };
    if let Err(error) = token.send(host, player, &payload) {
        // No join inicial o `datapack_sync` roda antes da conexao de play; o
        // `player_logged_in` reenvia em seguida.
        if !matches!(error, PayloadSendError::StaleEpoch) {
            log::error!("Failed to send multiblock definitions: {error:?}");
        }
    }
}

/// Envia as definicoes resolvidas atuais para todos os jogadores online.
pub fn send_to_all(host: &mut dyn ServerHost) {
    let Some(token) = SYNC_TOKEN.get() else {
        return;
    };
    let Some(payload) = payload_from_registry() else {
        return;
    };
    match token.send_to_all(host, &payload) {
        Ok(results) => {
            for (_, outcome) in results {
                if let Err(error) = outcome {
                    if !matches!(error, PayloadSendError::StaleEpoch) {
                        log::error!("Failed to send multiblock definitions: {error:?}");
                    }
                }
            }
        }
        Err(error) => {
            if !matches!(error, PayloadSendError::StaleEpoch) {
                log::error!("Failed to send multiblock definitions: {error:?}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;

    use mod_api::serde_json::json;
    use mod_api::{EntityRef, Identifier, WorldEpoch};

    use crate::definitions::types::{JsonObject, MultiblockDefinition};
    use crate::state::REGISTRY_TEST_LOCK;
    use crate::test_support::{with_registered_parts, TestHost};

    fn test_player(id: u32) -> PlayerRef {
        mod_api::__private::game::player_ref(
            EntityRef::new(WorldEpoch::new(1), id),
            id as u128,
        )
    }

    fn object(value: mod_api::serde_json::Value) -> JsonObject {
        value.as_object().expect("object").clone()
    }

    fn definition_object(id: &str, matcher: &str) -> JsonObject {
        object(json!({
            "schema_version": 2,
            "id": id,
            "type": "storage",
            "capabilities": {},
            "pattern": {
                "anchor": "C",
                "layers": [["ACA"]],
                "matchers": {"A": matcher}
            }
        }))
    }

    fn install_blocks(names: &[&str]) {
        use horizon_mod_runtime::block_definitions::BlockDefinition;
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
            BlockDefinition::new(&[&Default::default()], 0).map_err(|error| format!("{error:?}"))
        };
        mod_api::__private::resolve_block_keys(names.iter().copied(), definition)
            .expect("resolve test blocks");
    }

    fn save_registry() -> (
        BTreeMap<String, MultiblockDefinition>,
        BTreeMap<String, JsonObject>,
        crate::definitions::parse::RegistrySnapshot,
    ) {
        let definitions = registry::all()
            .into_iter()
            .map(|definition| (definition.id.clone(), (*definition).clone()))
            .collect();
        let resolved = registry::resolved_files_map();
        let snapshot = registry::registry_snapshot();
        (definitions, resolved, snapshot)
    }

    fn restore_registry(
        saved: (
            BTreeMap<String, MultiblockDefinition>,
            BTreeMap<String, JsonObject>,
            crate::definitions::parse::RegistrySnapshot,
        ),
    ) {
        let (definitions, resolved, snapshot) = saved;
        let definitions = definitions
            .into_iter()
            .map(|(id, definition)| (id, std::sync::Arc::new(definition)))
            .collect();
        registry::replace_all_with_resolved(definitions, resolved);
        registry::set_registry_snapshot(snapshot);
        registry::reset_pending_resolution();
        let mut guard = CLIENT_JOB.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }

    fn clear_client_job() {
        let mut guard = CLIENT_JOB.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }

    #[test]
    fn split_chunks_preserves_text_and_utf8_boundaries() {
        assert_eq!(split_chunks("", 10), vec![String::new()]);
        assert_eq!(split_chunks("short", 10), vec!["short".to_string()]);
        let text = "abc\u{e9}\u{1f600}defghijklmnopqrstuvwxyz";
        let chunks = split_chunks(text, 4);
        assert_eq!(chunks.concat(), text);
        for chunk in &chunks {
            assert!(!chunk.is_empty());
            assert!(chunk.len() <= 4, "chunk exceeds limit: {}", chunk.len());
        }
        // Um unico caractere maior que o limite avanca sozinho.
        let huge_char = "\u{1f600}\u{1f600}";
        let chunks = split_chunks(huge_char, 1);
        assert_eq!(chunks.concat(), huge_char);
        assert_eq!(chunks.len(), 2);
        // From_json/join/total_bytes e roundtrip pelo codec tipado.
        let long = format!("{}{}", "a".repeat(CHUNK_BYTES - 1), "\u{e9}b");
        let payload = DefinitionsSyncPayload::from_json(&long);
        assert!(payload.chunks.len() >= 2);
        assert_eq!(payload.join(), long);
        assert_eq!(payload.total_bytes(), long.len());
        for chunk in &payload.chunks {
            assert!(chunk.len() <= CHUNK_BYTES);
        }
        let bytes = mod_api::encode_payload(&payload, 1 << 20).expect("encode");
        let decoded: DefinitionsSyncPayload =
            mod_api::decode_payload(&bytes).expect("decode");
        assert_eq!(decoded.join(), long);
    }

    #[test]
    fn apply_on_client_rejects_oversize_and_malformed_payloads() {
        let _global = crate::network::lock_global_client_test();
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved = save_registry();
        clear_client_job();
        let mut host = TestHost::new();

        // Acima de MAX_JSON_LENGTH (2 MiB) e' recusado sem montar o JSON.
        let oversize = DefinitionsSyncPayload {
            chunks: vec!["x".repeat(MAX_JSON_LENGTH + 1)],
        };
        apply_on_client(&mut host, &oversize);
        assert!(CLIENT_JOB.lock().unwrap().is_none());

        // JSON invalido ou que nao e' objeto.
        apply_on_client(&mut host, &DefinitionsSyncPayload::from_json("{not json"));
        assert!(CLIENT_JOB.lock().unwrap().is_none());
        apply_on_client(&mut host, &DefinitionsSyncPayload::from_json("[1,2,3]"));
        assert!(CLIENT_JOB.lock().unwrap().is_none());
        assert!(registry::parse_resolved_files_json("[]").is_err());
        assert!(registry::parse_resolved_files_json(
            r#"{"mymod:bad": 7}"#
        )
        .is_err());

        // JSON valido enfileira o trabalho e tick_client sem trabalho e' no-op.
        let file_id = "infinity_nexus_multiblock:sync_parse_test";
        let files = BTreeMap::from([(
            file_id.to_string(),
            definition_object(file_id, "minecraft:stone"),
        )]);
        let text = serde_json_files_json(&files);
        apply_on_client(&mut host, &DefinitionsSyncPayload::from_json(&text));
        assert!(CLIENT_JOB.lock().unwrap().is_some());
        clear_client_job();
        tick_client(&mut host);
        assert!(CLIENT_JOB.lock().unwrap().is_none());

        restore_registry(saved);
    }

    fn serde_json_files_json(files: &BTreeMap<String, JsonObject>) -> String {
        let mut map = JsonObject::new();
        for (id, object) in files {
            map.insert(
                id.clone(),
                mod_api::serde_json::Value::Object(object.clone()),
            );
        }
        mod_api::serde_json::Value::Object(map).to_string()
    }

    #[test]
    fn tick_client_applies_synced_definitions_in_quota_steps() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved = save_registry();
        clear_client_job();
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
        install_blocks(&block_names);
        let mut host = TestHost::new();
        host.inner
            .registries
            .resolve_items([Identifier::parse("minecraft:stone").expect("item id")])
            .expect("resolve items");

        registry::replace_all_with_resolved(BTreeMap::new(), BTreeMap::new());
        let mut files = BTreeMap::new();
        for (index, block) in block_names.iter().enumerate() {
            let id = format!("infinity_nexus_multiblock:sync_step_{index}");
            files.insert(id.clone(), definition_object(&id, block));
        }
        assert_eq!(files.len(), 9);
        let text = serde_json_files_json(&files);
        apply_on_client(&mut host, &DefinitionsSyncPayload::from_json(&text));
        assert_eq!(registry::all().len(), 0);

        // 9 consultas de bloco: a primeira chamada com cota 8 nao termina.
        tick_client(&mut host);
        assert!(CLIENT_JOB.lock().unwrap().is_some());
        assert_eq!(registry::all().len(), 0);

        tick_client(&mut host);
        assert!(CLIENT_JOB.lock().unwrap().is_none());
        let definitions = registry::all();
        assert_eq!(definitions.len(), 9);
        for definition in &definitions {
            assert!(definition.id.starts_with("infinity_nexus_multiblock:sync_step_"));
        }
        // apply_resolved publica os arquivos resolvidos para o proximo sync.
        let resolved = registry::resolved_files_map();
        assert_eq!(resolved.len(), 9);
        assert_eq!(
            registry::parse_resolved_files_json(&registry::resolved_files_json())
                .expect("roundtrip resolved json"),
            resolved
        );

        restore_registry(saved);
    }

    #[test]
    fn send_to_player_and_all_record_typed_payloads_from_registry() {
        let _global = crate::network::lock_global_client_test();
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved = save_registry();
        let file_id = "infinity_nexus_multiblock:sync_send_test";
        let files = BTreeMap::from([(
            file_id.to_string(),
            definition_object(file_id, "minecraft:stone"),
        )]);
        registry::replace_all_with_resolved(BTreeMap::new(), files.clone());
        let expected_json = registry::resolved_files_json();
        install_blocks(&["minecraft:stone"]);

        with_registered_parts(|| {
            let mut host = TestHost::new();
            let player = test_player(1);
            send_to_player(&mut host, player);
            assert_eq!(host.sent_to_players.len(), 1);
            assert_eq!(host.sent_to_players[0].0, player);
            assert_eq!(host.sent_to_players[0].1, PayloadId(SYNC_PAYLOAD_ID.into()));
            let payload: DefinitionsSyncPayload =
                mod_api::decode_payload(&host.sent_to_players[0].2 .0)
                    .expect("decode sent payload");
            assert_eq!(payload.join(), expected_json);
        });

        with_registered_parts(|| {
            let mut host = TestHost::new();
            let first = host.join_player(11, 101);
            let second = host.join_player(12, 102);
            host.sent_to_players.clear();
            send_to_all(&mut host);
            assert_eq!(host.sent_to_players.len(), 2);
            let recipients: Vec<PlayerRef> = host
                .sent_to_players
                .iter()
                .map(|(player, _, _)| *player)
                .collect();
            assert_eq!(recipients, vec![first, second]);
            for (_, id, bytes) in &host.sent_to_players {
                assert_eq!(*id, PayloadId(SYNC_PAYLOAD_ID.into()));
                let payload: DefinitionsSyncPayload =
                    mod_api::decode_payload(&bytes.0).expect("decode sent payload");
                assert_eq!(payload.join(), expected_json);
            }
        });

        restore_registry(saved);
    }

    #[test]
    fn send_with_stale_or_unregistered_token_does_not_send() {
        let _global = crate::network::lock_global_client_test();
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved = save_registry();
        let file_id = "infinity_nexus_multiblock:sync_stale_test";
        let files = BTreeMap::from([(
            file_id.to_string(),
            definition_object(file_id, "minecraft:stone"),
        )]);
        registry::replace_all_with_resolved(BTreeMap::new(), files);

        // Fora de `with_registered_parts` o thread nao tem tabela de payloads:
        // o token (se existir de outro teste) e' recusado como StaleToken.
        let mut host = TestHost::new();
        let player = test_player(2);
        send_to_player(&mut host, player);
        send_to_all(&mut host);
        assert!(host.sent_to_players.is_empty());

        restore_registry(saved);
    }

    #[test]
    fn payload_from_registry_rejects_json_over_limit() {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved = save_registry();
        let huge = "x".repeat(MAX_JSON_LENGTH + 16);
        let huge_definition = object(json!({
            "schema_version": 2,
            "id": "infinity_nexus_multiblock:sync_huge_test",
            "type": "storage",
            "capabilities": {},
            "pattern": {
                "anchor": "C",
                "layers": [["ACA"]],
                "matchers": {"A": "minecraft:stone"}
            },
            "note": huge
        }));
        let files = BTreeMap::from([(
            "infinity_nexus_multiblock:sync_huge_test".to_string(),
            huge_definition,
        )]);
        registry::replace_all_with_resolved(BTreeMap::new(), files);
        assert!(registry::resolved_files_json().len() > MAX_JSON_LENGTH);
        assert!(payload_from_registry().is_none());

        restore_registry(saved);
    }
}
