# Publicar no Horizon Mods

Guia mínimo para o primeiro post de um mod novo e para publicar a segunda versão de um mod já listado no registry (`horizon-rust/horizon-mods`).

> O formulário do site (`playhorizon.dev/mods/submit`) não aceita `.hmod` feitos com o SDK atual. O envio é sempre por pull request no `horizon-rust/horizon-mods` (o botão "Submit with a pull request" do site leva para o mesmo fluxo).
>
> O fluxo aqui é **sem key/assinatura**: as entradas não levam `key` nem `signature`, e o launcher mostra os mods como "unsigned". A key antiga já foi removida de `infinity_nexus_core` e `infinity_nexus_miner` no registry, então as novas versões seguem esse fluxo sem assinatura.

## Antes de enviar (vale para os dois casos)

Dentro da pasta do mod:

```powershell
cargo horizon-mod build --wasm
cargo horizon-mod check .\target\horizon-mod\<id>.hmod
(Get-FileHash .\target\horizon-mod\<id>.hmod -Algorithm SHA256).Hash.ToLower()
```

- O `.hmod` gerado fica em `target/horizon-mod/<id>.hmod`.
- O `check` não precisa de `--key`/`--signature`.
- Guarde o SHA-256 que o comando imprime.

## 1. Primeiro post (mod novo no registry)

1. **Código no GitHub**: repositório público com `LICENSE` aceita pela política (MIT, etc.) e o código-fonte na pasta do mod (`https://github.com/Reaviik/InfinityRustMods/tree/main/<id>`). O `license` da entrada deve ser o mesmo do repositório/manifesto (`MIT`).
2. **Release no seu repositório**: crie uma release/tag no GitHub (ex.: `v1.0.0` ou `Mods`) e anexe o `.hmod`. Copie o link direto do arquivo:
   `https://github.com/Reaviik/InfinityRustMods/releases/download/<tag>/<id>.hmod`
3. **Fork do registry** (uma vez só):
   ```powershell
   git clone https://github.com/Reaviik/horizon-mods.git
   cd horizon-mods
   git remote add upstream https://github.com/horizon-rust/horizon-mods.git
   git checkout main
   git pull upstream main
   git checkout -b add-<id>
   ```
4. **Arquivos no fork**:
   - `icons/<id>.png`: copie o `icon.png` do mod (PNG quadrado, 64-1024 px, até 256 KiB).
   - `mods/<id>.toml`: crie com o modelo abaixo (sem `key` e sem `signature`).
   - `owner_ids`: é o ID numérico do GitHub (`122496671` para `Reaviik`).
5. **Commit, push e PR**:
   ```powershell
   git add icons/<id>.png mods/<id>.toml
   git commit -m "Add <id> 1.0.0"
   git push -u origin add-<id>
   ```
   Abra o PR de `Reaviik:add-<id>` para `horizon-rust/horizon-mods:main`. Na descrição do PR, cole o link direto da release de cada arquivo novo (um link por `.hmod`; até 3 arquivos novos por PR).
6. O workflow `stage` baixa e confere cada `.hmod`; o `check` roda o checker e monta o índice; um revisor lê e faz o merge. Merge = publicado no site e no launcher.

### Modelo de `mods/<id>.toml` (primeiro post)

```toml
id = "<id>"
kind = "mod"
name = "<Nome exibido>"
summary = "<resumo curto, até 160 caracteres>"
description = """
<descrição de 50 a 10.000 caracteres: o que o mod faz, recursos e dependências>
"""
authors = ["Reavik"]
owners = ["Reaviik"]
owner_ids = [122496671]
license = "MIT"
source = "https://github.com/Reaviik/InfinityRustMods/tree/main/<id>"
icon = "icons/<id>.png"
categories = ["technology"]   # "library" para o core; "technology" para miner/cables
tags = ["<id>", "infinity-nexus"]

[[versions]]
version = "1.0.0"
published = "2026-12-24"   # data do envio, YYYY-MM-DD
game = "26.4.1"            # versão do Horizon em que o .hmod foi compilado
file = "<id>.hmod"
sha256 = "<sha256 que o Get-FileHash mostrou>"
changelog = "First release: ..."
```

## 2. Segunda versão (mod já publicado)

Não recrie a entrada, o ícone nem o PR de primeiro post. Só adicione uma versão nova:

1. **Suba a versão** em `horizon-mod.toml` (`version = "1.0.1"`) e em `Cargo.toml` (`version = "1.0.1"`). Atualize o `CHANGELOG.md` se existir.
2. **Rebuild e check**:
   ```powershell
   cargo horizon-mod build --wasm
   cargo horizon-mod check .\target\horizon-mod\<id>.hmod
   (Get-FileHash .\target\horizon-mod\<id>.hmod -Algorithm SHA256).Hash.ToLower()
   ```
   - Se mudou o `infinity_nexus_core`, build o core primeiro e depois os addons que o linkam (`infinity_nexus_miner`, `infinity_nexus_cables`); o `[wasm] linked` de cada addon precisa apontar para o novo `mod.wasm` do core.
3. **Nova release no GitHub** (ex.: tag `v1.0.1`) com o novo `.hmod` anexado (mesmo nome de arquivo: `<id>.hmod`). Copie o novo link direto.
4. **Atualize o fork** e crie a branch:
   ```powershell
   cd horizon-mods
   git checkout main
   git pull upstream main
   git checkout -b update-<id>
   ```
5. **Adicione o novo bloco `[[versions]]` no topo** de `mods/<id>.toml` (acima do bloco anterior). Não altere os blocos antigos nem o resto do arquivo/página:
   ```toml
   [[versions]]
   version = "1.0.1"
   published = "2026-12-28"
   game = "26.3"
   file = "<id>.hmod"
   sha256 = "<sha256 do novo .hmod>"
   changelog = "..."
   ```
6. **Commit, push e PR**:
   ```powershell
   git add mods/<id>.toml
   git commit -m "Update <id> to 1.0.1"
   git push -u origin update-<id>
   ```
   Abra o PR para `horizon-rust/horizon-mods:main` e cole na descrição o link direto da nova release. Checks + revisão + merge = versão publicada.

Se atualizar mais de um mod no mesmo PR (ex.: core + miner), cada arquivo novo precisa do seu link direto na descrição (até 3 arquivos por PR).
