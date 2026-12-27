# FlameBrowser

Navegador leve com chrome própria estilo FlameWM: UI desenhada à mão em
Cairo + Pango e conteúdo via WebKitGTK 4.1 (GTK3), tudo em software.
Feito para o Pentium Dual-Core E5300, 2 GiB de RAM, GMA 4 Series, 1024x768.

## Compilar e rodar

```bash
./compile                 # compila build/flamebrowser e abre a nova aba
./compile --no-run        # só compila
./compile --clean         # limpa build/
./compile --pgo           # compila com PGO (treina 4 s e recompila)
./compile https://example.com https://example.org   # abre URLs em abas
```

Dependências (Arch): `gtk3`, `webkit2gtk-4.1`, `cairo`, `pango`.

O `preview/` guarda a prévia standalone da chrome (sem navegador), com
`preview/compile` próprio; não é mais o executável principal.

## Atalhos

| Tecla | Ação |
|---|---|
| `Ctrl+T` | Nova aba |
| `Ctrl+W` | Fecha aba |
| `Ctrl+L` | Foca omnibox |
| `Ctrl+R` / `F5` | Recarrega |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Alterna abas |
| `Ctrl+K` ou `/` | Busca na nova aba |
| `Enter` | Navega (omnibox ou busca) |
| `Esc` | Sai da omnibox |

Digitar na omnibox: URL com esquema, domínio (vira `https://`), `localhost`
(vira `http://`) ou texto (busca no DuckDuckGo em pt-BR/geral).

## Otimizações do WebKitGTK

- **Teto de quadros em software (~15 fps)**: o `DisplayLink` do WebKitGTK
  (`Source/WebKit/UIProcess/glib/DisplayLinkGLib.cpp`) aceita
  `WEBKIT_DISPLAY_REFRESH_THROTTLE_FPS`; `setup_display_throttle()` escolhe o
  maior divisor inteiro do refresh do monitor que caiba no alvo (15 fps em
  60 Hz/75 Hz, 12 fps em 144 Hz, etc.) antes de criar o contexto WebKit.
  Nada é desligado: JS, CSS, animações, canvas e WebGL continuam rodando; só o
  relógio de renderização/composição é limitado. Em página ociosa o custo é
  zero; em GitHub (que mantém rAF + animações CSS/WAAPI + canvas) o
  `WebKitWebProcess` cai de ~100% de um núcleo para ~23-37% de um núcleo.
  - `FLAME_FPS_CAP=20|30|off` ajusta o alvo (default `15`).
  - `WEBKIT_DISPLAY_REFRESH_THROTTLE_FPS` definido pelo usuário tem prioridade.
  - Se uma versão futura do WebKit remover/ignorar esse hook, o browser
    continua funcionando sem o teto (não há patch binário frágil no `.so`);
    confira com `FLAME_DEBUG=1` a linha `display 60Hz -> teto de 15 fps`.
- **Abas relacionadas e isolamento de processos**: abas novas usam
  `webkit_web_view_new_with_related_view()`, reutilizando o contexto de
  navegação e o `NetworkSession` da primeira aba viva. Isso evita criar uma
  web view totalmente independente para cada aba, mas **não garante um único
  WebProcess**: o WebKitGTK mantém isolamento por site/origem e pode criar
  processos adicionais conforme os domínios visitados. A opção
  `process-swap-on-cross-site-navigation-enabled=false` desativa a troca de
  processo nessa navegação quando aplicável; ela não remove o isolamento de
  segurança nem impõe um limite global de processos.
- **WebKitMemoryPressureSettings**: 768 MB de limite por processo (default do
  WebKit = RAM do sistema, 1923 MB), `conservative=0.50` (384 MB),
  `strict=0.75` (576 MB), poll de 10 s, kill desligado. Com 768 MB o GitHub
  (~220-360 MB) não entra em pressão constante; páginas muito pesadas ainda
  liberam cache/GC antes de forçar swap. Aplicado ao contexto das web views
  (WebProcess) e ao NetworkProcess via
  `webkit_website_data_manager_set_memory_pressure_settings()`.
  - `FLAME_PRESSURE_MB=<MB|off>`, `FLAME_PRESSURE_POLL=<s>`,
    `FLAME_PRESSURE_STRICT=<0-1>`.
- **glibc**: `MALLOC_ARENA_MAX=2` + `mallopt(M_ARENA_MAX, 2)` cedo, e
  `malloc_trim(0)` ao terminar carga/fechar aba. `FLAME_MALLOC_TUNE=0` desliga.
