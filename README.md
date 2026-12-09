# taskbar-radio-atlas-bsk

Rádios ao vivo do mundo inteiro num globo giratório, para abrir pela barra de tarefas do Windows 11. Port nativo em Rust do [omarchy-radio-atlas](https://github.com/AksharP5/omarchy-radio-atlas) (Linux/Quickshell).

> **Em desenvolvimento.** Núcleo, player, globo e janela estão prontos e testados. O widget da barra e a primeira release ainda não existem: por enquanto, abra o executável direto e feche a janela para sair.

- **Leve:** um executável portátil (~1,2 MB), sem runtime, sem instalador.
- **Sem administrador:** só APIs do próprio Windows (Direct2D, Media Foundation, WASAPI).
- **Rede mínima:** fala apenas com a API do [Radio Browser](https://www.radio-browser.info/), com os servidores da rádio escolhida e com o endereço do logo dela (playlists e redirecionamentos podem apontar outros hosts). Endereços que não são públicos (faixas privadas, loopback, link-local) são recusados; a única exceção é `198.18.0.0/15`, liberada com `"allowFakeIp": true` no `state.json` para proxies de IP falso.

## Estado

| Fase | Conteúdo | Situação |
|---|---|---|
| Núcleo | API do Radio Browser, mapa embutido, estado salvo | pronto |
| Player | MP3, AAC/AAC+, Ogg Opus e Vorbis; títulos ICY; volume, saída de áudio, teclas de mídia | pronto |
| Globo | Direct2D com inércia, zoom de 0,72× a 24×, pouso na estação mais próxima, temas claro e escuro | pronto |
| Janela | busca, abas Mundo/Favoritos/Recentes, lista, player, logo da estação, saída de áudio, ajuda, atalhos, tema e cor de destaque do Windows | pronto |
| Barra | widget na barra de tarefas | próxima |
| Publicação | testes finais e release | depois |

## Uso

Abra `taskbar-radio-atlas-bsk.exe`. Arraste o globo para girar, use a roda para o zoom e clique num sinal para tocar ou num país para ver as rádios dele. `?` mostra todos os atalhos.

| Tecla | Ação |
|---|---|
| `/` | Buscar estação, país ou gênero |
| `↑` / `↓`, `Enter` | Selecionar e tocar |
| `Espaço` | Tocar ou pausar |
| `R` | Sintonizar ao acaso |
| `F` | Favoritar a estação selecionada |
| `M`, `+` / `-` | Silenciar, volume |
| `Esc` | Voltar, limpar a busca ou fechar |

## Linha de comando

```text
taskbar-radio-atlas-bsk.exe --list world | random | country <CC> | search <texto>
taskbar-radio-atlas-bsk.exe --state
taskbar-radio-atlas-bsk.exe --bench
```

- `--list` mostra estações no console.
- `--state` mostra o estado salvo em `%LOCALAPPDATA%\taskbar-radio-atlas-bsk\state.json`.
- `--bench` mede o tempo de desenho da janela com 5.000 sinais sintéticos.

## Compilar

Requisitos: Rust (toolchain MSVC) e Visual Studio Build Tools com o Windows SDK.

```sh
cargo build --release
```

## Licença

[MIT](LICENSE). Avisos de terceiros, incluindo o projeto original, em [NOTICE](NOTICE).
