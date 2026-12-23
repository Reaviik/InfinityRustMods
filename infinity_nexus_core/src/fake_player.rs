//! `fakePlayer\IFFakePlayer` e `utils\GetFakePlayer` (NeoForge `FakePlayer`).
//!
//! Mapeamento para o Horizon:
//! - `GetFakePlayer.get(level)` -> [`IFFakePlayer::get`] (`host.fake_player(level, uuid, name)`).
//!   O Horizon ja devolve o fake existente daquele level, entao nao ha cache estatico nem
//!   `resetFakePlayer` por level: [`IFFakePlayer::reset`] remove o fake (`PlayerRef::remove_fake`).
//! - `IFFakePlayer.getUuid()` -> [`IFFakePlayer::uuid`].
//! - `IFFakePlayer.placeBlock(...)` -> [`IFFakePlayer::place_block`] (mao principal).
//! - `IFFakePlayer.onPlaceItemIntoWorld(...)` -> [`IFFakePlayer::on_place_item_into_world`]:
//!   - na mao principal usa `perform_action_scoped`, que age em sobrevivencia com um corpo novo
//!     segurando so a stack na mao principal (sem alcance especial: o olho e posto no centro da
//!     face clicada);
//!   - na mao secundaria o setup scoped nao segura item na mao secundaria, entao o fake
//!     persistente e movido para o bloco vizinho, age com `perform_action` e volta para a posicao
//!     anterior;
//!   - o Java passa `new BlockHitResult(Vec3.ZERO, direction, pos, false)`; o Horizon recusa um
//!     hit fora do bloco (`OutOfReach`), entao o ponto e o centro da face clicada;
//!   - `InteractionResult.SUCCESS` do Java vira `ActionOutcome::Consumed` (que no Horizon tambem
//!     inclui `CONSUME`);
//!   - como no Java (`setItemInHand(hand, stack)` guarda `heldItem = stack`), a mao usada fica com
//!     a stack passada depois da chamada, e a acao usa uma copia so com o item, contagem 1 e sem
//!     componentes (o `getItemInHand` do Java).
//! - `IFFakePlayer.getItemInHand(hand)` -> [`IFFakePlayer::get_item_in_hand`]: copia nova so com o
//!   item, contagem 1 e sem componentes; `None` para mao vazia (o Java devolveria ar).
//! - `IFFakePlayer.setItemInHand(hand, stack)` -> [`IFFakePlayer::set_item_in_hand`] (guarda a stack
//!   inteira na mao, como `heldItem`); [`IFFakePlayer::clear_item_in_hand`] esvazia a mao.
//! - O `heldItem` inicial do Java (`Items.NETHERITE_SWORD`) e posto por [`IFFakePlayer::get`] quando
//!   a mao principal esta vazia; se o addon esvaziar a mao de proposito, o proximo `get` a
//!   preenche de novo (use `set_item_in_hand`/`clear_item_in_hand` depois de `get`).

use mod_api::{
    ActionOutcome, BlockHit, Direction, Hand, Host, HostTransaction, ItemPlace, ItemResource,
    ItemStack, LevelRef, PlayerAction, PlayerActionSetup, PlayerRef, ServerHost,
};

/// UUID do `IFFakePlayer` (`376b0492-4386-40ec-8907-2124f2d65823`).
pub const FAKE_PLAYER_UUID: u128 = 0x376b_0492_4386_40ec_8907_2124_f2d6_5823;
/// Nome do `IFFakePlayer` (`GameProfile`).
pub const FAKE_PLAYER_NAME: &str = "[IN]";
/// Item que o construtor do `IFFakePlayer` deixa na mao (`Items.NETHERITE_SWORD`).
pub const DEFAULT_HELD_ITEM: &str = "minecraft:netherite_sword";

/// O fake player do Infinity Nexus Core (NeoForge: `IFFakePlayer extends FakePlayer`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IFFakePlayer;

impl IFFakePlayer {
    /// `getUuid()`.
    pub const fn uuid() -> u128 {
        FAKE_PLAYER_UUID
    }

    /// O item padrao da mao (`new ItemStack(Items.NETHERITE_SWORD)`), resolvido no registro atual.
    pub fn default_held_item(host: &dyn Host) -> Option<ItemStack> {
        crate::utils::resolve_item_key(host, DEFAULT_HELD_ITEM).map(ItemStack::of)
    }

    /// `GetFakePlayer.get(level)`: cria ou recupera o fake do level atual.
    ///
    /// Como no construtor do Java, deixa a espada de netherite na mao principal quando ela esta
    /// vazia (fake recem-criado no Horizon, ou apos `clear_item_in_hand`).
    pub fn get(host: &mut dyn ServerHost, level: LevelRef) -> Option<PlayerRef> {
        let fake = host.fake_player(level, FAKE_PLAYER_UUID, FAKE_PLAYER_NAME)?;
        let main = hand_place(fake, Hand::Main);
        if main.stack(host).is_none()
            && let Some(sword) = Self::default_held_item(&*host)
        {
            let _ = set_hand(host, &main, Some(&sword));
        }
        Some(fake)
    }

    /// `GetFakePlayer.resetFakePlayer()`: remove o fake silenciosamente (`remove_fake`).
    pub fn reset(host: &mut dyn ServerHost, fake: PlayerRef) -> bool {
        fake.remove_fake(host)
    }

