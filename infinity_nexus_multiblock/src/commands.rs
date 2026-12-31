//! Comandos do mod (`command/MultiblockCommands.java`).
//!
//! Registra `/infinity_nexus_multiblock` (alias `/inmb`) com os subcomandos
//! `hand`, `look`, `list`, `reload` e `give <definition:id>`, nivel 2
//! (gamemasters), e implementa o `run_mod_command` do Horizon. As mensagens
//! usam as mesmas chaves de traducao do Java; `hand`/`look` copiam JSON para o
//! clipboard via `TextClick::CopyToClipboard`.
//!
//! Diferencas de API documentadas (`[API]`/`[MIXED]`):
//! - `[API/MIXED]` O Horizon nao tem `Ingredient.CODEC` nem
//!   `DataComponentIngredient` para codificar o item da mao; o JSON e'
//!   montado a partir de `ItemsHost::item_to_json` (string simples para item
//!   sem patch; `{"neoforge:ingredient_type":"neoforge:components","items":...,
//!   "components":{...}}` para patch nao vazio, na ordem de campos do
//!   exemplo do projeto; componentes sao ordenados como `BTreeMap`, nao a
//!   ordem de insercao do GSON, e o GSON escapa `<`/`>`/`&`/`=`/`'` enquanto
//!   `serde_json` preserva esses caracteres). `item_to_json` pode omitir
//!   defaults/transientes do prototipo, como o codec vanilla; o `FakeHost` de
//!   testes nao implementa `item_to_json`, por isso os testes de `hand` usam
//!   um host proprio com a resposta configurada. O ramo `stack.count() == 0`
//!   de `execute_hand` e' defensivo: `ItemStack` tem contagem `NonZeroU32`.
//! - `[API]` O `pick` do jogador (`Entity::pick`) nao recebe `partialTick` (o
//!   Java passa `0.0F`); o `ClipHit` do Horizon tambem nao expoe o
//!   `worldBorderHit`/`inside` do `BlockHitResult`. O `look` aceita qualquer
//!   `ClipHit` com `miss == false` (como o Java, que so testa `hit.miss`) e
//!   ignora `world_border`/`inside`; a falta de `Entity` clipping/partialTick
//!   fica no host.
//! - `[API]` `BlockStatesHost::is_air` le o flag de ar do engine
//!   (`minecraft:air`/`cave_air`/`void_air`) e nao o `BlockBehaviour.isAir`
//!   sobrescrevivel do NeoForge; `look` usa esse flag. Se o nome de registro
//!   do bloco nao existir no host, a falha cai em `encode_failed` (no Java
//!   `BuiltInRegistries.BLOCK.getKey` sempre tem nome).
//! - `[API]` Nao ha reload sincrono de recursos nem reescrita mutavel do
//!   `RecipeManager` no wasm: `reload` le os arquivos
//!   `data/<ns>/multiblock/*.json` pela view publicada do data pack do
//!   servidor (`ResourcesHost`/`PackType::ServerData`) em vez de chamar o
//!   comando vanilla `reload` (que, aninhado num hook wasm, estoura o
//!   orcamento de CPU/parede do hook e para o grupo wasm do mod), guarda os
//!   arquivos como pendentes, resolve as definicoes (fatiado em tasks
//!   agendadas), recria o indice de receitas e regenera/confere as receitas
//!   de controlador (`sync_generated_recipes`); mudancas de datapacks em
//!   disco so aparecem na view apos um `/reload` vanilla (que continua
//!   acionando o `DefinitionsListener`), e as receitas geradas ainda ausentes
//!   no motor entram no proximo carregamento de data pack (nao ha injecao em
//!   runtime). Por isso o resumo `reload.success` e' transmitido quando a
//!   resolucao publica as definicoes (pode ser depois do retorno do
//!   comando), com contagem = definicoes ativas e receitas = indice ativo de
//!   receitas de multiblock + receitas de controlador geradas (o Java conta o
//!   que carregou no `reloadRecipes`). `ResourcesHost::list_resources`
//!   devolve vazio tanto para diretorio vazio quanto para pilha de
//!   `ServerData` indisponivel (nao ha API para distinguir); o comando so
//!   roda no servidor. `read_server_definition_files` sempre devolve `Ok`
//!   (arquivos invalidos sao logados/descartados como no Java); o ramo
//!   `Err`/`reload.failed` de `execute_reload` e' defensivo. Logica de
//!   leitura/parse em `definitions::reload`.
//! - `[MIXED]` `give`: o Java chama `player.getInventory().add(stack)` e, se
//!   retornar `false`, `player.drop(stack, false, Prediction.SERVER_ONLY)`.
//!   No Horizon `PlayersBackendMut::player_give_stack` pode recusar por
//!   inventario cheio **ou** por motivo de estado (jogador stale/morto/
//!   cliente etc., `PlayerDataRefusal`); qualquer `Err` cai no
//!   `player_drop_stack(stack, false)` (`thrown_by_player=false`), como o
//!   fallback de inventario cheio do Java. `drop_stack` pode devolver sobra
//!   (`Ok(Some(remaining))`) ou erro, ambos apenas logados.
//! - `[MIXED]` O `mod_command_fail` do Horizon e' usado em producao; no
//!   `FakeHost` de testes ele nao tem override, entao `#[cfg(test)]` cai em
//!   `Commands::failure`. `mod_command_fail` retornando `false` (fora de um
//!   listener ou falha ja registrada) nao duplica a mensagem.
//! - `[API]` `list` vazio: o Java retorna 0 com `sendSuccess`; no Horizon o
//!   feedback de sucesso implica resultado 1 (nao ha API para resultado 0 com
//!   mensagem de sucesso).
//! - `[API]` O `alias` do Horizon fica preso a uma unica usage (a primeira),
//!   que o dispatcher aplica ao comando inteiro.
//! - `[MIXED]` Se `content::controller_stack` nao criar a pilha (item do
//!   controlador indisponivel no host), `give` falha com texto literal (sem
//!   chave nova no lang).

use std::sync::atomic::{AtomicBool, Ordering};

use mod_api::serde_json::{self, Value};
use mod_api::text::{TextClick, TextStyle};
use mod_api::{
    Command, CommandArgumentValue, CommandInvocation, Hand, PlayerRef, ServerHost, Text, TextHover,
    TextFormError,
};
use mod_api::{Flow, RunModCommandEvent};

use crate::content;
use crate::controller_recipes;
use crate::definitions::registry;
use crate::exporter;
use crate::query::{BlockQuery, HostWorld};
use crate::recipes;

/// Raiz do comando (`MultiblockCommands.register(dispatcher, "infinity_nexus_multiblock")`).
pub const COMMAND_ROOT: &str = content::MOD_ID;
/// Alias curto registrado quando livre (`inmb`).
pub const COMMAND_ALIAS: &str = "inmb";
/// `CommandPermissionLevels.LEVEL_GAMEMASTERS`.
pub const REQUIRED_LEVEL: u8 = 2;
/// `player.pick(20.0D, 0.0F, false)`.
pub const LOOK_DISTANCE: f64 = 20.0;

const KEY_PREFIX: &str = "command.infinity_nexus_multiblock.";

/// Usages registradas no `register_commands`: mesmos caminhos/nivel do Java;
/// o alias `inmb` fica na primeira usage (o Horizon o aplica ao root inteiro).
pub fn registered_commands() -> Vec<Command> {
    vec![
        Command::op(&format!("{COMMAND_ROOT} hand"), REQUIRED_LEVEL).alias(COMMAND_ALIAS),
        Command::op(&format!("{COMMAND_ROOT} look"), REQUIRED_LEVEL),
        Command::op(&format!("{COMMAND_ROOT} list"), REQUIRED_LEVEL),
        Command::op(&format!("{COMMAND_ROOT} reload"), REQUIRED_LEVEL),
        Command::op(
            &format!("{COMMAND_ROOT} give <definition:id>"),
            REQUIRED_LEVEL,
        ),
    ]
}

/// Texto traduzivel `command.infinity_nexus_multiblock.<sufixo>` com fallback.
fn command_text(suffix: &str, fallback: &str, arguments: Vec<Text>) -> Text {
    Text::translate_with_fallback(format!("{KEY_PREFIX}{suffix}"), fallback, arguments)
}

/// `source.getPlayerOrException()`: falha com a mensagem vanilla.
fn required_player_text() -> Text {
    Text::translate_with_fallback(
        "argument.entity.required.player",
        "You must be a player",
        Vec::new(),
    )
}

fn encode_failed_text() -> Text {
    command_text(
        "encode_failed",
        "Could not serialize the held item to JSON",
        Vec::new(),
    )
}

/// Registra a falha do comando. Em producao usa `mod_command_fail` (o
/// dispatcher do Horizon transforma em resultado 0 e texto vermelho); no
/// `FakeHost` de testes cai em `Commands::failure`.
fn fail(host: &mut dyn ServerHost, text: Text) {
    #[cfg(not(test))]
    {
        match host.mod_command_fail(text.clone()) {
            Ok(true) => {}
            Ok(false) => {}
            Err(error) => {
                log::warn!("Failed to record multiblock command failure: {error:?}");
                let _ = host.commands().failure(text);
            }
        }
    }
    #[cfg(test)]
    {
        let _ = host.commands().failure(text);
    }
}

fn send_feedback(host: &mut dyn ServerHost, text: Text) {
    let result: Result<(), TextFormError> = host.commands().feedback(text);
    if let Err(error) = result {
        log::warn!("Failed to send multiblock command feedback: {error:?}");
    }
}

fn send_feedback_broadcast(host: &mut dyn ServerHost, text: Text) {
    let result: Result<(), TextFormError> = host.commands().feedback_broadcast(text);
    if let Err(error) = result {
        log::warn!("Failed to broadcast multiblock command feedback: {error:?}");
    }
}

/// `sendCopyable`: rotulo cinza + payload verde sublinhado com clique para
/// copiar e hover `command.infinity_nexus_multiblock.copy`.
fn copyable_line(label_suffix: &str, label_fallback: &str, payload: &str) -> Text {
    let mut label_style = TextStyle::default();
    label_style.color = Some("gray".to_string());

    let mut payload_style = TextStyle::default();
    payload_style.color = Some("green".to_string());
    payload_style.underlined = Some(true);
    payload_style.click = Some(TextClick::CopyToClipboard(payload.to_string()));
    payload_style.hover = Some(TextHover::Text(Box::new(command_text(
        "copy",
        "Click to copy",
        Vec::new(),
    ))));

    command_text(label_suffix, label_fallback, Vec::new())
        .with_style(label_style)
        .append(Text::literal(payload).with_style(payload_style))
}

/// Entrada de `list`: id verde sublinhado que roda `/inmb give <id>` no
/// clique, com hover `list.give`.
fn list_entry(id: &str) -> Text {
    let mut style = TextStyle::default();
    style.color = Some("green".to_string());
    style.underlined = Some(true);
    style.click = Some(TextClick::RunCommand(format!("/inmb give {id}")));
    style.hover = Some(TextHover::Text(Box::new(command_text(
        "list.give",
        "Click to receive this controller",
        Vec::new(),
    ))));
    Text::literal(id).with_style(style)
}

