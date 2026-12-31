//! Layout de menu do controlador (NeoForge: `MultiblockMenuLayout`).
//!
//! O layout e derivado da definicao: `create_default` monta a grade padrao de
//! slots e barras; `create_custom` usa os elementos de `gui.elements`.

use super::types::{
    EnergyCapability, FluidTank, GuiDirection, GuiElement, GuiElementType, ItemFilter, ItemSlot,
    ItemSlotRole, MultiblockDefinition, MultiblockGui, ResourceTankInfo, SlotPosition,
    BOOSTER_BUTTON_SIZE, DEFAULT_ENERGY_COLOR, DEFAULT_PROGRESS_COLOR, DEFAULT_TEXT_COLOR,
    ENTITY_CELL_SIZE, INFO_BUTTON_SIZE, RESOURCE_LIST_CELL_SIZE,
};

pub const DEFAULT_TEXTURE: &str = "infinity_nexus_multiblock:textures/gui/gui_base.png";

const SLOT_SIZE: i32 = 18;
const DEFAULT_WIDTH: i32 = 176;
const DEFAULT_HEIGHT: i32 = 166;
const DEFAULT_SLOT_Y: i32 = 17;
const DEFAULT_PLAYER_INVENTORY_X: i32 = 8;
const DEFAULT_PLAYER_INVENTORY_Y: i32 = 84;
const PLAYER_INVENTORY_WIDTH: i32 = 162;
const PLAYER_INVENTORY_HEIGHT: i32 = 76;

#[derive(Clone, Debug)]
pub struct SlotPlacement {
    pub id: String,
    pub index: i32,
    pub x: i32,
    pub y: i32,
    pub limit: i32,
    pub role: ItemSlotRole,
    pub filter: Option<ItemFilter>,
}

#[derive(Clone, Debug)]
pub struct MultiblockMenuLayout {
    pub texture: Option<String>,
    pub width: i32,
    pub height: i32,
    pub texture_width: i32,
    pub texture_height: i32,
    pub elements: Vec<GuiElement>,
    pub slots: Vec<SlotPlacement>,
    pub player_inventory_x: i32,
    pub player_inventory_y: i32,
    pub inventory_slot_count: i32,
}

/// `MultiblockAddons.get(kind) != null` do `MultiblockMenuLayout`: o kind
/// precisa de um `MultiblockResourceType` registrado.
fn resource_addons_installed(kind: &str) -> bool {
    crate::addons::MultiblockAddons::has(kind)
}

impl MultiblockMenuLayout {
    pub fn create(definition: Option<&MultiblockDefinition>) -> Result<Self, String> {
        let Some(definition) = definition else {
            return Ok(Self::create_default(None));
        };
        if let Some(gui) = &definition.gui {
            if !gui.elements.is_empty() {
                return Self::create_custom(definition, gui);
            }
        }
        Ok(Self::create_default(Some(definition)))
    }

