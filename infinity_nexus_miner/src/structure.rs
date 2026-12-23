//! Estrutura multiblock do minerador (NeoForge: `MinerTierStructure`).

use mod_api::{BlockUpdateFlags, Host, ItemStack, LevelRef, ServerHost};

use infinity_nexus_core::RestrictedItemStackHandler;

use crate::content;
use crate::keys;

const STRUCTURE_SLOT: usize = 17;

/// Raio e altura da estrutura para o nivel do componente (1..=9).
fn radius_and_height(tier: i32) -> (i32, i32) {
    if tier <= 2 {
        (2, 4)
    } else if tier <= 4 {
        (3, 6)
    } else if tier <= 6 {
        (4, 8)
    } else {
        (5, 10)
    }
}

fn is_air_id(id: Option<&str>) -> bool {
    match id {
        None => true,
        Some(id) => matches!(id, "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"),
    }
}

/// Id do bloco, sem as propriedades do estado.
fn state_block_id(host: &dyn Host, state: mod_api::BlockState) -> Option<String> {
    host.block_state_string(state)
        .map(|name| name.split('[').next().unwrap_or(&name).to_string())
}

/// `MinerTierStructure.isStructureStack`: o item e um dos 9 blocos de estrutura.
pub fn is_structure_stack(host: &dyn Host, stack: &ItemStack) -> bool {
    let keys = keys::keys(host);
    keys.structures
        .iter()
        .flatten()
        .any(|key| *key == stack.item())
}

/// `MinerTierStructure.isStructureBlock`: `structural_block` ou um dos 9 blocos.
fn is_structure_block(host: &dyn Host, state: mod_api::BlockState) -> bool {
    let Some(id) = state_block_id(host, state) else {
        return false;
    };
    if id == content::STRUCTURAL_BLOCK {
        return true;
    }
    (1..=9).any(|tier| content::structure_block_id(tier).as_deref() == Some(id.as_str()))
}

/// Posicoes da estrutura (sem repeticao, na ordem de geracao).
fn structure_positions(center: [i32; 3], radius: i32, height: i32) -> Vec<[i32; 3]> {
    let [cx, cy, cz] = center;
    let mut positions = Vec::new();
    let mut push = |pos: [i32; 3]| {
        if !positions.contains(&pos) {
            positions.push(pos);
        }
    };
    for &sx in &[-radius, radius] {
        for &sz in &[-radius, radius] {
            for i in 0..height {
                push([cx + sx, cy - height + i, cz + sz]);
            }
        }
    }
    for ix in -radius..=radius {
        for iz in -radius..=radius {
            if ix.abs() == radius || iz.abs() == radius {
                push([cx + ix, cy - 1, cz + iz]);
            }
        }
    }
    for d in 1..radius {
        for &s in &[-d, d] {
            push([cx + s, cy - 1, cz]);
            push([cx, cy - 1, cz + s]);
        }
    }
    positions
}

/// `getStructureMetadata` + `atualizarEstrutura`: `lit` e `facing` de cada bloco
/// da estrutura conforme a posicao relativa ao centro. `lit` 3 nos topos dos
/// pilares (cantos), 2 no meio das bordas da base e 1 no resto; `facing` aponta
/// a textura do modelo para o lado certo em cada peca.
fn structure_state(center: [i32; 3], radius: i32, pos: [i32; 3]) -> (i32, &'static str) {
    let dx = pos[0] - center[0];
    let dz = pos[2] - center[2];
    let base = pos[1] == center[1] - 1;
    if dx.abs() == radius && dz.abs() == radius {
        if !base {
            return (1, "up");
        }
        let facing = match (dx < 0, dz < 0) {
            (true, true) => "south",
            (false, true) => "west",
            (false, false) => "east",
            (true, false) => "north",
        };
        return (3, facing);
    }
    if !base {
        return (1, "up");
    }
    if dx.abs() == radius || dz.abs() == radius {
        if dx == 0 || dz == 0 {
            let facing = if dz == -radius {
                "south"
            } else if dz == radius {
                "east"
            } else if dx == -radius {
                "north"
            } else {
                "west"
            };
            return (2, facing);
        }
        let facing = if dx == -radius {
            "east"
        } else if dx == radius {
            "west"
        } else if dz == -radius {
            "south"
        } else {
            "north"
        };
        return (1, facing);
    }
    let facing = if dz < 0 {
        "east"
    } else if dx > 0 {
        "south"
    } else if dz > 0 {
        "west"
    } else {
        "north"
    };
    (1, facing)
}

