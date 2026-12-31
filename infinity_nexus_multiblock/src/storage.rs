//! Storages do controlador de multiblock (Fase 9B).
//!
//! Comeca pelo porte de `MultiblockEnergyStorage.java`, que estende
//! `SimpleEnergyHandler` do NeoForge 26.4.1. As regras do `SimpleEnergyHandler`
//! foram lidas da fonte do NeoForge 26.4.1 (`neoforge-26.4.1.5-beta-sources.jar`):
//!
//! - capacidade/`max_receive`/`max_extract` nao-negativos (o Java lanca
//!   `IllegalArgumentException` via `TransferPreconditions.checkNonNegative`;
//!   aqui viram panic com mensagem clara);
//! - `receive` (`insert` no NeoForge 26.4): move
//!   `min(capacity - energy, min(amount, max_receive))` e devolve o movido;
//! - `extract`: move `min(energy, min(amount, max_extract))` e devolve o movido;
//! - `set(amount)`: grava o valor cru (o NeoForge 26.4 *nao* limita a
//!   capacidade aqui; quem chama limita, como o `MultiblockStorageController`
//!   faz com `Math.min(stored, capacity)`) e notifica a mudanca;
//! - `deserialize`: `energy = max(0, nbt["energy"])` direto, sem limitar a
//!   capacidade e sem notificar; `serialize` sempre escreve `energy` (int).
//!
//! `onEnergyChanged(previousAmount)` do Java chama o `onChanged` recebido no
//! construtor (`owner::onCapabilityChanged` -> `setChanged()` +
//! `capabilitySyncPending = true`). Aqui o gancho e' o callback opcional
//! [`MultiblockEnergyStorage::with_on_changed`] (recebe o valor anterior) e,
//! alem dele, as operacoes devolvem se/o quanto mudaram para o dono marcar
//! `pending_changed`/`pending_sync` sem precisar de callback.
//!
//! Diferenca documentada de transacao (P3-3, `[API]`): no NeoForge 26.4
//! `insert`/`extract` recebem um `TransactionContext` e o `SnapshotJournal`
//! adia `onEnergyChanged` ao commit da transacao raiz e reverte no abort. O
//! storage em Rust e' estado puro sem contexto de transacao; o callback e o
//! retorno de mudanca acontecem na hora. O `EnergyHandler` do Horizon recebe
//! `&Transaction`, mas o SDK nao oferece snapshot journal nem hook de
//! close/commit/abort para storage do mod (`HostTransaction` so cobre
//! storages do host), entao abort externo nao reverte/cale a energia e o
//! commit nao adia a notificacao. API necessaria: snapshot journal
//! transacional + callback de root commit/abort para storage do mod.
//!
//! Relacao com o `infinity_nexus_miner`/`infinity_nexus_core`: la a energia
//! usa o `Registrar::block_energy(ModEnergyBuffer)` do Horizon (capacidade e
//! limites fixos no registro do bloco, quantidade em `nbt["energy"]` de topo,
//! transacoes pelo proprio jogo) e o `ModEnergyStorage` do core (capacidade +
//! um unico `max_transfer`). No multiblock o `id`, a capacidade e
//! `max_receive`/`max_extract` vem da definicao (`definition.energy`), entao o
//! storage e' recriado no `configure` por BE (9.15) e o NBT do Java fica
//! aninhado em `energy: {energy: <int>}` (o `output.child("energy")` do
//! `MultiblockPersistenceController`, 9.17). A exposicao como capability do
//! Horizon (`provide_block_entity_capability`/`EnergyHandler`, ou
//! `block_energy` se couber) fica na 9.19.
//!
//! ## Fluidos (Fase 9B, 9.12)
//!
//! [`MultiblockFluidHandler`] porta `MultiblockFluidHandler.java` (extends
//! `FluidStacksResourceHandler`, que estende `StacksResourceHandler` do
//! NeoForge 26.4.1). Regras lidas das fontes do NeoForge 26.4.1 e do Java:
//!
//! - construtor: `tanks` validados como o record `FluidTank` do Java (id nao
//!   vazio, capacidade >= 1, limites >= 0; panics com as mensagens do Java);
//!   `onChanged` obrigatorio (`Objects.requireNonNull`); estado inicial vazio;
//! - `size()` e' o tamanho da lista de stacks (que `deserialize` pode mudar),
//!   enquanto `tanks` e' uma copia fixa validada no construtor;
//! - `indexOf(id)` compara o id exato e devolve -1 quando nao acha (igual ao
//!   `index_of` de [`crate::processing::ResourceStorage`]);
//! - `isValid(index, resource)` pergunta ao tanque (`accepts`): sem filtro
//!   aceita qualquer recurso (inclusive vazio); com filtro de fluido/tag o id
//!   do fluido e' derivado do `FluidIdentity` e comparado via `Host`
//!   (`fluid_key`/`fluid_in_tag`); o recurso vazio (`None`) vira o id
//!   `minecraft:empty`, como o `FluidResource.EMPTY` do Java (so passa por um
//!   filtro que cite `minecraft:empty`);
//! - `getCapacityAsLong(index, resource)`: recurso vazio devolve a capacidade
//!   do tanque mesmo com filtro; recurso concreto devolve 0 se `isValid` for
//!   falso (senao a capacidade do tanque);
//! - `insert`/`extract` limitados: primeiro leem `maxReceive`/`maxExtract` do
//!   tanque (limite 0 devolve 0 na hora, antes de qualquer pre-checagem do
//!   recurso/amount); senao chamam o `StacksResourceHandler` com
//!   `min(amount, limite)` (bounds check contra `size()`, recurso nao vazio,
//!   amount nao negativo, capacidade, validade e mesmo fluido+componentes);
//! - `insertUnlimited`/`extractUnlimited`: vao direto ao base, ignorando os
//!   limites do tanque (usados pelas views `manualAccess`);
//! - `set(index, resource, amount)`: grava o valor cru sem limitar a
//!   capacidade e sem consultar filtro; `None`+0 limpa; recurso nao vazio
//!   com amount 0 limpa; recurso vazio com amount > 0 lanca
//!   `Resource is empty but the amount is positive: {amount}`; notifica
//!   `onChanged` sempre (mesmo gravando o mesmo valor);
//! - `serialize`/`deserialize`: chave `stacks`, lista de compounds no
//!   `FluidStack.OPTIONAL_CODEC` (`{}` para vazio; `id` = nome do fluido,
//!   `amount` = int positivo, `components` opcional omitido quando vazio).
//!   `deserialize` espelha `input.read("stacks", OPTIONAL_CODEC.listOf())`:
//!   chave ausente ou tag que nao seja lista preserva o estado; uma lista usa
//!   a semantica parcial do `ListCodec` — cada entrada invalida e' registrada
//!   em log e descartada, as validas (inclusive `{}` -> vazio) ficam na ordem
//!   e a lista filtrada substitui `stacks` (pode mudar `size()`, inclusive
//!   zerar); nunca notifica. `id` passa por `Identifier.CODEC` (valida e
//!   aplica `minecraft:`), rejeita `minecraft:empty` e resolve por
//!   `host.fluid_key`; `amount` usa `Codec.INT` + `POSITIVE_INT` (aceita
//!   byte/short/int/long com wrap e float/double truncando/saturando, exige
//!   `> 0`); `components` precisa ser compound (vazio -> nenhum);
//!   `[API]`: nao ha no SDK/host codec de `DataComponentPatch` de fluido
//!   (validacao das chaves/valores do patch, merge de prototipo
//!   `areComponentsBound`), entao o compound cru e' guardado em
//!   `Components` sem validar como o `DataComponentPatch.CODEC` do Java;
//! - `indexedAccess`/`manualAccess`/`manualAccessAll`: views vivas ('static,
//!   `Clone`, `Send + Sync`) que delegam ao handler a cada chamada; a indexada
//!   nao valida indices na construcao e enforcement os limites do tanque; a
//!   manual valida cada indice contra `size()` na construcao e ignora
//!   `maxReceive`/`maxExtract` (mas mantem capacidade, filtro e
//!   pre-checagens).
//!
//! Diferencas documentadas de adaptacao:
//! - `FluidResource.EMPTY`/`FluidStack.EMPTY` viram `Option` (`None`); um
//!   `FluidResource` Rust e' sempre nao vazio.
//! - Como na 9.11 (P3-3, `[API]`), o `TransactionContext`/snapshot journal
//!   do NeoForge (que adia `onContentsChanged` para o commit da transacao
//!   raiz e reverte no abort) nao tem equivalente para storage do mod no
//!   Horizon: a notificacao e' imediata apos soltar o mutex e o
//!   `ResourceHandler<FluidResource>` ignora `tx`. O `HostTransaction` so
//!   cobre storages do host e nao expoe hook de close/root-commit nem
//!   journal para o runtime do mod; abort externo nao reverte/cale o fluido.
//!   API necessaria: snapshot journal transacional + callback de root
//!   commit/abort para storage do mod.
//! - `Clone` compartilha o estado via `Arc` (o Java e' referencia), igual ao
//!   comportamento de `indexedAccess`/`manualAccess` sobre o mesmo handler.
//! - `ResourceHandler<FluidResource>` do Horizon usa `u32` para
//!   amount/capacidade e `&mut dyn ServerHost`; a adaptacao satura `u32` em
//!   `i32::MAX` (limite do Java) e ignora `tx` (os dados sao estado puro).
//! - Ids de fluidos nao resolvidos (mod ausente) nao podem ser re-resolvidos
//!   por nome na API de mods (nao ha lookup nome -> `UnresolvedFluid`); o
//!   `deserialize` aceita apenas fluidos registrados via `host.fluid_key`.
//!   `serialize` escreve o nome de um id nao resolvido via
//!   `UnresolvedFluid::id(host)`.
//!
//! ## Recursos (Fase 9B, 9.13)
//!
//! [`MultiblockResourceStorage`] porta o contrato de
//! `api/addon/MultiblockResourceStorage.java` como um storage generico
//! dirigido por configuracao (varias implementacoes Java de referencia:
//! `MekanismChemicalStorage` multi-tanque e `ManaStorage` tanque unico com
//! callback/porta):
//!
//! - construtor: `kind` nao vazio; tanques validados como o record
//!   `ResourceTankInfo` (`id` nao vazio, `capacity >= 1`, mensagens iguais as
//!   do Java) e limites `max_receive`/`max_extract >= 0`; estado inicial vazio;
//! - `parseResourceTanks`/`describe` (`parse_resource_tanks`/
//!   `describe_resource_tanks`): config aceita array de tanques ou
//!   `{ "tanks": [...] }`; entradas nao-objeto, `id` vazio/ausente ou
//!   `capacity < 1` sao ignoradas (como `parseConfig`/`describe` do
//!   Mekanism); `max_receive`/`max_extract` usam `capacity` como default e
//!   sao limitados a `>= 0`; `filter` aceita `null`/ausente (aceita tudo),
//!   array ou primitivo unico, com `#ns:tag` (tag) e identificador
//!   normalizado por `Identifier::parse` (id), descartando vazios/invalidos
//!   e virando "aceita tudo" quando nada sobra; `port` primitivo opcional
//!   (estilo `ManaStorage`) e' lido com `parse_port_selector`;
//! - `accepts(index, id)`: `false` para indice invalido/id vazio/invalido ou
//!   recusado pelo validador; resolve o id via `Identifier::parse` (default
//!   `minecraft:` para id sem namespace) e consulta o filtro do tanque (OR
//!   entre entradas; vazio aceita qualquer recurso valido). Ids de recurso
//!   nao tem registro no Horizon (quimicos/mana sao de addons): o default
//!   aceita qualquer `Identifier` valido e [`ResourceStorageHooks`] permite
//!   injetar `resource_validator`/`tag_matcher` (addons/9.48);
//! - `space(index, id)` = `max(0, capacity - amount)` (default do Java),
//!   `per_resource_space`/`requires_space_to_start` = `false` (Mekanism/Mana;
//!   o Essentia com backend e' especifico de addon);
//! - `insert`/`extract` seguem `MekanismChemicalStorage`: indice fora,
//!   `amount <= 0` ou id desconhecido/invalido devolvem 0; `insert` checa
//!   filtro, recurso atual igual e espaco; `extract` exige o mesmo recurso
//!   guardado; cada chamada limita o `amount` a `i32::MAX` (o cast do Java);
//!   `simulate` devolve o movido sem alterar estado nem notificar; limite
//!   `max_receive`/`max_extract` NAO e' aplicado aqui (no Java quem aplica
//!   sao os adaptadores de capability, `MekanismChemicalHandler`/
//!   `BotaniaManaAdapter`; ficam expostos em `max_receive`/`max_extract`
//!   para a 9.19);
//! - `set(index, id, amount)`: indice invalido e' no-op; `amount <= 0` ou id
//!   invalido/desconhecido limpa o tanque (o `EMPTY` do Java); senao grava o
//!   id normalizado com `amount` limitado a capacidade e SEM consultar o
//!   filtro; notifica `on_changed` apenas quando o estado muda (Mana/
//!   `BasicChemicalTank`; difere do `set` do fluido, que notifica sempre);
//! - `allows_port(index, query, symbol, state, rotation)`: sem `port` no
//!   tanque permite qualquer porta; com `port` usa `PortSelector::matches`;
//!   indice invalido devolve `false` (o `ManaStorage` ignora o indice porque
//!   a porta e' unica do storage; aqui ela e' por tanque);
//! - `snapshot`/`restore` como `MekanismChemicalStorage`: snapshot gera um
//!   `StoredResource(kind, tankId, resourceId, amount)` por tanque (inclusive
//!   vazios, com `id` "" via normalizacao do `StoredResource::new`); restore
//!   percorre a lista, casa `tank` com `index_of` (id exato) e chama `set`
//!   (tanques desconhecidos ignorados, ultimo duplicado vence; o campo `kind`
//!   e' ignorado, o agrupamento por kind e' do controlador/9.16);
//! - NBT: `serialize` grava `"Tank" + index` como compound
//!   `{ id: string, amount: int }` apenas para tanques nao vazios (formato
//!   equivalente ao `ChemicalStack.CODEC` do Mekanism; `amount` satura em
//!   `i32::MAX` porque o amount do stack Java e' int); `deserialize` le
//!   `"Tank" + index` de cada tanque e chama `set` (chave ausente, entrada
//!   invalida ou id desconhecido limpa o tanque; `amount` aceita
//!   int/long/short/byte; chaves extras e indices alem de `size()` sao
//!   ignorados); notifica so os tanques que mudam. O formato `"Mana"` long
//!   e os mapas `acquired`/`display` do Essentia sao especificos de addon
//!   (9.48);
//! - `display_name`/`color`: seguem os defaults da interface Java
//!   `MultiblockResourceStorage`: `displayName(index)` devolve `""` para
//!   indice invalido, recurso vazio ou sem tipo registrado (`type == null`);
//!   `color(index)` devolve `0xFFFFFFFF` so para indice invalido ou sem tipo
//!   registrado (`type == null`) — com hook/tipo, chama `color(resourceId)`
//!   mesmo com o recurso vazio (o default nao faz curto-circuito no id
//!   vazio). Os hooks `display_name`/`color` mapeiam
//!   `type.displayName`/`type.color` quando ha tipo registrado;
//!   `drain_container`/`fill_container` seguem o default da interface Java
//!   (devolvem a pilha inalterada); os hooks opcionais
//!   [`ResourceStorageHooks::drain_container`]/[`ResourceStorageHooks::fill_container`]
//!   permitem a um addon (9.48) converter containers de item do recurso do
//!   seu kind.
//!
//! Contrato de interface (P3-6): [`ResourceStorageContract`] espelha
//! `MultiblockResourceStorage.java` inteiro, incluindo todos os metodos
//! default (`space`, `per_resource_space`, `requires_space_to_start`,
//! `index_of`, `drain_container`, `fill_container`, `display_name`, `color`)
//! e as assinaturas de `insert`/`extract`/`set`/`allows_port`/`snapshot`/
//! `restore`/`serialize`/`deserialize`. O [`MultiblockResourceStorage`]
//! concreto implementa o contrato delegando aos seus metodos. `[API]` P3-6:
//! `createStorage` continua devolvendo o storage generico concreto (nao ha
//! como um addon em outro `.hmod` fornecer um backend proprio nem um trait
//! object de storage cruzar a fronteira do mod); `allows_port` recebe
//! `&dyn BlockQuery` porque o matcher de tag do Rust precisa do host, e
//! `set` devolve `bool` (mudou ou nao) em vez de `void`.
//!
//! Diferencas documentadas: `Clone` compartilha estado/callback via `Arc`
//! (Java e' referencia); notificacao imediata apos soltar o mutex (sem
//! transacao/snapshot journal do NeoForge/Mekanism; P3-3 `[API]`: o Horizon
//! nao expoe journal nem hook de close/root-commit para storage do mod, so
//! cobre storages do host, entao abort externo nao reverte/cale recursos);
//! ao contrario do `ManaStorage` (que devolve `"mana"` sempre), tanque vazio
//! expoe `resource_id` `""` como o `MekanismChemicalStorage`; a config
//! single-object do `ManaStorage` (`{ "capacity": ... }` sem `tanks`) e o
//! Essentia com backend proprio ficam para os storages de addon (9.48).
//!
//! ## Itens (Fase 9B, 9.14)
//!
//! [`MultiblockItemHandler`] porta `MultiblockItemHandler.java` (extends
//! `RestrictedItemStackHandler` do Infinity Nexus Core). No Horizon os itens
//! do BE vivem em `ModBlockEntityFields.items` (`Vec<Option<ItemStack>>`), e
//! como o `RestrictedItemStackHandler` do core Rust, o handler e' a politica
//! de slots (lista fixa de `ItemSlot`, limites, faces, trava e callback) que
//! opera sobre a slice `items` recebida em cada chamada; o estado persistido
//! continua no BE. Regras portadas:
//!
//! - `new(slots)` / `with_lock_provider(slots, provider)`: `limits`,
//!   `all_slots` e `face_slots` por direcao (slots com `insert_faces` ou
//!   `extract_faces` contendo a face); `restricted_insert`/`restricted_extract`
//!   sao os slots com o conjunto de faces vazio (`fromAutomation`);
//! - `get_slots_for_face(None)` devolve todos os slots; com direcao devolve os
//!   slots daquela face;
//! - `can_place_item_through_face(slot, stack, Some(dir))`: slot valido,
//!   `can_insert_from(dir)`, filtro (`ItemSlot::accepts` com `&dyn Host`) e
//!   trava (`SlotLock::matches`), sem checar contagem/limite (igual ao Java);
//! - `can_take_item_through_face(slot, stack, dir)`: ignora `stack`, exige
//!   slot valido e `can_extract_to(dir)`;
//! - `can_place_item(slot, stack)`: filtro, trava, `limit = min(slot.limit,
//!   max_stack do stack)` e o stack cabe (vazio, item diferente ou soma
//!   `<= limit`);
//! - `insert_item`: filtro/trava, item/componentes compativeis com o atual,
//!   limite do slot (`min(slot.limit, max_stack)`), delega ao comportamento do
//!   `RestrictedItemStackHandler` base (limite 64, `fromAutomation` nos slots
//!   sem `insert_faces`, notificacao unica); devolve o restante (`None` = vazio);
//! - `extract_item`: recusa `fromAutomation` em slot sem `extract_faces`,
//!   extrai `min(amount, count)`, simula sem mutar/notificar; com slot nao
//!   vazio e `amount == 0` fora de simulacao notifica sem mutar e devolve
//!   `None` (o `shrink(0)` + `onContentsChanged` do Java), e notifica em
//!   mudanca real;
//! - `set_item`: indice invalido e' no-op; vazio limpa e notifica; nao vazio
//!   exige filtro/trava e `count <= limit` e notifica;
//! - `set_item`/`insert_item` usam `ItemStack` nao vazio (`Option<ItemStack>`
//!   representa `ItemStack.EMPTY`); `remove_item`, `remove_item_no_update`,
//!   `clear_content`, `count_item`, `get_item`, `is_empty`, `set_changed`,
//!   `get_slot_limit`, `get_max_stack_size` (64), `size`/`container_size` e
//!   `is_slot_restricted_for_insert/extract` completam o contrato herdado;
//! - [`SlotLock`] foi portado em `definitions/types.rs` (contagem normalizada
//!   para 1, `matches` por item+componentes, `key()` com `#indice` para id em
//!   branco, `PartialEq` ignorando contagem) e sera ligado ao BE na 9.22.
//!
//! Diferencas documentadas: o handler e' sem estado (os itens sao a slice
//! recebida, como no `RestrictedItemStackHandler` do core; o Java guarda o
//! array `stacks` internamente e e' trocado no `replaceInventory` da 9.21);
//! `Host` e' passado explicitamente nos metodos que dependem de registro/tags
//! (filtros e max stack), porque closures `'static` do core nao capturam o
//! host; indices sao `usize` (indices negativos do Java ficam fora da API, e
//! indices `>= size` ou alem da slice sao tratados como invalidos/no-op em
//! vez de estourar arrays); `extract_item`/`remove_item` seguem o Java no
//! `amount == 0`: slot nao vazio notifica depois do `shrink(0)` (e devolve
//! vazio); `extract_item` em simulacao e slot vazio/indice invalido nao
//! notificam; sem
//! `TransactionContext` (a notificacao imediata e' o mesmo criterio das
//! outras storages da 9B; rollback fica na 9.19); `fromAutomation` e'
//! parametro booleano explicito em `insert_item`/`extract_item`, como no Java.

use std::sync::{Arc, Mutex, MutexGuard};

use mod_api::serde_json::Value as Json;
use mod_api::{
    BlockState, Compound, Components, Direction, FluidIdentity, FluidResource, FluidStack, Host,
    ItemKey, ItemStack, ResourceHandler, ServerHost, StructureRotation, Tag, Text, Transaction,
};

use infinity_nexus_core::utils::{compound_get, copy_with_count, effective_max_stack_size};

use crate::components::StoredResource;
use crate::definitions::parse::{parse_port_selector, RegistrySnapshot};
use crate::definitions::types::{
    FaceSet, FluidTank, ItemSlot, PortSelector, ResourceTankInfo, SlotLock,
};
use crate::processing::ResourceStorage;
use crate::query::BlockQuery;

/// Chave do compound de energia (`output.child("energy")` no
/// `MultiblockPersistenceController`) e do valor inteiro dentro dele
/// (`SimpleEnergyHandler.serialize/deserialize`).
pub const NBT_KEY: &str = "energy";

/// `Runnable onChanged` do `MultiblockEnergyStorage` (recebe o `previousAmount`
/// de `onEnergyChanged`).
pub type EnergyChangeCallback = Arc<dyn Fn(i32) + Send + Sync>;

/// `MultiblockEnergyStorage extends SimpleEnergyHandler`.
#[derive(Clone)]
pub struct MultiblockEnergyStorage {
    id: String,
    energy: i32,
    capacity: i32,
    max_receive: i32,
    max_extract: i32,
    on_changed: Option<EnergyChangeCallback>,
}

impl std::fmt::Debug for MultiblockEnergyStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiblockEnergyStorage")
            .field("id", &self.id)
            .field("energy", &self.energy)
            .field("capacity", &self.capacity)
            .field("max_receive", &self.max_receive)
            .field("max_extract", &self.max_extract)
            .field("on_changed", &self.on_changed.is_some())
            .finish()
    }
}

fn check_non_negative(value: i32, what: &str) {
    assert!(value >= 0, "{what} must be non-negative, got {value}");
}

impl MultiblockEnergyStorage {
    /// `new MultiblockEnergyStorage(id, capacity, maxReceive, maxExtract, onChanged)`
    /// sem callback (energia inicial 0).
    pub fn new(
        id: impl Into<String>,
        capacity: i32,
        max_receive: i32,
        max_extract: i32,
    ) -> Self {
        check_non_negative(capacity, "capacity");
        check_non_negative(max_receive, "max_receive");
        check_non_negative(max_extract, "max_extract");
        Self {
            id: id.into(),
            energy: 0,
            capacity,
            max_receive,
            max_extract,
            on_changed: None,
        }
    }

    /// Igual a [`Self::new`], com o `onChanged` do Java: chamado com o
    /// `previousAmount` sempre que `set`/`receive`/`extract` mudam a energia.
    pub fn with_on_changed(
        id: impl Into<String>,
        capacity: i32,
        max_receive: i32,
        max_extract: i32,
        on_changed: impl Fn(i32) + Send + Sync + 'static,
    ) -> Self {
        let mut storage = Self::new(id, capacity, max_receive, max_extract);
        storage.on_changed = Some(Arc::new(on_changed));
        storage
    }

    /// `id()`.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Energia guardada (`getAmountAsLong`/`getAmountAsInt`; o valor e' sempre
    /// um `int` nao-negativo, entao nao ha saturacao a fazer).
    pub fn amount(&self) -> i32 {
        self.energy
    }

    pub fn amount_as_long(&self) -> i64 {
        i64::from(self.energy)
    }

    pub fn amount_as_int(&self) -> i32 {
        self.energy
    }

    /// Capacidade (`getCapacityAsLong`/`getCapacityAsInt`).
    pub fn capacity(&self) -> i32 {
        self.capacity
    }

    pub fn capacity_as_long(&self) -> i64 {
        i64::from(self.capacity)
    }

    pub fn capacity_as_int(&self) -> i32 {
        self.capacity
    }

    /// Limite por operacao de entrada (`maxInsert`).
    pub fn max_receive(&self) -> i32 {
        self.max_receive
    }

    /// Limite por operacao de saida (`maxExtract`).
    pub fn max_extract(&self) -> i32 {
        self.max_extract
    }

    /// `SimpleEnergyHandler.set(amount)`: grava o valor cru (sem limitar a
    /// capacidade), exige nao-negativo e notifica `onEnergyChanged(previous)`
    /// quando o valor muda. Devolve `true` se mudou.
    pub fn set(&mut self, amount: i32) -> bool {
        check_non_negative(amount, "amount");
        if self.energy == amount {
            return false;
        }
        let previous = self.energy;
        self.energy = amount;
        self.on_energy_changed(previous);
        true
    }

    /// `SimpleEnergyHandler.insert(amount, transaction)` (`receiveEnergy` nas
    /// versoes antigas do NeoForge; a tarefa chama de `receive`): insere ate
    /// `max_receive`, limitado ao espaco livre (`capacity - energy`) e ao
    /// `amount`. Devolve o quanto entrou; notifica `onEnergyChanged(previous)`
    /// quando entra algo.
    pub fn receive(&mut self, amount: i32) -> i32 {
        check_non_negative(amount, "amount");
        let inserted = (self.capacity - self.energy).min(amount.min(self.max_receive));
        if inserted <= 0 {
            return 0;
        }
        let previous = self.energy;
        self.energy += inserted;
        self.on_energy_changed(previous);
        inserted
    }

    /// `SimpleEnergyHandler.extract(amount, transaction)` (`extractEnergy` nas
    /// versoes antigas): retira ate `max_extract`, limitado a energia guardada
    /// e ao `amount`. Devolve o quanto saiu; notifica `onEnergyChanged(previous)`
    /// quando sai algo.
    pub fn extract(&mut self, amount: i32) -> i32 {
        check_non_negative(amount, "amount");
        let extracted = self.energy.min(amount.min(self.max_extract));
        if extracted <= 0 {
            return 0;
        }
        let previous = self.energy;
        self.energy -= extracted;
        self.on_energy_changed(previous);
        extracted
    }

    /// `SimpleEnergyHandler.serialize`: escreve `energy` (int) no compound
    /// recebido (`output.child("energy")` no BE), sempre, mesmo zerado.
    pub fn serialize(&self, output: &mut Compound) {
        output.insert(NBT_KEY.into(), Tag::Int(self.energy));
    }

    /// `SimpleEnergyHandler.deserialize`: `energy = max(0, input["energy"])`,
    /// direto (pode ficar acima da capacidade) e sem notificar. Chave ausente
    /// ou nao numerica vira 0.
    pub fn deserialize(&mut self, input: &Compound) {
        self.energy = read_int_or(input, NBT_KEY, 0).max(0);
    }

    /// `onEnergyChanged(previousAmount)` do `MultiblockEnergyStorage`: roda o
    /// `onChanged` (no BE do Java, `onCapabilityChanged`).
    fn on_energy_changed(&self, previous_amount: i32) {
        if let Some(callback) = &self.on_changed {
            callback(previous_amount);
        }
    }
}

fn tag_i32(tag: &Tag) -> Option<i32> {
    match tag {
        Tag::Int(value) => Some(*value),
        Tag::Short(value) => Some(i32::from(*value)),
        Tag::Byte(value) => Some(i32::from(*value)),
        Tag::Long(value) => i32::try_from(*value).ok(),
        _ => None,
    }
}

fn read_int_or(compound: &Compound, key: &str, default: i32) -> i32 {
    compound_get(compound, key)
        .and_then(tag_i32)
        .unwrap_or(default)
}

// ---------------------------------------------------------------------------
// 9.12 MultiblockFluidHandler
// ---------------------------------------------------------------------------

/// Chave da lista de stacks no NBT (`StacksResourceHandler.VALUE_IO_KEY`).
pub const FLUID_NBT_KEY: &str = "stacks";

/// `Runnable onChanged` do `MultiblockFluidHandler` (sem argumentos).
pub type FluidChangeCallback = crate::callbacks::SharedCallback;

struct FluidHandlerInner {
    tanks: Vec<FluidTank>,
    /// `stacks` do `StacksResourceHandler`: um `Option<FluidStack>` por tanque
    /// (`None` = `FluidStack.EMPTY`). `deserialize` pode mudar o tamanho.
    stacks: Mutex<Vec<Option<FluidStack>>>,
    on_changed: FluidChangeCallback,
}

/// `MultiblockFluidHandler extends FluidStacksResourceHandler`.
///
/// `Clone` compartilha o estado (`Arc`), como a referencia do Java: o
/// handler original e as views `indexedAccess`/`manualAccess` veem as mesmas
/// mudancas.
#[derive(Clone)]
pub struct MultiblockFluidHandler {
    inner: Arc<FluidHandlerInner>,
}

impl std::fmt::Debug for MultiblockFluidHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiblockFluidHandler")
            .field("tanks", &self.inner.tanks)
            .field("stacks", &self.copy_to_list())
            .field("on_changed", &"<callback>")
            .finish()
    }
}

fn validate_fluid_tank(tank: &FluidTank) {
    assert!(!tank.id.trim().is_empty(), "Fluid tank id cannot be blank");
    assert!(tank.capacity >= 1, "Fluid tank capacity must be at least 1");
    assert!(
        tank.max_receive >= 0 && tank.max_extract >= 0,
        "Fluid tank transfer limits cannot be negative"
    );
}

fn check_fluid_index(index: usize, len: usize) {
    assert!(
        index < len,
        "Index {index} out of bounds for length {len}"
    );
}