    fn create_default(definition: Option<&MultiblockDefinition>) -> Self {
        let configured_rows = definition.map(|d| d.inventory_rows).unwrap_or(3);
        let item_slots: &[ItemSlot] = definition.map(|d| d.item_slots.as_slice()).unwrap_or(&[]);
        let slot_count = if item_slots.is_empty() {
            configured_rows * 9
        } else {
            item_slots.len() as i32
        };
        let has_energy = definition.and_then(|d| d.energy.as_ref()).is_some();
        let tanks: &[FluidTank] = definition.map(|d| d.fluid_tanks.as_slice()).unwrap_or(&[]);
        let mut resource_tanks: Vec<(&str, &ResourceTankInfo)> = Vec::new();
        if let Some(definition) = definition {
            for kind in definition.resource_kinds() {
                for tank in definition.resource_tanks(kind) {
                    resource_tanks.push((kind, tank));
                }
            }
        }
        let has_progress = definition.map(|d| d.mtype.is_recipe()).unwrap_or(false);
        let has_boosters = definition.map(|d| !d.upgrades.is_empty()).unwrap_or(false);
        let bar_count = (if has_energy { 1 } else { 0 })
            + tanks.len() as i32
            + resource_tanks.len() as i32;
        let reserved_rail = bar_count > 0 || has_progress;
        let columns = if reserved_rail { 8 } else { 9 };

        let mut elements = Vec::new();
        elements.push(GuiElement::title(8, 4, "", DEFAULT_TEXT_COLOR, false));

        let bar_rows = ((bar_count + 2) / 3).max(1);
        let bar_height = ((54 - (bar_rows - 1) * 4) / bar_rows).max(8);
        let mut bar_index = 0;
        if has_energy {
            let energy_id = definition
                .and_then(|d| d.energy.as_ref())
                .map(|energy: &EnergyCapability| energy.id.clone())
                .unwrap_or_default();
            elements.push(GuiElement::energy_bar(
                bar_x(bar_index),
                bar_y(bar_index, bar_height),
                8,
                bar_height,
                energy_id,
                GuiDirection::Up,
                DEFAULT_ENERGY_COLOR,
            ));
            bar_index += 1;
        }
        for tank in tanks {
            elements.push(GuiElement::fluid_bar(
                bar_x(bar_index),
                bar_y(bar_index, bar_height),
                8,
                bar_height,
                tank.id.clone(),
            ));
            bar_index += 1;
        }
        for (kind, tank) in &resource_tanks {
            elements.push(GuiElement::resource_bar(
                bar_x(bar_index),
                bar_y(bar_index, bar_height),
                8,
                bar_height,
                *kind,
                tank.id.clone(),
            ));
            bar_index += 1;
        }
        if has_progress {
            elements.push(GuiElement::progress_bar(
                bar_x(bar_index),
                bar_y(bar_index, bar_height),
                8,
                bar_height,
                GuiDirection::Up,
                DEFAULT_PROGRESS_COLOR,
            ));
        }
        let info_button_x = if has_boosters {
            DEFAULT_WIDTH - BOOSTER_BUTTON_SIZE - INFO_BUTTON_SIZE - 9
        } else {
            DEFAULT_WIDTH - INFO_BUTTON_SIZE - 7
        };
        elements.push(GuiElement::info_button(
            info_button_x,
            4,
            INFO_BUTTON_SIZE,
            INFO_BUTTON_SIZE,
            "I",
        ));
        if has_boosters {
            elements.push(GuiElement::booster_button(
                DEFAULT_WIDTH - BOOSTER_BUTTON_SIZE - 8,
                4,
                BOOSTER_BUTTON_SIZE,
                BOOSTER_BUTTON_SIZE,
                "B",
            ));
        }

        let mut placements = Vec::new();
        let mut used_positions: Vec<SlotPosition> = Vec::new();
        let mut max_slot_bottom = DEFAULT_SLOT_Y;
        for index in 0..slot_count {
            let item_slot = item_slots.get(index as usize);
            let position = item_slot.and_then(|slot| slot.position);
            let placed = match position {
                Some(position) if fits_default_slot(position) => position,
                _ => next_auto_slot(columns, &used_positions),
            };
            let x = placed.x;
            let y = placed.y;
            used_positions.push(placed);
            max_slot_bottom = max_slot_bottom.max(y + SLOT_SIZE);
            let slot_id = item_slot.map(|slot| slot.id.clone()).unwrap_or_default();
            let limit = item_slot.map(|slot| slot.limit.min(64)).unwrap_or(64);
            let role = item_slot.map(|slot| slot.role).unwrap_or(ItemSlotRole::Input);
            let filter = item_slot.and_then(|slot| slot.filter.clone());
            elements.push(GuiElement::slot(slot_id.clone(), x, y));
            placements.push(SlotPlacement {
                id: slot_id,
                index,
                x,
                y,
                limit,
                role,
                filter,
            });
        }

        let player_y = DEFAULT_PLAYER_INVENTORY_Y.max(max_slot_bottom + 13);
        let height = DEFAULT_HEIGHT.max(player_y + 82);
        elements.push(GuiElement::player_inventory(
            DEFAULT_PLAYER_INVENTORY_X,
            player_y,
            "",
        ));
        let texture = if height == DEFAULT_HEIGHT {
            Some(DEFAULT_TEXTURE.to_string())
        } else {
            None
        };

        Self {
            texture,
            width: DEFAULT_WIDTH,
            height,
            texture_width: 256,
            texture_height: 256,
            elements,
            slots: placements,
            player_inventory_x: DEFAULT_PLAYER_INVENTORY_X,
            player_inventory_y: player_y,
            inventory_slot_count: slot_count,
        }
    }

