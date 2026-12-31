//! Estado ativo da receita no BE/runtime (Fase 9.5).
//!
//! Porte de `MultiblockRecipeController` (`progress`, `maxProgress`,
//! `activeRecipeId`, `activeRecipe`, `activeThreads`, `activeEnergyTotal`,
//! `activeEntityTypes`), do `save`/`load` no NBT do BE (`MultiblockPersistence
//! Controller` chama `recipe().save/load`) e de `reset()`/`resetRecipe()`.
//!
//! Chaves NBT (mesmas do Java):
//! - `Progress` (int), `MaxProgress` (int)
//! - `Recipe` (string, omitido quando `activeRecipeId == null`)
//! - `ActiveEntities` (lista de ids, sempre escrita)
//! - `Upgrades` (compound com `Threads` int e `EnergyTotal` long)
//!
//! `activeRecipe` e os campos transitorios (`areaEntityCounts`,
//! `lastAreaEntityScan`, `cachedInfoStatus`, `lastInfoStatusGameTime`) ficam
//! no runtime e nao sao persistidos. `areaEntityCounts`/`lastAreaEntityScan`
//! sao a cache do scan de entidades da area (Fase 9.9). `refreshActiveEntityTypes` resolve os
//! seletores da receita ativa contra o registro de entidades injetado; para
//! tags de entidade o Horizon nao expoe a lista de membros (mesmo fallback da
//! 9.4), entao `tag_members` e' injetado pelo chamador.

use mod_api::{Compound, Host, Identifier, Tag};

use infinity_nexus_core::utils::{compound_get, compound_remove};

use crate::definitions::types::upgrade_math::MAX_THREADS;
use crate::recipes::{EntityTypeSelector, MultiblockRecipe, RecipeOutput};

pub const KEY_PROGRESS: &str = "Progress";
pub const KEY_MAX_PROGRESS: &str = "MaxProgress";
pub const KEY_RECIPE: &str = "Recipe";
pub const KEY_ACTIVE_ENTITIES: &str = "ActiveEntities";
pub const KEY_UPGRADES: &str = "Upgrades";
pub const KEY_THREADS: &str = "Threads";
pub const KEY_ENERGY_TOTAL: &str = "EnergyTotal";

/// Campos persistidos no NBT (subconjunto de [`RecipeRuntime`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipeSnapshot {
    pub progress: i32,
    pub max_progress: i32,
    pub active_recipe_id: Option<String>,
    pub active_threads: i32,
    pub active_energy_total: i64,
    pub active_entity_types: Vec<String>,
}

impl Default for RecipeSnapshot {
    fn default() -> Self {
        Self {
            progress: 0,
            max_progress: 0,
            active_recipe_id: None,
            active_threads: 1,
            active_energy_total: 0,
            active_entity_types: Vec::new(),
        }
    }
}

/// `MultiblockControllerBlockEntity.AreaEntityCount`: tipo de entidade
/// (`BuiltInRegistries.ENTITY_TYPE.getKey(type)`; `""` quando o id e' nulo) e
/// quantidade de entidades vivas na area.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AreaEntityCount {
    pub type_id: String,
    pub count: i32,
}

/// Valor inicial de `lastAreaEntityScan` no Java (`-20L`): forca o primeiro
/// scan em `areaEntityCounts()` mesmo com game time zero.
pub const INITIAL_AREA_ENTITY_SCAN: i64 = -20;

/// `MultiblockControllerBase.AREA_ENTITY_SCAN_INTERVAL = 10L`: intervalo
/// minimo (ticks) entre scans da area em `areaEntityCounts()`.
pub const AREA_ENTITY_SCAN_INTERVAL: i64 = 10;

/// Estado de runtime de `MultiblockRecipeController`.
#[derive(Clone, Debug, PartialEq)]
pub struct RecipeRuntime {
    pub progress: i32,
    pub max_progress: i32,
    pub active_recipe_id: Option<String>,
    /// `@Nullable MultiblockRecipe activeRecipe`: so em memoria (load zera).
    pub active_recipe: Option<std::sync::Arc<MultiblockRecipe>>,
    pub active_threads: i32,
    pub active_energy_total: i64,
    /// Ids resolvidos dos tipos de entidade da receita ativa.
    pub active_entity_types: Vec<String>,
    /// `areaEntityCounts` do Java (transitorio, nao persistido): resultado do
    /// ultimo `scanAreaEntities()`.
    pub area_entity_counts: Vec<AreaEntityCount>,
    /// `lastAreaEntityScan` do Java (transitorio): game time do ultimo scan;
    /// `-20` no inicio (nunca escaneado).
    pub last_area_entity_scan: i64,
    /// `cachedInfoStatus` do Java (transitorio, nao persistido):
    /// `[recipeStatus, buildStatus, dimensionStatus]` do ultimo `infoStatus`.
    pub cached_info_status: [i32; 3],
    /// `lastInfoStatusGameTime` do Java (transitorio): game time do cache
    /// acima; `-1` = nunca calculado.
    pub last_info_status_game_time: i64,
}