pub(crate) fn saturated_i32(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

pub(crate) fn saturated_u32_from_i64(value: i64) -> u32 {
    value.clamp(0, i64::from(u32::MAX)) as u32
}

pub(crate) fn trait_amount(amount: u32) -> i32 {
    i32::try_from(amount).unwrap_or(i32::MAX)
}

/// Nome do fluido para `FluidFilter::matches`/NBT. Em teste o backend do
/// `FakeHost` nao tem `KeysBackend::fluid_key_id`, entao usa o nome da tabela
/// de registry (mesmo padrao do `infinity_nexus_cables`); em producao usa o
/// host do jogo. Ids nao resolvidos usam o nome guardado no host.
pub(crate) fn fluid_identity_id(host: &dyn Host, identity: FluidIdentity) -> String {
    match identity {
        FluidIdentity::Resolved(key) => {
            #[cfg(test)]
            {
                let _ = host;
                mod_api::__private::fluid_identity_name(FluidIdentity::Resolved(key))
            }
            #[cfg(not(test))]
            {
                key.id(host)
            }
        }
        FluidIdentity::Unresolved(unresolved) => unresolved.id(host),
        _ => String::new(),
    }
}

/// `Codec.INT.read` sobre `NbtOps.getNumberValue` + `ExtraCodecs.POSITIVE_INT`:
/// aceita qualquer tag numerica; `Long` sofre o wrap de `Number.intValue`
/// (`(int) long`), `Float`/`Double` truncam para zero e saturam como o cast
/// Java (`NaN` -> 0); exige o resultado em `1..=i32::MAX`.
fn positive_fluid_amount(tag: &Tag) -> Option<i32> {
    let value = match tag {
        Tag::Int(value) => *value,
        Tag::Short(value) => i32::from(*value),
        Tag::Byte(value) => i32::from(*value),
        Tag::Long(value) => *value as i32,
        Tag::Float(bits) => f32::from_bits(*bits) as i32,
        Tag::Double(bits) => f64::from_bits(*bits) as i32,
        _ => return None,
    };
    (value > 0).then_some(value)
}

fn fluid_stack_to_compound(host: &dyn Host, stack: &FluidStack) -> Compound {
    let mut compound = Compound::new();
    let id = fluid_identity_id(host, stack.fluid);
    compound.insert("id".into(), Tag::String(id.as_str().into()));
    compound.insert(
        "amount".into(),
        Tag::Int(saturated_i32(i64::from(stack.amount))),
    );
    if let Some(components) = stack.components.as_deref() {
        if !components.as_nbt().is_empty() {
            compound.insert(
                "components".into(),
                Tag::Compound(components.as_nbt().clone()),
            );
        }
    }
    compound
}

fn parse_fluid_stack_entry(host: &dyn Host, tag: &Tag) -> Result<Option<FluidStack>, String> {
    let Tag::Compound(compound) = tag else {
        return Err("expected compound".to_string());
    };
    if compound.is_empty() {
        return Ok(None);
    }
    let raw_id = match compound_get(compound, "id") {
        Some(Tag::String(text)) => text.to_string_lossy(),
        Some(_) => return Err("'id' must be a string".to_string()),
        None => return Err("missing 'id'".to_string()),
    };
    // `Identifier.CODEC` (`Identifier.read`): valida e aplica o namespace
    // default `minecraft:` antes do lookup no registro.
    let id = mod_api::Identifier::parse(&raw_id)
        .map_err(|_| format!("Not a valid resource location: {raw_id}"))?
        .to_string();
    if id == "minecraft:empty" {
        return Err("Fluid must not be minecraft:empty".to_string());
    }
    let key = host
        .fluid_key(&id)
        .ok_or_else(|| format!("unknown fluid '{id}'"))?;
    let amount = match compound_get(compound, "amount") {
        Some(tag) => positive_fluid_amount(tag)
            .ok_or_else(|| "fluid 'amount' must be a positive int".to_string())?,
        None => return Err("missing 'amount'".to_string()),
    };
    let components = match compound_get(compound, "components") {
        None => None,
        Some(Tag::Compound(patch)) => {
            if patch.is_empty() {
                None
            } else {
                Some(Box::new(Components::from(patch.clone())))
            }
        }
        Some(_) => return Err("'components' must be a compound".to_string()),
    };
    Ok(Some(FluidStack {
        fluid: FluidIdentity::Resolved(key),
        amount: amount as u32,
        components,
    }))
}

impl MultiblockFluidHandler {
    /// `new MultiblockFluidHandler(tanks, onChanged)` com todos os tanques
    /// vazios. Os tanques sao validados com as mesmas regras do record
    /// `FluidTank` do Java (panic com a mensagem original).
    pub fn new(tanks: Vec<FluidTank>, on_changed: impl Fn() + Send + Sync + 'static) -> Self {
        Self::with_callback(tanks, Arc::new(on_changed))
    }

    /// Igual a [`Self::new`], recebendo o callback ja em `Arc` para compartilhar
    /// com outros donos.
    pub fn with_callback(tanks: Vec<FluidTank>, on_changed: FluidChangeCallback) -> Self {
        for tank in &tanks {
            validate_fluid_tank(tank);
        }
        let size = tanks.len();
        Self {
            inner: Arc::new(FluidHandlerInner {
                tanks,
                stacks: Mutex::new(vec![None; size]),
                on_changed,
            }),
        }
    }

    fn stacks_guard(&self) -> MutexGuard<'_, Vec<Option<FluidStack>>> {
        self.inner
            .stacks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn notify_changed(&self) {
        self.inner.on_changed.call();
    }

    /// `tank(int index)`.
    pub fn tank(&self, index: usize) -> &FluidTank {
        &self.inner.tanks[index]
    }

    /// Lista fixa de tanques (copia validada no construtor).
    pub fn tanks(&self) -> &[FluidTank] {
        &self.inner.tanks
    }

    /// `indexOf(String id)`: id exato do tanque, ou -1.
    pub fn index_of(&self, id: &str) -> i32 {
        for (index, tank) in self.inner.tanks.iter().enumerate() {
            if tank.id == id {
                return i32::try_from(index).unwrap_or(i32::MAX);
            }
        }
        -1
    }

    /// `size()`: tamanho da lista de stacks (pode divergir de `tanks` depois
    /// de um `deserialize` que redimensionou).
    pub fn size(&self) -> usize {
        self.stacks_guard().len()
    }

    /// `copyToList()`.
    pub fn copy_to_list(&self) -> Vec<Option<FluidStack>> {
        self.stacks_guard().clone()
    }

    /// `getResourceAsLong`/`getResource`: `None` para tanque vazio.
    pub fn resource(&self, index: usize) -> Option<FluidResource> {
        let stacks = self.stacks_guard();
        check_fluid_index(index, stacks.len());
        stacks[index].as_ref().map(FluidResource::of)
    }

    /// `getAmountAsLong(index)`.
    pub fn amount_as_long(&self, index: usize) -> i64 {
        let stacks = self.stacks_guard();
        check_fluid_index(index, stacks.len());
        stacks[index]
            .as_ref()
            .map_or(0, |stack| i64::from(stack.amount))
    }

    /// `getAmountAsInt(index)`: `Ints.saturatedCast`.
    pub fn amount_as_int(&self, index: usize) -> i32 {
        saturated_i32(self.amount_as_long(index))
    }

    /// `getCapacity(index, resource)` (protegido; `tanks.get(index).capacity()`).
    pub fn capacity(&self, index: usize) -> i32 {
        self.inner.tanks[index].capacity
    }

    /// `getCapacityAsLong(index, resource)`: recurso vazio devolve a
    /// capacidade do tanque (mesmo com filtro); recurso concreto invalido
    /// devolve 0.
    pub fn capacity_as_long(
        &self,
        host: &dyn Host,
        index: usize,
        resource: Option<&FluidResource>,
    ) -> i64 {
        check_fluid_index(index, self.size());
        if resource.is_none() || self.is_valid(host, index, resource) {
            i64::from(self.capacity(index))
        } else {
            0
        }
    }

    /// `getCapacityAsInt(index, resource)`.
    pub fn capacity_as_int(
        &self,
        host: &dyn Host,
        index: usize,
        resource: Option<&FluidResource>,
    ) -> i32 {
        saturated_i32(self.capacity_as_long(host, index, resource))
    }

    /// `isValid(index, resource)`: `tanks.get(index).accepts(resource)`.
    pub fn is_valid(
        &self,
        host: &dyn Host,
        index: usize,
        resource: Option<&FluidResource>,
    ) -> bool {
        let tank = &self.inner.tanks[index];
        if tank.filter.is_none() {
            return true;
        }
        match resource {
            // `FluidResource.EMPTY` tem `getFluid() == Fluids.EMPTY` e o holder
            // `minecraft:empty`: compara como o filtro faria com esse id.
            None => tank.accepts(host, "minecraft:empty"),
            Some(resource) => {
                let fluid_id = fluid_identity_id(host, *resource.fluid());
                tank.accepts(host, &fluid_id)
            }
        }
    }

    /// `insert(index, resource, amount, transaction)` limitado por
    /// `maxReceive` do tanque.
    pub fn insert(
        &self,
        host: &dyn Host,
        index: usize,
        resource: Option<&FluidResource>,
        amount: i32,
    ) -> i32 {
        let limit = self.inner.tanks[index].max_receive;
        if limit == 0 {
            return 0;
        }
        self.insert_base(host, index, resource, amount.min(limit))
    }

    /// `extract(index, resource, amount, transaction)` limitado por
    /// `maxExtract` do tanque.
    pub fn extract(
        &self,
        index: usize,
        resource: Option<&FluidResource>,
        amount: i32,
    ) -> i32 {
        let limit = self.inner.tanks[index].max_extract;
        if limit == 0 {
            return 0;
        }
        self.extract_base(index, resource, amount.min(limit))
    }

    /// `insertUnlimited` (privado no Java; usado pelas views manuais).
    pub fn insert_unlimited(
        &self,
        host: &dyn Host,
        index: usize,
        resource: Option<&FluidResource>,
        amount: i32,
    ) -> i32 {
        self.insert_base(host, index, resource, amount)
    }

    /// `extractUnlimited` (privado no Java; usado pelas views manuais).
    pub fn extract_unlimited(
        &self,
        index: usize,
        resource: Option<&FluidResource>,
        amount: i32,
    ) -> i32 {
        self.extract_base(index, resource, amount)
    }

    fn insert_base(
        &self,
        host: &dyn Host,
        index: usize,
        resource: Option<&FluidResource>,
        amount: i32,
    ) -> i32 {
        let mut stacks = self.stacks_guard();
        check_fluid_index(index, stacks.len());
        let Some(resource) = resource else {
            panic!("Expected resource to be non-empty: empty");
        };
        if amount < 0 {
            panic!("Expected value to be non-negative: {amount}");
        }
        let current_amount = stacks[index]
            .as_ref()
            .map_or(0i64, |stack| i64::from(stack.amount));
        let matches = stacks[index]
            .as_ref()
            .is_some_and(|stack| resource.matches(stack));
        if !(current_amount == 0 || matches) {
            return 0;
        }
        if !self.is_valid(host, index, Some(resource)) {
            return 0;
        }
        let capacity = i64::from(self.inner.tanks[index].capacity);
        let inserted = i64::from(amount).min(capacity - current_amount);
        if inserted <= 0 {
            return 0;
        }
        let new_amount =
            u32::try_from(current_amount + inserted).expect("fluid amount fits u32");
        stacks[index] = Some(resource.to_stack(new_amount));
        drop(stacks);
        self.notify_changed();
        inserted as i32
    }

    fn extract_base(
        &self,
        index: usize,
        resource: Option<&FluidResource>,
        amount: i32,
    ) -> i32 {
        let mut stacks = self.stacks_guard();
        check_fluid_index(index, stacks.len());
        let Some(resource) = resource else {
            panic!("Expected resource to be non-empty: empty");
        };
        if amount < 0 {
            panic!("Expected value to be non-negative: {amount}");
        }
        let Some(current) = stacks[index].as_ref() else {
            return 0;
        };
        if !resource.matches(current) {
            return 0;
        }
        let current_amount = i64::from(current.amount);
        let extracted = i64::from(amount).min(current_amount);
        if extracted <= 0 {
            return 0;
        }
        let remaining = current_amount - extracted;
        stacks[index] = if remaining == 0 {
            None
        } else {
            Some(resource.to_stack(
                u32::try_from(remaining).expect("fluid amount fits u32"),
            ))
        };
        drop(stacks);
        self.notify_changed();
        extracted as i32
    }

    /// Snapshot de todos os tanques (`recurso`, `quantidade`) para rollback
    /// de simulacoes do quick-move (o runtime nao participa do journal do
    /// host).
    pub fn snapshot_tanks(&self) -> Vec<(Option<FluidResource>, i32)> {
        let size = self.size();
        (0..size)
            .map(|index| (self.resource(index), self.amount_as_int(index)))
            .collect()
    }

    /// Restaura tanques capturados por [`Self::snapshot_tanks`].
    pub fn restore_tanks(&self, snapshot: &[(Option<FluidResource>, i32)]) {
        let size = self.size();
        for (index, (resource, amount)) in snapshot.iter().enumerate().take(size) {
            self.set(index, resource.as_ref(), *amount);
        }
    }

    /// `set(index, resource, amount)`: grava cru (sem limite de capacidade e
    /// sem filtro), sempre notifica `onChanged` (mesmo valor igual).
    pub fn set(&self, index: usize, resource: Option<&FluidResource>, amount: i32) {
        if amount < 0 {
            panic!("Expected value to be non-negative: {amount}");
        }
        if resource.is_none() && amount > 0 {
            panic!("Resource is empty but the amount is positive: {amount}");
        }
        let new_stack = match (resource, amount) {
            (_, 0) => None,
            (Some(resource), amount) => Some(resource.to_stack(amount as u32)),
            (None, _) => None,
        };
        {
            let mut stacks = self.stacks_guard();
            check_fluid_index(index, stacks.len());
            stacks[index] = new_stack;
        }
        self.notify_changed();
    }

    /// `serialize`: escreve `stacks` (lista de compounds, `{}` para vazio).
    pub fn serialize(&self, host: &dyn Host, output: &mut Compound) {
        let stacks = self.stacks_guard();
        let list = stacks
            .iter()
            .map(|stack| {
                Tag::Compound(match stack {
                    Some(stack) if stack.amount > 0 => fluid_stack_to_compound(host, stack),
                    _ => Compound::new(),
                })
            })
            .collect();
        output.insert(FLUID_NBT_KEY.into(), Tag::List(list));
    }

    /// `deserialize`: espelha `input.read("stacks", OPTIONAL_CODEC.listOf())`.
    /// Chave ausente ou tag que nao seja lista preserva o estado (o `read`
    /// devolve `Optional.empty()` sem parcial). Para uma lista, o `ListCodec`
    /// devolve o parcial com apenas as entradas decodificadas com sucesso:
    /// cada entrada invalida e' registrada em log e descartada, as validas
    /// (inclusive `{}` -> vazio) permanecem na ordem, a lista filtrada
    /// substitui `stacks` e pode redimensionar (lista vazia ou toda invalida
    /// zera `size()`). Nunca notifica.
    pub fn deserialize(&self, host: &dyn Host, input: &Compound) {
        let Some(tag) = compound_get(input, FLUID_NBT_KEY) else {
            return;
        };
        let Tag::List(entries) = tag else {
            log::warn!(
                "MultiblockFluidHandler: expected list at '{FLUID_NBT_KEY}', keeping previous contents"
            );
            return;
        };
        let mut parsed = Vec::with_capacity(entries.len());
        for (index, entry) in entries.iter().enumerate() {
            match parse_fluid_stack_entry(host, entry) {
                Ok(stack) => parsed.push(stack),
                Err(error) => {
                    log::warn!(
                        "MultiblockFluidHandler: failed to decode '{FLUID_NBT_KEY}' entry at index {index} ({error}); dropping entry"
                    );
                }
            }
        }
        *self.stacks_guard() = parsed;
    }

    /// `indexedAccess(List<Integer>)`: view viva que delega ao handler e
    /// respeita os limites do tanque; nao valida indices na construcao.
    pub fn indexed_access(&self, indexes: Vec<usize>) -> IndexedFluidAccess {
        IndexedFluidAccess {
            handler: self.clone(),
            tanks: indexes,
        }
    }

    /// `manualAccess(int index)`: valida o indice contra `size()` na hora.
    pub fn manual_access(&self, index: usize) -> ManualFluidAccess {
        self.manual_access_indices(vec![index])
    }

    /// `manualAccess(List<Integer>)`: valida cada indice contra `size()` na
    /// hora (duplicados e ordem preservados) e ignora os limites do tanque.
    pub fn manual_access_indices(&self, indexes: Vec<usize>) -> ManualFluidAccess {
        let size = self.size();
        for &index in &indexes {
            check_fluid_index(index, size);
        }
        ManualFluidAccess {
            handler: self.clone(),
            tanks: indexes,
        }
    }

    /// `manualAccessAll()`: `0..size()`.
    pub fn manual_access_all(&self) -> ManualFluidAccess {
        self.manual_access_indices((0..self.size()).collect())
    }
}

/// View viva de `indexedAccess(List<Integer>)`.
#[derive(Clone, Debug)]
pub struct IndexedFluidAccess {
    handler: MultiblockFluidHandler,
    tanks: Vec<usize>,
}

impl IndexedFluidAccess {
    fn tank(&self, slot: usize) -> usize {
        self.tanks[slot]
    }

    /// `size()` da view: quantidade de indices (duplicados contam).
    pub fn size(&self) -> usize {
        self.tanks.len()
    }

    pub fn resource(&self, slot: usize) -> Option<FluidResource> {
        self.handler.resource(self.tank(slot))
    }

    pub fn amount_as_long(&self, slot: usize) -> i64 {
        self.handler.amount_as_long(self.tank(slot))
    }

    pub fn amount_as_int(&self, slot: usize) -> i32 {
        saturated_i32(self.amount_as_long(slot))
    }

    pub fn capacity_as_long(
        &self,
        host: &dyn Host,
        slot: usize,
        resource: Option<&FluidResource>,
    ) -> i64 {
        self.handler
            .capacity_as_long(host, self.tank(slot), resource)
    }

    pub fn capacity_as_int(
        &self,
        host: &dyn Host,
        slot: usize,
        resource: Option<&FluidResource>,
    ) -> i32 {
        saturated_i32(self.capacity_as_long(host, slot, resource))
    }

    pub fn is_valid(
        &self,
        host: &dyn Host,
        slot: usize,
        resource: Option<&FluidResource>,
    ) -> bool {
        self.handler.is_valid(host, self.tank(slot), resource)
    }

    pub fn insert(
        &self,
        host: &dyn Host,
        slot: usize,
        resource: Option<&FluidResource>,
        amount: i32,
    ) -> i32 {
        self.handler
            .insert(host, self.tank(slot), resource, amount)
    }

    pub fn extract(&self, slot: usize, resource: Option<&FluidResource>, amount: i32) -> i32 {
        self.handler.extract(self.tank(slot), resource, amount)
    }
}

/// View viva de `manualAccess(...)`: consultas/validade/capacidade delegam ao
/// handler; `insert`/`extract` ignoram `maxReceive`/`maxExtract`.
#[derive(Clone, Debug)]
pub struct ManualFluidAccess {
    handler: MultiblockFluidHandler,
    tanks: Vec<usize>,
}

impl ManualFluidAccess {
    fn tank(&self, slot: usize) -> usize {
        self.tanks[slot]
    }

    pub fn size(&self) -> usize {
        self.tanks.len()
    }

    pub fn resource(&self, slot: usize) -> Option<FluidResource> {
        self.handler.resource(self.tank(slot))
    }

    pub fn amount_as_long(&self, slot: usize) -> i64 {
        self.handler.amount_as_long(self.tank(slot))
    }

    pub fn amount_as_int(&self, slot: usize) -> i32 {
        saturated_i32(self.amount_as_long(slot))
    }

    pub fn capacity_as_long(
        &self,
        host: &dyn Host,
        slot: usize,
        resource: Option<&FluidResource>,
    ) -> i64 {
        self.handler
            .capacity_as_long(host, self.tank(slot), resource)
    }

    pub fn capacity_as_int(
        &self,
        host: &dyn Host,
        slot: usize,
        resource: Option<&FluidResource>,
    ) -> i32 {
        saturated_i32(self.capacity_as_long(host, slot, resource))
    }

    pub fn is_valid(
        &self,
        host: &dyn Host,
        slot: usize,
        resource: Option<&FluidResource>,
    ) -> bool {
        self.handler.is_valid(host, self.tank(slot), resource)
    }

    pub fn insert(
        &self,
        host: &dyn Host,
        slot: usize,
        resource: Option<&FluidResource>,
        amount: i32,
    ) -> i32 {
        self.handler
            .insert_unlimited(host, self.tank(slot), resource, amount)
    }

    pub fn extract(&self, slot: usize, resource: Option<&FluidResource>, amount: i32) -> i32 {
        self.handler
            .extract_unlimited(self.tank(slot), resource, amount)
    }
}

macro_rules! impl_fluid_resource_handler {
    ($ty:ty) => {
        impl ResourceHandler<FluidResource> for $ty {
            fn size(&self, _host: &mut dyn ServerHost) -> usize {
                <$ty>::size(self)
            }

            fn resource(
                &self,
                _host: &mut dyn ServerHost,
                index: usize,
            ) -> Option<FluidResource> {
                <$ty>::resource(self, index)
            }

            fn amount(&self, _host: &mut dyn ServerHost, index: usize) -> u32 {
                saturated_u32_from_i64(<$ty>::amount_as_long(self, index))
            }

            fn capacity(
                &self,
                host: &mut dyn ServerHost,
                index: usize,
                resource: &FluidResource,
            ) -> u32 {
                let host_ref: &dyn Host = &*host;
                saturated_u32_from_i64(<$ty>::capacity_as_long(
                    self,
                    host_ref,
                    index,
                    Some(resource),
                ))
            }

            fn is_valid(
                &self,
                host: &mut dyn ServerHost,
                index: usize,
                resource: &FluidResource,
            ) -> bool {
                let host_ref: &dyn Host = &*host;
                <$ty>::is_valid(self, host_ref, index, Some(resource))
            }

            fn insert(
                &self,
                host: &mut dyn ServerHost,
                _tx: &Transaction,
                index: usize,
                resource: &FluidResource,
                amount: u32,
            ) -> u32 {
                let host_ref: &dyn Host = &*host;
                let inserted = <$ty>::insert(
                    self,
                    host_ref,
                    index,
                    Some(resource),
                    trait_amount(amount),
                );
                u32::try_from(inserted).unwrap_or(0)
            }

            fn extract(
                &self,
                _host: &mut dyn ServerHost,
                _tx: &Transaction,
                index: usize,
                resource: &FluidResource,
                amount: u32,
            ) -> u32 {
                let extracted = <$ty>::extract(self, index, Some(resource), trait_amount(amount));
                u32::try_from(extracted).unwrap_or(0)
            }
        }
    };
}

impl_fluid_resource_handler!(MultiblockFluidHandler);
impl_fluid_resource_handler!(IndexedFluidAccess);
impl_fluid_resource_handler!(ManualFluidAccess);

// ---------------------------------------------------------------------------
// 9.13 MultiblockResourceStorage
// ---------------------------------------------------------------------------

/// `Runnable onChanged` do storage de recurso.
pub type ResourceChangeCallback = crate::callbacks::SharedCallback;

/// Consulta de tag de recurso (`#ns:tag`) injetada pelo dono/addon; recebe
/// `(tag, resource_id)` ja normalizados por `Identifier::parse`.
pub type ResourceTagMatcher = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;

/// Validacao de existencia de id de recurso (equivalente ao
/// `MekanismChemicals.resource` do addon); recebe o id normalizado e `false`
/// equivale a desconhecido/`EMPTY`.
pub type ResourceIdValidator = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Resolvedor canonico de id de recurso: recebe o id cru e devolve `Some(id)`
/// ja normalizado/validado (`DataResult.success` de
/// `MultiblockResourceType.validateResourceId`) ou `None` para invalido
/// (`DataResult.error`). Tambem e' o ponto de extensao local para o registro
/// de recursos de um addon (equivalente a `MekanismChemicals.parseId` +
/// `MekanismAPI.CHEMICAL_REGISTRY`), ja que o Horizon nao expoe registros
/// globais de recursos/quimicos/aspectos (P3-7 `[API]`).
pub type ResourceIdResolver = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Resolvedor de nome de exibicao (`MultiblockResourceType.displayName`)
/// devolvendo `Component` (`mod_api::Text`).
pub type ResourceDisplayName = Arc<dyn Fn(&str) -> Text + Send + Sync>;

/// Resolvedor de cor ARGB (`MultiblockResourceType.color`).
pub type ResourceColor = Arc<dyn Fn(&str) -> u32 + Send + Sync>;

/// `drainContainer(int index, ItemStack stack)` de addon: recebe o stack do
/// slot de recurso e devolve o stack depois de drenar recurso para o tanque
/// (default do Java devolve a pilha inalterada).
pub type ResourceContainerDrain = Arc<dyn Fn(usize, ItemStack) -> ItemStack + Send + Sync>;

/// `fillContainer(int index, ItemStack stack)` de addon: recebe o stack do
/// slot de recurso e devolve o stack preenchido com recurso do tanque
/// (default do Java devolve a pilha inalterada).
pub type ResourceContainerFill = Arc<dyn Fn(usize, ItemStack) -> ItemStack + Send + Sync>;

/// Hooks opcionais do storage generico (o registro `MultiblockAddons` entra
/// na 9.48; sem hooks o storage aceita qualquer `Identifier` valido e filtros
/// `#tag` nao casam).
#[derive(Clone, Default)]
pub struct ResourceStorageHooks {
    pub tag_matcher: Option<ResourceTagMatcher>,
    pub resource_validator: Option<ResourceIdValidator>,
    pub resource_resolver: Option<ResourceIdResolver>,
    pub display_name: Option<ResourceDisplayName>,
    pub color: Option<ResourceColor>,
    pub drain_container: Option<ResourceContainerDrain>,
    pub fill_container: Option<ResourceContainerFill>,
}

impl ResourceStorageHooks {
    pub fn with_tag_matcher(
        mut self,
        matcher: impl Fn(&str, &str) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.tag_matcher = Some(Arc::new(matcher));
        self
    }

    pub fn with_resource_validator(
        mut self,
        validator: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.resource_validator = Some(Arc::new(validator));
        self
    }

    /// Instala o resolvedor canonico (`validate_resource_id` do tipo de
    /// addon); quando presente tem precedencia sobre `resource_validator` e
    /// devolve o id ja normalizado sem reparsear (ex.: `"mana"`, ids de
    /// aspecto `thaumaturge:*`).
    pub fn with_resource_resolver(
        mut self,
        resolver: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        self.resource_resolver = Some(Arc::new(resolver));
        self
    }

    pub fn with_display_name(
        mut self,
        display_name: impl Fn(&str) -> Text + Send + Sync + 'static,
    ) -> Self {
        self.display_name = Some(Arc::new(display_name));
        self
    }

    pub fn with_color(mut self, color: impl Fn(&str) -> u32 + Send + Sync + 'static) -> Self {
        self.color = Some(Arc::new(color));
        self
    }

    pub fn with_drain_container(
        mut self,
        drain: impl Fn(usize, ItemStack) -> ItemStack + Send + Sync + 'static,
    ) -> Self {
        self.drain_container = Some(Arc::new(drain));
        self
    }

    pub fn with_fill_container(
        mut self,
        fill: impl Fn(usize, ItemStack) -> ItemStack + Send + Sync + 'static,
    ) -> Self {
        self.fill_container = Some(Arc::new(fill));
        self
    }
}

impl std::fmt::Debug for ResourceStorageHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResourceStorageHooks")
            .field("tag_matcher", &self.tag_matcher.is_some())
            .field("resource_validator", &self.resource_validator.is_some())
            .field("resource_resolver", &self.resource_resolver.is_some())
            .field("display_name", &self.display_name.is_some())
            .field("color", &self.color.is_some())
            .field("drain_container", &self.drain_container.is_some())
            .field("fill_container", &self.fill_container.is_some())
            .finish()
    }
}

/// Entrada de filtro de tanque de recurso
/// (`MekanismChemicalStorage.parseFilter`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceFilter {
    /// Identificador normalizado (`ns:path`).
    Id(String),
    /// Tag normalizada sem `#` (`ns:tag`).
    Tag(String),
}

/// Configuracao validada de um tanque de recurso.
#[derive(Clone, Debug)]
pub struct ResourceTankConfig {
    pub id: String,
    pub capacity: i64,
    pub max_receive: i64,
    pub max_extract: i64,
    /// Vazio = aceita qualquer recurso valido (filtro nulo/vazio do Java).
    pub filter: Vec<ResourceFilter>,
    /// Porta opcional (estilo `ManaStorage`); `None` permite qualquer porta.
    pub port: Option<PortSelector>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ResourceTankState {
    resource_id: String,
    amount: i64,
}

/// Backend local de um storage de recurso de addon (equivalente as
/// implementacoes Java `ManaStorage`, `EssentiaStorage`,
/// `MekanismChemicalStorage`). Quando presente em
/// [`MultiblockResourceStorage`], substitui o comportamento generico
/// multi-tanque em todas as operacoes do contrato, preservando a metadata de
/// tanques (`tank_id`/`capacity`/`max_receive`/`max_extract`) para
/// `sameTanks`, UI e capability.
///
/// `display_name`/`color` devolvem `None` para cair no default da interface
/// (`type == null`/`resourceId` vazio/`hooks`); `drain_container` e
/// `fill_container` seguem o default da interface (pilha inalterada) sem
/// capability do jogo (P3-7 `[API]`: Botania `ManaItem`/Mekanism chemical
/// capability nao existem no SDK do Horizon; backends locais injetam bridges
/// proprias).
pub trait ResourceStorageBackend: Send + Sync {
    fn amount(&self, index: usize) -> i64;
    fn resource_id(&self, index: usize) -> String;
    fn accepts(&self, index: usize, resource_id: &str) -> bool;

    /// `None` usa o default da interface Java (`max(0, capacity - amount)`);
    /// `Some(value)` sobrescreve (ex.: Essentia por aspecto).
    fn space(&self, index: usize, resource_id: &str) -> Option<i64> {
        let _ = (index, resource_id);
        None
    }

    fn per_resource_space(&self) -> bool {
        false
    }

    fn requires_space_to_start(&self) -> bool {
        false
    }

