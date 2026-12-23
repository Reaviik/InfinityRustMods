//! Comportamento dos itens (NeoForge: `items/custom/LinkingTool`, `ComponentItem`
//! e `UpgradeItem`).

use mod_api::{
    ClientHost, Hand, Host, HostSide, HostTransaction, InteractionResult, ItemPart, ItemPlace,
    ItemResource, ItemStack, OnItemUseFirstEvent, Registrar, ServerHost, SoundSource,
    SupportsEnchantmentEvent, Text, TooltipEvent, UseItemEvent,
};
use mod_api::text::TextStyle;

use crate::components::{
    LinkTarget, ANCESTRAL_COMPONENT_DURABILITY_COMPONENT, ANCESTRAL_COMPONENT_USES_COMPONENT,
    ENCHANTMENT_GLINT_OVERRIDE_COMPONENT, ITEM_NAME_COMPONENT, LINKINGTOOL_COORDS_COMPONENT,
    PUSHER_DIRECTION_COMPONENT,
};
use crate::content::{
    ADVANCED_COMPONENT, ANCESTRAL_COMPONENT, BASIC_COMPONENT, INFINITY_COMPONENT,
    INTEGRAL_COMPONENT, LINKING_TOOL, LOGIC_COMPONENT, MUFFLER_UPGRADE, PUSHER_UPGRADE,
    REDSTONE_COMPONENT, REFINED_COMPONENT, REINFORCED_COMPONENT, SPEED_UPGRADE,
    STRENGTH_UPGRADE,
};
use crate::utils::{effective_component, ModUtils, SoundUtils};

const SOUND_UI_STONECUTTER_TAKE_RESULT: &str = "minecraft:ui.stonecutter.take_result";

fn item_id_is(host: &dyn Host, stack: &ItemStack, id: &str) -> bool {
    stack.item().id(host) == id
}

/// `Minecraft.getInstance().hasShiftDown()`/`player.isShiftKeyDown()`: no servidor,
/// o flag da tecla shift do jogador (`EntityRef::is_shift_key_down`).
fn shift_down(host: &dyn Host, player_entity_id: i32) -> bool {
    host.entity(player_entity_id as u32)
        .and_then(|entity| entity.is_shift_key_down(host))
        .unwrap_or(false)
}

fn legacy_color(code: char) -> Option<&'static str> {
    Some(match code {
        '0' => "#000000",
        '1' => "#0000AA",
        '2' => "#00AA00",
        '3' => "#00AAAA",
        '4' => "#AA0000",
        '5' => "#AA00AA",
        '6' => "#FFAA00",
        '7' => "#AAAAAA",
        '8' => "#555555",
        '9' => "#5555FF",
        'a' => "#55FF55",
        'b' => "#55FFFF",
        'c' => "#FF5555",
        'd' => "#FF55FF",
        'e' => "#FFFF55",
        'f' => "#FFFFFF",
        _ => return None,
    })
}

/// Converte codigos de formatacao legados em `Text` estilizado sem chamar o
/// host: o tooltip roda a cada quadro e `text_from_legacy`/`item_key` sao
/// chamadas de host que nao devem entrar no orcamento de CPU do hook.
fn legacy_line(text: &str) -> Text {
    fn push_segment(root: &mut Option<Text>, segment: &mut String, style: &TextStyle) {
        if segment.is_empty() {
            return;
        }
        let part = Text::literal(std::mem::take(segment)).with_style(style.clone());
        *root = Some(match root.take() {
            Some(existing) => existing.append(part),
            None => part,
        });
    }
    let mut root: Option<Text> = None;
    let mut style = TextStyle::default();
    let mut segment = String::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '§' {
            segment.push(ch);
            continue;
        }
        let Some(code) = chars.next() else {
            segment.push('§');
            break;
        };
        push_segment(&mut root, &mut segment, &style);
        let code = code.to_ascii_lowercase();
        if let Some(color) = legacy_color(code) {
            style = TextStyle::default();
            style.color = Some(color.to_string());
        } else {
            match code {
                'l' => style.bold = Some(true),
                'o' => style.italic = Some(true),
                'n' => style.underlined = Some(true),
                'm' => style.strikethrough = Some(true),
                'r' => style = TextStyle::default(),
                _ => {}
            }
        }
    }
    push_segment(&mut root, &mut segment, &style);
    root.unwrap_or_else(|| Text::literal(""))
}

