# Spike F8 — VOD: SourceReader em arquivo finito

> [!warning] Pendente de execução local
> O CI compila o spike (`clippy --all-targets`), mas a prova é a execução com áudio/arquivo
> reais num PC com toolchain. Rodar e preencher a tabela de resultados antes de fechar a F8.

## Pergunta

O player atual demuxa frames crus e alimenta o MFT direto porque o `IMFSourceReader` recusou o
stream infinito (F0). Para tocar faixa (YouTube) e FLAC de addon, o arquivo é finito e seekable:
o SourceReader volta a ser candidato. Se ele decodifica MP4/WebM e FLAC e faz seek, o branch VOD
da F9/F11 não precisa de demux próprio.

## Como rodar (PC com Rust)

```sh
cargo run --example spike_vod -- <arquivo-ou-url>
cargo run --example spike_vod -- <arquivo.flac>
cargo run --example spike_vod -- <url> --seek-seconds 30
```

Saída esperada: linhas `RESULT`, exit 1 na primeira falha.

## Resultados (preencher ao rodar)

| Teste | Resultado | Evidência |
|---|---|---|
| MP4: abrir + decodificar PCM float | pendente | `RESULT decode_start` |
| MP4: seek p/ frente | pendente | `RESULT seek_forward` |
| MP4: seek de volta | pendente | `RESULT seek_back` |
| FLAC: abrir + decodificar | pendente | `RESULT native_subtype/ok` |

## Fora deste spike

- `boa_engine` (decipher JS da F9): adiado p/ início da F9, onde `cargo add --dev boa_engine`
  atualiza o `Cargo.lock` localmente. Sem cargo neste PC de desenvolvimento, o CI com `--locked`
  não aceita a dependência nova.
- SABR/PoToken, login, fila VOD: escopo da F9.
