//! Renderer dos itens de `world_items` no mundo
//! (`ControllerWorldItemRenderer` Java 26.4.1).
//!
//! O Java registra um `BlockEntityRenderer` separado do modelo do controlador:
//! `shouldRender` so deixa passar controlador formado + world items ligados +
//! definicao com `world_items`; `extractRenderState` monta a lista de stacks
//! visiveis (com `craftingProgress` interpolado) e `submit` desenha cada item
//! com a cadeia de transformacao do Java. No Horizon o desenho do bloco e'
//! feito por `block_entity_submit` (`BlockEntityDrawContext`), e o culling por
//! `block_entity_render_bounding_box`.
//!
//! **Lacuna de API (fallback):** o SDK nao expoe `ItemStackRenderState` /
//! `ItemModelResolver::updateForTopItem` / `isAnimated` para o mod guardar um
//! render state por controller + entrada (`CachedItem` do Java). O fallback e'
//! chamar `BlockEntityDrawContext::item` a cada frame visivel, que resolve o
//! modelo do item no host. O gating (`formed`/`enabled`/`world_items`) e'
//! feito antes de qualquer consulta de definicao/stack/animacao, entao
//! controlador desformado/desligado/sem `world_items` continua sem custo de
//! render state ou animacao. Como nao ha cache de render state no mod,
//! `invalidate_caches` e' no-op (atlas costurado / reload de recursos / logout
//! nao tem o que descartar; `clear_client` limpa os controllers de world
//! items no logout).

use mod_api::{
    BlockEntityDrawContext, BlockEntitySubmitEvent, ClientHost, HostBlockStates, ItemStack,
};

use crate::definitions::types::{
    ItemDisplayContext, MultiblockDefinition, MultiblockWorldItem, WorldItemSample,
};
use crate::world_item_controller::WorldItemController;

/// Tamanho do inventario do controlador (`RestrictedItemStackHandler(54)` no
/// Java). O cliente nao recebe os slots do BE; `stack_for` consulta primeiro
/// os stacks sincronizados pelo `WorldItemSyncPayload`.
pub const CLIENT_INVENTORY_SIZE: usize = crate::menu::DEFAULT_SLOTS;

/// Entrada visivel para desenhar: item da definicao, stack do cliente e seed.
pub struct RenderEntry<'a> {
    pub item: &'a MultiblockWorldItem,
    pub stack: ItemStack,
    pub seed: i32,
}

/// `ControllerWorldItemRenderer.shouldRender`: so renderiza com controlador
/// formado, world items ligados e definicao com pelo menos um item.
pub fn should_render(
    formed: bool,
    enabled: bool,
    definition: Option<&MultiblockDefinition>,
) -> bool {
    formed
        && enabled
        && definition.is_some_and(|definition| !definition.world_items.is_empty())
}

/// `new ItemDisplayContext` do Java: contexto de render do item.
pub fn display_context(context: ItemDisplayContext) -> mod_api::ItemDisplayContext {
    match context {
        ItemDisplayContext::None => mod_api::ItemDisplayContext::None,
        ItemDisplayContext::ThirdPersonLeftHand => mod_api::ItemDisplayContext::ThirdPersonLeftHand,
        ItemDisplayContext::ThirdPersonRightHand => {
            mod_api::ItemDisplayContext::ThirdPersonRightHand
        }
        ItemDisplayContext::FirstPersonLeftHand => mod_api::ItemDisplayContext::FirstPersonLeftHand,
        ItemDisplayContext::FirstPersonRightHand => {
            mod_api::ItemDisplayContext::FirstPersonRightHand
        }
        ItemDisplayContext::Head => mod_api::ItemDisplayContext::Head,
        ItemDisplayContext::Gui => mod_api::ItemDisplayContext::Gui,
        ItemDisplayContext::Ground => mod_api::ItemDisplayContext::Ground,
        ItemDisplayContext::Fixed => mod_api::ItemDisplayContext::Fixed,
        ItemDisplayContext::OnShelf => mod_api::ItemDisplayContext::OnShelf,
    }
}

/// `BlockPos.hashCode()` (`Vec3i.hashCode`): `(y + z * 31) * 31 + x`.
pub fn pos_hash(pos: [i32; 3]) -> i32 {
    let [x, y, z] = pos;
    y.wrapping_add(z.wrapping_mul(31))
        .wrapping_mul(31)
        .wrapping_add(x)
}

