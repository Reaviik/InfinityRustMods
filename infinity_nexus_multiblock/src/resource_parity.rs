//! Regressao do pack embarcado (P1-1/P7-3): cada arquivo de `assets/`,
//! `data/` e o `icon.png` da raiz esta listado aqui com tamanho e SHA-256.
//!
//! - `Shared`: identico byte a byte ao recurso Java 26.4.1 (fonte
//!   `versions/26.4.1/src/main/resources` + `common/src/main/resources`,
//!   conferido contra `versions/26.4.1/build/resources/main`).
//! - `Adapter`: especifico do Horizon (nao existe igual no Java), com motivo.
//! - `Adapted`: mesmo papel do arquivo Java, mas o formato precisa ser
//!   adaptado para o SDK do Horizon, com motivo.
//!
//! O teste nao le nenhum caminho fora do crate (`CARGO_MANIFEST_DIR`), entao
//! roda em qualquer checkout.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Shared,
    Adapter,
    Adapted,
}

struct Entry {
    path: &'static str,
    size: u64,
    sha256: &'static str,
    kind: Kind,
}

const fn shared(path: &'static str, size: u64, sha256: &'static str) -> Entry {
    Entry {
        path,
        size,
        sha256,
        kind: Kind::Shared,
    }
}

const fn adapter(path: &'static str, size: u64, sha256: &'static str) -> Entry {
    Entry {
        path,
        size,
        sha256,
        kind: Kind::Adapter,
    }
}

const fn adapted(path: &'static str, size: u64, sha256: &'static str) -> Entry {
    Entry {
        path,
        size,
        sha256,
        kind: Kind::Adapted,
    }
}

