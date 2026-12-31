//! Configuracao do mod (NeoForge: `Config.java`).
//!
//! O Java 26.4.1 registra `ModConfig.Type.LOCAL`
//! (`InfinityNexusMultiblock.java`), carregado uma vez por processo no cliente
//! e no servidor, no `config/` global e sem sync. O SDK do Horizon nao expoe
//! `Local`; `ConfigKind::Common` tem exatamente essa semantica. O nome do
//! arquivo e' fixado em `infinity_nexus_multiblock-local.toml` para bater com
//! o `<modid>-local.toml` que o FML gera para `ModConfig.Type.LOCAL`.
//!
//! `DEFAULT_CONFIG` reproduz o arquivo inicial gerado pelo FML (comentarios,
//! `# Default:`/`# Range:` e indentacao), que e' o texto escrito pelo host
//! quando o arquivo ainda nao existe. O parser le o mesmo formato TOML simples
//! de chaves planas/secoes; valores fora da faixa saturam nos limites
//! (`defineInRange`) e valores ausentes/invalidos caem no default.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use mod_api::{Config, ConfigKind};

use crate::content;

pub const CONFIG_FILE: &str = "infinity_nexus_multiblock-local.toml";
pub const DEFAULT_PATTERN_SCAN_LIMIT: i32 = 256;
pub const MAX_PATTERN_SCAN_LIMIT: i32 = 4096 * 10;
pub const DEFAULT_ASSEMBLY_BLOCKS_PER_TICK: i32 = 32;
pub const DEFAULT_ASSEMBLY_MAX_FAILED_SCANS_PER_TICK: i32 = 10;
pub const DEFAULT_ASSEMBLY_BLOCKED_HIGHLIGHT_SECONDS: i32 = 300;

pub const KEY_ENABLE_EXEMPLES: &str = "enable_exemples";
pub const KEY_PATTERN_SCAN_LIMIT: &str = "export.pattern_scan_limit";
pub const KEY_ASSEMBLY_BLOCKS_PER_TICK: &str = "assembly.blocks_per_tick";
pub const KEY_ASSEMBLY_MAX_FAILED_SCANS_PER_TICK: &str = "assembly.max_failed_scans_per_tick";
pub const KEY_ASSEMBLY_BLOCKED_HIGHLIGHT_SECONDS: &str = "assembly.blocked_highlight_seconds";

/// Texto inicial identico ao arquivo `config/infinity_nexus_multiblock-local.toml`
/// gerado pelo FML para o `Config.SPEC` do Java 26.4.1 (as linhas terminam em
/// `\n`; o FML no Windows grava o mesmo conteudo com CRLF).
pub const DEFAULT_CONFIG: &str = concat!(
    "#Load the bundled example multiblocks whose type is 'recipe_exemple' or 'storage_exemple'.\n",
    "enable_exemples = false\n",
    "\n",
    "[export]\n",
    "\t#Maximum number of connected non-air blocks scanned when exporting a multiblock pattern.\n",
    "\t# Default: 256\n",
    "\t# Range: 1 ~ 40960\n",
    "\tpattern_scan_limit = 256\n",
    "\n",
    "[assembly]\n",
    "\t#Maximum number of blocks placed per server tick while assembling a multiblock.\n",
    "\t# Default: 32\n",
    "\t# Range: 1 ~ 4096\n",
    "\tblocks_per_tick = 32\n",
    "\t#Maximum number of cells without a matching item scanned per tick before waiting for the next tick.\n",
    "\t# Default: 10\n",
    "\t# Range: 1 ~ 256\n",
    "\tmax_failed_scans_per_tick = 10\n",
    "\t#Seconds to keep blocked structure positions highlighted in red after an assembly attempt.\n",
    "\t# Default: 300\n",
    "\t# Range: 1 ~ 3600\n",
    "\tblocked_highlight_seconds = 300\n",
);

static ENABLE_EXEMPLES: AtomicBool = AtomicBool::new(false);
static PATTERN_SCAN_LIMIT: AtomicI32 = AtomicI32::new(DEFAULT_PATTERN_SCAN_LIMIT);
static ASSEMBLY_BLOCKS_PER_TICK: AtomicI32 = AtomicI32::new(DEFAULT_ASSEMBLY_BLOCKS_PER_TICK);
static ASSEMBLY_MAX_FAILED_SCANS_PER_TICK: AtomicI32 =
    AtomicI32::new(DEFAULT_ASSEMBLY_MAX_FAILED_SCANS_PER_TICK);
