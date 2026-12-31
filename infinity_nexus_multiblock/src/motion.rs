//! Modelo runtime das partes moveis (9.41): porte de
//! `api/MultiblockMotion.java` e do modelo de snapshot de
//! `entity/MotionStructure.java`.
//!
//! Os tipos de dados da definicao (`Easing`, `Keyframe`, `MotionAnimation`,
//! `Transform`, `MultiblockMotion`) ficam em `definitions::types` e sao
//! reexportados aqui. Este modulo acrescenta o que o runtime precisa:
//! defaults/constantes do Java (`NONE`, intervalos e dano), validacao
//! (reexportada de `definitions::parse`, a mesma de `Builder.validateMotions`)
//! e o codec NBT de `MultiblockMotion.CODEC` usado pelo NBT/sync da entidade
//! de motion (9.43/9.44).
//!
//! Observacao de paridade: `MultiblockMotion.java` (26.4.1) nao possui campo
//! de som; os sons da definicao ficam em `MultiblockDefinition.sounds`
//! (`MultiblockSounds`, tarefa 9.49). Nao ha stub silencioso para som aqui.

use mod_api::{BlockState, Compound, Tag};
use infinity_nexus_core::utils::compound_get;

#[allow(unused_imports)]
pub(crate) use crate::definitions::parse::validate_motions;
#[allow(unused_imports)]
pub use crate::definitions::types::{
    Easing, Keyframe, MotionAnimation, MultiblockMotion, Transform,
};

/// `MultiblockMotion.NONE`.
pub fn none() -> MultiblockMotion {
    MultiblockMotion {
        id: String::new(),
        keys: Vec::new(),
        preserve_nbt: false,
        damage_entities: false,
        damage: 0.0,
        damage_interval: DEFAULT_DAMAGE_INTERVAL,
        damage_source: DEFAULT_DAMAGE_SOURCE.to_string(),
        animation: MotionAnimation::none(),
    }
}

/// Default do `damage_interval` no `MultiblockMotion.CODEC`.
pub const DEFAULT_DAMAGE_INTERVAL: i32 = 10;
/// Default de `damage` no `MultiblockMotion.CODEC`.
pub const DEFAULT_DAMAGE: f32 = 4.0;
/// Default de `damage_source` no `MultiblockMotion.CODEC`.
pub const DEFAULT_DAMAGE_SOURCE: &str = "minecraft:generic";

/// `MultiblockMotion.CODEC` -> tag de NBT (mesmos nomes/tipos de campo do
/// `NbtOps`: `id`/`keys` obrigatorios, opcionais omitidos quando iguais ao
/// default; `offset`/`rotation`/`pivot` como lista de 3 doubles e `keys` como
/// lista de strings de um caractere).
pub fn encode_motion_nbt(motion: &MultiblockMotion) -> Compound {
    let mut output = Compound::new();
    output.insert("id".into(), Tag::String(motion.id.as_str().into()));
    let keys = motion
        .keys
        .iter()
        .map(|symbol| Tag::String(symbol.to_string().as_str().into()))
        .collect();
    output.insert("keys".into(), Tag::List(keys));
    if motion.preserve_nbt {
        output.insert("preserve_nbt".into(), Tag::Byte(1));
    }
    if motion.damage_entities {
        output.insert("damage_entities".into(), Tag::Byte(1));
    }
    if motion.damage != DEFAULT_DAMAGE {
        output.insert("damage".into(), Tag::Float(motion.damage.to_bits()));
    }
    if motion.damage_interval != DEFAULT_DAMAGE_INTERVAL {
        output.insert(
            "damage_interval".into(),
            Tag::Int(motion.damage_interval),
        );
    }
    if motion.damage_source != DEFAULT_DAMAGE_SOURCE {
        output.insert(
            "damage_source".into(),
            Tag::String(motion.damage_source.as_str().into()),
        );
    }
    if motion.animation != MotionAnimation::none() {
        output.insert(
            "animation".into(),
            Tag::Compound(encode_animation_nbt(&motion.animation)),
        );
    }
    output
}

fn encode_vec3(value: [f64; 3]) -> Tag {
    Tag::List(
        value
            .iter()
            .map(|component| Tag::Double(component.to_bits()))
            .collect(),
    )
}

fn encode_animation_nbt(animation: &MotionAnimation) -> Compound {
    let mut output = Compound::new();
    if !animation.loop_ {
        output.insert("loop".into(), Tag::Byte(0));
    }
    if animation.duration != 0 {
        output.insert("duration".into(), Tag::Int(animation.duration));
    }
    if !animation.keyframes.is_empty() {
        let frames = animation
            .keyframes
            .iter()
            .map(|frame| Tag::Compound(encode_keyframe_nbt(frame)))
            .collect();
        output.insert("keyframes".into(), Tag::List(frames));
    }
    if animation.easing != Easing::Linear {
        output.insert(
            "easing".into(),
            Tag::String(animation.easing.serialized_name().into()),
        );
    }
    if let Some(pivot) = animation.pivot {
        output.insert("pivot".into(), encode_vec3(pivot));
    }
    if animation.fill_speed {
        output.insert("fill_speed".into(), Tag::Byte(1));
    }
    output
}

