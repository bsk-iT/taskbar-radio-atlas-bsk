# Spike F0: globo Direct2D

## Decisão

**SpriteBatch continua sendo a melhor opção testada para marcadores na visão mundial.** Após eliminar o layer quando a esfera cobre a janela e descartar anéis fora da tela, a soma das medianas de preparação e desenho ficou em aproximadamente **4,281 / 7,670 / 18,713 ms** nas escalas 1 / 3 / 12. A escala 12 continua acima da meta de 8 ms.

## Método

Janela cliente 1180×760, 600 quadros por escala, rotação 0,5°/quadro e câmeras da especificação. `--bench` usa `D2D1_PRESENT_OPTIONS_IMMEDIATELY`. São medidos separadamente: preparação de CPU, incluindo projeção e construção das geometrias, e `BeginDraw`→`EndDraw`. Não se mede GPU ou latência de exibição diretamente. As colunas abaixo são **medianas dos resultados de três processos**, cada resultado sendo a média de 600 quadros; o p95 é a mediana dos p95 das três execuções.

## Antes e depois

| Escala | Antes desta rodada: CPU / desenho (ms) | Depois: CPU / desenho (ms) | Depois: p95 desenho (ms) |
|---|---:|---:|---:|
| 1 | 0,356 / 3,814 | 0,370 / 3,911 | 5,817 |
| 3 | 0,349 / 7,665 | 0,213 / 7,457 | 16,425 |
| 12 | 0,370 / 19,682 | 0,181 / 18,532 | 44,557 |

Ambos usam SpriteBatch, hardware forçado e apresentação `IMMEDIATELY`, com mediana de três processos. As somas das medianas são aproximadamente 4,281 / 7,670 / 18,713 ms; não são p95 do quadro completo. As duas otimizações foram aplicadas juntas, portanto a tabela não isola o ganho de cada uma. Em 1× o layer continua necessário; em 3× e 12× a esfera cobre os quatro cantos e o layer é omitido.

Comparação das opções de marcador da rodada anterior, com o mesmo caminho de países entre elas e hardware forçado. Valores: mediana das médias de CPU / desenho em ms; as otimizações desta rodada ainda não estavam presentes.

| Marcadores | 1× | 3× | 12× |
|---|---:|---:|---:|
| SpriteBatch | 0,356 / 3,814 | 0,349 / 7,665 | 0,370 / 19,682 |
| `FillEllipse` individual | 0,370 / 7,091 | 0,362 / 8,397 | 0,371 / 19,524 |
| Um path de círculos | 1,680 / 27,518 | 0,502 / 8,691 | 0,379 / 19,210 |

O path de círculos usa opacidade fixa 0,75 e não preserva a opacidade por profundidade, ao contrário do SpriteBatch e das elipses. Interseções dos círculos também são preenchidas como uma geometria única. Portanto, além de custoso em 1×, não é visualmente equivalente.

### Dados das três execuções após esta rodada

`cpu média / desenho médio / p95 desenho`, em ms:

| Execução | 1× | 3× | 12× |
|---|---|---|---|
| 1 | 0,373 / 3,980 / 5,817 | 0,215 / 7,542 / 17,264 | 0,184 / 18,666 / 44,557 |
| 2 | 0,361 / 3,903 / 5,866 | 0,213 / 7,457 / 16,425 | 0,181 / 18,532 / 47,389 |
| 3 | 0,370 / 3,911 / 5,645 | 0,213 / 7,326 / 16,201 | 0,172 / 17,313 / 42,718 |

Comandos atuais, na raiz do projeto:

```text
cargo run --release --example spike_globe -- --bench --hardware
cargo run --release --example spike_globe -- --bench --hardware --ellipses
cargo run --release --example spike_globe -- --bench --hardware --path
cargo run --release --example spike_globe -- --bench --software --ellipses
```

Executado: `cargo build --release --example spike_globe`, seguido de três processos `target/release/examples/spike_globe.exe --bench --hardware`. Todos retornaram código 0.

## Memória e encerramento

Medição SpriteBatch/hardware nesta rodada: mediana de três processos, em bytes. `PrivateUsage` é o compromisso privado do processo; working set é memória residente, não memória de GPU.

| Momento | Working set | Private bytes |
|---|---:|---:|
| Antes de liberar o render target | 68.628.480 | 83.460.096 |
| Depois de liberar e destruir a janela | 46.116.864 | 42.655.744 |
| Após `SetProcessWorkingSetSize(..., usize::MAX, usize::MAX)` | 196.608 | 42.655.744 |

O trim remove páginas residentes e não libera o compromisso privado. A leitura imediata após o trim não representa o working set que o aplicativo teria após continuar executando: páginas podem voltar a ser carregadas. Assim, ela não comprova que a meta de 10 MB para o aplicativo completo foi atingida. A comparação anterior com `--ellipses` deu hardware 70.414.336 → 43.040.768 bytes de working set e software 51.924.992 → 46.903.296, antes → depois de liberar, sem trim.

Todas as execuções concluídas e a janela interativa encerraram com **código 0**, após soltar o estado e chamar `std::process::exit(0)`. Isso garante o código de saída do spike, mas não identifica a causa original do 2170; erros anteriores de `EndDraw` também produziam 2170.

## Implementação e riscos

- Trigonometria da câmera calculada uma vez por quadro; vetor de projeções e arrays de sprites reutilizados. Bounding box 3D conservadora descarta anéis inteiros atrás do horizonte e, por projeção intervalar, fora da janela. Com layer necessário, anéis que podem cruzar o horizonte não são descartados por bbox de tela, para não perder o arco de fechamento.
- Países e grade usam uma geometria por camada; países são preenchidos e contornados uma vez. Arcos de horizonte são marcados como não contornáveis. Caminhos Direct2D ainda são criados por quadro; a combinação de anéis pode alterar sobreposição/preenchimento em relação à ordem original e precisa de regressão visual em vários ângulos.
- O layer é omitido apenas quando o círculo de recorte de raio `R−0,5` contém os quatro cantos. Não foi testada a alternativa opcional de pintar o exterior da esfera sobre o conteúdo.
- QI de `ID2D1DeviceContext3` retornou verdadeiro. `DrawSpriteBatch` inicialmente falhava com `D2DERR_WRONG_STATE` no `EndDraw`; definir `D2D1_ANTIALIAS_MODE_ALIASED` para o desenho do sprite e restaurar `PER_PRIMITIVE` resolveu. O ponto é um bitmap premultiplicado suavizado 16×16, com cor/opacidade individual.
- Se QI falhar, usa o path de círculos; é uma aproximação. `--ellipses` permite a comparação mais fiel. Um QI bem-sucedido não garante funcionamento em todo driver; não foi testado em outro hardware.
- Captura atual: `E:/Projetos/taskbar-radio-atlas-bsk/target/spike-globe.png`, inspecionada após a otimização. Países e grade permanecem visíveis; as faixas de pontos vêm da fórmula sintética. Clique e interações foram testados na rodada anterior, não repetidos após a otimização.
- O gradiente aproxima o gradiente de dois círculos do Qt; mudança de monitor/DPI em execução e validação numérica da inércia continuam não testadas.
