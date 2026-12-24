//! Utilitarios comuns do Infinity Nexus Core (NeoForge: `ModUtils`, `SoundUtils`
//! e helpers de NBT/componentes).

use std::sync::LazyLock;

use mod_api::{
    Compound, Component, ComponentId, Direction, Host, HostTransaction, Identifier, ItemKey,
    ItemResource, ItemStack, LevelRef, ParticleKey, ParticleOptions, ResourceHandler, ServerHost,
    SoundSource, Tag, ITEMS,
};

use crate::components::PUSHER_DIRECTION_COMPONENT;
use crate::content;
use crate::handler::RestrictedItemStackHandler;

/// Resolve um id de item (`namespace:path`) para a chave de registro do jogo.
pub fn resolve_item_key(host: &dyn Host, id: &str) -> Option<ItemKey> {
    let identifier = Identifier::parse(id).ok()?;
    host.item_key(&identifier)
}

static MAX_STACK_SIZE_ID: LazyLock<ComponentId> =
    LazyLock::new(|| ComponentId::new("minecraft:max_stack_size").expect("valid component id"));
static MAX_DAMAGE_ID: LazyLock<ComponentId> =
    LazyLock::new(|| ComponentId::new("minecraft:max_damage").expect("valid component id"));

pub fn max_stack_size_id() -> &'static ComponentId {
    &MAX_STACK_SIZE_ID
}

pub fn max_damage_id() -> &'static ComponentId {
    &MAX_DAMAGE_ID
}

/// `ItemStack.getMaxStackSize`: o componente `minecraft:max_stack_size` (1..=99)
/// quando presente, senao o maximo padrao do item (64 se desconhecido).
pub fn effective_max_stack_size(host: &dyn Host, stack: &ItemStack) -> u32 {
    let resource = ItemResource::of(stack);
    resource
        .value(host, max_stack_size_id())
        .and_then(|tag| tag_as_u32(&tag))
        .filter(|value| (1..=99).contains(value))
        .unwrap_or_else(|| host.max_stack_size(stack.item()).unwrap_or(64))
}

/// `ItemStack.getMaxDamage`: o componente `minecraft:max_damage`, ou 0 quando ausente.
pub fn effective_max_damage(host: &dyn Host, stack: &ItemStack) -> u32 {
    let resource = ItemResource::of(stack);
    resource
        .value(host, max_damage_id())
        .and_then(|tag| tag_as_u32(&tag))
        .unwrap_or(0)
}

/// Converte um tag numerico nao negativo em `u32`.
pub fn tag_as_u32(tag: &Tag) -> Option<u32> {
    match *tag {
        Tag::Byte(value) => u32::try_from(value).ok(),
        Tag::Short(value) => u32::try_from(value).ok(),
        Tag::Int(value) => u32::try_from(value).ok(),
        Tag::Long(value) => u32::try_from(value).ok(),
        Tag::Float(bits) => {
            let value = f32::from_bits(bits);
            (value.is_finite()
                && value >= 0.0
                && value.fract() == 0.0
                && value <= u32::MAX as f32)
                .then_some(value as u32)
        }
        Tag::Double(bits) => {
            let value = f64::from_bits(bits);
            (value.is_finite()
                && value >= 0.0
                && value.fract() == 0.0
                && value <= u32::MAX as f64)
                .then_some(value as u32)
        }
        _ => None,
    }
}

/// Converte um tag booleano (qualquer inteiro != 0) em `bool`.
pub fn tag_as_bool(tag: &Tag) -> Option<bool> {
    match *tag {
        Tag::Byte(value) => Some(value != 0),
        Tag::Short(value) => Some(value != 0),
        Tag::Int(value) => Some(value != 0),
        Tag::Long(value) => Some(value != 0),
        _ => None,
    }
}

/// Le `key` de um `Compound` sem precisar nomear `JavaString`.
pub fn compound_get<'a>(compound: &'a Compound, key: &str) -> Option<&'a Tag> {
    compound
        .iter()
        .find(|(name, _)| name.to_string_lossy() == key)
        .map(|(_, value)| value)
}

/// Remove `key` de um `Compound` sem precisar nomear `JavaString`.
pub fn compound_remove(compound: &mut Compound, key: &str) -> Option<Tag> {
    let found = compound
        .keys()
        .find(|name| name.to_string_lossy() == key)
        .cloned()?;
    compound.remove(&found)
}

