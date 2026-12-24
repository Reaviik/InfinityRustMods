# Paridade: `infinity_nexus_cables` (Rust/Horizon) x Java (NeoForge 26.1.2)

- **Rust/Horizon:** `C:\Users\Reavi\OneDrive\Área de Trabalho\MCR\infinity_nexus_cables` (mod wasm `infinity_nexus_cables`, API 0.2, dependencia `infinity_nexus_core`)
- **Java (referencia):** `D:\desktop\Neoforge-Infinity-Nexus-Cable-26.1.2\src\main\java\com\Infinity\Nexus\Cables`
- **Escopo:** comparacao funcional do mod. **A parte de metricas do Java foi ignorada de proposito** (ver secao 10).
- **Atualizado em:** 23/12/2026

## Legenda

| Simbolo | Significado |
| --- | --- |
| OK | Portado com comportamento equivalente |
| PARCIAL | Existe, mas com diferenca de implementacao/comportamento ou aproximacao |
| AUSENTE | Nao portado |
| N/A | Nao se aplica a plataforma Horizon (ou nao exposto pela API) |
| EXTRA | Adaptacao/adicional exclusivo do port Rust |

## Resumo rapido

- **OK:** conteudo (28 cabos + wrench + facade), conexoes, wrench (toggle/forca/desliga), facade (copiar/aplicar/clonar/limpar/drops/formas), config de face + codec NBT, GUI completa (exceto painel de hops), transporte de item/fluido/energia/redstone/entidade com defaults do Java, filtros/slots/keep/distribuicoes/sleep, beehive, receitas e assets.
- **PARCIAL:** render de facade (cubo cheio), `power` extra no blockstate do redstone, copia de entidades por NBT, entidade/sinal em bordas sem chunk carregado, configs congeladas nos defaults, guias de conexao com sinal ao vivo.
- **AUSENTE:** transporte de gas (inerte sem Mekanism), painel/pacotes de hops, overlay 3D do wrench, copiar ID de entidade, Jade, comando `/incstress`, gametests Java, arquivo/config de configuracao, `renderCableUnderFacade`.
- **EXTRA:** tags `cable_connects_*`, `horizon/creative_tab/main.json`, componente/payload proprios do Horizon, remapeamento de runtime estatico.

---

## 1. Conteudo e registro

| Item | Java | Rust | Status |
| --- | --- | --- | --- |
| 28 cabos (7 tipos x 4 tiers) | `CableType` (ITEM, FLUID, ENERGY, REDSTONE, GAS, ENTITY, UNIVERSAL) x `CableTier` (T1..T4), `ModBlocks` | `content.rs` `CableType`/`CableTier`, IDs `infinity_nexus_cables:cable_<tipo>_t<tier>` | OK |
| Cores base/accent | `CableColors.base/accent` | `CableType::base_color/accent_color` (mesmos ARGB) | OK |
| Wrench e Facade | `ModItems.WRENCH/FACADE` (item template paper no Rust) | `content::WRENCH/FACADE` | OK |
| Itens dos cabos | `CableItem` (BlockItem com tooltip) | Nao declarados em `content::items()`; existem em jogo (`give` testado) e `assets/items/*.json` presentes; tooltip via `ItemPart::tooltip` anexado aos 28 cabos em `cable::register` | PARCIAL (registro automatico a confirmar; tooltip implementado em 23/12/2026, **nao testado em jogo**) |
| Tipo de bloco | `CableBlock` com `map_color` cinza, `strength(0.5F)`, `SoundType.METAL`, `noOcclusion`, `forceSolidOn`, `dynamicShape`, nao condutor/sufocante/view-blocking | `content.rs`: template `minecraft:chorus_plant`, hardness/resistencia 0.5, `map_color=21`, som `minecraft:iron_block`, `occludes=false`, `thickness=6.0`, `shapes_from_block_entity=true` | PARCIAL (aproximacao pela API) |
| `getShadeBrightness` | 1.0F | Nao exposto na API | N/A |
| `connects_to` / tags | Nao existia (usa capability no updateConnections) | `connects_to = infinity_nexus_cables:cable_connects_<tipo>` + 7 tags em `data/` | EXTRA |
| Aba criativa | `ModCreativeTabs.MAIN`: wrench, facade (se `coversEnabled`), cabos ocultando GAS se `GasSupport` indisponivel | `data/infinity_nexus_cables/horizon/creative_tab/main.json`: todos os 30 itens, icone `cable_universal_t4` | PARCIAL (mostra gas/facade sempre) |
| Registro de BE | `ModBlockEntities.CABLE` id `cable` para os 28 blocos | `cable::register` `block_entity_type("cable")` para os 28 blocos | OK |
| Componente de facade | `ModDataComponents.FACADE_STATE` | `component_types` registra `infinity_nexus_cables:facade_state` (`facade.rs`) | OK |
| Tint sources | `registerBlockTintSources`: 2 camadas constantes por tipo | `content::register_tints` | OK |