const MANIFEST: &[Entry] = &[
    // Shared: identicos ao Java (versao 26.4.1 + common).
    shared(
        "assets/infinity_nexus_multiblock/lang/en_us.json",
        7742,
        "7a41be0a4f766b1854e52bd98f564e99396ce1b3c3c77261f385b1eeda06a46e",
    ),
    shared(
        "assets/infinity_nexus_multiblock/lang/pt_br.json",
        8375,
        "09b8599b597e11983c30e41caf973e62743c7355970a485425c64910311c8510",
    ),
    shared(
        "data/infinity_nexus_multiblock/multiblock/astrolabo.json",
        6188,
        "3564872399b628626e3d6c0072c825b69b4fa1b34c0d5b6382a9ee7bdaff68e5",
    ),
    shared(
        "data/infinity_nexus_multiblock/multiblock/fabrica_de_voxel_cube.json",
        13594,
        "f55e86c7b630b24ab0de6cd8d11a40d813b66216f4fcbf2ecce137330cab4a06",
    ),
    shared(
        "data/infinity_nexus_multiblock/multiblock/fluid_test.json",
        1125,
        "d48617b90855f0ff1f7074133730ac05598939c050d6c9386a20ab6964a9ca6a",
    ),
    shared(
        "data/infinity_nexus_multiblock/multiblock/fussion_reactor.json",
        105691,
        "1408b71231b1a61a207b7f8051beabb2945b74741b07b94e3c80f351a26db4d1",
    ),
    shared(
        "data/infinity_nexus_multiblock/multiblock/hephaestus_altar.json",
        5700,
        "aa002b58efe0088d91a44aaecf3e246061b41acf6b9120a1441d3d6e91897832",
    ),
    // Adapter: exemplo de render/teste trazido do Java 26.1.2; nao existe no 26.4.1.
    shared(
        "data/infinity_nexus_multiblock/multiblock/model_test.json",
        437,
        "93d000fb50fcadb15a2be92c4f4ab049fe32785cca49af1e24be5fa2261f7480",
    ),
    shared(
        "data/infinity_nexus_multiblock/multiblock/obsidian_furnace.json",
        3662,
        "b84070d1b4cca5433cd0b7fc18ca333878a6cc477cd4c156e038e3a68d4263c7",
    ),
    shared(
        "data/infinity_nexus_multiblock/multiblock/steam_generator.json",
        4133,
        "7851930a74b34d22118cf536f52e9db4c4d00a4666f3c22644110623e63b5989",
    ),
    // Adapter: exemplo de render/teste trazido do Java 26.1.2; nao existe no 26.4.1.
    adapter(
        "data/infinity_nexus_multiblock/multiblock/teste_render.json",
        25201,
        "2a098de826441e14631fa7a56104134348cc70a02f53ef85434185a62019af6a",
    ),
    shared(
        "data/infinity_nexus_multiblock/multiblock/teste_size.json",
        65768,
        "0eb688ef3c95bfa1daafba8f9640f1e03f7e2d438f8cb12e7691aa6e35a3efed",
    ),
    shared(
        "data/infinity_nexus_multiblock/recipe/energy.json",
        508,
        "44ae20ccae18c1f73c30bc83f9aec9d3eb19ffd0855f71eb6a5a27b956b22f15",
    ),
    shared(
        "data/infinity_nexus_multiblock/recipe/obsidian_furnace_copper_ingot.json",
        333,
        "e370bd38de047520f7fda4b967d346ab70b8bb450126d0c047bed98a46a95467",
    ),
    shared(
        "data/infinity_nexus_multiblock/recipe/obsidian_furnace_gold_ingot.json",
        329,
        "6fbab01690fe76f87b59b094cb3eb1852764f555eaf4649f0450b6414ee0770d",
    ),
    shared(
        "data/infinity_nexus_multiblock/recipe/obsidian_furnace_iron_ingot.json",
        329,
        "93fd3f696fb5e5b6363ed345eef322d8ee56728a5bed3981f3e9c9d4462429d6",
    ),
    shared(
        "data/infinity_nexus_multiblock/recipe/recipe_1.json",
        729,
        "cdb787d9f92af200f8568e534d45faaad3bd0f0686de9f38e430ed0170c828d9",
    ),
    shared(
        "data/infinity_nexus_multiblock/recipe/steam_generator.json",
        371,
        "787570324d1de9343ed0d9d6e89e5d91595e902eb01be94ffed90e8b38834d0c",
    ),
    // Adapter: receita do exemplo de render/teste do Java 26.1.2; ausente no 26.4.1.
    adapter(
        "data/infinity_nexus_multiblock/recipe/teste_render.json",
        987,
        "4828f60c208f60f5b26fab6f62576a2e323e5c56d3498abcc4110eb9f2ce9ca8",
    ),
    shared(
        "data/infinity_nexus_multiblock/tags/entity_type/test_chickens.json",
        46,
        "cd5a20d814e811c94d109e6b764f141371f401fb5ccf86886ee9838e15e8c97d",
    ),
    shared(
        "assets/infinity_nexus_multiblock/icon.png",
        20832,
        "12ca3b553ee1e2c4552ea12af6939c513f47c6de2d9ccb567ff64d28a17d49bb",
    ),
    shared(
        "assets/infinity_nexus_multiblock/models/block/steam_generator.json",
        45557,
        "de55653bfd7801efc7dcbdb20e633fb4f96ad61b222c154aa21b856d69dc7de2",
    ),
    shared(
        "assets/infinity_nexus_multiblock/models/block/multiblock_controller.json",
        522,
        "96f6376bc3c517696b1bb8ed30c71b7aaf672a60ac0f78a72649800739c2cd40",
    ),
    shared(
        "assets/infinity_nexus_multiblock/models/block/multiblock_controller_on.json",
        515,
        "0bf17ab7e46a640b2356845b74e3be558ea8ea624ba1fbcee951421d4df36717",
    ),
    shared(
        "assets/infinity_nexus_multiblock/models/block/multiblock_controller_building.json",
        533,
        "2b1894b2f78ea54245e865111448be4042abdab28f96918a18ad4e49dfc63a4f",
    ),
    shared(
        "assets/infinity_nexus_multiblock/models/item/multiblock_controller.json",
        72,
        "20e35ea8deebbfbc1d3a32f06c7aabe2baa07e7136c497f00984783174392b8d",
    ),
    shared(
        "assets/infinity_nexus_multiblock/models/item/multiblock_controller_base.json",
        971,
        "e52d542216efe17e6f5cbe4bd011b3e4e603c8d097bd9af4a0301d3d81e76327",
    ),
    shared(
        "assets/infinity_nexus_multiblock/items/multiblock_controller.json",
        201,
        "aa10f63e43533cdb2a1c965c2bc034cbc4b656717d8efb1b0164ae25fdf4665f",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/block/fallback/back_off.png",
        513,
        "7a603e3a2096e741e71c56d239a6ef0678c8dc4a8cfa59ee43b732dd32611c43",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/block/fallback/back_on.png",
        513,
        "7a603e3a2096e741e71c56d239a6ef0678c8dc4a8cfa59ee43b732dd32611c43",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/block/fallback/bottom_off.png",
        409,
        "b21562462eafca6f4fac10ad0f40d616cb9bc7ea404a0f1c975675cb937cc5ab",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/block/fallback/bottom_on.png",
        409,
        "b21562462eafca6f4fac10ad0f40d616cb9bc7ea404a0f1c975675cb937cc5ab",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/block/fallback/front_off.png",
        546,
        "7df014c742e8de372fcbea0590c86ba45b47da982a560b436398e3ed0949c4c8",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/block/fallback/front_on.png",
        530,
        "b185869130274564cb86b9a289a9c6703c52f2cd9409ea4d6f6cd1e7f4654763",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/block/fallback/front_on_building.png",
        887,
        "f253da5dbcc891adada9c2291eae189f097281721404f417cd77aa980a120d96",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/block/fallback/front_on_building.png.mcmeta",
        139,
        "85952967915921e62b4a804e38c88251aa0b0c65533628345ede72b1a10a022c",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/block/fallback/left_off.png",
        513,
        "7a603e3a2096e741e71c56d239a6ef0678c8dc4a8cfa59ee43b732dd32611c43",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/block/fallback/left_on.png",
        513,
        "7a603e3a2096e741e71c56d239a6ef0678c8dc4a8cfa59ee43b732dd32611c43",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/block/fallback/right_off.png",
        513,
        "7a603e3a2096e741e71c56d239a6ef0678c8dc4a8cfa59ee43b732dd32611c43",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/block/fallback/right_on.png",
        501,
        "3e5874d5c5f7dd9ba614efab9e93def9da9c1da5308186929372115ef87be336",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/block/fallback/top_off.png",
        418,
        "0957c0e961bdef717e9903e46330dece57dfca049b26011d2d58982e5ceadd94",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/block/fallback/top_on.png",
        418,
        "0957c0e961bdef717e9903e46330dece57dfca049b26011d2d58982e5ceadd94",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/gui/gui_base.png",
        1024,
        "21fad3623963fa649c6cf986fdf2144ca259b60d4efc6dcd24451ef8efb25f35",
    ),
    shared(
        "assets/infinity_nexus_multiblock/textures/gui/jei_base.png",
        559,
        "6c5348d0353bc1ad1f034bdfbb0de50be30f29860456de395e0e821eb7822fed",
    ),
    // Adapted: o SDK do Horizon so le `neoforge:definition_type` no topo do
    // blockstate (nao aceita `variants` com `type` por variante como o
    // NeoForge Java). O giro por `facing` e os modelos idle/active/building
    // sao aplicados por `client_model::plan_blockstate_picks` / BE submit.
    adapted(
        "assets/infinity_nexus_multiblock/blockstates/multiblock_controller.json",
        305,
        "bf52f863aad8b3921572235198ab3c5c88c6ee44891ccbae48adf77098cc7191",
    ),
    // Adapter: modelo vazio do blockstate estatico; a geometria do controller
    // vem do `block_entity_submit` (definicao + estado visual).
    adapter(
        "assets/infinity_nexus_multiblock/models/block/controller_empty.json",
        93,
        "7ed747ff9327523a6c05051b8509c77ee2e201b52974d3b7bbadc5037164a138",
    ),
    // Adapter: metadados Horizon (registro do bloco/menu/criativo/loot/tool).
    adapter(
        "data/infinity_nexus_multiblock/horizon/creative_tab/multiblock.json",
        186,
        "7e2772b7bee8c27392617a3ab4a2a562e8cfa5e9497078c18fadcb4eb9f530e8",
    ),
    adapter(
        "data/infinity_nexus_multiblock/horizon/menu/controller.json",
        38,
        "e7766d062505d67dfdfe91efe1f1f49c17f5462d9d7f3fa138814b1d80cbeecb",
    ),
    adapter(
        "data/infinity_nexus_multiblock/loot_table/blocks/multiblock_controller.json",
        443,
        "09c5240ad0f3d2354f366ffbc99db0af7972d41f0970d555256315b929dfd9d4",
    ),
    adapter(
        "data/minecraft/tags/block/mineable/pickaxe.json",
        76,
        "02081c4a4945157d5a227e7932981560bf8c15e50525e5d8632b3cbbfde91b67",
    ),
    // Adapter: icone do pacote `.hmod` (o Java usa o mesmo arquivo em
    // `assets/.../icon.png`, ja listado como Shared).
    adapter(
        "icon.png",
        20832,
        "12ca3b553ee1e2c4552ea12af6939c513f47c6de2d9ccb567ff64d28a17d49bb",
    ),
];