impl Default for RecipeRuntime {
    fn default() -> Self {
        Self {
            progress: 0,
            max_progress: 0,
            active_recipe_id: None,
            active_recipe: None,
            active_threads: 1,
            active_energy_total: 0,
            active_entity_types: Vec::new(),
            area_entity_counts: Vec::new(),
            last_area_entity_scan: INITIAL_AREA_ENTITY_SCAN,
            cached_info_status: [0, 0, 0],
            last_info_status_game_time: -1,
        }
    }
}

impl RecipeRuntime {
    pub fn snapshot(&self) -> RecipeSnapshot {
        RecipeSnapshot {
            progress: self.progress,
            max_progress: self.max_progress,
            active_recipe_id: self.active_recipe_id.clone(),
            active_threads: self.active_threads,
            active_energy_total: self.active_energy_total,
            active_entity_types: self.active_entity_types.clone(),
        }
    }

    /// Monta o runtime carregado: `activeRecipe` fica `None` como no Java.
    pub fn from_snapshot(snapshot: RecipeSnapshot) -> Self {
        Self {
            progress: snapshot.progress,
            max_progress: snapshot.max_progress,
            active_recipe_id: snapshot.active_recipe_id,
            active_recipe: None,
            active_threads: snapshot.active_threads,
            active_energy_total: snapshot.active_energy_total,
            active_entity_types: snapshot.active_entity_types,
            area_entity_counts: Vec::new(),
            last_area_entity_scan: INITIAL_AREA_ENTITY_SCAN,
            cached_info_status: [0, 0, 0],
            last_info_status_game_time: -1,
        }
    }

    /// `MultiblockRecipeController.isProcessing`: `owner.formed && activeRecipe != null`.
    pub fn is_processing(&self, formed: bool) -> bool {
        formed && self.active_recipe.is_some()
    }
}

// ---------------------------------------------------------------------------
// NBT (save/load)
// ---------------------------------------------------------------------------

fn tag_i32(tag: &Tag) -> Option<i32> {
    match tag {
        Tag::Int(value) => Some(*value),
        Tag::Short(value) => Some(i32::from(*value)),
        Tag::Byte(value) => Some(i32::from(*value)),
        Tag::Long(value) => i32::try_from(*value).ok(),
        _ => None,
    }
}

fn tag_i64(tag: &Tag) -> Option<i64> {
    match tag {
        Tag::Long(value) => Some(*value),
        Tag::Int(value) => Some(i64::from(*value)),
        Tag::Short(value) => Some(i64::from(*value)),
        Tag::Byte(value) => Some(i64::from(*value)),
        _ => None,
    }
}

fn get_int_or(nbt: &Compound, key: &str, default: i32) -> i32 {
    compound_get(nbt, key).and_then(tag_i32).unwrap_or(default)
}

fn get_long_or(nbt: &Compound, key: &str, default: i64) -> i64 {
    compound_get(nbt, key).and_then(tag_i64).unwrap_or(default)
}

fn set_int(nbt: &mut Compound, key: &str, value: i32) -> bool {
    if matches!(compound_get(nbt, key), Some(Tag::Int(current)) if *current == value) {
        return false;
    }
    nbt.insert(key.into(), Tag::Int(value));
    true
}

fn set_string(nbt: &mut Compound, key: &str, value: &str) -> bool {
    if matches!(
        compound_get(nbt, key),
        Some(Tag::String(current)) if current.to_string_lossy().as_str() == value
    ) {
        return false;
    }
    nbt.insert(key.into(), Tag::String(value.into()));
    true
}

fn set_string_list(nbt: &mut Compound, key: &str, values: &[String]) -> bool {
    let already = matches!(
        compound_get(nbt, key),
        Some(Tag::List(entries))
            if entries.len() == values.len()
                && entries.iter().zip(values).all(|(tag, value)| {
                    matches!(tag, Tag::String(text) if text.to_string_lossy().as_str() == value.as_str())
                })
    );
    if already {
        return false;
    }
    let entries = values
        .iter()
        .map(|value| Tag::String(value.as_str().into()))
        .collect();
    nbt.insert(key.into(), Tag::List(entries));
    true
}

fn read_identifier(nbt: &Compound, key: &str) -> Option<String> {
    let Tag::String(text) = compound_get(nbt, key)? else {
        return None;
    };
    let text = text.to_string_lossy();
    let identifier = Identifier::parse(&text).ok()?;
    Some(identifier.to_string())
}