## 2. Blocos, estados, conexoes e formas

| Item | Java | Rust | Status |
| --- | --- | --- | --- |
| Propriedades de estado | `north/south/east/west/up/down` + `extract_*` (`createBlockStateDefinition`) | Reusa as 6 booleanas direcionais do template `chorus_plant`; declara `extract_*` e `power` (0..=15 para redstone/universal) | PARCIAL/EXTRA (`power` nao existe no Java; nomes direcionais iguais aos do blockstate) |
| Ordem de direcoes | `Direction.values()` = down, up, north, south, west, east (ordinal) | `DIRECTIONS = ["down","up","north","south","west","east"]`, `OPPOSITE`, `DIRECTION_VALUES` | OK |
| Forma do cabo | `CORE` + `ARMS` (5..11/16), 64 formas por mascara | Engine gera forma pelo template com `thickness=6.0` | PARCIAL (aproximacao visual/forma) |
| Forma com facade | `hasFacade`: facade completa -> shape/collision do bloco da facade (ou cubo se BE); facade parcial -> `Shapes.block()` | `facade::publish_shapes`: formas do estado da facade (ou `FULL_CUBE` se BE); `None` restaura forma do cabo; `publish_from_saved` normaliza `facade_*` no load | PARCIAL (cubo para BE; normalizacao implementado em 23/12/2026, **nao testado em jogo**) |
| Conexao entre cabos | `canConnectTypes`: UNIVERSAL so conecta UNIVERSAL; senao `a == b` | `can_connect_types(a,b) = a == b` (equivalente) | OK |
| Conexao com blocos | item/fluido/energia por capability; redstone por `isRedstoneConnectable`; gas por `GasSupport`; universal por qualquer um | item (capability + beehive), fluido, energia; redstone por `isRedstoneConnectable` **ou `level.signal(...) > 0`**; sem gas | PARCIAL |
| `isRedstoneConnectable` | 9 nomes de propriedade (`power`, `powered`, `triggered`, `extended`, `unstable`, `open`, `enabled`, `crafting`, `lit`; ignora `lit` em `EntityBlock`) | `REDSTONE_PROPERTIES` com os mesmos 9 nomes e mesma excecao de `lit` | OK |
| Face desabilitada bloqueia conexao | `neighborBe.getFaceConfig(opposite).isDisabled()` | `neighbor_face_disabled` | OK |
| Forcado/desabilitado manual | Bits `forced_connections`/`disabled_connections` no BE; `useItemOn` com wrench + shift alterna | `forced_connections`/`disabled_connections` no NBT; `shift_click` | OK (Rust tambem escreve o bit no vizinho e a propriedade do bloco na hora, Java deixa o reconnect/update propagar) |
| `hasManualTarget` | item/fluido/energia/gas/redstone; ENTITY/UNIVERSAL permitem ar | `has_manual_target`: item/fluido/energia/redstone; ar para ENTITY/UNIVERSAL; sem gas | PARCIAL |
| Saida de redstone no estado | Nao tem propriedade de estado; `getSignal/getDirectSignal` leem `BE.getSignalOutput(face)` (INSERT) | `block_signal` le cache `REDSTONE_OUTPUTS` (e `power` como fallback); `is_signal_source` OK | PARCIAL (implementacao diferente; `power` e EXTRA) |
| Atualizacao de conexoes | Event-driven: `onPlace`, `neighborChanged` -> `markConnectionsDirty` (fingerprint), `updateConnections`; `destroy`/`affectNeighborsAfterRemoval` notificam vizinhos; retry/backoff `RECONNECT_RETRY` (20..200 ticks) | `update_shape` retorna o estado sem mudanca; `block_entity_tick` recalcula `compute_desired_state` (6 faces) **em todo tick** e aplica via `set_block_property`; sem fingerprint/retry | PARCIAL (funcionalmente auto-corrige; custo por tick e risco de deadline/InvalidRevision reais) |
| Remocao/drops | Loot table + `FacadeItem.createStack(primeira facade)` se `hasFacade` | `lib.rs::block_drops` adiciona primeira facade; loot tables proprias | OK (posicao do drop da facade no centro no Rust) |
| Quantidade/visual de extracao | Faca de extracao desenhada no overlay do wrench (cliente) | Propriedade `extract_*` controla modelo multipart (assets do Java) | OK |

## 3. BlockEntity, NBT, sync e tick