fn translated(key: &str) -> Text {
    Text::translate(key, Vec::new())
}

fn push_line(lines: &mut Vec<(Text, u32)>, text: Text) {
    lines.push((text, u32::MAX));
}

/// `LinkingTool`: copia as coordenadas do bloco clicado (com shift) para o
/// componente `linkingtool_coords` e renomeia a ferramenta.
pub struct LinkingToolPart;

#[mod_api::horizon_part]
impl ItemPart for LinkingToolPart {
    fn tooltip(&self, host: &dyn ClientHost, event: &mut TooltipEvent<'_>) {
        if host.modifiers().shift() {
            push_line(event.lines, Text::literal("***WIPE***"));
            push_line(
                event.lines,
                translated("tooltip.infinity_nexus_core.linking_tool"),
            );
        } else {
            push_line(
                event.lines,
                translated("tooltip.infinity_nexus_core.pressShift"),
            );
        }
    }

    /// `onItemUseFirst`: so age no servidor e com shift; grava o nome
    /// (`minecraft:item_name`) e `linkingtool_coords` (posicao e dimensao) na
    /// mao principal e manda a mensagem `X: x, Y: y, Z: z` ao jogador. Devolve
    /// `None` (Pass), como o `super.onItemUseFirst` do Java.
    fn on_item_use_first(
        &self,
        host: &mut dyn ServerHost,
        event: &mut OnItemUseFirstEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        if !shift_down(host, click.player_entity_id) {
            return None;
        }
        let [x, y, z] = click.pos;
        let place = ItemPlace::PlayerHand {
            player: click.player,
            hand: Hand::Main,
        };
        let name = format!("w=0,x={x},y={y},z={z}");
        let dimension = click.dimension.key().id().to_string();
        let edited = host.transaction(|host, tx| -> Result<(), ()> {
            let ok = place.edit(host, tx, |stack| {
                let _ = stack.set(&ITEM_NAME_COMPONENT, name.clone());
                let _ = stack.set(
                    &LINKINGTOOL_COORDS_COMPONENT,
                    LinkTarget {
                        pos: [x, y, z],
                        dimension: dimension.clone(),
                    },
                );
            });
            if ok { Ok(()) } else { Err(()) }
        });
        if edited.is_ok() {
            if let Some(player) = host.player(click.player) {
                let _ = player.tell(host, Text::literal(format!("X: {x}, Y: {y}, Z: {z}")));
            }
        }
        None
    }
}

/// `ComponentItem` dos 8 componentes comuns (redstone..infinity). O nivel e
/// fixo por item, entao vem do registro do part (sem consultar o host).
pub struct ComponentItemPart {
    level: i32,
    durability: &'static str,
}

impl ComponentItemPart {
    pub const fn new(level: i32, durability: &'static str) -> Self {
        Self { level, durability }
    }
}

#[mod_api::horizon_part]
impl ItemPart for ComponentItemPart {
    fn tooltip(&self, host: &dyn ClientHost, event: &mut TooltipEvent<'_>) {
        if host.modifiers().shift() {
            push_line(
                event.lines,
                legacy_line(&format!("§eLevel: §9{}", self.level)),
            );
            push_line(event.lines, legacy_line(self.durability));
            push_line(
                event.lines,
                translated("tooltip.infinity_nexus_core.component_install"),
            );
        } else {
            push_line(
                event.lines,
                translated("tooltip.infinity_nexus_core.pressShift"),
            );
        }
    }

    /// `supportsEnchantment` -> `true` para qualquer encantamento.
    fn supports_enchantment(
        &self,
        _host: &dyn Host,
        _event: &mut SupportsEnchantmentEvent<'_>,
    ) -> Option<bool> {
        Some(true)
    }
}

/// `ComponentItem` do `ancestral_component`: tooltip especial e upgrade de
/// durabilidade infinita com um `infinity_component` na mao secundaria.
pub struct AncestralComponentPart;

