//! Texto: traducao com fallback, substituicao de argumentos (`%s`/`%d`, com
//! indice posicional opcional `%N$s`) e codigos de formatacao legados.

use mod_api::text::TextStyle;
use mod_api::{ClientHost, ServerHost, Text};

const FORMAT_CHAR: char = '\u{00a7}';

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

/// Converte codigos de formatacao legados (`§`) em `Text` estilizado.
pub fn legacy_line(text: &str) -> Text {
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
        if ch != FORMAT_CHAR {
            segment.push(ch);
            continue;
        }
        let Some(code) = chars.next() else {
            segment.push(FORMAT_CHAR);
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

/// Substitui `%s`/`%d` (sequenciais) e `%N$s`/`%N$d` (posicionais, 1-based)
/// pelos argumentos; `%%` vira `%`. Placeholders sem argumento ficam como estao.
pub fn format_args(template: &str, args: &[String]) -> String {
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::with_capacity(template.len());
    let mut index = 0usize;
    let mut next_arg = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        index += 1;
        if ch != '%' {
            out.push(ch);
            continue;
        }
        if index >= chars.len() {
            out.push('%');
            break;
        }
        if chars[index] == '%' {
            out.push('%');
            index += 1;
            continue;
        }
        let digits_start = index;
        while index < chars.len() && chars[index].is_ascii_digit() {
            index += 1;
        }
        let digits: String = chars[digits_start..index].iter().collect();
        let positional = index < chars.len() && chars[index] == '$';
        if positional {
            index += 1;
        }
        if index >= chars.len() {
            out.push('%');
            out.push_str(&digits);
            if positional {
                out.push('$');
            }
            break;
        }
        let spec = chars[index];
        if spec != 's' && spec != 'd' {
            out.push('%');
            out.push_str(&digits);
            if positional {
                out.push('$');
            }
            out.push(spec);
            index += 1;
            continue;
        }
        index += 1;
        let slot = if positional {
            digits.parse::<usize>().ok().and_then(|n| n.checked_sub(1))
        } else {
            let n = next_arg;
            next_arg += 1;
            Some(n)
        };
        match slot.and_then(|n| args.get(n)) {
            Some(value) => out.push_str(value),
            None => {
                out.push('%');
                out.push_str(&digits);
                if positional {
                    out.push('$');
                }
                out.push(spec);
            }
        }
    }
    out
}

/// Fonte de traducoes: o host do cliente ou do servidor (ambos tem `translate`).
pub trait Translator {
    fn translate_key(&self, key: &str) -> Option<String>;
}

impl Translator for dyn ClientHost + '_ {
    fn translate_key(&self, key: &str) -> Option<String> {
        self.translate(key)
    }
}

impl Translator for dyn ServerHost + '_ {
    fn translate_key(&self, key: &str) -> Option<String> {
        self.translate(key)
    }
}

/// Primeira traducao existente entre `keys`.
pub fn translate_chain<T: Translator + ?Sized>(host: &T, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| host.translate_key(key))
}

/// Traduz `key` (ou usa `fallback`) e substitui os argumentos; devolve a string
/// ainda com os codigos legados.
pub fn formatted<T: Translator + ?Sized>(
    host: &T,
    key: &str,
    args: &[String],
    fallback: &str,
) -> String {
    let template = host
        .translate_key(key)
        .unwrap_or_else(|| fallback.to_string());
    format_args(&template, args)
}

/// Como [`formatted`], convertido em `Text` estilizado.
pub fn format<T: Translator + ?Sized>(
    host: &T,
    key: &str,
    args: &[String],
    fallback: &str,
) -> Text {
    legacy_line(&formatted(host, key, args, fallback))
}

/// Nome de exibicao de um bloco (`block.<ns>.<path>`), com o id como fallback.
pub fn block_display_name<T: Translator + ?Sized>(host: &T, id: &str) -> String {
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    host.translate_key(&format!("block.{namespace}.{path}"))
        .unwrap_or_else(|| id.to_string())
}