static ASSEMBLY_BLOCKED_HIGHLIGHT_SECONDS: AtomicI32 =
    AtomicI32::new(DEFAULT_ASSEMBLY_BLOCKED_HIGHLIGHT_SECONDS);

pub fn config() -> Config {
    Config::new(content::MOD_ID, ConfigKind::Common, DEFAULT_CONFIG).file(CONFIG_FILE)
}

pub fn examples_enabled() -> bool {
    ENABLE_EXEMPLES.load(Ordering::Relaxed)
}

pub fn pattern_scan_limit() -> i32 {
    PATTERN_SCAN_LIMIT.load(Ordering::Relaxed)
}

pub fn assembly_blocks_per_tick() -> i32 {
    ASSEMBLY_BLOCKS_PER_TICK.load(Ordering::Relaxed)
}

pub fn assembly_max_failed_scans_per_tick() -> i32 {
    ASSEMBLY_MAX_FAILED_SCANS_PER_TICK.load(Ordering::Relaxed)
}

pub fn assembly_blocked_highlight_seconds() -> i32 {
    ASSEMBLY_BLOCKED_HIGHLIGHT_SECONDS.load(Ordering::Relaxed)
}

pub fn load(text: &str) {
    let values = parse(text);
    ENABLE_EXEMPLES.store(values.enable_exemples, Ordering::Relaxed);
    PATTERN_SCAN_LIMIT.store(values.pattern_scan_limit, Ordering::Relaxed);
    ASSEMBLY_BLOCKS_PER_TICK.store(values.assembly_blocks_per_tick, Ordering::Relaxed);
    ASSEMBLY_MAX_FAILED_SCANS_PER_TICK.store(
        values.assembly_max_failed_scans_per_tick,
        Ordering::Relaxed,
    );
    ASSEMBLY_BLOCKED_HIGHLIGHT_SECONDS.store(
        values.assembly_blocked_highlight_seconds,
        Ordering::Relaxed,
    );
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Values {
    enable_exemples: bool,
    pattern_scan_limit: i32,
    assembly_blocks_per_tick: i32,
    assembly_max_failed_scans_per_tick: i32,
    assembly_blocked_highlight_seconds: i32,
}

impl Default for Values {
    fn default() -> Self {
        Self {
            enable_exemples: false,
            pattern_scan_limit: DEFAULT_PATTERN_SCAN_LIMIT,
            assembly_blocks_per_tick: DEFAULT_ASSEMBLY_BLOCKS_PER_TICK,
            assembly_max_failed_scans_per_tick: DEFAULT_ASSEMBLY_MAX_FAILED_SCANS_PER_TICK,
            assembly_blocked_highlight_seconds: DEFAULT_ASSEMBLY_BLOCKED_HIGHLIGHT_SECONDS,
        }
    }
}

fn parse(text: &str) -> Values {
    let mut values = Values::default();
    let mut section = "";
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
            section = name.trim();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().trim_matches('"');
        let full_key = if section.is_empty() {
            key.to_string()
        } else {
            format!("{section}.{key}")
        };
        match full_key.as_str() {
            KEY_ENABLE_EXEMPLES => values.enable_exemples = value.eq_ignore_ascii_case("true"),
            KEY_PATTERN_SCAN_LIMIT => {
                values.pattern_scan_limit = clamp_int(
                    value,
                    1,
                    MAX_PATTERN_SCAN_LIMIT,
                    DEFAULT_PATTERN_SCAN_LIMIT,
                );
            }
            KEY_ASSEMBLY_BLOCKS_PER_TICK => {
                values.assembly_blocks_per_tick = clamp_int(
                    value,
                    1,
                    4096,
                    DEFAULT_ASSEMBLY_BLOCKS_PER_TICK,
                );
            }
            KEY_ASSEMBLY_MAX_FAILED_SCANS_PER_TICK => {
                values.assembly_max_failed_scans_per_tick = clamp_int(
                    value,
                    1,
                    256,
                    DEFAULT_ASSEMBLY_MAX_FAILED_SCANS_PER_TICK,
                );
            }
            KEY_ASSEMBLY_BLOCKED_HIGHLIGHT_SECONDS => {
                values.assembly_blocked_highlight_seconds = clamp_int(
                    value,
                    1,
                    3600,
                    DEFAULT_ASSEMBLY_BLOCKED_HIGHLIGHT_SECONDS,
                );
            }
            _ => {}
        }
    }
    values
}