fn reload_success_text(definitions: usize, recipes: usize) -> Text {
    command_text(
        "reload.success",
        "Reloaded %s multiblock definitions and %s recipes",
        vec![
            Text::literal(definitions.to_string()),
            Text::literal(recipes.to_string()),
        ],
    )
}

fn reload_failed_text(message: &str) -> Text {
    command_text(
        "reload.failed",
        "Could not reload multiblock data: %s",
        vec![Text::literal(message)],
    )
}

/// JSON do `Ingredient.CODEC` para o item da mao a partir do JSON vanilla de
/// `ItemsHost::item_to_json`:
/// - sem `components` (ou objeto vazio): string JSON com o id;
/// - com `components` objeto nao vazio: objeto
///   `neoforge:components` com `items` (id unico) e o patch como veio
///   (remocoes `!id` preservadas).
fn hand_input_json(encoded: &Value) -> Option<String> {
    let map = encoded.as_object()?;
    let id = map.get("id")?.as_str()?;
    let id_json = serde_json::to_string(id).ok()?;
    match map.get("components") {
        None => Some(id_json),
        Some(Value::Object(components)) if components.is_empty() => Some(id_json),
        Some(Value::Object(components)) => {
            let components_json = serde_json::to_string(&Value::Object(components.clone())).ok()?;
            Some(format!(
                "{{\"neoforge:ingredient_type\":\"neoforge:components\",\"items\":{id_json},\"components\":{components_json}}}"
            ))
        }
        Some(_) => None,
    }
}

/// `orderedItemOutput(encoded, stack)` do Java: forca `type: "item"` primeiro,
/// copia `id` somente se o objeto codificado o tiver (qualquer valor JSON),
/// forca `count` (sempre o da pilha), copia `components` se presente e depois
/// as demais chaves do objeto codificado (ordem de `BTreeMap`).
fn ordered_item_output_json(encoded: &Value, count: u32) -> Option<String> {
    let map = encoded.as_object()?;
    let mut out = String::from("{\"type\":\"item\"");
    if let Some(id) = map.get("id") {
        out.push_str(",\"id\":");
        out.push_str(&serde_json::to_string(id).ok()?);
    }
    out.push_str(",\"count\":");
    out.push_str(&count.to_string());
    if let Some(components) = map.get("components") {
        out.push_str(",\"components\":");
        out.push_str(&serde_json::to_string(components).ok()?);
    }
    for (key, value) in map {
        if matches!(key.as_str(), "type" | "id" | "count" | "components") {
            continue;
        }
        out.push(',');
        out.push_str(&serde_json::to_string(key).ok()?);
        out.push(':');
        out.push_str(&serde_json::to_string(value).ok()?);
    }
    out.push('}');
    Some(out)
}

/// `IdentifierArgument.getId(context, "definition")`: `Id` ou string
/// canonica; ausente vira `""` (nao resolve definicao).
fn definition_id(command: &CommandInvocation) -> String {
    match command.argument("definition") {
        Some(CommandArgumentValue::Id(identifier)) => identifier.to_string(),
        Some(CommandArgumentValue::String(value)) => value.clone(),
        _ => String::new(),
    }
}

fn player_of(event: &RunModCommandEvent<'_>) -> Option<PlayerRef> {
    event.command.player()
}

/// Hook `run_mod_command`: despacha apenas as usages proprias
/// (`/infinity_nexus_multiblock` e `/inmb`); qualquer outro comando segue.
pub fn dispatch(host: &mut dyn ServerHost, event: &mut RunModCommandEvent<'_>) -> Flow {
    let [root, subcommand] = event.command.literals.as_slice() else {
        return Flow::Continue;
    };
    if root != COMMAND_ROOT && root != COMMAND_ALIAS {
        return Flow::Continue;
    }
    match subcommand.as_str() {
        "hand" => execute_hand(host, event),
        "look" => execute_look(host, event),
        "list" => execute_list(host, event),
        "reload" => execute_reload(host, event),
        "give" => execute_give(host, event),
        _ => Flow::Continue,
    }
}

fn execute_hand(host: &mut dyn ServerHost, event: &mut RunModCommandEvent<'_>) -> Flow {
    let Some(player) = player_of(event) else {
        fail(host, required_player_text());
        return Flow::Cancel;
    };
    let Some(stack) = host
        .living(player.entity())
        .and_then(|living| living.hand_item(&*host, Hand::Main))
    else {
        fail(
            host,
            command_text("hand.empty", "You are not holding an item", Vec::new()),
        );
        return Flow::Cancel;
    };
    if stack.count() == 0 {
        fail(
            host,
            command_text("hand.empty", "You are not holding an item", Vec::new()),
        );
        return Flow::Cancel;
    }
    let encoded_text = match host.item_to_json(Some(&stack)) {
        Ok(text) => text,
        Err(error) => {
            log::warn!("Failed to encode held item to JSON: {error:?}");
            fail(host, encode_failed_text());
            return Flow::Cancel;
        }
    };
    let encoded = match serde_json::from_str::<Value>(&encoded_text) {
        Ok(value) => value,
        Err(error) => {
            log::warn!("Failed to parse encoded held item JSON: {error}");
            fail(host, encode_failed_text());
            return Flow::Cancel;
        }
    };
    let Some(input) = hand_input_json(&encoded) else {
        log::warn!("Held item JSON cannot be encoded as a multiblock ingredient");
        fail(host, encode_failed_text());
        return Flow::Cancel;
    };
    let Some(output) = ordered_item_output_json(&encoded, stack.count()) else {
        log::warn!("Held item JSON cannot be encoded as a multiblock item output");
        fail(host, encode_failed_text());
        return Flow::Cancel;
    };
    send_feedback(
        host,
        copyable_line(
            "hand.input",
            "Input for ingredients (click to copy):",
            &input,
        ),
    );
    send_feedback(
        host,
        copyable_line(
            "hand.output",
            "Output for output; in the builder use id/count/components (click to copy):",
            &output,
        ),
    );
    Flow::Cancel
}

fn execute_look(host: &mut dyn ServerHost, event: &mut RunModCommandEvent<'_>) -> Flow {
    let Some(player) = player_of(event) else {
        fail(host, required_player_text());
        return Flow::Cancel;
    };
    let Some(hit) = player.entity().pick(&*host, LOOK_DISTANCE) else {
        fail(
            host,
            command_text("look.no_block", "You are not looking at a block", Vec::new()),
        );
        return Flow::Cancel;
    };
    if hit.miss {
        fail(
            host,
            command_text("look.no_block", "You are not looking at a block", Vec::new()),
        );
        return Flow::Cancel;
    }
    let dimension = player
        .dimension(&*host)
        .map(|id| id.to_string())
        .unwrap_or_else(|| host.dimension().to_string());
    let Some(level) = player.level(&*host).or_else(|| host.level(&dimension)) else {
        fail(
            host,
            command_text("look.no_block", "You are not looking at a block", Vec::new()),
        );
        return Flow::Cancel;
    };
    let query = HostWorld::new(&*host, level, &dimension);
    let Some(state) = query.block_state(hit.block) else {
        fail(
            host,
            command_text("look.no_block", "You are not looking at a block", Vec::new()),
        );
        return Flow::Cancel;
    };
    if query.is_air(state).unwrap_or(false) {
        fail(
            host,
            command_text("look.no_block", "You are not looking at a block", Vec::new()),
        );
        return Flow::Cancel;
    }
    let Some(block_id) = query.block_name(state.block()) else {
        log::warn!("Looked-at block has no registry name");
        fail(host, encode_failed_text());
        return Flow::Cancel;
    };
    let matcher = match exporter::matcher_json(&query, state) {
        Ok(value) => value,
        Err(error) => {
            log::warn!("Failed to export looked-at block matcher: {error}");
            fail(host, encode_failed_text());
            return Flow::Cancel;
        }
    };
    let matcher_text = match serde_json::to_string(&matcher) {
        Ok(text) => text,
        Err(error) => {
            log::warn!("Failed to serialize looked-at block matcher: {error}");
            fail(host, encode_failed_text());
            return Flow::Cancel;
        }
    };
    let state_value = exporter::state_json(&query, state);
    let state_text = match &state_value {
        Value::Object(properties) if !properties.is_empty() => match serde_json::to_string(&state_value) {
            Ok(text) => Some(text),
            Err(error) => {
                log::warn!("Failed to serialize looked-at block state: {error}");
                fail(host, encode_failed_text());
                return Flow::Cancel;
            }
        },
        _ => None,
    };
    send_feedback(
        host,
        copyable_line(
            "look.block",
            "Block for the builder block field (click to copy):",
            &block_id,
        ),
    );
    send_feedback(
        host,
        copyable_line("look.matcher", "Matcher (click to copy):", &matcher_text),
    );
    if let Some(text) = state_text {
        send_feedback(
            host,
            copyable_line("look.state", "State (click to copy):", &text),
        );
    }
    Flow::Cancel
}

fn execute_list(host: &mut dyn ServerHost, _event: &mut RunModCommandEvent<'_>) -> Flow {
    let definitions = registry::all();
    if definitions.is_empty() {
        send_feedback(
            host,
            command_text(
                "list.empty",
                "No multiblock definitions are loaded",
                Vec::new(),
            ),
        );
        return Flow::Cancel;
    }
    for definition in definitions {
        send_feedback(host, list_entry(&definition.id));
    }
    Flow::Cancel
}

fn execute_reload(host: &mut dyn ServerHost, _event: &mut RunModCommandEvent<'_>) -> Flow {
    // O comando vanilla `reload` nao pode ser chamado daqui: no wasm o engine
    // executa os reload listeners aninhados na chamada do hook e o orcamento
    // de CPU/parede do hook estoura (o grupo do mod e' parado). Em vez disso
    // relemos os arquivos de definicao pela view publicada do data pack
    // (`ResourcesHost`, `PackType::ServerData`) e aplicamos o mesmo fluxo do
    // listener. O `/reload` vanilla continua acionando o listener.
    let files = match crate::definitions::reload::read_server_definition_files(host) {
        Ok(files) => files,
        Err(error) => {
            log::error!("Failed to reload multiblock data: {error}");
            fail(host, reload_failed_text(&error));
            return Flow::Cancel;
        }
    };
    finish_reload(host, files)
}

/// Marca que um `/inmb reload` aguarda a publicacao das definicoes para
/// transmitir o resumo com as contagens finais (a resolucao pode ser fatiada
/// em tasks agendadas por causa do orcamento do hook wasm).
static RELOAD_SUMMARY_PENDING: AtomicBool = AtomicBool::new(false);