/// `ItemStack.isSameItemSameComponents`.
pub fn is_same_item_same_components(a: &ItemStack, b: &ItemStack) -> bool {
    a.is_stackable_with(b)
}

/// `ItemStack.getOrDefault(component, default)`: o valor do patch do stack ou o
/// componente padrao declarado no item (`ItemResource::value`).
pub fn effective_component<C: Component>(
    host: &dyn Host,
    stack: &ItemStack,
    component: &C,
) -> Option<C::Value> {
    let id = ComponentId::new(component.id())?;
    let tag = ItemResource::of(stack).value(host, &id)?;
    component.decode(&tag)
}

/// Copia `stack` com `count` itens (`ItemStack.copyWithCount`); `None` para 0.
pub fn copy_with_count(stack: &ItemStack, count: u32) -> Option<ItemStack> {
    if count == 0 {
        return None;
    }
    let mut copy = stack.clone();
    copy.set_count(count).ok()?;
    Some(copy)
}

const UPGRADE_IDS: [&str; 4] = [
    content::SPEED_UPGRADE,
    content::STRENGTH_UPGRADE,
    content::MUFFLER_UPGRADE,
    content::PUSHER_UPGRADE,
];

const COMPONENT_IDS: [&str; 9] = [
    content::REDSTONE_COMPONENT,
    content::BASIC_COMPONENT,
    content::REINFORCED_COMPONENT,
    content::LOGIC_COMPONENT,
    content::ADVANCED_COMPONENT,
    content::REFINED_COMPONENT,
    content::INTEGRAL_COMPONENT,
    content::INFINITY_COMPONENT,
    content::ANCESTRAL_COMPONENT,
];

/// `ModUtils`: funcoes de nivel, velocidade, forca, muffler, pusher e componentes.
pub struct ModUtils;

impl ModUtils {
    /// Nivel do componente (1..=9), ou 0 se o item nao for um componente.
    pub fn get_component_level(host: &dyn Host, stack: &ItemStack) -> i32 {
        let table = [
            (content::REDSTONE_COMPONENT, 1),
            (content::BASIC_COMPONENT, 2),
            (content::REINFORCED_COMPONENT, 3),
            (content::LOGIC_COMPONENT, 4),
            (content::ADVANCED_COMPONENT, 5),
            (content::REFINED_COMPONENT, 6),
            (content::INTEGRAL_COMPONENT, 7),
            (content::INFINITY_COMPONENT, 8),
            (content::ANCESTRAL_COMPONENT, 9),
        ];
        for (id, level) in table {
            if resolve_item_key(host, id) == Some(stack.item()) {
                return level;
            }
        }
        0
    }