/// Inteiro TOML (`+`/`-` opcional e `_` somente entre digitos, como o FML le).
fn parse_toml_int(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    if trimmed.contains('_') {
        let bytes = trimmed.as_bytes();
        for (index, byte) in bytes.iter().enumerate() {
            if *byte == b'_'
                && (index == 0
                    || index + 1 >= bytes.len()
                    || !bytes[index - 1].is_ascii_digit()
                    || !bytes[index + 1].is_ascii_digit())
            {
                return None;
            }
        }
        return trimmed.replace('_', "").parse::<i64>().ok();
    }
    trimmed.parse::<i64>().ok()
}

fn clamp_int(value: &str, min: i32, max: i32, fallback: i32) -> i32 {
    match parse_toml_int(value) {
        Some(parsed) => parsed.clamp(i64::from(min), i64::from(max)) as i32,
        None => fallback,
    }
}

/// Serializa os testes que alteram os atomics globais da config e restaura os
/// defaults do Java ao sair (inclusive em panic).
#[cfg(test)]
pub(crate) struct TestConfigGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl TestConfigGuard {
    pub(crate) fn acquire() -> Self {
        static CONFIG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let lock = CONFIG_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        load(DEFAULT_CONFIG);
        Self { _lock: lock }
    }
}

#[cfg(test)]
impl Drop for TestConfigGuard {
    fn drop(&mut self) {
        load(DEFAULT_CONFIG);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use mod_api::serde_json::json;
    use mod_api::{ConfigPath, Identifier};

    use super::*;
    use crate::definitions::parse::{
        apply_resolved_with_log, is_example_disabled, RegistrySnapshot,
    };

    #[test]
    fn default_text_matches_java_generated_local_config() {
        // O arquivo gerado pelo FML 26.3/26.4.1 para o `Config.SPEC` tem 752
        // bytes em LF (774 em CRLF no Windows).
        assert_eq!(DEFAULT_CONFIG.len(), 752);
        assert!(DEFAULT_CONFIG.ends_with("blocked_highlight_seconds = 300\n"));
        assert!(!DEFAULT_CONFIG.contains('\r'));
        for expected in [
            "#Load the bundled example multiblocks whose type is 'recipe_exemple' or 'storage_exemple'.\n",
            "enable_exemples = false\n",
            "\n[export]\n",
            "\t#Maximum number of connected non-air blocks scanned when exporting a multiblock pattern.\n",
            "\t# Default: 256\n",
            "\t# Range: 1 ~ 40960\n",
            "\tpattern_scan_limit = 256\n",
            "\n[assembly]\n",
            "\t#Maximum number of blocks placed per server tick while assembling a multiblock.\n",
            "\t# Default: 32\n",
            "\t# Range: 1 ~ 4096\n",
            "\tblocks_per_tick = 32\n",
            "\t#Maximum number of cells without a matching item scanned per tick before waiting for the next tick.\n",
            "\t# Default: 10\n",
            "\t# Range: 1 ~ 256\n",
            "\tmax_failed_scans_per_tick = 10\n",
            "\t#Seconds to keep blocked structure positions highlighted in red after an assembly attempt.\n",
            "\t# Default: 300\n",
            "\t# Range: 1 ~ 3600\n",
            "\tblocked_highlight_seconds = 300\n",
        ] {
            assert!(
                DEFAULT_CONFIG.contains(expected),
                "missing Java default config line: {expected:?}"
            );
        }
        let values = parse(DEFAULT_CONFIG);
        assert_eq!(values, Values::default());
    }

    #[test]
    fn config_descriptor_uses_java_local_file_name_and_owned_path() {
        let descriptor = config();
        assert_eq!(descriptor.mod_id, content::MOD_ID);
        assert_eq!(descriptor.kind, ConfigKind::Common);
        assert_eq!(descriptor.file, "infinity_nexus_multiblock-local.toml");
        assert_eq!(descriptor.default, DEFAULT_CONFIG);
        assert_eq!(CONFIG_FILE, descriptor.file);
        let path = ConfigPath::new(&descriptor.file).expect("valid config path");
        assert!(path.owned_by(content::MOD_ID));
        // O nome padrao do SDK seria `-common.toml`; o Java 26.4.1 usa LOCAL.
        assert_ne!(
            descriptor.file,
            Config::new(content::MOD_ID, ConfigKind::Common, DEFAULT_CONFIG).file
        );
    }

    #[test]
    fn defaults_match_java() {
        let values = parse(DEFAULT_CONFIG);
        assert_eq!(values, Values::default());
        assert!(!values.enable_exemples);
        assert_eq!(values.pattern_scan_limit, 256);
        assert_eq!(values.assembly_blocks_per_tick, 32);
        assert_eq!(values.assembly_max_failed_scans_per_tick, 10);
        assert_eq!(values.assembly_blocked_highlight_seconds, 300);
        assert_eq!(MAX_PATTERN_SCAN_LIMIT, 40960);
    }

    #[test]
    fn bounds_clamp_each_option_like_java_define_in_range() {
        let text = |export: i64, blocks: i64, failed: i64, highlight: i64| {
            format!(
                "[export]\npattern_scan_limit = {export}\n[assembly]\nblocks_per_tick = {blocks}\nmax_failed_scans_per_tick = {failed}\nblocked_highlight_seconds = {highlight}\n"
            )
        };
        let check = |export: i64, blocks: i64, failed: i64, highlight: i64| {
            let values = parse(&text(export, blocks, failed, highlight));
            (
                values.pattern_scan_limit,
                values.assembly_blocks_per_tick,
                values.assembly_max_failed_scans_per_tick,
                values.assembly_blocked_highlight_seconds,
            )
        };
        assert_eq!(check(1, 1, 1, 1), (1, 1, 1, 1));
        assert_eq!(check(40960, 4096, 256, 3600), (40960, 4096, 256, 3600));
        assert_eq!(check(0, 0, 0, 0), (1, 1, 1, 1));
        assert_eq!(check(-7, -7, -7, -7), (1, 1, 1, 1));
        assert_eq!(
            check(40961, 4097, 257, 3601),
            (40960, 4096, 256, 3600)
        );
        assert_eq!(
            check(999_999_999, 999_999_999, 999_999_999, 999_999_999),
            (40960, 4096, 256, 3600)
        );
        // `i64` fora do `i32` ainda satura nos limites do Java (nao transborda).
        assert_eq!(
            check(i64::MAX, i64::MAX, i64::MAX, i64::MAX),
            (40960, 4096, 256, 3600)
        );
        assert_eq!(
            check(i64::MIN, i64::MIN, i64::MIN, i64::MIN),
            (1, 1, 1, 1)
        );
    }

    #[test]
    fn parses_sections_and_clamps() {
        let text = "\
enable_exemples = true
[export]
pattern_scan_limit = 999999
[assembly]
blocks_per_tick = 0
max_failed_scans_per_tick = 500
blocked_highlight_seconds = 60
";
        let values = parse(text);
        assert!(values.enable_exemples);
        assert_eq!(values.pattern_scan_limit, MAX_PATTERN_SCAN_LIMIT);
        assert_eq!(values.assembly_blocks_per_tick, 1);
        assert_eq!(values.assembly_max_failed_scans_per_tick, 256);
        assert_eq!(values.assembly_blocked_highlight_seconds, 60);
    }

    #[test]
    fn parses_quotes_comments_toml_ints_crlf_and_returns_defaults_on_garbage() {
        let text = "\
# comentario\r
enable_exemples = TRUE\r
desconhecida = 1\r
[export]\r
\tpattern_scan_limit = \"1_120\" # inline\r
sem_igual\r
[assembly]\r
\tblocks_per_tick = +64\r
\tmax_failed_scans_per_tick = -5\r
\tblocked_highlight_seconds = 9999\r
";
        let values = parse(text);
        assert!(values.enable_exemples);
        assert_eq!(values.pattern_scan_limit, 1120);
        // `+` e `_` entre digitos sao inteiros TOML; negativo satura no minimo.
        assert_eq!(values.assembly_blocks_per_tick, 64);
        assert_eq!(values.assembly_max_failed_scans_per_tick, 1);
        assert_eq!(values.assembly_blocked_highlight_seconds, 3600);

        // Nao numerico/underscore invalido usa o fallback default.
        let bad = parse(
            "[export]\npattern_scan_limit = abc\n[assembly]\nblocks_per_tick = 1__0\nmax_failed_scans_per_tick = _5\nblocked_highlight_seconds = 10_\n",
        );
        assert_eq!(bad.pattern_scan_limit, DEFAULT_PATTERN_SCAN_LIMIT);
        assert_eq!(bad.assembly_blocks_per_tick, DEFAULT_ASSEMBLY_BLOCKS_PER_TICK);
        assert_eq!(
            bad.assembly_max_failed_scans_per_tick,
            DEFAULT_ASSEMBLY_MAX_FAILED_SCANS_PER_TICK
        );
        assert_eq!(
            bad.assembly_blocked_highlight_seconds,
            DEFAULT_ASSEMBLY_BLOCKED_HIGHLIGHT_SECONDS
        );
        // `i64` grande demais nao e' numero valido no parser: fallback default.
        let overflow = parse("[export]\npattern_scan_limit = 999999999999999999999999\n");
        assert_eq!(overflow.pattern_scan_limit, DEFAULT_PATTERN_SCAN_LIMIT);

        // Secao desconhecida nao casa com as chaves conhecidas; vazio usa defaults.
        let values = parse("[outra]\npattern_scan_limit = 10\n");
        assert_eq!(values, Values::default());
        assert_eq!(parse(""), Values::default());
        // `enable_exemples` so e' true quando o valor e' exatamente "true" (case-insensitive).
        assert!(!parse("enable_exemples = 1").enable_exemples);
        assert!(!parse("enable_exemples = false").enable_exemples);
    }

    #[test]
    fn load_and_reload_update_runtime_getters_and_missing_keys_reset_to_default() {
        let _guard = TestConfigGuard::acquire();
        assert!(!examples_enabled());
        assert_eq!(pattern_scan_limit(), DEFAULT_PATTERN_SCAN_LIMIT);
        assert_eq!(assembly_blocks_per_tick(), DEFAULT_ASSEMBLY_BLOCKS_PER_TICK);
        assert_eq!(
            assembly_max_failed_scans_per_tick(),
            DEFAULT_ASSEMBLY_MAX_FAILED_SCANS_PER_TICK
        );
        assert_eq!(
            assembly_blocked_highlight_seconds(),
            DEFAULT_ASSEMBLY_BLOCKED_HIGHLIGHT_SECONDS
        );

        // Carga inicial (config_loading): todos os valores vindos do texto.
        load(
            "enable_exemples = true\n[export]\npattern_scan_limit = 1000\n[assembly]\nblocks_per_tick = 5\nmax_failed_scans_per_tick = 3\nblocked_highlight_seconds = 12\n",
        );
        assert!(examples_enabled());
        assert_eq!(pattern_scan_limit(), 1000);
        assert_eq!(assembly_blocks_per_tick(), 5);
        assert_eq!(assembly_max_failed_scans_per_tick(), 3);
        assert_eq!(assembly_blocked_highlight_seconds(), 12);

        // Recarga (config_reloading) com outros valores: os getters sao lidos
        // a cada tick/export pelo codigo de producao, sem cache.
        load(
            "enable_exemples = false\n[export]\npattern_scan_limit = 40960\n[assembly]\nblocks_per_tick = 4096\nmax_failed_scans_per_tick = 256\nblocked_highlight_seconds = 3600\n",
        );
        assert!(!examples_enabled());
        assert_eq!(pattern_scan_limit(), 40960);
        assert_eq!(assembly_blocks_per_tick(), 4096);
        assert_eq!(assembly_max_failed_scans_per_tick(), 256);
        assert_eq!(assembly_blocked_highlight_seconds(), 3600);

        // Valores fora da faixa saturam ao recarregar.
        load(
            "enable_exemples = true\n[export]\npattern_scan_limit = 0\n[assembly]\nblocks_per_tick = 0\nmax_failed_scans_per_tick = 0\nblocked_highlight_seconds = 0\n",
        );
        assert!(examples_enabled());
        assert_eq!(pattern_scan_limit(), 1);
        assert_eq!(assembly_blocks_per_tick(), 1);
        assert_eq!(assembly_max_failed_scans_per_tick(), 1);
        assert_eq!(assembly_blocked_highlight_seconds(), 1);

        // Texto vazio/corrompido volta aos defaults do Java.
        load("");
        assert!(!examples_enabled());
        assert_eq!(pattern_scan_limit(), DEFAULT_PATTERN_SCAN_LIMIT);
        assert_eq!(assembly_blocks_per_tick(), DEFAULT_ASSEMBLY_BLOCKS_PER_TICK);
        assert_eq!(
            assembly_max_failed_scans_per_tick(),
            DEFAULT_ASSEMBLY_MAX_FAILED_SCANS_PER_TICK
        );
        assert_eq!(
            assembly_blocked_highlight_seconds(),
            DEFAULT_ASSEMBLY_BLOCKED_HIGHLIGHT_SECONDS
        );
    }

    #[test]
    fn examples_gate_uses_runtime_config_in_loader_and_resolved_apply() {
        let _guard = TestConfigGuard::acquire();
        let example = json!({"type": "storage_exemple"})
            .as_object()
            .expect("object")
            .clone();
        let recipe_example = json!({"type": "recipe_exemple"})
            .as_object()
            .expect("object")
            .clone();
        let normal = json!({"type": "storage"})
            .as_object()
            .expect("object")
            .clone();
        let missing = mod_api::serde_json::Map::new();

        assert!(!is_example_disabled(&normal));
        assert!(!is_example_disabled(&missing));
        assert!(is_example_disabled(&example));
        assert!(is_example_disabled(&recipe_example));

        // `apply_resolved_with_log` (MultiblockDefinitionLoader.applyResolved):
        // com `enable_exemples = false`, exemplos sao pulados; com true, entram.
        let id = Identifier::parse("infinity_nexus_multiblock:config_example_gate").expect("id");
        let make_file = |mtype: &str| {
            json!({
                "schema_version": 2,
                "id": "infinity_nexus_multiblock:config_example_gate",
                "type": mtype,
                "capabilities": {},
                "pattern": {
                    "anchor": "C",
                    "layers": [["ACA"]],
                    "matchers": {"A": "minecraft:stone"}
                }
            })
            .as_object()
            .expect("object")
            .clone()
        };
        let mut snapshot = RegistrySnapshot::default();
        snapshot.blocks.insert("minecraft:stone".to_string());
        let mut files = BTreeMap::new();
        files.insert(id.clone(), make_file("storage_exemple"));
        let (definitions, enabled) =
            apply_resolved_with_log(&files, &snapshot, &mut |_| {});
        assert!(definitions.is_empty());
        assert!(enabled.is_empty());

        let mut files = BTreeMap::new();
        files.insert(id.clone(), make_file("storage_exemple"));
        files.insert(
            Identifier::parse("infinity_nexus_multiblock:config_normal").expect("normal"),
            {
                let mut normal = make_file("storage");
                normal.insert(
                    "id".to_string(),
                    json!("infinity_nexus_multiblock:config_normal"),
                );
                normal
            },
        );
        load("enable_exemples = true\n");
        assert!(examples_enabled());
        assert!(!is_example_disabled(&example));
        assert!(!is_example_disabled(&recipe_example));
        let (definitions, enabled) =
            apply_resolved_with_log(&files, &snapshot, &mut |_| {});
        assert_eq!(definitions.len(), 2);
        assert_eq!(enabled.len(), 2);
        assert!(definitions.contains_key(&id));

        // Desligar de novo volta a filtrar.
        load("enable_exemples = false\n");
        let (definitions, enabled) =
            apply_resolved_with_log(&files, &snapshot, &mut |_| {});
        assert_eq!(definitions.len(), 1);
        assert!(!definitions.contains_key(&id));
        assert_eq!(enabled.len(), 1);
    }
}