/// `input.read("ActiveEntities", Identifier.CODEC.listOf())`: se a tag nao for
/// lista ou qualquer entrada nao for um Identifier valido, a leitura inteira
/// falha e devolve lista vazia (como o Codec do Java). Os ids sao normalizados
/// (`zombie` -> `minecraft:zombie`).
fn read_entity_types(nbt: &Compound) -> Vec<String> {
    let Some(Tag::List(entries)) = compound_get(nbt, KEY_ACTIVE_ENTITIES) else {
        return Vec::new();
    };
    let mut ids = Vec::with_capacity(entries.len());
    for entry in entries {
        let Tag::String(text) = entry else {
            return Vec::new();
        };
        let text = text.to_string_lossy();
        let Ok(identifier) = Identifier::parse(&text) else {
            return Vec::new();
        };
        ids.push(identifier.to_string());
    }
    ids
}

/// `ActiveEntities` filtrado pelo registro (`EntityType` existente), como
/// `load` faz no Java. Usado pelo `read_snapshot` e pela leitura do NBT no
/// cliente (`activeEntityTypes()` apos `load`).
pub fn read_active_entity_types(
    nbt: &Compound,
    entity_exists: impl Fn(&str) -> bool,
) -> Vec<String> {
    read_entity_types(nbt)
        .into_iter()
        .filter(|id| entity_exists(id))
        .collect()
}

/// `MultiblockRecipeController.save`: escreve os campos persistidos no
/// `Compound` do BE (as chaves do Java) e devolve `true` se o NBT mudou.
pub fn save_to_nbt(nbt: &mut Compound, runtime: &RecipeRuntime) -> bool {
    write_snapshot(nbt, &runtime.snapshot())
}

/// Igual a [`save_to_nbt`], a partir do snapshot persistido.
pub fn write_snapshot(nbt: &mut Compound, snapshot: &RecipeSnapshot) -> bool {
    let mut changed = false;
    changed |= set_int(nbt, KEY_PROGRESS, snapshot.progress);
    changed |= set_int(nbt, KEY_MAX_PROGRESS, snapshot.max_progress);
    changed |= match &snapshot.active_recipe_id {
        Some(id) => set_string(nbt, KEY_RECIPE, id),
        None => compound_remove(nbt, KEY_RECIPE).is_some(),
    };
    changed |= set_string_list(nbt, KEY_ACTIVE_ENTITIES, &snapshot.active_entity_types);
    let upgrades = Tag::compound([
        (KEY_THREADS, Tag::Int(snapshot.active_threads)),
        (KEY_ENERGY_TOTAL, Tag::Long(snapshot.active_energy_total)),
    ]);
    if compound_get(nbt, KEY_UPGRADES) != Some(&upgrades) {
        nbt.insert(KEY_UPGRADES.into(), upgrades);
        changed = true;
    }
    changed
}

/// `MultiblockRecipeController.load`: le os campos persistidos do NBT com os
/// defaults/clamps do Java. `entity_exists` faz o papel do registro
/// `ENTITY_TYPE` (`BuiltInRegistries.ENTITY_TYPE.getOptional`): ids
/// desconhecidos sao descartados. `activeRecipe` sempre volta `None`.
pub fn read_snapshot(nbt: &Compound, entity_exists: impl Fn(&str) -> bool) -> RecipeSnapshot {
    let progress = get_int_or(nbt, KEY_PROGRESS, 0);
    let max_progress = get_int_or(nbt, KEY_MAX_PROGRESS, 0);
    let active_recipe_id = read_identifier(nbt, KEY_RECIPE);
    let mut active_threads = 1;
    let mut active_energy_total = 0;
    if let Some(Tag::Compound(upgrades)) = compound_get(nbt, KEY_UPGRADES) {
        active_threads = get_int_or(upgrades, KEY_THREADS, 1).clamp(1, MAX_THREADS);
        active_energy_total = get_long_or(upgrades, KEY_ENERGY_TOTAL, 0).max(0);
    }
    let active_entity_types = read_active_entity_types(nbt, entity_exists);
    RecipeSnapshot {
        progress,
        max_progress,
        active_recipe_id,
        active_threads,
        active_energy_total,
        active_entity_types,
    }
}

/// `load` completo: le o NBT do BE e devolve o runtime (sem `activeRecipe`).
pub fn load_from_nbt(nbt: &Compound, entity_exists: impl Fn(&str) -> bool) -> RecipeRuntime {
    RecipeRuntime::from_snapshot(read_snapshot(nbt, entity_exists))
}

// ---------------------------------------------------------------------------
// Reset e tipos de entidade ativos
// ---------------------------------------------------------------------------