    /// Ciclo de direcao do componente: down -> north -> south -> west -> east -> up -> down.
    pub fn cycle_side_value(side: &str) -> &'static str {
        match side {
            "down" => "north",
            "north" => "south",
            "south" => "west",
            "west" => "east",
            "east" => "up",
            _ => "down",
        }
    }

    /// Converte a string de direcao em `Direction` (desconhecida vira `Up`).
    pub fn get_push_direction(side: &str) -> Direction {
        match side {
            "down" => Direction::Down,
            "north" => Direction::North,
            "south" => Direction::South,
            "west" => Direction::West,
            "east" => Direction::East,
            _ => Direction::Up,
        }
    }

    /// Velocidade total dos upgrades: cada speed_upgrade soma sua quantidade,
    /// cada pusher_upgrade soma 4.
    pub fn get_speed(
        host: &dyn Host,
        items: &[Option<ItemStack>],
        upgrade_slots: &[usize],
        handler: &RestrictedItemStackHandler,
    ) -> i32 {
        let speed_key = resolve_item_key(host, content::SPEED_UPGRADE);
        let pusher_key = resolve_item_key(host, content::PUSHER_UPGRADE);
        let mut speed = 0;
        for &slot in upgrade_slots {
            let Some(stack) = handler.get_item(items, slot) else {
                continue;
            };
            if Some(stack.item()) == speed_key {
                speed += stack.count() as i32;
            } else if Some(stack.item()) == pusher_key {
                speed += 4;
            }
        }
        speed
    }

    /// Forca total dos upgrades: cada strength_upgrade soma sua quantidade.
    pub fn get_strength(
        host: &dyn Host,
        items: &[Option<ItemStack>],
        upgrade_slots: &[usize],
        handler: &RestrictedItemStackHandler,
    ) -> i32 {
        let strength_key = resolve_item_key(host, content::STRENGTH_UPGRADE);
        let mut strength = 0;
        for &slot in upgrade_slots {
            let Some(stack) = handler.get_item(items, slot) else {
                continue;
            };
            if Some(stack.item()) == strength_key {
                strength += stack.count() as i32;
            }
        }
        strength
    }

    /// Quantidade de muffler_upgrade nos slots de upgrade (um por slot ocupado).
    pub fn get_muffler(
        host: &dyn Host,
        items: &[Option<ItemStack>],
        upgrade_slots: &[usize],
        handler: &RestrictedItemStackHandler,
    ) -> i32 {
        let muffler_key = resolve_item_key(host, content::MUFFLER_UPGRADE);
        let mut muffler = 0;
        for &slot in upgrade_slots {
            let Some(stack) = handler.get_item(items, slot) else {
                continue;
            };
            if Some(stack.item()) == muffler_key {
                muffler += 1;
            }
        }
        muffler
    }

    /// Se ha algum pusher_upgrade nos slots de upgrade.
    pub fn get_pusher(
        host: &dyn Host,
        items: &[Option<ItemStack>],
        upgrade_slots: &[usize],
        handler: &RestrictedItemStackHandler,
    ) -> bool {
        let pusher_key = resolve_item_key(host, content::PUSHER_UPGRADE);
        for &slot in upgrade_slots {
            let Some(stack) = handler.get_item(items, slot) else {
                continue;
            };
            if Some(stack.item()) == pusher_key {
                return true;
            }
        }
        false
    }

    /// `stack.getItem() instanceof UpgradeItem`.
    pub fn is_upgrade(host: &dyn Host, stack: &ItemStack) -> bool {
        UPGRADE_IDS
            .iter()
            .any(|id| resolve_item_key(host, id) == Some(stack.item()))
    }

    /// `stack.getItem() instanceof ComponentItem`.
    pub fn is_component(host: &dyn Host, stack: &ItemStack) -> bool {
        COMPONENT_IDS
            .iter()
            .any(|id| resolve_item_key(host, id) == Some(stack.item()))
    }

    /// `ModUtils.canPlaceItemInContainer(ItemStack, int, ResourceHandler<ItemResource>)`.
    pub fn can_place_item_in_container_resource_handler(
        host: &mut dyn ServerHost,
        handler: &dyn ResourceHandler<ItemResource>,
        stack: &ItemStack,
        slot: usize,
    ) -> bool {
        if slot >= handler.size(host) {
            return false;
        }
        let Some(slot_resource) = handler.resource(host, slot) else {
            let slot_capacity = handler.capacity(host, slot, &ItemResource::of(stack));
            let stack_capacity = effective_max_stack_size(&*host, stack);
            let available_space = slot_capacity.min(stack_capacity);
            return stack.count() <= available_space;
        };
        if slot_resource.item() != stack.item() {
            return false;
        }
        if !slot_resource.matches(stack) {
            return false;
        }
        let slot_capacity = handler.capacity(host, slot, &slot_resource);
        let stack_capacity = effective_max_stack_size(&*host, stack);
        let slot_count = handler.amount(host, slot);
        let max_stack_in_slot = slot_capacity.min(stack_capacity);
        slot_count + stack.count() <= max_stack_in_slot
    }

    /// `ModUtils.canPlaceItemInContainer(ItemStack, int, RestrictedItemStackHandler)`.
    pub fn can_place_item_in_container_handler(
        host: &dyn Host,
        stack: &ItemStack,
        slot: usize,
        items: &[Option<ItemStack>],
        handler: &RestrictedItemStackHandler,
    ) -> bool {
        if slot >= handler.size() {
            return false;
        }
        let Some(current) = handler.get_item(items, slot) else {
            return true;
        };
        if !current.is_stackable_with(stack) {
            return false;
        }
        let slot_capacity = handler
            .get_max_stack_size()
            .min(effective_max_stack_size(host, current));
        let stack_capacity = effective_max_stack_size(host, stack);
        let total = current.count() + stack.count();
        total <= slot_capacity && total <= stack_capacity
    }

    /// `ModUtils.canInsert`: o slot existe, esta vazio e o item nao e upgrade nem componente.
    pub fn can_insert(
        host: &mut dyn ServerHost,
        handler: &dyn ResourceHandler<ItemResource>,
        slot: usize,
        stack: &ItemStack,
    ) -> bool {
        if slot >= handler.size(host) {
            return false;
        }
        handler.resource(host, slot).is_none()
            && !Self::is_upgrade(&*host, stack)
            && !Self::is_component(&*host, stack)
    }

    /// `ModUtils.useComponent`: consome um uso do componente (ou 1 item ao acabar).
    pub fn use_component(
        host: &mut dyn ServerHost,
        component: &mut Option<ItemStack>,
        level: LevelRef,
        pos: [i32; 3],
    ) {
        let Some(stack) = component.as_ref() else {
            return;
        };
        let ancestral = resolve_item_key(&*host, content::ANCESTRAL_COMPONENT)
            .is_some_and(|key| key == stack.item());
        if ancestral {
            let uses = effective_component(
                &*host,
                stack,
                &crate::components::ANCESTRAL_COMPONENT_USES_COMPONENT,
            )
            .unwrap_or(1);
            let infinite = effective_component(
                &*host,
                stack,
                &crate::components::ANCESTRAL_COMPONENT_DURABILITY_COMPONENT,
            )
            .unwrap_or(false);
            if uses <= 1 && !infinite {
                *component = component.take().and_then(|stack| stack.shrink(1));
                SoundUtils::play_sound(
                    host,
                    level,
                    pos,
                    SoundSource::Blocks,
                    "minecraft:block.lava.extinguish",
                    0.1,
                    1.0,
                );
            } else {
                // No Java os ramos `isInfinite` e `else` fazem a mesma coisa: usos - 1.
                if let Some(stack) = component.as_mut() {
                    let _ = stack.set(
                        &crate::components::ANCESTRAL_COMPONENT_USES_COMPONENT,
                        uses - 1,
                    );
                }
            }
        } else {
            let max_damage = effective_max_damage(&*host, stack);
            let infinity = resolve_item_key(&*host, content::INFINITY_COMPONENT)
                .is_some_and(|key| key == stack.item());
            if infinity {
                // Componente de durabilidade infinita, sem `minecraft:max_damage`
                // (maximo efetivo 0). No Horizon `minecraft:damage` acima do maximo
                // e recusado no writeback do block entity (`InvalidStack`), revertendo
                // o tick inteiro (progresso/saida/energia); nao ha desgaste a gravar.
                if let Some(stack) = component.as_mut() {
                    if stack.damage() != 0 {
                        stack.set_damage(0);
                    }
                }
                return;
            }
            if stack.damage() >= max_damage {
                *component = component.take().and_then(|stack| stack.shrink(1));
                SoundUtils::play_sound(
                    host,
                    level,
                    pos,
                    SoundSource::Blocks,
                    "minecraft:entity.item.break",
                    0.1,
                    1.0,
                );
            } else if let Some(stack) = component.as_mut() {
                stack.set_damage(stack.damage() + 1);
            }
        }
    }

    /// `ModUtils.ejectItemsWhePusher`: ejects os slots de saida para o inventario
    /// vizinho na direcao do componente pusher.
    pub fn eject_items_whe_pusher(
        host: &mut dyn ServerHost,
        level: LevelRef,
        pos: [i32; 3],
        component_slots: &[usize],
        output_slots: &[usize],
        items: &mut [Option<ItemStack>],
        handler: &RestrictedItemStackHandler,
    ) {
        if !Self::get_pusher(&*host, items, component_slots, handler) {
            return;
        }
        // No Java: `BlockEntity blockEntity = level.getBlockEntity(pos); if (blockEntity != null)`.
        // `block_entity` devolve `None` para a propria entidade durante o tick dela
        // (ela fica fora do mundo enquanto e tickada); `block_entity_identity` a
        // acha tambem nesse caso.
        if host.block_entity_identity(level, pos).is_none() {
            return;
        }
        let Some(pusher_slot) = Self::get_pusher_slot(&*host, items, handler) else {
            return;
        };
        let Some(pusher_stack) = handler.get_item(items, pusher_slot).cloned() else {
            return;
        };
        let direction_str = effective_component(&*host, &pusher_stack, &PUSHER_DIRECTION_COMPONENT)
            .unwrap_or_else(|| "up".to_string());
        let direction = Self::get_push_direction(&direction_str);
        let normal = direction.normal();
        let target_pos = [
            pos[0] + normal[0],
            pos[1] + normal[1],
            pos[2] + normal[2],
        ];
        let Some(destination) = level.capability(host, &ITEMS, target_pos, None) else {
            return;
        };
        for &i in output_slots {
            let Some(output_stack) = handler.get_item(items, i).cloned() else {
                continue;
            };
            let output_amount = output_stack.count();
            if output_amount == 0 {
                continue;
            }
            let output_resource = ItemResource::of(&output_stack);
            let destination_size = destination.size(host);
            for j in 0..destination_size {
                let dest_resource = destination.resource(host, j);
                let dest_amount = destination.amount(host, j);
                let dest_empty = dest_resource.is_none() || dest_amount == 0;
                let dest_matches = dest_resource
                    .as_ref()
                    .is_some_and(|resource| resource.item() == output_stack.item());
                if !destination.is_valid(host, j, &output_resource) {
                    continue;
                }
                if !(dest_empty || dest_matches) {
                    continue;
                }
                let slot_limit = destination.capacity(host, j, &output_resource);
                if dest_empty {
                    let inserted = host
                        .transaction(|host, tx| {
                            let inserted =
                                destination.insert(host, tx, j, &output_resource, output_amount);
                            if inserted > 0 { Ok(inserted) } else { Err(()) }
                        })
                        .unwrap_or(0);
                    if inserted > 0 {
                        let _ = handler.extract_item(items, i, inserted, false, false);
                        break;
                    }
                } else {
                    let dest_count = dest_amount;
                    if dest_count + output_amount <= slot_limit {
                        let inserted = host
                            .transaction(|host, tx| {
                                let inserted = destination.insert(
                                    host,
                                    tx,
                                    j,
                                    &output_resource,
                                    output_amount,
                                );
                                if inserted > 0 { Ok(inserted) } else { Err(()) }
                            })
                            .unwrap_or(0);
                        if inserted > 0 {
                            // O Java chama extractItem duas vezes aqui; extraimos uma vez
                            // para nao perder itens.
                            let _ = handler.extract_item(items, i, inserted, false, false);
                            break;
                        }
                    } else if dest_count + 1 <= slot_limit {
                        let inserted = host
                            .transaction(|host, tx| {
                                let inserted =
                                    destination.insert(host, tx, j, &output_resource, 1);
                                if inserted > 0 { Ok(inserted) } else { Err(()) }
                            })
                            .unwrap_or(0);
                        if inserted > 0 {
                            let _ = handler.extract_item(items, i, 1, false, false);
                            Self::eject_items_whe_pusher(
                                host,
                                level,
                                pos,
                                component_slots,
                                output_slots,
                                items,
                                handler,
                            );
                            break;
                        }
                    }
                }
            }
        }
    }

    fn get_pusher_slot(
        host: &dyn Host,
        items: &[Option<ItemStack>],
        handler: &RestrictedItemStackHandler,
    ) -> Option<usize> {
        // O Java itera 0..getMaxStackSize() (64), mesmo com inventario menor.
        let limit = (handler.get_max_stack_size() as usize).min(items.len());
        let pusher_key = resolve_item_key(host, content::PUSHER_UPGRADE);
        for slot in 0..limit {
            let Some(stack) = handler.get_item(items, slot) else {
                continue;
            };
            if Some(stack.item()) == pusher_key {
                return Some(slot);
            }
        }
        None
    }
}