/// `facing.toYRot()` negado, como
/// `poseStack.rotate(Axis.YP.rotationDegrees(yRot))` no `submit` Java.
///
/// `Direction.toYRot()` do Minecraft usa sul=0, oeste=90, norte=180, leste=270
/// (yaw de entidade), ou seja `facing_degrees (variante y do blockstate) + 180`
/// mod 360. `facing_degrees` do `client_model` e' a rotacao do blockstate
/// (norte=0, leste=90, sul=180, oeste=270) e nao pode ser usada direto aqui:
/// isso deixava os `world_items` 180 graus opostos ao controlador.
pub fn y_rotation_degrees(facing: Option<&str>) -> f32 {
    let to_y_rot = (crate::client_model::facing_degrees(facing) + 180.0) % 360.0;
    -to_y_rot
}

/// `MultiblockControllerBlockEntity.getVisualRotationYInDegrees()`:
/// `facing.getOpposite().toYRot()`, passado como `owner_yaw` do
/// `BlockEntityDrawContext::item`. Pela convencao de `toYRot`, isso e'
/// exatamente a rotacao `y` do blockstate do `facing` (norte=0, leste=90,
/// sul=180, oeste=270).
pub fn owner_yaw_degrees(facing: Option<&str>) -> f32 {
    crate::client_model::facing_degrees(facing)
}

/// `elapsed = state.gameTime + state.partialTicks` (double no Java).
pub fn elapsed_ticks(game_time: i64, partial_ticks: f32) -> f64 {
    game_time as f64 + partial_ticks as f64
}

/// `craftingProgress` do `extractRenderState`: 0 fora de processamento/sem
/// `maxProgress`; senao `clamp((previous + (current - previous) * partial) /
/// maxProgress, 0, 1)`.
pub fn crafting_progress(
    processing: bool,
    previous: i32,
    current: i32,
    max_progress: i32,
    partial_ticks: f32,
) -> f32 {
    if !processing || max_progress <= 0 {
        return 0.0;
    }
    let previous = previous as f32;
    let current = current as f32;
    let interpolated = previous + (current - previous) * partial_ticks;
    (interpolated / max_progress as f32).clamp(0.0, 1.0)
}

/// Monta as entradas visiveis na ordem de `definition.world_items`:
/// `slotIndex = definition.itemSlotIndex(item.slot())`, pulando slot invalido
/// e stack vazio; `ItemStack.EMPTY` do cliente e' `None`. O `seed` e'
/// `pos.hashCode() + index` do item na lista (nao o indice do slot).
pub fn collect_items<'a>(
    definition: &'a MultiblockDefinition,
    controller: &WorldItemController,
    inventory_size: usize,
    items: &[Option<ItemStack>],
    pos: [i32; 3],
) -> Vec<RenderEntry<'a>> {
    let base_seed = pos_hash(pos);
    let mut entries = Vec::new();
    for (index, item) in definition.world_items.iter().enumerate() {
        let slot_index = definition.item_slot_index(&item.slot);
        if slot_index < 0 {
            continue;
        }
        let Some(stack) = controller.stack_for(slot_index, inventory_size, items) else {
            continue;
        };
        if stack.count() == 0 {
            continue;
        }
        entries.push(RenderEntry {
            item,
            stack,
            seed: base_seed.wrapping_add(index as i32),
        });
    }
    entries
}

fn to_f32_3(value: [f64; 3]) -> [f32; 3] {
    [value[0] as f32, value[1] as f32, value[2] as f32]
}