/// `MultiblockRecipeController.reset` (`owner.resetRecipe()`). So limpa se
/// algum dos campos observados pelo Java estiver preenchido (`progress`,
/// `maxProgress`, `activeRecipe`, `activeRecipeId` ou `activeEntityTypes`).
/// `activeThreads`/`activeEnergyTotal` sozinhos nao disparam o reset (quirk do
/// Java). Devolve `true` quando limpou (equivalente ao `owner.setChanged()`
/// dentro do `if`).
pub fn reset(runtime: &mut RecipeRuntime) -> bool {
    if runtime.progress != 0
        || runtime.max_progress != 0
        || runtime.active_recipe.is_some()
        || runtime.active_recipe_id.is_some()
        || !runtime.active_entity_types.is_empty()
    {
        runtime.progress = 0;
        runtime.max_progress = 0;
        runtime.active_recipe = None;
        runtime.active_recipe_id = None;
        runtime.active_threads = 1;
        runtime.active_energy_total = 0;
        // refreshActiveEntityTypes() com activeRecipe == null zera a lista
        // (e chamaria syncClientState se ela nao estivesse vazia).
        runtime.active_entity_types.clear();
        true
    } else {
        false
    }
}

/// `reset()` seguido de gravar os campos zerados no NBT do BE. Devolve
/// `(reset_ocorreu, nbt_mudou)`.
pub fn reset_in_nbt(nbt: &mut Compound, runtime: &mut RecipeRuntime) -> (bool, bool) {
    let reset_occurred = reset(runtime);
    let nbt_changed = save_to_nbt(nbt, runtime);
    (reset_occurred, nbt_changed)
}

fn append_selector_types(
    selector: &EntityTypeSelector,
    entity_exists: &impl Fn(&str) -> bool,
    tag_members: &impl Fn(&str) -> Vec<String>,
    resolved: &mut Vec<String>,
) {
    for id in selector.resolve_types(tag_members) {
        if entity_exists(&id) && !resolved.iter().any(|existing| existing == &id) {
            resolved.push(id);
        }
    }
}

/// `MultiblockRecipeController.refreshActiveEntityTypes`: junta os tipos das
/// entradas e saidas de entidade da receita ativa, na ordem de primeira
/// aparicao (LinkedHashSet do Java), descartando ids fora do registro.
/// Devolve `true` se a lista mudou (no Java isso dispara `syncClientState()`
/// / `sendBlockUpdated`). Sem receita ativa a lista resolvida e' vazia.
pub fn refresh_active_entity_types(
    runtime: &mut RecipeRuntime,
    entity_exists: impl Fn(&str) -> bool,
    tag_members: impl Fn(&str) -> Vec<String>,
) -> bool {
    let mut resolved: Vec<String> = Vec::new();
    if let Some(recipe) = runtime.active_recipe.as_deref() {
        for input in recipe.entity_inputs() {
            append_selector_types(
                &input.selector,
                &entity_exists,
                &tag_members,
                &mut resolved,
            );
        }
        for output in &recipe.outputs {
            if let RecipeOutput::Entity(entity) = output {
                append_selector_types(
                    &entity.selector,
                    &entity_exists,
                    &tag_members,
                    &mut resolved,
                );
            }
        }
    }
    if resolved == runtime.active_entity_types {
        return false;
    }
    runtime.active_entity_types = resolved;
    true
}

/// `refreshActiveEntityTypes` com `entity_type_exists` do `Host` real.
/// `tag_members` continua injetado (fallback documentado no modulo).
pub fn refresh_active_entity_types_from_host(
    runtime: &mut RecipeRuntime,
    host: &dyn Host,
    tag_members: impl Fn(&str) -> Vec<String>,
) -> bool {
    refresh_active_entity_types(runtime, |id| host.entity_type_exists(id), tag_members)
}

#[cfg(test)]
mod tests {
    use super::*;

    use mod_api::serde_json::json;

    use crate::recipes::parse_recipe;

    fn string_tag(nbt: &Compound, key: &str) -> Option<String> {
        match compound_get(nbt, key) {
            Some(Tag::String(value)) => Some(value.to_string_lossy()),
            _ => None,
        }
    }

    fn test_recipe(inputs: Vec<RecipeIngredientForTest>, outputs: Vec<RecipeOutput>) -> MultiblockRecipe {
        let inputs = inputs
            .into_iter()
            .map(|input| match input {
                RecipeIngredientForTest::Entity(selector) => {
                    crate::recipes::RecipeIngredient::Entity(
                        crate::recipes::EntityIngredient {
                            selector,
                            spawn: String::new(),
                            count: 1,
                        },
                    )
                }
            })
            .collect();
        MultiblockRecipe {
            id: "infinity_nexus_multiblock:test_recipe".to_string(),
            definition: "infinity_nexus_multiblock:test_definition".to_string(),
            time: 100,
            inputs,
            outputs,
            dimensions: Vec::new(),
        }
    }

