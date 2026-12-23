<p align="center">
  <a href="https://github.com/bsk-iT"><img src="docs/brand/logo.svg" alt="BSK" width="130"></a>
</p>

<h1 align="center">taskbar-radio-atlas-bsk</h1>

<p align="center"><strong>Rádios ao vivo do mundo inteiro, direto da barra de tarefas do Windows 11.</strong></p>

<p align="center"><strong>Português</strong> · <a href="README.en.md">English</a></p>

<p align="center">
  <a href="https://github.com/bsk-iT/taskbar-radio-atlas-bsk/releases"><img src="https://img.shields.io/github/v/release/bsk-iT/taskbar-radio-atlas-bsk?label=release&color=ef4444&labelColor=24292f" alt="Última versão"></a>
  <a href="https://github.com/bsk-iT/taskbar-radio-atlas-bsk/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/bsk-iT/taskbar-radio-atlas-bsk/ci.yml?branch=main&label=build&labelColor=24292f" alt="Build"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/licen%C3%A7a-MIT-3b82f6?labelColor=24292f" alt="Licença MIT"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-2021-dea584?logo=rust&logoColor=white&labelColor=24292f" alt="Rust"></a>
  <a href="#uso"><img src="https://img.shields.io/badge/Windows-11-0078d4?labelColor=24292f" alt="Windows 11"></a>
  <a href="https://github.com/bsk-iT/taskbar-radio-atlas-bsk"><img src="https://img.shields.io/badge/open%20source-GitHub-8b5cf6?logo=github&labelColor=24292f" alt="Open source"></a>
</p>

<p align="center">Feito por <a href="https://github.com/bsk-iT">bsk-iT</a> · Port nativo em Rust do <a href="https://github.com/AksharP5/omarchy-radio-atlas">omarchy-radio-atlas</a>, de <a href="https://github.com/AksharP5">AksharP5</a></p>

<p align="center">
  <img src="docs/screenshots/taskbar-radio-atlas-bsk.png" alt="Painel do Radio Atlas: busca, globo com os sinais das rádios, abas Mundo, Favoritos e Recentes, lista de estações e player" width="420">
</p>

---

Um widget na barra e um painel compacto com globo giratório, busca e player.