/// `submit` do Java para uma entrada: cadeia
/// `translate(0.5,0.5,0.5) * rotY(yRot) * translate(offset) * translate(pivot)
/// * rotX * rotY * rotZ * scale * translate(-pivot)` e o item centrado na
/// pose. Devolve se o `BlockEntityDrawContext::item` aceitou o stack.
#[allow(clippy::too_many_arguments)]
pub fn draw_world_item(
    draw: &mut dyn BlockEntityDrawContext,
    item: &MultiblockWorldItem,
    stack: &ItemStack,
    seed: i32,
    elapsed_ticks: f64,
    crafting_progress: f32,
    processing: bool,
    formed: bool,
    y_rotation: f32,
    owner_yaw: f32,
) -> bool {
    let WorldItemSample {
        offset,
        rotation,
        scale,
        pivot,
    } = item.evaluate(elapsed_ticks, crafting_progress, processing, formed);
    let offset = to_f32_3(offset);
    let rotation = to_f32_3(rotation);
    let scale = to_f32_3(scale);
    let pivot = to_f32_3(pivot);
    draw.push();
    draw.translate([0.5, 0.5, 0.5]);
    draw.rotate_about([0.0, 1.0, 0.0], y_rotation, [0.0, 0.0, 0.0]);
    draw.translate(offset);
    draw.translate(pivot);
    draw.rotate_about([1.0, 0.0, 0.0], rotation[0], [0.0, 0.0, 0.0]);
    draw.rotate_about([0.0, 1.0, 0.0], rotation[1], [0.0, 0.0, 0.0]);
    draw.rotate_about([0.0, 0.0, 1.0], rotation[2], [0.0, 0.0, 0.0]);
    draw.scale(scale);
    draw.translate([-pivot[0], -pivot[1], -pivot[2]]);
    let drawn = draw.item(stack, display_context(item.render_type), Some(owner_yaw), seed);
    draw.pop();
    drawn
}

/// Desenha todas as entradas visiveis; devolve quantos itens o draw aceitou.
/// `inventory` e' o inventario local do BE no cliente (`stackFor` do Java cai
/// nele quando o slot ainda nao chegou por `WorldItemSyncPayload`, ex.: ao
/// entrar no mundo com um controlador ja formado).
#[allow(clippy::too_many_arguments)]
pub fn draw_world_items_with_inventory(
    draw: &mut dyn BlockEntityDrawContext,
    definition: &MultiblockDefinition,
    controller: &WorldItemController,
    inventory: &[Option<ItemStack>],
    pos: [i32; 3],
    facing: Option<&str>,
    processing: bool,
    crafting_progress: f32,
    elapsed_ticks: f64,
    formed: bool,
) -> usize {
    let entries = collect_items(
        definition,
        controller,
        CLIENT_INVENTORY_SIZE,
        inventory,
        pos,
    );
    let y_rotation = y_rotation_degrees(facing);
    let owner_yaw = owner_yaw_degrees(facing);
    let mut drawn = 0usize;
    for entry in &entries {
        if draw_world_item(
            draw,
            entry.item,
            &entry.stack,
            entry.seed,
            elapsed_ticks,
            crafting_progress,
            processing,
            formed,
            y_rotation,
            owner_yaw,
        ) {
            drawn += 1;
        }
    }
    drawn
}

/// Como `draw_world_items_with_inventory` sem inventario local (testes e
/// usos sem BE cliente).
#[allow(clippy::too_many_arguments)]
pub fn draw_world_items(
    draw: &mut dyn BlockEntityDrawContext,
    definition: &MultiblockDefinition,
    controller: &WorldItemController,
    pos: [i32; 3],
    facing: Option<&str>,
    processing: bool,
    crafting_progress: f32,
    elapsed_ticks: f64,
    formed: bool,
) -> usize {
    draw_world_items_with_inventory(
        draw,
        definition,
        controller,
        &[],
        pos,
        facing,
        processing,
        crafting_progress,
        elapsed_ticks,
        formed,
    )
}

/// `block_entity_submit`: porta `shouldRender`/`extractRenderState`/`submit`
/// do `ControllerWorldItemRenderer` chamando `draw_world_items`.
pub fn submit(
    host: &dyn ClientHost,
    event: &mut BlockEntitySubmitEvent<'_>,
    definition: Option<&MultiblockDefinition>,
) {
    let controller = crate::world_item_controller::client_controller(host.dimension(), event.pos);
    if !should_render(controller.client_formed(), controller.is_enabled(), definition) {
        return;
    }
    let Some(definition) = definition else {
        return;
    };
    let states = host.block_states();
    let processing_property = matches!(
        event.state.property(&states, "processing"),
        Ok(Some("true"))
    );
    let processing = processing_property || controller.client_processing();
    let facing = event.state.property(&states, "facing").ok().flatten();
    let partial = event.draw.partial();
    let crafting = crafting_progress(
        processing,
        controller.client_previous_progress(),
        controller.client_progress(),
        controller.client_max_progress(),
        partial,
    );
    let elapsed = elapsed_ticks(event.draw.game_time(), partial);
    let view = event.entity.data_view();
    let inventory: Vec<Option<ItemStack>> = (0..view.item_slots())
        .map(|slot| view.copy_item_slot(slot))
        .collect();
    let _ = draw_world_items_with_inventory(
        event.draw,
        definition,
        &controller,
        &inventory,
        event.pos,
        facing,
        processing,
        crafting,
        elapsed,
        controller.client_formed(),
    );
}

