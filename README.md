# taskbar-radio-atlas-bsk

Rádios ao vivo do mundo inteiro num globo giratório, para abrir pela barra de tarefas do Windows 11. Port nativo em Rust do [omarchy-radio-atlas](https://github.com/AksharP5/omarchy-radio-atlas) (Linux/Quickshell).

> **Em desenvolvimento.** Núcleo, player e globo estão prontos e testados. A janela completa, o widget da barra e a primeira release ainda não existem. Por enquanto o app roda só pela linha de comando.

- **Leve:** um executável portátil (~1,1 MB), sem runtime, sem instalador.
- **Sem administrador:** só APIs do próprio Windows (Direct2D, Media Foundation, WASAPI).
- **Rede mínima:** fala apenas com a API do [Radio Browser](https://www.radio-browser.info/) e com os servidores da rádio escolhida (playlists e redirecionamentos podem apontar outros hosts), sempre recusando endereços de rede local.

## Estado

| Fase | Conteúdo | Situação |
|---|---|---|
| Núcleo | API do Radio Browser, mapa embutido, estado salvo | pronto |
| Player | MP3, AAC/AAC+, Ogg Opus e Vorbis; títulos ICY; volume, saída de áudio, teclas de mídia | pronto |
| Globo | Direct2D com inércia, zoom de 0,72× a 24×, pouso na estação mais próxima, temas claro e escuro | pronto |
| Janela | lista, abas, busca, player e saída de áudio | próxima |
| Barra | widget na barra de tarefas | depois |
| Publicação | testes finais e release | depois |

## Linha de comando

```text
taskbar-radio-atlas-bsk.exe --list world | random | country <CC> | search <texto>
taskbar-radio-atlas-bsk.exe --play world | random | country <CC> | search <texto> | url <URL>
taskbar-radio-atlas-bsk.exe --globe [--light] [--bench]
taskbar-radio-atlas-bsk.exe --state
```

- `--list` mostra estações no console.
- `--play` toca; no console, digite o comando e Enter: `p` pausa, `s` para, `n`/`b` trocam de estação, `+`/`-` mudam o volume, `m` silencia, `o` lista as saídas de áudio e `q` sai.
- `--globe` abre o globo: arraste para girar, roda do mouse para zoom, clique numa estação para tocar, `T` troca o tema, `Esc` fecha.
- `--state` mostra o estado salvo em `%LOCALAPPDATA%\taskbar-radio-atlas-bsk\state.json`.

Rode pelo terminal; o executável sem argumentos ainda não abre janela.

## Compilar

Requisitos: Rust (toolchain MSVC) e Visual Studio Build Tools com o Windows SDK.

```sh
cargo build --release
```

## Licença

[MIT](LICENSE). Avisos de terceiros, incluindo o projeto original, em [NOTICE](NOTICE).