    fn insert(&self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64;
    fn extract(&self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64;
    fn set(&self, index: usize, resource_id: &str, amount: i64) -> bool;

    fn allows_port(
        &self,
        index: usize,
        query: &dyn BlockQuery,
        symbol: char,
        state: BlockState,
        rotation: StructureRotation,
    ) -> bool;

    fn snapshot(&self, kind: &str, tanks: &[ResourceTankConfig]) -> Vec<StoredResource>;
    fn restore(&self, stored: &[StoredResource], tanks: &[ResourceTankConfig]);
    fn serialize(&self, output: &mut Compound);
    fn deserialize(&self, input: &Compound);

    fn display_name(&self, index: usize, hooks: &ResourceStorageHooks) -> Option<Text> {
        let _ = (index, hooks);
        None
    }

    fn color(&self, index: usize, hooks: &ResourceStorageHooks) -> Option<u32> {
        let _ = (index, hooks);
        None
    }

    fn drain_container(&self, index: usize, stack: ItemStack) -> ItemStack {
        let _ = index;
        stack
    }

    fn fill_container(&self, index: usize, stack: ItemStack) -> ItemStack {
        let _ = index;
        stack
    }
}

struct ResourceStorageInner {
    kind: String,
    tanks: Vec<ResourceTankConfig>,
    contents: Mutex<Vec<ResourceTankState>>,
    on_changed: ResourceChangeCallback,
    hooks: ResourceStorageHooks,
    backend: Option<Arc<dyn ResourceStorageBackend>>,
}

/// `MultiblockResourceStorage` generico multi-tanque (ver docs do modulo).
#[derive(Clone)]
pub struct MultiblockResourceStorage {
    inner: Arc<ResourceStorageInner>,
}

/// Contrato de storage de recurso de addon, espelhando a interface Java
/// `MultiblockResourceStorage` (incluindo todos os metodos default).
///
/// No Java `MultiblockResourceType.createStorage` devolve esta interface,
/// permitindo que cada addon implemente um backend proprio (ex.:
/// `MekanismChemicalStorage`, `ManaStorage`, `EssentiaStorage`). Aqui
/// [`MultiblockResourceStorage`] e' o backend generico concreto que implementa
/// o contrato; `create_storage` continua devolvendo o tipo concreto (ver
/// `[API]` no cabecalho do modulo e em `addons.rs`).
///
/// Adaptacoes de assinatura documentadas:
/// - `set` devolve `bool` (se o estado mudou) em vez de `void`;
/// - `allows_port` recebe `&dyn BlockQuery` porque o `BlockMatcher` de tag de
///   bloco do Rust precisa consultar o host (o Java so recebe `BlockState`);
/// - `serialize`/`deserialize` usam `Compound` (NBT cru) no lugar de
///   `ValueOutput`/`ValueInput`.
///
/// Os defaults seguem linha a linha o Java: `space` = `max(0, capacity -
/// amount)`, `per_resource_space`/`requires_space_to_start` = `false`,
/// `index_of` percorre `tank_id`, `drain_container`/`fill_container` devolvem
/// a pilha, `display_name` consulta o tipo registrado em
/// [`crate::addons::MultiblockAddons`] (vazio se id vazio ou tipo ausente) e
/// `color` devolve `0xFFFFFFFF` sem tipo ou `type.color(resourceId)`.
pub trait ResourceStorageContract: Send + Sync {
    fn kind(&self) -> &str;
    fn size(&self) -> usize;
    fn tank_id(&self, index: usize) -> String;
    fn capacity(&self, index: usize) -> i64;
    fn amount(&self, index: usize) -> i64;
    fn resource_id(&self, index: usize) -> String;
    fn accepts(&self, index: usize, resource_id: &str) -> bool;

    fn space(&self, index: usize, resource_id: &str) -> i64 {
        let _ = resource_id;
        self.capacity(index)
            .saturating_sub(self.amount(index))
            .max(0)
    }

    fn per_resource_space(&self) -> bool {
        false
    }

    fn requires_space_to_start(&self) -> bool {
        false
    }

    fn insert(&self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64;
    fn extract(&self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64;

    fn set(&self, index: usize, resource_id: &str, amount: i64) -> bool;

    fn allows_port(
        &self,
        index: usize,
        query: &dyn BlockQuery,
        symbol: char,
        state: BlockState,
        rotation: StructureRotation,
    ) -> bool;

    fn snapshot(&self) -> Vec<StoredResource>;
    fn restore(&self, stored: &[StoredResource]);
    fn serialize(&self, output: &mut Compound);
    fn deserialize(&self, input: &Compound);

    fn index_of(&self, tank_id: &str) -> i32 {
        for index in 0..self.size() {
            if self.tank_id(index) == tank_id {
                return index as i32;
            }
        }
        -1
    }

    fn drain_container(&self, index: usize, stack: ItemStack) -> ItemStack {
        let _ = index;
        stack
    }

    fn fill_container(&self, index: usize, stack: ItemStack) -> ItemStack {
        let _ = index;
        stack
    }

    fn display_name(&self, index: usize) -> Text {
        let resource_id = self.resource_id(index);
        let Some(type_) = crate::addons::MultiblockAddons::get(self.kind()) else {
            return Text::default();
        };
        if resource_id.is_empty() {
            return Text::default();
        }
        type_.display_name(&resource_id)
    }

    fn color(&self, index: usize) -> u32 {
        match crate::addons::MultiblockAddons::get(self.kind()) {
            Some(type_) => type_.color(&self.resource_id(index)),
            None => 0xFFFF_FFFF,
        }
    }
}

fn validate_resource_kind(kind: &str) {
    assert!(!kind.trim().is_empty(), "Resource kind cannot be blank");
}

fn validate_resource_tank(tank: &ResourceTankConfig) {
    assert!(
        !tank.id.trim().is_empty(),
        "Resource tank id cannot be blank"
    );
    assert!(
        tank.capacity >= 1,
        "Resource tank capacity must be at least 1"
    );
    assert!(
        tank.max_receive >= 0 && tank.max_extract >= 0,
        "Resource tank transfer limits cannot be negative"
    );
}

pub(crate) fn json_primitive_text(value: &Json) -> Option<String> {
    match value {
        Json::String(text) => Some(text.clone()),
        Json::Number(number) => Some(number.to_string()),
        Json::Bool(value) => Some(value.to_string()),
        _ => None,
    }
}

pub(crate) fn json_as_i64(value: &Json) -> Option<i64> {
    match value {
        Json::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value.trunc() as i64)),
        Json::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn add_resource_filter(filters: &mut Vec<ResourceFilter>, element: &Json) {
    let Some(text) = json_primitive_text(element) else {
        return;
    };
    let value = text.trim();
    if value.is_empty() {
        return;
    }
    if let Some(tag) = value.strip_prefix('#') {
        if let Ok(id) = mod_api::Identifier::parse(tag) {
            filters.push(ResourceFilter::Tag(id.to_string()));
        }
        return;
    }
    if let Ok(id) = mod_api::Identifier::parse(value) {
        filters.push(ResourceFilter::Id(id.to_string()));
    }
}

pub(crate) fn parse_resource_filters(filter: Option<&Json>) -> Vec<ResourceFilter> {
    let Some(filter) = filter else {
        return Vec::new();
    };
    if filter.is_null() {
        return Vec::new();
    }
    let mut filters = Vec::new();
    match filter {
        Json::Array(entries) => {
            for entry in entries {
                add_resource_filter(&mut filters, entry);
            }
        }
        other => add_resource_filter(&mut filters, other),
    }
    filters
}

/// `MekanismChemicalStorage.parseConfig` + `port` do `ManaStorage`: le a
/// configuracao de tanques de um kind de recurso.
pub fn parse_resource_tanks(
    config: Option<&Json>,
    snapshot: &RegistrySnapshot,
) -> Vec<ResourceTankConfig> {
    let array = match config {
        Some(Json::Array(entries)) => Some(entries),
        Some(Json::Object(object)) => object.get("tanks").and_then(Json::as_array),
        _ => None,
    };
    let Some(array) = array else {
        return Vec::new();
    };
    let mut tanks = Vec::new();
    for element in array {
        let Json::Object(object) = element else {
            continue;
        };
        let id = object
            .get("id")
            .and_then(json_primitive_text)
            .unwrap_or_default();
        if id.trim().is_empty() {
            continue;
        }
        let capacity = object
            .get("capacity")
            .and_then(json_as_i64)
            .unwrap_or(0);
        if capacity < 1 {
            continue;
        }
        let max_receive = object
            .get("max_receive")
            .and_then(json_as_i64)
            .unwrap_or(capacity)
            .max(0);
        let max_extract = object
            .get("max_extract")
            .and_then(json_as_i64)
            .unwrap_or(capacity)
            .max(0);
        let filter = parse_resource_filters(object.get("filter"));
        let port = object
            .get("port")
            .filter(|value| {
                matches!(value, Json::String(_) | Json::Number(_) | Json::Bool(_))
            })
            .and_then(json_primitive_text)
            .and_then(|text| parse_port_selector(&text, snapshot));
        tanks.push(ResourceTankConfig {
            id,
            capacity,
            max_receive,
            max_extract,
            filter,
            port,
        });
    }
    tanks
}

/// Equivalente ao `describe(JsonElement config)` dos addons (Mekanism/Mana):
/// so os tanques validos, como `ResourceTankInfo`.
pub fn describe_resource_tanks(
    config: Option<&Json>,
    snapshot: &RegistrySnapshot,
) -> Vec<ResourceTankInfo> {
    parse_resource_tanks(config, snapshot)
        .into_iter()
        .map(|tank| ResourceTankInfo::new(tank.id, tank.capacity))
        .collect()
}

pub(crate) fn tag_i64(tag: &Tag) -> Option<i64> {
    match tag {
        Tag::Long(value) => Some(*value),
        Tag::Int(value) => Some(i64::from(*value)),
        Tag::Short(value) => Some(i64::from(*value)),
        Tag::Byte(value) => Some(i64::from(*value)),
        _ => None,
    }
}

fn parse_resource_nbt_entry(tag: &Tag) -> Option<(String, i64)> {
    let Tag::Compound(compound) = tag else {
        return None;
    };
    let id = match compound_get(compound, "id") {
        Some(Tag::String(text)) => text.to_string().ok()?,
        _ => return None,
    };
    let amount = compound_get(compound, "amount").and_then(tag_i64)?;
    if id.trim().is_empty() || amount <= 0 {
        return None;
    }
    Some((id, amount))
}

impl MultiblockResourceStorage {
    /// `new MultiblockResourceStorage(kind, tanks, onChanged)` com todos os
    /// tanques vazios e sem hooks.
    pub fn new(
        kind: impl Into<String>,
        tanks: Vec<ResourceTankConfig>,
        on_changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::with_callback(
            kind,
            tanks,
            Arc::new(on_changed),
            ResourceStorageHooks::default(),
        )
    }

    /// Igual a [`Self::new`], recebendo callback ja em `Arc` e os hooks.
    pub fn with_callback(
        kind: impl Into<String>,
        tanks: Vec<ResourceTankConfig>,
        on_changed: ResourceChangeCallback,
        hooks: ResourceStorageHooks,
    ) -> Self {
        let kind = kind.into();
        validate_resource_kind(&kind);
        for tank in &tanks {
            validate_resource_tank(tank);
        }
        let contents = vec![ResourceTankState::default(); tanks.len()];
        Self {
            inner: Arc::new(ResourceStorageInner {
                kind,
                tanks,
                contents: Mutex::new(contents),
                on_changed,
                hooks,
                backend: None,
            }),
        }
    }

    /// Constroi um storage de addon com backend local dedicado (Mana, Essentia,
    /// Mekanism) mantendo os tanques/metadata validados como no construtor
    /// generico.
    pub fn with_backend(
        kind: impl Into<String>,
        tanks: Vec<ResourceTankConfig>,
        on_changed: ResourceChangeCallback,
        hooks: ResourceStorageHooks,
        backend: Arc<dyn ResourceStorageBackend>,
    ) -> Self {
        let kind = kind.into();
        validate_resource_kind(&kind);
        for tank in &tanks {
            validate_resource_tank(tank);
        }
        let contents = vec![ResourceTankState::default(); tanks.len()];
        Self {
            inner: Arc::new(ResourceStorageInner {
                kind,
                tanks,
                contents: Mutex::new(contents),
                on_changed,
                hooks,
                backend: Some(backend),
            }),
        }
    }

    /// Configura os tanques a partir do JSON (`parse_resource_tanks`).
    pub fn from_config(
        kind: impl Into<String>,
        config: Option<&Json>,
        snapshot: &RegistrySnapshot,
        on_changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let tanks = parse_resource_tanks(config, snapshot);
        Self::new(kind, tanks, on_changed)
    }

    /// Igual a [`Self::from_config`], com hooks.
    pub fn from_config_with_hooks(
        kind: impl Into<String>,
        config: Option<&Json>,
        snapshot: &RegistrySnapshot,
        on_changed: impl Fn() + Send + Sync + 'static,
        hooks: ResourceStorageHooks,
    ) -> Self {
        let tanks = parse_resource_tanks(config, snapshot);
        Self::with_callback(kind, tanks, Arc::new(on_changed), hooks)
    }

    fn contents_guard(&self) -> MutexGuard<'_, Vec<ResourceTankState>> {
        self.inner
            .contents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn notify_changed(&self) {
        self.inner.on_changed.call();
    }

    fn resolve_resource_id(&self, resource_id: &str) -> Option<String> {
        if let Some(resolver) = &self.inner.hooks.resource_resolver {
            let canonical = resolver(resource_id)?;
            if canonical.trim().is_empty() {
                return None;
            }
            return Some(canonical);
        }
        if resource_id.trim().is_empty() {
            return None;
        }
        let id = mod_api::Identifier::parse(resource_id).ok()?.to_string();
        if let Some(validator) = &self.inner.hooks.resource_validator {
            if !validator(&id) {
                return None;
            }
        }
        Some(id)
    }

    fn filter_accepts(&self, index: usize, resource_id: &str) -> bool {
        let tank = &self.inner.tanks[index];
        if tank.filter.is_empty() {
            return true;
        }
        tank.filter.iter().any(|filter| match filter {
            ResourceFilter::Id(id) => id == resource_id,
            ResourceFilter::Tag(tag) => self
                .inner
                .hooks
                .tag_matcher
                .as_ref()
                .is_some_and(|matcher| matcher(tag, resource_id)),
        })
    }

    pub fn kind(&self) -> &str {
        &self.inner.kind
    }

    pub fn size(&self) -> usize {
        self.inner.tanks.len()
    }

    pub fn tank(&self, index: usize) -> &ResourceTankConfig {
        &self.inner.tanks[index]
    }

    pub fn tanks(&self) -> &[ResourceTankConfig] {
        &self.inner.tanks
    }

    pub fn tank_id(&self, index: usize) -> &str {
        &self.inner.tanks[index].id
    }

    pub fn capacity(&self, index: usize) -> i64 {
        self.inner.tanks[index].capacity
    }

    pub fn max_receive(&self, index: usize) -> i64 {
        self.inner.tanks[index].max_receive
    }

    pub fn max_extract(&self, index: usize) -> i64 {
        self.inner.tanks[index].max_extract
    }

    pub fn amount(&self, index: usize) -> i64 {
        if let Some(backend) = &self.inner.backend {
            return backend.amount(index);
        }
        self.contents_guard()[index].amount
    }

    pub fn resource_id(&self, index: usize) -> String {
        if let Some(backend) = &self.inner.backend {
            return backend.resource_id(index);
        }
        self.contents_guard()[index].resource_id.clone()
    }

    pub fn index_of(&self, tank_id: &str) -> i32 {
        for (index, tank) in self.inner.tanks.iter().enumerate() {
            if tank.id == tank_id {
                return i32::try_from(index).unwrap_or(i32::MAX);
            }
        }
        -1
    }

    pub fn space(&self, index: usize, resource_id: &str) -> i64 {
        if let Some(backend) = &self.inner.backend {
            if let Some(space) = backend.space(index, resource_id) {
                return space;
            }
        }
        let _ = resource_id;
        self.capacity(index)
            .saturating_sub(self.amount(index))
            .max(0)
    }

    pub fn per_resource_space(&self) -> bool {
        self.inner
            .backend
            .as_ref()
            .is_some_and(|backend| backend.per_resource_space())
    }

    pub fn requires_space_to_start(&self) -> bool {
        self.inner
            .backend
            .as_ref()
            .is_some_and(|backend| backend.requires_space_to_start())
    }

    pub fn accepts(&self, index: usize, resource_id: &str) -> bool {
        if let Some(backend) = &self.inner.backend {
            return backend.accepts(index, resource_id);
        }
        if index >= self.size() {
            return false;
        }
        let Some(id) = self.resolve_resource_id(resource_id) else {
            return false;
        };
        self.filter_accepts(index, &id)
    }

    /// `insert(index, resourceId, amount, simulate)`: devolve o movido.
    pub fn insert(&self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
        if let Some(backend) = &self.inner.backend {
            return backend.insert(index, resource_id, amount, simulate);
        }
        if index >= self.size() || amount <= 0 {
            return 0;
        }
        let Some(id) = self.resolve_resource_id(resource_id) else {
            return 0;
        };
        if !self.filter_accepts(index, &id) {
            return 0;
        }
        let limit = amount.min(i64::from(i32::MAX));
        let capacity = self.capacity(index);
        let moved = {
            let mut contents = self.contents_guard();
            let state = &mut contents[index];
            if state.amount > 0 && state.resource_id != id {
                return 0;
            }
            let space = capacity.saturating_sub(state.amount).max(0);
            let moved = limit.min(space);
            if moved <= 0 {
                return 0;
            }
            if !simulate {
                state.resource_id = id;
                state.amount = state.amount.saturating_add(moved);
            }
            moved
        };
        if !simulate {
            self.notify_changed();
        }
        moved
    }

    /// `extract(index, resourceId, amount, simulate)`: devolve o movido.
    pub fn extract(&self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
        if let Some(backend) = &self.inner.backend {
            return backend.extract(index, resource_id, amount, simulate);
        }
        if index >= self.size() || amount <= 0 {
            return 0;
        }
        let Some(id) = self.resolve_resource_id(resource_id) else {
            return 0;
        };
        let limit = amount.min(i64::from(i32::MAX));
        let moved = {
            let mut contents = self.contents_guard();
            let state = &mut contents[index];
            if state.amount <= 0 || state.resource_id != id {
                return 0;
            }
            let moved = limit.min(state.amount);
            if moved <= 0 {
                return 0;
            }
            if !simulate {
                state.amount -= moved;
                if state.amount == 0 {
                    state.resource_id.clear();
                }
            }
            moved
        };
        if !simulate {
            self.notify_changed();
        }
        moved
    }

    /// `drainContainer(index, stack)`: chama o backend de addon ou o hook
    /// quando presente; sem hook devolve a pilha inalterada (default da
    /// interface Java).
    pub fn drain_container(&self, index: usize, stack: ItemStack) -> ItemStack {
        if let Some(backend) = &self.inner.backend {
            return backend.drain_container(index, stack);
        }
        match &self.inner.hooks.drain_container {
            Some(drain) => drain(index, stack),
            None => stack,
        }
    }

    /// `fillContainer(index, stack)`: chama o backend de addon ou o hook
    /// quando presente; sem hook devolve a pilha inalterada (default da
    /// interface Java).
    pub fn fill_container(&self, index: usize, stack: ItemStack) -> ItemStack {
        if let Some(backend) = &self.inner.backend {
            return backend.fill_container(index, stack);
        }
        match &self.inner.hooks.fill_container {
            Some(fill) => fill(index, stack),
            None => stack,
        }
    }

    /// `set(index, resourceId, amount)`: grava o valor cru limitado a
    /// capacidade, sem consultar o filtro; devolve se o estado mudou.
    pub fn set(&self, index: usize, resource_id: &str, amount: i64) -> bool {
        if let Some(backend) = &self.inner.backend {
            return backend.set(index, resource_id, amount);
        }
        if index >= self.size() {
            return false;
        }
        let capacity = self.capacity(index);
        let (new_id, new_amount) = if amount <= 0 {
            (String::new(), 0)
        } else {
            let clamped = amount.min(capacity);
            match self.resolve_resource_id(resource_id) {
                Some(id) if clamped > 0 => (id, clamped),
                _ => (String::new(), 0),
            }
        };
        let changed = {
            let mut contents = self.contents_guard();
            let state = &mut contents[index];
            if state.resource_id == new_id && state.amount == new_amount {
                false
            } else {
                state.resource_id = new_id;
                state.amount = new_amount;
                true
            }
        };
        if changed {
            self.notify_changed();
        }
        changed
    }

    pub fn allows_port(
        &self,
        index: usize,
        query: &dyn BlockQuery,
        symbol: char,
        state: BlockState,
        rotation: StructureRotation,
    ) -> bool {
        if let Some(backend) = &self.inner.backend {
            return backend.allows_port(index, query, symbol, state, rotation);
        }
        let Some(tank) = self.inner.tanks.get(index) else {
            return false;
        };
        match &tank.port {
            Some(port) => port.matches(query, symbol, state, rotation),
            None => true,
        }
    }

    /// `snapshot()`: um `StoredResource` por tanque, inclusive vazios.
    pub fn snapshot(&self) -> Vec<StoredResource> {
        if let Some(backend) = &self.inner.backend {
            return backend.snapshot(&self.inner.kind, &self.inner.tanks);
        }
        let contents = self.contents_guard();
        self.inner
            .tanks
            .iter()
            .zip(contents.iter())
            .map(|(tank, state)| {
                StoredResource::new(
                    self.inner.kind.clone(),
                    tank.id.clone(),
                    state.resource_id.clone(),
                    state.amount,
                )
                .expect("resource kind/tank validated at construction")
            })
            .collect()
    }

    /// `restore(List<StoredResource>)`: casa por `tank` e chama `set`.
    pub fn restore(&self, stored: &[StoredResource]) {
        if let Some(backend) = &self.inner.backend {
            backend.restore(stored, &self.inner.tanks);
            return;
        }
        for resource in stored {
            let index = self.index_of(&resource.tank);
            if index >= 0 {
                self.set(index as usize, &resource.id, resource.amount);
            }
        }
    }

    /// `serialize(ValueOutput)`: `"Tank" + index` com `{id, amount}` para
    /// tanques nao vazios (o resto omitido).
    pub fn serialize(&self, output: &mut Compound) {
        if let Some(backend) = &self.inner.backend {
            backend.serialize(output);
            return;
        }
        let contents = self.contents_guard();
        for (index, state) in contents.iter().enumerate() {
            if state.resource_id.is_empty() || state.amount <= 0 {
                continue;
            }
            let amount = saturated_i32(state.amount);
            if amount <= 0 {
                continue;
            }
            let mut entry = Compound::new();
            entry.insert("id".into(), Tag::String(state.resource_id.as_str().into()));
            entry.insert("amount".into(), Tag::Int(amount));
            let key = format!("Tank{index}");
            output.insert(key.as_str().into(), Tag::Compound(entry));
        }
    }

    /// `deserialize(ValueInput)`: le `"Tank" + index` de cada tanque; chave
    /// ausente/invalida limpa o tanque e chama `set` por tanque.
    pub fn deserialize(&self, input: &Compound) {
        if let Some(backend) = &self.inner.backend {
            backend.deserialize(input);
            return;
        }
        for index in 0..self.size() {
            let key = format!("Tank{index}");
            let entry = match compound_get(input, &key) {
                Some(tag) => parse_resource_nbt_entry(tag),
                None => None,
            };
            match entry {
                Some((id, amount)) => {
                    self.set(index, &id, amount);
                }
                None => {
                    self.set(index, "", 0);
                }
            }
        }
    }

    /// `displayName(index)`: `Component.empty()` (`Text::default()`) para
    /// indice invalido, tanque vazio ou sem hook de tipo registrado
    /// (`resourceId.isEmpty() || type == null` no default do Java); senao usa
    /// o hook `display_name`, preservando traducao/fallback/estilos.
    pub fn display_name(&self, index: usize) -> Text {
        if let Some(backend) = &self.inner.backend {
            if let Some(text) = backend.display_name(index, &self.inner.hooks) {
                return text;
            }
            let resource_id = backend.resource_id(index);
            if resource_id.is_empty() {
                return Text::default();
            }
            return match &self.inner.hooks.display_name {
                Some(display_name) => display_name(&resource_id),
                None => Text::default(),
            };
        }
        let contents = self.contents_guard();
        let Some(state) = contents.get(index) else {
            return Text::default();
        };
        if state.resource_id.is_empty() {
            return Text::default();
        }
        match &self.inner.hooks.display_name {
            Some(display_name) => display_name(&state.resource_id),
            None => Text::default(),
        }
    }

    /// `color(index)`: `0xFFFFFFFF` para indice invalido ou sem hook de cor
    /// (`type == null`); com hook, chama `color(resourceId)` mesmo com o
    /// recurso vazio (o default do Java nao faz curto-circuito no id vazio).
    pub fn color(&self, index: usize) -> u32 {
        if let Some(backend) = &self.inner.backend {
            if let Some(color) = backend.color(index, &self.inner.hooks) {
                return color;
            }
            let resource_id = backend.resource_id(index);
            return match &self.inner.hooks.color {
                Some(color) => color(&resource_id),
                None => 0xFFFF_FFFF,
            };
        }
        let contents = self.contents_guard();
        let Some(state) = contents.get(index) else {
            return 0xFFFF_FFFF;
        };
        match &self.inner.hooks.color {
            Some(color) => color(&state.resource_id),
            None => 0xFFFF_FFFF,
        }
    }
}

impl std::fmt::Debug for MultiblockResourceStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let contents = self.contents_guard();
        f.debug_struct("MultiblockResourceStorage")
            .field("kind", &self.inner.kind)
            .field("tanks", &self.inner.tanks)
            .field("contents", &*contents)
            .field("hooks", &self.inner.hooks)
            .field("backend", &self.inner.backend.is_some())
            .finish()
    }
}

impl ResourceStorage for MultiblockResourceStorage {
    fn kind(&self) -> &str {
        MultiblockResourceStorage::kind(self)
    }

    fn size(&self) -> usize {
        MultiblockResourceStorage::size(self)
    }

    fn tank_id(&self, index: usize) -> String {
        MultiblockResourceStorage::tank_id(self, index).to_string()
    }

    fn capacity(&self, index: usize) -> i64 {
        MultiblockResourceStorage::capacity(self, index)
    }

    fn amount(&self, index: usize) -> i64 {
        MultiblockResourceStorage::amount(self, index)
    }

    fn resource_id(&self, index: usize) -> String {
        MultiblockResourceStorage::resource_id(self, index)
    }

    fn accepts(&self, index: usize, resource_id: &str) -> bool {
        MultiblockResourceStorage::accepts(self, index, resource_id)
    }

    fn space(&self, index: usize, resource_id: &str) -> i64 {
        MultiblockResourceStorage::space(self, index, resource_id)
    }

    fn per_resource_space(&self) -> bool {
        MultiblockResourceStorage::per_resource_space(self)
    }

    fn requires_space_to_start(&self) -> bool {
        MultiblockResourceStorage::requires_space_to_start(self)
    }

    fn insert(&mut self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
        MultiblockResourceStorage::insert(self, index, resource_id, amount, simulate)
    }

    fn extract(&mut self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
        MultiblockResourceStorage::extract(self, index, resource_id, amount, simulate)
    }

    fn snapshot(&self) -> Vec<StoredResource> {
        MultiblockResourceStorage::snapshot(self)
    }

    fn index_of(&self, tank_id: &str) -> i32 {
        MultiblockResourceStorage::index_of(self, tank_id)
    }
}

impl ResourceStorageContract for MultiblockResourceStorage {
    fn kind(&self) -> &str {
        MultiblockResourceStorage::kind(self)
    }

    fn size(&self) -> usize {
        MultiblockResourceStorage::size(self)
    }

    fn tank_id(&self, index: usize) -> String {
        MultiblockResourceStorage::tank_id(self, index).to_string()
    }

    fn capacity(&self, index: usize) -> i64 {
        MultiblockResourceStorage::capacity(self, index)
    }

    fn amount(&self, index: usize) -> i64 {
        MultiblockResourceStorage::amount(self, index)
    }

    fn resource_id(&self, index: usize) -> String {
        MultiblockResourceStorage::resource_id(self, index)
    }

    fn accepts(&self, index: usize, resource_id: &str) -> bool {
        MultiblockResourceStorage::accepts(self, index, resource_id)
    }

    fn space(&self, index: usize, resource_id: &str) -> i64 {
        MultiblockResourceStorage::space(self, index, resource_id)
    }

    fn per_resource_space(&self) -> bool {
        MultiblockResourceStorage::per_resource_space(self)
    }

    fn requires_space_to_start(&self) -> bool {
        MultiblockResourceStorage::requires_space_to_start(self)
    }

    fn insert(&self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
        MultiblockResourceStorage::insert(self, index, resource_id, amount, simulate)
    }

    fn extract(&self, index: usize, resource_id: &str, amount: i64, simulate: bool) -> i64 {
        MultiblockResourceStorage::extract(self, index, resource_id, amount, simulate)
    }

    fn set(&self, index: usize, resource_id: &str, amount: i64) -> bool {
        MultiblockResourceStorage::set(self, index, resource_id, amount)
    }

    fn allows_port(
        &self,
        index: usize,
        query: &dyn BlockQuery,
        symbol: char,
        state: BlockState,
        rotation: StructureRotation,
    ) -> bool {
        MultiblockResourceStorage::allows_port(self, index, query, symbol, state, rotation)
    }

    fn snapshot(&self) -> Vec<StoredResource> {
        MultiblockResourceStorage::snapshot(self)
    }

    fn restore(&self, stored: &[StoredResource]) {
        MultiblockResourceStorage::restore(self, stored)
    }

    fn serialize(&self, output: &mut Compound) {
        MultiblockResourceStorage::serialize(self, output)
    }

    fn deserialize(&self, input: &Compound) {
        MultiblockResourceStorage::deserialize(self, input)
    }

    fn index_of(&self, tank_id: &str) -> i32 {
        MultiblockResourceStorage::index_of(self, tank_id)
    }

    fn drain_container(&self, index: usize, stack: ItemStack) -> ItemStack {
        MultiblockResourceStorage::drain_container(self, index, stack)
    }

    fn fill_container(&self, index: usize, stack: ItemStack) -> ItemStack {
        MultiblockResourceStorage::fill_container(self, index, stack)
    }

    fn display_name(&self, index: usize) -> Text {
        MultiblockResourceStorage::display_name(self, index)
    }

    fn color(&self, index: usize) -> u32 {
        MultiblockResourceStorage::color(self, index)
    }
}

// ---------------------------------------------------------------------------
// 9.14 MultiblockItemHandler
// ---------------------------------------------------------------------------

/// `Runnable onChanged` do `RestrictedItemStackHandler` (sem argumentos).
pub type ItemHandlerChangeCallback = crate::callbacks::SharedCallback;

/// `IntFunction<@Nullable SlotLock> lockProvider` do `MultiblockItemHandler`.
pub type SlotLockProvider = Arc<dyn Fn(usize) -> Option<SlotLock> + Send + Sync>;

/// `MultiblockItemHandler extends RestrictedItemStackHandler`: politica dos
/// slots do controlador (filtros, limites, faces, travas e automacao) sobre a
/// slice de itens do BE (`items`, `None` = `ItemStack.EMPTY`).
pub struct MultiblockItemHandler {
    slots: Vec<ItemSlot>,
    limits: Vec<i32>,
    face_slots: [Vec<usize>; 6],
    all_slots: Vec<usize>,
    lock_provider: Option<SlotLockProvider>,
    on_change: Option<ItemHandlerChangeCallback>,
}

impl std::fmt::Debug for MultiblockItemHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiblockItemHandler")
            .field("slots", &self.slots)
            .field("limits", &self.limits)
            .field("face_slots", &self.face_slots)
            .field("all_slots", &self.all_slots)
            .field("lock_provider", &self.lock_provider.is_some())
            .field("on_change", &self.on_change.is_some())
            .finish()
    }
}

impl MultiblockItemHandler {
    /// `new MultiblockItemHandler(slots)`: sem trava (`slot -> null`) e sem
    /// callback de mudanca.
    pub fn new(slots: Vec<ItemSlot>) -> Self {
        Self::build(slots, None)
    }

    /// `new MultiblockItemHandler(slots, lockProvider)`: `lockProvider`
    /// devolve `None` (sem trava) ou o `SlotLock` do slot.
    pub fn with_lock_provider(
        slots: Vec<ItemSlot>,
        lock_provider: impl Fn(usize) -> Option<SlotLock> + Send + Sync + 'static,
    ) -> Self {
        Self::build(slots, Some(Arc::new(lock_provider)))
    }

    fn build(slots: Vec<ItemSlot>, lock_provider: Option<SlotLockProvider>) -> Self {
        let limits: Vec<i32> = slots.iter().map(|slot| slot.limit).collect();
        let all_slots: Vec<usize> = (0..slots.len()).collect();
        let mut face_slots: [Vec<usize>; 6] = std::array::from_fn(|_| Vec::new());
        for direction in Direction::ALL {
            face_slots[direction as usize] = slots
                .iter()
                .enumerate()
                .filter(|(_, slot)| {
                    slot.can_insert_from(Some(direction)) || slot.can_extract_to(Some(direction))
                })
                .map(|(index, _)| index)
                .collect();
        }
        Self {
            slots,
            limits,
            face_slots,
            all_slots,
            lock_provider,
            on_change: None,
        }
    }

    /// `setOnChangeCallback(callback)`: substitui o callback chamado a cada
    /// mudanca de conteudo (`onContentsChanged`/`setChanged`).
    pub fn set_on_change(&mut self, callback: impl Fn() + Send + Sync + 'static) {
        self.on_change = Some(Arc::new(callback));
    }

    /// Igual a [`Self::set_on_change`], consumindo o handler.
    pub fn with_on_change(mut self, callback: impl Fn() + Send + Sync + 'static) -> Self {
        self.set_on_change(callback);
        self
    }

    /// `getContainerSize()`/`slots.size()`.
    pub fn size(&self) -> usize {
        self.slots.len()
    }

    /// `getContainerSize()` (alias com o nome do Java).
    pub fn container_size(&self) -> usize {
        self.size()
    }

    /// `getMaxStackSize()`: 64 (limite do container, nao o do stack).
    pub fn get_max_stack_size(&self) -> u32 {
        64
    }

    /// Copia fixa dos `ItemSlot` passados no construtor.
    pub fn slots(&self) -> &[ItemSlot] {
        &self.slots
    }

    /// `ItemSlot` do indice, se valido.
    pub fn slot(&self, slot: usize) -> Option<&ItemSlot> {
        self.slots.get(slot)
    }

    /// Copia dos limites (`ItemSlot::limit`) na ordem dos slots.
    pub fn limits(&self) -> &[i32] {
        &self.limits
    }

    /// `isSlotIndex(slot)`.
    pub fn is_slot_index(&self, slot: usize) -> bool {
        slot < self.slots.len()
    }

    /// `isSlotRestrictedForInsert(slot)`: `insert_faces` vazio.
    pub fn is_slot_restricted_for_insert(&self, slot: usize) -> bool {
        self.slots
            .get(slot)
            .is_some_and(|slot| slot.insert_faces == FaceSet::EMPTY)
    }

    /// `isSlotRestrictedForExtract(slot)`: `extract_faces` vazio.
    pub fn is_slot_restricted_for_extract(&self, slot: usize) -> bool {
        self.slots
            .get(slot)
            .is_some_and(|slot| slot.extract_faces == FaceSet::EMPTY)
    }

    /// `getSlotsForFace(direction)`: `None` devolve todos os slots; uma
    /// direcao devolve os slots com `insert_faces` ou `extract_faces` nela.
    pub fn get_slots_for_face(&self, direction: Option<Direction>) -> &[usize] {
        match direction {
            None => &self.all_slots,
            Some(direction) => &self.face_slots[direction as usize],
        }
    }

    /// `getSlotLimit(slot)`: limite do `ItemSlot`, ou 0 para indice invalido.
    pub fn get_slot_limit(&self, slot: usize) -> i32 {
        self.limits.get(slot).copied().unwrap_or(0)
    }

    /// `lockAllows(slot, stack)`: indice invalido nega; sem trava (ou
    /// provedor ausente) libera; com trava exige `SlotLock::matches`.
    pub fn lock_allows(&self, slot: usize, stack: &ItemStack) -> bool {
        if !self.is_slot_index(slot) {
            return false;
        }
        match self.lock_provider.as_ref().and_then(|provider| provider(slot)) {
            None => true,
            Some(lock) => lock.matches(stack),
        }
    }

    fn limit_for_stack(&self, host: &dyn Host, slot: usize, stack: &ItemStack) -> i64 {
        let slot_limit = self.limits.get(slot).copied().unwrap_or(0);
        i64::from(slot_limit).min(i64::from(effective_max_stack_size(host, stack)))
    }

    /// `canPlaceItem(slot, stack)`.
    pub fn can_place_item(
        &self,
        host: &dyn Host,
        items: &[Option<ItemStack>],
        slot: usize,
        stack: &ItemStack,
    ) -> bool {
        let Some(definition) = self.slots.get(slot) else {
            return false;
        };
        if !definition.accepts(host, stack) || !self.lock_allows(slot, stack) {
            return false;
        }
        let limit = self.limit_for_stack(host, slot, stack);
        if i64::from(stack.count()) > limit {
            return false;
        }
        match items.get(slot).and_then(Option::as_ref) {
            None => true,
            Some(current) => {
                !current.is_stackable_with(stack)
                    || i64::from(current.count()) + i64::from(stack.count()) <= limit
            }
        }
    }

    /// `canPlaceItemThroughFace(slot, stack, direction)`: nao checa
    /// contagem/limite (so indice, face de insercao, filtro e trava).
    pub fn can_place_item_through_face(
        &self,
        host: &dyn Host,
        slot: usize,
        stack: &ItemStack,
        direction: Option<Direction>,
    ) -> bool {
        let Some(definition) = self.slots.get(slot) else {
            return false;
        };
        definition.can_insert_from(direction)
            && definition.accepts(host, stack)
            && self.lock_allows(slot, stack)
    }

    /// `canTakeItemThroughFace(slot, stack, direction)`: `stack` e' ignorado
    /// no Java; exige indice valido e `extract_faces` contendo a direcao.
    pub fn can_take_item_through_face(
        &self,
        slot: usize,
        _stack: &ItemStack,
        direction: Option<Direction>,
    ) -> bool {
        self.slots
            .get(slot)
            .is_some_and(|definition| definition.can_extract_to(direction))
    }

    /// Corpo do `RestrictedItemStackHandler.insertItem` base (filtro sempre
    /// verdadeiro e validador ja satisfeito pelo chamador).
    fn base_insert_item(
        &self,
        host: &dyn Host,
        items: &mut [Option<ItemStack>],
        slot: usize,
        stack: &ItemStack,
        simulate: bool,
        from_automation: bool,
    ) -> Option<ItemStack> {
        if slot >= items.len() {
            return Some(stack.clone());
        }
        if from_automation && self.is_slot_restricted_for_insert(slot) {
            return Some(stack.clone());
        }
        let current_count = items[slot].as_ref().map_or(0, ItemStack::count);
        let max_stack_size = self
            .get_max_stack_size()
            .min(effective_max_stack_size(host, stack));
        let space_available = i64::from(max_stack_size) - i64::from(current_count);
        if space_available <= 0 {
            return Some(stack.clone());
        }
        let amount_to_insert = (stack.count() as i64).min(space_available) as u32;
        if !simulate {
            if items[slot].is_none() {
                items[slot] = copy_with_count(stack, amount_to_insert);
            } else if let Some(current) = items[slot].as_mut() {
                if current.grow(amount_to_insert).is_err() {
                    return Some(stack.clone());
                }
            }
            self.notify_changed();
        }
        if stack.count() > amount_to_insert {
            copy_with_count(stack, stack.count() - amount_to_insert)
        } else {
            None
        }
    }

    /// `insertItem(slot, stack, transaction, simulate, fromAutomation)`.
    /// Devolve o que nao entrou (`None` quando tudo foi inserido).
    pub fn insert_item(
        &self,
        host: &dyn Host,
        items: &mut [Option<ItemStack>],
        slot: usize,
        stack: &ItemStack,
        simulate: bool,
        from_automation: bool,
    ) -> Option<ItemStack> {
        if !self.is_slot_index(slot) || slot >= items.len() {
            return Some(stack.clone());
        }
        let definition = &self.slots[slot];
        if !definition.accepts(host, stack) || !self.lock_allows(slot, stack) {
            return Some(stack.clone());
        }
        let current = items[slot].clone();
        if let Some(current) = current.as_ref() {
            if !current.is_stackable_with(stack) {
                return Some(stack.clone());
            }
        }
        let limit = self.limit_for_stack(host, slot, stack);
        let current_count = current.as_ref().map_or(0, ItemStack::count);
        let available = limit - i64::from(current_count);
        if available <= 0 {
            return Some(stack.clone());
        }
        if i64::from(stack.count()) <= available {
            return self.base_insert_item(host, items, slot, stack, simulate, from_automation);
        }
        let attempt_count = u32::try_from(available).unwrap_or(u32::MAX);
        let Some(attempt) = copy_with_count(stack, attempt_count) else {
            return Some(stack.clone());
        };
        let remainder = self.base_insert_item(host, items, slot, &attempt, simulate, from_automation);
        let inserted = attempt_count - remainder.as_ref().map_or(0, ItemStack::count);
        if inserted == 0 {
            return Some(stack.clone());
        }
        let remaining = stack.count() - inserted;
        Some(copy_with_count(stack, remaining).unwrap_or_else(|| stack.clone()))
    }

    /// `extractItem(slot, amount, transaction, simulate, fromAutomation)`.
    /// `None` quando vazio, `fromAutomation` bloqueado ou `amount == 0`;
    /// como no Java, slot nao vazio com `amount == 0` fora de simulacao ainda
    /// notifica (`shrink(0)` + `onContentsChanged`) sem mutar.
    pub fn extract_item(
        &self,
        items: &mut [Option<ItemStack>],
        slot: usize,
        amount: u32,
        simulate: bool,
        from_automation: bool,
    ) -> Option<ItemStack> {
        if from_automation && self.is_slot_restricted_for_extract(slot) {
            return None;
        }
        if !self.is_slot_index(slot) {
            return None;
        }
        let current_count = items
            .get(slot)
            .and_then(Option::as_ref)
            .map(ItemStack::count)?;
        let amount_to_extract = amount.min(current_count);
        if amount_to_extract == 0 {
            if !simulate {
                self.notify_changed();
            }
            return None;
        }
        let extracted = items
            .get(slot)?
            .as_ref()
            .and_then(|current| copy_with_count(current, amount_to_extract))?;
        if !simulate {
            let remaining = current_count - amount_to_extract;
            if remaining == 0 {
                items[slot] = None;
            } else if let Some(current) = items[slot].as_mut() {
                let _ = current.set_count(remaining);
            }
            self.notify_changed();
        }
        Some(extracted)
    }

