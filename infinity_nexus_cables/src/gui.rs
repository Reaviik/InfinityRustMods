//! GUI de configuracao dos cabos (`CableConfigScreen` do mod Java).

use std::sync::{Mutex, OnceLock};

use infinity_nexus_core::utils::resolve_item_key;
use mod_api::client::widgets::{Button, Outcome, TextField, WidgetId, Widgets};
use mod_api::{
    BlockClick, ClientHost, Compound, DrawContext, Flow, Host, Identifier, ItemStack, PayloadId, RegisterRuntimeSpritesEvent, Registrar, RuntimeSprite, ServerHost, Tag,
    Text, TextureAtlas,
};

use crate::cable;
use crate::config::{
    AIR, AgeGroup, ChannelMode, Comparator, DIRECTION_NAMES, Distribution, ENTITY_CATEGORY_ALL,
    ENTITY_CATEGORY_ITEM, ENTITY_CATEGORY_MOB, ENTITY_CATEGORY_PLAYER, ENTITY_CATEGORY_XP,
    FaceConfig, FluidTemplate, ItemTemplate, MobGroup, SignalMode, Transform,
};
use crate::content::{self, CableTier, CableType, MOD_ID};

const GUI_WIDTH: f32 = 176.0;
const GUI_HEIGHT: f32 = 166.0;
const GRID_LEFT: f32 = 8.0;
const GRID_TOP: f32 = 9.0;
const GRID_PITCH: f32 = 20.0;
const BUTTON_SIZE: f32 = 18.0;
const FIELD_LEFT: f32 = 71.0;
const FIELD_WIDTH: f32 = 96.0;
const FIELD_GAP: f32 = 2.0;
const AMOUNT_FIELD_WIDTH: f32 = (FIELD_WIDTH - 3.0 * FIELD_GAP) / 4.0;
const FIELD_HEIGHT: f32 = 18.0;
const SLOT_SIZE: f32 = 18.0;
const INVENTORY_LEFT: f32 = 7.0;
const INVENTORY_TOP: f32 = 83.0;
const INVENTORY_COLUMNS: i32 = 9;
const INVENTORY_ROWS: i32 = 4;
const HOTBAR_OFFSET: f32 = 4.0;
const TAB_HEIGHT: f32 = 14.0;
const PAGINATION_TOP: f32 = GRID_TOP + 3.0 * GRID_PITCH;
const PAGINATION_HEIGHT: f32 = 12.0;
const FACE_BUTTON_LEFT: f32 = 162.0;
const FACE_BUTTON_TOP: f32 = -10.0;
const FACE_BUTTON_WIDTH: f32 = 8.0;
const FACE_BUTTON_HEIGHT: f32 = 9.0;
const PANEL_COLUMNS: usize = 4;
const PANEL_GAP: f32 = 2.0;
const PANEL_WIDTH: f32 = 82.0;
const PANEL_GAP_OUT: f32 = 4.0;
const PANEL_VISIBLE_ROWS: usize = 7;
const PANEL_BG: u32 = 0xDD10151C;
const PANEL_LINE: u32 = 0xFF2A3340;
const PIN_SIZE: f32 = 3.0;
const TEXT_COLOR: u32 = 0xFFE0E0E0;
const ERROR_TEXT_COLOR: u32 = 0xFFFF5555;
const SLOT_BORDER: u32 = 0xFF373737;
const SLOT_FILL: u32 = 0xFF494949;
const SLOT_HOVER: u32 = 0x40FFFFFF;
const SLOT_READY_BORDER: u32 = 0xFF55FF55;
const HIGHLIGHT_BORDER: u32 = 0xFF55AA55;
const DISABLED_OVERLAY: u32 = 0x99000000;
const TAG_SAVE_DELAY_MS: u64 = 300;
const MAX_FILTER_ENTRIES: usize = 256;
const MAX_SLOTS_LEN: usize = 128;
const SPRITE: &str = "infinity_nexus_cables:gui/cables_gui";
const GUI_PNG: &[u8] = include_bytes!("../assets/infinity_nexus_cables/textures/gui/cables_gui.png");
const SAVE_ID: &str = "infinity_nexus_cables:save_face_config";

static SCREEN: Mutex<Option<ScreenState>> = Mutex::new(None);
static SAVE_TOKEN: OnceLock<ToServerToken> = OnceLock::new();

type ToServerToken = mod_api::ToServer<SaveFaceConfig>;

#[derive(Debug, PartialEq, mod_api::PayloadCodec)]
struct SaveFaceConfig {
    x: i32,
    y: i32,
    z: i32,
    face: i32,
    nbt: Vec<u8>,
}

pub fn gui_sprites() -> Vec<RuntimeSprite> {
    vec![RuntimeSprite {
        atlas: TextureAtlas::Gui,
        id: Identifier::parse(SPRITE).expect("valid GUI sprite id"),
        png: GUI_PNG.to_vec(),
    }]
}

pub fn register(r: &mut dyn Registrar) {
    let mut event = r.payload_handlers();
    let mut registrar = event.registrar("1");
    let token = registrar.play_to_server_typed::<SaveFaceConfig>(
        PayloadId(SAVE_ID.into()),
        |value, context| {
            let Ok(player) = context.player() else {
                return Ok(());
            };
            let Ok(host) = context.server_host() else {
                return Ok(());
            };
            let _ = apply_save(host, player, &value);
            Ok(())
        },
    );
    let _ = SAVE_TOKEN.set(token);
}

pub fn register_runtime_sprites(event: &mut RegisterRuntimeSpritesEvent<'_>) {
    event.sprites.extend(gui_sprites());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Item,
    Fluid,
    Energy,
    Redstone,
    Gas,
    Entity,
}

impl Page {
    fn name(self) -> &'static str {
        match self {
            Page::Item => "item",
            Page::Fluid => "fluid",
            Page::Energy => "energy",
            Page::Redstone => "redstone",
            Page::Gas => "gas",
            Page::Entity => "entity",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Page::Item => "Item",
            Page::Fluid => "Fluid",
            Page::Energy => "Energy",
            Page::Redstone => "Redstone",
            Page::Gas => "Gas",
            Page::Entity => "Entity",
        }
    }

    fn channel(self) -> &'static str {
        self.name()
    }
}

fn pages_for(kind: CableType) -> Vec<Page> {
    match kind {
        CableType::Item => vec![Page::Item],
        CableType::Fluid => vec![Page::Fluid],
        CableType::Energy => vec![Page::Energy],
        CableType::Redstone => vec![Page::Redstone],
        CableType::Gas => vec![Page::Gas],
        CableType::Entity => vec![Page::Entity],
        CableType::Universal => vec![
            Page::Item,
            Page::Fluid,
            Page::Energy,
            Page::Redstone,
            Page::Gas,
            Page::Entity,
        ],
    }
}

fn can_show_filter(page: Page) -> bool {
    matches!(page, Page::Item | Page::Fluid | Page::Gas | Page::Entity)
}

fn filter_slot_visible(page: Page) -> bool {
    matches!(page, Page::Item | Page::Fluid)
}

#[derive(Clone, Copy, Debug)]
enum NumTarget {
    Max,
    KeepHere,
    KeepAmount,
}

#[derive(Clone, Copy, Debug)]
enum FieldKey {
    Tag,
    Slots,
    Amount(NumTarget),
}

#[derive(Default)]
struct WidgetRefs {
    fields: Vec<(WidgetId, FieldKey)>,
    prev: Option<WidgetId>,
    next: Option<WidgetId>,
}

#[derive(Clone, Copy, Default)]
struct Layout {
    left: f32,
    top: f32,
    panel_left: f32,
    list_y: f32,
    inv_y: f32,
    mode: [f32; 4],
    signal: [f32; 4],
    dist: [f32; 4],
    filter_toggle: [f32; 4],
    filter_match: [f32; 4],
    nbt: [f32; 4],
    durability: [f32; 4],
    categories: [[f32; 4]; 4],
    mob: [f32; 4],
    age: [f32; 4],
    comparator: [f32; 4],
    transform: [f32; 4],
    face: [f32; 4],
    filter_slot: [f32; 4],
    filter_pin: [f32; 4],
    panel: [f32; 4],
}

impl Layout {
    fn compute(size: [f32; 2], filter_open: bool) -> Self {
        let panel_width = if filter_open {
            PANEL_WIDTH + PANEL_GAP_OUT
        } else {
            0.0
        };
        let left = ((size[0] - GUI_WIDTH + panel_width) / 2.0).floor();
        let top = ((size[1] - GUI_HEIGHT) / 2.0).floor();
        let rect = |col: f32, row: f32| -> [f32; 4] {
            [
                left + GRID_LEFT + col * GRID_PITCH,
                top + GRID_TOP + row * GRID_PITCH,
                BUTTON_SIZE,
                BUTTON_SIZE,
            ]
        };
        let slot_x = left + FIELD_LEFT;
        let slot_y = top + GRID_TOP + 2.0 * GRID_PITCH;
        let redstone_x = left + FIELD_LEFT + SLOT_SIZE + 4.0;
        let redstone_y = top + GRID_TOP + 2.0 * GRID_PITCH;
        Self {
            left,
            top,
            panel_left: left - PANEL_WIDTH - PANEL_GAP_OUT,
            list_y: top + GRID_TOP,
            inv_y: top + INVENTORY_TOP,
            mode: rect(0.0, 0.0),
            signal: rect(0.0, 1.0),
            dist: rect(0.0, 2.0),
            filter_toggle: rect(1.0, 1.0),
            filter_match: rect(1.0, 2.0),
            nbt: rect(2.0, 0.0),
            durability: rect(2.0, 1.0),
            categories: [rect(0.0, 2.0), rect(1.0, 2.0), rect(2.0, 2.0), rect(3.0, 2.0)],
            mob: rect(2.0, 0.0),
            age: rect(2.0, 1.0),
            comparator: [redstone_x, redstone_y, BUTTON_SIZE, BUTTON_SIZE],
            transform: [
                redstone_x + GRID_PITCH,
                redstone_y,
                BUTTON_SIZE,
                BUTTON_SIZE,
            ],
            face: [
                left + FACE_BUTTON_LEFT,
                top + FACE_BUTTON_TOP,
                FACE_BUTTON_WIDTH,
                FACE_BUTTON_HEIGHT,
            ],
            filter_slot: [slot_x, slot_y, SLOT_SIZE, SLOT_SIZE],
            filter_pin: [
                slot_x + SLOT_SIZE - PIN_SIZE,
                slot_y,
                PIN_SIZE,
                PIN_SIZE,
            ],
            panel: [
                left - PANEL_WIDTH - PANEL_GAP_OUT,
                top - TAB_HEIGHT,
                PANEL_WIDTH,
                TAB_HEIGHT + GUI_HEIGHT,
            ],
        }
    }
}