| Item | Java | Rust | Status |
| --- | --- | --- | --- |
| NBT de config | `face_<dir>` com `FaceConfig.CODEC`; `forced_connections`; `disabled_connections`; `facade_<dir>` com `BlockState.CODEC` (`Name`/`Properties`) | Mesmas chaves em `cable.rs`/`config.rs`/`facade.rs` | OK |
| Remocao de face default | `setFaceConfig` remove do mapa se igual a `FaceConfig.empty(face)` | Rust grava o compound default em `face_<dir>` (nao remove) | PARCIAL (so tamanho de NBT/sync) |
| Normalizacao de facades no load | `loadAdditional`: `normalizeFacades()` preenche as 6 faces com a primeira | `block_entity_on_load` -> `facade::publish_from_saved`: publica formas pela primeira e, se alguma face difere, `merge_data` grava as 6 chaves `facade_<dir>` iguais a primeira | OK implementado em 23/12/2026, **nao testado em jogo** |
| `getUpdateTag` | `saveCustomOnly` (substitui NBT no cliente) | `block_entity_update_tag`: `facade::sync_tag` + sentinelas `Byte(0)` para chaves ausentes (`facade_*`, `face_*`) | EXTRA (necessario porque o Horizon faz merge do NBT no cliente) |
| Render do BE no cliente | `CableFacadeModelHandler`/`FacadeBlockStateModel`/`FacadeModelPart`: facade por face, tint, AO; `renderCableUnderFacade` (client config) | `block_entity_submit`: `draw.block` do estado da facade como cubo cheio | PARCIAL (sem render por face, sem tint/AO do modelo original, sem opcao de esconder o cabo) |
| Timers de transferencia | `transferTimers`/`redstoneTimer`/`extractPulseRefresh` no BE; resetam no load | `RUNTIMES` estatico por `(dimensao, pos)` com timers, round-robin, sleep e estado de redstone; limpo por `level_unload`/`chunk_unload` e `on_block_state_change` (bloco do cabo removido/trocado) | PARCIAL/OK (limpeza implementado em 23/12/2026, **nao testado em jogo**) |
| Sleep de transferencia | `isTransferSleeping`/`recordTransferResult` (falhas 1..4 -> 5,10,20,40 ticks; reset se moveu > 0) | `SleepState`/`is_transfer_sleeping`/`record_transfer_result` (mesma formula) | OK |
| Pulso de redstone | `tickRedstonePulses` + `extractPulseRefresh = now + 1` | `tick_redstone` limpa pulsos expirados e agenda `redstone_refresh = now + 1` | OK |
| `CableNetwork` cache | Cache por BE + `TOPOLOGY_VERSIONS` por dimensao + `isStillValid`/`unloadedFrontier` + `level.isLoaded` | Sem cache: BFS novo a cada ciclo; sem `isLoaded`/fronteira de chunk descarregado | PARCIAL (mais custo; chunk descarregado tratado como ausencia de bloco/capability) |
| Reconnect automatico | `scheduleReconnect` com backoff e `autoReconnectRetry` | Nao existe; o recalculo por tick reconnecta sozinho | PARCIAL (funciona, sem backoff; sem config) |

## 4. Configuracao de face (`FaceConfig`)

| Item | Java | Rust | Status |
| --- | --- | --- | --- |
| Estrutura | `face`, `item`, `fluid`, `energy`, `redstone`, `gas`, `entity` | `FaceConfig` com os mesmos 7 campos | OK |
| Enums | `Mode`, `Distribution`, `SignalMode`, `Comparator`, `Transform`, `MobGroup`, `AgeGroup` | `ChannelMode`, `Distribution`, `SignalMode`, `Comparator`, `Transform`, `MobGroup`, `AgeGroup` (mesmos nomes no NBT) | OK |
| Defaults | INSERT enabled, NEAREST, IGNORED, max/keep 0, slots `""`, filtros desabilitados; `RedstoneChannel` DIRECT/DIRECT; `EntityChannel` categorias `ALL` | `Default` de cada struct com os mesmos valores | OK |
| Normalizacao | mode DISABLED <-> enabled false; max/keep >= 0; slots trim <=128; categorias `& ALL`; filtros: dedupe, <=256, `ItemStackTemplate` count 1, `FluidStackTemplate` amount 1000 | `normalize`/`normalize_common`/`slot_mask`/parse com dedupe e limites equivalentes | OK |
| Redstone `maxAmount` | `Math.max(0, maxAmount)` (sem teto) | `max(0)` e **clamp em 15** | PARCIAL (diferenca so para valores configurados >15) |
| `filterSignal` | DIRECT limita por maxAmount>0, comparadores EQUAL/NOT_EQUAL/GREATER/GREATER_OR_EQUAL/LESS/LESS_OR_EQUAL | `RedstoneChannel::filter_signal` igual | OK |
| Leitura de NBT | Codec (formato atual) + campos legados singulares `item`/`fluid`/`gas`/`entity` | Le tambem canal string legado (`"EXTRACT"` etc.) e campos singulares; normaliza IDs sem namespace | OK/EXTRA |
| Escrita de NBT | Codec do Java (`items[].id`, `fluids[].id` do template vanilla, `gases[]`, `entities[]`, etc.) | Escreve templates de filtro com `id` + `count` (clamp 1..99) para item e `id` + `amount: 1000` para fluido; o parser Rust aceita `item`/`id` e `fluid`/`id` | OK (codec Java-compativel; implementado em 23/12/2026, **nao testado em jogo**; Rust->Java nao testado) |
| Filtros de item/fluido | Template + components (match exato/parcial), `nbtMatch`, `ignoreDurability`, tag, invertido | `ItemFilter::allows`/`FluidFilter::allows` com `components_match`, `ignored_durability_component`, `item_in_tag`/`fluid_in_tag`, `tag` | OK (com testes unitarios) |
| Filtros de gas/entidade | `GasFilter` (ids + tag), `EntityFilter` (ids + tag + mobGroup + ageGroup, grupo/idade aplicados mesmo com filtro desligado) | `GasFilter::allows_id` (ignora tag em `allows_id`!), `EntityFilter::allows` aplica mobGroup/ageGroup antes de `enabled` | PARCIAL (gas sem tag/checagem de lista vazia) |