**Baixar:** o `taskbar-radio-atlas-bsk.exe` fica em [Releases](https://github.com/bsk-iT/taskbar-radio-atlas-bsk/releases). Não precisa instalar.

- **Leve:** um executável portátil (~1,3 MB), sem runtime, sem instalador. Na barra, antes de abrir o painel, usa ~4 MB de memória privada (~8 MB tocando); depois da primeira abertura, ~64 MB (catálogo e Direct3D ficam carregados). Tocando com o painel fechado, a CPU fica abaixo de 1% de um núcleo.
- **Sem administrador:** só APIs do próprio Windows (Direct2D, Media Foundation, WASAPI).
- **Rede mínima:** fala apenas com a API do [Radio Browser](https://www.radio-browser.info/), com os servidores da rádio escolhida e com o endereço do logo dela (playlists e redirecionamentos podem apontar outros hosts). Endereços que não são públicos (faixas privadas, loopback, link-local) são recusados; a única exceção é `198.18.0.0/15`, liberada com `"allowFakeIp": true` no `state.json` para proxies de IP falso.

## Recursos

| Parte | Conteúdo |
|---|---|
| Núcleo | API do Radio Browser, mapa embutido, estado salvo |
| Player | MP3, AAC/AAC+, Ogg Opus e Vorbis; títulos ICY; volume, saída de áudio, teclas de mídia; opcionais no menu da barra: reconectar ao cair, dormir em 30 min (fade), gravar stream; scrobble ListenBrainz com `--listenbrainz <token>`; addon FLAC lossless configurável com `--addons add <url>` (toca a cópia sem perdas quando o addon casa a faixa, senão YouTube); EQ por presets (plano/graves/vocal no menu da barra ou `--eq`) |
| Globo | Direct2D com inércia, zoom de 0,72× a 24×, pouso na estação mais próxima, temas claro e escuro |
| Painel | letreiro BSK RADIO, globo compacto, busca, abas Mundo/Top/Gêneros/Idiomas/Músicas/Favoritos/Recentes (gênero/idioma abrem as estações deles; Músicas busca faixas do YouTube Music e toca com seek e fila automática), lista, letra sincronizada (tecla L), podcasts com resume (tecla P), música local da pasta configurada (tecla O), biblioteca do seu Subsonic (menu da barra), mixes do histórico (tecla M), player com barra de progresso nas faixas, logo da estação tingindo o destaque, página da estação no menu da barra, saída de áudio, atalhos, tema claro ou escuro da barra do Windows nas cores BSK |
| Barra | widget com equalizador e nome da rádio, bandeja como alternativa, iniciar com o Windows, diagnóstico |

## Uso

Abra `taskbar-radio-atlas-bsk.exe`. Um equalizador aparece na barra de tarefas, ao lado da área de notificação, com o nome da rádio quando algo toca. As barras se movem enquanto toca (mesmo no mudo), ficam paradas ao conectar, quando pausado e baixas quando parado. A versão release ativa **Iniciar com o Windows** por padrão; desative no menu se preferir.

| Na barra | Ação |
|---|---|
| Clique esquerdo | Abre ou fecha o painel |
| Clique do meio | Sintoniza uma rádio ao acaso, sem abrir o painel |
| Clique direito | Para ou retoma |
| Roda | Volume (de 5 em 5) |
| `Shift` + clique direito | Menu: abrir o painel, aleatório, parar/retomar, barra ou bandeja, iniciar com o Windows, copiar diagnóstico, sair |

Se a barra estiver na vertical ou o widget não puder ser criado, o app usa um ícone na bandeja: clique esquerdo abre ou fecha o painel, do meio sintoniza ao acaso e direito mostra o menu.

O painel e o menu abrem afastados da barra, junto ao widget ou ao ícone da bandeja (acima, abaixo se a barra estiver no topo, ou ao lado se ela estiver na vertical), e fecham ao clicar fora ou com `Esc`. No painel, arraste o globo para girar, use a roda para o zoom e clique num sinal para tocar ou num país para ver as rádios dele. Atalhos de teclado:

| Tecla | Ação |
|---|---|
| `/` | Buscar estação, país ou gênero |
| `↑` / `↓`, `Enter` | Selecionar e tocar |
| `Espaço` | Tocar ou pausar |
| `R` | Sintonizar ao acaso |
| `F` | Favoritar a estação selecionada |
| `M`, `+` / `-` | Silenciar, volume |
| `Tab` / `Shift` + `Tab` | Mover o foco |
| `Esc` | Fechar o menu de saída, se aberto; senão, com texto na busca focada, limpar o texto; senão, fechar o painel |

## Linha de comando

```text
taskbar-radio-atlas-bsk.exe --startup    inicia na barra sem abrir o painel
taskbar-radio-atlas-bsk.exe --quit       fecha a instância aberta
taskbar-radio-atlas-bsk.exe --list world | random | country <CC> | search <texto>
taskbar-radio-atlas-bsk.exe --top [clicks|votes]
taskbar-radio-atlas-bsk.exe --tags | --languages
taskbar-radio-atlas-bsk.exe --more-like <uuid>
taskbar-radio-atlas-bsk.exe --vote <uuid>
taskbar-radio-atlas-bsk.exe --export <path>     favoritos em M3U
taskbar-radio-atlas-bsk.exe --import <path>     importar favoritos (M3U ou JSON)
taskbar-radio-atlas-bsk.exe --listenbrainz <token|--off>
taskbar-radio-atlas-bsk.exe --podcasts add <url> | remove <url>
taskbar-radio-atlas-bsk.exe --local-dir <pasta|off>
taskbar-radio-atlas-bsk.exe --subsonic add <base> <user> <password>
taskbar-radio-atlas-bsk.exe --state
taskbar-radio-atlas-bsk.exe --bench
```

- Abrir o executável de novo com o app já rodando só abre o painel.
- `--list` mostra estações no console.
- `--state` mostra um resumo do estado salvo em `%LOCALAPPDATA%\taskbar-radio-atlas-bsk\state.json` (favoritos, recentes, volume, saída).
- `--bench` mede o tempo de desenho do painel com 5.000 sinais sintéticos.

O diagnóstico fica em `%LOCALAPPDATA%\taskbar-radio-atlas-bsk\diagnostics.log` (menu **Copiar diagnóstico**).

## Compilar

Requisitos: Rust (toolchain MSVC) e Visual Studio Build Tools com o Windows SDK.

```sh
cargo build --release
```

## Licença

[MIT](LICENSE).

Avisos de terceiros, incluindo o projeto original, em [NOTICE](NOTICE).