struct ScreenState {
    pos: [i32; 3],
    dimension: String,
    cable_type: CableType,
    tier: CableTier,
    face: usize,
    configs: [FaceConfig; 6],
    config: FaceConfig,
    pages: Vec<Page>,
    page: usize,
    filter_open: bool,
    filter_scroll: usize,
    pending_filter: Option<ItemStack>,
    widgets: Widgets,
    refs: WidgetRefs,
    layout: Layout,
    size: [f32; 2],
    initialized: bool,
    dirty: u8,
    save_at: Option<u64>,
    tag_error: bool,
    slots_error: bool,
    close_requested: bool,
}

impl ScreenState {
    fn current_page(&self) -> Page {
        self.pages[self.page]
    }
}

pub fn try_open(host: &mut dyn ClientHost, click: &BlockClick, stack: Option<&ItemStack>) -> bool {
    if host.modifiers().shift() {
        return false;
    }
    {
        let host_ref: &dyn Host = host;
        if let Some(stack) = stack {
            let id = stack.item().id(host_ref);
            if id == content::WRENCH || id == content::FACADE {
                return false;
            }
        }
    }
    let _ = {
        let host_ref: &dyn Host = host;
        let Some(level) = host.level(click.dimension.key().id()) else {
            return false;
        };
        let Some(state) = level.block_state(host_ref, click.pos) else {
            return false;
        };
        let Some(block_id) = cable::state_block_id(host_ref, state) else {
            return false;
        };
        let Some(cable_type) = cable::cable_type_of(&block_id) else {
            return false;
        };
        let Some(tier) = cable::cable_tier_of(&block_id) else {
            return false;
        };
        let Some(entity) = host.block_entity(level, click.pos) else {
            return false;
        };
        let Some(data) = entity.data(host_ref) else {
            return false;
        };
        let configs: [FaceConfig; 6] = std::array::from_fn(|i| FaceConfig::from_saved(&data, i));
        let hit_face = cable::face_index(click.hit.face);
        let face = match cable::resolve_connected_face(host_ref, state, click.pos, &click.hit) {
            Some(face) => face,
            None if configs[hit_face].is_disabled() => hit_face,
            None => return false,
        };
        if !configs[face].is_disabled() {
            let neighbor = cable::offset(click.pos, cable::OFFSETS[face]);
            if let Some(neighbor_state) = level.block_state(host_ref, neighbor) {
                if let Some(neighbor_id) = cable::state_block_id(host_ref, neighbor_state) {
                    if cable::cable_type_of(&neighbor_id).is_some() {
                        return false;
                    }
                }
            }
        }
        let pages = pages_for(cable_type);
        let config = configs[face].clone();
        let mut state = ScreenState {
            pos: click.pos,
            dimension: click.dimension.key().id().to_string(),
            cable_type,
            tier,
            face,
            configs,
            config,
            pages,
            page: 0,
            filter_open: false,
            filter_scroll: 0,
            pending_filter: None,
            widgets: Widgets::new(),
            refs: WidgetRefs::default(),
            layout: Layout::compute([320.0, 240.0], false),
            size: [0.0, 0.0],
            initialized: false,
            dirty: 0,
            save_at: None,
            tag_error: false,
            slots_error: false,
            close_requested: false,
        };
        state.relayout([320.0, 240.0]);
        state.rebuild_widgets();
        if !host.mod_screen_open(MOD_ID) {
            return false;
        }
        match SCREEN.lock() {
            Ok(mut guard) => {
                *guard = Some(state);
                return true;
            }
            Err(_) => {
                host.mod_screen_close(MOD_ID);
                return false;
            }
        };
    };
}

fn apply_save(host: &mut dyn ServerHost, player: mod_api::PlayerRef, value: &SaveFaceConfig) -> Option<()> {
    let face = usize::try_from(value.face).ok()?;
    if face >= 6 {
        return None;
    }
    let (tag, used) = Tag::from_network_bytes(&value.nbt, None).ok()?;
    if used != value.nbt.len() {
        return None;
    }
    let Tag::Compound(compound) = tag else {
        return None;
    };
    let face_name = match compound.get(&"face".into()) {
        Some(Tag::String(name)) => name.to_string_lossy(),
        _ => return None,
    };
    if face_name != DIRECTION_NAMES[face].to_ascii_uppercase() {
        return None;
    }
    let config = FaceConfig::from_compound(&compound, face);
    if config.face != face || player.is_spectator(&*host).unwrap_or(true) {
        return None;
    }
    let pos = [value.x, value.y, value.z];
    if !player.may_interact(&*host, pos).unwrap_or(false) {
        return None;
    }
    let position = player.entity().position(&*host)?;
    let dx = position[0] - pos[0] as f64;
    let dy = position[1] - pos[1] as f64;
    let dz = position[2] - pos[2] as f64;
    if dx * dx + dy * dy + dz * dz > 100.0 {
        return None;
    }
    let level = player.level(&*host)?;
    let state = level.block_state(&*host, pos)?;
    let block_id = cable::state_block_id(&*host, state)?;
    cable::cable_type_of(&block_id)?;
    let entity = host.block_entity(level, pos)?;
    let mut patch = Compound::new();
    let key = format!("face_{}", DIRECTION_NAMES[face]);
    patch.insert(key.as_str().into(), Tag::Compound(config.to_nbt()));
    let _ = entity.merge_data(host, patch);
    let extract_key = format!("extract_{}", DIRECTION_NAMES[face]);
    let extract_value = if config.has_extract() { "true" } else { "false" };
    host.set_block_property(pos, &extract_key, extract_value);
    Some(())
}

fn mark_dirty(state: &mut ScreenState, host: &dyn ClientHost, immediate: bool) {
    state.configs[state.face] = state.config.clone();
    state.dirty |= 1u8 << state.face;
    state.save_at = if immediate {
        None
    } else {
        Some(host.millis().saturating_add(TAG_SAVE_DELAY_MS))
    };
}

fn flush(host: &mut dyn ClientHost, state: &mut ScreenState) {
    let mut remaining = state.dirty;
    for face in 0..6 {
        if remaining & (1 << face) == 0 {
            continue;
        }
        remaining &= !(1 << face);
        let config = state.configs[face].clone();
        let Ok(bytes) = Tag::Compound(config.to_nbt()).to_network_bytes() else {
            continue;
        };
        let payload = SaveFaceConfig {
            x: state.pos[0],
            y: state.pos[1],
            z: state.pos[2],
            face: face as i32,
            nbt: bytes,
        };
        if let Some(token) = SAVE_TOKEN.get() {
            let _ = token.send(host, &payload);
        }
    }
    state.dirty = 0;
    state.save_at = None;
}

impl ScreenState {
    fn relayout(&mut self, size: [f32; 2]) {
        self.size = size;
        self.layout = Layout::compute(size, self.filter_open);
    }

    fn filter_entries_count(&self) -> usize {
        match self.current_page() {
            Page::Item => self.config.item.filter.items.len(),
            Page::Fluid => self.config.fluid.filter.fluids.len(),
            Page::Gas => self.config.gas.filter.gases.len(),
            Page::Entity => self.config.entity.filter.entities.len(),
            _ => 0,
        }
    }

    fn filter_max_scroll(&self) -> usize {
        let rows = self.filter_entries_count().div_ceil(PANEL_COLUMNS);
        rows.saturating_sub(PANEL_VISIBLE_ROWS)
    }

    fn field_key(&self, id: WidgetId) -> Option<FieldKey> {
        self.refs
            .fields
            .iter()
            .find(|(field, _)| *field == id)
            .map(|(_, key)| *key)
    }