## 5. Itens e interacoes

| Item | Java | Rust | Status |
| --- | --- | --- | --- |
| Wrench: toggle de modo | `useItemOn` sem shift: alterna canal do tipo (ou os 6 no UNIVERSAL) | `cable.rs::use_item_on` -> `toggle_channel` para `target_channels` | OK |
| Wrench: shift forca/desliga | `forceConnection`/`disableConnection` + propriedades + `notifyAdjacentCables` | `shift_click` com bits, propriedades e bits do vizinho | OK |
| Wrench: remover facade | `CableEventHandler.onLeftClickBlock` (shift + wrench): `setFacadeAll(null)` + drop `FacadeItem` da face | `lib.rs::left_click_block`: `clear_all` + `pop_resource` no centro do bloco | PARCIAL (posicao do drop) |
| Wrench: `doesSneakBypassUse` | `true` | Nao existe hook equivalente | N/A |
| Facade: copiar bloco | `FacadeItem.useOn`: shift+clique em bloco nao-cabo (sem estado ou com shift) copia `copyOf` para o componente e mostra `facade.copied` | `FacadePart::use_on` (recusa cabo, exige shift se ja tem estado, `may_use`, `edit_held_state`, `COPY_ADD_LANG`) | OK |
| Facade: copiar restricao | `copyOf`: ar, BE, `LiquidBlock`, `RenderShape != MODEL`; limpa `waterlogged`/`powered` | `copy_of`: ar/BE/`LIQUID_BLOCKS`/`NON_MODEL_BLOCKS` (lista fixa de 8); limpa `waterlogged`/`powered` | PARCIAL (API nao expoe `RenderShape`; lista cobre vanilla) |
| Facade: limpar | `FacadeItem.use` shift: remove componente + `facade.cleared` | `FacadePart::use_item` | OK |
| Facade: nome do item | `getName` -> `facade.named` com nome do bloco | `FacadePart::item_name` | OK |
| Facade: aplicar no cabo | `CableBlock.applyFacade`: sem facade ou shift -> exige estado, `mayInteract`/`mayUseItemAt`, seta as 6 faces, consome 1 (exceto criativo), evita reaplicar igual | `facade::cable_use` com as mesmas regras (`matches_all_facades`, `consume_held`, `has_infinite_materials`) | OK |
| Facade: clonar do cabo | Sem shift e com facade: `facadeAt` (face clicada, senao qualquer face), grava no item, `facade.cloned` | `facade_at` -> `edit_held_state` + `CLONE_LANG` | OK |
| Facade: mensagens de erro | `facade_empty`, `facade_none` em action bar | `EMPTY_LANG`, `NONE_LANG` | OK |
| `coversEnabled` | Config booleana (default true) | `COVERS_ENABLED = true` constante | PARCIAL (sem config) |
| Tooltip de `CableItem` | universal: `universal_config`; redstone: `redstone_ticks`+`hops`; demais: `ticks`+`transfer`+`operations`+`hops`; entity: + `entity_size` + `entity_categories` | `CableTooltipPart` (`ItemPart::tooltip`) registrado para os 28 cabos; linhas em cinza (`TextStyle.color = gray`, `u32::MAX`) com os mesmos valores/ordem; `transfer_amount` usa `[8,16,32,64]` item, `[1000..8000]` fluid/gas, `[1000,4000,16000,64000]` energia, `[1,2,4,8]` entidade | OK (implementado em 23/12/2026, **nao testado em jogo**) |

## 6. GUI (`CableConfigScreen` x `gui.rs`)

