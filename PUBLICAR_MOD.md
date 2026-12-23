# Publicar no Horizon Mods

Guia curto para enviar `infinity_nexus_core` e `infinity_nexus_miner` para avaliação no registry do Horizon.

## 1. Suba o código no GitHub

- Repositório público: `https://github.com/Reaviik/InfinityRustMods` (branch `main`).
- O código precisa estar **commitado e enviado** para o GitHub; só criar a release não publica o código-fonte. O `.gitignore` da raiz já deixa de fora `release/`, `target/`, `.horizon/`, `mod.wasm`, chaves e material interno.
- O repositório precisa ter o `LICENSE` MIT na raiz. Os dois `horizon-mod.toml` já declaram `license = "MIT"`.
- Confirme que o branch principal se chama `main` ou ajuste `/tree/main/...` nos links abaixo.

## 2. Crie a release

No GitHub: **Releases > Draft a new release**.

- Tag: `v1.0.0` (a release atual está com a tag `Mods`; use `Mods` nos links ou renomeie a tag para `v1.0.0`).
- Anexe os arquivos assinados que estão em `MCR\release\`:
  - `infinity_nexus_core.hmod`
  - `infinity_nexus_miner.hmod`
- Opcional: anexe também os `.minisig`.
- Publique a release.

Os links diretos ficarão no formato:

```text
https://github.com/Reaviik/InfinityRustMods/releases/download/Mods/infinity_nexus_core.hmod
https://github.com/Reaviik/InfinityRustMods/releases/download/Mods/infinity_nexus_miner.hmod
```

Se renomear a tag da release para `v1.0.0`, troque `Mods` por `v1.0.0` nos links.

## 3. Pegue seu login e ID numérico do GitHub

- Login: `Reaviik`
- ID numérico: `122496671` (`https://api.github.com/users/Reaviik`).

```powershell
(Invoke-RestMethod "https://api.github.com/users/Reaviik").id
```

## 4. Fork do `horizon-mods`

