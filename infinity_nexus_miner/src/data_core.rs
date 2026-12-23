//! Data Core (NeoForge: `DataCore`): registra minerios e guarda a contagem de
//! minerios extraidos no componente `infinity_nexus_miner:miner_ores`.

use mod_api::{
    ClientHost, Component, Compound, HostSide, HostTransaction, InteractionResult, ItemPart,
    ItemPlace, ItemStack, LegacyRandom, RandomSource, Tag, Text, TooltipEvent, UseOnEvent,
};

use infinity_nexus_core::utils::compound_get;

use crate::keys;
use crate::recipes;
use crate::text;

pub const COMPONENT_ID: &str = "infinity_nexus_miner:miner_ores";
pub const MAX_SLOTS: usize = 16;
pub const MAX_PROGRESS: i32 = 256;

pub struct OresComponent;

impl Component for OresComponent {
    type Value = Compound;

    fn id(&self) -> &str {
        COMPONENT_ID
    }

    fn decode(&self, value: &Tag) -> Option<Compound> {
        match value {
            Tag::Compound(compound) => Some(compound.clone()),
            _ => None,
        }
    }

    fn encode(&self, value: Compound) -> Tag {
        Tag::Compound(value)
    }
}

pub const ORES_COMPONENT: OresComponent = OresComponent;

/// Le o mapa `chave do minerio -> contagem`.
pub fn read_ores(stack: &ItemStack) -> Compound {
    stack.get(&ORES_COMPONENT).unwrap_or_default()
}

fn write_ores(stack: &mut ItemStack, compound: Compound) {
    let _ = stack.set(&ORES_COMPONENT, compound);
}

fn count_in(compound: &Compound, key: &str) -> i32 {
    match compound_get(compound, key) {
        Some(Tag::Int(value)) => *value,
        _ => 0,
    }
}

pub fn has_ore(stack: &ItemStack, key: &str) -> bool {
    compound_get(&read_ores(stack), key).is_some()
}

pub fn ore_count(stack: &ItemStack, key: &str) -> i32 {
    count_in(&read_ores(stack), key)
}

pub fn registered_count(stack: &ItemStack) -> usize {
    read_ores(stack).len()
}

pub fn complete_count(stack: &ItemStack) -> usize {
    count_complete(&read_ores(stack))
}

fn count_complete(compound: &Compound) -> usize {
    compound
        .values()
        .filter(|tag| matches!(tag, Tag::Int(value) if *value >= MAX_PROGRESS))
        .count()
}

pub fn total_mined(stack: &ItemStack) -> i64 {
    total_mined_in(&read_ores(stack))
}

fn total_mined_in(compound: &Compound) -> i64 {
    compound
        .values()
        .map(|tag| match tag {
            Tag::Int(value) => i64::from(*value),
            _ => 0,
        })
        .sum()
}

/// Resultado de tentar registrar um minerio no Data Core.
pub enum AddOutcome {
    AlreadyRegistered,
    Added { registered: usize },
    Full,
}

/// `DataCore.onItemUse`/`registerOre`: registra o minerio com contagem 0 se ainda
/// nao existir e houver espaco.
pub fn try_register(stack: &mut ItemStack, key: &str) -> AddOutcome {
    let mut compound = read_ores(stack);
    if compound_get(&compound, key).is_some() {
        return AddOutcome::AlreadyRegistered;
    }
    if compound.len() >= MAX_SLOTS {
        return AddOutcome::Full;
    }
    compound.insert(key.into(), Tag::Int(0));
    let registered = compound.len();
    write_ores(stack, compound);
    AddOutcome::Added { registered }
}

/// `DataCore.addOre`: soma 1 na contagem do minerio (ate 256), registrando-o se
/// ainda nao existir e houver espaco. Devolve a nova contagem.
pub fn accumulate(stack: &mut ItemStack, key: &str) -> Option<i32> {
    let mut compound = read_ores(stack);
    if compound_get(&compound, key).is_some() {
        let next = (count_in(&compound, key) + 1).min(MAX_PROGRESS);
        compound.insert(key.into(), Tag::Int(next));
        write_ores(stack, compound);
        return Some(next);
    }
    if compound.len() >= MAX_SLOTS {
        return None;
    }
    compound.insert(key.into(), Tag::Int(1));
    write_ores(stack, compound);
    Some(1)
}

/// `DataCore.selectRandomComplete`: sorteia um minerio com contagem cheia (256).
pub fn select_random_complete(stack: &ItemStack, rng: &mut LegacyRandom) -> Option<String> {
    let compound = read_ores(stack);
    let complete: Vec<String> = compound
        .iter()
        .filter(|(_, tag)| matches!(tag, Tag::Int(value) if *value >= MAX_PROGRESS))
        .map(|(key, _)| key.to_string_lossy())
        .collect();
    if complete.is_empty() {
        return None;
    }
    let index = rng.next_int_bound(complete.len() as i32).ok()? as usize;
    complete.get(index).cloned()
}