    fn rebuild_widgets(&mut self) {
        self.widgets = Widgets::new();
        self.refs = WidgetRefs::default();
        let l = self.layout;
        let page = self.current_page();

        if matches!(page, Page::Item | Page::Fluid | Page::Gas | Page::Entity) {
            let (value, hint) = match page {
                Page::Gas => {
                    let tag = &self.config.gas.filter.tag;
                    (
                        if tag == AIR {
                            String::new()
                        } else {
                            format!("#{tag}")
                        },
                        "Gas id or #tag (Enter)",
                    )
                }
                Page::Entity => {
                    let tag = &self.config.entity.filter.tag;
                    (
                        if tag == AIR {
                            String::new()
                        } else {
                            format!("#{tag}")
                        },
                        "Entity id or #tag (Enter)",
                    )
                }
                Page::Fluid => (
                    if self.config.fluid.filter.tag == AIR {
                        String::new()
                    } else {
                        self.config.fluid.filter.tag.clone()
                    },
                    "#tag",
                ),
                _ => (
                    if self.config.item.filter.tag == AIR {
                        String::new()
                    } else {
                        self.config.item.filter.tag.clone()
                    },
                    "#tag",
                ),
            };
            let mut field = TextField::new(
                [l.left + FIELD_LEFT, l.top + GRID_TOP, FIELD_WIDTH, FIELD_HEIGHT],
                128,
            );
            field.set_value(&value);
            field.suggestion = if value.is_empty() {
                Some(hint.to_string())
            } else {
                None
            };
            field.message = "Tag filter".into();
            let id = self.widgets.add_text_field(field);
            self.refs.fields.push((id, FieldKey::Tag));
            self.tag_error = false;
        }

        match page {
            Page::Item | Page::Fluid => {
                let (max, here, dest, slots, extract) = if page == Page::Item {
                    (
                        self.config.item.max_amount,
                        self.config.item.keep_here,
                        self.config.item.keep_amount,
                        self.config.item.slots.clone(),
                        self.config.item.mode == ChannelMode::Extract,
                    )
                } else {
                    (
                        self.config.fluid.max_amount,
                        self.config.fluid.keep_here,
                        self.config.fluid.keep_amount,
                        self.config.fluid.slots.clone(),
                        self.config.fluid.mode == ChannelMode::Extract,
                    )
                };
                let y = l.top + GRID_TOP + GRID_PITCH;
                self.add_amount_field(
                    l.left + FIELD_LEFT,
                    y,
                    AMOUNT_FIELD_WIDTH,
                    max,
                    "Size",
                    "Max amount",
                    NumTarget::Max,
                );
                self.add_amount_field(
                    l.left + FIELD_LEFT + AMOUNT_FIELD_WIDTH + FIELD_GAP,
                    y,
                    AMOUNT_FIELD_WIDTH,
                    here,
                    "Here",
                    "Keep here",
                    NumTarget::KeepHere,
                );
                if let Some(field) = self
                    .refs
                    .fields
                    .last()
                    .and_then(|(id, _)| self.widgets.text_field_mut(*id))
                {
                    field.active = extract;
                }
                self.add_amount_field(
                    l.left + FIELD_LEFT + 2.0 * (AMOUNT_FIELD_WIDTH + FIELD_GAP),
                    y,
                    AMOUNT_FIELD_WIDTH,
                    dest,
                    "Dest",
                    "Keep destination",
                    NumTarget::KeepAmount,
                );
                let mut field = TextField::new(
                    [
                        l.left + FIELD_LEFT + 3.0 * (AMOUNT_FIELD_WIDTH + FIELD_GAP),
                        y,
                        AMOUNT_FIELD_WIDTH,
                        FIELD_HEIGHT,
                    ],
                    128,
                );
                field.set_value(&slots);
                field.message = "Slots".into();
                field.text_color = if self.slots_error {
                    ERROR_TEXT_COLOR
                } else {
                    TEXT_COLOR
                };
                let id = self.widgets.add_text_field(field);
                self.refs.fields.push((id, FieldKey::Slots));
                self.slots_error = false;
            }
            Page::Gas => {
                self.add_amount_field(
                    l.left + FIELD_LEFT,
                    l.top + GRID_TOP + GRID_PITCH,
                    FIELD_WIDTH,
                    self.config.gas.max_amount,
                    "Max amount (0 = unlimited)",
                    "Max amount",
                    NumTarget::Max,
                );
            }
            Page::Entity => {
                let y = l.top + GRID_TOP + GRID_PITCH;
                self.add_amount_field(
                    l.left + FIELD_LEFT,
                    y,
                    AMOUNT_FIELD_WIDTH,
                    self.config.entity.max_amount,
                    "Max",
                    "Max amount",
                    NumTarget::Max,
                );
                self.add_amount_field(
                    l.left + FIELD_LEFT + AMOUNT_FIELD_WIDTH + FIELD_GAP + 13.0,
                    y,
                    AMOUNT_FIELD_WIDTH,
                    self.config.entity.keep_here,
                    "Here",
                    "Keep here",
                    NumTarget::KeepHere,
                );
                if let Some(field) = self
                    .refs
                    .fields
                    .last()
                    .and_then(|(id, _)| self.widgets.text_field_mut(*id))
                {
                    field.active = self.config.entity.mode == ChannelMode::Extract;
                }
                self.add_amount_field(
                    l.left + FIELD_LEFT + 3.0 * (AMOUNT_FIELD_WIDTH + FIELD_GAP) + 2.0,
                    y,
                    AMOUNT_FIELD_WIDTH,
                    self.config.entity.keep_amount,
                    "Dest",
                    "Keep destination",
                    NumTarget::KeepAmount,
                );
            }
            Page::Energy => {
                self.add_amount_field(
                    l.left + FIELD_LEFT,
                    l.top + GRID_TOP + GRID_PITCH,
                    FIELD_WIDTH,
                    self.config.energy.max_amount,
                    "Max amount (0 = unlimited)",
                    "Max amount",
                    NumTarget::Max,
                );
            }
            Page::Redstone => {
                self.add_amount_field(
                    l.left + FIELD_LEFT,
                    l.top + GRID_TOP + GRID_PITCH,
                    FIELD_WIDTH,
                    self.config.redstone.max_amount,
                    "Size / value",
                    "Size / value",
                    NumTarget::Max,
                );
            }
        }

        if self.pages.len() > 1 {
            let y = l.top + PAGINATION_TOP + 2.0;
            let prev = Button::new(
                [l.left + FIELD_LEFT, y, BUTTON_SIZE, PAGINATION_HEIGHT],
                Text::literal("<"),
            );
            let next = Button::new(
                [
                    l.left + FIELD_LEFT + FIELD_WIDTH - BUTTON_SIZE,
                    y,
                    BUTTON_SIZE,
                    PAGINATION_HEIGHT,
                ],
                Text::literal(">"),
            );
            self.refs.prev = Some(self.widgets.add_button(prev));
            self.refs.next = Some(self.widgets.add_button(next));
        }
    }

    fn add_amount_field(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        value: i32,
        hint: &str,
        message: &str,
        target: NumTarget,
    ) {
        let mut field = TextField::new([x, y, width, FIELD_HEIGHT], 9);
        field.set_value(&value.to_string());
        field.suggestion = None;
        field.message = message.into();
        let _ = hint;
        let id = self.widgets.add_text_field(field);
        self.refs.fields.push((id, FieldKey::Amount(target)));
    }
}

fn configurable_faces(host: &dyn Host, state: &ScreenState) -> Vec<usize> {
    let Some(level) = host.level(&state.dimension) else {
        return Vec::new();
    };
    let Some(block_state) = level.block_state(host, state.pos) else {
        return Vec::new();
    };
    let mut faces = Vec::new();
    for dir in 0..6 {
        let disabled = state.configs[dir].is_disabled();
        let connected =
            cable::state_property(host, block_state, DIRECTION_NAMES[dir]).as_deref() == Some("true");
        if !connected && !disabled {
            continue;
        }
        if !disabled {
            let neighbor_pos = cable::offset(state.pos, cable::OFFSETS[dir]);
            if let Some(neighbor_state) = level.block_state(host, neighbor_pos) {
                if let Some(neighbor_id) = cable::state_block_id(host, neighbor_state) {
                    if cable::cable_type_of(&neighbor_id).is_some() {
                        continue;
                    }
                }
            }
        }
        faces.push(dir);
    }
    faces
}

fn switch_face(state: &mut ScreenState, host: &dyn ClientHost) {
    let host_ref: &dyn Host = host;
    let faces = configurable_faces(host_ref, state);
    if faces.is_empty() || (faces.len() == 1 && faces[0] == state.face) {
        return;
    }
    let index = faces.iter().position(|f| *f == state.face).unwrap_or(0);
    let target = faces[(index + 1) % faces.len()];
    state.configs[state.face] = state.config.clone();
    if let Some(level) = host.level(&state.dimension) {
        if let Some(entity) = host.block_entity(level, state.pos) {
            if let Some(data) = entity.data(host_ref) {
                for face in 0..6 {
                    if face != state.face && state.dirty & (1 << face) == 0 {
                        state.configs[face] = FaceConfig::from_saved(&data, face);
                    }
                }
            }
        }
    }
    state.configs[state.face] = state.config.clone();
    state.save_at = None;
    state.face = target;
    state.config = state.configs[target].clone();
    state.pending_filter = None;
    state.filter_open = false;
    state.filter_scroll = 0;
    state.tag_error = false;
    state.slots_error = false;
    state.relayout(state.size);
    state.rebuild_widgets();
}

fn switch_page(state: &mut ScreenState, delta: isize) {
    let len = state.pages.len() as isize;
    if len <= 1 {
        return;
    }
    let next = (state.page as isize + delta).rem_euclid(len) as usize;
    state.page = next;
    if state.filter_open && !can_show_filter(state.current_page()) {
        state.filter_open = false;
        state.filter_scroll = 0;
    }
    state.pending_filter = None;
    state.tag_error = false;
    state.slots_error = false;
    state.relayout(state.size);
    state.rebuild_widgets();
}

fn toggle_filter_panel(state: &mut ScreenState) {
    if !can_show_filter(state.current_page()) {
        return;
    }
    state.filter_open = !state.filter_open;
    if state.filter_open {
        state.filter_scroll = state.filter_scroll.min(state.filter_max_scroll());
    }
    state.relayout(state.size);
    state.rebuild_widgets();
}

fn open_filter_panel(state: &mut ScreenState, scroll_to_end: bool) {
    state.filter_open = true;
    if scroll_to_end {
        state.filter_scroll = state.filter_max_scroll();
    }
    state.relayout(state.size);
    state.rebuild_widgets();
}

fn clear_filter(state: &mut ScreenState) {
    state.filter_open = false;
    state.filter_scroll = 0;
}

fn parse_identifier(value: &str, default_namespace: &str) -> Result<Option<String>, ()> {
    let mut trimmed = value.trim();
    if let Some(rest) = trimmed.strip_prefix('#') {
        trimmed = rest.trim();
    }
    if trimmed.is_empty() {
        return Ok(None);
    }
    let id = if trimmed.contains(':') {
        Identifier::parse(trimmed).map_err(|_| ())?
    } else {
        Identifier::from_parts(default_namespace, trimmed).map_err(|_| ())?
    };
    Ok(Some(id.to_string()))
}

fn parse_tag(value: &str) -> Result<Option<String>, ()> {
    parse_identifier(value, "minecraft")
}

fn parse_gas(value: &str) -> Result<Option<String>, ()> {
    parse_identifier(value, "mekanism")
}

fn parse_entity(value: &str) -> Result<Option<String>, ()> {
    parse_identifier(value, "minecraft")
}

fn apply_tag(state: &mut ScreenState, host: &dyn ClientHost, tag: Option<String>) {
    let tag = tag.unwrap_or_else(|| AIR.to_string());
    let non_air = tag != AIR;
    match state.current_page() {
        Page::Item => {
            let filter = &mut state.config.item.filter;
            filter.tag = tag;
            if non_air {
                filter.items.clear();
                filter.enabled = true;
                state.pending_filter = None;
            } else if filter.items.is_empty() {
                filter.enabled = false;
            }
        }
        Page::Fluid => {
            let filter = &mut state.config.fluid.filter;
            filter.tag = tag;
            if non_air {
                filter.fluids.clear();
                filter.enabled = true;
                state.pending_filter = None;
            } else if filter.fluids.is_empty() {
                filter.enabled = false;
            }
        }
        Page::Gas => {
            let filter = &mut state.config.gas.filter;
            filter.tag = tag;
            if non_air {
                filter.gases.clear();
                filter.enabled = true;
            } else if filter.gases.is_empty() {
                filter.enabled = false;
            }
        }
        Page::Entity => {
            let filter = &mut state.config.entity.filter;
            filter.tag = tag;
            if non_air {
                filter.entities.clear();
                filter.enabled = true;
            } else if filter.entities.is_empty() {
                filter.enabled = false;
            }
        }
        _ => {}
    }
    mark_dirty(state, host, false);
}

