//! Receitas de mineracao (NeoForge: `MinerRecipes`/`MinerRecipe`), lidas dos
//! arquivos `data/infinity_nexus_miner/recipe/miner/**.json`.

use std::cell::RefCell;

use mod_api::{BlockState, Host, Identifier, ItemStack, LegacyRandom, RandomSource, Recipe};

use infinity_nexus_core::utils;

pub const RECIPE_TYPE: &str = "infinity_nexus_miner:mining";
pub const MAX_FORTUNE_LEVEL: i32 = 9;

thread_local! {
    static RECIPES: RefCell<Option<Vec<MinerRecipe>>> = const { RefCell::new(None) };
}

#[derive(Clone, Debug)]
pub struct MinerRecipe {
    pub energy: i32,
    pub required_level: i32,
    pub fortune: bool,
    pub input: String,
    pub output_id: String,
}

/// Le uma receita do tipo `infinity_nexus_miner:mining` a partir do JSON do arquivo.
pub fn parse(recipe: &Recipe) -> Option<MinerRecipe> {
    let json = recipe.json.as_object()?;
    let energy = json
        .get("energy")
        .and_then(|value| value.as_i64())
        .unwrap_or(0) as i32;
    let level = json
        .get("level")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let required_level = level
        .rsplit('_')
        .next()
        .and_then(|value| value.parse::<i32>().ok())
        .unwrap_or(0);
    let fortune = json
        .get("fortune")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let input = json.get("ingredient")?.as_str()?.to_string();
    let output_id = json
        .get("output")?
        .get("id")?
        .as_str()?
        .to_string();
    Some(MinerRecipe {
        energy,
        required_level,
        fortune,
        input,
        output_id,
    })
}

fn load(host: &dyn Host) -> Vec<MinerRecipe> {
    host.recipes_of_type(RECIPE_TYPE)
        .iter()
        .filter_map(parse)
        .collect()
}

fn with_recipes<R>(host: &dyn Host, f: impl FnOnce(&[MinerRecipe]) -> R) -> R {
    RECIPES.with(|cache| {
        let mut cache = cache.borrow_mut();
        let recipes = cache.get_or_insert_with(|| load(host));
        f(recipes)
    })
}

/// Limpa o cache de receitas; chamado em `tags_updated` (load do mundo/`/reload`).
pub fn clear_cache() {
    RECIPES.with(|cache| *cache.borrow_mut() = None);
}

/// Carrega as receitas fora de um tick (ex.: `server_started`) para o primeiro
/// craft nao pagar a leitura do registro de receitas dentro do budget de hook.
pub fn preload(host: &dyn Host) {
    let loaded = load(host);
    if loaded.is_empty() {
        return;
    }
    RECIPES.with(|cache| *cache.borrow_mut() = Some(loaded));
}

/// Todas as receitas de mineracao do tipo, na ordem dos arquivos.
pub fn all(host: &dyn Host) -> Vec<MinerRecipe> {
    with_recipes(host, |recipes| recipes.to_vec())
}

/// Id do bloco sem as propriedades do estado (`minecraft:coal_ore[...]`).
pub fn block_id_of(state_string: &str) -> &str {
    state_string.split('[').next().unwrap_or(state_string)
}

/// Se o estado do bloco casa com o `ingredient` da receita: `#tag` consulta a
/// tag de bloco (sem o `#`) e um id direto compara com o bloco do estado.
pub fn matches_block(host: &dyn Host, state: BlockState, ingredient: &str) -> bool {
    if let Some(tag) = ingredient.strip_prefix('#') {
        return host.block_in_tag(state.block(), tag) == Some(true);
    }
    host.block_state_string(state)
        .is_some_and(|name| block_id_of(&name) == ingredient)
}

/// `MinerRecipes.findForBlock`: primeira receita cujo nivel exigido cabe no
/// nivel do componente e cujo ingrediente casa com o bloco.
pub fn find_for_block(
    host: &dyn Host,
    state: BlockState,
    component_level: i32,
) -> Option<MinerRecipe> {
    with_recipes(host, |recipes| {
        recipes
            .iter()
            .find(|recipe| {
                recipe.required_level <= component_level && matches_block(host, state, &recipe.input)
            })
            .cloned()
    })
}

/// Nome curto do minerio a partir do `ingredient` (`#c:ores/coal` -> `coal`).
pub fn ore_display_name(input: &str) -> String {
    let body = input.strip_prefix('#').unwrap_or(input);
    let path = body.rsplit(':').next().unwrap_or(body);
    let name = path.rsplit('/').next().unwrap_or(path);
    name.to_string()
}

/// `MinerRecipes.findByOreName`: receita que atende pelo nome do minerio (o
/// proprio `ingredient` ou o nome curto), dentro do nivel do componente.
pub fn find_by_ore_name(
    host: &dyn Host,
    name: &str,
    component_level: i32,
) -> Option<MinerRecipe> {
    with_recipes(host, |recipes| {
        recipes
            .iter()
            .find(|recipe| {
                recipe.required_level <= component_level
                    && (recipe.input.eq_ignore_ascii_case(name)
                        || ore_display_name(&recipe.input).eq_ignore_ascii_case(name))
            })
            .cloned()
    })
}

/// Fallback de nome do 1.7.10 (`unlocalized name` contem "ore"): alguma parte
/// do path separada por `_` e `ore` (`copper_ore`, `ore_copper`).
fn ore_in_name(id: &str) -> bool {
    let path = id.rsplit(':').next().unwrap_or(id);
    path.split('_').any(|part| part.eq_ignore_ascii_case("ore"))
}