    fn create_custom(definition: &MultiblockDefinition, gui: &MultiblockGui) -> Result<Self, String> {
        let item_slots = &definition.item_slots;
        let uses_slot_elements = gui
            .elements
            .iter()
            .any(|element| element.kind == GuiElementType::Slot);
        if item_slots.is_empty() && uses_slot_elements {
            return Err("Custom gui elements with slot entries require item_slots".to_string());
        }

        let mut index_by_id = std::collections::BTreeMap::new();
        for (index, slot) in item_slots.iter().enumerate() {
            index_by_id.insert(slot.id.clone(), index);
        }

        let uses_slot_positions = item_slots.iter().any(|slot| slot.position.is_some());
        if uses_slot_elements && uses_slot_positions {
            return Err(
                "Define slot positions in item_slots x/y or gui slot elements, not both".to_string(),
            );
        }

        let mut elements: Vec<GuiElement> = Vec::new();
        let mut placements: Vec<SlotPlacement> = Vec::new();
        let mut placed_slots: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut player_inventory: Option<&GuiElement> = None;

        if !uses_slot_elements {
            for (index, item_slot) in item_slots.iter().enumerate() {
                let Some(position) = item_slot.position else {
                    continue;
                };
                let element = GuiElement::slot(item_slot.id.clone(), position.x, position.y);
                require_inside(
                    &element,
                    gui.width,
                    gui.height,
                    SLOT_SIZE,
                    SLOT_SIZE,
                )?;
                elements.push(element);
                placements.push(create_placement(
                    item_slot,
                    index as i32,
                    position.x,
                    position.y,
                ));
                placed_slots.insert(item_slot.id.clone());
            }
        }

        for element in &gui.elements {
            match element.kind {
                GuiElementType::Slot => {
                    if element.slot.trim().is_empty() {
                        return Err("Slot elements need a slot id".to_string());
                    }
                    let Some(&index) = index_by_id.get(&element.slot) else {
                        return Err(format!("Unknown item slot id in gui: {}", element.slot));
                    };
                    if !placed_slots.insert(element.slot.clone()) {
                        return Err(format!(
                            "Duplicate slot element for item slot: {}",
                            element.slot
                        ));
                    }
                    require_inside(element, gui.width, gui.height, SLOT_SIZE, SLOT_SIZE)?;
                    let item_slot = &item_slots[index];
                    elements.push(element.clone());
                    placements.push(create_placement(
                        item_slot,
                        index as i32,
                        element.x,
                        element.y,
                    ));
                }
                GuiElementType::PlayerInventory => {
                    if player_inventory.is_some() {
                        return Err(
                            "gui can only contain one player_inventory element".to_string()
                        );
                    }
                    require_inside(
                        element,
                        gui.width,
                        gui.height,
                        PLAYER_INVENTORY_WIDTH,
                        PLAYER_INVENTORY_HEIGHT,
                    )?;
                    player_inventory = Some(element);
                    elements.push(element.clone());
                }
                GuiElementType::EnergyBar => {
                    let Some(energy) = definition.energy.as_ref() else {
                        return Err(
                            "gui has an energy_bar but the multiblock has no energy capability"
                                .to_string(),
                        );
                    };
                    if element.capability.trim().is_empty() || element.capability != energy.id {
                        return Err(format!(
                            "Unknown energy capability in gui: {}",
                            element.capability
                        ));
                    }
                    require_bar_inside(element, gui.width, gui.height)?;
                    elements.push(element.clone());
                }
                GuiElementType::FluidBar => {
                    let known_tank = definition
                        .fluid_tanks
                        .iter()
                        .any(|tank| tank.id == element.capability);
                    if element.capability.trim().is_empty() || !known_tank {
                        return Err(format!(
                            "Unknown fluid tank id in gui: {}",
                            element.capability
                        ));
                    }
                    require_bar_inside(element, gui.width, gui.height)?;
                    elements.push(element.clone());
                }
                GuiElementType::ResourceBar => {
                    if !resource_addons_installed(&element.capability) {
                        return Err(format!(
                            "Unknown resource kind in gui: {}",
                            element.capability
                        ));
                    }
                    let known_tank = definition
                        .resource_tanks(&element.capability)
                        .iter()
                        .any(|tank| tank.id == element.slot);
                    if element.slot.trim().is_empty() || !known_tank {
                        return Err(format!(
                            "Unknown resource tank id in gui: {}",
                            element.slot
                        ));
                    }
                    require_bar_inside(element, gui.width, gui.height)?;
                    elements.push(element.clone());
                }
                GuiElementType::ResourceList => {
                    if !resource_addons_installed(&element.capability) {
                        return Err(format!(
                            "Unknown resource kind in gui: {}",
                            element.capability
                        ));
                    }
                    require_resource_list_element(element, gui.width, gui.height)?;
                    elements.push(element.clone());
                }
                GuiElementType::ProgressBar | GuiElementType::Arrow => {
                    if !definition.mtype.is_recipe() {
                        return Err(format!(
                            "gui has a {} but the multiblock is not a recipe multiblock",
                            element.kind.serialized_name()
                        ));
                    }
                    require_bar_inside(element, gui.width, gui.height)?;
                    elements.push(element.clone());
                }
                GuiElementType::Entity => {
                    if !definition.mtype.is_recipe() {
                        return Err(
                            "gui has an entity element but the multiblock is not a recipe multiblock"
                                .to_string(),
                        );
                    }
                    require_entity_element(element, gui.width, gui.height)?;
                    elements.push(element.clone());
                }
                GuiElementType::BoosterButton => {
                    if definition.upgrades.is_empty() {
                        return Err(
                            "gui has a booster_button but the multiblock has no upgrades"
                                .to_string(),
                        );
                    }
                    require_sized_element(element, gui.width, gui.height)?;
                    elements.push(element.clone());
                }
                GuiElementType::InfoButton => {
                    require_sized_element(element, gui.width, gui.height)?;
                    elements.push(element.clone());
                }
                GuiElementType::Title | GuiElementType::Text => elements.push(element.clone()),
            }
        }

        let Some(player_inventory) = player_inventory else {
            return Err("Custom gui elements require a player_inventory element".to_string());
        };

        let mut texture = gui.texture.clone();
        if texture.is_none() && gui.width == DEFAULT_WIDTH && gui.height == DEFAULT_HEIGHT {
            texture = Some(DEFAULT_TEXTURE.to_string());
        }
        let mut player_x = player_inventory.x;
        let mut player_y = player_inventory.y;
        if texture.as_deref() == Some(DEFAULT_TEXTURE)
            && gui.width >= DEFAULT_WIDTH
            && gui.height >= DEFAULT_HEIGHT
        {
            player_x = DEFAULT_PLAYER_INVENTORY_X;
            player_y = DEFAULT_PLAYER_INVENTORY_Y;
        }

        Ok(Self {
            texture,
            width: gui.width,
            height: gui.height,
            texture_width: gui.texture_width,
            texture_height: gui.texture_height,
            elements,
            slots: placements,
            player_inventory_x: player_x,
            player_inventory_y: player_y,
            inventory_slot_count: item_slots.len() as i32,
        })
    }
}