fn encode_keyframe_nbt(frame: &Keyframe) -> Compound {
    let mut output = Compound::new();
    output.insert("time".into(), Tag::Int(frame.time));
    if frame.offset != [0.0, 0.0, 0.0] {
        output.insert("offset".into(), encode_vec3(frame.offset));
    }
    if frame.rotation != [0.0, 0.0, 0.0] {
        output.insert("rotation".into(), encode_vec3(frame.rotation));
    }
    if let Some(easing) = frame.easing {
        output.insert(
            "easing".into(),
            Tag::String(easing.serialized_name().into()),
        );
    }
    output
}

fn type_error(what: &str, expected: &str) -> String {
    format!("{what}: expected {expected}")
}

fn read_string_field(input: &Compound, key: &str, what: &str) -> Result<String, String> {
    match compound_get(input, key) {
        Some(Tag::String(text)) => Ok(text.to_string_lossy()),
        Some(_) => Err(type_error(what, "string")),
        None => Err(format!("{what}: missing field")),
    }
}

fn read_optional_bool(
    input: &Compound,
    key: &str,
    default: bool,
    what: &str,
) -> Result<bool, String> {
    match compound_get(input, key) {
        None => Ok(default),
        Some(Tag::Byte(value)) => Ok(*value != 0),
        Some(_) => Err(type_error(what, "boolean")),
    }
}

fn numeric_to_i32(tag: &Tag, what: &str) -> Result<i32, String> {
    match tag {
        Tag::Int(value) => Ok(*value),
        Tag::Short(value) => Ok(i32::from(*value)),
        Tag::Byte(value) => Ok(i32::from(*value)),
        Tag::Long(value) => i32::try_from(*value).map_err(|_| type_error(what, "int in range")),
        _ => Err(type_error(what, "int")),
    }
}

fn numeric_to_f32(tag: &Tag, what: &str) -> Result<f32, String> {
    match tag {
        Tag::Float(bits) => Ok(f32::from_bits(*bits)),
        Tag::Double(bits) => Ok(f64::from_bits(*bits) as f32),
        Tag::Int(value) => Ok(*value as f32),
        Tag::Short(value) => Ok(f32::from(*value)),
        Tag::Byte(value) => Ok(f32::from(*value)),
        Tag::Long(value) => Ok(*value as f32),
        _ => Err(type_error(what, "float")),
    }
}

fn numeric_to_f64(tag: &Tag, what: &str) -> Result<f64, String> {
    match tag {
        Tag::Double(bits) => Ok(f64::from_bits(*bits)),
        Tag::Float(bits) => Ok(f64::from(f32::from_bits(*bits))),
        Tag::Int(value) => Ok(f64::from(*value)),
        Tag::Short(value) => Ok(f64::from(*value)),
        Tag::Byte(value) => Ok(f64::from(*value)),
        Tag::Long(value) => Ok(*value as f64),
        _ => Err(type_error(what, "double")),
    }
}

fn read_required_int(input: &Compound, key: &str, what: &str) -> Result<i32, String> {
    match compound_get(input, key) {
        Some(tag) => numeric_to_i32(tag, what),
        None => Err(format!("{what}: missing field")),
    }
}

fn read_optional_int(
    input: &Compound,
    key: &str,
    default: i32,
    what: &str,
) -> Result<i32, String> {
    match compound_get(input, key) {
        Some(tag) => numeric_to_i32(tag, what),
        None => Ok(default),
    }
}

fn read_optional_f32(
    input: &Compound,
    key: &str,
    default: f32,
    what: &str,
) -> Result<f32, String> {
    match compound_get(input, key) {
        Some(tag) => numeric_to_f32(tag, what),
        None => Ok(default),
    }
}

fn read_vec3_tag(tag: &Tag, what: &str) -> Result<[f64; 3], String> {
    let Tag::List(values) = tag else {
        return Err(type_error(what, "list of 3 doubles"));
    };
    if values.len() != 3 {
        return Err(type_error(what, "list of 3 doubles"));
    }
    Ok([
        numeric_to_f64(&values[0], what)?,
        numeric_to_f64(&values[1], what)?,
        numeric_to_f64(&values[2], what)?,
    ])
}

fn read_optional_vec3(
    input: &Compound,
    key: &str,
    default: [f64; 3],
    what: &str,
) -> Result<[f64; 3], String> {
    match compound_get(input, key) {
        None => Ok(default),
        Some(tag) => read_vec3_tag(tag, what),
    }
}

fn read_easing(input: &Compound, what: &str) -> Result<Easing, String> {
    let text = read_string_field(input, "easing", what)?;
    Easing::parse(&text).ok_or_else(|| format!("Unknown easing '{text}'"))
}

fn decode_keyframe_nbt(input: &Compound, what: &str) -> Result<Keyframe, String> {
    let time = read_required_int(input, "time", &format!("{what}.time"))?;
    let offset = read_optional_vec3(
        input,
        "offset",
        [0.0, 0.0, 0.0],
        &format!("{what}.offset"),
    )?;
    let rotation = read_optional_vec3(
        input,
        "rotation",
        [0.0, 0.0, 0.0],
        &format!("{what}.rotation"),
    )?;
    let easing = match compound_get(input, "easing") {
        None => None,
        Some(_) => Some(read_easing(input, &format!("{what}.easing"))?),
    };
    Ok(Keyframe {
        time,
        offset,
        rotation,
        easing,
    })
}

