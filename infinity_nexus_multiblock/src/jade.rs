//! Compatibilidade Jade (NeoForge: `compat/jade/MultiblockJadePlugin`).
//!
//! O Horizon nao tem API de plugin Jade (nao existe `IWailaPlugin` /
//! `IServerDataProvider` / `IBlockComponentProvider`). O fallback implementado
//! aqui reproduz o conteudo do tooltip do Java por uma HUD layer nativa:
//!
//! - o "server data" do Jade (`formed`, `assembling`, `progress` quando
//!   montando) vai junto do update tag do BE controlador (`structure::update_tag`,
//!   hooks `block_entity_update_tag`), sem persistir essas chaves no NBT salvo;
//! - no cliente, a layer `infinity_nexus_multiblock:controller_assembly` le o
//!   NBT sincronizado do BE sob o crosshair e desenha as mesmas linhas
//!   (`jade.infinity_nexus_multiblock.{formed,unformed,building}`) com o
//!   tooltip nativo (`DrawContext::gui_tooltip`), ancorado no topo do bloco
//!   projetado na tela.
//!
//! Diferencas/discricao do Java: nao e um plugin Jade de verdade (sem icone de
//! cabecalho, lista de entidades/estrutura, config do plugin Jade nem tema do
//! Jade); o posicionamento e uma aproximacao pelo ponto projetado do bloco. O
//! dado de progresso e sincronizado pelo update tag a cada mudanca visivel
//! (percentual/barra) e no fim da montagem, enquanto o Java consulta o
//! `ControllerDataProvider` ao vivo a cada tooltip. Em cliente remoto (dedicated
//! server) o update tag sempre traz `assembling`; o fallback de ler o mapa
//! global de montagem (`assembly::is_assembling`/`progress`) so funciona
//! singleplayer/in-process.

use mod_api::text::{Text, TextStyle};
use mod_api::{
    BlockMetadata, ClientHost, Compound, CrosshairTarget, DrawContext, GuiLayer,
    GuiLayerDrawEvent, GuiLayerPlacement, HostBlockStates, RegisterGuiLayersEvent, Tag,
};

use infinity_nexus_core::utils::{compound_get, compound_remove, tag_as_bool};

use crate::content;

/// `MultiblockJadePlugin.DATA_UID`: id do provedor de dados do servidor.
pub const DATA_UID: &str = "infinity_nexus_multiblock:controller_assembly_data";
/// `MultiblockJadePlugin.COMPONENT_UID`: id do provedor do componente cliente.
pub const COMPONENT_UID: &str = "infinity_nexus_multiblock:controller_assembly";
/// `MultiblockJadePlugin.BAR_SLOTS`: largura da barra de progresso em slots.
pub const BAR_SLOTS: i32 = 12;
/// Id da HUD layer nativa que desenha o tooltip do controlador.
pub const LAYER_ID: &str = "infinity_nexus_multiblock:controller_assembly";

/// Chaves do "server data" do Jade, tambem usadas no update tag do BE.
pub const KEY_FORMED: &str = "formed";
pub const KEY_ASSEMBLING: &str = "assembling";
pub const KEY_PROGRESS: &str = "progress";

pub const FORMED_KEY: &str = "jade.infinity_nexus_multiblock.formed";
pub const UNFORMED_KEY: &str = "jade.infinity_nexus_multiblock.unformed";
pub const BUILDING_KEY: &str = "jade.infinity_nexus_multiblock.building";
pub const FORMED_FALLBACK: &str = "Formed";
pub const UNFORMED_FALLBACK: &str = "Unformed";
pub const BUILDING_FALLBACK: &str = "Building [%s%s]%s%%";

/// Dados que o `ControllerDataProvider` do Java anexa ao tooltip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JadeStatus {
    pub formed: bool,
    pub assembling: bool,
    pub progress: f32,
}

