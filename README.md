# Infinity Nexus for Horizon

Source repository for the Infinity Nexus mods for [Horizon](https://playhorizon.dev).

## Mods

- **Infinity Nexus Core** (`infinity_nexus_core/`) — core library: components, upgrades, linking tool, fake blocks, energy/fluid/item utilities and menu slots.
- **Infinity Nexus Miner** (`infinity_nexus_miner/`) — miner addon built on the core library: miner and compact miner blocks, Data Core, recipes, upgrades, silk-touch config, block entity renderer and portal particles.
- **Infinity Nexus Cables** (`infinity_nexus_cables/`) — cable network addon built on the core library: item, fluid, energy, redstone, gas, entity and universal cables across 4 tiers, plus wrench, facades, configuration GUI and beehive support.

## Layout

```text
infinity_nexus_core/     Core library mod
infinity_nexus_miner/    Miner addon (depends on the sibling core)
infinity_nexus_cables/   Cables addon (depends on the sibling core)
```

The addons' `Cargo.toml` files point to `../infinity_nexus_core`, so keep the folders side by side when building.

## Building

Requires `cargo-horizon-mod` and the pinned SDK toolchain (`1.99.1` with `wasm32-unknown-unknown`).

```sh
cd infinity_nexus_core
cargo horizon-mod build --wasm

cd ../infinity_nexus_miner
cargo horizon-mod build --wasm

cd ../infinity_nexus_cables
cargo horizon-mod build --wasm
```

Outputs:

- `infinity_nexus_core/target/horizon-mod/infinity_nexus_core.hmod`
- `infinity_nexus_miner/target/horizon-mod/infinity_nexus_miner.hmod`
- `infinity_nexus_cables/target/horizon-mod/infinity_nexus_cables.hmod`

`.horizon/` (the pinned SDK), `target/` and `mod.wasm` are generated locally and are not committed.

## License

MIT. See `LICENSE`.