fn decode_animation_nbt(input: &Compound, what: &str) -> Result<MotionAnimation, String> {
    let loop_ = read_optional_bool(input, "loop", true, &format!("{what}.loop"))?;
    let duration = read_optional_int(input, "duration", 0, &format!("{what}.duration"))?;
    if duration < 0 {
        return Err(format!("{what}.duration: value below minimum 0"));
    }
    let keyframes = match compound_get(input, "keyframes") {
        None => Vec::new(),
        Some(Tag::List(entries)) => {
            let mut frames = Vec::with_capacity(entries.len());
            for (index, entry) in entries.iter().enumerate() {
                let Tag::Compound(frame) = entry else {
                    return Err(type_error(
                        &format!("{what}.keyframes[{index}]"),
                        "compound",
                    ));
                };
                frames.push(decode_keyframe_nbt(
                    frame,
                    &format!("{what}.keyframes[{index}]"),
                )?);
            }
            frames
        }
        Some(_) => return Err(type_error(&format!("{what}.keyframes"), "list")),
    };
    let easing = match compound_get(input, "easing") {
        None => Easing::Linear,
        Some(_) => read_easing(input, &format!("{what}.easing"))?,
    };
    let pivot = match compound_get(input, "pivot") {
        None => None,
        Some(tag) => Some(read_vec3_tag(tag, &format!("{what}.pivot"))?),
    };
    let fill_speed = read_optional_bool(input, "fill_speed", false, &format!("{what}.fill_speed"))?;
    Ok(MotionAnimation {
        loop_,
        duration,
        keyframes,
        easing,
        pivot,
        fill_speed,
    })
}

/// `MultiblockMotion.CODEC` a partir de NBT (inverso de `encode_motion_nbt`).
/// Aplica os mesmos defaults e limites de campo do codec Java; a validacao
/// cruzada com o pattern (keys, ordem de keyframes etc.) e' `validate_motions`.
pub fn decode_motion_nbt(input: &Compound) -> Result<MultiblockMotion, String> {
    let id = read_string_field(input, "id", "id")?;
    let keys_tag = compound_get(input, "keys").ok_or_else(|| "keys: missing field".to_string())?;
    let Tag::List(key_entries) = keys_tag else {
        return Err(type_error("keys", "list"));
    };
    let mut keys = Vec::with_capacity(key_entries.len());
    for (index, entry) in key_entries.iter().enumerate() {
        let Tag::String(text) = entry else {
            return Err(type_error(&format!("keys[{index}]"), "string"));
        };
        let text = text.to_string_lossy();
        let mut chars = text.chars();
        let Some(symbol) = chars.next() else {
            return Err(format!("Expected a single character, got '{text}'"));
        };
        if chars.next().is_some() {
            return Err(format!("Expected a single character, got '{text}'"));
        }
        keys.push(symbol);
    }
    let preserve_nbt = read_optional_bool(input, "preserve_nbt", false, "preserve_nbt")?;
    let damage_entities = read_optional_bool(input, "damage_entities", false, "damage_entities")?;
    let damage = read_optional_f32(input, "damage", DEFAULT_DAMAGE, "damage")?;
    let damage_interval = read_optional_int(
        input,
        "damage_interval",
        DEFAULT_DAMAGE_INTERVAL,
        "damage_interval",
    )?;
    if damage_interval < 1 {
        return Err("damage_interval: value below minimum 1".to_string());
    }
    let mut damage_source = match compound_get(input, "damage_source") {
        None => DEFAULT_DAMAGE_SOURCE.to_string(),
        Some(_) => read_string_field(input, "damage_source", "damage_source")?,
    };
    if damage_source.trim().is_empty() {
        damage_source = DEFAULT_DAMAGE_SOURCE.to_string();
    }
    let animation = match compound_get(input, "animation") {
        None => MotionAnimation::none(),
        Some(Tag::Compound(animation)) => decode_animation_nbt(animation, "animation")?,
        Some(_) => return Err(type_error("animation", "compound")),
    };
    Ok(MultiblockMotion {
        id,
        keys,
        preserve_nbt,
        damage_entities,
        damage,
        damage_interval,
        damage_source,
        animation,
    })
}

/// `MotionStructure.PartEntry`: um bloco do snapshot esparso, relativo ao
/// canto minimo da caixa delimitadora, com o NBT do block entity quando
/// `preserve_nbt` estava ligado na captura.
#[derive(Clone, Debug, PartialEq)]
pub struct PartEntry {
    pub dx: i32,
    pub dy: i32,
    pub dz: i32,
    pub state: BlockState,
    pub nbt: Option<Compound>,
}

impl PartEntry {
    pub fn new(
        dx: i32,
        dy: i32,
        dz: i32,
        state: BlockState,
        nbt: Option<Compound>,
    ) -> Self {
        Self {
            dx,
            dy,
            dz,
            state,
            nbt,
        }
    }
}

/// `MotionStructure.StructureSnapshot`: caixa delimitadora da parte movel
/// (`sx`/`sy`/`sz`) e a lista esparsa de blocos. O estado continua como
/// `BlockState` em memoria; a conversao para NBT/sync passa pelo host em
/// 9.43/9.44 (`block_state_nbt`/`block_state_from_nbt`).
#[derive(Clone, Debug, PartialEq)]
pub struct StructureSnapshot {
    pub sx: i32,
    pub sy: i32,
    pub sz: i32,
    pub parts: Vec<PartEntry>,
}