fn add_gas_entry(state: &mut ScreenState, gas: &str) {
    let filter = &mut state.config.gas.filter;
    if filter.gases.len() < MAX_FILTER_ENTRIES && !filter.gases.iter().any(|g| g == gas) {
        filter.gases.push(gas.to_string());
    }
    filter.tag = AIR.to_string();
    filter.enabled = true;
}

fn add_entity_entry(state: &mut ScreenState, entity: &str) {
    let filter = &mut state.config.entity.filter;
    if filter.entities.len() < MAX_FILTER_ENTRIES
        && !filter.entities.iter().any(|e| e == entity)
    {
        filter.entities.push(entity.to_string());
    }
    filter.tag = AIR.to_string();
    filter.enabled = true;
}

fn slots_valid(value: &str) -> bool {
    if value.trim().is_empty() {
        return true;
    }
    value.split(',').all(|token| {
        let trimmed = token.trim();
        !trimmed.is_empty()
            && trimmed
                .parse::<i32>()
                .map(|number| number >= 1)
                .unwrap_or(false)
    })
}

fn on_field_changed(state: &mut ScreenState, host: &dyn ClientHost, id: WidgetId) {
    let Some(key) = state.field_key(id) else {
        return;
    };
    let value = match state.widgets.text_field(id) {
        Some(field) => field.value().to_string(),
        None => return,
    };
    match key {
        FieldKey::Tag => {
            let page = state.current_page();
            if matches!(page, Page::Gas | Page::Entity) && !value.trim().starts_with('#') {
                let valid = if page == Page::Gas {
                    parse_gas(&value).is_ok()
                } else {
                    parse_entity(&value).is_ok()
                };
                state.tag_error = !valid;
                set_field_color(
                    state,
                    id,
                    if valid { TEXT_COLOR } else { ERROR_TEXT_COLOR },
                );
                return;
            }
            match parse_tag(&value) {
                Ok(tag) => {
                    state.tag_error = false;
                    set_field_color(state, id, TEXT_COLOR);
                    apply_tag(state, host, tag);
                }
                Err(()) => {
                    state.tag_error = true;
                    set_field_color(state, id, ERROR_TEXT_COLOR);
                }
            }
        }
        FieldKey::Amount(target) => {
            let amount = if value.is_empty() {
                0
            } else {
                match value.parse::<i32>() {
                    Ok(number) => number,
                    Err(_) => return,
                }
            };
            set_field_color(state, id, TEXT_COLOR);
            apply_amount(state, target, amount);
            mark_dirty(state, host, true);
        }
        FieldKey::Slots => {
            if !slots_valid(&value) {
                state.slots_error = true;
                set_field_color(state, id, ERROR_TEXT_COLOR);
                return;
            }
            state.slots_error = false;
            set_field_color(state, id, TEXT_COLOR);
            let trimmed = value.trim().to_string();
            if state.current_page() == Page::Item {
                state.config.item.slots = trimmed;
            } else {
                state.config.fluid.slots = trimmed;
            }
            mark_dirty(state, host, true);
        }
    }
}

fn set_field_color(state: &mut ScreenState, id: WidgetId, color: u32) {
    if let Some(field) = state.widgets.text_field_mut(id) {
        field.text_color = color;
    }
}

fn apply_amount(state: &mut ScreenState, target: NumTarget, amount: i32) {
    match state.current_page() {
        Page::Item => match target {
            NumTarget::Max => state.config.item.max_amount = amount,
            NumTarget::KeepHere => state.config.item.keep_here = amount,
            NumTarget::KeepAmount => state.config.item.keep_amount = amount,
        },
        Page::Fluid => match target {
            NumTarget::Max => state.config.fluid.max_amount = amount,
            NumTarget::KeepHere => state.config.fluid.keep_here = amount,
            NumTarget::KeepAmount => state.config.fluid.keep_amount = amount,
        },
        Page::Energy => state.config.energy.max_amount = amount,
        Page::Redstone => state.config.redstone.max_amount = amount,
        Page::Gas => state.config.gas.max_amount = amount,
        Page::Entity => match target {
            NumTarget::Max => state.config.entity.max_amount = amount,
            NumTarget::KeepHere => state.config.entity.keep_here = amount,
            NumTarget::KeepAmount => state.config.entity.keep_amount = amount,
        },
    }
}

fn add_tagged_from_field(state: &mut ScreenState, host: &dyn ClientHost) {
    let page = state.current_page();
    if !matches!(page, Page::Gas | Page::Entity) {
        return;
    }
    let Some((tag_id, _)) = state
        .refs
        .fields
        .iter()
        .find(|(_, key)| matches!(key, FieldKey::Tag))
        .copied()
    else {
        return;
    };
    let value = state
        .widgets
        .text_field(tag_id)
        .map(|field| field.value().to_string())
        .unwrap_or_default();
    let trimmed = value.trim().to_string();
    if trimmed.is_empty() {
        apply_tag(state, host, None);
        state.tag_error = false;
        set_field_color(state, tag_id, TEXT_COLOR);
        return;
    }
    if trimmed.starts_with('#') {
        match parse_tag(&trimmed) {
            Ok(tag) => {
                state.tag_error = false;
                set_field_color(state, tag_id, TEXT_COLOR);
                apply_tag(state, host, tag);
            }
            Err(()) => {
                state.tag_error = true;
                set_field_color(state, tag_id, ERROR_TEXT_COLOR);
            }
        }
        return;
    }
    if page == Page::Gas {
        match parse_gas(&trimmed) {
            Ok(Some(gas)) => add_gas_entry(state, &gas),
            _ => {
                state.tag_error = true;
                set_field_color(state, tag_id, ERROR_TEXT_COLOR);
                return;
            }
        }
    } else {
        match parse_entity(&trimmed) {
            Ok(Some(entity)) => add_entity_entry(state, &entity),
            _ => {
                state.tag_error = true;
                set_field_color(state, tag_id, ERROR_TEXT_COLOR);
                return;
            }
        }
    }
    state.tag_error = false;
    state.slots_error = false;
    if let Some(field) = state.widgets.text_field_mut(tag_id) {
        field.set_value("");
        field.text_color = TEXT_COLOR;
    }
    mark_dirty(state, host, true);
    open_filter_panel(state, true);
}

fn add_pending_item(state: &mut ScreenState, host: &dyn Host) {
    let Some(stack) = state.pending_filter.clone() else {
        return;
    };
    let item_id = stack.item().id(host).to_string();
    let components = stack.components().map(|c| c.as_nbt().clone());
    let filter = &mut state.config.item.filter;
    if filter.items.len() < MAX_FILTER_ENTRIES {
        let template = ItemTemplate {
            item: item_id,
            count: 1,
            components,
        };
        if !filter.items.contains(&template) {
            filter.items.push(template);
        }
    }
    filter.tag = AIR.to_string();
    filter.enabled = true;
    state.pending_filter = None;
}

fn apply_pending_to_slot(state: &mut ScreenState, host: &dyn ClientHost) {
    let host_ref: &dyn Host = host;
    match state.current_page() {
        Page::Item => {
            let Some(_) = state.pending_filter.as_ref() else {
                return;
            };
            add_pending_item(state, host_ref);
            mark_dirty(state, host, true);
            open_filter_panel(state, true);
        }
        Page::Fluid => {
            let Some(stack) = state.pending_filter.clone() else {
                return;
            };
            let Some(fluid) = fluid_from_container(host_ref, &stack.item().id(host_ref)) else {
                return;
            };
            let filter = &mut state.config.fluid.filter;
            if filter.fluids.len() < MAX_FILTER_ENTRIES {
                let template = FluidTemplate {
                    fluid,
                    components: None,
                };
                if !filter.fluids.contains(&template) {
                    filter.fluids.push(template);
                }
            }
            filter.tag = AIR.to_string();
            filter.enabled = true;
            state.pending_filter = None;
            mark_dirty(state, host, true);
            open_filter_panel(state, true);
        }
        _ => {}
    }
}

fn fluid_from_container(host: &dyn Host, item_id: &str) -> Option<String> {
    let (namespace, path) = item_id.split_once(':')?;
    let stem = path.strip_suffix("_bucket")?;
    if stem.is_empty() {
        return None;
    }
    let resolved = resolve_item_key(host, item_id)?;
    let _ = resolved;
    Some(format!("{namespace}:{stem}"))
}

fn remove_filter_entry(state: &mut ScreenState, host: &dyn ClientHost, index: usize) {
    match state.current_page() {
        Page::Item => {
            let filter = &mut state.config.item.filter;
            if index >= filter.items.len() {
                return;
            }
            filter.items.remove(index);
            if filter.items.is_empty() && filter.tag == AIR {
                filter.enabled = false;
            }
        }
        Page::Fluid => {
            let filter = &mut state.config.fluid.filter;
            if index >= filter.fluids.len() {
                return;
            }
            filter.fluids.remove(index);
            if filter.fluids.is_empty() && filter.tag == AIR {
                filter.enabled = false;
            }
        }
        Page::Gas => {
            let filter = &mut state.config.gas.filter;
            if index >= filter.gases.len() {
                return;
            }
            filter.gases.remove(index);
            if filter.gases.is_empty() && filter.tag == AIR {
                filter.enabled = false;
            }
        }
        Page::Entity => {
            let filter = &mut state.config.entity.filter;
            if index >= filter.entities.len() {
                return;
            }
            filter.entities.remove(index);
            if filter.entities.is_empty() && filter.tag == AIR {
                filter.enabled = false;
            }
        }
        _ => return,
    }
    state.filter_scroll = state.filter_scroll.min(state.filter_max_scroll());
    mark_dirty(state, host, true);
}

#[derive(Clone, Copy, Debug)]
enum IconAction {
    ToggleMode,
    CycleDist,
    CycleSignal,
    ToggleFilter,
    ToggleMatch,
    ToggleNbt,
    ToggleDurability,
    CycleComparator,
    CycleTransform,
    ToggleCategory(i32),
    CycleMob,
    CycleAge,
}

struct IconButton {
    rect: [f32; 4],
    action: IconAction,
    active: bool,
    selected: bool,
    icon: Option<&'static str>,
    label: Option<String>,
    label_color: u32,
    tooltip: String,
}