    enum RecipeIngredientForTest {
        Entity(EntityTypeSelector),
    }

    fn entity_output(selector: EntityTypeSelector) -> RecipeOutput {
        RecipeOutput::Entity(crate::recipes::EntityOutput {
            selector,
            spawn: String::new(),
            count: 1,
            chance: 1.0,
        })
    }

    fn recipe_from_json() -> MultiblockRecipe {
        let value = json!({
            "type": "infinity_nexus_multiblock:multiblock",
            "definition": "infinity_nexus_multiblock:test_definition",
            "time": 40,
            "inputs": [
                { "type": "entity", "id": "minecraft:pig", "count": 1 },
                { "type": "entity", "tag": "#minecraft:skeletons", "count": 1 },
                { "type": "entity", "id": "minecraft:ghost", "count": 1 }
            ],
            "outputs": [
                { "type": "entity", "id": "minecraft:cow", "count": 1 },
                { "type": "entity", "id": "minecraft:pig", "count": 1 },
                { "type": "entity", "tag": "#minecraft:skeletons", "count": 1 }
            ]
        });
        parse_recipe("infinity_nexus_multiblock:test_recipe", &value).expect("valid recipe")
    }

    #[test]
    fn defaults_match_java() {
        let runtime = RecipeRuntime::default();
        assert_eq!(runtime.progress, 0);
        assert_eq!(runtime.max_progress, 0);
        assert_eq!(runtime.active_recipe_id, None);
        assert!(runtime.active_recipe.is_none());
        assert_eq!(runtime.active_threads, 1);
        assert_eq!(runtime.active_energy_total, 0);
        assert!(runtime.active_entity_types.is_empty());

        let snapshot = RecipeSnapshot::default();
        assert_eq!(snapshot.active_threads, 1);
        assert_eq!(
            read_snapshot(&Compound::new(), |_| true),
            snapshot
        );
        let loaded = load_from_nbt(&Compound::new(), |_| true);
        assert_eq!(loaded, recipe_runtime_without_recipe(runtime));
    }

    fn recipe_runtime_without_recipe(mut runtime: RecipeRuntime) -> RecipeRuntime {
        runtime.active_recipe = None;
        runtime
    }

    #[test]
    fn save_writes_java_keys_and_types() {
        let runtime = RecipeRuntime {
            progress: 42,
            max_progress: 200,
            active_recipe_id: Some("infinity_nexus_multiblock:test_recipe".to_string()),
            active_recipe: None,
            active_threads: 8,
            active_energy_total: 12_345,
            active_entity_types: vec![
                "minecraft:pig".to_string(),
                "minecraft:cow".to_string(),
            ],
            area_entity_counts: Vec::new(),
            last_area_entity_scan: INITIAL_AREA_ENTITY_SCAN,
            cached_info_status: [1, 1, 1],
            last_info_status_game_time: 42,
        };
        let mut nbt = Compound::new();
        assert!(save_to_nbt(&mut nbt, &runtime));
        assert!(!save_to_nbt(&mut nbt, &runtime));

        assert_eq!(compound_get(&nbt, KEY_PROGRESS), Some(&Tag::Int(42)));
        assert_eq!(compound_get(&nbt, KEY_MAX_PROGRESS), Some(&Tag::Int(200)));
        assert_eq!(
            string_tag(&nbt, KEY_RECIPE).as_deref(),
            Some("infinity_nexus_multiblock:test_recipe")
        );
        assert_eq!(
            compound_get(&nbt, KEY_ACTIVE_ENTITIES),
            Some(&Tag::List(vec![
                Tag::String("minecraft:pig".into()),
                Tag::String("minecraft:cow".into()),
            ]))
        );
        match compound_get(&nbt, KEY_UPGRADES) {
            Some(Tag::Compound(upgrades)) => {
                assert_eq!(compound_get(upgrades, KEY_THREADS), Some(&Tag::Int(8)));
                assert_eq!(upgrades.len(), 2);
                assert_eq!(
                    compound_get(upgrades, KEY_ENERGY_TOTAL),
                    Some(&Tag::Long(12_345))
                );
            }
            other => panic!("expected Upgrades compound, got {other:?}"),
        }
    }