/// `SoundUtils`.
pub struct SoundUtils;

impl SoundUtils {
    /// Toca um som no centro do bloco `pos`.
    pub fn play_sound(
        host: &mut dyn ServerHost,
        level: LevelRef,
        pos: [i32; 3],
        source: SoundSource,
        sound: &str,
        volume: f32,
        pitch: f32,
    ) {
        let at = [
            pos[0] as f64 + 0.5,
            pos[1] as f64 + 0.5,
            pos[2] as f64 + 0.5,
        ];
        let _ = level.play_sound(host, sound, at, source, volume, pitch);
    }

    /// Toca o som apenas se nao houver muffler_upgrade nos slots de saida.
    pub fn play_sound_hideout_muffler(
        host: &mut dyn ServerHost,
        level: LevelRef,
        pos: [i32; 3],
        items: &[Option<ItemStack>],
        handler: &RestrictedItemStackHandler,
        output_slots: &[usize],
        sound: &str,
    ) {
        if ModUtils::get_muffler(&*host, items, output_slots, handler) < 1 {
            Self::play_sound(
                host,
                level,
                pos,
                SoundSource::Blocks,
                sound,
                0.3,
                1.0,
            );
        }
    }
}

/// `utils\GetResourceLocation`: construtores de `Identifier` (Java `Identifier`/`ResourceLocation`).
///
/// As versoes do Java lancam/retornam nulo para identificadores invalidos; aqui devolvem `None`.
pub struct GetResourceLocation;

