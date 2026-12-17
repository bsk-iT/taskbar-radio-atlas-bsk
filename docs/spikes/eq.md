# Spike F12 — EQ por presets

> [!success] Conclusão
> Cadeia de biquads pura (sem COM) aplicada no PCM dentro de `Speaker::write`, antes do buffer
> WASAPI. Provada por testes unitários no CI (ganho por frequência, estabilidade, independência
> de canal). Audibilidade em runtime não foi exercida neste PC — é o único ponto pendente.

## Desenho

- Ponto de inserção: wrapper em `Speaker::write` (rádio e VOD compartilham o Speaker). O PCM
  chega no formato do stream; a cadeia converte p/ float interleaved, processa, converte de
  volta clampando em ±1.0. Troca de preset ou de canais reconstrói a cadeia e zera os estados.
- Presets (RBJ cookbook, Q dado): **Bass** = lowshelf +6 dB @120 Hz; **Vocal** = peaking
  +4 dB @2,5 kHz + +2 dB @5 kHz. Sem AutoEq (8000 curvas são dado de fone; o motor segue nosso).
- Persistência: `state.json` campo `eq` ("flat"|"bass"|"vocal"), aplicado na abertura e ao vivo
  pelo menu da barra (itens marcados) ou `--eq` na CLI.

## Medições (testes em `src/player/eq.rs`, CI)

| Preset | 60/100 Hz | 2,5 kHz | 5 kHz |
|---|---|---|---|
| Bass (+6 dB @120 Hz) | ganho > 1,35× RMS @60 Hz | — | 0,85–1,2× |
| Vocal (+4 dB @2,5 kHz) | 0,85–1,15× @100 Hz | ganho > 1,2× | — |

Ruído pseudoaleatório de 1 s pelo Bass: finito e limitado (<10). Impulso só no canal esquerdo:
canal direito permanece exatamente zero (estados por canal).

## Fora deste spike

- EQ gráfico 15 bandas e AutoEq por modelo de fone;
- loudness normalization e crossfade (itens separados do backlog);
- validação auditiva em hardware (exige PC com toolchain e saída de áudio).