    #[test]
    fn round_trip_preserves_fields_and_drops_runtime_recipe() {
        let recipe = recipe_from_json();
        let runtime = RecipeRuntime {
            progress: 17,
            max_progress: 90,
            active_recipe_id: Some("infinity_nexus_multiblock:test_recipe".to_string()),
            active_recipe: Some(std::sync::Arc::new(recipe.clone())),
            active_threads: 4,
            active_energy_total: 900,
            active_entity_types: vec![
                "minecraft:pig".to_string(),
                "minecraft:cow".to_string(),
            ],
            area_entity_counts: Vec::new(),
            last_area_entity_scan: INITIAL_AREA_ENTITY_SCAN,
            cached_info_status: [1, 1, 0],
            last_info_status_game_time: 77,
        };
        let mut nbt = Compound::new();
        assert!(save_to_nbt(&mut nbt, &runtime));
        let loaded = load_from_nbt(&nbt, |_| true);
        assert_eq!(loaded.progress, 17);
        assert_eq!(loaded.max_progress, 90);
        assert_eq!(
            loaded.active_recipe_id.as_deref(),
            Some("infinity_nexus_multiblock:test_recipe")
        );
        assert_eq!(loaded.active_threads, 4);
        assert_eq!(loaded.active_energy_total, 900);
        assert_eq!(loaded.active_entity_types, runtime.active_entity_types);
        assert!(
            loaded.active_recipe.is_none(),
            "activeRecipe is not persisted"
        );
    }

    #[test]
    fn save_removes_stale_recipe_and_always_writes_entity_list_and_upgrades() {
        let mut nbt = Compound::new();
        nbt.insert(KEY_RECIPE.into(), Tag::String("stale:recipe".into()));
        nbt.insert(
            KEY_UPGRADES.into(),
            Tag::compound([
                (KEY_THREADS, Tag::Int(12)),
                (KEY_ENERGY_TOTAL, Tag::Long(77)),
                ("extra", Tag::Int(1)),
            ]),
        );
        let runtime = RecipeRuntime::default();
        assert!(save_to_nbt(&mut nbt, &runtime));
        assert!(compound_get(&nbt, KEY_RECIPE).is_none());
        assert_eq!(compound_get(&nbt, KEY_PROGRESS), Some(&Tag::Int(0)));
        assert_eq!(compound_get(&nbt, KEY_MAX_PROGRESS), Some(&Tag::Int(0)));
        assert_eq!(
            compound_get(&nbt, KEY_ACTIVE_ENTITIES),
            Some(&Tag::List(Vec::new()))
        );
        match compound_get(&nbt, KEY_UPGRADES) {
            Some(Tag::Compound(upgrades)) => {
                assert_eq!(upgrades.len(), 2);
                assert_eq!(compound_get(upgrades, KEY_THREADS), Some(&Tag::Int(1)));
                assert_eq!(
                    compound_get(upgrades, KEY_ENERGY_TOTAL),
                    Some(&Tag::Long(0))
                );
            }
            other => panic!("expected Upgrades compound, got {other:?}"),
        }
        assert!(!save_to_nbt(&mut nbt, &runtime));
    }

    #[test]
    fn load_clamps_threads_and_energy_and_defaults_missing_fields() {
        let mut nbt = Compound::new();
        nbt.insert(
            KEY_UPGRADES.into(),
            Tag::compound([
                (KEY_THREADS, Tag::Int(999)),
                (KEY_ENERGY_TOTAL, Tag::Long(-5)),
            ]),
        );
        let snapshot = read_snapshot(&nbt, |_| true);
        assert_eq!(snapshot.active_threads, MAX_THREADS);
        assert_eq!(snapshot.active_energy_total, 0);
        assert_eq!(snapshot.progress, 0);
        assert_eq!(snapshot.max_progress, 0);
        assert_eq!(snapshot.active_recipe_id, None);

        nbt.insert(
            KEY_UPGRADES.into(),
            Tag::compound([(KEY_THREADS, Tag::Int(0))]),
        );
        let snapshot = read_snapshot(&nbt, |_| true);
        assert_eq!(snapshot.active_threads, 1);
        assert_eq!(snapshot.active_energy_total, 0);

        nbt.insert(KEY_UPGRADES.into(), Tag::String("not-a-compound".into()));
        let snapshot = read_snapshot(&nbt, |_| true);
        assert_eq!(snapshot.active_threads, 1);
        assert_eq!(snapshot.active_energy_total, 0);

        nbt.insert(KEY_UPGRADES.into(), Tag::Compound(Compound::new()));
        let snapshot = read_snapshot(&nbt, |_| true);
        assert_eq!(snapshot.active_threads, 1);
        assert_eq!(snapshot.active_energy_total, 0);

        nbt.insert(KEY_PROGRESS.into(), Tag::Short(7));
        nbt.insert(KEY_MAX_PROGRESS.into(), Tag::Long(120));
        nbt.insert(
            KEY_UPGRADES.into(),
            Tag::compound([
                (KEY_THREADS, Tag::Byte(3)),
                (KEY_ENERGY_TOTAL, Tag::Int(55)),
            ]),
        );
        let snapshot = read_snapshot(&nbt, |_| true);
        assert_eq!(snapshot.progress, 7);
        assert_eq!(snapshot.max_progress, 120);
        assert_eq!(snapshot.active_threads, 3);
        assert_eq!(snapshot.active_energy_total, 55);
    }