impl JadeStatus {
    /// `ControllerStatusProvider.appendTooltip`.
    pub fn line(&self) -> Text {
        if self.assembling {
            return building_line(self.progress);
        }
        let (key, fallback, color) = if self.formed {
            (FORMED_KEY, FORMED_FALLBACK, "green")
        } else {
            (UNFORMED_KEY, UNFORMED_FALLBACK, "gray")
        };
        Text::translate_with_fallback(key, fallback, Vec::new()).with_style(color_style(color))
    }
}

fn color_style(color: &str) -> TextStyle {
    let mut style = TextStyle::default();
    style.color = Some(color.to_string());
    style
}

/// `ControllerStatusProvider.appendTooltip`:
/// `if (!data.contains("assembling")) return;`.
///
/// `formed`/`assembling` usam `getBooleanOr(..., false)`; `progress` usa
/// `getFloatOr("progress", 0.0F)` (apenas `Tag::Float`, senao 0.0).
pub fn status_from_data(data: &Compound) -> Option<JadeStatus> {
    if compound_get(data, KEY_ASSEMBLING).is_none() {
        return None;
    }
    let formed = compound_get(data, KEY_FORMED)
        .and_then(tag_as_bool)
        .unwrap_or(false);
    let assembling = compound_get(data, KEY_ASSEMBLING)
        .and_then(tag_as_bool)
        .unwrap_or(false);
    let progress = if assembling {
        match compound_get(data, KEY_PROGRESS) {
            Some(Tag::Float(bits)) => f32::from_bits(*bits),
            _ => 0.0,
        }
    } else {
        0.0
    };
    Some(JadeStatus {
        formed,
        assembling,
        progress,
    })
}

/// Leitura do cliente: usa o update tag quando presente e, se o NBT nao tem
/// `assembling` (BE legado/sem update tag), cai no mapa global de montagem do
/// processo (singleplayer/in-process; documentado no modulo).
pub fn client_status(data: &Compound, dimension: &str, pos: [i32; 3]) -> Option<JadeStatus> {
    if compound_get(data, KEY_ASSEMBLING).is_some() {
        return status_from_data(data);
    }
    let assembling = crate::assembly::is_assembling(dimension, pos);
    let progress = if assembling {
        crate::assembly::progress(dimension, pos)
    } else {
        0.0
    };
    Some(JadeStatus {
        formed: crate::state::formed(data),
        assembling,
        progress,
    })
}

/// `Math.round(float)` do Java: `floor(value + 0.5)` com cast saturante
/// (`NaN -> 0`, `+inf -> i32::MAX`, `-inf -> i32::MIN`).
fn java_round_f32(value: f32) -> i32 {
    (value + 0.5).floor() as i32
}

/// `(percentual, slots preenchidos)` de `ControllerStatusProvider.building`:
/// `Math.clamp(progress, 0, 1)` (NaN continua NaN), `round(clamped * 100)` e
/// `round(clamped * 12)`.
pub fn progress_bar(progress: f32) -> (i32, i32) {
    let clamped = progress.clamp(0.0, 1.0);
    let percent = java_round_f32(clamped * 100.0);
    let filled = java_round_f32(clamped * BAR_SLOTS as f32);
    (percent, filled)
}

/// Marca usada para decidir quando reenviar o update tag durante a montagem:
/// muda quando o percentual ou a barra exibidos mudam.
pub fn progress_marker(progress: f32) -> (i32, i32) {
    progress_bar(progress)
}

/// `ControllerStatusProvider.building(float progress)`.
pub fn building_line(progress: f32) -> Text {
    let (percent, filled) = progress_bar(progress);
    let filled = filled.clamp(0, BAR_SLOTS) as usize;
    let empty = (BAR_SLOTS as usize) - filled;
    Text::translate_with_fallback(
        BUILDING_KEY,
        BUILDING_FALLBACK,
        vec![
            Text::literal("||".repeat(filled)),
            Text::literal("=".repeat(empty)),
            Text::literal(percent.to_string()),
        ],
    )
    .with_style(color_style("yellow"))
}