| Item | Java | Rust | Status |
| --- | --- | --- | --- |
| Layout/textura | 176x166, constantes GRID/FIELD/SLOT/INVENTORY/PANEL, sprite `cables_gui.png` | Constantes identicas e mesmo PNG embutido | OK |
| Paginas | ITEM/FLUID/ENERGY/REDSTONE/GAS/ENTITY; UNIVERSAL mostra todas, outros 1 | `Page` + `pages_for` | OK |
| Controles | modo, dist, signal, max/keepHere/keepAmount, slots, filtros (enabled/inverted/tag/lista/componentes), categorias de entidade, mobGroup/ageGroup, painel de filtro com scroll/paginas, paginacao, troca de face, selecao de slot do inventario, tooltips | Todos presentes em `gui.rs` (`rebuild_widgets`, `icon_buttons`, `filter_entries`, `on_field_changed`, etc.) | OK |
| Salvamento | `SetFaceConfigPacket` (cliente->servidor); atraso de tag 300 ms | Payload tipado `infinity_nexus_cables:save_face_config` (`x,y,z,face,nbt`), `apply_save` no servidor, mesmo delay | OK/EXTRA |
| Regra de abertura | Clique direito sem shift, mao principal, item nao-ferramenta, em face conectada ou desabilitada; nao abre se vizinho e cabo (salvo desabilitada); suprime uso do bloco vizinho conectado | `lib.rs::right_click_block` + `gui::try_open` + `suppress_right_click` | OK (validado em jogo) |
| Painel Hops | Botao Hops, `HopsRequestPacket`/`HopsResponsePacket`, `HopsClientHandler`, lista de destinos com distancia, scroll, clique destaca alvo 10 s | Nao existe | AUSENTE |
| Metricas na GUI | Botoes/tela de metricas (`Metrics*`) | Ignorado por pedido | N/A |
| Abrir com `E`/fechar | Fecha com ESC/E e devolve input | `key_pressed`/`close_requested` | OK (validado) |

## 7. Transporte

### 7.1 Canais e defaults

| Item | Java | Rust | Status |
| --- | --- | --- | --- |
| Canais | ITEM, FLUID, ENERGY, REDSTONE, GAS (via Mekanism opcional), ENTITY | Item, Fluid, Energy, Redstone, Entity; **Gas sem transporte** | PARCIAL (gas inerte: sem Mekanism no Horizon) |
| Transferencia universal | `TRANSFER = ITEM, FLUID, ENERGY, GAS, ENTITY` | `TRANSFER_CHANNELS = Item, Fluid, Energy, Entity` | PARCIAL (gas omitido) |
| Ticks por tier | `[20, 15, 10, 5]` para todos os tipos | `CableConfig::TICKS = [20, 15, 10, 5]` | OK |
| Quantidades por tier | Item `[8,16,32,64]`, Fluid `[1000,2000,4000,8000]`, Energy `[1000,4000,16000,64000]`, Entity `[1,2,4,8]`, Gas `[1000..8000]`, Redstone 0 | `Channel::amount` iguais (entity vem da config/limite) | OK (gas nao usado) |
| Hops | `CableConfig.hops(...)` por tipo/tier (default 64) e por canal | `MAX_HOPS = 64` fixo | PARCIAL (defaults equivalentes; sem config por canal) |
| Operacoes por ciclo | `operationsPerCycle` (default 1) | 1 operacao por ciclo (sem loop) | PARCIAL (default equivalente; sem config) |
| Config de entidade | larguras `[1.0,1.5,2.5,4.0]`, alturas `[1.0,2.0,3.0,4.0]`, scan radius `[1,1,1,1]`, `extractOnlyConnectedBlock=true`, bloqueados vazio, bosses/players/named `true` | `CableConfig::max_width/max_height`, `ENTITY_SCAN_RADIUS=1`, `extract_only_connected=true`, `entity_blocked=false`, `entity_transfer_bosses/players/named=true` | OK (defaults fixos) |
| Configs gerais | `coversEnabled`, `cauldronFluidInteraction`, `beehiveHoneyInteraction`, `autoReconnectRetry` (todos true) | Constantes true; reconnect implicito | PARCIAL (sem arquivo de config) |

### 7.2 Item, fluido e energia

| Item | Java | Rust | Status |
| --- | --- | --- | --- |
| Coleta de rede | `CableNetwork.scan`: BFS com `visited`, links, limites por canal, endpoints extract/insert, carrega `BlockCapabilityCache`, entidade exige ar | `run_resource_network`/`run_energy_network`/`run_entity_network`: BFS por raiz com `visited`, mesmos endpoints (extract so na raiz, insert nas demais faces habilitadas) | OK (sem cache/fronteira de chunk) |
| Limite de rede | `min(transferAmount)` dos nos dentro dos hops do canal | `limit = min(network_limit)` sobre todos os nos visitados | PARCIAL (sem hops por canal; defaults iguais) |
| Extract so na raiz | `mode == EXTRACT && cablePos != extractorPos -> ignora` | Mesma regra | OK |
| Distribuicao | NEAREST (ordem por distancia do no, depois posicao), RANDOM (shuffle), ROUND_ROBIN (cursor por face/canal no BE) | Mesma ordem e cursor em `RUNTIMES`; RANDOM com shuffle deterministico (seed game_time/pos/face) | OK/PARCIAL (seed deterministico) |
| `sameTarget` | ignora destino com mesmo `targetPos` ou mesmo handler | `same_target` equivalente | OK |
| Limite por endpoint | `limit(base, maxAmount)` com maxAmount>0 | `limit_of` equivalente | OK |
| `keepHere` / `keepAmount` | contagem por recurso `countStored`, `combineKeep = min` quando ambos > 0, atualiza estoque apos mover | `count_stored`, `combine_keep`, atualizacao equivalente | OK (com testes) |
| Slots | `SlotSelection.mask` (1-based, ignora invalidos, `null` se vazio) | `slot_mask` equivalente | OK (com testes) |
| Filtros | item/fluido nas duas pontas, invertido, tags, componentes, `nbtMatch`/`ignoreDurability` | `ItemRule`/`FluidRule` + `FaceConfig` | OK (com testes) |
| Caldeirao | `cauldron` exige fluido com bucket e config ligada | `is_cauldron_id`, `FluidRule::cauldron_allows` | OK (teste) |
| Sinal HIGH/LOW | `hasNeighborSignal` por `cablePos` cacheado na execucao | `active_resource_endpoints` com `powered_cache` | OK |
| Transacao/rollback | `Transaction` NeoForge em lote + retry 3x para extracao parcial | API Horizon sem transaction; insercao/extracao direta com retry (testes cobrem energia parcial) | PARCIAL (depende da semantica do engine; energia tem teste especifico) |
| Energia | `transferEnergy`: capacidade/espaco, insert, extract, retry 3x com ajuste | `run_energy_network`/`transfer_energy` com a mesma logica | OK (com testes) |

