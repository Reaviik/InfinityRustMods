//! Tipos de data component proprios do Infinity Nexus Core (NeoForge: `CoreDataComponents`).

use mod_api::{Component, Compound, Tag};

use crate::utils::compound_get;

/// Usos restantes de um componente ancestral (`ancestral_component_uses`, int; padrao 1).
pub const ANCESTRAL_COMPONENT_USES: &str = "infinity_nexus_core:ancestral_component_uses";
/// Se o componente ancestral virou duravel infinito (`ancestral_component_durability`, bool; padrao false).
pub const ANCESTRAL_COMPONENT_DURABILITY: &str =
    "infinity_nexus_core:ancestral_component_durability";
/// Direcao de ejetacao do upgrade pusher (`pusher_direction`, string; padrao "up").
pub const PUSHER_DIRECTION: &str = "infinity_nexus_core:pusher_direction";
/// Alvo copiado pela ferramenta de ligacao (`linkingtool_coords`: posicao [x, y, z] e dimensao).
pub const LINKINGTOOL_COORDS: &str = "infinity_nexus_core:linkingtool_coords";

pub const ALL: [&str; 4] = [
    ANCESTRAL_COMPONENT_USES,
    ANCESTRAL_COMPONENT_DURABILITY,
    PUSHER_DIRECTION,
    LINKINGTOOL_COORDS,
];