/// Chamado por `registry::step_resolve` depois de publicar as definicoes e
/// atualizar receitas/sync. Se havia um `/inmb reload` aguardando, transmite o
/// `reload.success` com as definicoes ativas e as receitas carregadas
/// (multiblock ativas + receitas de controlador geradas), como o
/// `MultiblockDataReloader.Result` do Java.
pub(crate) fn definitions_published(host: &mut dyn ServerHost) {
    if !RELOAD_SUMMARY_PENDING.swap(false, Ordering::AcqRel) {
        return;
    }
    let definition_count = registry::all().len();
    let generated_controllers = controller_recipes::generate_recipes_from_registry().len();
    let recipe_count = recipes::index(&*host).len() + generated_controllers;
    send_feedback_broadcast(host, reload_success_text(definition_count, recipe_count));
}

/// Aplica os arquivos lidos do data pack: guarda como pendentes, inicia a
/// resolucao (que pode continuar em tasks agendadas), atualiza indice/receitas
/// de controlador e transmite o resumo do reload quando a publicacao termina.
fn finish_reload(
    host: &mut dyn ServerHost,
    files: std::collections::BTreeMap<String, crate::definitions::types::JsonObject>,
) -> Flow {
    RELOAD_SUMMARY_PENDING.store(true, Ordering::Release);
    registry::set_pending_raw(files);
    if registry::resolve_pending(host) {
        // `step_resolve` ja publicou e chamou `definitions_published`; se por
        // algum motivo nao chamou (nada pendente), fecha aqui.
        definitions_published(host);
    }
    Flow::Cancel
}

fn execute_give(host: &mut dyn ServerHost, event: &mut RunModCommandEvent<'_>) -> Flow {
    let Some(player) = player_of(event) else {
        fail(host, required_player_text());
        return Flow::Cancel;
    };
    let definition_id = definition_id(event.command);
    if registry::get(&definition_id).is_none() {
        fail(
            host,
            command_text(
                "unknown_definition",
                "Unknown multiblock definition: %s",
                vec![Text::literal(definition_id.clone())],
            ),
        );
        return Flow::Cancel;
    }
    let Some(stack) = content::controller_stack(&*host, Some(&definition_id)) else {
        let message = format!("Could not create the multiblock controller for {definition_id}");
        log::error!("{message}");
        fail(host, Text::literal(message));
        return Flow::Cancel;
    };
    if let Err(error) = player.give_stack(host, stack.clone()) {
        log::warn!("Failed to give multiblock controller to player: {error:?}");
        let dropped = player.drop_stack(host, stack, false);
        match dropped {
            Ok(Some(remaining)) => {
                log::warn!(
                    "Multiblock controller drop left {} items behind",
                    remaining.count()
                );
            }
            Ok(None) => {}
            Err(error) => {
                log::warn!("Failed to drop multiblock controller for player: {error:?}");
            }
        }
    }
    send_feedback(
        host,
        command_text(
            "give",
            "Gave a multiblock controller for %s",
            vec![Text::literal(definition_id)],
        ),
    );
    Flow::Cancel
}