### 7.3 Entidade

| Item | Java (`EntityTransfer`) | Rust (`transport.rs`) | Status |
| --- | --- | --- | --- |
| Categorias | player/mob/item/xp via bits (PLAYER=1, MOB=2, ITEM=4, XP=8) | `EntityCategory` + mesmos bits | OK |
| Filtros | `EntityFilter` (ids, tag, mobGroup PASSIVE/HOSTILE, ageGroup BABY/ADULT, invertido) | `EntityFilter::allows` + `EntityIdentity` (`is_mob`, `hostile` via `entity_type_is_enemy`, `baby`) | OK |
| Config global | bloqueados, bosses `c:bosses`, players, named | `entity_matches_configured` (tag `c:bosses`, named, player) | OK (defaults fixos) |
| Tamanho | `entityMaxWidth/Height` por tier, tolerancia 1e-6 | `entity_size_allowed` | OK |
| Extracao | `extractOnlyConnectedBlock` -> `blockPosition()==target`; senao `scanArea(radius)` | `entity_extraction_candidates` igual | OK |
| Endpoint | vizinho precisa ser ar; alvo exige ar e `noCollision` | `is_air` + `has_collisions == Some(false)` | OK |
| Movimento | player teleport; `canSerialize && canSummon` -> cria copia, `restoreFrom`, UUID novo, descarta original; senao teleport | `copy_entity`: copia NBT removendo `UUID/Pos/Motion/Dimension/id`, `summon`, ajusta rotacao/velocidade, descarta; fallback teleport | PARCIAL (sem guarda `canSerialize/canSummon`; NBT->entidade pode diferir em entidades nao summonaveis) |
| `keepHere`/`keepAmount` | contagem por `EntityType` na origem e no bloco destino; `combineKeep`; `movedThisCycle` por UUID | `count_candidate_types`/`count_entity_types` por kind string; `combine_keep`; `moved_this_cycle` por UUID | OK (implementacao equivalente) |
| Exclusoes | nao move morto/removido/espectador/passageiro/veiculo/player dormindo/categoria nula | `entity_can_move` + `EntityIdentity` (armor_stand/mannequin sem categoria) | OK |
| Sleep/limite/distribuicao/sinal | iguais aos de recurso | `run_entity_network`/`transfer_entity_batch` | OK |
| Metricas | `MetricsData.record(...)` | Ignorado | N/A |

### 7.4 Redstone

| Item | Java (`RedstoneNetworkManager` + BE) | Rust (`tick_redstone`) | Status |
| --- | --- | --- | --- |
| Rede | `scan(origin)`: BFS por cabos conectados do mesmo tipo, `maxHops`, `isLoaded`, coleta membros, entradas `EXTRACT` e saidas | BFS por cabos conectados do mesmo `root_type` com `MAX_HOPS=64`; sem `isLoaded` | OK/PARCIAL |
| Sinal | max das entradas `level.getSignal(neighborPos, dir)` apos `filterSignal` + `transformSignal` por face | `max_signal` com `apply_redstone_transform` (mesma logica DIRECT/NEGATE/PULSE/FLIP) | OK |
| Saidas | `applyRedstoneSignal` por membro: faces INSERT recebem `max_signal`, `updateNeighborsAt` se mudou | `publish_redstone_outputs` por membro com `outputs[face]` INSERT + `update_neighbors` se mudou | OK |
| Cache/agendamento | `MANAGERS` por `ServerLevel`, cache `redstoneValues` por `gameTime`; cada BE chama `getRedstoneSignal` no seu timer | Cada BE com canal faz seu BFS no timer e grava em `REDSTONE_OUTPUTS` estatico; sem compartilhamento por tick | PARCIAL |
| Leitura do estado | `CableBlock.getSignal/getDirectSignal`: face conectada + `BE.getSignalOutput` (INSERT) | `block_signal`: face conectada + cache `REDSTONE_OUTPUTS`; fallback propriedade `power` (se nao for extract) | PARCIAL |
| Pulsos | `PULSE`: `pulseUntil`, checagem por tick, `extractPulseRefresh` | `RedstoneFaceRuntime` + `pulse_until` + `redstone_refresh` | OK |
| `REDSTONE_OUTPUTS` | Nao existe (BE e a fonte) | Cache estatico por `(dimensao, pos)`, limpo por `level_unload`/`chunk_unload`/`on_block_state_change` | EXTRA/PARCIAL (limpeza implementada em 23/12/2026, **nao testado em jogo**) |