- **Software puro em X11**: `WEBKIT_DISABLE_COMPOSITING_MODE=1`,
  `WEBKIT_DISABLE_DMABUF_RENDERER=1`, `WEBKIT_DISABLE_DMABUF_ATLAS=1` e
  `hardware_acceleration_policy=NEVER`. `FLAME_RAW_ENV=0` desliga os três
  primeiros para diagnóstico (não melhorou o custo no E5300/GMA4).
- **Mídia com gesto**: mídia e WebGL ficam habilitados; vídeo com som só toca
  após gesto do usuário (`media_playback_requires_user_gesture`), a não ser
  que `FLAME_ALLOW_AUTOPLAY=1`.
- **YouTube (`youtube.com`/`youtu.be`)**: usa uma política de mídia própria
  por causa de um bug do WebKitGTK 2.54.5. Quando um esquema de URL novo é
  registrado no WebProcess, o WebKit remove o elemento `webkitwebsrc` do
  registry do GStreamer e registra de novo; isso libera o `GstElementFactory`
  antigo enquanto a classe do elemento ainda o referencia, e o
  `gst_element_factory_get_metadata()` chamado pelo player durante
  `canPlayType()`/`isTypeSupported()` lê memória liberada — o WebProcess aborta
  com `SIGABRT` ~8 s depois do play. `apply_site_media_policy()` serve esses
  domínios com UA de iPad e MediaSource desligado, o que faz o YouTube entregar
  MP4 progressivo (caminho estável aqui). Os demais sites continuam com MSE,
  DASH e HLS ligados. `FLAME_NO_SITE_UA=1` desliga a troca automática e
  `FLAME_UA`/`FLAME_NO_MSE=1`/`FLAME_NO_EME=1` forçam manualmente.
- **Coredump desligado**: `RLIMIT_CORE=0` é aplicado no início do processo e
  herdado pelo WebProcess/NetworkProcess (`FLAME_NO_COREDUMP=0` mantém ligado).
  Sem isso, cada abort do motor gravava 70-90 MB via `systemd-coredump`; dois
  seguidos enchem a fila de I/O de um disco lento e travam a UI inteira em
  estado `D`. O sinal `web-process-terminated` recarrega a aba, no máximo 3
  vezes em 60 s, e depois mostra um aviso em vez de deixar a página em branco.
- **Cache em disco persistente** em `browser/profile/webkit-data` e
  `browser/profile/webkit-cache` (cache model `DOCUMENT_BROWSER` por padrão; `FLAME_CACHE_MODEL=web` seleciona `WEB_BROWSER`).
- **Chrome idle**: desenho por evento (sem timer/loop), sem transições;
  relógio da nova aba acorda só na virada do minuto (sem `setInterval` 1 s).
- **Chrome em cache**: superfície Cairo própria da chrome, hover redesenha só
  o retângulo sujo; `PangoLayout`s e métricas ficam em cache por string/fonte;
  favicons são rasterizados uma vez em superfícies ARGB32.
- **Nova aba nativa**: dashboard desenhado em Cairo/Pango, sem `WebKitWebView`
  nem `WebKitWebProcess`; a webview/processo só nascem ao navegar para um site
  real. Relógio nativo acorda na virada do minuto.
- **Abas ocultas**: ficam mudas automaticamente e são descartadas após
  `FLAME_DISCARD_SECS` segundos (default 120; `0` desliga); ao voltar, recarregam
  a URL salva. `FLAME_DEBUG=1` mostra `[discard]`.
- **WebKit low-end**: por padrão WebGL, WebAudio e page cache ficam desligados
  (2D canvas acelerado também); `FLAME_WEBGL=1`, `FLAME_WEBAUDIO=1` e
  `FLAME_PAGE_CACHE=1` reativam. Smooth scrolling desligado.
- **`FLAME_COMPOSITING=1`**: mantém o caminho de composição ligado para site
  que exige WebGL (three.js e afins). Sem ela o app exporta
  `WEBKIT_DISABLE_COMPOSITING_MODE`, `WEBKIT_DISABLE_DMABUF_RENDERER` e
  `WEBKIT_DISABLE_DMABUF_ATLAS`, desliga `AcceleratedCompositing`/
  `ForceCompositingMode` e usa `WEBKIT_HARDWARE_ACCELERATION_POLICY_NEVER`,
  e o renderer morre em "A WebGL context could not be created". Não liga WebGL
  sozinha: combine com `FLAME_WEBGL=1` (e `FLAME_WEBAUDIO=1` se houver som).
  Em GPU antiga sem GBM (ex.: GMA4/G41, só GLES 2.0) o contexto só sobe com
  rasterizador software: `LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe`.