#[mod_api::horizon_part]
impl ItemPart for AncestralComponentPart {
    fn tooltip(&self, host: &dyn ClientHost, event: &mut TooltipEvent<'_>) {
        if host.modifiers().shift() {
            let level = 9;
            push_line(
                event.lines,
                legacy_line(&format!("§eLevel: §9{level}")),
            );
            let infinite = event
                .stack
                .get(&ANCESTRAL_COMPONENT_DURABILITY_COMPONENT)
                .unwrap_or(false);
            let uses = event
                .stack
                .get(&ANCESTRAL_COMPONENT_USES_COMPONENT)
                .unwrap_or(1);
            let uses_line = format!(
                "§2Uses:{}§e{}",
                if infinite { " §58 " } else { " " },
                uses
            );
            push_line(event.lines, legacy_line(&uses_line));
            push_line(
                event.lines,
                translated("tooltip.infinity_nexus_core.infinity_ancestral_component"),
            );
            push_line(
                event.lines,
                translated("tooltip.infinity_nexus_core.component_install"),
            );
        } else {
            push_line(
                event.lines,
                translated("tooltip.infinity_nexus_core.pressShift"),
            );
        }
    }

    fn supports_enchantment(
        &self,
        _host: &dyn Host,
        _event: &mut SupportsEnchantmentEvent<'_>,
    ) -> Option<bool> {
        Some(true)
    }

    /// `use`: ancestral na mao principal sem durabilidade infinita + infinity
    /// component na secundaria -> dano 0, `ancestral_component_durability = true`
    /// e consome 1 da secundaria. O glint de encantado (o `isFoil` do Java, que
    /// segue o componente de durabilidade) e gravado em
    /// `minecraft:enchantment_glint_override`.
    fn use_item(&self, host: HostSide, event: &mut UseItemEvent<'_>) -> Option<InteractionResult> {
        let HostSide::Server(host) = host else {
            return None;
        };
        let main = ItemPlace::PlayerHand {
            player: event.player,
            hand: Hand::Main,
        };
        let Some(main_stack) = main.stack(host) else {
            return None;
        };
        if !item_id_is(host, &main_stack, ANCESTRAL_COMPONENT) {
            return None;
        }
        if effective_component(
            &*host,
            &main_stack,
            &ANCESTRAL_COMPONENT_DURABILITY_COMPONENT,
        )
        .unwrap_or(false)
        {
            // O `isFoil` do Java e dinamico; aqui o glint fica gravado na pilha. Pilhas
            // antigas (sem o override) ganham o glint no proximo uso.
            if main_stack.get(&ENCHANTMENT_GLINT_OVERRIDE_COMPONENT) != Some(true) {
                let _ = host.transaction(|host, tx| -> Result<(), ()> {
                    if main.edit(host, tx, |stack| {
                        let _ = stack.set(&ENCHANTMENT_GLINT_OVERRIDE_COMPONENT, true);
                    }) {
                        Ok(())
                    } else {
                        Err(())
                    }
                });
            }
            return None;
        }
        let off = ItemPlace::PlayerHand {
            player: event.player,
            hand: Hand::Off,
        };
        let Some(off_stack) = off.stack(host) else {
            return None;
        };
        if !item_id_is(host, &off_stack, INFINITY_COMPONENT) {
            return None;
        }
        let off_resource = ItemResource::of(&off_stack);
        let _ = host.transaction(|host, tx| -> Result<(), ()> {
            let edited = main.edit(host, tx, |stack| {
                stack.set_damage(0);
                let _ = stack.set(&ANCESTRAL_COMPONENT_DURABILITY_COMPONENT, true);
                let _ = stack.set(&ENCHANTMENT_GLINT_OVERRIDE_COMPONENT, true);
            });
            if !edited {
                return Err(());
            }
            let _ = off.extract(host, tx, &off_resource, 1);
            Ok(())
        });
        None
    }
}

/// Qual upgrade e (o Java distingue pelo item comparado em `ModItems`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpgradeKind {
    Speed,
    Strength,
    Muffler,
    Pusher,
}

/// `UpgradeItem`: tooltip por tipo e, no `pusher_upgrade`, ciclagem da
/// direcao de ejetacao com shift + clique direito no ar.
pub struct UpgradeItemPart {
    kind: UpgradeKind,
}

impl UpgradeItemPart {
    pub const fn new(kind: UpgradeKind) -> Self {
        Self { kind }
    }

    fn description_key(&self) -> Option<&'static str> {
        match self.kind {
            UpgradeKind::Speed => Some("item.infinity_nexus_core.speed_description"),
            UpgradeKind::Strength => Some("item.infinity_nexus_core.strength_description"),
            UpgradeKind::Muffler => Some("item.infinity_nexus_core.muffler_description"),
            UpgradeKind::Pusher => Some("item.infinity_nexus_core.pusher_description"),
        }
    }
}