fn channel_mode(cfg: &FaceConfig, page: Page) -> ChannelMode {
    match page {
        Page::Item => cfg.item.mode,
        Page::Fluid => cfg.fluid.mode,
        Page::Energy => cfg.energy.mode,
        Page::Redstone => cfg.redstone.mode,
        Page::Gas => cfg.gas.mode,
        Page::Entity => cfg.entity.mode,
    }
}

fn channel_signal(cfg: &FaceConfig, page: Page) -> SignalMode {
    match page {
        Page::Item => cfg.item.signal,
        Page::Fluid => cfg.fluid.signal,
        Page::Energy => cfg.energy.signal,
        Page::Gas => cfg.gas.signal,
        Page::Entity => cfg.entity.signal,
        Page::Redstone => SignalMode::Ignored,
    }
}

fn channel_dist(cfg: &FaceConfig, page: Page) -> Distribution {
    match page {
        Page::Item => cfg.item.dist,
        Page::Fluid => cfg.fluid.dist,
        Page::Energy => cfg.energy.dist,
        Page::Gas => cfg.gas.dist,
        Page::Entity => cfg.entity.dist,
        Page::Redstone => Distribution::Nearest,
    }
}

fn set_mode(cfg: &mut FaceConfig, page: Page, mode: ChannelMode) {
    let enabled = mode != ChannelMode::Disabled;
    match page {
        Page::Item => {
            cfg.item.mode = mode;
            cfg.item.enabled = enabled;
        }
        Page::Fluid => {
            cfg.fluid.mode = mode;
            cfg.fluid.enabled = enabled;
        }
        Page::Energy => {
            cfg.energy.mode = mode;
            cfg.energy.enabled = enabled;
        }
        Page::Redstone => {
            cfg.redstone.mode = mode;
            cfg.redstone.enabled = enabled;
        }
        Page::Gas => {
            cfg.gas.mode = mode;
            cfg.gas.enabled = enabled;
        }
        Page::Entity => {
            cfg.entity.mode = mode;
            cfg.entity.enabled = enabled;
        }
    }
}

fn mode_icon(mode: ChannelMode) -> &'static str {
    match mode {
        ChannelMode::Insert => "minecraft:piston",
        ChannelMode::Extract => "minecraft:sticky_piston",
        ChannelMode::Disabled => "minecraft:barrier",
    }
}

fn signal_icon(mode: SignalMode) -> &'static str {
    match mode {
        SignalMode::Ignored => "minecraft:redstone",
        SignalMode::High => "minecraft:redstone_torch",
        SignalMode::Low => "minecraft:torch",
    }
}

fn dist_icon(dist: Distribution) -> &'static str {
    match dist {
        Distribution::Nearest => "minecraft:compass",
        Distribution::Random => "minecraft:ender_pearl",
        Distribution::RoundRobin => "minecraft:clock",
    }
}

fn transform_icon(transform: Transform) -> &'static str {
    match transform {
        Transform::Direct => "minecraft:redstone",
        Transform::Negate => "minecraft:redstone_torch",
        Transform::Pulse => "minecraft:clock",
        Transform::Flip => "minecraft:lever",
    }
}

fn comparator_label(comparator: Comparator) -> Option<&'static str> {
    match comparator {
        Comparator::Direct => None,
        Comparator::Equal => Some("="),
        Comparator::NotEqual => Some("!="),
        Comparator::Greater => Some(">"),
        Comparator::GreaterOrEqual => Some(">="),
        Comparator::Less => Some("<"),
        Comparator::LessOrEqual => Some("<="),
    }
}

fn comparator_name(comparator: Comparator) -> &'static str {
    match comparator {
        Comparator::Direct => "DIRECT",
        Comparator::Equal => "=",
        Comparator::NotEqual => "!=",
        Comparator::Greater => ">",
        Comparator::GreaterOrEqual => ">=",
        Comparator::Less => "<",
        Comparator::LessOrEqual => "<=",
    }
}