fn collect(root: &Path, current: &Path, out: &mut BTreeSet<String>) {
    let Ok(entries) = fs::read_dir(current) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, out);
        } else if path.is_file() {
            let relative = path
                .strip_prefix(root)
                .expect("entry under root")
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(relative);
        }
    }
}

fn sha256(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for block in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, chunk) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, value) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(value);
        }
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

fn actual_files() -> BTreeSet<String> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut files = BTreeSet::new();
    for directory in ["assets", "data"] {
        collect(&root, &root.join(directory), &mut files);
    }
    files.insert("icon.png".to_string());
    files
}

#[test]
fn sha256_matches_known_vectors() {
    assert_eq!(
        sha256(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn resource_pack_matches_java_manifest_and_has_no_unlisted_files() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let actual = actual_files();
    let manifest_paths: BTreeSet<String> = MANIFEST
        .iter()
        .map(|entry| entry.path.to_string())
        .collect();
    assert_eq!(MANIFEST.len(), manifest_paths.len(), "duplicate manifest path");
    assert_eq!(
        actual, manifest_paths,
        "resource pack diverged from the manifest (unlisted or missing file)"
    );

    for entry in MANIFEST {
        let path = root.join(entry.path);
        let bytes = fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", entry.path));
        assert_eq!(
            bytes.len() as u64,
            entry.size,
            "size mismatch for {} ({:?})",
            entry.path,
            entry.kind
        );
        assert_eq!(
            sha256(&bytes),
            entry.sha256,
            "content mismatch for {} ({:?})",
            entry.path,
            entry.kind
        );
        assert!(
            !bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
            "UTF-8 BOM not allowed: {}",
            entry.path
        );
        if entry.path.ends_with(".json") {
            let text = std::str::from_utf8(&bytes)
                .unwrap_or_else(|error| panic!("non-UTF-8 JSON {}: {error}", entry.path));
            let value: mod_api::serde_json::Value = mod_api::serde_json::from_str(text)
                .unwrap_or_else(|error| panic!("invalid JSON {}: {error}", entry.path));
            assert!(value.is_object(), "JSON root must be an object: {}", entry.path);
        }
    }
}

#[test]
fn manifest_classifies_every_extra_as_adapter_and_keeps_java_shared_files() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // Nenhum extra do Rust pode ficar sem classificacao.
    for entry in MANIFEST {
        if entry.kind == Kind::Adapter {
            assert!(
                !entry.path.starts_with("data/infinity_nexus_multiblock/multiblock/")
                    || entry.path.ends_with("astrolabo.json")
                    || entry.path.ends_with("teste_render.json"),
                "unexpected adapter under multiblock definitions: {}",
                entry.path
            );
        }
    }
    // `astrolabo.json` existe no Java em `common/src/main/resources` (o build
    // 26.4.1 o copia para `build/resources/main`); o unico extra real do pack
    // era `recipe/steam_generator_w.json`, removido na P1-1.
    let files = actual_files();
    assert!(!files.contains("data/infinity_nexus_multiblock/recipe/steam_generator_w.json"));
    assert!(files.contains("data/infinity_nexus_multiblock/multiblock/astrolabo.json"));

    // Steam generator precisa ficar identico ao Java: 4133 bytes, sem `sounds`.
    let steam = fs::read_to_string(
        root.join("data/infinity_nexus_multiblock/multiblock/steam_generator.json"),
    )
    .expect("steam_generator.json");
    assert_eq!(steam.len(), 4133);
    assert!(!steam.contains("\"sounds\""));
    assert!(!steam.contains("\"world_items\""));

    // O blockstate adaptado aponta para os modelos do controlador usados pelo
    // `plan_blockstate_picks`/BE submit.
    let blockstate = fs::read_to_string(
        root.join("assets/infinity_nexus_multiblock/blockstates/multiblock_controller.json"),
    )
    .expect("blockstate");
    let value: mod_api::serde_json::Value =
        mod_api::serde_json::from_str(&blockstate).expect("blockstate json");
    assert_eq!(
        value["neoforge:definition_type"],
        mod_api::serde_json::Value::String("infinity_nexus_multiblock:controller".into())
    );
    assert_eq!(
        value["model"],
        mod_api::serde_json::Value::String(
            "infinity_nexus_multiblock:block/multiblock_controller".into()
        )
    );
    assert!(value.get("variants").is_none(),
        "o SDK do Horizon nao le o formato `variants` do Java; manter o adaptador `neoforge:definition_type`");

    // Lang: mesmas chaves do Java (4 chaves de world items adicionadas na P0-5,
    // `export_copy` removida na P1-1).
    for lang in ["en_us.json", "pt_br.json"] {
        let text = fs::read_to_string(
            root.join("assets/infinity_nexus_multiblock/lang").join(lang),
        )
        .expect("lang file");
        let value: mod_api::serde_json::Value =
            mod_api::serde_json::from_str(&text).expect("lang json");
        let map = value.as_object().expect("lang object");
        assert!(map.contains_key("entity.infinity_nexus_multiblock.multiblock_motion"));
        assert!(map.contains_key("gui.infinity_nexus_multiblock.world_item.on"));
        assert!(map.contains_key("gui.infinity_nexus_multiblock.world_item.off"));
        assert!(map.contains_key("gui.infinity_nexus_multiblock.world_item.toggle"));
        assert!(!map.contains_key("message.infinity_nexus_multiblock.export_copy"));
    }

    // Receita de energia sem o input extra que existia so no Rust.
    let energy: mod_api::serde_json::Value = mod_api::serde_json::from_str(
        &fs::read_to_string(root.join("data/infinity_nexus_multiblock/recipe/energy.json"))
            .expect("energy recipe"),
    )
    .expect("energy json");
    let inputs = energy["inputs"].as_array().expect("inputs");
    assert_eq!(inputs.len(), 2);
    assert!(inputs
        .iter()
        .all(|input| input["type"] != mod_api::serde_json::Value::String("energy".into())));
}

/// P6-5: metadados do `.hmod` adaptados do Java 26.4.1 (`neoforge.mods.toml`)
/// e os adaptadores Horizon minimos de registro do controlador.
#[test]
fn horizon_manifest_and_controller_adapters_match_java_metadata() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let manifest = fs::read_to_string(root.join("horizon-mod.toml")).expect("horizon-mod.toml");
    // O .hmod e' wasm, roda nos dois lados e registra bloco/item/receita/tipo
    // de receita; a versao/dep sao a semver Rust (o core e' 1.x) e nao a
    // versao NeoForge `5.0.1-26.4.1` / core `[10.0.0,)`.
    for line in [
        "id = \"infinity_nexus_multiblock\"",
        "name = \"Infinity Nexus Multiblock\"",
        "version = \"1.0.0\"",
        "authors = [\"Reavik\"]",
        "api = \"0.2\"",
        "side = \"both\"",
        "capabilities = [\"registries\"]",
        "[dependencies]",
        "infinity_nexus_core = \"^1\"",
    ] {
        assert!(
            manifest.lines().any(|candidate| candidate.trim() == line),
            "horizon-mod.toml missing `{line}`"
        );
    }
    assert!(manifest.contains("description = \"Infinity Nexus Multiblock"));
    assert!(manifest.contains("license = \"MIT\""));

    // Adaptadores Horizon de registro do controlador (nao existem no Java: o
    // NeoForge registra bloco/item/menu/criativo/loot direto no codigo).
    let read_json = |relative: &str| -> mod_api::serde_json::Value {
        let text = fs::read_to_string(root.join(relative))
            .unwrap_or_else(|error| panic!("read {relative}: {error}"));
        mod_api::serde_json::from_str(&text)
            .unwrap_or_else(|error| panic!("parse {relative}: {error}"))
    };
    let menu = read_json("data/infinity_nexus_multiblock/horizon/menu/controller.json");
    assert_eq!(menu["slots"], 54);
    assert_eq!(menu["data_slots"], 16);

    let creative = read_json("data/infinity_nexus_multiblock/horizon/creative_tab/multiblock.json");
    assert_eq!(creative["title"], "itemGroup.infinity_nexus_multiblock");
    assert_eq!(
        creative["icon"],
        "infinity_nexus_multiblock:multiblock_controller"
    );
    assert_eq!(
        creative["items"],
        mod_api::serde_json::json!(["infinity_nexus_multiblock:multiblock_controller"])
    );

    let loot = read_json(
        "data/infinity_nexus_multiblock/loot_table/blocks/multiblock_controller.json",
    );
    assert_eq!(
        loot["pools"][0]["entries"][0]["name"],
        "infinity_nexus_multiblock:multiblock_controller"
    );
    let pickaxe = read_json("data/minecraft/tags/block/mineable/pickaxe.json");
    assert_eq!(
        pickaxe["values"],
        mod_api::serde_json::json!(["infinity_nexus_multiblock:multiblock_controller"])
    );
}