impl GetResourceLocation {
    /// `Identifier.fromNamespaceAndPath(namespace, path)`.
    pub fn with_namespace_and_path(namespace: &str, path: &str) -> Option<Identifier> {
        Identifier::from_parts(namespace, path).ok()
    }

    /// `Identifier.withDefaultNamespace(path)` (namespace `minecraft`).
    pub fn with_path(path: &str) -> Option<Identifier> {
        Identifier::from_parts("minecraft", path).ok()
    }

    /// `Identifier.parse(path)`: sem `:` usa o namespace `minecraft`.
    pub fn parse(path: &str) -> Option<Identifier> {
        Identifier::parse(path).ok()
    }
}

/// `utils\MouseUtil`: teste do cursor contra um retangulo da GUI (pixels).
pub struct MouseUtil;

impl MouseUtil {
    /// `isMouseOver(mouseX, mouseY, x, y)`: quadrado de 16x16.
    pub fn is_mouse_over(mouse_x: f64, mouse_y: f64, x: i32, y: i32) -> bool {
        Self::is_mouse_over_size(mouse_x, mouse_y, x, y, 16)
    }

    /// `isMouseOver(mouseX, mouseY, x, y, size)`: quadrado `size` x `size`.
    pub fn is_mouse_over_size(mouse_x: f64, mouse_y: f64, x: i32, y: i32, size: i32) -> bool {
        Self::is_mouse_over_rect(mouse_x, mouse_y, x, y, size, size)
    }