impl StructureSnapshot {
    pub const EMPTY: Self = Self {
        sx: 0,
        sy: 0,
        sz: 0,
        parts: Vec::new(),
    };

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }
}

impl Default for StructureSnapshot {
    fn default() -> Self {
        Self::EMPTY
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn sample_motion() -> MultiblockMotion {
        MultiblockMotion {
            id: "arm".to_string(),
            keys: vec!['A', 'B'],
            preserve_nbt: true,
            damage_entities: true,
            damage: 6.5,
            damage_interval: 20,
            damage_source: "minecraft:player_attack".to_string(),
            animation: MotionAnimation {
                loop_: true,
                duration: 100,
                keyframes: vec![
                    Keyframe {
                        time: 0,
                        offset: [0.0, 0.0, 0.0],
                        rotation: [0.0, 0.0, 0.0],
                        easing: None,
                    },
                    Keyframe {
                        time: 50,
                        offset: [0.0, 2.0, 0.0],
                        rotation: [0.0, 45.0, 0.0],
                        easing: Some(Easing::EaseInOut),
                    },
                    Keyframe {
                        time: 100,
                        offset: [0.0, 0.0, 0.0],
                        rotation: [0.0, 0.0, 0.0],
                        easing: Some(Easing::Step),
                    },
                ],
                easing: Easing::EaseOut,
                pivot: Some([1.5, 0.5, 1.5]),
                fill_speed: true,
            },
        }
    }

    #[test]
    fn java_none_matches_constant_defaults() {
        let motion = none();
        assert_eq!(motion.id, "");
        assert!(motion.keys.is_empty());
        assert!(!motion.preserve_nbt);
        assert!(!motion.damage_entities);
        assert_eq!(motion.damage, 0.0);
        assert_eq!(motion.damage_interval, 10);
        assert_eq!(motion.damage_source, "minecraft:generic");
        assert_eq!(motion.animation, MotionAnimation::none());
        assert!(!motion.animation.loop_);
        assert_eq!(motion.animation.easing, Easing::Linear);
        assert!(!motion.has_key('A'));
    }

    #[test]
    fn motion_nbt_roundtrip_preserves_every_field() {
        let motion = sample_motion();
        let tag = encode_motion_nbt(&motion);
        assert_eq!(
            compound_get(&tag, "id"),
            Some(&Tag::String("arm".into()))
        );
        assert_eq!(
            compound_get(&tag, "keys"),
            Some(&Tag::List(vec![
                Tag::String("A".into()),
                Tag::String("B".into())
            ]))
        );
        assert_eq!(compound_get(&tag, "preserve_nbt"), Some(&Tag::Byte(1)));
        assert_eq!(compound_get(&tag, "damage_entities"), Some(&Tag::Byte(1)));
        assert_eq!(
            compound_get(&tag, "damage"),
            Some(&Tag::Float(6.5f32.to_bits()))
        );
        assert_eq!(compound_get(&tag, "damage_interval"), Some(&Tag::Int(20)));
        assert_eq!(
            compound_get(&tag, "damage_source"),
            Some(&Tag::String("minecraft:player_attack".into()))
        );
        let decoded = decode_motion_nbt(&tag).expect("decodifica");
        assert_eq!(decoded, motion);
        let animation = match compound_get(&tag, "animation") {
            Some(Tag::Compound(animation)) => animation,
            other => panic!("animation inesperada: {other:?}"),
        };
        assert_eq!(
            compound_get(animation, "pivot"),
            Some(&Tag::List(vec![
                Tag::Double(1.5f64.to_bits()),
                Tag::Double(0.5f64.to_bits()),
                Tag::Double(1.5f64.to_bits()),
            ]))
        );
        assert_eq!(compound_get(animation, "fill_speed"), Some(&Tag::Byte(1)));
    }

    #[test]
    fn motion_nbt_omits_defaults_and_decodes_minimal() {
        let motion = MultiblockMotion {
            id: "lift".to_string(),
            keys: vec!['L'],
            preserve_nbt: false,
            damage_entities: false,
            damage: DEFAULT_DAMAGE,
            damage_interval: DEFAULT_DAMAGE_INTERVAL,
            damage_source: DEFAULT_DAMAGE_SOURCE.to_string(),
            animation: MotionAnimation::none(),
        };
        let tag = encode_motion_nbt(&motion);
        assert!(compound_get(&tag, "preserve_nbt").is_none());
        assert!(compound_get(&tag, "damage_entities").is_none());
        assert!(compound_get(&tag, "damage").is_none());
        assert!(compound_get(&tag, "damage_interval").is_none());
        assert!(compound_get(&tag, "damage_source").is_none());
        assert!(compound_get(&tag, "animation").is_none());
        assert_eq!(decode_motion_nbt(&tag).expect("minimal"), motion);

        let mut blank_source = Compound::new();
        blank_source.insert("id".into(), Tag::String("x".into()));
        blank_source.insert("keys".into(), Tag::List(vec![Tag::String("K".into())]));
        blank_source.insert("damage_source".into(), Tag::String("  ".into()));
        let decoded = decode_motion_nbt(&blank_source).expect("source em branco usa default");
        assert_eq!(decoded.damage_source, DEFAULT_DAMAGE_SOURCE);
        assert_eq!(decoded.damage, DEFAULT_DAMAGE);
        assert_eq!(decoded.damage_interval, DEFAULT_DAMAGE_INTERVAL);
        assert_eq!(decoded.animation, MotionAnimation::none());
    }

    #[test]
    fn motion_nbt_animation_defaults_and_partial_fields() {
        let mut tag = Compound::new();
        tag.insert("id".into(), Tag::String("spin".into()));
        tag.insert("keys".into(), Tag::List(vec![Tag::String("S".into())]));
        let mut animation = Compound::new();
        animation.insert("duration".into(), Tag::Int(40));
        animation.insert(
            "keyframes".into(),
            Tag::List(vec![Tag::Compound({
                let mut frame = Compound::new();
                frame.insert("time".into(), Tag::Int(20));
                frame.insert(
                    "offset".into(),
                    Tag::List(vec![
                        Tag::Double(1.0f64.to_bits()),
                        Tag::Double(0.0f64.to_bits()),
                        Tag::Double((-0.5f64).to_bits()),
                    ]),
                );
                frame
            })]),
        );
        tag.insert("animation".into(), Tag::Compound(animation));
        let decoded = decode_motion_nbt(&tag).expect("animacao parcial");
        assert!(decoded.animation.loop_);
        assert_eq!(decoded.animation.duration, 40);
        assert_eq!(decoded.animation.easing, Easing::Linear);
        assert_eq!(decoded.animation.pivot, None);
        assert!(!decoded.animation.fill_speed);
        assert_eq!(decoded.animation.keyframes.len(), 1);
        let frame = &decoded.animation.keyframes[0];
        assert_eq!(frame.time, 20);
        assert_eq!(frame.offset, [1.0, 0.0, -0.5]);
        assert_eq!(frame.rotation, [0.0, 0.0, 0.0]);
        assert_eq!(frame.easing, None);
    }

    #[test]
    fn motion_nbt_rejects_bad_shapes_and_ranges() {
        use infinity_nexus_core::utils::compound_remove;
        let base = |mutation: &dyn Fn(&mut Compound)| {
            let mut tag = Compound::new();
            tag.insert("id".into(), Tag::String("m".into()));
            tag.insert("keys".into(), Tag::List(vec![Tag::String("K".into())]));
            mutation(&mut tag);
            decode_motion_nbt(&tag)
        };
        assert!(base(&|tag| {
            compound_remove(tag, "id");
        })
        .is_err());
        assert!(base(&|tag| {
            tag.insert("id".into(), Tag::Int(3));
        })
        .is_err());
        assert!(base(&|tag| {
            compound_remove(tag, "keys");
        })
        .is_err());
        assert!(base(&|tag| {
            tag.insert("keys".into(), Tag::List(vec![Tag::String("AB".into())]));
        })
        .is_err());
        assert!(base(&|tag| {
            tag.insert("keys".into(), Tag::List(vec![Tag::String("".into())]));
        })
        .is_err());
        assert!(base(&|tag| {
            tag.insert("keys".into(), Tag::List(vec![Tag::Int(1)]));
        })
        .is_err());
        assert!(base(&|tag| {
            tag.insert("damage_interval".into(), Tag::Int(0));
        })
        .is_err());
        assert!(base(&|tag| {
            tag.insert("preserve_nbt".into(), Tag::Int(1));
        })
        .is_err());
        assert!(base(&|tag| {
            tag.insert("animation".into(), Tag::Int(1));
        })
        .is_err());

        let animation_case = |animation: Compound| {
            let mut tag = Compound::new();
            tag.insert("id".into(), Tag::String("m".into()));
            tag.insert("keys".into(), Tag::List(vec![Tag::String("K".into())]));
            tag.insert("animation".into(), Tag::Compound(animation));
            decode_motion_nbt(&tag)
        };
        let mut negative_duration = Compound::new();
        negative_duration.insert("duration".into(), Tag::Int(-1));
        assert!(animation_case(negative_duration).is_err());
        let mut unknown_easing = Compound::new();
        unknown_easing.insert("easing".into(), Tag::String("bounce".into()));
        assert!(animation_case(unknown_easing).is_err());
        let mut bad_frame = Compound::new();
        bad_frame.insert(
            "keyframes".into(),
            Tag::List(vec![Tag::Compound(Compound::new())]),
        );
        assert!(animation_case(bad_frame).is_err());
        let mut bad_pivot = Compound::new();
        bad_pivot.insert(
            "pivot".into(),
            Tag::List(vec![Tag::Double(1.0f64.to_bits())]),
        );
        assert!(animation_case(bad_pivot).is_err());
        let mut bad_frame_easing = Compound::new();
        let mut frame = Compound::new();
        frame.insert("time".into(), Tag::Int(0));
        frame.insert("easing".into(), Tag::String("nope".into()));
        bad_frame_easing.insert("keyframes".into(), Tag::List(vec![Tag::Compound(frame)]));
        assert!(animation_case(bad_frame_easing).is_err());
    }

    #[test]
    fn sample_interpolates_loops_pivot_and_easing() {
        let motion = sample_motion();
        let start = motion.sample(0.0, 2, 1, 2);
        assert_eq!(start.offset, [0.0, 0.0, 0.0]);
        assert_eq!(start.rotation, [0.0, 0.0, 0.0]);
        assert_eq!(start.pivot, [1.5, 0.5, 1.5]);

        // 25 de 50: EaseInOut(0.5) = 0.5 -> metade do offset/rotacao.
        let mid = motion.sample(25.0, 2, 1, 2);
        assert!((mid.offset[1] - 1.0).abs() < 1e-9);
        assert!((mid.rotation[1] - 22.5).abs() < 1e-9);
        assert_eq!(mid.pivot, [1.5, 0.5, 1.5]);

        // 75 de 50->100: easing do proximo frame (Step) vence; t=0.5 fica em 0
        // e o transform permanece no frame anterior (50).
        let late = motion.sample(75.0, 2, 1, 2);
        assert_eq!(late.offset, [0.0, 2.0, 0.0]);
        assert_eq!(late.rotation, [0.0, 45.0, 0.0]);
        // Antes do fim do Step (t<1) continua no frame 50; em 100 o loop
        // recomeca do frame 0.
        let almost = motion.sample(99.999, 2, 1, 2);
        assert_eq!(almost.offset, [0.0, 2.0, 0.0]);
        let wrapped = motion.sample(100.0, 2, 1, 2);
        assert_eq!(wrapped.offset, [0.0, 0.0, 0.0]);

        // Loop: 100 + 25 reaproveita 25; negativo tambem normaliza.
        let loop_25 = motion.sample(125.0, 2, 1, 2);
        assert!((loop_25.offset[1] - 1.0).abs() < 1e-9);
        let loop_neg = motion.sample(-75.0, 2, 1, 2);
        assert!((loop_neg.offset[1] - 1.0).abs() < 1e-9);

        // Sem loop, passa do duration: fica no ultimo frame.
        let mut once = sample_motion();
        once.animation.loop_ = false;
        let end = once.sample(500.0, 2, 1, 2);
        assert_eq!(end.offset, [0.0, 0.0, 0.0]);
        assert_eq!(end.rotation, [0.0, 0.0, 0.0]);
    }

    #[test]
    fn sample_defaults_pivot_and_handles_empty_animation() {
        let mut motion = MultiblockMotion {
            id: "m".into(),
            keys: vec!['M'],
            preserve_nbt: false,
            damage_entities: false,
            damage: DEFAULT_DAMAGE,
            damage_interval: DEFAULT_DAMAGE_INTERVAL,
            damage_source: DEFAULT_DAMAGE_SOURCE.into(),
            animation: MotionAnimation {
                loop_: true,
                duration: 10,
                keyframes: vec![Keyframe {
                    time: 0,
                    offset: [1.0, 2.0, 3.0],
                    rotation: [4.0, 5.0, 6.0],
                    easing: None,
                }],
                easing: Easing::Linear,
                pivot: None,
                fill_speed: false,
            },
        };
        let transform = motion.sample(0.0, 3, 4, 5);
        assert_eq!(transform.pivot, [1.5, 2.0, 2.5]);
        assert_eq!(transform.offset, [1.0, 2.0, 3.0]);
        assert_eq!(transform.rotation, [4.0, 5.0, 6.0]);

        // Sem duracao ou sem frames: identidade no pivot (default do tamanho).
        motion.animation.duration = 0;
        let idle = motion.sample(5.0, 3, 4, 5);
        assert_eq!(idle.offset, [0.0, 0.0, 0.0]);
        assert_eq!(idle.rotation, [0.0, 0.0, 0.0]);
        assert_eq!(idle.pivot, [1.5, 2.0, 2.5]);
        motion.animation.duration = 10;
        motion.animation.keyframes.clear();
        let idle = motion.sample(5.0, 3, 4, 5);
        assert_eq!(idle.offset, [0.0, 0.0, 0.0]);
        assert_eq!(idle.pivot, [1.5, 2.0, 2.5]);
    }

    #[test]
    fn easing_matches_java_curves_and_speed_factor() {
        assert_eq!(Easing::Linear.apply(0.25), 0.25);
        assert_eq!(Easing::Step.apply(0.99), 0.0);
        assert_eq!(Easing::Step.apply(1.0), 1.0);
        assert_eq!(Easing::EaseIn.apply(0.5), 0.25);
        assert_eq!(Easing::EaseOut.apply(0.5), 0.75);
        assert!((Easing::EaseInOut.apply(0.25) - 0.125).abs() < 1e-6);
        assert!((Easing::EaseInOut.apply(0.75) - 0.875).abs() < 1e-6);
        assert_eq!(Easing::Linear.apply(-2.0), 0.0);
        assert_eq!(Easing::Linear.apply(2.0), 1.0);
        assert_eq!(Easing::parse("ease_in_out"), Some(Easing::EaseInOut));
        assert_eq!(Easing::EaseOut.serialized_name(), "ease_out");

        let mut animation = MotionAnimation::none();
        assert_eq!(animation.speed_factor(0.75), 1.0);
        animation.fill_speed = true;
        assert_eq!(animation.speed_factor(0.75), 1.75);
        assert_eq!(animation.speed_factor(-1.0), 1.0);
        assert_eq!(animation.speed_factor(2.0), 2.0);
    }

    #[test]
    fn validate_motions_reproduces_definition_builder_rules() {
        let pattern = crate::definitions::types::MultiblockPattern {
            cells: vec![
                crate::definitions::types::PatternCell {
                    x: 0,
                    y: 0,
                    z: 0,
                    symbol: 'C',
                    matcher: None,
                    anchor: true,
                },
                crate::definitions::types::PatternCell {
                    x: 1,
                    y: 0,
                    z: 0,
                    symbol: 'A',
                    matcher: None,
                    anchor: false,
                },
            ],
            upgrade_cells: Vec::new(),
            anchor_offset: [0, 0, 0],
            anchor: 'C',
            upgrade_key: None,
            size_x: 2,
            size_y: 1,
            size_z: 1,
        };
        let valid = MultiblockMotion {
            id: "arm".into(),
            keys: vec!['A'],
            preserve_nbt: false,
            damage_entities: false,
            damage: 1.0,
            damage_interval: 10,
            damage_source: "minecraft:generic".into(),
            animation: MotionAnimation::none(),
        };
        assert!(validate_motions(&pattern, &[valid.clone()]).is_ok());

        let cases: Vec<(&str, Vec<MultiblockMotion>)> = vec![
            (
                "id em branco",
                vec![MultiblockMotion {
                    id: " ".into(),
                    ..valid.clone()
                }],
            ),
            (
                "id duplicado",
                vec![
                    valid.clone(),
                    MultiblockMotion {
                        keys: vec!['A'],
                        ..valid.clone()
                    },
                ],
            ),
            (
                "sem keys",
                vec![MultiblockMotion {
                    keys: Vec::new(),
                    ..valid.clone()
                }],
            ),
            (
                "dano negativo",
                vec![MultiblockMotion {
                    damage: -0.1,
                    ..valid.clone()
                }],
            ),
            (
                "damage_source invalido",
                vec![MultiblockMotion {
                    damage_source: "Invalido".into(),
                    ..valid.clone()
                }],
            ),
            (
                "key da ancora",
                vec![MultiblockMotion {
                    keys: vec!['C'],
                    ..valid.clone()
                }],
            ),
            (
                "key fora do pattern",
                vec![MultiblockMotion {
                    keys: vec!['Z'],
                    ..valid.clone()
                }],
            ),
            (
                "duracao negativa",
                vec![MultiblockMotion {
                    animation: MotionAnimation {
                        duration: -1,
                        ..MotionAnimation::none()
                    },
                    ..valid.clone()
                }],
            ),
            (
                "keyframe fora do intervalo",
                vec![MultiblockMotion {
                    animation: MotionAnimation {
                        duration: 10,
                        keyframes: vec![Keyframe {
                            time: 11,
                            offset: [0.0; 3],
                            rotation: [0.0; 3],
                            easing: None,
                        }],
                        ..MotionAnimation::none()
                    },
                    ..valid.clone()
                }],
            ),
            (
                "keyframes fora de ordem",
                vec![MultiblockMotion {
                    animation: MotionAnimation {
                        duration: 10,
                        keyframes: vec![
                            Keyframe {
                                time: 5,
                                offset: [0.0; 3],
                                rotation: [0.0; 3],
                                easing: None,
                            },
                            Keyframe {
                                time: 4,
                                offset: [0.0; 3],
                                rotation: [0.0; 3],
                                easing: None,
                            },
                        ],
                        ..MotionAnimation::none()
                    },
                    ..valid.clone()
                }],
            ),
        ];
        for (label, motions) in cases {
            assert!(
                validate_motions(&pattern, &motions).is_err(),
                "caso deveria falhar: {label}"
            );
        }
        assert!(validate_motions(&pattern, &[valid.clone(), valid]).is_err());
    }

    /// Resolve `minecraft:stone` e `minecraft:air` no registro de teste (mesmo
    /// padrao de `preview.rs::tests::blocks`) para obter `BlockState` reais.
    fn test_states() -> (BlockState, BlockState) {
        use std::sync::OnceLock;
        static STATES: OnceLock<(BlockState, BlockState)> = OnceLock::new();
        *STATES.get_or_init(|| {
            use horizon_mod_runtime::block_definitions::BlockDefinition;
            let names = ["minecraft:stone", "minecraft:air"];
            let mut input = mod_api::__private::parts_installation::InstalledInput::default();
            for name in names {
                input
                    .registry_keys
                    .blocks
                    .request("infinity_nexus_multiblock", name)
                    .expect("request test block");
            }
            mod_api::__private::parts_installation::install(input);
            let definition = |_: &str| {
                BlockDefinition::new(&[&Default::default()], 0)
                    .map_err(|error| format!("{error:?}"))
            };
            mod_api::__private::resolve_block_keys(names, definition)
                .expect("resolve test blocks");
            let stone = mod_api::__private::block_key("minecraft:stone").expect("stone");
            let air = mod_api::__private::block_key("minecraft:air").expect("air");
            (
                mod_api::BlockStateRecord::new(stone, 0).into(),
                mod_api::BlockStateRecord::new(air, 0).into(),
            )
        })
    }

    fn test_state() -> BlockState {
        test_states().0
    }

    #[test]
    fn structure_snapshot_model_basics() {
        let empty = StructureSnapshot::EMPTY;
        assert!(empty.is_empty());
        assert_eq!(StructureSnapshot::default(), empty);
        let state = test_state();
        let part = PartEntry::new(1, 2, 3, state, Some(Compound::new()));
        assert_eq!(part.dx, 1);
        assert_eq!(part.dy, 2);
        assert_eq!(part.dz, 3);
        assert_eq!(part.state, state);
        assert!(part.nbt.is_some());
        let snapshot = StructureSnapshot {
            sx: 2,
            sy: 3,
            sz: 4,
            parts: vec![part],
        };
        assert!(!snapshot.is_empty());
    }

    #[test]
    fn java_motion_sampling_scenario_matches_exactly() {
        let motion = MultiblockMotion {
            id: "arm".into(),
            keys: vec!['A'],
            preserve_nbt: false,
            damage_entities: false,
            damage: 0.0,
            damage_interval: 10,
            damage_source: "minecraft:generic".into(),
            animation: MotionAnimation {
                loop_: false,
                duration: 10,
                keyframes: vec![
                    Keyframe {
                        time: 0,
                        offset: [0.0, 0.0, 0.0],
                        rotation: [0.0, 0.0, 0.0],
                        easing: None,
                    },
                    Keyframe {
                        time: 10,
                        offset: [0.0, 2.0, 0.0],
                        rotation: [0.0, 90.0, 0.0],
                        easing: None,
                    },
                ],
                easing: Easing::Linear,
                pivot: None,
                fill_speed: false,
            },
        };
        let start = motion.sample(0.0, 2, 2, 2);
        let middle = motion.sample(5.0, 2, 2, 2);
        let end = motion.sample(10.0, 2, 2, 2);
        assert_eq!(start.offset, [0.0, 0.0, 0.0]);
        assert_eq!(middle.offset, [0.0, 1.0, 0.0]);
        assert_eq!(end.offset, [0.0, 2.0, 0.0]);
        assert_eq!(middle.rotation, [0.0, 45.0, 0.0]);
        assert_eq!(start.pivot, [1.0, 1.0, 1.0]);
        assert_eq!(middle.pivot, [1.0, 1.0, 1.0]);
    }

    #[test]
    fn pattern_matches_with_ignored_motion_keys_like_java() {
        use crate::definitions::types::{
            BlockMatcher, MatcherKind, MultiblockPattern, PatternCell,
        };
        use crate::query::BlockQuery;
        use mod_api::BlockKey;

        struct MotionWorld {
            stone: BlockState,
            air: BlockState,
        }
        impl BlockQuery for MotionWorld {
            fn block_state(&self, pos: [i32; 3]) -> Option<BlockState> {
                match pos {
                    [1, 1, 0] => Some(self.stone),
                    [2, 1, 0] => Some(self.air),
                    _ => Some(self.air),
                }
            }
            fn block_state_id(&self, _name: &str) -> Option<BlockState> {
                None
            }
            fn block_state_default(&self, _block: BlockKey) -> Option<BlockState> {
                None
            }
            fn block_in_tag(&self, _block: BlockKey, _tag: &str) -> Option<bool> {
                None
            }
            fn block_name(&self, block: BlockKey) -> Option<String> {
                if block == self.stone.block() {
                    Some("minecraft:stone".to_string())
                } else if block == self.air.block() {
                    Some("minecraft:air".to_string())
                } else {
                    None
                }
            }
            fn state_property(&self, _state: BlockState, _key: &str) -> Option<String> {
                None
            }
            fn state_with_property(
                &self,
                state: BlockState,
                _key: &str,
                _value: &str,
            ) -> Option<BlockState> {
                Some(state)
            }
            fn rotated(
                &self,
                state: BlockState,
                _pos: [i32; 3],
                _rotation: mod_api::StructureRotation,
            ) -> Option<BlockState> {
                Some(state)
            }
            fn replaceable(&self, _state: BlockState) -> Option<bool> {
                None
            }
            fn block_entity_data_at(&self, _pos: [i32; 3]) -> Option<Compound> {
                None
            }
            fn is_loaded(&self, _pos: [i32; 3]) -> bool {
                true
            }
            fn game_time(&self) -> Option<i64> {
                Some(0)
            }
            fn dimension(&self) -> &str {
                "minecraft:overworld"
            }
        }

        let (stone, air) = test_states();
        let matcher = || BlockMatcher {
            kind: MatcherKind::Block {
                block_id: "minecraft:stone".to_string(),
            },
        };
        let pattern = MultiblockPattern {
            cells: vec![
                PatternCell {
                    x: 0,
                    y: 0,
                    z: 0,
                    symbol: 'C',
                    matcher: None,
                    anchor: true,
                },
                PatternCell {
                    x: 1,
                    y: 0,
                    z: 0,
                    symbol: 'S',
                    matcher: Some(matcher()),
                    anchor: false,
                },
                PatternCell {
                    x: 2,
                    y: 0,
                    z: 0,
                    symbol: 'A',
                    matcher: Some(matcher()),
                    anchor: false,
                },
            ],
            upgrade_cells: Vec::new(),
            anchor_offset: [0, 0, 0],
            anchor: 'C',
            upgrade_key: None,
            size_x: 3,
            size_y: 1,
            size_z: 1,
        };
        let world = MotionWorld { stone, air };
        assert!(!pattern.matches(&world, [0, 1, 0], mod_api::StructureRotation::None, &HashSet::new()));
        let ignored: HashSet<char> = ['A'].into_iter().collect();
        assert!(pattern.matches(&world, [0, 1, 0], mod_api::StructureRotation::None, &ignored));
    }
}
