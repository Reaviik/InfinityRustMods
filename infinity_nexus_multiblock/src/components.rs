//! Componentes de dados do controlador (NeoForge: `ModDataComponents` e
//! `StoredResource`): `multiblock_definition` e `multiblock_resources`.

use mod_api::{Compound, Component, ItemStack, Tag};

use infinity_nexus_core::utils::compound_get;

pub const DEFINITION_COMPONENT_ID: &str = "infinity_nexus_multiblock:multiblock_definition";
pub const RESOURCES_COMPONENT_ID: &str = "infinity_nexus_multiblock:multiblock_resources";

/// `Identifier` da definicao de multiblock, persistido como string
/// (`namespace:path`).
pub struct DefinitionComponent;

impl Component for DefinitionComponent {
    type Value = String;

    fn id(&self) -> &str {
        DEFINITION_COMPONENT_ID
    }

    fn decode(&self, value: &Tag) -> Option<String> {
        match value {
            Tag::String(text) => text.to_string().ok(),
            _ => None,
        }
    }

    fn encode(&self, value: String) -> Tag {
        Tag::String(value.as_str().into())
    }
}

pub const DEFINITION: DefinitionComponent = DefinitionComponent;

/// Recursos guardados no item controlador (NeoForge: `StoredResource`):
/// tanques de fluido, energia e buffers de item da definicao montada.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredResource {
    pub kind: String,
    pub tank: String,
    pub id: String,
    pub amount: i64,
}

impl StoredResource {
    /// Regras do construtor do record Java: `kind`/`tank` nao vazios,
    /// `amount >= 0` e `amount == 0` zera o `id`.
    pub fn new(kind: impl Into<String>, tank: impl Into<String>, id: impl Into<String>, amount: i64) -> Option<Self> {
        let kind = kind.into();
        let tank = tank.into();
        if kind.trim().is_empty() || tank.trim().is_empty() || amount < 0 {
            return None;
        }
        let id = if amount == 0 { String::new() } else { id.into() };
        Some(Self { kind, tank, id, amount })
    }
}

pub struct ResourcesComponent;

impl Component for ResourcesComponent {
    type Value = Vec<StoredResource>;

    fn id(&self) -> &str {
        RESOURCES_COMPONENT_ID
    }

    fn decode(&self, value: &Tag) -> Option<Vec<StoredResource>> {
        let Tag::List(entries) = value else {
            return None;
        };
        entries.iter().map(decode_resource).collect()
    }

    fn encode(&self, value: Vec<StoredResource>) -> Tag {
        Tag::List(value.into_iter().map(encode_resource).collect())
    }
}

pub const RESOURCES: ResourcesComponent = ResourcesComponent;

fn decode_resource(tag: &Tag) -> Option<StoredResource> {
    let Tag::Compound(compound) = tag else {
        return None;
    };
    let kind = string_field(compound, "kind")?;
    let tank = string_field(compound, "tank")?;
    let id = match compound_get(compound, "id") {
        Some(Tag::String(text)) => text.to_string().ok()?,
        None => String::new(),
        _ => return None,
    };
    let amount = match compound_get(compound, "amount") {
        Some(Tag::Long(amount)) => *amount,
        Some(Tag::Int(amount)) => i64::from(*amount),
        None => 0,
        _ => return None,
    };
    StoredResource::new(kind, tank, id, amount)
}

fn string_field(compound: &Compound, key: &str) -> Option<String> {
    match compound_get(compound, key) {
        Some(Tag::String(text)) => text.to_string().ok(),
        _ => None,
    }
}

fn encode_resource(resource: StoredResource) -> Tag {
    let amount = resource.amount.max(0);
    let id = if amount == 0 { String::new() } else { resource.id };
    Tag::compound([
        ("kind", Tag::String(resource.kind.as_str().into())),
        ("tank", Tag::String(resource.tank.as_str().into())),
        ("id", Tag::String(id.as_str().into())),
        ("amount", Tag::Long(amount)),
    ])
}

/// `MultiblockControllerItem.getName` le o componente `multiblock_definition`.
pub fn definition_of(stack: &ItemStack) -> Option<String> {
    stack.get(&DEFINITION)
}

pub fn with_definition(mut stack: ItemStack, definition: impl Into<String>) -> ItemStack {
    let _ = stack.set(&DEFINITION, definition.into());
    stack
}

pub fn resources_of(stack: &ItemStack) -> Vec<StoredResource> {
    stack.get(&RESOURCES).unwrap_or_default()
}

pub fn set_resources(stack: &mut ItemStack, resources: Vec<StoredResource>) {
    let _ = stack.set(&RESOURCES, resources);
}
