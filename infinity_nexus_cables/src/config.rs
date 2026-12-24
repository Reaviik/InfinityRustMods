//! Configuracao de face e de rede dos cabos, no formato NBT do mod Java.

use mod_api::{
    Compound, FluidIdentity, FluidResource, Host, Identifier, ItemKey, ItemResource, Tag,
};

pub const AIR: &str = "minecraft:air";
const MAX_FILTER_ENTRIES: usize = 256;
const MAX_SLOTS_LEN: usize = 128;

pub const DIRECTION_NAMES: [&str; 6] = ["down", "up", "north", "south", "west", "east"];
const DIRECTION_ENUM_NAMES: [&str; 6] = ["DOWN", "UP", "NORTH", "SOUTH", "WEST", "EAST"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChannelMode {
    #[default]
    Insert,
    Extract,
    Disabled,
}

impl ChannelMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_uppercase().as_str() {
            "INSERT" => Some(Self::Insert),
            "EXTRACT" => Some(Self::Extract),
            "DISABLED" => Some(Self::Disabled),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Insert => "INSERT",
            Self::Extract => "EXTRACT",
            Self::Disabled => "DISABLED",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Distribution {
    #[default]
    Nearest,
    Random,
    RoundRobin,
}

impl Distribution {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_uppercase().as_str() {
            "NEAREST" => Some(Self::Nearest),
            "RANDOM" => Some(Self::Random),
            "ROUND_ROBIN" => Some(Self::RoundRobin),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Nearest => "NEAREST",
            Self::Random => "RANDOM",
            Self::RoundRobin => "ROUND_ROBIN",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SignalMode {
    #[default]
    Ignored,
    High,
    Low,
}

impl SignalMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_uppercase().as_str() {
            "IGNORED" => Some(Self::Ignored),
            "HIGH" => Some(Self::High),
            "LOW" => Some(Self::Low),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Ignored => "IGNORED",
            Self::High => "HIGH",
            Self::Low => "LOW",
        }
    }

    pub fn allows(self, signal: i32) -> bool {
        match self {
            Self::Ignored => true,
            Self::High => signal > 0,
            Self::Low => signal == 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Comparator {
    #[default]
    Direct,
    Equal,
    NotEqual,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
}

impl Comparator {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_uppercase().as_str() {
            "DIRECT" => Some(Self::Direct),
            "EQUAL" => Some(Self::Equal),
            "NOT_EQUAL" => Some(Self::NotEqual),
            "GREATER" => Some(Self::Greater),
            "GREATER_OR_EQUAL" => Some(Self::GreaterOrEqual),
            "LESS" => Some(Self::Less),
            "LESS_OR_EQUAL" => Some(Self::LessOrEqual),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Direct => "DIRECT",
            Self::Equal => "EQUAL",
            Self::NotEqual => "NOT_EQUAL",
            Self::Greater => "GREATER",
            Self::GreaterOrEqual => "GREATER_OR_EQUAL",
            Self::Less => "LESS",
            Self::LessOrEqual => "LESS_OR_EQUAL",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Transform {
    #[default]
    Direct,
    Negate,
    Pulse,
    Flip,
}

impl Transform {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_uppercase().as_str() {
            "DIRECT" => Some(Self::Direct),
            "NEGATE" => Some(Self::Negate),
            "PULSE" => Some(Self::Pulse),
            "FLIP" => Some(Self::Flip),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Direct => "DIRECT",
            Self::Negate => "NEGATE",
            Self::Pulse => "PULSE",
            Self::Flip => "FLIP",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MobGroup {
    #[default]
    All,
    Passive,
    Hostile,
}

impl MobGroup {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_uppercase().as_str() {
            "ALL" => Some(Self::All),
            "PASSIVE" => Some(Self::Passive),
            "HOSTILE" => Some(Self::Hostile),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::All => "ALL",
            Self::Passive => "PASSIVE",
            Self::Hostile => "HOSTILE",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgeGroup {
    #[default]
    All,
    Baby,
    Adult,
}

impl AgeGroup {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_uppercase().as_str() {
            "ALL" => Some(Self::All),
            "BABY" => Some(Self::Baby),
            "ADULT" => Some(Self::Adult),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::All => "ALL",
            Self::Baby => "BABY",
            Self::Adult => "ADULT",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ItemFilter {
    pub enabled: bool,
    pub inverted: bool,
    pub items: Vec<ItemTemplate>,
    pub tag: String,
    pub nbt_match: bool,
    pub ignore_durability: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemTemplate {
    pub item: String,
    pub count: i32,
    pub components: Option<Compound>,
}

pub fn default_item_filter() -> ItemFilter {
    ItemFilter {
        enabled: false,
        inverted: false,
        items: Vec::new(),
        tag: AIR.to_string(),
        nbt_match: false,
        ignore_durability: false,
    }
}

impl Default for ItemFilter {
    fn default() -> Self {
        default_item_filter()
    }
}

impl ItemFilter {
    pub fn has_entry(&self) -> bool {
        !self.items.is_empty() || self.tag != AIR
    }

    pub fn allows(&self, host: &dyn Host, resource: &ItemResource) -> bool {
        if !self.enabled {
            return true;
        }
        if !self.has_entry() {
            return true;
        }
        let mut matched = self
            .items
            .iter()
            .any(|template| item_template_matches(host, resource, template, self));
        if !matched && self.tag != AIR {
            matched = item_in_tag(host, resource.item(), &self.tag);
        }
        matched != self.inverted
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FluidFilter {
    pub enabled: bool,
    pub inverted: bool,
    pub fluids: Vec<FluidTemplate>,
    pub tag: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FluidTemplate {
    pub fluid: String,
    pub components: Option<Compound>,
}

pub fn default_fluid_filter() -> FluidFilter {
    FluidFilter {
        enabled: false,
        inverted: false,
        fluids: Vec::new(),
        tag: AIR.to_string(),
    }
}

impl Default for FluidFilter {
    fn default() -> Self {
        default_fluid_filter()
    }
}

impl FluidFilter {
    pub fn has_entry(&self) -> bool {
        !self.fluids.is_empty() || self.tag != AIR
    }

    pub fn allows(&self, host: &dyn Host, resource: &FluidResource) -> bool {
        if !self.enabled || !self.has_entry() {
            return true;
        }
        let fluid_id = fluid_identity_id(host, resource.fluid());
        let mut matched = self
            .fluids
            .iter()
            .any(|template| fluid_template_matches(host, resource, template));
        if !matched && self.tag != AIR {
            matched = fluid_in_tag(host, &fluid_id, &self.tag);
        }
        matched != self.inverted
    }

    pub fn allows_id(&self, host: &dyn Host, fluid_id: &str) -> bool {
        if !self.enabled || !self.has_entry() {
            return true;
        }
        let mut matched = self.fluids.iter().any(|template| template.fluid == fluid_id);
        if !matched && self.tag != AIR {
            matched = fluid_in_tag(host, fluid_id, &self.tag);
        }
        matched != self.inverted
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GasFilter {
    pub enabled: bool,
    pub inverted: bool,
    pub gases: Vec<String>,
    pub tag: String,
}

pub fn default_gas_filter() -> GasFilter {
    GasFilter {
        enabled: false,
        inverted: false,
        gases: Vec::new(),
        tag: AIR.to_string(),
    }
}

impl Default for GasFilter {
    fn default() -> Self {
        default_gas_filter()
    }
}

impl GasFilter {
    pub fn has_entry(&self) -> bool {
        !self.gases.is_empty() || self.tag != AIR
    }

    pub fn allows_id(&self, gas_id: &str) -> bool {
        if !self.enabled {
            return true;
        }
        let matched = self.gases.iter().any(|gas| gas == gas_id);
        matched != self.inverted
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EntityFilter {
    pub enabled: bool,
    pub inverted: bool,
    pub entities: Vec<String>,
    pub tag: String,
    pub mob_group: MobGroup,
    pub age_group: AgeGroup,
}

pub fn default_entity_filter() -> EntityFilter {
    EntityFilter {
        enabled: false,
        inverted: false,
        entities: Vec::new(),
        tag: AIR.to_string(),
        mob_group: MobGroup::All,
        age_group: AgeGroup::All,
    }
}

impl Default for EntityFilter {
    fn default() -> Self {
        default_entity_filter()
    }
}

impl EntityFilter {
    pub fn has_entry(&self) -> bool {
        !self.entities.is_empty() || self.tag != AIR
    }

    pub fn allows(
        &self,
        host: &dyn Host,
        entity_type: &str,
        is_mob: bool,
        hostile: bool,
        baby: Option<bool>,
    ) -> bool {
        if is_mob {
            if self.mob_group == MobGroup::Passive && hostile {
                return false;
            }
            if self.mob_group == MobGroup::Hostile && !hostile {
                return false;
            }
            if self.age_group == AgeGroup::Baby && baby != Some(true) {
                return false;
            }
            if self.age_group == AgeGroup::Adult && baby != Some(false) {
                return false;
            }
        }
        if !self.enabled {
            return true;
        }
        let has_entities = !self.entities.is_empty();
        let has_tag = self.tag != AIR;
        if !has_entities && !has_tag {
            return true;
        }
        let mut matched = has_entities && self.entities.iter().any(|entry| entry == entity_type);
        if !matched && has_tag {
            matched = host.entity_type_in_tag(entity_type, &self.tag);
        }
        matched != self.inverted
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ItemChannel {
    pub enabled: bool,
    pub mode: ChannelMode,
    pub dist: Distribution,
    pub signal: SignalMode,
    pub max_amount: i32,
    pub keep_here: i32,
    pub keep_amount: i32,
    pub slots: String,
    pub filter: ItemFilter,
}

impl Default for ItemChannel {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: ChannelMode::Insert,
            dist: Distribution::Nearest,
            signal: SignalMode::Ignored,
            max_amount: 0,
            keep_here: 0,
            keep_amount: 0,
            slots: String::new(),
            filter: ItemFilter::default(),
        }
    }
}

impl ItemChannel {
    pub fn from_legacy(mode: &str) -> Self {
        let mut channel = Self::default();
        channel.apply_mode(mode);
        channel
    }

    pub fn apply_mode(&mut self, value: &str) {
        match ChannelMode::parse(value) {
            Some(ChannelMode::Disabled) => {
                self.mode = ChannelMode::Disabled;
                self.enabled = false;
            }
            Some(mode) => {
                self.mode = mode;
                self.enabled = true;
            }
            None => {}
        }
    }

    pub fn normalize(&mut self) {
        normalize_common(
            &mut self.enabled,
            &mut self.mode,
            &mut self.dist,
            &mut self.signal,
            &mut self.max_amount,
            Some(&mut self.keep_here),
            Some(&mut self.keep_amount),
            &mut self.slots,
        );
    }

    pub fn slot_mask(&self, size: usize) -> Option<Vec<bool>> {
        slot_mask(&self.slots, size)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FluidChannel {
    pub enabled: bool,
    pub mode: ChannelMode,
    pub dist: Distribution,
    pub signal: SignalMode,
    pub max_amount: i32,
    pub keep_here: i32,
    pub keep_amount: i32,
    pub slots: String,
    pub filter: FluidFilter,
}

impl Default for FluidChannel {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: ChannelMode::Insert,
            dist: Distribution::Nearest,
            signal: SignalMode::Ignored,
            max_amount: 0,
            keep_here: 0,
            keep_amount: 0,
            slots: String::new(),
            filter: FluidFilter::default(),
        }
    }
}

impl FluidChannel {
    pub fn from_legacy(mode: &str) -> Self {
        let mut channel = Self::default();
        channel.apply_mode(mode);
        channel
    }

    pub fn apply_mode(&mut self, value: &str) {
        match ChannelMode::parse(value) {
            Some(ChannelMode::Disabled) => {
                self.mode = ChannelMode::Disabled;
                self.enabled = false;
            }
            Some(mode) => {
                self.mode = mode;
                self.enabled = true;
            }
            None => {}
        }
    }

    pub fn normalize(&mut self) {
        normalize_common(
            &mut self.enabled,
            &mut self.mode,
            &mut self.dist,
            &mut self.signal,
            &mut self.max_amount,
            Some(&mut self.keep_here),
            Some(&mut self.keep_amount),
            &mut self.slots,
        );
    }

    pub fn slot_mask(&self, size: usize) -> Option<Vec<bool>> {
        slot_mask(&self.slots, size)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EnergyChannel {
    pub enabled: bool,
    pub mode: ChannelMode,
    pub dist: Distribution,
    pub signal: SignalMode,
    pub max_amount: i32,
}

impl Default for EnergyChannel {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: ChannelMode::Insert,
            dist: Distribution::Nearest,
            signal: SignalMode::Ignored,
            max_amount: 0,
        }
    }
}

impl EnergyChannel {
    pub fn from_legacy(mode: &str) -> Self {
        let mut channel = Self::default();
        channel.apply_mode(mode);
        channel
    }

    pub fn apply_mode(&mut self, value: &str) {
        match ChannelMode::parse(value) {
            Some(ChannelMode::Disabled) => {
                self.mode = ChannelMode::Disabled;
                self.enabled = false;
            }
            Some(mode) => {
                self.mode = mode;
                self.enabled = true;
            }
            None => {}
        }
    }

    pub fn normalize(&mut self) {
        normalize_common(
            &mut self.enabled,
            &mut self.mode,
            &mut self.dist,
            &mut self.signal,
            &mut self.max_amount,
            None,
            None,
            &mut String::new(),
        );
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RedstoneChannel {
    pub enabled: bool,
    pub mode: ChannelMode,
    pub max_amount: i32,
    pub comparator: Comparator,
    pub transform: Transform,
}

impl Default for RedstoneChannel {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: ChannelMode::Insert,
            max_amount: 0,
            comparator: Comparator::Direct,
            transform: Transform::Direct,
        }
    }
}

impl RedstoneChannel {
    pub fn from_legacy(mode: &str) -> Self {
        let mut channel = Self::default();
        channel.apply_mode(mode);
        channel
    }

    pub fn apply_mode(&mut self, value: &str) {
        match ChannelMode::parse(value) {
            Some(ChannelMode::Disabled) => {
                self.mode = ChannelMode::Disabled;
                self.enabled = false;
            }
            Some(mode) => {
                self.mode = mode;
                self.enabled = true;
            }
            None => {}
        }
    }

    pub fn normalize(&mut self) {
        normalize_mode(&mut self.enabled, &mut self.mode);
        self.max_amount = self.max_amount.max(0);
        if self.max_amount > 15 {
            self.max_amount = 15;
        }
    }

    pub fn filter_signal(&self, signal: i32) -> i32 {
        let value = self.max_amount;
        match self.comparator {
            Comparator::Direct if value > 0 => signal.min(value),
            Comparator::Direct => signal,
            Comparator::Equal if signal == value => signal,
            Comparator::NotEqual if signal != value => signal,
            Comparator::Greater if signal > value => signal,
            Comparator::GreaterOrEqual if signal >= value => signal,
            Comparator::Less if signal < value => signal,
            Comparator::LessOrEqual if signal <= value => signal,
            _ => 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GasChannel {
    pub enabled: bool,
    pub mode: ChannelMode,
    pub dist: Distribution,
    pub signal: SignalMode,
    pub max_amount: i32,
    pub filter: GasFilter,
}

impl Default for GasChannel {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: ChannelMode::Insert,
            dist: Distribution::Nearest,
            signal: SignalMode::Ignored,
            max_amount: 0,
            filter: GasFilter::default(),
        }
    }
}

impl GasChannel {
    pub fn from_legacy(mode: &str) -> Self {
        let mut channel = Self::default();
        channel.apply_mode(mode);
        channel
    }

    pub fn apply_mode(&mut self, value: &str) {
        match ChannelMode::parse(value) {
            Some(ChannelMode::Disabled) => {
                self.mode = ChannelMode::Disabled;
                self.enabled = false;
            }
            Some(mode) => {
                self.mode = mode;
                self.enabled = true;
            }
            None => {}
        }
    }

    pub fn normalize(&mut self) {
        normalize_common(
            &mut self.enabled,
            &mut self.mode,
            &mut self.dist,
            &mut self.signal,
            &mut self.max_amount,
            None,
            None,
            &mut String::new(),
        );
    }
}

pub const ENTITY_CATEGORY_PLAYER: i32 = 1;
pub const ENTITY_CATEGORY_MOB: i32 = 1 << 1;
pub const ENTITY_CATEGORY_ITEM: i32 = 1 << 2;
pub const ENTITY_CATEGORY_XP: i32 = 1 << 3;
pub const ENTITY_CATEGORY_ALL: i32 = ENTITY_CATEGORY_PLAYER
    | ENTITY_CATEGORY_MOB
    | ENTITY_CATEGORY_ITEM
    | ENTITY_CATEGORY_XP;

#[derive(Clone, Debug, PartialEq)]
pub struct EntityChannel {
    pub enabled: bool,
    pub mode: ChannelMode,
    pub dist: Distribution,
    pub signal: SignalMode,
    pub max_amount: i32,
    pub keep_here: i32,
    pub keep_amount: i32,
    pub categories: i32,
    pub filter: EntityFilter,
}

impl Default for EntityChannel {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: ChannelMode::Insert,
            dist: Distribution::Nearest,
            signal: SignalMode::Ignored,
            max_amount: 0,
            keep_here: 0,
            keep_amount: 0,
            categories: ENTITY_CATEGORY_ALL,
            filter: EntityFilter::default(),
        }
    }
}

impl EntityChannel {
    pub fn from_legacy(mode: &str) -> Self {
        let mut channel = Self::default();
        channel.apply_mode(mode);
        channel
    }

    pub fn apply_mode(&mut self, value: &str) {
        match ChannelMode::parse(value) {
            Some(ChannelMode::Disabled) => {
                self.mode = ChannelMode::Disabled;
                self.enabled = false;
            }
            Some(mode) => {
                self.mode = mode;
                self.enabled = true;
            }
            None => {}
        }
    }

    pub fn normalize(&mut self) {
        normalize_common(
            &mut self.enabled,
            &mut self.mode,
            &mut self.dist,
            &mut self.signal,
            &mut self.max_amount,
            Some(&mut self.keep_here),
            Some(&mut self.keep_amount),
            &mut String::new(),
        );
        self.categories &= ENTITY_CATEGORY_ALL;
    }

    pub fn has_category(&self, category: i32) -> bool {
        (self.categories & category) != 0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FaceConfig {
    pub face: usize,
    pub item: ItemChannel,
    pub fluid: FluidChannel,
    pub energy: EnergyChannel,
    pub redstone: RedstoneChannel,
    pub gas: GasChannel,
    pub entity: EntityChannel,
}

impl FaceConfig {
    pub fn empty(face: usize) -> Self {
        Self {
            face,
            item: ItemChannel::default(),
            fluid: FluidChannel::default(),
            energy: EnergyChannel::default(),
            redstone: RedstoneChannel::default(),
            gas: GasChannel::default(),
            entity: EntityChannel::default(),
        }
    }

    pub fn from_saved(saved: &Compound, direction: usize) -> Self {
        let key = format!("face_{}", DIRECTION_NAMES[direction]);
        let Some(Tag::Compound(config)) = field(saved, &key) else {
            return Self::empty(direction);
        };
        Self::from_compound(config, direction)
    }

    pub fn from_compound(config: &Compound, direction: usize) -> Self {
        let mut face = Self::empty(direction);
        face.item = parse_item_channel(field(config, "item"));
        face.fluid = parse_fluid_channel(field(config, "fluid"));
        face.energy = parse_energy_channel(field(config, "energy"));
        face.redstone = parse_redstone_channel(field(config, "redstone"));
        face.gas = parse_gas_channel(field(config, "gas"));
        face.entity = parse_entity_channel(field(config, "entity"));
        face
    }

    pub fn to_nbt(&self) -> Compound {
        let mut compound = Compound::new();
        compound.insert(
            "face".into(),
            Tag::String(DIRECTION_ENUM_NAMES[self.face].into()),
        );
        compound.insert("item".into(), Tag::Compound(item_channel_nbt(&self.item)));
        compound.insert("fluid".into(), Tag::Compound(fluid_channel_nbt(&self.fluid)));
        compound.insert("energy".into(), Tag::Compound(energy_channel_nbt(&self.energy)));
        compound.insert(
            "redstone".into(),
            Tag::Compound(redstone_channel_nbt(&self.redstone)),
        );
        compound.insert("gas".into(), Tag::Compound(gas_channel_nbt(&self.gas)));
        compound.insert("entity".into(), Tag::Compound(entity_channel_nbt(&self.entity)));
        compound
    }

    pub fn save_into(&self, saved: &mut Compound) {
        let key = format!("face_{}", DIRECTION_NAMES[self.face]);
        saved.insert(key.as_str().into(), Tag::Compound(self.to_nbt()));
    }

    pub fn has_transfer_extract(&self) -> bool {
        channel_extracts(self.item.enabled, self.item.mode)
            || channel_extracts(self.fluid.enabled, self.fluid.mode)
            || channel_extracts(self.energy.enabled, self.energy.mode)
            || channel_extracts(self.gas.enabled, self.gas.mode)
            || channel_extracts(self.entity.enabled, self.entity.mode)
    }

    pub fn has_extract(&self) -> bool {
        self.has_transfer_extract() || channel_extracts(self.redstone.enabled, self.redstone.mode)
    }

    pub fn is_disabled(&self) -> bool {
        self.item.mode == ChannelMode::Disabled
            || self.fluid.mode == ChannelMode::Disabled
            || self.energy.mode == ChannelMode::Disabled
            || self.redstone.mode == ChannelMode::Disabled
            || self.gas.mode == ChannelMode::Disabled
            || self.entity.mode == ChannelMode::Disabled
    }

    pub fn channel_mode(&self, channel: &str) -> ChannelMode {
        match channel {
            "item" => self.item.mode,
            "fluid" => self.fluid.mode,
            "energy" => self.energy.mode,
            "redstone" => self.redstone.mode,
            "gas" => self.gas.mode,
            _ => self.entity.mode,
        }
    }

    pub fn set_channel_mode(&mut self, channel: &str, mode: ChannelMode) {
        let enabled = mode != ChannelMode::Disabled;
        match channel {
            "item" => {
                self.item.mode = mode;
                self.item.enabled = enabled;
            }
            "fluid" => {
                self.fluid.mode = mode;
                self.fluid.enabled = enabled;
            }
            "energy" => {
                self.energy.mode = mode;
                self.energy.enabled = enabled;
            }
            "redstone" => {
                self.redstone.mode = mode;
                self.redstone.enabled = enabled;
            }
            "gas" => {
                self.gas.mode = mode;
                self.gas.enabled = enabled;
            }
            _ => {
                self.entity.mode = mode;
                self.entity.enabled = enabled;
            }
        }
    }

    pub fn toggle_channel(&mut self, channel: &str) {
        let current = self.channel_mode(channel);
        let next = if current == ChannelMode::Extract {
            ChannelMode::Insert
        } else {
            ChannelMode::Extract
        };
        self.set_channel_mode(channel, next);
    }
}

pub struct CableConfig;

impl CableConfig {
    pub const MAX_HOPS: usize = 64;
    pub const ENTITY_SCAN_RADIUS: i32 = 1;
    pub const TICKS: [i64; 4] = [20, 15, 10, 5];

    pub fn max_width(tier: usize) -> f64 {
        match tier {
            0 => 1.0,
            1 => 1.5,
            2 => 2.5,
            _ => 4.0,
        }
    }

    pub fn max_height(tier: usize) -> f64 {
        match tier {
            0 => 1.0,
            1 => 2.0,
            2 => 3.0,
            _ => 4.0,
        }
    }

    pub fn max_size(tier: usize) -> f64 {
        Self::max_width(tier).max(Self::max_height(tier))
    }

    pub fn extract_only_connected() -> bool {
        true
    }

    pub fn entity_scan_radius(_tier: usize) -> i32 {
        Self::ENTITY_SCAN_RADIUS
    }

    pub fn entity_blocked(_id: &str) -> bool {
        false
    }

    pub fn entity_transfer_bosses() -> bool {
        true
    }

    pub fn entity_transfer_players() -> bool {
        true
    }

    pub fn entity_transfer_named() -> bool {
        true
    }

    pub fn cauldron_fluid_interaction() -> bool {
        true
    }
}

pub fn slot_mask(value: &str, size: usize) -> Option<Vec<bool>> {
    if value.trim().is_empty() || size == 0 {
        return None;
    }
    let mut mask = vec![false; size];
    let mut any = false;
    for token in value.split(',') {
        let Ok(number) = token.trim().parse::<i64>() else {
            continue;
        };
        let Some(index) = number.checked_sub(1).and_then(|slot| usize::try_from(slot).ok()) else {
            continue;
        };
        if index < size {
            mask[index] = true;
            any = true;
        }
    }
    any.then_some(mask)
}

fn channel_extracts(enabled: bool, mode: ChannelMode) -> bool {
    enabled && mode == ChannelMode::Extract
}

fn normalize_mode(enabled: &mut bool, mode: &mut ChannelMode) {
    if *mode == ChannelMode::Disabled {
        *enabled = false;
    } else if !*enabled {
        *mode = ChannelMode::Disabled;
    }
}

#[allow(clippy::too_many_arguments)]
fn normalize_common(
    enabled: &mut bool,
    mode: &mut ChannelMode,
    dist: &mut Distribution,
    signal: &mut SignalMode,
    max_amount: &mut i32,
    keep_here: Option<&mut i32>,
    keep_amount: Option<&mut i32>,
    slots: &mut String,
) {
    normalize_mode(enabled, mode);
    *max_amount = (*max_amount).max(0);
    if let Some(keep) = keep_here {
        *keep = (*keep).max(0);
    }
    if let Some(keep) = keep_amount {
        *keep = (*keep).max(0);
    }
    let trimmed = slots.trim();
    let cutoff = trimmed
        .char_indices()
        .map(|(index, ch)| index + ch.len_utf8())
        .take_while(|end| *end <= MAX_SLOTS_LEN)
        .last()
        .unwrap_or(0);
    *slots = trimmed[..cutoff].to_string();
    let _ = (dist, signal);
}

pub(crate) fn field<'a>(compound: &'a Compound, name: &str) -> Option<&'a Tag> {
    compound
        .iter()
        .find(|(key, _)| key.to_string_lossy() == name)
        .map(|(_, value)| value)
}

fn read_bool(compound: &Compound, name: &str, default: bool) -> bool {
    match field(compound, name) {
        Some(Tag::Byte(value)) => *value != 0,
        Some(Tag::Int(value)) => *value != 0,
        _ => default,
    }
}

fn read_i32(compound: &Compound, name: &str, default: i32) -> i32 {
    match field(compound, name) {
        Some(Tag::Int(value)) => *value,
        Some(Tag::Short(value)) => *value as i32,
        Some(Tag::Byte(value)) => *value as i32,
        _ => default,
    }
}

fn read_string(compound: &Compound, name: &str) -> Option<String> {
    match field(compound, name) {
        Some(Tag::String(value)) => Some(value.to_string_lossy()),
        _ => None,
    }
}

fn read_enum<T>(compound: &Compound, name: &str, parse: impl Fn(&str) -> Option<T>, default: T) -> T {
    read_string(compound, name)
        .and_then(|value| parse(&value))
        .unwrap_or(default)
}

fn parse_item_channel(tag: Option<&Tag>) -> ItemChannel {
    match tag {
        Some(Tag::String(mode)) => ItemChannel::from_legacy(&mode.to_string_lossy()),
        Some(Tag::Compound(compound)) => {
            let mut channel = ItemChannel {
                enabled: read_bool(compound, "enabled", true),
                mode: read_enum(compound, "mode", ChannelMode::parse, ChannelMode::Insert),
                dist: read_enum(compound, "dist", Distribution::parse, Distribution::Nearest),
                signal: read_enum(compound, "signal", SignalMode::parse, SignalMode::Ignored),
                max_amount: read_i32(compound, "maxAmount", 0),
                keep_here: read_i32(compound, "keepHere", 0),
                keep_amount: read_i32(compound, "keepAmount", 0),
                slots: read_string(compound, "slots").unwrap_or_default(),
                filter: match field(compound, "filter") {
                    Some(Tag::Compound(filter)) => parse_item_filter(filter),
                    _ => ItemFilter::default(),
                },
            };
            channel.normalize();
            channel
        }
        _ => ItemChannel::default(),
    }
}

fn parse_item_filter(compound: &Compound) -> ItemFilter {
    let mut items = Vec::new();
    if let Some(Tag::List(list)) = field(compound, "items") {
        for entry in list {
            if let Tag::Compound(entry) = entry
                && let Some(template) = parse_item_template(entry)
            {
                items.push(template);
            }
        }
    }
    if let Some(Tag::Compound(legacy)) = field(compound, "item")
        && let Some(template) = parse_item_template(legacy)
    {
        items.push(template);
    }
    let mut seen = Vec::<ItemTemplate>::new();
    items.retain(|template| {
        if seen.contains(template) || seen.len() >= MAX_FILTER_ENTRIES {
            false
        } else {
            seen.push(template.clone());
            true
        }
    });
    ItemFilter {
        enabled: read_bool(compound, "enabled", false),
        inverted: read_bool(compound, "inverted", false),
        items,
        tag: read_identifier(compound, "tag").unwrap_or_else(|| AIR.to_string()),
        nbt_match: read_bool(compound, "nbtMatch", false),
        ignore_durability: read_bool(compound, "ignoreDurability", false),
    }
}

fn parse_item_template(compound: &Compound) -> Option<ItemTemplate> {
    let item = read_string(compound, "item").or_else(|| read_string(compound, "id"))?;
    Some(ItemTemplate {
        item: normalize_identifier(&item),
        count: 1,
        components: match field(compound, "components") {
            Some(Tag::Compound(patch)) if !patch.is_empty() => Some(patch.clone()),
            _ => None,
        },
    })
}

fn parse_fluid_channel(tag: Option<&Tag>) -> FluidChannel {
    match tag {
        Some(Tag::String(mode)) => FluidChannel::from_legacy(&mode.to_string_lossy()),
        Some(Tag::Compound(compound)) => {
            let mut channel = FluidChannel {
                enabled: read_bool(compound, "enabled", true),
                mode: read_enum(compound, "mode", ChannelMode::parse, ChannelMode::Insert),
                dist: read_enum(compound, "dist", Distribution::parse, Distribution::Nearest),
                signal: read_enum(compound, "signal", SignalMode::parse, SignalMode::Ignored),
                max_amount: read_i32(compound, "maxAmount", 0),
                keep_here: read_i32(compound, "keepHere", 0),
                keep_amount: read_i32(compound, "keepAmount", 0),
                slots: read_string(compound, "slots").unwrap_or_default(),
                filter: match field(compound, "filter") {
                    Some(Tag::Compound(filter)) => parse_fluid_filter(filter),
                    _ => FluidFilter::default(),
                },
            };
            channel.normalize();
            channel
        }
        _ => FluidChannel::default(),
    }
}

fn parse_fluid_filter(compound: &Compound) -> FluidFilter {
    let mut fluids = Vec::new();
    if let Some(Tag::List(list)) = field(compound, "fluids") {
        for entry in list {
            if let Tag::Compound(entry) = entry
                && let Some(template) = parse_fluid_template(entry)
            {
                fluids.push(template);
            }
        }
    }
    if let Some(Tag::Compound(legacy)) = field(compound, "fluid")
        && let Some(template) = parse_fluid_template(legacy)
    {
        fluids.push(template);
    }
    let mut seen = Vec::<FluidTemplate>::new();
    fluids.retain(|template| {
        if seen.contains(template) || seen.len() >= MAX_FILTER_ENTRIES {
            false
        } else {
            seen.push(template.clone());
            true
        }
    });
    FluidFilter {
        enabled: read_bool(compound, "enabled", false),
        inverted: read_bool(compound, "inverted", false),
        fluids,
        tag: read_identifier(compound, "tag").unwrap_or_else(|| AIR.to_string()),
    }
}

fn parse_fluid_template(compound: &Compound) -> Option<FluidTemplate> {
    let fluid = read_string(compound, "fluid").or_else(|| read_string(compound, "id"))?;
    Some(FluidTemplate {
        fluid: normalize_identifier(&fluid),
        components: match field(compound, "components") {
            Some(Tag::Compound(patch)) if !patch.is_empty() => Some(patch.clone()),
            _ => None,
        },
    })
}

fn parse_energy_channel(tag: Option<&Tag>) -> EnergyChannel {
    match tag {
        Some(Tag::String(mode)) => EnergyChannel::from_legacy(&mode.to_string_lossy()),
        Some(Tag::Compound(compound)) => {
            let mut channel = EnergyChannel {
                enabled: read_bool(compound, "enabled", true),
                mode: read_enum(compound, "mode", ChannelMode::parse, ChannelMode::Insert),
                dist: read_enum(compound, "dist", Distribution::parse, Distribution::Nearest),
                signal: read_enum(compound, "signal", SignalMode::parse, SignalMode::Ignored),
                max_amount: read_i32(compound, "maxAmount", 0),
            };
            channel.normalize();
            channel
        }
        _ => EnergyChannel::default(),
    }
}

fn parse_redstone_channel(tag: Option<&Tag>) -> RedstoneChannel {
    match tag {
        Some(Tag::String(mode)) => RedstoneChannel::from_legacy(&mode.to_string_lossy()),
        Some(Tag::Compound(compound)) => {
            let mut channel = RedstoneChannel {
                enabled: read_bool(compound, "enabled", true),
                mode: read_enum(compound, "mode", ChannelMode::parse, ChannelMode::Insert),
                max_amount: read_i32(compound, "maxAmount", 0),
                comparator: read_enum(compound, "comparator", Comparator::parse, Comparator::Direct),
                transform: read_enum(compound, "transform", Transform::parse, Transform::Direct),
            };
            channel.normalize();
            channel
        }
        _ => RedstoneChannel::default(),
    }
}

fn parse_gas_channel(tag: Option<&Tag>) -> GasChannel {
    match tag {
        Some(Tag::String(mode)) => GasChannel::from_legacy(&mode.to_string_lossy()),
        Some(Tag::Compound(compound)) => {
            let mut channel = GasChannel {
                enabled: read_bool(compound, "enabled", true),
                mode: read_enum(compound, "mode", ChannelMode::parse, ChannelMode::Insert),
                dist: read_enum(compound, "dist", Distribution::parse, Distribution::Nearest),
                signal: read_enum(compound, "signal", SignalMode::parse, SignalMode::Ignored),
                max_amount: read_i32(compound, "maxAmount", 0),
                filter: match field(compound, "filter") {
                    Some(Tag::Compound(filter)) => parse_gas_filter(filter),
                    _ => GasFilter::default(),
                },
            };
            channel.normalize();
            channel
        }
        _ => GasChannel::default(),
    }
}

fn parse_gas_filter(compound: &Compound) -> GasFilter {
    let mut gases = identifiers_from_list(field(compound, "gases"));
    if let Some(legacy) = read_identifier(compound, "gas")
        && legacy != AIR
        && !gases.contains(&legacy)
    {
        gases.push(legacy);
    }
    gases.truncate(MAX_FILTER_ENTRIES);
    GasFilter {
        enabled: read_bool(compound, "enabled", false),
        inverted: read_bool(compound, "inverted", false),
        gases,
        tag: read_identifier(compound, "tag").unwrap_or_else(|| AIR.to_string()),
    }
}

fn parse_entity_channel(tag: Option<&Tag>) -> EntityChannel {
    match tag {
        Some(Tag::String(mode)) => EntityChannel::from_legacy(&mode.to_string_lossy()),
        Some(Tag::Compound(compound)) => {
            let default = EntityChannel::default();
            let mut channel = EntityChannel {
                enabled: read_bool(compound, "enabled", true),
                mode: read_enum(compound, "mode", ChannelMode::parse, ChannelMode::Insert),
                dist: read_enum(compound, "dist", Distribution::parse, Distribution::Nearest),
                signal: read_enum(compound, "signal", SignalMode::parse, SignalMode::Ignored),
                max_amount: read_i32(compound, "maxAmount", 0),
                keep_here: read_i32(compound, "keepHere", 0),
                keep_amount: read_i32(compound, "keepAmount", 0),
                categories: read_i32(compound, "categories", default.categories),
                filter: match field(compound, "filter") {
                    Some(Tag::Compound(filter)) => parse_entity_filter(filter),
                    _ => EntityFilter::default(),
                },
            };
            channel.normalize();
            channel
        }
        _ => EntityChannel::default(),
    }
}

fn parse_entity_filter(compound: &Compound) -> EntityFilter {
    let mut entities = identifiers_from_list(field(compound, "entities"));
    if let Some(legacy) = read_identifier(compound, "entity")
        && legacy != AIR
        && !entities.contains(&legacy)
    {
        entities.push(legacy);
    }
    entities.truncate(MAX_FILTER_ENTRIES);
    EntityFilter {
        enabled: read_bool(compound, "enabled", false),
        inverted: read_bool(compound, "inverted", false),
        entities,
        tag: read_identifier(compound, "tag").unwrap_or_else(|| AIR.to_string()),
        mob_group: read_enum(compound, "mobGroup", MobGroup::parse, MobGroup::All),
        age_group: read_enum(compound, "ageGroup", AgeGroup::parse, AgeGroup::All),
    }
}

fn identifiers_from_list(tag: Option<&Tag>) -> Vec<String> {
    let Some(Tag::List(list)) = tag else {
        return Vec::new();
    };
    let mut output = Vec::new();
    for entry in list {
        let Some(Tag::String(value)) = Some(entry) else {
            continue;
        };
        let id = normalize_identifier(&value.to_string_lossy());
        if id != AIR && !output.contains(&id) {
            output.push(id);
        }
    }
    output
}

fn read_identifier(compound: &Compound, name: &str) -> Option<String> {
    read_string(compound, name).map(|value| normalize_identifier(&value))
}

fn normalize_identifier(value: &str) -> String {
    let id = value.trim();
    if id.contains(':') {
        id.to_string()
    } else {
        format!("minecraft:{id}")
    }
}

fn item_channel_nbt(channel: &ItemChannel) -> Compound {
    let mut compound = channel_common_nbt(
        channel.enabled,
        channel.mode,
        channel.dist,
        channel.signal,
        channel.max_amount,
        Some(channel.keep_here),
        Some(channel.keep_amount),
        Some(&channel.slots),
    );
    compound.insert("filter".into(), Tag::Compound(item_filter_nbt(&channel.filter)));
    compound
}

fn fluid_channel_nbt(channel: &FluidChannel) -> Compound {
    let mut compound = channel_common_nbt(
        channel.enabled,
        channel.mode,
        channel.dist,
        channel.signal,
        channel.max_amount,
        Some(channel.keep_here),
        Some(channel.keep_amount),
        Some(&channel.slots),
    );
    compound.insert("filter".into(), Tag::Compound(fluid_filter_nbt(&channel.filter)));
    compound
}

fn energy_channel_nbt(channel: &EnergyChannel) -> Compound {
    channel_common_nbt(
        channel.enabled,
        channel.mode,
        channel.dist,
        channel.signal,
        channel.max_amount,
        None,
        None,
        None,
    )
}

fn redstone_channel_nbt(channel: &RedstoneChannel) -> Compound {
    let mut compound = Compound::new();
    bool_field(&mut compound, "enabled", channel.enabled);
    string_field(&mut compound, "mode", channel.mode.name());
    int_field(&mut compound, "maxAmount", channel.max_amount);
    string_field(&mut compound, "comparator", channel.comparator.name());
    string_field(&mut compound, "transform", channel.transform.name());
    compound
}

fn gas_channel_nbt(channel: &GasChannel) -> Compound {
    let mut compound = channel_common_nbt(
        channel.enabled,
        channel.mode,
        channel.dist,
        channel.signal,
        channel.max_amount,
        None,
        None,
        None,
    );
    compound.insert("filter".into(), Tag::Compound(gas_filter_nbt(&channel.filter)));
    compound
}

fn entity_channel_nbt(channel: &EntityChannel) -> Compound {
    let mut compound = channel_common_nbt(
        channel.enabled,
        channel.mode,
        channel.dist,
        channel.signal,
        channel.max_amount,
        Some(channel.keep_here),
        Some(channel.keep_amount),
        None,
    );
    int_field(&mut compound, "categories", channel.categories);
    compound.insert("filter".into(), Tag::Compound(entity_filter_nbt(&channel.filter)));
    compound
}

#[allow(clippy::too_many_arguments)]
fn channel_common_nbt(
    enabled: bool,
    mode: ChannelMode,
    dist: Distribution,
    signal: SignalMode,
    max_amount: i32,
    keep_here: Option<i32>,
    keep_amount: Option<i32>,
    slots: Option<&str>,
) -> Compound {
    let mut compound = Compound::new();
    bool_field(&mut compound, "enabled", enabled);
    string_field(&mut compound, "mode", mode.name());
    string_field(&mut compound, "dist", dist.name());
    string_field(&mut compound, "signal", signal.name());
    int_field(&mut compound, "maxAmount", max_amount);
    if let Some(value) = keep_here {
        int_field(&mut compound, "keepHere", value);
    }
    if let Some(value) = keep_amount {
        int_field(&mut compound, "keepAmount", value);
    }
    if let Some(value) = slots {
        string_field(&mut compound, "slots", value);
    }
    compound
}

fn item_filter_nbt(filter: &ItemFilter) -> Compound {
    let mut compound = Compound::new();
    bool_field(&mut compound, "enabled", filter.enabled);
    bool_field(&mut compound, "inverted", filter.inverted);
    let items: Vec<Tag> = filter
        .items
        .iter()
        .map(|template| Tag::Compound(item_template_nbt(template)))
        .collect();
    compound.insert("items".into(), Tag::List(items));
    string_field(&mut compound, "tag", &filter.tag);
    bool_field(&mut compound, "nbtMatch", filter.nbt_match);
    bool_field(&mut compound, "ignoreDurability", filter.ignore_durability);
    compound
}

fn item_template_nbt(template: &ItemTemplate) -> Compound {
    let mut compound = Compound::new();
    string_field(&mut compound, "id", &template.item);
    int_field(&mut compound, "count", template.count.clamp(1, 99));
    if let Some(components) = &template.components {
        compound.insert("components".into(), Tag::Compound(components.clone()));
    }
    compound
}

fn fluid_filter_nbt(filter: &FluidFilter) -> Compound {
    let mut compound = Compound::new();
    bool_field(&mut compound, "enabled", filter.enabled);
    bool_field(&mut compound, "inverted", filter.inverted);
    let fluids: Vec<Tag> = filter
        .fluids
        .iter()
        .map(|template| Tag::Compound(fluid_template_nbt(template)))
        .collect();
    compound.insert("fluids".into(), Tag::List(fluids));
    string_field(&mut compound, "tag", &filter.tag);
    compound
}

fn fluid_template_nbt(template: &FluidTemplate) -> Compound {
    let mut compound = Compound::new();
    string_field(&mut compound, "id", &template.fluid);
    int_field(&mut compound, "amount", 1000);
    if let Some(components) = &template.components {
        compound.insert("components".into(), Tag::Compound(components.clone()));
    }
    compound
}

fn gas_filter_nbt(filter: &GasFilter) -> Compound {
    let mut compound = Compound::new();
    bool_field(&mut compound, "enabled", filter.enabled);
    bool_field(&mut compound, "inverted", filter.inverted);
    compound.insert(
        "gases".into(),
        Tag::List(filter.gases.iter().map(|gas| Tag::String(gas.as_str().into())).collect()),
    );
    string_field(&mut compound, "tag", &filter.tag);
    compound
}

fn entity_filter_nbt(filter: &EntityFilter) -> Compound {
    let mut compound = Compound::new();
    bool_field(&mut compound, "enabled", filter.enabled);
    bool_field(&mut compound, "inverted", filter.inverted);
    compound.insert(
        "entities".into(),
        Tag::List(
            filter
                .entities
                .iter()
                .map(|entity| Tag::String(entity.as_str().into()))
                .collect(),
        ),
    );
    string_field(&mut compound, "tag", &filter.tag);
    string_field(&mut compound, "mobGroup", filter.mob_group.name());
    string_field(&mut compound, "ageGroup", filter.age_group.name());
    compound
}

fn bool_field(compound: &mut Compound, name: &str, value: bool) {
    compound.insert(name.into(), Tag::Byte(i8::from(value)));
}

fn int_field(compound: &mut Compound, name: &str, value: i32) {
    compound.insert(name.into(), Tag::Int(value));
}

fn string_field(compound: &mut Compound, name: &str, value: &str) {
    compound.insert(name.into(), Tag::String(value.into()));
}

fn item_template_matches(
    host: &dyn Host,
    resource: &ItemResource,
    template: &ItemTemplate,
    filter: &ItemFilter,
) -> bool {
    if resource.item().id(host) != template.item {
        return false;
    }
    if !filter.nbt_match {
        return true;
    }
    let stack = resource.as_stack();
    let mut actual = stack
        .components()
        .map(|components| components.as_nbt().clone())
        .unwrap_or_default();
    if let Some(damage) = stack.damage_component() {
        actual.insert(
            "minecraft:damage".into(),
            i32::try_from(damage).map_or_else(|_| Tag::Long(i64::from(damage)), Tag::Int),
        );
    }
    let empty = Compound::new();
    let expected = template.components.as_ref().unwrap_or(&empty);
    components_match(&actual, expected, filter.ignore_durability)
}

fn ignored_durability_component(key: &str, ignore_durability: bool) -> bool {
    ignore_durability && (key == "minecraft:damage" || key == "!minecraft:damage")
}

fn components_match(actual: &Compound, expected: &Compound, ignore_durability: bool) -> bool {
    let actual_len = actual
        .iter()
        .filter(|(key, _)| !ignored_durability_component(&key.to_string_lossy(), ignore_durability))
        .count();
    let expected_len = expected
        .iter()
        .filter(|(key, _)| !ignored_durability_component(&key.to_string_lossy(), ignore_durability))
        .count();
    if actual_len != expected_len {
        return false;
    }
    expected.iter().all(|(key, value)| {
        let key = key.to_string_lossy();
        if ignored_durability_component(&key, ignore_durability) {
            return true;
        }
        field(actual, &key).is_some_and(|actual| same_component_value(&key, actual, value))
    })
}

fn same_component_value(id: &str, actual: &Tag, expected: &Tag) -> bool {
    let id = id.strip_prefix('!').unwrap_or(id);
    let coded = id.starts_with("minecraft:")
        && !matches!(
            id,
            "minecraft:custom_data"
                | "minecraft:bucket_entity_data"
                | "minecraft:entity_data"
                | "minecraft:block_entity_data"
        );
    if coded {
        same_coded(actual, expected)
    } else {
        actual == expected
    }
}

fn same_coded(actual: &Tag, expected: &Tag) -> bool {
    enum Number {
        Integer(i64),
        Float(f32),
        Double(f64),
    }
    let number = |tag: &Tag| match *tag {
        Tag::Byte(v) => Some(Number::Integer(v.into())),
        Tag::Short(v) => Some(Number::Integer(v.into())),
        Tag::Int(v) => Some(Number::Integer(v.into())),
        Tag::Long(v) => Some(Number::Integer(v)),
        Tag::Float(bits) => Some(Number::Float(f32::from_bits(bits))),
        Tag::Double(bits) => Some(Number::Double(f64::from_bits(bits))),
        _ => None,
    };
    if let (Some(actual), Some(expected)) = (number(actual), number(expected)) {
        let as_float = |number: &Number| match *number {
            Number::Integer(v) => v as f32,
            Number::Float(v) => v,
            Number::Double(v) => v as f32,
        };
        let as_double = |number: &Number| match *number {
            Number::Integer(v) => v as f64,
            Number::Float(v) => v.into(),
            Number::Double(v) => v,
        };
        return match (&actual, &expected) {
            (Number::Integer(a), Number::Integer(b)) => a == b,
            (Number::Float(_), _) | (_, Number::Float(_)) => {
                as_float(&actual) == as_float(&expected)
            }
            _ => as_double(&actual) == as_double(&expected),
        };
    }
    let list = |tag: &Tag| -> Option<Vec<Tag>> {
        Some(match tag {
            Tag::List(items) => items.clone(),
            Tag::ByteArray(items) => items.iter().map(|&v| Tag::Byte(v as i8)).collect(),
            Tag::IntArray(items) => items.iter().map(|&v| Tag::Int(v)).collect(),
            Tag::LongArray(items) => items.iter().map(|&v| Tag::Long(v)).collect(),
            _ => return None,
        })
    };
    if let (Some(actual), Some(expected)) = (list(actual), list(expected)) {
        return actual.len() == expected.len()
            && actual
                .iter()
                .zip(&expected)
                .all(|(actual, expected)| same_coded(actual, expected));
    }
    match (actual, expected) {
        (Tag::Compound(actual), Tag::Compound(expected)) => {
            actual.len() == expected.len()
                && actual.iter().all(|(key, actual)| {
                    expected
                        .get(key)
                        .is_some_and(|expected| same_coded(actual, expected))
                })
        }
        _ => actual == expected,
    }
}

fn fluid_identity_id(host: &dyn Host, identity: &FluidIdentity) -> String {
    match identity {
        FluidIdentity::Resolved(key) => key.id(host),
        FluidIdentity::Unresolved(unresolved) => unresolved.id(host),
        _ => String::new(),
    }
}

fn fluid_template_matches(
    host: &dyn Host,
    resource: &FluidResource,
    template: &FluidTemplate,
) -> bool {
    if fluid_identity_id(host, resource.fluid()) != template.fluid {
        return false;
    }
    let stack = resource.to_stack(1);
    let empty = Compound::new();
    let actual = stack
        .components
        .as_deref()
        .map(|components| components.as_nbt())
        .unwrap_or(&empty);
    match &template.components {
        Some(expected) => components_match(actual, expected, false),
        None => actual.is_empty(),
    }
}

fn item_in_tag(host: &dyn Host, item: ItemKey, tag: &str) -> bool {
    let Ok(identifier) = Identifier::parse(tag) else {
        return false;
    };
    let Some(key) = host.tags().key(&identifier) else {
        return false;
    };
    host.tags().is_in_tag(item, key) == Some(true)
}

fn fluid_in_tag(host: &dyn Host, fluid: &str, tag: &str) -> bool {
    host.fluid_in_tag(fluid, tag) == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::prelude::ItemsHost;
    use mod_api::testing::FakeHost;
    use mod_api::ItemStack;

    fn host_with_item(item: &str) -> FakeHost {
        let mut host = FakeHost::new();
        let id = Identifier::parse(item).unwrap();
        host.registries.resolve_items([id]).unwrap();
        host.registries
            .item_component(item, "minecraft:max_stack_size", Tag::Int(64));
        host.registries
            .item_component(item, "minecraft:max_damage", Tag::Int(100));
        host
    }

    fn stack(host: &FakeHost, item: &str) -> ItemStack {
        let id = Identifier::parse(item).unwrap();
        let key = host.item_key(&id).unwrap();
        ItemStack::new(key, 1).unwrap()
    }

    fn template(item: &str, components: Option<Compound>) -> ItemTemplate {
        ItemTemplate {
            item: item.to_string(),
            count: 1,
            components,
        }
    }

    fn enabled_filter(
        items: Vec<ItemTemplate>,
        nbt_match: bool,
        ignore_durability: bool,
    ) -> ItemFilter {
        ItemFilter {
            enabled: true,
            items,
            nbt_match,
            ignore_durability,
            ..Default::default()
        }
    }

    #[test]
    fn empty_filters_allow_even_when_inverted() {
        let host = host_with_item("minecraft:stone");
        let stone = ItemResource::of(&stack(&host, "minecraft:stone"));
        let empty_item = ItemFilter {
            enabled: true,
            inverted: true,
            ..Default::default()
        };
        assert!(empty_item.allows(&host, &stone));

        let matching_item = ItemFilter {
            items: vec![template("minecraft:stone", None)],
            ..empty_item
        };
        assert!(!matching_item.allows(&host, &stone));

        let empty_fluid = FluidFilter {
            enabled: true,
            inverted: true,
            ..Default::default()
        };
        assert!(empty_fluid.allows_id(&host, "minecraft:water"));

        let matching_fluid = FluidFilter {
            fluids: vec![FluidTemplate {
                fluid: "minecraft:water".to_string(),
                components: None,
            }],
            ..empty_fluid
        };
        assert!(!matching_fluid.allows_id(&host, "minecraft:water"));
        assert!(matching_fluid.allows_id(&host, "minecraft:lava"));
    }

    #[test]
    fn slot_mask_matches_java_slot_selection() {
        assert_eq!(slot_mask("", 4), None);
        assert_eq!(slot_mask("   ", 4), None);
        assert_eq!(slot_mask("1", 0), None);
        assert_eq!(slot_mask("0", 4), None);
        assert_eq!(slot_mask("5", 4), None);
        assert_eq!(slot_mask("bad", 4), None);
        assert_eq!(slot_mask("1-3", 4), None);
        assert_eq!(
            slot_mask("2", 4),
            Some(vec![false, true, false, false])
        );
        assert_eq!(
            slot_mask("1, 4", 4),
            Some(vec![true, false, false, true])
        );
        assert_eq!(
            slot_mask("1,bad,99,2", 4),
            Some(vec![true, true, false, false])
        );
    }

    #[test]
    fn item_filter_matches_java_component_semantics() {
        let host = host_with_item("minecraft:stone");
        let plain_template = template("minecraft:stone", None);
        let base = stack(&host, "minecraft:stone");
        let plain = ItemResource::of(&base);

        let exact = enabled_filter(vec![plain_template.clone()], true, false);
        assert!(exact.allows(&host, &plain));

        let mut damaged_stack = base.clone();
        damaged_stack.set_damage(5);
        let damaged = ItemResource::of(&damaged_stack);
        assert!(!exact.allows(&host, &damaged));

        let ignore_durability = enabled_filter(vec![plain_template.clone()], true, true);
        assert!(ignore_durability.allows(&host, &damaged));

        let ignore_components = enabled_filter(vec![plain_template], false, false);
        assert!(ignore_components.allows(&host, &damaged));

        let mut custom = Compound::new();
        custom.insert("custom:tag".into(), Tag::String("x".into()));
        let mut tagged_stack = base.clone();
        tagged_stack.set_components(custom.clone()).unwrap();
        let tagged = ItemResource::of(&tagged_stack);
        assert!(!exact.allows(&host, &tagged));

        let matching = enabled_filter(vec![template("minecraft:stone", Some(custom.clone()))], true, false);
        assert!(matching.allows(&host, &tagged));

        let mut other = Compound::new();
        other.insert("custom:tag".into(), Tag::String("y".into()));
        let mismatch = enabled_filter(vec![template("minecraft:stone", Some(other.clone()))], true, false);
        assert!(!mismatch.allows(&host, &tagged));
        let ignored_mismatch =
            enabled_filter(vec![template("minecraft:stone", Some(other))], false, false);
        assert!(ignored_mismatch.allows(&host, &tagged));

        let mut damaged_tagged_stack = tagged_stack.clone();
        damaged_tagged_stack.set_damage(5);
        let damaged_tagged = ItemResource::of(&damaged_tagged_stack);
        let mut damaged_components = custom.clone();
        damaged_components.insert("minecraft:damage".into(), Tag::Int(5));
        let matching_damage = enabled_filter(
            vec![template("minecraft:stone", Some(damaged_components))],
            true,
            false,
        );
        assert!(matching_damage.allows(&host, &damaged_tagged));

        for damage in [Tag::Byte(5), Tag::Short(5), Tag::Long(5), Tag::Int(5)] {
            let mut components = custom.clone();
            components.insert("minecraft:damage".into(), damage);
            let filter = enabled_filter(
                vec![template("minecraft:stone", Some(components))],
                true,
                false,
            );
            assert!(
                filter.allows(&host, &damaged_tagged),
                "vanilla component values compare through the codec"
            );
        }

        let mut numeric_components = Compound::new();
        numeric_components.insert("custom:number".into(), Tag::Int(5));
        let mut numeric_stack = base.clone();
        numeric_stack.set_components(numeric_components).unwrap();
        let numeric = ItemResource::of(&numeric_stack);
        let matching_number = enabled_filter(
            vec![template("minecraft:stone", Some(Compound::from_iter([(
                "custom:number".into(),
                Tag::Int(5),
            )])))],
            true,
            false,
        );
        assert!(matching_number.allows(&host, &numeric));
        let mismatched_number = enabled_filter(
            vec![template("minecraft:stone", Some(Compound::from_iter([(
                "custom:number".into(),
                Tag::Byte(5),
            )])))],
            true,
            false,
        );
        assert!(!mismatched_number.allows(&host, &numeric));

        let mut wrong_damage_components = custom.clone();
        wrong_damage_components.insert("minecraft:damage".into(), Tag::Int(6));
        let wrong_damage = enabled_filter(
            vec![template("minecraft:stone", Some(wrong_damage_components.clone()))],
            true,
            false,
        );
        assert!(!wrong_damage.allows(&host, &damaged_tagged));
        let ignored_damage = enabled_filter(
            vec![template("minecraft:stone", Some(wrong_damage_components))],
            true,
            true,
        );
        assert!(ignored_damage.allows(&host, &damaged_tagged));

        let mut other_damage_components = custom;
        other_damage_components.insert("custom:tag".into(), Tag::String("y".into()));
        other_damage_components.insert("minecraft:damage".into(), Tag::Int(5));
        let mismatched_other_component = enabled_filter(
            vec![template("minecraft:stone", Some(other_damage_components))],
            true,
            true,
        );
        assert!(!mismatched_other_component.allows(&host, &damaged_tagged));
    }

    #[test]
    fn templates_use_java_codec_keys() {
        let item = template("minecraft:stone", None);
        let encoded = item_template_nbt(&item);
        assert_eq!(read_string(&encoded, "id").as_deref(), Some("minecraft:stone"));
        assert_eq!(read_i32(&encoded, "count", 0), 1);
        assert!(field(&encoded, "item").is_none());
        assert_eq!(parse_item_template(&encoded), Some(item));

        let fluid = FluidTemplate {
            fluid: "minecraft:water".to_string(),
            components: None,
        };
        let encoded = fluid_template_nbt(&fluid);
        assert_eq!(read_string(&encoded, "id").as_deref(), Some("minecraft:water"));
        assert_eq!(read_i32(&encoded, "amount", 0), 1000);
        assert!(field(&encoded, "fluid").is_none());
        assert_eq!(parse_fluid_template(&encoded), Some(fluid));
    }
}