    /// `setItem(slot, stack)`: `None` limpa e notifica; pilha nao vazia exige
    /// filtro, trava e `count <= limit` e notifica.
    pub fn set_item(
        &self,
        host: &dyn Host,
        items: &mut [Option<ItemStack>],
        slot: usize,
        stack: Option<ItemStack>,
    ) {
        if !self.is_slot_index(slot) || slot >= items.len() {
            return;
        }
        let Some(stack) = stack else {
            items[slot] = None;
            self.notify_changed();
            return;
        };
        let definition = &self.slots[slot];
        if !definition.accepts(host, &stack) || !self.lock_allows(slot, &stack) {
            return;
        }
        let limit = self.limit_for_stack(host, slot, &stack);
        if i64::from(stack.count()) > limit {
            return;
        }
        items[slot] = Some(stack);
        self.notify_changed();
    }

    /// `getItem(slot)`: `None` para indice invalido ou slot vazio.
    pub fn get_item<'a>(
        &self,
        items: &'a [Option<ItemStack>],
        slot: usize,
    ) -> Option<&'a ItemStack> {
        if !self.is_slot_index(slot) {
            return None;
        }
        items.get(slot).and_then(Option::as_ref)
    }

    /// `isEmpty()`: so considera os slots do handler (`0..size`).
    pub fn is_empty(&self, items: &[Option<ItemStack>]) -> bool {
        items
            .iter()
            .take(self.size())
            .all(|stack| stack.as_ref().is_none_or(|stack| stack.count() == 0))
    }

    /// `removeItem(slot, amount)`: remove sem consultar filtro/trava/faces;
    /// slot nao vazio sempre notifica (inclusive `amount == 0`, depois do
    /// `shrink(0)` do Java, devolvendo `None`); slot vazio ou indice invalido
    /// nao notifica.
    pub fn remove_item(
        &self,
        items: &mut [Option<ItemStack>],
        slot: usize,
        amount: u32,
    ) -> Option<ItemStack> {
        if !self.is_slot_index(slot) {
            return None;
        }
        let current_count = items
            .get(slot)
            .and_then(Option::as_ref)
            .map(ItemStack::count)?;
        let amount_to_remove = amount.min(current_count);
        if amount_to_remove == 0 {
            self.notify_changed();
            return None;
        }
        let removed = items
            .get(slot)?
            .as_ref()
            .and_then(|current| copy_with_count(current, amount_to_remove))?;
        let remaining = current_count - amount_to_remove;
        if remaining == 0 {
            items[slot] = None;
        } else if let Some(current) = items[slot].as_mut() {
            let _ = current.set_count(remaining);
        }
        self.notify_changed();
        Some(removed)
    }

    /// `removeItemNoUpdate(slot)`: retira o stack inteiro sem notificar.
    pub fn remove_item_no_update(
        &self,
        items: &mut [Option<ItemStack>],
        slot: usize,
    ) -> Option<ItemStack> {
        if !self.is_slot_index(slot) {
            return None;
        }
        items.get_mut(slot).and_then(Option::take)
    }

    /// `clearContent()`: esvazia `0..size` e notifica sempre.
    pub fn clear_content(&self, items: &mut [Option<ItemStack>]) {
        for stack in items.iter_mut().take(self.size()) {
            *stack = None;
        }
        self.notify_changed();
    }

    /// `countItem(item)`: soma as contagens pelo item (identidade, ignorando
    /// componentes e filtros) nos slots do handler.
    pub fn count_item(&self, items: &[Option<ItemStack>], item: ItemKey) -> u32 {
        items
            .iter()
            .take(self.size())
            .filter_map(Option::as_ref)
            .filter(|stack| stack.item() == item)
            .map(ItemStack::count)
            .sum()
    }

    /// `setChanged()`/`onContentsChanged(slot)`: dispara o callback quando
    /// configurado.
    pub fn notify_changed(&self) {
        if let Some(callback) = &self.on_change {
            callback.call();
        }
    }

    /// `setChanged()` com o nome do container.
    pub fn set_changed(&self) {
        self.notify_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use mod_api::prelude::{BlockStatesHost, ItemsHost, TagsHost};
    use mod_api::testing::FakeHost;
    use mod_api::{BlockKey, FluidKey, HostTransaction, Identifier};

    use crate::definitions::types::{
        normalize_fluid_id, FluidFilter, ItemFilter, ItemSlotRole,
    };
    use crate::processing::ResourceStorage;
    use crate::recipe_tick::ResourceStorageSnapshot;

    fn recorder() -> (Arc<Mutex<Vec<i32>>>, impl Fn(i32) + Send + Sync + 'static) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let callback = move |previous: i32| {
            sink.lock().unwrap().push(previous);
        };
        (seen, callback)
    }

    #[test]
    fn new_starts_empty_and_exposes_its_configuration() {
        let storage = MultiblockEnergyStorage::new("energy", 1000, 200, 50);
        assert_eq!(storage.id(), "energy");
        assert_eq!(storage.amount(), 0);
        assert_eq!(storage.amount_as_long(), 0);
        assert_eq!(storage.amount_as_int(), 0);
        assert_eq!(storage.capacity(), 1000);
        assert_eq!(storage.capacity_as_long(), 1000);
        assert_eq!(storage.capacity_as_int(), 1000);
        assert_eq!(storage.max_receive(), 200);
        assert_eq!(storage.max_extract(), 50);
        assert!(format!("{storage:?}").contains("on_changed: false"));

        // Capacidade/limites zero sao validos (checkNonNegative aceita 0).
        let zero = MultiblockEnergyStorage::new("zero", 0, 0, 0);
        assert_eq!(zero.capacity(), 0);
        assert_eq!(zero.max_receive(), 0);
        assert_eq!(zero.max_extract(), 0);
    }

    #[test]
    fn receive_respects_room_max_receive_and_amount() {
        let (seen, callback) = recorder();
        let mut storage = MultiblockEnergyStorage::with_on_changed("energy", 1000, 200, 50, callback);

        // Limitado pelo amount.
        assert_eq!(storage.receive(150), 150);
        assert_eq!(storage.amount(), 150);
        // Limitado pelo max_receive.
        assert_eq!(storage.receive(500), 200);
        assert_eq!(storage.amount(), 350);
        // Limitado pelo espaco livre (set(990) notifica previous=350).
        assert!(storage.set(990));
        assert_eq!(storage.receive(100), 10);
        assert_eq!(storage.amount(), 1000);
        // Cheio: nada entra e nao notifica.
        assert_eq!(storage.receive(100), 0);
        assert_eq!(storage.amount(), 1000);
        // Amount zero: nada entra e nao notifica.
        assert_eq!(storage.receive(0), 0);

        assert_eq!(*seen.lock().unwrap(), vec![0, 150, 350, 990]);
    }

    #[test]
    fn receive_with_zero_limit_or_capacity_takes_nothing() {
        let (seen, callback) = recorder();
        let mut no_receive = MultiblockEnergyStorage::with_on_changed("e", 1000, 0, 50, callback);
        assert_eq!(no_receive.receive(100), 0);
        assert_eq!(no_receive.amount(), 0);

        let (seen2, callback2) = recorder();
        let mut no_capacity = MultiblockEnergyStorage::with_on_changed("e", 0, 200, 50, callback2);
        assert_eq!(no_capacity.receive(100), 0);
        assert_eq!(no_capacity.amount(), 0);

        assert!(seen.lock().unwrap().is_empty());
        assert!(seen2.lock().unwrap().is_empty());
    }

    #[test]
    #[should_panic(expected = "amount must be non-negative")]
    fn receive_rejects_negative_amount() {
        let mut storage = MultiblockEnergyStorage::new("energy", 1000, 200, 50);
        storage.receive(-1);
    }

    #[test]
    fn extract_respects_energy_max_extract_and_amount() {
        let (seen, callback) = recorder();
        let mut storage = MultiblockEnergyStorage::with_on_changed("energy", 1000, 200, 100, callback);
        assert!(storage.set(250));
        seen.lock().unwrap().clear();

        // Limitado pelo max_extract.
        assert_eq!(storage.extract(500), 100);
        assert_eq!(storage.amount(), 150);
        // Limitado ao amount.
        assert_eq!(storage.extract(40), 40);
        assert_eq!(storage.amount(), 110);
        // Limitado pela energia guardada.
        assert_eq!(storage.extract(500), 100);
        assert_eq!(storage.extract(500), 10);
        assert_eq!(storage.amount(), 0);
        // Vazio: nada sai e nao notifica.
        assert_eq!(storage.extract(50), 0);

        // previousAmount de cada extract: 250->150, 150->110, 110->10, 10->0.
        assert_eq!(*seen.lock().unwrap(), vec![250, 150, 110, 10]);

        // set(30) notifica previous=0; amount zero nao notifica.
        seen.lock().unwrap().clear();
        assert!(storage.set(30));
        assert_eq!(*seen.lock().unwrap(), vec![0]);
        seen.lock().unwrap().clear();
        assert_eq!(storage.extract(0), 0);
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    #[should_panic(expected = "amount must be non-negative")]
    fn extract_rejects_negative_amount() {
        let mut storage = MultiblockEnergyStorage::new("energy", 1000, 200, 50);
        storage.extract(-1);
    }

    #[test]
    fn energy_storage_notifies_immediately_and_ignores_outer_transaction() {
        let mut host = FakeHost::new();
        let (seen, callback) = recorder();
        let mut storage =
            MultiblockEnergyStorage::with_on_changed("energy", 1000, 200, 50, callback);
        let aborted: Result<(), ()> = host.transaction(|_host, _tx| {
            assert_eq!(storage.receive(100), 100);
            assert_eq!(storage.amount(), 100);
            assert_eq!(*seen.lock().unwrap(), vec![0]);
            Err(())
        });
        assert_eq!(aborted, Err(()));
        // P3-3 [API]: o storage e' estado puro do mod, fora do journal do
        // host; abort externo nao reverte nem cala a notificacao imediata.
        assert_eq!(storage.amount(), 100);
        assert_eq!(*seen.lock().unwrap(), vec![0]);

        let committed: Result<(), ()> = host.transaction(|_host, _tx| {
            assert_eq!(storage.extract(40), 40);
            Ok(())
        });
        assert_eq!(committed, Ok(()));
        assert_eq!(storage.amount(), 60);
        assert_eq!(*seen.lock().unwrap(), vec![0, 100]);
    }

    #[test]
    fn set_writes_raw_amount_without_capacity_clamp_and_notifies_previous() {
        let (seen, callback) = recorder();
        let mut storage = MultiblockEnergyStorage::with_on_changed("energy", 1000, 200, 50, callback);

        assert!(storage.set(1500));
        assert_eq!(storage.amount(), 1500);
        assert_eq!(storage.amount_as_long(), 1500);
        // Mesmo valor: nao notifica.
        assert!(!storage.set(1500));
        assert!(storage.set(0));
        assert_eq!(storage.amount(), 0);
        assert!(storage.set(i32::MAX));
        assert_eq!(storage.amount(), i32::MAX);

        assert_eq!(*seen.lock().unwrap(), vec![0, 1500, 0]);
    }

    #[test]
    #[should_panic(expected = "amount must be non-negative")]
    fn set_rejects_negative_amount() {
        let mut storage = MultiblockEnergyStorage::new("energy", 1000, 200, 50);
        storage.set(-1);
    }

    #[test]
    fn receive_from_over_capacity_stays_blocked_until_extracted() {
        let mut input = Compound::new();
        input.insert(NBT_KEY.into(), Tag::Int(1500));
        let (seen, callback) = recorder();
        let mut storage = MultiblockEnergyStorage::with_on_changed("energy", 1000, 200, 1000, callback);
        storage.deserialize(&input);
        assert_eq!(storage.amount(), 1500);

        // capacity - energy e' negativo: insert nao move nada.
        assert_eq!(storage.receive(100), 0);
        assert_eq!(storage.amount(), 1500);
        assert!(seen.lock().unwrap().is_empty());

        // Extrair libera espaco; com 900 o espaco volta a ser 100.
        assert_eq!(storage.extract(600), 600);
        assert_eq!(storage.amount(), 900);
        assert_eq!(storage.receive(500), 100);
        assert_eq!(storage.amount(), 1000);
        assert_eq!(*seen.lock().unwrap(), vec![1500, 900]);
    }

    #[test]
    fn serialize_writes_energy_int_and_roundtrips() {
        let mut storage = MultiblockEnergyStorage::new("energy", 1000, 200, 50);
        assert_eq!(storage.receive(175), 175);

        let mut output = Compound::new();
        storage.serialize(&mut output);
        assert_eq!(compound_get(&output, NBT_KEY), Some(&Tag::Int(175)));

        let mut loaded = MultiblockEnergyStorage::new("energy", 1000, 200, 50);
        loaded.deserialize(&output);
        assert_eq!(loaded.amount(), 175);

        // Sempre escreve, mesmo zerado.
        let mut empty = Compound::new();
        MultiblockEnergyStorage::new("energy", 10, 10, 10).serialize(&mut empty);
        assert_eq!(compound_get(&empty, NBT_KEY), Some(&Tag::Int(0)));
    }

    #[test]
    fn deserialize_reads_energy_clamps_negative_and_does_not_notify() {
        let (seen, callback) = recorder();
        let mut storage = MultiblockEnergyStorage::with_on_changed("energy", 1000, 200, 50, callback);

        let mut input = Compound::new();
        input.insert(NBT_KEY.into(), Tag::Int(321));
        storage.deserialize(&input);
        assert_eq!(storage.amount(), 321);

        // Negativo vira 0; ausente vira 0; tipo errado vira 0.
        input.insert(NBT_KEY.into(), Tag::Int(-5));
        storage.deserialize(&input);
        assert_eq!(storage.amount(), 0);
        storage.deserialize(&Compound::new());
        assert_eq!(storage.amount(), 0);
        input.insert(NBT_KEY.into(), Tag::String("321".into()));
        storage.deserialize(&input);
        assert_eq!(storage.amount(), 0);
        // Numerico menor (Short/Byte) e Long dentro do intervalo sao aceitos.
        input.insert(NBT_KEY.into(), Tag::Short(42));
        storage.deserialize(&input);
        assert_eq!(storage.amount(), 42);
        input.insert(NBT_KEY.into(), Tag::Long(77));
        storage.deserialize(&input);
        assert_eq!(storage.amount(), 77);
        // Long fora do intervalo de int cai no default 0.
        input.insert(NBT_KEY.into(), Tag::Long(i64::from(i32::MAX) + 1));
        storage.deserialize(&input);
        assert_eq!(storage.amount(), 0);

        // deserialize nao chama onEnergyChanged (SimpleEnergyHandler atribui direto).
        assert!(seen.lock().unwrap().is_empty());

        // Depois do load, set chama o callback com o valor carregado.
        input.insert(NBT_KEY.into(), Tag::Int(500));
        storage.deserialize(&input);
        assert!(storage.set(400));
        assert_eq!(*seen.lock().unwrap(), vec![500]);
    }

    #[test]
    fn clone_is_independent_and_keeps_the_callback() {
        let (seen, callback) = recorder();
        let mut original = MultiblockEnergyStorage::with_on_changed("energy", 1000, 200, 50, callback);
        assert_eq!(original.receive(100), 100);

        let mut copy = original.clone();
        assert_eq!(copy.amount(), 100);
        assert_eq!(copy.receive(50), 50);
        assert_eq!(copy.amount(), 150);
        assert_eq!(original.amount(), 100);
        assert!(format!("{copy:?}").contains("on_changed: true"));
        assert_eq!(*seen.lock().unwrap(), vec![0, 100]);
    }

    #[test]
    #[should_panic(expected = "capacity must be non-negative")]
    fn new_rejects_negative_capacity() {
        let _ = MultiblockEnergyStorage::new("energy", -1, 0, 0);
    }

    #[test]
    #[should_panic(expected = "max_receive must be non-negative")]
    fn new_rejects_negative_max_receive() {
        let _ = MultiblockEnergyStorage::new("energy", 0, -1, 0);
    }

    #[test]
    #[should_panic(expected = "max_extract must be non-negative")]
    fn new_rejects_negative_max_extract() {
        let _ = MultiblockEnergyStorage::new("energy", 0, 0, -1);
    }

    // -----------------------------------------------------------------------
    // 9.12 MultiblockFluidHandler
    // -----------------------------------------------------------------------

    const TEST_FLUIDS: &[&str] = &["minecraft:empty", "minecraft:water", "minecraft:lava"];

    fn fluid_host() -> FakeHost {
        let mut host = FakeHost::new();
        host.registries
            .resolve_fluids(TEST_FLUIDS.iter().copied())
            .expect("resolve fake fluids");
        host
    }

    fn fluid_key(host: &dyn Host, id: &str) -> FluidKey {
        host.fluid_key(id).expect("resolved fake fluid")
    }

    fn fluid_resource(host: &dyn Host, id: &str) -> FluidResource {
        FluidResource::of(&FluidStack::new(fluid_key(host, id), 1))
    }

    fn fluid_tank_with_filter(
        id: &str,
        capacity: i32,
        max_receive: i32,
        max_extract: i32,
        filter: Option<FluidFilter>,
    ) -> FluidTank {
        FluidTank {
            id: id.to_string(),
            capacity,
            max_receive,
            max_extract,
            filter,
            port: None,
        }
    }

    fn fluid_tank(id: &str, capacity: i32, max_receive: i32, max_extract: i32) -> FluidTank {
        fluid_tank_with_filter(id, capacity, max_receive, max_extract, None)
    }

    fn fluid_callback() -> (Arc<AtomicUsize>, FluidChangeCallback) {
        let count = Arc::new(AtomicUsize::new(0));
        let sink = Arc::clone(&count);
        let callback: FluidChangeCallback = Arc::new(move || {
            sink.fetch_add(1, Ordering::SeqCst);
        });
        (count, callback)
    }

    fn calls(counter: &Arc<AtomicUsize>) -> usize {
        counter.load(Ordering::SeqCst)
    }

    fn panic_message(f: impl FnOnce()) -> String {
        let payload = catch_unwind(AssertUnwindSafe(f)).expect_err("expected panic");
        if let Some(message) = payload.downcast_ref::<&str>() {
            (*message).to_string()
        } else if let Some(message) = payload.downcast_ref::<String>() {
            message.clone()
        } else {
            String::new()
        }
    }

    /// `FakeHost` nao implementa `fluid_in_tag` (o default do SDK e' `unprovided`);
    /// este wrapper responde as tags de fluido do teste e delega o resto.
    struct TagHost {
        inner: FakeHost,
        tags: HashMap<String, Vec<String>>,
    }

    impl TagHost {
        fn new(inner: FakeHost, tags: &[(&str, &[&str])]) -> Self {
            let tags = tags
                .iter()
                .map(|(tag, members)| {
                    let members = members
                        .iter()
                        .map(|id| normalize_fluid_id(id))
                        .collect();
                    ((*tag).to_string(), members)
                })
                .collect();
            Self { inner, tags }
        }
    }

    impl Host for TagHost {}

    impl TagsHost for TagHost {
        fn tags(&self) -> &dyn mod_api::Tags {
            TagsHost::tags(&self.inner)
        }

        fn fluid_in_tag(&self, fluid: &str, tag: &str) -> Option<bool> {
            let fluid = normalize_fluid_id(fluid);
            Some(
                self.tags
                    .get(tag)
                    .is_some_and(|members| members.contains(&fluid)),
            )
        }
    }

    impl BlockStatesHost for TagHost {
        fn fluid_key(&self, id: &str) -> Option<FluidKey> {
            BlockStatesHost::fluid_key(&self.inner, id)
        }
    }

    mod_api::impl_host_areas!(TagHost, except(block_states, tags));

    #[test]
    fn fluid_handler_starts_empty_and_exposes_tanks() {
        let host = fluid_host();
        let (counter, callback) = fluid_callback();
        let handler = MultiblockFluidHandler::with_callback(
            vec![
                fluid_tank("water", 1000, 200, 100),
                fluid_tank_with_filter(
                    "filtered",
                    500,
                    50,
                    25,
                    Some(FluidFilter::Fluid {
                        id: "minecraft:water".to_string(),
                        key: Some(fluid_key(&host, "minecraft:water")),
                    }),
                ),
            ],
            callback,
        );

        assert_eq!(handler.tanks().len(), 2);
        assert_eq!(handler.tank(0).id, "water");
        assert_eq!(handler.tank(0).capacity, 1000);
        assert_eq!(handler.tank(0).max_receive, 200);
        assert_eq!(handler.tank(0).max_extract, 100);
        assert_eq!(handler.tank(1).id, "filtered");
        assert_eq!(handler.size(), 2);
        assert_eq!(handler.index_of("water"), 0);
        assert_eq!(handler.index_of("filtered"), 1);
        assert_eq!(handler.index_of("missing"), -1);
        assert_eq!(handler.resource(0), None);
        assert_eq!(handler.amount_as_long(0), 0);
        assert_eq!(handler.amount_as_int(0), 0);
        assert_eq!(handler.capacity(1), 500);
        assert_eq!(handler.capacity_as_long(&host, 1, None), 500);
        assert_eq!(handler.capacity_as_int(&host, 1, None), 500);
        assert_eq!(handler.copy_to_list(), vec![None, None]);
        assert_eq!(calls(&counter), 0);
        let debug = format!("{handler:?}");
        assert!(debug.contains("MultiblockFluidHandler"));
        assert!(debug.contains("<callback>"));

        let empty = MultiblockFluidHandler::new(Vec::new(), || {});
        assert_eq!(empty.tanks().len(), 0);
        assert_eq!(empty.size(), 0);
        assert_eq!(empty.index_of("water"), -1);
        assert_eq!(empty.copy_to_list(), Vec::new());
    }

    #[test]
    fn fluid_handler_snapshot_and_restore_round_trips_tanks() {
        let host = fluid_host();
        let water = fluid_resource(&host, "minecraft:water");
        let (counter, callback) = fluid_callback();
        let handler = MultiblockFluidHandler::with_callback(
            vec![
                fluid_tank("first", 1000, 1000, 1000),
                fluid_tank("second", 1000, 1000, 1000),
            ],
            callback,
        );
        assert_eq!(handler.snapshot_tanks(), vec![(None, 0), (None, 0)]);

        assert_eq!(handler.insert(&host, 0, Some(&water), 50), 50);
        let snapshot = handler.snapshot_tanks();
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot[0].0.as_ref(), Some(&water));
        assert_eq!(snapshot[0].1, 50);
        assert_eq!(snapshot[1], (None, 0));

        assert_eq!(handler.extract(0, Some(&water), 20), 20);
        handler.set(1, Some(&water), 30);
        assert_eq!(handler.amount_as_int(0), 30);
        assert_eq!(handler.amount_as_int(1), 30);

        // Restaurar usa `set`, entao notifica `onChanged` e zera o tanque
        // que estava vazio no snapshot.
        let before = calls(&counter);
        handler.restore_tanks(&snapshot);
        assert!(calls(&counter) >= before + 2);
        assert_eq!(handler.amount_as_int(0), 50);
        assert_eq!(handler.resource(0).as_ref(), Some(&water));
        assert_eq!(handler.amount_as_int(1), 0);
        assert!(handler.resource(1).is_none());
        assert_eq!(handler.snapshot_tanks(), snapshot);
    }

    #[test]
    fn fluid_handler_validates_tanks_in_constructor() {
        let message = panic_message(|| {
            let _ = MultiblockFluidHandler::new(vec![fluid_tank("   ", 1000, 0, 0)], || {});
        });
        assert!(
            message.contains("Fluid tank id cannot be blank"),
            "{message}"
        );

        let message = panic_message(|| {
            let _ = MultiblockFluidHandler::new(vec![fluid_tank("tank", 0, 0, 0)], || {});
        });
        assert!(
            message.contains("Fluid tank capacity must be at least 1"),
            "{message}"
        );

        let message = panic_message(|| {
            let _ = MultiblockFluidHandler::new(vec![fluid_tank("tank", 1, -1, 0)], || {});
        });
        assert!(
            message.contains("Fluid tank transfer limits cannot be negative"),
            "{message}"
        );

        let message = panic_message(|| {
            let _ = MultiblockFluidHandler::new(vec![fluid_tank("tank", 1, 0, -1)], || {});
        });
        assert!(
            message.contains("Fluid tank transfer limits cannot be negative"),
            "{message}"
        );

        // Ordem do record Java: id, capacidade, limites.
        let message = panic_message(|| {
            let _ = MultiblockFluidHandler::new(vec![fluid_tank("", 0, -1, -1)], || {});
        });
        assert!(
            message.contains("Fluid tank id cannot be blank"),
            "{message}"
        );
        let message = panic_message(|| {
            let _ = MultiblockFluidHandler::new(vec![fluid_tank("tank", 0, -1, -1)], || {});
        });
        assert!(
            message.contains("Fluid tank capacity must be at least 1"),
            "{message}"
        );
    }

    #[test]
    fn fluid_handler_limited_insert_and_extract_follow_tank_limits() {
        let host = fluid_host();
        let water = fluid_resource(&host, "minecraft:water");
        let lava = fluid_resource(&host, "minecraft:lava");
        let (counter, callback) = fluid_callback();
        let handler = MultiblockFluidHandler::with_callback(
            vec![
                fluid_tank("main", 1000, 200, 100),
                fluid_tank("sealed", 500, 0, 0),
            ],
            callback,
        );

        assert_eq!(handler.insert(&host, 0, Some(&water), 500), 200);
        assert_eq!(handler.amount_as_long(0), 200);
        assert_eq!(handler.resource(0), Some(water.clone()));
        assert_eq!(calls(&counter), 1);

        assert_eq!(handler.insert(&host, 0, Some(&water), 100), 100);
        assert_eq!(handler.amount_as_long(0), 300);
        assert_eq!(calls(&counter), 2);

        assert_eq!(handler.insert(&host, 0, Some(&lava), 100), 0);
        assert_eq!(handler.insert(&host, 0, Some(&water), 0), 0);
        assert_eq!(handler.amount_as_long(0), 300);
        assert_eq!(calls(&counter), 2);

        handler.set(0, Some(&water), 950);
        assert_eq!(calls(&counter), 3);
        assert_eq!(handler.insert(&host, 0, Some(&water), 500), 50);
        assert_eq!(handler.amount_as_long(0), 1000);
        assert_eq!(calls(&counter), 4);
        assert_eq!(handler.insert(&host, 0, Some(&water), 100), 0);
        assert_eq!(handler.amount_as_long(0), 1000);
        assert_eq!(calls(&counter), 4);

        assert_eq!(handler.extract(0, Some(&water), 500), 100);
        assert_eq!(handler.amount_as_long(0), 900);
        assert_eq!(calls(&counter), 5);
        assert_eq!(handler.extract(0, Some(&water), 30), 30);
        assert_eq!(handler.amount_as_long(0), 870);
        assert_eq!(handler.extract(0, Some(&lava), 10), 0);
        assert_eq!(calls(&counter), 6);

        handler.set(0, Some(&water), 50);
        let before = calls(&counter);
        assert_eq!(handler.extract(0, Some(&water), 500), 50);
        assert_eq!(handler.resource(0), None);
        assert_eq!(handler.amount_as_long(0), 0);
        assert_eq!(calls(&counter), before + 1);
        assert_eq!(handler.extract(0, Some(&water), 50), 0);
        assert_eq!(calls(&counter), before + 1);

        // Limite zero devolve 0 antes das pre-checagens do base.
        assert_eq!(handler.insert(&host, 1, None, -1), 0);
        assert_eq!(handler.extract(1, None, -1), 0);
        assert_eq!(handler.insert(&host, 1, Some(&water), 100), 0);
        assert_eq!(handler.extract(1, Some(&water), 100), 0);
        assert_eq!(calls(&counter), before + 1);
    }

    #[test]
    fn fluid_handler_preconditions_match_transfer_preconditions() {
        let host = fluid_host();
        let water = fluid_resource(&host, "minecraft:water");
        let handler = MultiblockFluidHandler::new(vec![fluid_tank("main", 1000, 100, 100)], || {});

        let message = panic_message(|| {
            handler.insert(&host, 0, None, 10);
        });
        assert!(message.contains("Expected resource to be non-empty"), "{message}");
        let message = panic_message(|| {
            handler.extract(0, None, 10);
        });
        assert!(message.contains("Expected resource to be non-empty"), "{message}");
        let message = panic_message(|| {
            handler.insert(&host, 0, Some(&water), -1);
        });
        assert!(
            message.contains("Expected value to be non-negative: -1"),
            "{message}"
        );
        let message = panic_message(|| {
            handler.extract(0, Some(&water), -1);
        });
        assert!(
            message.contains("Expected value to be non-negative: -1"),
            "{message}"
        );
        let message = panic_message(|| {
            handler.set(0, Some(&water), -1);
        });
        assert!(
            message.contains("Expected value to be non-negative: -1"),
            "{message}"
        );
        let message = panic_message(|| {
            handler.set(0, None, 5);
        });
        assert!(
            message.contains("Resource is empty but the amount is positive: 5"),
            "{message}"
        );

        // Base: indice antes de recurso/amount.
        let message = panic_message(|| {
            handler.insert_unlimited(&host, 1, None, -1);
        });
        assert!(message.contains("out of bounds"), "{message}");
        let message = panic_message(|| {
            handler.extract_unlimited(1, None, -1);
        });
        assert!(message.contains("out of bounds"), "{message}");
        // set: pre-checagens antes do indice.
        let message = panic_message(|| {
            handler.set(1, None, 5);
        });
        assert!(
            message.contains("Resource is empty but the amount is positive"),
            "{message}"
        );
        let message = panic_message(|| {
            handler.set(1, Some(&water), 1);
        });
        assert!(message.contains("out of bounds"), "{message}");

        // Limitado: limite 0 sai antes; ilimitado passa pelo base.
        let sealed = MultiblockFluidHandler::new(vec![fluid_tank("sealed", 100, 0, 0)], || {});
        assert_eq!(sealed.insert(&host, 0, None, -1), 0);
        assert_eq!(sealed.extract(0, None, -1), 0);
        let message = panic_message(|| {
            sealed.insert_unlimited(&host, 0, None, -1);
        });
        assert!(message.contains("Expected resource to be non-empty"), "{message}");
    }

    #[test]
    fn fluid_handler_set_writes_raw_and_always_notifies() {
        let host = fluid_host();
        let water = fluid_resource(&host, "minecraft:water");
        let lava = fluid_resource(&host, "minecraft:lava");
        let (counter, callback) = fluid_callback();
        let handler = MultiblockFluidHandler::with_callback(
            vec![fluid_tank_with_filter(
                "lava_only",
                1000,
                100,
                100,
                Some(FluidFilter::Fluid {
                    id: "minecraft:lava".to_string(),
                    key: Some(fluid_key(&host, "minecraft:lava")),
                }),
            )],
            callback,
        );

        // set ignora capacidade e filtro.
        handler.set(0, Some(&water), 5000);
        assert_eq!(handler.amount_as_long(0), 5000);
        assert_eq!(handler.resource(0), Some(water.clone()));
        assert_eq!(calls(&counter), 1);

        // Acima da capacidade: insert nao tem espaco; extract ainda respeita o limite.
        assert_eq!(handler.insert(&host, 0, Some(&lava), 100), 0);
        assert_eq!(calls(&counter), 1);
        assert_eq!(handler.extract(0, Some(&water), 500), 100);
        assert_eq!(handler.amount_as_long(0), 4900);
        assert_eq!(calls(&counter), 2);

        // Mesmo valor ainda notifica.
        handler.set(0, Some(&water), 4900);
        assert_eq!(calls(&counter), 3);
        assert_eq!(handler.amount_as_long(0), 4900);

        // Amount 0 limpa, com ou sem recurso.
        handler.set(0, Some(&lava), 0);
        assert_eq!(handler.resource(0), None);
        assert_eq!(handler.amount_as_long(0), 0);
        assert_eq!(calls(&counter), 4);
        handler.set(0, Some(&water), 120);
        assert_eq!(handler.amount_as_long(0), 120);
        handler.set(0, Some(&water), 0);
        assert_eq!(handler.resource(0), None);
        assert_eq!(calls(&counter), 6);
        handler.set(0, None, 0);
        assert_eq!(handler.resource(0), None);
        assert_eq!(calls(&counter), 7);
    }

    #[test]
    fn fluid_handler_clone_shares_state_and_callback_runs_without_lock() {
        let host = fluid_host();
        let water = fluid_resource(&host, "minecraft:water");
        let observed = Arc::new(Mutex::new(Vec::new()));
        let slot: Arc<Mutex<Option<MultiblockFluidHandler>>> = Arc::new(Mutex::new(None));
        let callback_slot = Arc::clone(&slot);
        let callback_observed = Arc::clone(&observed);
        let callback: FluidChangeCallback = Arc::new(move || {
            let amount = callback_slot
                .lock()
                .expect("slot lock")
                .as_ref()
                .expect("handler visible in callback")
                .amount_as_long(0);
            callback_observed
                .lock()
                .expect("observed lock")
                .push(amount);
        });
        let handler = MultiblockFluidHandler::with_callback(
            vec![fluid_tank("main", 1000, 200, 200)],
            callback,
        );
        *slot.lock().unwrap() = Some(handler.clone());

        let copy = handler.clone();
        assert_eq!(copy.insert(&host, 0, Some(&water), 40), 40);
        assert_eq!(handler.amount_as_long(0), 40);
        handler.set(0, Some(&water), 100);
        assert_eq!(copy.amount_as_long(0), 100);
        assert_eq!(*observed.lock().unwrap(), vec![40, 100]);
    }

    #[test]
    fn fluid_handler_validity_capacity_and_filters() {
        let host = fluid_host();
        let water = fluid_resource(&host, "minecraft:water");
        let lava = fluid_resource(&host, "minecraft:lava");
        let tag_host = TagHost::new(host, &[("test:hot", &["minecraft:lava"])]);
        let water_key = fluid_key(&tag_host, "minecraft:water");
        let empty_key = fluid_key(&tag_host, "minecraft:empty");

        let handler = MultiblockFluidHandler::new(
            vec![
                fluid_tank_with_filter(
                    "water_key",
                    1000,
                    100,
                    100,
                    Some(FluidFilter::Fluid {
                        id: "minecraft:water".to_string(),
                        key: Some(water_key),
                    }),
                ),
                fluid_tank_with_filter(
                    "lava_id_only",
                    800,
                    100,
                    100,
                    Some(FluidFilter::Fluid {
                        id: "minecraft:lava".to_string(),
                        key: None,
                    }),
                ),
                fluid_tank_with_filter(
                    "hot_tag",
                    600,
                    100,
                    100,
                    Some(FluidFilter::Tag {
                        id: "test:hot".to_string(),
                    }),
                ),
                fluid_tank("open", 400, 100, 100),
                fluid_tank_with_filter(
                    "empty_only",
                    200,
                    100,
                    100,
                    Some(FluidFilter::Fluid {
                        id: "minecraft:empty".to_string(),
                        key: Some(empty_key),
                    }),
                ),
            ],
            || {},
        );

        assert!(handler.is_valid(&tag_host, 0, Some(&water)));
        assert!(!handler.is_valid(&tag_host, 0, Some(&lava)));
        assert!(!handler.is_valid(&tag_host, 0, None));
        assert!(!handler.is_valid(&tag_host, 1, Some(&water)));
        assert!(handler.is_valid(&tag_host, 1, Some(&lava)));
        assert!(!handler.is_valid(&tag_host, 1, None));
        assert!(!handler.is_valid(&tag_host, 2, Some(&water)));
        assert!(handler.is_valid(&tag_host, 2, Some(&lava)));
        assert!(!handler.is_valid(&tag_host, 2, None));
        assert!(handler.is_valid(&tag_host, 3, Some(&water)));
        assert!(handler.is_valid(&tag_host, 3, Some(&lava)));
        assert!(handler.is_valid(&tag_host, 3, None));
        assert!(handler.is_valid(&tag_host, 4, None));
        assert!(!handler.is_valid(&tag_host, 4, Some(&water)));

        // Recurso vazio devolve a capacidade mesmo em tanque filtrado.
        assert_eq!(handler.capacity_as_long(&tag_host, 0, None), 1000);
        assert_eq!(handler.capacity_as_long(&tag_host, 0, Some(&water)), 1000);
        assert_eq!(handler.capacity_as_long(&tag_host, 0, Some(&lava)), 0);
        assert_eq!(handler.capacity_as_long(&tag_host, 2, Some(&lava)), 600);
        assert_eq!(handler.capacity_as_long(&tag_host, 2, Some(&water)), 0);
        assert_eq!(handler.capacity_as_long(&tag_host, 2, None), 600);
        assert_eq!(handler.capacity_as_int(&tag_host, 1, Some(&lava)), 800);
        assert_eq!(handler.capacity_as_int(&tag_host, 1, Some(&water)), 0);
        assert_eq!(handler.capacity_as_int(&tag_host, 4, None), 200);

        assert_eq!(handler.insert(&tag_host, 0, Some(&lava), 50), 0);
        assert_eq!(handler.insert(&tag_host, 0, Some(&water), 50), 50);
        assert_eq!(handler.extract(0, Some(&water), 50), 50);
        assert_eq!(handler.insert(&tag_host, 1, Some(&lava), 50), 50);
        assert_eq!(handler.insert(&tag_host, 2, Some(&water), 50), 0);
        assert_eq!(handler.insert(&tag_host, 2, Some(&lava), 50), 50);
        assert_eq!(handler.insert(&tag_host, 3, Some(&water), 50), 50);
    }

    #[test]
    fn fluid_filter_matches_direct_edges_and_normalizes_ids() {
        let host = fluid_host();
        let tag_host = TagHost::new(
            fluid_host(),
            &[
                ("test:hot", &["minecraft:lava"]),
                ("test:waters", &["water"]),
            ],
        );
        let water_key = fluid_key(&tag_host, "minecraft:water");
        let empty_key = fluid_key(&tag_host, "minecraft:empty");

        // `matches(FluidResource)`: com `key` resolve o fluido pelo host e
        // compara a chave; sem `key` (filtro de load) compara o id normalizado.
        let water_key_filter = FluidFilter::Fluid {
            id: "minecraft:water".to_string(),
            key: Some(water_key),
        };
        assert!(water_key_filter.matches(&tag_host, "minecraft:water"));
        assert!(!water_key_filter.matches(&tag_host, "minecraft:lava"));
        assert!(!water_key_filter.matches(&tag_host, "minecraft:empty"));

        let water_id_filter = FluidFilter::Fluid {
            id: "minecraft:water".to_string(),
            key: None,
        };
        assert!(water_id_filter.matches(&host, "minecraft:water"));
        assert!(water_id_filter.matches(&host, "water"));
        assert!(water_id_filter.matches(&host, ":water"));
        assert!(!water_id_filter.matches(&host, "minecraft:lava"));
        assert!(!water_id_filter.matches(&host, "lava"));

        let acid_filter = FluidFilter::Fluid {
            id: "example:acid".to_string(),
            key: None,
        };
        assert!(acid_filter.matches(&host, "example:acid"));
        assert!(!acid_filter.matches(&host, "acid"));
        assert!(!acid_filter.matches(&host, "minecraft:acid"));

        // `minecraft:empty` so passa por um filtro que cite o vazio (com ou
        // sem namespace), como o `FluidResource.EMPTY` do Java.
        let empty_key_filter = FluidFilter::Fluid {
            id: "minecraft:empty".to_string(),
            key: Some(empty_key),
        };
        assert!(empty_key_filter.matches(&tag_host, "minecraft:empty"));
        assert!(!empty_key_filter.matches(&tag_host, "minecraft:water"));
        let empty_id_filter = FluidFilter::Fluid {
            id: "minecraft:empty".to_string(),
            key: None,
        };
        assert!(empty_id_filter.matches(&host, "empty"));
        assert!(empty_id_filter.matches(&host, "minecraft:empty"));
        assert!(!empty_id_filter.matches(&host, "minecraft:water"));

        // Tag: usa `fluid_in_tag` do host (`TagHost` aqui, porque o
        // `FakeHost` base nao responde tags); so `Some(true)` casa.
        let hot_filter = FluidFilter::Tag {
            id: "test:hot".to_string(),
        };
        assert!(hot_filter.matches(&tag_host, "minecraft:lava"));
        assert!(hot_filter.matches(&tag_host, "lava"));
        assert!(!hot_filter.matches(&tag_host, "minecraft:water"));
        let missing_tag = FluidFilter::Tag {
            id: "test:missing".to_string(),
        };
        assert!(!missing_tag.matches(&tag_host, "minecraft:lava"));
        let waters_filter = FluidFilter::Tag {
            id: "test:waters".to_string(),
        };
        assert!(waters_filter.matches(&tag_host, "minecraft:water"));
        assert!(waters_filter.matches(&tag_host, "water"));
        assert!(!waters_filter.matches(&tag_host, "minecraft:lava"));

        assert_eq!(normalize_fluid_id("water"), "minecraft:water");
        assert_eq!(normalize_fluid_id(":water"), "minecraft:water");
        assert_eq!(normalize_fluid_id("minecraft:water"), "minecraft:water");
        assert_eq!(normalize_fluid_id("example:acid"), "example:acid");
        assert_eq!(normalize_fluid_id(""), "minecraft:");

        // `FluidTank.accepts`: sem filtro aceita qualquer recurso (inclusive
        // vazio); com filtro delega para `FluidFilter::matches`.
        let open = fluid_tank("open", 100, 0, 0);
        assert!(open.accepts(&host, "minecraft:water"));
        assert!(open.accepts(&host, ""));
        let filtered = fluid_tank_with_filter(
            "filtered",
            100,
            0,
            0,
            Some(FluidFilter::Fluid {
                id: "minecraft:water".to_string(),
                key: None,
            }),
        );
        assert!(filtered.accepts(&host, "water"));
        assert!(!filtered.accepts(&host, "lava"));
    }

    #[test]
    fn fluid_handler_insert_extract_matches_fluid_and_components() {
        let host = fluid_host();
        let water_key = fluid_key(&host, "minecraft:water");
        let plain_water = FluidResource::of(&FluidStack::new(water_key, 1));
        let mut patch = Compound::new();
        patch.insert("test:potion".into(), Tag::String("night_vision".into()));
        let potion = FluidResource::of(&FluidStack {
            fluid: FluidIdentity::Resolved(water_key),
            amount: 1,
            components: Some(Box::new(Components::from(patch.clone()))),
        });
        let empty_patch = FluidResource::of(&FluidStack {
            fluid: FluidIdentity::Resolved(water_key),
            amount: 1,
            components: Some(Box::new(Components::default())),
        });
        assert_eq!(empty_patch, plain_water);

        let (counter, callback) = fluid_callback();
        let handler = MultiblockFluidHandler::with_callback(
            vec![fluid_tank_with_filter(
                "water",
                1000,
                1000,
                1000,
                Some(FluidFilter::Fluid {
                    id: "minecraft:water".to_string(),
                    key: Some(water_key),
                }),
            )],
            callback,
        );

        assert_eq!(handler.insert(&host, 0, Some(&potion), 100), 100);
        assert_eq!(handler.amount_as_long(0), 100);
        assert_eq!(handler.resource(0), Some(potion.clone()));
        let stored = handler.copy_to_list();
        assert_eq!(
            stored[0]
                .as_ref()
                .unwrap()
                .components
                .as_deref()
                .map(Components::as_nbt),
            Some(&patch)
        );
        assert_eq!(handler.capacity_as_long(&host, 0, Some(&potion)), 1000);
        assert_eq!(handler.capacity_as_long(&host, 0, Some(&plain_water)), 1000);

        assert_eq!(handler.insert(&host, 0, Some(&plain_water), 50), 0);
        assert_eq!(handler.extract(0, Some(&plain_water), 50), 0);
        assert_eq!(handler.extract(0, Some(&potion), 40), 40);
        assert_eq!(handler.amount_as_long(0), 60);
        assert_eq!(handler.resource(0), Some(potion.clone()));
        assert_eq!(handler.extract(0, Some(&potion), 60), 60);
        assert_eq!(handler.resource(0), None);
        assert_eq!(handler.insert(&host, 0, Some(&plain_water), 40), 40);
        assert_eq!(handler.extract(0, Some(&empty_patch), 40), 40);
        assert_eq!(handler.resource(0), None);
        assert_eq!(calls(&counter), 5);
    }

    #[test]
    fn fluid_handler_views_are_live_and_follow_access_rules() {
        let host = fluid_host();
        let water = fluid_resource(&host, "minecraft:water");
        let lava = fluid_resource(&host, "minecraft:lava");
        let (counter, callback) = fluid_callback();
        let handler = MultiblockFluidHandler::with_callback(
            vec![
                fluid_tank("first", 1000, 100, 50),
                fluid_tank("second", 500, 300, 20),
                fluid_tank_with_filter(
                    "third",
                    250,
                    200,
                    200,
                    Some(FluidFilter::Fluid {
                        id: "minecraft:water".to_string(),
                        key: Some(fluid_key(&host, "minecraft:water")),
                    }),
                ),
            ],
            callback,
        );

        // indexedAccess preserva ordem/duplicados e compartilha o estado vivo.
        let indexed = handler.indexed_access(vec![1, 0, 1]);
        assert_eq!(indexed.size(), 3);
        assert_eq!(indexed.amount_as_long(0), 0);
        assert_eq!(indexed.amount_as_int(1), 0);
        assert_eq!(indexed.insert(&host, 0, Some(&water), 250), 250);
        assert_eq!(handler.amount_as_long(1), 250);
        assert_eq!(indexed.amount_as_long(2), 250);
        assert_eq!(indexed.resource(0), Some(water.clone()));
        assert_eq!(indexed.capacity_as_long(&host, 0, Some(&water)), 500);
        assert_eq!(indexed.capacity_as_int(&host, 0, Some(&water)), 500);
        assert!(indexed.is_valid(&host, 0, Some(&water)));

        handler.set(0, Some(&water), 80);
        assert_eq!(indexed.amount_as_long(1), 80);
        assert_eq!(indexed.extract(1, Some(&water), 100), 50);
        assert_eq!(handler.amount_as_long(0), 30);
        assert_eq!(indexed.insert(&host, 2, Some(&water), 400), 250);
        assert_eq!(handler.amount_as_long(1), 500);
        assert_eq!(indexed.extract(0, Some(&water), 100), 20);
        assert_eq!(handler.amount_as_long(1), 480);

        // manualAccessAll ignora maxReceive/maxExtract, mas nao capacidade/filtro.
        let manual = handler.manual_access_all();
        assert_eq!(manual.size(), 3);
        assert_eq!(manual.amount_as_long(0), 30);
        assert_eq!(manual.amount_as_long(1), 480);
        assert_eq!(manual.insert(&host, 0, Some(&water), 500), 500);
        assert_eq!(handler.amount_as_long(0), 530);
        assert_eq!(manual.insert(&host, 0, Some(&water), 1000), 470);
        assert_eq!(handler.amount_as_long(0), 1000);
        assert_eq!(manual.extract(1, Some(&water), 400), 400);
        assert_eq!(handler.amount_as_long(1), 80);
        assert_eq!(indexed.amount_as_long(0), 80);
        assert_eq!(manual.capacity_as_long(&host, 2, Some(&water)), 250);
        assert_eq!(manual.capacity_as_long(&host, 2, Some(&lava)), 0);
        assert_eq!(manual.capacity_as_int(&host, 2, Some(&water)), 250);
        assert!(manual.is_valid(&host, 2, Some(&water)));
        assert!(!manual.is_valid(&host, 2, Some(&lava)));

        // manualAccess(List) preserva ordem/duplicados.
        let manual_multi = handler.manual_access_indices(vec![2, 0, 2]);
        assert_eq!(manual_multi.size(), 3);
        assert_eq!(manual_multi.amount_as_long(0), 0);
        assert_eq!(manual_multi.insert(&host, 0, Some(&water), 200), 200);
        assert_eq!(manual_multi.amount_as_long(2), 200);
        assert_eq!(handler.amount_as_long(2), 200);
        assert_eq!(manual_multi.insert(&host, 2, Some(&water), 100), 50);
        assert_eq!(handler.amount_as_long(2), 250);
        assert_eq!(manual_multi.extract(2, Some(&water), 100), 100);
        assert_eq!(manual_multi.amount_as_long(0), 150);
        assert_eq!(handler.amount_as_long(2), 150);
        // O filtro continua valendo nas views manuais.
        assert_eq!(manual_multi.insert(&host, 0, Some(&lava), 10), 0);
        assert_eq!(handler.amount_as_long(2), 150);

        let manual_one = handler.manual_access(2);
        assert_eq!(manual_one.size(), 1);
        assert_eq!(manual_one.amount_as_int(0), 150);
        assert_eq!(manual_one.resource(0), Some(water.clone()));
        assert_eq!(manual_one.extract(0, Some(&water), 100), 100);
        assert_eq!(handler.amount_as_long(2), 50);
        assert_eq!(calls(&counter), 12);

        // indexedAccess nao valida na construcao; manualAccess valida na hora.
        let out_of_range_indexed = handler.indexed_access(vec![99]);
        assert_eq!(out_of_range_indexed.size(), 1);
        let message = panic_message(|| {
            let _ = out_of_range_indexed.amount_as_long(0);
        });
        assert!(message.contains("out of bounds"), "{message}");
        let message = panic_message(|| {
            let _ = indexed.resource(3);
        });
        assert!(message.contains("out of bounds"), "{message}");
        let message = panic_message(|| {
            let _ = handler.manual_access(3);
        });
        assert!(message.contains("out of bounds"), "{message}");
        let message = panic_message(|| {
            let _ = handler.manual_access_indices(vec![0, 3]);
        });
        assert!(message.contains("out of bounds"), "{message}");

        // Views e handler sao 'static + Send + Sync (BlockCapabilityProvider da 9.19).
        fn assert_capability_ready<T: Send + Sync + 'static>() {}
        assert_capability_ready::<MultiblockFluidHandler>();
        assert_capability_ready::<IndexedFluidAccess>();
        assert_capability_ready::<ManualFluidAccess>();
        let indexed_clone = indexed.clone();
        assert_eq!(indexed_clone.size(), 3);
        let manual_clone = manual.clone();
        assert_eq!(manual_clone.size(), 3);
        assert!(format!("{indexed:?}").contains("IndexedFluidAccess"));
        assert!(format!("{manual:?}").contains("ManualFluidAccess"));
    }

    #[test]
    fn fluid_handler_resource_handler_trait_adapts_amounts_and_views() {
        let mut host = fluid_host();
        let water = fluid_resource(&host, "minecraft:water");
        let lava = fluid_resource(&host, "minecraft:lava");
        let (counter, callback) = fluid_callback();
        let handler = MultiblockFluidHandler::with_callback(
            vec![
                fluid_tank("water", 1000, 100, 50),
                fluid_tank_with_filter(
                    "lava",
                    500,
                    200,
                    100,
                    Some(FluidFilter::Fluid {
                        id: "minecraft:lava".to_string(),
                        key: Some(fluid_key(&host, "minecraft:lava")),
                    }),
                ),
            ],
            callback,
        );
        let indexed = handler.indexed_access(vec![0]);
        let manual = handler.manual_access(0);

        let result: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(ResourceHandler::<FluidResource>::size(&handler, host), 2);
            assert_eq!(
                ResourceHandler::<FluidResource>::resource(&handler, host, 0),
                None
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&handler, host, 0),
                0
            );
            assert!(ResourceHandler::<FluidResource>::is_valid(
                &handler, host, 0, &water
            ));
            assert!(!ResourceHandler::<FluidResource>::is_valid(
                &handler, host, 1, &water
            ));
            assert!(ResourceHandler::<FluidResource>::is_valid(
                &handler, host, 1, &lava
            ));
            assert_eq!(
                ResourceHandler::<FluidResource>::capacity(&handler, host, 0, &water),
                1000
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::capacity(&handler, host, 1, &water),
                0
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::capacity(&handler, host, 1, &lava),
                500
            );

            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&handler, host, tx, 0, &water, 500),
                100
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::resource(&handler, host, 0),
                Some(water.clone())
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&handler, host, 0),
                100
            );

            // insert_any percorre os indices uma vez; o indice 1 rejeita agua.
            assert_eq!(
                ResourceHandler::<FluidResource>::insert_any(&handler, host, tx, &water, 500),
                100
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&handler, host, 0),
                200
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::insert_any(&handler, host, tx, &lava, 500),
                200
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&handler, host, 1),
                200
            );

            assert_eq!(
                ResourceHandler::<FluidResource>::extract_any(&handler, host, tx, &water, 500),
                50
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&handler, host, 0),
                150
            );

            // View indexada mantem os limites do tanque.
            assert_eq!(ResourceHandler::<FluidResource>::size(&indexed, host), 1);
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&indexed, host, tx, 0, &water, 500),
                100
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&indexed, host, 0),
                250
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&indexed, host, tx, 0, &water, 500),
                50
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&indexed, host, 0),
                200
            );

            // View manual ignora os limites, mas ainda respeita capacidade/filtro.
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&manual, host, tx, 0, &water, 500),
                500
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&manual, host, 0),
                700
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&manual, host, tx, 0, &water, 400),
                400
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&manual, host, 0),
                300
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::capacity(&manual, host, 0, &water),
                1000
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::capacity(&manual, host, 0, &lava),
                1000
            );
            let manual_lava = handler.manual_access(1);
            assert_eq!(
                ResourceHandler::<FluidResource>::capacity(&manual_lava, host, 0, &water),
                0
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::capacity(&manual_lava, host, 0, &lava),
                500
            );

            Ok(())
        });
        assert_eq!(result, Ok(()));
        // Notificacao imediata (a adaptacao nao tem journal de snapshot).
        assert_eq!(calls(&counter), 8);
        assert_eq!(handler.amount_as_long(0), 300);
        assert_eq!(handler.amount_as_long(1), 200);

        // u32 acima de i32::MAX satura em i32::MAX antes de chegar ao storage.
        let huge = MultiblockFluidHandler::new(
            vec![fluid_tank("huge", i32::MAX, i32::MAX, i32::MAX)],
            || {},
        );
        let _: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&huge, host, tx, 0, &water, u32::MAX),
                i32::MAX as u32
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&huge, host, 0),
                i32::MAX as u32
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::extract(&huge, host, tx, 0, &water, u32::MAX),
                i32::MAX as u32
            );
            assert_eq!(
                ResourceHandler::<FluidResource>::amount(&huge, host, 0),
                0
            );
            Ok(())
        });
    }

    #[test]
    fn fluid_handler_trait_writes_notify_immediately_and_do_not_rollback() {
        let mut host = fluid_host();
        let water = fluid_resource(&host, "minecraft:water");
        let (counter, callback) = fluid_callback();
        let handler = MultiblockFluidHandler::with_callback(
            vec![fluid_tank("main", 1000, 1000, 1000)],
            callback,
        );
        let result: Result<(), ()> = host.transaction(|host, tx| {
            assert_eq!(
                ResourceHandler::<FluidResource>::insert(&handler, host, tx, 0, &water, 100),
                100
            );
            assert_eq!(calls(&counter), 1);
            Err(())
        });
        assert_eq!(result, Err(()));
        // Diferenca documentada: sem snapshot journal, o abort nao reverte nem cala.
        assert_eq!(handler.amount_as_long(0), 100);
        assert_eq!(calls(&counter), 1);
    }

    #[test]
    fn fluid_handler_serialize_uses_optional_stack_codec_and_roundtrips() {
        let host = fluid_host();
        let water = fluid_resource(&host, "minecraft:water");
        let mut patch = Compound::new();
        patch.insert("test:potion".into(), Tag::String("night_vision".into()));
        let water_with_components = FluidResource::of(&FluidStack {
            fluid: FluidIdentity::Resolved(fluid_key(&host, "minecraft:water")),
            amount: 1,
            components: Some(Box::new(Components::from(patch.clone()))),
        });
        let tanks = || {
            vec![
                fluid_tank("a", 1000, 1000, 1000),
                fluid_tank("b", 1000, 1000, 1000),
                fluid_tank("c", 1000, 1000, 1000),
            ]
        };
        let handler = MultiblockFluidHandler::new(tanks(), || {});
        handler.set(0, Some(&water), 123);
        handler.set(2, Some(&water_with_components), 77);

        let mut output = Compound::new();
        handler.serialize(&host, &mut output);
        let Some(Tag::List(entries)) = compound_get(&output, FLUID_NBT_KEY) else {
            panic!("expected stacks list");
        };
        assert_eq!(entries.len(), 3);
        let Tag::Compound(first) = &entries[0] else {
            panic!("entry 0 must be a compound");
        };
        assert_eq!(
            compound_get(first, "id"),
            Some(&Tag::String("minecraft:water".into()))
        );
        assert_eq!(compound_get(first, "amount"), Some(&Tag::Int(123)));
        assert_eq!(compound_get(first, "components"), None);
        assert_eq!(&entries[1], &Tag::Compound(Compound::new()));
        let Tag::Compound(third) = &entries[2] else {
            panic!("entry 2 must be a compound");
        };
        assert_eq!(
            compound_get(third, "id"),
            Some(&Tag::String("minecraft:water".into()))
        );
        assert_eq!(compound_get(third, "amount"), Some(&Tag::Int(77)));
        assert_eq!(
            compound_get(third, "components"),
            Some(&Tag::Compound(patch.clone()))
        );

        let (counter, callback) = fluid_callback();
        let loaded = MultiblockFluidHandler::with_callback(tanks(), callback);
        loaded.deserialize(&host, &output);
        assert_eq!(loaded.amount_as_long(0), 123);
        assert_eq!(loaded.resource(0), Some(water));
        assert_eq!(loaded.resource(1), None);
        assert_eq!(loaded.amount_as_long(2), 77);
        assert_eq!(loaded.resource(2), Some(water_with_components));
        assert_eq!(loaded.copy_to_list(), handler.copy_to_list());
        assert_eq!(calls(&counter), 0);

        // Sempre escreve a chave, mesmo sem tanques.
        let empty = MultiblockFluidHandler::new(Vec::new(), || {});
        let mut empty_output = Compound::new();
        empty.serialize(&host, &mut empty_output);
        assert_eq!(
            compound_get(&empty_output, FLUID_NBT_KEY),
            Some(&Tag::List(Vec::new()))
        );

        // Patch vazio tambem e' omitido.
        let empty_components = FluidResource::of(&FluidStack {
            fluid: FluidIdentity::Resolved(fluid_key(&host, "minecraft:water")),
            amount: 1,
            components: Some(Box::new(Components::default())),
        });
        let one = MultiblockFluidHandler::new(vec![fluid_tank("a", 1000, 1000, 1000)], || {});
        one.set(0, Some(&empty_components), 5);
        let mut one_output = Compound::new();
        one.serialize(&host, &mut one_output);
        let Some(Tag::List(entries)) = compound_get(&one_output, FLUID_NBT_KEY) else {
            panic!("expected stacks list");
        };
        let Tag::Compound(entry) = &entries[0] else {
            panic!("entry 0 must be a compound");
        };
        assert_eq!(compound_get(entry, "components"), None);
    }

    #[test]
    fn fluid_handler_deserialize_absent_invalid_and_resizes() {
        let host = fluid_host();
        let water = fluid_resource(&host, "minecraft:water");
        let lava = fluid_resource(&host, "minecraft:lava");
        let (counter, callback) = fluid_callback();
        let handler = MultiblockFluidHandler::with_callback(
            vec![
                fluid_tank("a", 1000, 1000, 1000),
                fluid_tank("b", 1000, 1000, 1000),
            ],
            callback,
        );
        handler.set(0, Some(&water), 50);
        handler.set(1, Some(&lava), 20);
        assert_eq!(calls(&counter), 2);

        // Chave ausente ou tipo errado preservam o estado, sem notificar.
        handler.deserialize(&host, &Compound::new());
        let mut wrong = Compound::new();
        wrong.insert(FLUID_NBT_KEY.into(), Tag::String("nope".into()));
        handler.deserialize(&host, &wrong);
        assert_eq!(handler.size(), 2);
        assert_eq!(handler.amount_as_long(0), 50);
        assert_eq!(handler.amount_as_long(1), 20);
        assert_eq!(calls(&counter), 2);

        // Lista valida substitui e pode mudar size(); id sem namespace vira minecraft:.
        let mut input = Compound::new();
        input.insert(
            FLUID_NBT_KEY.into(),
            Tag::List(vec![
                Tag::Compound({
                    let mut entry = Compound::new();
                    entry.insert("id".into(), Tag::String("water".into()));
                    entry.insert("amount".into(), Tag::Int(12));
                    entry
                }),
                Tag::Compound(Compound::new()),
                Tag::Compound({
                    let mut entry = Compound::new();
                    entry.insert("id".into(), Tag::String("minecraft:lava".into()));
                    entry.insert("amount".into(), Tag::Int(30));
                    entry.insert("unknown_extra".into(), Tag::Int(1));
                    entry.insert("components".into(), Tag::Compound(Compound::new()));
                    entry
                }),
            ]),
        );
        handler.deserialize(&host, &input);
        assert_eq!(handler.size(), 3);
        assert_eq!(handler.resource(0), Some(water.clone()));
        assert_eq!(handler.amount_as_long(0), 12);
        assert_eq!(handler.resource(1), None);
        assert_eq!(handler.resource(2), Some(lava.clone()));
        assert_eq!(handler.amount_as_long(2), 30);
        assert!(
            handler.copy_to_list()[2]
                .as_ref()
                .unwrap()
                .components
                .is_none(),
            "empty components compound must parse as no components"
        );
        assert_eq!(calls(&counter), 2);
        let expected = handler.copy_to_list();

        // Lista vazia zera size() mas nao os tanques fixos.
        let mut empty = Compound::new();
        empty.insert(FLUID_NBT_KEY.into(), Tag::List(Vec::new()));
        handler.deserialize(&host, &empty);
        assert_eq!(handler.size(), 0);
        assert_eq!(handler.tanks().len(), 2);
        assert_eq!(calls(&counter), 2);

        // Restaura o estado conhecido para os casos invalidos.
        handler.deserialize(&host, &input);
        assert_eq!(handler.copy_to_list(), expected);

        let compound_entry = |fields: &[(&str, Tag)]| {
            let mut entry = Compound::new();
            for (key, value) in fields {
                entry.insert((*key).into(), value.clone());
            }
            Tag::Compound(entry)
        };
        // `Identifier.CODEC` rejeita id com caracteres invalidos.
        let invalid_entries: Vec<Tag> = vec![
            Tag::String("not a compound".into()),
            Tag::Int(3),
            compound_entry(&[
                ("id", Tag::String("minecraft:empty".into())),
                ("amount", Tag::Int(1)),
            ]),
            compound_entry(&[
                ("id", Tag::String("empty".into())),
                ("amount", Tag::Int(1)),
            ]),
            compound_entry(&[
                ("id", Tag::String("Bad Id!".into())),
                ("amount", Tag::Int(1)),
            ]),
            compound_entry(&[
                ("id", Tag::String("minecraft:water".into())),
                ("amount", Tag::Int(0)),
            ]),
            compound_entry(&[
                ("id", Tag::String("minecraft:water".into())),
                ("amount", Tag::Int(-5)),
            ]),
            compound_entry(&[("id", Tag::String("minecraft:water".into()))]),
            compound_entry(&[
                ("id", Tag::String("minecraft:oil".into())),
                ("amount", Tag::Int(5)),
            ]),
            compound_entry(&[
                ("id", Tag::Int(1)),
                ("amount", Tag::Int(5)),
            ]),
            compound_entry(&[("amount", Tag::Int(5))]),
            compound_entry(&[
                ("id", Tag::String("minecraft:water".into())),
                ("amount", Tag::String("5".into())),
            ]),
            // `Long` faz wrap de `intValue`: (i32::MAX + 1) vira i32::MIN.
            compound_entry(&[
                ("id", Tag::String("minecraft:water".into())),
                ("amount", Tag::Long(i64::from(i32::MAX) + 1)),
            ]),
            // Float/Double: truncam para zero e saturam; NaN/infinito/<=0
            // nao passam em `POSITIVE_INT`.
            compound_entry(&[
                ("id", Tag::String("minecraft:water".into())),
                ("amount", Tag::Float(f32::NAN.to_bits())),
            ]),
            compound_entry(&[
                ("id", Tag::String("minecraft:water".into())),
                ("amount", Tag::Double(f64::NAN.to_bits())),
            ]),
            compound_entry(&[
                ("id", Tag::String("minecraft:water".into())),
                ("amount", Tag::Float(0.9f32.to_bits())),
            ]),
            compound_entry(&[
                ("id", Tag::String("minecraft:water".into())),
                ("amount", Tag::Double((-1.5f64).to_bits())),
            ]),
            compound_entry(&[
                ("id", Tag::String("minecraft:water".into())),
                ("amount", Tag::Float(f32::NEG_INFINITY.to_bits())),
            ]),
            compound_entry(&[
                ("id", Tag::String("minecraft:water".into())),
                ("amount", Tag::Int(5)),
                ("components", Tag::String("bad".into())),
            ]),
            compound_entry(&[
                ("id", Tag::String("minecraft:water".into())),
                ("amount", Tag::Int(5)),
                ("components", Tag::List(vec![])),
            ]),
        ];
        // Semantica parcial do `ListCodec`: a entrada invalida some e sobra
        // `[lava 99, vazio]` (size 2), nunca a lista anterior inteira.
        for (position, entry) in invalid_entries.into_iter().enumerate() {
            let mut bad = Compound::new();
            bad.insert(
                FLUID_NBT_KEY.into(),
                Tag::List(vec![
                    compound_entry(&[
                        ("id", Tag::String("minecraft:lava".into())),
                        ("amount", Tag::Int(99)),
                    ]),
                    entry,
                    Tag::Compound(Compound::new()),
                ]),
            );
            handler.deserialize(&host, &bad);
            assert_eq!(handler.size(), 2, "invalid entry case {position}");
            assert_eq!(
                handler.resource(0),
                Some(lava.clone()),
                "invalid entry case {position}"
            );
            assert_eq!(handler.amount_as_long(0), 99, "invalid entry case {position}");
            assert_eq!(handler.resource(1), None, "invalid entry case {position}");
        }
        assert_eq!(calls(&counter), 2);

        // Lista so com invalidos vira vazia (size 0).
        let mut all_bad = Compound::new();
        all_bad.insert(
            FLUID_NBT_KEY.into(),
            Tag::List(vec![
                Tag::String("nope".into()),
                compound_entry(&[
                    ("id", Tag::String("minecraft:empty".into())),
                    ("amount", Tag::Int(1)),
                ]),
            ]),
        );
        handler.deserialize(&host, &all_bad);
        assert_eq!(handler.size(), 0);
        assert_eq!(calls(&counter), 2);
    }

    #[test]
    fn fluid_handler_deserialize_accepts_all_numeric_amounts_like_codec_int() {
        let host = fluid_host();
        let water = fluid_resource(&host, "minecraft:water");
        let compound_entry = |amount: Tag| {
            Tag::Compound({
                let mut entry = Compound::new();
                entry.insert("id".into(), Tag::String("water".into()));
                entry.insert("amount".into(), amount);
                entry
            })
        };
        let cases: Vec<(Tag, i64)> = vec![
            (Tag::Byte(7), 7),
            (Tag::Short(8), 8),
            (Tag::Long(9), 9),
            // `Long.intValue`: 0x1_0000_0001 -> 1.
            (Tag::Long(0x1_0000_0001), 1),
            // Float/Double truncam para zero.
            (Tag::Float(1.9f32.to_bits()), 1),
            (Tag::Double(2.9f64.to_bits()), 2),
            // Infinito positivo satura em i32::MAX.
            (Tag::Float(f32::INFINITY.to_bits()), i64::from(i32::MAX)),
            (
                Tag::Double(f64::INFINITY.to_bits()),
                i64::from(i32::MAX),
            ),
            (
                Tag::Double(3_000_000_000.5f64.to_bits()),
                i64::from(i32::MAX),
            ),
        ];
        for (amount, expected) in cases {
            let (counter, callback) = fluid_callback();
            let handler = MultiblockFluidHandler::with_callback(
                vec![fluid_tank("a", 2000, 1000, 1000)],
                callback,
            );
            let mut input = Compound::new();
            input.insert(FLUID_NBT_KEY.into(), Tag::List(vec![compound_entry(amount)]));
            handler.deserialize(&host, &input);
            assert_eq!(handler.size(), 1);
            assert_eq!(handler.resource(0), Some(water.clone()));
            assert_eq!(handler.amount_as_long(0), expected);
            assert_eq!(calls(&counter), 0);
        }
    }

    #[test]
    fn fluid_handler_resized_stacks_keep_tank_bounds() {
        let host = fluid_host();
        let water = fluid_resource(&host, "minecraft:water");
        let handler = MultiblockFluidHandler::new(vec![fluid_tank("a", 1000, 100, 100)], || {});

        let mut first = Compound::new();
        first.insert("id".into(), Tag::String("minecraft:water".into()));
        first.insert("amount".into(), Tag::Int(10));
        let mut second = Compound::new();
        second.insert("id".into(), Tag::String("minecraft:water".into()));
        second.insert("amount".into(), Tag::Int(10));
        let mut grown = Compound::new();
        grown.insert(
            FLUID_NBT_KEY.into(),
            Tag::List(vec![Tag::Compound(first), Tag::Compound(second)]),
        );
        handler.deserialize(&host, &grown);
        assert_eq!(handler.size(), 2);
        // Consultas da lista de stacks funcionam alem dos tanques fixos.
        assert_eq!(handler.resource(1), Some(water.clone()));
        assert_eq!(handler.amount_as_long(1), 10);

        // Caminhos que indexam tanks.get(index) estouram contra os tanques fixos.
        let message = panic_message(|| {
            let _ = handler.capacity_as_long(&host, 1, None);
        });
        assert!(message.contains("out of bounds") || message.contains("index out of bounds"), "{message}");
        let message = panic_message(|| {
            let _ = handler.insert(&host, 1, Some(&water), 10);
        });
        assert!(message.contains("out of bounds") || message.contains("index out of bounds"), "{message}");
        let message = panic_message(|| {
            let _ = handler.extract(1, Some(&water), 10);
        });
        assert!(message.contains("out of bounds") || message.contains("index out of bounds"), "{message}");
        // extractUnlimited nao consulta tanque algum.
        assert_eq!(handler.extract_unlimited(1, Some(&water), 4), 4);
        assert_eq!(handler.amount_as_long(1), 6);

        // Encolher abaixo de tanks: is_valid so indexa o tanque (sem checar size),
        // enquanto getCapacityAsLong checa size() antes.
        let mut shrunk = Compound::new();
        shrunk.insert(FLUID_NBT_KEY.into(), Tag::List(Vec::new()));
        handler.deserialize(&host, &shrunk);
        assert_eq!(handler.size(), 0);
        assert_eq!(handler.manual_access_all().size(), 0);
        assert!(handler.is_valid(&host, 0, Some(&water)));
        let message = panic_message(|| {
            let _ = handler.capacity_as_long(&host, 0, None);
        });
        assert!(message.contains("out of bounds"), "{message}");
        let message = panic_message(|| {
            let _ = handler.insert(&host, 0, Some(&water), 1);
        });
        assert!(message.contains("out of bounds"), "{message}");
        let message = panic_message(|| {
            let _ = handler.extract(0, Some(&water), 1);
        });
        assert!(message.contains("out of bounds"), "{message}");
        let message = panic_message(|| {
            let _ = handler.manual_access(0);
        });
        assert!(message.contains("out of bounds"), "{message}");
    }

    /// `MultiblockGameTests.assertFluidPortBinding`: port selectors,
    /// `indexedAccess` respeitando maxReceive/maxExtract e `manualAccess`
    /// ignorando os limites.
    #[test]
    fn java_fluid_port_binding_scenario_matches_exactly() {
        // Instala os blocos antes de resolver os fluidos: `resource_test_block_state`
        // reinstala as parts de teste e limparia a tabela de fluidos.
        let state = resource_test_block_state();
        let host = fluid_host();
        let restricted = FluidTank {
            id: "water_tank".to_string(),
            capacity: 1000,
            max_receive: 100,
            max_extract: 40,
            filter: None,
            port: Some(PortSelector::Symbol('F')),
        };
        let shared = FluidTank {
            id: "shared_tank".to_string(),
            capacity: 1000,
            max_receive: 200,
            max_extract: 200,
            filter: None,
            port: None,
        };
        let query = ResourceQuery { tag: false };
        assert!(restricted.allows_port(&query, 'F', state, StructureRotation::None));
        assert!(!restricted.allows_port(&query, 'X', state, StructureRotation::None));
        assert!(shared.allows_port(&query, 'X', state, StructureRotation::None));

        let (counter, callback) = fluid_callback();
        let handler = MultiblockFluidHandler::with_callback(vec![restricted, shared], callback);
        let water = fluid_resource(&host, "minecraft:water");
        let view = handler.indexed_access(vec![0]);
        let inserted = view.insert(&host, 0, Some(&water), 500);
        assert_eq!(inserted, 100);
        assert_eq!(view.size(), 1);
        assert_eq!(handler.amount_as_long(0), 100);
        assert_eq!(handler.amount_as_long(1), 0);
        let extracted = view.extract(0, Some(&water), 500);
        assert_eq!(extracted, 40);
        assert_eq!(handler.amount_as_long(0), 60);

        let manual = handler.manual_access(0);
        let inserted = manual.insert(&host, 0, Some(&water), 500);
        assert_eq!(inserted, 500);
        let extracted = manual.extract(0, Some(&water), 500);
        assert_eq!(extracted, 500);
        assert_eq!(handler.amount_as_long(0), 60);
        // 100 recebido + 40 extraido + 500 manual + 500 manual.
        assert_eq!(calls(&counter), 4);
    }

    // -----------------------------------------------------------------------
    // 9.13 MultiblockResourceStorage
    // -----------------------------------------------------------------------

    fn resource_storage_counter() -> (Arc<AtomicUsize>, impl Fn() + Send + Sync + 'static) {
        let counter = Arc::new(AtomicUsize::new(0));
        let sink = Arc::clone(&counter);
        let callback = move || {
            sink.fetch_add(1, Ordering::SeqCst);
        };
        (counter, callback)
    }

    fn resource_tank(id: &str, capacity: i64) -> ResourceTankConfig {
        ResourceTankConfig {
            id: id.to_string(),
            capacity,
            max_receive: capacity,
            max_extract: capacity,
            filter: Vec::new(),
            port: None,
        }
    }

    /// `BlockState` real para `allows_port` (mesmo fixture de `structure.rs`).
    fn resource_test_block_state() -> BlockState {
        use horizon_mod_runtime::block_definitions::BlockDefinition;
        thread_local! {
            static STATE: std::cell::OnceCell<BlockState> = const { std::cell::OnceCell::new() };
        }
        STATE.with(|state| {
            *state.get_or_init(|| {
                let mut input = mod_api::__private::parts_installation::InstalledInput::default();
                input
                    .registry_keys
                    .blocks
                    .request("infinity_nexus_multiblock", "minecraft:stone")
                    .expect("request test block");
                mod_api::__private::parts_installation::install(input);
                let definition = |_: &str| {
                    BlockDefinition::new(&[&Default::default()], 0)
                        .map_err(|error| format!("{error:?}"))
                };
                mod_api::__private::resolve_block_keys(["minecraft:stone"], definition)
                    .expect("resolve test block");
                let block = mod_api::__private::block_key("minecraft:stone").expect("stone key");
                mod_api::BlockStateRecord::new(block, 0).into()
            })
        })
    }

    struct ResourceQuery {
        tag: bool,
    }

    impl BlockQuery for ResourceQuery {
        fn block_state(&self, _pos: [i32; 3]) -> Option<BlockState> {
            Some(resource_test_block_state())
        }

        fn block_state_id(&self, _name: &str) -> Option<BlockState> {
            Some(resource_test_block_state())
        }

        fn block_state_default(&self, _block: BlockKey) -> Option<BlockState> {
            Some(resource_test_block_state())
        }

        fn block_in_tag(&self, _block: BlockKey, _tag: &str) -> Option<bool> {
            Some(self.tag)
        }

        fn block_name(&self, _block: BlockKey) -> Option<String> {
            Some("minecraft:stone".to_string())
        }

        fn state_property(&self, _state: BlockState, _key: &str) -> Option<String> {
            None
        }

        fn state_with_property(
            &self,
            _state: BlockState,
            _key: &str,
            _value: &str,
        ) -> Option<BlockState> {
            None
        }

        fn rotated(
            &self,
            _state: BlockState,
            _pos: [i32; 3],
            _rotation: StructureRotation,
        ) -> Option<BlockState> {
            None
        }

        fn replaceable(&self, _state: BlockState) -> Option<bool> {
            Some(false)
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

    #[test]
    fn resource_storage_new_validates_kind_tanks_and_tank_info() {
        let message = panic_message(|| {
            let _ = MultiblockResourceStorage::new("  ", Vec::new(), || {});
        });
        assert_eq!(message, "Resource kind cannot be blank");

        let mut blank_id = resource_tank("valid", 10);
        blank_id.id = "  ".to_string();
        let message = panic_message(|| {
            let _ = MultiblockResourceStorage::new("chemical", vec![blank_id], || {});
        });
        assert_eq!(message, "Resource tank id cannot be blank");

        let message = panic_message(|| {
            let _ = MultiblockResourceStorage::new("chemical", vec![resource_tank("tank", 0)], || {});
        });
        assert_eq!(message, "Resource tank capacity must be at least 1");

        let mut negative_receive = resource_tank("tank", 10);
        negative_receive.max_receive = -1;
        let message = panic_message(|| {
            let _ = MultiblockResourceStorage::new("chemical", vec![negative_receive], || {});
        });
        assert_eq!(message, "Resource tank transfer limits cannot be negative");

        let mut negative_extract = resource_tank("tank", 10);
        negative_extract.max_extract = -3;
        let message = panic_message(|| {
            let _ = MultiblockResourceStorage::new("chemical", vec![negative_extract], || {});
        });
        assert_eq!(message, "Resource tank transfer limits cannot be negative");

        // `ResourceTankInfo` record: mesmas mensagens do Java.
        let message = panic_message(|| {
            let _ = ResourceTankInfo::new(" ", 10);
        });
        assert_eq!(message, "Resource tank id cannot be blank");
        let message = panic_message(|| {
            let _ = ResourceTankInfo::new("tank", 0);
        });
        assert_eq!(message, "Resource tank capacity must be at least 1");
        assert_eq!(
            ResourceTankInfo::new("tank", 1),
            ResourceTankInfo {
                id: "tank".to_string(),
                capacity: 1,
            }
        );
    }

    #[test]
    fn resource_storage_starts_empty_and_exposes_configuration() {
        let (counter, callback) = resource_storage_counter();
        let storage = MultiblockResourceStorage::new(
            "chemical",
            vec![resource_tank("input", 100), resource_tank("output", 50)],
            callback,
        );
        assert_eq!(storage.kind(), "chemical");
        assert_eq!(storage.size(), 2);
        assert_eq!(storage.tanks().len(), 2);
        assert_eq!(storage.tank(0).id, "input");
        assert_eq!(storage.tank(1).id, "output");
        assert_eq!(storage.tank_id(0), "input");
        assert_eq!(storage.tank_id(1), "output");
        assert_eq!(storage.capacity(0), 100);
        assert_eq!(storage.capacity(1), 50);
        assert_eq!(storage.max_receive(0), 100);
        assert_eq!(storage.max_extract(1), 50);
        assert_eq!(storage.amount(0), 0);
        assert_eq!(storage.amount(1), 0);
        assert_eq!(storage.resource_id(0), "");
        assert_eq!(storage.resource_id(1), "");
        assert_eq!(storage.space(0, "minecraft:water"), 100);
        assert_eq!(storage.space(1, "mekanism:oxygen"), 50);
        assert!(!storage.per_resource_space());
        assert!(!storage.requires_space_to_start());
        assert_eq!(storage.index_of("input"), 0);
        assert_eq!(storage.index_of("output"), 1);
        assert_eq!(storage.index_of("missing"), -1);
        assert_eq!(storage.index_of("Input"), -1);
        assert_eq!(calls(&counter), 0);
        let debug = format!("{storage:?}");
        assert!(debug.contains("MultiblockResourceStorage"), "{debug}");
        assert!(debug.contains("chemical"), "{debug}");
        assert!(debug.contains("input"), "{debug}");
        assert!(debug.contains("contents"), "{debug}");

        let duplicate = MultiblockResourceStorage::new(
            "chemical",
            vec![resource_tank("same", 1), resource_tank("same", 2)],
            || {},
        );
        assert_eq!(duplicate.index_of("same"), 0);
    }

    #[test]
    fn resource_storage_parse_tanks_from_array_and_object_config() {
        let snapshot = RegistrySnapshot {
            blocks: ["minecraft:stone".to_string()].into_iter().collect(),
            ..RegistrySnapshot::default()
        };
        let config = mod_api::serde_json::json!([
            "not-an-object",
            { "id": " ", "capacity": 100 },
            { "id": "no_capacity" },
            { "id": "zero", "capacity": 0 },
            { "id": "negative", "capacity": -5 },
            {
                "id": "tank_a",
                "capacity": 200,
                "max_receive": -4,
                "max_extract": 30,
                "filter": [
                    "#forge:gases",
                    " water ",
                    "",
                    { "bad": true },
                    "#Bad Tag",
                    "invalid id!"
                ],
                "port": "n"
            },
            {
                "id": "tank_b",
                "capacity": 400,
                "max_receive": 250,
                "max_extract": 100,
                "filter": "mekanism:oxygen",
                "port": "minecraft:stone"
            },
            { "id": "tank_c", "capacity": 10, "filter": [] },
            {
                "id": "tank_d",
                "capacity": 10,
                "filter": null,
                "port": { "not": "primitive" }
            },
            {
                "id": "tank_e",
                "capacity": 10,
                "filter": "#forge:gases",
                "port": "bad port id"
            }
        ]);
        let tanks = parse_resource_tanks(Some(&config), &snapshot);
        assert_eq!(tanks.len(), 5);

        let tank_a = &tanks[0];
        assert_eq!(tank_a.id, "tank_a");
        assert_eq!(tank_a.capacity, 200);
        assert_eq!(tank_a.max_receive, 0);
        assert_eq!(tank_a.max_extract, 30);
        assert_eq!(
            tank_a.filter,
            vec![
                ResourceFilter::Tag("forge:gases".to_string()),
                ResourceFilter::Id("minecraft:water".to_string()),
            ]
        );
        assert!(matches!(
            tank_a.port.as_ref(),
            Some(PortSelector::Symbol('n'))
        ));

        let tank_b = &tanks[1];
        assert_eq!(tank_b.id, "tank_b");
        assert_eq!(tank_b.capacity, 400);
        assert_eq!(tank_b.max_receive, 250);
        assert_eq!(tank_b.max_extract, 100);
        assert_eq!(
            tank_b.filter,
            vec![ResourceFilter::Id("mekanism:oxygen".to_string())]
        );
        let block_port = tank_b.port.as_ref().expect("block id port");
        assert_eq!(
            block_port.matcher().and_then(|matcher| matcher.block_id()),
            Some("minecraft:stone")
        );

        let tank_c = &tanks[2];
        assert_eq!(tank_c.id, "tank_c");
        assert_eq!(tank_c.max_receive, 10);
        assert_eq!(tank_c.max_extract, 10);
        assert!(tank_c.filter.is_empty());
        assert!(tank_c.port.is_none());

        let tank_d = &tanks[3];
        assert_eq!(tank_d.id, "tank_d");
        assert!(tank_d.filter.is_empty());
        assert!(tank_d.port.is_none());

        let tank_e = &tanks[4];
        assert_eq!(tank_e.id, "tank_e");
        assert_eq!(
            tank_e.filter,
            vec![ResourceFilter::Tag("forge:gases".to_string())]
        );
        assert!(tank_e.port.is_none());

        // Objeto com `tanks` (formato Mekanism).
        let object = mod_api::serde_json::json!({
            "tanks": [{ "id": "obj", "capacity": 5, "max_extract": -1 }]
        });
        let from_object = parse_resource_tanks(Some(&object), &snapshot);
        assert_eq!(from_object.len(), 1);
        assert_eq!(from_object[0].id, "obj");
        assert_eq!(from_object[0].capacity, 5);
        assert_eq!(from_object[0].max_receive, 5);
        assert_eq!(from_object[0].max_extract, 0);

        // Formatos sem lista de tanques: vazio (o objeto unico do ManaStorage
        // fica para o storage de addon da 9.48).
        assert!(parse_resource_tanks(None, &snapshot).is_empty());
        assert!(
            parse_resource_tanks(Some(&mod_api::serde_json::json!(42)), &snapshot).is_empty()
        );
        assert!(parse_resource_tanks(
            Some(&mod_api::serde_json::json!({ "capacity": 100 })),
            &snapshot
        )
        .is_empty());
        assert!(parse_resource_tanks(
            Some(&mod_api::serde_json::json!({ "tanks": "nope" })),
            &snapshot
        )
        .is_empty());
    }

    #[test]
    fn resource_storage_describe_resource_tanks_lists_valid_tanks() {
        let config = mod_api::serde_json::json!({
            "tanks": [
                { "id": "gas", "capacity": 1000 },
                { "id": " ", "capacity": 10 },
                { "id": "bad", "capacity": 0 },
                { "id": "plasma", "capacity": 500, "filter": "mekanism:oxygen" }
            ]
        });
        let snapshot = RegistrySnapshot::default();
        assert_eq!(
            describe_resource_tanks(Some(&config), &snapshot),
            vec![
                ResourceTankInfo {
                    id: "gas".to_string(),
                    capacity: 1000,
                },
                ResourceTankInfo {
                    id: "plasma".to_string(),
                    capacity: 500,
                },
            ]
        );
        assert!(describe_resource_tanks(None, &snapshot).is_empty());
        let storage =
            MultiblockResourceStorage::from_config("chemical", Some(&config), &snapshot, || {});
        assert_eq!(storage.size(), 2);
        assert_eq!(storage.tank_id(0), "gas");
        assert_eq!(storage.capacity(1), 500);
    }

    #[test]
    fn resource_storage_accepts_filters_hooks_and_invalid_ids() {
        let mut by_water = resource_tank("by_water", 100);
        by_water.filter = vec![ResourceFilter::Id("minecraft:water".into())];
        let mut by_tag = resource_tank("by_tag", 100);
        by_tag.filter = vec![ResourceFilter::Tag("mekanism:gases".into())];
        let mut multi = resource_tank("multi", 100);
        multi.filter = vec![
            ResourceFilter::Id("minecraft:water".into()),
            ResourceFilter::Tag("mekanism:gases".into()),
        ];
        let hooks = ResourceStorageHooks::default()
            .with_tag_matcher(|tag, id| tag == "mekanism:gases" && id.starts_with("mekanism:"));
        let storage = MultiblockResourceStorage::with_callback(
            "chemical",
            vec![by_water, by_tag, multi, resource_tank("open", 100)],
            Arc::new(|| {}),
            hooks,
        );

        assert!(storage.accepts(0, "water"));
        assert!(storage.accepts(0, "minecraft:water"));
        assert!(!storage.accepts(0, "lava"));
        assert!(!storage.accepts(0, "mekanism:oxygen"));
        assert!(!storage.accepts(0, ""));
        assert!(!storage.accepts(0, "   "));
        assert!(!storage.accepts(0, "Bad Id"));

        assert!(storage.accepts(1, "mekanism:oxygen"));
        assert!(!storage.accepts(1, "minecraft:water"));

        assert!(storage.accepts(2, "water"));
        assert!(storage.accepts(2, "mekanism:oxygen"));
        assert!(storage.accepts(2, "mekanism:hydrogen"));
        assert!(!storage.accepts(2, "minecraft:lava"));

        assert!(storage.accepts(3, "minecraft:lava"));
        assert!(storage.accepts(3, "anything:goes"));

        assert!(!storage.accepts(4, "minecraft:water"));

        // Sem `tag_matcher` (registro de addon indisponivel), filtro de tag
        // nao casa: fallback documentado.
        let mut tag_only_tank = resource_tank("tag", 100);
        tag_only_tank.filter = vec![ResourceFilter::Tag("mekanism:gases".into())];
        let tag_only = MultiblockResourceStorage::new("chemical", vec![tag_only_tank], || {});
        assert!(!tag_only.accepts(0, "mekanism:oxygen"));

        // `resource_validator` simula o registro de recursos do addon.
        let validated = MultiblockResourceStorage::with_callback(
            "chemical",
            vec![resource_tank("gas", 100)],
            Arc::new(|| {}),
            ResourceStorageHooks::default()
                .with_resource_validator(|id| matches!(id, "mekanism:oxygen" | "minecraft:water")),
        );
        assert!(validated.accepts(0, "mekanism:oxygen"));
        assert!(validated.accepts(0, "water"));
        assert!(!validated.accepts(0, "mekanism:hydrogen"));
        assert_eq!(validated.insert(0, "mekanism:hydrogen", 5, false), 0);
        assert_eq!(validated.amount(0), 0);
        assert_eq!(validated.insert(0, "mekanism:oxygen", 5, false), 5);
        assert!(validated.set(0, "mekanism:oxygen", 3));
        assert_eq!(validated.amount(0), 3);
        assert!(validated.set(0, "mekanism:hydrogen", 3));
        assert_eq!(validated.amount(0), 0);
        assert_eq!(validated.resource_id(0), "");

        // Fluxo real `from_config_with_hooks`.
        let config = mod_api::serde_json::json!([
            { "id": "gas", "capacity": 10, "filter": "#mekanism:gases" }
        ]);
        let from_config = MultiblockResourceStorage::from_config_with_hooks(
            "chemical",
            Some(&config),
            &RegistrySnapshot::default(),
            || {},
            ResourceStorageHooks::default()
                .with_tag_matcher(|tag, id| tag == "mekanism:gases" && id == "mekanism:oxygen"),
        );
        assert!(from_config.accepts(0, "mekanism:oxygen"));
        assert!(!from_config.accepts(0, "mekanism:hydrogen"));
    }

    #[test]
    fn resource_storage_insert_extract_rules_and_simulation() {
        let mut tank = resource_tank("input", 100);
        tank.filter = vec![
            ResourceFilter::Id("minecraft:water".to_string()),
            ResourceFilter::Id("minecraft:lava".to_string()),
        ];
        let (counter, callback) = resource_storage_counter();
        let storage = MultiblockResourceStorage::new(
            "chemical",
            vec![tank, resource_tank("open", 10)],
            callback,
        );

        // Simular nao altera estado nem notifica.
        assert_eq!(storage.insert(0, "water", 30, true), 30);
        assert_eq!(storage.amount(0), 0);
        assert_eq!(storage.resource_id(0), "");
        assert_eq!(calls(&counter), 0);

        assert_eq!(storage.insert(0, "water", 30, false), 30);
        assert_eq!(storage.amount(0), 30);
        assert_eq!(storage.resource_id(0), "minecraft:water");
        assert_eq!(storage.space(0, "minecraft:water"), 70);
        assert_eq!(calls(&counter), 1);

        assert_eq!(storage.extract(0, "minecraft:water", 10, true), 10);
        assert_eq!(storage.amount(0), 30);
        assert_eq!(calls(&counter), 1);

        // Tanque com conteudo so aceita o mesmo recurso.
        assert_eq!(storage.insert(0, "lava", 20, false), 0);
        assert_eq!(storage.extract(0, "lava", 10, false), 0);
        assert_eq!(storage.amount(0), 30);
        assert_eq!(calls(&counter), 1);

        // Quantidades nao positivas.
        assert_eq!(storage.insert(0, "water", 0, false), 0);
        assert_eq!(storage.insert(0, "water", -5, false), 0);
        assert_eq!(storage.extract(0, "water", 0, false), 0);
        assert_eq!(storage.extract(0, "water", -1, false), 0);

        // Rejeitado pelo filtro / ids vazios ou invalidos.
        assert_eq!(storage.insert(0, "mekanism:oxygen", 5, false), 0);
        assert_eq!(storage.insert(0, "", 5, false), 0);
        assert_eq!(storage.insert(0, "   ", 5, false), 0);
        assert_eq!(storage.insert(0, "Bad Id", 5, false), 0);
        assert_eq!(storage.extract(0, "", 5, false), 0);
        assert_eq!(storage.extract(0, "Bad Id", 5, false), 0);
        assert_eq!(calls(&counter), 1);

        // Indice fora do intervalo.
        assert_eq!(storage.insert(2, "water", 5, false), 0);
        assert_eq!(storage.extract(2, "water", 5, false), 0);
        assert_eq!(calls(&counter), 1);

        // Limite de capacidade.
        assert_eq!(storage.insert(0, "minecraft:water", 90, false), 70);
        assert_eq!(storage.amount(0), 100);
        assert_eq!(calls(&counter), 2);
        assert_eq!(storage.insert(0, "water", 1, false), 0);
        assert_eq!(storage.insert(0, "water", 1, true), 0);
        assert_eq!(calls(&counter), 2);

        // Extrair tudo limpa o recurso do tanque.
        assert_eq!(storage.extract(0, "minecraft:water", 100, true), 100);
        assert_eq!(storage.amount(0), 100);
        assert_eq!(storage.extract(0, "minecraft:water", 100, false), 100);
        assert_eq!(storage.amount(0), 0);
        assert_eq!(storage.resource_id(0), "");
        assert_eq!(calls(&counter), 3);
        assert_eq!(storage.extract(0, "water", 1, false), 0);
        assert_eq!(calls(&counter), 3);

        // Tanque vazio aceita outro recurso do filtro; extracao parcial mantem id.
        assert_eq!(storage.insert(0, "lava", 5, false), 5);
        assert_eq!(storage.resource_id(0), "minecraft:lava");
        assert_eq!(calls(&counter), 4);
        assert_eq!(storage.extract(0, "minecraft:lava", 2, false), 2);
        assert_eq!(storage.amount(0), 3);
        assert_eq!(storage.resource_id(0), "minecraft:lava");
        assert_eq!(calls(&counter), 5);
        assert_eq!(storage.extract(0, "minecraft:lava", 10, false), 3);
        assert_eq!(storage.amount(0), 0);
        assert_eq!(storage.resource_id(0), "");
        assert_eq!(calls(&counter), 6);

        // Tanque sem filtro aceita qualquer id valido; extrair mais que o
        // armazenado move somente o disponivel.
        assert_eq!(storage.insert(1, "mekanism:oxygen", 6, false), 6);
        assert_eq!(storage.resource_id(1), "mekanism:oxygen");
        assert_eq!(storage.extract(1, "mekanism:oxygen", 99, false), 6);
        assert_eq!(storage.amount(1), 0);
        assert_eq!(storage.resource_id(1), "");
        assert_eq!(calls(&counter), 8);
    }

    #[test]
    fn resource_storage_clamps_transfers_to_i32_max() {
        let big_capacity = i64::from(i32::MAX) + 1000;
        let (counter, callback) = resource_storage_counter();
        let storage = MultiblockResourceStorage::new(
            "chemical",
            vec![resource_tank("big", big_capacity)],
            callback,
        );
        let huge = i64::from(i32::MAX) + 5000;
        assert_eq!(storage.insert(0, "water", huge, false), i64::from(i32::MAX));
        assert_eq!(storage.amount(0), i64::from(i32::MAX));
        assert_eq!(calls(&counter), 1);
        assert_eq!(storage.insert(0, "water", 1000, false), 1000);
        assert_eq!(storage.amount(0), big_capacity);
        assert_eq!(calls(&counter), 2);
        assert_eq!(
            storage.extract(0, "water", huge, false),
            i64::from(i32::MAX)
        );
        assert_eq!(storage.amount(0), big_capacity - i64::from(i32::MAX));
        assert_eq!(calls(&counter), 3);
        assert!(storage.set(0, "water", huge));
        assert_eq!(storage.amount(0), big_capacity);
        assert_eq!(calls(&counter), 4);
        let mut out = Compound::new();
        storage.serialize(&mut out);
        let Some(Tag::Compound(entry)) = compound_get(&out, "Tank0") else {
            panic!("expected Tank0 compound");
        };
        assert_eq!(
            compound_get(entry, "id"),
            Some(&Tag::String("minecraft:water".into()))
        );
        assert_eq!(compound_get(entry, "amount"), Some(&Tag::Int(i32::MAX)));
    }

    #[test]
    fn resource_storage_limits_are_exposed_but_not_applied() {
        let mut tank = resource_tank("limited", 100);
        tank.max_receive = 10;
        tank.max_extract = 5;
        let storage = MultiblockResourceStorage::new("chemical", vec![tank], || {});
        assert_eq!(storage.max_receive(0), 10);
        assert_eq!(storage.max_extract(0), 5);
        assert_eq!(storage.tank(0).max_receive, 10);
        assert_eq!(storage.tank(0).max_extract, 5);
        // Limites sao aplicados pelos adaptadores de capability (9.19), como
        // no MekanismChemicalStorage/ManaStorage do Java.
        assert_eq!(storage.insert(0, "water", 50, false), 50);
        assert_eq!(storage.extract(0, "water", 50, false), 50);
    }

    #[test]
    fn resource_storage_set_bypasses_filter_clamps_and_notifies_only_on_change() {
        let (counter, callback) = resource_storage_counter();
        let mut tank = resource_tank("tank", 100);
        tank.filter = vec![ResourceFilter::Id("minecraft:water".into())];
        let storage = MultiblockResourceStorage::new(
            "chemical",
            vec![tank, resource_tank("second", 10)],
            callback,
        );

        // Estado ja vazio: limpar nao muda nada nem notifica.
        assert!(!storage.set(0, "water", 0));
        assert!(!storage.set(0, "", -1));
        assert!(!storage.set(2, "water", 5));
        assert_eq!(calls(&counter), 0);

        // `set` ignora o filtro e limita a capacidade.
        assert!(storage.set(0, "lava", 500));
        assert_eq!(storage.amount(0), 100);
        assert_eq!(storage.resource_id(0), "minecraft:lava");
        assert_eq!(calls(&counter), 1);

        // Mesmo id normalizado e mesmo amount: nao notifica.
        assert!(!storage.set(0, "minecraft:lava", 100));
        assert!(!storage.set(0, "lava", 100));
        assert_eq!(calls(&counter), 1);

        assert!(storage.set(0, "water", 40));
        assert_eq!(storage.resource_id(0), "minecraft:water");
        assert_eq!(storage.amount(0), 40);
        assert_eq!(calls(&counter), 2);

        // Id invalido com amount positivo limpa o tanque (EMPTY).
        assert!(storage.set(0, "Not Valid", 10));
        assert_eq!(storage.resource_id(0), "");
        assert_eq!(storage.amount(0), 0);
        assert_eq!(calls(&counter), 3);

        // Amount <= 0 limpa.
        assert!(storage.set(0, "water", 20));
        assert!(storage.set(0, "water", 0));
        assert_eq!(storage.resource_id(0), "");
        assert_eq!(storage.amount(0), 0);
        assert_eq!(calls(&counter), 5);
        assert!(storage.set(0, "water", 20));
        assert!(storage.set(0, "water", -7));
        assert_eq!(storage.amount(0), 0);
        assert_eq!(calls(&counter), 7);

        // Tanque independente.
        assert!(storage.set(1, "mekanism:oxygen", 25));
        assert_eq!(storage.resource_id(1), "mekanism:oxygen");
        assert_eq!(storage.amount(1), 10);
        assert_eq!(calls(&counter), 8);
        assert!(!storage.set(1, "mekanism:oxygen", 10));
        assert!(!storage.set(5, "water", 1));
        assert_eq!(calls(&counter), 8);
    }

    #[test]
    fn resource_storage_notifies_immediately_and_ignores_outer_transaction() {
        let mut host = FakeHost::new();
        let (counter, callback) = resource_storage_counter();
        let storage = MultiblockResourceStorage::new(
            "chemical",
            vec![resource_tank("tank", 100)],
            callback,
        );
        let aborted: Result<(), ()> = host.transaction(|_host, _tx| {
            assert!(storage.set(0, "water", 40));
            assert_eq!(calls(&counter), 1);
            Err(())
        });
        assert_eq!(aborted, Err(()));
        // P3-3 [API]: sem journal/hook de transacao para storage do mod, o
        // abort externo nao restaura o tanque nem desfaz o callback.
        assert_eq!(storage.amount(0), 40);
        assert_eq!(calls(&counter), 1);

        let committed: Result<(), ()> = host.transaction(|_host, _tx| {
            assert!(storage.set(0, "water", 20));
            Ok(())
        });
        assert_eq!(committed, Ok(()));
        assert_eq!(storage.amount(0), 20);
        assert_eq!(calls(&counter), 2);
    }

    #[test]
    fn resource_storage_snapshot_restore_matches_tanks_and_ignores_unknown() {
        let (counter, callback) = resource_storage_counter();
        let storage = MultiblockResourceStorage::new(
            "chemical",
            vec![resource_tank("input", 100), resource_tank("output", 50)],
            callback,
        );
        storage.set(0, "water", 30);
        storage.set(1, "oxygen", 5);
        assert_eq!(calls(&counter), 2);
        assert_eq!(
            storage.snapshot(),
            vec![
                StoredResource {
                    kind: "chemical".to_string(),
                    tank: "input".to_string(),
                    id: "minecraft:water".to_string(),
                    amount: 30,
                },
                StoredResource {
                    kind: "chemical".to_string(),
                    tank: "output".to_string(),
                    id: "minecraft:oxygen".to_string(),
                    amount: 5,
                },
            ]
        );

        // Snapshot inclui tanques vazios, com id normalizado para "".
        let empty = MultiblockResourceStorage::new(
            "chemical",
            vec![resource_tank("input", 100)],
            || {},
        );
        assert_eq!(
            empty.snapshot(),
            vec![StoredResource {
                kind: "chemical".to_string(),
                tank: "input".to_string(),
                id: String::new(),
                amount: 0,
            }]
        );

        let (restore_counter, restore_callback) = resource_storage_counter();
        let target = MultiblockResourceStorage::new(
            "mana",
            vec![resource_tank("input", 20), resource_tank("output", 50)],
            restore_callback,
        );
        let stored = vec![
            StoredResource::new("chemical", "input", "lava", 99).expect("valid stored"),
            StoredResource::new("chemical", "output", "oxygen", 10).expect("valid stored"),
            StoredResource::new("mana", "missing", "water", 10).expect("valid stored"),
            StoredResource::new("chemical", "input", "water", 7).expect("valid stored"),
        ];
        target.restore(&stored);
        // `kind` e ignorado (agrupamento fica no controlador/9.16), tanque
        // desconhecido e ignorado, duplicado: o ultimo vence, capacity limita.
        assert_eq!(target.resource_id(0), "minecraft:water");
        assert_eq!(target.amount(0), 7);
        assert_eq!(target.resource_id(1), "minecraft:oxygen");
        assert_eq!(target.amount(1), 10);
        assert_eq!(calls(&restore_counter), 3);

        // Restaurar os mesmos valores nao notifica.
        target.restore(&target.snapshot());
        assert_eq!(calls(&restore_counter), 3);

        // Entrada vazia limpa o tanque correspondente.
        target.restore(&[StoredResource::new("mana", "output", "", 0).expect("empty resource")]);
        assert_eq!(target.resource_id(1), "");
        assert_eq!(target.amount(1), 0);
        assert_eq!(calls(&restore_counter), 4);

        target.restore(&empty.snapshot());
        assert_eq!(target.resource_id(0), "");
        assert_eq!(target.amount(0), 0);
        assert_eq!(calls(&restore_counter), 5);
    }

    #[test]
    fn resource_storage_nbt_serialize_deserialize_roundtrip() {
        let (counter, callback) = resource_storage_counter();
        let storage = MultiblockResourceStorage::new(
            "chemical",
            vec![resource_tank("input", 100), resource_tank("output", 50)],
            callback,
        );
        storage.set(0, "water", 30);
        assert_eq!(calls(&counter), 1);
        let mut out = Compound::new();
        storage.serialize(&mut out);
        // Tanques vazios sao omitidos; nao vazio grava `{id, amount}`.
        assert_eq!(out.len(), 1);
        let Some(Tag::Compound(entry)) = compound_get(&out, "Tank0") else {
            panic!("expected Tank0 compound");
        };
        assert_eq!(
            compound_get(entry, "id"),
            Some(&Tag::String("minecraft:water".into()))
        );
        assert_eq!(compound_get(entry, "amount"), Some(&Tag::Int(30)));
        assert_eq!(compound_get(&out, "Tank1"), None);

        let (load_counter, load_callback) = resource_storage_counter();
        let target = MultiblockResourceStorage::new(
            "chemical",
            vec![resource_tank("input", 100), resource_tank("output", 50)],
            load_callback,
        );
        target.deserialize(&out);
        assert_eq!(target.resource_id(0), "minecraft:water");
        assert_eq!(target.amount(0), 30);
        assert_eq!(target.resource_id(1), "");
        assert_eq!(target.amount(1), 0);
        assert_eq!(calls(&load_counter), 1);
        // Mesmo conteudo: nao notifica.
        target.deserialize(&out);
        assert_eq!(calls(&load_counter), 1);

        // Chave ausente limpa o tanque e notifica apenas o que mudou.
        let cleared = Compound::new();
        target.deserialize(&cleared);
        assert_eq!(target.resource_id(0), "");
        assert_eq!(target.amount(0), 0);
        assert_eq!(calls(&load_counter), 2);

        // amount long aceito; entrada invalida limpa; chaves extras/indice
        // alem de `size()` sao ignorados.
        let mut input = Compound::new();
        let mut tank0 = Compound::new();
        tank0.insert("id".into(), Tag::String("minecraft:lava".into()));
        tank0.insert("amount".into(), Tag::Long(25));
        input.insert("Tank0".into(), Tag::Compound(tank0));
        let mut tank1 = Compound::new();
        tank1.insert("id".into(), Tag::String("minecraft:water".into()));
        input.insert("Tank1".into(), Tag::Compound(tank1));
        let mut extra = Compound::new();
        extra.insert("id".into(), Tag::String("minecraft:water".into()));
        extra.insert("amount".into(), Tag::Int(5));
        input.insert("Tank9".into(), Tag::Compound(extra));
        input.insert("Other".into(), Tag::Int(1));
        target.deserialize(&input);
        assert_eq!(target.resource_id(0), "minecraft:lava");
        assert_eq!(target.amount(0), 25);
        assert_eq!(target.resource_id(1), "");
        assert_eq!(target.amount(1), 0);
        assert_eq!(calls(&load_counter), 3);

        // amount short/byte tambem sao aceitos.
        let mut small = Compound::new();
        let mut small_tank = Compound::new();
        small_tank.insert("id".into(), Tag::String("minecraft:water".into()));
        small_tank.insert("amount".into(), Tag::Short(7));
        small.insert("Tank0".into(), Tag::Compound(small_tank));
        target.deserialize(&small);
        assert_eq!(target.amount(0), 7);
        assert_eq!(calls(&load_counter), 4);

        // Entrada que nao e compound limpa o tanque.
        let mut malformed = Compound::new();
        malformed.insert("Tank0".into(), Tag::String("not a compound".into()));
        target.set(1, "oxygen", 12);
        target.deserialize(&malformed);
        assert_eq!(target.amount(0), 0);
        assert_eq!(target.resource_id(0), "");
        assert_eq!(target.amount(1), 0);
        assert_eq!(target.resource_id(1), "");

        // amount com tipo invalido limpa o tanque.
        let mut bad_amount = Compound::new();
        let mut bad_tank = Compound::new();
        bad_tank.insert("id".into(), Tag::String("minecraft:oxygen".into()));
        bad_tank.insert("amount".into(), Tag::String("12".into()));
        bad_amount.insert("Tank1".into(), Tag::Compound(bad_tank));
        target.set(1, "oxygen", 12);
        target.deserialize(&bad_amount);
        assert_eq!(target.resource_id(1), "");
        assert_eq!(target.amount(1), 0);
    }

    #[test]
    fn resource_storage_allows_port_with_symbol_block_and_tag_selectors() {
        let snapshot = RegistrySnapshot {
            blocks: ["minecraft:stone".to_string()].into_iter().collect(),
            ..RegistrySnapshot::default()
        };
        let config = mod_api::serde_json::json!([
            { "id": "any", "capacity": 10 },
            { "id": "north", "capacity": 10, "port": "n" },
            { "id": "block", "capacity": 10, "port": "minecraft:stone" },
            { "id": "tag", "capacity": 10, "port": "#minecraft:logs" },
            { "id": "invalid", "capacity": 10, "port": "not valid port" }
        ]);
        let storage =
            MultiblockResourceStorage::from_config("chemical", Some(&config), &snapshot, || {});
        let state = resource_test_block_state();
        let query = ResourceQuery { tag: true };
        let query_no_tag = ResourceQuery { tag: false };

        // Sem porta: permite qualquer simbolo.
        assert!(storage.allows_port(0, &query, 'n', state, StructureRotation::None));
        assert!(storage.allows_port(0, &query, 'q', state, StructureRotation::Clockwise90));

        // Simbolo.
        assert!(storage.allows_port(1, &query, 'n', state, StructureRotation::None));
        assert!(!storage.allows_port(1, &query, 's', state, StructureRotation::None));

        // Id de bloco (matcher via snapshot).
        assert!(storage.allows_port(2, &query, 'x', state, StructureRotation::None));
        assert!(storage.allows_port(
            2,
            &query_no_tag,
            'x',
            state,
            StructureRotation::Clockwise180
        ));

        // Tag de bloco (matcher via `BlockQuery::block_in_tag`).
        assert!(storage.allows_port(3, &query, 'x', state, StructureRotation::None));
        assert!(!storage.allows_port(
            3,
            &query_no_tag,
            'x',
            state,
            StructureRotation::None
        ));

        // Porta invalida vira `None` (permite tudo); indice invalido e' false.
        assert!(storage.allows_port(4, &query, 'q', state, StructureRotation::None));
        assert!(!storage.allows_port(5, &query, 'n', state, StructureRotation::None));
    }

    #[test]
    fn resource_storage_implements_processing_resource_storage() {
        let storage = MultiblockResourceStorage::new(
            "chemical",
            vec![resource_tank("input", 100), resource_tank("output", 50)],
            || {},
        );
        storage.set(0, "mekanism:oxygen", 12);
        let trait_ref: &dyn ResourceStorage = &storage;
        assert_eq!(trait_ref.kind(), "chemical");
        assert_eq!(trait_ref.size(), 2);
        assert_eq!(trait_ref.tank_id(0), "input");
        assert_eq!(trait_ref.tank_id(1), "output");
        assert_eq!(trait_ref.capacity(0), 100);
        assert_eq!(trait_ref.amount(0), 12);
        assert_eq!(trait_ref.resource_id(0), "mekanism:oxygen");
        assert!(trait_ref.accepts(0, "mekanism:oxygen"));
        assert_eq!(trait_ref.space(0, "mekanism:oxygen"), 88);
        assert!(!trait_ref.per_resource_space());
        assert!(!trait_ref.requires_space_to_start());
        assert_eq!(trait_ref.index_of("input"), 0);
        assert_eq!(trait_ref.index_of("output"), 1);
        assert_eq!(trait_ref.index_of("missing"), -1);

        let probes = vec![
            "mekanism:oxygen".to_string(),
            "minecraft:water".to_string(),
        ];
        let snapshot = ResourceStorageSnapshot::capture(trait_ref, &probes);
        assert_eq!(snapshot.kind(), "chemical");
        assert_eq!(snapshot.size(), 2);
        assert_eq!(snapshot.amount(0), 12);
        assert_eq!(snapshot.resource_id(0), "mekanism:oxygen");
        assert!(snapshot.accepts(0, "mekanism:oxygen"));
        assert!(snapshot.accepts(0, "minecraft:water"));
        assert!(!snapshot.accepts(0, "minecraft:lava"));
        assert_eq!(snapshot.space(0, "mekanism:oxygen"), 88);
        assert_eq!(snapshot.snapshot().len(), 2);
        assert_eq!(snapshot.snapshot()[0].id, "mekanism:oxygen");

        // Acesso mutavel pelo trait compartilha o estado (Arc).
        let mut clone = storage.clone();
        let trait_mut: &mut dyn ResourceStorage = &mut clone;
        assert_eq!(trait_mut.insert(1, "oxygen", 20, false), 20);
        assert_eq!(storage.amount(1), 20);
        assert_eq!(trait_mut.extract(1, "minecraft:oxygen", 5, false), 5);
        assert_eq!(storage.amount(1), 15);
        assert_eq!(trait_mut.insert(1, "oxygen", 100, true), 35);
        assert_eq!(storage.amount(1), 15);
    }

    #[test]
    fn resource_storage_contract_defaults_and_concrete_delegation() {
        struct MockStorage {
            kind: &'static str,
            tank_ids: Vec<&'static str>,
            resource_ids: Vec<&'static str>,
            amounts: Vec<i64>,
            capacity: i64,
        }

        impl ResourceStorageContract for MockStorage {
            fn kind(&self) -> &str {
                self.kind
            }

            fn size(&self) -> usize {
                self.tank_ids.len()
            }

            fn tank_id(&self, index: usize) -> String {
                self.tank_ids[index].to_string()
            }

            fn capacity(&self, _index: usize) -> i64 {
                self.capacity
            }

            fn amount(&self, index: usize) -> i64 {
                self.amounts[index]
            }

            fn resource_id(&self, index: usize) -> String {
                self.resource_ids[index].to_string()
            }

            fn accepts(&self, _index: usize, _resource_id: &str) -> bool {
                true
            }

            fn insert(&self, _index: usize, _resource_id: &str, _amount: i64, _simulate: bool) -> i64 {
                0
            }

            fn extract(&self, _index: usize, _resource_id: &str, _amount: i64, _simulate: bool) -> i64 {
                0
            }

            fn set(&self, _index: usize, _resource_id: &str, _amount: i64) -> bool {
                false
            }

            fn allows_port(
                &self,
                _index: usize,
                _query: &dyn BlockQuery,
                _symbol: char,
                _state: BlockState,
                _rotation: StructureRotation,
            ) -> bool {
                false
            }

            fn snapshot(&self) -> Vec<StoredResource> {
                Vec::new()
            }

            fn restore(&self, _stored: &[StoredResource]) {}

            fn serialize(&self, _output: &mut Compound) {}

            fn deserialize(&self, _input: &Compound) {}
        }

        // Tipo desconhecido (`type == null`): defaults da interface Java.
        let missing = MockStorage {
            kind: "test_contract_missing_kind",
            tank_ids: vec!["a", "b"],
            resource_ids: vec!["mekanism:oxygen", ""],
            amounts: vec![40, 0],
            capacity: 100,
        };
        assert_eq!(missing.space(0, "mekanism:oxygen"), 60);
        assert_eq!(missing.space(1, "mekanism:oxygen"), 100);
        assert!(!missing.per_resource_space());
        assert!(!missing.requires_space_to_start());
        assert_eq!(missing.index_of("a"), 0);
        assert_eq!(missing.index_of("b"), 1);
        assert_eq!(missing.index_of("c"), -1);
        assert_eq!(missing.display_name(0), Text::default());
        assert_eq!(missing.display_name(1), Text::default());
        assert_eq!(missing.color(0), 0xFFFF_FFFF);
        assert_eq!(missing.color(1), 0xFFFF_FFFF);

        let host = item_handler_host();
        let stack = handler_stack(&host, "minecraft:dirt", 3);
        let drained = missing.drain_container(0, stack.clone());
        assert_eq!(drained.item(), stack.item());
        assert_eq!(drained.count(), 3);
        let filled = missing.fill_container(0, stack.clone());
        assert_eq!(filled.item(), stack.item());
        assert_eq!(filled.count(), 3);

        // Tipo registrado nos testes (`chemical`): default consulta o tipo.
        let known = MockStorage {
            kind: "chemical",
            tank_ids: vec!["a", "b"],
            resource_ids: vec!["mekanism:oxygen", ""],
            amounts: vec![40, 0],
            capacity: 100,
        };
        assert_eq!(known.display_name(0), Text::literal("mekanism:oxygen"));
        assert_eq!(known.display_name(1), Text::default());
        assert_eq!(known.color(0), 0xFFFF_FFFF);

        // Storage concreto delega todos os metodos do contrato.
        let storage = MultiblockResourceStorage::new(
            "chemical",
            vec![resource_tank("tank", 100)],
            || {},
        );
        let contract: &dyn ResourceStorageContract = &storage;
        assert_eq!(contract.kind(), "chemical");
        assert_eq!(contract.size(), 1);
        assert_eq!(contract.tank_id(0), "tank");
        assert_eq!(contract.capacity(0), 100);
        assert_eq!(contract.amount(0), 0);
        assert_eq!(contract.resource_id(0), "");
        assert_eq!(contract.space(0, "mekanism:oxygen"), 100);
        assert!(!contract.per_resource_space());
        assert!(!contract.requires_space_to_start());
        assert!(contract.accepts(0, "mekanism:oxygen"));
        assert_eq!(contract.insert(0, "mekanism:oxygen", 25, false), 25);
        assert_eq!(contract.amount(0), 25);
        assert_eq!(contract.space(0, "mekanism:oxygen"), 75);
        assert_eq!(contract.index_of("tank"), 0);
        assert_eq!(contract.index_of("other"), -1);
        assert_eq!(contract.snapshot().len(), 1);
        assert_eq!(contract.snapshot()[0].amount, 25);
        assert_eq!(contract.snapshot()[0].id, "mekanism:oxygen");

        let drained = contract.drain_container(0, stack.clone());
        assert_eq!(drained.item(), stack.item());
        assert_eq!(drained.count(), 3);
        let filled = contract.fill_container(0, stack.clone());
        assert_eq!(filled.item(), stack.item());
        assert_eq!(filled.count(), 3);

        assert!(contract.set(0, "mekanism:hydrogen", 10));
        assert_eq!(contract.amount(0), 10);
        contract.restore(&[StoredResource::new(
            "chemical",
            "tank",
            "mekanism:oxygen",
            7,
        )
        .expect("stored resource")]);
        assert_eq!(contract.amount(0), 7);
        assert_eq!(contract.resource_id(0), "mekanism:oxygen");

        let mut compound = Compound::new();
        contract.serialize(&mut compound);
        let other = MultiblockResourceStorage::new(
            "chemical",
            vec![resource_tank("tank", 100)],
            || {},
        );
        let other_contract: &dyn ResourceStorageContract = &other;
        other_contract.deserialize(&compound);
        assert_eq!(other_contract.amount(0), 7);
        assert_eq!(other_contract.resource_id(0), "mekanism:oxygen");

        let query = ResourceQuery { tag: true };
        let state = resource_test_block_state();
        let ported = MultiblockResourceStorage::new(
            "chemical",
            vec![ResourceTankConfig {
                id: "p".to_string(),
                capacity: 10,
                max_receive: 10,
                max_extract: 10,
                filter: Vec::new(),
                port: Some(PortSelector::Symbol('n')),
            }],
            || {},
        );
        let ported_contract: &dyn ResourceStorageContract = &ported;
        assert!(ported_contract.allows_port(0, &query, 'n', state, StructureRotation::None));
        assert!(!ported_contract.allows_port(0, &query, 's', state, StructureRotation::None));
        assert!(!ported_contract.allows_port(1, &query, 'n', state, StructureRotation::None));

        assert_eq!(contract.display_name(0), Text::default());
        assert_eq!(contract.color(0), 0xFFFF_FFFF);
    }

    #[test]
    fn resource_storage_canonical_resolver_maps_ids_and_validation() {
        let hooks = ResourceStorageHooks::default()
            .with_resource_resolver(|id| {
                if id.trim().is_empty() || id == "mana" || id == "mana:mana" {
                    Some("mana".to_string())
                } else {
                    None
                }
            })
            .with_resource_validator(|_| false);
        let storage = MultiblockResourceStorage::with_callback(
            "test_p37_resolver",
            vec![resource_tank("tank", 100)],
            Arc::new(|| {}),
            hooks,
        );
        // O resolvedor tem precedencia sobre o validador booleano e preserva o
        // id canonico sem reparsear (`mana`, nao `minecraft:mana`).
        assert!(storage.accepts(0, ""));
        assert!(storage.accepts(0, "  "));
        assert!(storage.accepts(0, "mana"));
        assert!(storage.accepts(0, "mana:mana"));
        assert!(!storage.accepts(0, "water"));
        assert_eq!(storage.insert(0, "mana:mana", 25, false), 25);
        assert_eq!(storage.resource_id(0), "mana");
        assert_eq!(storage.extract(0, "", 5, false), 5);
        assert_eq!(storage.amount(0), 20);
        assert!(storage.set(0, "", 7));
        assert_eq!(storage.resource_id(0), "mana");
        assert_eq!(storage.amount(0), 7);
        // Id recusado limpa no `set` e move 0 em insert/extract.
        assert!(storage.set(0, "water", 9));
        assert_eq!(storage.amount(0), 0);
        assert_eq!(storage.insert(0, "water", 9, false), 0);
        // Compatibilidade: o validador booleano continua valendo sem resolvedor.
        let boolean_only = MultiblockResourceStorage::with_callback(
            "test_p37_resolver",
            vec![resource_tank("tank", 100)],
            Arc::new(|| {}),
            ResourceStorageHooks::default().with_resource_validator(|id| id == "minecraft:water"),
        );
        assert!(boolean_only.accepts(0, "water"));
        assert!(boolean_only.accepts(0, "minecraft:water"));
        assert!(!boolean_only.accepts(0, "lava"));
    }

    #[test]
    fn resource_storage_display_name_and_color_hooks() {
        let storage = MultiblockResourceStorage::new(
            "chemical",
            vec![resource_tank("tank", 100)],
            || {},
        );
        assert_eq!(storage.display_name(0), Text::default());
        assert_eq!(storage.display_name(3), Text::default());
        assert_eq!(storage.color(0), 0xFFFF_FFFF);
        assert_eq!(storage.color(3), 0xFFFF_FFFF);
        storage.set(0, "mekanism:oxygen", 5);
        // Sem tipo registrado (`type == null`): o default do Java devolve
        // `Component.empty()` e `0xFFFFFFFF`, nunca o id cru.
        assert_eq!(storage.display_name(0), Text::default());
        assert_eq!(storage.display_name(1), Text::default());
        assert_eq!(storage.color(0), 0xFFFF_FFFF);

        let hooks = ResourceStorageHooks::default()
            .with_display_name(|id| Text::literal(format!("name:{id}")))
            .with_color(|id| {
                if id == "mekanism:oxygen" {
                    0xFF11_2233
                } else if id.is_empty() {
                    0xFFAA_BBCC
                } else {
                    0xFF00_FF00
                }
            });
        let with_hooks = MultiblockResourceStorage::with_callback(
            "chemical",
            vec![resource_tank("tank", 100)],
            Arc::new(|| {}),
            hooks,
        );
        // Tanque vazio: displayName curto-circuita (`""`), mas color chama o
        // hook com o id vazio (o default do Java nao curto-circuita).
        assert_eq!(with_hooks.display_name(0), Text::default());
        assert_eq!(with_hooks.color(0), 0xFFAA_BBCC);
        with_hooks.set(0, "mekanism:oxygen", 5);
        assert_eq!(with_hooks.display_name(0), Text::literal("name:mekanism:oxygen"));
        assert_eq!(with_hooks.color(0), 0xFF11_2233);
        // Indice invalido: sem hook, "" / 0xFFFFFFFF.
        assert_eq!(with_hooks.display_name(5), Text::default());
        assert_eq!(with_hooks.color(5), 0xFFFF_FFFF);
    }

    #[test]
    fn resource_storage_clone_shares_state_and_callback_can_reenter() {
        let slot: Arc<Mutex<Option<MultiblockResourceStorage>>> = Arc::new(Mutex::new(None));
        let observed: Arc<Mutex<Vec<(String, i64)>>> = Arc::new(Mutex::new(Vec::new()));
        let slot_for_callback = Arc::clone(&slot);
        let observed_for_callback = Arc::clone(&observed);
        let callback = move || {
            let guard = slot_for_callback.lock().unwrap();
            if let Some(storage) = guard.as_ref() {
                observed_for_callback
                    .lock()
                    .unwrap()
                    .push((storage.resource_id(0), storage.amount(0)));
            }
        };
        let storage = MultiblockResourceStorage::new(
            "chemical",
            vec![resource_tank("tank", 100)],
            callback,
        );
        *slot.lock().unwrap() = Some(storage.clone());

        // Callback roda depois de soltar o mutex: pode consultar o storage.
        assert_eq!(storage.insert(0, "water", 10, false), 10);
        assert_eq!(storage.extract(0, "water", 4, false), 4);
        assert_eq!(
            *observed.lock().unwrap(),
            vec![
                ("minecraft:water".to_string(), 10),
                ("minecraft:water".to_string(), 6),
            ]
        );

        // Clone compartilha estado e callback.
        let clone = storage.clone();
        assert_eq!(clone.amount(0), 6);
        assert_eq!(clone.insert(0, "water", 4, false), 4);
        assert_eq!(storage.amount(0), 10);
        assert_eq!(observed.lock().unwrap().len(), 3);

        // Simular nao altera estado nem notifica.
        assert_eq!(clone.extract(0, "water", 2, true), 2);
        assert_eq!(storage.amount(0), 10);
        assert_eq!(observed.lock().unwrap().len(), 3);

        // Sem a referencia do slot o callback continua rodando sem observer.
        *slot.lock().unwrap() = None;
        assert!(storage.set(0, "water", 3));
        assert_eq!(storage.amount(0), 3);
        assert_eq!(observed.lock().unwrap().len(), 3);
    }

    // -----------------------------------------------------------------------
    // 9.14 MultiblockItemHandler
    // -----------------------------------------------------------------------

    const HANDLER_ITEMS: &[&str] = &[
        "minecraft:diamond",
        "minecraft:dirt",
        "minecraft:stick",
        "minecraft:iron_ingot",
        "minecraft:gold_ingot",
    ];

    fn item_handler_host() -> FakeHost {
        let mut host = FakeHost::new();
        host.registries
            .resolve_items(
                HANDLER_ITEMS
                    .iter()
                    .map(|id| Identifier::parse(id).expect("valid item id")),
            )
            .expect("resolve fake items");
        host
    }

    fn handler_item_key(host: &FakeHost, id: &str) -> ItemKey {
        host.item_key(&Identifier::parse(id).expect("valid item id"))
            .expect("resolved fake item")
    }

    fn handler_stack(host: &FakeHost, id: &str, count: u32) -> ItemStack {
        ItemStack::new(handler_item_key(host, id), count).expect("nonzero item stack")
    }

    fn handler_count(items: &[Option<ItemStack>], slot: usize) -> Option<u32> {
        items
            .get(slot)
            .and_then(Option::as_ref)
            .map(ItemStack::count)
    }

    fn handler_slot(
        id: &str,
        role: ItemSlotRole,
        limit: i32,
        filter: Option<ItemFilter>,
    ) -> ItemSlot {
        ItemSlot {
            id: id.to_string(),
            role,
            filter,
            limit,
            insert_faces: role.default_insert_faces(),
            extract_faces: role.default_extract_faces(),
            position: None,
        }
    }

    fn all_faces_slot(id: &str, limit: i32, filter: Option<ItemFilter>) -> ItemSlot {
        ItemSlot {
            id: id.to_string(),
            role: ItemSlotRole::Input,
            filter,
            limit,
            insert_faces: FaceSet::ALL,
            extract_faces: FaceSet::ALL,
            position: None,
        }
    }

    fn with_component(mut stack: ItemStack, id: &str, value: Tag) -> ItemStack {
        let mut patch = Compound::new();
        patch.insert(id.into(), value);
        stack
            .apply_components(&patch)
            .expect("valid component patch");
        stack
    }

    struct ItemTagHost {
        inner: FakeHost,
        item_tags: ItemTags,
    }

    struct ItemTags {
        inner: FakeHost,
        members: Vec<(Identifier, ItemKey)>,
    }

    impl mod_api::Tags for ItemTags {
        fn key(&self, id: &Identifier) -> Option<mod_api::TagKey> {
            mod_api::Tags::key(TagsHost::tags(&self.inner), id)
        }

        fn name(&self, tag: mod_api::TagKey) -> Option<Identifier> {
            mod_api::Tags::name(TagsHost::tags(&self.inner), tag)
        }

        fn is_in_tag(&self, item: ItemKey, tag: mod_api::TagKey) -> Option<bool> {
            let name = mod_api::Tags::name(TagsHost::tags(&self.inner), tag)?;
            Some(
                self.members
                    .iter()
                    .any(|(tag_id, member)| *tag_id == name && *member == item),
            )
        }
    }

    impl Host for ItemTagHost {}

    impl ItemsHost for ItemTagHost {
        fn max_stack_size(&self, item: ItemKey) -> Option<u32> {
            ItemsHost::max_stack_size(&self.inner, item)
        }

        fn max_damage(&self, item: ItemKey) -> Option<u32> {
            ItemsHost::max_damage(&self.inner, item)
        }

        fn item_key(&self, id: &Identifier) -> Option<ItemKey> {
            ItemsHost::item_key(&self.inner, id)
        }

        fn item_default_component(&self, item: ItemKey, component: &str) -> Option<Tag> {
            ItemsHost::item_default_component(&self.inner, item, component)
        }
    }

    impl TagsHost for ItemTagHost {
        fn tags(&self) -> &dyn mod_api::Tags {
            &self.item_tags
        }
    }

    mod_api::impl_host_areas!(ItemTagHost, except(items, tags));

    fn item_tag_host(pairs: &[(&str, &str)]) -> ItemTagHost {
        let inner = item_handler_host();
        let members = pairs
            .iter()
            .map(|(tag_id, item_id)| {
                (
                    Identifier::parse(tag_id).expect("valid tag id"),
                    handler_item_key(&inner, item_id),
                )
            })
            .collect();
        ItemTagHost {
            item_tags: ItemTags {
                inner: inner.clone(),
                members,
            },
            inner,
        }
    }

    #[test]
    fn item_handler_config_exposes_slots_limits_and_faces() {
        let mut insert_up = all_faces_slot("insert_up", 16, None);
        insert_up.insert_faces = FaceSet::from_directions(&[Direction::Up]);
        insert_up.extract_faces = FaceSet::EMPTY;
        let mut extract_down = all_faces_slot("extract_down", 8, None);
        extract_down.insert_faces = FaceSet::EMPTY;
        extract_down.extract_faces = FaceSet::from_directions(&[Direction::Down]);
        let mut split_faces = all_faces_slot("split", 4, None);
        split_faces.insert_faces = FaceSet::from_directions(&[Direction::East]);
        split_faces.extract_faces = FaceSet::from_directions(&[Direction::West]);

        let handler = MultiblockItemHandler::new(vec![insert_up, extract_down, split_faces]);
        assert_eq!(handler.size(), 3);
        assert_eq!(handler.container_size(), 3);
        assert_eq!(handler.get_max_stack_size(), 64);
        assert_eq!(handler.limits(), &[16, 8, 4]);
        assert_eq!(handler.get_slot_limit(0), 16);
        assert_eq!(handler.get_slot_limit(1), 8);
        assert_eq!(handler.get_slot_limit(2), 4);
        assert_eq!(handler.get_slot_limit(3), 0);
        assert_eq!(handler.get_slot_limit(99), 0);
        assert_eq!(handler.slot(0).map(|slot| slot.id.as_str()), Some("insert_up"));
        assert!(handler.slot(3).is_none());
        assert_eq!(handler.slots().len(), 3);
        assert!(handler.is_slot_index(0));
        assert!(handler.is_slot_index(2));
        assert!(!handler.is_slot_index(3));

        // `restricted_insert/extract` = conjunto de faces vazio.
        assert!(!handler.is_slot_restricted_for_insert(0));
        assert!(handler.is_slot_restricted_for_extract(0));
        assert!(handler.is_slot_restricted_for_insert(1));
        assert!(!handler.is_slot_restricted_for_extract(1));
        assert!(!handler.is_slot_restricted_for_insert(2));
        assert!(!handler.is_slot_restricted_for_extract(2));
        assert!(!handler.is_slot_restricted_for_insert(9));
        assert!(!handler.is_slot_restricted_for_extract(9));

        // `getSlotsForFace`: acessivel se `canInsertFrom || canExtractTo`.
        assert_eq!(handler.get_slots_for_face(None), &[0, 1, 2]);
        assert_eq!(handler.get_slots_for_face(Some(Direction::Up)), &[0]);
        assert_eq!(handler.get_slots_for_face(Some(Direction::Down)), &[1]);
        assert_eq!(handler.get_slots_for_face(Some(Direction::East)), &[2]);
        assert_eq!(handler.get_slots_for_face(Some(Direction::West)), &[2]);
        assert!(handler
            .get_slots_for_face(Some(Direction::North))
            .is_empty());
        assert!(handler
            .get_slots_for_face(Some(Direction::South))
            .is_empty());

        let debug = format!("{handler:?}");
        assert!(debug.contains("MultiblockItemHandler"));
        assert!(debug.contains("lock_provider: false"));
        assert!(debug.contains("on_change: false"));
        assert!(debug.contains("insert_up"));
    }

    #[test]
    fn item_handler_filters_limits_and_faces_follow_java() {
        let mut host = item_handler_host();
        host.registries.item_component(
            "minecraft:stick",
            "minecraft:max_stack_size",
            Tag::Int(16),
        );
        let gold_filter = Some(ItemFilter::Item {
            id: "minecraft:gold_ingot".to_string(),
            key: None,
        });
        let handler = MultiblockItemHandler::new(vec![
            all_faces_slot("gold", 10, gold_filter),
            all_faces_slot("any", 64, None),
            all_faces_slot("small", 5, None),
            handler_slot("insert_up", ItemSlotRole::Input, 64, None),
        ]);
        let mut faces_up = handler.slots()[3].clone();
        faces_up.insert_faces = FaceSet::from_directions(&[Direction::Up]);
        faces_up.extract_faces = FaceSet::from_directions(&[Direction::Down]);
        let face_handler = MultiblockItemHandler::new(vec![faces_up]);

        let gold10 = handler_stack(&host, "minecraft:gold_ingot", 10);
        let gold11 = handler_stack(&host, "minecraft:gold_ingot", 11);
        let gold4 = handler_stack(&host, "minecraft:gold_ingot", 4);
        let gold5 = handler_stack(&host, "minecraft:gold_ingot", 5);
        let dirt5 = handler_stack(&host, "minecraft:dirt", 5);
        let stick16 = handler_stack(&host, "minecraft:stick", 16);
        let stick17 = handler_stack(&host, "minecraft:stick", 17);
        let stick6 = handler_stack(&host, "minecraft:stick", 6);
        let stick7 = handler_stack(&host, "minecraft:stick", 7);
        let stick10 = handler_stack(&host, "minecraft:stick", 10);

        let empty = vec![None, None, None, None];
        assert!(handler.can_place_item(&host, &empty, 0, &gold10));
        assert!(!handler.can_place_item(&host, &empty, 0, &gold11));
        assert!(!handler.can_place_item(&host, &empty, 0, &dirt5));
        assert!(!handler.can_place_item(&host, &empty, 9, &gold4));

        // Soma no mesmo item/componentes deve caber no limite; item diferente
        // em slot ocupado e' aceito pelo `canPlaceItem` (o insert rejeita).
        let with_gold6 = vec![Some(handler_stack(&host, "minecraft:gold_ingot", 6)), None, None, None];
        assert!(handler.can_place_item(&host, &with_gold6, 0, &gold4));
        assert!(!handler.can_place_item(&host, &with_gold6, 0, &gold5));

        let with_dirt10 = vec![None, Some(handler_stack(&host, "minecraft:dirt", 10)), None, None];
        let gold60 = handler_stack(&host, "minecraft:gold_ingot", 60);
        assert!(handler.can_place_item(&host, &with_dirt10, 1, &gold60));

        // Max stack do item (host) limita o slot; componente do stack tambem.
        assert!(handler.can_place_item(&host, &empty, 1, &stick16));
        assert!(!handler.can_place_item(&host, &empty, 1, &stick17));
        assert!(!handler.can_place_item(&host, &empty, 2, &stick6));
        assert!(handler.can_place_item(
            &host,
            &empty,
            2,
            &handler_stack(&host, "minecraft:dirt", 5)
        ));
        assert!(!handler.can_place_item(
            &host,
            &empty,
            2,
            &handler_stack(&host, "minecraft:dirt", 6)
        ));

        let stick10_slot = vec![None, Some(stick10.clone()), None, None];
        assert!(handler.can_place_item(&host, &stick10_slot, 1, &stick6));
        assert!(!handler.can_place_item(&host, &stick10_slot, 1, &stick7));

        let dirt8 = with_component(
            handler_stack(&host, "minecraft:dirt", 8),
            "minecraft:max_stack_size",
            Tag::Int(8),
        );
        let dirt9 = with_component(
            handler_stack(&host, "minecraft:dirt", 9),
            "minecraft:max_stack_size",
            Tag::Int(9),
        );
        assert!(handler.can_place_item(&host, &empty, 1, &dirt8));
        assert!(handler.can_place_item(&host, &empty, 1, &dirt9));
        let dirt9_ok = with_component(
            handler_stack(&host, "minecraft:dirt", 9),
            "minecraft:max_stack_size",
            Tag::Int(9),
        );
        assert!(handler.can_place_item(&host, &empty, 1, &dirt9_ok));
        let dirt10_max9 = with_component(
            handler_stack(&host, "minecraft:dirt", 10),
            "minecraft:max_stack_size",
            Tag::Int(9),
        );
        assert!(!handler.can_place_item(&host, &empty, 1, &dirt10_max9));
        // O componente `max_stack_size=8` do stack vence o maximo 64 do item.
        assert!(!handler.can_place_item(
            &host,
            &empty,
            1,
            &with_component(
                handler_stack(&host, "minecraft:dirt", 9),
                "minecraft:max_stack_size",
                Tag::Int(8)
            )
        ));

        // Filtro de item inexistente nunca casa.
        let missing_filter = MultiblockItemHandler::new(vec![all_faces_slot(
            "missing",
            64,
            Some(ItemFilter::Item {
                id: "minecraft:missing".to_string(),
                key: None,
            }),
        )]);
        assert!(!missing_filter.can_place_item(&host, &empty, 0, &dirt5));

        // `canPlaceItemThroughFace` ignora contagem/limite, mas checa face,
        // filtro e trava.
        let gold999 = handler_stack(&host, "minecraft:gold_ingot", 999);
        assert!(handler.can_place_item_through_face(&host, 0, &gold999, Some(Direction::Up)));
        assert!(handler.can_place_item_through_face(&host, 0, &gold999, Some(Direction::Down)));
        assert!(!handler.can_place_item_through_face(&host, 0, &gold999, None));
        assert!(!handler.can_place_item_through_face(&host, 0, &dirt5, Some(Direction::Up)));
        assert!(!handler.can_place_item_through_face(&host, 9, &gold999, Some(Direction::Up)));
        assert!(face_handler.can_place_item_through_face(
            &host,
            0,
            &gold999,
            Some(Direction::Up)
        ));
        assert!(!face_handler.can_place_item_through_face(
            &host,
            0,
            &gold999,
            Some(Direction::Down)
        ));
        assert!(!face_handler.can_place_item_through_face(&host, 0, &gold999, None));
        // `canTakeItemThroughFace` ignora o stack e checa so indice + face.
        let arbitrary = handler_stack(&host, "minecraft:dirt", 1);
        assert!(face_handler.can_take_item_through_face(0, &arbitrary, Some(Direction::Down)));
        assert!(!face_handler.can_take_item_through_face(0, &arbitrary, Some(Direction::Up)));
        assert!(!face_handler.can_take_item_through_face(0, &arbitrary, None));
        assert!(!face_handler.can_take_item_through_face(9, &arbitrary, Some(Direction::Down)));
        assert!(handler.can_take_item_through_face(0, &arbitrary, Some(Direction::North)));
    }

    #[test]
    fn item_handler_insert_merges_limits_remainders_and_automation() {
        let mut host = item_handler_host();
        host.registries.item_component(
            "minecraft:stick",
            "minecraft:max_stack_size",
            Tag::Int(16),
        );
        let gold_filter = Some(ItemFilter::Item {
            id: "minecraft:gold_ingot".to_string(),
            key: None,
        });
        let mut restricted_insert = all_faces_slot("automation", 64, None);
        restricted_insert.insert_faces = FaceSet::EMPTY;
        let iron_filter = Some(ItemFilter::Item {
            id: "minecraft:iron_ingot".to_string(),
            key: None,
        });
        let (counter, callback) = resource_storage_counter();
        let handler = MultiblockItemHandler::new(vec![
            all_faces_slot("gold", 10, gold_filter),
            all_faces_slot("any", 64, None),
            restricted_insert,
            all_faces_slot("iron", 64, iron_filter),
        ])
        .with_on_change(callback);
        let mut items = vec![None, None, None, None];

        // Insercao parcial e remainder com limite do slot.
        let gold4 = handler_stack(&host, "minecraft:gold_ingot", 4);
        assert!(handler
            .insert_item(&host, &mut items, 0, &gold4, false, false)
            .is_none());
        assert_eq!(handler_count(&items, 0), Some(4));
        assert_eq!(calls(&counter), 1);

        let gold9 = handler_stack(&host, "minecraft:gold_ingot", 9);
        let remainder = handler
            .insert_item(&host, &mut items, 0, &gold9, false, false)
            .expect("partial insert leaves remainder");
        assert_eq!(remainder.count(), 3);
        assert_eq!(handler_count(&items, 0), Some(10));
        assert_eq!(calls(&counter), 2);

        // Cheio: nenhuma mudanca nem callback.
        let gold1 = handler_stack(&host, "minecraft:gold_ingot", 1);
        let remainder = handler
            .insert_item(&host, &mut items, 0, &gold1, false, false)
            .expect("full slot rejects");
        assert_eq!(remainder.count(), 1);
        assert_eq!(handler_count(&items, 0), Some(10));
        assert_eq!(calls(&counter), 2);

        // Filtro rejeita item diferente.
        let dirt5 = handler_stack(&host, "minecraft:dirt", 5);
        let remainder = handler
            .insert_item(&host, &mut items, 0, &dirt5, false, false)
            .expect("filter rejects dirt");
        assert_eq!(remainder.count(), 5);
        assert_eq!(calls(&counter), 2);

        // Merge em slot sem filtro e transbordo para item diferente.
        let gold5 = handler_stack(&host, "minecraft:gold_ingot", 5);
        assert!(handler
            .insert_item(&host, &mut items, 1, &gold5, false, false)
            .is_none());
        assert_eq!(handler_count(&items, 1), Some(5));
        assert_eq!(calls(&counter), 3);
        let gold7 = handler_stack(&host, "minecraft:gold_ingot", 7);
        assert!(handler
            .insert_item(&host, &mut items, 1, &gold7, false, false)
            .is_none());
        assert_eq!(handler_count(&items, 1), Some(12));
        assert_eq!(calls(&counter), 4);
        let dirt3 = handler_stack(&host, "minecraft:dirt", 3);
        let remainder = handler
            .insert_item(&host, &mut items, 1, &dirt3, false, false)
            .expect("different item rejected");
        assert_eq!(remainder.item(), handler_item_key(&host, "minecraft:dirt"));
        assert_eq!(handler_count(&items, 1), Some(12));
        assert_eq!(calls(&counter), 4);

        let gold60 = handler_stack(&host, "minecraft:gold_ingot", 60);
        let remainder = handler
            .insert_item(&host, &mut items, 1, &gold60, false, false)
            .expect("capacity partial");
        assert_eq!(remainder.count(), 8);
        assert_eq!(handler_count(&items, 1), Some(64));
        assert_eq!(calls(&counter), 5);

        // Simulacao nao muta nem notifica, mas devolve o remainder.
        let iron20 = handler_stack(&host, "minecraft:iron_ingot", 20);
        assert!(handler
            .insert_item(&host, &mut items, 3, &iron20, true, false)
            .is_none());
        assert!(items[3].is_none());
        assert_eq!(calls(&counter), 5);
        assert!(handler
            .insert_item(&host, &mut items, 3, &iron20, false, false)
            .is_none());
        assert_eq!(handler_count(&items, 3), Some(20));
        assert_eq!(calls(&counter), 6);

        // `fromAutomation` bloqueia slot sem `insertFaces`; manual passa.
        let dirt3 = handler_stack(&host, "minecraft:dirt", 3);
        let remainder = handler
            .insert_item(&host, &mut items, 2, &dirt3, false, true)
            .expect("automation restricted");
        assert_eq!(remainder.count(), 3);
        assert!(items[2].is_none());
        assert_eq!(calls(&counter), 6);
        assert!(handler
            .insert_item(&host, &mut items, 2, &dirt3, false, false)
            .is_none());
        assert_eq!(handler_count(&items, 2), Some(3));
        assert_eq!(calls(&counter), 7);

        // Indice invalido e slice menor que os slots: devolve o stack sem panic.
        let remainder = handler
            .insert_item(&host, &mut items, 9, &dirt3, false, false)
            .expect("invalid slot");
        assert_eq!(remainder.count(), 3);
        let mut short: Vec<Option<ItemStack>> = Vec::new();
        let remainder = handler
            .insert_item(&host, &mut short, 0, &dirt3, false, false)
            .expect("missing backing slot");
        assert_eq!(remainder.count(), 3);
        assert_eq!(calls(&counter), 7);

        // Max stack do item (host) e componente do stack limitam o insert.
        let max_handler = MultiblockItemHandler::new(vec![all_faces_slot("s", 64, None)]);
        let mut max_items = vec![None];
        let stick20 = handler_stack(&host, "minecraft:stick", 20);
        let remainder = max_handler
            .insert_item(&host, &mut max_items, 0, &stick20, false, false)
            .expect("stick max stack");
        assert_eq!(remainder.count(), 4);
        assert_eq!(handler_count(&max_items, 0), Some(16));
        let mut sim_items = vec![None];
        let remainder = max_handler
            .insert_item(&host, &mut sim_items, 0, &stick20, true, false)
            .expect("simulated partial insert leaves remainder");
        assert_eq!(remainder.count(), 4);
        assert!(sim_items[0].is_none());
        let dirt12 = with_component(
            handler_stack(&host, "minecraft:dirt", 12),
            "minecraft:max_stack_size",
            Tag::Int(8),
        );
        let mut comp_items = vec![None];
        let remainder = max_handler
            .insert_item(&host, &mut comp_items, 0, &dirt12, false, false)
            .expect("component max stack");
        assert_eq!(remainder.count(), 4);
        assert_eq!(handler_count(&comp_items, 0), Some(8));
    }

    #[test]
    fn item_handler_extract_remove_clear_count_and_empty() {
        let host = item_handler_host();
        let mut restricted_extract = all_faces_slot("automation", 64, None);
        restricted_extract.extract_faces = FaceSet::EMPTY;
        let (counter, callback) = resource_storage_counter();
        let handler = MultiblockItemHandler::new(vec![
            all_faces_slot("a", 64, None),
            restricted_extract,
            all_faces_slot("b", 64, None),
            all_faces_slot("c", 64, None),
        ])
        .with_on_change(callback);
        let gold10 = handler_stack(&host, "minecraft:gold_ingot", 10);
        let dirt5 = handler_stack(&host, "minecraft:dirt", 5);
        let gold3 = handler_stack(&host, "minecraft:gold_ingot", 3);
        let mut items = vec![Some(gold10), Some(dirt5), Some(gold3), None];

        assert_eq!(handler.get_item(&items, 0).map(ItemStack::count), Some(10));
        assert!(handler.get_item(&items, 3).is_none());
        assert!(handler.get_item(&items, 9).is_none());

        // Simulacao devolve a extracao sem mutar nem notificar.
        let extracted = handler
            .extract_item(&mut items, 0, 4, true, false)
            .expect("simulated extraction");
        assert_eq!(extracted.count(), 4);
        assert_eq!(handler_count(&items, 0), Some(10));
        assert_eq!(calls(&counter), 0);

        let extracted = handler
            .extract_item(&mut items, 0, 4, false, false)
            .expect("partial extraction");
        assert_eq!(extracted.count(), 4);
        assert_eq!(handler_count(&items, 0), Some(6));
        assert_eq!(calls(&counter), 1);

        let extracted = handler
            .extract_item(&mut items, 0, 100, false, false)
            .expect("full extraction");
        assert_eq!(extracted.count(), 6);
        assert!(items[0].is_none());
        assert_eq!(calls(&counter), 2);
        assert!(handler.extract_item(&mut items, 0, 1, false, false).is_none());
        assert_eq!(calls(&counter), 2);

        // Extracao automatica bloqueada em slot sem `extractFaces`; manual passa.
        assert!(handler
            .extract_item(&mut items, 1, 5, false, true)
            .is_none());
        assert_eq!(handler_count(&items, 1), Some(5));
        assert_eq!(calls(&counter), 2);
        let extracted = handler
            .extract_item(&mut items, 1, 2, false, false)
            .expect("manual extraction");
        assert_eq!(extracted.count(), 2);
        assert_eq!(handler_count(&items, 1), Some(3));
        assert_eq!(calls(&counter), 3);
        // Slot nao vazio com `amount == 0` fora de simulacao notifica sem
        // mutar (o `shrink(0)` + `onContentsChanged` do Java); simulacao,
        // slot vazio, automacao bloqueada e indice invalido nao notificam.
        assert!(handler.extract_item(&mut items, 1, 0, true, false).is_none());
        assert_eq!(calls(&counter), 3);
        assert!(handler.extract_item(&mut items, 1, 0, false, true).is_none());
        assert_eq!(calls(&counter), 3);
        assert!(handler.extract_item(&mut items, 1, 0, false, false).is_none());
        assert_eq!(handler_count(&items, 1), Some(3));
        assert_eq!(calls(&counter), 4);
        assert!(handler.extract_item(&mut items, 0, 0, false, false).is_none());
        assert_eq!(calls(&counter), 4);
        assert!(handler.extract_item(&mut items, 9, 1, false, false).is_none());
        assert_eq!(calls(&counter), 4);

        // removeItem ignora filtro/trava/faces; slot nao vazio notifica
        // (inclusive amount 0), slot vazio/indice invalido nao notifica.
        assert!(handler.remove_item(&mut items, 2, 0).is_none());
        assert_eq!(handler_count(&items, 2), Some(3));
        assert_eq!(calls(&counter), 5);
        let removed = handler.remove_item(&mut items, 2, 2).expect("remove 2");
        assert_eq!(removed.count(), 2);
        assert_eq!(handler_count(&items, 2), Some(1));
        assert_eq!(calls(&counter), 6);
        assert!(handler.remove_item(&mut items, 2, 0).is_none());
        assert_eq!(handler_count(&items, 2), Some(1));
        assert_eq!(calls(&counter), 7);
        let removed = handler.remove_item(&mut items, 2, 5).expect("remove rest");
        assert_eq!(removed.count(), 1);
        assert!(items[2].is_none());
        assert_eq!(calls(&counter), 8);
        assert!(handler.remove_item(&mut items, 2, 0).is_none());
        assert!(handler.remove_item(&mut items, 2, 1).is_none());
        assert!(handler.remove_item(&mut items, 9, 1).is_none());
        assert_eq!(calls(&counter), 8);

        // removeItemNoUpdate retira tudo sem notificar.
        let taken = handler
            .remove_item_no_update(&mut items, 1)
            .expect("take slot 1");
        assert_eq!(taken.count(), 3);
        assert!(items[1].is_none());
        assert_eq!(calls(&counter), 8);
        assert!(handler.remove_item_no_update(&mut items, 1).is_none());
        assert!(handler.remove_item_no_update(&mut items, 9).is_none());

        // countItem conta identidade do item (ignora componentes) e is_empty
        // considera apenas 0..size.
        let mut counted = vec![
            Some(handler_stack(&host, "minecraft:gold_ingot", 2)),
            Some(handler_stack(&host, "minecraft:dirt", 4)),
            Some(handler_stack(&host, "minecraft:gold_ingot", 1)),
            Some(handler_stack(&host, "minecraft:iron_ingot", 7)),
        ];
        counted[0] = Some(with_component(
            counted[0].clone().unwrap(),
            "minecraft:custom_name",
            Tag::String("Named".into()),
        ));
        let gold = handler_item_key(&host, "minecraft:gold_ingot");
        let dirt = handler_item_key(&host, "minecraft:dirt");
        let iron = handler_item_key(&host, "minecraft:iron_ingot");
        assert_eq!(handler.count_item(&counted, gold), 3);
        assert_eq!(handler.count_item(&counted, dirt), 4);
        assert_eq!(handler.count_item(&counted, iron), 7);
        assert!(!handler.is_empty(&counted));

        // Itens alem de `size` ficam fora de isEmpty/countItem.
        let mut extra = vec![
            None,
            None,
            None,
            None,
            Some(handler_stack(&host, "minecraft:iron_ingot", 4)),
        ];
        assert!(handler.is_empty(&extra));
        assert_eq!(handler.count_item(&extra, iron), 0);

        // clearContent limpa 0..size (deixa o excedente da slice) e notifica
        // mesmo quando ja vazio.
        handler.clear_content(&mut counted);
        assert!(counted[0].is_none());
        assert!(counted[1].is_none());
        assert!(counted[2].is_none());
        assert!(counted[3].is_none());
        assert_eq!(calls(&counter), 9);
        handler.clear_content(&mut counted);
        assert_eq!(calls(&counter), 10);
        extra.clear();
        assert!(handler.is_empty(&extra));
    }

    #[test]
    fn item_handler_set_item_validates_limit_filter_lock_and_empty() {
        let host = item_handler_host();
        let gold_filter = Some(ItemFilter::Item {
            id: "minecraft:gold_ingot".to_string(),
            key: None,
        });
        let (counter, callback) = resource_storage_counter();
        let handler = MultiblockItemHandler::new(vec![
            all_faces_slot("gold", 10, gold_filter),
            all_faces_slot("small", 5, None),
            all_faces_slot("facing", 64, None),
        ])
        .with_on_change(callback);
        let mut items = vec![None, None, None];

        // Vazio limpa e notifica (mesmo ja vazio), como o `super.setItem`.
        handler.set_item(&host, &mut items, 0, None);
        assert!(items[0].is_none());
        assert_eq!(calls(&counter), 1);

        let gold10 = handler_stack(&host, "minecraft:gold_ingot", 10);
        handler.set_item(&host, &mut items, 0, Some(gold10));
        assert_eq!(handler_count(&items, 0), Some(10));
        assert_eq!(calls(&counter), 2);

        handler.set_item(
            &host,
            &mut items,
            0,
            Some(handler_stack(&host, "minecraft:gold_ingot", 11)),
        );
        assert_eq!(handler_count(&items, 0), Some(10));
        assert_eq!(calls(&counter), 2);

        handler.set_item(
            &host,
            &mut items,
            0,
            Some(handler_stack(&host, "minecraft:dirt", 1)),
        );
        assert_eq!(handler_count(&items, 0), Some(10));
        assert_eq!(calls(&counter), 2);

        handler.set_item(&host, &mut items, 0, None);
        assert!(items[0].is_none());
        assert_eq!(calls(&counter), 3);

        handler.set_item(
            &host,
            &mut items,
            1,
            Some(handler_stack(&host, "minecraft:dirt", 5)),
        );
        assert_eq!(handler_count(&items, 1), Some(5));
        assert_eq!(calls(&counter), 4);
        handler.set_item(
            &host,
            &mut items,
            1,
            Some(handler_stack(&host, "minecraft:dirt", 6)),
        );
        assert_eq!(handler_count(&items, 1), Some(5));
        assert_eq!(calls(&counter), 4);

        let named = with_component(
            handler_stack(&host, "minecraft:dirt", 3),
            "minecraft:custom_name",
            Tag::String("Named".into()),
        );
        handler.set_item(&host, &mut items, 1, Some(named.clone()));
        let stored = handler.get_item(&items, 1).expect("stored named dirt");
        assert_eq!(stored.count(), 3);
        assert!(stored.is_stackable_with(&named));
        assert_eq!(calls(&counter), 5);

        // Indice invalido e slice menor sao no-op sem notificar.
        handler.set_item(&host, &mut items, 9, None);
        let mut short = vec![None];
        handler.set_item(&host, &mut short, 2, None);
        assert_eq!(calls(&counter), 5);

        // `setItem` nao consulta faces: slot sem faces ainda aceita escrita manual.
        let mut no_faces = all_faces_slot("storage", 64, None);
        no_faces.insert_faces = FaceSet::EMPTY;
        no_faces.extract_faces = FaceSet::EMPTY;
        let mut faces_handler_items = vec![None];
        let faces_handler = MultiblockItemHandler::new(vec![no_faces]);
        faces_handler.set_item(
            &host,
            &mut faces_handler_items,
            0,
            Some(handler_stack(&host, "minecraft:dirt", 2)),
        );
        assert_eq!(handler_count(&faces_handler_items, 0), Some(2));
        assert!(!faces_handler.can_place_item_through_face(
            &host,
            0,
            &handler_stack(&host, "minecraft:dirt", 2),
            Some(Direction::Up)
        ));
    }

    #[test]
    fn slot_lock_normalizes_matches_keys_and_equality() {
        let host = item_handler_host();
        let diamond = handler_stack(&host, "minecraft:diamond", 1);
        let diamond5 = handler_stack(&host, "minecraft:diamond", 5);
        let dirt = handler_stack(&host, "minecraft:dirt", 1);
        let named = with_component(
            diamond.clone(),
            "minecraft:custom_name",
            Tag::String("Locked".into()),
        );

        // Contagem normalizada para 1.
        let lock = SlotLock::new("input", 0, Some(diamond5.clone()));
        assert_eq!(lock.slot_id(), "input");
        assert_eq!(lock.slot_index(), 0);
        assert_eq!(lock.stack().map(ItemStack::count), Some(1));
        assert_eq!(lock.key(), "input");

        // `matches` compara item + componentes, ignorando contagem.
        assert!(lock.matches(&diamond));
        assert!(lock.matches(&handler_stack(&host, "minecraft:diamond", 7)));
        assert!(!lock.matches(&dirt));
        assert!(!lock.matches(&named));

        let named_lock = SlotLock::new("input", 0, Some(named.clone()));
        assert!(named_lock.matches(&named));
        assert!(!named_lock.matches(&diamond));

        // Lock vazio nunca casa e nao carrega stack.
        let empty_lock = SlotLock::new("input", 0, None);
        assert!(empty_lock.stack().is_none());
        assert!(!empty_lock.matches(&diamond));

        // Igualdade ignora contagem e distingue slot/item/componentes/vazio.
        let same = SlotLock::new("input", 0, Some(handler_stack(&host, "minecraft:diamond", 1)));
        assert_eq!(lock, same);
        assert_eq!(
            SlotLock::new("input", 0, Some(diamond5)),
            SlotLock::new("input", 0, Some(diamond.clone()))
        );
        assert_ne!(lock, named_lock);
        assert_ne!(lock, empty_lock);
        assert_ne!(lock, SlotLock::new("other", 0, Some(diamond.clone())));
        assert_ne!(lock, SlotLock::new("input", 1, Some(diamond.clone())));
        assert_eq!(empty_lock, SlotLock::new("input", 0, None));

        // `key()` usa `#indice` quando o id e' blank; -1 e' permitido.
        assert_eq!(SlotLock::new("", 2, None).key(), "#2");
        assert_eq!(SlotLock::new("   ", -1, None).key(), "#-1");
        assert_eq!(SlotLock::new("input", -1, None).key(), "input");

        let message = panic_message(|| {
            let _ = SlotLock::new("input", -2, None);
        });
        assert!(message.contains("slotIndex cannot be less than -1"), "{message}");
    }

    #[test]
    fn item_handler_lock_provider_blocks_and_allows_like_java() {
        let host = item_handler_host();
        let diamond1 = handler_stack(&host, "minecraft:diamond", 1);
        let diamond3 = handler_stack(&host, "minecraft:diamond", 3);
        let dirt = handler_stack(&host, "minecraft:dirt", 1);
        let named_diamond = with_component(
            diamond1.clone(),
            "minecraft:custom_name",
            Tag::String("Locked".into()),
        );
        let item_lock = SlotLock::new("input", 0, Some(diamond1.clone()));
        let empty_lock = SlotLock::new("input", 0, None);
        let active: Arc<Mutex<Option<SlotLock>>> = Arc::new(Mutex::new(Some(empty_lock)));
        let active_for_provider = Arc::clone(&active);
        let (counter, callback) = resource_storage_counter();
        let handler = MultiblockItemHandler::with_lock_provider(
            vec![
                all_faces_slot("input", 64, None),
                all_faces_slot("free", 64, None),
            ],
            move |slot| {
                if slot == 0 {
                    active_for_provider.lock().unwrap().clone()
                } else {
                    None
                }
            },
        )
        .with_on_change(callback);
        let mut items = vec![None, None];

        assert!(format!("{handler:?}").contains("lock_provider: true"));
        assert!(handler.lock_allows(0, &diamond1) == false);
        assert!(handler.lock_allows(1, &dirt));
        assert!(!handler.lock_allows(9, &dirt));

        // Lock vazio (stack EMPTY) rejeita qualquer colocacao.
        handler.set_item(&host, &mut items, 0, Some(diamond1.clone()));
        assert!(items[0].is_none());
        assert_eq!(calls(&counter), 0);
        let remainder = handler
            .insert_item(&host, &mut items, 0, &diamond1, false, false)
            .expect("empty lock rejects insert");
        assert_eq!(remainder.count(), 1);
        assert!(!handler.can_place_item(&host, &items, 0, &diamond1));
        assert!(!handler.can_place_item_through_face(
            &host,
            0,
            &diamond1,
            Some(Direction::Up)
        ));

        // Limpar um slot travado nao consulta a trava (branch vazio do setItem).
        items[0] = Some(diamond1.clone());
        handler.set_item(&host, &mut items, 0, None);
        assert!(items[0].is_none());
        assert_eq!(calls(&counter), 1);

        // Lock de item: aceita so o item/componentes travados e empilha ate o limite.
        *active.lock().unwrap() = Some(item_lock);
        assert!(handler.lock_allows(0, &diamond1));
        assert!(!handler.lock_allows(0, &dirt));
        assert!(!handler.lock_allows(0, &named_diamond));
        assert!(handler.can_place_item(&host, &items, 0, &diamond1));
        assert!(!handler.can_place_item(&host, &items, 0, &named_diamond));
        assert!(handler.can_place_item_through_face(
            &host,
            0,
            &diamond1,
            Some(Direction::Up)
        ));
        assert!(!handler.can_place_item_through_face(
            &host,
            0,
            &named_diamond,
            Some(Direction::Up)
        ));

        handler.set_item(&host, &mut items, 0, Some(diamond1.clone()));
        assert_eq!(handler_count(&items, 0), Some(1));
        assert_eq!(calls(&counter), 2);
        handler.set_item(&host, &mut items, 0, Some(dirt.clone()));
        assert_eq!(
            handler.get_item(&items, 0).map(|stack| stack.item()),
            Some(diamond1.item())
        );
        assert_eq!(calls(&counter), 2);
        handler.set_item(&host, &mut items, 0, Some(named_diamond.clone()));
        assert_eq!(handler_count(&items, 0), Some(1));
        assert_eq!(calls(&counter), 2);

        // Insert merge com lock compativel; item diferente rejeitado.
        assert!(handler
            .insert_item(&host, &mut items, 0, &diamond3, false, false)
            .is_none());
        assert_eq!(handler_count(&items, 0), Some(4));
        assert_eq!(calls(&counter), 3);
        let remainder = handler
            .insert_item(&host, &mut items, 0, &dirt, false, false)
            .expect("lock rejects dirt");
        assert_eq!(remainder.count(), 1);
        assert_eq!(calls(&counter), 3);

        // Remover/substituir depois do lock: slot 1 sem trava continua livre.
        let removed = handler.remove_item(&mut items, 0, 4).expect("remove locked");
        assert_eq!(removed.count(), 4);
        assert_eq!(calls(&counter), 4);
        handler.set_item(&host, &mut items, 1, Some(dirt.clone()));
        assert_eq!(handler_count(&items, 1), Some(1));
        assert_eq!(calls(&counter), 5);
        // Lock de item com pilha nomeada so casa a nomeada.
        *active.lock().unwrap() = Some(SlotLock::new("input", 0, Some(named_diamond.clone())));
        handler.set_item(&host, &mut items, 0, Some(diamond1));
        assert!(items[0].is_none());
        handler.set_item(&host, &mut items, 0, Some(named_diamond));
        assert_eq!(handler_count(&items, 0), Some(1));
    }

    #[test]
    fn item_handler_filters_use_item_keys_and_tags_from_host() {
        let host = item_handler_host();
        let diamond = handler_stack(&host, "minecraft:diamond", 1);
        let dirt = handler_stack(&host, "minecraft:dirt", 1);
        let diamond_key = handler_item_key(&host, "minecraft:diamond");

        let handler = MultiblockItemHandler::new(vec![
            all_faces_slot(
                "diamond",
                64,
                Some(ItemFilter::Item {
                    id: "minecraft:diamond".to_string(),
                    key: None,
                }),
            ),
            all_faces_slot(
                "missing",
                64,
                Some(ItemFilter::Item {
                    id: "minecraft:missing".to_string(),
                    key: None,
                }),
            ),
            all_faces_slot(
                "resolved",
                64,
                Some(ItemFilter::Item {
                    id: "ignored:id".to_string(),
                    key: Some(diamond_key),
                }),
            ),
        ]);
        let mut items = vec![None, None, None];
        assert!(handler.can_place_item(&host, &items, 0, &diamond));
        assert!(!handler.can_place_item(&host, &items, 0, &dirt));
        assert!(handler
            .insert_item(&host, &mut items, 0, &diamond, false, false)
            .is_none());
        assert_eq!(handler_count(&items, 0), Some(1));
        let dirt_remainder = handler
            .insert_item(&host, &mut items, 0, &dirt, false, false)
            .expect("diamond filter rejects dirt");
        assert_eq!(dirt_remainder.count(), 1);
        handler.set_item(&host, &mut items, 0, Some(dirt.clone()));
        assert_eq!(
            handler.get_item(&items, 0).map(|stack| stack.item()),
            Some(diamond_key)
        );
        assert!(!handler.can_place_item(&host, &items, 1, &diamond));
        assert!(!handler.can_place_item(&host, &items, 1, &dirt));
        assert!(handler.can_place_item(&host, &items, 2, &diamond));
        assert!(!handler.can_place_item(&host, &items, 2, &dirt));

        // Filtro de tag via `Host::tags().is_in_tag` (wrapper de teste).
        let tag_host = item_tag_host(&[("test:compostables", "minecraft:dirt")]);
        let tag_handler = MultiblockItemHandler::new(vec![
            all_faces_slot(
                "compost",
                64,
                Some(ItemFilter::Tag {
                    id: "test:compostables".to_string(),
                    key: None,
                }),
            ),
            all_faces_slot(
                "unknown_tag",
                64,
                Some(ItemFilter::Tag {
                    id: "test:unknown".to_string(),
                    key: None,
                }),
            ),
        ]);
        let mut tag_items = vec![None, None];
        assert!(tag_handler.can_place_item(&tag_host, &tag_items, 0, &dirt));
        assert!(!tag_handler.can_place_item(&tag_host, &tag_items, 0, &diamond));
        assert!(!tag_handler.can_place_item(&tag_host, &tag_items, 1, &dirt));
        assert!(tag_handler
            .insert_item(&tag_host, &mut tag_items, 0, &dirt, false, false)
            .is_none());
        assert_eq!(handler_count(&tag_items, 0), Some(1));
        assert!(tag_handler
            .insert_item(&tag_host, &mut tag_items, 0, &diamond, false, false)
            .is_some());
        assert!(tag_handler
            .insert_item(&tag_host, &mut tag_items, 1, &dirt, false, false)
            .is_some());
        tag_handler.set_item(&tag_host, &mut tag_items, 1, Some(dirt.clone()));
        assert!(tag_items[1].is_none());
        assert!(!tag_handler.can_place_item_through_face(
            &tag_host,
            1,
            &dirt,
            Some(Direction::Up)
        ));
        assert!(tag_handler.can_place_item_through_face(
            &tag_host,
            0,
            &dirt,
            Some(Direction::Up)
        ));
    }

    #[test]
    fn item_handler_callbacks_and_replacement_work() {
        let host = item_handler_host();
        let (first, first_cb) = resource_storage_counter();
        let (second, second_cb) = resource_storage_counter();
        let diamond_filter = Some(ItemFilter::Item {
            id: "minecraft:diamond".to_string(),
            key: None,
        });
        let mut handler = MultiblockItemHandler::new(vec![
            all_faces_slot("a", 64, None),
            all_faces_slot("small", 3, None),
            all_faces_slot("diamond", 64, diamond_filter),
        ])
        .with_on_change(first_cb);
        let mut items = vec![None, None, None];

        handler.set_changed();
        assert_eq!(calls(&first), 1);
        handler.set_on_change(second_cb);
        handler.set_changed();
        assert_eq!(calls(&first), 1);
        assert_eq!(calls(&second), 1);

        let dirt = handler_stack(&host, "minecraft:dirt", 2);
        // Simulacao, rejeicao e no-op nao notificam.
        assert!(handler
            .insert_item(&host, &mut items, 0, &dirt, true, false)
            .is_none());
        assert_eq!(calls(&second), 1);
        assert!(handler
            .insert_item(&host, &mut items, 0, &dirt, false, false)
            .is_none());
        assert_eq!(calls(&second), 2);
        // Rejeicao (item diferente em slot ocupado) nao notifica.
        let diamond = handler_stack(&host, "minecraft:diamond", 1);
        let remainder = handler
            .insert_item(&host, &mut items, 0, &diamond, false, false)
            .expect("occupied slot rejects different item");
        assert_eq!(remainder.count(), 1);
        assert_eq!(calls(&second), 2);
        let dirt4 = handler_stack(&host, "minecraft:dirt", 4);
        assert!(handler
            .extract_item(&mut items, 0, 1, true, false)
            .is_some());
        assert_eq!(calls(&second), 2);
        assert!(handler
            .extract_item(&mut items, 0, 0, false, false)
            .is_none());
        assert_eq!(calls(&second), 3);
        assert!(handler
            .extract_item(&mut items, 0, 1, false, false)
            .is_some());
        assert_eq!(calls(&second), 4);
        // set rejeitado por limite nao notifica; set None limpa e notifica.
        handler.set_item(&host, &mut items, 1, Some(dirt4));
        assert_eq!(calls(&second), 4);
        handler.set_item(&host, &mut items, 1, Some(dirt.clone()));
        assert_eq!(calls(&second), 5);
        handler.set_item(&host, &mut items, 1, None);
        assert_eq!(calls(&second), 6);
        // remove 0 em slot nao vazio notifica sem remover (Java); remove real
        // notifica; no-update nao notifica.
        assert!(handler.remove_item(&mut items, 0, 0).is_none());
        assert_eq!(handler_count(&items, 0), Some(1));
        assert_eq!(calls(&second), 7);
        assert!(handler.remove_item(&mut items, 0, 1).is_some());
        assert_eq!(calls(&second), 8);
        assert!(handler.remove_item(&mut items, 0, 0).is_none());
        assert_eq!(calls(&second), 8);
        assert!(handler.remove_item_no_update(&mut items, 0).is_none());
        assert_eq!(calls(&second), 8);
        handler.clear_content(&mut items);
        assert_eq!(calls(&second), 9);
        handler.clear_content(&mut items);
        assert_eq!(calls(&second), 10);

        // Novo handler sem callback nao panica em nenhuma operacao.
        let plain = MultiblockItemHandler::new(vec![all_faces_slot("a", 64, None)]);
        let mut plain_items = vec![None];
        assert!(plain
            .insert_item(&host, &mut plain_items, 0, &dirt, false, false)
            .is_none());
        plain.remove_item(&mut plain_items, 0, 1);
        plain.clear_content(&mut plain_items);
        plain.set_changed();
        assert!(plain_items[0].is_none());
    }

    #[test]
    fn core_restricted_item_handler_zero_amount_matches_java_notify() {
        use infinity_nexus_core::handler::RestrictedItemStackHandler;

        let host = item_handler_host();
        let dirt = handler_stack(&host, "minecraft:dirt", 2);
        let (direct_count, direct_cb) = resource_storage_counter();
        let mut handler = RestrictedItemStackHandler::new(2);
        handler.set_on_change(Arc::new(direct_cb));

        let mut items = vec![None, None];
        assert!(handler
            .insert_item(&host, &mut items, 0, &dirt, false, false)
            .is_none());
        assert_eq!(calls(&direct_count), 1);
        // Simulacao com amount 0 nao notifica; fora de simulacao notifica
        // (slot nao vazio) mesmo devolvendo vazio.
        assert!(handler
            .extract_item(&mut items, 0, 0, true, false)
            .is_none());
        assert_eq!(calls(&direct_count), 1);
        assert!(handler
            .extract_item(&mut items, 0, 0, false, false)
            .is_none());
        assert_eq!(handler_count(&items, 0), Some(2));
        assert_eq!(calls(&direct_count), 2);
        // removeItem em slot nao vazio notifica mesmo com amount 0.
        assert!(handler.remove_item(&mut items, 0, 0).is_none());
        assert_eq!(handler_count(&items, 0), Some(2));
        assert_eq!(calls(&direct_count), 3);
        // Slot vazio nao notifica.
        assert!(handler.remove_item(&mut items, 1, 0).is_none());
        assert!(handler
            .extract_item(&mut items, 1, 0, false, false)
            .is_none());
        assert_eq!(calls(&direct_count), 3);
        // Extracao real continua notificando.
        let extracted = handler
            .extract_item(&mut items, 0, 1, false, false)
            .expect("extract one");
        assert_eq!(extracted.count(), 1);
        assert_eq!(handler_count(&items, 0), Some(1));
        assert_eq!(calls(&direct_count), 4);
        let removed = handler.remove_item(&mut items, 0, 1).expect("remove one");
        assert_eq!(removed.count(), 1);
        assert!(items[0].is_none());
        assert_eq!(calls(&direct_count), 5);
    }
}