- **Build**: `-O3 -march=native -mtune=native -fomit-frame-pointer`; `--pgo`
  gera perfil treinando a nova aba nativa e recompila com `-fprofile-use`.
- **NTP HTML** (`browser/extensions/flame-newtab`) continua como fallback, sem
  gradiente radial repetido/marca d'água; pode ser forçado via `FLAME_NTP_URI`.

### Medições neste PC (Pentium E5300, 2 GiB, GMA4)

Medições registradas durante a navegação no GitHub, com JS/animações/WebGL
habilitados. Os valores de memória abaixo são do `WebKitWebProcess`, não do
navegador inteiro.

| Cenário | CPU do WebProcess | RSS do WebProcess | Observação |
|---|---:|---:|---|
| GitHub, sem teto de FPS | 95-110% de um núcleo | ~420-460 MB | Página com atividade contínua de JS/animações |
| GitHub, teto de 15 FPS | ~23-37% de um núcleo | ~220-360 MB | Rolagem e interação permaneceram responsivas |

Em uma amostra separada de smoke test em repouso, com uma aba aberta, o
monitoramento registrou **220-256 MB PSS**, **355-394 MB RSS** e **0,2-0,3%
de CPU total**. Essa amostra teve um WebProcess, mas não representa uma
garantia para várias abas ou domínios: o WebKitGTK pode manter processos
separados por site. Os resultados variam com o conteúdo, cache, versão do
WebKitGTK e número de sites ativos.

### Tela preta e congelamento ao minimizar (tela preta por idle)

O X libera screen saver/DPMS em 600 s. Com render em software, a janela pode
voltar preta porque o back buffer do GTK/WebKit não é repintado ao desblankar.
Duas defesas:

1. **Guarda de idle:** enquanto a janela tem foco, `XScreenSaverSuspend` e
   `DPMSDisable` são aplicados; ao perder foco o controle volta ao sistema
   (`XScreenSaverSuspend(False)` + `DPMSEnable`). Resolvidos por `dlopen` de
   `libXss.so.1`/`libX11.so.6`, então sem Xss o browser continua funcionando,
   apenas sem a suspensão.
2. **Congelamento ao minimizar:** 15 s minimizado, o motor WebKit
   (`WebKitWebProcess`, `WebKitNetworkProcess`) é congelado com `SIGSTOP`,
   CPU vai a **0.0%** e um scrim preto cobre a janela. Ao restaurar, `SIGCONT`
   + repaint total, e a página continua exatamente de onde parou (sem
   recarregar).

Os processos do motor são identificados pela marca de ambiente herdada
`FLAME_INSTANCE=<pid do UI>`, varrendo `/proc/*/environ` — isso cobre processos
reparentados/sandbox e evita acertar instância de outro browser.

Como o WM pode não entregar `map`/`focus` ao desminimizar, um watchdog de
250 ms verifica se a janela voltou a ser visível e retoma o motor. A
restauração precisa de `_NET_ACTIVE_WINDOW` (no FlameWM, `xdotool windowmap`
**não** desminimiza; `xdotool windowactivate` sim).

No resume o cache Cairo da chrome (`g_chrome_cache`) é destruído e um segundo
repaint adiado (80 ms) é agendado: sem isso o GTK reexibia o backing store
antigo e a faixa da chrome voltava preta.

## Cuidado em atualizações do WebKitGTK

O único ponto que depende de detalhe interno do WebKitGTK é o hook
`WEBKIT_DISPLAY_REFRESH_THROTTLE_FPS` (upstream em `DisplayLinkGLib.cpp`,
testado em 2.54.5). Ele é aplicado como variável de ambiente pelo nosso código,
não como patch binário na biblioteca instalada; atualizar o pacote não quebra
o navegador. Ao atualizar o WebKitGTK:

1. Rode `FLAME_DEBUG=1 ./compile` e veja se aparece `display ...Hz -> teto de
   ... fps (software)`.
2. Se o hook desaparecer, remova o teto (`FLAME_FPS_CAP=off`) ou aplique um
   patch de fonte equivalente em `DisplayLink::platformInitialize()` mantendo o
   fallback; nunca edite `libwebkit2gtk` no lugar.

## Estrutura

```
compile                 build do navegador (C + GTK3/WebKitGTK)
src/main.c              UI Cairo/Pango + shell GTK/WebKit
browser/extensions/     dashboard da nova aba (HTML/CSS/JS)
browser/profile/        dados do perfil (webkit-data, webkit-cache)
preview/                prévia standalone antiga da chrome
shots/                  screenshots das versões
screenshot              captura a janela atual em shots/
```
