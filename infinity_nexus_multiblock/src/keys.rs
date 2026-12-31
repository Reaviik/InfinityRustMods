//! Cache de chaves e filtros de item para os hooks sem `Host`
//! (`can_place_item`). As definicoes recarregam no `/reload` e podem trazer
//! filtros/tags novos, entao os filtros resolvidos sao recriados quando
//! `registry::generation()` muda. Tamanhos maximos de pilha dependem so do
//! registro de itens e ficam num cache separado alimentado pelos stacks vistos
//! em hooks com host.

use std::collections::{HashMap, HashSet};
#[cfg(not(test))]
use std::sync::{LazyLock, Mutex};

use mod_api::{BlockEntityTypeKey, Host, Identifier, ItemKey, ItemStack};

use crate::content;
use crate::definitions::registry;
use crate::definitions::types::ItemFilter;

/// Tamanho padrao de pilha (`ItemStack.EMPTY`/item comum no Minecraft).
pub const DEFAULT_MAX_STACK: u32 = 64;

#[derive(Clone, Default)]
struct FilterCache {
    generation: u64,
    /// `ItemFilter::Item.id` -> `ItemKey` resolvido (ou `None` se inexistente).
    items: HashMap<String, Option<ItemKey>>,
    /// `ItemFilter::Tag.id` -> itens que pertencem a tag.
    tag_members: HashMap<String, HashSet<ItemKey>>,
}

#[cfg(not(test))]
static CACHE: LazyLock<Mutex<Option<FilterCache>>> = LazyLock::new(|| Mutex::new(None));
#[cfg(not(test))]
static CONTROLLER: LazyLock<Mutex<Option<ItemKey>>> = LazyLock::new(|| Mutex::new(None));
#[cfg(not(test))]
static CONTROLLER_ENTITY: LazyLock<Mutex<Option<BlockEntityTypeKey>>> =
    LazyLock::new(|| Mutex::new(None));
#[cfg(not(test))]
static MAX_STACK: LazyLock<Mutex<HashMap<ItemKey, u32>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Nos testes cada thread tem seu proprio estado: o `register` real de um
/// teste nao pode vazar chaves/cache para testes de `FakeHost` em paralelo.
#[cfg(test)]
#[derive(Default)]
struct TestKeys {
    cache: Option<FilterCache>,
    controller: Option<ItemKey>,
    controller_entity: Option<BlockEntityTypeKey>,
    max_stack: HashMap<ItemKey, u32>,
}

#[cfg(test)]
thread_local! {
    static TEST_KEYS: std::cell::RefCell<TestKeys> =
        std::cell::RefCell::new(TestKeys::default());
}

fn cache_generation_matches(generation: u64) -> bool {
    #[cfg(not(test))]
    {
        let guard = CACHE.lock().unwrap_or_else(|error| error.into_inner());
        guard
            .as_ref()
            .is_some_and(|cache| cache.generation == generation)
    }
    #[cfg(test)]
    {
        TEST_KEYS.with(|state| {
            state
                .borrow()
                .cache
                .as_ref()
                .is_some_and(|cache| cache.generation == generation)
        })
    }
}

fn store_cache(cache: FilterCache) {
    #[cfg(not(test))]
    {
        *CACHE.lock().unwrap_or_else(|error| error.into_inner()) = Some(cache);
    }
    #[cfg(test)]
    {
        TEST_KEYS.with(|state| state.borrow_mut().cache = Some(cache));
    }
}

fn set_controller_value(key: ItemKey) {
    #[cfg(not(test))]
    {
        let mut guard = CONTROLLER.lock().unwrap_or_else(|error| error.into_inner());
        *guard = Some(key);
    }
    #[cfg(test)]
    {
        TEST_KEYS.with(|state| state.borrow_mut().controller = Some(key));
    }
}

fn controller_value() -> Option<ItemKey> {
    #[cfg(not(test))]
    {
        *CONTROLLER.lock().unwrap_or_else(|error| error.into_inner())
    }
    #[cfg(test)]
    {
        TEST_KEYS.with(|state| state.borrow().controller)
    }
}

fn set_controller_entity_value(key: BlockEntityTypeKey) {
    #[cfg(not(test))]
    {
        let mut guard = CONTROLLER_ENTITY
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *guard = Some(key);
    }
    #[cfg(test)]
    {
        TEST_KEYS.with(|state| state.borrow_mut().controller_entity = Some(key));
    }
}

