//! Capability de itens para colmeias: extrai honeycomb conforme o `honey_level`.

use std::sync::Arc;

use mod_api::{
    BlockCapabilityProvider, BlockProviderOf, BlockSide, Host, Identifier, ItemResource, ItemStack,
    LevelRef, Registrar, ResourceHandler, ServerHost, Transaction,
};

use crate::cable::{state_block_id, state_property};

const HONEY_LEVEL_PROPERTY: &str = "honey_level";
const MAX_HONEY_LEVELS: u32 = 5;
const HONEYCOMB_ID: &str = "minecraft:honeycomb";
const BEEHIVE_ID: &str = "minecraft:beehive";
const BEE_NEST_ID: &str = "minecraft:bee_nest";

pub(crate) fn is_beehive(block_id: &str) -> bool {
    matches!(block_id, BEEHIVE_ID | BEE_NEST_ID)
}

struct BeehiveProvider;

impl BlockCapabilityProvider<dyn ResourceHandler<ItemResource>> for BeehiveProvider {
    fn provide(
        &self,
        host: &mut dyn ServerHost,
        at: BlockSide,
    ) -> Option<Box<dyn ResourceHandler<ItemResource>>> {
        let state = at.level.block_state(&*host, at.pos)?;
        let block_id = state_block_id(&*host, state)?;
        if !matches!(block_id.as_str(), BEEHIVE_ID | BEE_NEST_ID) {
            return None;
        }
        Some(Box::new(BeehiveHoneyHandler {
            level: at.level,
            pos: at.pos,
        }))
    }
}

pub fn register(r: &mut dyn Registrar) {
    for block_id in [BEEHIVE_ID, BEE_NEST_ID] {
        let block = r.block_key(block_id);
        r.provide_block_capability(
            "horizon:items",
            &block,
            false,
            BlockProviderOf::ResourceHandlerItemResource(Arc::new(BeehiveProvider)),
        );
    }
}

struct BeehiveHoneyHandler {
    level: LevelRef,
    pos: [i32; 3],
}

impl BeehiveHoneyHandler {
    fn honey_level(&self, host: &dyn Host) -> Option<u32> {
        let state = self.level.block_state(host, self.pos)?;
        let block_id = state_block_id(host, state)?;
        if !matches!(block_id.as_str(), BEEHIVE_ID | BEE_NEST_ID) {
            return None;
        }
        state_property(host, state, HONEY_LEVEL_PROPERTY)?.parse().ok()
    }
}

impl ResourceHandler<ItemResource> for BeehiveHoneyHandler {
    fn size(&self, _host: &mut dyn ServerHost) -> usize {
        1
    }

    fn resource(&self, host: &mut dyn ServerHost, index: usize) -> Option<ItemResource> {
        if index != 0 || self.honey_level(&*host)? == 0 {
            return None;
        }
        let honeycomb = Identifier::parse(HONEYCOMB_ID).ok()?;
        let item = host.item_key(&honeycomb)?;
        let stack = ItemStack::new(item, 1)?;
        Some(ItemResource::of(&stack))
    }

    fn amount(&self, host: &mut dyn ServerHost, index: usize) -> u32 {
        if index == 0 {
            self.honey_level(&*host).unwrap_or(0)
        } else {
            0
        }
    }

    fn capacity(
        &self,
        host: &mut dyn ServerHost,
        index: usize,
        resource: &ItemResource,
    ) -> u32 {
        if index == 0 && resource.item().id(&*host) == HONEYCOMB_ID {
            MAX_HONEY_LEVELS
        } else {
            0
        }
    }

    fn is_valid(
        &self,
        host: &mut dyn ServerHost,
        index: usize,
        resource: &ItemResource,
    ) -> bool {
        index == 0 && resource.item().id(&*host) == HONEYCOMB_ID
    }

    fn insert(
        &self,
        _host: &mut dyn ServerHost,
        _tx: &Transaction,
        _index: usize,
        _resource: &ItemResource,
        _amount: u32,
    ) -> u32 {
        0
    }

    fn extract(
        &self,
        host: &mut dyn ServerHost,
        _tx: &Transaction,
        index: usize,
        resource: &ItemResource,
        amount: u32,
    ) -> u32 {
        if index != 0 || resource.item().id(&*host) != HONEYCOMB_ID {
            return 0;
        }
        let Some(honey_level) = self.honey_level(&*host) else {
            return 0;
        };
        let extracted = honey_level.min(amount);
        if extracted == 0 {
            return 0;
        }
        let new_level = (honey_level - extracted).to_string();
        if host.set_block_property(self.pos, HONEY_LEVEL_PROPERTY, &new_level) {
            extracted
        } else {
            0
        }
    }
}