    /// `isMouseOver(mouseX, mouseY, x, y, sizeX, sizeY)`: retangulo `sizeX` x `sizeY`.
    pub fn is_mouse_over_rect(
        mouse_x: f64,
        mouse_y: f64,
        x: i32,
        y: i32,
        size_x: i32,
        size_y: i32,
    ) -> bool {
        let (left, top) = (x as f64, y as f64);
        let (right, bottom) = (left + size_x as f64, top + size_y as f64);
        mouse_x >= left && mouse_x <= right && mouse_y >= top && mouse_y <= bottom
    }
}

/// `utils\GetNewAABB`: caixas `AABB` como `[min_x, min_y, min_z, max_x, max_y, max_z]`.
///
/// O Horizon nao expoe `AABB` no `mod_api`; caixas passam pelas APIs como esse array de 6 `f64`
/// (o mesmo formato de `level_collision_boxes`/`level_has_collisions`), com minimo e maximo
/// trocados por eixo quando o minimo e maior, como o construtor do `AABB` do Java.
pub struct GetNewAABB;

impl GetNewAABB {
    /// `new AABB(x, y, z, width, height, length)`.
    pub fn get_aabb(x: f64, y: f64, z: f64, width: f64, height: f64, length: f64) -> [f64; 6] {
        let (min_x, max_x) = ordered(x, x + width);
        let (min_y, max_y) = ordered(y, y + height);
        let (min_z, max_z) = ordered(z, z + length);
        [min_x, min_y, min_z, max_x, max_y, max_z]
    }

    /// `getAABB(posStart, posEnd)`: cantos nas coordenadas dos blocos (sem o +1 do bloco).
    pub fn get_aabb_between(pos_start: [i32; 3], pos_end: [i32; 3]) -> [f64; 6] {
        let (min_x, max_x) = ordered(pos_start[0] as f64, pos_end[0] as f64);
        let (min_y, max_y) = ordered(pos_start[1] as f64, pos_end[1] as f64);
        let (min_z, max_z) = ordered(pos_start[2] as f64, pos_end[2] as f64);
        [min_x, min_y, min_z, max_x, max_y, max_z]
    }