### 7.5 Gas

- Java: `GasSupport` + `compat/mekanism/MekanismGas` (integracao opcional Mekanism). Sem Mekanism, nao ha endpoints nem transferencia.
- Rust: bloco, config de face, filtro, GUI e defaults existem, mas `Channel` e `TRANSFER_CHANNELS` nao tem Gas e `tick_channels` nao move nada; `FaceConfig::has_transfer_extract` ainda considera gas extrc (entao o timer e resetado/ativo sem efeito). **Status: AUSENTE/PARCIAL (inerte por ausencia de Mekanism; equivalente pratico no Horizon).**

## 8. Cliente (fora a GUI)

| Item | Java | Rust | Status |
| --- | --- | --- | --- |
| Overlay 3D do wrench | `CableEventHandlerClient.onSubmitCustomGeometry`: pipeline `wrench_overlay`, core/arms, flanges de extracao, caixa de scan de entidade em ar, cor de alvo | Nao existe | AUSENTE |
| Copiar ID de entidade | Wrench + shift + clique/ataque em entidade copia `namespace:path` para clipboard + `entity_id_copied` | Nao existe (chave de lang presente nos assets) | AUSENTE |
| Destaque de hop | `showHopsTarget` (caixa 10 s) | Nao existe | AUSENTE |
| `renderCableUnderFacade` | `CableClientConfig` (default true) | Nao existe | AUSENTE |
| Modelo de facade | `FacadeBlockStateModel` por face, tint e AO | Cubo cheio via `draw.block` | PARCIAL |
| Jade | `compat/jade/CableJadePlugin` (tier, face, canais, limites, filtros, categorias...) | Sem Jade no Horizon | N/A (nao portado) |
| Tela de metricas/teclas | `Metrics*` | Ignorado por pedido | N/A |

## 9. Recursos, comandos e testes

| Item | Java | Rust | Status |
| --- | --- | --- | --- |
| `assets/infinity_nexus_cables` | 85 arquivos (blockstates, items, models, lang `en_us`/`pt_br` 201 chaves, texturas incl. `gui/cables_gui.png`) | 85 arquivos, **identicos byte a byte** | OK |
| `data/.../recipe` | 30 receitas | 30 receitas identicas | OK |
| `data/.../loot_table/blocks` | 28 loot tables (formato vanilla com `conditions` lista) | 28 loot tables (formato Horizon: `condition` objeto + `random_sequence`); mesma recompensa | PARCIAL (formato) |
| Extras de `data/` | Nenhum | 7 tags `cable_connects_*`, `horizon/creative_tab/main.json` | EXTRA |
| Comando `/incstress fill|stop|status` | `commands/StressCommand.java` (enche container com itens aleatorios encantados por tick) | Nao portado | AUSENTE (utilitario de teste) |
| Gametests Java | `CableGameTests`, `EntityGameTests`, `FacadeGameTests`, `RedstoneGameTests` | Nao portados | AUSENTE |
| Testes Rust | - | 18 testes unitarios: `config.rs` (4: filtros vazios/invertidos, slot mask, filtro de item por componentes/durabilidade, chaves `id`/`count`/`amount` dos templates), `facade.rs` (4: componente, sentinelas de sync, direcoes, normalizacao das 6 faces), `transport.rs` (10: energia parcial/sleep/limites, filtros/slots/keep/maxAmount/distribuicoes/round-robin/caldeirao) | OK (parcial em relacao aos gametests; `cargo test --lib` 18/18 em 23/12/2026) |

## 10. Metricas (ignoradas por pedido)

Nao foram portadas nem sao necessarias para paridade funcional:

- Java: `metrics/MetricsData`, `MetricsManager`, `client/MetricsClientEvents`, `MetricsClientHandler`, `MetricsKeyHandler`, `MetricsScreen`, pacotes `MetricsRequestPacket`, `MetricsResetPacket`, `MetricsResponsePacket`, `MetricsTeleportPacket`, e as chamadas `metrics.record(...)` em `CableNetworkTransfer`/`EntityTransfer`/GUI.

## 11. Adaptacoes e riscos conhecidos do port

