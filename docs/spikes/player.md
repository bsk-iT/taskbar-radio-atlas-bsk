# Spike player F0 — resultados

## Veredito

- **MP3 e AAC+ viáveis** neste Windows com WinHTTP → parser de frames → Media Foundation Transform (MFT) → WASAPI. HE-AAC/SBR observado: entrada 22.050 Hz, saída 44.100 Hz. Sem mpv.
- **Ogg Opus viável** nesta máquina: demux de páginas/pacotes + MFT Opus reproduziu 10 s. O sistema enumerou também um MFT Vorbis, mas **Vorbis não foi testado**: falta interpretar seus três cabeçalhos e configurar o MFT. A disponibilidade de MFTs em outras instalações não foi verificada.
- **SHOUTcast v1:** WinHTTP rejeitou `ICY 200 OK` com `0x80072F78`. Fallback TCP HTTP puro reproduziu áudio real e título por um relay local com status ICY sintético; **não foi encontrada estação real que emita esse status**. HTTPS com status ICY não tem fallback neste spike.
- **Decisão:** usar MFT direto para MP3, ADTS/AAC+ e Ogg Opus; enumerar decoders na máquina do usuário. Para Vorbis, implementar demux/setup e testar; se indisponível, avaliar lewton. Para Opus, avaliar um decoder alternativo se o MFT faltar; sua disponibilidade/distribuição não foi investigada. Essa decisão não comprova a cobertura de todas as variantes de streams.

## Medições

Medições com `Get-Process` durante reprodução, delta de CPU entre 3 e 6 s dividido por 3; porcentagem de **um núcleo**, não do sistema inteiro. `0,00%` é a resolução da amostra, não ausência comprovada de CPU. Primeiro áudio é o tempo até a primeira amostra decodificada antes da escrita no WASAPI, não medição acústica. Volume por software 0,3; 10 s contados desde a primeira amostra.

| Caso | Primeiro áudio | Título ICY | CPU, 1 núcleo | Working set | Resultado |
|---|---:|---|---:|---:|---|
| Icecast MP3 Classic Vinyl | 1,211 s | sim | 0,52% | 21,91 MiB | 48 kHz estéreo float; 10 s |
| AAC+ Diverse FM | 1,276 s | sim | 0,00% | 23,20 MiB | 22,05 → 44,1 kHz estéreo float; 10 s |
| Ogg Opus Classic Vinyl | 1,140 s | não; `icy-metaint` ausente | 0,00% | 24,48 MiB | 48 kHz estéreo float; 10 s |
| PLS Süper FM → AAC+ | 2,418 s | sim | 1,04% | 22,99 MiB | URL resolvida; 10 s |
| ICY sintético → áudio real FnF.FM | 0,493 s | sim | 1,56% | 19,29 MiB | fallback TCP; 10 s |

Endpoint 2 `Alto-falantes (Yeti Nano)` aceitou reprodução MP3 por 2 s; primeiro áudio 1,311 s. `--list-devices` listou quatro endpoints. Não foi verificada audição física em cada dispositivo.

## Comandos e observações

Diretório: `E:/Projetos/taskbar-radio-atlas-bsk`.

```text
cargo build --release --example spike_player
target/release/examples/spike_player.exe --list-devices
cargo test --release --example spike_player
cargo test --example spike_player
target/release/examples/spike_player.exe 'https://icecast.walmradio.com:8443/classic' --seconds 2 --device 2
```

Build release concluído. O teste release compilou mas o Windows recusou executar o binário de teste: `Acesso negado. (os error 5)`; o teste debug passou: `2 passed`. Não foi determinada a causa da recusa.

Comandos de medição, com `powershell -NoProfile -Command` e a substituição exata dos argumentos da tabela seguinte:

```powershell
$p=Start-Process -FilePath "target/release/examples/spike_player.exe" -ArgumentList "<ARGS>" -NoNewWindow -PassThru; Start-Sleep -Seconds <START>; $a=Get-Process -Id $p.Id; $cpu=$a.CPU; Start-Sleep -Seconds 3; $b=Get-Process -Id $p.Id; "CPU_1CORE_PERCENT={0:N2}; WORKING_SET_MB={1:N2}" -f (($b.CPU-$cpu)/3*100),($b.WorkingSet64/1MB); $p.WaitForExit()
```

| ARGS | START |
|---|---:|
| `https://icecast.walmradio.com:8443/classic --seconds 10` | 3 |
| `https://carol.epichosts.co.uk:8570/; --seconds 10` | 3 |
| `https://icecast.walmradio.com:8443/classic_opus --seconds 10` | 3 |
| `http://provisioning.streamtheworld.com/pls/SUPER_FMAAC.pls --seconds 10` | 4 |