fn capitalize(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn mode_tooltip(mode: ChannelMode) -> String {
    format!(
        "Mode: {}\n{}",
        mode.name(),
        match mode {
            ChannelMode::Insert => "Pushes from the cable network into the adjacent block",
            ChannelMode::Extract => "Pulls from the adjacent block into the cable network",
            ChannelMode::Disabled => "Disconnects this face from the cable network",
        }
    )
}

fn signal_tooltip(mode: SignalMode) -> String {
    format!(
        "Signal: {}\nIGNORED: always active\nHIGH: only while powered by redstone\nLOW: only while not powered",
        mode.name()
    )
}

fn dist_tooltip(dist: Distribution) -> String {
    format!(
        "Distribution: {}\nNEAREST: closest target first\nRANDOM: random target order\nROUND_ROBIN: rotating target order",
        dist.name()
    )
}

fn comparator_tooltip(comparator: Comparator) -> String {
    format!(
        "Comparator: {}\nDIRECT: caps the signal by the size value (0 = unlimited)\n=, !=, >, >=, <, <= compare the signal with size\nINSERT: filters the network signal before sending\nEXTRACT: filters the signal read from the adjacent block\nClick to cycle",
        comparator_name(comparator)
    )
}

fn transform_tooltip(transform: Transform) -> String {
    format!(
        "Transform: {}\nDIRECT: pass the comparator result\nNEGATE: logical NOT (0 <-> 15)\nPULSE: filtered value for 1 tick when it changes\nFLIP: toggles 0/15 on each edge\nClick to cycle",
        transform.name()
    )
}

fn category_tooltip(cfg: &FaceConfig, category: i32) -> String {
    let enabled = cfg.entity.categories & category != 0;
    let (name, description) = if category == ENTITY_CATEGORY_PLAYER {
        ("Player", "Players using the entity endpoint")
    } else if category == ENTITY_CATEGORY_MOB {
        ("Mob", "Living mobs using the entity endpoint")
    } else if category == ENTITY_CATEGORY_ITEM {
        ("Item", "Dropped items using the entity endpoint")
    } else {
        ("Xp", "Experience orbs using the entity endpoint")
    };
    format!(
        "Category: {} ({})\n{}",
        name,
        if enabled { "ON" } else { "OFF" },
        description
    )
}

fn mob_tooltip(group: MobGroup) -> String {
    format!(
        "Mob group: {}\nALL: any mob\nPASSIVE: non-hostile mobs (passive and neutral)\nHOSTILE: hostile mobs (Enemy)\nApplies to mobs even with the ID/tag filter OFF; click to cycle",
        capitalize(group.name())
    )
}

fn age_tooltip(age: AgeGroup) -> String {
    format!(
        "Mob age: {}\nALL: babies and adults\nBABY: only baby mobs\nADULT: only adult mobs\nApplies to mobs even with the ID/tag filter OFF; click to cycle",
        capitalize(age.name())
    )
}

fn filter_enabled(cfg: &FaceConfig, page: Page) -> bool {
    match page {
        Page::Item => cfg.item.filter.enabled,
        Page::Fluid => cfg.fluid.filter.enabled,
        Page::Gas => cfg.gas.filter.enabled,
        Page::Entity => cfg.entity.filter.enabled,
        _ => false,
    }
}

fn filter_inverted(cfg: &FaceConfig, page: Page) -> bool {
    match page {
        Page::Item => cfg.item.filter.inverted,
        Page::Fluid => cfg.fluid.filter.inverted,
        Page::Gas => cfg.gas.filter.inverted,
        Page::Entity => cfg.entity.filter.inverted,
        _ => false,
    }
}

fn filter_tooltip(cfg: &FaceConfig, page: Page) -> String {
    let enabled = filter_enabled(cfg, page);
    if page == Page::Entity {
        format!(
            "Entity ID/tag filter: {}\nON: only the entity ID or #tag in the field may pass\nOFF: the ID/tag field is ignored\nUse the comparator button to switch ALLOW/DENY\nThis does not control categories, mob group or age",
            if enabled { "ON" } else { "OFF" }
        )
    } else {
        format!(
            "Entry filter: {}\nON: only entries matching the field may pass\nOFF: the field is ignored\nUse the comparator button to switch ALLOW/DENY",
            if enabled { "ON" } else { "OFF" }
        )
    }
}

fn match_tooltip(cfg: &FaceConfig, page: Page) -> String {
    let prefix = match page {
        Page::Fluid => "Fluid match: ",
        Page::Gas => "Gas match: ",
        Page::Entity => "Entity match: ",
        _ => "Match: ",
    };
    format!(
        "{}{}\nALLOW: only matching entries move\nDENY: only non-matching entries move",
        prefix,
        if filter_inverted(cfg, page) {
            "DENY"
        } else {
            "ALLOW"
        }
    )
}

fn icon_buttons(state: &ScreenState) -> Vec<IconButton> {
    let l = &state.layout;
    let cfg = &state.config;
    let page = state.current_page();
    let mut buttons = Vec::new();
    let mode = channel_mode(cfg, page);
    buttons.push(IconButton {
        rect: l.mode,
        action: IconAction::ToggleMode,
        active: true,
        selected: false,
        icon: Some(mode_icon(mode)),
        label: None,
        label_color: TEXT_COLOR,
        tooltip: mode_tooltip(mode),
    });
    if page != Page::Redstone {
        let signal = channel_signal(cfg, page);
        buttons.push(IconButton {
            rect: l.signal,
            action: IconAction::CycleSignal,
            active: true,
            selected: false,
            icon: Some(signal_icon(signal)),
            label: None,
            label_color: TEXT_COLOR,
            tooltip: signal_tooltip(signal),
        });
    }
    if mode == ChannelMode::Extract && page != Page::Redstone {
        let dist = channel_dist(cfg, page);
        buttons.push(IconButton {
            rect: l.dist,
            action: IconAction::CycleDist,
            active: true,
            selected: false,
            icon: Some(dist_icon(dist)),
            label: None,
            label_color: TEXT_COLOR,
            tooltip: dist_tooltip(dist),
        });
    }
    if can_show_filter(page) {
        buttons.push(IconButton {
            rect: l.filter_toggle,
            action: IconAction::ToggleFilter,
            active: true,
            selected: filter_enabled(cfg, page),
            icon: Some("minecraft:hopper"),
            label: None,
            label_color: TEXT_COLOR,
            tooltip: filter_tooltip(cfg, page),
        });
        buttons.push(IconButton {
            rect: l.filter_match,
            action: IconAction::ToggleMatch,
            active: true,
            selected: filter_inverted(cfg, page),
            icon: Some("minecraft:comparator"),
            label: None,
            label_color: TEXT_COLOR,
            tooltip: match_tooltip(cfg, page),
        });
    }
    if page == Page::Item {
        let nbt = cfg.item.filter.nbt_match;
        buttons.push(IconButton {
            rect: l.nbt,
            action: IconAction::ToggleNbt,
            active: true,
            selected: nbt,
            icon: Some("minecraft:name_tag"),
            label: None,
            label_color: TEXT_COLOR,
            tooltip: format!(
                "NBT match: {}\nAlso compare item NBT data",
                if nbt { "ON" } else { "OFF" }
            ),
        });
        let ignore = cfg.item.filter.ignore_durability;
        buttons.push(IconButton {
            rect: l.durability,
            action: IconAction::ToggleDurability,
            active: nbt,
            selected: ignore,
            icon: Some("minecraft:anvil"),
            label: None,
            label_color: TEXT_COLOR,
            tooltip: format!(
                "Durability: {}\nIgnore durability when comparing items",
                if ignore { "IGNORE" } else { "EXACT" }
            ),
        });
    }
    if page == Page::Redstone {
        let comparator = cfg.redstone.comparator;
        buttons.push(IconButton {
            rect: l.comparator,
            action: IconAction::CycleComparator,
            active: true,
            selected: false,
            icon: if comparator == Comparator::Direct {
                Some("minecraft:comparator")
            } else {
                None
            },
            label: comparator_label(comparator).map(str::to_string),
            label_color: TEXT_COLOR,
            tooltip: comparator_tooltip(comparator),
        });
        let transform = cfg.redstone.transform;
        buttons.push(IconButton {
            rect: l.transform,
            action: IconAction::CycleTransform,
            active: true,
            selected: transform != Transform::Direct,
            icon: Some(transform_icon(transform)),
            label: None,
            label_color: TEXT_COLOR,
            tooltip: transform_tooltip(transform),
        });
    }
    if page == Page::Entity {
        let bits = [
            ENTITY_CATEGORY_PLAYER,
            ENTITY_CATEGORY_MOB,
            ENTITY_CATEGORY_ITEM,
            ENTITY_CATEGORY_XP,
        ];
        let labels = ["P", "M", "I", "X"];
        for (index, bit) in bits.iter().enumerate() {
            buttons.push(IconButton {
                rect: l.categories[index],
                action: IconAction::ToggleCategory(*bit),
                active: true,
                selected: cfg.entity.categories & bit != 0,
                icon: None,
                label: Some(labels[index].to_string()),
                label_color: TEXT_COLOR,
                tooltip: category_tooltip(cfg, *bit),
            });
        }
        let group = cfg.entity.filter.mob_group;
        let (mob_label, mob_color) = match group {
            MobGroup::All => ("?", 0xFF55FFFF),
            MobGroup::Passive => ("?", 0xFF55FF55),
            MobGroup::Hostile => ("?", 0xFFAA0000),
        };
        buttons.push(IconButton {
            rect: l.mob,
            action: IconAction::CycleMob,
            active: true,
            selected: group != MobGroup::All,
            icon: None,
            label: Some(mob_label.to_string()),
            label_color: mob_color,
            tooltip: mob_tooltip(group),
        });
        let age = cfg.entity.filter.age_group;
        let (age_label, age_color) = match age {
            AgeGroup::All => ("?", 0xFF55FFFF),
            AgeGroup::Baby => ("?", 0xFFFF55FF),
            AgeGroup::Adult => ("?", 0xFFFFFF55),
        };
        buttons.push(IconButton {
            rect: l.age,
            action: IconAction::CycleAge,
            active: true,
            selected: age != AgeGroup::All,
            icon: None,
            label: Some(age_label.to_string()),
            label_color: age_color,
            tooltip: age_tooltip(age),
        });
    }
    buttons
}

fn apply_icon_action(state: &mut ScreenState, host: &dyn ClientHost, action: IconAction) {
    let page = state.current_page();
    let mut rebuild = false;
    match action {
        IconAction::ToggleMode => {
            let current = channel_mode(&state.config, page);
            let next = match current {
                ChannelMode::Insert => ChannelMode::Extract,
                ChannelMode::Extract => ChannelMode::Disabled,
                ChannelMode::Disabled => ChannelMode::Insert,
            };
            set_mode(&mut state.config, page, next);
            rebuild = true;
        }
        IconAction::CycleDist => {
            let next = match channel_dist(&state.config, page) {
                Distribution::Nearest => Distribution::Random,
                Distribution::Random => Distribution::RoundRobin,
                Distribution::RoundRobin => Distribution::Nearest,
            };
            match page {
                Page::Item => state.config.item.dist = next,
                Page::Fluid => state.config.fluid.dist = next,
                Page::Energy => state.config.energy.dist = next,
                Page::Gas => state.config.gas.dist = next,
                Page::Entity => state.config.entity.dist = next,
                Page::Redstone => {}
            }
        }
        IconAction::CycleSignal => {
            let next = match channel_signal(&state.config, page) {
                SignalMode::Ignored => SignalMode::High,
                SignalMode::High => SignalMode::Low,
                SignalMode::Low => SignalMode::Ignored,
            };
            match page {
                Page::Item => state.config.item.signal = next,
                Page::Fluid => state.config.fluid.signal = next,
                Page::Energy => state.config.energy.signal = next,
                Page::Gas => state.config.gas.signal = next,
                Page::Entity => state.config.entity.signal = next,
                Page::Redstone => {}
            }
        }
        IconAction::ToggleFilter => {
            let next = !filter_enabled(&state.config, page);
            match page {
                Page::Item => state.config.item.filter.enabled = next,
                Page::Fluid => state.config.fluid.filter.enabled = next,
                Page::Gas => state.config.gas.filter.enabled = next,
                Page::Entity => state.config.entity.filter.enabled = next,
                _ => {}
            }
        }
        IconAction::ToggleMatch => {
            let next = !filter_inverted(&state.config, page);
            match page {
                Page::Item => state.config.item.filter.inverted = next,
                Page::Fluid => state.config.fluid.filter.inverted = next,
                Page::Gas => state.config.gas.filter.inverted = next,
                Page::Entity => state.config.entity.filter.inverted = next,
                _ => {}
            }
        }
        IconAction::ToggleNbt => {
            state.config.item.filter.nbt_match = !state.config.item.filter.nbt_match;
        }
        IconAction::ToggleDurability => {
            if state.config.item.filter.nbt_match {
                state.config.item.filter.ignore_durability =
                    !state.config.item.filter.ignore_durability;
            }
        }
        IconAction::CycleComparator => {
            state.config.redstone.comparator = match state.config.redstone.comparator {
                Comparator::Direct => Comparator::Equal,
                Comparator::Equal => Comparator::NotEqual,
                Comparator::NotEqual => Comparator::Greater,
                Comparator::Greater => Comparator::GreaterOrEqual,
                Comparator::GreaterOrEqual => Comparator::Less,
                Comparator::Less => Comparator::LessOrEqual,
                Comparator::LessOrEqual => Comparator::Direct,
            };
        }
        IconAction::CycleTransform => {
            state.config.redstone.transform = match state.config.redstone.transform {
                Transform::Direct => Transform::Negate,
                Transform::Negate => Transform::Pulse,
                Transform::Pulse => Transform::Flip,
                Transform::Flip => Transform::Direct,
            };
        }
        IconAction::ToggleCategory(bit) => {
            state.config.entity.categories ^= bit;
            if state.config.entity.categories & ENTITY_CATEGORY_ALL == 0 {
                state.config.entity.categories = 0;
            }
        }
        IconAction::CycleMob => {
            state.config.entity.filter.mob_group = match state.config.entity.filter.mob_group {
                MobGroup::All => MobGroup::Passive,
                MobGroup::Passive => MobGroup::Hostile,
                MobGroup::Hostile => MobGroup::All,
            };
        }
        IconAction::CycleAge => {
            state.config.entity.filter.age_group = match state.config.entity.filter.age_group {
                AgeGroup::All => AgeGroup::Baby,
                AgeGroup::Baby => AgeGroup::Adult,
                AgeGroup::Adult => AgeGroup::All,
            };
        }
    }
    mark_dirty(state, host, true);
    if rebuild {
        state.relayout(state.size);
        state.rebuild_widgets();
    }
}

struct FilterEntry {
    item: Option<String>,
    label: Option<String>,
    tooltip: String,
    global_index: usize,
}

fn filter_entries(state: &ScreenState) -> Vec<FilterEntry> {
    let mut entries = Vec::new();
    match state.current_page() {
        Page::Item => {
            for (index, template) in state.config.item.filter.items.iter().enumerate() {
                entries.push(FilterEntry {
                    item: Some(template.item.clone()),
                    label: None,
                    tooltip: format!("{}\nShift-click to remove", template.item),
                    global_index: index,
                });
            }
        }
        Page::Fluid => {
            for (index, template) in state.config.fluid.filter.fluids.iter().enumerate() {
                let bucket = format!("{}_bucket", template.fluid);
                let has_bucket = Identifier::parse(&bucket).is_ok();
                entries.push(FilterEntry {
                    item: if has_bucket { Some(bucket) } else { None },
                    label: if has_bucket {
                        None
                    } else {
                        Some(short_label(&path_of(&template.fluid)))
                    },
                    tooltip: format!("{}\nShift-click to remove", template.fluid),
                    global_index: index,
                });
            }
        }
        Page::Gas => {
            for (index, gas) in state.config.gas.filter.gases.iter().enumerate() {
                entries.push(FilterEntry {
                    item: None,
                    label: Some(short_label(&path_of(gas))),
                    tooltip: format!("{gas}\nShift-click to remove"),
                    global_index: index,
                });
            }
        }
        Page::Entity => {
            for (index, entity) in state.config.entity.filter.entities.iter().enumerate() {
                entries.push(FilterEntry {
                    item: None,
                    label: Some(short_label(&path_of(entity))),
                    tooltip: format!("{entity}\nShift-click to remove"),
                    global_index: index,
                });
            }
        }
        _ => {}
    }
    entries
}

fn path_of(id: &str) -> String {
    id.split_once(':')
        .map(|(_, path)| path.to_string())
        .unwrap_or_else(|| id.to_string())
}

fn short_label(value: &str) -> String {
    value.chars().take(3).collect()
}

fn inside(mouse: [f32; 2], rect: [f32; 4]) -> bool {
    mouse[0] >= rect[0]
        && mouse[0] < rect[0] + rect[2]
        && mouse[1] >= rect[1]
        && mouse[1] < rect[1] + rect[3]
}

fn draw_border(draw: &mut dyn DrawContext, rect: [f32; 4], color: u32) {
    draw.fill([rect[0], rect[1], rect[2], 1.0], color);
    draw.fill([rect[0], rect[1] + rect[3] - 1.0, rect[2], 1.0], color);
    draw.fill([rect[0], rect[1], 1.0, rect[3]], color);
    draw.fill([rect[0] + rect[2] - 1.0, rect[1], 1.0, rect[3]], color);
}

fn draw_centered(draw: &mut dyn DrawContext, text: &str, center_x: f32, y: f32, color: u32) {
    let width = draw.text_width(text);
    draw.text(text, [center_x - width / 2.0, y], color, true);
}

fn draw_icon_button(
    draw: &mut dyn DrawContext,
    host: &dyn Host,
    button: &IconButton,
    mouse: [f32; 2],
) -> bool {
    let hovered = inside(mouse, button.rect);
    draw.fill(button.rect, 0xFF2B333F);
    if button.active && hovered {
        draw.fill(button.rect, 0x30FFFFFF);
    }
    let border = if !button.active {
        0xFF4A4A4A
    } else if hovered {
        0xFFFFFFFF
    } else {
        0xFF555555
    };
    draw_border(draw, button.rect, border);
    if button.active && button.selected {
        draw_border(draw, button.rect, HIGHLIGHT_BORDER);
    }
    if let Some(icon) = button.icon {
        if let Some(key) = resolve_item_key(host, icon) {
            draw.item(key, [button.rect[0] + 1.0, button.rect[1] + 1.0], 16.0);
        }
    } else if let Some(label) = &button.label {
        let width = draw.text_width(label);
        draw.text(
            label,
            [
                button.rect[0] + button.rect[2] / 2.0 - width / 2.0,
                button.rect[1] + (button.rect[3] - 8.0) / 2.0,
            ],
            button.label_color,
            true,
        );
    }
    if !button.active {
        draw.fill(button.rect, DISABLED_OVERLAY);
    }
    button.active && hovered
}

fn draw_filter_entry(draw: &mut dyn DrawContext, host: &dyn Host, entry: &FilterEntry, rect: [f32; 4], mouse: [f32; 2]) -> bool {
    let hovered = inside(mouse, rect);
    draw.fill(rect, 0xFF2B333F);
    if hovered {
        draw.fill(rect, 0x30FFFFFF);
    }
    draw_border(
        draw,
        rect,
        if hovered { 0xFFFFFFFF } else { 0xFF555555 },
    );
    if let Some(item) = &entry.item {
        if let Some(key) = resolve_item_key(host, item) {
            draw.item(key, [rect[0] + 1.0, rect[1] + 1.0], 16.0);
        }
    } else if let Some(label) = &entry.label {
        let width = draw.text_width(label);
        draw.text(
            label,
            [rect[0] + rect[2] / 2.0 - width / 2.0, rect[1] + (rect[3] - 8.0) / 2.0],
            TEXT_COLOR,
            true,
        );
    }
    hovered
}

fn draw_slot(draw: &mut dyn DrawContext, rect: [f32; 4], hovered: bool, ready: bool) {
    draw.fill(rect, if ready { SLOT_READY_BORDER } else { SLOT_BORDER });
    draw.fill(
        [rect[0] + 1.0, rect[1] + 1.0, rect[2] - 2.0, rect[3] - 2.0],
        SLOT_FILL,
    );
    if hovered {
        draw.fill(
            [rect[0] + 1.0, rect[1] + 1.0, rect[2] - 2.0, rect[3] - 2.0],
            SLOT_HOVER,
        );
    }
}

fn inventory_slot_at(state: &ScreenState, mouse: [f32; 2]) -> Option<usize> {
    if !filter_slot_visible(state.current_page()) {
        return None;
    }
    let local_x = mouse[0] - (state.layout.left + INVENTORY_LEFT);
    if !(0.0..(INVENTORY_COLUMNS as f32 * SLOT_SIZE)).contains(&local_x) {
        return None;
    }
    let local_y = mouse[1] - state.layout.inv_y;
    if local_y < 0.0 {
        return None;
    }
    let col = (local_x / SLOT_SIZE).floor() as i32;
    let row;
    if local_y < 3.0 * SLOT_SIZE {
        row = (local_y / SLOT_SIZE).floor() as i32;
    } else {
        let hotbar_y = local_y - 3.0 * SLOT_SIZE - HOTBAR_OFFSET;
        if !(0.0..SLOT_SIZE).contains(&hotbar_y) {
            return None;
        }
        row = 3;
    }
    let index = if row < 3 {
        9 + row * 9 + col
    } else {
        col
    };
    Some(index as usize)
}

fn process_outcome(
    state: &mut ScreenState,
    host: &dyn ClientHost,
    outcome: Outcome,
) -> bool {
    match outcome {
        Outcome::Ignored => false,
        Outcome::Handled => true,
        Outcome::Pressed(id) => {
            if state.refs.prev == Some(id) {
                switch_page(state, -1);
            } else if state.refs.next == Some(id) {
                switch_page(state, 1);
            }
            true
        }
        Outcome::Changed(id) => {
            on_field_changed(state, host, id);
            true
        }
        Outcome::Submitted(id) => {
            let is_tag = matches!(state.field_key(id), Some(FieldKey::Tag));
            if is_tag && matches!(state.current_page(), Page::Gas | Page::Entity) {
                add_tagged_from_field(state, host);
            }
            true
        }
        _ => true,
    }
}

pub fn screen_render_post(host: &dyn ClientHost, draw: &mut dyn DrawContext) {
    let Ok(mut guard) = SCREEN.lock() else {
        return;
    };
    let Some(state) = guard.as_mut() else {
        return;
    };
    if host.mod_screen() != Some(MOD_ID) {
        return;
    }
    let size = draw.size();
    if !state.initialized || state.size != size {
        state.initialized = true;
        state.relayout(size);
        state.rebuild_widgets();
    }
    let host_ref: &dyn Host = host;
    let mouse = host.cursor();
    let l = state.layout;
    let left = l.left;
    let top = l.top;

    if state.filter_open {
        draw.fill(l.panel, PANEL_BG);
        draw_border(draw, l.panel, PANEL_LINE);
    }
    draw.sprite(
        SPRITE,
        [0.0, 0.0, GUI_WIDTH, GUI_HEIGHT],
        [left, top, GUI_WIDTH, GUI_HEIGHT],
        None,
    );
    draw.sprite(
        SPRITE,
        [2.0, 167.0, 172.0, TAB_HEIGHT],
        [left + 2.0, top - TAB_HEIGHT, 172.0, TAB_HEIGHT],
        None,
    );

    let _ = state.widgets.draw(draw, host, mouse);

    let title = format!(
        "{} Cable {} | {}",
        capitalize(state.cable_type.name()),
        state.tier.number(),
        DIRECTION_NAMES[state.face]
    );
    draw_centered(draw, &title, left + GUI_WIDTH / 2.0, top - TAB_HEIGHT + 4.0, TEXT_COLOR);
    draw.text("Inventory", [left + 8.0, top + 74.0], TEXT_COLOR, true);

    let mut tooltip: Option<String> = None;

    let buttons = icon_buttons(state);
    for button in &buttons {
        if draw_icon_button(draw, host_ref, button, mouse) {
            tooltip = Some(button.tooltip.clone());
        }
    }

    let faces = configurable_faces(host_ref, state);
    let can_switch = !faces.is_empty() && !(faces.len() == 1 && faces[0] == state.face);
    let face_rect = l.face;
    let face_hovered = inside(mouse, face_rect);
    let face_color = if !can_switch {
        0xFF4A4A4A
    } else if face_hovered {
        0xFFFFFFFF
    } else {
        0xFF8A8A8A
    };
    draw_border(draw, face_rect, face_color);
    if face_hovered {
        let current = capitalize(DIRECTION_NAMES[state.face]);
        tooltip = Some(if can_switch {
            let index = faces.iter().position(|f| *f == state.face).unwrap_or(0);
            let next = faces[(index + 1) % faces.len()];
            format!(
                "Face: {current}\nClick to configure {}",
                capitalize(DIRECTION_NAMES[next])
            )
        } else {
            format!("Face: {current}\nNo other connected faces")
        });
    }

    if state.filter_open && can_show_filter(state.current_page()) {
        let filter = state.current_filter();
        let title = if filter.tag != AIR {
            format!("Filter: #{}", filter.tag)
        } else {
            format!("Filter: {}", filter.count)
        };
        draw_centered(draw, &title, l.panel_left + PANEL_WIDTH / 2.0, top - TAB_HEIGHT + 4.0, TEXT_COLOR);
        if filter.count == 0 {
            if filter.tag == AIR {
                draw_centered(draw, "No entries", l.panel_left + PANEL_WIDTH / 2.0, top + GRID_TOP + 4.0, TEXT_COLOR);
                let hint = if matches!(state.current_page(), Page::Gas | Page::Entity) {
                    "Type an ID and press Enter"
                } else {
                    "Click an item and then the slot"
                };
                draw_centered(draw, hint, l.panel_left + PANEL_WIDTH / 2.0, top + GRID_TOP + 14.0, TEXT_COLOR);
            }
        } else {
            let entries = filter_entries(state);
            let total_rows = entries.len().div_ceil(PANEL_COLUMNS);
            let start = state.filter_scroll * PANEL_COLUMNS;
            let end = (start + PANEL_COLUMNS * PANEL_VISIBLE_ROWS).min(entries.len());
            for index in start..end {
                let slot = index - start;
                let col = slot % PANEL_COLUMNS;
                let row = slot / PANEL_COLUMNS;
                let rect = [
                    l.panel_left + 2.0 + col as f32 * (BUTTON_SIZE + PANEL_GAP),
                    top + GRID_TOP + row as f32 * GRID_PITCH,
                    BUTTON_SIZE,
                    BUTTON_SIZE,
                ];
                if draw_filter_entry(draw, host_ref, &entries[index], rect, mouse) {
                    tooltip = Some(entries[index].tooltip.clone());
                }
            }
            if total_rows > PANEL_VISIBLE_ROWS {
                let end_row = (state.filter_scroll + PANEL_VISIBLE_ROWS).min(total_rows);
                let page = format!("{}-{}/{}", state.filter_scroll + 1, end_row, total_rows);
                draw_centered(draw, &page, l.panel_left + PANEL_WIDTH / 2.0, top + GUI_HEIGHT - 10.0, TEXT_COLOR);
            }
        }
    }

    if state.pages.len() > 1 {
        let label = state.current_page().label();
        draw_centered(
            draw,
            label,
            left + FIELD_LEFT + FIELD_WIDTH / 2.0,
            top + PAGINATION_TOP + 4.0,
            TEXT_COLOR,
        );
    }

    if filter_slot_visible(state.current_page()) {
        let slot = l.filter_slot;
        let hovered = inside(mouse, slot);
        let ready = state.pending_filter.is_some();
        draw_slot(draw, slot, hovered, ready);
        let filter = state.current_filter();
        if filter.count > 0 {
            if let Some(key) = resolve_item_key(host_ref, "minecraft:paper") {
                draw.item(key, [slot[0] + 1.0, slot[1] + 1.0], 16.0);
            }
        }
        if hovered {
            if ready {
                tooltip = Some("Click to apply this filter".into());
            } else if filter.tag != AIR {
                tooltip = Some(format!("Tag: {}", filter.tag));
            } else if filter.count > 0 {
                tooltip = Some(format!(
                    "Filter: {} entries\nClick the pin to manage",
                    filter.count
                ));
            } else {
                tooltip = Some(if state.current_page() == Page::Fluid {
                    "Click a bucket or tank in your inventory, then click here".into()
                } else {
                    "Click an item in your inventory, then click here".into()
                });
            }
        }
        let pin = l.filter_pin;
        let pin_hovered = inside(mouse, pin);
        let pin_color = if state.filter_open {
            SLOT_READY_BORDER
        } else if pin_hovered {
            0xFFFFFFFF
        } else {
            0xFF8A8A8A
        };
        draw.fill(pin, pin_color);
        if pin_hovered {
            tooltip = Some(format!(
                "Filter list: {}{}",
                filter.count,
                if filter.tag == AIR {
                    String::new()
                } else {
                    format!("\nTag: {}", filter.tag)
                }
            ));
        }
    }

    if let Some(inventory) = host.local_inventory() {
        for row in 0..INVENTORY_ROWS {
            for col in 0..INVENTORY_COLUMNS {
                let x = left + INVENTORY_LEFT + col as f32 * SLOT_SIZE;
                let y = l.inv_y + row as f32 * SLOT_SIZE + if row == 3 { HOTBAR_OFFSET } else { 0.0 };
                let slot_rect = [x, y, SLOT_SIZE, SLOT_SIZE];
                let hovered = inside(mouse, slot_rect);
                if hovered {
                    draw.fill([x + 1.0, y + 1.0, 16.0, 16.0], SLOT_HOVER);
                }
                let index = if row < 3 {
                    9 + row * 9 + col
                } else {
                    col
                } as usize;
                let Some(Some(stack)) = inventory.get(index) else {
                    continue;
                };
                draw.item_stack(stack, [x + 1.0, y + 1.0], 16.0);
                if hovered {
                    let name = stack
                        .display_name_plain(host_ref)
                        .unwrap_or_else(|| stack.item().id(host_ref).to_string());
                    tooltip = Some(name);
                }
            }
        }
    }

    if let Some(pending) = &state.pending_filter {
        draw.item_stack(pending, [mouse[0] - 8.0, mouse[1] - 8.0], 16.0);
    }

    if let Some(text) = tooltip {
        let lines: Vec<Text> = text
            .split('\n')
            .map(|line| Text::literal(line.to_string()))
            .collect();
        let _ = draw.gui_tooltip(&lines, mouse);
    }
}


fn with_screen_mut<F: FnOnce(&mut ScreenState, &dyn ClientHost) -> bool>(
    host: &dyn ClientHost,
    f: F,
) -> bool {
    let Ok(mut guard) = SCREEN.lock() else {
        return false;
    };
    let Some(state) = guard.as_mut() else {
        return false;
    };
    if !state.initialized || host.mod_screen() != Some(MOD_ID) {
        return false;
    }
    f(state, host)
}

pub fn mouse_pressed(
    host: &dyn ClientHost,
    mouse: [f32; 2],
    button: i32,
    modifiers: u32,
) -> Flow {
    let shift = modifiers & 1 != 0;
    let consumed = with_screen_mut(host, |state, host| {
        if button == 0 {
            if filter_slot_visible(state.current_page()) {
                if inside(mouse, state.layout.filter_pin) {
                    toggle_filter_panel(state);
                    return true;
                }
                if inside(mouse, state.layout.filter_slot) {
                    if state.pending_filter.is_some() {
                        apply_pending_to_slot(state, host);
                    }
                    return true;
                }
            }
        }
        let outcome = state
            .widgets
            .mouse_pressed(host, mouse, button, modifiers);
        if process_outcome(state, host, outcome) {
            return true;
        }
        if button != 0 {
            return false;
        }
        if state.filter_open && can_show_filter(state.current_page()) {
            let entries = filter_entries(state);
            let start = state.filter_scroll * PANEL_COLUMNS;
            let end = (start + PANEL_COLUMNS * PANEL_VISIBLE_ROWS).min(entries.len());
            for index in start..end {
                let slot = index - start;
                let col = slot % PANEL_COLUMNS;
                let row = slot / PANEL_COLUMNS;
                let rect = [
                    state.layout.panel_left + 2.0 + col as f32 * (BUTTON_SIZE + PANEL_GAP),
                    state.layout.top + GRID_TOP + row as f32 * GRID_PITCH,
                    BUTTON_SIZE,
                    BUTTON_SIZE,
                ];
                if inside(mouse, rect) {
                    if shift {
                        let global = entries[index].global_index;
                        remove_filter_entry(state, host, global);
                    }
                    return true;
                }
            }
        }
        let buttons = icon_buttons(state);
        if let Some(button) = buttons
            .iter()
            .rev()
            .find(|b| b.active && inside(mouse, b.rect))
        {
            apply_icon_action(state, host, button.action);
            return true;
        }
        if inside(mouse, state.layout.face) {
            let faces = configurable_faces(host, state);
            if !faces.is_empty() && !(faces.len() == 1 && faces[0] == state.face) {
                switch_face(state, host);
            }
            return true;
        }
        if let Some(slot) = inventory_slot_at(state, mouse) {
            if let Some(inventory) = host.local_inventory() {
                state.pending_filter = inventory.get(slot).and_then(|stack| {
                    stack.clone().map(|mut stack| {
                        let _ = stack.set_count(1);
                        stack
                    })
                });
            }
            return true;
        }
        state.pending_filter = None;
        false
    });
    if consumed {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

pub fn mouse_released(host: &dyn ClientHost, button: i32) -> Flow {
    let consumed = with_screen_mut(host, |state, _| {
        state.widgets.mouse_released(button) != Outcome::Ignored
    });
    if consumed {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

pub fn mouse_dragged(host: &dyn ClientHost, mouse: [f32; 2], button: i32) -> Flow {
    let consumed = with_screen_mut(host, |state, host| {
        state.widgets.mouse_dragged(host, mouse, button) != Outcome::Ignored
    });
    if consumed {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

pub fn mouse_scrolled(host: &dyn ClientHost, mouse: [f32; 2], scroll: [f64; 2]) -> Flow {
    let consumed = with_screen_mut(host, |state, _| {
        if state.filter_open && inside(mouse, state.layout.panel) {
            let step = if scroll[1] > 0.0 {
                -1isize
            } else if scroll[1] < 0.0 {
                1
            } else {
                0
            };
            let next = (state.filter_scroll as isize + step)
                .clamp(0, state.filter_max_scroll() as isize) as usize;
            state.filter_scroll = next;
            true
        } else {
            false
        }
    });
    if consumed {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

pub fn key_pressed(host: &dyn ClientHost, key: &str, modifiers: u32) -> Flow {
    let consumed = with_screen_mut(host, |state, host| {
        if key == "key.keyboard.e" && state.widgets.focused().is_none() {
            state.close_requested = true;
            return true;
        }
        let outcome = state.widgets.key_pressed(host, key, modifiers);
        process_outcome(state, host, outcome)
    });
    if consumed {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

pub fn char_typed(host: &dyn ClientHost, c: char) -> Flow {
    let consumed = with_screen_mut(host, |state, host| {
        if let Some(id) = state.widgets.focused() {
            if matches!(state.field_key(id), Some(FieldKey::Amount(_))) && !c.is_ascii_digit() {
                return true;
            }
        }
        let outcome = state.widgets.char_typed(host, c);
        process_outcome(state, host, outcome)
    });
    if consumed {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}

pub fn client_tick_post(host: &mut dyn ClientHost) {
    let Ok(mut guard) = SCREEN.lock() else {
        return;
    };
    let Some(state) = guard.as_mut() else {
        return;
    };
    if state.close_requested {
        if state.dirty != 0 {
            flush(host, state);
        }
        host.mod_screen_close(MOD_ID);
        *guard = None;
        return;
    }
    let closing = host.mod_screen() != Some(MOD_ID);
    let now = host.millis();
    let due = closing
        || (state.dirty != 0 && state.save_at.is_none_or(|at| now >= at));
    if state.dirty != 0 && due {
        flush(host, state);
    }
    if closing {
        *guard = None;
    }
}

struct FilterInfo {
    tag: String,
    count: usize,
}

trait ScreenStateFilter {
    fn current_filter(&self) -> FilterInfo;
}

impl ScreenStateFilter for ScreenState {
    fn current_filter(&self) -> FilterInfo {
        match self.current_page() {
            Page::Item => FilterInfo {
                tag: self.config.item.filter.tag.clone(),
                count: self.config.item.filter.items.len(),
            },
            Page::Fluid => FilterInfo {
                tag: self.config.fluid.filter.tag.clone(),
                count: self.config.fluid.filter.fluids.len(),
            },
            Page::Gas => FilterInfo {
                tag: self.config.gas.filter.tag.clone(),
                count: self.config.gas.filter.gases.len(),
            },
            Page::Entity => FilterInfo {
                tag: self.config.entity.filter.tag.clone(),
                count: self.config.entity.filter.entities.len(),
            },
            _ => FilterInfo {
                tag: AIR.to_string(),
                count: 0,
            },
        }
    }
}