1. **Custo por tick (relacionado ao `epoch deadline`):** `block_entity_tick` recalcula conexoes das 6 faces todo tick (`compute_desired_state` com capability checks, agora parseando `faces: [FaceConfig; 6]` uma vez) e `tick_channels` tambem parseia `faces` uma vez (em vez de `FaceConfig::from_saved`/`saved_has_extract` 6x); `cable_saved_at` clona `Compound` e cada BFS le NBT dos vizinhos. O Java so recalcula conexoes em mudanca (fingerprint) e cacheia `CableNetwork` por versao de topologia. **Diagnostico (23/12/2026):** o `epoch deadline` nao vinha deste custo em si; o jogo instalado (`nightly-2026-12-20-c666da0`) ainda mede o orcamento dos hooks wasm em tempo de parede (~100 ticks/100 ms), entao qualquer hook cuja thread seja desselecionada ou fique bloqueada em chamada de host por mais de 100 ms estoura (`The wasm group is stopped`) e derruba o grupo compartilhado core+cables+miner. O upstream corrigiu em `5dd059f27b` (PR #25446, 2026-12-22 00:27), contando tempo de CPU da thread (100 ms) com backstop de 5 s de parede; o checkout atual (`c4a2a7a`) ja tem a correcao, mas o jogo instalado nao. Evidencia: traps no primeiro frame em cables/core/miner/appleskin sem input e log de 14:01 com `right_click_block` segurando o grupo por 5004 ms. A otimizacao por fingerprint continua recomendada para manter o CPU do tick bem abaixo de 100 ms; `InvalidRevision` e consequencia de um trap durante writeback de `block_entity_tick`. Falta validar em jogo numa nightly com a correcao (nao ha nightly mais nova disponivel via launcher).
2. **`power` no blockstate + `set_block_property` no tick:** `publish_redstone_outputs` grava `power` e o `block_entity_tick` grava propriedades de conexao; writebacks no meio do tick podem gerar `InvalidRevision` no Horizon. **Atualizacao (23/12/2026):** o `InvalidRevision` observado em 13:28 veio de um trap no meio do tick (consequencia do `epoch deadline`), nao de writeback normal.
3. **Runtimes estaticos:** `RUNTIMES`/`REDSTONE_OUTPUTS` agora sao limpos por `level_unload`/`chunk_unload` e por `on_block_state_change` (quando o bloco do cabo e removido/trocado), com chave `(&'static str, [i32; 3])`; limpeza implementada em 23/12/2026, **nao testada em jogo** (casos de troca de dimensao/recarga e possivel vazamento residual a validar).
4. **Sem `isLoaded`/fronteira de chunk:** em chunk descarregado o Rust trata como sem bloco/capability; o Java evita atualizar/transferir e revalida `unloadedFrontier`.
5. **NBT de filtros/facades:** templates de filtro agora usam `id` + `count`/`amount` (codec Java; nao testado em jogo) e `facade_*` parciais sao normalizadas no load como no Java (nao testado em jogo).
6. **Sem arquivo de config:** todos os valores do `CableConfig`/`CableClientConfig` estao fixos nos defaults; `gas` aparece na aba criativa mesmo sem suporte.
7. **Itens de cabo:** `content::items` so declara wrench/facade; tooltip via `ItemPart` foi adicionado (nao testado em jogo); confirmar no jogo/SDK como o item de bloco e registrado e se o tooltip aparece.
8. **API Horizon sem `RenderShape`/transactions/`getShadeBrightness`:** aproximacoes documentadas nas secoes 2, 5 e 7.

## 12. Proximos passos sugeridos (para fechar paridade)

1. ~~Tooltips do `CableItem`~~ feito (implementado em 23/12/2026, **nao testado em jogo**).
2. Painel/pacotes de Hops + destaque do alvo.
3. Overlay 3D do wrench e copia de ID de entidade (se a API de cliente permitir geometria/input equivalentes).
4. Render de facade por face com tint/AO (ou confirmar que o cubo cheio e aceitavel) e opcao `renderCableUnderFacade`.
5. Testes para transformacoes de redstone, codec NBT de `FaceConfig` (ida e volta), transferencia de entidade e filtros de gas (2 testes novos de templates e normalizacao de facades ja adicionados).
6. ~~Normalizar facades no load; limpar `RUNTIMES`/`REDSTONE_OUTPUTS` em unload/remocao; cachear `FaceConfig` parseado~~ feito em 23/12/2026 (**nao testado em jogo**); falta recalcular conexoes so quando necessario (fingerprint) para reduzir o CPU do tick (recomendado, ja que o runtime novo mede 100 ms de CPU da thread) e retomar os testes em jogo numa nightly com a correcao do `epoch deadline` (`5dd059f27b`).
7. ~~Decidir sobre chaves `item`/`fluid` x `id` nos templates de filtro~~ resolvido para `id`/`count`/`amount` (implementado em 23/12/2026, **nao testado em jogo**).
