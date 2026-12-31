//! Fase 9A, 9.17: porte de `MultiblockPersistenceController.java` e dos
//! `save`/`load` de `MultiblockSlotController`/`MultiblockRecipeController`
//! para o NBT do block entity.
//!
//! Chaves e ordem do `save` do Java:
//! - `Definition` (somente se houver; gerenciado por `state::set_definition_id`)
//! - `Formed`, `Rotation`, `Origin`, `Members` (sempre escritos)
//! - receita: `Progress`, `MaxProgress`, `Recipe` (opcional), `ActiveEntities`,
//!   `Upgrades{Threads,EnergyTotal}` (`recipe_state::save_to_nbt`)
//! - motions: `MotionsActive` (sempre escrito) e `MotionEntities` (`id -> UUID`,
//!   omitido/removido com mapa vazio) via `MotionController::save_to_nbt` (9.44)
//! - slots: `MenuLayout`, `SlotLocks`, `FluidSlotTanks`, `DrainedFluidSlots`
//!   (`Items` fica a cargo do Horizon: `entity.items` e' salvo/carregado
//!   automaticamente como `Items`, equivalente ao `ContainerHelper`; o
//!   backing do BE tem 54 slots fixos - `[API]` P3-5 - e o excedente ao
//!   tamanho logico e' limpo por `state::clear_excess_item_slots` com aviso)
//! - storage: `energy` (`{energy:int}`), `fluid` (`{stacks:[...]}`),
//!   `resources` (`{<kind>:{Tank<i>:{id,amount}}}`), `PendingResources`
//!   (`{<kind>:{...}}`); chaves omitidas quando nao ha storage/pendente, como
//!   no `ValueOutput` do Java (aqui removemos chaves antigas para manter o
//!   NBT canonico no save in-place do Horizon).
//!
//! Ordem do `load` do Java:
//! 1. `Definition`, `Formed` (default false), `Rotation` (default `NONE`),
//!    `Origin` (default `[0,0,0]`), `Members` (default vazio) ja vivem no NBT;
//!    `structureValidated` volta a false pelo runtime zerado.
//! 2. receita (`recipe_state::load_from_nbt`, filtrando entidades existentes).
//! 3. motions (`MotionController::load_from_nbt`, com a definicao do NBT).
//! 4. slots (`MenuLayout` com fallback para o layout atual/default; listas e
//!    mapas invalidos viram vazios, como o Codec do Java).
//! 5. `PendingResources` (mapa) e depois `resources` (`putIfAbsent`, ou seja,
//!    so completa kinds ausentes no mapa pendente).
//! 6. se ha definicao, `menuLayout = MultiblockMenuLayout.create(definition)`
//!    (o layout salvo so prevalece sem definicao).
//! 7. `ensureConfigured` (configura storages e aplica os recursos pendentes).
//! 8. `slots().sanitize()`: `sanitizeSlotLocks`/`sanitizeFluidSlots` ficam
//!    para 9.22/9.23 (dependem das regras de slots ainda nao portadas).
//! 9. energia/fluidos: com storage configurado desserializa `energy`/`fluid`;
//!    sem storage guarda o compound em `pendingEnergy`/`pendingFluid`.
//! 10. `afterLoad` (no Java so age no cliente; os hooks do cliente do Horizon
//!     ja fazem `update_client_cache`/refresh em `structure::on_client_data`).
//!
//! Adaptacoes/fallbacks documentados:
//! - O Horizon nao expoe um hook `save` do BE: o NBT e' persistido como esta
//!   em `entity.nbt`. Por isso `save_into_nbt` e' chamado a cada tick do
//!   servidor (e no `initial_nbt` para os defaults), mantendo o NBT canonico
//!   e marcando `Changed` quando algo mudou.
//! - `update_tag` nao recebe `Host` nem runtime; ele clona o NBT ja
//!   sincronizado no tick (que contem storage/slots) e canonicaliza os campos
//!   de estrutura/receita, como `saveCustomOnly`.
//! - `SlotLock.item` usa `ItemStack::to_nbt/from_nbt` (`ItemStack.CODEC`,
//!   sem proveniencia), equivalente ao codec do Java.
//! - `MenuLayout`/`SlotLocks`/`FluidSlotTanks`/`DrainedFluidSlots` seguem os
//!   codecs do Java 26.4.1 (nomes de campos/strings serializadas iguais).

use mod_api::{Compound, Host, ItemStack, Tag};

use infinity_nexus_core::utils::{compound_get, compound_remove};

use crate::definitions::layout::{MultiblockMenuLayout, SlotPlacement};
use crate::definitions::types::{
    GuiDirection, GuiElement, GuiElementType, ItemFilter, ItemSlotRole, SlotLock,
};
use crate::recipe_state;
use crate::state::{self, Runtime};

pub const KEY_MENU_LAYOUT: &str = "MenuLayout";
pub const KEY_SLOT_LOCKS: &str = "SlotLocks";
pub const KEY_FLUID_SLOT_TANKS: &str = "FluidSlotTanks";
pub const KEY_DRAINED_FLUID_SLOTS: &str = "DrainedFluidSlots";
pub const KEY_ENERGY: &str = "energy";
pub const KEY_FLUID: &str = "fluid";
pub const KEY_RESOURCES: &str = "resources";
pub const KEY_PENDING_RESOURCES: &str = "PendingResources";

// ---------------------------------------------------------------------------
// Helpers NBT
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

fn tag_bool(tag: &Tag) -> Option<bool> {
    match tag {
        Tag::Byte(value) => Some(*value != 0),
        _ => None,
    }
}

fn get_i32(input: &Compound, key: &str, default: i32) -> Result<i32, String> {
    match compound_get(input, key) {
        None => Ok(default),
        Some(tag) => tag_i32(tag).ok_or_else(|| format!("'{key}' must be an int")),
    }
}

fn get_range(input: &Compound, key: &str, default: i32, min: i32, max: i32) -> Result<i32, String> {
    let value = get_i32(input, key, default)?;
    if value < min || value > max {
        return Err(format!("'{key}' out of range {min}..={max}: {value}"));
    }
    Ok(value)
}

fn get_string_default(input: &Compound, key: &str, default: &str) -> Result<String, String> {
    match compound_get(input, key) {
        None => Ok(default.to_string()),
        Some(Tag::String(text)) => Ok(text.to_string_lossy()),
        Some(_) => Err(format!("'{key}' must be a string")),
    }
}

fn parse_identifier(text: &str) -> Result<String, String> {
    mod_api::Identifier::parse(text)
        .map(|identifier| identifier.to_string())
        .map_err(|_| format!("invalid identifier: {text}"))
}

fn replace_tag(nbt: &mut Compound, key: &str, value: Option<Tag>) -> bool {
    match value {
        Some(tag) => {
            if compound_get(nbt, key) == Some(&tag) {
                false
            } else {
                nbt.insert(key.into(), tag);
                true
            }
        }
        None => compound_remove(nbt, key).is_some(),
    }
}