/// Descritor de um componente inteiro. Aceita qualquer largura inteira no NBT
/// (`Byte`, `Short`, `Int`, `Long`), como o codec `Codec.INT` do NeoForge.
pub struct IntComponent(pub &'static str);

impl Component for IntComponent {
    type Value = i32;

    fn id(&self) -> &str {
        self.0
    }

    fn decode(&self, value: &Tag) -> Option<Self::Value> {
        match value {
            Tag::Byte(value) => Some(i32::from(*value)),
            Tag::Short(value) => Some(i32::from(*value)),
            Tag::Int(value) => Some(*value),
            Tag::Long(value) => i32::try_from(*value).ok(),
            _ => None,
        }
    }

    fn encode(&self, value: Self::Value) -> Tag {
        Tag::Int(value)
    }
}

/// Descritor de um componente booleano (`Codec.BOOL`, guardado como `Byte`).
pub struct BoolComponent(pub &'static str);

impl Component for BoolComponent {
    type Value = bool;

    fn id(&self) -> &str {
        self.0
    }

    fn decode(&self, value: &Tag) -> Option<Self::Value> {
        match value {
            Tag::Byte(value) => Some(*value != 0),
            Tag::Short(value) => Some(*value != 0),
            Tag::Int(value) => Some(*value != 0),
            Tag::Long(value) => Some(*value != 0),
            _ => None,
        }
    }

    fn encode(&self, value: Self::Value) -> Tag {
        Tag::Byte(if value { 1 } else { 0 })
    }
}

/// Descritor de um componente de texto (`Codec.STRING`).
pub struct StringComponent(pub &'static str);

impl Component for StringComponent {
    type Value = String;

    fn id(&self) -> &str {
        self.0
    }

    fn decode(&self, value: &Tag) -> Option<Self::Value> {
        match value {
            Tag::String(value) => Some(value.to_string_lossy()),
            _ => None,
        }
    }

    fn encode(&self, value: Self::Value) -> Tag {
        Tag::String(value.as_str().into())
    }
}

/// Descritor de um componente de posicao (`BlockPos.CODEC`: `IntArray` de 3
/// elementos). Uma lista de 3 numeros tambem e aceita na leitura.
pub struct IntArrayComponent(pub &'static str);

impl Component for IntArrayComponent {
    type Value = [i32; 3];

    fn id(&self) -> &str {
        self.0
    }

    fn decode(&self, value: &Tag) -> Option<Self::Value> {
        match value {
            Tag::IntArray(items) if items.len() == 3 => Some([items[0], items[1], items[2]]),
            Tag::List(items) if items.len() == 3 => {
                let mut out = [0; 3];
                for (index, tag) in items.iter().enumerate() {
                    out[index] = match tag {
                        Tag::Byte(value) => i32::from(*value),
                        Tag::Short(value) => i32::from(*value),
                        Tag::Int(value) => *value,
                        Tag::Long(value) => i32::try_from(*value).ok()?,
                        _ => return None,
                    };
                }
                Some(out)
            }
            _ => None,
        }
    }

    fn encode(&self, value: Self::Value) -> Tag {
        Tag::IntArray(value.to_vec())
    }
}

/// Dimensao usada quando a ferramenta de ligacao nao tem dimensao gravada
/// (1.7.10: `LinkDim` ausente = 0 = overworld).
pub const DEFAULT_LINK_DIMENSION: &str = "minecraft:overworld";

/// Alvo da ferramenta de ligacao: bloco e dimensao (`minecraft:overworld`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkTarget {
    pub pos: [i32; 3],
    pub dimension: String,
}

fn int_value(tag: &Tag) -> Option<i32> {
    match tag {
        Tag::Byte(value) => Some(i32::from(*value)),
        Tag::Short(value) => Some(i32::from(*value)),
        Tag::Int(value) => Some(*value),
        Tag::Long(value) => i32::try_from(*value).ok(),
        _ => None,
    }
}

/// Descritor de `linkingtool_coords` (1.7.10: `BlockPosKey("LinkX", "LinkY",
/// "LinkZ", "LinkDim")`). Grava um `Compound` `{x, y, z, dimension}`; le
/// tambem o formato antigo `IntArray` `[x, y, z]` (dimensao overworld) e uma
/// `List` de 3 numeros.
pub struct LinkTargetComponent(pub &'static str);

impl Component for LinkTargetComponent {
    type Value = LinkTarget;

    fn id(&self) -> &str {
        self.0
    }

    fn decode(&self, value: &Tag) -> Option<Self::Value> {
        match value {
            Tag::Compound(compound) => {
                let pos = [
                    int_value(compound_get(compound, "x")?)?,
                    int_value(compound_get(compound, "y")?)?,
                    int_value(compound_get(compound, "z")?)?,
                ];
                let dimension = match compound_get(compound, "dimension") {
                    Some(Tag::String(name)) => name.to_string_lossy(),
                    Some(_) => return None,
                    None => DEFAULT_LINK_DIMENSION.to_string(),
                };
                Some(LinkTarget { pos, dimension })
            }
            Tag::IntArray(items) if items.len() == 3 => Some(LinkTarget {
                pos: [items[0], items[1], items[2]],
                dimension: DEFAULT_LINK_DIMENSION.to_string(),
            }),
            Tag::List(items) if items.len() == 3 => {
                let mut pos = [0; 3];
                for (index, tag) in items.iter().enumerate() {
                    pos[index] = int_value(tag)?;
                }
                Some(LinkTarget {
                    pos,
                    dimension: DEFAULT_LINK_DIMENSION.to_string(),
                })
            }
            _ => None,
        }
    }

    fn encode(&self, value: Self::Value) -> Tag {
        let mut compound = Compound::new();
        compound.insert("x".into(), Tag::Int(value.pos[0]));
        compound.insert("y".into(), Tag::Int(value.pos[1]));
        compound.insert("z".into(), Tag::Int(value.pos[2]));
        compound.insert("dimension".into(), Tag::String(value.dimension.as_str().into()));
        Tag::Compound(compound)
    }
}

/// Descritor de `minecraft:item_name` (o nome exibido da pilha, texto literal).
/// Nao e um componente do mod; serve para o LinkingTool gravar o nome.
pub const ITEM_NAME_COMPONENT: StringComponent = StringComponent("minecraft:item_name");

/// Descritor de `minecraft:enchantment_glint_override` (glint de encantado). Nao e um
/// componente do mod; o Java calcula `isFoil` pelo `ancestral_component_durability`, entao
/// o ancestral com durabilidade infinita grava `true` aqui para brilhar.
pub const ENCHANTMENT_GLINT_OVERRIDE_COMPONENT: BoolComponent =
    BoolComponent("minecraft:enchantment_glint_override");

pub const ANCESTRAL_COMPONENT_USES_COMPONENT: IntComponent =
    IntComponent(ANCESTRAL_COMPONENT_USES);
pub const ANCESTRAL_COMPONENT_DURABILITY_COMPONENT: BoolComponent =
    BoolComponent(ANCESTRAL_COMPONENT_DURABILITY);
pub const PUSHER_DIRECTION_COMPONENT: StringComponent = StringComponent(PUSHER_DIRECTION);
pub const LINKINGTOOL_COORDS_COMPONENT: LinkTargetComponent = LinkTargetComponent(LINKINGTOOL_COORDS);