> Não use o formulário `playhorizon.dev/mods/submit`: ele é legado e não aceita `.hmod` atuais (issue #1289). O envio é por pull request.

Faça fork de `https://github.com/horizon-rust/horizon-mods`, clone o seu fork e crie uma branch:

```powershell
git clone https://github.com/Reaviik/horizon-mods.git
cd horizon-mods
git checkout -b add-infinity-nexus
```

Copie os ícones dos projetos para o registry:

```powershell
Copy-Item "C:\Users\Reavi\OneDrive\Área de Trabalho\MCR\infinity_nexus_core\icon.png" "icons\infinity_nexus_core.png"
Copy-Item "C:\Users\Reavi\OneDrive\Área de Trabalho\MCR\infinity_nexus_miner\icon.png" "icons\infinity_nexus_miner.png"
```

## 5. Crie `mods/infinity_nexus_core.toml`

Login, repositório e ID já estão preenchidos; ajuste a data `published` se necessário.

> O campo `key` é obrigatório para pacote assinado. Se a validação disser `assinado, mas o projeto não possui chave`, é porque essa linha ficou faltando ou foi colocada dentro de `[[versions]]`; ela deve ficar no topo do arquivo.

```toml
id = "infinity_nexus_core"
kind = "mod"
name = "Infinity Nexus Core"
summary = "Shared library for Infinity Nexus mods: components, upgrades, linking tool, fake blocks and utilities."
description = """
Infinity Nexus Core is the shared library for the Infinity Nexus mods on Horizon.

- Components, upgrades and item/energy/fluid utilities used by Infinity Nexus addons.
- Linking tool, fake blocks and menu slot helpers.
- Required by Infinity Nexus Miner; install both mods together.

This is a WebAssembly mod built for Horizon 26.3 (API 0.2). The source is in the `infinity_nexus_core` folder of the linked repository.
"""
authors = ["Reavik"]
owners = ["Reaviik"]
owner_ids = [122496671]
license = "MIT"
source = "https://github.com/Reaviik/InfinityRustMods/tree/main/infinity_nexus_core"
icon = "icons/infinity_nexus_core.png"
categories = ["library"]
tags = ["library", "infinity-nexus"]
key = "RWQRyqcorcKuCzWDVbpzxZcGL6yi+Rw3qsQmc7QD/mockumFd5+gYqq7"

[[versions]]
version = "1.0.0"
published = "2026-12-23"
game = "26.3"
file = "infinity_nexus_core.hmod"
sha256 = "92c8dca53671b01efe1323aea7f08456efbec05ae2e83d325b6c6e77fe36f2d7"
signature = """
untrusted comment: signature from minisign secret key
RUQRyqcorcKuCyzVNFQUdAUTHDG6GQfyOUMAdPBq4VU1ZTbEeHE8vNxsLf/9zyIm87CoWABmZ9/mA7RfAQsp7JJBfjgWUCbjUAI=
trusted comment: timestamp:1798048945\tfile:infinity_nexus_core.hmod\thashed
pKaN9FA0NDW5m4E5WfB/t2c2ezIaxWe3z1RaHGV/KvSm6Vv7Dz3WpKN0/UI95OygOk/dLPc/IOGsHbcH4hyiAg==
"""
changelog = "First release: initial Infinity Nexus Core library."
```

## 6. Crie `mods/infinity_nexus_miner.toml`

```toml
id = "infinity_nexus_miner"
kind = "mod"
name = "Infinity Nexus Miner"
summary = "Miner and compact miner blocks for Horizon with a Data Core, recipes, upgrades, renderer and particles."
description = """
Infinity Nexus Miner adds the Infinity Nexus mining machines to Horizon.

- Miner and compact miner blocks with a 4x4 ore display, recipes and upgrades.
- Data Core stores mined ore data and works with the miner blocks.
- Block entity renderer, portal particles and full-cube shapes.
- Requires Infinity Nexus Core 1.x; install both mods together.

This is a WebAssembly mod built for Horizon 26.3 (API 0.2). The source is in the `infinity_nexus_miner` folder of the linked repository.
"""
authors = ["Reavik"]
owners = ["Reaviik"]
owner_ids = [122496671]
license = "MIT"
source = "https://github.com/Reaviik/InfinityRustMods/tree/main/infinity_nexus_miner"
icon = "icons/infinity_nexus_miner.png"
categories = ["technology"]
tags = ["miner", "technology", "infinity-nexus"]
key = "RWQRyqcorcKuCzWDVbpzxZcGL6yi+Rw3qsQmc7QD/mockumFd5+gYqq7"

[[versions]]
version = "1.0.0"
published = "2026-12-23"
game = "26.3"
file = "infinity_nexus_miner.hmod"
sha256 = "b4d2533b296b06ef6ce0234d4558ea2897d9fdb50bc397cb15b0cc7aba259147"
signature = """
untrusted comment: signature from minisign secret key
RUQRyqcorcKuC7y1UBbpbLc/+B+h74gsWvXdhqolRzRrIyhiaYKrBKYaqnj+Gkn3UA/AKj0q+mj/V1qY/0wKtWNcYobrNCTgYg4=
trusted comment: timestamp:1798048945\tfile:infinity_nexus_miner.hmod\thashed
DriHLg3OZlOmCSEale6A7nkFSzygSc4clAT+n426KLcZZea8zxyZzCOhUIE4FS6jlK+z+9wEs5LEqNPjq3nsCA==
"""
changelog = "First release: miner and compact miner blocks, Data Core, recipes, upgrades, block entity renderer and portal particles."
```

> A assinatura é o conteúdo exato do `.minisig`; no TOML, `\t` dentro de `"""` vira uma tabulação.

## 7. Confira pacotes e assinaturas

Antes de abrir o PR, rode o checker nos dois `.hmod` da release:

```powershell
$key = "RWQRyqcorcKuCzWDVbpzxZcGL6yi+Rw3qsQmc7QD/mockumFd5+gYqq7"
cargo horizon-mod check .\infinity_nexus_core.hmod --key $key --signature .\infinity_nexus_core.hmod.minisig
cargo horizon-mod check .\infinity_nexus_miner.hmod --key $key --signature .\infinity_nexus_miner.hmod.minisig
```

Os dois precisam terminar com `signature verified`.

## 8. Abra o pull request

Commit os quatro arquivos novos (`mods/*.toml` e `icons/*.png`), faça push da branch e abra um PR no `horizon-rust/horizon-mods`.

No campo de descrição do PR, coloque os dois links diretos da sua release:

```text
https://github.com/Reaviik/InfinityRustMods/releases/download/Mods/infinity_nexus_core.hmod
https://github.com/Reaviik/InfinityRustMods/releases/download/Mods/infinity_nexus_miner.hmod
```

O workflow `stage` baixa os arquivos, confere nome e SHA-256, roda o checker e comenta o resultado no PR. Depois um revisor lê o código e a descrição; se estiver tudo certo, ele faz merge e os mods aparecem em `playhorizon.dev/mods` e no launcher.

## 9. Atualizações futuras

- Nunca altere um arquivo já publicado. Para atualizar, suba a versão em `horizon-mod.toml`, `Cargo.toml` e `CHANGELOG.md`.
- Rebuild: core primeiro, depois miner (o miner linka o `mod.wasm` do core).
- Assine os novos `.hmod` com a mesma chave secreta:

```powershell
& "$env:USERPROFILE\.horizon-mods\minisign.exe" -S -s "$env:USERPROFILE\.horizon-mods\horizon-mods.key" -m .\infinity_nexus_miner.hmod
```

- Crie uma nova release (`v1.0.1`, etc.) e abra outro PR adicionando um novo `[[versions]]` acima do anterior.
- Guarde bem `C:\Users\Reavi\.horizon-mods\horizon-mods.key` e sua senha. Se perder a chave, a troca precisa ser feita manualmente com os mantenedores; se vazar, alguém pode publicar atualizações no seu nome.
