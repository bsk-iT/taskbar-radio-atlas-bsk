# Spike HTTP — resultado

## Veredito

- **Streams e logos:** recomendar TCP próprio conectado diretamente aos IPs validados + `native-tls`/Schannel; não há segunda resolução DNS no transporte. O teste local ICY passou; WinHTTP rejeitou a linha ICY. É uma decisão de arquitetura, não uma implementação HTTP pronta para produção.
- **API HTTPS:** o mesmo transporte TCP + Schannel evita duas implementações e amarra o socket ao IP validado. WinHTTP funcionou com a API, mas não há demonstração suficiente de que o cancelamento no callback é uma barreira de segurança geral; não recomendo depender dele como única proteção anti-SSRF.
- A guarda de faixa valida todos os IPs resolvidos e rejeita respostas mistas; IP Helper rejeita endereços locais e rotas por interface loopback. Ausência de rota (1168/1231/1232) não é local; outros erros falham fechados. O teste usa um endereço realmente atribuído à máquina, que não necessariamente é global.

## Comandos e resultados observados

Executados na raiz do projeto. `--raw` seleciona TCP próprio; sem ele é WinHTTP. Tempos são medições pontuais, não benchmark.

- `cargo test --lib netguard` → **4 testes passaram**; inclui intervalos, fake-IP, respostas mistas, endereço local e classificação dos três erros de rota.
- `cargo run --release --example spike_http -- https://de1.api.radio-browser.info/json/stats` → 200, IP `91.98.4.78`, 200 bytes, 718 ms.
- `cargo run --release --example spike_http -- --raw https://de1.api.radio-browser.info/json/stats` → 200, IP `91.98.4.78`, 200 bytes, 805 ms.
- Para cada modo, `cargo run --release --example spike_http -- [--raw] http://127.0.0.1:1/`, `http://localhost/` e `http://[::1]/` → `non-public destination`, antes da conexão. `[--raw]` denota duas execuções, com e sem essa opção.
- `cargo run --release --example spike_http -- --no-precheck http://localhost/` → `callback status=4 ip=[::1] allowed=false`; `callback rejected actual destination`. Esta simulação pula o pré-check; não prova todas as condições de corrida ou de reutilização de conexão.
- `cargo run --release --example spike_http -- 'https://httpbingo.org/redirect-to?url=https%3A%2F%2Fexample.com%2F'` → 302 em `66.241.125.232`, seguido de 200 em `172.66.147.243`, 577 bytes, 304 ms.
- `cargo run --release --example spike_http -- --raw 'https://httpbingo.org/redirect-to?url=https%3A%2F%2Fexample.com%2F'` → 302 e 200, 577 bytes, 316 ms.
- `cargo run --release --example spike_http -- 'http://github.com'` → `WinHttpSendRequest` HRESULT `0x80072EE2` (timeout); outro redirect público acima funcionou.
- Em ambos os modos, `... [--raw] 'https://httpbin.org/redirect-to?url=http%3A%2F%2F127.0.0.1%2F'` → o próprio serviço respondeu 403 no primeiro salto, sem redirecionar. Também tentei httpbun e httpbingo: 403. Portanto **não foi provado o cenário com redirector público para IP privado**.
- `cargo run --release --example spike_http -- --redirect-selftest` e `cargo run --release --example spike_http -- --raw --redirect-selftest` → primeiro salto local deliberadamente liberado, 302; segundo salto `127.0.0.1` rejeitado. Isso prova a revalidação no cenário local controlado, não substitui o teste com redirector público.
- `cargo run --release --example spike_http -- --icy-selftest` → `WinHttpReceiveResponse` HRESULT **`0x80072F78`** (`ERROR_WINHTTP_INVALID_SERVER_RESPONSE`).
- `cargo run --release --example spike_http -- --raw --icy-selftest` → ICY 200, 5 bytes, 66 ms. Apenas este auto-teste libera explicitamente o endereço local.
- `cargo run --release --example spike_http -- --raw --max-bytes 10 https://de1.api.radio-browser.info/json/stats` → `body exceeds limit (10 bytes)`.
- `cargo run --release --example spike_http -- --raw https://wrong.host.badssl.com/` → handshake recusado por nome CN incompatível, erro Windows `-2146762481`.
- `cargo run --release --example spike_http -- --raw --max-bytes 4096 https://icecast.walmradio.com:8443/classic` → status 200 em `185.231.223.50`, depois limite de 4096 bytes atingido como esperado; áudio não foi reproduzido. Não testei servidor SHOUTcast v1 real.

## Limites e armadilhas

- O callback WinHTTP é informativo; o experimento fechou o handle ao ver `::1`, mas não estabelece formalmente ausência de bytes enviados em todos os cenários. Uma sessão nova por salto evita reutilização entre saltos neste spike. A documentação permite fechar handle síncrono dentro de callback informativo: https://learn.microsoft.com/en-us/windows/win32/winhttp/concurrency-in-winhttp
- No WinHTTP, 4 s é timeout de conexão e 12 s por operação, com checagem de relógio entre leituras; **não é deadline total rígido**. O caminho raw recalcula o prazo restante para cada leitura/escrita TCP, inclusive handshake TLS; `ToSocketAddrs` síncrono não é cancelável e pode ultrapassar os 12 s. Não afirme deadline absoluto fim a fim.
- O caminho raw aceita HTTP/1.0, HTTP/1.1 e ICY, headers até 64 KiB, chunked e até 3 redirects. Não foi exaustivamente testado contra framing HTTP malformado, respostas intermediárias, regras de URL relativas ou operações lentas; não promover o parser do spike diretamente a código de produção.
- Route check é uma fotografia das rotas: mudanças na configuração de rede depois da verificação não foram testadas. Não havia endereço global configurado localmente para testar esse caso diretamente.
- `native-tls` está em dev-dependencies por decisão do responsável; para uso real precisará ser dependência normal. O spike não mede tamanho final do binário ou memória.
