//! Cache do cliente: membro -> controlador (NeoForge:
//! `MultiblockClientCache`).
//!
//! O cliente nao le o `MultiblockSavedData` do servidor; cada BE formado
//! registra seus membros com `track`, e o clique direito num membro consulta
//! `get_controller` para descobrir qual controlador abrir. Os mapas sao por
//! dimensao; `clear` limpa tudo (troca de mundo/servidor).

use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Default)]
struct DimensionIndex {
    controller_by_member: HashMap<[i32; 3], [i32; 3]>,
    members_by_controller: HashMap<[i32; 3], Vec<[i32; 3]>>,
}

#[derive(Default)]
struct Cache {
    dimensions: HashMap<String, DimensionIndex>,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

/// Registra (ou re-registra) os membros de um controlador. Como no Java,
/// remove antes o registro antigo do mesmo controlador.
pub fn track(dimension: &str, controller: [i32; 3], members: &[[i32; 3]]) {
    let mut guard = CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let cache = guard.get_or_insert_with(Cache::default);
    let index = cache.dimensions.entry(dimension.to_string()).or_default();
    remove_from_index(index, controller);
    let copy = members.to_vec();
    for &member in &copy {
        if member != controller {
            index.controller_by_member.insert(member, controller);
        }
    }
    index.members_by_controller.insert(controller, copy);
}

/// Controlador dono do membro, se algum controlador formado o registrou.
pub fn get_controller(dimension: &str, member: [i32; 3]) -> Option<[i32; 3]> {
    let guard = CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let cache = guard.as_ref()?;
    let index = cache.dimensions.get(dimension)?;
    index.controller_by_member.get(&member).copied()
}

/// Remove o controlador e os membros que ainda apontam para ele.
pub fn remove_controller(dimension: &str, controller: [i32; 3]) {
    let mut guard = CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(cache) = guard.as_mut() else {
        return;
    };
    let Some(index) = cache.dimensions.get_mut(dimension) else {
        return;
    };
    remove_from_index(index, controller);
}

fn remove_from_index(index: &mut DimensionIndex, controller: [i32; 3]) {
    let Some(members) = index.members_by_controller.remove(&controller) else {
        return;
    };
    for member in members {
        if index.controller_by_member.get(&member) == Some(&controller) {
            index.controller_by_member.remove(&member);
        }
    }
}

/// Limpa o cache inteiro (todas as dimensoes).
pub fn clear() {
    let mut guard = CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: [i32; 3] = [0, 64, 0];
    const B: [i32; 3] = [10, 64, 0];
    const M1: [i32; 3] = [0, 64, 1];
    const M2: [i32; 3] = [0, 64, 2];
    const M3: [i32; 3] = [10, 64, 1];

    // Um unico teste para nao disputar o cache global com outros testes.
    #[test]
    fn tracks_looks_up_and_removes_by_dimension() {
        let _global = crate::network::lock_global_client_test();
        clear();
        let dim = "test:cache_main";
        let other = "test:cache_other";

        track(dim, A, &[A, M1, M2]);
        assert_eq!(get_controller(dim, M1), Some(A));
        assert_eq!(get_controller(dim, M2), Some(A));
        assert_eq!(get_controller(dim, A), None);
        assert_eq!(get_controller(dim, M3), None);
        // Outra dimensao nao ve os registros desta.
        assert_eq!(get_controller(other, M1), None);

        // Re-registrar o mesmo controlador troca a lista de membros.
        track(dim, A, &[M1]);
        assert_eq!(get_controller(dim, M1), Some(A));
        assert_eq!(get_controller(dim, M2), None);

        // B assume M1; remover A nao pode apagar o mapeamento que agora e' de B.
        track(dim, B, &[M1, M3]);
        assert_eq!(get_controller(dim, M1), Some(B));
        remove_controller(dim, A);
        assert_eq!(get_controller(dim, M1), Some(B));
        assert_eq!(get_controller(dim, M3), Some(B));

        remove_controller(dim, B);
        assert_eq!(get_controller(dim, M1), None);
        assert_eq!(get_controller(dim, M3), None);
        // Remover de novo ou remover dimensao inexistente nao quebra.
        remove_controller(dim, B);
        remove_controller("test:cache_missing", B);

        track(dim, A, &[M1]);
        clear();
        assert_eq!(get_controller(dim, M1), None);
    }
}