fn fits_default_slot(position: SlotPosition) -> bool {
    position.x >= 0
        && position.y >= 0
        && position.x + SLOT_SIZE <= DEFAULT_WIDTH
        && position.y + SLOT_SIZE <= DEFAULT_HEIGHT
}

fn next_auto_slot(columns: i32, used_positions: &[SlotPosition]) -> SlotPosition {
    let mut row = 0;
    loop {
        for column in 0..columns {
            let x = 8 + column * SLOT_SIZE;
            let y = DEFAULT_SLOT_Y + row * SLOT_SIZE;
            let candidate = SlotPosition { x, y };
            if !overlaps_any(candidate, used_positions) {
                return candidate;
            }
        }
        row += 1;
    }
}

fn overlaps_any(candidate: SlotPosition, used_positions: &[SlotPosition]) -> bool {
    used_positions.iter().any(|used| {
        candidate.x < used.x + SLOT_SIZE
            && candidate.x + SLOT_SIZE > used.x
            && candidate.y < used.y + SLOT_SIZE
            && candidate.y + SLOT_SIZE > used.y
    })
}

fn bar_x(index: i32) -> i32 {
    DEFAULT_WIDTH - 15 - (index % 3) * 8
}

fn bar_y(index: i32, bar_height: i32) -> i32 {
    16 + (index / 3) * (bar_height + 4)
}