fn pusher_direction_line(stack: &ItemStack) -> Text {
    let direction = stack
        .get(&PUSHER_DIRECTION_COMPONENT)
        .unwrap_or_else(|| "up".to_string());
    legacy_line(&format!("§c{}", direction.to_uppercase()))
}

#[mod_api::horizon_part]
impl ItemPart for UpgradeItemPart {
    fn tooltip(&self, host: &dyn ClientHost, event: &mut TooltipEvent<'_>) {
        if host.modifiers().shift() {
            if let Some(key) = self.description_key() {
                push_line(event.lines, translated(key));
            }
            if self.kind == UpgradeKind::Pusher {
                push_line(event.lines, pusher_direction_line(event.stack));
            }
            push_line(
                event.lines,
                translated("tooltip.infinity_nexus_core.upgrade_install"),
            );
        } else {
            push_line(
                event.lines,
                translated("tooltip.infinity_nexus_core.pressShift"),
            );
            if self.kind == UpgradeKind::Pusher {
                push_line(event.lines, pusher_direction_line(event.stack));
            }
        }
    }

    fn use_item(&self, host: HostSide, event: &mut UseItemEvent<'_>) -> Option<InteractionResult> {
        if self.kind != UpgradeKind::Pusher {
            return None;
        }
        let HostSide::Server(host) = host else {
            return None;
        };
        if !shift_down(host, event.player_entity_id) {
            return None;
        }
        let place = ItemPlace::PlayerHand {
            player: event.player,
            hand: Hand::Main,
        };
        let Some(main_stack) = place.stack(host) else {
            return None;
        };
        if !item_id_is(host, &main_stack, PUSHER_UPGRADE) {
            return None;
        }
        let current = effective_component(&*host, &main_stack, &PUSHER_DIRECTION_COMPONENT)
            .unwrap_or_else(|| "up".to_string());
        let side = ModUtils::cycle_side_value(&current);
        let edited = host.transaction(|host, tx| -> Result<(), ()> {
            let ok = place.edit(host, tx, |stack| {
                let _ = stack.set(&PUSHER_DIRECTION_COMPONENT, side.to_string());
            });
            if ok { Ok(()) } else { Err(()) }
        });
        if edited.is_ok() {
            if let Some(player) = host.player(event.player) {
                if let Some(level) = player.level(host) {
                    let pos = player
                        .entity()
                        .block_position(host)
                        .unwrap_or([0, 0, 0]);
                    SoundUtils::play_sound(
                        host,
                        level,
                        pos,
                        SoundSource::Blocks,
                        SOUND_UI_STONECUTTER_TAKE_RESULT,
                        0.1,
                        1.0,
                    );
                }
                let _ = player.tell(host, Text::literal(format!("Direction: {side}")));
            }
        }
        None
    }
}

/// Anexa os parts dos itens do mod (chamado em `Hooks::register`).
pub fn register(r: &mut dyn Registrar) {
    let key = r.item_key(LINKING_TOOL);
    r.item_part(key, LinkingToolPart);

    let components: [(i32, &str, &str); 8] = [
        (1, REDSTONE_COMPONENT, "§2Base Durability:§e 1000"),
        (2, BASIC_COMPONENT, "§2Base Durability:§e 2000"),
        (3, REINFORCED_COMPONENT, "§2Base Durability:§e 4000"),
        (4, LOGIC_COMPONENT, "§2Base Durability:§e 8000"),
        (5, ADVANCED_COMPONENT, "§2Base Durability:§e 16000"),
        (6, REFINED_COMPONENT, "§2Base Durability:§e 32000"),
        (7, INTEGRAL_COMPONENT, "§2Base Durability:§e 64000"),
        (8, INFINITY_COMPONENT, "§2Base Durability:§e Infinity"),
    ];
    for (level, id, durability) in components {
        let key = r.item_key(id);
        r.item_part(key, ComponentItemPart::new(level, durability));
    }
    let key = r.item_key(ANCESTRAL_COMPONENT);
    r.item_part(key, AncestralComponentPart);

    let upgrades: [(&str, UpgradeKind); 4] = [
        (SPEED_UPGRADE, UpgradeKind::Speed),
        (STRENGTH_UPGRADE, UpgradeKind::Strength),
        (MUFFLER_UPGRADE, UpgradeKind::Muffler),
        (PUSHER_UPGRADE, UpgradeKind::Pusher),
    ];
    for (id, kind) in upgrades {
        let key = r.item_key(id);
        r.item_part(key, UpgradeItemPart::new(kind));
    }
}