fn compound_at<'a>(nbt: &'a Compound, key: &str) -> Option<&'a Compound> {
    match compound_get(nbt, key) {
        Some(Tag::Compound(compound)) => Some(compound),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Codecs: ItemFilter, GuiElement, SlotPlacement, MenuLayout
// ---------------------------------------------------------------------------

fn parse_color(text: &str) -> Result<i32, String> {
    let mut text = text.trim();
    if text.is_empty() {
        return Err("color cannot be empty".to_string());
    }
    if text.starts_with('#') || text.starts_with("0x") || text.starts_with("0X") {
        text = if text.starts_with("0x") || text.starts_with("0X") {
            &text[2..]
        } else {
            &text[1..]
        };
    } else if text
        .strip_prefix('-')
        .unwrap_or(text)
        .chars()
        .all(|character| character.is_ascii_digit())
    {
        return text
            .parse::<i64>()
            .map(|value| value as i32)
            .map_err(|_| format!("invalid color: {text}"));
    }
    let padded;
    if text.len() == 6 {
        padded = format!("FF{text}");
        text = &padded;
    }
    if text.len() != 8 {
        return Err(format!("color must have 6 or 8 hex digits: {text}"));
    }
    u64::from_str_radix(text, 16)
        .map(|value| value as u32 as i32)
        .map_err(|_| format!("invalid hex color: {text}"))
}

fn parse_item_filter_codec(value: &str, host: &dyn Host) -> Result<ItemFilter, String> {
    if let Some(rest) = value.strip_prefix('#') {
        let id = parse_identifier(rest)?;
        return Ok(ItemFilter::Tag { id, key: None });
    }
    let identifier = mod_api::Identifier::parse(value)
        .map_err(|_| format!("invalid item filter identifier: {value}"))?;
    let id = identifier.to_string();
    let key = host
        .item_key(&identifier)
        .ok_or_else(|| format!("Unknown item: {id}"))?;
    Ok(ItemFilter::Item { id, key: Some(key) })
}

fn decode_gui_element(input: &Compound) -> Result<GuiElement, String> {
    let kind_name = match compound_get(input, "type") {
        Some(Tag::String(text)) => text.to_string_lossy(),
        _ => return Err("GuiElement 'type' must be a string".to_string()),
    };
    let kind = GuiElementType::parse(&kind_name)
        .ok_or_else(|| format!("unknown GuiElement type: {kind_name}"))?;
    let x = get_i32(input, "x", 0)?;
    let y = get_i32(input, "y", 0)?;
    let width = get_range(
        input,
        "width",
        GuiElement::default_width(kind),
        0,
        4096,
    )?;
    let height = get_range(
        input,
        "height",
        GuiElement::default_height(kind),
        0,
        4096,
    )?;
    let text = get_string_default(input, "text", GuiElement::default_text(kind))?;
    let slot = get_string_default(input, "slot", "")?;
    let capability = get_string_default(input, "capability", "")?;
    let color = match compound_get(input, "color") {
        None => GuiElement::default_color(kind),
        Some(tag) => tag_i32(tag)
            .or_else(|| match tag {
                Tag::String(text) => parse_color(&text.to_string_lossy()).ok(),
                _ => None,
            })
            .ok_or_else(|| "GuiElement 'color' must be an int or string".to_string())?,
    };
    let shadow = match compound_get(input, "shadow") {
        None => true,
        Some(tag) => tag_bool(tag).ok_or_else(|| "GuiElement 'shadow' must be a bool".to_string())?,
    };
    let direction = match compound_get(input, "direction") {
        None => GuiDirection::Up,
        Some(Tag::String(text)) => {
            let name = text.to_string_lossy();
            GuiDirection::parse(&name)
                .ok_or_else(|| format!("unknown GuiDirection: {name}"))?
        }
        Some(_) => return Err("GuiElement 'direction' must be a string".to_string()),
    };
    let u = get_i32(input, "u", -1)?;
    let v = get_i32(input, "v", -1)?;
    Ok(GuiElement::new(
        kind, x, y, width, height, text, slot, capability, color, shadow, direction, u, v,
    ))
}

fn encode_gui_element(element: &GuiElement) -> Compound {
    let mut output = Compound::new();
    output.insert(
        "type".into(),
        Tag::String(element.kind.serialized_name().into()),
    );
    if element.x != 0 {
        output.insert("x".into(), Tag::Int(element.x));
    }
    if element.y != 0 {
        output.insert("y".into(), Tag::Int(element.y));
    }
    // `optionalFieldOf("width")`/`"height"`/`"text"` usam getter
    // `Optional.of(...)`: o DFU sempre escreve os tres, mesmo no default.
    output.insert("width".into(), Tag::Int(element.width));
    output.insert("height".into(), Tag::Int(element.height));
    output.insert("text".into(), Tag::String(element.text.as_str().into()));
    if !element.slot.is_empty() {
        output.insert("slot".into(), Tag::String(element.slot.as_str().into()));
    }
    if !element.capability.is_empty() {
        output.insert(
            "capability".into(),
            Tag::String(element.capability.as_str().into()),
        );
    }
    if element.color != GuiElement::default_color(element.kind) {
        output.insert("color".into(), Tag::Int(element.color));
    }
    if !element.shadow {
        output.insert("shadow".into(), Tag::Byte(0));
    }
    if element.direction != GuiDirection::Up {
        output.insert(
            "direction".into(),
            Tag::String(element.direction.serialized_name().into()),
        );
    }
    if element.u != -1 {
        output.insert("u".into(), Tag::Int(element.u));
    }
    if element.v != -1 {
        output.insert("v".into(), Tag::Int(element.v));
    }
    output
}

fn decode_slot_placement(input: &Compound, host: &dyn Host) -> Result<SlotPlacement, String> {
    let id = get_string_default(input, "id", "")?;
    let index = match compound_get(input, "index") {
        Some(tag) => tag_i32(tag).ok_or_else(|| "SlotPlacement 'index' must be an int".to_string())?,
        None => return Err("SlotPlacement 'index' is required".to_string()),
    };
    if index < 0 {
        return Err(format!("SlotPlacement 'index' must be >= 0: {index}"));
    }
    let x = match compound_get(input, "x") {
        Some(tag) => tag_i32(tag).ok_or_else(|| "SlotPlacement 'x' must be an int".to_string())?,
        None => return Err("SlotPlacement 'x' is required".to_string()),
    };
    let y = match compound_get(input, "y") {
        Some(tag) => tag_i32(tag).ok_or_else(|| "SlotPlacement 'y' must be an int".to_string())?,
        None => return Err("SlotPlacement 'y' is required".to_string()),
    };
    let limit = get_range(input, "limit", 64, 1, 64)?;
    let role = match compound_get(input, "role") {
        None => ItemSlotRole::Input,
        Some(Tag::String(text)) => {
            let name = text.to_string_lossy();
            ItemSlotRole::parse(&name)
                .ok_or_else(|| format!("unknown ItemSlotRole: {name}"))?
        }
        Some(_) => return Err("SlotPlacement 'role' must be a string".to_string()),
    };
    let filter = match compound_get(input, "filter") {
        None => None,
        Some(Tag::String(text)) => {
            Some(parse_item_filter_codec(&text.to_string_lossy(), host)?)
        }
        Some(_) => return Err("SlotPlacement 'filter' must be a string".to_string()),
    };
    Ok(SlotPlacement {
        id,
        index,
        x,
        y,
        limit,
        role,
        filter,
    })
}

fn encode_slot_placement(placement: &SlotPlacement) -> Compound {
    let mut output = Compound::new();
    if !placement.id.is_empty() {
        output.insert("id".into(), Tag::String(placement.id.as_str().into()));
    }
    output.insert("index".into(), Tag::Int(placement.index));
    output.insert("x".into(), Tag::Int(placement.x));
    output.insert("y".into(), Tag::Int(placement.y));
    if placement.limit != 64 {
        output.insert("limit".into(), Tag::Int(placement.limit));
    }
    if placement.role != ItemSlotRole::Input {
        output.insert(
            "role".into(),
            Tag::String(placement.role.serialized_name().into()),
        );
    }
    if let Some(filter) = &placement.filter {
        let serialized = filter.serialize();
        output.insert(
            "filter".into(),
            Tag::String(serialized.as_str().into()),
        );
    }
    output
}

pub fn encode_menu_layout(layout: &MultiblockMenuLayout) -> Compound {
    let mut output = Compound::new();
    if let Some(texture) = &layout.texture {
        output.insert("texture".into(), Tag::String(texture.as_str().into()));
    }
    if layout.width != 176 {
        output.insert("width".into(), Tag::Int(layout.width));
    }
    if layout.height != 166 {
        output.insert("height".into(), Tag::Int(layout.height));
    }
    if layout.texture_width != 256 {
        output.insert("texture_width".into(), Tag::Int(layout.texture_width));
    }
    if layout.texture_height != 256 {
        output.insert("texture_height".into(), Tag::Int(layout.texture_height));
    }
    if !layout.elements.is_empty() {
        output.insert(
            "elements".into(),
            Tag::List(
                layout
                    .elements
                    .iter()
                    .map(|element| Tag::Compound(encode_gui_element(element)))
                    .collect(),
            ),
        );
    }
    if !layout.slots.is_empty() {
        output.insert(
            "slots".into(),
            Tag::List(
                layout
                    .slots
                    .iter()
                    .map(|placement| Tag::Compound(encode_slot_placement(placement)))
                    .collect(),
            ),
        );
    }
    if layout.player_inventory_x != 8 {
        output.insert(
            "player_inventory_x".into(),
            Tag::Int(layout.player_inventory_x),
        );
    }
    if layout.player_inventory_y != 84 {
        output.insert(
            "player_inventory_y".into(),
            Tag::Int(layout.player_inventory_y),
        );
    }
    if layout.inventory_slot_count != 0 {
        output.insert(
            "inventory_slot_count".into(),
            Tag::Int(layout.inventory_slot_count),
        );
    }
    output
}

/// Decodifica `MultiblockMenuLayout.CODEC` (falha em qualquer campo invalido,
/// como o Codec do Java; o chamador mantem o layout atual).
pub fn decode_menu_layout(input: &Compound, host: &dyn Host) -> Result<MultiblockMenuLayout, String> {
    let texture = match compound_get(input, "texture") {
        None => None,
        Some(Tag::String(text)) => Some(parse_identifier(&text.to_string_lossy())?),
        Some(_) => return Err("'texture' must be a string".to_string()),
    };
    let width = get_range(input, "width", 176, 1, 4096)?;
    let height = get_range(input, "height", 166, 1, 4096)?;
    let texture_width = get_range(input, "texture_width", 256, 1, 4096)?;
    let texture_height = get_range(input, "texture_height", 256, 1, 4096)?;
    let elements = match compound_get(input, "elements") {
        None => Vec::new(),
        Some(Tag::List(entries)) => {
            let mut elements = Vec::with_capacity(entries.len());
            for entry in entries {
                let Tag::Compound(compound) = entry else {
                    return Err("'elements' entries must be compounds".to_string());
                };
                elements.push(decode_gui_element(compound)?);
            }
            elements
        }
        Some(_) => return Err("'elements' must be a list".to_string()),
    };
    let slots = match compound_get(input, "slots") {
        None => Vec::new(),
        Some(Tag::List(entries)) => {
            let mut slots = Vec::with_capacity(entries.len());
            for entry in entries {
                let Tag::Compound(compound) = entry else {
                    return Err("'slots' entries must be compounds".to_string());
                };
                slots.push(decode_slot_placement(compound, host)?);
            }
            slots
        }
        Some(_) => return Err("'slots' must be a list".to_string()),
    };
    let player_inventory_x = get_i32(input, "player_inventory_x", 8)?;
    let player_inventory_y = get_i32(input, "player_inventory_y", 84)?;
    let inventory_slot_count = get_i32(input, "inventory_slot_count", 0)?;
    if inventory_slot_count < 0 {
        return Err("inventory_slot_count cannot be negative".to_string());
    }
    Ok(MultiblockMenuLayout {
        texture,
        width,
        height,
        texture_width,
        texture_height,
        elements,
        slots,
        player_inventory_x,
        player_inventory_y,
        inventory_slot_count,
    })
}

// ---------------------------------------------------------------------------
// Wire do `menu_extra_data`: layout compilado (`encode_menu_layout`) em bytes
// ---------------------------------------------------------------------------

/// Limite do `menu_extra_data` no Horizon (32 KiB por abertura de menu).
pub const MENU_EXTRA_DATA_LIMIT: usize = 32 * 1024;

/// Assinatura/versao do layout enviado em `menu_extra_data`: o composto de
/// `encode_menu_layout` (`MultiblockMenuLayout.CODEC` do Java) em um NBT
/// minimo tipado (Byte/Int/String/List/Compound), little-endian.
const MENU_LAYOUT_WIRE_MAGIC: &[u8; 8] = b"INMBLY1\0";
const WIRE_TAG_BYTE: u8 = 1;
const WIRE_TAG_INT: u8 = 2;
const WIRE_TAG_STRING: u8 = 3;
const WIRE_TAG_LIST: u8 = 4;
const WIRE_TAG_COMPOUND: u8 = 5;
const WIRE_MAX_DEPTH: usize = 8;
const WIRE_MAX_ENTRIES: usize = 4096;
const WIRE_MAX_STRING: usize = 4096;

fn write_wire_tag(out: &mut Vec<u8>, tag: &Tag) -> Result<(), String> {
    match tag {
        Tag::Byte(value) => {
            out.push(WIRE_TAG_BYTE);
            out.push(*value as u8);
        }
        Tag::Int(value) => {
            out.push(WIRE_TAG_INT);
            out.extend_from_slice(&value.to_le_bytes());
        }
        Tag::String(text) => {
            let text = text.to_string_lossy();
            let bytes = text.as_bytes();
            if bytes.len() > WIRE_MAX_STRING {
                return Err(format!(
                    "layout wire string too long ({} bytes)",
                    bytes.len()
                ));
            }
            out.push(WIRE_TAG_STRING);
            out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(bytes);
        }
        Tag::List(entries) => {
            if entries.len() > WIRE_MAX_ENTRIES {
                return Err(format!("layout wire list too long ({})", entries.len()));
            }
            out.push(WIRE_TAG_LIST);
            out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
            for entry in entries {
                write_wire_tag(out, entry)?;
            }
        }
        Tag::Compound(entries) => {
            if entries.len() > WIRE_MAX_ENTRIES {
                return Err(format!(
                    "layout wire compound too large ({})",
                    entries.len()
                ));
            }
            out.push(WIRE_TAG_COMPOUND);
            out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
            for (key, value) in entries {
                let key = key.to_string_lossy();
                let bytes = key.as_bytes();
                if bytes.len() > WIRE_MAX_STRING {
                    return Err(format!(
                        "layout wire key too long ({} bytes)",
                        bytes.len()
                    ));
                }
                out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                out.extend_from_slice(bytes);
                write_wire_tag(out, value)?;
            }
        }
        other => {
            return Err(format!(
                "unsupported tag in layout wire: id {}",
                other.id()
            ))
        }
    }
    Ok(())
}

struct WireReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl WireReader<'_> {
    fn take(&mut self, count: usize) -> Result<&[u8], String> {
        let end = self
            .offset
            .checked_add(count)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| "truncated layout wire payload".to_string())?;
        let slice = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, String> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3],
        ]))
    }

    fn string(&mut self) -> Result<String, String> {
        let length = self.u32()? as usize;
        if length > WIRE_MAX_STRING {
            return Err(format!("layout wire string too long ({length} bytes)"));
        }
        let bytes = self.take(length)?;
        std::str::from_utf8(bytes)
            .map(str::to_string)
            .map_err(|_| "invalid utf-8 in layout wire string".to_string())
    }

    fn tag(&mut self, depth: usize) -> Result<Tag, String> {
        if depth > WIRE_MAX_DEPTH {
            return Err("layout wire payload nested too deeply".to_string());
        }
        match self.u8()? {
            WIRE_TAG_BYTE => Ok(Tag::Byte(self.take(1)?[0] as i8)),
            WIRE_TAG_INT => {
                let bytes = self.take(4)?;
                Ok(Tag::Int(i32::from_le_bytes([
                    bytes[0], bytes[1], bytes[2], bytes[3],
                ])))
            }
            WIRE_TAG_STRING => Ok(Tag::String(self.string()?.as_str().into())),
            WIRE_TAG_LIST => {
                let count = self.u32()? as usize;
                if count > WIRE_MAX_ENTRIES {
                    return Err(format!("layout wire list too long ({count})"));
                }
                let mut entries = Vec::with_capacity(count);
                for _ in 0..count {
                    entries.push(self.tag(depth + 1)?);
                }
                Ok(Tag::List(entries))
            }
            WIRE_TAG_COMPOUND => {
                let count = self.u32()? as usize;
                if count > WIRE_MAX_ENTRIES {
                    return Err(format!("layout wire compound too large ({count})"));
                }
                let mut entries = Compound::new();
                for _ in 0..count {
                    let key = self.string()?;
                    let value = self.tag(depth + 1)?;
                    entries.insert(key.as_str().into(), value);
                }
                Ok(Tag::Compound(entries))
            }
            other => Err(format!("unknown layout wire tag type {other}")),
        }
    }
}

/// Serializa o layout do menu (`MultiblockMenuLayout.CODEC`) para o payload
/// de `menu_extra_data` (lido no cliente por `screen_extra_data`): o mesmo
/// conteudo de `encode_menu_layout`, em um NBT minimo tipado com assinatura e
/// respeitando o limite de 32 KiB do Horizon.
pub fn encode_menu_layout_wire(layout: &MultiblockMenuLayout) -> Result<Vec<u8>, String> {
    let mut output = Vec::new();
    output.extend_from_slice(MENU_LAYOUT_WIRE_MAGIC);
    write_wire_tag(&mut output, &Tag::Compound(encode_menu_layout(layout)))?;
    if output.len() > MENU_EXTRA_DATA_LIMIT {
        return Err(format!(
            "menu layout payload exceeds {MENU_EXTRA_DATA_LIMIT} bytes ({})",
            output.len()
        ));
    }
    Ok(output)
}

/// Decodifica o payload de `menu_extra_data` produzido por
/// `encode_menu_layout_wire` e valida pelo codec do layout
/// (`decode_menu_layout`), como o cliente do Java valida o layout recebido no
/// pacote de abertura do menu.
pub fn decode_menu_layout_wire(
    bytes: &[u8],
    host: &dyn Host,
) -> Result<MultiblockMenuLayout, String> {
    if bytes.len() < MENU_LAYOUT_WIRE_MAGIC.len()
        || &bytes[..MENU_LAYOUT_WIRE_MAGIC.len()] != MENU_LAYOUT_WIRE_MAGIC
    {
        return Err("invalid menu layout payload signature".to_string());
    }
    let mut reader = WireReader {
        bytes,
        offset: MENU_LAYOUT_WIRE_MAGIC.len(),
    };
    let tag = reader.tag(0)?;
    if reader.offset != bytes.len() {
        return Err("trailing bytes in menu layout payload".to_string());
    }
    let Tag::Compound(compound) = tag else {
        return Err("menu layout payload root must be a compound".to_string());
    };
    decode_menu_layout(&compound, host)
}

// ---------------------------------------------------------------------------
// Codecs: SlotLock / SlotLocks / FluidSlotTanks / DrainedFluidSlots
// ---------------------------------------------------------------------------

fn decode_slot_lock(input: &Compound, host: &dyn Host) -> Result<SlotLock, String> {
    let slot_id = get_string_default(input, "slot", "")?;
    let slot_index = get_i32(input, "index", -1)?;
    if slot_index < -1 {
        return Err("slotIndex cannot be less than -1".to_string());
    }
    let stack = match compound_get(input, "item") {
        None => None,
        Some(Tag::Compound(item)) => {
            if item.is_empty() {
                None
            } else if matches!(
                compound_get(item, "id"),
                Some(Tag::String(id)) if id.to_string_lossy() == "minecraft:air"
            ) {
                // `ItemStack.OPTIONAL_CODEC` decodifica `minecraft:air`, e o
                // construtor canonico do `SlotLock` mapeia `isEmpty()` para
                // `ItemStack.EMPTY` (`None`).
                None
            } else {
                let stack = ItemStack::from_nbt(host, item)
                    .ok_or_else(|| "invalid SlotLock item".to_string())?;
                Some(stack)
            }
        }
        Some(_) => return Err("SlotLock 'item' must be a compound".to_string()),
    };
    Ok(SlotLock::new(slot_id, slot_index, stack))
}

fn encode_slot_lock(lock: &SlotLock, host: Option<&dyn Host>) -> Compound {
    let mut output = Compound::new();
    if !lock.slot_id().is_empty() {
        output.insert("slot".into(), Tag::String(lock.slot_id().into()));
    }
    if lock.slot_index() != -1 {
        output.insert("index".into(), Tag::Int(lock.slot_index()));
    }
    if let (Some(stack), Some(host)) = (lock.stack(), host) {
        if let Some(item) = stack.to_nbt(host) {
            output.insert("item".into(), Tag::Compound(item));
        }
    }
    output
}

fn put_ordered<T>(entries: &mut Vec<(String, T)>, key: String, value: T) {
    if let Some((_, existing)) = entries.iter_mut().find(|(existing, _)| *existing == key) {
        *existing = value;
    } else {
        entries.push((key, value));
    }
}

/// Le `SlotLocks` do NBT (`read_slot_locks` do codec Java): lista invalida
/// (entrada nao-compound ou lock invalido) descarta a lista inteira; chaves
/// duplicadas ficam com a ultima ocorrencia preservando a posicao da primeira
/// (`LinkedHashMap`). Usado no load e tambem pela predicao de `menu_slot_rules`
/// a partir do NBT do BE (9.22).
pub(crate) fn read_slot_locks(input: &Compound, host: &dyn Host) -> Vec<(String, SlotLock)> {
    let Some(Tag::List(entries)) = compound_get(input, KEY_SLOT_LOCKS) else {
        return Vec::new();
    };
    let mut locks = Vec::new();
    for entry in entries {
        let Tag::Compound(compound) = entry else {
            log::warn!("Invalid '{KEY_SLOT_LOCKS}' entry (not a compound); ignoring list");
            return Vec::new();
        };
        match decode_slot_lock(compound, host) {
            Ok(lock) => put_ordered(&mut locks, lock.key(), lock),
            Err(error) => {
                log::warn!("Invalid '{KEY_SLOT_LOCKS}' entry ({error}); ignoring list");
                return Vec::new();
            }
        }
    }
    locks
}