fn state_for(
    host: &dyn Host,
    required_id: &str,
    metadata: i32,
    facing: &str,
) -> Option<mod_api::BlockState> {
    let name = format!("{required_id}[facing={facing},lit={metadata}]");
    if let Some(state) = host.block_state_id(&name) {
        return Some(state);
    }
    let key = host.block_key(required_id)?;
    host.block_state_default(key)
}

/// `applyStructureMetadata`: corrige o `lit` e o `facing` dos blocos de
/// estrutura ja presentes.
fn apply_structure_metadata(
    host: &mut dyn ServerHost,
    level: LevelRef,
    center: [i32; 3],
    radius: i32,
    positions: &[[i32; 3]],
    required_id: &str,
) {
    for &pos in positions {
        let Some(state) = level.block_state(&*host, pos) else {
            continue;
        };
        if state_block_id(&*host, state).as_deref() != Some(required_id) {
            continue;
        }
        let (metadata, facing) = structure_state(center, radius, pos);
        let lit = metadata.to_string();
        if level.block_property(&*host, pos, "lit").as_deref() != Some(lit.as_str()) {
            host.set_block_property(pos, "lit", &lit);
        }
        if level.block_property(&*host, pos, "facing").as_deref() != Some(facing) {
            host.set_block_property(pos, "facing", facing);
        }
    }
}

/// `MinerTierStructure.hasStructure`: valida a estrutura em volta de `pos` para
/// o nivel `tier`. Com `actualize`, coloca os blocos que faltam consumindo um
/// bloco de estrutura do slot 17 por posicao e ajusta o `lit`.
pub fn has_structure(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: [i32; 3],
    tier: i32,
    items: Option<&mut [Option<ItemStack>]>,
    actualize: bool,
) -> bool {
    if tier <= 0 {
        return false;
    }
    let Some(required_id) = content::structure_block_id(tier) else {
        return false;
    };
    let (radius, height) = radius_and_height(tier);
    let positions = structure_positions(pos, radius, height);

    let mut missing: Vec<[i32; 3]> = Vec::new();
    for &p in &positions {
        let state = level.block_state(&*host, p);
        if let Some(state) = state {
            if state_block_id(&*host, state).as_deref() == Some(required_id.as_str()) {
                continue;
            }
            let id = state_block_id(&*host, state);
            if !is_air_id(id.as_deref()) && !is_structure_block(&*host, state) {
                return false;
            }
        }
        if !missing.contains(&p) {
            missing.push(p);
        }
    }

    if missing.is_empty() {
        if actualize {
            apply_structure_metadata(host, level, pos, radius, &positions, &required_id);
        }
        return true;
    }
    if !actualize {
        return false;
    }
    let Some(items) = items else {
        return false;
    };
    let Some(required_key) = host.block_key(&required_id) else {
        return false;
    };
    let Some(required_item) = host.block_item(required_key) else {
        return false;
    };
    let handler = RestrictedItemStackHandler::new(items.len());
    let mut complete = true;
    for &p in &missing {
        let has_block = handler
            .get_item(items, STRUCTURE_SLOT)
            .is_some_and(|stack| stack.item() == required_item && stack.count() > 0);
        if !has_block {
            complete = false;
            break;
        }
        let (metadata, facing) = structure_state(pos, radius, p);
        let Some(state) = state_for(&*host, &required_id, metadata, facing) else {
            complete = false;
            break;
        };
        let placed = matches!(
            level.set_block(
                &mut *host,
                p,
                state,
                BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS,
            ),
            Ok(true)
        );
        if !placed {
            complete = false;
            break;
        }
        handler.remove_item(items, STRUCTURE_SLOT, 1);
    }
    apply_structure_metadata(host, level, pos, radius, &positions, &required_id);
    infinity_nexus_core::release_handler(handler);
    complete
}
