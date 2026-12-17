# Spike F8 — VOD: SourceReader em arquivo finito

> [!success] Executado no CI (2026-12-16)
> O workflow temporário `spike-vod.yml` gerou MP4 (AAC) e FLAC de 20 s com ffmpeg no runner
> `windows-latest` e rodou o spike nos dois: **decode + seek aprovados nos dois formatos**.
> Workflow removido após a coleta; o spike continua reproduzível localmente com os comandos abaixo.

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

## Resultados (CI, run 49883120713)

| Teste | Resultado | Evidência |
|---|---|---|
| MP4 (AAC): abrir + decodificar PCM float | ok | open 191 ms; 50 amostras / 204800 bytes; ts 0,000 |
| MP4: seek p/ frente (5 s) | ok | dreno ts 4,992 → leitura ts 5,016 |
| MP4: seek de volta (1 s) | ok | leitura ts 1,022 |
| FLAC: abrir + decodificar | ok | subtype F1AC (FLAC); open 37 ms |
| FLAC: seek (5 s / 1 s) | ok, impreciso | pousou em 5,561 / 1,561 — granularidade de frame FLAC (~0,5 s) |

## Notas de implementação (aprendidas no spike)

- `SetCurrentPosition` usa `GUID_NULL` (zeros) p/ formato 100 ns; ponteiro nulo crasha o demuxer MP4.
- O seek pousa na chave de sincronização anterior e entrega uma amostra drenada; o chamador deve descartar amostras pré-seek pelo timestamp.
- Falta testar na F9: SourceReader sobre URL HTTP do googlevideo (aqui foi arquivo local) e o nosso `IMFByteStream` sobre a rede.

## Fora deste spike

- `boa_engine` (decipher JS da F9): adiado p/ início da F9, onde `cargo add --dev boa_engine`
  atualiza o `Cargo.lock` localmente. Sem cargo neste PC de desenvolvimento, o CI com `--locked`
  não aceita a dependência nova.
- SABR/PoToken, login, fila VOD: escopo da F9.

## Adendo F9 (sessão VOD no player, 2026-12-17)

- A branch VOD resolve a faixa, baixa o stream em ranges e decodifica o arquivo finito com o
  mesmo `IMFSourceReader` deste spike. O caminho está ligado ao player (`play_vod`), com fila
  semeada pelo `next` e avanço automático no fim natural da faixa.
- O CDN do googlevideo recusa ranges longos (403 a partir de ~512 KiB–1 MiB conforme o offset)
  e impõe um teto de bytes por URL/IP em datacenter (~917 KiB observados, determinístico):
  URL fresca no mesmo offset também leva 403. O download usa ranges de 64 KiB clampados pelo
  `Content-Range`, retry com backoff e re-resolve no teto — em IP residencial o download cheio
  é o comportamento esperado (a limitação medida é do IP de datacenter do CI).
- MF abrindo a URL direto leva `0x80070005` sem os headers do cliente que cunhou a URL; por
  isso o download passa pelo `net` do app com esses headers.