fn push_line(lines: &mut Vec<(Text, u32)>, text: Text) {
    lines.push((text, u32::MAX));
}

const SHIFT_HINT_KEYS: [&str; 4] = [
    "tooltip.infinity_nexus_miner.shift",
    "tooltip.infinity_nexus.press_shift",
    "tooltip.infinity_nexus.pressShift",
    "tooltip.infinity_nexus_core.pressShift",
];

/// Part do item Data Core: tooltip com o resumo/lista de minerios e registro
/// por clique direito em um minerio.
pub struct DataCorePart;

#[mod_api::horizon_part]
impl ItemPart for DataCorePart {
    fn tooltip(&self, host: &dyn ClientHost, event: &mut TooltipEvent<'_>) {
        let compound = read_ores(event.stack);
        if compound.is_empty() {
            push_line(
                event.lines,
                text::legacy_line(
                    &host
                        .translate("tooltip.data_core.empty")
                        .unwrap_or_else(|| "§7No ores registered".to_string()),
                ),
            );
            return;
        }
        let registered = compound.len().to_string();
        let complete = count_complete(&compound).to_string();
        let total = total_mined_in(&compound).to_string();
        let summary = format!(
            "{}  {}  {}",
            text::formatted(
                host,
                "tooltip.data_core.compact.ores_count",
                &[registered, MAX_SLOTS.to_string()],
                "§7Ores: §f%d§7/§e%d",
            ),
            text::formatted(
                host,
                "tooltip.data_core.compact.complete_ores",
                &[complete],
                "§7Complete: §a%d",
            ),
            text::formatted(
                host,
                "tooltip.data_core.compact.total_mined",
                &[total],
                "§7Total mined: §f%d",
            ),
        );
        push_line(event.lines, text::legacy_line(&summary));
        if host.modifiers().shift() {
            for (key, tag) in compound.iter().take(12) {
                let count = match tag {
                    Tag::Int(value) => *value,
                    _ => 0,
                };
                let marker = if count >= MAX_PROGRESS { "§a[OK] " } else { "§7" };
                let name = recipes::ore_display_name(&key.to_string_lossy());
                push_line(
                    event.lines,
                    text::legacy_line(&format!("{marker} - {name} {count}/{MAX_PROGRESS}")),
                );
            }
        } else {
            let hint = text::translate_chain(host, &SHIFT_HINT_KEYS)
                .unwrap_or_else(|| "Press Shift to see more".to_string());
            push_line(event.lines, text::legacy_line(&format!("§8{hint}")));
        }
    }

    fn use_on(
        &self,
        host: HostSide<'_>,
        event: &mut UseOnEvent<'_>,
    ) -> Option<InteractionResult> {
        match host {
            HostSide::Client(host) => {
                let level = host.level(host.dimension())?;
                let state = level.block_state(&*host, event.pos)?;
                recipes::ore_key_for_block(&*host, state)?;
                Some(InteractionResult::Success)
            }
            HostSide::Server(host) => {
                let level = host.level(host.dimension())?;
                let state = level.block_state(&*host, event.pos)?;
                let ore_key = recipes::ore_key_for_block(&*host, state)?;
                let place = ItemPlace::PlayerHand {
                    player: event.player,
                    hand: event.hand,
                };
                let current = place.stack(host)?;
                if keys::keys(&*host).data_core != Some(current.item()) {
                    return None;
                }
                let name = recipes::ore_display_name(&ore_key);
                let mut outcome: Option<AddOutcome> = None;
                let edited = host.transaction(|host, tx| -> Result<(), ()> {
                    let ok = place.edit(host, tx, |stack| {
                        outcome = Some(try_register(stack, &ore_key));
                    });
                    if ok {
                        Ok(())
                    } else {
                        Err(())
                    }
                });
                if edited.is_err() {
                    return None;
                }
                let message = match outcome {
                    Some(AddOutcome::AlreadyRegistered) => text::formatted(
                        &*host,
                        "message.data_core.ore_already_registered",
                        &[name.clone()],
                        "§eData Core: %s already registered.",
                    ),
                    Some(AddOutcome::Added { registered }) => text::formatted(
                        &*host,
                        "message.data_core.ore_added",
                        &[
                            name.clone(),
                            registered.to_string(),
                            MAX_SLOTS.to_string(),
                            "0".to_string(),
                            MAX_PROGRESS.to_string(),
                        ],
                        "§aData Core: %s registered (%d/%d, %d/%d)",
                    ),
                    Some(AddOutcome::Full) => text::formatted(
                        &*host,
                        "message.data_core.no_space",
                        &[],
                        "§cData Core is full (16 ores).",
                    ),
                    None => return Some(InteractionResult::Success),
                };
                if let Some(player) = host.player(event.player) {
                    let _ = player.tell(&mut *host, text::legacy_line(&message));
                }
                Some(InteractionResult::Success)
            }
        }
    }
}