fn create_placement(slot: &ItemSlot, index: i32, x: i32, y: i32) -> SlotPlacement {
    SlotPlacement {
        id: slot.id.clone(),
        index,
        x,
        y,
        limit: slot.limit.min(64),
        role: slot.role,
        filter: slot.filter.clone(),
    }
}

fn require_bar_inside(element: &GuiElement, width: i32, height: i32) -> Result<(), String> {
    if element.width <= 0 || element.height <= 0 {
        return Err("gui bar elements need positive width and height".to_string());
    }
    require_inside(element, width, height, element.width, element.height)
}

fn require_resource_list_element(
    element: &GuiElement,
    width: i32,
    height: i32,
) -> Result<(), String> {
    if element.width < RESOURCE_LIST_CELL_SIZE
        || element.height < RESOURCE_LIST_CELL_SIZE
        || element.width % RESOURCE_LIST_CELL_SIZE != 0
        || element.height % RESOURCE_LIST_CELL_SIZE != 0
    {
        return Err(format!(
            "gui resource_list elements need width and height as multiples of {RESOURCE_LIST_CELL_SIZE} (minimum {RESOURCE_LIST_CELL_SIZE})"
        ));
    }
    require_inside(element, width, height, element.width, element.height)
}

fn require_sized_element(element: &GuiElement, width: i32, height: i32) -> Result<(), String> {
    if element.width <= 0 || element.height <= 0 {
        return Err(format!(
            "gui {} elements need positive width and height",
            element.kind.serialized_name()
        ));
    }
    require_inside(element, width, height, element.width, element.height)
}

fn require_entity_element(element: &GuiElement, width: i32, height: i32) -> Result<(), String> {
    if element.width < ENTITY_CELL_SIZE
        || element.height < ENTITY_CELL_SIZE
        || element.width % ENTITY_CELL_SIZE != 0
        || element.height % ENTITY_CELL_SIZE != 0
    {
        return Err(format!(
            "gui entity elements need width and height as multiples of {ENTITY_CELL_SIZE} (minimum {ENTITY_CELL_SIZE})"
        ));
    }
    require_inside(element, width, height, element.width, element.height)
}