/// Escreve as chaves do "server data" do Jade no update tag (nao no NBT
/// persistido): `formed`/`assembling` sempre; `progress` so quando montando
/// (removido quando nao monta, para nao vazar progresso antigo).
pub fn write_status(
    tag: &mut Compound,
    formed: bool,
    assembling: bool,
    progress: Option<f32>,
) {
    tag.insert(KEY_FORMED.into(), Tag::Byte(if formed { 1 } else { 0 }));
    tag.insert(
        KEY_ASSEMBLING.into(),
        Tag::Byte(if assembling { 1 } else { 0 }),
    );
    if assembling {
        let progress = progress.unwrap_or(0.0);
        tag.insert(KEY_PROGRESS.into(), Tag::Float(progress.to_bits()));
    } else {
        compound_remove(tag, KEY_PROGRESS);
    }
}

/// `MultiblockJadePlugin.registerClient`: registra a HUD layer nativa.
pub fn register_layers(event: &mut RegisterGuiLayersEvent<'_>) {
    if event.layers.iter().any(|layer| layer.id == LAYER_ID) {
        return;
    }
    event.layers.push(GuiLayer {
        id: LAYER_ID.to_string(),
        placement: GuiLayerPlacement::AboveAll,
    });
}

/// Hook `gui_layer_draw`: desenha so a layer deste mod.
pub fn on_gui_layer_draw(host: &dyn ClientHost, event: &mut GuiLayerDrawEvent<'_>) {
    if event.layer != LAYER_ID {
        return;
    }
    draw(host, event.draw);
}

/// Se o `BlockState` sob o crosshair e' o bloco controlador.
fn state_is_controller(host: &dyn ClientHost, state: mod_api::BlockState) -> bool {
    host.block_states()
        .name(state.block())
        .map(|name| name == content::CONTROLLER)
        .unwrap_or(false)
}

/// Desenha o tooltip do controlador sob o crosshair, se aplicavel.
pub fn draw(host: &dyn ClientHost, draw: &mut dyn DrawContext) {
    draw_with(host, draw, |state| state_is_controller(host, state));
}

/// Nucleo testavel de `draw`: recebe a validacao do bloco alvo.
fn draw_with(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    is_controller: impl FnOnce(mod_api::BlockState) -> bool,
) {
    // Com uma tela aberta o Jade nao mostra o tooltip do mundo.
    if host.current_screen().is_some() {
        return;
    }
    let Some(CrosshairTarget::Block { pos, state, .. }) = host.crosshair_target() else {
        return;
    };
    if !is_controller(state) {
        return;
    }
    let target = [pos.x, pos.y, pos.z];
    let dimension = host.dimension();
    let Some(level) = host.level(dimension) else {
        return;
    };
    let Some(data) = crate::controller::data_at(host, level, target) else {
        return;
    };
    let Some(status) = client_status(&data, dimension, target) else {
        return;
    };
    let Some(ndc) = host.project([
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 1.0,
        f64::from(pos.z) + 0.5,
    ]) else {
        return;
    };
    let size = draw.size();
    let at = [
        (ndc[0] + 1.0) / 2.0 * size[0],
        (1.0 - ndc[1]) / 2.0 * size[1],
    ];
    let _ = draw.gui_tooltip(&[status.line()], at);
}

