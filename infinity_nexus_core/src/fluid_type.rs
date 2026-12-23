//! `fluid\BaseFluidType` (NeoForge `FluidType` + `IClientFluidTypeExtensions`).
//!
//! No Horizon um fluido nao e registrado por uma classe: `Registrar::declare_world_fluid` declara
//! a simulacao ([`mod_api::WorldFluid`]), o arquivo `data/<id>/horizon/fluid/<nome>.json` declara a
//! aparencia (`sprite`, `tint`, `light_level`, `bucket_item`, `world`) e o hook
//! `register_fluid_models` (cliente) declara os sprites de fluxo/overlay ([`mod_api::FluidModel`]).
//!
//! [`BaseFluidType`] guarda os mesmos campos do Java e gera essas pecas:
//! - [`BaseFluidType::fluid_json`] -> conteudo de `data/<id>/horizon/fluid/<nome>.json` (sem
//!   `world`: use [`mod_api::WorldFluid`] para isso);
//! - [`BaseFluidType::fluid_model`] -> item de `register_fluid_models` (ainda/fluindo/overlay);
//! - [`BaseFluidType::look`] -> [`mod_api::FluidLook`] (`sprite` ainda, `tint` e luz) para tanques
//!   e `ClientRenderClientHost::fluid_look`.
//!
//! Limitacoes: `modifyFogColor` (`fogColor`) e `modifyFogRender` (`fogData.skyEnd = 0.1f`) nao tem
//! API no Horizon (`FluidLook` so carrega sprite, tint e luz); `fog_start`/`fog_end` ficam
//! guardados para leitura. `getStillTexture`/`getFlowingTexture`/`getOverlayTexture`/`getTintColor`
//! sao os getters. `FluidType.Properties` (luz, empurrar, nadar, afogar, extinguir, hidratar,
//! barco, densidade, viscosidade, temperatura, conversao em fonte, ...) vira `light_level` no JSON
//! e `WorldFluid` (ver [`mod_api::WorldFluid`]); os demais nao existem no Horizon.

use mod_api::{FluidLook, FluidModel, Identifier};

/// `fogStart` padrao do construtor de 5 argumentos do Java.
pub const DEFAULT_FOG_START: f32 = 1.0;
/// `fogEnd` padrao do construtor de 5 argumentos do Java.
pub const DEFAULT_FOG_END: f32 = 6.0;

/// Implementacao base de `FluidType` com texturas ainda/fluindo/overlay, cor de tint, cor de nevoa
/// e inicio/fim da nevoa.
#[derive(Clone, Debug, PartialEq)]
pub struct BaseFluidType {
    still_texture: Identifier,
    flowing_texture: Identifier,
    overlay_texture: Identifier,
    tint_color: i32,
    fog_color: [f32; 4],
    fog_start: f32,
    fog_end: f32,
}

impl BaseFluidType {
    /// Construtor de 5 argumentos do Java (`fogStart = 1.0`, `fogEnd = 6.0`).
    pub fn new(
        still_texture: Identifier,
        flowing_texture: Identifier,
        overlay_texture: Identifier,
        tint_color: i32,
        fog_color: [f32; 4],
    ) -> Self {
        Self::with_fog_range(
            still_texture,
            flowing_texture,
            overlay_texture,
            tint_color,
            fog_color,
            DEFAULT_FOG_START,
            DEFAULT_FOG_END,
        )
    }

    /// Construtor de 8 argumentos do Java (`fogStart`, `fogEnd` explicitos).
    #[allow(clippy::too_many_arguments)]
    pub fn with_fog_range(
        still_texture: Identifier,
        flowing_texture: Identifier,
        overlay_texture: Identifier,
        tint_color: i32,
        fog_color: [f32; 4],
        fog_start: f32,
        fog_end: f32,
    ) -> Self {
        Self {
            still_texture,
            flowing_texture,
            overlay_texture,
            tint_color,
            fog_color,
            fog_start,
            fog_end,
        }
    }

    /// `getStillTexture` / `getStillTexture` das extensoes de cliente.
    pub fn still_texture(&self) -> &Identifier {
        &self.still_texture
    }

    /// `getFlowingTexture`.
    pub fn flowing_texture(&self) -> &Identifier {
        &self.flowing_texture
    }

    /// `getOverlayTexture` / `getRenderOverlayTexture`.
    pub fn overlay_texture(&self) -> &Identifier {
        &self.overlay_texture
    }

    /// `getTintColor` (ARGB, como `int` do Java).
    pub fn tint_color(&self) -> i32 {
        self.tint_color
    }

    /// `getTintColor` sem sinal (`0xAARRGGBB`), como o Horizon usa.
    pub fn tint_argb(&self) -> u32 {
        self.tint_color as u32
    }

    /// `fogColor` (`Vector4f` do Java).
    pub fn fog_color(&self) -> [f32; 4] {
        self.fog_color
    }

    /// `fogStart`.
    pub fn fog_start(&self) -> f32 {
        self.fog_start
    }

    /// `fogEnd`.
    pub fn fog_end(&self) -> f32 {
        self.fog_end
    }

    /// `IClientFluidTypeExtensions.getStillTexture`/`getTintColor` como [`FluidLook`].
    ///
    /// `light_level` e 0..=15 (o `FluidType.getLightLevel`); o sprite vai como chave do atlas
    /// (`minecraft:` removido, namespace do mod mantido, como `FluidLook` documenta).
    pub fn look(&self, light_level: u8) -> FluidLook {
        FluidLook::new(
            atlas_key(&self.still_texture),
            self.tint_argb(),
            light_level,
        )
    }

    /// Item de `Hooks::register_fluid_models` para o fluido `fluid` (id canonico, ex.
    /// `"meumod:oleo"`): sprites ainda, fluindo e overlay.
    pub fn fluid_model(&self, fluid: &str) -> FluidModel {
        let mut model = FluidModel::default();
        model.fluid = fluid.to_owned();
        model.still = Some(atlas_key(&self.still_texture));
        model.flowing = Some(atlas_key(&self.flowing_texture));
        model.overlay = Some(atlas_key(&self.overlay_texture));
        model
    }

    /// Conteudo de `data/<id>/horizon/fluid/<nome>.json` (sem `world`): `sprite` (textura ainda,
    /// `namespace:path`), `tint` (`0xAARRGGBB`) e `light_level` (limitado a 15).
    pub fn fluid_json(&self, light_level: u8) -> String {
        format!(
            "{{\"sprite\":\"{}\",\"tint\":{},\"light_level\":{}}}",
            self.still_texture,
            self.tint_argb(),
            light_level.min(15)
        )
    }
}

/// Chave de sprite do atlas de blocos: `minecraft:` removido, outros namespaces mantidos.
fn atlas_key(id: &Identifier) -> String {
    if id.namespace() == "minecraft" {
        id.path().to_owned()
    } else {
        id.to_string()
    }
}