// ---------------------------------------------------------------------------
// Testes
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::RefCell;
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::sync::Arc;

    use mod_api::prelude::{
        BlockStatesBackend, ConfigHost, EntitiesBackend, EntitiesHost, ItemsHost, KeysHost,
        LevelsBackend, LevelsClientBackend, LivingBackend, LivingClientBackend, LivingHost,
        ModStateServerHost, PlayersBackend, PlayersBackendMut, PlayersClientBackend, PlayersHost,
        RecipesHost, ResourcesHost, ServicesServerHost,
    };
    use mod_api::serde_json::json;
    use mod_api::testing::FakeHost;
    use mod_api::text::{TextContent, TextStyle};
    use mod_api::{
        Backend, BackendMut, BackendRef, BlockFace, BlockKey, BlockState, BlockStateError,
        BlockStateRecord, ClipHit, CommandArgument, CommandSource, Commands, DimensionKey,
        EntityRef, FluidIngredient, Hand, Identifier, Ingredient, ItemJsonError, ItemStack,
        ItemKey, LevelRef, LivingRef, Messages, PackType, PermissionLevel, PlayerDataRefusal,
        PlayerRef, Recipe, RecipeBookCategory, RecipeJsonError, RegisterCommandsEvent, ServerHost,
        StackWriteError, WorldEpoch,
    };

    use crate::definitions::types::{
        CapabilityPorts, MultiblockDefinition, MultiblockModel, MultiblockPattern,
        MultiblockShape, MultiblockSounds, MultiblockTextures, MultiblockType,
    };
    use crate::state::REGISTRY_TEST_LOCK;

    const PLAYER_UUID: u128 = 911;
    const PLAYER_ENTITY: u32 = 9110;

    fn console_source() -> CommandSource {
        CommandSource::Console {
            permission: PermissionLevel::Gamemasters,
        }
    }

    fn invocation(literals: &[&str], arguments: Vec<CommandArgument>) -> CommandInvocation {
        CommandInvocation::new(
            literals.iter().map(|literal| (*literal).to_string()).collect(),
            arguments,
            DimensionKey::OVERWORLD,
            [0.0; 3],
        )
    }

    fn run(
        host: &mut FakeHost,
        source: &CommandSource,
        command: &CommandInvocation,
    ) -> Flow {
        let mut event = RunModCommandEvent {
            source,
            command,
            cancelled: false,
        };
        dispatch(host, &mut event)
    }

    fn test_definition(id: &str) -> MultiblockDefinition {
        MultiblockDefinition {
            id: id.to_string(),
            schema_version: 1,
            mtype: MultiblockType::Storage,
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
            resource_configs: BTreeMap::new(),
            resource_tanks: BTreeMap::new(),
            recipe: None,
        }
    }

    fn with_definitions<R>(definitions: Vec<MultiblockDefinition>, f: impl FnOnce() -> R) -> R {
        let _guard = REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        registry::reset_pending_resolution();
        RELOAD_SUMMARY_PENDING.store(false, Ordering::Release);
        let original_state = registry::snapshot();
        let replaced = definitions
            .into_iter()
            .map(|definition| (definition.id.clone(), definition))
            .collect::<BTreeMap<_, _>>();
        registry::replace_all(replaced);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        registry::reset_pending_resolution();
        RELOAD_SUMMARY_PENDING.store(false, Ordering::Release);
        registry::replace_all_with_resolved(
            original_state.definitions.clone(),
            original_state
                .resolved
                .iter()
                .map(|(id, json)| (id.clone(), (**json).clone()))
                .collect(),
        );
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn joined_player(host: &mut FakeHost) -> PlayerRef {
        host.join(PLAYER_UUID, PLAYER_ENTITY);
        host.player(PLAYER_UUID).expect("joined player")
    }

    #[derive(Clone, Copy)]
    struct TestParts {
        stone_block: BlockKey,
        stone_item: ItemKey,
        controller_item: ItemKey,
    }

    /// Instala as partes da thread (um bloco e dois itens) para os testes de
    /// comando que precisam de `BlockKey`/`ItemKey` reais. Ordem obrigatoria:
    /// primeiro os blocos, depois `resolve_items` (que preserva as tabelas de
    /// bloco e publica a tabela de itens nas mesmas partes).
    fn test_parts() -> TestParts {
        use horizon_mod_runtime::block_definitions::BlockDefinition;
        thread_local! {
            static PARTS: RefCell<Option<TestParts>> = const { RefCell::new(None) };
        }
        PARTS.with(|cell| {
            cell.borrow_mut()
                .get_or_insert_with(|| {
                let names = ["minecraft:stone"];
                let mut input =
                    mod_api::__private::parts_installation::InstalledInput::default();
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
                let stone_block =
                    mod_api::__private::block_key("minecraft:stone").expect("stone key");
                let mut fake = FakeHost::new();
                let stone_id = Identifier::parse("minecraft:stone").expect("stone id");
                let controller_id = Identifier::parse(content::CONTROLLER).expect("controller id");
                fake.registries
                    .resolve_items([stone_id.clone(), controller_id.clone()])
                    .expect("resolve test items");
                let stone_item = fake.item_key(&stone_id).expect("stone item");
                let controller_item = fake
                    .item_key(&controller_id)
                    .expect("controller item");
                TestParts {
                    stone_block,
                    stone_item,
                    controller_item,
                }
            })
            .clone()
        })
    }

    fn test_state(parts: TestParts) -> BlockState {
        BlockState::from(BlockStateRecord::new(parts.stone_block, 0))
    }

    fn test_player() -> PlayerRef {
        let entity = EntityRef::new(WorldEpoch::new(1), PLAYER_ENTITY);
        mod_api::__private::game::player_ref(entity, PLAYER_UUID)
    }

    fn test_level() -> LevelRef {
        LevelRef::new(WorldEpoch::new(1), DimensionKey::OVERWORLD)
    }

    fn player_source(player: PlayerRef) -> CommandSource {
        CommandSource::Player {
            player,
            permission: PermissionLevel::Gamemasters,
        }
    }

    fn player_command(
        subcommand: &str,
        arguments: Vec<CommandArgument>,
    ) -> (CommandSource, CommandInvocation) {
        let player = test_player();
        let source = player_source(player);
        let command = invocation(&[COMMAND_ROOT, subcommand], arguments).with_player(player);
        (source, command)
    }

    fn in_world<R>(f: impl FnOnce() -> R) -> R {
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        f()
    }

    fn assert_copyable_payload(line: &Text, expected_label: &str, payload: &str) {
        assert_eq!(line.plain(), format!("{expected_label}{payload}"));
        assert_eq!(line.children.len(), 1);
        let child = &line.children[0];
        assert_eq!(child.content, TextContent::Literal(payload.to_string()));
        assert_eq!(child.style.color.as_deref(), Some("green"));
        assert_eq!(child.style.underlined, Some(true));
        assert_eq!(
            child.style.click,
            Some(TextClick::CopyToClipboard(payload.to_string()))
        );
    }

    fn assert_encode_failed(host: &ReloadHost) {
        assert!(host.feedback.is_empty());
        assert_eq!(host.failure.len(), 1);
        assert_eq!(
            host.failure[0].plain(),
            "Could not serialize the held item to JSON"
        );
        assert_eq!(
            host.failure[0].content,
            TextContent::Translatable {
                key: "command.infinity_nexus_multiblock.encode_failed".to_string(),
                fallback: Some("Could not serialize the held item to JSON".to_string()),
                arguments: Vec::new(),
            }
        );
    }

    fn assert_look_no_block(host: &ReloadHost) {
        assert!(host.feedback.is_empty());
        assert_eq!(host.failure.len(), 1);
        assert_eq!(host.failure[0].plain(), "You are not looking at a block");
        assert_eq!(
            host.failure[0].content,
            TextContent::Translatable {
                key: "command.infinity_nexus_multiblock.look.no_block".to_string(),
                fallback: Some("You are not looking at a block".to_string()),
                arguments: Vec::new(),
            }
        );
    }

    #[test]
    fn registered_commands_match_java_usages_levels_and_alias() {
        let commands = registered_commands();
        assert_eq!(commands.len(), 5);
        let usages: Vec<&str> = commands.iter().map(|command| command.usage.as_str()).collect();
        assert_eq!(
            usages,
            vec![
                "infinity_nexus_multiblock hand",
                "infinity_nexus_multiblock look",
                "infinity_nexus_multiblock list",
                "infinity_nexus_multiblock reload",
                "infinity_nexus_multiblock give <definition:id>",
            ]
        );
        assert!(commands.iter().all(|command| command.level == REQUIRED_LEVEL));
        assert_eq!(commands[0].aliases, vec![COMMAND_ALIAS.to_string()]);
        assert!(commands[1..]
            .iter()
            .all(|command| command.aliases.is_empty()));
        assert!(commands.iter().all(|command| command.denied.is_none()));
        assert!(commands.iter().all(|command| !command.secret));
    }

    #[test]
    fn hooks_register_commands_and_route_run_mod_command() {
        let mut host = FakeHost::new();
        let mut commands = Vec::new();
        let mut register_event = RegisterCommandsEvent {
            commands: &mut commands,
        };
        mod_api::Hooks::register_commands(&crate::Mod, &mut host, &mut register_event);
        assert_eq!(commands.len(), 5);

        with_definitions(Vec::new(), || {
            let source = console_source();
            let command = invocation(&["inmb", "list"], Vec::new());
            let mut event = RunModCommandEvent {
                source: &source,
                command: &command,
                cancelled: false,
            };
            let flow = mod_api::Hooks::run_mod_command(&crate::Mod, &mut host, &mut event);
            assert_eq!(flow, Flow::Cancel);
            assert_eq!(host.commands.feedback.len(), 1);
            assert_eq!(
                host.commands.feedback[0].plain(),
                "No multiblock definitions are loaded"
            );
        });
    }

    #[test]
    fn dispatch_ignores_foreign_unknown_and_malformed_commands() {
        let mut host = FakeHost::new();
        let source = console_source();
        for literals in [
            Vec::new(),
            vec!["other", "list"],
            vec!["infinity_nexus_multiblock"],
            vec!["infinity_nexus_multiblock", "unknown"],
            vec!["infinity_nexus_multiblock", "list", "extra"],
            vec!["inmb", "nope"],
        ] {
            let command = invocation(&literals, Vec::new());
            let flow = run(&mut host, &source, &command);
            assert_eq!(flow, Flow::Continue, "literals={literals:?}");
        }
        assert!(host.commands.feedback.is_empty());
        assert!(host.commands.failure.is_empty());
        assert!(host.commands.ran.is_empty());
    }

    #[test]
    fn list_empty_sends_success_feedback_and_cancels() {
        with_definitions(Vec::new(), || {
            let mut host = FakeHost::new();
            let source = console_source();
            let command = invocation(&[COMMAND_ROOT, "list"], Vec::new());
            let flow = run(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            assert_eq!(host.commands.feedback.len(), 1);
            let line = &host.commands.feedback[0];
            assert_eq!(line.plain(), "No multiblock definitions are loaded");
            assert_eq!(
                line.content,
                TextContent::Translatable {
                    key: "command.infinity_nexus_multiblock.list.empty".to_string(),
                    fallback: Some("No multiblock definitions are loaded".to_string()),
                    arguments: Vec::new(),
                }
            );
            assert!(host.commands.feedback_broadcast.iter().all(|broadcast| !*broadcast));
            assert!(host.commands.failure.is_empty());
        });
    }

    #[test]
    fn list_emits_clickable_entries_in_registry_order() {
        let definitions = vec![
            test_definition("infinity_nexus_multiblock:list_z"),
            test_definition("infinity_nexus_multiblock:list_a"),
        ];
        with_definitions(definitions, || {
            let mut host = FakeHost::new();
            let source = console_source();
            let command = invocation(&["inmb", "list"], Vec::new());
            let flow = run(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            let expected = [
                "infinity_nexus_multiblock:list_a",
                "infinity_nexus_multiblock:list_z",
            ];
            assert_eq!(host.commands.feedback.len(), expected.len());
            for (line, id) in host.commands.feedback.iter().zip(expected) {
                assert_eq!(line.plain(), id);
                assert_eq!(line.content, TextContent::Literal(id.to_string()));
                assert_eq!(line.style.color.as_deref(), Some("green"));
                assert_eq!(line.style.underlined, Some(true));
                assert_eq!(
                    line.style.click,
                    Some(TextClick::RunCommand(format!("/inmb give {id}")))
                );
                match &line.style.hover {
                    Some(TextHover::Text(hover)) => {
                        assert_eq!(hover.plain(), "Click to receive this controller");
                        assert_eq!(
                            hover.content,
                            TextContent::Translatable {
                                key: "command.infinity_nexus_multiblock.list.give"
                                    .to_string(),
                                fallback: Some(
                                    "Click to receive this controller".to_string()
                                ),
                                arguments: Vec::new(),
                            }
                        );
                    }
                    other => panic!("expected text hover, got {other:?}"),
                }
            }
            assert!(host.commands.failure.is_empty());
        });
    }

    #[test]
    fn list_orders_definitions_by_java_identifier_path_then_namespace() {
        // `Identifier.compareTo` compara o caminho primeiro e depois o
        // namespace: `zzz:a` vem antes de `aaa:z`, diferente da ordem de
        // string completa (`aaa:z` < `zzz:a`) usada pelo BTreeMap interno.
        let definitions = vec![
            test_definition("aaa:z"),
            test_definition("zzz:a"),
            test_definition("zzz:b"),
            test_definition("aaa:a"),
        ];
        with_definitions(definitions, || {
            let mut host = FakeHost::new();
            let source = console_source();
            let command = invocation(&[COMMAND_ROOT, "list"], Vec::new());
            let flow = run(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            let ids: Vec<String> = host
                .commands
                .feedback
                .iter()
                .map(|line| line.plain())
                .collect();
            assert_eq!(ids, vec!["aaa:a", "zzz:a", "zzz:b", "aaa:z"]);
        });
    }

    #[test]
    fn copyable_line_matches_java_styles_and_payload() {
        let payload = "{\"id\":\"minecraft:stone\"}";
        let line = copyable_line(
            "hand.input",
            "Input for ingredients (click to copy):",
            payload,
        );
        assert_eq!(line.style.color.as_deref(), Some("gray"));
        assert_eq!(
            line.content,
            TextContent::Translatable {
                key: "command.infinity_nexus_multiblock.hand.input".to_string(),
                fallback: Some("Input for ingredients (click to copy):".to_string()),
                arguments: Vec::new(),
            }
        );
        assert_eq!(line.children.len(), 1);
        let child = &line.children[0];
        assert_eq!(child.content, TextContent::Literal(payload.to_string()));
        assert_eq!(child.style.color.as_deref(), Some("green"));
        assert_eq!(child.style.underlined, Some(true));
        assert_eq!(
            child.style.click,
            Some(TextClick::CopyToClipboard(payload.to_string()))
        );
        match &child.style.hover {
            Some(TextHover::Text(hover)) => {
                assert_eq!(hover.plain(), "Click to copy");
                assert_eq!(
                    hover.content,
                    TextContent::Translatable {
                        key: "command.infinity_nexus_multiblock.copy".to_string(),
                        fallback: Some("Click to copy".to_string()),
                        arguments: Vec::new(),
                    }
                );
            }
            other => panic!("expected text hover, got {other:?}"),
        }
        assert_eq!(
            line.plain(),
            format!("Input for ingredients (click to copy):{payload}")
        );
        // Garante que o estilo padrao do rotulo nao vaza cor/sublineado no filho.
        assert_eq!(child.style.font, None);
        assert_eq!(TextStyle::default().color, None);
    }

    #[test]
    fn hand_input_json_encodes_plain_and_component_ingredients() {
        let plain = json!({"id": "minecraft:diamond_sword", "count": 1});
        assert_eq!(
            hand_input_json(&plain),
            Some("\"minecraft:diamond_sword\"".to_string())
        );

        let empty_components = json!({
            "id": "minecraft:stone",
            "count": 4,
            "components": {},
        });
        assert_eq!(
            hand_input_json(&empty_components),
            Some("\"minecraft:stone\"".to_string())
        );

        let patched = json!({
            "id": "minecraft:diamond_sword",
            "count": 1,
            "components": {"minecraft:damage": 10},
        });
        assert_eq!(
            hand_input_json(&patched),
            Some(
                "{\"neoforge:ingredient_type\":\"neoforge:components\",\"items\":\"minecraft:diamond_sword\",\"components\":{\"minecraft:damage\":10}}"
                    .to_string()
            )
        );

        let removals = json!({
            "id": "minecraft:diamond_sword",
            "count": 1,
            "components": {"!minecraft:damage": {}},
        });
        assert_eq!(
            hand_input_json(&removals),
            Some(
                "{\"neoforge:ingredient_type\":\"neoforge:components\",\"items\":\"minecraft:diamond_sword\",\"components\":{\"!minecraft:damage\":{}}}"
                    .to_string()
            )
        );

        // Chaves de componentes sao ordenadas (BTreeMap), nao ordem de insercao.
        let multiple = json!({
            "id": "minecraft:stone",
            "components": {"minecraft:custom_name": "x", "minecraft:damage": 2},
        });
        assert_eq!(
            hand_input_json(&multiple),
            Some(
                "{\"neoforge:ingredient_type\":\"neoforge:components\",\"items\":\"minecraft:stone\",\"components\":{\"minecraft:custom_name\":\"x\",\"minecraft:damage\":2}}"
                    .to_string()
            )
        );
    }

    #[test]
    fn hand_input_json_rejects_invalid_shapes() {
        assert_eq!(hand_input_json(&json!({})), None);
        assert_eq!(hand_input_json(&json!({"id": 5})), None);
        assert_eq!(hand_input_json(&json!({"count": 1})), None);
        assert_eq!(hand_input_json(&json!("minecraft:stone")), None);
        assert_eq!(hand_input_json(&json!(["minecraft:stone"])), None);
        assert_eq!(
            hand_input_json(&json!({"id": "minecraft:stone", "components": []})),
            None
        );
        assert_eq!(
            hand_input_json(&json!({"id": "minecraft:stone", "components": null})),
            None
        );
    }

    #[test]
    fn ordered_item_output_matches_java_field_order_and_forced_count() {
        let encoded = json!({
            "id": "minecraft:diamond_sword",
            "count": 1,
            "components": {"minecraft:damage": 10},
            "chance": 0.5,
        });
        assert_eq!(
            ordered_item_output_json(&encoded, 3),
            Some(
                "{\"type\":\"item\",\"id\":\"minecraft:diamond_sword\",\"count\":3,\"components\":{\"minecraft:damage\":10},\"chance\":0.5}"
                    .to_string()
            )
        );

        let no_components = json!({
            "id": "minecraft:stone",
            "count": 64,
            "z": 1,
            "a": 2,
        });
        assert_eq!(
            ordered_item_output_json(&no_components, 5),
            Some(
                "{\"type\":\"item\",\"id\":\"minecraft:stone\",\"count\":5,\"a\":2,\"z\":1}"
                    .to_string()
            )
        );

        // Chaves extras do codec (`type`/`count`/`id`/`components`) nao duplicam.
        let with_type = json!({
            "type": "item",
            "id": "minecraft:stone",
            "count": 64,
            "components": {},
        });
        assert_eq!(
            ordered_item_output_json(&with_type, 1),
            Some(
                "{\"type\":\"item\",\"id\":\"minecraft:stone\",\"count\":1,\"components\":{}}"
                    .to_string()
            )
        );

        // Escapes continuam JSON valido e parseiam de volta.
        let escaped = json!({
            "id": "minecraft:stone",
            "label": "a\"b\\c\nd",
        });
        let text = ordered_item_output_json(&escaped, 2).expect("valid ordered JSON");
        let decoded: Value = serde_json::from_str(&text).expect("valid JSON");
        assert_eq!(
            decoded,
            json!({
                "type": "item",
                "id": "minecraft:stone",
                "count": 2,
                "label": "a\"b\\c\nd",
            })
        );
    }

    #[test]
    fn ordered_item_output_matches_java_optional_id_and_any_json_value() {
        assert_eq!(
            ordered_item_output_json(&json!({}), 1).as_deref(),
            Some("{\"type\":\"item\",\"count\":1}")
        );
        assert_eq!(
            ordered_item_output_json(&json!({"id": 7}), 1).as_deref(),
            Some("{\"type\":\"item\",\"id\":7,\"count\":1}")
        );
        assert_eq!(
            ordered_item_output_json(&json!({"id": null}), 1).as_deref(),
            Some("{\"type\":\"item\",\"id\":null,\"count\":1}")
        );
        assert_eq!(
            ordered_item_output_json(&json!({"id": {"nested": true}, "components": [1]}), 4)
                .as_deref(),
            Some(
                "{\"type\":\"item\",\"id\":{\"nested\":true},\"count\":4,\"components\":[1]}"
            )
        );
        // Nao-objetos falham no `instanceof JsonObject` do Java.
        assert_eq!(ordered_item_output_json(&json!(["minecraft:stone"]), 1), None);
        assert_eq!(
            ordered_item_output_json(&json!("minecraft:stone"), 1),
            None
        );
    }

    #[test]
    fn definition_id_reads_id_and_string_arguments() {
        let identifier = Identifier::parse("infinity_nexus_multiblock:demo").expect("id");
        let id_command = invocation(
            &[COMMAND_ROOT, "give"],
            vec![CommandArgument::new(
                "definition".to_string(),
                CommandArgumentValue::Id(identifier),
            )],
        );
        assert_eq!(definition_id(&id_command), "infinity_nexus_multiblock:demo");

        let string_command = invocation(
            &[COMMAND_ROOT, "give"],
            vec![CommandArgument::new(
                "definition".to_string(),
                CommandArgumentValue::String("infinity_nexus_multiblock:demo".to_string()),
            )],
        );
        assert_eq!(
            definition_id(&string_command),
            "infinity_nexus_multiblock:demo"
        );

        assert_eq!(definition_id(&invocation(&[COMMAND_ROOT, "give"], Vec::new())), "");
        assert_eq!(
            definition_id(&invocation(
                &[COMMAND_ROOT, "give"],
                vec![CommandArgument::new(
                    "other".to_string(),
                    CommandArgumentValue::Integer(5),
                )]
            )),
            ""
        );
    }

    #[test]
    fn player_commands_require_a_player_source() {
        let mut host = FakeHost::new();
        let source = console_source();
        let commands = [
            invocation(&[COMMAND_ROOT, "hand"], Vec::new()),
            invocation(&[COMMAND_ROOT, "look"], Vec::new()),
            invocation(&[COMMAND_ROOT, "give"], Vec::new()),
        ];
        for command in commands {
            let flow = run(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel, "literals={:?}", command.literals);
        }
        assert_eq!(host.commands.failure.len(), 3);
        for line in &host.commands.failure {
            assert_eq!(line.plain(), "You must be a player");
            assert_eq!(
                line.content,
                TextContent::Translatable {
                    key: "argument.entity.required.player".to_string(),
                    fallback: Some("You must be a player".to_string()),
                    arguments: Vec::new(),
                }
            );
        }
        assert!(host.commands.feedback.is_empty());
        assert!(host.commands.ran.is_empty());
    }

    #[test]
    fn give_unknown_definition_fails_with_requested_id() {
        with_definitions(Vec::new(), || {
            let mut host = FakeHost::new();
            let player = joined_player(&mut host);
            let source = CommandSource::Player {
                player,
                permission: PermissionLevel::Gamemasters,
            };
            let identifier = Identifier::parse("infinity_nexus_multiblock:missing").expect("id");
            let command = invocation(
                &[COMMAND_ROOT, "give"],
                vec![CommandArgument::new(
                    "definition".to_string(),
                    CommandArgumentValue::Id(identifier),
                )],
            )
            .with_player(player);
            let flow = run(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            assert_eq!(host.commands.failure.len(), 1);
            assert_eq!(
                host.commands.failure[0].plain(),
                "Unknown multiblock definition: infinity_nexus_multiblock:missing"
            );
            assert_eq!(
                host.commands.failure[0].content,
                TextContent::Translatable {
                    key: "command.infinity_nexus_multiblock.unknown_definition".to_string(),
                    fallback: Some("Unknown multiblock definition: %s".to_string()),
                    arguments: vec![Text::literal("infinity_nexus_multiblock:missing")],
                }
            );
            assert!(host.commands.feedback.is_empty());
        });
    }

    #[test]
    fn give_known_definition_without_controller_item_fails_with_literal_fallback() {
        let id = "infinity_nexus_multiblock:give_no_controller";
        with_definitions(vec![test_definition(id)], || {
            let mut host = FakeHost::new();
            let player = joined_player(&mut host);
            let source = CommandSource::Player {
                player,
                permission: PermissionLevel::Gamemasters,
            };
            let identifier = Identifier::parse(id).expect("id");
            let command = invocation(
                &[COMMAND_ROOT, "give"],
                vec![CommandArgument::new(
                    "definition".to_string(),
                    CommandArgumentValue::Id(identifier),
                )],
            )
            .with_player(player);
            let flow = run(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            assert_eq!(host.commands.failure.len(), 1);
            assert_eq!(
                host.commands.failure[0].plain(),
                format!("Could not create the multiblock controller for {id}")
            );
            assert_eq!(
                host.commands.failure[0].content,
                TextContent::Literal(format!(
                    "Could not create the multiblock controller for {id}"
                ))
            );
            assert!(host.commands.feedback.is_empty());
        });
    }

    /// Host de teste dos comandos: responde o data pack do servidor
    /// (`ResourcesHost`), receitas vazias (`RecipesHost`), mundo/jogador
    /// configuraveis para `hand`/`look`/`give` e captura feedbacks/falhas
    /// (`Commands`/`Messages`). Nao executa comandos vanilla.
    struct ReloadHost {
        resources: Vec<(Identifier, Vec<u8>)>,
        feedback: Vec<Text>,
        feedback_broadcast: Vec<Text>,
        failure: Vec<Text>,
        dimension: &'static str,
        host_level: Option<LevelRef>,
        player: Option<PlayerRef>,
        player_level: Option<LevelRef>,
        player_dimension: Option<Identifier>,
        living: bool,
        hand: Option<ItemStack>,
        item_keys: HashMap<String, ItemKey>,
        hand_calls: RefCell<Vec<Hand>>,
        item_json: Option<Result<String, ItemJsonError>>,
        item_json_calls: RefCell<usize>,
        pick: Option<ClipHit>,
        pick_calls: RefCell<Vec<(EntityRef, f64)>>,
        blocks: HashMap<[i32; 3], BlockState>,
        block_keys: HashMap<String, BlockKey>,
        block_names: HashMap<BlockKey, String>,
        properties: HashMap<BlockState, Vec<(String, String)>>,
        air: HashSet<BlockKey>,
        level_requests: RefCell<Vec<String>>,
        give_calls: Vec<ItemStack>,
        drop_calls: Vec<(ItemStack, bool)>,
        give_result: Result<(), PlayerDataRefusal>,
        drop_result: Result<Option<ItemStack>, StackWriteError>,
    }

    impl ReloadHost {
        fn new(resources: Vec<(Identifier, Vec<u8>)>) -> Self {
            Self {
                resources,
                feedback: Vec::new(),
                feedback_broadcast: Vec::new(),
                failure: Vec::new(),
                dimension: "minecraft:overworld",
                host_level: None,
                player: None,
                player_level: None,
                player_dimension: None,
                living: false,
                hand: None,
                hand_calls: RefCell::new(Vec::new()),
                item_keys: HashMap::new(),
                item_json: None,
                item_json_calls: RefCell::new(0),
                pick: None,
                pick_calls: RefCell::new(Vec::new()),
                blocks: HashMap::new(),
                block_keys: HashMap::new(),
                block_names: HashMap::new(),
                properties: HashMap::new(),
                air: HashSet::new(),
                level_requests: RefCell::new(Vec::new()),
                give_calls: Vec::new(),
                drop_calls: Vec::new(),
                give_result: Ok(()),
                drop_result: Ok(None),
            }
        }
    }

    impl ConfigHost for ReloadHost {
        fn dimension(&self) -> &'static str {
            self.dimension
        }
    }

    impl EntitiesHost for ReloadHost {
        fn level(&self, dimension: &str) -> Option<LevelRef> {
            self.level_requests.borrow_mut().push(dimension.to_string());
            if self.dimension == dimension {
                self.host_level
            } else {
                None
            }
        }
    }

    impl LivingHost for ReloadHost {
        fn living(&self, entity: EntityRef) -> Option<LivingRef> {
            self.living.then(|| LivingRef::new(entity))
        }
    }

    impl PlayersHost for ReloadHost {
        fn player(&self, uuid: u128) -> Option<PlayerRef> {
            if uuid == PLAYER_UUID {
                self.player
            } else {
                None
            }
        }
    }

    impl mod_api::Host for ReloadHost {
        fn backend(&self) -> Option<BackendRef<'_>> {
            Some(mod_api::__private::backend_ref(self))
        }
    }
    impl Backend for ReloadHost {}
    mod_api::impl_host_areas!(
        ReloadHost,
        except(items, keys, recipes, resources, config, entities, living, players)
    );
    mod_api::impl_server_host_areas!(ReloadHost, except(mod_state, services));
    mod_api::impl_backend_areas!(
        ReloadHost,
        except(block_states, entities, levels, living, players)
    );
    impl ServerHost for ReloadHost {
        fn backend_mut(&mut self) -> Option<mod_api::BackendMutRef<'_>> {
            use mod_api::__private::game::BackendMutRefOf;
            Some(mod_api::BackendMutRef::of(self))
        }
    }
    impl BackendMut for ReloadHost {}
    mod_api::impl_backend_mut_areas!(ReloadHost, except(players));

    impl BlockStatesBackend for ReloadHost {
        fn block_metadata_name(&self, block: BlockKey) -> Result<&str, BlockStateError> {
            self.block_names
                .get(&block)
                .map(String::as_str)
                .ok_or(BlockStateError::UnknownBlock)
        }
        fn block_metadata_visit_properties(
            &self,
            state: BlockStateRecord,
            visit: &mut dyn FnMut(&str, &str),
        ) -> Result<(), BlockStateError> {
            let key: BlockState = state.into();
            if !self.block_names.contains_key(&key.block()) {
                return Err(BlockStateError::UnknownBlock);
            }
            if let Some(properties) = self.properties.get(&key) {
                for (name, value) in properties {
                    visit(name, value);
                }
            }
            Ok(())
        }
        fn block_state_is_air(&self, state: BlockState) -> Option<bool> {
            Some(self.air.contains(&state.block()))
        }
        fn block_state_definition(
            &self,
            _block: BlockKey,
        ) -> Option<Vec<mod_api::StateProperty>> {
            None
        }
    }

    impl EntitiesBackend for ReloadHost {
        fn entity_pick(&self, entity: EntityRef, distance: f64) -> Option<ClipHit> {
            self.pick_calls.borrow_mut().push((entity, distance));
            self.pick
        }
    }

    impl LevelsBackend for ReloadHost {
        fn level_block_state(&self, _level: LevelRef, pos: [i32; 3]) -> Option<BlockState> {
            self.blocks.get(&pos).copied()
        }
    }
    impl LevelsClientBackend for ReloadHost {}

    impl LivingBackend for ReloadHost {
        fn living_hand_item(&self, _living: LivingRef, hand: Hand) -> Option<ItemStack> {
            self.hand_calls.borrow_mut().push(hand);
            self.hand.clone()
        }
    }
    impl LivingClientBackend for ReloadHost {}

    impl PlayersBackend for ReloadHost {
        fn player_level(&self, _player: PlayerRef) -> Option<LevelRef> {
            self.player_level
        }
        fn player_dimension(&self, _player: PlayerRef) -> Option<Identifier> {
            self.player_dimension.clone()
        }
    }
    impl PlayersClientBackend for ReloadHost {}

    impl PlayersBackendMut for ReloadHost {
        fn player_give_stack(
            &mut self,
            _player: PlayerRef,
            stack: ItemStack,
        ) -> Result<(), PlayerDataRefusal> {
            self.give_calls.push(stack);
            self.give_result.clone()
        }
        fn player_drop_stack(
            &mut self,
            _player: PlayerRef,
            stack: ItemStack,
            thrown_by_player: bool,
        ) -> Result<Option<ItemStack>, StackWriteError> {
            self.drop_calls.push((stack, thrown_by_player));
            self.drop_result.clone()
        }
    }

    impl ModStateServerHost for ReloadHost {
        fn schedule_task(
            &mut self,
            _delay_ticks: u32,
            _token: u64,
        ) -> Result<mod_api::TaskId, mod_api::ScheduleError> {
            Ok(mod_api::TaskId(1))
        }
    }

    impl ItemsHost for ReloadHost {
        fn item_key(&self, id: &Identifier) -> Option<ItemKey> {
            self.item_keys.get(&id.to_string()).copied()
        }
        fn item_to_json(&self, _stack: Option<&ItemStack>) -> Result<String, ItemJsonError> {
            *self.item_json_calls.borrow_mut() += 1;
            match &self.item_json {
                Some(result) => result.clone(),
                None => Err(ItemJsonError::Unavailable),
            }
        }
    }

    impl KeysHost for ReloadHost {
        fn block_key(&self, id: &str) -> Option<mod_api::BlockKey> {
            self.block_keys.get(id).copied()
        }
    }

    impl ResourcesHost for ReloadHost {
        fn resource(&self, pack_type: PackType, identifier: &Identifier) -> Option<Vec<u8>> {
            if !matches!(pack_type, PackType::ServerData) {
                return None;
            }
            self.resources
                .iter()
                .find(|(id, _)| id == identifier)
                .map(|(_, bytes)| bytes.clone())
        }
        fn resource_stack(&self, pack_type: PackType, identifier: &Identifier) -> Vec<Vec<u8>> {
            self.resource(pack_type, identifier).into_iter().collect()
        }
        fn list_resources(
            &self,
            pack_type: PackType,
            directory: &str,
            suffix: &str,
        ) -> Vec<Identifier> {
            if !matches!(pack_type, PackType::ServerData) {
                return Vec::new();
            }
            let prefix = format!("{directory}/");
            self.resources
                .iter()
                .map(|(id, _)| id.clone())
                .filter(|id| id.path().starts_with(&prefix) && id.path().ends_with(suffix))
                .collect()
        }
    }

    impl RecipesHost for ReloadHost {
        fn recipes_of_type(&self, _kind: &str) -> Arc<[Recipe]> {
            Vec::new().into()
        }
        fn recipe_types(&self) -> Arc<[String]> {
            Vec::new().into()
        }
        fn recipe_ingredient(&self, _json: &str) -> Result<Option<Ingredient>, RecipeJsonError> {
            Ok(None)
        }
        fn recipe_fluid_ingredient(
            &self,
            _json: &str,
        ) -> Result<Option<FluidIngredient>, RecipeJsonError> {
            Ok(None)
        }
        fn recipe_result(&self, _json: &str) -> Result<Option<ItemStack>, RecipeJsonError> {
            Ok(None)
        }
        fn known_recipes(&mut self) -> Arc<[i32]> {
            Vec::new().into()
        }
        fn recipe_book_category(&mut self, _kind: &str) -> Option<RecipeBookCategory> {
            None
        }
    }

    impl ServicesServerHost for ReloadHost {
        fn commands(&mut self) -> &mut dyn Commands {
            self
        }
        fn messages(&self) -> &dyn Messages {
            self
        }
    }

    impl Commands for ReloadHost {
        fn feedback(&mut self, line: Text) -> Result<(), TextFormError> {
            self.feedback.push(line);
            Ok(())
        }
        fn feedback_broadcast(&mut self, line: Text) -> Result<(), TextFormError> {
            self.feedback_broadcast.push(line);
            Ok(())
        }
        fn failure(&mut self, line: Text) -> Result<(), TextFormError> {
            self.failure.push(line);
            Ok(())
        }
    }

    impl Messages for ReloadHost {
        fn broadcast(&self, _line: Text) -> Result<(), TextFormError> {
            Ok(())
        }
        fn text_allowed(&self, _text: &str) -> Option<bool> {
            Some(true)
        }
    }

    fn run_on(
        host: &mut dyn ServerHost,
        source: &CommandSource,
        command: &CommandInvocation,
    ) -> Flow {
        let mut event = RunModCommandEvent {
            source,
            command,
            cancelled: false,
        };
        dispatch(host, &mut event)
    }

    #[test]
    fn reload_reads_definition_files_from_server_data_resources() {
        let good = Identifier::parse("mymod:multiblock/demo.json").unwrap();
        let bad = Identifier::parse("mymod:multiblock/bad.json").unwrap();
        let host = ReloadHost::new(vec![
            (good, br#"{"id":"mymod:demo"}"#.to_vec()),
            (bad, b"{oops".to_vec()),
        ]);
        let files =
            crate::definitions::reload::read_server_definition_files(&host).expect("arquivos");
        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            vec!["mymod:demo"]
        );
        let empty = ReloadHost::new(Vec::new());
        let empty_files = crate::definitions::reload::read_server_definition_files(&empty)
            .expect("diretorio vazio e' um reload valido com 0 definicoes");
        assert!(empty_files.is_empty());
    }

    #[test]
    fn reload_command_broadcasts_success_without_running_vanilla_reload() {
        with_definitions(Vec::new(), || {
            let resource = Identifier::parse("mymod:multiblock/demo.json").unwrap();
            let mut host = ReloadHost::new(vec![(resource, br#"{}"#.to_vec())]);
            let source = console_source();
            let command = invocation(&[COMMAND_ROOT, "reload"], Vec::new());
            let flow = run_on(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            assert!(host.failure.is_empty());
            assert!(host.feedback.is_empty());
            assert_eq!(host.feedback_broadcast.len(), 1);
            assert_eq!(
                host.feedback_broadcast[0].plain(),
                "Reloaded 0 multiblock definitions and 0 recipes"
            );
            assert_eq!(
                host.feedback_broadcast[0].content,
                TextContent::Translatable {
                    key: "command.infinity_nexus_multiblock.reload.success".to_string(),
                    fallback: Some(
                        "Reloaded %s multiblock definitions and %s recipes".to_string()
                    ),
                    arguments: vec![Text::literal("0"), Text::literal("0")],
                }
            );
        });
    }

    #[test]
    fn reload_command_with_empty_pack_clears_definitions_and_succeeds_with_zero() {
        with_definitions(vec![test_definition("mymod:old")], || {
            let mut host = ReloadHost::new(Vec::new());
            let source = console_source();
            let command = invocation(&[COMMAND_ROOT, "reload"], Vec::new());
            let flow = run_on(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            assert!(host.failure.is_empty());
            assert!(registry::all().is_empty());
            assert_eq!(host.feedback_broadcast.len(), 1);
            assert_eq!(
                host.feedback_broadcast[0].plain(),
                "Reloaded 0 multiblock definitions and 0 recipes"
            );
        });
    }

    #[test]
    fn reload_command_defers_success_summary_until_async_resolution_ends() {
        // `Host::block_key` exige fase World (Metadata) e o backend de fase
        // so e' instalado por `initialize`.
        let _ = mod_api::__private::initialize();
        let _world =
            mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        with_definitions(vec![test_definition("mymod:old")], || {
            // 9 blocos distintos nos matchers -> 9 consultas ao host, mais que
            // a cota de 8 por passo: a resolucao vira task agendada.
            let matchers: serde_json::Map<String, Value> = (0..9)
                .map(|index| {
                    (
                        char::from(b'A' + index as u8).to_string(),
                        json!(format!("mymod:block_{index}")),
                    )
                })
                .collect();
            let definition = json!({
                "schema_version": 2,
                "id": "mymod:async_demo",
                "type": "storage",
                "pattern": {
                    "anchor": "A",
                    "layers": ["ABCDEFGHI"],
                    "matchers": matchers,
                },
            });
            let resource = Identifier::parse("mymod:multiblock/async_demo.json").unwrap();
            let mut host = ReloadHost::new(vec![(
                resource,
                serde_json::to_vec(&definition).unwrap(),
            )]);
            let source = console_source();
            let command = invocation(&[COMMAND_ROOT, "reload"], Vec::new());
            let flow = run_on(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            // Ainda resolvendo: nao transmite contagem antiga/stale.
            assert!(host.feedback_broadcast.is_empty());
            assert!(registry::is_resolving());
            let mut steps = 0;
            while registry::is_resolving() && steps < 16 {
                let event = mod_api::ScheduledTaskEvent {
                    id: mod_api::TaskId(1),
                    owner: crate::MOD_ID,
                    token: crate::definitions::registry::RESOLVE_TASK_TOKEN,
                };
                registry::handle_scheduled_task(&mut host, &event);
                steps += 1;
            }
            assert!(!registry::is_resolving(), "resolucao nao terminou");
            assert_eq!(host.feedback_broadcast.len(), 1);
            assert_eq!(
                host.feedback_broadcast[0].plain(),
                "Reloaded 0 multiblock definitions and 0 recipes"
            );
        });
    }

    #[test]
    fn hand_plain_item_sends_input_and_output_with_forced_count() {
        in_world(|| {
            let parts = test_parts();
            let player = test_player();
            let mut host = ReloadHost::new(Vec::new());
            host.player = Some(player);
            host.living = true;
            host.hand = ItemStack::new(parts.stone_item, 3);
            host.item_json = Some(Ok(
                r#"{"id":"minecraft:stone","count":64,"type":"minecraft:stone"}"#.to_string(),
            ));
            let source = player_source(player);
            let command =
                invocation(&[COMMAND_ROOT, "hand"], Vec::new()).with_player(player);
            let flow = run_on(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            assert!(host.failure.is_empty());
            assert!(host.feedback_broadcast.is_empty());
            assert_eq!(*host.hand_calls.borrow(), vec![Hand::Main]);
            assert_eq!(*host.item_json_calls.borrow(), 1);
            assert_eq!(host.feedback.len(), 2);
            assert_copyable_payload(
                &host.feedback[0],
                "Input for ingredients (click to copy):",
                "\"minecraft:stone\"",
            );
            assert_copyable_payload(
                &host.feedback[1],
                "Output for output; in the builder use id/count/components (click to copy):",
                "{\"type\":\"item\",\"id\":\"minecraft:stone\",\"count\":3}",
            );
        });
    }

    #[test]
    fn hand_patched_item_encodes_components_and_forces_stack_count() {
        in_world(|| {
            let parts = test_parts();
            let player = test_player();
            let mut host = ReloadHost::new(Vec::new());
            host.player = Some(player);
            host.living = true;
            host.hand = ItemStack::new(parts.stone_item, 3);
            let encoded = json!({
                "id": "minecraft:diamond_sword",
                "count": 1,
                "components": {
                    "minecraft:damage": 10,
                    "!minecraft:unbreakable": {},
                },
                "rarity": "epic",
            });
            host.item_json = Some(Ok(serde_json::to_string(&encoded).unwrap()));
            let source = player_source(player);
            let command =
                invocation(&[COMMAND_ROOT, "hand"], Vec::new()).with_player(player);
            let flow = run_on(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            assert!(host.failure.is_empty());
            assert_eq!(host.feedback.len(), 2);
            let components =
                r#"{"!minecraft:unbreakable":{},"minecraft:damage":10}"#;
            let expected_input = format!(
                "{{\"neoforge:ingredient_type\":\"neoforge:components\",\"items\":\"minecraft:diamond_sword\",\"components\":{components}}}"
            );
            let expected_output = format!(
                "{{\"type\":\"item\",\"id\":\"minecraft:diamond_sword\",\"count\":3,\"components\":{components},\"rarity\":\"epic\"}}"
            );
            assert_copyable_payload(
                &host.feedback[0],
                "Input for ingredients (click to copy):",
                &expected_input,
            );
            assert_copyable_payload(
                &host.feedback[1],
                "Output for output; in the builder use id/count/components (click to copy):",
                &expected_output,
            );
        });
    }

    #[test]
    fn hand_reports_encode_failed_for_bad_host_json_and_shapes() {
        in_world(|| {
            let parts = test_parts();
            let player = test_player();
            let cases = vec![
                Err(ItemJsonError::Unavailable),
                Ok("{".to_string()),
                Ok("\"minecraft:stone\"".to_string()),
                Ok("[1]".to_string()),
                Ok(
                    r#"{"id":"minecraft:stone","components":[]}"#.to_string(),
                ),
                Ok(r#"{"id":5,"components":{}}"#.to_string()),
            ];
            for case in cases {
                let mut host = ReloadHost::new(Vec::new());
                host.player = Some(player);
                host.living = true;
                host.hand = ItemStack::new(parts.stone_item, 1);
                host.item_json = Some(case.clone());
                let source = player_source(player);
                let command =
                    invocation(&[COMMAND_ROOT, "hand"], Vec::new()).with_player(player);
                let flow = run_on(&mut host, &source, &command);
                assert_eq!(flow, Flow::Cancel, "case={case:?}");
                assert_eq!(*host.hand_calls.borrow(), vec![Hand::Main]);
                assert_eq!(*host.item_json_calls.borrow(), 1);
                assert_encode_failed(&host);
                assert!(host.feedback_broadcast.is_empty());
            }
        });
    }

    #[test]
    fn hand_empty_hand_or_missing_living_fails_with_hand_empty() {
        in_world(|| {
            let parts = test_parts();
            let player = test_player();

            // Vivo, mas mao vazia: consulta o backend e recebe None.
            let mut host = ReloadHost::new(Vec::new());
            host.player = Some(player);
            host.living = true;
            host.hand = None;
            let source = player_source(player);
            let command = invocation(&[COMMAND_ROOT, "hand"], Vec::new()).with_player(player);
            let flow = run_on(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            assert_eq!(*host.hand_calls.borrow(), vec![Hand::Main]);
            assert_eq!(*host.item_json_calls.borrow(), 0);
            assert!(host.feedback.is_empty());
            assert_eq!(host.failure.len(), 1);
            assert_eq!(host.failure[0].plain(), "You are not holding an item");
            assert_eq!(
                host.failure[0].content,
                TextContent::Translatable {
                    key: "command.infinity_nexus_multiblock.hand.empty".to_string(),
                    fallback: Some("You are not holding an item".to_string()),
                    arguments: Vec::new(),
                }
            );

            // Sem entidade viva (`living` false): nem chama o backend de mao.
            let mut host = ReloadHost::new(Vec::new());
            host.player = Some(player);
            host.living = false;
            host.hand = ItemStack::new(parts.stone_item, 1);
            let flow = run_on(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            assert!(host.hand_calls.borrow().is_empty());
            assert_eq!(*host.item_json_calls.borrow(), 0);
            assert!(host.feedback.is_empty());
            assert_eq!(host.failure.len(), 1);
            assert_eq!(host.failure[0].plain(), "You are not holding an item");
        });
    }

    #[test]
    fn hand_without_player_source_fails_before_touching_living() {
        in_world(|| {
            let mut host = ReloadHost::new(Vec::new());
            let source = player_source(test_player());
            let command = invocation(&[COMMAND_ROOT, "hand"], Vec::new());
            let flow = run_on(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            assert!(host.hand_calls.borrow().is_empty());
            assert!(host.feedback.is_empty());
            assert_eq!(host.failure.len(), 1);
            assert_eq!(host.failure[0].plain(), "You must be a player");
        });
    }

    #[test]
    fn look_block_without_properties_sends_block_and_matcher_only() {
        in_world(|| {
            let parts = test_parts();
            let state = test_state(parts);
            let player = test_player();
            let mut host = ReloadHost::new(Vec::new());
            host.player = Some(player);
            host.player_level = Some(test_level());
            host.pick = Some(ClipHit {
                miss: false,
                block: [1, 2, 3],
                face: BlockFace::Up,
                location: [1.5, 2.5, 1.5],
                inside: false,
                world_border: false,
            });
            host.blocks.insert([1, 2, 3], state);
            host.block_names
                .insert(parts.stone_block, "minecraft:stone".to_string());
            let (source, command) = player_command("look", Vec::new());
            let flow = run_on(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            assert!(host.failure.is_empty());
            assert!(host.feedback_broadcast.is_empty());
            assert_eq!(*host.pick_calls.borrow(), vec![(player.entity(), LOOK_DISTANCE)]);
            assert!(host.level_requests.borrow().is_empty());
            assert_eq!(host.feedback.len(), 2);
            assert_copyable_payload(
                &host.feedback[0],
                "Block for the builder block field (click to copy):",
                "minecraft:stone",
            );
            assert_copyable_payload(
                &host.feedback[1],
                "Matcher (click to copy):",
                "{\"block\":\"minecraft:stone\"}",
            );
        });
    }

    #[test]
    fn look_block_with_properties_sends_sorted_state_and_falls_back_to_host_level() {
        in_world(|| {
            let parts = test_parts();
            let state = test_state(parts);
            let player = test_player();
            let mut host = ReloadHost::new(Vec::new());
            host.player = Some(player);
            host.player_level = None;
            host.player_dimension =
                Some(Identifier::parse("minecraft:overworld").unwrap());
            host.host_level = Some(test_level());
            host.pick = Some(ClipHit {
                miss: false,
                block: [4, 5, 6],
                face: BlockFace::North,
                location: [4.5, 5.5, 6.5],
                inside: true,
                world_border: true,
            });
            host.blocks.insert([4, 5, 6], state);
            host.block_names
                .insert(parts.stone_block, "minecraft:stone".to_string());
            host.properties.insert(
                state,
                vec![
                    ("half".to_string(), "bottom".to_string()),
                    ("facing".to_string(), "east".to_string()),
                ],
            );
            let (source, command) = player_command("look", Vec::new());
            let flow = run_on(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            assert!(host.failure.is_empty());
            assert_eq!(*host.level_requests.borrow(), vec!["minecraft:overworld"]);
            assert_eq!(host.feedback.len(), 3);
            assert_copyable_payload(
                &host.feedback[0],
                "Block for the builder block field (click to copy):",
                "minecraft:stone",
            );
            assert_copyable_payload(
                &host.feedback[1],
                "Matcher (click to copy):",
                "{\"block\":\"minecraft:stone\",\"state\":{\"facing\":\"east\",\"half\":\"bottom\"}}",
            );
            assert_copyable_payload(
                &host.feedback[2],
                "State (click to copy):",
                "{\"facing\":\"east\",\"half\":\"bottom\"}",
            );
        });
    }

    #[test]
    fn look_accepts_world_border_hits_like_java() {
        in_world(|| {
            let parts = test_parts();
            let state = test_state(parts);
            let player = test_player();
            let mut host = ReloadHost::new(Vec::new());
            host.player = Some(player);
            host.player_level = Some(test_level());
            host.pick = Some(ClipHit {
                miss: false,
                block: [0, 64, 0],
                face: BlockFace::Down,
                location: [0.5, 64.0, 0.5],
                inside: false,
                world_border: true,
            });
            host.blocks.insert([0, 64, 0], state);
            host.block_names
                .insert(parts.stone_block, "minecraft:stone".to_string());
            let (source, command) = player_command("look", Vec::new());
            let flow = run_on(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            assert!(host.failure.is_empty());
            assert_eq!(host.feedback.len(), 2);
        });
    }

    #[test]
    fn look_reports_no_block_for_pick_miss_state_missing_air_and_no_level() {
        in_world(|| {
            let parts = test_parts();
            let state = test_state(parts);
            let player = test_player();
            let valid_hit = ClipHit {
                miss: false,
                block: [1, 2, 3],
                face: BlockFace::Up,
                location: [1.5, 2.5, 1.5],
                inside: false,
                world_border: false,
            };
            let cases: Vec<(&str, Box<dyn Fn(&mut ReloadHost)>)> = vec![
                (
                    "no pick backend result",
                    Box::new(|host| {
                        host.pick = None;
                    }),
                ),
                (
                    "ray miss",
                    Box::new(move |host| {
                        host.pick = Some(ClipHit {
                            miss: true,
                            ..valid_hit
                        });
                    }),
                ),
                (
                    "block state missing",
                    Box::new(move |host| {
                        host.pick = Some(valid_hit);
                    }),
                ),
                (
                    "air state",
                    Box::new(move |host| {
                        host.pick = Some(valid_hit);
                        host.blocks.insert([1, 2, 3], state);
                        host.air.insert(parts.stone_block);
                    }),
                ),
                (
                    "no player level and no host level",
                    Box::new(move |host| {
                        host.pick = Some(valid_hit);
                        host.blocks.insert([1, 2, 3], state);
                    }),
                ),
                (
                    "level fallback for another dimension",
                    Box::new(move |host| {
                        host.player_dimension =
                            Some(Identifier::parse("minecraft:the_nether").unwrap());
                        host.host_level = Some(test_level());
                        host.pick = Some(valid_hit);
                        host.blocks.insert([1, 2, 3], state);
                    }),
                ),
            ];
            for (name, configure) in cases {
                let mut host = ReloadHost::new(Vec::new());
                host.player = Some(player);
                host.dimension = "minecraft:overworld";
                configure(&mut host);
                let (source, command) = player_command("look", Vec::new());
                let flow = run_on(&mut host, &source, &command);
                assert_eq!(flow, Flow::Cancel, "{name}");
                assert_eq!(*host.pick_calls.borrow(), vec![(player.entity(), LOOK_DISTANCE)], "{name}");
                assert_look_no_block(&host);
                match name {
                    "no player level and no host level" => {
                        assert_eq!(*host.level_requests.borrow(), vec!["minecraft:overworld"]);
                    }
                    "level fallback for another dimension" => {
                        assert_eq!(*host.level_requests.borrow(), vec!["minecraft:the_nether"]);
                    }
                    _ => {}
                }
            }
        });
    }

    #[test]
    fn look_missing_block_registry_name_fails_with_encode_failed() {
        in_world(|| {
            let parts = test_parts();
            let state = test_state(parts);
            let player = test_player();
            let mut host = ReloadHost::new(Vec::new());
            host.player = Some(player);
            host.player_level = Some(test_level());
            host.pick = Some(ClipHit {
                miss: false,
                block: [1, 2, 3],
                face: BlockFace::Up,
                location: [1.5, 2.5, 1.5],
                inside: false,
                world_border: false,
            });
            host.blocks.insert([1, 2, 3], state);
            // `block_names` vazio: `BlockStates::name` devolve UnknownBlock.
            let (source, command) = player_command("look", Vec::new());
            let flow = run_on(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            assert_encode_failed(&host);
        });
    }

    #[test]
    fn look_without_player_source_fails_before_picking() {
        in_world(|| {
            let mut host = ReloadHost::new(Vec::new());
            let source = player_source(test_player());
            let command = invocation(&[COMMAND_ROOT, "look"], Vec::new());
            let flow = run_on(&mut host, &source, &command);
            assert_eq!(flow, Flow::Cancel);
            assert!(host.pick_calls.borrow().is_empty());
            assert!(host.feedback.is_empty());
            assert_eq!(host.failure.len(), 1);
            assert_eq!(host.failure[0].plain(), "You must be a player");
        });
    }

    #[test]
    fn give_known_definition_gives_controller_with_definition_component() {
        let id = "mymod:give_demo";
        with_definitions(vec![test_definition(id)], || {
            in_world(|| {
                let parts = test_parts();
                let player = test_player();
                let mut host = ReloadHost::new(Vec::new());
                host.player = Some(player);
                host.item_keys
                    .insert(content::CONTROLLER.to_string(), parts.controller_item);
                let source = player_source(player);
                let command = invocation(
                    &[COMMAND_ROOT, "give"],
                    vec![CommandArgument::new(
                        "definition".to_string(),
                        CommandArgumentValue::Id(Identifier::parse(id).unwrap()),
                    )],
                )
                .with_player(player);
                let flow = run_on(&mut host, &source, &command);
                assert_eq!(flow, Flow::Cancel);
                assert!(host.failure.is_empty());
                assert!(host.feedback_broadcast.is_empty());
                assert!(host.drop_calls.is_empty());
                assert_eq!(host.give_calls.len(), 1);
                let stack = &host.give_calls[0];
                assert_eq!(stack.item(), parts.controller_item);
                assert_eq!(stack.count(), 1);
                assert_eq!(
                    crate::components::definition_of(stack).as_deref(),
                    Some(id)
                );
                assert_eq!(host.feedback.len(), 1);
                assert_eq!(
                    host.feedback[0].plain(),
                    format!("Gave a multiblock controller for {id}")
                );
                assert_eq!(
                    host.feedback[0].content,
                    TextContent::Translatable {
                        key: "command.infinity_nexus_multiblock.give".to_string(),
                        fallback: Some("Gave a multiblock controller for %s".to_string()),
                        arguments: vec![Text::literal(id)],
                    }
                );
            });
        });
    }

    #[test]
    fn give_falls_back_to_drop_when_inventory_refuses_and_always_reports_give() {
        let id = "mymod:give_drop_demo";
        with_definitions(vec![test_definition(id)], || {
            in_world(|| {
                let parts = test_parts();
                let player = test_player();
                let cases = vec![
                    Ok(None),
                    Ok(Some(ItemStack::new(parts.controller_item, 2).unwrap())),
                    Err(StackWriteError::Unavailable),
                ];
                for drop_result in cases {
                    let mut host = ReloadHost::new(Vec::new());
                    host.player = Some(player);
                    host.item_keys
                        .insert(content::CONTROLLER.to_string(), parts.controller_item);
                    host.give_result = Err(PlayerDataRefusal::Stale);
                    host.drop_result = drop_result;
                    let source = player_source(player);
                    let command = invocation(
                        &[COMMAND_ROOT, "give"],
                        vec![CommandArgument::new(
                            "definition".to_string(),
                            CommandArgumentValue::Id(Identifier::parse(id).unwrap()),
                        )],
                    )
                    .with_player(player);
                    let flow = run_on(&mut host, &source, &command);
                    assert_eq!(flow, Flow::Cancel);
                    assert!(host.failure.is_empty());
                    assert_eq!(host.give_calls.len(), 1);
                    assert_eq!(host.drop_calls.len(), 1);
                    let (dropped, thrown) = &host.drop_calls[0];
                    assert_eq!(dropped.item(), parts.controller_item);
                    assert_eq!(dropped.count(), 1);
                    assert_eq!(crate::components::definition_of(dropped).as_deref(), Some(id));
                    assert!(!*thrown);
                    assert_eq!(host.feedback.len(), 1);
                    assert_eq!(
                        host.feedback[0].plain(),
                        format!("Gave a multiblock controller for {id}")
                    );
                }
            });
        });
    }

    #[test]
    fn give_missing_definition_argument_fails_with_empty_id() {
        with_definitions(Vec::new(), || {
            in_world(|| {
                let player = test_player();
                let mut host = ReloadHost::new(Vec::new());
                host.player = Some(player);
                let source = player_source(player);
                let command =
                    invocation(&[COMMAND_ROOT, "give"], Vec::new()).with_player(player);
                let flow = run_on(&mut host, &source, &command);
                assert_eq!(flow, Flow::Cancel);
                assert!(host.give_calls.is_empty());
                assert!(host.drop_calls.is_empty());
                assert!(host.feedback.is_empty());
                assert_eq!(host.failure.len(), 1);
                assert_eq!(
                    host.failure[0].plain(),
                    "Unknown multiblock definition: "
                );
                assert_eq!(
                    host.failure[0].content,
                    TextContent::Translatable {
                        key: "command.infinity_nexus_multiblock.unknown_definition"
                            .to_string(),
                        fallback: Some(
                            "Unknown multiblock definition: %s".to_string()
                        ),
                        arguments: vec![Text::literal("")],
                    }
                );
            });
        });
    }

    #[test]
    fn reload_command_publishes_valid_definition_and_counts_generated_recipe() {
        in_world(|| {
            let parts = test_parts();
            with_definitions(Vec::new(), || {
                let definition = json!({
                    "schema_version": 2,
                    "id": "mymod:reload_demo",
                    "type": "storage",
                    "pattern": {
                        "anchor": "A",
                        "layers": [["A"]],
                        "matchers": {"A": "minecraft:stone"},
                    },
                    "recipe": {
                        "pattern": ["A"],
                        "key": {"A": "minecraft:stone"},
                    },
                });
                let resource =
                    Identifier::parse("mymod:multiblock/reload_demo.json").unwrap();
                let mut host = ReloadHost::new(vec![(
                    resource,
                    serde_json::to_vec(&definition).unwrap(),
                )]);
                host.block_keys
                    .insert("minecraft:stone".to_string(), parts.stone_block);
                host.block_names
                    .insert(parts.stone_block, "minecraft:stone".to_string());
                let source = console_source();
                let command = invocation(&[COMMAND_ROOT, "reload"], Vec::new());
                let flow = run_on(&mut host, &source, &command);
                assert_eq!(flow, Flow::Cancel);
                assert!(host.failure.is_empty());
                assert!(host.feedback.is_empty());
                assert!(!registry::is_resolving());
                assert!(!RELOAD_SUMMARY_PENDING.load(Ordering::Acquire));
                assert!(registry::get("mymod:reload_demo").is_some());
                assert!(
                    registry::resolved_files()
                        .contains_key("mymod:reload_demo")
                );
                assert_eq!(
                    controller_recipes::generate_recipes_from_registry().len(),
                    1
                );
                assert_eq!(host.feedback_broadcast.len(), 1);
                assert_eq!(
                    host.feedback_broadcast[0].plain(),
                    "Reloaded 1 multiblock definitions and 1 recipes"
                );
                assert_eq!(
                    host.feedback_broadcast[0].content,
                    TextContent::Translatable {
                        key: "command.infinity_nexus_multiblock.reload.success"
                            .to_string(),
                        fallback: Some(
                            "Reloaded %s multiblock definitions and %s recipes"
                                .to_string()
                        ),
                        arguments: vec![
                            Text::literal("1"),
                            Text::literal("1"),
                        ],
                    }
                );
            });
        });
    }

    #[test]
    fn reload_and_give_texts_format_counts_and_ids() {
        let success = reload_success_text(2, 3);
        assert_eq!(
            success.plain(),
            "Reloaded 2 multiblock definitions and 3 recipes"
        );
        assert_eq!(
            success.content,
            TextContent::Translatable {
                key: "command.infinity_nexus_multiblock.reload.success".to_string(),
                fallback: Some("Reloaded %s multiblock definitions and %s recipes".to_string()),
                arguments: vec![Text::literal("2"), Text::literal("3")],
            }
        );
        let give = command_text(
            "give",
            "Gave a multiblock controller for %s",
            vec![Text::literal("infinity_nexus_multiblock:demo")],
        );
        assert_eq!(
            give.plain(),
            "Gave a multiblock controller for infinity_nexus_multiblock:demo"
        );
        let failed = reload_failed_text("boom");
        assert_eq!(failed.plain(), "Could not reload multiblock data: boom");
    }
}