/// `isOre` do modern (tag `c:ores` ou path `ores`, inclusive `ores/<tipo>`,
/// como `c:ores/copper`) e o fallback de nome do 1.7.10.
pub fn is_ore_block(host: &dyn Host, state: BlockState, id: &str) -> bool {
    if ore_in_name(id) {
        return true;
    }
    if host.block_in_tag(state.block(), "c:ores") == Some(true) {
        return true;
    }
    let tags = host.tags();
    let Some(keys) = tags.block_tags(state.block()) else {
        return false;
    };
    keys.into_iter().any(|key| {
        tags.name(key).is_some_and(|name| {
            let path = name.path();
            path == "ores" || path.starts_with("ores/")
        })
    })
}

/// Chave canonica do minerio para um bloco: o `ingredient` da primeira receita
/// que casa (usada como chave no Data Core); sem receita, cai no fallback por
/// tag/nome e usa o id do bloco (como o modern).
pub fn ore_key_for_block(host: &dyn Host, state: BlockState) -> Option<String> {
    if let Some(input) = with_recipes(host, |recipes| {
        recipes
            .iter()
            .find(|recipe| matches_block(host, state, &recipe.input))
            .map(|recipe| recipe.input.clone())
    }) {
        return Some(input);
    }
    let name = host.block_state_string(state)?;
    let id = block_id_of(&name);
    is_ore_block(host, state, id).then(|| id.to_string())
}

/// `MinerRecipes.resolveOutput`: resolve o item de saida da receita.
pub fn resolve_output(host: &dyn Host, recipe: &MinerRecipe) -> Option<ItemStack> {
    let key = utils::resolve_item_key(host, &recipe.output_id)?;
    Some(ItemStack::of(key))
}

/// `MinerRecipes.applyFortune`: soma `nextInt(fortune + 1)` ao monte quando a
/// receita aceita fortuna e o nivel e maior que zero.
pub fn apply_fortune(recipe: &MinerRecipe, output: &mut ItemStack, fortune: i32, rng: &mut LegacyRandom) {
    if !recipe.fortune || fortune <= 0 {
        return;
    }
    let fortune = fortune.min(MAX_FORTUNE_LEVEL);
    let bonus = rng.next_int_bound(fortune + 1).unwrap_or(0);
    if bonus > 0 {
        let _ = output.grow(bonus as u32);
    }
}

/// Nivel de fortuna do item na mao (picareta ou livro), limitado a 9.
pub fn pickaxe_fortune(stack: &ItemStack) -> i32 {
    let mut enchantments = stack.enchantments();
    if enchantments.is_empty() {
        enchantments = stack.stored_enchantments();
    }
    let mut fortune = 0;
    for (id, level) in enchantments {
        if id == "minecraft:fortune" || id.ends_with(":fortune") {
            fortune = fortune.max(level as i32);
        }
    }
    fortune.clamp(0, MAX_FORTUNE_LEVEL)
}

/// `hasSilkTouch`: o item na mao tem `minecraft:silk_touch` (picareta ou livro).
pub fn pickaxe_silk_touch(stack: &ItemStack) -> bool {
    let mut enchantments = stack.enchantments();
    if enchantments.is_empty() {
        enchantments = stack.stored_enchantments();
    }
    enchantments
        .iter()
        .any(|(id, level)| (id == "minecraft:silk_touch" || id.ends_with(":silk_touch")) && *level > 0)
}

/// Bloco do minerio como item (1.7.10: `new ItemStack(block, 1, metadata)`).
pub fn block_item_stack(host: &dyn Host, state: BlockState) -> Option<ItemStack> {
    let key = host.block_item(state.block())?;
    Some(ItemStack::of(key))
}

/// Id do bloco exibido para uma chave do Data Core (`#tag` pega o primeiro bloco
/// da tag; um id direto e o proprio bloco/item).
pub fn ore_display_id(host: &dyn Host, key: &str) -> Option<String> {
    if let Some(tag) = key.strip_prefix('#') {
        let id = Identifier::parse(tag).ok()?;
        let tags = host.tags();
        let tag_key = tags.key(&id)?;
        if let Some(block) = tags.blocks(tag_key).and_then(|blocks| blocks.first().copied()) {
            if let Some(state) = host.block_state_default(block) {
                if let Some(name) = host.block_state_string(state) {
                    return Some(block_id_of(&name).to_string());
                }
            }
        }
        let item = tags.items(tag_key).and_then(|items| items.first().copied())?;
        let keys = host.item_keys();
        let ids = host.item_ids();
        return keys
            .into_iter()
            .zip(ids)
            .find(|(key, _)| *key == item)
            .map(|(_, id)| id.to_string());
    }
    Some(key.to_string())
}

/// Bloco do `ingredient` da receita para o Toque Suave no compact: `#tag` pega o
/// primeiro bloco da tag (equivalente ao `OreDictionary.getOres(name).get(0)`),
/// id direto resolve o item do bloco.
pub fn silk_touch_output(host: &dyn Host, recipe: &MinerRecipe) -> Option<ItemStack> {
    let key = if let Some(tag) = recipe.input.strip_prefix('#') {
        let id = Identifier::parse(tag).ok()?;
        let tags = host.tags();
        let tag_key = tags.key(&id)?;
        if let Some(block) = tags.blocks(tag_key).and_then(|blocks| blocks.first().copied()) {
            if let Some(item) = host.block_item(block) {
                return Some(ItemStack::of(item));
            }
        }
        tags.items(tag_key).and_then(|items| items.first().copied())?
    } else {
        utils::resolve_item_key(host, &recipe.input)?
    };
    Some(ItemStack::of(key))
}