/// Texto renderizado de um `Text` de traducao usando o template e os argumentos
/// literais (para testes de paridade do building, que tem `%%`).
#[cfg(test)]
fn rendered_translation(text: &Text) -> Option<(String, String, Vec<String>, TextStyle)> {
    use mod_api::text::TextContent;

    match &text.content {
        TextContent::Translatable {
            key,
            fallback,
            arguments,
        } => {
            let rendered_args = arguments
                .iter()
                .map(|argument| match &argument.content {
                    TextContent::Literal(value) => value.clone(),
                    _ => String::new(),
                })
                .collect::<Vec<_>>();
            let template = fallback.as_deref().unwrap_or(key);
            Some((
                key.clone(),
                crate::screen::fill_placeholders(template, &rendered_args),
                rendered_args,
                text.style.clone(),
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::RefCell;

    use horizon_mod_runtime::block_definitions::BlockDefinition;
    use mod_api::prelude::{
        BlockEntitiesBackend, BlockEntitiesHost, BlockStatesBackend, ConfigHost, EntitiesHost,
    };
    use mod_api::testing::FakeHost;
    use mod_api::{
        Backend, BlockEntityRef, BlockEntityTypeKey, BlockHit, BlockKey, BlockPos, BlockStateError,
        ClientHost, Host, LevelRef, ScreenIdentity, TextFormError,
    };

    fn state_from_data(formed: Option<bool>, assembling: Option<bool>, progress: Option<f32>) -> Compound {
        let mut data = Compound::new();
        if let Some(formed) = formed {
            data.insert(KEY_FORMED.into(), Tag::Byte(if formed { 1 } else { 0 }));
        }
        if let Some(assembling) = assembling {
            data.insert(KEY_ASSEMBLING.into(), Tag::Byte(if assembling { 1 } else { 0 }));
        }
        if let Some(progress) = progress {
            data.insert(KEY_PROGRESS.into(), Tag::Float(progress.to_bits()));
        }
        data
    }

    #[test]
    fn status_requires_assembling_and_reads_java_defaults() {
        assert_eq!(status_from_data(&Compound::new()), None);
        assert_eq!(status_from_data(&state_from_data(Some(true), None, Some(0.5))), None);

        let status = status_from_data(&state_from_data(Some(true), Some(false), Some(0.75)))
            .expect("assembling key present");
        assert_eq!(
            status,
            JadeStatus {
                formed: true,
                assembling: false,
                progress: 0.0
            }
        );

        let status = status_from_data(&state_from_data(None, Some(true), None))
            .expect("assembling true");
        assert_eq!(
            status,
            JadeStatus {
                formed: false,
                assembling: true,
                progress: 0.0
            }
        );

        // Chaves com tipos errados usam o default (`getBooleanOr`/`getFloatOr`).
        let mut wrong = Compound::new();
        wrong.insert(KEY_FORMED.into(), Tag::String("true".into()));
        wrong.insert(KEY_ASSEMBLING.into(), Tag::String("yes".into()));
        wrong.insert(KEY_PROGRESS.into(), Tag::Int(1));
        let status = status_from_data(&wrong).expect("assembling key present");
        assert_eq!(
            status,
            JadeStatus {
                formed: false,
                assembling: false,
                progress: 0.0
            }
        );

        let mut float_wrong_type = Compound::new();
        float_wrong_type.insert(KEY_ASSEMBLING.into(), Tag::Byte(1));
        float_wrong_type.insert(KEY_PROGRESS.into(), Tag::Double(0.5f64.to_bits()));
        let status = status_from_data(&float_wrong_type).expect("assembling true");
        assert_eq!(status.progress, 0.0);

        let mut float_ok = Compound::new();
        float_ok.insert(KEY_FORMED.into(), Tag::Int(1));
        float_ok.insert(KEY_ASSEMBLING.into(), Tag::Byte(2));
        float_ok.insert(KEY_PROGRESS.into(), Tag::Float(0.25f32.to_bits()));
        let status = status_from_data(&float_ok).expect("assembling true");
        assert_eq!(
            status,
            JadeStatus {
                formed: true,
                assembling: true,
                progress: 0.25
            }
        );
    }

    #[test]
    fn building_line_matches_java_bar_rounding_and_colors() {
        let check = |progress: f32, expected: &str, filled: &str, empty: &str, percent: &str| {
            let text = building_line(progress);
            let (key, rendered, args, style) =
                rendered_translation(&text).expect("translatable building line");
            assert_eq!(key, BUILDING_KEY);
            assert_eq!(rendered, expected);
            assert_eq!(args, vec![filled.to_string(), empty.to_string(), percent.to_string()]);
            assert_eq!(style.color.as_deref(), Some("yellow"));
        };

        check(0.0, "Building [============]0%", "", "============", "0");
        check(
            0.5,
            "Building [||||||||||||======]50%",
            "||||||||||||",
            "======",
            "50",
        );
        check(
            1.0,
            "Building [||||||||||||||||||||||||]100%",
            "||||||||||||||||||||||||",
            "",
            "100",
        );
        // Math.clamp
        check(
            2.0,
            "Building [||||||||||||||||||||||||]100%",
            "||||||||||||||||||||||||",
            "",
            "100",
        );
        check(-1.0, "Building [============]0%", "", "============", "0");
        // NaN: clamp devolve NaN, Math.round(NaN) = 0.
        check(f32::NAN, "Building [============]0%", "", "============", "0");
        // Arredondamento: 0.004 -> 0%; 0.006 -> 1% e 0 slots; 0.045 -> 5% e 1 slot.
        check(0.004, "Building [============]0%", "", "============", "0");
        check(0.006, "Building [============]1%", "", "============", "1");
        check(
            0.045,
            "Building [||===========]5%",
            "||",
            "===========",
            "5",
        );
        // Meio para cima: 0.5 slot = 0.041666.. -> 1 slot (6/12 = 0.5).
        assert_eq!(progress_bar(0.5), (50, 6));
        assert_eq!(progress_bar(0.5 / BAR_SLOTS as f32), (4, 1));
        assert_eq!(progress_bar(f32::INFINITY), (100, 12));
        assert_eq!(progress_bar(f32::NEG_INFINITY), (0, 0));
        assert_eq!(progress_bar(f32::NAN), (0, 0));
    }

    #[test]
    fn status_line_uses_formed_unformed_keys_and_formatting_colors() {
        let formed = JadeStatus {
            formed: true,
            assembling: false,
            progress: 0.0,
        };
        let text = formed.line();
        let (key, rendered, args, style) = rendered_translation(&text).expect("translatable formed");
        assert_eq!(key, FORMED_KEY);
        assert_eq!(rendered, "Formed");
        assert!(args.is_empty());
        assert_eq!(style.color.as_deref(), Some("green"));

        let unformed = JadeStatus {
            formed: false,
            assembling: false,
            progress: 0.0,
        };
        let text = unformed.line();
        let (key, rendered, args, style) =
            rendered_translation(&text).expect("translatable unformed");
        assert_eq!(key, UNFORMED_KEY);
        assert_eq!(rendered, "Unformed");
        assert!(args.is_empty());
        assert_eq!(style.color.as_deref(), Some("gray"));

        let assembling = JadeStatus {
            formed: true,
            assembling: true,
            progress: 0.25,
        };
        let (key, rendered, _, style) =
            rendered_translation(&assembling.line()).expect("translatable building");
        assert_eq!(key, BUILDING_KEY);
        assert_eq!(rendered, "Building [||||||=========]25%");
        assert_eq!(style.color.as_deref(), Some("yellow"));
    }

    #[test]
    fn register_layers_adds_the_controller_layer_once() {
        let mut layers = Vec::new();
        register_layers(&mut RegisterGuiLayersEvent { layers: &mut layers });
        assert_eq!(
            layers,
            vec![GuiLayer {
                id: LAYER_ID.to_string(),
                placement: GuiLayerPlacement::AboveAll,
            }]
        );
        register_layers(&mut RegisterGuiLayersEvent { layers: &mut layers });
        assert_eq!(layers.len(), 1);
    }

    #[test]
    fn write_status_sets_and_removes_progress_without_touching_other_keys() {
        let mut tag = Compound::new();
        tag.insert("Formed".into(), Tag::Byte(1));

        write_status(&mut tag, true, false, Some(0.5));
        assert_eq!(compound_get(&tag, KEY_FORMED), Some(&Tag::Byte(1)));
        assert_eq!(compound_get(&tag, KEY_ASSEMBLING), Some(&Tag::Byte(0)));
        assert!(compound_get(&tag, KEY_PROGRESS).is_none());
        assert_eq!(compound_get(&tag, "Formed"), Some(&Tag::Byte(1)));

        write_status(&mut tag, false, true, Some(0.5));
        assert_eq!(compound_get(&tag, KEY_FORMED), Some(&Tag::Byte(0)));
        assert_eq!(compound_get(&tag, KEY_ASSEMBLING), Some(&Tag::Byte(1)));
        assert_eq!(
            compound_get(&tag, KEY_PROGRESS),
            Some(&Tag::Float(0.5f32.to_bits()))
        );
        let status = status_from_data(&tag).expect("status");
        assert_eq!(
            status,
            JadeStatus {
                formed: false,
                assembling: true,
                progress: 0.5
            }
        );

        write_status(&mut tag, false, false, None);
        assert!(compound_get(&tag, KEY_PROGRESS).is_none());
        assert_eq!(compound_get(&tag, KEY_ASSEMBLING), Some(&Tag::Byte(0)));
    }

    #[test]
    fn client_status_falls_back_to_global_assembly_when_key_is_missing() {
        // Sem `assembling` no NBT: fallback in-process (singleplayer); sem job
        // global ativo a montagem e' falsa e `formed` vem do NBT.
        let mut data = Compound::new();
        crate::state::set_formed(&mut data, true);
        let status = client_status(&data, "minecraft:overworld", [999_001, 64, 999_001])
            .expect("fallback status");
        assert_eq!(
            status,
            JadeStatus {
                formed: true,
                assembling: false,
                progress: 0.0
            }
        );
        // Com a chave presente o parse e' estritamente o do Java.
        let strict = state_from_data(Some(true), Some(false), None);
        assert_eq!(
            client_status(&strict, "minecraft:overworld", [999_001, 64, 999_001]),
            Some(JadeStatus {
                formed: true,
                assembling: false,
                progress: 0.0
            })
        );
    }

    // -----------------------------------------------------------------------
    // HUD draw com ClientHost de teste
    // -----------------------------------------------------------------------

    fn test_block_state() -> mod_api::BlockState {
        let mut input = mod_api::__private::parts_installation::InstalledInput::default();
        input
            .registry_keys
            .blocks
            .request("infinity_nexus_multiblock", "infinity_nexus_multiblock:jade_test_controller")
            .expect("request test block");
        mod_api::__private::parts_installation::install(input);
        let definition = |_: &str| {
            BlockDefinition::new(&[&Default::default()], 0)
                .map_err(|error| format!("{error:?}"))
        };
        mod_api::__private::resolve_block_keys(["infinity_nexus_multiblock:jade_test_controller"], definition)
            .expect("resolve test block");
        let key =
            mod_api::__private::block_key("infinity_nexus_multiblock:jade_test_controller")
                .expect("test block key");
        mod_api::BlockStateRecord::new(key, 0).into()
    }

    struct TestHost {
        inner: FakeHost,
        block_name: &'static str,
        target: Option<CrosshairTarget>,
        projection: Option<[f32; 3]>,
        screen: Option<ScreenIdentity>,
    }

    impl TestHost {
        fn controller(state: mod_api::BlockState, pos: [i32; 3], nbt: Compound) -> Self {
            let mut inner = FakeHost::new();
            inner.level.set_block(pos, content::CONTROLLER);
            inner.level.block_entity(pos).of_type(content::CONTROLLER_ENTITY);
            inner.level.block_entity(pos).data = nbt;
            Self {
                inner,
                block_name: content::CONTROLLER,
                target: Some(CrosshairTarget::Block {
                    pos: BlockPos::new(pos[0], pos[1], pos[2]),
                    state,
                    hit: BlockHit::new(
                        [f64::from(pos[0]) + 0.5, f64::from(pos[1]) + 1.0, f64::from(pos[2]) + 0.5],
                        [0, 1, 0],
                        false,
                    ),
                }),
                projection: Some([0.0, 0.5, 0.5]),
                screen: None,
            }
        }
    }

    impl Host for TestHost {
        fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
            Some(mod_api::__private::backend_ref(self))
        }
    }

    impl ClientHost for TestHost {}

    impl Backend for TestHost {}

    mod_api::impl_host_areas!(TestHost, except(block_entities, config, entities));
    mod_api::impl_client_host_areas!(TestHost, except(client_view, screens));
    mod_api::impl_backend_areas!(TestHost, except(block_entities, block_states));

    impl ConfigHost for TestHost {
        fn dimension(&self) -> &'static str {
            "minecraft:overworld"
        }
    }

    impl EntitiesHost for TestHost {
        fn level(&self, dimension: &str) -> Option<LevelRef> {
            (dimension == ConfigHost::dimension(self)).then(|| self.inner.level.level())
        }
    }

    impl BlockEntitiesHost for TestHost {
        fn block_entity(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockEntityRef> {
            BlockEntitiesHost::block_entity(&self.inner, level, pos)
        }
    }

    impl BlockEntitiesBackend for TestHost {
        fn block_entity_kind(&self, entity: BlockEntityRef) -> Option<BlockEntityTypeKey> {
            BlockEntitiesBackend::block_entity_kind(&self.inner, entity)
        }

        fn block_entity_data(&self, entity: BlockEntityRef) -> Option<Compound> {
            BlockEntitiesBackend::block_entity_data(&self.inner, entity)
        }
    }

    impl BlockStatesBackend for TestHost {
        fn block_metadata_name(&self, _block: BlockKey) -> Result<&str, BlockStateError> {
            Ok(self.block_name)
        }
    }

    impl mod_api::prelude::ClientViewClientHost for TestHost {
        fn crosshair_target(&self) -> Option<CrosshairTarget> {
            self.target.clone()
        }

        fn project(&self, _at: [f64; 3]) -> Option<[f32; 3]> {
            self.projection
        }
    }

    impl mod_api::prelude::ScreensClientHost for TestHost {
        fn current_screen(&self) -> Option<ScreenIdentity> {
            self.screen.clone()
        }
    }

    struct RecordingDraw {
        size: [f32; 2],
        calls: RefCell<Vec<([f32; 2], Vec<Text>)>>,
    }

    impl RecordingDraw {
        fn new(size: [f32; 2]) -> Self {
            Self {
                size,
                calls: RefCell::new(Vec::new()),
            }
        }
    }

    impl DrawContext for RecordingDraw {
        fn size(&self) -> [f32; 2] {
            self.size
        }

        fn gui_tooltip(&mut self, lines: &[Text], at: [f32; 2]) -> Result<(), TextFormError> {
            self.calls.borrow_mut().push((at, lines.to_vec()));
            Ok(())
        }
    }

    #[test]
    fn draw_renders_controller_tooltip_at_projected_block_top() {
        let state = test_block_state();
        let pos = [10, 64, -3];
        let mut host = TestHost::controller(
            state,
            pos,
            state_from_data(Some(true), Some(true), Some(0.5)),
        );
        host.projection = Some([0.0, 0.5, 0.5]);
        let mut draw = RecordingDraw::new([320.0, 240.0]);

        on_gui_layer_draw_for_test(&host, &mut draw, LAYER_ID);

        let calls = draw.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, [160.0, 60.0]);
        assert_eq!(calls[0].1.len(), 1);
        let (key, rendered, _, style) =
            rendered_translation(&calls[0].1[0]).expect("translatable building");
        assert_eq!(key, BUILDING_KEY);
        assert_eq!(rendered, "Building [||||||||||||======]50%");
        assert_eq!(style.color.as_deref(), Some("yellow"));
    }

    #[test]
    fn draw_shows_formed_and_unformed_status_through_layers() {
        let state = test_block_state();
        let pos = [4, 70, 8];
        let host = TestHost::controller(
            state,
            pos,
            state_from_data(Some(true), Some(false), None),
        );
        let mut draw = RecordingDraw::new([200.0, 100.0]);
        draw_through_layer(&host, &mut draw, LAYER_ID);
        {
            let calls = draw.calls.borrow();
            let (_, rendered, _, style) =
                rendered_translation(&calls[0].1[0]).expect("formed line");
            assert_eq!(rendered, "Formed");
            assert_eq!(style.color.as_deref(), Some("green"));
        }

        let host = TestHost::controller(
            test_block_state(),
            pos,
            state_from_data(Some(false), Some(false), None),
        );
        let mut draw = RecordingDraw::new([200.0, 100.0]);
        draw_through_layer(&host, &mut draw, LAYER_ID);
        let calls = draw.calls.borrow();
        let (_, rendered, _, style) =
            rendered_translation(&calls[0].1[0]).expect("unformed line");
        assert_eq!(rendered, "Unformed");
        assert_eq!(style.color.as_deref(), Some("gray"));
    }

    #[test]
    fn draw_ignores_other_layers_wrong_block_missing_be_screen_and_projection() {
        let state = test_block_state();
        let pos = [1, 2, 3];

        // Outro id de layer.
        let host = TestHost::controller(
            state,
            pos,
            state_from_data(Some(true), Some(false), None),
        );
        let mut draw = RecordingDraw::new([320.0, 240.0]);
        on_gui_layer_draw_with(&host, &mut draw, "minecraft:hotbar");
        assert!(draw.calls.borrow().is_empty());

        // Bloco que nao e' o controlador.
        let mut other = TestHost::controller(
            state,
            pos,
            state_from_data(Some(true), Some(false), None),
        );
        other.block_name = "minecraft:stone";
        let mut draw = RecordingDraw::new([320.0, 240.0]);
        on_gui_layer_draw_with(&other, &mut draw, LAYER_ID);
        assert!(draw.calls.borrow().is_empty());

        // Sem block entity no alvo.
        let mut no_be = TestHost::controller(
            state,
            pos,
            state_from_data(Some(true), Some(false), None),
        );
        no_be.inner.level.remove_block_entity(pos);
        let mut draw = RecordingDraw::new([320.0, 240.0]);
        on_gui_layer_draw_with(&no_be, &mut draw, LAYER_ID);
        assert!(draw.calls.borrow().is_empty());

        // Tela aberta suprime.
        let mut screen_open = TestHost::controller(
            state,
            pos,
            state_from_data(Some(true), Some(false), None),
        );
        screen_open.screen = Some(ScreenIdentity {
            id: "inventory".to_string(),
            menu: None,
        });
        let mut draw = RecordingDraw::new([320.0, 240.0]);
        on_gui_layer_draw_with(&screen_open, &mut draw, LAYER_ID);
        assert!(draw.calls.borrow().is_empty());

        // Atras da camera / sem projecao.
        let mut behind = TestHost::controller(
            state,
            pos,
            state_from_data(Some(true), Some(false), None),
        );
        behind.projection = None;
        let mut draw = RecordingDraw::new([320.0, 240.0]);
        on_gui_layer_draw_with(&behind, &mut draw, LAYER_ID);
        assert!(draw.calls.borrow().is_empty());

        // Crosshair sem bloco.
        let mut no_target = TestHost::controller(
            state,
            pos,
            state_from_data(Some(true), Some(false), None),
        );
        no_target.target = None;
        let mut draw = RecordingDraw::new([320.0, 240.0]);
        on_gui_layer_draw_with(&no_target, &mut draw, LAYER_ID);
        assert!(draw.calls.borrow().is_empty());
    }

    fn draw_through_layer(host: &TestHost, draw: &mut RecordingDraw, layer: &str) {
        let mut event = GuiLayerDrawEvent { layer, draw };
        on_gui_layer_draw(host, &mut event);
    }

    fn on_gui_layer_draw_with(host: &TestHost, draw: &mut RecordingDraw, layer: &str) {
        draw_through_layer(host, draw, layer);
    }

    fn on_gui_layer_draw_for_test(host: &TestHost, draw: &mut RecordingDraw, layer: &str) {
        draw_through_layer(host, draw, layer);
    }
}