    #[test]
    fn load_parses_identifiers_and_filters_unknown_entities() {
        let mut nbt = Compound::new();
        nbt.insert(KEY_RECIPE.into(), Tag::String("zombie".into()));
        nbt.insert(
            KEY_ACTIVE_ENTITIES.into(),
            Tag::List(vec![
                Tag::String("minecraft:pig".into()),
                Tag::String("minecraft:missing".into()),
                Tag::String("zombie".into()),
                Tag::String("minecraft:pig".into()),
            ]),
        );
        let snapshot = read_snapshot(&nbt, |id| {
            matches!(id, "minecraft:pig" | "minecraft:zombie")
        });
        assert_eq!(snapshot.active_recipe_id.as_deref(), Some("minecraft:zombie"));
        assert_eq!(
            snapshot.active_entity_types,
            vec![
                "minecraft:pig".to_string(),
                "minecraft:zombie".to_string(),
                "minecraft:pig".to_string(),
            ]
        );

        nbt.insert(KEY_RECIPE.into(), Tag::String("Bad Id".into()));
        assert_eq!(read_snapshot(&nbt, |_| true).active_recipe_id, None);
        nbt.insert(KEY_RECIPE.into(), Tag::Int(3));
        assert_eq!(read_snapshot(&nbt, |_| true).active_recipe_id, None);

        // Qualquer entrada invalida invalida a leitura inteira da lista,
        // como no Codec do Java.
        nbt.insert(
            KEY_ACTIVE_ENTITIES.into(),
            Tag::List(vec![
                Tag::String("minecraft:pig".into()),
                Tag::String("Not Valid".into()),
            ]),
        );
        assert!(read_snapshot(&nbt, |_| true)
            .active_entity_types
            .is_empty());
        nbt.insert(
            KEY_ACTIVE_ENTITIES.into(),
            Tag::List(vec![
                Tag::String("minecraft:pig".into()),
                Tag::Int(2),
            ]),
        );
        assert!(read_snapshot(&nbt, |_| true)
            .active_entity_types
            .is_empty());
        nbt.insert(KEY_ACTIVE_ENTITIES.into(), Tag::String("minecraft:pig".into()));
        assert!(read_snapshot(&nbt, |_| true)
            .active_entity_types
            .is_empty());
    }

    #[test]
    fn reset_matches_java_conditional_and_clears_fields() {
        let mut clean = RecipeRuntime::default();
        assert!(!reset(&mut clean));

        // threads/energia sozinhos nao disparam o reset (quirk do Java).
        let mut quiet = RecipeRuntime {
            active_threads: 7,
            active_energy_total: 99,
            ..RecipeRuntime::default()
        };
        assert!(!reset(&mut quiet));
        assert_eq!(quiet.active_threads, 7);
        assert_eq!(quiet.active_energy_total, 99);

        let recipe = std::sync::Arc::new(recipe_from_json());
        let mut runtime = RecipeRuntime {
            progress: 5,
            max_progress: 100,
            active_recipe_id: Some("infinity_nexus_multiblock:test_recipe".to_string()),
            active_recipe: Some(recipe),
            active_threads: 6,
            active_energy_total: 500,
            active_entity_types: vec!["minecraft:pig".to_string()],
            area_entity_counts: Vec::new(),
            last_area_entity_scan: INITIAL_AREA_ENTITY_SCAN,
            cached_info_status: [1, 0, 1],
            last_info_status_game_time: 9,
        };
        assert!(reset(&mut runtime));
        // reset() do Java nao mexe no cache transitorio de infoStatus.
        assert_eq!(runtime.cached_info_status, [1, 0, 1]);
        assert_eq!(runtime.last_info_status_game_time, 9);
        runtime.cached_info_status = [0, 0, 0];
        runtime.last_info_status_game_time = -1;
        assert_eq!(runtime, RecipeRuntime::default());
        assert!(!reset(&mut runtime));

        for mut runtime in [
            RecipeRuntime {
                progress: 1,
                ..RecipeRuntime::default()
            },
            RecipeRuntime {
                max_progress: 1,
                ..RecipeRuntime::default()
            },
            RecipeRuntime {
                active_recipe_id: Some("minecraft:test".to_string()),
                ..RecipeRuntime::default()
            },
            RecipeRuntime {
                active_recipe: Some(std::sync::Arc::new(recipe_from_json())),
                ..RecipeRuntime::default()
            },
            RecipeRuntime {
                active_entity_types: vec!["minecraft:pig".to_string()],
                ..RecipeRuntime::default()
            },
        ] {
            assert!(reset(&mut runtime));
            assert_eq!(runtime, RecipeRuntime::default());
        }
    }