fn require_inside(
    element: &GuiElement,
    width: i32,
    height: i32,
    element_width: i32,
    element_height: i32,
) -> Result<(), String> {
    if element.x < 0
        || element.y < 0
        || element.x + element_width > width
        || element.y + element_height > height
    {
        return Err(format!(
            "gui element {} at {},{} exceeds gui bounds {}x{}",
            element.kind.serialized_name(),
            element.x,
            element.y,
            width,
            height
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::serde_json::{json, Value};
    use mod_api::Identifier;

    use crate::definitions::parse::{decode_and_create, RegistrySnapshot};

    fn parse_definition(id: &str, value: Value) -> MultiblockDefinition {
        let Value::Object(raw) = value else {
            panic!("definition must be a JSON object");
        };
        let identifier = Identifier::parse(id).expect("valid id");
        let snapshot = RegistrySnapshot {
            blocks: ["minecraft:stone".to_string()].into_iter().collect(),
            block_properties: Default::default(),
            items: Default::default(),
        };
        decode_and_create(&identifier, &raw, &snapshot).expect("valid definition")
    }

    /// `MultiblockGameTests.MaquinaTesteLayoutTest` (fallback 176x166,
    /// player_inventory, slot count and bounds, element bounds).
    #[test]
    fn fallback_layout_matches_maquina_teste_game_test() {
        let definition = parse_definition(
            "infinity_nexus_multiblock:maquina_teste",
            json!({
                "schema_version": 2,
                "id": "infinity_nexus_multiblock:maquina_teste",
                "type": "storage",
                "pattern": {"anchor": "C", "layers": [["C"]], "matchers": {}},
                "item_slots": [
                    {"id": "slot_0", "role": "input"},
                    {"id": "slot_1", "role": "output"}
                ]
            }),
        );
        let layout = MultiblockMenuLayout::create(Some(&definition)).expect("layout");
        assert!(layout
            .elements
            .iter()
            .any(|element| element.kind == GuiElementType::PlayerInventory));
        assert_eq!((layout.width, layout.height), (176, 166));
        assert_eq!(layout.slots.len(), definition.item_slots.len());
        for slot in &layout.slots {
            assert!(
                slot.x >= 0
                    && slot.y >= 0
                    && slot.x + SLOT_SIZE <= layout.width
                    && slot.y + SLOT_SIZE <= layout.height,
                "slot {} outside {}x{}",
                slot.id,
                layout.width,
                layout.height
            );
        }
        for element in &layout.elements {
            if element.width <= 0 || element.height <= 0 {
                continue;
            }
            assert!(
                element.x >= 0
                    && element.y >= 0
                    && element.x + element.width <= layout.width
                    && element.y + element.height <= layout.height,
                "element {} outside {}x{}",
                element.kind.serialized_name(),
                layout.width,
                layout.height
            );
        }
    }

    /// Java `assertEarlySlotPositions`: explicit item_slots coordinates are
    /// honored by the fallback layout.
    #[test]
    fn fallback_layout_uses_explicit_early_slot_positions() {
        let definition = parse_definition(
            "infinity_nexus_multiblock:early_slot_positions_test",
            json!({
                "schema_version": 2,
                "id": "infinity_nexus_multiblock:early_slot_positions_test",
                "type": "storage",
                "pattern": {"anchor": "C", "layers": [["C"]], "matchers": {}},
                "item_slots": [
                    {"id": "slot_0", "role": "input", "x": 14, "y": 14},
                    {"id": "slot_1", "role": "input", "x": 14, "y": 34},
                    {"id": "slot_2", "role": "output", "x": 80, "y": 24}
                ]
            }),
        );
        let layout = MultiblockMenuLayout::create(Some(&definition)).expect("layout");
        let expected = [(14, 14), (14, 34), (80, 24)];
        assert_eq!(layout.slots.len(), expected.len());
        for (index, (x, y)) in expected.into_iter().enumerate() {
            assert_eq!(
                (layout.slots[index].x, layout.slots[index].y),
                (x, y),
                "slot {}",
                layout.slots[index].id
            );
        }
    }

    /// Java `assertFluidOnlyGui`: custom GUI with only a fluid bar and player
    /// inventory has zero item slots and exposes a fluid bar element.
    #[test]
    fn fluid_only_custom_gui_has_zero_slots_and_fluid_bar() {
        let definition = parse_definition(
            "infinity_nexus_multiblock:fluid_only_gui_test",
            json!({
                "schema_version": 2,
                "id": "infinity_nexus_multiblock:fluid_only_gui_test",
                "type": "storage",
                "pattern": {"anchor": "C", "layers": [["C"]], "matchers": {}},
                "capabilities": {
                    "fluids": [
                        {"id": "water_tank", "capacity": 1000, "max_receive": 1000, "max_extract": 0}
                    ]
                },
                "gui": {
                    "width": 176,
                    "height": 166,
                    "texture_width": 256,
                    "texture_height": 256,
                    "elements": [
                        {"type": "player_inventory", "x": 8, "y": 84},
                        {
                            "type": "fluid_bar",
                            "x": 160,
                            "y": 5,
                            "width": 3,
                            "height": 64,
                            "capability": "water_tank"
                        }
                    ]
                }
            }),
        );
        let layout = MultiblockMenuLayout::create(Some(&definition)).expect("layout");
        assert!(layout.slots.is_empty());
        assert!(layout
            .elements
            .iter()
            .any(|element| element.kind == GuiElementType::FluidBar));
        assert!(layout
            .elements
            .iter()
            .any(|element| element.kind == GuiElementType::PlayerInventory));
    }
}
