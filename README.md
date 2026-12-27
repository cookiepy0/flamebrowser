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

## O que ele faz

- **Abas**: arrastar para reordenar, fechar com o botão do meio, reabrir a
  última fechada, ícone de som/mudo, menu de contexto; a sessão volta ao abrir,
  com as abas "adormecidas" (só carregam quando são vistas).
- **Barra de endereço** com sugestões de histórico e favoritos e
  autocompletar. Texto comum vira busca (buscador configurável no menu).
- **Histórico, favoritos e downloads** num painel lateral com filtro.
- **Localizar na página, zoom por site, imprimir, salvar página, código-fonte,
  inspetor (F12), tela cheia.**
- **Logins persistem** (cookies em disco); popups de login (OAuth) funcionam.
- **Permissões por site** (localização, câmera, microfone, notificações) e
  aviso de certificado inválido.
- **Janela privada**: nada é gravado em disco.
- **Instância única**: abrir um link de fora cria uma aba na janela existente.
- **Bloqueador de anúncios ligado por padrão** (abaixo).

Não tem: extensões (o WebKitGTK 4.1 não oferece WebExtensions), gerenciador de
senhas, sincronização, nem várias janelas normais no mesmo perfil.

## Bloqueador de anúncios

O uBlock Origin em si não roda aqui, por falta de suporte a extensões no motor.
Usamos **as mesmas listas** (filtros do uBlock, EasyList, EasyPrivacy e EasyList
Portuguese), convertidas para as regras nativas do WebKit: viram bytecode em
disco e são avaliadas pelo motor, sem JavaScript por página.

- Primeira execução: vale uma lista mínima embutida até as completas baixarem
  (alguns segundos). Depois, atualização a cada 4 dias num processo filho de
  baixa prioridade, que sai em seguida (pico de ~440 MB durante a conversão).
- O escudo da barra liga/desliga e libera um site. Liberar um site recompila as
  regras: leva ~6 s e a página recarrega sozinha.
- Filtros próprios (sintaxe uBlock): `browser/profile/adblock/user.txt`.
- Com menos de 3 GB de RAM a EasyPrivacy fica de fora (`FLAME_ADBLOCK_FULL=1`
  força).
- Limites: scriptlets (`+js`), filtros procedurais e expressões regulares que o
  WebKit não aceita são ignorados (~5 mil de ~148 mil). No YouTube há um script
  próprio que remove os campos de anúncio; pode parar quando o site mudar.

## Atalhos

| Tecla | Ação |
|---|---|
| `Ctrl+T` / `Ctrl+W` / `Ctrl+Shift+T` | Nova aba / fecha / reabre a última fechada |
| `Ctrl+Tab`, `Ctrl+PgUp/PgDn`, `Ctrl+1..9` | Troca de aba (`Ctrl+Shift+PgUp/PgDn` move) |
| `Ctrl+L`, `Ctrl+K`, `Alt+D`, `F6` | Barra de endereço |
| `Ctrl+R`/`F5`, `Ctrl+Shift+R` | Recarrega / recarrega sem cache |
| `Alt+←` / `Alt+→` | Voltar / avançar |
| `Ctrl+F`, `F3`, `Shift+F3` | Localizar, próximo, anterior |
| `Ctrl+D`, `Ctrl+Shift+O`, `Ctrl+Shift+B` | Favoritar / favoritos / barra de favoritos |
| `Ctrl+H`, `Ctrl+J` | Histórico / downloads |
| `Ctrl++`, `Ctrl+-`, `Ctrl+0` | Zoom do site |
| `Ctrl+Shift+N` | Janela privada |
| `Ctrl+P`, `Ctrl+S`, `Ctrl+U`, `F12` | Imprimir / salvar / código-fonte / inspetor |
| `F11` | Tela cheia |
| `Ctrl+Shift+Del`, `Ctrl+Shift+Q` | Limpar dados / sair |

## Configuração

Quase tudo está no menu. O resto fica em `browser/profile/settings.ini`, grupo
`[geral]` (edite com o navegador fechado):

| Chave | Efeito |
|---|---|
| `buscador`, `pasta_downloads`, `restaurar_sessao`, `barra_favoritos`, `adblock`, `ortografia` | o que o nome diz |
| `reduzir_animacoes` | corta animações CSS das páginas (padrão `1`) |
| `fps`, `processos`, `descartar_seg` | teto de quadros, de processos web e segundos até adormecer aba oculta |
| `webgl`, `webrtc`, `mudo_oculta` | liga/desliga; `mudo_oculta=1` cala abas ocultas |

Os padrões dependem da máquina. Com até 2 núcleos ou menos de 3 GB valem os
limites mais apertados descritos abaixo; acima disso WebAudio, WebRTC e o cache
de voltar/avançar vêm ligados, o teto sobe para até 60 fps e a aba oculta só
adormece após 5 min. `FLAME_ISOLATED=1` abre sem sessão nem instância única
(usado pelos benchmarks).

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
  `WEBKIT_DISABLE_DMABUF_RENDERER=1`, `WEBKIT_DISABLE_DMABUF_ATLAS=1`,
  `__EGL_VENDOR_LIBRARY_FILENAMES=/dev/null` (a interface deixa de carregar os
  drivers de vídeo: 95 -> 41 MB) e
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
- **Abas ocultas**: adormecem após `FLAME_DISCARD_SECS` segundos (120 em máquina
  fraca, 300 nas demais; `0` desliga) e voltam com o histórico de
  voltar/avançar. Não adormecem com som, câmera, download ou formulário
  preenchido, nem sites autorizados a notificar (mensageiros); estes também não
  são congelados ao minimizar. `FLAME_DEBUG=1` mostra `[discard]`.
- **WebKit low-end**: em máquina fraca WebGL, WebAudio e page cache ficam desligados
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

### Comparação com o Brave (12 núcleos, 24 GB, dez/2026)

Brave 158 com perfil novo e sem extensões, os dois em display virtual **sem
GPU** e com as mesmas teclas. Memória = PSS somado de todos os processos;
mediana de 3 rodadas (abertura: 8 ou mais).

| | FlameBrowser | Brave |
|---|---:|---:|
| Janela visível | **60 ms** | 219 ms |
| Memória na nova aba | **27 MB** (1 processo) | 323 MB (10 processos) |
| Memória com 1 aba (Wikipédia) | 428 MB | **312 MB** |
| Memória com 3 abas recém-abertas (+ GitHub, g1) | 914 MB | **544 MB** |
| CPU para abrir as três | 10,1 s | **7,9 s** |

Com páginas abertas o custo é do WebKit, e nele o Blink do Brave é mais
econômico. O que compensa aqui é adormecer as abas ocultas: numa rodada, as
mesmas três abas foram de 791 para 446 MB com duas dormindo. Limitar
mais a memória do motor (`FLAME_PRESSURE_MB`, `Malloc=1`, heap menor do
JavaScript) foi medido: o ganho some no ruído ou custa mais CPU.

### Medições no Pentium E5300 (2 GiB, GMA4)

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
src/adblock.c           listas uBlock/EasyList -> regras nativas do WebKit
src/store.c             configurações, histórico, favoritos, sessão, instância única
browser/extensions/     dashboard da nova aba (HTML/CSS/JS)
browser/profile/        dados do perfil (webkit-data, webkit-cache)
preview/                prévia standalone antiga da chrome
shots/                  screenshots das versões
screenshot              captura a janela atual em shots/
```