fn controller_entity_value() -> Option<BlockEntityTypeKey> {
    #[cfg(not(test))]
    {
        *CONTROLLER_ENTITY
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
    #[cfg(test)]
    {
        TEST_KEYS.with(|state| state.borrow().controller_entity)
    }
}

fn store_max_stack(item: ItemKey, max: u32) {
    #[cfg(not(test))]
    {
        let mut guard = MAX_STACK.lock().unwrap_or_else(|error| error.into_inner());
        guard.insert(item, max);
    }
    #[cfg(test)]
    {
        TEST_KEYS.with(|state| {
            state.borrow_mut().max_stack.insert(item, max);
        });
    }
}

fn known_max_stack(item: ItemKey) -> Option<u32> {
    #[cfg(not(test))]
    {
        let guard = MAX_STACK.lock().unwrap_or_else(|error| error.into_inner());
        guard.get(&item).copied()
    }
    #[cfg(test)]
    {
        TEST_KEYS.with(|state| state.borrow().max_stack.get(&item).copied())
    }
}

/// Garante que o cache de filtros corresponde a geracao atual de definicoes.
pub fn ensure(host: &dyn Host) {
    let generation = registry::generation();
    if cache_generation_matches(generation) {
        return;
    }

    if let Some(controller) = content::controller_item_key(host) {
        set_controller_key(controller);
        remember_item(host, controller);
    }

    let mut items: HashMap<String, Option<ItemKey>> = HashMap::new();
    let mut tag_members: HashMap<String, HashSet<ItemKey>> = HashMap::new();
    for definition in registry::all() {
        for slot in &definition.item_slots {
            let Some(filter) = slot.filter.as_ref() else {
                continue;
            };
            match filter {
                ItemFilter::Item { id, key } => {
                    items.entry(id.clone()).or_insert_with(|| {
                        key.or_else(|| {
                            Identifier::parse(id)
                                .ok()
                                .and_then(|identifier| host.item_key(&identifier))
                        })
                    });
                }
                ItemFilter::Tag { id, key } => {
                    tag_members.entry(id.clone()).or_insert_with(|| {
                        let tag_key = match key {
                            Some(key) => Some(*key),
                            None => Identifier::parse(id)
                                .ok()
                                .and_then(|identifier| host.tags().key(&identifier)),
                        };
                        match tag_key {
                            Some(tag) => host
                                .tags()
                                .items(tag)
                                .map(|keys| keys.into_iter().collect())
                                .unwrap_or_default(),
                            None => HashSet::new(),
                        }
                    });
                }
            }
        }
    }

    store_cache(FilterCache {
        generation,
        items,
        tag_members,
    });
}

/// Guarda a chave do item controlador (obtida no `register` ou em `ensure`).
pub fn set_controller_key(key: ItemKey) {
    set_controller_value(key);
}

/// Chave do item controlador, se ja registrada/resolvida.
pub fn controller_key() -> Option<ItemKey> {
    controller_value()
}

/// Guarda a chave do tipo de block entity do controlador (vinda do `register`).
pub fn set_controller_entity_key(key: BlockEntityTypeKey) {
    set_controller_entity_value(key);
}

/// Chave do tipo de block entity do controlador, se registrada.
pub fn controller_entity_key() -> Option<BlockEntityTypeKey> {
    controller_entity_value()
}

/// Executa `f` com o cache de filtros atual (vazio ate o primeiro `ensure`).
fn with_cache<R>(f: impl FnOnce(Option<&FilterCache>) -> R) -> R {
    #[cfg(not(test))]
    {
        let guard = CACHE.lock().unwrap_or_else(|error| error.into_inner());
        f(guard.as_ref())
    }
    #[cfg(test)]
    {
        TEST_KEYS.with(|state| f(state.borrow().cache.as_ref()))
    }
}

/// Avalia `filter.matches(host, stack)` usando apenas o cache (sem host).
/// Filtros ainda nao resolvidos sao negados (comportamento seguro).
pub fn filter_matches(filter: &ItemFilter, item: ItemKey) -> bool {
    match filter {
        ItemFilter::Item { id, key } => match key {
            Some(wanted) => item == *wanted,
            None => with_cache(|cache| {
                cache
                    .and_then(|cache| cache.items.get(id))
                    .copied()
                    .flatten()
                    == Some(item)
            }),
        },
        ItemFilter::Tag { id, .. } => with_cache(|cache| {
            cache
                .and_then(|cache| cache.tag_members.get(id))
                .is_some_and(|members| members.contains(&item))
        }),
    }
}

/// Registra o tamanho maximo de pilha de um item visto em hook com host.
pub fn remember_item(host: &dyn Host, item: ItemKey) {
    let max = host
        .max_stack_size(item)
        .unwrap_or(DEFAULT_MAX_STACK)
        .max(1);
    store_max_stack(item, max);
}

/// Registra o tamanho maximo de pilha do item de `stack`.
pub fn remember_stack(host: &dyn Host, stack: &ItemStack) {
    remember_item(host, stack.item());
}

/// Registra o tamanho maximo de todos os stacks de uma lista de slots.
pub fn remember_items(host: &dyn Host, items: &[Option<ItemStack>]) {
    for stack in items.iter().flatten() {
        remember_stack(host, stack);
    }
}

/// Tamanho maximo de pilha conhecido para `item` (64 se ainda desconhecido).
pub fn max_stack(item: ItemKey) -> u32 {
    known_max_stack(item).unwrap_or(DEFAULT_MAX_STACK)
}

/// Snapshot do estado global deste modulo para testes que registram o mod real
/// (o `register` grava chaves de controlador e `ensure` o cache de filtros).
#[cfg(test)]
pub(crate) mod test_state {
    use super::*;

    pub(crate) struct Snapshot {
        cache: Option<FilterCache>,
        controller: Option<ItemKey>,
        controller_entity: Option<BlockEntityTypeKey>,
        max_stack: HashMap<ItemKey, u32>,
    }

    pub(crate) fn capture() -> Snapshot {
        TEST_KEYS.with(|state| {
            let keys = state.borrow();
            Snapshot {
                cache: keys.cache.clone(),
                controller: keys.controller,
                controller_entity: keys.controller_entity,
                max_stack: keys.max_stack.clone(),
            }
        })
    }

    pub(crate) fn restore(snapshot: Snapshot) {
        TEST_KEYS.with(|state| {
            let mut keys = state.borrow_mut();
            keys.cache = snapshot.cache;
            keys.controller = snapshot.controller;
            keys.controller_entity = snapshot.controller_entity;
            keys.max_stack = snapshot.max_stack;
        });
    }
}