    /// `getItemInHand(hand)`: copia nova so com o item da mao, contagem 1 e sem componentes.
    ///
    /// `None` quando a mao esta vazia (o Java devolveria `ItemStack.EMPTY`).
    pub fn get_item_in_hand(
        host: &mut dyn ServerHost,
        fake: PlayerRef,
        hand: Hand,
    ) -> Option<ItemStack> {
        let stack = hand_place(fake, hand).stack(host)?;
        Some(ItemStack::of(stack.item()))
    }

    /// `setItemInHand(hand, stack)`: guarda `stack` na mao (o `heldItem` do Java).
    pub fn set_item_in_hand(
        host: &mut dyn ServerHost,
        fake: PlayerRef,
        hand: Hand,
        stack: &ItemStack,
    ) -> bool {
        set_hand(host, &hand_place(fake, hand), Some(stack))
    }

    /// Esvazia a mao (`setItemInHand(hand, ItemStack.EMPTY)`).
    pub fn clear_item_in_hand(host: &mut dyn ServerHost, fake: PlayerRef, hand: Hand) -> bool {
        set_hand(host, &hand_place(fake, hand), None)
    }

    /// `placeBlock(world, pos, stack, direction)`: usa `stack` na mao principal sobre `pos`.
    pub fn place_block(
        host: &mut dyn ServerHost,
        fake: PlayerRef,
        pos: [i32; 3],
        stack: &ItemStack,
        direction: Direction,
    ) -> bool {
        Self::on_place_item_into_world(host, fake, pos, stack, Hand::Main, direction)
    }

    /// `onPlaceItemIntoWorld(world, pos, stack, hand, direction)`: usa o item de `stack` em `hand`
    /// sobre o bloco `pos`, clicando na face `direction`.
    ///
    /// Devolve `true` quando a acao foi consumida (`InteractionResult.SUCCESS`/`CONSUME` no Java;
    /// `ActionOutcome::Consumed` no Horizon). Recusas (`OutOfReach`, `Protected`, `Stale`, ...) e
    /// `Passed` devolvem `false`.
    pub fn on_place_item_into_world(
        host: &mut dyn ServerHost,
        fake: PlayerRef,
        pos: [i32; 3],
        stack: &ItemStack,
        hand: Hand,
        direction: Direction,
    ) -> bool {
        // O `getItemInHand` do Java devolve uma copia nova so com o item, contagem 1.
        let held = ItemStack::of(stack.item());
        let hit_point = face_center(pos, direction);
        let action = PlayerAction::UseOn {
            hand,
            pos,
            hit: BlockHit::new(hit_point, direction.normal(), false),
        };
        let outcome = match hand {
            Hand::Main => {
                let setup = PlayerActionSetup::new(Some(held), hit_point, 0.0, 0.0, false);
                match fake.perform_action_scoped(host, action, setup) {
                    Ok(result) => result.outcome,
                    Err(_) => return false,
                }
            }
            Hand::Off => {
                let place = hand_place(fake, Hand::Off);
                let _ = set_hand(host, &place, Some(&held));
                let entity = fake.entity();
                let feet = adjacent_feet(pos, direction);
                let previous = entity.position(host);
                let moved = previous != Some(feet) && entity.teleport_to(host, feet, None);
                let result = fake.perform_action(host, action);
                if moved && let Some(previous) = previous {
                    let _ = entity.teleport_to(host, previous, None);
                }
                match result {
                    Ok(outcome) => outcome,
                    Err(_) => return false,
                }
            }
        };
        // O `setItemInHand(hand, stack)` do Java deixa `heldItem = stack`.
        let _ = set_hand(host, &hand_place(fake, hand), Some(stack));
        matches!(outcome, ActionOutcome::Consumed)
    }
}

fn hand_place(fake: PlayerRef, hand: Hand) -> ItemPlace {
    ItemPlace::PlayerHand {
        player: fake.uuid(),
        hand,
    }
}

/// Centro da face `direction` do bloco `pos` (o ponto clicado dentro do bloco).
fn face_center(pos: [i32; 3], direction: Direction) -> [f64; 3] {
    let [nx, ny, nz] = direction.normal();
    [
        pos[0] as f64 + 0.5 + nx as f64 * 0.5,
        pos[1] as f64 + 0.5 + ny as f64 * 0.5,
        pos[2] as f64 + 0.5 + nz as f64 * 0.5,
    ]
}

/// Centro do bloco vizinho na direcao da face (onde os pes do fake ficam para o alcance).
fn adjacent_feet(pos: [i32; 3], direction: Direction) -> [f64; 3] {
    let [nx, ny, nz] = direction.normal();
    [
        pos[0] as f64 + 0.5 + nx as f64,
        pos[1] as f64 + ny as f64,
        pos[2] as f64 + 0.5 + nz as f64,
    ]
}

/// Troca a stack da mao (`None` esvazia) numa transacao.
fn set_hand(host: &mut dyn ServerHost, place: &ItemPlace, stack: Option<&ItemStack>) -> bool {
    let done = host.transaction(|host, tx| -> Result<(), ()> {
        if let Some(old) = place.resource(host) {
            let amount = place.amount(host);
            if place.extract(host, tx, &old, amount) != amount {
                return Err(());
            }
        }
        if let Some(stack) = stack {
            let resource = ItemResource::of(stack);
            let count = stack.count();
            if place.insert(host, tx, &resource, count) != count {
                return Err(());
            }
        }
        Ok(())
    });
    done.is_ok()
}