pub(crate) fn read_fluid_slot_tanks(input: &Compound) -> Vec<(String, String)> {
    let Some(Tag::Compound(map)) = compound_get(input, KEY_FLUID_SLOT_TANKS) else {
        return Vec::new();
    };
    let mut tanks = Vec::with_capacity(map.len());
    for (key, value) in map {
        let Tag::String(tank) = value else {
            log::warn!("Invalid '{KEY_FLUID_SLOT_TANKS}' value (not a string); ignoring map");
            return Vec::new();
        };
        tanks.push((key.to_string_lossy(), tank.to_string_lossy()));
    }
    tanks
}

fn read_drained_fluid_slots(input: &Compound) -> Vec<String> {
    let Some(Tag::List(entries)) = compound_get(input, KEY_DRAINED_FLUID_SLOTS) else {
        return Vec::new();
    };
    let mut slots: Vec<String> = Vec::with_capacity(entries.len());
    for entry in entries {
        let Tag::String(text) = entry else {
            log::warn!("Invalid '{KEY_DRAINED_FLUID_SLOTS}' entry (not a string); ignoring list");
            return Vec::new();
        };
        let key = text.to_string_lossy();
        // O Java carrega em um `Set` (`drainedFluidSlots.addAll(...)`):
        // duplicatas sao removidas preservando a ordem da primeira insercao.
        if !slots.contains(&key) {
            slots.push(key);
        }
    }
    slots
}

fn read_pending_resources_map(input: &Compound) -> Option<Vec<(String, Compound)>> {
    let tag = compound_get(input, KEY_PENDING_RESOURCES)?;
    let Tag::Compound(map) = tag else {
        log::warn!("Invalid '{KEY_PENDING_RESOURCES}' (not a compound); ignoring");
        return None;
    };
    let mut entries = Vec::with_capacity(map.len());
    for (kind, value) in map {
        let Tag::Compound(compound) = value else {
            log::warn!("Invalid '{KEY_PENDING_RESOURCES}' entry (not a compound); ignoring map");
            return None;
        };
        entries.push((kind.to_string_lossy(), compound.clone()));
    }
    Some(entries)
}

// ---------------------------------------------------------------------------
// Save
// ---------------------------------------------------------------------------

/// Escreve `MenuLayout`, `SlotLocks`, `FluidSlotTanks` e `DrainedFluidSlots`.
/// `host` e' `None` apenas no `initial_nbt` (sem locks com item). Retorna true
/// se o NBT mudou.
pub fn write_slots(nbt: &mut Compound, runtime: &Runtime, host: Option<&dyn Host>) -> bool {
    let mut changed = false;
    changed |= replace_tag(
        nbt,
        KEY_MENU_LAYOUT,
        Some(Tag::Compound(encode_menu_layout(&runtime.menu_layout))),
    );
    let locks: Vec<Tag> = runtime
        .slot_locks
        .iter()
        .map(|(_, lock)| Tag::Compound(encode_slot_lock(lock, host)))
        .collect();
    changed |= replace_tag(nbt, KEY_SLOT_LOCKS, Some(Tag::List(locks)));
    let mut fluid_tanks = Compound::new();
    for (key, tank) in &runtime.fluid_slot_tanks {
        fluid_tanks.insert(key.as_str().into(), Tag::String(tank.as_str().into()));
    }
    changed |= replace_tag(nbt, KEY_FLUID_SLOT_TANKS, Some(Tag::Compound(fluid_tanks)));
    let drained: Vec<Tag> = runtime
        .drained_fluid_slots
        .iter()
        .map(|key| Tag::String(key.as_str().into()))
        .collect();
    changed |= replace_tag(nbt, KEY_DRAINED_FLUID_SLOTS, Some(Tag::List(drained)));
    changed
}

/// Storage persistido: `energy`, `fluid`, `resources` e `PendingResources`.
pub fn write_storage(nbt: &mut Compound, runtime: &Runtime, host: &dyn Host) -> bool {
    let mut changed = false;
    let energy = if let Some(storage) = &runtime.storage.energy_storage {
        let mut child = Compound::new();
        storage.serialize(&mut child);
        Some(Tag::Compound(child))
    } else {
        runtime
            .storage
            .pending_energy
            .as_ref()
            .map(|compound| Tag::Compound(compound.clone()))
    };
    changed |= replace_tag(nbt, KEY_ENERGY, energy);

    let fluid = if let Some(handler) = &runtime.storage.fluid_handler {
        let mut child = Compound::new();
        handler.serialize(host, &mut child);
        Some(Tag::Compound(child))
    } else {
        runtime
            .storage
            .pending_fluid
            .as_ref()
            .map(|compound| Tag::Compound(compound.clone()))
    };
    changed |= replace_tag(nbt, KEY_FLUID, fluid);

    let resources = if runtime.storage.resource_storages.is_empty() {
        None
    } else {
        let mut outer = Compound::new();
        for (kind, storage) in &runtime.storage.resource_storages {
            let mut child = Compound::new();
            storage.serialize(&mut child);
            outer.insert(kind.as_str().into(), Tag::Compound(child));
        }
        Some(Tag::Compound(outer))
    };
    changed |= replace_tag(nbt, KEY_RESOURCES, resources);

    let pending = if runtime.storage.pending_resources.is_empty() {
        None
    } else {
        let mut outer = Compound::new();
        for (kind, compound) in &runtime.storage.pending_resources {
            outer.insert(kind.as_str().into(), Tag::Compound(compound.clone()));
        }
        Some(Tag::Compound(outer))
    };
    changed |= replace_tag(nbt, KEY_PENDING_RESOURCES, pending);
    changed
}

/// `MultiblockPersistenceController.save`: campos canonicos de estrutura,
/// receita, slots, storage e motions (`MotionsActive`/`MotionEntities`; sem
/// `Definition`/`Items`).
pub fn save_into_nbt(nbt: &mut Compound, runtime: &Runtime, host: &dyn Host) -> bool {
    let mut changed = false;
    let formed = state::formed(nbt);
    changed |= state::set_formed(nbt, formed);
    let rotation = state::rotation(nbt);
    changed |= state::set_rotation(nbt, rotation);
    let origin = state::origin(nbt);
    changed |= state::set_origin(nbt, origin);
    // `Members` canonico do Java (`BlockPos.CODEC.listOf()`): `List` de
    // `IntArray[x,y,z]`. Enquanto ja for canonico nao parseia as milhares de
    // posicoes a cada tick; ausente, tipo errado ou lista com entrada invalida
    // e' regravado canonico (lista invalida -> vazia, como o load do Java).
    if !state::members_canonical(nbt) {
        changed |= state::set_members(nbt, &state::members(nbt));
    }
    changed |= recipe_state::save_to_nbt(nbt, &runtime.recipe);
    // Ordem do `MultiblockPersistenceController.save`: recipe, motions,
    // worldItems, slots, storage.
    changed |= runtime.motions.save_to_nbt(nbt);
    changed |= crate::world_item_controller::save_to_nbt(nbt, &runtime.world_items);
    changed |= write_slots(nbt, runtime, Some(host));
    changed |= write_storage(nbt, runtime, host);
    changed
}

/// Garante no `update_tag` (que nao recebe `Host`) os quatro campos que
/// `MultiblockSlotController.save` sempre escreve. Valores existentes (ja
/// sincronizados pelo tick) sao preservados.
pub fn canonicalize_update_tag(source: &Compound, tag: &mut Compound) {
    if compound_get(source, KEY_MENU_LAYOUT).is_none() {
        replace_tag(
            tag,
            KEY_MENU_LAYOUT,
            Some(Tag::Compound(encode_menu_layout(&crate::menu::layout_for(
                None,
            )))),
        );
    }
    if compound_get(source, KEY_SLOT_LOCKS).is_none() {
        replace_tag(tag, KEY_SLOT_LOCKS, Some(Tag::List(Vec::new())));
    }
    if compound_get(source, KEY_FLUID_SLOT_TANKS).is_none() {
        replace_tag(tag, KEY_FLUID_SLOT_TANKS, Some(Tag::Compound(Compound::new())));
    }
    if compound_get(source, KEY_DRAINED_FLUID_SLOTS).is_none() {
        replace_tag(tag, KEY_DRAINED_FLUID_SLOTS, Some(Tag::List(Vec::new())));
    }
    // `worldItems().save` sempre escreve `WorldItemsEnabled` no update tag
    // (default do Java: true) quando o NBT sincronizado ainda nao o tem.
    if compound_get(
        source,
        crate::world_item_controller::KEY_WORLD_ITEMS_ENABLED,
    )
    .is_none()
    {
        replace_tag(
            tag,
            crate::world_item_controller::KEY_WORLD_ITEMS_ENABLED,
            Some(Tag::Byte(1)),
        );
    }
    // `motions().save` sempre escreve `MotionsActive` (default do Java:
    // false) e omite `MotionEntities` quando o mapa esta vazio (`save_to_nbt`
    // remove a chave vazia do NBT sincronizado).
    if compound_get(source, crate::motion_controller::KEY_MOTIONS_ACTIVE).is_none() {
        replace_tag(
            tag,
            crate::motion_controller::KEY_MOTIONS_ACTIVE,
            Some(Tag::Byte(0)),
        );
    }
}

// ---------------------------------------------------------------------------
// Load
// ---------------------------------------------------------------------------

/// Carrega `MenuLayout`, `SlotLocks`, `FluidSlotTanks` e `DrainedFluidSlots`.
/// `MenuLayout` ausente/invalido mantem o layout atual do runtime (o Java usa
/// `input.read("MenuLayout", CODEC).orElse(this.owner.menuLayout)`; um runtime
/// recem-criado ja tem `MultiblockMenuLayout.create(null)`).
pub fn load_slots(nbt: &Compound, runtime: &mut Runtime, host: &dyn Host) {
    match compound_get(nbt, KEY_MENU_LAYOUT) {
        None => {}
        Some(Tag::Compound(input)) => match decode_menu_layout(input, host) {
            Ok(layout) => runtime.menu_layout = layout,
            Err(error) => {
                log::warn!("Invalid '{KEY_MENU_LAYOUT}' ({error}); keeping current layout");
            }
        },
        Some(_) => {
            log::warn!("Invalid '{KEY_MENU_LAYOUT}' (not a compound); keeping current layout");
        }
    }
    runtime.slot_locks = read_slot_locks(nbt, host);
    runtime.fluid_slot_tanks = read_fluid_slot_tanks(nbt);
    runtime.drained_fluid_slots = read_drained_fluid_slots(nbt);
}

/// Carrega `PendingResources` e depois os kinds de `resources` ainda ausentes
/// (`putIfAbsent`), antes do `ensureConfigured`.
pub fn load_pending_resources(nbt: &Compound, runtime: &mut Runtime) {
    runtime.storage.pending_resources.clear();
    if let Some(entries) = read_pending_resources_map(nbt) {
        for (kind, compound) in entries {
            runtime.storage.pending_resources.insert(kind, compound);
        }
    }
    if let Some(resources) = compound_at(nbt, KEY_RESOURCES) {
        for (kind, value) in resources {
            let Tag::Compound(compound) = value else {
                continue;
            };
            runtime
                .storage
                .pending_resources
                .entry(kind.to_string_lossy())
                .or_insert_with(|| compound.clone());
        }
    }
}

/// Energia/fluidos depois do `ensureConfigured`: com storage desserializa;
/// sem storage guarda o compound como pendente.
pub fn load_storage_after_configure(nbt: &Compound, runtime: &mut Runtime, host: &dyn Host) {
    if runtime.storage.energy_storage.is_some() {
        if let Some(energy) = compound_at(nbt, KEY_ENERGY) {
            if let Some(storage) = runtime.storage.energy_storage.as_mut() {
                storage.deserialize(energy);
            }
        }
    } else {
        runtime.storage.pending_energy = compound_at(nbt, KEY_ENERGY).cloned();
    }
    if runtime.storage.fluid_handler.is_some() {
        if let Some(fluid) = compound_at(nbt, KEY_FLUID) {
            if let Some(handler) = runtime.storage.fluid_handler.as_ref() {
                handler.deserialize(host, fluid);
            }
        }
    } else {
        runtime.storage.pending_fluid = compound_at(nbt, KEY_FLUID).cloned();
    }
}

/// Parte do `MultiblockPersistenceController.load` anterior ao
/// `ensureConfigured`: estrutura (ja no NBT, lida por `state::*`), receita,
/// motions, worldItems, slots, pending resources e menuLayout da definicao.
pub fn load_before_configure(nbt: &Compound, runtime: &mut Runtime, host: &dyn Host) {
    // Estrutura (Definition/Formed/Rotation/Origin/Members) ja esta no NBT e
    // e' lida por state::*; structureValidated ja nasce false no runtime.
    runtime.recipe = recipe_state::load_from_nbt(nbt, |id| host.entity_type_exists(id));
    // motions().load: `MotionEntities`/`MotionsActive` com a definicao do NBT
    // (ainda sem `ensureConfigured`, como o `MultiblockPersistenceController.load`).
    let loaded_definition = state::definition(nbt);
    runtime.motions =
        crate::motion_controller::MotionController::load_from_nbt(nbt, loaded_definition.as_deref());
    // `worldItems().load(input)` depois de recipe/motions e antes de slots.
    runtime.world_items.load(
        nbt,
        false,
        state::formed(nbt),
        runtime.recipe.progress,
        runtime.recipe.max_progress,
    );
    load_slots(nbt, runtime, host);
    load_pending_resources(nbt, runtime);
    if let Some(definition) = state::definition(nbt) {
        match MultiblockMenuLayout::create(Some(&definition)) {
            Ok(layout) => runtime.menu_layout = layout,
            Err(error) => {
                log::warn!(
                    "Invalid gui layout for definition '{}' ({error}); using default layout",
                    definition.id
                );
                runtime.menu_layout = crate::menu::layout_for(Some(&definition));
            }
        }
    }
}

