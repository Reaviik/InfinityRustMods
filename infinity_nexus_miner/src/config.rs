//! Configuracao do mod (1.7.10 `Config.java`): por enquanto so o flag de Toque
//! Suave, que no Java vem desligado por padrao.

use std::sync::atomic::{AtomicBool, Ordering};

use mod_api::{Config, ConfigKind};

use crate::content;

pub const DEFAULT_CONFIG: &str = "miner_can_be_use_silk_touch = false\n";
pub const KEY_SILK_TOUCH: &str = "miner_can_be_use_silk_touch";

static SILK_TOUCH: AtomicBool = AtomicBool::new(false);

pub fn config() -> Config {
    Config::new(content::MOD_ID, ConfigKind::Common, DEFAULT_CONFIG)
}

pub fn silk_touch_enabled() -> bool {
    SILK_TOUCH.load(Ordering::Relaxed)
}

pub fn load(text: &str) {
    SILK_TOUCH.store(parse_silk_touch(text), Ordering::Relaxed);
}

fn parse_silk_touch(text: &str) -> bool {
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != KEY_SILK_TOUCH {
            continue;
        }
        return value
            .trim()
            .trim_matches('"')
            .eq_ignore_ascii_case("true");
    }
    false
}