    #[test]
    fn reset_in_nbt_clears_persisted_fields() {
        let mut nbt = Compound::new();
        let mut runtime = RecipeRuntime {
            progress: 30,
            max_progress: 100,
            active_recipe_id: Some("infinity_nexus_multiblock:test_recipe".to_string()),
            active_threads: 4,
            active_energy_total: 321,
            active_entity_types: vec!["minecraft:pig".to_string()],
            active_recipe: None,
            area_entity_counts: Vec::new(),
            last_area_entity_scan: INITIAL_AREA_ENTITY_SCAN,
            cached_info_status: [0, 0, 0],
            last_info_status_game_time: -1,
        };
        save_to_nbt(&mut nbt, &runtime);
        let (reset_occurred, nbt_changed) = reset_in_nbt(&mut nbt, &mut runtime);
        assert!(reset_occurred);
        assert!(nbt_changed);
        assert_eq!(runtime, RecipeRuntime::default());
        let snapshot = read_snapshot(&nbt, |_| true);
        assert_eq!(snapshot, RecipeSnapshot::default());
        assert!(compound_get(&nbt, KEY_RECIPE).is_none());

        let (reset_occurred, nbt_changed) = reset_in_nbt(&mut nbt, &mut runtime);
        assert!(!reset_occurred);
        assert!(!nbt_changed);
    }

    #[test]
    fn refresh_active_entity_types_collects_inputs_and_outputs_in_order() {
        let recipe = recipe_from_json();
        let mut runtime = RecipeRuntime {
            active_recipe: Some(std::sync::Arc::new(recipe)),
            ..RecipeRuntime::default()
        };
        let mut runtime_clone = runtime.clone();
        let tag_members = |tag: &str| -> Vec<String> {
            match tag {
                "minecraft:skeletons" => vec![
                    "minecraft:skeleton".to_string(),
                    "minecraft:wither_skeleton".to_string(),
                ],
                _ => Vec::new(),
            }
        };
        let accepted = |id: &str| {
            matches!(
                id,
                "minecraft:pig"
                    | "minecraft:cow"
                    | "minecraft:skeleton"
                    | "minecraft:wither_skeleton"
            )
        };
        assert!(refresh_active_entity_types(
            &mut runtime,
            accepted,
            tag_members
        ));
        assert_eq!(
            runtime.active_entity_types,
            vec![
                "minecraft:pig".to_string(),
                "minecraft:skeleton".to_string(),
                "minecraft:wither_skeleton".to_string(),
                "minecraft:cow".to_string(),
            ],
            "ghost is dropped, duplicates collapse, first occurrence wins"
        );
        assert!(!refresh_active_entity_types(
            &mut runtime,
            accepted,
            tag_members
        ));

        // Sem receita ativa a resolucao e' vazia (reset).
        runtime_clone.active_recipe = None;
        runtime_clone.active_entity_types = vec!["minecraft:pig".to_string()];
        assert!(refresh_active_entity_types(
            &mut runtime_clone,
            accepted,
            tag_members
        ));
        assert!(runtime_clone.active_entity_types.is_empty());
        assert!(!refresh_active_entity_types(
            &mut runtime_clone,
            accepted,
            tag_members
        ));
    }

    #[test]
    fn direct_entity_output_resolves_without_tags() {
        let recipe = test_recipe(
            vec![RecipeIngredientForTest::Entity(EntityTypeSelector::Direct(
                "minecraft:pig".to_string(),
            ))],
            vec![entity_output(EntityTypeSelector::Direct(
                "minecraft:cow".to_string(),
            ))],
        );
        let mut runtime = RecipeRuntime {
            active_recipe: Some(std::sync::Arc::new(recipe)),
            ..RecipeRuntime::default()
        };
        let changed = refresh_active_entity_types(
            &mut runtime,
            |id| id == "minecraft:pig" || id == "minecraft:cow",
            |_| panic!("direct selector must not resolve tags"),
        );
        assert!(changed);
        assert_eq!(
            runtime.active_entity_types,
            vec!["minecraft:pig".to_string(), "minecraft:cow".to_string()]
        );
    }

    #[test]
    fn is_processing_requires_formed_and_active_recipe() {
        let mut runtime = RecipeRuntime::default();
        assert!(!runtime.is_processing(true));
        runtime.active_recipe = Some(std::sync::Arc::new(recipe_from_json()));
        assert!(!runtime.is_processing(false));
        assert!(runtime.is_processing(true));
    }
}