    /// `new AABB(pos)`: o bloco inteiro, `[x, y, z, x+1, y+1, z+1]`.
    pub fn get_aabb_block(pos: [i32; 3]) -> [f64; 6] {
        [
            pos[0] as f64,
            pos[1] as f64,
            pos[2] as f64,
            pos[0] as f64 + 1.0,
            pos[1] as f64 + 1.0,
            pos[2] as f64 + 1.0,
        ]
    }
}

fn ordered(a: f64, b: f64) -> (f64, f64) {
    if a <= b { (a, b) } else { (b, a) }
}

/// `utils\ProgressUtils`: duracao de receita com nivel da maquina e upgrades de velocidade.
pub struct ProgressUtils;

impl ProgressUtils {
    /// `setMaxProgress(machineLevel, recipeDuration, itemHandler, UPGRADE_SLOTS, minimum_tick)`.
    ///
    /// `halfDuration = duration / 2`; `speedReduction = halfDuration / 16`;
    /// `duration - speed * speedReduction - machineLevel * (halfDuration / 8)`, no minimo
    /// `minimum_tick`. A divisao inteira trunca como no Java.
    pub fn set_max_progress(
        host: &dyn Host,
        machine_level: i32,
        recipe_duration: i32,
        items: &[Option<ItemStack>],
        upgrade_slots: &[usize],
        item_handler: &RestrictedItemStackHandler,
        minimum_tick: i32,
    ) -> i32 {
        let half_duration = recipe_duration / 2;
        let speed_reduction = half_duration / 16;
        let speed = ModUtils::get_speed(host, items, upgrade_slots, item_handler);
        let reduced_duration = speed * speed_reduction;
        let reduced_level = machine_level * (half_duration / 8);
        let reduced = recipe_duration - reduced_duration - reduced_level;
        reduced.max(minimum_tick)
    }
}

/// `utils\SendParticlesPath`: particulas ao longo de uma linha entre dois blocos.
pub struct SendParticlesPath;

impl SendParticlesPath {
    /// `makePath(serverLevel, particleType, posStart, targetPos, x, y, z)`.
    ///
    /// `distance = distManhattan(posStart, targetPos)`; `steps = (int)(distance * 5)`; para cada
    /// `i` de `0` a `steps` (inclusive) envia 1 particula em
    /// `posStart + (targetPos - posStart) * i / steps + [x, y, z]`, com `spread` zero e
    /// `speed = 0.01`.
    ///
    /// Quando `pos_start == target` o Java calcula passo `NaN` (nenhuma particula aparece); aqui
    /// envia uma particula no inicio, deslocada por `[x, y, z]`.
    #[allow(clippy::too_many_arguments)]
    pub fn make_path(
        host: &mut dyn ServerHost,
        level: LevelRef,
        particle: ParticleKey,
        pos_start: [i32; 3],
        target: [i32; 3],
        x: f64,
        y: f64,
        z: f64,
    ) {
        let options = ParticleOptions::simple(particle);
        let dx = (target[0] - pos_start[0]) as f64;
        let dy = (target[1] - pos_start[1]) as f64;
        let dz = (target[2] - pos_start[2]) as f64;
        let distance = dx.abs() + dy.abs() + dz.abs();
        let steps = (distance * 5.0) as i32;
        if steps <= 0 {
            let at = [
                pos_start[0] as f64 + x,
                pos_start[1] as f64 + y,
                pos_start[2] as f64 + z,
            ];
            let _ = level.send_particles(host, &options, None, at, [0.0; 3], 0.01, 1);
            return;
        }
        let step_x = dx / steps as f64;
        let step_y = dy / steps as f64;
        let step_z = dz / steps as f64;
        for i in 0..=steps {
            let f = i as f64;
            let at = [
                pos_start[0] as f64 + step_x * f + x,
                pos_start[1] as f64 + step_y * f + y,
                pos_start[2] as f64 + step_z * f + z,
            ];
            let _ = level.send_particles(host, &options, None, at, [0.0; 3], 0.01, 1);
        }
    }
}