O comando MP3 acrescentou `$p.WaitForExit(); "EXIT=$($p.ExitCode)"` e exibiu `EXIT=` vazio; os demais terminaram sem erro observado. PLS retornou `http://22333.live.streamtheworld.com:80/SUPER_FMAAC_SC` nessa execução.

Teste ICY usou `powershell -NoProfile -Command` para abrir um `TcpListener` em loopback: primeira conexão devolveu `ICY 200 OK`; segunda repassou bytes e cabeçalhos reais de `http://192.99.8.192:5032/;stream`, alterando apenas a primeira linha para `ICY 200 OK`. Invocação do player: `target/release/examples/spike_player.exe http://127.0.0.1:18793/ --seconds 10`. Saída: `WinHTTP rejected response 0x80072F78; trying raw TCP`, `TCP ICY 200, content-type=audio/mpeg, icy-metaint=Some(8192)` e título real. Este teste não prova que um servidor público respondeu ICY.

Comando integral do relay e medição, executado no diretório acima:

```powershell
powershell -NoProfile -Command '$j=Start-Job { $l=[Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,18793); $l.Start(); for($i=0;$i -lt 2;$i++){ $c=$l.AcceptTcpClient(); $s=$c.GetStream(); $b=New-Object byte[] 8192; $null=$s.Read($b,0,$b.Length); if($i -eq 0){$h=[Text.Encoding]::ASCII.GetBytes("ICY 200 OK`r`n`r`n"); $s.Write($h,0,$h.Length); $c.Close(); continue}; $u=[Net.Sockets.TcpClient]::new("192.99.8.192",5032); $us=$u.GetStream(); $req=[Text.Encoding]::ASCII.GetBytes("GET /;stream HTTP/1.0`r`nHost: 192.99.8.192:5032`r`nIcy-MetaData: 1`r`nConnection: close`r`n`r`n"); $us.Write($req,0,$req.Length); $head=""; while(-not $head.EndsWith("`r`n`r`n")){ $x=$us.ReadByte(); if($x -lt 0){throw "EOF"}; $head += [char]$x }; $head="ICY 200 OK"+$head.Substring($head.IndexOf("`r`n")); $h=[Text.Encoding]::ASCII.GetBytes($head); $s.Write($h,0,$h.Length); try {while(($n=$us.Read($b,0,$b.Length)) -gt 0){$s.Write($b,0,$n)}} catch {}; $u.Close(); $c.Close() }; $l.Stop() }; Start-Sleep -Seconds 1; $p=Start-Process -FilePath "target/release/examples/spike_player.exe" -ArgumentList "http://127.0.0.1:18793/ --seconds 10" -NoNewWindow -PassThru; Start-Sleep -Seconds 3; $a=Get-Process -Id $p.Id; $cpu=$a.CPU; Start-Sleep -Seconds 3; $b=Get-Process -Id $p.Id; "CPU_1CORE_PERCENT={0:N2}; WORKING_SET_MB={1:N2}" -f (($b.CPU-$cpu)/3*100),($b.WorkingSet64/1MB); $p.WaitForExit(); Receive-Job $j -Wait; Remove-Job $j'
```

Busca de candidatos: `curl -sS --max-time 15 'https://de1.api.radio-browser.info/json/stations/search?codec=MP3&hidebroken=true&order=random&limit=100'`, seguido de `curl -sv --noproxy '*' --max-time 2 --http0.9 <url> -o /dev/null` em URLs HTTP com porta. Candidatos acessíveis responderam HTTP/1.0 ou HTTP/1.1, não `ICY 200 OK`.

## Armadilhas e limites

- `MFCreateSourceReaderFromByteStream` + `MFCreateMFByteStreamOnStream` não resolveu MP3 infinito não seekável: `0xC00D36C4`. Com `IMFSourceResolver`, URL e MIME, MP3 retornou o mesmo erro; AAC+ e Ogg retornaram `0x80004001`. Forçar `Stat.cbSize = u64::MAX/2` fez os três testes aguardarem mais de 25 s sem áudio. Isso não prova que todo byte stream não seekável seja incompatível com MF.
- AAC exigiu `MF_MT_AAC_PAYLOAD_TYPE=1`, profile `0xFE` e dados HEAACWAVEINFO. O MFT anunciou `MF_E_TRANSFORM_STREAM_CHANGE`; renegociar o output foi necessário para obter 44,1 kHz.
- O parser Ogg trata Opus mono/estéreo e continuação de pacotes; streams encadeados/multiplexados e Vorbis ainda não são suportados. Não foram testados CRC, reconexão, HLS, outros tipos de AAC ou mudanças de formato de entrada.
- O fallback TCP é apenas para `http://` e não oferece as garantias TLS do WinHTTP. O spike não implementa a guarda anti-SSRF prevista para o produto final.
- O parser de PLS/M3U aceita a primeira URL HTTP(S) absoluta; playlists relativas, aninhadas e HLS não foram validadas. O valor de `--seconds` é limitado a 10 neste spike.