/// `ControllerWorldItemRenderer.invalidateCaches`: no-op neste fallback (nao
/// existe cache de `ItemStackRenderState` no mod; o host resolve o item a
/// cada `draw.item`). Mantido para os pontos de invalidacao do Java.
pub fn invalidate_caches() {}

fn vec3_length(value: [f64; 3]) -> f64 {
    (value[0] * value[0] + value[1] * value[1] + value[2] * value[2]).sqrt()
}

fn vec3_max_component(value: [f64; 3]) -> f64 {
    value[0].abs().max(value[1].abs()).max(value[2].abs())
}

fn vec3_add(first: [f64; 3], second: [f64; 3]) -> [f64; 3] {
    [
        first[0] + second[0],
        first[1] + second[1],
        first[2] + second[2],
    ]
}

fn vec3_multiply(first: [f64; 3], second: [f64; 3]) -> [f64; 3] {
    [
        first[0] * second[0],
        first[1] * second[1],
        first[2] * second[2],
    ]
}

/// `ControllerWorldItemRenderer.getRenderBoundingBox`: raio
/// `max(1, reach)` limitado a 64, com `reach` por item =
/// `maxOffset + pivot + maxScale * 2 + 2` considerando o offset/escala de
/// todos os keyframes de idle e crafting. Devolve `None` sem definicao ou sem
/// `world_items` (o Java deixa o AABB padrao do bloco).
pub fn render_bounding_box(definition: Option<&MultiblockDefinition>) -> Option<[f32; 6]> {
    let definition = definition?;
    if definition.world_items.is_empty() {
        return None;
    }
    let mut radius = 1.0_f64;
    for item in &definition.world_items {
        let mut max_offset = vec3_length(item.pos);
        let pivot = item.pivot.map(vec3_length).unwrap_or(0.0);
        let mut max_scale = vec3_max_component(item.size);
        if let Some(idle) = &item.idle {
            for frame in &idle.keyframes {
                max_offset = max_offset.max(vec3_length(vec3_add(item.pos, frame.offset)));
                max_scale =
                    max_scale.max(vec3_max_component(vec3_multiply(item.size, frame.scale)));
            }
        }
        if let Some(crafting) = &item.crafting {
            for frame in &crafting.keyframes {
                max_offset = max_offset.max(vec3_length(vec3_add(item.pos, frame.offset)));
                max_scale =
                    max_scale.max(vec3_max_component(vec3_multiply(item.size, frame.scale)));
            }
        }
        let reach = max_offset + pivot + max_scale * 2.0 + 2.0;
        radius = radius.max(reach);
    }
    let inflate = radius.min(64.0) as f32;
    Some([
        -inflate,
        -inflate,
        -inflate,
        1.0 + inflate,
        1.0 + inflate,
        1.0 + inflate,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    use mod_api::prelude::ItemsHost;
    use mod_api::testing::FakeHost;
    use mod_api::{Identifier, ItemKey};

    use crate::definitions::types::{
        CapabilityPorts, Easing, MultiblockModel, MultiblockPattern, MultiblockShape,
        MultiblockSounds, MultiblockTextures, MultiblockType, MultiblockWorldItem,
        WorldItemCraftingAnimation, WorldItemCraftingKeyframe, WorldItemIdleAnimation,
        WorldItemIdleKeyframe,
    };

    fn stack(id: &str, count: u32) -> (ItemStack, ItemKey) {
        let mut host = FakeHost::new();
        let identifier = Identifier::parse(id).expect("item id");
        host.registries
            .resolve_items([identifier.clone()])
            .expect("resolve item");
        let key = host.item_key(&identifier).expect("item key");
        (ItemStack::new(key, count).expect("stack"), key)
    }

    fn world_item(id: &str, slot: &str) -> MultiblockWorldItem {
        MultiblockWorldItem {
            id: id.to_string(),
            slot: slot.to_string(),
            render_type: ItemDisplayContext::Fixed,
            pos: [0.0, 0.0, 0.0],
            size: [1.0, 1.0, 1.0],
            rotation: [0.0, 0.0, 0.0],
            spin: [0.0, 0.0, 0.0],
            pivot: None,
            idle: None,
            crafting: None,
        }
    }

    fn definition(world_items: Vec<MultiblockWorldItem>) -> MultiblockDefinition {
        MultiblockDefinition {
            id: "infinity_nexus_multiblock:world_item_render_test".to_string(),
            schema_version: 1,
            mtype: MultiblockType::Storage,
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
            world_items,
            inventory_rows: 1,
            item_slots: Vec::new(),
            energy: None,
            fluid_tanks: Vec::new(),
            gui: None,
            sounds: MultiblockSounds::default(),
            textures: MultiblockTextures::default(),
            model: MultiblockModel::default(),
            shape: MultiblockShape::default(),
            capability_ports: CapabilityPorts::default(),
            resource_configs: std::collections::BTreeMap::new(),
            resource_tanks: std::collections::BTreeMap::new(),
            recipe: None,
        }
    }

    #[derive(Debug, PartialEq)]
    enum Event {
        Push,
        Pop,
        Translate([f32; 3]),
        Rotate([f32; 3], f32, [f32; 3]),
        Scale([f32; 3]),
        Item {
            stack: ItemStack,
            display: mod_api::ItemDisplayContext,
            owner_yaw: Option<f32>,
            seed: i32,
        },
    }

    struct RecordingDraw {
        events: Vec<Event>,
        partial: f32,
        game_time: i64,
        accept: bool,
    }

    impl RecordingDraw {
        fn new() -> Self {
            Self {
                events: Vec::new(),
                partial: 0.0,
                game_time: 0,
                accept: true,
            }
        }
    }

    impl BlockEntityDrawContext for RecordingDraw {
        fn push(&mut self) {
            self.events.push(Event::Push);
        }
        fn pop(&mut self) {
            self.events.push(Event::Pop);
        }
        fn translate(&mut self, by: [f32; 3]) {
            self.events.push(Event::Translate(by));
        }
        fn rotate_about(&mut self, axis: [f32; 3], degrees: f32, pivot: [f32; 3]) {
            self.events.push(Event::Rotate(axis, degrees, pivot));
        }
        fn scale(&mut self, by: [f32; 3]) {
            self.events.push(Event::Scale(by));
        }
        fn partial(&self) -> f32 {
            self.partial
        }
        fn game_time(&self) -> i64 {
            self.game_time
        }
        fn item(
            &mut self,
            stack: &ItemStack,
            display: mod_api::ItemDisplayContext,
            owner_yaw: Option<f32>,
            seed: i32,
        ) -> bool {
            self.events.push(Event::Item {
                stack: stack.clone(),
                display,
                owner_yaw,
                seed,
            });
            self.accept
        }
    }

    #[test]
    fn should_render_matches_java_gating() {
        let empty = definition(Vec::new());
        let with_items = definition(vec![world_item("item", "slot_0")]);
        assert!(!should_render(true, true, None));
        assert!(!should_render(true, true, Some(&empty)));
        assert!(!should_render(false, true, Some(&with_items)));
        assert!(!should_render(true, false, Some(&with_items)));
        assert!(should_render(true, true, Some(&with_items)));
    }

    #[test]
    fn collect_items_skips_invalid_empty_and_uses_world_item_index() {
        let (stack, _) = stack("minecraft:diamond", 1);
        let mut definition = definition(vec![
            world_item("a", "slot_0"),
            world_item("b", "missing"),
            world_item("c", "slot_1"),
            world_item("d", "slot_0"),
        ]);
        definition.inventory_rows = 1;
        let pos = [10, 64, -30];
        let base = pos_hash(pos);
        assert_eq!(base, (64 + (-30) * 31) * 31 + 10);

        let mut controller = WorldItemController::default();
        controller.apply_client_sync(
            true,
            true,
            false,
            0,
            0,
            [(0, Some(stack.clone())), (1, None)],
        );
        let entries = collect_items(&definition, &controller, CLIENT_INVENTORY_SIZE, &[], pos);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].item.id, "a");
        assert_eq!(entries[0].seed, base);
        assert_eq!(entries[0].stack, stack);
        assert_eq!(entries[1].item.id, "d");
        assert_eq!(entries[1].seed, base.wrapping_add(3));

        // Sem stacks sincronizados cai no inventario local (Java stackFor).
        let fallback = WorldItemController::default();
        let items = vec![Some(stack.clone()), None];
        let entries = collect_items(&definition, &fallback, 2, &items, pos);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].seed, base);
        assert_eq!(entries[1].seed, base.wrapping_add(3));

        // Inventario de tamanho 0 nao enxerga slot algum.
        let entries = collect_items(&definition, &fallback, 0, &items, pos);
        assert!(entries.is_empty());
    }

    #[test]
    fn draw_world_items_matches_java_transform_order() {
        let (stack, _) = stack("minecraft:diamond", 1);
        let mut item = world_item("item", "slot_0");
        item.pos = [0.25, 0.5, -0.5];
        item.size = [2.0, 3.0, 4.0];
        item.rotation = [10.0, 20.0, 30.0];
        item.pivot = Some([0.1, 0.2, 0.3]);
        let definition = definition(vec![item]);
        let mut controller = WorldItemController::default();
        controller.apply_client_sync(true, true, false, 0, 0, [(0, Some(stack.clone()))]);

        let mut draw = RecordingDraw::new();
        let pos = [1, 2, 3];
        let drawn = draw_world_items(
            &mut draw,
            &definition,
            &controller,
            pos,
            Some("east"),
            false,
            0.0,
            45.0,
            true,
        );
        assert_eq!(drawn, 1);
        assert_eq!(
            draw.events,
            vec![
                Event::Push,
                Event::Translate([0.5, 0.5, 0.5]),
                Event::Rotate([0.0, 1.0, 0.0], -270.0, [0.0, 0.0, 0.0]),
                Event::Translate([0.25, 0.5, -0.5]),
                Event::Translate([0.1, 0.2, 0.3]),
                Event::Rotate([1.0, 0.0, 0.0], 10.0, [0.0, 0.0, 0.0]),
                Event::Rotate([0.0, 1.0, 0.0], 20.0, [0.0, 0.0, 0.0]),
                Event::Rotate([0.0, 0.0, 1.0], 30.0, [0.0, 0.0, 0.0]),
                Event::Scale([2.0, 3.0, 4.0]),
                Event::Translate([-0.1, -0.2, -0.3]),
                Event::Item {
                    stack: stack.clone(),
                    display: mod_api::ItemDisplayContext::Fixed,
                    owner_yaw: Some(90.0),
                    seed: pos_hash(pos),
                },
                Event::Pop,
            ]
        );
    }

    #[test]
    fn draw_world_items_uses_idle_and_crafting_animations() {
        let (stack, _) = stack("minecraft:diamond", 1);
        let mut item = world_item("item", "slot_0");
        item.idle = Some(WorldItemIdleAnimation {
            loop_: true,
            duration: 10,
            easing: Easing::Linear,
            keyframes: vec![
                WorldItemIdleKeyframe {
                    time: 0,
                    offset: [0.0, 0.0, 0.0],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                    easing: None,
                },
                WorldItemIdleKeyframe {
                    time: 10,
                    offset: [1.0, 0.0, 0.0],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                    easing: None,
                },
            ],
        });
        item.crafting = Some(WorldItemCraftingAnimation {
            easing: Easing::Linear,
            keyframes: vec![
                WorldItemCraftingKeyframe {
                    progress: 0.0,
                    offset: [0.0; 3],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                    easing: None,
                },
                WorldItemCraftingKeyframe {
                    progress: 1.0,
                    offset: [2.0, 0.0, 0.0],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                    easing: None,
                },
            ],
        });
        let definition = definition(vec![item]);
        let mut controller = WorldItemController::default();
        controller.apply_client_sync(true, true, false, 0, 0, [(0, Some(stack))]);

        let mut draw = RecordingDraw::new();
        draw_world_items(
            &mut draw,
            &definition,
            &controller,
            [0, 0, 0],
            Some("north"),
            false,
            0.0,
            104.5,
            true,
        );
        assert!(matches!(
            draw.events.get(3),
            Some(Event::Translate([x, 0.0, 0.0])) if (*x - 0.45).abs() < 1e-5
        ));

        let mut draw = RecordingDraw::new();
        draw_world_items(
            &mut draw,
            &definition,
            &controller,
            [0, 0, 0],
            Some("north"),
            true,
            0.5,
            104.5,
            true,
        );
        assert!(matches!(
            draw.events.get(3),
            Some(Event::Translate([x, 0.0, 0.0])) if (*x - 1.0).abs() < 1e-5
        ));
    }

    #[test]
    fn draw_world_items_handles_empty_and_rejected_draws() {
        let (stack, _) = stack("minecraft:diamond", 1);
        let definition = definition(vec![world_item("item", "slot_0")]);
        let mut controller = WorldItemController::default();
        let mut draw = RecordingDraw::new();
        assert_eq!(
            draw_world_items(
                &mut draw,
                &definition,
                &controller,
                [0, 0, 0],
                None,
                false,
                0.0,
                0.0,
                true,
            ),
            0
        );
        assert!(draw.events.is_empty());

        controller.apply_client_sync(true, true, false, 0, 0, [(0, Some(stack))]);
        let mut draw = RecordingDraw::new();
        draw.accept = false;
        assert_eq!(
            draw_world_items(
                &mut draw,
                &definition,
                &controller,
                [0, 0, 0],
                None,
                false,
                0.0,
                0.0,
                true,
            ),
            0
        );
        assert!(matches!(draw.events.last(), Some(Event::Pop)));
    }

    #[test]
    fn draw_world_items_falls_back_to_client_be_inventory() {
        let (stack, _) = stack("minecraft:diamond", 1);
        let definition = definition(vec![world_item("item", "slot_7")]);
        let controller = WorldItemController::default();
        let mut inventory = vec![None; CLIENT_INVENTORY_SIZE];
        inventory[7] = Some(stack.clone());
        let mut draw = RecordingDraw::new();
        let drawn = draw_world_items_with_inventory(
            &mut draw,
            &definition,
            &controller,
            &inventory,
            [0, 0, 0],
            None,
            false,
            0.0,
            0.0,
            true,
        );
        assert_eq!(drawn, 1);
        assert!(draw.events.iter().any(|event| matches!(
            event,
            Event::Item { stack: drawn_stack, .. } if *drawn_stack == stack
        )));

        // Um stack sincronizado (mesmo vazio) tem prioridade sobre o inventario.
        let mut synced = WorldItemController::default();
        synced.apply_client_sync(true, true, false, 0, 0, [(7, None)]);
        let mut draw = RecordingDraw::new();
        assert_eq!(
            draw_world_items_with_inventory(
                &mut draw,
                &definition,
                &synced,
                &inventory,
                [0, 0, 0],
                None,
                false,
                0.0,
                0.0,
                true,
            ),
            0
        );
        assert!(draw.events.is_empty());
    }

    #[test]
    fn crafting_progress_and_elapsed_match_java() {
        assert_eq!(crafting_progress(false, 5, 15, 20, 0.5), 0.0);
        assert_eq!(crafting_progress(true, 5, 15, 0, 0.5), 0.0);
        assert!((crafting_progress(true, 4, 8, 10, 0.5) - 0.6).abs() < 1e-6);
        assert_eq!(crafting_progress(true, 8, 10, 10, 1.0), 1.0);
        assert_eq!(crafting_progress(true, 0, 20, 10, 1.0), 1.0);
        assert_eq!(crafting_progress(true, 2, 4, 10, -1.0), 0.0);
        assert_eq!(elapsed_ticks(100, 0.5), 100.5);
    }

    #[test]
    fn facing_y_rotation_owner_yaw_and_display_context() {
        // Direction.toYRot(): sul=0, oeste=90, norte=180, leste=270 (negado).
        assert_eq!(y_rotation_degrees(Some("north")), -180.0);
        assert_eq!(y_rotation_degrees(Some("east")), -270.0);
        assert_eq!(y_rotation_degrees(Some("south")), 0.0);
        assert_eq!(y_rotation_degrees(Some("west")), -90.0);
        assert_eq!(y_rotation_degrees(None), -180.0);

        // facing.getOpposite().toYRot(): norte=0, leste=90, sul=180, oeste=270.
        assert_eq!(owner_yaw_degrees(Some("north")), 0.0);
        assert_eq!(owner_yaw_degrees(Some("east")), 90.0);
        assert_eq!(owner_yaw_degrees(Some("south")), 180.0);
        assert_eq!(owner_yaw_degrees(Some("west")), 270.0);
        assert_eq!(owner_yaw_degrees(None), 0.0);

        assert_eq!(display_context(ItemDisplayContext::None), mod_api::ItemDisplayContext::None);
        assert_eq!(
            display_context(ItemDisplayContext::ThirdPersonLeftHand),
            mod_api::ItemDisplayContext::ThirdPersonLeftHand
        );
        assert_eq!(
            display_context(ItemDisplayContext::ThirdPersonRightHand),
            mod_api::ItemDisplayContext::ThirdPersonRightHand
        );
        assert_eq!(
            display_context(ItemDisplayContext::FirstPersonLeftHand),
            mod_api::ItemDisplayContext::FirstPersonLeftHand
        );
        assert_eq!(
            display_context(ItemDisplayContext::FirstPersonRightHand),
            mod_api::ItemDisplayContext::FirstPersonRightHand
        );
        assert_eq!(display_context(ItemDisplayContext::Head), mod_api::ItemDisplayContext::Head);
        assert_eq!(display_context(ItemDisplayContext::Gui), mod_api::ItemDisplayContext::Gui);
        assert_eq!(display_context(ItemDisplayContext::Ground), mod_api::ItemDisplayContext::Ground);
        assert_eq!(display_context(ItemDisplayContext::Fixed), mod_api::ItemDisplayContext::Fixed);
        assert_eq!(
            display_context(ItemDisplayContext::OnShelf),
            mod_api::ItemDisplayContext::OnShelf
        );
    }

    #[test]
    fn render_bounding_box_matches_java_reach_and_cap() {
        assert!(render_bounding_box(None).is_none());
        let empty = definition(Vec::new());
        assert!(render_bounding_box(Some(&empty)).is_none());

        let plain = definition(vec![world_item("item", "slot_0")]);
        assert_eq!(
            render_bounding_box(Some(&plain)),
            Some([-4.0, -4.0, -4.0, 5.0, 5.0, 5.0])
        );

        let mut item = world_item("item", "slot_0");
        item.pos = [3.0, 4.0, 0.0];
        item.size = [2.0, -1.0, 1.0];
        item.pivot = Some([0.1, 0.2, 0.3]);
        item.idle = Some(WorldItemIdleAnimation {
            loop_: true,
            duration: 20,
            easing: Easing::Linear,
            keyframes: vec![
                WorldItemIdleKeyframe {
                    time: 0,
                    offset: [0.0; 3],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                    easing: None,
                },
                WorldItemIdleKeyframe {
                    time: 10,
                    offset: [10.0, 0.0, 0.0],
                    rotation: [0.0; 3],
                    scale: [2.0, 1.0, 1.0],
                    easing: None,
                },
            ],
        });
        item.crafting = Some(WorldItemCraftingAnimation {
            easing: Easing::Linear,
            keyframes: vec![WorldItemCraftingKeyframe {
                progress: 1.0,
                offset: [6.0, 8.0, 0.0],
                rotation: [0.0; 3],
                scale: [0.5, 0.5, 0.5],
                easing: None,
            }],
        });
        let with_anim = definition(vec![item]);
        let bounds = render_bounding_box(Some(&with_anim)).expect("bounds");
        // maxOffset = max(|pos|=5, |pos+(10,0,0)|=sqrt(13^2+4^2), |pos+(6,8,0)|=sqrt(9^2+12^2)=15)
        // pivot = sqrt(0.14); maxScale = max(max|size|=2, max|size*2|=4, 1) = 4
        // reach = 15 + sqrt(0.14) + 8 + 2 ~= 25.3742
        let expected = (15.0 + 0.14_f64.sqrt() + 8.0 + 2.0) as f32;
        assert_eq!(
            bounds,
            [-expected, -expected, -expected, 1.0 + expected, 1.0 + expected, 1.0 + expected]
        );

        let mut huge = world_item("huge", "slot_0");
        huge.pos = [1000.0, 0.0, 0.0];
        let capped = render_bounding_box(Some(&definition(vec![huge]))).expect("bounds");
        assert_eq!(capped, [-64.0, -64.0, -64.0, 65.0, 65.0, 65.0]);
    }
}