/// Parte do `MultiblockPersistenceController.load` posterior ao
/// `ensureConfigured` e ao `slots().sanitize()`: energia/fluidos (ou
/// pendentes). `afterLoad` do servidor e' no-op.
pub fn load_after_configure(nbt: &Compound, runtime: &mut Runtime, host: &dyn Host) {
    load_storage_after_configure(nbt, runtime, host);
}

/// `MultiblockPersistenceController.load` no servidor (runtime previamente
/// zerado pelo `on_load_server`), na ordem completa do Java sem o hook de
/// sanitize entre `ensureConfigured` e a energia/fluidos (o chamador com o
/// BE usa `load_before_configure` + `ensure_configured` + sanitize +
/// `load_after_configure`).
pub fn load(nbt: &Compound, runtime: &mut Runtime, host: &dyn Host, pos: [i32; 3]) {
    load_before_configure(nbt, runtime, host);
    // ensureConfigured: configura storages e aplica pendingResources.
    let _ = state::ensure_configured(nbt, runtime, Some(host), pos);
    // slots().sanitize(): `sanitizeSlotLocks` precisa dos itens do container,
    // que `load(nbt, runtime, host, pos)` nao recebe; o chamador roda
    // `state::sanitize_slot_locks` com os itens do BE (on_load_server) ou no
    // proximo tick (server_tick). `sanitizeFluidSlots` entra na 9.23.
    load_after_configure(nbt, runtime, host);
    // afterLoad: no Java so age no cliente; no servidor e' no-op.
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;

    use mod_api::prelude::ItemsHost;
    use mod_api::testing::FakeHost;
    use mod_api::{FluidKey, FluidResource, FluidStack, Identifier, StructureRotation};

    use crate::definitions::layout::{MultiblockMenuLayout, SlotPlacement};
    use crate::definitions::registry;
    use crate::definitions::types::{
        CapabilityPorts, EnergyCapability, FluidTank, GuiDirection, GuiElement, GuiElementType,
        ItemFilter, ItemSlotRole, MultiblockDefinition, MultiblockModel, MultiblockPattern,
        MultiblockShape, MultiblockSounds, MultiblockTextures, MultiblockType, ResourceTankInfo,
        SlotLock,
    };
    use crate::state::{self, Runtime};

    const ITEMS: &[&str] = &["minecraft:diamond", "minecraft:stick"];
    const FLUIDS: &[&str] = &["minecraft:water", "minecraft:lava"];

    fn test_host() -> FakeHost {
        let mut host = FakeHost::new();
        host.registries
            .resolve_fluids(FLUIDS.iter().copied())
            .expect("resolve fake fluids");
        host.registries
            .resolve_items(
                ITEMS
                    .iter()
                    .map(|id| Identifier::parse(id).expect("valid item id")),
            )
            .expect("resolve fake items");
        host
    }

    fn compound(entries: Vec<(&str, Tag)>) -> Compound {
        entries.into_iter().map(|(key, value)| (key.into(), value)).collect()
    }

    fn resource_tank(id: &str, amount: i32) -> Compound {
        compound(vec![
            ("id", Tag::String(id.into())),
            ("amount", Tag::Int(amount)),
        ])
    }

    fn test_definition() -> MultiblockDefinition {
        let mut definition = MultiblockDefinition {
            id: "infinity_nexus_multiblock:persistence_test".to_string(),
            schema_version: 1,
            mtype: MultiblockType::Recipe,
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
            energy: Some(EnergyCapability {
                id: "energy".to_string(),
                capacity: 1000,
                max_receive: 200,
                max_extract: 50,
            }),
            fluid_tanks: vec![FluidTank {
                id: "tank".to_string(),
                capacity: 500,
                max_receive: 500,
                max_extract: 500,
                filter: None,
                port: None,
            }],
            gui: None,
            sounds: MultiblockSounds::default(),
            textures: MultiblockTextures::default(),
            model: MultiblockModel::default(),
            shape: MultiblockShape::default(),
            capability_ports: CapabilityPorts::default(),
            resource_configs: BTreeMap::new(),
            resource_tanks: BTreeMap::new(),
            recipe: None,
        };
        definition.resource_configs.insert(
            "chemical".to_string(),
            mod_api::serde_json::json!([{ "id": "gas", "capacity": 100 }]),
        );
        definition
            .resource_tanks
            .insert("chemical".to_string(), vec![ResourceTankInfo::new("gas", 100)]);
        definition
    }

    fn with_registered_definition<F: FnOnce()>(definition: &MultiblockDefinition, f: F) {
        let _guard = crate::state::REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let original = registry::all()
            .into_iter()
            .map(|definition| (definition.id.clone(), (*definition).clone()))
            .collect::<BTreeMap<_, _>>();
        let mut replaced = original.clone();
        replaced.insert(definition.id.clone(), definition.clone());
        registry::replace_all(replaced);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        registry::replace_all(original);
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
    }

    fn item_stack(host: &FakeHost, id: &str, count: u32) -> ItemStack {
        let key = host
            .item_key(&Identifier::parse(id).expect("valid item id"))
            .expect("resolved fake item");
        ItemStack::new(key, count).expect("nonzero item stack")
    }

    fn fluid_resource(host: &dyn Host, id: &str, amount: u32) -> FluidResource {
        let key: FluidKey = host.fluid_key(id).expect("resolved fake fluid");
        FluidResource::of(&FluidStack::new(key, amount))
    }

    #[test]
    fn menu_layout_codecs_match_java_defaults_and_omissions() {
        let host = test_host();
        let bare_layout = MultiblockMenuLayout {
            texture: None,
            width: 176,
            height: 166,
            texture_width: 256,
            texture_height: 256,
            elements: Vec::new(),
            slots: Vec::new(),
            player_inventory_x: 8,
            player_inventory_y: 84,
            inventory_slot_count: 0,
        };
        assert!(encode_menu_layout(&bare_layout).is_empty());

        let decoded = decode_menu_layout(&Compound::new(), &host).expect("defaults");
        assert_eq!(decoded.texture, None);
        assert_eq!((decoded.width, decoded.height), (176, 166));
        assert_eq!((decoded.texture_width, decoded.texture_height), (256, 256));
        assert!(decoded.elements.is_empty());
        assert!(decoded.slots.is_empty());
        assert_eq!(
            (decoded.player_inventory_x, decoded.player_inventory_y),
            (8, 84)
        );
        assert_eq!(decoded.inventory_slot_count, 0);

        // GuiElement: defaults omitidos, width/height/text sempre escritos.
        let default_title = GuiElement::title(0, 0, "", GuiElement::default_color(GuiElementType::Title), true);
        let encoded = encode_gui_element(&default_title);
        assert_eq!(compound_get(&encoded, "type"), Some(&Tag::String("title".into())));
        assert_eq!(compound_get(&encoded, "width"), Some(&Tag::Int(0)));
        assert_eq!(compound_get(&encoded, "height"), Some(&Tag::Int(0)));
        assert_eq!(compound_get(&encoded, "text"), Some(&Tag::String("".into())));
        for omitted in ["x", "y", "slot", "capability", "color", "shadow", "direction", "u", "v"] {
            assert!(
                compound_get(&encoded, omitted).is_none(),
                "'{omitted}' deveria ser omitido no default"
            );
        }
        let custom = GuiElement::new(
            GuiElementType::EnergyBar,
            5,
            6,
            8,
            30,
            "t",
            "slot",
            "energy",
            0xFF12_3456u32 as i32,
            false,
            GuiDirection::Down,
            2,
            3,
        );
        let encoded = encode_gui_element(&custom);
        assert_eq!(compound_get(&encoded, "x"), Some(&Tag::Int(5)));
        assert_eq!(compound_get(&encoded, "y"), Some(&Tag::Int(6)));
        assert_eq!(compound_get(&encoded, "width"), Some(&Tag::Int(8)));
        assert_eq!(compound_get(&encoded, "height"), Some(&Tag::Int(30)));
        assert_eq!(compound_get(&encoded, "slot"), Some(&Tag::String("slot".into())));
        assert_eq!(
            compound_get(&encoded, "capability"),
            Some(&Tag::String("energy".into()))
        );
        assert_eq!(compound_get(&encoded, "color"), Some(&Tag::Int(0xFF12_3456u32 as i32)));
        assert_eq!(compound_get(&encoded, "shadow"), Some(&Tag::Byte(0)));
        assert_eq!(
            compound_get(&encoded, "direction"),
            Some(&Tag::String("down".into()))
        );
        assert_eq!(compound_get(&encoded, "u"), Some(&Tag::Int(2)));
        assert_eq!(compound_get(&encoded, "v"), Some(&Tag::Int(3)));

        // Cores em string: #RRGGBB, 0xAARRGGBB, decimal e alpha zero forcado.
        let color = |tag: Tag| {
            let mut input = Compound::new();
            input.insert("type".into(), Tag::String("title".into()));
            input.insert("color".into(), tag);
            decode_gui_element(&input).expect("cor valida").color
        };
        assert_eq!(color(Tag::String("#112233".into())), 0xFF11_2233u32 as i32);
        assert_eq!(color(Tag::String("0x11223344".into())), 0x1122_3344);
        assert_eq!(color(Tag::String("12345".into())), 0xFF00_3039u32 as i32);
        assert_eq!(color(Tag::String("#00112233".into())), 0xFF11_2233u32 as i32);
        assert_eq!(color(Tag::Int(0x0011_2233)), 0xFF11_2233u32 as i32);

        // Erros de codec (o chamador mantem o layout atual).
        let mut bad = Compound::new();
        bad.insert("type".into(), Tag::String("unknown".into()));
        assert!(decode_gui_element(&bad).is_err());
        let mut bad = Compound::new();
        bad.insert("type".into(), Tag::String("title".into()));
        bad.insert("width".into(), Tag::Int(4097));
        assert!(decode_gui_element(&bad).is_err());
        let mut bad = Compound::new();
        bad.insert("inventory_slot_count".into(), Tag::Int(-1));
        assert!(decode_menu_layout(&bad, &host).is_err());

        // ItemFilter: item resolvido no host e tag `#id`.
        let diamond = Identifier::parse("minecraft:diamond").expect("id");
        let key = host.item_key(&diamond).expect("diamond");
        let item_filter = decode_slot_placement(
            &compound(vec![
                ("index", Tag::Int(0)),
                ("x", Tag::Int(1)),
                ("y", Tag::Int(2)),
                ("filter", Tag::String("minecraft:diamond".into())),
            ]),
            &host,
        )
        .expect("slot placement");
        match item_filter.filter {
            Some(ItemFilter::Item { id, key: decoded_key }) => {
                assert_eq!(id, "minecraft:diamond");
                assert_eq!(decoded_key, Some(key));
            }
            other => panic!("expected ItemFilter::Item, got {other:?}"),
        }
        let tag_filter = decode_slot_placement(
            &compound(vec![
                ("index", Tag::Int(0)),
                ("x", Tag::Int(1)),
                ("y", Tag::Int(2)),
                ("filter", Tag::String("#c:ores".into())),
            ]),
            &host,
        )
        .expect("solte placement com tag");
        match tag_filter.filter {
            Some(ItemFilter::Tag { id, key }) => {
                assert_eq!(id, "c:ores");
                assert_eq!(key, None);
            }
            other => panic!("expected ItemFilter::Tag, got {other:?}"),
        }
        assert!(decode_slot_placement(
            &compound(vec![
                ("index", Tag::Int(0)),
                ("x", Tag::Int(1)),
                ("y", Tag::Int(2)),
                ("filter", Tag::String("minecraft:unknown".into())),
            ]),
            &host,
        )
        .is_err());
    }

    #[test]
    fn slots_save_load_roundtrip_layout_locks_tanks_and_drained() {
        let host = test_host();
        let diamond = Identifier::parse("minecraft:diamond").expect("id");
        let diamond_key = host.item_key(&diamond).expect("diamond");
        let mut layout = MultiblockMenuLayout::create(None).expect("default layout");
        layout.texture = Some("infinity_nexus_multiblock:textures/gui/custom.png".into());
        layout.width = 200;
        layout.height = 210;
        layout.texture_width = 512;
        layout.texture_height = 512;
        layout.player_inventory_x = 12;
        layout.player_inventory_y = 90;
        layout.inventory_slot_count = 4;
        layout.elements = vec![
            GuiElement::title(3, 4, "Titulo", 0xFF11_2233u32 as i32, true),
            GuiElement::new(
                GuiElementType::EnergyBar,
                10,
                20,
                8,
                30,
                "",
                "",
                "energy",
                0xFFAB_CDEFu32 as i32,
                false,
                GuiDirection::Down,
                2,
                3,
            ),
            GuiElement::new(
                GuiElementType::ResourceBar,
                0,
                0,
                16,
                16,
                "",
                "gas",
                "chemical",
                GuiElement::default_color(GuiElementType::ResourceBar),
                true,
                GuiDirection::Up,
                -1,
                -1,
            ),
        ];
        layout.slots = vec![
            SlotPlacement {
                id: "input".into(),
                index: 0,
                x: 10,
                y: 20,
                limit: 32,
                role: ItemSlotRole::Output,
                filter: Some(ItemFilter::Item {
                    id: "minecraft:diamond".into(),
                    key: Some(diamond_key),
                }),
            },
            SlotPlacement {
                id: String::new(),
                index: 1,
                x: 30,
                y: 20,
                limit: 64,
                role: ItemSlotRole::Input,
                filter: Some(ItemFilter::Tag {
                    id: "c:ores".into(),
                    key: None,
                }),
            },
            SlotPlacement {
                id: "plain".into(),
                index: 2,
                x: 50,
                y: 20,
                limit: 64,
                role: ItemSlotRole::Input,
                filter: None,
            },
        ];

        let mut source = Runtime::default();
        source.menu_layout = layout.clone();
        let lock_diamond = SlotLock::new("input", 3, Some(item_stack(&host, "minecraft:diamond", 5)));
        assert_eq!(lock_diamond.stack().expect("locked").count(), 1);
        let lock_stick = SlotLock::new("", 2, Some(item_stack(&host, "minecraft:stick", 1)));
        let lock_blank = SlotLock::new(" ", 0, None);
        source.slot_locks = vec![
            (lock_diamond.key(), lock_diamond.clone()),
            (lock_stick.key(), lock_stick.clone()),
            (lock_blank.key(), lock_blank.clone()),
        ];
        source.fluid_slot_tanks = vec![
            ("0".into(), "tank_a".into()),
            ("input".into(), "tank_b".into()),
        ];
        source.drained_fluid_slots = vec!["input".into(), "output".into()];

        let mut nbt = Compound::new();
        assert!(write_slots(&mut nbt, &source, Some(&host)));
        // Canonico: renderizar de novo nao muda nada.
        assert!(!write_slots(&mut nbt, &source, Some(&host)));

        let encoded_layout = compound_at(&nbt, KEY_MENU_LAYOUT).expect("MenuLayout");
        assert_eq!(
            compound_get(encoded_layout, "texture"),
            Some(&Tag::String(
                "infinity_nexus_multiblock:textures/gui/custom.png".into()
            ))
        );
        assert_eq!(compound_get(encoded_layout, "width"), Some(&Tag::Int(200)));
        assert_eq!(compound_get(encoded_layout, "height"), Some(&Tag::Int(210)));
        assert_eq!(
            compound_get(encoded_layout, "inventory_slot_count"),
            Some(&Tag::Int(4))
        );
        let elements = match compound_get(encoded_layout, "elements") {
            Some(Tag::List(entries)) => entries,
            other => panic!("elements: {other:?}"),
        };
        let Tag::Compound(resource_bar) = &elements[2] else {
            panic!("resource bar compound");
        };
        assert!(compound_get(resource_bar, "color").is_none());
        assert!(compound_get(resource_bar, "x").is_none());
        assert_eq!(compound_get(resource_bar, "slot"), Some(&Tag::String("gas".into())));

        let slots = match compound_get(encoded_layout, "slots") {
            Some(Tag::List(entries)) => entries,
            other => panic!("slots: {other:?}"),
        };
        let Tag::Compound(first_slot) = &slots[0] else {
            panic!("slot compound");
        };
        assert_eq!(compound_get(first_slot, "limit"), Some(&Tag::Int(32)));
        assert_eq!(compound_get(first_slot, "role"), Some(&Tag::String("output".into())));
        assert_eq!(
            compound_get(first_slot, "filter"),
            Some(&Tag::String("minecraft:diamond".into()))
        );
        let Tag::Compound(second_slot) = &slots[1] else {
            panic!("slot compound");
        };
        assert!(compound_get(second_slot, "id").is_none());
        assert!(compound_get(second_slot, "limit").is_none());
        assert!(compound_get(second_slot, "role").is_none());
        assert_eq!(
            compound_get(second_slot, "filter"),
            Some(&Tag::String("#c:ores".into()))
        );

        let Some(Tag::List(locks)) = compound_get(&nbt, KEY_SLOT_LOCKS) else {
            panic!("SlotLocks deve ser uma lista");
        };
        assert_eq!(locks.len(), 3);
        let Tag::Compound(first_lock) = &locks[0] else {
            panic!("lock compound");
        };
        assert_eq!(compound_get(first_lock, "slot"), Some(&Tag::String("input".into())));
        assert_eq!(compound_get(first_lock, "index"), Some(&Tag::Int(3)));
        let Some(Tag::Compound(item)) = compound_get(first_lock, "item") else {
            panic!("item do lock");
        };
        assert_eq!(
            compound_get(item, "id"),
            Some(&Tag::String("minecraft:diamond".into()))
        );
        assert_eq!(
            ItemStack::from_nbt(&host, item).expect("item valido").count(),
            1
        );
        let Tag::Compound(third_lock) = &locks[2] else {
            panic!("lock compound");
        };
        assert!(compound_get(third_lock, "item").is_none());
        assert_eq!(compound_get(third_lock, "slot"), Some(&Tag::String(" ".into())));

        let tanks = compound_at(&nbt, KEY_FLUID_SLOT_TANKS).expect("FluidSlotTanks");
        assert_eq!(tanks.len(), 2);
        assert_eq!(
            compound_get(tanks, "input"),
            Some(&Tag::String("tank_b".into()))
        );
        assert_eq!(
            compound_get(&nbt, KEY_DRAINED_FLUID_SLOTS),
            Some(&Tag::List(vec![
                Tag::String("input".into()),
                Tag::String("output".into())
            ]))
        );

        let mut loaded = Runtime::default();
        load_slots(&nbt, &mut loaded, &host);
        assert_eq!(loaded.menu_layout.texture, layout.texture);
        assert_eq!(loaded.menu_layout.width, layout.width);
        assert_eq!(loaded.menu_layout.height, layout.height);
        assert_eq!(loaded.menu_layout.texture_width, layout.texture_width);
        assert_eq!(loaded.menu_layout.texture_height, layout.texture_height);
        assert_eq!(loaded.menu_layout.player_inventory_x, layout.player_inventory_x);
        assert_eq!(loaded.menu_layout.player_inventory_y, layout.player_inventory_y);
        assert_eq!(loaded.menu_layout.inventory_slot_count, layout.inventory_slot_count);
        assert_eq!(loaded.menu_layout.elements, layout.elements);
        assert_eq!(loaded.menu_layout.slots.len(), layout.slots.len());
        for (loaded_slot, source_slot) in loaded.menu_layout.slots.iter().zip(&layout.slots) {
            assert_eq!(loaded_slot.id, source_slot.id);
            assert_eq!(loaded_slot.index, source_slot.index);
            assert_eq!((loaded_slot.x, loaded_slot.y), (source_slot.x, source_slot.y));
            assert_eq!(loaded_slot.limit, source_slot.limit);
            assert_eq!(loaded_slot.role, source_slot.role);
            assert_eq!(
                loaded_slot.filter.as_ref().map(ItemFilter::serialize),
                source_slot.filter.as_ref().map(ItemFilter::serialize)
            );
        }
        assert_eq!(loaded.slot_locks.len(), 3);
        assert_eq!(loaded.slot_locks[0].0, "input");
        assert_eq!(loaded.slot_locks[0].1, lock_diamond);
        assert_eq!(loaded.slot_locks[1].0, "#2");
        assert_eq!(loaded.slot_locks[1].1, lock_stick);
        assert_eq!(loaded.slot_locks[2].0, "#0");
        assert_eq!(loaded.slot_locks[2].1, lock_blank);
        let loaded_tanks: BTreeMap<_, _> = loaded.fluid_slot_tanks.iter().cloned().collect();
        assert_eq!(loaded_tanks.get("0").map(String::as_str), Some("tank_a"));
        assert_eq!(loaded_tanks.get("input").map(String::as_str), Some("tank_b"));
        assert_eq!(loaded.drained_fluid_slots, vec!["input", "output"]);
    }

    #[test]
    fn slot_locks_invalid_entries_ignore_whole_list_and_duplicates_last_win() {
        let host = test_host();
        // Duplicata: o ultimo vence, mantendo a posicao da primeira insercao.
        let duplicate = Tag::List(vec![
            Tag::Compound(compound(vec![
                ("slot", Tag::String("input".into())),
                ("index", Tag::Int(1)),
            ])),
            Tag::Compound(compound(vec![
                ("slot", Tag::String("input".into())),
                ("index", Tag::Int(2)),
            ])),
        ]);
        let mut nbt = Compound::new();
        nbt.insert(KEY_SLOT_LOCKS.into(), duplicate);
        let mut runtime = Runtime::default();
        load_slots(&nbt, &mut runtime, &host);
        assert_eq!(runtime.slot_locks.len(), 1);
        assert_eq!(runtime.slot_locks[0].0, "input");
        assert_eq!(runtime.slot_locks[0].1.slot_index(), 2);

        for invalid in [
            // index < -1
            Tag::List(vec![Tag::Compound(compound(vec![
                ("slot", Tag::String("a".into())),
                ("index", Tag::Int(-2)),
            ]))]),
            // item desconhecido
            Tag::List(vec![Tag::Compound(compound(vec![
                ("slot", Tag::String("a".into())),
                (
                    "item",
                    Tag::Compound(compound(vec![(
                        "id",
                        Tag::String("minecraft:unknown".into()),
                    )])),
                ),
            ]))]),
            // item nao-compound
            Tag::List(vec![Tag::Compound(compound(vec![
                ("slot", Tag::String("a".into())),
                ("item", Tag::Int(1)),
            ]))]),
            // entrada nao-compound
            Tag::List(vec![Tag::Int(1)]),
        ] {
            let mut nbt = Compound::new();
            nbt.insert(KEY_SLOT_LOCKS.into(), invalid);
            let mut runtime = Runtime::default();
            load_slots(&nbt, &mut runtime, &host);
            assert!(runtime.slot_locks.is_empty());
        }

        // Mapa de tanques/lista de drenados invalidos viram vazios.
        let mut nbt = Compound::new();
        nbt.insert(
            KEY_FLUID_SLOT_TANKS.into(),
            Tag::Compound(compound(vec![("input", Tag::Int(1))])),
        );
        nbt.insert(
            KEY_DRAINED_FLUID_SLOTS.into(),
            Tag::List(vec![Tag::String("ok".into()), Tag::Int(2)]),
        );
        let mut runtime = Runtime::default();
        runtime.fluid_slot_tanks = vec![("old".into(), "old".into())];
        runtime.drained_fluid_slots = vec!["old".into()];
        load_slots(&nbt, &mut runtime, &host);
        assert!(runtime.fluid_slot_tanks.is_empty());
        assert!(runtime.drained_fluid_slots.is_empty());

        // MenuLayout invalido mantem o layout default/atual; ausente/nao-compound
        // tambem preserva o layout atual do runtime (Java: `.orElse(owner.menuLayout)`).
        let mut custom = crate::menu::layout_for(None);
        custom.width = 301;
        custom.height = 250;
        custom.texture = Some("infinity_nexus_multiblock:textures/gui/custom.png".into());
        for layout_tag in [
            Some(Tag::Compound(compound(vec![("width", Tag::Int(0))]))),
            Some(Tag::Int(1)),
            None,
        ] {
            let mut nbt = Compound::new();
            if let Some(tag) = layout_tag {
                nbt.insert(KEY_MENU_LAYOUT.into(), tag);
            }
            let mut runtime = Runtime::default();
            runtime.menu_layout = custom.clone();
            load_slots(&nbt, &mut runtime, &host);
            assert_eq!(
                encode_menu_layout(&runtime.menu_layout),
                encode_menu_layout(&custom)
            );
        }
        // Runtime novo sem NBT de MenuLayout usa o default (create(null)).
        let mut fresh = Runtime::default();
        load_slots(&Compound::new(), &mut fresh, &host);
        assert_eq!(
            encode_menu_layout(&fresh.menu_layout),
            encode_menu_layout(&crate::menu::layout_for(None))
        );
        // MenuLayout valido substitui o layout atual.
        let mut valid_nbt = Compound::new();
        valid_nbt.insert(
            KEY_MENU_LAYOUT.into(),
            Tag::Compound(compound(vec![("width", Tag::Int(222))])),
        );
        let mut runtime = Runtime::default();
        runtime.menu_layout = custom.clone();
        load_slots(&valid_nbt, &mut runtime, &host);
        assert_eq!(runtime.menu_layout.width, 222);
    }

    #[test]
    fn drained_fluid_slots_dedup_and_slot_lock_empty_air_and_canonical_item() {
        let host = test_host();
        // `DrainedFluidSlots` do Java e' um `Set`: duplicatas saem preservando
        // a ordem da primeira insercao.
        let mut nbt = Compound::new();
        nbt.insert(
            KEY_DRAINED_FLUID_SLOTS.into(),
            Tag::List(vec![
                Tag::String("b".into()),
                Tag::String("a".into()),
                Tag::String("b".into()),
                Tag::String("c".into()),
                Tag::String("a".into()),
            ]),
        );
        let mut runtime = Runtime::default();
        load_slots(&nbt, &mut runtime, &host);
        assert_eq!(runtime.drained_fluid_slots, vec!["b", "a", "c"]);

        // `SlotLock`: `item` vazio (`{}`) e `minecraft:air` viram
        // `ItemStack.EMPTY` (`None`) como no construtor canonico do Java;
        // `count:0` e' invalido no `ItemStack.CODEC` e derruba a lista inteira.
        let mut nbt = Compound::new();
        nbt.insert(
            KEY_SLOT_LOCKS.into(),
            Tag::List(vec![
                Tag::Compound(compound(vec![
                    ("slot", Tag::String("air".into())),
                    ("index", Tag::Int(0)),
                    (
                        "item",
                        Tag::Compound(compound(vec![
                            ("id", Tag::String("minecraft:air".into())),
                            ("count", Tag::Int(1)),
                        ])),
                    ),
                ])),
                Tag::Compound(compound(vec![
                    ("slot", Tag::String("empty_map".into())),
                    ("index", Tag::Int(1)),
                    ("item", Tag::Compound(Compound::new())),
                ])),
                Tag::Compound(compound(vec![
                    ("slot", Tag::String("count5".into())),
                    ("index", Tag::Int(2)),
                    (
                        "item",
                        Tag::Compound(compound(vec![
                            ("id", Tag::String("minecraft:diamond".into())),
                            ("count", Tag::Int(5)),
                        ])),
                    ),
                ])),
            ]),
        );
        let mut runtime = Runtime::default();
        load_slots(&nbt, &mut runtime, &host);
        assert_eq!(runtime.slot_locks.len(), 3);
        assert_eq!(runtime.slot_locks[0].0, "air");
        assert!(runtime.slot_locks[0].1.stack().is_none());
        assert_eq!(runtime.slot_locks[1].0, "empty_map");
        assert!(runtime.slot_locks[1].1.stack().is_none());
        assert_eq!(runtime.slot_locks[2].0, "count5");
        assert_eq!(runtime.slot_locks[2].1.stack().expect("diamond").count(), 1);

        let mut zero_count = Compound::new();
        zero_count.insert(
            KEY_SLOT_LOCKS.into(),
            Tag::List(vec![Tag::Compound(compound(vec![
                ("slot", Tag::String("zero".into())),
                (
                    "item",
                    Tag::Compound(compound(vec![
                        ("id", Tag::String("minecraft:diamond".into())),
                        ("count", Tag::Int(0)),
                    ])),
                ),
            ]))]),
        );
        let mut runtime = Runtime::default();
        load_slots(&zero_count, &mut runtime, &host);
        assert!(runtime.slot_locks.is_empty());

        // SlotLock::new tambem normaliza uma pilha com contagem 0 para None
        // (sem panic); a propria API do SDK impede contar 0, entao a garantia
        // e' exercitada pelo decode acima e pelo construtor com contagem 1.
        let lock = SlotLock::new("slot", 0, None);
        assert!(lock.stack().is_none());
        assert_eq!(lock.key(), "slot");
    }

    #[test]
    fn save_without_storage_keeps_pending_and_removes_stale_keys() {
        let host = test_host();
        let mut runtime = Runtime::default();
        let pending_energy = compound(vec![("energy", Tag::Int(42))]);
        let pending_fluid = compound(vec![("stacks", Tag::List(Vec::new()))]);
        let pending_resource = compound(vec![("Tank0", Tag::Compound(resource_tank("mekanism:oxygen", 5)))]);
        runtime.storage.pending_energy = Some(pending_energy.clone());
        runtime.storage.pending_fluid = Some(pending_fluid.clone());
        runtime
            .storage
            .pending_resources
            .insert("chemical".to_string(), pending_resource.clone());

        let mut nbt = Compound::new();
        nbt.insert("resources".into(), Tag::Compound(Compound::new()));
        nbt.insert("energy".into(), Tag::Compound(Compound::new()));
        nbt.insert("Custom".into(), Tag::Int(7));

        assert!(save_into_nbt(&mut nbt, &runtime, &host));
        assert!(!state::formed(&nbt));
        assert_eq!(state::rotation(&nbt), StructureRotation::None);
        assert_eq!(state::origin(&nbt), [0, 0, 0]);
        assert!(state::members(&nbt).is_empty());
        assert_eq!(
            compound_get(&nbt, KEY_ENERGY),
            Some(&Tag::Compound(pending_energy))
        );
        assert_eq!(
            compound_get(&nbt, KEY_FLUID),
            Some(&Tag::Compound(pending_fluid))
        );
        // Sem `resourceStorages`: `resources` antigo e' removido.
        assert!(compound_get(&nbt, KEY_RESOURCES).is_none());
        match compound_get(&nbt, KEY_PENDING_RESOURCES) {
            Some(Tag::Compound(map)) => {
                assert_eq!(map.len(), 1);
                assert_eq!(compound_get(map, "chemical"), Some(&Tag::Compound(pending_resource)));
            }
            other => panic!("PendingResources: {other:?}"),
        }
        assert_eq!(compound_get(&nbt, "Custom"), Some(&Tag::Int(7)));
        assert!(compound_at(&nbt, KEY_MENU_LAYOUT).is_some());
        assert_eq!(
            compound_get(&nbt, KEY_SLOT_LOCKS),
            Some(&Tag::List(Vec::new()))
        );
        assert_eq!(
            compound_get(&nbt, KEY_FLUID_SLOT_TANKS),
            Some(&Tag::Compound(Compound::new()))
        );
        assert_eq!(
            compound_get(&nbt, KEY_DRAINED_FLUID_SLOTS),
            Some(&Tag::List(Vec::new()))
        );
        // Idempotente.
        assert!(!save_into_nbt(&mut nbt, &runtime, &host));

        // Runtime limpo remove energy/fluid/PendingResources antigos.
        let clean = Runtime::default();
        assert!(save_into_nbt(&mut nbt, &clean, &host));
        for key in [KEY_ENERGY, KEY_FLUID, KEY_RESOURCES, KEY_PENDING_RESOURCES] {
            assert!(compound_get(&nbt, key).is_none(), "'{key}' deveria sair");
        }
        assert!(!save_into_nbt(&mut nbt, &clean, &host));
    }

    #[test]
    fn load_without_definition_keeps_pending_energy_fluid_and_resources() {
        let host = test_host();
        let energy = compound(vec![("energy", Tag::Int(77))]);
        let fluid = compound(vec![("stacks", Tag::List(Vec::new()))]);
        let pending_old = compound(vec![(
            "Tank0",
            Tag::Compound(resource_tank("mekanism:oxygen", 11)),
        )]);
        let pending_new = resource_tank("mekanism:hydrogen", 99);
        let from_resources = compound(vec![("Tank0", Tag::Compound(resource_tank("mekanism:hydrogen", 99)))]);
        let unknown = compound(vec![("Tank0", Tag::Compound(resource_tank("mekanism:magic", 3)))]);
        let mut nbt = Compound::new();
        nbt.insert(KEY_ENERGY.into(), Tag::Compound(energy.clone()));
        nbt.insert(KEY_FLUID.into(), Tag::Compound(fluid.clone()));
        nbt.insert(
            KEY_PENDING_RESOURCES.into(),
            Tag::Compound(compound(vec![("chemical", Tag::Compound(pending_old.clone()))])),
        );
        nbt.insert(
            KEY_RESOURCES.into(),
            Tag::Compound(compound(vec![
                ("chemical", Tag::Compound(from_resources.clone())),
                ("mana", Tag::Compound(unknown.clone())),
                ("bad", Tag::Int(1)),
            ])),
        );

        let mut runtime = Runtime::default();
        load(&nbt, &mut runtime, &host, [0, 0, 0]);
        assert!(runtime.configured.is_none());
        assert!(runtime.storage.energy_storage.is_none());
        assert!(runtime.storage.fluid_handler.is_none());
        assert_eq!(runtime.storage.pending_energy.as_ref(), Some(&energy));
        assert_eq!(runtime.storage.pending_fluid.as_ref(), Some(&fluid));
        assert_eq!(runtime.storage.pending_resources.len(), 2);
        // PendingResources tem precedencia (putIfAbsent).
        assert_eq!(
            runtime.storage.pending_resources.get("chemical"),
            Some(&pending_old)
        );
        assert_eq!(
            runtime.storage.pending_resources.get("mana"),
            Some(&unknown)
        );
        assert!(!runtime.storage.pending_resources.contains_key("bad"));
        assert_ne!(runtime.storage.pending_resources.get("chemical"), Some(&pending_new));
        assert_eq!(
            encode_menu_layout(&runtime.menu_layout),
            encode_menu_layout(&crate::menu::layout_for(None))
        );

        // Energia/fluido invalidos viram ausentes (pending None).
        let mut invalid = Compound::new();
        invalid.insert(KEY_ENERGY.into(), Tag::Int(1));
        invalid.insert(KEY_FLUID.into(), Tag::String("bad".into()));
        let mut runtime = Runtime::default();
        load(&invalid, &mut runtime, &host, [0, 0, 0]);
        assert!(runtime.storage.pending_energy.is_none());
        assert!(runtime.storage.pending_fluid.is_none());

        // Definicao posterior configura storages e aplica os pendentes.
        let definition = test_definition();
        with_registered_definition(&definition, || {
            let host = test_host();
            let mut runtime = Runtime::default();
            let mut nbt = Compound::new();
            nbt.insert(
                "Definition".into(),
                Tag::String(definition.id.as_str().into()),
            );
            nbt.insert(KEY_ENERGY.into(), Tag::Compound(energy.clone()));
            let mut fluid_with_water = Compound::new();
            let water = fluid_resource(&host, "minecraft:water", 120);
            fluid_with_water.insert(
                "stacks".into(),
                Tag::List(vec![Tag::Compound(compound(vec![
                    ("id", Tag::String("minecraft:water".into())),
                    ("amount", Tag::Int(120)),
                ]))]),
            );
            nbt.insert(KEY_FLUID.into(), Tag::Compound(fluid_with_water));
            nbt.insert(
                KEY_PENDING_RESOURCES.into(),
                Tag::Compound(compound(vec![("chemical", Tag::Compound(pending_old.clone()))])),
            );
            load(&nbt, &mut runtime, &host, [0, 0, 0]);
            assert_eq!(runtime.storage.energy_storage().unwrap().amount(), 77);
            assert_eq!(runtime.storage.fluid_handler().unwrap().amount_as_long(0), 120);
            assert_eq!(
                runtime.storage.fluid_handler().unwrap().resource(0),
                Some(water)
            );
            assert_eq!(
                runtime.storage.resource_storage("chemical").unwrap().resource_id(0),
                "mekanism:oxygen"
            );
            assert_eq!(
                runtime.storage.resource_storage("chemical").unwrap().amount(0),
                11
            );
            assert!(runtime.storage.pending_energy.is_none());
            assert!(runtime.storage.pending_fluid.is_none());
        });
    }

    #[test]
    fn load_with_definition_roundtrips_storage_recipe_and_slots() {
        // Slots FLUID/RESOURCE para o `sanitizeFluidSlots` do `configure`
        // (9.23) manter as chaves persistidas de tanque/drenado.
        let mut definition = test_definition();
        definition.item_slots = vec![
            crate::definitions::types::ItemSlot {
                id: "input".to_string(),
                role: ItemSlotRole::Fluid,
                filter: None,
                limit: 64,
                insert_faces: ItemSlotRole::Fluid.default_insert_faces(),
                extract_faces: ItemSlotRole::Fluid.default_extract_faces(),
                position: None,
            },
            crate::definitions::types::ItemSlot {
                id: "chemical:gas".to_string(),
                role: ItemSlotRole::Resource,
                filter: None,
                limit: 64,
                insert_faces: ItemSlotRole::Resource.default_insert_faces(),
                extract_faces: ItemSlotRole::Resource.default_extract_faces(),
                position: None,
            },
        ];
        with_registered_definition(&definition, || {
            let host = test_host();
            let mut source = Runtime::default();
            assert!(state::configure(Some(&host), &mut source, Some(&definition), [0, 0, 0]));
            source.structure_validated = true;
            source.recipe.progress = 17;
            source.recipe.max_progress = 40;
            source.recipe.active_recipe_id = Some("infinity_nexus_multiblock:test_recipe".into());
            source.recipe.active_threads = 2;
            source.recipe.active_energy_total = 900;
            assert_eq!(
                source.storage.energy_storage_mut().unwrap().receive(123),
                123
            );
            let water = fluid_resource(&host, "minecraft:water", 1);
            assert_eq!(
                source
                    .storage
                    .fluid_handler()
                    .unwrap()
                    .insert(&host, 0, Some(&water), 150),
                150
            );
            assert_eq!(
                source
                    .storage
                    .resource_storage("chemical")
                    .unwrap()
                    .insert(0, "mekanism:oxygen", 55, false),
                55
            );
            let lock = SlotLock::new("input", 0, Some(item_stack(&host, "minecraft:diamond", 1)));
            source.slot_locks = vec![(lock.key(), lock.clone())];
            source.fluid_slot_tanks = vec![("input".into(), "tank".into())];
            source.drained_fluid_slots = vec!["chemical:gas".into()];
            let unknown_pending = compound(vec![("Tank0", Tag::Compound(resource_tank("mekanism:magic", 9)))]);
            source
                .storage
                .pending_resources
                .insert("unknownkind".to_string(), unknown_pending);

            let mut nbt = Compound::new();
            nbt.insert(
                "Definition".into(),
                Tag::String(definition.id.as_str().into()),
            );
            state::set_formed(&mut nbt, true);
            state::set_rotation(&mut nbt, StructureRotation::Clockwise90);
            state::set_origin(&mut nbt, [1, 2, 3]);
            state::set_members(&mut nbt, &[[1, 2, 3], [4, 5, 6]]);
            let items = Tag::List(vec![Tag::Compound(compound(vec![("Slot", Tag::Byte(0))]))]);
            nbt.insert("Items".into(), items.clone());
            assert!(save_into_nbt(&mut nbt, &source, &host));
            assert!(!save_into_nbt(&mut nbt, &source, &host));
            // `Definition`/`Items` ficam intocados; motions sao gravadas
            // (`MotionsActive=false`, sem `MotionEntities` com mapa vazio).
            assert_eq!(
                compound_get(&nbt, "Definition"),
                Some(&Tag::String(definition.id.as_str().into()))
            );
            assert_eq!(compound_get(&nbt, "Items"), Some(&items));
            assert_eq!(
                compound_get(&nbt, crate::motion_controller::KEY_MOTIONS_ACTIVE),
                Some(&Tag::Byte(0))
            );
            assert!(compound_get(&nbt, crate::motion_controller::KEY_MOTION_ENTITIES).is_none());

            assert_eq!(
                compound_get(&nbt, KEY_ENERGY),
                Some(&Tag::Compound(compound(vec![("energy", Tag::Int(123))])))
            );
            let fluid_compound = compound_at(&nbt, KEY_FLUID).expect("fluid");
            match compound_get(fluid_compound, "stacks") {
                Some(Tag::List(stacks)) => {
                    assert_eq!(stacks.len(), 1);
                    let Tag::Compound(stack) = &stacks[0] else {
                        panic!("fluid stack compound");
                    };
                    assert_eq!(
                        compound_get(stack, "id"),
                        Some(&Tag::String("minecraft:water".into()))
                    );
                    assert_eq!(compound_get(stack, "amount"), Some(&Tag::Int(150)));
                }
                other => panic!("stacks: {other:?}"),
            }
            let resources = compound_at(&nbt, KEY_RESOURCES).expect("resources");
            let chemical = compound_at(resources, "chemical").expect("chemical");
            match compound_get(chemical, "Tank0") {
                Some(Tag::Compound(tank)) => {
                    assert_eq!(
                        compound_get(tank, "id"),
                        Some(&Tag::String("mekanism:oxygen".into()))
                    );
                    assert_eq!(compound_get(tank, "amount"), Some(&Tag::Int(55)));
                }
                other => panic!("Tank0: {other:?}"),
            }
            match compound_get(&nbt, KEY_PENDING_RESOURCES) {
                Some(Tag::Compound(map)) => {
                    assert_eq!(map.len(), 1);
                    assert!(compound_get(map, "unknownkind").is_some());
                }
                other => panic!("PendingResources: {other:?}"),
            }

            let mut loaded = Runtime::default();
            load(&nbt, &mut loaded, &host, [0, 0, 0]);
            assert!(loaded.configured.is_some());
            assert!(!loaded.structure_validated);
            assert_eq!(loaded.recipe.progress, 17);
            assert_eq!(loaded.recipe.max_progress, 40);
            assert_eq!(
                loaded.recipe.active_recipe_id.as_deref(),
                Some("infinity_nexus_multiblock:test_recipe")
            );
            assert_eq!(loaded.recipe.active_threads, 2);
            assert_eq!(loaded.recipe.active_energy_total, 900);
            assert!(loaded.recipe.active_recipe.is_none());
            assert_eq!(
                encode_menu_layout(&loaded.menu_layout),
                encode_menu_layout(&crate::menu::layout_for(Some(&definition)))
            );
            assert_eq!(loaded.storage.energy_storage().unwrap().amount(), 123);
            assert_eq!(loaded.storage.fluid_handler().unwrap().amount_as_long(0), 150);
            assert_eq!(
                loaded.storage.fluid_handler().unwrap().resource(0),
                Some(water)
            );
            let chemical = loaded.storage.resource_storage("chemical").unwrap();
            assert_eq!(chemical.resource_id(0), "mekanism:oxygen");
            assert_eq!(chemical.amount(0), 55);
            // `configureResourceStorages` remove kinds fora da definicao.
            assert!(loaded.storage.pending_resources.is_empty());
            assert_eq!(loaded.slot_locks.len(), 1);
            assert_eq!(loaded.slot_locks[0].0, "input");
            assert_eq!(loaded.slot_locks[0].1, lock);
            assert_eq!(
                loaded.fluid_slot_tanks,
                vec![("input".to_string(), "tank".to_string())]
            );
            assert_eq!(loaded.drained_fluid_slots, vec!["chemical:gas"]);

            // A estrutura continua no NBT e e' lida pelos helpers de estado.
            assert!(state::formed(&nbt));
            assert_eq!(state::rotation(&nbt), StructureRotation::Clockwise90);
            assert_eq!(state::origin(&nbt), [1, 2, 3]);
            assert_eq!(state::members(&nbt), vec![[1, 2, 3], [4, 5, 6]]);
        });
    }

    #[test]
    fn world_items_enabled_persists_and_loads_without_definition() {
        let host = test_host();
        // NBT com WorldItemsEnabled=false, Formed=true e receita em progresso.
        let mut nbt = Compound::new();
        nbt.insert(
            crate::world_item_controller::KEY_WORLD_ITEMS_ENABLED.into(),
            Tag::Byte(0),
        );
        state::set_formed(&mut nbt, true);
        nbt.insert(
            crate::recipe_state::KEY_PROGRESS.into(),
            Tag::Int(7),
        );
        nbt.insert(
            crate::recipe_state::KEY_MAX_PROGRESS.into(),
            Tag::Int(20),
        );
        let mut runtime = Runtime::default();
        load(&nbt, &mut runtime, &host, [0, 0, 0]);
        assert!(runtime.configured.is_none(), "sem definicao nao configura");
        assert!(!runtime.world_items.is_enabled());
        assert!(runtime.world_items.sync_pending);
        assert!(!runtime.world_items.last_enabled);
        assert!(runtime.world_items.last_synced_stacks.is_empty());
        // No servidor o load limpa clientStacks e copia formed/progresso/max.
        assert!(runtime.world_items.client_stacks.is_empty());
        assert!(runtime.world_items.client_formed);
        assert!(!runtime.world_items.client_processing);
        assert_eq!(runtime.world_items.client_progress(), 7);
        assert_eq!(runtime.world_items.client_previous_progress(), 7);
        assert_eq!(runtime.world_items.client_max_progress(), 20);

        // Save preserva o false e nao reescreve quando nada mudou.
        let mut saved = Compound::new();
        assert!(save_into_nbt(&mut saved, &runtime, &host));
        assert_eq!(
            compound_get(
                &saved,
                crate::world_item_controller::KEY_WORLD_ITEMS_ENABLED
            ),
            Some(&Tag::Byte(0))
        );
        assert!(!save_into_nbt(&mut saved, &runtime, &host));

        // NBT sem a chave carrega default true (getBooleanOr do Java).
        let mut runtime = Runtime::default();
        load(&Compound::new(), &mut runtime, &host, [0, 0, 0]);
        assert!(runtime.world_items.is_enabled());
        assert!(runtime.world_items.sync_pending);
    }

    #[test]
    fn load_pending_resources_precedes_resources_and_is_applied_on_configure() {
        let definition = test_definition();
        with_registered_definition(&definition, || {
            let host = test_host();
            let old = compound(vec![("Tank0", Tag::Compound(resource_tank("mekanism:oxygen", 11)))]);
            let new = compound(vec![("Tank0", Tag::Compound(resource_tank("mekanism:hydrogen", 99)))]);
            let unknown = compound(vec![("Tank0", Tag::Compound(resource_tank("mekanism:magic", 3)))]);
            let mut nbt = Compound::new();
            nbt.insert(
                "Definition".into(),
                Tag::String(definition.id.as_str().into()),
            );
            nbt.insert(
                KEY_PENDING_RESOURCES.into(),
                Tag::Compound(compound(vec![("chemical", Tag::Compound(old))])),
            );
            nbt.insert(
                KEY_RESOURCES.into(),
                Tag::Compound(compound(vec![
                    ("chemical", Tag::Compound(new)),
                    ("mana", Tag::Compound(unknown.clone())),
                ])),
            );
            let mut runtime = Runtime::default();
            load(&nbt, &mut runtime, &host, [0, 0, 0]);
            let chemical = runtime.storage.resource_storage("chemical").unwrap();
            assert_eq!(chemical.resource_id(0), "mekanism:oxygen");
            assert_eq!(chemical.amount(0), 11);
            // `mana` nao e' kind da definicao: `configureResourceStorages` remove.
            assert!(runtime.storage.pending_resources.is_empty());
            let _ = unknown;
            // Sem energy/fluid no NBT: storages configurados zerados e sem pendentes.
            assert_eq!(runtime.storage.energy_storage().unwrap().amount(), 0);
            assert_eq!(runtime.storage.fluid_handler().unwrap().amount_as_long(0), 0);
            assert!(runtime.storage.pending_energy.is_none());
            assert!(runtime.storage.pending_fluid.is_none());
        });
    }

    #[test]
    fn canonical_update_tag_adds_missing_slot_fields_and_preserves_existing() {
        let source = Compound::new();
        let mut tag = Compound::new();
        canonicalize_update_tag(&source, &mut tag);
        assert_eq!(
            compound_at(&tag, KEY_MENU_LAYOUT).map(encode_menu_layout_from_nbt),
            Some(encode_menu_layout(&crate::menu::layout_for(None)))
        );
        assert_eq!(compound_get(&tag, KEY_SLOT_LOCKS), Some(&Tag::List(Vec::new())));
        assert_eq!(
            compound_get(&tag, KEY_FLUID_SLOT_TANKS),
            Some(&Tag::Compound(Compound::new()))
        );
        assert_eq!(
            compound_get(&tag, KEY_DRAINED_FLUID_SLOTS),
            Some(&Tag::List(Vec::new()))
        );
        assert_eq!(
            compound_get(
                &tag,
                crate::world_item_controller::KEY_WORLD_ITEMS_ENABLED
            ),
            Some(&Tag::Byte(1)),
            "worldItems().save escreve o default true"
        );
        assert_eq!(
            compound_get(&tag, crate::motion_controller::KEY_MOTIONS_ACTIVE),
            Some(&Tag::Byte(0)),
            "motions().save escreve o default false"
        );
        assert!(
            compound_get(&tag, crate::motion_controller::KEY_MOTION_ENTITIES).is_none(),
            "MotionEntities vazio e' omitido"
        );

        // Campos existentes (ja sincronizados pelo tick) ficam intactos.
        let mut source = Compound::new();
        source.insert(KEY_MENU_LAYOUT.into(), Tag::Compound(compound(vec![("width", Tag::Int(300))])));
        source.insert(KEY_SLOT_LOCKS.into(), Tag::List(vec![Tag::Compound(Compound::new())]));
        source.insert(
            KEY_FLUID_SLOT_TANKS.into(),
            Tag::Compound(compound(vec![("0", Tag::String("tank".into()))])),
        );
        source.insert(
            KEY_DRAINED_FLUID_SLOTS.into(),
            Tag::List(vec![Tag::String("0".into())]),
        );
        source.insert(
            crate::world_item_controller::KEY_WORLD_ITEMS_ENABLED.into(),
            Tag::Byte(0),
        );
        source.insert(
            crate::motion_controller::KEY_MOTIONS_ACTIVE.into(),
            Tag::Byte(1),
        );
        source.insert(
            crate::motion_controller::KEY_MOTION_ENTITIES.into(),
            Tag::Compound(compound(vec![(
                "spin",
                Tag::String("01020304-0506-0708-090a-0b0c0d0e0f10".into()),
            )])),
        );
        let mut tag = source.clone();
        canonicalize_update_tag(&source, &mut tag);
        assert_eq!(tag, source);
        assert_eq!(
            compound_get(&tag, crate::motion_controller::KEY_MOTIONS_ACTIVE),
            Some(&Tag::Byte(1))
        );
    }

    #[test]
    fn java_saved_nbt_fixture_loads_and_saves_canonically() {
        let mut definition = test_definition();
        // Slots FLUID/RESOURCE para o `sanitizeFluidSlots` do `configure`
        // manter as chaves persistidas de tanque/drenado.
        definition.item_slots = vec![
            crate::definitions::types::ItemSlot {
                id: "input".to_string(),
                role: ItemSlotRole::Fluid,
                filter: None,
                limit: 64,
                insert_faces: ItemSlotRole::Fluid.default_insert_faces(),
                extract_faces: ItemSlotRole::Fluid.default_extract_faces(),
                position: None,
            },
            crate::definitions::types::ItemSlot {
                id: "chemical:gas".to_string(),
                role: ItemSlotRole::Resource,
                filter: None,
                limit: 64,
                insert_faces: ItemSlotRole::Resource.default_insert_faces(),
                extract_faces: ItemSlotRole::Resource.default_extract_faces(),
                position: None,
            },
        ];
        with_registered_definition(&definition, || {
            let host = test_host();
            let uuid = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10u128;
            let item_uuid = crate::motion_controller::format_uuid(uuid);
            let mut nbt = Compound::new();
            nbt.insert(
                "Definition".into(),
                Tag::String(definition.id.as_str().into()),
            );
            nbt.insert("Formed".into(), Tag::Byte(1));
            nbt.insert("Rotation".into(), Tag::String("180".into()));
            nbt.insert("Origin".into(), Tag::IntArray(vec![10, 64, -5]));
            nbt.insert(
                "Members".into(),
                Tag::List(vec![
                    Tag::IntArray(vec![1, 2, 3]),
                    Tag::IntArray(vec![4, 5, 6]),
                ]),
            );
            nbt.insert(recipe_state::KEY_PROGRESS.into(), Tag::Int(12));
            nbt.insert(recipe_state::KEY_MAX_PROGRESS.into(), Tag::Int(30));
            nbt.insert(
                recipe_state::KEY_RECIPE.into(),
                Tag::String("infinity_nexus_multiblock:test_recipe".into()),
            );
            nbt.insert(
                recipe_state::KEY_ACTIVE_ENTITIES.into(),
                Tag::List(Vec::new()),
            );
            nbt.insert(
                recipe_state::KEY_UPGRADES.into(),
                Tag::Compound(compound(vec![
                    (recipe_state::KEY_THREADS, Tag::Int(2)),
                    (recipe_state::KEY_ENERGY_TOTAL, Tag::Long(900)),
                ])),
            );
            nbt.insert(
                crate::motion_controller::KEY_MOTIONS_ACTIVE.into(),
                Tag::Byte(1),
            );
            nbt.insert(
                crate::motion_controller::KEY_MOTION_ENTITIES.into(),
                Tag::Compound(compound(vec![(
                    "spin",
                    Tag::String(item_uuid.as_str().into()),
                )])),
            );
            nbt.insert(
                crate::world_item_controller::KEY_WORLD_ITEMS_ENABLED.into(),
                Tag::Byte(0),
            );
            nbt.insert(
                KEY_MENU_LAYOUT.into(),
                Tag::Compound(compound(vec![("width", Tag::Int(200))])),
            );
            nbt.insert(
                KEY_SLOT_LOCKS.into(),
                Tag::List(vec![Tag::Compound(compound(vec![
                    ("slot", Tag::String("input".into())),
                    ("index", Tag::Int(0)),
                    (
                        "item",
                        Tag::Compound(compound(vec![
                            ("id", Tag::String("minecraft:diamond".into())),
                            ("count", Tag::Int(1)),
                        ])),
                    ),
                ]))]),
            );
            nbt.insert(
                KEY_FLUID_SLOT_TANKS.into(),
                Tag::Compound(compound(vec![("input", Tag::String("tank".into()))])),
            );
            nbt.insert(
                KEY_DRAINED_FLUID_SLOTS.into(),
                Tag::List(vec![Tag::String("chemical:gas".into())]),
            );
            let items = Tag::List(vec![Tag::Compound(compound(vec![(
                "Slot",
                Tag::Byte(0),
            )]))]);
            nbt.insert("Items".into(), items.clone());
            nbt.insert(
                KEY_ENERGY.into(),
                Tag::Compound(compound(vec![("energy", Tag::Int(123))])),
            );
            nbt.insert(
                KEY_FLUID.into(),
                Tag::Compound(compound(vec![(
                    "stacks",
                    Tag::List(vec![Tag::Compound(compound(vec![
                        ("id", Tag::String("minecraft:water".into())),
                        ("amount", Tag::Int(150)),
                    ]))]),
                )])),
            );
            nbt.insert(
                KEY_RESOURCES.into(),
                Tag::Compound(compound(vec![(
                    "chemical",
                    Tag::Compound(compound(vec![(
                        "Tank0",
                        Tag::Compound(resource_tank("mekanism:oxygen", 55)),
                    )])),
                )])),
            );

            let mut runtime = Runtime::default();
            load(&nbt, &mut runtime, &host, [0, 0, 0]);
            assert!(runtime.configured.is_some());
            assert!(state::formed(&nbt));
            assert_eq!(state::rotation(&nbt), StructureRotation::Clockwise180);
            assert_eq!(state::origin(&nbt), [10, 64, -5]);
            assert_eq!(state::members(&nbt), vec![[1, 2, 3], [4, 5, 6]]);
            assert_eq!(runtime.recipe.progress, 12);
            assert_eq!(runtime.recipe.max_progress, 30);
            assert_eq!(
                runtime.recipe.active_recipe_id.as_deref(),
                Some("infinity_nexus_multiblock:test_recipe")
            );
            assert_eq!(runtime.recipe.active_threads, 2);
            assert_eq!(runtime.recipe.active_energy_total, 900);
            assert!(runtime.motions.is_active());
            assert_eq!(
                runtime.motions.motion_entities(),
                &[("spin".to_string(), uuid)]
            );
            assert!(!runtime.world_items.is_enabled());
            // Com definicao, `menuLayout = MultiblockMenuLayout.create(definition)`
            // sobrescreve o layout salvo no NBT.
            assert_eq!(
                encode_menu_layout(&runtime.menu_layout),
                encode_menu_layout(&crate::menu::layout_for(Some(&definition)))
            );
            assert_eq!(runtime.slot_locks.len(), 1);
            assert_eq!(runtime.slot_locks[0].0, "input");
            assert_eq!(runtime.slot_locks[0].1.slot_index(), 0);
            assert_eq!(
                runtime.slot_locks[0].1.stack().expect("diamond").count(),
                1
            );
            assert_eq!(
                runtime.fluid_slot_tanks,
                vec![("input".to_string(), "tank".to_string())]
            );
            assert_eq!(runtime.drained_fluid_slots, vec!["chemical:gas"]);
            assert_eq!(runtime.storage.energy_storage().unwrap().amount(), 123);
            assert_eq!(
                runtime.storage.fluid_handler().unwrap().amount_as_long(0),
                150
            );
            assert_eq!(
                runtime.storage.resource_storage("chemical").unwrap().amount(0),
                55
            );

            // Save canonico sobre o fixture Java: mesmos tipos/valores e
            // idempotente depois da primeira normalizacao.
            let mut saved = nbt.clone();
            let _ = save_into_nbt(&mut saved, &runtime, &host);
            assert!(!save_into_nbt(&mut saved, &runtime, &host));
            assert_eq!(
                compound_get(&saved, "Rotation"),
                Some(&Tag::String("180".into()))
            );
            assert_eq!(
                compound_get(&saved, "Origin"),
                Some(&Tag::IntArray(vec![10, 64, -5]))
            );
            assert_eq!(
                compound_get(&saved, "Members"),
                Some(&Tag::List(vec![
                    Tag::IntArray(vec![1, 2, 3]),
                    Tag::IntArray(vec![4, 5, 6])
                ]))
            );
            assert_eq!(
                compound_get(&saved, crate::motion_controller::KEY_MOTIONS_ACTIVE),
                Some(&Tag::Byte(1))
            );
            match compound_get(&saved, crate::motion_controller::KEY_MOTION_ENTITIES) {
                Some(Tag::Compound(map)) => assert_eq!(
                    compound_get(map, "spin"),
                    Some(&Tag::String(item_uuid.as_str().into()))
                ),
                other => panic!("MotionEntities: {other:?}"),
            }
            assert_eq!(
                compound_get(&saved, crate::world_item_controller::KEY_WORLD_ITEMS_ENABLED),
                Some(&Tag::Byte(0))
            );
            assert_eq!(compound_get(&saved, "Items"), Some(&items));
            assert_eq!(
                compound_get(&saved, "Definition"),
                compound_get(&nbt, "Definition")
            );
            assert_eq!(
                compound_at(&saved, KEY_MENU_LAYOUT).map(encode_menu_layout_from_nbt),
                Some(encode_menu_layout(&runtime.menu_layout))
            );
            assert_eq!(
                compound_get(&saved, recipe_state::KEY_ACTIVE_ENTITIES),
                Some(&Tag::List(Vec::new()))
            );
        });
    }

    #[test]
    fn corrupt_and_legacy_fields_are_tolerated_and_canonicalized_on_save() {
        let host = test_host();
        let runtime = Runtime::default();

        // Rotacao legada maiuscula, Origin em compound e Members com entrada
        // invalida (lista inteira invalida -> vazia).
        let mut nbt = Compound::new();
        nbt.insert("Formed".into(), Tag::Byte(1));
        nbt.insert("Rotation".into(), Tag::String("CLOCKWISE_90".into()));
        nbt.insert(
            "Origin".into(),
            Tag::Compound(compound(vec![
                ("x", Tag::Int(4)),
                ("y", Tag::Int(5)),
                ("z", Tag::Int(6)),
            ])),
        );
        nbt.insert(
            "Members".into(),
            Tag::List(vec![Tag::IntArray(vec![1, 2, 3]), Tag::Int(9)]),
        );
        assert_eq!(state::rotation(&nbt), StructureRotation::Clockwise90);
        assert_eq!(state::origin(&nbt), [4, 5, 6]);
        assert!(state::members(&nbt).is_empty());
        assert!(save_into_nbt(&mut nbt, &runtime, &host));
        assert_eq!(
            compound_get(&nbt, "Rotation"),
            Some(&Tag::String("clockwise_90".into()))
        );
        assert_eq!(
            compound_get(&nbt, "Origin"),
            Some(&Tag::IntArray(vec![4, 5, 6]))
        );
        assert_eq!(compound_get(&nbt, "Members"), Some(&Tag::List(Vec::new())));
        assert_eq!(
            compound_get(&nbt, crate::motion_controller::KEY_MOTIONS_ACTIVE),
            Some(&Tag::Byte(0))
        );
        assert_eq!(
            compound_get(&nbt, crate::world_item_controller::KEY_WORLD_ITEMS_ENABLED),
            Some(&Tag::Byte(1))
        );
        assert_eq!(compound_get(&nbt, KEY_SLOT_LOCKS), Some(&Tag::List(Vec::new())));
        assert!(!save_into_nbt(&mut nbt, &runtime, &host));

        // Rotation "180" e' canonica e nao muda no save.
        let mut nbt = Compound::new();
        nbt.insert("Rotation".into(), Tag::String("180".into()));
        let _ = save_into_nbt(&mut nbt, &runtime, &host);
        assert_eq!(
            compound_get(&nbt, "Rotation"),
            Some(&Tag::String("180".into()))
        );
        assert_eq!(state::rotation(&nbt), StructureRotation::Clockwise180);
        assert!(!save_into_nbt(&mut nbt, &runtime, &host));

        // Rotation invalida (tipo errado ou nome desconhecido) vira "none".
        for bad in [Tag::Int(2), Tag::String("bogus".into())] {
            let mut nbt = Compound::new();
            nbt.insert("Rotation".into(), bad);
            assert_eq!(state::rotation(&nbt), StructureRotation::None);
            let _ = save_into_nbt(&mut nbt, &runtime, &host);
            assert_eq!(
                compound_get(&nbt, "Rotation"),
                Some(&Tag::String("none".into()))
            );
            assert!(!save_into_nbt(&mut nbt, &runtime, &host));
        }

        // Members em forma de lista de 3 numeros (aceita pelo codec do Java)
        // e' regravada como IntArray.
        let mut nbt = Compound::new();
        nbt.insert(
            "Members".into(),
            Tag::List(vec![Tag::List(vec![
                Tag::Int(7),
                Tag::Int(8),
                Tag::Int(9),
            ])]),
        );
        assert_eq!(state::members(&nbt), vec![[7, 8, 9]]);
        let _ = save_into_nbt(&mut nbt, &runtime, &host);
        assert_eq!(
            compound_get(&nbt, "Members"),
            Some(&Tag::List(vec![Tag::IntArray(vec![7, 8, 9])]))
        );
        assert!(!save_into_nbt(&mut nbt, &runtime, &host));

        // Members ausente cria lista vazia canonica.
        let mut nbt = Compound::new();
        let _ = save_into_nbt(&mut nbt, &runtime, &host);
        assert_eq!(compound_get(&nbt, "Members"), Some(&Tag::List(Vec::new())));
        assert!(!save_into_nbt(&mut nbt, &runtime, &host));

        // Origin legado e' regravado IntArray mesmo com valor logico igual.
        let mut origin_legacy = Compound::new();
        origin_legacy.insert(
            "Origin".into(),
            Tag::Compound(compound(vec![
                ("x", Tag::Int(1)),
                ("y", Tag::Int(2)),
                ("z", Tag::Int(3)),
            ])),
        );
        assert!(state::set_origin(&mut origin_legacy, [1, 2, 3]));
        assert_eq!(
            compound_get(&origin_legacy, "Origin"),
            Some(&Tag::IntArray(vec![1, 2, 3]))
        );
        assert!(!state::set_origin(&mut origin_legacy, [1, 2, 3]));
    }

    fn encode_menu_layout_from_nbt(compound: &Compound) -> Compound {
        // O `canonicalize_update_tag` escreve o layout ja codificado; para
        // comparar com o esperado basta clonar o compound.
        compound.clone()
    }

    fn wire_test_layout() -> MultiblockMenuLayout {
        let mut layout = crate::menu::layout_for(None);
        layout.texture = Some("infinity_nexus_multiblock:textures/gui/custom.png".into());
        layout.width = 220;
        layout.height = 190;
        layout.texture_width = 512;
        layout.texture_height = 300;
        layout.player_inventory_x = 12;
        layout.player_inventory_y = 96;
        layout.inventory_slot_count = 27;
        layout.elements.push(GuiElement::new(
            GuiElementType::Text,
            10,
            20,
            40,
            10,
            "hello",
            "slot_a",
            "energy",
            0xFF112233u32 as i32,
            false,
            GuiDirection::Down,
            3,
            5,
        ));
        layout.elements.push(GuiElement::new(
            GuiElementType::Entity,
            30,
            40,
            72,
            54,
            "",
            "",
            "",
            GuiElement::default_color(GuiElementType::Entity),
            true,
            GuiDirection::Up,
            -1,
            -1,
        ));
        layout.slots.push(SlotPlacement {
            id: "filtered_item".into(),
            index: 53,
            x: 150,
            y: 30,
            limit: 16,
            role: ItemSlotRole::Input,
            filter: Some(ItemFilter::Item {
                id: "minecraft:diamond".into(),
                key: None,
            }),
        });
        layout.slots.push(SlotPlacement {
            id: "filtered_tag".into(),
            index: 52,
            x: 132,
            y: 30,
            limit: 64,
            role: ItemSlotRole::Output,
            filter: Some(ItemFilter::Tag {
                id: "minecraft:planks".into(),
                key: None,
            }),
        });
        layout
    }

    #[test]
    fn menu_layout_wire_roundtrips_compound_codec() {
        let host = test_host();
        let layout = wire_test_layout();
        let bytes = encode_menu_layout_wire(&layout).expect("layout cabe no menu_extra_data");
        assert!(bytes.starts_with(MENU_LAYOUT_WIRE_MAGIC));
        assert!(bytes.len() <= MENU_EXTRA_DATA_LIMIT);
        let decoded = decode_menu_layout_wire(&bytes, &host).expect("payload valido");
        assert_eq!(decoded.width, 220);
        assert_eq!(decoded.height, 190);
        assert_eq!(
            decoded.texture.as_deref(),
            Some("infinity_nexus_multiblock:textures/gui/custom.png")
        );
        assert_eq!(decoded.texture_width, 512);
        assert_eq!(decoded.texture_height, 300);
        assert_eq!(decoded.player_inventory_x, 12);
        assert_eq!(decoded.player_inventory_y, 96);
        assert_eq!(decoded.inventory_slot_count, 27);
        assert_eq!(decoded.elements.len(), layout.elements.len());
        let text = decoded
            .elements
            .iter()
            .find(|element| element.kind == GuiElementType::Text)
            .expect("elemento de texto");
        assert_eq!(text.text, "hello");
        assert_eq!(text.slot, "slot_a");
        assert_eq!(text.capability, "energy");
        assert!(!text.shadow);
        assert_eq!(text.direction, GuiDirection::Down);
        assert_eq!((text.u, text.v), (3, 5));
        let item_slot = decoded
            .slots
            .iter()
            .find(|slot| slot.id == "filtered_item")
            .expect("slot com filtro de item");
        assert_eq!(item_slot.limit, 16);
        assert_eq!(item_slot.role, ItemSlotRole::Input);
        match item_slot.filter.as_ref() {
            Some(ItemFilter::Item { id, key }) => {
                assert_eq!(id, "minecraft:diamond");
                assert!(key.is_some(), "filtro resolve o ItemKey no host");
            }
            other => panic!("filtro inesperado: {other:?}"),
        }
        let tag_slot = decoded
            .slots
            .iter()
            .find(|slot| slot.id == "filtered_tag")
            .expect("slot com filtro de tag");
        assert_eq!(tag_slot.role, ItemSlotRole::Output);
        match tag_slot.filter.as_ref() {
            Some(ItemFilter::Tag { id, .. }) => assert_eq!(id, "minecraft:planks"),
            other => panic!("filtro inesperado: {other:?}"),
        }
        assert_eq!(
            encode_menu_layout(&decoded),
            encode_menu_layout(&layout)
        );

        // Layout padrao (maioria dos campos default) tambem faz roundtrip.
        let default = crate::menu::layout_for(None);
        let default_bytes = encode_menu_layout_wire(&default).expect("layout padrao");
        let default_decoded = decode_menu_layout_wire(&default_bytes, &host).expect("valido");
        assert_eq!(
            encode_menu_layout(&default_decoded),
            encode_menu_layout(&default)
        );
    }

    #[test]
    fn menu_layout_wire_rejects_corrupt_or_unknown_data() {
        let host = test_host();
        let layout = crate::menu::layout_for(None);
        let bytes = encode_menu_layout_wire(&layout).expect("layout padrao");

        assert!(decode_menu_layout_wire(&[], &host)
            .expect_err("vazio")
            .contains("signature"));
        let mut wrong_magic = bytes.clone();
        wrong_magic[0] = b'X';
        assert!(decode_menu_layout_wire(&wrong_magic, &host)
            .expect_err("assinatura")
            .contains("signature"));
        assert!(decode_menu_layout_wire(&bytes[..bytes.len() - 1], &host)
            .expect_err("truncado")
            .contains("truncated"));
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(decode_menu_layout_wire(&trailing, &host)
            .expect_err("bytes extras")
            .contains("trailing"));
        let mut unknown_tag = MENU_LAYOUT_WIRE_MAGIC.to_vec();
        unknown_tag.push(99);
        assert!(decode_menu_layout_wire(&unknown_tag, &host)
            .expect_err("tag desconhecido")
            .contains("unknown layout wire tag"));

        // Payload estruturalmente valido mas com filtro de item que o host nao
        // conhece: a validacao do codec (`decode_menu_layout`) rejeita.
        let mut bad_filter = layout.clone();
        bad_filter.slots.push(SlotPlacement {
            id: "missing".into(),
            index: 7,
            x: 8,
            y: 8,
            limit: 64,
            role: ItemSlotRole::Input,
            filter: Some(ItemFilter::Item {
                id: "minecraft:not_an_item".into(),
                key: None,
            }),
        });
        let bad_bytes = encode_menu_layout_wire(&bad_filter).expect("serializa");
        assert!(decode_menu_layout_wire(&bad_bytes, &host)
            .expect_err("item desconhecido")
            .contains("Unknown item"));
    }

    #[test]
    fn menu_layout_wire_respects_extra_data_size_limit() {
        let mut huge = crate::menu::layout_for(None);
        for index in 0..1000 {
            huge.elements.push(GuiElement::new(
                GuiElementType::Text,
                index,
                index,
                16,
                16,
                "texto longo para passar do limite de 32 KiB",
                "",
                "",
                GuiElement::default_color(GuiElementType::Text),
                true,
                GuiDirection::Up,
                -1,
                -1,
            ));
        }
        let error = encode_menu_layout_wire(&huge).expect_err("excede 32 KiB");
        assert!(error.contains("exceeds 32768"), "erro inesperado: {error}");
    }
}
